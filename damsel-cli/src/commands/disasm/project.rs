//! `disasm` on a project, and what the commands that read a project's
//! binary (`hexdump`, `explain`) share: loading the target as Mach-O or
//! ELF, and the names of its functions.
//!
//! The listing is the bytes of the project's target as they are on disk
//! now, decoded at the function's recorded start and length. Nothing is
//! analyzed again. Names come from the project (the user's rename first,
//! then the analysis name), and the user's comments are printed with the
//! instruction they are on.
//!
//! The listing is decoded, named and written in pieces, so that its memory
//! does not grow with its length. Its header holds the number of rows and
//! where they end, so that is found first, without keeping the rows.

use super::{
    DisasmWriteError, normalize_instruction_limit, remove_range_start_note, stream_mismatch,
};
use crate::commands::common::{
    CliRunError, ProjectImageSource, TargetLoader, load_project_image, map_store_error,
    project_image_source, resolve_project_dir, target_loader,
};
use crate::commands::resolve::{open, resolve_error};
use crate::output;
use damsel_core::{
    Annotation, BinaryImage, DecodedInstruction, DisassemblyLimit, DisassemblyOptions,
    DisassemblyRequestV2, DisassemblyTarget, Reference,
};
use damsel_macho::{AnnotationIndex, disassemble_v2_with_index};
use damsel_project::StoreHandle;
use damsel_project::nav::resolve::{NameSpace, Resolver, bound_range};
use std::collections::{BTreeMap, HashMap};
use std::io;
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

/// The most addresses whose names are remembered at one time.
const NAMES_REMEMBERED: usize = 1 << 16;

/// The names of the functions of a project: the user's rename, else the
/// analysis name, as the resolver has them. An address is asked once while
/// it is remembered; the remembered ones are let go each time they reach
/// `NAMES_REMEMBERED`, so a listing of any length holds a bounded number.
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
        if self.known.len() >= NAMES_REMEMBERED {
            self.known.clear();
        }
        self.known.insert(address, name.clone());
        Ok(name)
    }
}

