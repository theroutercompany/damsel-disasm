//! `hexdump`: the bytes at a place of a project, read from the analyzed
//! binary through its mapping (sections of a Mach-O file, segments of an
//! ELF file).

use super::common::{CliRunError, map_store_error, project_json};
use super::disasm::project::{Target, load_target};
use super::resolve::{open, resolve_error};
use crate::output;
use clap::Args;
use damsel_project::nav::resolve::{NameSpace, Resolver};
use serde_json::json;
use std::path::PathBuf;

/// The most bytes one `hexdump` reads.
pub(crate) const MAX_LEN: usize = 65_536;
const DEFAULT_LEN: usize = 256;
const ROW_BYTES: usize = 16;

#[derive(Debug, Args)]
#[group(id = "Hexdump")]
#[command(
    about = "Show the bytes at a place of a project as hex and text",
    long_about = "Show the bytes at a place of a project: rows of 16 bytes, each with its address, the bytes in hex and the printable ASCII (a dot for every other byte).\n\nThe place is anything `damsel resolve` takes. The bytes are read from the analyzed binary as it is on disk now, through its sections (Mach-O) or segments (ELF). An address that is not in the mapped bytes is an `address_not_mapped` error; a range that runs past the end of its section or segment is cut there and marked as truncated.\n\nJSON gives the start address, the length read, whether it was cut, and the bytes as one hex string.\n\nExamples:\n  damsel hexdump app.damsel 0x100003f40\n  damsel hexdump app.damsel main_entry+0x10 --len 64"
)]
pub(crate) struct HexdumpArgs {
    #[arg(help = "Project directory or analyzed binary")]
    pub(crate) project: PathBuf,
    #[arg(
        allow_hyphen_values = true,
        help = "Address or expression: 0x1f00, a function or symbol name, name+0x10, SECTION:offset"
    )]
    pub(crate) place: String,
    #[arg(
        long,
        default_value_t = DEFAULT_LEN,
        help = "Bytes to read, 1 to 65536 (e.g. --len 64)"
    )]
    pub(crate) len: usize,
}

/// The bytes read at an address.
pub(crate) struct Mapped {
    pub(crate) bytes: Vec<u8>,
    /// The run was cut at the end of its section or segment.
    pub(crate) truncated: bool,
    /// The section that holds the address.
    pub(crate) region: Option<String>,
    /// Where the run stops being mapped, when it was cut.
    pub(crate) region_end: Option<u64>,
    /// What ends where the run was cut: a section, or a segment.
    pub(crate) cut_at: Option<String>,
}

fn not_mapped(address: u64, why: &str) -> CliRunError {
    CliRunError::command(
        "address_not_mapped",
        format!("address {address:#x} is not mapped{why}"),
    )
}

/// Reads up to `len` bytes at `address` through the mapping of `target`.
pub(crate) fn read_mapped(
    target: &Target,
    address: u64,
    len: usize,
) -> Result<Mapped, CliRunError> {
    match target {
        Target::MachO(image) => {
            let section = image
                .containing_section(address)
                .ok_or_else(|| not_mapped(address, ": no section holds it"))?;
            let Some(file_offset) = section.file_offset else {
                return Err(not_mapped(
                    address,
                    &format!(": section {} has no bytes in the file", section.full_name()),
                ));
            };
            let readable = section.size.min(section.file_size);
            let offset = address - section.address;
            if offset >= readable {
                return Err(not_mapped(
                    address,
                    &format!(
                        ": it is past the file bytes of section {}",
                        section.full_name()
                    ),
                ));
            }
            let take = usize::try_from(readable - offset)
                .unwrap_or(usize::MAX)
                .min(len);
            let bytes = image
                .bytes_for_file_range(file_offset + offset, take as u64)
                .ok_or_else(|| not_mapped(address, ": the file is shorter than its section"))?;
            Ok(Mapped {
                truncated: take < len,
                region_end: (take < len).then(|| address + take as u64),
                bytes: bytes.to_vec(),
                cut_at: (take < len).then(|| section.full_name()),
                region: Some(section.full_name()),
            })
        }
        Target::Elf(image) => {
            let bytes = image.bytes_from_vaddr(address, len);
            if bytes.is_empty() {
                return Err(not_mapped(address, ""));
            }
            let region = image
                .sections
                .iter()
                .find(|section| {
                    section.allocated
                        && (section.address..section.address.saturating_add(section.size))
                            .contains(&address)
                })
                .map(|section| section.name.clone());
            // The cut is the end of a segment; a section is named only when
            // it ends exactly there.
            let cut_end = address + bytes.len() as u64;
            let cut_at = (bytes.len() < len).then(|| {
                image
                    .sections
                    .iter()
                    .find(|section| {
                        section.allocated && section.address.saturating_add(section.size) == cut_end
                    })
                    .map_or_else(|| "segment".to_string(), |section| section.name.clone())
            });
            Ok(Mapped {
                cut_at,
                truncated: bytes.len() < len,
                region_end: (bytes.len() < len).then(|| address + bytes.len() as u64),
                bytes: bytes.to_vec(),
                region,
            })
        }
    }
}

