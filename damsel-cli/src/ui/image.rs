//! The image behind the image routes: a Mach-O or an ELF64.
//!
//! The Mach-O side of every route stays in the parent module and reads the
//! `BinaryImage` it always read. This module holds what the routes ask of
//! either format (`ServedImage`) and the ELF side of each image route. An
//! ELF route answers the JSON shapes of its Mach-O route.

use super::{ApiError, DisasmOptions, DisasmWindow, TargetKind};
use crate::{CliRunError, map_macho_error, output, parse_address};
use damsel_core::{Annotation, Architecture, BinaryImage, Reference};
use damsel_elf::{ElfImage, ElfSymbol};
use serde_json::json;
use std::borrow::Cow;
use std::path::Path;

/// Most bytes of code the server lifts as one ELF function.
const MAX_FUNCTION_BYTES: u64 = 1 << 20;

/// An image the server holds.
pub(super) enum ServedImage {
    MachO(Box<BinaryImage>),
    Elf(Box<ElfImage>),
}

/// The section that holds an address, for the resolve route.
pub(super) struct ResolveSection {
    /// The full name: `__TEXT:__text`, or `.text` in an ELF image.
    pub(super) name: String,
    /// The segment the section names (Mach-O).
    pub(super) segment: Option<String>,
    pub(super) range: std::ops::Range<u64>,
}

impl ServedImage {
    /// Load a file's bytes: an ELF by its magic, anything else as a Mach-O.
    pub(super) fn from_bytes(label: String, bytes: Vec<u8>) -> Result<Self, CliRunError> {
        if is_elf(&bytes) {
            return load_elf(label, bytes).map(|image| Self::Elf(Box::new(image)));
        }
        damsel_macho::load_bytes(Some(label), bytes)
            .map(|image| Self::MachO(Box::new(image)))
            .map_err(map_macho_error)
    }

    /// Load the file a project was analysed from.
    pub(super) fn from_project(project_dir: &Path) -> Result<Self, CliRunError> {
        match Self::elf_of_project(project_dir)? {
            Some(image) => Ok(image),
            None => {
                crate::load_project_image(project_dir).map(|image| Self::MachO(Box::new(image)))
            }
        }
    }

    /// The image of a project that was analysed from an ELF file; `None`
    /// for any other project.
    pub(super) fn elf_of_project(project_dir: &Path) -> Result<Option<Self>, CliRunError> {
        let Some(crate::ProjectImageSource::File(target)) =
            crate::project_image_source(project_dir)?
        else {
            return Ok(None);
        };
        if !crate::is_elf_file(&target) {
            return Ok(None);
        }
        let bytes = std::fs::read(&target)
            .map_err(|error| CliRunError::command("load_error", error.to_string()))?;
        let label = target
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        load_elf(label, bytes).map(|image| Some(Self::Elf(Box::new(image))))
    }

    /// The bytes of the file the image was loaded from.
    pub(super) fn file_bytes(&self) -> &[u8] {
        match self {
            Self::MachO(image) => image.file_bytes(),
            Self::Elf(image) => image.slice_bytes(),
        }
    }

    /// What a client needs to start working with the image: the answer to
    /// an upload, and the `image` of a bound project.
    pub(super) fn payload(&self, image_id: &str, file_name: &str) -> serde_json::Value {
        match self {
            Self::MachO(image) => super::image_payload(image_id, file_name, image),
            Self::Elf(image) => elf_payload(image_id, file_name, image),
        }
    }

    /// The names of the image's defined symbols by address.
    pub(super) fn row_labels(&self) -> output::RowLabels {
        match self {
            Self::MachO(image) => output::RowLabels::new(
                image
                    .symbols()
                    .iter()
                    .filter(|symbol| symbol.defined && !symbol.name.is_empty())
                    .map(|symbol| (symbol.address, symbol.name.clone())),
            ),
            Self::Elf(image) => output::RowLabels::new(
                elf_symbols(image).map(|symbol| (symbol.address, symbol.name.clone())),
            ),
        }
    }