/// The user's comments by the address they are on.
pub(crate) fn user_comments(
    store: &StoreHandle,
    resolver: &Resolver<'_>,
) -> Result<BTreeMap<u64, Vec<String>>, CliRunError> {
    let rows: Vec<(String, String, String)> = match resolver.read_index(|index| index.annotations())
    {
        Some(rows) => rows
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
                .map_err(|error| resolve_error(error, true, place))?;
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
                .map_err(|error| resolve_error(error, false, place))?;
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
    let window = Window {
        start,
        window_bytes,
        count,
        include_annotations,
    };

    // What the header says comes first and needs the whole window: how
    // many rows there are, where they end and why. It is found without
    // keeping the rows (see `Listing`), so that what follows can write them
    // as it decodes them.
    let rows = piece_rows();
    let mut listing = match &target {
        Target::MachO(image) => Listing::macho(image, &window, rows)?,
        Target::Elf(image) => Listing::elf(image, &window, rows)?,
    };
    let header = listing.header.clone();

    let stopped = match default_stop {
        Some(DefaultStop::FunctionEnd(label)) => Some(output::ProjectStop {
            key: "function_end",
            text: format!("stopped at the end of {label}"),
        }),
        Some(DefaultStop::Count) if header.instruction_count == DEFAULT_COUNT => {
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
        _ => header.target.clone(),
    };
    let view = output::DisassemblyView {
        target: &shown_target,
        start_address: header.start_address,
        bytes_len: header.bytes_len,
        decoded_bytes: header.decoded_bytes,
        end_address: header.end_address,
        instruction_count: header.instruction_count,
        stop_reason: header.stop_reason.clone(),
        window_end: header.window_end,
        instructions: &[],
        analysis: None,
    };
    let frame = output::ProjectDisassemblyFrame::new(
        &view,
        header.instruction_count > 0,
        stopped.as_ref(),
        render_options,
        output_settings,
    );

    // Names and comments of the project.
    let comments = if include_annotations {
        user_comments(&store, &resolver)?
    } else {
        BTreeMap::new()
    };
    let mut notes = Notes {
        include_annotations,
        start,
        function_label,
        comments,
        names: FunctionNames::new(&resolver),
    };

    // What is already written stays written when a later piece fails; the
    // error is reported after it is flushed.
    output::with_buffered_stdout(
        |out| match write_listing(out, &frame, &mut listing, &mut notes) {
            Ok(()) => Ok(Ok(())),
            Err(DisasmWriteError::Command(error)) => Ok(Err(error)),
            Err(DisasmWriteError::Write(error)) => Err(error),
        },
    )
}

/// Rows decoded, named and written per piece of a listing.
const PIECE_ROWS: usize = 2048;

/// The rows per piece. In a debug build `DAMSEL_DEBUG_PIECE_ROWS` sets it,
/// so that a test can cut a short listing into many pieces; a release build
/// has none. The bytes written do not depend on it.
fn piece_rows() -> usize {
    #[cfg(debug_assertions)]
    if let Some(rows) = std::env::var("DAMSEL_DEBUG_PIECE_ROWS")
        .ok()
        .and_then(|text| text.parse::<usize>().ok())
        .filter(|rows| *rows > 0)
    {
        return rows;
    }
    PIECE_ROWS
}

/// The window of a listing: where it starts and how much of it to list.
struct Window {
    start: u64,
    /// The size of the function in bytes, where the listing is of one.
    window_bytes: Option<usize>,
    /// The most instructions to list.
    count: Option<usize>,
    include_annotations: bool,
}

/// What the header of a listing says.
#[derive(Debug, Clone)]
struct Header {
    target: String,
    start_address: u64,
    bytes_len: usize,
    decoded_bytes: usize,
    end_address: u64,
    instruction_count: usize,
    stop_reason: String,
    window_end: Option<u64>,
}

/// The rows of one piece of a listing and, for a machine with
/// instructions of varying length, the bytes of each instruction.
struct Piece {
    instructions: Vec<DecodedInstruction>,
    encodings: Option<Vec<Vec<u8>>>,
}

/// The most bytes one instruction takes in any machine of an ELF image.
const MAX_INSTRUCTION_BYTES: usize = 15;
/// How much code `--at` lists without `--count` where no executable range
/// holds the address.
const UNBOUNDED_WINDOW: usize = 4096;
/// The size of an arm64 instruction.
const ARM64_WORD: u64 = 4;

/// A listing cut into pieces: the header, found before any row is kept, and
/// the pieces in address order.
///
/// Nothing in a row depends on the rows around it: an instruction is
/// decoded on its own, a name or a comment belongs to its address, and the
/// one note that depends on where a window starts is taken off every piece.
/// So the pieces, written one after another, are the listing decoded as one
/// window.
struct Listing<'a> {
    header: Header,
    pieces: Pieces<'a>,
}

enum Pieces<'a> {
    MachO(Box<MachoPieces<'a>>),
    Elf(ElfPieces<'a>),
}

impl Pieces<'_> {
    /// The next piece, or `None` at the end of the window.
    fn next(&mut self) -> Result<Option<Piece>, CliRunError> {
        match self {
            Self::MachO(pieces) => pieces.next(),
            Self::Elf(pieces) => pieces.next(),
        }
    }
}

impl<'a> Listing<'a> {
    /// The listing of a Mach-O window. Its instructions are 4-byte words,
    /// so where the pieces end is known without decoding; the header is
    /// what the decoder says of the last piece, asked as if the window
    /// started there, plus the rows of the pieces before it.
    fn macho(image: &'a BinaryImage, window: &Window, rows: usize) -> Result<Self, CliRunError> {
        let start = window.start;
        let limit = match (window.window_bytes, window.count) {
            (Some(bytes), _) => DisassemblyLimit::Bytes(bytes),
            (None, Some(count)) => DisassemblyLimit::Instructions(count),
            (None, None) => DisassemblyLimit::Unlimited,
        };
        let window_end = window
            .window_bytes
            .map(|bytes| start.saturating_add(bytes as u64));
        let section = image.containing_section(start).ok_or_else(|| {
            CliRunError::command(
                "address_not_mapped",
                format!("address {start:#x} is not mapped"),
            )
        })?;
        let available = section
            .address
            .saturating_add(section.size)
            .saturating_sub(start);
        let wanted = match limit {
            DisassemblyLimit::Instructions(count) => (count as u64).saturating_mul(ARM64_WORD),
            DisassemblyLimit::Bytes(bytes) => bytes as u64,
            DisassemblyLimit::Unlimited => available,
        };
        let end = start + wanted.min(available);
        let piece_bytes = (rows as u64).saturating_mul(ARM64_WORD);
        // Pieces count whole words, so that the last one always holds an
        // instruction; bytes left over after the last word stay with it.
        let piece_count = ((end - start) / ARM64_WORD).div_ceil(rows as u64);
        // The last piece, and what comes before it.
        let before_rows = piece_count.saturating_sub(1) * rows as u64;
        let last_start = start + before_rows * ARM64_WORD;
        let shifted = match limit {
            DisassemblyLimit::Instructions(count) => {
                DisassemblyLimit::Instructions(count.saturating_sub(before_rows as usize))
            }
            DisassemblyLimit::Bytes(bytes) => {
                DisassemblyLimit::Bytes(bytes.saturating_sub((before_rows * ARM64_WORD) as usize))
            }
            DisassemblyLimit::Unlimited => DisassemblyLimit::Unlimited,
        };
        let index = AnnotationIndex::build(image);
        let tail = disassemble_v2_with_index(
            image,
            &index,
            &DisassemblyRequestV2 {
                target: DisassemblyTarget::Address(last_start),
                range: window_end.map(|end| last_start..end),
                limit: shifted,
                options: DisassemblyOptions {
                    include_annotations: false,
                    include_value_flow: false,
                },
            },
        )
        .map_err(super::map_disasm_error)?;
        let instruction_count = before_rows as usize + tail.instruction_count;
        let end_address = tail.end_address;
        let spanned = if instruction_count > 0 {
            usize::try_from(end_address - start).unwrap_or(0)
        } else {
            0
        };
        let header = Header {
            target: format!("{start:#x}"),
            start_address: start,
            bytes_len: match window_end {
                Some(end) => usize::try_from(end.saturating_sub(start)).unwrap_or(0),
                None => spanned,
            },
            decoded_bytes: spanned,
            end_address,
            instruction_count,
            stop_reason: format!("{:?}", tail.stop_reason),
            window_end,
        };
        Ok(Self {
            header,
            pieces: Pieces::MachO(Box::new(MachoPieces {
                image,
                index,
                position: start,
                end,
                piece_bytes,
                include_annotations: window.include_annotations,
            })),
        })
    }

    /// The listing of an ELF window. Instructions have a length of their
    /// own in some machines, so the window is decoded once without keeping
    /// the rows to find the header.
    fn elf(
        image: &'a damsel_elf::ElfImage,
        window: &Window,
        rows: usize,
    ) -> Result<Self, CliRunError> {
        let start = window.start;
        let range_end = image
            .executable_ranges()
            .into_iter()
            .find(|(from, end)| (*from..*end).contains(&start))
            .map(|(_, end)| end);
        let room = range_end.map_or(UNBOUNDED_WINDOW, |end| {
            usize::try_from(end - start).unwrap_or(usize::MAX)
        });
        let want = match (window.window_bytes, window.count) {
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
        let piece_bytes = rows.saturating_mul(4).max(1);
        let mut scan = ElfPieces {
            image,
            bytes,
            start,
            offset: 0,
            left: window.count,
            piece_bytes,
            include_annotations: window.include_annotations,
            names: None,
        };
        let mut instruction_count = 0;
        let mut end_address = start;
        while let Some(piece) = scan.next()? {
            instruction_count += piece.instructions.len();
            if let Some(last) = piece.instructions.last() {
                end_address = last.address + u64::from(last.size);
            }
        }
        let spanned = usize::try_from(end_address - start).unwrap_or(0);
        let header = Header {
            target: format!("{start:#x}"),
            start_address: start,
            bytes_len: spanned,
            decoded_bytes: spanned,
            end_address,
            instruction_count,
            stop_reason: if window.count == Some(instruction_count) {
                "InstructionLimitReached"
            } else {
                "TargetRangeEnd"
            }
            .to_string(),
            window_end: window
                .window_bytes
                .map(|len| start.saturating_add(len as u64)),
        };
        // The second pass names the targets of calls and branches, and
        // keeps the bytes of each instruction.
        let names = image.target_names();
        Ok(Self {
            header,
            pieces: Pieces::Elf(ElfPieces {
                offset: 0,
                left: window.count,
                names: Some(names),
                ..scan
            }),
        })
    }
}

/// The pieces of a Mach-O window, decoded and annotated from one index.
struct MachoPieces<'a> {
    image: &'a BinaryImage,
    index: AnnotationIndex<'a>,
    /// Where the next piece starts.
    position: u64,
    /// Where the window ends.
    end: u64,
    piece_bytes: u64,
    include_annotations: bool,
}

impl MachoPieces<'_> {
    fn next(&mut self) -> Result<Option<Piece>, CliRunError> {
        if self.position >= self.end {
            return Ok(None);
        }
        let from = self.position;
        let to = from.saturating_add(self.piece_bytes).min(self.end);
        let result = disassemble_v2_with_index(
            self.image,
            &self.index,
            &DisassemblyRequestV2 {
                target: DisassemblyTarget::Address(from),
                range: Some(from..to),
                limit: DisassemblyLimit::Bytes(usize::try_from(to - from).unwrap_or(usize::MAX)),
                options: DisassemblyOptions {
                    include_annotations: self.include_annotations,
                    include_value_flow: false,
                },
            },
        )
        .map_err(super::map_disasm_error)?;
        let mut instructions = result.instructions;
        // Every word is one row, a word that does not decode included.
        let expected = usize::try_from((to - from) / ARM64_WORD).unwrap_or(0);
        if instructions.len() != expected
            || instructions
                .first()
                .is_some_and(|first| first.address != from)
        {
            return Err(stream_mismatch(format!(
                "the piece for {from:#x}..{to:#x} holds {} instructions, expected {expected}",
                instructions.len()
            )));
        }
        remove_range_start_note(&mut instructions);
        self.position = to;
        Ok(Some(Piece {
            instructions,
            encodings: None,
        }))
    }
}

