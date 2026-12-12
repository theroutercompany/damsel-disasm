use crate::commands::analyze::{
    AnalyzeArgs, BatchArgs, ProjectArgs, handle_analyze, handle_batch, handle_project_command,
};
use crate::commands::annotate::{AnnotateArgs, handle_annotate};
use crate::commands::annotate_import::{ImportSymbolsArgs, handle_import_symbols};
use crate::commands::binary::{
    CodesignArgs, HeadersArgs, KernelcacheArgs, SwiftArgs, handle_codesign, handle_headers,
    handle_kernelcache, handle_swift,
};
use crate::commands::cache::{CacheArgs, handle_cache_command};
use crate::commands::common::{CliRunError, CliRunOutcome};
use crate::commands::compare::{
    DiffArgs, MatchArgs, TimelineArgs, handle_diff, handle_match, handle_timeline,
};
use crate::commands::decompile::{DecompileArgs, handle_decompile};
use crate::commands::decompile_all::handle_decompile_all;
use crate::commands::disasm::{DisasmArgs, handle_disasm};
use crate::commands::doctor::{DoctorArgs, handle_doctor};
use crate::commands::dynamic::{
    DebugArgs, EmulateArgs, FridaArgs, TraceArgs, handle_debug, handle_emulate, handle_frida,
    handle_trace,
};
use crate::commands::callgraph::{CallgraphArgs, handle_callgraph};
use crate::commands::explain::{ExplainArgs, handle_explain};
use crate::commands::graph::{QueryArgs, handle_query};
use crate::commands::hexdump::{HexdumpArgs, handle_hexdump};
use crate::commands::identify::{
    CorpusExportArgs, IdentifyArgs, ReconArgs, handle_corpus_export, handle_identify, handle_recon,
};
use crate::commands::image::{
    DyldArgs, ImportsArgs, InfoArgs, ObjcArgs, RelocsArgs, SectionsArgs, SlicesArgs, SymbolsArgs,
    handle_dyld, handle_imports, handle_info, handle_objc, handle_relocs, handle_sections,
    handle_slices, handle_symbols,
};
use crate::commands::index::{IndexArgs, handle_index};
use crate::commands::listing::{
    FunctionsArgs, SearchArgs, StringsArgs, XrefsArgs, handle_functions, handle_search,
    handle_strings, handle_xrefs,
};
use crate::commands::observe::{ObserveArgs, handle_observe};
use crate::commands::refine::{RefineArgs, handle_refine};
use crate::commands::resolve::{
    AtArgs, InspectArgs, ResolveArgs, handle_at, handle_inspect, handle_resolve,
};
use crate::commands::serve::{ServeArgs, UiArgs, handle_serve, handle_ui};
use crate::commands::summary::{SummaryArgs, handle_summary};
use crate::commands::types::{TypeArgs, handle_type};
use crate::output;
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(
    name = "damsel",
    version,
    about = "Static analysis of Mach-O and ELF64 binaries (arm64, arm64e, x86_64)"
)]
struct Cli {
    #[arg(long, global = true, value_enum, default_value_t = OutputFormatArg::Text)]
    format: OutputFormatArg,
    #[arg(long, global = true)]
    pretty: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum OutputFormatArg {
    Text,
    Json,
}

impl From<OutputFormatArg> for output::OutputFormat {
    fn from(value: OutputFormatArg) -> Self {
        match value {
            OutputFormatArg::Text => output::OutputFormat::Text,
            OutputFormatArg::Json => output::OutputFormat::Json,
        }
    }
}

#[derive(Debug, Subcommand)]
enum Command {
    Doctor(DoctorArgs),
    Info(InfoArgs),
    Sections(SectionsArgs),
    Symbols(SymbolsArgs),
    Imports(ImportsArgs),
    Relocs(RelocsArgs),
    Dyld(DyldArgs),
    Slices(SlicesArgs),
    Kernelcache(KernelcacheArgs),
    Codesign(CodesignArgs),
    Headers(HeadersArgs),
    Swift(SwiftArgs),
    Objc(ObjcArgs),
    Disasm(DisasmArgs),
    Ui(UiArgs),
    Analyze(AnalyzeArgs),
    Project(ProjectArgs),
    Index(IndexArgs),
    Functions(FunctionsArgs),
    Recon(ReconArgs),
    Identify(IdentifyArgs),
    CorpusExport(CorpusExportArgs),
    Trace(TraceArgs),
    Frida(FridaArgs),
    Debug(DebugArgs),
    Emulate(EmulateArgs),
    Type(TypeArgs),
    Refine(RefineArgs),
    Query(QueryArgs),
    Callgraph(CallgraphArgs),
    Match(MatchArgs),
    Timeline(TimelineArgs),
    Diff(DiffArgs),
    Serve(ServeArgs),
    Batch(BatchArgs),
    Decompile(DecompileArgs),
    Summary(SummaryArgs),
    Search(SearchArgs),
    Annotate(AnnotateArgs),
    ImportSymbols(ImportSymbolsArgs),
    Strings(StringsArgs),
    Xrefs(XrefsArgs),
    Cache(CacheArgs),
    Observe(ObserveArgs),
    Resolve(ResolveArgs),
    At(AtArgs),
    Inspect(InspectArgs),
    Hexdump(HexdumpArgs),
    Explain(ExplainArgs),
}

pub fn main() {
    let cli = Cli::parse();
    // The servers keep SIGPIPE ignored: a browser that drops a connection
    // (`ui`) or an MCP client that closes stdout (`serve`) must not end them.
    #[cfg(unix)]
    if !matches!(cli.command, Command::Ui { .. } | Command::Serve { .. }) {
        restore_default_sigpipe();
    }
    let output_settings = output::OutputSettings {
        format: cli.format.into(),
        pretty: cli.pretty,
    };

    // A long-running server has no end of run to flush at.
    output::set_json_stderr(
        output_settings.format == output::OutputFormat::Json
            && !matches!(cli.command, Command::Ui { .. } | Command::Serve { .. }),
    );
    match run(cli, output_settings) {
        Ok(CliRunOutcome::Success) => output::flush_load_diagnostics(&output_settings),
        Ok(CliRunOutcome::DoctorCheckFailed) => {
            output::flush_load_diagnostics(&output_settings);
            std::process::exit(2)
        }
        Err(error) => {
            output::print_error(
                output::ErrorResponse {
                    code: error.code,
                    message: error.message,
                    details: error.details,
                },
                &output_settings,
            );
            std::process::exit(1);
        }
    }
}

/// Test hook: the clap definition of the whole command line.
#[doc(hidden)]
pub fn clap_command() -> clap::Command {
    <Cli as clap::CommandFactory>::command()
}

/// Test hook: parses `argv` as the binary does and returns the `Debug` text
/// of the parsed value, or the clap error.
#[doc(hidden)]
pub fn parse_to_debug(argv: &[&str]) -> Result<String, clap::Error> {
    Cli::try_parse_from(argv).map(|cli| format!("{cli:#?}"))
}

/// Rust starts with SIGPIPE ignored, so a write to a closed pipe returns
/// `BrokenPipe` and `println!` panics (`damsel symbols x | head -1` exited
/// 101). The default action ends the process on that write instead, silently,
/// as it ends `cat` or `grep` (shell status 141). Every command prints through
/// `println!`, so this is the one place that covers them all.
#[cfg(unix)]
fn restore_default_sigpipe() {
    const SIGPIPE: std::ffi::c_int = 13; // Linux and macOS
    const SIG_DFL: usize = 0;
    unsafe extern "C" {
        fn signal(signum: std::ffi::c_int, handler: usize) -> usize;
    }
    // SAFETY: `signal` with SIG_DFL installs no handler code. It runs before
    // any thread is spawned.
    unsafe {
        signal(SIGPIPE, SIG_DFL);
    }
}

fn run(cli: Cli, output_settings: output::OutputSettings) -> Result<CliRunOutcome, CliRunError> {
    crate::commands::demangle::register_patch_display();
    crate::commands::demangle::register_reader_open();
    match cli.command {
        Command::Doctor(args) => return handle_doctor(args, &output_settings),
        Command::Info(args) => handle_info(args, &output_settings)?,
        Command::Sections(args) => handle_sections(args, &output_settings)?,
        Command::Symbols(args) => handle_symbols(args, &output_settings)?,
        Command::Imports(args) => handle_imports(args, &output_settings)?,
        Command::Relocs(args) => handle_relocs(args, &output_settings)?,
        Command::Dyld(args) => handle_dyld(args, &output_settings)?,
        Command::Slices(args) => handle_slices(args, &output_settings)?,
        Command::Kernelcache(KernelcacheArgs { path, entry }) => {
            handle_kernelcache(path, entry.as_deref(), &output_settings)?;
        }
        Command::Codesign(CodesignArgs { path }) => {
            handle_codesign(path, &output_settings)?;
        }
        Command::Headers(HeadersArgs { path }) => {
            handle_headers(path, &output_settings)?;
        }
        Command::Swift(SwiftArgs { path, name }) => {
            handle_swift(path, name.as_deref(), &output_settings)?;
        }
        Command::Objc(args) => handle_objc(args, &output_settings)?,
        Command::Disasm(args) => handle_disasm(args, &output_settings)?,
        Command::Ui(args) => handle_ui(args)?,
        Command::Analyze(AnalyzeArgs {
            path,
            image,
            refresh,
        }) => {
            handle_analyze(path, refresh, image.as_deref(), &output_settings)?;
        }
        Command::Project(ProjectArgs { command }) => {
            handle_project_command(command, &output_settings)?
        }
        Command::Index(args) => handle_index(args, &output_settings)?,
        Command::Functions(args) => handle_functions(args, &output_settings)?,
        Command::Xrefs(args) => handle_xrefs(args, &output_settings)?,
        Command::Strings(args) => handle_strings(args, &output_settings)?,
        Command::Annotate(args) => handle_annotate(args, &output_settings)?,
        Command::ImportSymbols(args) => handle_import_symbols(args, &output_settings)?,
        Command::Search(args) => handle_search(args, &output_settings)?,
        Command::Summary(SummaryArgs {
            project,
            function,
            markdown,
        }) => {
            handle_summary(project, &function, markdown, &output_settings)?;
        }
        Command::Decompile(DecompileArgs {
            project,
            function,
            all,
            out,
            r#assert,
            addresses,
        }) => {
            if all && addresses {
                return Err(CliRunError::invalid_args(
                    "--addresses applies to one function's text output; it cannot be combined with --all",
                ));
            } else if all {
                handle_decompile_all(project, out, &output_settings)?;
            } else {
                let function = function.ok_or_else(|| {
                    CliRunError::invalid_args("decompile requires --function or --all")
                })?;
                handle_decompile(project, &function, &r#assert, addresses, &output_settings)?;
            }
        }
        Command::Recon(ReconArgs { path }) => {
            handle_recon(path, &output_settings)?;
        }
        Command::Identify(IdentifyArgs {
            project,
            threshold,
            corpus,
        }) => {
            handle_identify(project, threshold, corpus, &output_settings)?;
        }
        Command::CorpusExport(CorpusExportArgs {
            project,
            out,
            library,
        }) => {
            handle_corpus_export(project, out, library, &output_settings)?;
        }
        Command::Batch(BatchArgs {
            inputs,
            out,
            fail_fast,
        }) => {
            handle_batch(inputs, out, fail_fast, &output_settings)?;
        }
        Command::Trace(TraceArgs {
            project,
            function,
            set,
            writes_to,
            register_at,
            budget,
        }) => {
            handle_trace(
                project,
                &function,
                &set,
                writes_to.as_deref(),
                register_at.as_deref(),
                budget,
                &output_settings,
            )?;
        }
        Command::Frida(FridaArgs {
            project,
            class,
            duration,
            max_calls,
        }) => {
            handle_frida(project, &class, duration, max_calls, &output_settings)?;
        }
        Command::Debug(DebugArgs {
            project,
            function,
            registers,
            persist,
        }) => {
            handle_debug(project, &function, &registers, persist, &output_settings)?;
        }
        Command::Emulate(EmulateArgs {
            project,
            function,
            set,
            budget,
        }) => {
            handle_emulate(project, &function, &set, budget, &output_settings)?;
        }
        Command::Type(TypeArgs {
            project,
            r#struct,
            fields,
            bind,
            list,
            import_dwarf,
        }) => {
            handle_type(
                project,
                r#struct,
                &fields,
                &bind,
                list,
                import_dwarf,
                &output_settings,
            )?;
        }
        Command::Refine(RefineArgs {
            project,
            apply,
            llm,
        }) => {
            handle_refine(project, apply, llm, &output_settings)?;
        }
        Command::Query(args) => {
            handle_query(args, &output_settings)?;
        }
        Command::Callgraph(args) => {
            handle_callgraph(args, &output_settings)?;
        }
        Command::Match(MatchArgs {
            left,
            right,
            transfer,
            fuzzy,
            threshold,
            actor,
        }) => {
            handle_match(
                left,
                right,
                transfer,
                fuzzy,
                threshold,
                actor.as_deref(),
                &output_settings,
            )?;
        }
        Command::Timeline(TimelineArgs { projects }) => {
            handle_timeline(projects, &output_settings)?;
        }
        Command::Diff(DiffArgs {
            left,
            right,
            markdown,
            html,
            port,
            pseudocode,
        }) => {
            handle_diff(
                left,
                right,
                markdown,
                html,
                port,
                pseudocode,
                &output_settings,
            )?;
        }
        Command::Serve(args) => handle_serve(args)?,
        Command::Cache(CacheArgs { command }) => handle_cache_command(command, &output_settings)?,
        Command::Observe(ObserveArgs { command }) => handle_observe(command, &output_settings)?,
        Command::Resolve(args) => handle_resolve(args, &output_settings)?,
        Command::At(args) => handle_at(args, &output_settings)?,
        Command::Inspect(args) => handle_inspect(args, &output_settings)?,
        Command::Hexdump(args) => handle_hexdump(args, &output_settings)?,
        Command::Explain(args) => handle_explain(args, &output_settings)?,
    }

    Ok(CliRunOutcome::Success)
}
