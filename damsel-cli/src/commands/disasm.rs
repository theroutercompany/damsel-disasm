use super::common::{
    CliRunError, contains_case_insensitive, load_image, map_macho_error, parse_address,
};
use crate::output;
use clap::{ArgGroup, Args, ValueEnum};
use damsel_core::{
    Annotation, Architecture, BinaryImage, DecodedInstruction, DisassemblyAnalysis,
    DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2, DisassemblyStopReason,
    DisassemblyTarget, ObjcMethodRecord, Symbol, SymbolKind,
};
use damsel_macho::{
    AnnotationIndex, AnnotationTables, analyze_disassembly_with_image, disassemble_v2,
    disassemble_v2_with_index, disassemble_v2_with_tables,
};
use std::collections::BTreeMap;
use std::io;
use std::ops::Range;
use std::path::PathBuf;
use std::process::Command as ProcessCommand;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum ObjcMethodKindArg {
    Instance,
    Class,
}

impl ObjcMethodKindArg {
    pub(crate) fn is_class_method(self) -> bool {
        matches!(self, Self::Class)
    }
}

#[derive(Debug, Args)]
#[group(id = "Disasm")]
#[command(group(
    ArgGroup::new("target")
        .args([
            "symbol",
            "swift_symbol",
            "addr",
            "section",
            "objc_selector",
            "function",
            "at"
        ])
        .required(true)
))]
#[command(
    about = "Disassemble part of a Mach-O file, or a function of an analyzed project",
    after_help = "On a binary file the target is --symbol, --swift-symbol, --addr, --section or --objc-selector.\n\nOn a project (a project directory, or a binary that has been analyzed, with --function or --at) the target is --function <place> or --at <place>, where <place> is anything `damsel resolve` takes. The bytes are those of the analyzed binary as it is on disk now, decoded at the function's recorded start and length. A renamed function shows its new name as the label and as the target of calls and branches, and a comment on an address is printed before its instruction; --no-annotations gives the plain listing. ELF projects are decoded with the decoder of the file's machine. `--at` without `--count` lists to the end of the function that holds the place (its recorded bound); where no function holds it, 256 instructions; the listing then ends with a line saying why it stopped, and JSON has `stopped` (`function_end` or `default_count`). With `--count N`, N is 1 to 1000000. An address that is not in an executable section is a `decode_error`. On x86_64 the encoding column shows the bytes of each instruction.\n\nExamples:\n  damsel disasm app --symbol _main --count 20\n  damsel disasm app.damsel --function main_entry\n  damsel disasm app.damsel --at main_entry+0x10 --count 8"
)]
pub(crate) struct DisasmArgs {
    path: PathBuf,
    #[arg(long)]
    symbol: Option<String>,
    #[arg(long = "swift-symbol")]
    swift_symbol: Option<String>,
    #[arg(long, value_parser = parse_address)]
    addr: Option<u64>,
    #[arg(long)]
    section: Option<String>,
    #[arg(long = "objc-owner", requires = "objc_selector")]
    objc_owner: Option<String>,
    #[arg(long = "objc-selector", requires = "objc_owner")]
    objc_selector: Option<String>,
    #[arg(long = "objc-method-kind", value_enum, requires = "objc_selector")]
    objc_method_kind: Option<ObjcMethodKindArg>,
    #[arg(
        long,
        allow_hyphen_values = true,
        value_name = "PLACE",
        help = "Project: the whole function that holds PLACE (e.g. --function main_entry)"
    )]
    function: Option<String>,
    #[arg(
        long,
        allow_hyphen_values = true,
        value_name = "PLACE",
        help = "Project: --count N instructions (1 to 1000000) from PLACE; without it to the end of its function, else 256 (e.g. --at 0x1f00 --count 8)"
    )]
    at: Option<String>,
    #[arg(long)]
    count: Option<usize>,
    #[arg(long)]
    limit: Option<usize>,
    #[arg(long)]
    bytes: Option<usize>,
    #[arg(long, value_parser = parse_address)]
    from: Option<u64>,
    #[arg(long, value_parser = parse_address)]
    to: Option<u64>,
    #[arg(long)]
    no_annotations: bool,
    #[arg(long)]
    show_references: bool,
    #[arg(long)]
    show_values: bool,
    #[arg(long, alias = "summary")]
    analysis: bool,
}

pub(crate) fn handle_disasm(
    args: DisasmArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let DisasmArgs {
        path,
        symbol,
        swift_symbol,
        addr,
        section,
        objc_owner,
        objc_selector,
        objc_method_kind,
        function,
        at,
        count,
        limit,
        bytes,
        from,
        to,
        no_annotations,
        show_references,
        show_values,
        analysis,
    } = args;
    let project_flags = function.is_some() || at.is_some();
    if let Some(project_dir) = project::project_dir_for(&path, project_flags)? {
        let file_flags = project::FileFlags {
            symbol: symbol.is_some(),
            swift_symbol: swift_symbol.is_some(),
            addr: addr.is_some(),
            section: section.is_some(),
            objc: objc_selector.is_some(),
            bytes: bytes.is_some(),
            from: from.is_some(),
            to: to.is_some(),
            show_values,
            analysis,
        };
        return project::handle_project_disasm(
            project::ProjectRequest {
                project_dir,
                function,
                at,
                count,
                limit,
                no_annotations,
                show_references,
                file_flags,
            },
            output_settings,
        );
    }
    let image = load_image(path)?;
    let request = DisasmRequest {
        target: DisasmFlagArgs {
            symbol,
            swift_symbol,
            addr,
            section,
            objc_owner,
            objc_selector,
            objc_method_kind,
            count,
            limit,
            bytes,
            from,
            to,
        },
        no_annotations,
        show_references,
        show_values,
        analysis,
    };
    let listing = output::with_buffered_stdout(|out| {
        match write_disasm(
            out,
            &image,
            request,
            output_settings,
            StreamTuning::for_host(),
        ) {
            Ok(listing) => Ok(Ok(listing)),
            // What is already written is flushed before the error is
            // reported.
            Err(DisasmWriteError::Command(error)) => Ok(Err(error)),
            Err(DisasmWriteError::Write(error)) => Err(error),
        }
    })?;
    // The analysis block of the text output prints with `println!`; the
    // lines before it have been flushed by then.
    if let DisasmListing::WholeWindow {
        text_analysis: Some(analysis),
    } = &listing
    {
        output::print_disassembly_analysis_text(analysis);
    }
    Ok(())
}

