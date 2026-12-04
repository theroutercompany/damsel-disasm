//! `disasm` on a project, and what the commands that read a project's
//! binary (`hexdump`, `explain`) share: opening the store, mapping a
//! resolver error to a typed error, and loading the target as Mach-O or
//! ELF.
//!
//! The listing is the bytes of the project's target as they are on disk
//! now, decoded at the function's recorded start and length. Nothing is
//! analyzed again. Names come from the project (the user's rename first,
//! then the analysis name), and the user's comments are printed with the
//! instruction they are on.

use super::{
    DisasmFlagArgs, DisassemblyExecution, execute_disassembly, normalize_instruction_limit,
    remove_range_start_note,
};
use crate::commands::common::{
    AnalysisProjectMetaShim, CliRunError, ProjectImageSource, TargetLoader, analyzer_version,
    load_project_image, map_store_error, project_image_source, resolve_project_dir, target_loader,
};
use crate::output;
use damsel_core::{Annotation, BinaryImage, DecodedInstruction, Reference};
use damsel_project::StoreHandle;
use damsel_project::nav::resolve::{
    NameSpace, ResolveError, Resolver, bound_range, candidates_text, suggestions_text,
};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// The target flags of `disasm <file>` that were given.
pub(crate) struct FileFlags {
    pub(crate) symbol: bool,
    pub(crate) swift_symbol: bool,
    pub(crate) addr: bool,
    pub(crate) section: bool,
    pub(crate) objc: bool,
    pub(crate) bytes: bool,
    pub(crate) from: bool,
    pub(crate) to: bool,
    pub(crate) show_values: bool,
    pub(crate) analysis: bool,
}

pub(crate) struct ProjectRequest {
    pub(crate) project_dir: PathBuf,
    pub(crate) function: Option<String>,
    pub(crate) at: Option<String>,
    pub(crate) count: Option<usize>,
    pub(crate) limit: Option<usize>,
    pub(crate) no_annotations: bool,
    pub(crate) show_references: bool,
    pub(crate) file_flags: FileFlags,
}

/// The project that `disasm` is to read, or `None` when the path is a
/// binary file. A project directory is a project. A file is one when
/// `--function` or `--at` is given and the file has been analyzed;
/// without those flags a file stays a file, whether or not a project is
/// next to it.
pub(crate) fn project_dir_for(
    path: &Path,
    project_flags: bool,
) -> Result<Option<PathBuf>, CliRunError> {
    if path.is_dir() && path.join("project.db").is_file() {
        return Ok(Some(path.to_path_buf()));
    }
    if !project_flags {
        return Ok(None);
    }
    resolve_project_dir(path).map(Some).map_err(|_| {
        CliRunError::invalid_args(
            "`--function` and `--at` need a project (a project directory, or a binary that \
             `damsel analyze` has made one for); for a binary file use --symbol, --swift-symbol, \
             --addr, --section or --objc-selector",
        )
    })
}