    /// The names the symbol box suggests from.
    pub(super) fn symbol_names(&self) -> Box<dyn Iterator<Item = &str> + '_> {
        match self {
            Self::MachO(image) => {
                Box::new(image.symbols().iter().map(|symbol| symbol.name.as_str()))
            }
            Self::Elf(image) => Box::new(elf_symbols(image).map(|symbol| symbol.name.as_str())),
        }
    }

    /// Where the section a listing target names starts.
    pub(super) fn section_address(&self, name: &str) -> Option<u64> {
        match self {
            Self::MachO(image) => image.section_by_name(name).map(|section| section.address),
            Self::Elf(image) => elf_regions(image)
                .iter()
                .find(|region| region.name == name)
                .map(|region| region.address),
        }
    }

    /// Where the symbol a listing target names is.
    pub(super) fn symbol_address(&self, name: &str) -> Option<u64> {
        match self {
            Self::MachO(image) => image.symbol_by_name(name).map(|symbol| symbol.address),
            Self::Elf(image) => elf_symbol(image, name, None).map(|symbol| symbol.address),
        }
    }

    /// The section that holds an address, for the resolve route.
    pub(super) fn section(&self, address: u64) -> Option<ResolveSection> {
        match self {
            Self::MachO(image) => image
                .containing_section(address)
                .map(|section| ResolveSection {
                    name: section.full_name(),
                    segment: Some(section.segment_name.clone()),
                    range: section.address..section.address.saturating_add(section.size),
                }),
            // ELF sections can share an address: `.tbss` takes no bytes
            // of the image's memory and lies over the section after it
            // (`.init_array`), and a section that is not allocated has
            // no address at all. Only allocated sections count; of two
            // that hold the address, `.tbss` comes last, and a section
            // with a known content kind comes before one without. The
            // ELF image has no flag for TLS or no-bits sections, so the
            // name stands in for it.
            Self::Elf(image) => image
                .sections
                .iter()
                .filter(|section| section.allocated)
                .map(|section| {
                    (
                        section,
                        section.address..section.address.saturating_add(section.size),
                    )
                })
                .filter(|(_, range)| range.contains(&address))
                .min_by_key(|(section, _)| (is_tls_no_bits(&section.name), section.kind == "other"))
                .map(|(section, range)| ResolveSection {
                    name: section.name.clone(),
                    segment: None,
                    range,
                }),
        }
    }

    /// The name of the segment that holds an address. An ELF segment has
    /// no name: its kind is the answer, and only `load` segments map
    /// addresses.
    pub(super) fn segment(&self, address: u64) -> Option<String> {
        let holds = |start: u64, size: u64| (start..start.saturating_add(size)).contains(&address);
        match self {
            Self::MachO(image) => image
                .segments()
                .iter()
                .find(|segment| holds(segment.address, segment.size))
                .map(|segment| segment.name.clone()),
            Self::Elf(image) => image
                .segments
                .iter()
                .find(|segment| segment.kind == "load" && holds(segment.address, segment.size))
                .map(|segment| segment.kind.clone()),
        }
    }

    /// The largest size the image has for a defined symbol at `address`;
    /// 0 when it has none (Mach-O symbols have no size).
    pub(super) fn symbol_size(&self, address: u64) -> u64 {
        let sizes: Box<dyn Iterator<Item = u64> + '_> = match self {
            Self::MachO(image) => Box::new(
                image
                    .symbols()
                    .iter()
                    .filter(move |symbol| symbol.defined && symbol.address == address)
                    .map(|symbol| symbol.size),
            ),
            Self::Elf(image) => Box::new(
                image
                    .symbols
                    .iter()
                    .filter(move |symbol| symbol.defined && symbol.address == address)
                    .map(|symbol| symbol.size),
            ),
        };
        sizes.max().unwrap_or(0)
    }

    /// The addresses of the defined symbols with this name. An ELF symbol
    /// counts only when its address lies in an allocated section: the
    /// value of a TLS symbol is an offset into the TLS block and that of
    /// an absolute symbol is no address.
    pub(super) fn symbol_addresses(&self, name: &str) -> Vec<u64> {
        match self {
            Self::MachO(image) => image
                .symbols()
                .iter()
                .filter(|symbol| symbol.defined && symbol.name == name)
                .map(|symbol| symbol.address)
                .collect(),
            Self::Elf(image) => image
                .symbols
                .iter()
                .filter(|symbol| symbol.defined && symbol.name == name)
                .map(|symbol| symbol.address)
                .filter(|address| {
                    image.sections.iter().any(|section| {
                        section.allocated
                            && (section.address..section.address.saturating_add(section.size))
                                .contains(address)
                    })
                })
                .collect(),
        }
    }
}

