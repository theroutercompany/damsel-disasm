use super::common::{
    AnalysisProjectMetaShim, CliRunError, ProjectImageSource, analyzer_version, is_elf_file,
    load_project_image, map_macho_error, map_store_error, project_image_source, project_json,
    resolve_project_dir,
};
use crate::output;
use damsel_core::{Architecture, BinaryImage};
use damsel_macho::{AnnotationIndex, disassemble_v2, disassemble_v2_with_index};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Longest name part of an output file. With the address prefix and the
/// extension the file name stays far below the 255-byte limit of common
/// file systems.
const MAX_FILE_NAME_STEM: usize = 120;

/// One function that `decompile --all` works on.
struct Target {
    address: u64,
    /// The user's rename or the symbol name; `sub_<addr>` without one.
    name: String,
    /// `start..end` of the stored bound.
    bound: Option<(u64, u64)>,
    /// The function has a name of its own (not `sub_<addr>`).
    named: bool,
}

/// One decompiled function.
struct Decompiled {
    function: damsel_decomp::IrFunction,
    pseudocode: damsel_decomp::Pseudocode,
}

/// The loaded target of the project.
enum Image {
    MachO(Box<BinaryImage>),
    Elf(Box<damsel_elf::ElfImage>),
}

/// `0xSTART-0xEND|stop=...` of a `function_bound` payload. An empty or
/// reversed range is no bound.
fn bound_window(payload: &str) -> Option<(u64, u64)> {
    let range = payload.split('|').next()?;
    let (start, end) = range.split_once('-')?;
    let start = u64::from_str_radix(start.strip_prefix("0x").unwrap_or(start), 16).ok()?;
    let end = u64::from_str_radix(end.strip_prefix("0x").unwrap_or(end), 16).ok()?;
    (end > start).then_some((start, end))
}

/// Every function of the project in address order: each function the
/// store lists, and each stored bound that no listed function starts.
fn targets(store: &damsel_project::StoreHandle) -> Result<Vec<Target>, CliRunError> {
    use damsel_project::ProjectStore;

    let mut bounds: BTreeMap<u64, (u64, u64)> = BTreeMap::new();
    for fact in store
        .facts_of_kinds(&["function_bound"])
        .map_err(map_store_error)?
    {
        let Some(object) = fact.object_id.as_ref() else {
            continue;
        };
        let Ok(address) = u64::from_str_radix(object.key().trim_start_matches("0x"), 16) else {
            continue;
        };
        if let Some(window) = bound_window(&fact.payload) {
            bounds.entry(address).or_insert(window);
        }
    }

    let mut by_address: BTreeMap<u64, Target> = BTreeMap::new();
    for summary in damsel_project::function_summaries(store).map_err(map_store_error)? {
        let address = summary.address;
        let target = Target {
            address,
            named: summary.name.is_some(),
            name: summary.name.unwrap_or_else(|| format!("sub_{address:x}")),
            bound: bounds.get(&address).copied(),
        };
        // Two sources can each list a function at one address; the image
        // has one function there. A named entry wins.
        match by_address.get(&address) {
            Some(existing) if existing.named || !target.named => {}
            _ => {
                by_address.insert(address, target);
            }
        }
    }
    for (address, window) in &bounds {
        by_address.entry(*address).or_insert_with(|| Target {
            address: *address,
            name: format!("sub_{address:x}"),
            bound: Some(*window),
            named: false,
        });
    }
    Ok(by_address.into_values().collect())
}

fn disassembly_request(
    target: damsel_core::DisassemblyTarget,
    range: Option<std::ops::Range<u64>>,
) -> damsel_core::DisassemblyRequestV2 {
    damsel_core::DisassemblyRequestV2 {
        target,
        range,
        limit: damsel_core::DisassemblyLimit::Unlimited,
        options: damsel_core::DisassemblyOptions {
            include_annotations: true,
            include_value_flow: false,
        },
    }
}

fn lift(
    architecture: Architecture,
    instructions: &[damsel_core::DecodedInstruction],
) -> damsel_decomp::IrFunction {
    match architecture {
        Architecture::X86_64 => damsel_decomp::lift_x86_64(instructions),
        Architecture::Arm64 | Architecture::Arm64e => damsel_decomp::lift_arm64(instructions),
    }
}