pub(crate) fn hex_string(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// One row: address, two groups of eight bytes, the text column.
fn row_text(address: u64, chunk: &[u8]) -> String {
    let group = |part: &[u8]| {
        let bytes: Vec<String> = part.iter().map(|byte| format!("{byte:02x}")).collect();
        format!("{:<23}", bytes.join(" "))
    };
    let (first, second) = chunk.split_at(chunk.len().min(ROW_BYTES / 2));
    let text: String = chunk
        .iter()
        .map(|&byte| {
            if (0x20..0x7f).contains(&byte) {
                byte as char
            } else {
                '.'
            }
        })
        .collect();
    format!(
        "{address:#018x}  {}  {}  |{text}|",
        group(first),
        group(second)
    )
}

pub(crate) fn handle_hexdump(
    args: HexdumpArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    if args.len == 0 || args.len > MAX_LEN {
        return Err(CliRunError::invalid_args(format!(
            "`--len` must be from 1 to {MAX_LEN}, not {}",
            args.len
        )));
    }
    let (project_dir, store) = open(&args.project)?;
    let resolver = Resolver::open(&store).map_err(map_store_error)?;
    let resolved = resolver
        .resolve(&args.place, NameSpace::All)
        .map_err(|error| resolve_error(error, false, &args.place))?;
    let Some(address) = resolved.address else {
        return Err(CliRunError::invalid_args(
            "an import has no address; `damsel resolve` describes it",
        ));
    };
    let target = load_target(&project_dir)?;
    let mapped = read_mapped(&target, address, args.len)?;

    if output_settings.format == output::OutputFormat::Json {
        println!(
            "{}",
            project_json(json!({
                "command": "hexdump",
                "address": format!("{address:#x}"),
                "requested": args.len,
                "length": mapped.bytes.len(),
                "truncated": mapped.truncated,
                "section": mapped.region,
                "bytes": hex_string(&mapped.bytes),
            }))
        );
        return Ok(());
    }
    if let Some(function) = &resolver.locate(address).map_err(map_store_error)?.function {
        let label = function
            .current_name()
            .map_or_else(|| format!("sub_{:x}", function.address), str::to_string);
        println!(
            "; {}+{:#x}{}",
            output::line_safe(&label),
            function.offset,
            mapped
                .region
                .as_deref()
                .map_or(String::new(), |region| format!(
                    " in {}",
                    output::line_safe(region)
                ))
        );
    }
    for (index, chunk) in mapped.bytes.chunks(ROW_BYTES).enumerate() {
        println!("{}", row_text(address + (index * ROW_BYTES) as u64, chunk));
    }
    if let Some(end) = mapped.region_end {
        println!(
            "; truncated: {} of {} bytes, the mapped bytes end at {end:#x}{}",
            mapped.bytes.len(),
            args.len,
            mapped
                .cut_at
                .as_deref()
                .map_or(String::new(), |what| format!(
                    " (end of {})",
                    output::line_safe(what)
                ))
        );
    }
    Ok(())
}