fn is_elf(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x7fELF")
}

/// The file name of an upload that came with none.
pub(super) fn default_upload_name(bytes: &[u8]) -> &'static str {
    if is_elf(bytes) {
        "uploaded-elf"
    } else {
        "uploaded-macho"
    }
}

/// Load an ELF. The server reads little-endian ELF64 for x86_64 and arm64;
/// a file of another class, byte order or machine is refused with the
/// reason before the loader sees it: `unsupported_input` for a 32-bit or
/// big-endian file, `unsupported_architecture` for another machine.
fn load_elf(label: String, bytes: Vec<u8>) -> Result<ElfImage, CliRunError> {
    const EI_CLASS: usize = 4;
    const EI_DATA: usize = 5;
    const E_MACHINE: usize = 0x12;
    const EM_X86_64: u16 = 62;
    const EM_AARCH64: u16 = 183;
    let unsupported = |message: String| CliRunError::command("unsupported_input", message);
    match bytes.get(EI_CLASS) {
        Some(2) | None => {}
        Some(1) => {
            return Err(unsupported(
                "32-bit ELF is not supported; damsel reads ELF64".into(),
            ));
        }
        Some(class) => {
            return Err(unsupported(format!(
                "ELF class {class} is not supported; damsel reads ELF64"
            )));
        }
    }
    if bytes.get(EI_DATA).is_some_and(|data| *data != 1) {
        return Err(unsupported(
            "big-endian ELF is not supported; damsel reads little-endian ELF64".into(),
        ));
    }
    let machine = bytes
        .get(E_MACHINE..E_MACHINE + 2)
        .map(|machine| u16::from_le_bytes([machine[0], machine[1]]));
    if let Some(machine) = machine
        && !matches!(machine, EM_X86_64 | EM_AARCH64)
    {
        return Err(CliRunError::command(
            "unsupported_architecture",
            format!("unsupported ELF machine {machine}; damsel reads ELF64 for x86_64 and arm64"),
        ));
    }
    damsel_elf::load_bytes(Some(label), bytes).map_err(|error| {
        let code = match &error {
            damsel_elf::ElfError::UnsupportedLayout(_) => "unsupported_input",
            damsel_elf::ElfError::NotAnElf(_) | damsel_elf::ElfError::Malformed(_) => {
                "malformed_input"
            }
            damsel_elf::ElfError::Io(_) => "load_error",
        };
        CliRunError::command(code, error.to_string())
    })
}

/// A part of an ELF image that the image routes treat as a section.
struct Region<'a> {
    name: Cow<'a, str>,
    address: u64,
    size: u64,
    executable: bool,
}

impl Region<'_> {
    fn end(&self) -> u64 {
        self.address.saturating_add(self.size)
    }

    fn holds(&self, address: u64) -> bool {
        (self.address..self.end()).contains(&address)
    }
}

/// `.tbss` and its kin: thread-local sections with no bytes, which take no
/// room in the image and lie over the section that follows them.
fn is_tls_no_bits(name: &str) -> bool {
    name == ".tbss" || name.starts_with(".tbss.")
}

/// The sections of an ELF image as the image routes and the page see them:
/// the sections that are part of the loaded image and have a size. A
/// section that is not allocated (`.symtab`, `.debug_*`) has no address,
/// and `.tbss` shares its address with the next section, so neither is
/// listed. An image with no section headers gets one entry per `PT_LOAD`
/// segment, named `load@0x<address>`, so that its code can still be
/// listed. Where two entries hold an address, the first one answers.
fn elf_regions(image: &ElfImage) -> Vec<Region<'_>> {
    let sections: Vec<Region<'_>> = image
        .sections
        .iter()
        .filter(|section| section.allocated && section.size > 0 && !is_tls_no_bits(&section.name))
        .map(|section| Region {
            name: Cow::Borrowed(section.name.as_str()),
            address: section.address,
            size: section.size,
            executable: section.executable,
        })
        .collect();
    if !sections.is_empty() {
        return sections;
    }
    image
        .segments
        .iter()
        .filter(|segment| segment.kind == "load" && segment.size > 0)
        .map(|segment| Region {
            name: Cow::Owned(format!("load@{:#x}", segment.address)),
            address: segment.address,
            size: segment.size,
            executable: segment.executable,
        })
        .collect()
}