/// Decompile one function.
///
/// With a stored bound the window starts at the function and runs to the
/// end of the bound, extended to the next function start or the end of
/// the section: recovery ends a bound at the first return, and blocks
/// that the function branches to can follow it. A Mach-O function with a
/// name and no bound keeps the engine's symbol window. `Ok(None)` is a
/// listed entry outside every section (a header symbol): not code.
fn decompile_target(
    image: &Image,
    index: Option<&AnnotationIndex<'_>>,
    target: &Target,
    next_start: Option<u64>,
) -> Result<Option<Decompiled>, CliRunError> {
    let no_bound = || {
        CliRunError::command(
            "function_not_found",
            format!(
                "function {:#x} has no stored bound; analysis recovered none",
                target.address
            ),
        )
    };
    let window_end = |bound_end: u64, section_end: u64| {
        bound_end.max(next_start.map_or(section_end, |next| next.min(section_end)))
    };
    let function = match image {
        Image::MachO(image) => {
            let Some(section) = image.containing_section(target.address) else {
                // A stored bound outside every section means the target
                // is not the file that was analyzed.
                if target.bound.is_some() {
                    return Err(map_macho_error(damsel_macho::MachoError::AddressNotMapped(
                        target.address,
                    )));
                }
                return Ok(None);
            };
            let request = match target.bound {
                Some((start, bound_end)) => {
                    let section_end = section.address.saturating_add(section.size);
                    disassembly_request(
                        damsel_core::DisassemblyTarget::Address(start),
                        Some(start..window_end(bound_end, section_end)),
                    )
                }
                None if target.named => disassembly_request(
                    damsel_core::DisassemblyTarget::Symbol(target.name.clone()),
                    None,
                ),
                None => return Err(no_bound()),
            };
            let result = match index {
                Some(index) => disassemble_v2_with_index(image, index, &request),
                None => disassemble_v2(image, &request),
            }
            .map_err(map_macho_error)?;
            if result.instructions.is_empty() {
                return Err(CliRunError::command(
                    "function_not_found",
                    format!("no instructions decoded at {:#x}", target.address),
                ));
            }
            lift(image.architecture(), &result.instructions)
        }
        Image::Elf(image) => {
            let Some((start, bound_end)) = target.bound else {
                return Err(no_bound());
            };
            let section_end = image
                .sections
                .iter()
                .filter(|section| section.allocated && section.executable)
                .find(|section| section.address <= start && start - section.address < section.size)
                .map_or(bound_end, |section| {
                    section.address.saturating_add(section.size)
                });
            // Without a next function in the section the bound stands:
            // a stub table has one start and must not become one function.
            let end = match next_start {
                Some(next) if next < section_end => window_end(bound_end, section_end),
                _ => bound_end,
            };
            let length = usize::try_from(end - start).map_err(|_| {
                CliRunError::command("function_not_found", "function bound is too large")
            })?;
            let Some(bytes) = image.read_at_vaddr(start, length) else {
                return Err(CliRunError::command(
                    "function_not_found",
                    format!("function bytes at {start:#x} are unreadable"),
                ));
            };
            let instructions = match image.architecture {
                Architecture::X86_64 => damsel_core::decode_x86_64(bytes, start, None),
                Architecture::Arm64 | Architecture::Arm64e => {
                    damsel_core::decode_aarch64(bytes, start, None)
                }
            }
            .map_err(|e| CliRunError::command("engine_error", e.to_string()))?;
            lift(image.architecture, &instructions)
        }
    };
    let pseudocode = damsel_decomp::render_pseudocode(&function, Some(&target.name));
    Ok(Some(Decompiled {
        function,
        pseudocode,
    }))
}

fn record(target: &Target, decompiled: &Decompiled) -> serde_json::Value {
    let stats = damsel_decomp::decompile_stats(&decompiled.function, &decompiled.pseudocode);
    serde_json::json!({
        "function": target.name,
        "address": format!("{:#x}", target.address),
        "unknown_count": decompiled.function.unknown_count,
        "line_count": decompiled.pseudocode.lines.len(),
        "lines": decompiled.pseudocode.lines.iter().map(|l| &l.text).collect::<Vec<_>>(),
        "stats": stats,
    })
}

fn failure(target: &Target, error: &CliRunError) -> serde_json::Value {
    serde_json::json!({
        "function": target.name,
        "address": format!("{:#x}", target.address),
        "error": { "code": error.code, "message": error.message },
    })
}