/// The pieces of an ELF window, decoded with the decoder of the file's
/// machine. A piece takes the bytes of its range and a few more, so that an
/// instruction that starts in the range is whole, and the next piece
/// starts where the last instruction of this one ends.
struct ElfPieces<'a> {
    image: &'a damsel_elf::ElfImage,
    /// The bytes of the window.
    bytes: &'a [u8],
    start: u64,
    /// Where the next piece starts, in `bytes`.
    offset: usize,
    /// How many rows may still be listed, where the window has a count.
    left: Option<usize>,
    piece_bytes: usize,
    include_annotations: bool,
    /// The names of the targets of calls and branches; `None` in the pass
    /// that only counts.
    names: Option<damsel_elf::ElfTargetNames<'a>>,
}

impl ElfPieces<'_> {
    fn next(&mut self) -> Result<Option<Piece>, CliRunError> {
        if self.offset >= self.bytes.len() || self.left == Some(0) {
            return Ok(None);
        }
        let range_end = self.offset.saturating_add(self.piece_bytes);
        let slice_end = range_end
            .saturating_add(MAX_INSTRUCTION_BYTES)
            .min(self.bytes.len());
        let address = self.start + self.offset as u64;
        let mut instructions = self
            .image
            .decode(&self.bytes[self.offset..slice_end], address)
            .map_err(|error| {
                CliRunError::command("decode_error", format!("decode error: {error}"))
            })?;
        if slice_end < self.bytes.len() {
            // What starts in the range; the rest is the next piece's.
            let limit = self.start + range_end as u64;
            let keep = instructions.partition_point(|instruction| instruction.address < limit);
            instructions.truncate(keep);
        }
        if let Some(left) = self.left {
            instructions.truncate(left);
            self.left = Some(left - instructions.len());
        }
        let Some(last) = instructions.last() else {
            return Ok(None);
        };
        self.offset = usize::try_from(last.address + u64::from(last.size) - self.start)
            .unwrap_or(self.bytes.len());
        let Some(names) = &self.names else {
            return Ok(Some(Piece {
                instructions,
                encodings: None,
            }));
        };
        names.annotate(&mut instructions);
        if !self.include_annotations {
            for instruction in &mut instructions {
                instruction.annotations.clear();
            }
        }
        remove_range_start_note(&mut instructions);
        // An x86_64 instruction has no opcode word: its bytes are its encoding.
        let encodings = (self.image.architecture == damsel_core::Architecture::X86_64).then(|| {
            instructions
                .iter()
                .map(|instruction| {
                    let from = usize::try_from(instruction.address - self.start).unwrap_or(0);
                    let end = from.saturating_add(usize::from(instruction.size));
                    self.bytes.get(from..end).unwrap_or_default().to_vec()
                })
                .collect()
        });
        Ok(Some(Piece {
            instructions,
            encodings,
        }))
    }
}