/// The section a client shows first: `.text`, else the first with code,
/// else the first.
fn default_region<'a, 'b>(regions: &'a [Region<'b>]) -> Option<&'a Region<'b>> {
    regions
        .iter()
        .find(|region| region.name == ".text")
        .or_else(|| regions.iter().find(|region| region.executable))
        .or_else(|| regions.first())
}

/// The image summary of an ELF, with the members of the Mach-O summary. An
/// ELF section has no segment name: `segmentName` is empty and `shortName`
/// is the name. `entryPoint` is `e_entry`, null when that is 0.
fn elf_payload(image_id: &str, file_name: &str, image: &ElfImage) -> serde_json::Value {
    const E_ENTRY: std::ops::Range<usize> = 0x18..0x20;
    let entry_point = image
        .slice_bytes()
        .get(E_ENTRY)
        .and_then(|bytes| bytes.try_into().ok())
        .map(u64::from_le_bytes)
        .filter(|address| *address != 0);
    let regions = elf_regions(image);
    let sections = regions
        .iter()
        .map(|region| {
            json!({
                "name": region.name,
                "shortName": region.name,
                "segmentName": "",
                "address": format!("{:#x}", region.address),
                "size": format!("{:#x}", region.size),
                "executable": region.executable,
            })
        })
        .collect::<Vec<_>>();
    json!({
        "imageId": image_id,
        "fileName": file_name,
        "architecture": image.architecture.to_string(),
        "entryPoint": entry_point.map(|address| format!("{address:#x}")),
        "sections": sections,
        "defaultSection": default_region(&regions).map(|region| region.name.as_ref()),
    })
}

/// The symbols of an ELF image that name a place in it: defined, named,
/// and not an AArch64 mapping symbol (`$x`, `$d`, `$x.<n>`).
fn elf_symbols(image: &ElfImage) -> impl Iterator<Item = &ElfSymbol> {
    let mapping = |name: &str| {
        ["$x", "$d"].iter().any(|prefix| {
            name.strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        })
    };
    image
        .symbols
        .iter()
        .filter(move |symbol| symbol.defined && !symbol.name.is_empty() && !mapping(&symbol.name))
}

/// The symbol a name stands for. An ELF can define one name at several
/// addresses (static functions of different files): then the one at `at`,
/// else the first.
fn elf_symbol<'a>(image: &'a ElfImage, name: &str, at: Option<u64>) -> Option<&'a ElfSymbol> {
    let mut named = elf_symbols(image).filter(|symbol| symbol.name == name);
    let first = named.next()?;
    match at {
        Some(at) if first.address != at => {
            named.find(|symbol| symbol.address == at).or(Some(first))
        }
        _ => Some(first),
    }
}

/// The address of the symbol a name stands for.
pub(super) fn elf_symbol_address(image: &ElfImage, name: &str) -> Option<u64> {
    elf_symbol(image, name, None).map(|symbol| symbol.address)
}

/// Where the code that starts at `start` ends: after the size of the
/// symbol there when the image has one, else at the next symbol of the
/// section, else at the end of the section.
fn elf_symbol_end(image: &ElfImage, start: u64, region: &Region<'_>) -> u64 {
    let size = elf_symbols(image)
        .filter(|symbol| symbol.address == start)
        .map(|symbol| symbol.size)
        .max()
        .unwrap_or(0);
    let end = if size > 0 {
        start.saturating_add(size)
    } else {
        elf_symbols(image)
            .map(|symbol| symbol.address)
            .filter(|address| *address > start && region.holds(*address))
            .min()
            .unwrap_or(region.end())
    };
    end.min(region.end())
}