/// The output file name of a function: its address, then its name with
/// every byte outside `[A-Za-z0-9._$-]` replaced and the length bounded.
/// The address makes the name unique.
fn file_name(target: &Target) -> String {
    let stem: String = target
        .name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '$' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(MAX_FILE_NAME_STEM)
        .collect();
    format!("{:x}_{stem}.pseudo", target.address)
}

fn load_image(project_dir: &Path) -> Result<Image, CliRunError> {
    if let Some(ProjectImageSource::File(target)) = project_image_source(project_dir)?
        && is_elf_file(&target)
    {
        return damsel_elf::load(&target)
            .map(|image| Image::Elf(Box::new(image)))
            .map_err(|e| CliRunError::command("unsupported_input", e.to_string()));
    }
    load_project_image(project_dir).map(|image| Image::MachO(Box::new(image)))
}

pub(crate) fn handle_decompile_all(
    project: PathBuf,
    out_dir: Option<PathBuf>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, open_store};

    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;

    let targets = targets(&store)?;
    // Materialize the analyzed image once (cache projections are not free).
    let image = load_image(&project_dir)?;
    // One annotation index for the whole batch: building it per function
    // costs time in proportion to the symbol count each time.
    let index = match &image {
        Image::MachO(image) => Some(AnnotationIndex::build(image)),
        Image::Elf(_) => None,
    };
    let starts: BTreeSet<u64> = targets
        .iter()
        .filter(|target| target.bound.is_some() || target.named)
        .map(|target| target.address)
        .collect();
    let next_start = |address: u64| starts.range(address.saturating_add(1)..).next().copied();

    let json = output_settings.format == output::OutputFormat::Json;
    if let Some(out) = &out_dir {
        std::fs::create_dir_all(out)
            .map_err(|e| CliRunError::command("store_error", format!("{}: {e}", out.display())))?;
    }
    // One document needs every record; the line formats print as they go.
    let document = json && output_settings.pretty && out_dir.is_none();

    let mut count = 0usize;
    let mut records = Vec::new();
    let mut failures = Vec::new();
    for target in &targets {
        let outcome = decompile_target(&image, index.as_ref(), target, next_start(target.address))
            .and_then(|decompiled| {
                let Some(decompiled) = decompiled else {
                    return Ok(None);
                };
                if let Some(out) = &out_dir {
                    let path = out.join(file_name(target));
                    let text: Vec<&str> = decompiled
                        .pseudocode
                        .lines
                        .iter()
                        .map(|l| l.text.as_str())
                        .collect();
                    std::fs::write(&path, text.join("\n")).map_err(|e| {
                        CliRunError::command(
                            "store_error",
                            format!("could not write {}: {e}", path.display()),
                        )
                    })?;
                }
                Ok(Some(decompiled))
            });
        match outcome {
            Ok(None) => {}
            Ok(Some(decompiled)) => {
                count += 1;
                if out_dir.is_some() {
                    continue;
                }
                if document {
                    records.push(record(target, &decompiled));
                } else if json {
                    println!("{}", project_json(record(target, &decompiled)));
                } else {
                    if count > 1 {
                        println!();
                    }
                    for line in &decompiled.pseudocode.lines {
                        println!("{}", line.text);
                    }
                }
            }
            Err(error) => {
                if json && out_dir.is_none() && !document {
                    println!("{}", project_json(failure(target, &error)));
                } else if !json {
                    eprintln!(
                        "warning: no output for {} at {:#x} [{}]: {}",
                        target.name, target.address, error.code, error.message
                    );
                }
                failures.push(failure(target, &error));
            }
        }
    }

    if let Some(out) = &out_dir {
        if json {
            let value = serde_json::json!({
                "command": "decompile",
                "out": out.display().to_string(),
                "count": count,
                "failures": failures,
            });
            print_value(value, output_settings.pretty);
        } else {
            println!("decompiled {count} functions -> {}", out.display());
        }
    } else if document {
        let value = serde_json::json!({
            "command": "decompile",
            "count": count,
            "functions": records,
            "failures": failures,
        });
        print_value(value, true);
    }
    Ok(())
}

fn print_value(value: serde_json::Value, pretty: bool) {
    if pretty {
        println!(
            "{}",
            serde_json::to_string_pretty(&value).unwrap_or_default()
        );
    } else {
        println!("{}", project_json(value));
    }
}