/// What a project adds to the rows of its listing.
struct Notes<'a> {
    include_annotations: bool,
    /// The start of the window.
    start: u64,
    /// The name of the function the listing is of, for a start with none.
    function_label: Option<String>,
    comments: BTreeMap<u64, Vec<String>>,
    names: FunctionNames<'a>,
}

impl Notes<'_> {
    /// Puts the names of the project on the instructions of `piece` and
    /// gives the note of each row.
    fn apply(&mut self, piece: &mut Piece) -> Result<Vec<output::ProjectRowNote>, CliRunError> {
        let mut notes = vec![output::ProjectRowNote::default(); piece.instructions.len()];
        if self.include_annotations {
            for (instruction, note) in piece.instructions.iter_mut().zip(&mut notes) {
                apply_names(instruction, &mut self.names)?;
                note.label = self.names.at(instruction.address)?;
                if note.label.is_none()
                    && self.function_label.is_some()
                    && instruction.address == self.start
                {
                    note.label = self.function_label.clone();
                }
                note.comments = self
                    .comments
                    .get(&instruction.address)
                    .cloned()
                    .unwrap_or_default();
            }
        }
        if let Some(encodings) = piece.encodings.take() {
            for (note, bytes) in notes.iter_mut().zip(encodings) {
                note.bytes = Some(bytes);
            }
        }
        Ok(notes)
    }
}

/// Writes the listing: the header once the first piece is ready (a request
/// that fails there writes nothing), then each piece with its names and
/// comments, then the footer. A piece that fails leaves the pieces before
/// it written. A listing that does not hold the rows its header says is
/// such a failure.
fn write_listing(
    out: &mut impl io::Write,
    frame: &output::ProjectDisassemblyFrame,
    listing: &mut Listing<'_>,
    notes: &mut Notes<'_>,
) -> Result<(), DisasmWriteError> {
    let expected = listing.header.instruction_count;
    let mut written = 0;
    if expected == 0 {
        frame.write_header(out)?;
    }
    while written < expected {
        let Some(mut piece) = listing.pieces.next()? else {
            break;
        };
        let row_notes = notes.apply(&mut piece)?;
        if written == 0 {
            frame.write_header(out)?;
        }
        frame.write_rows(out, &piece.instructions, &row_notes, written == 0)?;
        written += piece.instructions.len();
    }
    if written != expected {
        return Err(stream_mismatch(format!(
            "{written} instructions were written, the header says {expected}"
        ))
        .into());
    }
    frame.write_footer(out)?;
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