/// The file bytes of an ELF image from `address`, at most `length` of
/// them: fewer where the file bytes of the `PT_LOAD` segment end, and none
/// where no segment maps the address.
fn elf_bytes(image: &ElfImage, address: u64, length: usize) -> &[u8] {
    let available = image
        .segments
        .iter()
        .filter(|segment| segment.kind == "load")
        .find_map(|segment| {
            let offset = address.checked_sub(segment.address)?;
            (offset < segment.file_size).then(|| segment.file_size - offset)
        })
        .unwrap_or(0);
    let length = length.min(usize::try_from(available).unwrap_or(usize::MAX));
    image.read_at_vaddr(address, length).unwrap_or(&[])
}

fn address_not_mapped(address: u64) -> CliRunError {
    CliRunError::command(
        "address_not_mapped",
        format!("address {address:#x} is not mapped"),
    )
}

/// The listing of an ELF image for the disassemble route: the answer of
/// the Mach-O route, for x86_64 and arm64 code.
///
/// A section target is a section of the image summary. A symbol target
/// ends with its symbol (see `elf_symbol_end`); an address target ends
/// with its section. `window` is read as for a Mach-O: `from` moves the
/// start, and one of `to`, `bytes` and `limit` ends the listing early. A
/// row is listed when it starts before the end, so the last row of a
/// byte window can reach past it; `end_address` is the address after the
/// last row and a client continues from there.
///
/// Errors (400): `section_not_found`, `symbol_not_found`,
/// `address_not_mapped` for an address in no section, `invalid_args` for
/// a window that cannot be, and `no_file_bytes` where the file holds no
/// bytes for the place (`.bss`, or a file with no program headers).
///
/// Not done for an ELF: recovered values (`includeValueFlow`) are always
/// empty, and `analysis` (`includeAnalysis`) is only sent for arm64; the
/// block analysis reads arm64 mnemonics.
pub(super) fn elf_disassembly(
    image: &ElfImage,
    labels: &output::RowLabels,
    kind: TargetKind,
    value: &str,
    window: &DisasmWindow,
    options: &DisasmOptions,
) -> Result<String, CliRunError> {
    let invalid = |message: &str| CliRunError::invalid_args(message);
    let (from, to, bytes, limit) = (window.from, window.to, window.bytes, window.limit);
    if limit == Some(0) {
        return Err(invalid("`limit` must be greater than 0"));
    }
    if bytes == Some(0) {
        return Err(invalid("`bytes` must be greater than 0"));
    }
    if bytes.is_some() && limit.is_some() {
        return Err(invalid("`bytes` cannot be combined with `limit`"));
    }
    if to.is_some() && (bytes.is_some() || limit.is_some()) {
        return Err(invalid("`to` cannot be combined with `bytes` or `limit`"));
    }

    let regions = elf_regions(image);
    let region_at = |address: u64| {
        regions
            .iter()
            .find(|region| region.holds(address))
            .ok_or_else(|| address_not_mapped(address))
    };
    // The target: its name, where it starts and where it ends.
    let (mut target, mut start, mut end) = match kind {
        TargetKind::Section => {
            let region = regions
                .iter()
                .find(|region| region.name == value)
                .ok_or_else(|| {
                    CliRunError::command("section_not_found", format!("section not found: {value}"))
                })?;
            (region.name.to_string(), region.address, region.end())
        }
        TargetKind::Symbol => {
            let symbol = elf_symbol(image, value, None).ok_or_else(|| {
                CliRunError::command("symbol_not_found", format!("symbol not found: {value}"))
            })?;
            let region = region_at(symbol.address)?;
            (
                symbol.name.clone(),
                symbol.address,
                elf_symbol_end(image, symbol.address, region),
            )
        }
        TargetKind::Address => {
            let address = parse_address(value).map_err(|error| {
                CliRunError::invalid_args(format!("invalid address value `{value}`: {error}"))
            })?;
            (format!("{address:#x}"), address, region_at(address)?.end())
        }
    };
    if let Some(from) = from
        && !matches!(kind, TargetKind::Address)
    {
        (target, start, end) = (format!("{from:#x}"), from, region_at(from)?.end());
    }
    if to.is_some_and(|to| to <= start) {
        return Err(invalid("`to` must be greater than the decode start"));
    }
    let window_end = match (to, bytes) {
        (Some(to), _) => Some(to),
        (None, Some(bytes)) => Some(
            start
                .checked_add(bytes as u64)
                .ok_or_else(|| invalid("decode window overflows address space"))?,
        ),
        (None, None) => None,
    };
    // Rows start before `stop`.
    let stop = end.min(window_end.unwrap_or(u64::MAX));

    // The bytes to decode. An instruction that starts before the end of a
    // byte window can end after it, so the read goes one instruction
    // further, never past the target.
    let longest: usize = match image.architecture {
        Architecture::X86_64 => 15,
        Architecture::Arm64 | Architecture::Arm64e => 4,
    };
    let read_end = match window_end {
        Some(_) => stop.saturating_add(longest as u64 - 1).min(end),
        None => stop,
    };
    let mut length = usize::try_from(read_end.saturating_sub(start)).unwrap_or(usize::MAX);
    if let Some(limit) = limit {
        length = length.min(limit.saturating_mul(longest));
    }
    let code = elf_bytes(image, start, length);
    if code.is_empty() {
        return Err(CliRunError::command(
            "no_file_bytes",
            format!("the file holds no bytes for {target} at {start:#x}"),
        ));
    }
    let mut instructions = image
        .decode(code, start)
        .map_err(|error| CliRunError::command("decode_error", format!("decode error: {error}")))?;
    instructions.retain(|instruction| instruction.address < stop);
    if let Some(limit) = limit {
        instructions.truncate(limit);
    }

    let end_address = instructions.last().map_or(start, |instruction| {
        instruction
            .address
            .saturating_add(u64::from(instruction.size))
    });
    let decoded_bytes = usize::try_from(end_address.saturating_sub(start)).unwrap_or(usize::MAX);
    // The same names as the Mach-O route's stop reasons.
    let stop_reason = if limit.is_some_and(|limit| instructions.len() >= limit) {
        "InstructionLimitReached"
    } else if end_address >= stop {
        if window_end.is_some_and(|window_end| window_end < end) {
            "ByteLimitReached"
        } else {
            "TargetRangeEnd"
        }
    } else if start.saturating_add(code.len() as u64) < stop {
        // The file's bytes end before the target does.
        "InputExhausted"
    } else {
        "DecodeHalt"
    };

    for instruction in &mut instructions {
        if !options.include_annotations {
            instruction.annotations.clear();
            continue;
        }
        // The symbols at the row and at the places it refers to.
        let mut names: Vec<Annotation> = labels
            .at(instruction.address)
            .map(|name| Annotation::Symbol(name.to_string()))
            .collect();
        for reference in &instruction.references {
            if let Reference::Call { target }
            | Reference::Branch { target }
            | Reference::Page { target }
            | Reference::Data { target } = reference
            {
                names.extend(labels.at(*target).map(|name| Annotation::TargetSymbol {
                    address: *target,
                    name: name.to_string(),
                }));
            }
        }
        for name in names {
            if !instruction.annotations.contains(&name) {
                instruction.annotations.push(name);
            }
        }
    }

    let arm64 = matches!(
        image.architecture,
        Architecture::Arm64 | Architecture::Arm64e
    );
    let analysis = (options.include_analysis && arm64).then(|| {
        damsel_macho::analyze_disassembly(target.clone(), start, end_address, &instructions)
    });
    let view = output::DisassemblyView {
        target: &target,
        start_address: start,
        bytes_len: window_end.map_or(decoded_bytes, |window_end| {
            usize::try_from(window_end.saturating_sub(start)).unwrap_or(usize::MAX)
        }),
        decoded_bytes,
        end_address,
        instruction_count: instructions.len(),
        stop_reason: stop_reason.to_string(),
        window_end,
        instructions: &instructions,
        analysis: analysis.as_ref(),
    };
    Ok(output::render_disassembly_json_for_gui(
        view,
        output::DisassemblyRenderOptions {
            include_annotations: options.include_annotations,
            include_references: true,
            include_values: options.include_value_flow,
        },
        false,
        labels,
    ))
}