pub(crate) mod project;

/// One `disasm` request for a loaded image.
struct DisasmRequest {
    target: DisasmFlagArgs,
    no_annotations: bool,
    show_references: bool,
    show_values: bool,
    analysis: bool,
}

/// How a listing was produced.
enum DisasmListing {
    /// Decoded and written chunk by chunk.
    Streamed,
    /// Decoded as one window and then written. `text_analysis` is the
    /// analysis block that the caller still has to print: the text output
    /// prints it after the lines, the JSON output holds it already.
    WholeWindow {
        text_analysis: Option<Box<DisassemblyAnalysis>>,
    },
}

/// Why a listing was not written to its end.
#[derive(Debug)]
enum DisasmWriteError {
    /// The request failed. On the streamed path this can happen after rows
    /// were written; they stay written.
    Command(CliRunError),
    /// The writer failed.
    Write(io::Error),
}

impl From<CliRunError> for DisasmWriteError {
    fn from(error: CliRunError) -> Self {
        Self::Command(error)
    }
}

impl From<io::Error> for DisasmWriteError {
    fn from(error: io::Error) -> Self {
        Self::Write(error)
    }
}

/// Writes the answer to `request`, except the analysis block of the text
/// output (see [`DisasmListing::WholeWindow`]).
///
/// A whole section without value flow and analysis is streamed (see
/// [`SectionStream`]). Every other request is decoded as one window.
fn write_disasm(
    out: &mut impl io::Write,
    image: &BinaryImage,
    request: DisasmRequest,
    output_settings: &output::OutputSettings,
    tuning: StreamTuning,
) -> Result<DisasmListing, DisasmWriteError> {
    let DisasmRequest {
        target,
        no_annotations,
        show_references,
        show_values,
        analysis,
    } = request;
    let include_annotations = !no_annotations;
    let include_value_flow = show_values || analysis;
    let render_options = output::DisassemblyRenderOptions {
        include_annotations,
        include_references: show_references,
        include_values: show_values,
    };
    let plan = plan_disassembly(image, target)?;

    if let Some(stream) = SectionStream::for_plan(image, &plan, include_value_flow) {
        // One index for all chunks; building it is the cost of a pass over
        // the symbols and imports of the image.
        let index = AnnotationIndex::build(image);
        let decode = section_decoder(image, &index, &stream.section_name, include_annotations);
        stream.write(out, &decode, render_options, output_settings, tuning)?;
        return Ok(DisasmListing::Streamed);
    }

    let execution = execute_plan(image, None, plan, include_annotations, include_value_flow)?;
    let analysis = analysis.then(|| {
        analyze_disassembly_with_image(
            image,
            execution.target.clone(),
            execution.start_address,
            execution.end_address,
            &execution.instructions,
        )
    });
    let view = match &analysis {
        Some(analysis) => execution.view_with_analysis(analysis),
        None => execution.view(),
    };
    output::write_disassembly(out, &view, render_options, output_settings)?;
    Ok(DisasmListing::WholeWindow {
        text_analysis: analysis
            .filter(|_| output_settings.format == output::OutputFormat::Text)
            .map(Box::new),
    })
}

/// Instructions per chunk of a streamed listing: 4 KiB of code. The decoder
/// keeps about 2 KiB of working memory per instruction of the window it is
/// given, so this bounds a worker at a few MiB.
const STREAM_CHUNK_INSTRUCTIONS: usize = 1024;

/// The most threads a streamed listing uses.
const STREAM_MAX_WORKERS: usize = 8;

/// An arm64 instruction is one 4-byte word.
const ARM64_INSTRUCTION_BYTES: usize = 4;

/// The note the decoder puts on the first instruction of the window it is
/// given.
const RANGE_START_NOTE: &str = "range start";

/// How a streamed listing is cut into chunks and spread over threads. The
/// bytes written do not depend on it.
#[derive(Debug, Clone, Copy)]
struct StreamTuning {
    /// Instructions per chunk; at least 1.
    chunk_instructions: usize,
    /// Chunks decoded and rendered at the same time; at least 1.
    workers: usize,
}

impl StreamTuning {
    fn for_host() -> Self {
        Self {
            chunk_instructions: STREAM_CHUNK_INSTRUCTIONS,
            workers: std::thread::available_parallelism()
                .map_or(1, usize::from)
                .min(STREAM_MAX_WORKERS),
        }
    }
}

/// Decodes and annotates the instructions in an address range of the
/// section. The range starts and ends on an instruction boundary.
type ChunkDecoder<'a> =
    dyn Fn(Range<u64>) -> Result<Vec<DecodedInstruction>, CliRunError> + Sync + 'a;

/// The decoder of a streamed listing: the instructions of `section_name` in
/// an address range, annotated from `index`.
fn section_decoder<'a>(
    image: &'a BinaryImage,
    index: &'a AnnotationIndex<'_>,
    section_name: &'a str,
    include_annotations: bool,
) -> impl Fn(Range<u64>) -> Result<Vec<DecodedInstruction>, CliRunError> + Sync + 'a {
    move |addresses| {
        disassemble_v2_with_index(
            image,
            index,
            &DisassemblyRequestV2 {
                target: DisassemblyTarget::Section(section_name.to_string()),
                range: Some(addresses),
                limit: DisassemblyLimit::Unlimited,
                options: DisassemblyOptions {
                    include_annotations,
                    include_value_flow: false,
                },
            },
        )
        .map(|result| result.instructions)
        .map_err(map_disasm_error)
    }
}

/// One chunk of a streamed listing, ready to be written.
struct RenderedChunk {
    bytes: Vec<u8>,
    rows: usize,
}