/// Opens the store of a project.
pub(crate) fn open(project: &Path) -> Result<(PathBuf, StoreHandle), CliRunError> {
    let project_dir = resolve_project_dir(project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = damsel_project::open_store(
        &project_dir.join("project.db"),
        damsel_project::Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    Ok((project_dir, store))
}

/// The typed error of a failed resolution, with the codes `resolve`,
/// `at` and `inspect` use. `function` is true where the place selects a
/// function.
pub(crate) fn place_error(error: ResolveError, function: bool) -> CliRunError {
    let unknown = if function {
        "function_not_found"
    } else {
        "symbol_not_found"
    };
    match error {
        ResolveError::Invalid(message) => CliRunError::invalid_args(message),
        ResolveError::UnknownName { name, suggestions } => CliRunError {
            code: unknown,
            message: if function {
                format!("no function named `{name}`")
            } else {
                format!("no name `{name}` in the project")
            },
            details: suggestions_text(&suggestions),
        },
        ResolveError::UnknownImport { name, suggestions } => CliRunError {
            code: unknown,
            message: format!("no import named `{name}`"),
            details: suggestions_text(&suggestions),
        },
        ResolveError::Ambiguous {
            name,
            total,
            candidates,
        } => CliRunError {
            code: "ambiguous_function",
            message: format!("`{name}` is at {total} addresses; pass one of them"),
            details: Some(candidates_text(&candidates, total)),
        },
        ResolveError::UnknownSection { name, suggestions } => CliRunError {
            code: "section_not_found",
            message: format!("no section named `{name}`"),
            details: suggestions_text(&suggestions),
        },
        ResolveError::AmbiguousSection { name, candidates } => CliRunError {
            code: "ambiguous_section",
            message: format!(
                "`{name}` names {} sections; pass the segment too",
                candidates.len()
            ),
            details: Some(candidates.join(", ")),
        },
        ResolveError::Store(error) => map_store_error(error),
    }
}

/// The analyzed binary of a project.
pub(crate) enum Target {
    MachO(Box<BinaryImage>),
    Elf(Box<damsel_elf::ElfImage>),
}

/// Loads the target of a project as it is on disk now.
pub(crate) fn load_target(project_dir: &Path) -> Result<Target, CliRunError> {
    if let Some(ProjectImageSource::File(path)) = project_image_source(project_dir)?
        && target_loader(&path) == TargetLoader::Elf
    {
        return damsel_elf::load(&path)
            .map(|image| Target::Elf(Box::new(image)))
            .map_err(|error| CliRunError::command("unsupported_input", error.to_string()));
    }
    load_project_image(project_dir).map(|image| Target::MachO(Box::new(image)))
}

/// Whether `address` holds code: an address in no mapped bytes is
/// `address_not_mapped`, one in data is a `decode_error` that names the
/// section.
pub(crate) fn check_code(target: &Target, address: u64) -> Result<(), CliRunError> {
    let data = |section: &str| {
        CliRunError::command(
            "decode_error",
            format!("address {address:#x} holds data (section {section}), not an instruction"),
        )
    };
    let unmapped = || {
        CliRunError::command(
            "address_not_mapped",
            format!("address {address:#x} is not mapped"),
        )
    };
    match target {
        Target::MachO(image) => {
            let section = image.containing_section(address).ok_or_else(unmapped)?;
            if section.executable {
                Ok(())
            } else {
                Err(data(&section.full_name()))
            }
        }
        Target::Elf(image) => {
            if image
                .executable_ranges()
                .into_iter()
                .any(|(from, end)| (from..end).contains(&address))
            {
                return Ok(());
            }
            let section = image.sections.iter().find(|section| {
                section.allocated
                    && (section.address..section.address.saturating_add(section.size))
                        .contains(&address)
            });
            match section {
                Some(section) => Err(data(&section.name)),
                None if !image.bytes_from_vaddr(address, 1).is_empty() => Err(data("-")),
                None => Err(unmapped()),
            }
        }
    }
}

/// The names of the functions of a project: the user's rename, else the
/// analysis name, as the resolver has them. Each address is asked once.
pub(crate) struct FunctionNames<'a> {
    resolver: &'a Resolver<'a>,
    known: HashMap<u64, Option<String>>,
}

impl<'a> FunctionNames<'a> {
    pub(crate) fn new(resolver: &'a Resolver<'a>) -> Self {
        Self {
            resolver,
            known: HashMap::new(),
        }
    }

    /// The name of the function that starts at `address`.
    pub(crate) fn at(&mut self, address: u64) -> Result<Option<String>, CliRunError> {
        if let Some(name) = self.known.get(&address) {
            return Ok(name.clone());
        }
        let name = self
            .resolver
            .function_name(address)
            .map_err(map_store_error)?;
        self.known.insert(address, name.clone());
        Ok(name)
    }
}

/// The user's comments by the address they are on.
pub(crate) fn user_comments(
    store: &StoreHandle,
    resolver: &Resolver<'_>,
) -> Result<BTreeMap<u64, Vec<String>>, CliRunError> {
    let rows: Vec<(String, String, String)> = match resolver.index() {
        Some(index) => index
            .annotations()
            .map_err(map_store_error)?
            .into_iter()
            .map(|row| (row.object, row.kind, row.value))
            .collect(),
        None => damsel_project::list_annotations(store)
            .map_err(map_store_error)?
            .into_iter()
            .map(|row| {
                (
                    row.object_id.as_str().to_string(),
                    row.kind.as_str().to_string(),
                    row.value,
                )
            })
            .collect(),
    };
    let mut comments: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    for (object, kind, value) in rows {
        if kind != "comment" {
            continue;
        }
        let Some(key) = object.rsplit_once(':').map(|(_, key)| key) else {
            continue;
        };
        let Some(address) = key
            .strip_prefix("0x")
            .and_then(|digits| u64::from_str_radix(digits, 16).ok())
        else {
            continue;
        };
        comments.entry(address).or_default().push(value);
    }
    Ok(comments)
}

fn wrong_flags(flags: &FileFlags) -> Option<CliRunError> {
    let mut named = Vec::new();
    for (given, flag) in [
        (flags.symbol, "--symbol"),
        (flags.swift_symbol, "--swift-symbol"),
        (flags.addr, "--addr"),
        (flags.section, "--section"),
        (flags.objc, "--objc-selector"),
        (flags.bytes, "--bytes"),
        (flags.from, "--from"),
        (flags.to, "--to"),
        (flags.show_values, "--show-values"),
        (flags.analysis, "--analysis"),
    ] {
        if given {
            named.push(flag);
        }
    }
    (!named.is_empty()).then(|| {
        CliRunError::invalid_args(format!(
            "{} {} a binary file, not a project; on a project use \
             `--function <place>` or `--at <place>` (with `--count N`)",
            named.join(", "),
            if named.len() == 1 {
                "is for"
            } else {
                "are for"
            },
        ))
    })
}

/// The most instructions `--count` takes.
const MAX_COUNT: usize = 1_000_000;
/// How many instructions `--at` lists when it has no `--count` and no
/// function holds the place.
const DEFAULT_COUNT: usize = 256;

/// Why a listing without `--count` ends where it does.
enum DefaultStop {
    /// The end of the function that holds the place.
    FunctionEnd(String),
    /// No function holds the place: the default number of instructions.
    Count,
}

pub(crate) fn handle_project_disasm(
    request: ProjectRequest,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let ProjectRequest {
        project_dir,
        function,
        at,
        count,
        limit,
        no_annotations,
        show_references,
        file_flags,
    } = request;
    if let Some(error) = wrong_flags(&file_flags) {
        return Err(error);
    }
    let instruction_limit = normalize_instruction_limit(count, limit)?;
    if function.is_some() && instruction_limit.is_some() {
        return Err(CliRunError::invalid_args(
            "`--count` goes with `--at`; `--function` lists the whole function",
        ));
    }
    if instruction_limit.is_some_and(|count| count > MAX_COUNT) {
        return Err(CliRunError::invalid_args(format!(
            "`--count` must be from 1 to {MAX_COUNT}"
        )));
    }
    let include_annotations = !no_annotations;

    let (project_dir, store) = open(&project_dir)?;
    let resolver = Resolver::open(&store).map_err(map_store_error)?;

    // The place, and how much of it to list.
    let mut default_stop = None;
    let (start, window_bytes, function_label) = match (&function, &at) {
        (Some(place), _) => {
            let resolved = resolver
                .resolve(place, NameSpace::Functions)
                .map_err(|error| place_error(error, true))?;
            let Some(found) = &resolved.function else {
                let message = match resolved.address {
                    Some(address) => format!("no function at or around {address:#x}"),
                    None => "an import is not a function of the project".to_string(),
                };
                return Err(CliRunError::command("function_not_found", message));
            };
            let start = found.address;
            let bound = resolver
                .bound(start, found.source_id)
                .map_err(map_store_error)?;
            let size = match bound.as_deref().and_then(bound_range) {
                Some((from, end)) => end.saturating_sub(from.min(start)),
                None => {
                    resolver
                        .seeds(start, found.source_id)
                        .map_err(map_store_error)?
                        .symbol_size
                }
            };
            if size == 0 {
                return Err(CliRunError::command(
                    "function_not_found",
                    format!("function {start:#x} has no stored bound; analysis recovered none"),
                ));
            }
            let label = found
                .current_name()
                .map_or_else(|| format!("sub_{start:x}"), str::to_string);
            let size = usize::try_from(size)
                .map_err(|_| CliRunError::command("function_not_found", "function too large"))?;
            (start, Some(size), Some(label))
        }
        (None, Some(place)) => {
            let resolved = resolver
                .resolve(place, NameSpace::All)
                .map_err(|error| place_error(error, false))?;
            let Some(address) = resolved.address else {
                return Err(CliRunError::invalid_args(
                    "an import has no address; `damsel resolve` describes it",
                ));
            };
            let mut window = None;
            if instruction_limit.is_none() {
                // To the end of the function that holds the place, by its
                // stored bound; else the default number of instructions.
                default_stop = Some(DefaultStop::Count);
                if let Some(found) = &resolved.function {
                    let bound = resolver
                        .bound(found.address, found.source_id)
                        .map_err(map_store_error)?;
                    if let Some((from, end)) = bound.as_deref().and_then(bound_range)
                        && (from..end).contains(&address)
                        && let Ok(len) = usize::try_from(end - address)
                    {
                        window = Some(len);
                        default_stop = Some(DefaultStop::FunctionEnd(
                            found
                                .current_name()
                                .map_or_else(|| format!("sub_{:x}", found.address), str::to_string),
                        ));
                    }
                }
            }
            (address, window, None)
        }
        (None, None) => unreachable!("clap requires a target"),
    };

    let target = load_target(&project_dir)?;
    check_code(&target, start)?;
    let count = instruction_limit
        .or_else(|| matches!(default_stop, Some(DefaultStop::Count)).then_some(DEFAULT_COUNT));
    let (mut execution, encodings) = match &target {
        Target::MachO(image) => (
            execute_disassembly(
                image,
                DisasmFlagArgs {
                    symbol: None,
                    swift_symbol: None,
                    addr: Some(start),
                    section: None,
                    objc_owner: None,
                    objc_selector: None,
                    objc_method_kind: None,
                    count,
                    limit: None,
                    bytes: window_bytes,
                    from: None,
                    to: None,
                },
                include_annotations,
                false,
            )?,
            None,
        ),
        Target::Elf(image) => decode_elf(image, start, window_bytes, count, include_annotations)?,
    };
    remove_range_start_note(&mut execution.instructions);

    // Names and comments of the project.
    let mut notes = vec![output::ProjectRowNote::default(); execution.instructions.len()];
    if include_annotations {
        let comments = user_comments(&store, &resolver)?;
        let mut names = FunctionNames::new(&resolver);
        for (instruction, note) in execution.instructions.iter_mut().zip(&mut notes) {
            apply_names(instruction, &mut names)?;
            note.label = names.at(instruction.address)?;
            if note.label.is_none() && function_label.is_some() && instruction.address == start {
                note.label = function_label.clone();
            }
            note.comments = comments
                .get(&instruction.address)
                .cloned()
                .unwrap_or_default();
        }
    }
    if let Some(encodings) = encodings {
        for (note, bytes) in notes.iter_mut().zip(encodings) {
            note.bytes = Some(bytes);
        }
    }
    let stopped = match default_stop {
        Some(DefaultStop::FunctionEnd(label)) => Some(output::ProjectStop {
            key: "function_end",
            text: format!("stopped at the end of {label}"),
        }),
        Some(DefaultStop::Count) if execution.instructions.len() == DEFAULT_COUNT => {
            Some(output::ProjectStop {
                key: "default_count",
                text: format!("stopped after {DEFAULT_COUNT} instructions, pass --count for more"),
            })
        }
        _ => None,
    };

    let render_options = output::DisassemblyRenderOptions {
        include_annotations,
        include_references: show_references,
        include_values: false,
    };
    let shown_target = match (&function_label, include_annotations) {
        (Some(label), true) => label.clone(),
        _ => execution.target.clone(),
    };
    let mut view = execution.view();
    view.target = &shown_target;
    output::with_buffered_stdout(|out| {
        output::write_project_disassembly(
            out,
            &view,
            &notes,
            stopped.as_ref(),
            render_options,
            output_settings,
        )
    });
    Ok(())
}

/// Puts the names of the project on one instruction: the symbol at a
/// function start, and the name of each call or branch target and of each
/// target the decoder named.
pub(crate) fn apply_names(
    instruction: &mut DecodedInstruction,
    names: &mut FunctionNames<'_>,
) -> Result<(), CliRunError> {
    if let Some(name) = names.at(instruction.address)? {
        for annotation in &mut instruction.annotations {
            if let Annotation::Symbol(symbol) = annotation {
                *symbol = name.clone();
            }
        }
    }
    for annotation in &mut instruction.annotations {
        if let Annotation::TargetSymbol { address, name } = annotation
            && let Some(project_name) = names.at(*address)?
        {
            *name = project_name;
        }
    }
    let targets: Vec<u64> = instruction
        .references
        .iter()
        .filter_map(|reference| match reference {
            Reference::Call { target } | Reference::Branch { target } => Some(*target),
            _ => None,
        })
        .collect();
    for target in targets {
        let known = instruction.annotations.iter().any(
            |annotation| matches!(annotation, Annotation::TargetSymbol { address, .. } if *address == target),
        );
        if !known && let Some(name) = names.at(target)? {
            instruction.annotations.push(Annotation::TargetSymbol {
                address: target,
                name,
            });
        }
    }
    Ok(())
}

/// The most bytes one instruction takes in any machine of an ELF image.
const MAX_INSTRUCTION_BYTES: usize = 15;
/// How much code `--at` lists without `--count` where no executable range
/// holds the address.
const UNBOUNDED_WINDOW: usize = 4096;

/// A decoded window and, for a machine with instructions of varying length,
/// the bytes of each instruction.
type DecodedWindow = (DisassemblyExecution, Option<Vec<Vec<u8>>>);

/// Decodes the window of an ELF image with the decoder of its machine.
fn decode_elf(
    image: &damsel_elf::ElfImage,
    start: u64,
    window_bytes: Option<usize>,
    count: Option<usize>,
    include_annotations: bool,
) -> Result<DecodedWindow, CliRunError> {
    let range_end = image
        .executable_ranges()
        .into_iter()
        .find(|(from, end)| (*from..*end).contains(&start))
        .map(|(_, end)| end);
    let room = range_end.map_or(UNBOUNDED_WINDOW, |end| {
        usize::try_from(end - start).unwrap_or(usize::MAX)
    });
    let want = match (window_bytes, count) {
        (Some(len), _) => len,
        (None, Some(count)) => room.min(count.saturating_mul(MAX_INSTRUCTION_BYTES)),
        (None, None) => room,
    };
    let bytes = image.bytes_from_vaddr(start, want);
    if bytes.is_empty() {
        return Err(CliRunError::command(
            "address_not_mapped",
            format!("address {start:#x} is not mapped"),
        ));
    }
    let mut instructions = image
        .decode(bytes, start)
        .map_err(|error| CliRunError::command("decode_error", format!("decode error: {error}")))?;
    let limited = count.is_some_and(|count| instructions.len() > count);
    if let Some(count) = count {
        instructions.truncate(count);
    }
    image.target_names().annotate(&mut instructions);
    if !include_annotations {
        for instruction in &mut instructions {
            instruction.annotations.clear();
        }
    }
    // An x86_64 instruction has no opcode word: its bytes are its encoding.
    let encodings = (image.architecture == damsel_core::Architecture::X86_64).then(|| {
        instructions
            .iter()
            .map(|instruction| {
                let from = usize::try_from(instruction.address - start).unwrap_or(0);
                let end = from.saturating_add(usize::from(instruction.size));
                bytes.get(from..end).unwrap_or_default().to_vec()
            })
            .collect()
    });
    let end_address = instructions
        .last()
        .map_or(start, |last| last.address + u64::from(last.size));
    let decoded: u64 = instructions.iter().map(|i| u64::from(i.size)).sum();
    let execution = DisassemblyExecution {
        target: format!("{start:#x}"),
        start_address: start,
        bytes_len: usize::try_from(end_address - start).unwrap_or(0),
        decoded_bytes: usize::try_from(decoded).unwrap_or(0),
        end_address,
        instruction_count: instructions.len(),
        stop_reason: if limited || count == Some(instructions.len()) {
            "InstructionLimitReached"
        } else {
            "TargetRangeEnd"
        }
        .to_string(),
        window_end: window_bytes.map(|len| start + len as u64),
        instructions,
    };
    Ok((execution, encodings))
}