/// The bytes of an ELF image for the hex route, with the Mach-O route's
/// answer and errors. `address` defaults to the start of the default
/// section.
pub(super) fn elf_hex(
    image: &ElfImage,
    address: Option<u64>,
    length: u64,
) -> Result<serde_json::Value, ApiError> {
    let regions = elf_regions(image);
    let address = match address {
        Some(address) => address,
        None => default_region(&regions)
            .map(|region| region.address)
            .ok_or_else(|| ApiError::not_found("hex_unavailable", "no text section"))?,
    };
    let Some(region) = regions.iter().find(|region| region.holds(address)) else {
        return Err(ApiError::not_found(
            "address_unmapped",
            format!("{address:#x} is not inside any section"),
        ));
    };
    let wanted = length.min(region.end() - address);
    let bytes = elf_bytes(
        image,
        address,
        usize::try_from(wanted).unwrap_or(usize::MAX),
    );
    if bytes.is_empty() && wanted > 0 {
        return Err(ApiError::not_found(
            "hex_unavailable",
            "section bytes unreadable",
        ));
    }
    Ok(json!({
        "address": format!("{address:#x}"),
        "section": region.name,
        "length": bytes.len(),
        "data": super::base64_encode(bytes),
    }))
}

/// The function of an ELF image that starts at `start`, lifted.
///
/// With the stored bound of a project (`bound`: its exclusive end and the
/// start of the next function, if any) it ends like `decompile --all` ends
/// it: at the end of the bound, extended to the next function start or
/// the end of the section, because recovery ends a bound at the first
/// return and blocks the function branches to can follow it. With no
/// bound it ends with its symbol (see `elf_symbol_end`).
///
/// Errors: `address_not_mapped` for a start in no section,
/// `function_too_large` for more than `MAX_FUNCTION_BYTES` of code, and
/// `function_not_found` where the file holds no bytes for it.
pub(super) fn elf_function(
    image: &ElfImage,
    start: u64,
    bound: Option<(u64, Option<u64>)>,
) -> Result<damsel_decomp::IrFunction, CliRunError> {
    let regions = elf_regions(image);
    let region = regions
        .iter()
        .find(|region| region.holds(start))
        .ok_or_else(|| address_not_mapped(start))?;
    let end = match bound {
        Some((bound_end, next_start)) => {
            bound_end.max(next_start.map_or(region.end(), |next| next.min(region.end())))
        }
        None => elf_symbol_end(image, start, region),
    };
    let length = end.saturating_sub(start);
    if length > MAX_FUNCTION_BYTES {
        return Err(CliRunError::command(
            "function_too_large",
            format!(
                "the code at {start:#x} runs for {length:#x} bytes before a symbol or a bound \
                 ends it; the server decompiles up to {MAX_FUNCTION_BYTES:#x} bytes"
            ),
        ));
    }
    let code = elf_bytes(image, start, usize::try_from(length).unwrap_or(usize::MAX));
    let instructions = image
        .decode(code, start)
        .map_err(|error| CliRunError::command("engine_error", error.to_string()))?;
    if instructions.is_empty() {
        return Err(CliRunError::command(
            "function_not_found",
            format!("function bytes at {start:#x} are unreadable"),
        ));
    }
    Ok(match image.architecture {
        Architecture::X86_64 => damsel_decomp::lift_x86_64(&instructions),
        Architecture::Arm64 | Architecture::Arm64e => damsel_decomp::lift_arm64(&instructions),
    })
}

/// The function a target of the decompile and cfg image routes names,
/// lifted: an address, or a symbol. Of several symbols with the name, the
/// one at `from` (the request's `window.from`) is meant.
pub(super) fn elf_target_function(
    image: &ElfImage,
    kind: TargetKind,
    value: &str,
    from: Option<u64>,
) -> Result<damsel_decomp::IrFunction, CliRunError> {
    let start = match kind {
        TargetKind::Address => parse_address(value).map_err(|error| {
            CliRunError::invalid_args(format!("invalid address `{value}`: {error}"))
        })?,
        TargetKind::Section | TargetKind::Symbol => {
            elf_symbol(image, value, from)
                .ok_or_else(|| {
                    CliRunError::command("symbol_not_found", format!("symbol not found: {value}"))
                })?
                .address
        }
    };
    elf_function(image, start, None)
}