/// A listing of a whole arm64 section that is decoded, annotated, rendered
/// and written chunk by chunk, so that its memory use does not grow with the
/// section.
///
/// This is possible because nothing in such a listing depends on more than
/// one instruction. An arm64 instruction is one 4-byte word and decodes on
/// its own, a word that does not decode becomes one `.inst` row, and an
/// annotation is derived from its instruction and the image. The one
/// exception is the note on the first instruction of a decoded window, which
/// `write` takes off every chunk but the first.
///
/// The header is printed before the rows and holds their count and extent.
/// Here they follow from the length of the section; `write` checks every
/// chunk against them.
#[derive(Debug)]
struct SectionStream {
    /// The section as the request named it.
    section_name: String,
    /// The target the header shows.
    target: String,
    start_address: u64,
    instruction_count: usize,
    stop_reason: DisassemblyStopReason,
}

impl SectionStream {
    /// The stream for `plan`, or `None` for a request that has to be decoded
    /// as one window.
    fn for_plan(image: &BinaryImage, plan: &DisasmPlan, include_value_flow: bool) -> Option<Self> {
        // Value flow carries register state from one instruction to the
        // next, and the analysis reads the whole window.
        if include_value_flow {
            return None;
        }
        // A whole section only. A limit or a window is resolved by the
        // decoder, which also decides the stop reason for it.
        let DisassemblyTarget::Section(section_name) = &plan.decode_target else {
            return None;
        };
        if plan.limit.is_some()
            || plan.max_instructions.is_some()
            || plan.window_end.is_some()
            || plan.display_target.is_some()
        {
            return None;
        }
        // Fixed-size instructions only: a chunk must start on an instruction
        // boundary without decoding what comes before it.
        if !matches!(
            image.architecture(),
            Architecture::Arm64 | Architecture::Arm64e
        ) {
            return None;
        }
        let section = image.section_by_name(section_name)?;
        let data = image.bytes_for_section(section)?;
        if plan.window_start != section.address {
            return None;
        }
        // The chunks are address ranges, so the section must not wrap.
        section.address.checked_add(data.len() as u64)?;

        // One instruction per whole word; a tail of 1 to 3 bytes is not
        // decoded. The stop reasons are the ones the decoder reports for an
        // unlimited section.
        let instruction_count = data.len() / ARM64_INSTRUCTION_BYTES;
        let stop_reason = if data.is_empty() {
            DisassemblyStopReason::InputExhausted
        } else if data.len() % ARM64_INSTRUCTION_BYTES != 0 {
            DisassemblyStopReason::DecodeHalt
        } else {
            DisassemblyStopReason::TargetRangeEnd
        };
        Some(Self {
            section_name: section_name.clone(),
            target: section.full_name(),
            start_address: section.address,
            instruction_count,
            stop_reason,
        })
    }

    /// The header fields. The view has no rows.
    fn view(&self) -> output::DisassemblyView<'_> {
        let decoded_bytes = self.instruction_count * ARM64_INSTRUCTION_BYTES;
        output::DisassemblyView {
            target: &self.target,
            start_address: self.start_address,
            bytes_len: decoded_bytes,
            decoded_bytes,
            end_address: self.address_of_row(self.instruction_count),
            instruction_count: self.instruction_count,
            stop_reason: format!("{:?}", self.stop_reason),
            window_end: None,
            instructions: &[],
            analysis: None,
        }
    }

    fn address_of_row(&self, row: usize) -> u64 {
        self.start_address + (row * ARM64_INSTRUCTION_BYTES) as u64
    }

    /// Writes the listing: the header, the rows of every chunk in address
    /// order, the footer.
    ///
    /// The chunks are decoded and rendered `tuning.workers` at a time, each
    /// on its own thread, and written by the calling thread once all chunks
    /// of the round are there. No other thread runs while this one writes,
    /// so a failed write ends the listing as it does without threads.
    ///
    /// The header is written after the first round, so a request that fails
    /// there writes nothing. A failure in a later round leaves the header
    /// and the rows of the rounds before it written and returns the error.
    /// A chunk that does not hold the rows the header implies is such a
    /// failure.
    fn write(
        &self,
        out: &mut impl io::Write,
        decode: &ChunkDecoder<'_>,
        render_options: output::DisassemblyRenderOptions,
        output_settings: &output::OutputSettings,
        tuning: StreamTuning,
    ) -> Result<(), DisasmWriteError> {
        let chunk_instructions = tuning.chunk_instructions.max(1);
        let workers = tuning.workers.max(1);
        // A section without a whole instruction still has one chunk, an
        // empty one: the decoder runs for it as it runs for the section, and
        // reports what it would report there.
        let chunk_count = self.instruction_count.div_ceil(chunk_instructions).max(1);
        let frame = output::DisassemblyFrame::new(
            &self.view(),
            self.instruction_count > 0,
            render_options,
            output_settings,
        );

        let render = |chunk: usize| -> Result<RenderedChunk, DisasmWriteError> {
            let first_row = chunk
                .saturating_mul(chunk_instructions)
                .min(self.instruction_count);
            let end_row = first_row
                .saturating_add(chunk_instructions)
                .min(self.instruction_count);
            let addresses = self.address_of_row(first_row)..self.address_of_row(end_row);
            let mut instructions = decode(addresses.clone())?;
            let starts_as_predicted = instructions
                .first()
                .is_none_or(|first| first.address == addresses.start);
            if instructions.len() != end_row - first_row || !starts_as_predicted {
                return Err(stream_mismatch(format!(
                    "the chunk for {:#x}..{:#x} holds {} instructions{}, expected {}",
                    addresses.start,
                    addresses.end,
                    instructions.len(),
                    instructions
                        .first()
                        .map(|first| format!(" from {:#x}", first.address))
                        .unwrap_or_default(),
                    end_row - first_row,
                ))
                .into());
            }
            if chunk > 0 {
                remove_range_start_note(&mut instructions);
            }
            let mut bytes = Vec::new();
            frame.write_rows(&mut bytes, &instructions, chunk == 0)?;
            Ok(RenderedChunk {
                bytes,
                rows: instructions.len(),
            })
        };

        let mut written_rows = 0;
        let mut next_chunk = 0;
        while next_chunk < chunk_count {
            let round = next_chunk..next_chunk.saturating_add(workers).min(chunk_count);
            // The first error in chunk order; nothing of the round is
            // written then.
            let chunks = in_chunk_order(round.clone(), &render)
                .into_iter()
                .collect::<Result<Vec<_>, _>>()?;
            if next_chunk == 0 {
                frame.write_header(out)?;
            }
            for chunk in &chunks {
                out.write_all(&chunk.bytes)?;
                written_rows += chunk.rows;
            }
            next_chunk = round.end;
        }
        if written_rows != self.instruction_count {
            return Err(stream_mismatch(format!(
                "{written_rows} instructions were written, the header says {}",
                self.instruction_count
            ))
            .into());
        }
        frame.write_footer(out)?;
        Ok(())
    }
}

