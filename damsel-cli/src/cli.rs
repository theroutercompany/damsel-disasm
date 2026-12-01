use crate::commands::analyze::{handle_analyze, handle_batch, handle_project_command};
use crate::commands::annotate::handle_annotate;
use crate::commands::binary::{handle_codesign, handle_headers, handle_kernelcache, handle_swift};
use crate::commands::cache::handle_cache_command;
use crate::commands::common::{
    CliRunError, contains_case_insensitive, load_image, parse_address, sort_imports, sort_sections,
    sort_symbols,
};
use crate::commands::compare::{handle_diff, handle_match, handle_timeline};
use crate::commands::decompile::handle_decompile;
use crate::commands::decompile_all::handle_decompile_all;
use crate::commands::disasm::{DisasmFlagArgs, execute_disassembly};
use crate::commands::dynamic::{handle_debug, handle_emulate, handle_frida, handle_trace};
use crate::commands::graph::handle_query;
use crate::commands::identify::{handle_corpus_export, handle_identify, handle_recon};
use crate::commands::listing::{handle_functions, handle_search, handle_strings, handle_xrefs};
use crate::commands::refine::handle_refine;
use crate::commands::summary::handle_summary;
use crate::commands::types::handle_type;
use crate::{mcp, output, ui};
use clap::{ArgGroup, Parser, Subcommand, ValueEnum};
use damsel_core::{
    ExportFlagName, ImportBindingKind, ObjcNameSource, ObjcSelectorSource, Relocation, StubKind,
};
use damsel_macho::analyze_disassembly_with_image;
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(name = "damsel", about = "Static Mach-O arm64 disassembler")]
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

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum SectionSortArg {
    Address,
    Name,
    Size,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum SymbolSortArg {
    Address,
    Name,
    Size,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum ImportSortArg {
    Address,
    Dylib,
    Name,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum RelocationSortArg {
    Address,
    Section,
    Size,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum DyldSortArg {
    Address,
    Name,
    Dylib,
    Source,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum CacheImageSortArg {
    Name,
    Address,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum CacheExportSortArg {
    Address,
    Name,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum CacheDependencyKindArg {
    Internal,
    External,
    All,
}

impl From<DyldSortArg> for output::DyldSortKey {
    fn from(value: DyldSortArg) -> Self {
        match value {
            DyldSortArg::Address => output::DyldSortKey::Address,
            DyldSortArg::Name => output::DyldSortKey::Name,
            DyldSortArg::Dylib => output::DyldSortKey::Dylib,
            DyldSortArg::Source => output::DyldSortKey::Source,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum DyldSourceArg {
    ChainedFixup,
    IndirectSymbol,
    Stub,
    Other,
}

impl From<DyldSourceArg> for damsel_core::ImportBindingSource {
    fn from(value: DyldSourceArg) -> Self {
        match value {
            DyldSourceArg::ChainedFixup => damsel_core::ImportBindingSource::ChainedFixup,
            DyldSourceArg::IndirectSymbol => damsel_core::ImportBindingSource::IndirectSymbol,
            DyldSourceArg::Stub => damsel_core::ImportBindingSource::Stub,
            DyldSourceArg::Other => damsel_core::ImportBindingSource::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum DyldBindingKindArg {
    Lazy,
    NonLazy,
    ChainedFixup,
}

impl From<DyldBindingKindArg> for ImportBindingKind {
    fn from(value: DyldBindingKindArg) -> Self {
        match value {
            DyldBindingKindArg::Lazy => ImportBindingKind::Lazy,
            DyldBindingKindArg::NonLazy => ImportBindingKind::NonLazy,
            DyldBindingKindArg::ChainedFixup => ImportBindingKind::ChainedFixup,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum DyldStubKindArg {
    Lazy,
    NonLazy,
}

impl From<DyldStubKindArg> for StubKind {
    fn from(value: DyldStubKindArg) -> Self {
        match value {
            DyldStubKindArg::Lazy => StubKind::Lazy,
            DyldStubKindArg::NonLazy => StubKind::NonLazy,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum DyldExportKindArg {
    Regular,
    Reexport,
    Resolver,
    StubAndResolver,
    WeakDefinition,
    Absolute,
    ThreadLocal,
    Unknown,
}

impl From<DyldExportKindArg> for output::ExportKindFilter {
    fn from(value: DyldExportKindArg) -> Self {
        match value {
            DyldExportKindArg::Regular => output::ExportKindFilter::Regular,
            DyldExportKindArg::Reexport => output::ExportKindFilter::Reexport,
            DyldExportKindArg::Resolver => output::ExportKindFilter::Resolver,
            DyldExportKindArg::StubAndResolver => output::ExportKindFilter::StubAndResolver,
            DyldExportKindArg::WeakDefinition => output::ExportKindFilter::WeakDefinition,
            DyldExportKindArg::Absolute => output::ExportKindFilter::Absolute,
            DyldExportKindArg::ThreadLocal => output::ExportKindFilter::ThreadLocal,
            DyldExportKindArg::Unknown => output::ExportKindFilter::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum DyldExportFlagArg {
    WeakDefinition,
    Reexport,
    StubAndResolver,
    ThreadLocal,
    Absolute,
}

impl From<DyldExportFlagArg> for ExportFlagName {
    fn from(value: DyldExportFlagArg) -> Self {
        match value {
            DyldExportFlagArg::WeakDefinition => ExportFlagName::WeakDefinition,
            DyldExportFlagArg::Reexport => ExportFlagName::Reexport,
            DyldExportFlagArg::StubAndResolver => ExportFlagName::StubAndResolver,
            DyldExportFlagArg::ThreadLocal => ExportFlagName::ThreadLocal,
            DyldExportFlagArg::Absolute => ExportFlagName::Absolute,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum ObjcDetailArg {
    Summary,
    Classes,
    Protocols,
    Categories,
    Methods,
    Properties,
    Ivars,
    All,
}

impl From<ObjcDetailArg> for output::ObjcDetail {
    fn from(value: ObjcDetailArg) -> Self {
        match value {
            ObjcDetailArg::Summary => output::ObjcDetail::Summary,
            ObjcDetailArg::Classes => output::ObjcDetail::Classes,
            ObjcDetailArg::Protocols => output::ObjcDetail::Protocols,
            ObjcDetailArg::Categories => output::ObjcDetail::Categories,
            ObjcDetailArg::Methods => output::ObjcDetail::Methods,
            ObjcDetailArg::Properties => output::ObjcDetail::Properties,
            ObjcDetailArg::Ivars => output::ObjcDetail::Ivars,
            ObjcDetailArg::All => output::ObjcDetail::All,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum ObjcNameSourceArg {
    Runtime,
    PointerTable,
    LegacyPool,
    Unresolved,
}

impl From<ObjcNameSourceArg> for ObjcNameSource {
    fn from(value: ObjcNameSourceArg) -> Self {
        match value {
            ObjcNameSourceArg::Runtime => ObjcNameSource::Runtime,
            ObjcNameSourceArg::PointerTable => ObjcNameSource::PointerTable,
            ObjcNameSourceArg::LegacyPool => ObjcNameSource::LegacyPool,
            ObjcNameSourceArg::Unresolved => ObjcNameSource::Unresolved,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum ObjcSelectorSourceArg {
    Direct,
    Relative,
    LegacyPool,
    Unresolved,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum DoctorCheckArg {
    All,
    MachoAnalysis,
    FixtureRebuild,
    FixtureDriftCheck,
    BenchCompile,
    BenchRuntime,
}

impl From<DoctorCheckArg> for output::DoctorCheckTarget {
    fn from(value: DoctorCheckArg) -> Self {
        match value {
            DoctorCheckArg::All => output::DoctorCheckTarget::All,
            DoctorCheckArg::MachoAnalysis => output::DoctorCheckTarget::MachoAnalysis,
            DoctorCheckArg::FixtureRebuild => output::DoctorCheckTarget::FixtureRebuild,
            DoctorCheckArg::FixtureDriftCheck => output::DoctorCheckTarget::FixtureDriftCheck,
            DoctorCheckArg::BenchCompile => output::DoctorCheckTarget::BenchCompile,
            DoctorCheckArg::BenchRuntime => output::DoctorCheckTarget::BenchRuntime,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum DoctorRequireStatusArg {
    Supported,
    SupportedWithDegradedFeatures,
}

impl From<DoctorRequireStatusArg> for output::DoctorRequireStatus {
    fn from(value: DoctorRequireStatusArg) -> Self {
        match value {
            DoctorRequireStatusArg::Supported => output::DoctorRequireStatus::Supported,
            DoctorRequireStatusArg::SupportedWithDegradedFeatures => {
                output::DoctorRequireStatus::SupportedWithDegradedFeatures
            }
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum ObjcCategorySourceArg {
    RuntimeList,
    SymbolSynthesis,
    SymbolSynthesisWithLists,
}

impl From<ObjcCategorySourceArg> for output::ObjcCategorySourceFilter {
    fn from(value: ObjcCategorySourceArg) -> Self {
        match value {
            ObjcCategorySourceArg::RuntimeList => output::ObjcCategorySourceFilter::RuntimeList,
            ObjcCategorySourceArg::SymbolSynthesis => {
                output::ObjcCategorySourceFilter::SymbolSynthesis
            }
            ObjcCategorySourceArg::SymbolSynthesisWithLists => {
                output::ObjcCategorySourceFilter::SymbolSynthesisWithLists
            }
        }
    }
}

impl From<ObjcSelectorSourceArg> for ObjcSelectorSource {
    fn from(value: ObjcSelectorSourceArg) -> Self {
        match value {
            ObjcSelectorSourceArg::Direct => ObjcSelectorSource::Direct,
            ObjcSelectorSourceArg::Relative => ObjcSelectorSource::Relative,
            ObjcSelectorSourceArg::LegacyPool => ObjcSelectorSource::LegacyPool,
            ObjcSelectorSourceArg::Unresolved => ObjcSelectorSource::Unresolved,
        }
    }
}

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

#[derive(Debug, Subcommand)]
enum Command {
    #[command(
        about = "Report host compatibility and optionally enforce capability thresholds",
        long_about = "Report host compatibility and optionally enforce capability thresholds.\n\n`--check all` validates the CI capability set (`macho-analysis`, `fixture-rebuild`, `fixture-drift-check`, `bench-compile`, `bench-runtime`). Because `fixture-rebuild` is macOS-only and `bench-runtime` is only fully supported on linux arm64, `--check all` is intentionally non-portable across hosts.\n\nCI guidance:\n  macOS runners: `doctor --check macho-analysis --require-status supported`, `doctor --check fixture-rebuild --require-status supported`, `doctor --check fixture-drift-check --require-status supported`, `doctor --check bench-compile --require-status supported`, and `doctor --check bench-runtime --require-status supported-with-degraded-features`\n  linux x86_64 runners: `doctor --check macho-analysis --require-status supported`, `doctor --check fixture-drift-check --require-status supported`, `doctor --check bench-compile --require-status supported`, and `doctor --check bench-runtime --require-status supported-with-degraded-features`\n  linux arm64 runners: `doctor --check macho-analysis --require-status supported`, `doctor --check fixture-drift-check --require-status supported`, `doctor --check bench-compile --require-status supported`, and `doctor --check bench-runtime --require-status supported`\n\nExit codes:\n  0 => success\n  1 => typed command error\n  2 => doctor threshold failure or argument parsing failure\n\nBehavior note:\n  threshold failures still print a doctor report to stdout\n  argument parsing failures come from clap on stderr and do not print a doctor report"
    )]
    Doctor {
        #[arg(
            long,
            value_enum,
            help = "Capability target to enforce; `all` includes macOS-only fixture-rebuild"
        )]
        check: Option<DoctorCheckArg>,
        #[arg(
            long,
            value_enum,
            requires = "check",
            help = "Minimum required capability status (defaults to `supported` when omitted)"
        )]
        require_status: Option<DoctorRequireStatusArg>,
    },
    Info {
        path: PathBuf,
    },
    Sections {
        path: PathBuf,
        #[arg(long = "exec")]
        executable_only: bool,
        #[arg(long)]
        segment: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, value_enum)]
        sort: Option<SectionSortArg>,
    },
    Symbols {
        path: PathBuf,
        #[arg(long)]
        defined: bool,
        #[arg(long)]
        global: bool,
        #[arg(long)]
        section: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, value_enum)]
        sort: Option<SymbolSortArg>,
    },
    Imports {
        path: PathBuf,
        #[arg(long)]
        dylib: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        lazy: bool,
        #[arg(long)]
        weak: bool,
        #[arg(long)]
        resolved: bool,
        #[arg(long, value_enum)]
        sort: Option<ImportSortArg>,
    },
    Relocs {
        path: PathBuf,
        #[arg(long)]
        section: Option<String>,
        #[arg(long, value_enum)]
        sort: Option<RelocationSortArg>,
    },
    Dyld {
        path: PathBuf,
        #[arg(long)]
        dylibs: bool,
        #[arg(long)]
        rpaths: bool,
        #[arg(long)]
        exports: bool,
        #[arg(long = "function-starts")]
        function_starts: bool,
        #[arg(long)]
        bindings: bool,
        #[arg(long)]
        stubs: bool,
        #[arg(long)]
        helpers: bool,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        dylib: Option<String>,
        #[arg(long, value_enum)]
        source: Option<DyldSourceArg>,
        #[arg(long, value_enum)]
        binding_kind: Option<DyldBindingKindArg>,
        #[arg(long, value_enum)]
        stub_kind: Option<DyldStubKindArg>,
        #[arg(long, value_enum)]
        export_kind: Option<DyldExportKindArg>,
        #[arg(long, value_enum)]
        export_flag: Option<DyldExportFlagArg>,
        #[arg(long)]
        ordinal: Option<u32>,
        #[arg(long, value_enum)]
        sort: Option<DyldSortArg>,
    },
    Slices {
        path: PathBuf,
    },
    #[command(
        about = "Kernelcache (MH_FILESET) inventory and entry projection",
        long_about = "Kernelcache (MH_FILESET) inventory and entry projection.\n\nLists the LC_FILESET_ENTRY images (kernel + KEXTs) of an Apple kernel collection, or with --entry projects one embedded image through the full analysis pipeline (sections, symbols, imports, ObjC). KEXT typing (OSMetaClass, kalloc_type) builds on this in later units."
    )]
    Kernelcache {
        path: PathBuf,
        #[arg(long, help = "Project one entry (exact id, or unique substring)")]
        entry: Option<String>,
    },
    #[command(
        about = "Inspect the code signature: entitlements, TeamID, hardened runtime",
        long_about = "Inspect LC_CODE_SIGNATURE.\n\nReconstructs the signing summary codesign(1) gives: identifier, TeamID, entitlements (XML plist decoded), hardened-runtime and library-validation flags, adhoc detection, CMS presence. Read-only; flag decoding names only well-attested bits and always ships the raw word."
    )]
    Codesign {
        path: PathBuf,
    },
    #[command(
        about = "Reconstruct interface headers from runtime metadata",
        long_about = "Reconstruct interface headers from runtime metadata.\n\nObjective-C today (classes with superclasses, adopted protocols, method signatures decoded from type encodings, properties, ivars, categories, protocols — the class-dump successor, provenance-carrying). Swift interface output arrives with the Swift type layer."
    )]
    Headers {
        path: PathBuf,
    },
    #[command(
        about = "Swift semantic surface: symbols, protocols, types, conformances, fields",
        long_about = "Swift semantic surface.\n\nDemangles Swift symbols and reconstructs the reflection metadata: protocols (__swift5_protocols/__swift5_protos), type descriptors (__swift5_types), protocol conformances (__swift5_proto) with names resolved through descriptor joins, and field descriptors (__swift5_fieldmd + __swift5_reflstr)."
    )]
    Swift {
        path: PathBuf,
        #[arg(long, help = "Filter symbols/protocols/types by name substring")]
        name: Option<String>,
    },
    Objc {
        path: PathBuf,
        #[arg(long, value_enum, default_value_t = ObjcDetailArg::All)]
        detail: ObjcDetailArg,
        #[arg(long)]
        owner: Option<String>,
        #[arg(long, value_enum)]
        name_source: Option<ObjcNameSourceArg>,
        #[arg(long, value_enum)]
        selector_source: Option<ObjcSelectorSourceArg>,
        #[arg(long, value_enum)]
        category_source: Option<ObjcCategorySourceArg>,
    },
    #[command(group(
        ArgGroup::new("target")
            .args(["symbol", "swift_symbol", "addr", "section", "objc_selector"])
            .required(true)
    ))]
    Disasm {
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
    },
    Ui {
        #[arg(long, default_value_t = 4317)]
        port: u16,
        #[arg(long)]
        no_open: bool,
    },
    #[command(
        about = "Analyze a binary into a persistent project database (RE Power Wave 4)",
        long_about = "Analyze a binary into a persistent project database.\n\nCreates `<target>.damsel/` next to the target with a SQLite store, ingests sections/symbols/imports/ObjC as seed facts, and prints a summary. Existing projects require `--refresh` to rebuild.\n\nWith `--image <selector>`, `path` is a dyld shared cache root and the selected projected image is analyzed instead (`<cache>.<image>.damsel/`)."
    )]
    Analyze {
        path: PathBuf,
        #[arg(
            long,
            value_name = "SELECTOR",
            help = "Analyze an image projected from a dyld shared cache (path is the cache root)"
        )]
        image: Option<String>,
        #[arg(long, help = "Delete and rebuild an existing project directory")]
        refresh: bool,
    },
    #[command(about = "Inspect or export an analysis project database")]
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    #[command(about = "List functions discovered in an analyzed project")]
    Functions {
        project: PathBuf,
        #[arg(long, help = "Filter by name substring")]
        name: Option<String>,
        #[arg(long, help = "Maximum rows to print")]
        limit: Option<usize>,
    },
    #[command(
        about = "First-touch triage: stripped-ness, entropy, packers, anti-analysis (Wave 7)"
    )]
    Recon {
        path: PathBuf,
    },
    Identify {
        project: PathBuf,
        #[arg(long, help = "Minimum match score (0.0-1.0)")]
        threshold: Option<f64>,
        #[arg(long, help = "Corpus file (JSON) to match against")]
        corpus: Option<PathBuf>,
    },
    CorpusExport {
        project: PathBuf,
        #[arg(long, help = "Output corpus file (JSON)")]
        out: PathBuf,
        #[arg(long, help = "Library label for the corpus (e.g. glibc)")]
        library: String,
    },
    #[command(
        about = "Time-travel debugging: deterministic trace with write queries",
        long_about = "Time-travel debugging on the IR emulator (plan feature 13).\n\nRuns a function under the emulator, records every step (pc, statement, registers written, memory writes), and answers queries: --writes-to 0xADDR shows every write to an address with its step; --register-at reg:N replays deterministically to step N. The trace is pure — no hardware counters needed on macOS."
    )]
    Trace {
        project: PathBuf,
        #[arg(long, help = "Function name or 0x address")]
        function: String,
        #[arg(long, value_name = "REG=VALUE", help = "Seed a register (repeatable)")]
        set: Vec<String>,
        #[arg(long, value_name = "ADDR", help = "Show all writes to this address")]
        writes_to: Option<String>,
        #[arg(long, value_name = "REG:STEP", help = "Register value at step N")]
        register_at: Option<String>,
        #[arg(long, default_value_t = 10_000, help = "Step budget")]
        budget: usize,
    },
    #[command(
        about = "Frida bridge: spawn under Frida with ObjC method tracing",
        long_about = "Frida bridge (plan feature 12).\n\nGenerates a Frida agent script, spawns the target under frida, captures ObjC method-call events, and reports them (class, method, +/-, arguments). Requires frida on PATH — typed error when absent."
    )]
    Frida {
        project: PathBuf,
        #[arg(long, help = "Classes to trace (default: first 50 loaded)")]
        class: Vec<String>,
        #[arg(long, default_value_t = 10, help = "Trace duration in seconds")]
        duration: u64,
        #[arg(long, default_value_t = 100, help = "Maximum captured calls")]
        max_calls: usize,
    },
    #[command(
        about = "Debug under lldb: breakpoint from bounds, registers as facts",
        long_about = "LLDB debug workbench (plan feature 14).\n\nRuns the target under batch-mode lldb with a breakpoint at the named function (resolved from the project), reads registers and backtrace at the stop, and persists every register observation as a provenance-carrying fact (pass lldb_v1).\n\nRequires lldb; typed error when absent."
    )]
    Debug {
        project: PathBuf,
        #[arg(long, help = "Function name (project-resolved, renames included)")]
        function: String,
        #[arg(long, help = "Registers to read (default: x0-x3 sp pc lr)")]
        registers: Vec<String>,
        #[arg(
            long,
            help = "Persist register observations as facts (default: report only)"
        )]
        persist: bool,
    },
    #[command(
        about = "Emulate a function's IR in a bounded sandbox",
        long_about = "Emulate a function's lifted IR in a bounded sandbox (plan feature 11).\n\n--set reg=value seeds registers; the run interprets arithmetic, loads, and stores over a sparse memory (image-backed reads), reports steps, final registers, memory writes, and an honest stop reason on anything unsupported (calls, unresolved selects, unknown statements)."
    )]
    Emulate {
        project: PathBuf,
        #[arg(long, help = "Function name or 0x address")]
        function: String,
        #[arg(long, value_name = "REG=VALUE", help = "Seed a register (repeatable)")]
        set: Vec<String>,
        #[arg(long, default_value_t = 10_000, help = "Step budget")]
        budget: usize,
    },
    #[command(
        about = "Declare and list user struct types (applied in pseudocode)",
        long_about = "User type declarations (plan feature 7).\n\n`--struct NAME --field 0x10:char*:name ...` declares a struct (repeatable --field); persisted through the annotation layer (provenance, undoable); `--list` shows declared types. Decompile applies declared offsets: `&x1[0x10]` under a typed pointer renders the field name."
    )]
    Type {
        project: PathBuf,
        #[arg(long, help = "Declare a struct with this name (requires --field)")]
        r#struct: Option<String>,
        #[arg(long = "field", help = "Field: 0xOFFSET:TYPE:NAME (repeatable)")]
        fields: Vec<String>,
        #[arg(
            long,
            value_name = "REG=STRUCT",
            help = "Bind a pointer base to a struct (repeatable; applied in decompile)"
        )]
        bind: Vec<String>,
        #[arg(long, help = "List declared types")]
        list: bool,
        #[arg(
            long,
            help = "Import struct declarations from the target's DWARF (own __DWARF or sibling .dSYM)"
        )]
        import_dwarf: bool,
    },
    #[command(
        about = "Model-refine function names from context (provenance-tagged, undoable)",
        long_about = "Model refinement pass (plan feature 17).\n\nProposes renames for stripped functions from decompiler context (imports called, string references). Dry-run by default; --apply writes through the annotation layer with actor `model:heuristic-v1` — provenance-tagged, reviewable via `annotate --list`, undoable via `annotate --undo`."
    )]
    Refine {
        project: PathBuf,
        #[arg(long, help = "Apply proposals (default: dry-run)")]
        apply: bool,
        #[arg(
            long,
            help = "Use the external-LLM refiner (env: DAMSEL_LLM_PROVIDER/API_KEY/MODEL/BASE_URL)"
        )]
        llm: bool,
    },
    #[command(
        about = "Query the call graph: paths, reachability, callers/callees",
        long_about = "Query the call graph derived from stored xref facts.\n\n--from/--to resolve names (renames included) or 0xADDR and report the shortest call path; --from alone lists reachable functions; --callers lists direct callers. Every edge is a stored fact — paths carry provenance by construction."
    )]
    Query {
        project: PathBuf,
        #[arg(long, value_name = "TARGET", help = "Source function (0xADDR or name)")]
        from: Option<String>,
        #[arg(long, value_name = "TARGET", help = "Sink function (0xADDR or name)")]
        to: Option<String>,
        #[arg(
            long,
            value_name = "TARGET",
            help = "List direct callers of a function"
        )]
        callers_of: Option<String>,
        #[arg(
            long,
            value_name = "TARGET",
            help = "Taint source: the function whose parameters are the taint source"
        )]
        taint_from: Option<String>,
        #[arg(
            long,
            value_name = "TARGET",
            help = "Taint sink: does the source reach this function's parameters?"
        )]
        taint_to: Option<String>,
    },
    #[command(
        about = "Match functions across two analyzed projects and transfer annotations",
        long_about = "Match functions across two analyzed projects.\n\nTier 1: exact shape signatures (masked mnemonic/operand-kind sequences — constants and addresses never enter the hash, WARP-style). Matched pairs can transfer user renames from the left project into the right through the annotation layer (provenance, undoable)."
    )]
    Match {
        left: PathBuf,
        right: PathBuf,
        #[arg(
            long,
            help = "Transfer user renames from left onto matched functions in right"
        )]
        transfer: bool,
        #[arg(
            long,
            help = "Add the fuzzy tier (LCS token-similarity) over shape-exact leftovers"
        )]
        fuzzy: bool,
        #[arg(long, default_value_t = 0.7, help = "Fuzzy threshold (0.0-1.0)")]
        threshold: f64,
        #[arg(long, help = "Actor for transferred annotations (default: match)")]
        actor: Option<String>,
    },
    #[command(
        about = "Version timeline: chain diffs across N analyzed builds",
        long_about = "Version timelines (plan feature 16).\\n\\nDiffs consecutive builds (symbol + address + shape tiers, pseudocode deltas) and chains the pairwise results into per-function histories: which functions were born, changed, moved, or died in each interval — the OS-update archaeology view."
    )]
    Timeline {
        /// Two or more analyzed project paths, oldest first.
        projects: Vec<PathBuf>,
    },
    #[command(about = "Diff two analyzed projects (function-level, Wave 7)")]
    Diff {
        left: PathBuf,
        right: PathBuf,
        #[arg(long, help = "Output Markdown report instead of text/JSON")]
        markdown: bool,
        #[arg(long, help = "Output self-contained HTML report")]
        html: bool,
        #[arg(
            long,
            help = "Port user renames from left onto matched functions in right (annotation layer)"
        )]
        port: bool,
        #[arg(
            long,
            help = "Diff pseudocode for matched pairs (LCS line diff; needs both images)"
        )]
        pseudocode: bool,
    },
    #[command(about = "Run as an MCP server exposing typed analysis tools (Wave 7)")]
    Serve {
        #[arg(
            long,
            help = "Default project path for tools that accept relative targets"
        )]
        project: Option<PathBuf>,
    },
    #[command(about = "Batch-analyze a list of binaries, writing JSONL results (Wave 7)")]
    Batch {
        #[arg(long, help = "File with one binary path per line")]
        inputs: PathBuf,
        #[arg(long, help = "Output directory for per-target results")]
        out: PathBuf,
        #[arg(long, help = "Continue on per-target failures (default) or stop")]
        fail_fast: bool,
    },
    #[command(about = "Decompile a function to provenance-carrying pseudocode (Wave 6 D5)")]
    Decompile {
        project: PathBuf,
        #[arg(long, help = "Function name or 0x address")]
        function: Option<String>,
        #[arg(long, help = "Decompile all functions (batch mode)")]
        all: bool,
        #[arg(
            long,
            help = "Output directory for --all (one .pseudo file per function)"
        )]
        out: Option<PathBuf>,
        #[arg(
            long,
            value_name = "REG=VALUE",
            help = "Value assertion (steering): pin a register at a site, e.g. x8=0x1000 or x8@0x1004=0x1000; persisted as user_asserted facts"
        )]
        r#assert: Vec<String>,
    },
    #[command(about = "D0 function summary: calls, imports, strings, problems (Wave 6)")]
    Summary {
        project: PathBuf,
        #[arg(long, help = "Function name or 0x address")]
        function: String,
        #[arg(long, help = "Output Markdown report")]
        markdown: bool,
    },
    #[command(about = "Search functions, symbols, imports, sections, and strings")]
    Search {
        project: PathBuf,
        query: String,
        #[arg(
            long,
            help = "Restrict to one kind (function, symbol, import, section, string)"
        )]
        kind: Option<String>,
        #[arg(long, help = "Maximum rows to print")]
        limit: Option<usize>,
    },
    #[command(
        about = "Add, list, or undo user annotations (renames, comments, tags)",
        long_about = "Add, list, or undo user annotations.\n\nAnnotations are user_asserted facts with a full audit trail and appear in canonical exports. Renames immediately replace the displayed function name in `functions`, `search`, and exports. Undo pops the newest annotation for the acting user (set DAMSEL_ACTOR to attribute writes)."
    )]
    Annotate {
        project: PathBuf,
        #[arg(
            long,
            value_name = "TARGET",
            help = "Target function (0xADDR or current name)"
        )]
        function: Option<String>,
        #[arg(long, help = "Rename the target function (replaces any prior rename)")]
        rename: Option<String>,
        #[arg(long, help = "Attach a comment to the target")]
        comment: Option<String>,
        #[arg(long, help = "Attach a tag to the target")]
        tag: Option<String>,
        #[arg(long, help = "List all annotations")]
        list: bool,
        #[arg(long, help = "Undo the newest annotation for the acting user")]
        undo: bool,
    },
    #[command(about = "List strings harvested from an analyzed project")]
    Strings {
        project: PathBuf,
        #[arg(
            long,
            help = "Filter by value substring (requires the target binary on disk)"
        )]
        name: Option<String>,
        #[arg(long, help = "Filter by class (url, path, format, selector_like)")]
        class: Option<String>,
        #[arg(long, help = "Minimum value length in characters")]
        min_len: Option<usize>,
        #[arg(long, help = "Maximum rows to print")]
        limit: Option<usize>,
    },
    #[command(about = "Query stored cross-references by direction")]
    Xrefs {
        project: PathBuf,
        #[arg(long, value_parser = parse_address, help = "Target address (0x…); references TO it")]
        to: Option<u64>,
        #[arg(long, value_parser = parse_address, help = "Source address (0x…); references FROM it")]
        from: Option<u64>,
        #[arg(long, help = "Filter by xref kind (call, branch, data, import, …)")]
        kind: Option<String>,
        #[arg(long, help = "Maximum rows to print")]
        limit: Option<usize>,
    },
    Cache {
        #[command(subcommand)]
        command: CacheCommand,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum ProjectCommand {
    #[command(about = "Show project metadata, sources, and fact counts")]
    Show { project: PathBuf },
    #[command(about = "Write the canonical deterministic export")]
    Export {
        project: PathBuf,
        #[arg(long, help = "Output file (defaults to stdout, bytes verbatim)")]
        out: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum CacheCommand {
    Index {
        cache: PathBuf,
        /// Also index every image's symbols (address→name and name→address
        /// across the whole cache) into the same `.didx`.
        #[arg(long)]
        symbols: bool,
    },
    /// Address → symbol from the persisted symbol index (instant; requires
    /// `cache index --symbols`).
    A2s {
        cache: PathBuf,
        #[arg(value_parser = parse_address)]
        vmaddr: u64,
    },
    /// Symbol name → cache addresses from the persisted symbol index
    /// (instant; requires `cache index --symbols`).
    S2a {
        cache: PathBuf,
        name: String,
        #[arg(long)]
        limit: Option<usize>,
    },
    Info {
        cache: PathBuf,
    },
    Images {
        cache: PathBuf,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long, value_enum, default_value_t = CacheImageSortArg::Name)]
        sort: CacheImageSortArg,
    },
    Image {
        cache: PathBuf,
        image: String,
    },
    Exports {
        cache: PathBuf,
        image: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, value_enum)]
        kind: Option<DyldExportKindArg>,
        #[arg(long, value_enum)]
        flag: Option<DyldExportFlagArg>,
        #[arg(long, value_enum, default_value_t = CacheExportSortArg::Address)]
        sort: CacheExportSortArg,
    },
    LookupAddress {
        cache: PathBuf,
        #[arg(value_parser = parse_address)]
        vmaddr: u64,
    },
    ResolveSymbol {
        cache: PathBuf,
        symbol: String,
        #[arg(long)]
        image: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
    ImageDeps {
        cache: PathBuf,
        image: String,
        #[arg(long, value_enum, default_value_t = CacheDependencyKindArg::All)]
        kind: CacheDependencyKindArg,
        #[arg(long)]
        limit: Option<usize>,
    },
    Dependents {
        cache: PathBuf,
        image: String,
        #[arg(long)]
        limit: Option<usize>,
    },
    SymbolProviders {
        cache: PathBuf,
        symbol: String,
        #[arg(long)]
        image: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
    SymbolImporters {
        cache: PathBuf,
        symbol: String,
        #[arg(long)]
        image: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
    Reexports {
        cache: PathBuf,
        image: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
    Sections {
        cache: PathBuf,
        image: String,
        #[arg(long = "exec")]
        executable_only: bool,
        #[arg(long)]
        segment: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, value_enum)]
        sort: Option<SectionSortArg>,
    },
    Symbols {
        cache: PathBuf,
        image: String,
        #[arg(long)]
        defined: bool,
        #[arg(long)]
        global: bool,
        #[arg(long)]
        section: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, value_enum)]
        sort: Option<SymbolSortArg>,
    },
    Imports {
        cache: PathBuf,
        image: String,
        #[arg(long)]
        dylib: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        lazy: bool,
        #[arg(long)]
        weak: bool,
        #[arg(long)]
        resolved: bool,
        #[arg(long, value_enum)]
        sort: Option<ImportSortArg>,
    },
    Dyld {
        cache: PathBuf,
        image: String,
        #[arg(long)]
        dylibs: bool,
        #[arg(long)]
        rpaths: bool,
        #[arg(long)]
        exports: bool,
        #[arg(long = "function-starts")]
        function_starts: bool,
        #[arg(long)]
        bindings: bool,
        #[arg(long)]
        stubs: bool,
        #[arg(long)]
        helpers: bool,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        dylib: Option<String>,
        #[arg(long, value_enum)]
        source: Option<DyldSourceArg>,
        #[arg(long, value_enum)]
        binding_kind: Option<DyldBindingKindArg>,
        #[arg(long, value_enum)]
        stub_kind: Option<DyldStubKindArg>,
        #[arg(long, value_enum)]
        export_kind: Option<DyldExportKindArg>,
        #[arg(long, value_enum)]
        export_flag: Option<DyldExportFlagArg>,
        #[arg(long)]
        ordinal: Option<u32>,
        #[arg(long, value_enum)]
        sort: Option<DyldSortArg>,
    },
    Objc {
        cache: PathBuf,
        image: String,
        #[arg(long, value_enum, default_value_t = ObjcDetailArg::All)]
        detail: ObjcDetailArg,
        #[arg(long)]
        owner: Option<String>,
        #[arg(long, value_enum)]
        name_source: Option<ObjcNameSourceArg>,
        #[arg(long, value_enum)]
        selector_source: Option<ObjcSelectorSourceArg>,
        #[arg(long, value_enum)]
        category_source: Option<ObjcCategorySourceArg>,
    },
    #[command(group(
        ArgGroup::new("target")
            .args(["symbol", "swift_symbol", "addr", "section", "objc_selector"])
            .required(true)
    ))]
    Disasm {
        cache: PathBuf,
        image: String,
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
    },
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

    match run(cli, output_settings) {
        Ok(CliRunOutcome::Success) => {}
        Ok(CliRunOutcome::DoctorCheckFailed) => std::process::exit(2),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CliRunOutcome {
    Success,
    DoctorCheckFailed,
}

fn run(cli: Cli, output_settings: output::OutputSettings) -> Result<CliRunOutcome, CliRunError> {
    match cli.command {
        Command::Doctor {
            check,
            require_status,
        } => {
            let check_request = check.map(|target| output::DoctorCheckRequest {
                target: target.into(),
                require_status: require_status
                    .unwrap_or(DoctorRequireStatusArg::Supported)
                    .into(),
            });
            let check_outcome = output::print_doctor(&output_settings, check_request);
            if check_request.is_some() && check_outcome == output::DoctorCheckOutcome::Failed {
                return Ok(CliRunOutcome::DoctorCheckFailed);
            }
        }
        Command::Info { path } => {
            let image = load_image(path)?;
            output::print_info(&image, &output_settings);
        }
        Command::Sections {
            path,
            executable_only,
            segment,
            name,
            sort,
        } => {
            let image = load_image(path)?;
            let mut sections = image.sections().to_vec();
            if executable_only {
                sections.retain(|section| section.executable);
            }
            if let Some(segment) = segment {
                sections
                    .retain(|section| contains_case_insensitive(&section.segment_name, &segment));
            }
            if let Some(name) = name {
                sections.retain(|section| contains_case_insensitive(&section.name, &name));
            }
            if let Some(sort) = sort {
                sort_sections(&mut sections, sort);
            }
            output::print_sections(&sections, &output_settings);
        }
        Command::Symbols {
            path,
            defined,
            global,
            section,
            name,
            sort,
        } => {
            let image = load_image(path)?;
            let mut symbols = image.symbols().to_vec();
            if defined {
                symbols.retain(|symbol| symbol.defined);
            }
            if global {
                symbols.retain(|symbol| symbol.global);
            }
            if let Some(section) = section {
                symbols.retain(|symbol| {
                    symbol
                        .section
                        .as_deref()
                        .is_some_and(|value| contains_case_insensitive(value, &section))
                });
            }
            if let Some(name) = name {
                symbols.retain(|symbol| contains_case_insensitive(&symbol.name, &name));
            }
            if let Some(sort) = sort {
                sort_symbols(&mut symbols, sort);
            }
            output::print_symbols(&symbols, &output_settings);
        }
        Command::Imports {
            path,
            dylib,
            name,
            lazy,
            weak,
            resolved,
            sort,
        } => {
            let image = load_image(path)?;
            let mut imports = image.imports().to_vec();
            if let Some(dylib) = dylib {
                imports.retain(|import| contains_case_insensitive(&import.dylib, &dylib));
            }
            if let Some(name) = name {
                imports.retain(|import| contains_case_insensitive(&import.name, &name));
            }
            if lazy {
                imports.retain(|import| import.is_lazy);
            }
            if weak {
                imports.retain(|import| import.is_weak);
            }
            if resolved {
                imports.retain(|import| import.address.is_some());
            }
            if let Some(sort) = sort {
                sort_imports(&mut imports, sort);
            }
            output::print_imports(&imports, &output_settings);
        }
        Command::Relocs {
            path,
            section,
            sort,
        } => {
            let image = load_image(path)?;
            let mut relocations = image.relocations().to_vec();
            if let Some(section) = section {
                relocations
                    .retain(|relocation| contains_case_insensitive(&relocation.section, &section));
            }
            if let Some(sort) = sort {
                sort_relocations(&mut relocations, sort);
            }
            output::print_relocations(&relocations, &output_settings);
        }
        Command::Dyld {
            path,
            dylibs,
            rpaths,
            exports,
            function_starts,
            bindings,
            stubs,
            helpers,
            name,
            dylib,
            source,
            binding_kind,
            stub_kind,
            export_kind,
            export_flag,
            ordinal,
            sort,
        } => {
            let image = load_image(path)?;
            let show_any =
                dylibs || rpaths || exports || function_starts || bindings || stubs || helpers;
            let mut view_options = if show_any {
                output::DyldViewOptions {
                    show_dylibs: dylibs,
                    show_rpaths: rpaths,
                    show_exports: exports,
                    show_function_starts: function_starts,
                    show_bindings: bindings,
                    show_stubs: stubs,
                    show_helpers: helpers,
                    name_filter: None,
                    dylib_filter: None,
                    source_filter: None,
                    binding_kind_filter: None,
                    stub_kind_filter: None,
                    export_kind_filter: None,
                    export_flag_filter: None,
                    ordinal_filter: None,
                    sort: None,
                }
            } else {
                output::DyldViewOptions::all()
            };
            view_options.name_filter = name;
            view_options.dylib_filter = dylib;
            view_options.source_filter = source.map(Into::into);
            view_options.binding_kind_filter = binding_kind.map(Into::into);
            view_options.stub_kind_filter = stub_kind.map(Into::into);
            view_options.export_kind_filter = export_kind.map(Into::into);
            view_options.export_flag_filter = export_flag.map(Into::into);
            view_options.ordinal_filter = ordinal;
            view_options.sort = sort.map(Into::into);
            output::print_dyld(&image, &view_options, &output_settings);
        }
        Command::Slices { path } => {
            let image = load_image(path)?;
            output::print_slices(&image, &output_settings);
        }
        Command::Kernelcache { path, entry } => {
            handle_kernelcache(path, entry.as_deref(), &output_settings)?;
        }
        Command::Codesign { path } => {
            handle_codesign(path, &output_settings)?;
        }
        Command::Headers { path } => {
            handle_headers(path, &output_settings)?;
        }
        Command::Swift { path, name } => {
            handle_swift(path, name.as_deref(), &output_settings)?;
        }
        Command::Objc {
            path,
            detail,
            owner,
            name_source,
            selector_source,
            category_source,
        } => {
            let image = load_image(path)?;
            output::print_objc(
                &image,
                &output::ObjcViewOptions {
                    detail: detail.into(),
                    owner_filter: owner,
                    name_source_filter: name_source.map(Into::into),
                    selector_source_filter: selector_source.map(Into::into),
                    category_source_filter: category_source.map(Into::into),
                },
                &output_settings,
            );
        }
        Command::Disasm {
            path,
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
            no_annotations,
            show_references,
            show_values,
            analysis,
        } => {
            let image = load_image(path)?;
            let execution = execute_disassembly(
                &image,
                DisasmFlagArgs {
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
                !no_annotations,
                show_values || analysis,
            )?;

            let analysis = analysis.then(|| {
                analyze_disassembly_with_image(
                    &image,
                    execution.target.clone(),
                    execution.start_address,
                    execution.end_address,
                    &execution.instructions,
                )
            });

            output::print_disassembly(
                analysis
                    .as_ref()
                    .map(|analysis| execution.view_with_analysis(analysis))
                    .unwrap_or_else(|| execution.view()),
                output::DisassemblyRenderOptions {
                    include_annotations: !no_annotations,
                    include_references: show_references,
                    include_values: show_values,
                },
                &output_settings,
            );
        }
        Command::Ui { port, no_open } => {
            ui::run(ui::UiConfig {
                port,
                open_browser: !no_open,
            })?;
        }
        Command::Analyze {
            path,
            image,
            refresh,
        } => {
            handle_analyze(path, refresh, image.as_deref(), &output_settings)?;
        }
        Command::Project { command } => handle_project_command(command, &output_settings)?,
        Command::Functions {
            project,
            name,
            limit,
        } => {
            handle_functions(project, name, limit, &output_settings)?;
        }
        Command::Xrefs {
            project,
            to,
            from,
            kind,
            limit,
        } => {
            handle_xrefs(project, to, from, kind, limit, &output_settings)?;
        }
        Command::Strings {
            project,
            name,
            class,
            min_len,
            limit,
        } => {
            handle_strings(project, name, class, min_len, limit, &output_settings)?;
        }
        Command::Annotate {
            project,
            function,
            rename,
            comment,
            tag,
            list,
            undo,
        } => {
            handle_annotate(
                project,
                function.as_deref(),
                rename.as_deref(),
                comment.as_deref(),
                tag.as_deref(),
                list,
                undo,
                &output_settings,
            )?;
        }
        Command::Search {
            project,
            query,
            kind,
            limit,
        } => {
            handle_search(project, &query, kind, limit, &output_settings)?;
        }
        Command::Summary {
            project,
            function,
            markdown,
        } => {
            handle_summary(project, &function, markdown, &output_settings)?;
        }
        Command::Decompile {
            project,
            function,
            all,
            out,
            r#assert,
        } => {
            if all {
                handle_decompile_all(project, out, &output_settings)?;
            } else {
                let function = function.ok_or_else(|| {
                    CliRunError::invalid_args("decompile requires --function or --all")
                })?;
                handle_decompile(project, &function, &r#assert, &output_settings)?;
            }
        }
        Command::Recon { path } => {
            handle_recon(path, &output_settings)?;
        }
        Command::Identify {
            project,
            threshold,
            corpus,
        } => {
            handle_identify(project, threshold, corpus, &output_settings)?;
        }
        Command::CorpusExport {
            project,
            out,
            library,
        } => {
            handle_corpus_export(project, out, library, &output_settings)?;
        }
        Command::Batch {
            inputs,
            out,
            fail_fast,
        } => {
            handle_batch(inputs, out, fail_fast, &output_settings)?;
        }
        Command::Trace {
            project,
            function,
            set,
            writes_to,
            register_at,
            budget,
        } => {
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
        Command::Frida {
            project,
            class,
            duration,
            max_calls,
        } => {
            handle_frida(project, &class, duration, max_calls, &output_settings)?;
        }
        Command::Debug {
            project,
            function,
            registers,
            persist,
        } => {
            handle_debug(project, &function, &registers, persist, &output_settings)?;
        }
        Command::Emulate {
            project,
            function,
            set,
            budget,
        } => {
            handle_emulate(project, &function, &set, budget, &output_settings)?;
        }
        Command::Type {
            project,
            r#struct,
            fields,
            bind,
            list,
            import_dwarf,
        } => {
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
        Command::Refine {
            project,
            apply,
            llm,
        } => {
            handle_refine(project, apply, llm, &output_settings)?;
        }
        Command::Query {
            project,
            from,
            to,
            callers_of,
            taint_from,
            taint_to,
        } => {
            handle_query(
                project,
                from.as_deref(),
                to.as_deref(),
                callers_of.as_deref(),
                taint_from.as_deref(),
                taint_to.as_deref(),
                &output_settings,
            )?;
        }
        Command::Match {
            left,
            right,
            transfer,
            fuzzy,
            threshold,
            actor,
        } => {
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
        Command::Timeline { projects } => {
            handle_timeline(projects, &output_settings)?;
        }
        Command::Diff {
            left,
            right,
            markdown,
            html,
            port,
            pseudocode,
        } => {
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
        Command::Serve { project } => {
            mcp::run_mcp(mcp::McpConfig { project })?;
        }
        Command::Cache { command } => handle_cache_command(command, &output_settings)?,
    }

    Ok(CliRunOutcome::Success)
}

fn sort_relocations(relocations: &mut [Relocation], sort: RelocationSortArg) {
    match sort {
        RelocationSortArg::Address => relocations.sort_by_key(|relocation| relocation.address),
        RelocationSortArg::Section => {
            relocations.sort_by_key(|relocation| (relocation.section.clone(), relocation.address))
        }
        RelocationSortArg::Size => relocations.sort_by_key(|relocation| relocation.size),
    }
}