/// Runs `render` for every chunk of `round`, each on its own thread, and
/// returns the results in chunk order. The calling thread takes the first
/// chunk, so a round of one chunk starts no thread. All threads have ended
/// when this returns.
fn in_chunk_order<T: Send>(round: Range<usize>, render: &(impl Fn(usize) -> T + Sync)) -> Vec<T> {
    enum Pending<'scope, T> {
        Running(std::thread::ScopedJoinHandle<'scope, T>),
        Done(T),
    }

    let Some(first_chunk) = round.clone().next() else {
        return Vec::new();
    };
    std::thread::scope(|scope| {
        let pending: Vec<_> = (first_chunk + 1..round.end)
            .map(|chunk| {
                match std::thread::Builder::new().spawn_scoped(scope, move || render(chunk)) {
                    Ok(handle) => Pending::Running(handle),
                    // No thread to be had: this one does the work.
                    Err(_) => Pending::Done(render(chunk)),
                }
            })
            .collect();
        let mut results = Vec::with_capacity(round.len());
        results.push(render(first_chunk));
        for chunk in pending {
            results.push(match chunk {
                Pending::Running(handle) => match handle.join() {
                    Ok(result) => result,
                    Err(panic) => std::panic::resume_unwind(panic),
                },
                Pending::Done(result) => result,
            });
        }
        results
    })
}

/// Takes the `range start` note off the first of `instructions`. The decoder
/// puts the note before every other annotation of that instruction.
fn remove_range_start_note(instructions: &mut [DecodedInstruction]) {
    if let Some(first) = instructions.first_mut()
        && matches!(first.annotations.first(), Some(Annotation::Note(note)) if note == RANGE_START_NOTE)
    {
        first.annotations.remove(0);
    }
}

fn stream_mismatch(what: String) -> CliRunError {
    CliRunError::command(
        "internal_error",
        format!("the disassembly does not match its header: {what}"),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedObjcMethodTarget {
    address: u64,
    display_target: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ObjcMethodCandidate {
    owner_display: String,
    owner_kind: &'static str,
    selector: String,
    is_class_method: bool,
    address: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedSwiftSymbolTarget {
    address: u64,
    display_target: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SwiftSymbolCandidate {
    mangled: String,
    normalized_mangled: String,
    demangled: Option<String>,
    address: u64,
}

fn resolve_swift_symbol_target(
    image: &BinaryImage,
    query: &str,
) -> Result<ResolvedSwiftSymbolTarget, CliRunError> {
    let mut candidates = swift_symbol_candidates(image);
    let exact_mangled = candidates
        .iter()
        .filter(|candidate| candidate.mangled == query || candidate.normalized_mangled == query)
        .cloned()
        .collect::<Vec<_>>();
    if !exact_mangled.is_empty() || swift_mangled_payload(query).is_some() {
        return swift_symbol_match(query, exact_mangled);
    }

    if candidates.is_empty() {
        return Err(CliRunError::command(
            "swift_symbol_not_found",
            format!("Swift symbol not found: {query}"),
        ));
    }

    let mangled_symbols = candidates
        .iter()
        .map(|candidate| candidate.mangled.clone())
        .collect::<Vec<_>>();
    let demangled = demangle_swift_symbols(&mangled_symbols)?;
    for candidate in &mut candidates {
        candidate.demangled = demangled.get(&candidate.mangled).cloned();
    }

    let exact_demangled = candidates
        .iter()
        .filter(|candidate| candidate.demangled.as_deref() == Some(query))
        .cloned()
        .collect::<Vec<_>>();
    if !exact_demangled.is_empty() {
        return swift_symbol_match(query, exact_demangled);
    }

    let partial_demangled = candidates
        .into_iter()
        .filter(|candidate| {
            candidate
                .demangled
                .as_deref()
                .is_some_and(|value| contains_case_insensitive(value, query))
        })
        .collect::<Vec<_>>();
    swift_symbol_match(query, partial_demangled)
}

fn swift_symbol_match(
    query: &str,
    mut matches: Vec<SwiftSymbolCandidate>,
) -> Result<ResolvedSwiftSymbolTarget, CliRunError> {
    matches.sort_by(|left, right| {
        (
            left.demangled.as_deref().unwrap_or(""),
            left.mangled.as_str(),
            left.address,
        )
            .cmp(&(
                right.demangled.as_deref().unwrap_or(""),
                right.mangled.as_str(),
                right.address,
            ))
    });
    matches.dedup_by(|left, right| {
        left.address == right.address
            && left.mangled == right.mangled
            && left.demangled == right.demangled
    });

    match matches.as_slice() {
        [] => Err(CliRunError::command(
            "swift_symbol_not_found",
            format!("Swift symbol not found: {query}"),
        )),
        [candidate] => Ok(ResolvedSwiftSymbolTarget {
            address: candidate.address,
            display_target: format!(
                "swift:{}",
                candidate.demangled.as_deref().unwrap_or(&candidate.mangled)
            ),
        }),
        _ => Err(CliRunError::command(
            "swift_symbol_ambiguous",
            format!("Swift symbol is ambiguous: {query}"),
        )),
    }
}

fn swift_symbol_candidates(image: &BinaryImage) -> Vec<SwiftSymbolCandidate> {
    let mut candidates = image
        .symbols()
        .iter()
        .filter(|symbol| symbol.defined && is_executable_symbol(image, symbol))
        .filter_map(|symbol| {
            let normalized_mangled = swift_mangled_payload(&symbol.name)?.to_string();
            Some(SwiftSymbolCandidate {
                mangled: symbol.name.clone(),
                normalized_mangled,
                demangled: None,
                address: symbol.address,
            })
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| {
        (left.address, left.mangled.as_str()).cmp(&(right.address, right.mangled.as_str()))
    });
    candidates
        .dedup_by(|left, right| left.address == right.address && left.mangled == right.mangled);
    candidates
}

fn is_executable_symbol(image: &BinaryImage, symbol: &Symbol) -> bool {
    matches!(symbol.kind, SymbolKind::Text | SymbolKind::Label)
        || image
            .containing_section(symbol.address)
            .is_some_and(|section| section.executable)
}

fn swift_mangled_payload(name: &str) -> Option<&str> {
    let trimmed = name.strip_prefix('_').unwrap_or(name);
    ["$s", "$S", "$e", "$E", "$T", "_T"]
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
        .then_some(trimmed)
}

fn demangle_swift_symbols(symbols: &[String]) -> Result<BTreeMap<String, String>, CliRunError> {
    let Some(tool) = resolve_swift_demangle_tool() else {
        return Err(CliRunError::command(
            "swift_demangler_unavailable",
            "Swift demangled-name lookup requires `swift-demangle` or `xcrun --find swift-demangle`",
        ));
    };

    let mut demangled = BTreeMap::new();
    for chunk in symbols.chunks(128) {
        let output = ProcessCommand::new(&tool)
            .args(chunk)
            .output()
            .map_err(|error| {
                CliRunError::command(
                    "swift_demangler_unavailable",
                    format!("failed to run swift demangler: {error}"),
                )
            })?;
        if !output.status.success() {
            return Err(CliRunError::command(
                "swift_demangler_failed",
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        demangled.extend(parse_swift_demangle_output(&String::from_utf8_lossy(
            &output.stdout,
        )));
    }
    Ok(demangled)
}

fn resolve_swift_demangle_tool() -> Option<PathBuf> {
    if ProcessCommand::new("swift-demangle")
        .arg("--help")
        .output()
        .is_ok()
    {
        return Some(PathBuf::from("swift-demangle"));
    }

    let output = ProcessCommand::new("xcrun")
        .args(["--find", "swift-demangle"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!path.is_empty()).then_some(PathBuf::from(path))
}

fn parse_swift_demangle_output(output: &str) -> BTreeMap<String, String> {
    output
        .lines()
        .filter_map(|line| {
            let (mangled, demangled) = line.split_once(" ---> ")?;
            Some((mangled.to_string(), demangled.to_string()))
        })
        .collect()
}

fn resolve_objc_method_target(
    image: &BinaryImage,
    owner: &str,
    selector: &str,
    is_class_method: Option<bool>,
) -> Result<ResolvedObjcMethodTarget, CliRunError> {
    let objc = image.objc();
    let mut candidates = Vec::new();

    for class_record in &objc.classes {
        if class_record.name.as_deref() == Some(owner) {
            let owner_display = class_record
                .name
                .clone()
                .unwrap_or_else(|| format!("{:#x}", class_record.class_pointer));
            collect_objc_method_candidates(
                &mut candidates,
                owner_display.as_str(),
                "class",
                false,
                &class_record.methods,
                selector,
                is_class_method,
            );
            collect_objc_method_candidates(
                &mut candidates,
                owner_display.as_str(),
                "metaclass",
                true,
                &class_record.class_methods,
                selector,
                is_class_method,
            );
        }
    }

    for category_record in &objc.categories {
        let class_name = category_record.class_name.as_deref();
        let category_name = category_record.name.as_deref();
        let owner_matches = category_name == Some(owner)
            || class_name == Some(owner)
            || class_name
                .zip(category_name)
                .is_some_and(|(class_name, category_name)| {
                    format!("{class_name}({category_name})") == owner
                });
        if owner_matches {
            let owner_display = match (class_name, category_name) {
                (Some(class_name), Some(category_name)) => {
                    format!("{class_name}({category_name})")
                }
                (_, Some(category_name)) => category_name.to_string(),
                _ => format!("{:#x}", category_record.pointer),
            };
            collect_objc_method_candidates(
                &mut candidates,
                owner_display.as_str(),
                "category",
                false,
                &category_record.methods,
                selector,
                is_class_method,
            );
            collect_objc_method_candidates(
                &mut candidates,
                owner_display.as_str(),
                "category-metaclass",
                true,
                &category_record.class_methods,
                selector,
                is_class_method,
            );
        }
    }

    for protocol_record in &objc.protocols {
        if protocol_record.name.as_deref() == Some(owner) {
            let owner_display = protocol_record
                .name
                .clone()
                .unwrap_or_else(|| format!("{:#x}", protocol_record.pointer));
            collect_objc_method_candidates(
                &mut candidates,
                owner_display.as_str(),
                "protocol",
                false,
                &protocol_record.required_instance_methods,
                selector,
                is_class_method,
            );
            collect_objc_method_candidates(
                &mut candidates,
                owner_display.as_str(),
                "protocol",
                true,
                &protocol_record.required_class_methods,
                selector,
                is_class_method,
            );
            collect_objc_method_candidates(
                &mut candidates,
                owner_display.as_str(),
                "protocol",
                false,
                &protocol_record.optional_instance_methods,
                selector,
                is_class_method,
            );
            collect_objc_method_candidates(
                &mut candidates,
                owner_display.as_str(),
                "protocol",
                true,
                &protocol_record.optional_class_methods,
                selector,
                is_class_method,
            );
        }
    }

    candidates.sort_by(|left, right| {
        (
            left.owner_display.as_str(),
            left.owner_kind,
            left.is_class_method,
            left.selector.as_str(),
            left.address,
        )
            .cmp(&(
                right.owner_display.as_str(),
                right.owner_kind,
                right.is_class_method,
                right.selector.as_str(),
                right.address,
            ))
    });
    candidates.dedup();

    match candidates.as_slice() {
        [] => Err(CliRunError::command(
            "objc_method_not_found",
            format!("Objective-C method not found: owner={owner} selector={selector}"),
        )),
        [candidate] => Ok(ResolvedObjcMethodTarget {
            address: candidate.address,
            display_target: format!(
                "objc:{}[{} {}]",
                if candidate.is_class_method { "+" } else { "-" },
                candidate.owner_display,
                candidate.selector
            ),
        }),
        _ => Err(CliRunError::command(
            "objc_method_ambiguous",
            format!(
                "Objective-C method is ambiguous: owner={owner} selector={selector}; refine with `--objc-method-kind`"
            ),
        )),
    }
}

fn collect_objc_method_candidates(
    out: &mut Vec<ObjcMethodCandidate>,
    owner_display: &str,
    owner_kind: &'static str,
    is_class_method: bool,
    methods: &[ObjcMethodRecord],
    selector: &str,
    class_method_filter: Option<bool>,
) {
    if class_method_filter.is_some_and(|expected| expected != is_class_method) {
        return;
    }

    for method in methods {
        if method.selector.as_deref() != Some(selector) {
            continue;
        }
        let Some(address) = method.implementation else {
            continue;
        };
        out.push(ObjcMethodCandidate {
            owner_display: owner_display.to_string(),
            owner_kind,
            selector: selector.to_string(),
            is_class_method,
            address,
        });
    }
}

#[derive(Debug, Clone)]
pub(crate) struct DisasmFlagArgs {
    pub(crate) symbol: Option<String>,
    pub(crate) swift_symbol: Option<String>,
    pub(crate) addr: Option<u64>,
    pub(crate) section: Option<String>,
    pub(crate) objc_owner: Option<String>,
    pub(crate) objc_selector: Option<String>,
    pub(crate) objc_method_kind: Option<ObjcMethodKindArg>,
    pub(crate) count: Option<usize>,
    pub(crate) limit: Option<usize>,
    pub(crate) bytes: Option<usize>,
    pub(crate) from: Option<u64>,
    pub(crate) to: Option<u64>,
}

#[derive(Debug)]
pub(crate) struct DisasmPlan {
    decode_target: DisassemblyTarget,
    display_target: Option<String>,
    max_instructions: Option<usize>,
    limit: Option<DisassemblyLimit>,
    window_start: u64,
    window_end: Option<u64>,
}

#[derive(Debug, Clone)]
pub(crate) struct DisassemblyExecution {
    pub(crate) target: String,
    pub(crate) start_address: u64,
    bytes_len: usize,
    decoded_bytes: usize,
    pub(crate) end_address: u64,
    instruction_count: usize,
    stop_reason: String,
    window_end: Option<u64>,
    pub(crate) instructions: Vec<DecodedInstruction>,
}

impl DisassemblyExecution {
    pub(crate) fn view(&self) -> output::DisassemblyView<'_> {
        output::DisassemblyView {
            target: &self.target,
            start_address: self.start_address,
            bytes_len: self.bytes_len,
            decoded_bytes: self.decoded_bytes,
            end_address: self.end_address,
            instruction_count: self.instruction_count,
            stop_reason: self.stop_reason.clone(),
            window_end: self.window_end,
            instructions: &self.instructions,
            analysis: None,
        }
    }

    pub(crate) fn view_with_analysis<'a>(
        &'a self,
        analysis: &'a DisassemblyAnalysis,
    ) -> output::DisassemblyView<'a> {
        output::DisassemblyView {
            target: &self.target,
            start_address: self.start_address,
            bytes_len: self.bytes_len,
            decoded_bytes: self.decoded_bytes,
            end_address: self.end_address,
            instruction_count: self.instruction_count,
            stop_reason: self.stop_reason.clone(),
            window_end: self.window_end,
            instructions: &self.instructions,
            analysis: Some(analysis),
        }
    }
}

pub(crate) fn plan_disassembly(
    image: &BinaryImage,
    args: DisasmFlagArgs,
) -> Result<DisasmPlan, CliRunError> {
    plan_disassembly_with(image, None, args)
}

/// `plan_disassembly`, with the lookup tables of a server that keeps them
/// with its image: a symbol is found in them, not by a scan of the symbol
/// table.
fn plan_disassembly_with(
    image: &BinaryImage,
    tables: Option<&AnnotationTables>,
    args: DisasmFlagArgs,
) -> Result<DisasmPlan, CliRunError> {
    let instruction_limit = normalize_instruction_limit(args.count, args.limit)?;

    if args.bytes.is_some() && instruction_limit.is_some() {
        return Err(CliRunError::invalid_args(
            "`--bytes` cannot be combined with `--count` or `--limit`",
        ));
    }
    if args.to.is_some() && args.bytes.is_some() {
        return Err(CliRunError::invalid_args(
            "`--to` cannot be combined with `--bytes`",
        ));
    }
    if args.to.is_some() && instruction_limit.is_some() {
        return Err(CliRunError::invalid_args(
            "`--to` cannot be combined with `--count` or `--limit`",
        ));
    }
    if let Some(bytes) = args.bytes
        && bytes == 0
    {
        return Err(CliRunError::invalid_args(
            "`--bytes` must be greater than 0",
        ));
    }

    let (base_target, base_start, display_target) = if let Some(symbol) = args.symbol {
        let symbol_entry = match tables {
            Some(tables) => tables.symbol_by_name(image, &symbol),
            None => image.symbol_by_name(&symbol),
        }
        .ok_or_else(|| CliRunError::command("symbol_not_found", symbol.clone()))?;
        (
            DisassemblyTarget::Symbol(symbol),
            symbol_entry.address,
            None,
        )
    } else if let Some(swift_symbol) = args.swift_symbol {
        let resolved = resolve_swift_symbol_target(image, &swift_symbol)?;
        (
            DisassemblyTarget::Address(resolved.address),
            resolved.address,
            Some(resolved.display_target),
        )
    } else if let Some(addr) = args.addr {
        (DisassemblyTarget::Address(addr), addr, None)
    } else if let Some(selector) = args.objc_selector {
        let owner = args
            .objc_owner
            .expect("objc-owner is required by clap when objc-selector is present");
        let resolved = resolve_objc_method_target(
            image,
            &owner,
            &selector,
            args.objc_method_kind
                .map(ObjcMethodKindArg::is_class_method),
        )?;
        (
            DisassemblyTarget::Address(resolved.address),
            resolved.address,
            Some(resolved.display_target),
        )
    } else {
        let section_name = args.section.expect("section target");
        let section_entry = image
            .section_by_name(&section_name)
            .ok_or_else(|| CliRunError::command("section_not_found", section_name.clone()))?;
        (
            DisassemblyTarget::Section(section_name),
            section_entry.address,
            None,
        )
    };

    if let (Some(addr), Some(from)) = (args.addr, args.from)
        && addr != from
    {
        return Err(CliRunError::invalid_args(
            "`--from` must match `--addr` when both are provided",
        ));
    }

    let window_start = args.from.unwrap_or(base_start);
    if let Some(to) = args.to
        && to <= window_start
    {
        return Err(CliRunError::invalid_args(
            "`--to` must be greater than the decode start",
        ));
    }

    let window_end =
        if let Some(to) = args.to {
            Some(to)
        } else if let Some(bytes) = args.bytes {
            Some(window_start.checked_add(bytes as u64).ok_or_else(|| {
                CliRunError::invalid_args("decode window overflows address space")
            })?)
        } else {
            None
        };

    let max_instructions = if let Some(limit) = instruction_limit {
        Some(limit)
    } else if let Some(end) = window_end {
        let window_bytes = end.saturating_sub(window_start) as usize;
        Some((window_bytes.saturating_add(3)) / 4)
    } else {
        None
    };

    let request_limit = if let Some(limit) = instruction_limit {
        Some(DisassemblyLimit::Instructions(limit))
    } else if let Some(end) = window_end {
        Some(DisassemblyLimit::Bytes(
            end.saturating_sub(window_start) as usize
        ))
    } else {
        None
    };

    let decode_target = if args.from.is_some() {
        DisassemblyTarget::Address(window_start)
    } else {
        base_target
    };

    Ok(DisasmPlan {
        decode_target,
        display_target,
        max_instructions,
        limit: request_limit,
        window_start,
        window_end,
    })
}

pub(crate) fn normalize_instruction_limit(
    count: Option<usize>,
    limit: Option<usize>,
) -> Result<Option<usize>, CliRunError> {
    match (count, limit) {
        (Some(left), Some(right)) if left != right => Err(CliRunError::invalid_args(
            "`--count` and `--limit` cannot differ when both are provided",
        )),
        (Some(0), _) | (_, Some(0)) => Err(CliRunError::invalid_args(
            "instruction limit must be greater than 0",
        )),
        (Some(value), _) => Ok(Some(value)),
        (_, Some(value)) => Ok(Some(value)),
        (None, None) => Ok(None),
    }
}

pub(crate) fn map_disasm_error(error: damsel_macho::MachoError) -> CliRunError {
    map_macho_error(error)
}

pub(crate) fn execute_disassembly(
    image: &BinaryImage,
    args: DisasmFlagArgs,
    include_annotations: bool,
    include_value_flow: bool,
) -> Result<DisassemblyExecution, CliRunError> {
    let disasm_plan = plan_disassembly(image, args)?;
    execute_plan(
        image,
        None,
        disasm_plan,
        include_annotations,
        include_value_flow,
    )
}

/// `execute_disassembly` for a server that keeps the lookup tables of its
/// image (`tables` is built from `image`): neither the plan nor the decode
/// builds them or scans the symbol table for a symbol. The execution is the
/// same.
pub(crate) fn execute_disassembly_with_tables(
    image: &BinaryImage,
    tables: &AnnotationTables,
    args: DisasmFlagArgs,
    include_annotations: bool,
    include_value_flow: bool,
) -> Result<DisassemblyExecution, CliRunError> {
    let disasm_plan = plan_disassembly_with(image, Some(tables), args)?;
    execute_plan(
        image,
        Some(tables),
        disasm_plan,
        include_annotations,
        include_value_flow,
    )
}

/// Decodes the window of `disasm_plan` as a whole.
fn execute_plan(
    image: &BinaryImage,
    tables: Option<&AnnotationTables>,
    disasm_plan: DisasmPlan,
    include_annotations: bool,
    include_value_flow: bool,
) -> Result<DisassemblyExecution, CliRunError> {
    let request_limit = disasm_plan.limit.unwrap_or_else(|| {
        disasm_plan
            .max_instructions
            .map(DisassemblyLimit::Instructions)
            .unwrap_or(DisassemblyLimit::Unlimited)
    });
    let request_range = disasm_plan
        .window_end
        .map(|end| disasm_plan.window_start..end);
    let request = DisassemblyRequestV2 {
        target: disasm_plan.decode_target,
        range: request_range,
        limit: request_limit,
        options: DisassemblyOptions {
            include_annotations,
            include_value_flow,
        },
    };
    let result = match tables {
        Some(tables) => disassemble_v2_with_tables(image, tables, &request),
        None => disassemble_v2(image, &request),
    }
    .map_err(map_disasm_error)?;

    // Rows outside the requested window are dropped where they are; the
    // rows that stay are not copied.
    let mut instructions = result.instructions;
    instructions.retain(|instruction| {
        instruction.address >= disasm_plan.window_start
            && disasm_plan
                .window_end
                .is_none_or(|end| instruction.address < end)
    });
    let bytes_len = match disasm_plan.window_end {
        Some(end) => end.saturating_sub(disasm_plan.window_start) as usize,
        None => infer_bytes_len(disasm_plan.window_start, None, &instructions),
    };
    let end_address = instructions
        .last()
        .map(|instruction| {
            instruction
                .address
                .saturating_add(u64::from(instruction.size))
        })
        .unwrap_or(disasm_plan.window_start);

    Ok(DisassemblyExecution {
        target: disasm_plan.display_target.unwrap_or(result.target),
        start_address: disasm_plan.window_start,
        bytes_len,
        decoded_bytes: result.decoded_bytes,
        end_address,
        instruction_count: instructions.len(),
        stop_reason: format!("{:?}", result.stop_reason),
        window_end: disasm_plan.window_end,
        instructions,
    })
}

pub(crate) fn infer_bytes_len(
    start: u64,
    range_end: Option<u64>,
    instructions: &[DecodedInstruction],
) -> usize {
    if let Some(end) = range_end {
        return end.saturating_sub(start) as usize;
    }
    match instructions.last() {
        Some(last) => last
            .address
            .saturating_add(u64::from(last.size))
            .saturating_sub(start) as usize,
        None => 0,
    }
}

#[cfg(test)]
mod stream_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use damsel_core::{
        Architecture, BinaryFormat, Endianness, ObjcMetadata, Platform, Section, SliceInfo,
    };

    fn synthetic_swift_image(symbols: Vec<Symbol>) -> BinaryImage {
        BinaryImage::from_memory_bytes(
            Some("swift-symbol-test".to_string()),
            BinaryFormat::MachO,
            Architecture::Arm64,
            Endianness::Little,
            None,
            Some(Platform::unknown("macos")),
            SliceInfo {
                offset: 0,
                size: 128,
                is_universal: false,
                cpu_subtype: 0,
            },
            vec![],
            vec![Section {
                segment_name: "__TEXT".to_string(),
                name: "__text".to_string(),
                address: 0x1000,
                size: 128,
                file_offset: Some(0),
                file_size: 128,
                kind: "Text".to_string(),
                executable: true,
            }],
            symbols,
            vec![],
            vec![],
            ObjcMetadata::default(),
            damsel_core::DyldMetadata::default(),
            vec![0u8; 128].into(),
        )
    }

    fn text_symbol(name: &str, address: u64) -> Symbol {
        Symbol {
            name: name.to_string(),
            address,
            size: 16,
            kind: SymbolKind::Text,
            defined: true,
            global: true,
            weak: false,
            section: Some("__text".to_string()),
        }
    }

    #[test]
    fn swift_symbol_target_accepts_exact_macho_mangled_symbol() {
        let image = synthetic_swift_image(vec![
            text_symbol("_$s11SwiftSample9publicAddyS2iF", 0x1020),
            text_symbol("_main", 0x1000),
        ]);

        let resolved = resolve_swift_symbol_target(&image, "_$s11SwiftSample9publicAddyS2iF")
            .expect("resolve exact mangled Swift symbol");

        assert_eq!(resolved.address, 0x1020);
        assert_eq!(
            resolved.display_target,
            "swift:_$s11SwiftSample9publicAddyS2iF"
        );
    }

    #[test]
    fn swift_symbol_target_accepts_normalized_mangled_symbol() {
        let image =
            synthetic_swift_image(vec![text_symbol("_$s11SwiftSample9publicAddyS2iF", 0x1020)]);

        let resolved = resolve_swift_symbol_target(&image, "$s11SwiftSample9publicAddyS2iF")
            .expect("resolve normalized Swift symbol");

        assert_eq!(resolved.address, 0x1020);
    }

    #[test]
    fn swift_symbol_target_ignores_non_swift_symbols() {
        let image = synthetic_swift_image(vec![text_symbol("_main", 0x1000)]);

        let error = resolve_swift_symbol_target(&image, "_$s11SwiftSample9publicAddyS2iF")
            .expect_err("non-Swift symbols should not satisfy Swift target lookup");

        assert_eq!(error.code, "swift_symbol_not_found");
    }

    #[test]
    fn swift_symbol_match_prefers_demangled_display_when_available() {
        let resolved = swift_symbol_match(
            "SwiftSample.publicAdd",
            vec![SwiftSymbolCandidate {
                mangled: "_$s11SwiftSample9publicAddyS2iF".to_string(),
                normalized_mangled: "$s11SwiftSample9publicAddyS2iF".to_string(),
                demangled: Some("SwiftSample.publicAdd(Swift.Int) -> Swift.Int".to_string()),
                address: 0x1020,
            }],
        )
        .expect("resolve demangled candidate");

        assert_eq!(resolved.address, 0x1020);
        assert_eq!(
            resolved.display_target,
            "swift:SwiftSample.publicAdd(Swift.Int) -> Swift.Int"
        );
    }

    #[test]
    fn swift_symbol_match_reports_ambiguous_demangled_queries() {
        let error = swift_symbol_match(
            "SwiftSample.publicAdd",
            vec![
                SwiftSymbolCandidate {
                    mangled: "_$s11SwiftSample9publicAddyS2iF".to_string(),
                    normalized_mangled: "$s11SwiftSample9publicAddyS2iF".to_string(),
                    demangled: Some("SwiftSample.publicAdd(Swift.Int) -> Swift.Int".to_string()),
                    address: 0x1020,
                },
                SwiftSymbolCandidate {
                    mangled: "_$s11SwiftSample9publicAddySdF".to_string(),
                    normalized_mangled: "$s11SwiftSample9publicAddySdF".to_string(),
                    demangled: Some(
                        "SwiftSample.publicAdd(Swift.Double) -> Swift.Double".to_string(),
                    ),
                    address: 0x1040,
                },
            ],
        )
        .expect_err("overloaded demangled query should be ambiguous");

        assert_eq!(error.code, "swift_symbol_ambiguous");
    }

    #[test]
    fn parse_swift_demangle_output_reads_tool_lines() {
        let parsed = parse_swift_demangle_output(
            "_$s11SwiftSample9publicAddyS2iF ---> SwiftSample.publicAdd(Swift.Int) -> Swift.Int\n",
        );

        assert_eq!(
            parsed
                .get("_$s11SwiftSample9publicAddyS2iF")
                .map(String::as_str),
            Some("SwiftSample.publicAdd(Swift.Int) -> Swift.Int")
        );
    }

    #[test]
    fn exact_swift_symbol_plan_uses_address_target() {
        let image =
            synthetic_swift_image(vec![text_symbol("_$s11SwiftSample9publicAddyS2iF", 0x1020)]);

        let plan = plan_disassembly(
            &image,
            DisasmFlagArgs {
                symbol: None,
                swift_symbol: Some("_$s11SwiftSample9publicAddyS2iF".to_string()),
                addr: None,
                section: None,
                objc_owner: None,
                objc_selector: None,
                objc_method_kind: None,
                count: None,
                limit: Some(8),
                bytes: None,
                from: None,
                to: None,
            },
        )
        .expect("plan Swift symbol");

        assert_eq!(plan.decode_target, DisassemblyTarget::Address(0x1020));
        assert_eq!(
            plan.display_target.as_deref(),
            Some("swift:_$s11SwiftSample9publicAddyS2iF")
        );
    }
}
