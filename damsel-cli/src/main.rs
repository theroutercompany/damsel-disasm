mod debug;
mod frida_bridge;
mod llm_refiner;
mod mcp;
mod output;
mod taint;
mod ui;

use clap::{ArgGroup, Parser, Subcommand, ValueEnum};
use damsel_core::{
    BinaryImage, CacheDependentRecord, CacheImageDependencyRecord, CacheImageRecord,
    CacheLookupResult, CacheReexportRecord, CacheSymbolImporterRecord, CacheSymbolProviderRecord,
    DecodedInstruction, DisassemblyAnalysis, DisassemblyCacheLinkSummary, DisassemblyCacheLinkUse,
    DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2, DisassemblyTarget, ExportFlagName,
    Import, ImportBindingKind, ObjcMethodRecord, ObjcNameSource, ObjcSelectorSource,
    ProjectedBinaryImage, Relocation, Section, SharedCache, SharedCacheMemberRole, StubKind,
    Symbol, SymbolKind, SymbolicationMatch,
};
use damsel_macho::{
    SharedCacheSession, analyze_disassembly_with_image, disassemble_v2, ingest_binary_image,
    ingest_projected_cache_image, inspect_shared_cache, load,
};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;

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
enum SectionSortArg {
    Address,
    Name,
    Size,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum SymbolSortArg {
    Address,
    Name,
    Size,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ImportSortArg {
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
enum DyldSortArg {
    Address,
    Name,
    Dylib,
    Source,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CacheImageSortArg {
    Name,
    Address,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CacheExportSortArg {
    Address,
    Name,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CacheDependencyKindArg {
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
enum DyldSourceArg {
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
enum DyldBindingKindArg {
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
enum DyldStubKindArg {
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
enum DyldExportKindArg {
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
enum DyldExportFlagArg {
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
enum ObjcDetailArg {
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
enum ObjcNameSourceArg {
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
enum ObjcSelectorSourceArg {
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
enum ObjcCategorySourceArg {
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
    fn is_class_method(self) -> bool {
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
enum ProjectCommand {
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
enum CacheCommand {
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

fn main() {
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

#[derive(Debug)]
pub(crate) struct CliRunError {
    code: &'static str,
    message: String,
    details: Option<String>,
}

impl CliRunError {
    fn invalid_args(message: impl Into<String>) -> Self {
        Self {
            code: "invalid_args",
            message: message.into(),
            details: None,
        }
    }

    fn command(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    pub(crate) fn to_error_response(&self) -> output::ErrorResponse {
        output::ErrorResponse {
            code: self.code,
            message: self.message.clone(),
            details: self.details.clone(),
        }
    }
}

impl fmt::Display for CliRunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.details {
            Some(details) => write!(f, "{}: {} ({details})", self.code, self.message),
            None => write!(f, "{}: {}", self.code, self.message),
        }
    }
}

impl Error for CliRunError {}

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

fn analyzer_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn fresh_project_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("{nanos:016x}-{}", std::process::id())
}

fn project_dir_for(target: &Path) -> PathBuf {
    let file_name = format!(
        "{}.damsel",
        target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    );
    target.with_file_name(file_name)
}

/// Deletes a project directory so `analyze --refresh` or `batch` can rebuild
/// it. Only a directory this tool provably wrote is deleted: its `project.db`
/// must be a damsel store (`damsel_project::is_project_store`: damsel's
/// schema, or an empty one left by a crash), and every entry must be a file
/// that `analyze` writes or Finder's `.DS_Store`, as a regular file or a
/// symlink to one (deleting a symlink removes the link only).
/// Without a `project.db`, only SQLite's side files of a deleted store may
/// remain: `project.db-shm` (a rebuildable index), and a zero-length
/// `project.db-wal` or `project.db-journal`.
/// Anything else, such as a user directory that shares the `<binary>.damsel`
/// name, notes saved inside a project, or a FIFO, fails with `not_a_project`
/// before anything is deleted.
fn remove_project_dir(project_dir: &Path) -> Result<(), CliRunError> {
    const DB: &str = "project.db";
    const SIDE_FILES: [&str; 3] = ["project.db-wal", "project.db-shm", "project.db-journal"];
    // Finder view settings, written into any folder a user opens.
    const FINDER: &str = ".DS_Store";
    let refuse = |reason: String| {
        CliRunError::command(
            "not_a_project",
            format!("refusing to delete `{}`: {reason}", project_dir.display()),
        )
    };
    let io_error = |e: std::io::Error| {
        CliRunError::command(
            "store_error",
            format!("failed to remove {}: {e}", project_dir.display()),
        )
    };

    // A symlink is not followed: deleting through it would empty the
    // project it points to.
    let is_real_dir = std::fs::symlink_metadata(project_dir).is_ok_and(|meta| meta.is_dir());
    if !is_real_dir {
        return Err(refuse("it is not a directory".to_string()));
    }
    // The store check runs before the listing: its read-only open may create
    // `project.db-shm`, which the listing must then include. It opens no
    // file that is not regular, so a FIFO cannot block it.
    let db_path = project_dir.join(DB);
    let has_db = std::fs::symlink_metadata(&db_path).is_ok();
    if has_db && !damsel_project::is_project_store(&db_path) {
        return Err(refuse(format!("it holds no damsel {DB}")));
    }

    let mut files = Vec::new();
    for entry in std::fs::read_dir(project_dir).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let name = entry.file_name();
        let known = name == DB
            || name == FINDER
            || name == damsel_project::TARGET_FILE
            || SIDE_FILES.iter().any(|side| name == *side);
        if !known {
            return Err(refuse(format!(
                "`{}` was not written by damsel analyze",
                name.to_string_lossy()
            )));
        }
        // `metadata` follows a symlink and opens nothing.
        if !std::fs::metadata(entry.path()).is_ok_and(|meta| meta.is_file()) {
            return Err(refuse(format!(
                "`{}` is not a regular file",
                name.to_string_lossy()
            )));
        }
        files.push((name, entry.path()));
    }

    if has_db {
        // A crash before the store writes its header leaves a zero-byte
        // file. `analyze` writes target.json only after the analysis commits,
        // so it never sits beside an empty store, and it is always a
        // descriptor.
        let empty_store = std::fs::metadata(&db_path).is_ok_and(|meta| meta.len() == 0);
        let has_target = files
            .iter()
            .any(|(name, _)| name == damsel_project::TARGET_FILE);
        if has_target
            && (empty_store
                || !matches!(
                    damsel_project::read_project_target(project_dir),
                    Ok(Some(_))
                ))
        {
            return Err(refuse(format!(
                "`{}` was not written by damsel analyze",
                damsel_project::TARGET_FILE
            )));
        }
    } else {
        // What a deletion that stopped after the store was gone leaves: side
        // files with no data of their own.
        let leftover = |(name, path): &(std::ffi::OsString, PathBuf)| {
            let empty = std::fs::metadata(path).is_ok_and(|meta| meta.len() == 0);
            name == "project.db-shm" || (empty && SIDE_FILES.iter().any(|side| name == *side))
        };
        let only_leftovers = files.iter().all(|file| file.0 == FINDER || leftover(file));
        if !only_leftovers || !files.iter().any(leftover) {
            return Err(refuse(format!("it holds no damsel {DB}")));
        }
    }

    // `project.db` goes last, so a deletion that stops part-way leaves a
    // directory this check still recognizes.
    files.sort_by_key(|(name, _)| name == DB);
    for (_, path) in files {
        std::fs::remove_file(path).map_err(io_error)?;
    }
    std::fs::remove_dir(project_dir).map_err(|e| {
        let left: Vec<String> = std::fs::read_dir(project_dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| format!("`{}`", entry.file_name().to_string_lossy()))
            .collect();
        CliRunError::command(
            "store_error",
            format!(
                "failed to remove {}: {e}; it now holds {}",
                project_dir.display(),
                left.join(", ")
            ),
        )
    })
}

fn resolve_project_dir(arg: &Path) -> Result<PathBuf, CliRunError> {
    let has_store = |dir: &Path| dir.join("project.db").is_file();
    if arg.is_dir() && has_store(arg) {
        return Ok(arg.to_path_buf());
    }
    let adjacent = project_dir_for(arg);
    if adjacent.is_dir() && has_store(&adjacent) {
        return Ok(adjacent);
    }
    Err(CliRunError::command(
        "project_not_found",
        format!("no project database found for `{}`", arg.display()),
    ))
}

/// Where a project's analyzed bytes can be re-materialized from.
#[derive(Debug, Clone)]
pub(crate) enum ProjectImageSource {
    /// A file on disk (legacy adjacent-file convention or an explicit
    /// `target.json` descriptor).
    File(PathBuf),
    /// An image projected from a dyld shared cache.
    SharedCache { cache: PathBuf, selector: String },
}

fn legacy_project_target_path(project_dir: &Path) -> Option<PathBuf> {
    project_dir
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".damsel"))
        .map(|stem| project_dir.with_file_name(stem))
}

/// Resolve the image source for a project: descriptor first, then the
/// legacy adjacent-file convention.
pub(crate) fn project_image_source(
    project_dir: &Path,
) -> Result<Option<ProjectImageSource>, CliRunError> {
    match damsel_project::read_project_target(project_dir) {
        Ok(Some(damsel_project::ProjectTarget::SharedCacheProjectedImage {
            cache_path,
            image_selector,
            ..
        })) => {
            return Ok(Some(ProjectImageSource::SharedCache {
                cache: PathBuf::from(cache_path),
                selector: image_selector,
            }));
        }
        Ok(Some(damsel_project::ProjectTarget::MachOImage { path })) => {
            return Ok(Some(ProjectImageSource::File(PathBuf::from(path))));
        }
        Ok(None) => {}
        Err(error) => {
            return Err(CliRunError::command(
                "target_read_error",
                format!("{}: {error}", project_dir.display()),
            ));
        }
    }
    Ok(legacy_project_target_path(project_dir)
        .filter(|path| path.is_file())
        .map(ProjectImageSource::File))
}

/// Load the exact image a project was analyzed from.
fn load_project_image(project_dir: &Path) -> Result<BinaryImage, CliRunError> {
    match project_image_source(project_dir)? {
        Some(ProjectImageSource::File(path)) => load_image(path),
        Some(ProjectImageSource::SharedCache { cache, selector }) => {
            let session = inspect_shared_cache(&cache).map_err(map_cache_error)?;
            session
                .project_image(&selector)
                .map(|projected| projected.image)
                .map_err(map_cache_error)
        }
        None => Err(CliRunError::command(
            "project_not_found",
            "project has no resolvable target; re-run `damsel analyze`",
        )),
    }
}

fn is_elf_file(path: &Path) -> bool {
    std::fs::read(path)
        .map(|bytes| bytes.len() >= 4 && bytes[0..4] == *b"\x7fELF")
        .unwrap_or(false)
}

fn looks_like_shared_cache(path: &Path) -> bool {
    std::fs::read(path)
        .map(|bytes| bytes.starts_with(b"dyld_v1"))
        .unwrap_or(false)
}

fn map_store_error(error: damsel_project::StoreError) -> CliRunError {
    match error {
        damsel_project::StoreError::AlreadyExists(path) => CliRunError::command(
            "project_exists",
            format!(
                "project already exists at `{}`; pass --refresh to rebuild",
                path.parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            ),
        ),
        damsel_project::StoreError::UnsupportedSchema {
            path,
            found,
            supported,
        } => CliRunError {
            code: "stale_schema",
            message: format!(
                "project at `{}` has schema version {found}; this damsel supports {supported}",
                path.display()
            ),
            details: None,
        },
        damsel_project::StoreError::ProjectNotFound(p) => {
            CliRunError::command("project_not_found", p)
        }
        other => CliRunError {
            code: "store_error",
            message: other.to_string(),
            details: None,
        },
    }
}

fn map_ingest_error(error: damsel_macho::IngestError) -> CliRunError {
    CliRunError::command("ingest_error", error.to_string())
}

fn project_json(value: serde_json::Value) -> String {
    serde_json::to_string(&value).unwrap_or_default()
}

fn handle_analyze(
    path: PathBuf,
    refresh: bool,
    image_selector: Option<&str>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_macho::{harvest_strings, harvest_xrefs, recover_functions};
    use damsel_project::{AnalysisProjectMeta, ProjectId, ProjectStore, open_store};

    if let Some(selector) = image_selector {
        return handle_analyze_cache_image(path, selector, refresh, output_settings);
    }

    if looks_like_shared_cache(&path) {
        return Err(CliRunError::command(
            "unsupported_input",
            "input is a dyld shared cache root; pass `--image <selector>` to analyze one projected image",
        ));
    }

    // Format branch (Wave 5B.2): ELF ingests seeds only — engine passes
    // (xrefs/recovery/strings) wait on the x86_64 decode mapper.
    let is_elf = std::fs::read(&path)
        .map(|bytes| bytes.len() >= 4 && bytes[0..4] == *b"\x7fELF")
        .unwrap_or(false);
    if is_elf {
        return handle_analyze_elf(path, refresh, output_settings);
    }

    let image = load_image(path.clone())?;
    let project_dir = project_dir_for(&path);
    if project_dir.exists() && !refresh {
        return Err(CliRunError::command(
            "project_exists",
            format!(
                "project already exists at `{}`; pass --refresh to rebuild",
                project_dir.display()
            ),
        ));
    }
    if refresh && project_dir.exists() {
        remove_project_dir(&project_dir)?;
    }
    let name = path
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_string());
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new(fresh_project_id()),
        name,
        analyzer_version: analyzer_version().to_string(),
    };
    let db_path = project_dir.join("project.db");
    let mut store =
        open_store(&db_path, damsel_project::Create::New, &meta).map_err(map_store_error)?;
    // One transaction per analysis (see the cache handler for rationale).
    store.begin_batch().map_err(map_store_error)?;
    let analysis = (|| {
        let outcome = ingest_binary_image(&mut store, &image, analyzer_version())
            .map_err(map_ingest_error)?;
        // Xref pass over seeded function windows (Wave 4 §4 pass 4–5).
        let function_addresses: Vec<u64> = damsel_project::function_summaries(&store)
            .map_err(map_store_error)?
            .iter()
            .map(|f| f.address)
            .collect();
        let xref_outcome = harvest_xrefs(
            &mut store,
            &image,
            outcome.source_id,
            &function_addresses,
            analyzer_version(),
        )
        .map_err(|e| CliRunError::command("xref_error", e.to_string()))?;
        let recovery_outcome = recover_functions(
            &mut store,
            &image,
            outcome.source_id,
            &function_addresses,
            analyzer_version(),
        )
        .map_err(|e| CliRunError::command("recovery_error", e.to_string()))?;
        let strings_outcome =
            harvest_strings(&mut store, &image, outcome.source_id, analyzer_version())
                .map_err(|e| CliRunError::command("strings_error", e.to_string()))?;
        Ok::<_, CliRunError>((outcome, xref_outcome, recovery_outcome, strings_outcome))
    })();
    let (outcome, xref_outcome, recovery_outcome, strings_outcome) = match analysis {
        Ok(values) => {
            store.commit_batch().map_err(map_store_error)?;
            values
        }
        Err(error) => {
            let _ = store.rollback_batch();
            return Err(error);
        }
    };
    let source_count = store.sources().map_err(map_store_error)?.len();
    let store_meta = store.meta().map_err(map_store_error)?;
    drop(store);

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "analyze",
            "project": store_meta,
            "project_path": project_dir.display().to_string(),
            "sources": source_count,
            "objects": outcome.object_count,
            "facts": outcome.fact_count,
            "function_windows": xref_outcome.function_windows,
            "xrefs": xref_outcome.xref_count,
            "function_bounds": recovery_outcome.bounds,
            "rank6_seeded": recovery_outcome.rank6_seeded,
            "recovery_problems": recovery_outcome.problems,
            "strings": strings_outcome.strings,
        });
        println!("{}", project_json(value));
    } else {
        println!("analyzed -> {}", project_dir.display());
        println!("  project_id  = {}", store_meta.project_id);
        println!("  sources     = {source_count}");
        println!("  objects     = {}", outcome.object_count);
        println!("  facts       = {}", outcome.fact_count);
        println!(
            "  xrefs       = {} ({} function windows)",
            xref_outcome.xref_count, xref_outcome.function_windows
        );
        println!(
            "  bounds      = {} ({} rank-6, {} problems)",
            recovery_outcome.bounds, recovery_outcome.rank6_seeded, recovery_outcome.problems
        );
        println!("  strings     = {}", strings_outcome.strings);
    }
    Ok(())
}

/// Analyze one image projected from a dyld shared cache (Wave 1 cache ingest
/// mapping): the project is anchored in the cache vmaddr space and carries
/// a `target.json` so later commands can re-project the same image.
fn handle_analyze_cache_image(
    cache_path: PathBuf,
    selector: &str,
    refresh: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_macho::{harvest_strings, harvest_xrefs, inspect_shared_cache, recover_functions};
    use damsel_project::{
        AnalysisProjectMeta, Create, ProjectId, ProjectStore, ProjectTarget, open_store,
        write_project_target,
    };

    let session = inspect_shared_cache(&cache_path).map_err(map_cache_error)?;
    let projected = session.project_image(selector).map_err(map_cache_error)?;
    let provenance = &projected.provenance;

    let cache_file_name = cache_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "dyld_shared_cache".to_string());
    let mut image_component = sanitize_project_component(&provenance.basename);
    // Caches ship images that share a basename (`/usr/lib/libz.1.dylib` and
    // its iOSSupport twin). Only those get the image index in the name, so
    // every other project keeps its directory.
    let same_basename = session.cache().images_by_basename(&provenance.basename);
    if same_basename.len() > 1 {
        image_component = format!("{image_component}.{}", provenance.image_id.image_index());
    }
    let project_dir = cache_project_dir(&cache_path, &cache_file_name, &image_component);

    if project_dir.exists() && !refresh {
        return Err(CliRunError::command(
            "project_exists",
            format!(
                "project already exists at `{}`; pass --refresh to rebuild",
                project_dir.display()
            ),
        ));
    }
    if refresh && project_dir.exists() {
        remove_project_dir(&project_dir)?;
    }

    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new(fresh_project_id()),
        name: format!("{cache_file_name}.{}", provenance.basename),
        analyzer_version: analyzer_version().to_string(),
    };
    let db_path = project_dir.join("project.db");
    let mut store = open_store(&db_path, Create::New, &meta).map_err(map_store_error)?;
    // One transaction for the whole analysis: WAL commits once instead of
    // once per fact. Large cache images emit >10^5 facts, and autocommit
    // fsync-per-fact turns a seconds-long ingest into minutes.
    store.begin_batch().map_err(map_store_error)?;
    let analysis = (|| {
        let outcome = ingest_projected_cache_image(&mut store, &projected, analyzer_version())
            .map_err(map_ingest_error)?;
        let function_addresses: Vec<u64> = damsel_project::function_summaries(&store)
            .map_err(map_store_error)?
            .iter()
            .map(|f| f.address)
            .collect();
        let xref_outcome = harvest_xrefs(
            &mut store,
            &projected.image,
            outcome.source_id,
            &function_addresses,
            analyzer_version(),
        )
        .map_err(|e| CliRunError::command("xref_error", e.to_string()))?;
        let recovery_outcome = recover_functions(
            &mut store,
            &projected.image,
            outcome.source_id,
            &function_addresses,
            analyzer_version(),
        )
        .map_err(|e| CliRunError::command("recovery_error", e.to_string()))?;
        let strings_outcome = harvest_strings(
            &mut store,
            &projected.image,
            outcome.source_id,
            analyzer_version(),
        )
        .map_err(|e| CliRunError::command("strings_error", e.to_string()))?;
        Ok::<_, CliRunError>((outcome, xref_outcome, recovery_outcome, strings_outcome))
    })();
    let (outcome, xref_outcome, recovery_outcome, strings_outcome) = match analysis {
        Ok(values) => {
            store.commit_batch().map_err(map_store_error)?;
            values
        }
        Err(error) => {
            let _ = store.rollback_batch();
            return Err(error);
        }
    };

    let source_count = store.sources().map_err(map_store_error)?.len();
    let store_meta = store.meta().map_err(map_store_error)?;
    drop(store);

    // Descriptor last: a failed analysis leaves no promise of a usable target.
    let descriptor_cache_path =
        std::fs::canonicalize(&cache_path).unwrap_or_else(|_| cache_path.clone());
    write_project_target(
        &project_dir,
        &ProjectTarget::shared_cache_image(
            descriptor_cache_path.display().to_string(),
            selector,
            provenance.install_name.clone(),
            provenance.cache_uuid.clone(),
            provenance.image_id.image_index(),
        ),
    )
    .map_err(|e| CliRunError::command("target_write_error", e.to_string()))?;

    let image_json = serde_json::json!({
        "install_name": provenance.install_name,
        "basename": provenance.basename,
        "cache_uuid": provenance.cache_uuid,
        "image_index": provenance.image_id.image_index(),
        "member": provenance.member_name,
        "image_base": format!("{:#x}", provenance.image_base_vmaddr),
    });
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "analyze",
            "project": store_meta,
            "project_path": project_dir.display().to_string(),
            "source_kind": "shared_cache_projected_image",
            "image": image_json,
            "sources": source_count,
            "objects": outcome.object_count,
            "facts": outcome.fact_count,
            "function_windows": xref_outcome.function_windows,
            "xrefs": xref_outcome.xref_count,
            "function_bounds": recovery_outcome.bounds,
            "rank6_seeded": recovery_outcome.rank6_seeded,
            "recovery_problems": recovery_outcome.problems,
            "strings": strings_outcome.strings,
        });
        println!("{}", project_json(value));
    } else {
        println!("analyzed -> {}", project_dir.display());
        println!("  project_id  = {}", store_meta.project_id);
        println!("  source      = shared_cache_projected_image");
        println!(
            "  image       = {} (cache {} #{}, member {})",
            provenance.install_name,
            provenance.cache_uuid,
            provenance.image_id.image_index(),
            provenance.member_name
        );
        println!("  sources     = {source_count}");
        println!("  objects     = {}", outcome.object_count);
        println!("  facts       = {}", outcome.fact_count);
        println!(
            "  xrefs       = {} ({} function windows)",
            xref_outcome.xref_count, xref_outcome.function_windows
        );
        println!(
            "  bounds      = {} ({} rank-6, {} problems)",
            recovery_outcome.bounds, recovery_outcome.rank6_seeded, recovery_outcome.problems
        );
        println!("  strings     = {}", strings_outcome.strings);
    }
    Ok(())
}

fn sanitize_project_component(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "image".to_string()
    } else {
        cleaned
    }
}

/// Cache projects default to the cache's directory. System caches live on
/// read-only volumes, so fall back to a per-user projects root
/// (`DAMSEL_PROJECTS_DIR`, else `~/Library/Application Support/damsel/projects`).
fn cache_project_dir(cache_path: &Path, cache_file_name: &str, image_component: &str) -> PathBuf {
    let dir_name = format!("{cache_file_name}.{image_component}.damsel");
    let writable_parent = cache_path.parent().filter(|parent| dir_is_writable(parent));
    match writable_parent {
        Some(parent) => parent.join(dir_name),
        None => projects_root().join(dir_name),
    }
}

fn projects_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("DAMSEL_PROJECTS_DIR") {
        return PathBuf::from(dir);
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("Library/Application Support/damsel/projects");
    }
    std::env::temp_dir().join("damsel-projects")
}

fn dir_is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".damsel-write-probe-{}", std::process::id()));
    match std::fs::write(&probe, b"") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn handle_batch(
    inputs: PathBuf,
    out_dir: PathBuf,
    fail_fast: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let list = std::fs::read_to_string(&inputs)
        .map_err(|e| CliRunError::command("invalid_args", format!("{}: {e}", inputs.display())))?;
    std::fs::create_dir_all(&out_dir)
        .map_err(|e| CliRunError::command("store_error", format!("{}: {e}", out_dir.display())))?;
    let results_path = out_dir.join("batch.jsonl");
    let mut results = std::fs::File::create(&results_path).map_err(|e| {
        CliRunError::command("store_error", format!("{}: {e}", results_path.display()))
    })?;

    let write_error = |e: std::io::Error| {
        CliRunError::command("store_error", format!("{}: {e}", results_path.display()))
    };

    use std::io::Write;
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut used_dirs = BTreeSet::new();
    for line in list.lines().filter(|l| !l.trim().is_empty()) {
        let path = std::path::PathBuf::from(line.trim());
        let entry = match run_batch_target(&path, &out_dir, &mut used_dirs) {
            Ok(entry) => {
                passed += 1;
                entry
            }
            Err(entry) => {
                failed += 1;
                if fail_fast {
                    writeln!(
                        results,
                        "{}",
                        serde_json::to_string(&entry).unwrap_or_default()
                    )
                    .map_err(write_error)?;
                    return Err(CliRunError::command(
                        "batch_failed",
                        format!("{} failed (fail-fast)", path.display()),
                    ));
                }
                entry
            }
        };
        writeln!(
            results,
            "{}",
            serde_json::to_string(&entry).unwrap_or_default()
        )
        .map_err(write_error)?;
    }

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "batch",
            "passed": passed,
            "failed": failed,
            "results": results_path.display().to_string(),
        });
        println!("{}", project_json(value));
    } else {
        println!(
            "batch: {passed} passed, {failed} failed -> {}",
            results_path.display()
        );
    }
    if failed > 0 {
        return Err(CliRunError::command(
            "batch_failed",
            format!(
                "{failed} of {} targets failed; see {}",
                passed + failed,
                results_path.display()
            ),
        ));
    }
    Ok(())
}

fn run_batch_target(
    path: &std::path::Path,
    out_dir: &std::path::Path,
    used_dirs: &mut BTreeSet<String>,
) -> Result<serde_json::Value, serde_json::Value> {
    let name = path
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "target".into());

    let is_elf = std::fs::read(path)
        .map(|bytes| bytes.len() >= 4 && bytes[0..4] == *b"\x7fELF")
        .unwrap_or(false);

    // A later input with the same stem (`libfoo.dylib` from two SDKs) gets a
    // numbered directory instead of replacing a project made in this run.
    // Stems compare without case: `Foo` and `foo` share a directory on a
    // case-insensitive volume.
    let mut dir_name = format!("{name}.damsel");
    let mut copy = 1;
    while !used_dirs.insert(dir_name.to_lowercase()) {
        copy += 1;
        dir_name = format!("{name}-{copy}.damsel");
    }
    let project_dir = out_dir.join(dir_name);
    if project_dir.exists()
        && let Err(error) = remove_project_dir(&project_dir)
    {
        return Err(serde_json::json!({
            "input": line_of(path),
            "status": "error",
            "error": error.code,
            "message": error.message,
        }));
    }
    let meta = damsel_project::AnalysisProjectMeta {
        project_id: damsel_project::ProjectId::new(format!("batch-{name}")),
        name: name.clone(),
        analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    let db_path = project_dir.join("project.db");
    let Ok(mut store) = damsel_project::open_store(&db_path, damsel_project::Create::New, &meta)
    else {
        return Err(
            serde_json::json!({"input": line_of(path), "status": "error", "error": "store_create_failed"}),
        );
    };

    // One transaction per target: one fsync instead of one per fact.
    if let Err(error) = store.begin_batch() {
        return Err(
            serde_json::json!({"input": line_of(path), "status": "error", "error": error.to_string()}),
        );
    }
    let outcome = if is_elf {
        match damsel_elf::load(path) {
            Ok(image) => {
                damsel_elf::ingest_elf_image(&mut store, &image, env!("CARGO_PKG_VERSION"))
                    .map(|o| (o.source_id, o.fact_count))
                    .map_err(|e| e.to_string())
            }
            Err(e) => Err(e.to_string()),
        }
    } else {
        match damsel_macho::load(path) {
            Ok(image) => {
                damsel_macho::ingest_binary_image(&mut store, &image, env!("CARGO_PKG_VERSION"))
                    .map(|o| (o.source_id, o.fact_count))
                    .map_err(|e| e.to_string())
            }
            Err(e) => Err(e.to_string()),
        }
    };
    let outcome = match outcome {
        Ok(counts) => store
            .commit_batch()
            .map(|()| counts)
            .map_err(|e| e.to_string()),
        Err(error) => {
            let _ = store.rollback_batch();
            Err(error)
        }
    };

    match outcome {
        Ok((_source_id, fact_count)) => Ok(serde_json::json!({
            "input": line_of(path),
            "status": "ok",
            "project": project_dir.display().to_string(),
            "target": name,
            "format": if is_elf { "elf" } else { "macho" },
            "facts": fact_count,
        })),
        Err(error) => Err(serde_json::json!({
            "input": line_of(path),
            "status": "error",
            "error": error,
        })),
    }
}

fn line_of(path: &std::path::Path) -> String {
    path.display().to_string()
}

fn handle_taint_query(
    project_dir: PathBuf,
    source_target: &str,
    sink_target: Option<&str>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let engine = crate::taint::engine_for(&project_dir)
        .map_err(|e| CliRunError::command("taint_error", e))?;
    let meta = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = damsel_project::open_store(
        &project_dir.join("project.db"),
        damsel_project::Create::Existing,
        &meta,
    )
    .map_err(map_store_error)?;

    let label = |address: u64| -> String {
        engine
            .names
            .get(&address)
            .cloned()
            .unwrap_or_else(|| format!("sub_{address:x}"))
    };

    if let Some(sink) = sink_target {
        let source = resolve_query_target(&store, source_target)?;
        let sink = resolve_query_target(&store, sink)?;
        match engine.path(source, sink) {
            Some(hops) => {
                if output_settings.format == output::OutputFormat::Json {
                    let value = serde_json::json!({
                        "command": "query",
                        "action": "taint",
                        "from": label(source),
                        "to": label(sink),
                        "reachable": true,
                        "hops": hops.iter().map(|hop| serde_json::json!({
                            "from": label(hop.from_function),
                            "to": label(hop.to_function),
                            "via": hop.via,
                            "site": format!("{:#x}", hop.site),
                        })).collect::<Vec<_>>(),
                    });
                    println!("{}", project_json(value));
                } else {
                    println!(
                        "taint: parameters of {} reach parameters of {} via:",
                        label(source),
                        label(sink)
                    );
                    for hop in &hops {
                        println!(
                            "  {} -> {} ({} at {:#x})",
                            label(hop.from_function),
                            label(hop.to_function),
                            hop.via,
                            hop.site
                        );
                    }
                }
            }
            None => {
                if output_settings.format == output::OutputFormat::Json {
                    println!(
                        "{}",
                        project_json(serde_json::json!({
                            "command": "query",
                            "action": "taint",
                            "from": label(source),
                            "to": label(sink),
                            "reachable": false,
                        }))
                    );
                } else {
                    println!(
                        "taint: parameters of {} do NOT reach parameters of {}",
                        label(source),
                        label(sink)
                    );
                }
            }
        }
        return Ok(());
    }

    // No sink: report everything the source reaches, plus its own
    // escape facts (return/memory).
    let source = resolve_query_target(&store, source_target)?;
    let reachable = engine.reachable_from(source);
    let Some(summary) = engine.summaries.get(&source) else {
        return Err(CliRunError::command(
            "function_not_found",
            format!("no summary for `{source_target}` (bounded functions only)"),
        ));
    };
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "query",
            "action": "taint",
            "from": label(source),
            "returns_taint_slots": summary.returns_taint.count_ones(),
            "stores_taint_slots": summary.stores_taint.count_ones(),
            "indirect_calls": summary.indirect_calls.len(),
            "reachable": reachable.keys().map(|address| serde_json::json!({
                "function": label(*address),
                "hops": reachable[address].iter().map(|hop| serde_json::json!({
                    "from": label(hop.from_function),
                    "to": label(hop.to_function),
                    "via": hop.via,
                    "site": format!("{:#x}", hop.site),
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
    } else {
        println!(
            "taint from {} ({}): returns={} slots, memory={} slots, indirect calls={}",
            label(source),
            format!("{source:#x}"),
            summary.returns_taint.count_ones(),
            summary.stores_taint.count_ones(),
            summary.indirect_calls.len()
        );
        for (address, hops) in &reachable {
            println!("  reaches {} via {} hop(s)", label(*address), hops.len());
        }
    }
    Ok(())
}

fn resolve_query_target(
    store: &damsel_project::StoreHandle,
    target: &str,
) -> Result<u64, CliRunError> {
    if let Some(hex) = target.strip_prefix("0x") {
        return u64::from_str_radix(hex, 16)
            .map_err(|_| CliRunError::invalid_args(format!("bad address: {target}")));
    }
    let summaries = damsel_project::function_summaries(store).map_err(map_store_error)?;
    let matches: Vec<_> = summaries
        .iter()
        .filter(|summary| summary.name.as_deref() == Some(target))
        .collect();
    match matches.as_slice() {
        [one] => Ok(one.address),
        [] => Err(CliRunError::command(
            "function_not_found",
            format!("no function named `{target}` (renames included)"),
        )),
        many => Err(CliRunError::command(
            "ambiguous_function",
            format!("`{target}` matches {} functions; pass 0xADDR", many.len()),
        )),
    }
}

fn handle_trace(
    project: PathBuf,
    selector: &str,
    seeds: &[String],
    writes_to: Option<&str>,
    register_at: Option<&str>,
    budget: usize,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_decomp::record_trace;

    let project_dir = resolve_project_dir(&project)?;
    if let Some(ProjectImageSource::File(target)) = project_image_source(&project_dir)? {
        if is_elf_file(&target) {
            return Err(CliRunError::command(
                "trace_unsupported",
                "trace v1 supports Mach-O arm64 projects",
            ));
        }
    }
    let image = load_project_image(&project_dir)?;
    let request = damsel_core::DisassemblyRequestV2 {
        target: if let Some(hex) = selector.strip_prefix("0x") {
            damsel_core::DisassemblyTarget::Address(
                u64::from_str_radix(hex, 16)
                    .map_err(|_| CliRunError::invalid_args("bad address"))?,
            )
        } else {
            damsel_core::DisassemblyTarget::Symbol(selector.to_string())
        },
        range: None,
        limit: damsel_core::DisassemblyLimit::Unlimited,
        options: damsel_core::DisassemblyOptions {
            include_annotations: true,
            include_value_flow: false,
        },
    };
    let result = disassemble_v2(&image, &request).map_err(map_macho_error)?;
    if result.instructions.is_empty() {
        return Err(CliRunError::command(
            "function_not_found",
            selector.to_string(),
        ));
    }
    let lifted = damsel_decomp::lift_arm64(&result.instructions);

    let mut initial = std::collections::BTreeMap::new();
    for seed in seeds {
        let (register, value) = seed.split_once('=').ok_or_else(|| {
            CliRunError::invalid_args(format!("bad --set (want REG=VALUE): {seed}"))
        })?;
        let value = u64::from_str_radix(value.trim_start_matches("0x"), 16)
            .map_err(|_| CliRunError::invalid_args(format!("bad --set value: {seed}")))?;
        initial.insert(register.to_ascii_lowercase(), value);
    }

    let (trace, _outcome) = record_trace(&lifted, &initial, budget);

    if let Some(address_raw) = writes_to {
        let address =
            u64::from_str_radix(address_raw.trim_start_matches("0x"), 16).map_err(|_| {
                CliRunError::invalid_args(format!("bad --writes-to address: {address_raw}"))
            })?;
        let writes = trace.writes_to(address);
        if output_settings.format == output::OutputFormat::Json {
            let value = serde_json::json!({
                "command": "trace",
                "action": "writes_to",
                "address": format!("{address:#x}"),
                "writes": writes.iter().map(|(step, bytes)| serde_json::json!({
                    "step": step,
                    "bytes": bytes.iter().map(|b| format!("{b:02x}")).collect::<String>(),
                })).collect::<Vec<_>>(),
            });
            println!("{}", project_json(value));
        } else {
            println!("writes to {address:#x}: {}", writes.len());
            for (step, bytes) in &writes {
                let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                println!("  step {step}: {hex}");
            }
        }
        return Ok(());
    }

    if let Some(query) = register_at {
        let (register, step_raw) = query.split_once(':').ok_or_else(|| {
            CliRunError::invalid_args(format!("bad --register-at (want REG:STEP): {query}"))
        })?;
        let step: usize = step_raw
            .parse()
            .map_err(|_| CliRunError::invalid_args(format!("bad step: {step_raw}")))?;
        let value = trace.register_at(register, step);
        if output_settings.format == output::OutputFormat::Json {
            let value = serde_json::json!({
                "command": "trace",
                "action": "register_at",
                "register": register,
                "step": step,
                "value": value.map(|v| format!("{v:#x}")),
            });
            println!("{}", project_json(value));
        } else if let Some(value) = value {
            println!("{register} at step {step} = {value:#x}");
        } else {
            println!("{register} not written by step {step}");
        }
        return Ok(());
    }

    // Default: timeline report.
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "trace",
            "function": selector,
            "budget": budget,
            "outcome": trace.outcome,
            "steps": trace.steps.len(),
            "total_writes": trace.total_writes,
            "timeline": trace.steps.iter().map(|step| serde_json::json!({
                "step": step.step,
                "pc": format!("{:#x}", step.pc),
                "statement": step.statement,
                "registers": step.registers_written.iter().map(|(k, v)| format!("{k}={v:#x}")).collect::<Vec<_>>(),
                "writes": step.memory_writes.keys().map(|a| format!("{a:#x}")).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    println!(
        "trace: {} ({} steps, outcome {}, {} writes)",
        selector,
        trace.steps.len(),
        trace.outcome,
        trace.total_writes
    );
    for step in trace.steps.iter().take(20) {
        let registers: Vec<String> = step
            .registers_written
            .iter()
            .map(|(k, v)| format!("{k}={v:#x}"))
            .collect();
        println!(
            "  {:>3} {:#010x}  {:<30} {} {}",
            step.step,
            step.pc,
            step.statement,
            registers.join(" "),
            if step.memory_writes.is_empty() {
                String::new()
            } else {
                format!(
                    "[writes: {:?}]",
                    step.memory_writes.keys().collect::<Vec<_>>()
                )
            }
        );
    }
    Ok(())
}

fn handle_frida(
    project: PathBuf,
    classes: &[String],
    duration: u64,
    max_calls: usize,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let project_dir = resolve_project_dir(&project)?;
    let binary_path = project_image_source(&project_dir)?
        .map(|source| match source {
            ProjectImageSource::File(path) => path,
            ProjectImageSource::SharedCache { .. } => PathBuf::new(),
        })
        .unwrap_or_default();
    if binary_path.as_os_str().is_empty() || !binary_path.is_file() {
        return Err(CliRunError::command(
            "frida_unsupported",
            "frida bridge requires a standalone executable target",
        ));
    }

    let class_refs: Vec<&str> = classes.iter().map(|s| s.as_str()).collect();
    let report =
        crate::frida_bridge::trace_method_calls(&binary_path, &class_refs, duration, max_calls)
            .map_err(|e| CliRunError::command("frida_error", e))?;

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "frida",
            "target": report.target,
            "calls": report.calls,
            "modules": report.modules,
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    println!(
        "frida: {} ({} calls, {} modules)",
        report.target,
        report.calls.len(),
        report.modules.len()
    );
    for call in report.calls.iter().take(20) {
        println!(
            "  {} {}{} ({})",
            call.class_name,
            if call.is_class_method { "+" } else { "-" },
            call.method_name,
            call.args.join(", ")
        );
    }
    Ok(())
}

fn handle_debug(
    project: PathBuf,
    selector: &str,
    registers: &[String],
    persist: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let project_dir = resolve_project_dir(&project)?;

    // Resolve the function (renames included) for the report; the
    // breakpoint uses the name directly.
    let store_meta = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = damsel_project::open_store(
        &project_dir.join("project.db"),
        damsel_project::Create::Existing,
        &store_meta,
    )
    .map_err(map_store_error)?;
    let summaries = damsel_project::function_summaries(&store).map_err(map_store_error)?;
    let resolved = summaries
        .iter()
        .find(|s| s.name.as_deref() == Some(selector))
        .ok_or_else(|| {
            CliRunError::command(
                "function_not_found",
                format!("no function named `{selector}`"),
            )
        })?;

    let binary_path = project_image_source(&project_dir)?
        .map(|source| match source {
            ProjectImageSource::File(path) => path,
            ProjectImageSource::SharedCache { cache, selector } => {
                // Cache-backed targets cannot run standalone; note honestly.
                let _ = (cache, selector);
                PathBuf::new()
            }
        })
        .unwrap_or_default();
    if binary_path.as_os_str().is_empty() || !binary_path.is_file() {
        return Err(CliRunError::command(
            "debug_unsupported",
            "debugging requires a standalone executable target (cache images are not runnable)",
        ));
    }

    let register_refs: Vec<&str> = registers.iter().map(|s| s.as_str()).collect();
    let report = crate::debug::debug_function(&binary_path, selector, &register_refs)
        .map_err(|e| CliRunError::command("debug_error", e))?;

    // Persist register observations as facts when asked.
    let mut persisted = 0;
    if persist && !report.stops.is_empty() {
        use damsel_project::{
            AnalysisFact, Confidence, FactKind, FactProvenance, ObjectId, ProjectStore as _,
            TypedStore as _,
        };
        let mut store = damsel_project::open_store(
            &project_dir.join("project.db"),
            damsel_project::Create::Existing,
            &store_meta,
        )
        .map_err(map_store_error)?;
        let source_id = store
            .sources()
            .map_err(map_store_error)?
            .first()
            .map(|r| r.source_id)
            .ok_or_else(|| CliRunError::command("project_not_found", "no sources"))?;
        for stop in &report.stops {
            for observation in &stop.registers {
                store
                    .put_fact(AnalysisFact {
                        source_id,
                        object_id: Some(ObjectId::new("instruction", format!("{:#x}", stop.pc))),
                        kind: FactKind::new("runtime_register"),
                        payload: format!(
                            "{}={:#x}|function={}|stop={}",
                            observation.register,
                            observation.value,
                            stop.function,
                            stop.stop_reason
                        ),
                        confidence: Confidence::Strong,
                        provenance: FactProvenance::analyzer("lldb_v1", "debugger"),
                    })
                    .map_err(map_store_error)?;
                persisted += 1;
            }
        }
    }

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "debug",
            "function": selector,
            "address": format!("{:#x}", resolved.address),
            "target": report.target,
            "stops": report.stops,
            "persisted_facts": persisted,
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    println!("debug: {} ({:#x}) under lldb", selector, resolved.address);
    for stop in &report.stops {
        println!(
            "  stopped at {:#x} in {} ({})",
            stop.pc, stop.function, stop.stop_reason
        );
        for observation in &stop.registers {
            println!("    {:<6} = {:#x}", observation.register, observation.value);
        }
        for frame in stop.backtrace.iter().take(5) {
            println!("    {frame}");
        }
    }
    if persisted > 0 {
        println!("persisted: {persisted} runtime_register facts (pass lldb_v1)");
    }
    Ok(())
}

fn handle_emulate(
    project: PathBuf,
    selector: &str,
    seeds: &[String],
    budget: usize,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_decomp::{EmulationOutcome, Emulator};

    let project_dir = resolve_project_dir(&project)?;
    if let Some(ProjectImageSource::File(target)) = project_image_source(&project_dir)? {
        if is_elf_file(&target) {
            return Err(CliRunError::command(
                "emulate_unsupported",
                "emulation v1 supports Mach-O arm64 projects",
            ));
        }
    }
    let image = load_project_image(&project_dir)?;
    let decompiled = decompile_project_function(&image, selector)
        .map_err(|e| CliRunError::command("function_not_found", e.to_string()))?;

    // Re-lift through the IR (the decompile core renders; emulate needs
    // the IR function itself).
    let request = damsel_core::DisassemblyRequestV2 {
        target: if let Some(hex) = selector.strip_prefix("0x") {
            damsel_core::DisassemblyTarget::Address(
                u64::from_str_radix(hex, 16)
                    .map_err(|_| CliRunError::invalid_args("bad address"))?,
            )
        } else {
            damsel_core::DisassemblyTarget::Symbol(selector.to_string())
        },
        range: None,
        limit: damsel_core::DisassemblyLimit::Unlimited,
        options: damsel_core::DisassemblyOptions {
            include_annotations: true,
            include_value_flow: false,
        },
    };
    let result = disassemble_v2(&image, &request).map_err(map_macho_error)?;
    if result.instructions.is_empty() {
        return Err(CliRunError::command(
            "function_not_found",
            selector.to_string(),
        ));
    }
    let lifted = damsel_decomp::lift_arm64(&result.instructions);
    let _ = decompiled;

    let mut emulator = Emulator::with_image(&image, budget);
    for seed in seeds {
        let (register, value) = seed.split_once('=').ok_or_else(|| {
            CliRunError::invalid_args(format!("bad --set (want REG=VALUE): {seed}"))
        })?;
        let value = u64::from_str_radix(value.trim_start_matches("0x"), 16)
            .map_err(|_| CliRunError::invalid_args(format!("bad --set value: {seed}")))?;
        emulator.set_register(&register.to_ascii_lowercase(), value);
    }
    let outcome = emulator.run(&lifted);

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "emulate",
            "function": selector,
            "budget": budget,
            "outcome": match &outcome {
                EmulationOutcome::Returned { steps, registers } => serde_json::json!({
                    "kind": "returned", "steps": steps,
                    "registers": registers.iter().map(|(k, v)| serde_json::json!({
                        "register": k, "value": format!("{v:#x}"),
                    })).collect::<Vec<_>>(),
                }),
                EmulationOutcome::Branched { target, steps } => serde_json::json!({
                    "kind": "branched", "target": format!("{target:#x}"), "steps": steps,
                }),
                EmulationOutcome::BudgetExhausted { steps, pc } => serde_json::json!({
                    "kind": "budget_exhausted", "steps": steps, "pc": format!("{pc:#x}"),
                }),
                EmulationOutcome::Unsupported { at_step, what } => serde_json::json!({
                    "kind": "unsupported", "step": at_step, "what": what,
                }),
            },
            "memory_writes": emulator.memory.writes().len(),
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    match &outcome {
        EmulationOutcome::Returned { steps, registers } => {
            println!("returned after {steps} steps; registers:");
            for (register, value) in registers {
                println!("  {register:<6} = {value:#x}");
            }
        }
        EmulationOutcome::Branched { target, steps } => {
            println!("branched to {target:#x} after {steps} steps (outside window)");
        }
        EmulationOutcome::BudgetExhausted { steps, pc } => {
            println!("budget exhausted after {steps} steps near {pc:#x}");
        }
        EmulationOutcome::Unsupported { at_step, what } => {
            println!("unsupported at step {at_step}: {what}");
        }
    }
    println!("memory writes: {}", emulator.memory.writes().len());
    Ok(())
}

/// Convert a project's type table into renderer hints (plan feature 7,
/// slice 2): bindings whose struct is declared survive; dangling ones
/// are dropped, never guessed.
fn project_type_hints(
    store: &damsel_project::StoreHandle,
) -> Result<damsel_decomp::TypeHints, CliRunError> {
    use damsel_recon_catalog::types::TypeTable;
    let table = TypeTable::from_store(store).map_err(|e| CliRunError::command("type_error", e))?;
    let mut hints = damsel_decomp::TypeHints::new();
    for (base, struct_name) in &table.bindings {
        let Some(decl) = table.structs.get(struct_name) else {
            continue;
        };
        hints.bind(
            base,
            decl.fields
                .iter()
                .map(|field| damsel_decomp::StructFieldHint {
                    offset: field.offset,
                    field_name: field.field_name.clone(),
                })
                .collect(),
        );
    }
    Ok(hints)
}

/// Resolve a DWARF source for a project target: its own `__DWARF`
/// segment when present, else a sibling `.dSYM` bundle.
fn dwarf_source_for(project_dir: &Path) -> Option<PathBuf> {
    let target = match project_image_source(project_dir).ok()? {
        Some(ProjectImageSource::File(path)) => path,
        _ => return None,
    };
    // Own debug sections?
    if let Ok(bytes) = std::fs::read(&target) {
        if bytes.windows(10).any(|w| w == b"__debug_in".as_ref()) {
            return Some(target);
        }
    }
    // Sibling dSYM bundle.
    let name = target.file_name()?.to_string_lossy().into_owned();
    let dsym = target
        .parent()?
        .join(format!("{name}.dSYM/Contents/Resources/DWARF/{name}"));
    dsym.is_file().then_some(dsym)
}

fn handle_type(
    project: PathBuf,
    struct_name: Option<String>,
    fields: &[String],
    binds: &[String],
    list: bool,
    import_dwarf: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, open_store};
    use damsel_recon_catalog::types::{StructDecl, StructField, TypeTable};

    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let mut store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;

    if import_dwarf {
        let Some(source) = dwarf_source_for(&project_dir) else {
            return Err(CliRunError::command(
                "dwarf_unavailable",
                "no DWARF in the target and no sibling .dSYM bundle",
            ));
        };
        let imported = damsel_macho::import_structs(&source)
            .map_err(|e| CliRunError::command("type_error", e.to_string()))?;
        if imported.is_empty() {
            return Err(CliRunError::command(
                "dwarf_unavailable",
                format!("{} carried no named struct declarations", source.display()),
            ));
        }
        let actor = "dwarf-import";
        let mut declared = 0;
        let total_fields = imported.iter().map(|s| s.fields.len()).sum::<usize>();
        for dwarf_struct in &imported {
            let decl = StructDecl {
                name: dwarf_struct.name.clone(),
                fields: dwarf_struct
                    .fields
                    .iter()
                    .map(|field| StructField {
                        offset: field.offset,
                        type_name: field.type_name.clone(),
                        field_name: field.field_name.clone(),
                    })
                    .collect(),
            };
            TypeTable::declare(&mut store, &decl, actor)
                .map_err(|e| CliRunError::command("type_error", e))?;
            declared += 1;
        }
        if output_settings.format == output::OutputFormat::Json {
            println!(
                "{}",
                project_json(serde_json::json!({
                    "command": "type",
                    "action": "import_dwarf",
                    "source": source.display().to_string(),
                    "structs": declared,
                    "fields": total_fields,
                    "actor": actor,
                }))
            );
        } else {
            println!(
                "imported {declared} structs ({total_fields} fields) from {} (actor {actor})",
                source.display()
            );
        }
        return Ok(());
    }

    if list {
        let table =
            TypeTable::from_store(&store).map_err(|e| CliRunError::command("type_error", e))?;
        if output_settings.format == output::OutputFormat::Json {
            let value = serde_json::json!({
                "command": "type",
                "action": "list",
                "count": table.structs.len(),
                "structs": table.structs.values().collect::<Vec<_>>(),
            });
            println!("{}", project_json(value));
        } else {
            println!("types: {}", table.structs.len());
            for decl in table.structs.values() {
                println!("struct {} {{", decl.name);
                for field in &decl.fields {
                    println!(
                        "    +{:#06x} {} {};",
                        field.offset, field.type_name, field.field_name
                    );
                }
                println!("}}");
            }
        }
        return Ok(());
    }

    // Bindings: --bind REG=STRUCT (works with or without a --struct in
    // the same invocation).
    if !binds.is_empty() {
        for raw in binds {
            let (register, target_struct) = raw.split_once('=').ok_or_else(|| {
                CliRunError::invalid_args(format!("bad --bind (want REG=STRUCT): {raw}"))
            })?;
            if register.is_empty() || target_struct.is_empty() {
                return Err(CliRunError::invalid_args(format!("bad --bind: {raw}")));
            }
            let table =
                TypeTable::from_store(&store).map_err(|e| CliRunError::command("type_error", e))?;
            if !table.structs.contains_key(target_struct) {
                return Err(CliRunError::command(
                    "type_error",
                    format!("cannot bind {register} to undeclared struct `{target_struct}`"),
                ));
            }
            let actor = annotation_actor();
            TypeTable::bind(&mut store, register, target_struct, &actor)
                .map_err(|e| CliRunError::command("type_error", e))?;
            if output_settings.format == output::OutputFormat::Json {
                println!(
                    "{}",
                    project_json(serde_json::json!({
                        "command": "type",
                        "action": "bind",
                        "register": register,
                        "struct": target_struct,
                        "actor": actor,
                    }))
                );
            } else {
                println!("bound {register} -> {target_struct} (actor {actor})");
            }
        }
        if struct_name.is_none() {
            return Ok(());
        }
    }

    let Some(name) = struct_name else {
        return Err(CliRunError::invalid_args(
            "pass --struct NAME --field 0xOFF:TYPE:NAME (repeatable), --bind REG=STRUCT, or --list",
        ));
    };
    if fields.is_empty() {
        return Err(CliRunError::invalid_args(
            "--struct requires at least one --field",
        ));
    }
    let mut parsed = Vec::new();
    for field in fields {
        let mut segments = field.splitn(3, ':');
        let offset = segments
            .next()
            .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
            .ok_or_else(|| {
                CliRunError::invalid_args(format!("bad --field (want 0xOFF:TYPE:NAME): {field}"))
            })?;
        let type_name = segments
            .next()
            .ok_or_else(|| CliRunError::invalid_args(format!("bad --field type: {field}")))?
            .to_string();
        let field_name = segments
            .next()
            .ok_or_else(|| CliRunError::invalid_args(format!("bad --field name: {field}")))?
            .to_string();
        parsed.push(StructField {
            offset,
            type_name,
            field_name,
        });
    }
    let decl = StructDecl {
        name: name.clone(),
        fields: parsed,
    };
    let actor = annotation_actor();
    TypeTable::declare(&mut store, &decl, &actor)
        .map_err(|e| CliRunError::command("type_error", e))?;
    if output_settings.format == output::OutputFormat::Json {
        println!(
            "{}",
            project_json(serde_json::json!({
                "command": "type",
                "action": "declare",
                "struct": decl,
                "actor": actor,
            }))
        );
    } else {
        println!(
            "declared struct {} ({} fields, actor {actor})",
            decl.name,
            decl.fields.len()
        );
    }
    Ok(())
}

fn handle_refine(
    project: PathBuf,
    apply: bool,
    llm: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, open_store};

    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let mut store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    if !damsel_recon_catalog::refine::supported(&store)
        .map_err(|e| CliRunError::command("refine_error", e))?
    {
        return Err(CliRunError::command(
            "refine_unsupported",
            "refinement v1 supports Mach-O image projects",
        ));
    }

    use damsel_recon_catalog::refine::{Refiner, apply_as, collect_contexts};

    let contexts = collect_contexts(&store).map_err(|e| CliRunError::command("refine_error", e))?;
    let proposals = if llm {
        let config = crate::llm_refiner::LlmConfig::from_env()
            .map_err(|e| CliRunError::command("refine_unconfigured", e))?;
        let refiner = crate::llm_refiner::LlmRefiner::new(config);
        refiner
            .propose(&contexts)
            .map_err(|e| CliRunError::command("refine_error", e))?
    } else {
        damsel_recon_catalog::refine::HeuristicRefiner
            .propose(&contexts)
            .map_err(|e| CliRunError::command("refine_error", e))?
    };
    let actor = if llm {
        let config = crate::llm_refiner::LlmConfig::from_env()
            .map_err(|e| CliRunError::command("refine_unconfigured", e))?;
        crate::llm_refiner::LlmRefiner::new(config).actor()
    } else {
        damsel_recon_catalog::refine::MODEL_ACTOR.to_string()
    };
    let applied = if apply {
        apply_as(&mut store, &proposals, &actor)
            .map_err(|e| CliRunError::command("refine_error", e))?
    } else {
        Vec::new()
    };

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "refine",
            "actor": actor,
            "applied": apply,
            "proposals": proposals.len(),
            "items": proposals.iter().map(|p| serde_json::json!({
                "address": format!("{:#x}", p.address),
                "current": p.current_name,
                "proposed": p.proposed_name,
                "evidence": p.evidence,
            })).collect::<Vec<_>>(),
            "applied_count": applied.len(),
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    println!(
        "refine (actor {actor}, {}):",
        if apply { "APPLY" } else { "dry-run" }
    );
    for proposal in &proposals {
        println!(
            "  {:#010x} {} -> {}  [{}]",
            proposal.address,
            proposal.current_name.as_deref().unwrap_or("(stripped)"),
            proposal.proposed_name,
            proposal.evidence
        );
    }
    if apply {
        println!("applied: {}", applied.len());
        println!(
            "review: damsel annotate {} --list   |   undo: damsel annotate {} --undo",
            project_dir.display(),
            project_dir.display()
        );
    } else {
        println!("dry-run: pass --apply to write through the annotation layer");
    }
    Ok(())
}

fn handle_query(
    project: PathBuf,
    from: Option<&str>,
    to: Option<&str>,
    callers_of: Option<&str>,
    taint_from: Option<&str>,
    taint_to: Option<&str>,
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
    let graph = damsel_project::CallGraph::from_store(&store).map_err(map_store_error)?;
    let names: BTreeMap<u64, String> = damsel_project::function_summaries(&store)
        .map_err(map_store_error)?
        .into_iter()
        .filter_map(|summary| summary.name.map(|name| (summary.address, name)))
        .collect();
    let label = |address: u64| -> String {
        names
            .get(&address)
            .cloned()
            .unwrap_or_else(|| format!("sub_{address:x}"))
    };

    if let Some(source_target) = taint_from {
        return handle_taint_query(project_dir, source_target, taint_to, output_settings);
    }

    if let Some(target) = callers_of {
        let address = resolve_query_target(&store, target)?;
        let callers = graph.callers(address);
        if output_settings.format == output::OutputFormat::Json {
            let value = serde_json::json!({
                "command": "query",
                "action": "callers",
                "function": label(address),
                "address": format!("{address:#x}"),
                "callers": callers.iter().map(|c| serde_json::json!({
                    "address": format!("{c:#x}"),
                    "name": label(*c),
                })).collect::<Vec<_>>(),
            });
            println!("{}", project_json(value));
        } else {
            println!(
                "callers of {} ({address:#x}): {}",
                label(address),
                callers.len()
            );
            for caller in callers {
                println!("  {caller:#010x}  {}", label(caller));
            }
        }
        return Ok(());
    }

    let Some(from_target) = from else {
        return Err(CliRunError::invalid_args(
            "pass --from <name|0xADDR> (plus optional --to), or --callers-of",
        ));
    };
    let source = resolve_query_target(&store, from_target)?;

    match to {
        Some(to_target) => {
            let sink = resolve_query_target(&store, to_target)?;
            match graph.path(source, sink) {
                Some(path) => {
                    if output_settings.format == output::OutputFormat::Json {
                        let value = serde_json::json!({
                            "command": "query",
                            "action": "path",
                            "from": label(source),
                            "to": label(sink),
                            "hops": path.len().saturating_sub(1),
                            "path": path.iter().map(|a| serde_json::json!({
                                "address": format!("{a:#x}"),
                                "name": label(*a),
                            })).collect::<Vec<_>>(),
                        });
                        println!("{}", project_json(value));
                    } else {
                        println!(
                            "path {} -> {} ({} hops):",
                            label(source),
                            label(sink),
                            path.len().saturating_sub(1)
                        );
                        for (index, address) in path.iter().enumerate() {
                            println!("  {index}: {address:#010x}  {}", label(*address));
                        }
                    }
                }
                None => {
                    if output_settings.format == output::OutputFormat::Json {
                        println!(
                            "{}",
                            project_json(serde_json::json!({
                                "command": "query", "action": "path",
                                "from": label(source), "to": label(sink), "reachable": false,
                            }))
                        );
                    } else {
                        println!("unreachable: {} -> {}", label(source), label(sink));
                    }
                }
            }
        }
        None => {
            let reachable = graph.reachable(source);
            if output_settings.format == output::OutputFormat::Json {
                let value = serde_json::json!({
                    "command": "query",
                    "action": "reachable",
                    "from": label(source),
                    "count": reachable.len(),
                    "functions": reachable.iter().map(|a| serde_json::json!({
                        "address": format!("{a:#x}"),
                        "name": label(*a),
                    })).collect::<Vec<_>>(),
                });
                println!("{}", project_json(value));
            } else {
                println!(
                    "reachable from {} ({}): {}",
                    label(source),
                    reachable.len(),
                    source
                );
                for address in reachable {
                    println!("  {address:#010x}  {}", label(address));
                }
            }
        }
    }
    Ok(())
}

fn handle_match(
    left: PathBuf,
    right: PathBuf,
    transfer: bool,
    fuzzy: bool,
    threshold: f64,
    actor: Option<&str>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let left_dir = resolve_project_dir(&left)?;
    let right_dir = resolve_project_dir(&right)?;
    let left_store = damsel_recon_catalog::matching::open_project(&left_dir)
        .map_err(|e| CliRunError::command("store_error", e))?;
    let mut right_store = damsel_recon_catalog::matching::open_project(&right_dir)
        .map_err(|e| CliRunError::command("store_error", e))?;
    let left_image = load_project_image(&left_dir)?;
    let right_image = load_project_image(&right_dir)?;

    let (matches, fuzzy_matches) = damsel_recon_catalog::matching::match_projects_tiered(
        &left_store,
        &right_store,
        &left_image,
        &right_image,
        if fuzzy { threshold } else { 1.1 }, // disabled without --fuzzy
    )
    .map_err(|e| CliRunError::command("match_error", e))?;

    let transfers = if transfer {
        damsel_recon_catalog::matching::transfer_renames(
            &matches,
            &left_store,
            &mut right_store,
            actor.unwrap_or("match"),
        )
        .map_err(|e| CliRunError::command("match_error", e))?
    } else {
        Vec::new()
    };

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "match",
            "matches": matches.len(),
            "fuzzy_matches": fuzzy_matches.iter().map(|m| serde_json::json!({
                "left": format!("{:#x}", m.left_address),
                "right": format!("{:#x}", m.right_address),
                "right_name": m.right_name,
                "score": m.score,
                "instructions": m.instruction_count,
            })).collect::<Vec<_>>(),
            "pairs": matches.iter().map(|m| serde_json::json!({
                "left": format!("{:#x}", m.left_address),
                "right": format!("{:#x}", m.right_address),
                "right_name": m.right_name,
                "instructions": m.instruction_count,
                "tier": m.tier,
            })).collect::<Vec<_>>(),
            "transferred": transfers.len(),
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    println!("matches: {} (tier: shape-exact)", matches.len());
    if fuzzy {
        println!(
            "fuzzy matches: {} (threshold {threshold})",
            fuzzy_matches.len()
        );
        for m in fuzzy_matches.iter().take(20) {
            println!(
                "  {:#010x} ~ {:#010x}  {}  (score {:.2})",
                m.left_address,
                m.right_address,
                m.right_name.as_deref().unwrap_or("(stripped)"),
                m.score
            );
        }
    }
    for m in matches.iter().take(20) {
        println!(
            "  {:#010x} -> {:#010x}  {}",
            m.left_address,
            m.right_address,
            m.right_name.as_deref().unwrap_or("(stripped)")
        );
    }
    if transfer {
        println!("transferred renames: {}", transfers.len());
        for (address, name) in transfers.iter().take(10) {
            println!("  {address:#010x} -> {name}");
        }
    }
    Ok(())
}

fn handle_timeline(
    projects: Vec<PathBuf>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_decomp::{IntervalInput, build_timeline};
    use damsel_project::ProjectStore as _;

    if projects.len() < 2 {
        return Err(CliRunError::invalid_args(
            "timeline needs at least two analyzed projects, oldest first",
        ));
    }

    // Resolve and open every project once; pair the consecutive ones.
    let mut dirs = Vec::new();
    for project in &projects {
        dirs.push(resolve_project_dir(project)?);
    }

    let mut intervals: Vec<IntervalInput> = Vec::new();
    let mut version_names: Vec<String> = Vec::new();
    for pair in dirs.windows(2) {
        let (left_dir, right_dir) = (&pair[0], &pair[1]);
        let meta = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
        let left_store = damsel_project::open_store(
            &left_dir.join("project.db"),
            damsel_project::Create::Existing,
            &meta,
        )
        .map_err(map_store_error)?;
        let right_store = damsel_project::open_store(
            &right_dir.join("project.db"),
            damsel_project::Create::Existing,
            &meta,
        )
        .map_err(map_store_error)?;
        let left_name = left_store.meta().map_err(map_store_error)?.name;
        let right_name = right_store.meta().map_err(map_store_error)?.name;
        if intervals.is_empty() {
            version_names.push(left_name.clone());
        }
        version_names.push(right_name.clone());

        let left_image = load_project_image(left_dir)?;
        let right_image = load_project_image(right_dir)?;
        let left_shapes = damsel_recon_catalog::matching::shape_map(&left_store, &left_image).ok();
        let right_shapes =
            damsel_recon_catalog::matching::shape_map(&right_store, &right_image).ok();
        let report = damsel_decomp::diff_functions_with_shapes(
            &left_store,
            &right_store,
            &left_name,
            &right_name,
            left_shapes.as_ref(),
            right_shapes.as_ref(),
        )
        .map_err(|e| CliRunError::command("diff_error", e.to_string()))?;

        // Pseudocode deltas per matched pair (changed intervals).
        let left_functions = crate::taint::lifted_functions(left_dir)
            .map_err(|e| CliRunError::command("diff_error", e))?
            .0;
        let right_functions = crate::taint::lifted_functions(right_dir)
            .map_err(|e| CliRunError::command("diff_error", e))?
            .0;
        let mut changed_pairs = std::collections::BTreeSet::new();
        for matched in &report.matched {
            if let (Some(left_fn), Some(right_fn)) = (
                left_functions.get(&matched.left_address),
                right_functions.get(&matched.right_address),
            ) {
                let name = matched
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("sub_{:x}", matched.left_address));
                let diff = damsel_decomp::diff_pseudocode(&name, left_fn, right_fn);
                if diff.added + diff.removed > 0 {
                    changed_pairs.insert((matched.left_address, matched.right_address));
                }
            }
        }

        intervals.push(IntervalInput {
            report,
            changed_pairs,
        });
    }

    let timeline = build_timeline(&intervals);

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "timeline",
            "versions": version_names,
            "functions": timeline,
        });
        println!("{}", project_json(value));
        return Ok(());
    }

    println!(
        "timeline: {} versions ({})",
        version_names.len(),
        version_names.join(" -> ")
    );
    println!("  legend: + born  c changed this interval  · stable  x died  - absent");
    println!();
    for history in &timeline {
        let name = history.name.as_deref().unwrap_or("(stripped)");
        println!("  {}  {}", history.timeline_text(), name);
    }
    Ok(())
}

fn handle_diff(
    left: PathBuf,
    right: PathBuf,
    markdown: bool,
    html: bool,
    port: bool,
    pseudocode: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, open_store};

    let left_dir = resolve_project_dir(&left)?;
    let right_dir = resolve_project_dir(&right)?;
    let meta_l = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let meta_r = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let left_store = open_store(&left_dir.join("project.db"), Create::Existing, &meta_l)
        .map_err(map_store_error)?;
    let mut right_store = open_store(&right_dir.join("project.db"), Create::Existing, &meta_r)
        .map_err(map_store_error)?;
    let left_name = left_store.meta().map_err(map_store_error)?.name;
    let right_name = right_store.meta().map_err(map_store_error)?.name;

    // Diff v2: the shape tier pairs same-body functions across
    // address/name changes; both images materialize once for it.
    let left_image = load_project_image(&left_dir).ok();
    let right_image = load_project_image(&right_dir).ok();
    let (left_shapes, right_shapes) = match (&left_image, &right_image) {
        (Some(left_image), Some(right_image)) => (
            damsel_recon_catalog::matching::shape_map(&left_store, left_image).ok(),
            damsel_recon_catalog::matching::shape_map(&right_store, right_image).ok(),
        ),
        _ => (None, None),
    };
    let report = damsel_decomp::diff_functions_with_shapes(
        &left_store,
        &right_store,
        &left_name,
        &right_name,
        left_shapes.as_ref(),
        right_shapes.as_ref(),
    )
    .map_err(|e| CliRunError::command("diff_error", e.to_string()))?;

    // Pseudocode diff (plan feature 16, slice 2): LCS line diff over
    // the decompiled text of every matched pair.
    let pseudocode_diffs: Vec<damsel_decomp::PseudocodeDiff> = if pseudocode {
        if let (Some(left_image), Some(right_image)) = (&left_image, &right_image) {
            let left_functions = crate::taint::lifted_functions(&left_dir)
                .map_err(|e| CliRunError::command("diff_error", e))?
                .0;
            let right_functions = crate::taint::lifted_functions(&right_dir)
                .map_err(|e| CliRunError::command("diff_error", e))?
                .0;
            let _ = (left_image, right_image);
            report
                .matched
                .iter()
                .filter_map(|m| {
                    let left_fn = left_functions.get(&m.left_address)?;
                    let right_fn = right_functions.get(&m.right_address)?;
                    let name = m
                        .name
                        .clone()
                        .unwrap_or_else(|| format!("sub_{:x}", m.left_address));
                    Some(damsel_decomp::diff_pseudocode(&name, left_fn, right_fn))
                })
                .collect()
        } else {
            return Err(CliRunError::command(
                "diff_error",
                "pseudocode diff requires both project images",
            ));
        }
    } else {
        Vec::new()
    };

    if !pseudocode_diffs.is_empty()
        && output_settings.format != output::OutputFormat::Json
        && !markdown
        && !html
    {
        println!("pseudocode diffs ({} pairs):", pseudocode_diffs.len());
        for diff in &pseudocode_diffs {
            println!(
                "  {} {} lines -> {} (+{} -{})",
                diff.function, diff.left_lines, diff.right_lines, diff.added, diff.removed
            );
            for line in diff.lines.iter().filter(|l| l.kind != "same").take(8) {
                let marker = if line.kind == "add" { '+' } else { '-' };
                println!("    {marker} {}", line.text);
            }
        }
    }

    if port {
        let pairs: Vec<damsel_recon_catalog::matching::FunctionMatch> = report
            .matched
            .iter()
            .map(|m| damsel_recon_catalog::matching::FunctionMatch {
                left_address: m.left_address,
                right_address: m.right_address,
                right_name: m.name.clone(),
                instruction_count: 0,
                tier: "diff-port",
            })
            .collect();
        let applied = damsel_recon_catalog::matching::transfer_renames(
            &pairs,
            &left_store,
            &mut right_store,
            "diff-port",
        )
        .map_err(|e| CliRunError::command("diff_error", e))?;
        if output_settings.format == output::OutputFormat::Json {
            println!(
                "{}",
                project_json(serde_json::json!({ "ported": applied.len() }))
            );
        } else {
            println!("ported renames: {}", applied.len());
        }
    }

    if markdown {
        print!("{}", damsel_decomp::render_diff_markdown(&report));
        return Ok(());
    }
    if html {
        print!("{}", damsel_decomp::render_diff_html(&report));
        return Ok(());
    }

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "diff",
            "report": serde_json::to_value(&report).unwrap_or_default(),
            "pseudocode_diffs": pseudocode_diffs,
        });
        println!("{}", project_json(value));
    } else {
        println!("diff: {} -> {}", report.left_name, report.right_name);
        println!("  matched: {}", report.matched.len());
        for m in &report.matched {
            let name = m.name.as_deref().unwrap_or("?");
            let strategy = match m.strategy {
                damsel_decomp::MatchStrategy::ExactSymbol => "symbol",
                damsel_decomp::MatchStrategy::ExactAddress => "address",
                damsel_decomp::MatchStrategy::Shape => "shape",
                damsel_decomp::MatchStrategy::Structural => "structural",
            };
            println!(
                "  = {name:<32} {:#010x} -> {:#010x} ({strategy})",
                m.left_address, m.right_address
            );
        }
        println!("  added:   {}", report.added.len());
        for f in &report.added {
            let name = f.name.as_deref().unwrap_or("?");
            println!("  + {name:<32} {:#010x}", f.address);
        }
        println!("  removed: {}", report.removed.len());
        for f in &report.removed {
            let name = f.name.as_deref().unwrap_or("?");
            println!("  - {name:<32} {:#010x}", f.address);
        }
    }
    Ok(())
}

fn handle_recon(
    path: PathBuf,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_decomp::{Verdict, assess};

    let is_elf = std::fs::read(&path)
        .map(|bytes| bytes.len() >= 4 && bytes[0..4] == *b"\x7fELF")
        .unwrap_or(false);

    let (symbol_count, sections, imports, strings) = if is_elf {
        let image = damsel_elf::load(&path)
            .map_err(|e| CliRunError::command("unsupported_input", e.to_string()))?;
        let sections: Vec<(String, Vec<u8>)> = image
            .sections
            .iter()
            .filter_map(|s| {
                image
                    .read_at_vaddr(s.address, s.size.min(4096) as usize)
                    .map(|b| (s.name.clone(), b.to_vec()))
            })
            .collect();
        let imports: Vec<String> = image
            .symbols
            .iter()
            .filter(|s| s.is_import)
            .map(|s| s.name.clone())
            .collect();
        let strings: Vec<String> = Vec::new(); // string harvest needs a project
        (image.symbols.len(), sections, imports, strings)
    } else {
        let image = load_image(path)?;
        let sections: Vec<(String, Vec<u8>)> = image
            .sections()
            .iter()
            .filter_map(|s| {
                image
                    .bytes_for_file_range(s.file_offset?, s.file_size.min(4096))
                    .map(|b| (s.name.clone(), b.to_vec()))
            })
            .collect();
        let imports: Vec<String> = image.imports().iter().map(|i| i.name.clone()).collect();
        let strings: Vec<String> = Vec::new();
        (image.symbols().len(), sections, imports, strings)
    };

    let report = assess(symbol_count, &sections, &imports, &strings);

    // Wave 8.4: catalog detections (typed severity/confidence/remediation)
    let mut catalog_detections = {
        let mut dets = damsel_recon_catalog::scan_imports(&imports);
        dets.extend(damsel_recon_catalog::scan_strings(&strings));
        dets
    };

    // Wave 8.3: Swift section inventory
    let swift_secs: Vec<(String, usize)> = sections
        .iter()
        .map(|(name, data)| (name.clone(), data.len()))
        .collect();
    let swift_sections = damsel_recon_catalog::swift::swift_sections(&swift_secs);

    // Wave 8.4: XOR-decode-loop scan on code section bytes
    {
        let text_bytes: Vec<u8> = sections
            .iter()
            .filter(|(name, _)| name == "__text" || name == ".text")
            .flat_map(|(_, data)| data.iter().copied())
            .collect();
        catalog_detections.extend(damsel_recon_catalog::scan_code_bytes_for_xor_loop(
            &text_bytes,
        ));
    }

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "recon",
            "report": serde_json::to_value(&report).unwrap_or_default(),
            "catalog_detections": serde_json::to_value(&catalog_detections).unwrap_or_default(),
        });
        println!("{}", project_json(value));
    } else {
        let verdict = match report.verdict {
            Verdict::Clean => "clean",
            Verdict::LikelyPacked => "LIKELY PACKED",
            Verdict::LikelyObfuscated => "LIKELY OBFUSCATED",
            Verdict::NeedsManualReview => "needs manual review",
        };
        println!("recon: {verdict}");
        println!(
            "  symbols        {symbol_count}{}",
            if report.stripped { " (stripped)" } else { "" }
        );
        println!(
            "  note           for CFG-flattening and opaque-predicate detection, run `damsel analyze` + `damsel decompile`"
        );
        for se in &report.section_entropies {
            let bar = "█".repeat((se.entropy * 8.0) as usize);
            println!("  {:<16} {:.2} {}", se.section, se.entropy, bar);
        }
        for packer in &report.packer_signatures {
            println!("  packer: {} ({})", packer.name, packer.evidence);
        }
        for indicator in &report.anti_analysis_indicators {
            println!("  indicator: {} — {}", indicator.name, indicator.evidence);
        }
        for det in &catalog_detections {
            let sev = format!("{:?}", det.severity).to_lowercase();
            let conf = format!("{:?}", det.confidence).to_lowercase();
            println!(
                "  catalog: {} [{}/{}] {} — {}",
                det.code, sev, conf, det.evidence, det.location
            );
            if let Some(entry) = damsel_recon_catalog::lookup(det.code) {
                println!("    → {}", entry.remediation);
            }
        }
        for sec in &swift_sections {
            println!("  swift: {} ({} bytes)", sec.name, sec.size);
        }
    }
    Ok(())
}

fn handle_identify(
    project: PathBuf,
    threshold: Option<f64>,
    corpus_path: Option<PathBuf>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, function_summaries, open_store};

    let threshold = threshold.unwrap_or(0.7);
    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;

    let summaries = function_summaries(&store).map_err(map_store_error)?;
    let corpus = if let Some(path) = &corpus_path {
        // Load an exported corpus (JSON array of KnownFunction).
        let text = std::fs::read_to_string(path).map_err(|e| {
            CliRunError::command("corpus_read_error", format!("{}: {e}", path.display()))
        })?;
        serde_json::from_str(&text).map_err(|e| {
            CliRunError::command("corpus_parse_error", format!("{}: {e}", path.display()))
        })?
    } else {
        damsel_recon_catalog::reuse::glibc_minimal_corpus()
    };

    // Load the source image for decode-level fingerprinting.
    let target_path = project_dir
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".damsel"))
        .map(|stem| project_dir.with_file_name(stem));
    let elf_image = target_path
        .filter(|p| p.is_file())
        .and_then(|p| damsel_elf::load(&p).ok());

    // Read function bounds (start, end) for decode-based fingerprinting.
    let bounds: std::collections::BTreeMap<u64, (u64, u64)> = store
        .facts()
        .map_err(map_store_error)?
        .iter()
        .filter_map(|fact| {
            if fact.kind.as_str() != "function_bound" {
                return None;
            }
            let object = fact.object_id.as_ref()?;
            let address = u64::from_str_radix(object.key().trim_start_matches("0x"), 16).ok()?;
            let payload = &fact.payload;
            let start = payload.split('-').next()?.trim_start_matches("0x");
            let end = payload
                .split('-')
                .nth(1)?
                .split('|')
                .next()?
                .trim_start_matches("0x");
            let s = u64::from_str_radix(start, 16).ok()?;
            let e = u64::from_str_radix(end, 16).ok()?;
            Some((address, (s, e)))
        })
        .collect();

    // Join strings to functions via xrefs (strongest signal).
    let string_map = elf_image
        .as_ref()
        .map(|img| strings_per_function(&store, img))
        .unwrap_or_default();

    let mut results: Vec<(
        u64,
        Option<String>,
        damsel_recon_catalog::reuse::ReuseReport,
    )> = Vec::new();
    for summary in &summaries {
        // Only identify functions without names (stripped) or with
        // generic sub_ names.
        let is_unnamed = summary
            .name
            .as_deref()
            .is_none_or(|n| n.is_empty() || n.starts_with("sub_") || n.starts_with("func_"));
        if !is_unnamed {
            continue;
        }

        // Decode-based fingerprint + string references.
        let mut fingerprint = bounds
            .get(&summary.address)
            .and_then(|(s, e)| {
                elf_image.as_ref().and_then(|img| {
                    decode_for_fingerprint(img, *s, *e).map(|insts| {
                        damsel_recon_catalog::reuse::fingerprint_from_instructions(&insts)
                    })
                })
            })
            .unwrap_or(damsel_recon_catalog::reuse::FunctionFingerprint {
                strings: vec![],
                constants: vec![],
                call_count: 0,
                instruction_count: 0,
            });
        fingerprint.strings = string_map
            .get(&summary.address)
            .cloned()
            .unwrap_or_default();
        let report =
            damsel_recon_catalog::reuse::find_reuse_report(&fingerprint, &corpus, threshold);
        if !report.matches.is_empty() || !report.candidates.is_empty() {
            results.push((summary.address, summary.name.clone(), report));
        }
    }

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "identify",
            "corpus": "glibc-minimal",
            "threshold": threshold,
            "identified": results.iter().map(|(addr, name, report)| serde_json::json!({
                "address": format!("{addr:#x}"),
                "original_name": name,
                "matches": report.matches,
                "candidates": report.candidates,
            })).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
    } else {
        println!(
            "identify: {results_len} function(s) matched (corpus: glibc-minimal, threshold: {threshold})",
            results_len = results.len()
        );
        for (addr, name, report) in &results {
            println!(
                "  {addr:#010x}  {}",
                name.as_deref().unwrap_or("(stripped)")
            );
            for m in &report.matches {
                println!(
                    "    → {}::{}  score={:.2}  [{}]",
                    m.library,
                    m.name,
                    m.score,
                    m.evidence.join("; ")
                );
            }
            for c in &report.candidates {
                println!(
                    "    ? {}::{}  score={:.2} < {:.2} (candidate)  [{}]",
                    c.library,
                    c.name,
                    c.score,
                    c.threshold,
                    c.evidence.join("; ")
                );
            }
        }
    }
    Ok(())
}

/// Decode a function range and extract (mnemonic, [immediates]) pairs
/// for fingerprinting.
fn decode_for_fingerprint(
    image: &damsel_elf::ElfImage,
    start: u64,
    end: u64,
) -> Option<Vec<(String, Vec<u64>)>> {
    let bytes = image.read_at_vaddr(start, (end - start) as usize)?;
    let instructions = damsel_core::decode_x86_64_with_limit(
        bytes,
        start,
        damsel_core::DisassemblyLimit::Unlimited,
        damsel_core::DisassemblyOptions::default(),
    )
    .ok()?;
    Some(
        instructions
            .iter()
            .map(|inst| {
                let immediates: Vec<u64> = inst
                    .operands
                    .iter()
                    .filter_map(|op| match op {
                        damsel_core::Operand::ImmediateUnsigned(v) => Some(*v),
                        damsel_core::Operand::ImmediateSigned(v) => Some(v.unsigned_abs()),
                        _ => None,
                    })
                    .collect();
                (inst.mnemonic.to_string(), immediates)
            })
            .collect(),
    )
}

/// Join string facts to functions: for each xref whose target is a
/// string address, find the containing function and read the string
/// text from the image. Returns function_address → [string texts].
fn strings_per_function(
    store: &damsel_project::StoreHandle,
    image: &damsel_elf::ElfImage,
) -> std::collections::BTreeMap<u64, Vec<String>> {
    use damsel_project::ProjectStore;

    let facts = match store.facts() {
        Ok(facts) => facts,
        Err(_) => return Default::default(),
    };

    // String addresses (object key) → length.
    let mut string_addrs: std::collections::BTreeMap<u64, usize> = Default::default();
    // Xref: instruction address → data target address.
    let mut data_xrefs: Vec<(u64, u64)> = Vec::new();
    // Function bounds: address → (start, end).
    let mut fn_bounds: Vec<(u64, u64, u64)> = Vec::new(); // (fn_addr, start, end)

    for fact in &facts {
        let key = fact.object_id.as_ref().map(|o| o.key().to_string());
        match fact.kind.as_str() {
            "string" => {
                if let Some(key) = &key {
                    if let Ok(addr) = u64::from_str_radix(key.trim_start_matches("0x"), 16) {
                        let len = fact
                            .payload
                            .split("len=")
                            .nth(1)
                            .and_then(|l| l.parse::<usize>().ok())
                            .unwrap_or(0);
                        string_addrs.insert(addr, len);
                    }
                }
            }
            "xref" => {
                // payload: "data|to=data:0x..." or "call|to=function:0x..."
                if fact.payload.starts_with("data|to=data:") {
                    let source = key
                        .as_deref()
                        .and_then(|k| u64::from_str_radix(k.trim_start_matches("0x"), 16).ok());
                    let target = fact
                        .payload
                        .strip_prefix("data|to=data:")
                        .and_then(|t| u64::from_str_radix(t.trim_start_matches("0x"), 16).ok());
                    if let (Some(src), Some(dst)) = (source, target) {
                        data_xrefs.push((src, dst));
                    }
                }
            }
            "function_bound" => {
                let fn_addr = key
                    .as_deref()
                    .and_then(|k| u64::from_str_radix(k.trim_start_matches("0x"), 16).ok());
                let start = fact
                    .payload
                    .split('-')
                    .next()
                    .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok());
                let end = fact.payload.split('-').nth(1).and_then(|e| {
                    e.split('|')
                        .next()
                        .and_then(|e| u64::from_str_radix(e.trim_start_matches("0x"), 16).ok())
                });
                if let (Some(f), Some(s), Some(e)) = (fn_addr, start, end) {
                    fn_bounds.push((f, s, e));
                }
            }
            _ => {}
        }
    }

    fn_bounds.sort_by_key(|(_, start, _)| *start);

    let mut result: std::collections::BTreeMap<u64, Vec<String>> = Default::default();
    for (src_addr, dst_addr) in &data_xrefs {
        // Is the target a string?
        let Some(&len) = string_addrs.get(dst_addr) else {
            continue;
        };
        if len == 0 || len > 256 {
            continue;
        }
        // Which function contains the referencing instruction?
        let containing = fn_bounds
            .iter()
            .find(|(_, start, end)| src_addr >= start && src_addr < end);
        let Some((fn_addr, _, _)) = containing else {
            continue;
        };
        // Read the string text from the image.
        if let Some(bytes) = image.read_at_vaddr(*dst_addr, len) {
            let text = String::from_utf8_lossy(bytes);
            let text = text.trim_end_matches('\0').to_string();
            if text.len() >= 4 && text.chars().all(|c| c.is_ascii_graphic() || c == ' ') {
                result.entry(*fn_addr).or_default().push(text);
            }
        }
    }

    // Dedup each function's strings.
    for strings in result.values_mut() {
        strings.sort();
        strings.dedup();
    }
    result
}

fn handle_corpus_export(
    project: PathBuf,
    out: PathBuf,
    library: String,
    _output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, function_summaries, open_store};

    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;

    let summaries = function_summaries(&store).map_err(map_store_error)?;

    // Load the source image for decode-level fingerprinting.
    let target_path = project_dir
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".damsel"))
        .map(|stem| project_dir.with_file_name(stem));
    let elf_image = target_path
        .filter(|p| p.is_file())
        .and_then(|p| damsel_elf::load(&p).ok());

    // Join strings to functions via xrefs (strongest fingerprint signal).
    let string_map = elf_image
        .as_ref()
        .map(|img| strings_per_function(&store, img))
        .unwrap_or_default();

    // Collect function bounds for instruction counts (approximate:
    // (end - start) / 4 for arm64, / variable for x86 — use the bound
    // size as a proxy).
    let bounds: std::collections::BTreeMap<u64, (u64, u64)> = store
        .facts()
        .map_err(map_store_error)?
        .iter()
        .filter_map(|fact| {
            if fact.kind.as_str() != "function_bound" {
                return None;
            }
            let object = fact.object_id.as_ref()?;
            let address = u64::from_str_radix(object.key().trim_start_matches("0x"), 16).ok()?;
            // Payload format: "0xSTART-0xEND|stop=..."
            let payload = &fact.payload;
            let start = payload.split('-').next()?.trim_start_matches("0x");
            let end = payload
                .split('-')
                .nth(1)?
                .split('|')
                .next()?
                .trim_start_matches("0x");
            let s = u64::from_str_radix(start, 16).ok()?;
            let e = u64::from_str_radix(end, 16).ok()?;
            Some((address, (s, e)))
        })
        .collect();

    let mut corpus: Vec<damsel_recon_catalog::reuse::KnownFunction> = Vec::new();
    for summary in &summaries {
        // Only export named functions (they're the ground truth).
        let Some(name) = &summary.name else { continue };
        if name.starts_with("sub_") || name.is_empty() {
            continue;
        }

        let (constants, call_count, instruction_count) = bounds
            .get(&summary.address)
            .and_then(|(s, e)| {
                elf_image.as_ref().and_then(|img| {
                    decode_for_fingerprint(img, *s, *e).map(|insts| {
                        let fp = damsel_recon_catalog::reuse::fingerprint_from_instructions(&insts);
                        (fp.constants, fp.call_count, fp.instruction_count)
                    })
                })
            })
            .unwrap_or((vec![], 0, 0));

        let strings = string_map
            .get(&summary.address)
            .cloned()
            .unwrap_or_default();

        corpus.push(damsel_recon_catalog::reuse::KnownFunction {
            library: library.clone(),
            name: name.clone(),
            fingerprint: damsel_recon_catalog::reuse::FunctionFingerprint {
                strings,
                constants,
                call_count,
                instruction_count,
            },
        });
    }

    let json = serde_json::to_string_pretty(&corpus)
        .map_err(|e| CliRunError::command("corpus_write_error", e.to_string()))?;
    std::fs::write(&out, json).map_err(|e| {
        CliRunError::command("corpus_write_error", format!("{}: {e}", out.display()))
    })?;
    println!(
        "corpus: exported {} functions from {} -> {}",
        corpus.len(),
        project.display(),
        out.display()
    );
    Ok(())
}

/// Lifted result shared by the CLI renderer and the MCP in-process tool.
pub(crate) struct DecompiledFunction {
    pub pseudocode: damsel_decomp::Pseudocode,
    pub frame: serde_json::Value,
    pub unknown_count: usize,
}

/// Decompile one function from an already-materialized image (the CLI
/// loads the image fresh; the MCP server keeps it cached across calls).
/// Decompile with user type hints applied to the rendering (plan
/// feature 7, slice 2).
pub(crate) fn decompile_project_function_with_types(
    image: &BinaryImage,
    selector: &str,
    hints: &damsel_decomp::TypeHints,
) -> Result<DecompiledFunction, CliRunError> {
    // v1: apply hints by re-rendering through the typed entry point —
    // lift once, render twice (typed wins).
    let request = damsel_core::DisassemblyRequestV2 {
        target: if let Some(hex) = selector.strip_prefix("0x") {
            damsel_core::DisassemblyTarget::Address(
                u64::from_str_radix(hex, 16)
                    .map_err(|_| CliRunError::invalid_args("bad address"))?,
            )
        } else {
            damsel_core::DisassemblyTarget::Symbol(selector.to_string())
        },
        range: None,
        limit: damsel_core::DisassemblyLimit::Unlimited,
        options: damsel_core::DisassemblyOptions {
            include_annotations: true,
            include_value_flow: false,
        },
    };
    let result = disassemble_v2(image, &request).map_err(map_macho_error)?;
    if result.instructions.is_empty() {
        return Err(CliRunError::command(
            "function_not_found",
            selector.to_string(),
        ));
    }
    let function = damsel_decomp::lift_arm64(&result.instructions);
    let pseudocode = damsel_decomp::render_pseudocode_with_types(&function, Some(selector), hints);
    Ok(DecompiledFunction {
        frame: serde_json::to_value(damsel_decomp::analyze_stack_frame(&function))
            .unwrap_or_default(),
        pseudocode,
        unknown_count: function.unknown_count,
    })
}

pub(crate) fn decompile_project_function(
    image: &BinaryImage,
    selector: &str,
) -> Result<DecompiledFunction, CliRunError> {
    let request = damsel_core::DisassemblyRequestV2 {
        target: if let Some(hex) = selector.strip_prefix("0x") {
            damsel_core::DisassemblyTarget::Address(
                u64::from_str_radix(hex, 16)
                    .map_err(|_| CliRunError::invalid_args("bad address"))?,
            )
        } else {
            damsel_core::DisassemblyTarget::Symbol(selector.to_string())
        },
        range: None,
        limit: damsel_core::DisassemblyLimit::Unlimited,
        options: damsel_core::DisassemblyOptions {
            include_annotations: true,
            include_value_flow: false,
        },
    };
    let result = disassemble_v2(image, &request).map_err(map_macho_error)?;
    if result.instructions.is_empty() {
        return Err(CliRunError::command(
            "function_not_found",
            selector.to_string(),
        ));
    }
    let function = damsel_decomp::lift_arm64(&result.instructions);
    let pseudocode = damsel_decomp::render_pseudocode(&function, Some(selector));
    Ok(DecompiledFunction {
        frame: serde_json::to_value(damsel_decomp::analyze_stack_frame(&function))
            .unwrap_or_default(),
        unknown_count: function.unknown_count,
        pseudocode,
    })
}

/// A parsed steering assertion: register = value, optionally pinned at
/// an instruction site (`x8@0x1004=0x1000`). Site-less assertions apply
/// at the function entry.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SteeringAssertion {
    register: String,
    value: u64,
    site: Option<u64>,
}

fn parse_assertion(raw: &str) -> Result<SteeringAssertion, CliRunError> {
    let (target, value) = raw.split_once('=').ok_or_else(|| {
        CliRunError::invalid_args(format!(
            "bad --assert (want REG=VALUE or REG@0xSITE=VALUE): {raw}"
        ))
    })?;
    let value = u64::from_str_radix(value.trim_start_matches("0x"), 16)
        .map_err(|_| CliRunError::invalid_args(format!("bad --assert value: {raw}")))?;
    let (register, site) = match target.split_once('@') {
        Some((register, site)) => (
            register.to_ascii_lowercase(),
            Some(
                u64::from_str_radix(site.trim_start_matches("0x"), 16)
                    .map_err(|_| CliRunError::invalid_args(format!("bad --assert site: {raw}")))?,
            ),
        ),
        None => (target.to_ascii_lowercase(), None),
    };
    if register.is_empty() || !register.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(CliRunError::invalid_args(format!(
            "bad --assert register: {raw}"
        )));
    }
    Ok(SteeringAssertion {
        register,
        value,
        site,
    })
}

/// Persist assertions as user_asserted facts and render them in the
/// pseudocode preamble (steering v1: visible, provenance-carrying pins;
/// D4-feeding structuring arrives with the SSA steering pass).
fn steering_facts(
    store: &mut damsel_project::StoreHandle,
    source_id: i64,
    function_address: u64,
    assertions: &[SteeringAssertion],
    actor: &str,
) -> Result<usize, CliRunError> {
    use damsel_project::{
        AnalysisFact, Confidence, FactKind, FactProvenance, ObjectId, TypedStore,
    };
    let mut written = 0;
    for assertion in assertions {
        let site = assertion.site.unwrap_or(function_address);
        store
            .put_fact(AnalysisFact {
                source_id,
                object_id: Some(ObjectId::new("instruction", format!("{site:#x}"))),
                kind: FactKind::new("value_assert"),
                payload: format!(
                    "{}={:#x}|function={:#x}|register={}",
                    assertion.register, assertion.value, function_address, assertion.register
                ),
                confidence: Confidence::UserAsserted,
                provenance: FactProvenance::analyzer("steer_v1", actor),
            })
            .map_err(map_store_error)?;
        written += 1;
    }
    Ok(written)
}

fn handle_decompile(
    project: PathBuf,
    selector: &str,
    assertions: &[String],
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    // v1 lift path: Mach-O arm64 via the engine's symbol/addr windows.
    // Full project-fact-driven lifting (both formats) follows with D2/D4.
    let project_dir = resolve_project_dir(&project)?;
    // ELF path (Wave 6.5): decode via the x86_64 mapper inside the
    // function's recovered bound; Mach-O keeps the engine path. ELF
    // projects never carry a cache descriptor.
    if let Some(ProjectImageSource::File(target)) = project_image_source(&project_dir)? {
        if is_elf_file(&target) {
            return handle_decompile_elf(project, selector, output_settings);
        }
    }

    let image = load_project_image(&project_dir)?;

    // User types (plan feature 7, slice 2): declared structs bound to
    // pointer bases refine the pseudocode rendering — `&sp[0x10]`
    // becomes `sp->field` when a field is declared at that offset.
    let type_hints = {
        use damsel_project::{Create, open_store};
        let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
        let store = open_store(
            &project_dir.join("project.db"),
            Create::Existing,
            &meta_for_open,
        )
        .map_err(map_store_error)?;
        project_type_hints(&store)?
    };
    let typed_decompile = !type_hints.is_empty();

    // Steering (plan feature 9): parse, persist as user_asserted facts
    // (provenance steer_v1 + actor), and surface the pins in the output.
    let mut parsed_assertions = Vec::new();
    for raw in assertions {
        parsed_assertions.push(parse_assertion(raw)?);
    }
    let mut steer_note = String::new();
    if !parsed_assertions.is_empty() {
        use damsel_project::{Create, ProjectStore, open_store};
        let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
        let mut store = open_store(
            &project_dir.join("project.db"),
            Create::Existing,
            &meta_for_open,
        )
        .map_err(map_store_error)?;
        let source_id = store
            .sources()
            .map_err(map_store_error)?
            .first()
            .map(|record| record.source_id)
            .ok_or_else(|| CliRunError::command("project_not_found", "project has no sources"))?;
        let function_address = if let Some(hex) = selector.strip_prefix("0x") {
            u64::from_str_radix(hex, 16).unwrap_or_default()
        } else {
            damsel_project::function_summaries(&store)
                .map_err(map_store_error)?
                .into_iter()
                .find(|summary| summary.name.as_deref() == Some(selector))
                .map(|summary| summary.address)
                .unwrap_or_default()
        };
        let actor = annotation_actor();
        let written = steering_facts(
            &mut store,
            source_id,
            function_address,
            &parsed_assertions,
            &actor,
        )?;
        steer_note =
            format!(" // steered: {written} assertion(s) persisted (pass steer_v1, actor {actor})");
        drop(store);
    }

    let decompiled = if typed_decompile {
        decompile_project_function_with_types(&image, selector, &type_hints)?
    } else {
        decompile_project_function(&image, selector)?
    };
    let DecompiledFunction {
        pseudocode,
        frame,
        unknown_count,
    } = decompiled;

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "decompile",
            "typed": typed_decompile,
            "steered": !steer_note.is_empty(),
            "steer_note": if steer_note.is_empty() { serde_json::Value::Null } else { serde_json::json!(steer_note.trim()) },
            "pseudocode": serde_json::to_value(&pseudocode).unwrap_or_default(),
            "frame": frame,
            "unknown_count": unknown_count,
        });
        println!("{}", project_json(value));
    } else {
        if typed_decompile {
            println!(" // types applied: {} binding(s)", type_hints.len());
        }
        if !steer_note.is_empty() {
            println!("{steer_note}");
        }
        for line in &pseudocode.lines {
            let addresses = line
                .source_addresses
                .iter()
                .map(|a| format!("{a:#x}"))
                .collect::<Vec<_>>()
                .join(",");
            println!(
                "{:>10}  {}",
                if addresses.is_empty() {
                    String::new()
                } else {
                    addresses
                },
                line.text
            );
        }
    }
    Ok(())
}

fn handle_decompile_all(
    project: PathBuf,
    out_dir: Option<PathBuf>,
    _output_settings: &output::OutputSettings,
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

    let summaries = damsel_project::function_summaries(&store).map_err(map_store_error)?;
    // Materialize the analyzed image once (cache projections are not free).
    let image = load_project_image(&project_dir).ok();

    let Some(out) = out_dir else {
        // Print all to stdout (JSONL)
        let Some(image) = &image else { return Ok(()) };
        for summary in &summaries {
            if let Some(name) = &summary.name {
                let request = damsel_core::DisassemblyRequestV2 {
                    target: damsel_core::DisassemblyTarget::Symbol(name.clone()),
                    range: None,
                    limit: damsel_core::DisassemblyLimit::Unlimited,
                    options: damsel_core::DisassemblyOptions {
                        include_annotations: true,
                        include_value_flow: false,
                    },
                };
                if let Ok(result) = disassemble_v2(image, &request) {
                    let function = damsel_decomp::lift_arm64(&result.instructions);
                    let pseudocode = damsel_decomp::render_pseudocode(&function, Some(name));
                    let value = serde_json::json!({
                        "function": name,
                        "address": format!("{:#x}", summary.address),
                        "unknown_count": function.unknown_count,
                        "line_count": pseudocode.lines.len(),
                        "lines": pseudocode.lines.iter().map(|l| &l.text).collect::<Vec<_>>(),
                    });
                    println!("{}", project_json(value));
                }
            }
        }
        return Ok(());
    };

    // Write one .pseudo file per function
    std::fs::create_dir_all(&out)
        .map_err(|e| CliRunError::command("store_error", format!("{}: {e}", out.display())))?;
    let Some(image) = &image else {
        println!(
            "decompiled 0 functions -> {} (no resolvable target)",
            out.display()
        );
        return Ok(());
    };
    let mut count = 0;
    for summary in &summaries {
        let Some(name) = &summary.name else { continue };
        let request = damsel_core::DisassemblyRequestV2 {
            target: damsel_core::DisassemblyTarget::Symbol(name.clone()),
            range: None,
            limit: damsel_core::DisassemblyLimit::Unlimited,
            options: damsel_core::DisassemblyOptions {
                include_annotations: true,
                include_value_flow: false,
            },
        };
        let Ok(result) = disassemble_v2(image, &request) else {
            continue;
        };
        let function = damsel_decomp::lift_arm64(&result.instructions);
        let pseudocode = damsel_decomp::render_pseudocode(&function, Some(name));
        let safe_name = name.replace(char::from(47), "_");
        let file_path = out.join(format!("{safe_name}.pseudo"));
        let text: Vec<&str> = pseudocode.lines.iter().map(|l| l.text.as_str()).collect();
        std::fs::write(&file_path, text.join("\n")).map_err(|e| {
            CliRunError::command("store_error", format!("{}: {e}", file_path.display()))
        })?;
        count += 1;
    }
    println!("decompiled {count} functions -> {}", out.display());
    Ok(())
}

fn handle_decompile_elf(
    project: PathBuf,
    selector: &str,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, TypedStore, open_store};

    let project_dir = resolve_project_dir(&project)?;
    let target_path = project_dir
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".damsel"))
        .map(|stem| project_dir.with_file_name(stem));
    let Some(target_path) = target_path.filter(|p| p.is_file()) else {
        return Err(CliRunError::command(
            "project_not_found",
            "decompile requires the target binary next to the project",
        ));
    };
    let image = damsel_elf::load(&target_path)
        .map_err(|e| CliRunError::command("unsupported_input", e.to_string()))?;

    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    let source = store
        .sources()
        .map_err(map_store_error)?
        .first()
        .ok_or_else(|| CliRunError::command("project_not_found", "no sources"))?
        .clone();

    // Resolve the function (by name or address) and its bound.
    let summaries = damsel_project::function_summaries(&store).map_err(map_store_error)?;
    let summary = summaries
        .iter()
        .find(|f| f.name.as_deref() == Some(selector) || format!("{:#x}", f.address) == selector)
        .ok_or_else(|| CliRunError::command("function_not_found", selector.to_string()))?;

    let facts = store
        .facts_for_source(source.source_id)
        .map_err(map_store_error)?;
    let bound = facts
        .iter()
        .find(|f| {
            f.kind.as_str() == "function_bound"
                && f.object_id
                    .as_ref()
                    .is_some_and(|o| o.key() == format!("{:#x}", summary.address))
        })
        .and_then(|f| {
            let (range, _) = f.payload.split_once("|stop=")?;
            let (start, end) = range.split_once('-')?;
            Some((
                u64::from_str_radix(start.trim_start_matches("0x"), 16).ok()?,
                u64::from_str_radix(end.trim_start_matches("0x"), 16).ok()?,
            ))
        })
        .unwrap_or((summary.address, summary.address));

    let length = (bound.1 - bound.0) as usize;
    let Some(bytes) = image.read_at_vaddr(bound.0, length) else {
        return Err(CliRunError::command(
            "function_not_found",
            "function bytes unreadable",
        ));
    };
    let instructions = damsel_core::decode_x86_64(bytes, bound.0, None)
        .map_err(|e| CliRunError::command("engine_error", e.to_string()))?;
    let function = damsel_decomp::lift_x86_64(&instructions);
    let pseudocode = damsel_decomp::render_pseudocode(&function, Some(selector));

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "decompile",
            "pseudocode": serde_json::to_value(&pseudocode).unwrap_or_default(),
            "unknown_count": function.unknown_count,
        });
        println!("{}", project_json(value));
    } else {
        for line in &pseudocode.lines {
            println!("{}", line.text);
        }
    }
    Ok(())
}

fn handle_summary(
    project: PathBuf,
    selector: &str,
    markdown: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, open_store};

    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    let sources = store.sources().map_err(map_store_error)?;
    let Some(source) = sources.first() else {
        return Err(CliRunError::command(
            "project_not_found",
            "project has no sources",
        ));
    };
    let report = damsel_decomp::summarize_named(&store, source.source_id, selector)
        .map_err(|e| CliRunError::command("function_not_found", e.to_string()))?;

    if markdown {
        print!("{}", damsel_decomp::render_summary_markdown(&report));
        return Ok(());
    }
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "summary",
            "summary": serde_json::to_value(&report).unwrap_or_default(),
        });
        println!("{}", project_json(value));
    } else {
        println!(
            "{} ({})",
            report.function,
            report.name.as_deref().unwrap_or("")
        );
        if let Some(bound) = &report.bound {
            println!("  bound   {bound}");
        }
        println!("  seeds   [{}]", report.seeds.join(","));
        for call in &report.calls {
            let flag = if call.unresolved { " (unresolved)" } else { "" };
            println!("  {}  {} -> {}{}", call.from, call.kind, call.target, flag);
        }
        for import in &report.imports {
            println!("  import  {import}");
        }
        for string in &report.strings {
            println!("  string  {string}");
        }
        for problem in &report.problems {
            println!("  problem {problem}");
        }
    }
    Ok(())
}

fn annotation_actor() -> String {
    std::env::var("DAMSEL_ACTOR").unwrap_or_else(|_| "cli".to_string())
}

fn resolve_function_object(
    store: &damsel_project::StoreHandle,
    target: &str,
) -> Result<damsel_project::ObjectId, CliRunError> {
    if let Some(hex) = target.strip_prefix("0x") {
        let address = u64::from_str_radix(hex, 16)
            .map_err(|_| CliRunError::invalid_args(format!("bad address: {target}")))?;
        return Ok(damsel_project::ObjectId::new(
            "function",
            format!("{address:#x}"),
        ));
    }
    let summaries = damsel_project::function_summaries(store).map_err(map_store_error)?;
    let matches: Vec<_> = summaries
        .iter()
        .filter(|summary| summary.name.as_deref() == Some(target))
        .collect();
    match matches.as_slice() {
        [one] => Ok(damsel_project::ObjectId::new(
            "function",
            format!("{:#x}", one.address),
        )),
        [] => Err(CliRunError::command(
            "function_not_found",
            format!("no function named `{target}` (renames included); pass 0xADDR otherwise"),
        )),
        many => Err(CliRunError::command(
            "ambiguous_function",
            format!("`{target}` matches {} functions; pass 0xADDR", many.len()),
        )),
    }
}

fn annotation_json(record: &damsel_project::AnnotationRecord) -> serde_json::Value {
    serde_json::json!({
        "object": record.object_id.as_str(),
        "kind": record.kind.as_str(),
        "value": record.value,
        "actor": record.actor,
        "source_id": record.source_id,
    })
}

#[allow(clippy::too_many_arguments)]
fn handle_annotate(
    project: PathBuf,
    function: Option<&str>,
    rename: Option<&str>,
    comment: Option<&str>,
    tag: Option<&str>,
    list: bool,
    undo: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{AnnotationKind, Create, open_store};

    let project_dir = resolve_project_dir(&project)?;
    let actor = annotation_actor();
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let mut store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;

    if list {
        let annotations = damsel_project::list_annotations(&store).map_err(map_store_error)?;
        if output_settings.format == output::OutputFormat::Json {
            let value = serde_json::json!({
                "command": "annotate",
                "action": "list",
                "count": annotations.len(),
                "annotations": annotations.iter().map(annotation_json).collect::<Vec<_>>(),
            });
            println!("{}", project_json(value));
        } else {
            println!("annotations: {}", annotations.len());
            for record in &annotations {
                println!(
                    "  {:<16} {:<8} {}  [{}]",
                    record.object_id, record.kind, record.value, record.actor
                );
            }
        }
        return Ok(());
    }

    if undo {
        let undone =
            damsel_project::undo_last_annotation(&mut store, &actor).map_err(map_store_error)?;
        if output_settings.format == output::OutputFormat::Json {
            let value = serde_json::json!({
                "command": "annotate",
                "action": "undo",
                "actor": actor,
                "annotation": undone.as_ref().map(annotation_json),
            });
            println!("{}", project_json(value));
        } else if let Some(record) = &undone {
            println!(
                "undone: {} {} {} (actor {})",
                record.object_id, record.kind, record.value, record.actor
            );
        } else {
            println!("nothing to undo for actor {actor}");
        }
        return Ok(());
    }

    let Some(target) = function else {
        return Err(CliRunError::invalid_args(
            "pass --function <0xADDR|name> plus one of --rename/--comment/--tag, or --list/--undo",
        ));
    };
    let object = resolve_function_object(&store, target)?;
    let mut stored: Vec<(AnnotationKind, &str, i64)> = Vec::new();
    for (kind, value) in [
        (AnnotationKind::Rename, rename),
        (AnnotationKind::Comment, comment),
        (AnnotationKind::Tag, tag),
    ] {
        let Some(value) = value else { continue };
        let outcome = damsel_project::put_annotation(&mut store, &object, kind, value, &actor)
            .map_err(map_store_error)?;
        stored.push((kind, value, outcome.event_seq));
    }
    if stored.is_empty() {
        return Err(CliRunError::invalid_args(
            "nothing to annotate: pass --rename, --comment, or --tag",
        ));
    }
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "annotate",
            "action": "added",
            "object": object.as_str(),
            "actor": actor,
            "annotations": stored.iter().map(|(kind, value, seq)| {
                serde_json::json!({
                    "kind": kind.as_str(),
                    "value": value,
                    "event_seq": seq,
                })
            }).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
    } else {
        for (kind, value, seq) in &stored {
            println!(
                "annotated {} {kind} `{value}` (actor {actor}, event {seq})",
                object.as_str()
            );
        }
    }
    Ok(())
}

fn handle_kernelcache(
    path: PathBuf,
    entry: Option<&str>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let inventory = damsel_macho::inspect_kernelcache(&path).map_err(map_cache_error)?;
    if let Some(selector) = entry {
        let image = damsel_macho::project_entry(&inventory, selector).map_err(map_cache_error)?;
        let resolved =
            damsel_macho::resolve_entry(&inventory, selector).map_err(map_cache_error)?;
        if output_settings.format == output::OutputFormat::Json {
            let value = serde_json::json!({
                "command": "kernelcache",
                "action": "entry",
                "entry": {
                    "id": resolved.entry_id,
                    "vmaddr": format!("{:#x}", resolved.vmaddr),
                    "fileoff": format!("{:#x}", resolved.fileoff),
                },
                "counts": {
                    "sections": image.sections().len(),
                    "symbols": image.symbols().len(),
                    "imports": image.imports().len(),
                    "objc_classes": image.objc().classes.len(),
                },
            });
            println!("{}", project_json(value));
            return Ok(());
        }
        println!("entry   : {}", resolved.entry_id);
        println!("vmaddr  : {:#x}", resolved.vmaddr);
        println!("fileoff : {:#x}", resolved.fileoff);
        println!(
            "image   : sections={} symbols={} imports={} objc_classes={}",
            image.sections().len(),
            image.symbols().len(),
            image.imports().len(),
            image.objc().classes.len()
        );
        return Ok(());
    }
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "kernelcache",
            "action": "list",
            "count": inventory.entries.len(),
            "entries": inventory.entries.iter().map(|entry| serde_json::json!({
                "id": entry.entry_id,
                "vmaddr": format!("{:#x}", entry.vmaddr),
                "fileoff": format!("{:#x}", entry.fileoff),
            })).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    println!("kernelcache: {}", inventory.path.display());
    println!("entries: {}", inventory.entries.len());
    for entry in &inventory.entries {
        println!(
            "  {:#018x} {:#010x}  {}",
            entry.vmaddr, entry.fileoff, entry.entry_id
        );
    }
    Ok(())
}

fn handle_codesign(
    path: PathBuf,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let image = load_image(path)?;
    let info = damsel_macho::read_codesign(&image).map_err(map_cache_error)?;
    let Some(info) = info else {
        if output_settings.format == output::OutputFormat::Json {
            println!(
                "{}",
                project_json(serde_json::json!({
                    "command": "codesign",
                    "signed": false,
                }))
            );
        } else {
            println!("unsigned (no LC_CODE_SIGNATURE)");
        }
        return Ok(());
    };
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "codesign",
            "signed": true,
            "info": info,
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    println!("identifier : {}", info.identifier.as_deref().unwrap_or("?"));
    println!(
        "team       : {}",
        info.team_id
            .as_deref()
            .unwrap_or(if info.adhoc { "(adhoc)" } else { "?" })
    );
    println!(
        "flags      : {:#010x}{}{}{}",
        info.flags,
        if info.hardened_runtime {
            " hardened-runtime"
        } else {
            ""
        },
        if info.library_validation {
            " library-validation"
        } else {
            ""
        },
        if info.adhoc { " adhoc" } else { "" },
    );
    println!(
        "cms        : {}",
        if info.has_cms {
            "present (signed)"
        } else {
            "absent"
        }
    );
    println!(
        "code       : limit={:#x} hash_type={} page={}",
        info.code_limit, info.hash_type, info.page_size
    );
    println!("entitlements: {}", info.entitlements.len());
    for entitlement in &info.entitlements {
        println!("  {} = {}", entitlement.key, entitlement.value);
    }
    Ok(())
}

fn handle_headers(
    path: PathBuf,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let image = load_image(path)?;
    let header =
        damsel_recon_catalog::objc_headers::render_headers(image.objc(), env!("CARGO_PKG_VERSION"));
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "headers",
            "classes": image.objc().classes.len(),
            "protocols": image.objc().protocols.len(),
            "categories": image.objc().categories.len(),
            "header": header,
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    print!("{header}");
    Ok(())
}

fn handle_swift(
    path: PathBuf,
    name_filter: Option<&str>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_recon_catalog::swift::{self, SwiftSectionBytes};

    let image = load_image(path)?;
    let section = |segment: &str, name: &str| -> Option<(Vec<u8>, u64)> {
        let found = image
            .sections()
            .iter()
            .find(|s| s.segment_name == segment && s.name == name)?;
        let bytes = image
            .bytes_for_file_range(found.file_offset?, found.file_size)?
            .to_vec();
        Some((bytes, found.address))
    };

    let section_inventory: Vec<(String, usize)> = image
        .sections()
        .iter()
        .map(|s| (s.name.clone(), s.file_size as usize))
        .collect();
    let swift_section_list = swift::swift_sections(&section_inventory);
    let is_swift = swift::is_swift_binary(&section_inventory);

    // Descriptor + string resolution spans several const sections.
    let resolution: Vec<SwiftSectionBytes> = [
        ("__TEXT", "__constg_swiftt"),
        ("__TEXT", "__const"),
        ("__TEXT", "__cstring"),
        ("__TEXT", "__swift5_reflstr"),
        ("__TEXT", "__swift5_typeref"),
        ("__TEXT", "__swift5_fieldmd"),
    ]
    .iter()
    .filter_map(|(segment, name)| {
        section(segment, name).map(|(bytes, vaddr)| SwiftSectionBytes { vaddr, bytes })
    })
    .collect();

    let protocols = section("__TEXT", "__swift5_protocols")
        .or_else(|| section("__TEXT", "__swift5_protos"))
        .map(|(bytes, vaddr)| swift::parse_protocols(&bytes, vaddr, &resolution))
        .unwrap_or_default();
    let types = section("__TEXT", "__swift5_types")
        .map(|(bytes, vaddr)| swift::parse_types(&bytes, vaddr, &resolution))
        .unwrap_or_default();
    let conformances = section("__TEXT", "__swift5_proto")
        .map(|(bytes, vaddr)| {
            swift::parse_conformances(&bytes, vaddr, &resolution, &protocols, &types)
        })
        .unwrap_or_default();
    let field_descriptors = section("__TEXT", "__swift5_fieldmd")
        .and_then(|(fieldmd, fieldmd_vaddr)| {
            section("__TEXT", "__swift5_reflstr").map(|(reflstr, reflstr_vaddr)| {
                swift::parse_fieldmd(&fieldmd, fieldmd_vaddr, &reflstr, reflstr_vaddr)
            })
        })
        .unwrap_or_default();

    let mut demangled: Vec<(String, String)> = image
        .symbols()
        .iter()
        .filter(|symbol| symbol.name.starts_with("_$s") || symbol.name.starts_with("$s"))
        .filter_map(|symbol| {
            swift::demangle(&symbol.name).map(|parsed| (symbol.name.clone(), parsed.display))
        })
        .collect();
    demangled.sort();
    demangled.dedup();
    let matches_filter = |value: Option<&str>| {
        name_filter.is_none_or(|needle| value.is_some_and(|text| text.contains(needle)))
    };
    let demangled: Vec<_> = demangled
        .into_iter()
        .filter(|(_, name)| matches_filter(Some(name)))
        .collect();

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "swift",
            "is_swift": is_swift,
            "sections": swift_section_list,
            "demangled_symbol_count": demangled.len(),
            "symbols": demangled.iter().map(|(mangled, name)| serde_json::json!({
                "mangled": mangled,
                "name": name,
            })).collect::<Vec<_>>(),
            "protocols": protocols.iter().filter(|p| matches_filter(p.name.as_deref())).collect::<Vec<_>>(),
            "types": types.iter().filter(|t| matches_filter(t.name.as_deref())).collect::<Vec<_>>(),
            "conformances": conformances.iter().filter(|c| {
                matches_filter(c.protocol_name.as_deref()) || matches_filter(c.type_name.as_deref())
            }).collect::<Vec<_>>(),
            "field_descriptors": field_descriptors,
        });
        println!("{}", project_json(value));
        return Ok(());
    }

    println!(
        "swift: {is_swift} ({} reflection sections)",
        swift_section_list.len()
    );
    println!("symbols: {} demangled", demangled.len());
    for (mangled, name) in demangled.iter().take(20) {
        println!("  {name}  [{mangled}]");
    }
    println!("protocols: {}", protocols.len());
    for protocol in &protocols {
        println!(
            "  {} @ {:#x}",
            protocol.name.as_deref().unwrap_or("?"),
            protocol.descriptor_vaddr
        );
    }
    println!("types: {}", types.len());
    for descriptor in &types {
        println!(
            "  {:<8} {} @ {:#x}",
            descriptor.kind,
            descriptor.name.as_deref().unwrap_or("?"),
            descriptor.descriptor_vaddr
        );
    }
    println!("conformances: {}", conformances.len());
    for conformance in &conformances {
        println!(
            "  {}: {} ({}){}",
            conformance.type_name.as_deref().unwrap_or("?"),
            conformance.protocol_name.as_deref().unwrap_or("(indirect)"),
            conformance.type_kind,
            if conformance.retroactive {
                " [retroactive]"
            } else {
                ""
            }
        );
    }
    println!("field descriptors: {}", field_descriptors.len());
    for descriptor in &field_descriptors {
        println!(
            "  kind={} fields=[{}]",
            descriptor.kind,
            descriptor.field_names.join(", ")
        );
    }
    Ok(())
}

fn handle_search(
    project: PathBuf,
    query: &str,
    kind_filter: Option<String>,
    limit: Option<usize>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, function_summaries, open_store};

    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    let facts = store.facts().map_err(map_store_error)?;

    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    struct Row {
        rank: u8, // 0 exact, 1 prefix, 2 substring
        kind_priority: u8,
        name: String,
        kind: &'static str,
        object: String,
        address: Option<u64>,
    }
    let mut rows: Vec<Row> = Vec::new();
    let mut push = |rank: u8,
                    kind_priority: u8,
                    kind: &'static str,
                    name: &str,
                    object: String,
                    address: Option<u64>| {
        if let Some(want) = &kind_filter {
            if want != kind {
                return;
            }
        }
        let rank = if name == query {
            0
        } else if name.starts_with(query) {
            rank.min(1)
        } else if name.contains(query) {
            2
        } else {
            return;
        };
        rows.push(Row {
            rank,
            kind_priority,
            name: name.to_string(),
            kind,
            object,
            address,
        });
    };

    // Functions (kind priority 0) from seed summaries.
    for f in function_summaries(&store).map_err(map_store_error)? {
        if let Some(name) = &f.name {
            push(
                u8::MAX,
                0,
                "function",
                name,
                format!("function:{:#x}", f.address),
                Some(f.address),
            );
        }
    }
    // Symbols (1), imports (2), sections (3) from fact objects.
    for fact in &facts {
        let Some(object) = &fact.object_id else {
            continue;
        };
        match object.kind() {
            "symbol" if fact.kind.as_str() == "symbol" => {
                push(
                    u8::MAX,
                    1,
                    "symbol",
                    object.key(),
                    object.as_str().to_string(),
                    None,
                );
            }
            "import" if fact.kind.as_str() == "import" => {
                push(
                    u8::MAX,
                    2,
                    "import",
                    object.key(),
                    object.as_str().to_string(),
                    None,
                );
            }
            "section" if fact.kind.as_str() == "byte_class" => {
                push(
                    u8::MAX,
                    3,
                    "section",
                    object.key(),
                    object.as_str().to_string(),
                    None,
                );
            }
            _ => {}
        }
    }
    // Strings (4): searchable by value when the target image is resolvable.
    let image = load_project_image(&project_dir).ok();
    let strings_searchable = image.is_some();
    if let Some(image) = &image {
        for fact in &facts {
            if fact.kind.as_str() != "string" {
                continue;
            }
            let Some(object) = &fact.object_id else {
                continue;
            };
            let Ok(address) = u64::from_str_radix(object.key().trim_start_matches("0x"), 16) else {
                continue;
            };
            let (_, len_part) = fact.payload.split_once("|len=").unwrap_or(("utf8", "0"));
            let len: usize = len_part.parse().unwrap_or(0);
            if let Some(value) = image.read_c_string_at_address(address, len.saturating_add(1)) {
                push(
                    u8::MAX,
                    4,
                    "string",
                    &value,
                    object.as_str().to_string(),
                    Some(address),
                );
            }
        }
    }

    rows.sort();
    rows.dedup_by(|a, b| a.object == b.object && a.rank == b.rank);
    let total = rows.len();
    let truncated = limit.is_some_and(|l| rows.len() > l);
    if let Some(limit) = limit {
        rows.truncate(limit);
    }

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "search",
            "query": query,
            "count": total,
            "truncated": truncated,
            "strings_searchable": strings_searchable,
            "results": rows.iter().map(|r| serde_json::json!({
                "kind": r.kind,
                "name": r.name,
                "id": r.object,
                "address": r.address.map(|a| format!("{a:#x}")),
            })).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
    } else {
        println!("search `{query}`: {total}");
        for r in &rows {
            let address = r
                .address
                .map(|a| format!("{a:#010x}"))
                .unwrap_or_else(|| "          ".to_string());
            println!("  {address}  {:<8} {}", r.kind, r.name);
        }
    }
    Ok(())
}

fn handle_strings(
    project: PathBuf,
    name_filter: Option<String>,
    class_filter: Option<String>,
    min_len: Option<usize>,
    limit: Option<usize>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, open_store};

    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    let facts = store.facts().map_err(map_store_error)?;

    // String facts: object `string:<addr>`, payload `utf8|len=N`.
    // Class facts attach to the same objects.
    let mut classes: std::collections::BTreeMap<String, String> = Default::default();
    for fact in &facts {
        if fact.kind.as_str() == "string_class" {
            if let Some(object) = &fact.object_id {
                classes.insert(object.as_str().to_string(), fact.payload.clone());
            }
        }
    }
    let mut rows: Vec<(u64, &str, usize, Option<&str>)> = Vec::new();
    for fact in &facts {
        if fact.kind.as_str() != "string" {
            continue;
        }
        let Some(object) = &fact.object_id else {
            continue;
        };
        let Ok(address) = u64::from_str_radix(object.key().trim_start_matches("0x"), 16) else {
            continue;
        };
        let (encoding, len_part) = fact.payload.split_once("|len=").unwrap_or(("utf8", "0"));
        let byte_len: usize = len_part.parse().unwrap_or(0);
        let class = classes.get(object.as_str()).map(String::as_str);
        if let Some(want) = &class_filter {
            if class != Some(want.as_str()) {
                continue;
            }
        }
        rows.push((address, encoding, byte_len, class));
    }
    rows.sort();

    // Value display requires the target image (bytes stay out of the
    // project by privacy design). Resolve it best-effort: ELF objects keep
    // their dedicated reader; Mach-O files and cache projections share the
    // project image loader.
    let source = project_image_source(&project_dir)?;
    let elf_image = match &source {
        Some(ProjectImageSource::File(path)) => damsel_elf::load(path).ok(),
        _ => None,
    };
    let image = if elf_image.is_some() {
        None
    } else {
        load_project_image(&project_dir).ok()
    };

    let mut display: Vec<(u64, &str, usize, Option<&str>, Option<String>)> = rows
        .into_iter()
        .filter_map(|(address, encoding, len, class)| {
            let value = image
                .as_ref()
                .and_then(|img| img.read_c_string_at_address(address, len.saturating_add(1)))
                .or_else(|| {
                    elf_image
                        .as_ref()
                        .and_then(|img| damsel_elf::read_elf_c_string(img, address, len + 1))
                });
            if let Some(min) = min_len {
                let chars = value.as_deref().map(|v| v.chars().count()).unwrap_or(len);
                if chars < min {
                    return None;
                }
            }
            if let Some(pattern) = &name_filter {
                let Some(v) = &value else { return None };
                if !v.contains(pattern.as_str()) {
                    return None;
                }
            }
            Some((address, encoding, len, class, value))
        })
        .collect();
    let total = display.len();
    let truncated = limit.is_some_and(|l| display.len() > l);
    if let Some(limit) = limit {
        display.truncate(limit);
    }

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "strings",
            "count": total,
            "truncated": truncated,
            "values_available": image.is_some(),
            "strings": display.iter().map(|(address, encoding, len, class, value)| {
                serde_json::json!({
                    "address": format!("{address:#x}"),
                    "encoding": encoding,
                    "bytes": len,
                    "class": class,
                    "value": value,
                })
            }).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
    } else {
        println!("strings: {total}");
        for (address, encoding, _len, class, value) in &display {
            let class_text = class.unwrap_or("");
            let value_text = value.as_deref().unwrap_or("");
            println!("  {address:#010x}  {encoding:<8} {class_text:<12} {value_text}");
        }
    }
    Ok(())
}

fn handle_xrefs(
    project: PathBuf,
    to: Option<u64>,
    from: Option<u64>,
    kind_filter: Option<String>,
    limit: Option<usize>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, function_summaries, open_store};

    if to.is_none() && from.is_none() {
        return Err(CliRunError::invalid_args(
            "xrefs requires --to <addr> or --from <addr>",
        ));
    }
    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;

    let names: std::collections::BTreeMap<u64, String> = function_summaries(&store)
        .map_err(map_store_error)?
        .into_iter()
        .filter_map(|f| f.name.map(|n| (f.address, n)))
        .collect();

    let facts = store.facts().map_err(map_store_error)?;
    let mut rows: Vec<(u64, String, String)> = Vec::new(); // (from_addr, kind, to_object)
    for fact in &facts {
        if fact.kind.as_str() != "xref" {
            continue;
        }
        let Some(object) = &fact.object_id else {
            continue;
        };
        if object.kind() != "instruction" {
            continue;
        }
        let Some(from_addr) = u64::from_str_radix(object.key().trim_start_matches("0x"), 16).ok()
        else {
            continue;
        };
        let Some((kind, target)) = fact.payload.split_once("|to=") else {
            continue;
        };
        if let Some(want) = from {
            if from_addr != want {
                continue;
            }
        }
        if let Some(want_addr) = to {
            // Match any target object whose address component equals the
            // requested address (function/data/stub objects).
            let Some((_, key)) = target.split_once(':') else {
                continue;
            };
            let Ok(target_addr) = u64::from_str_radix(key.trim_start_matches("0x"), 16) else {
                continue;
            };
            if target_addr != want_addr {
                continue;
            }
        }
        if let Some(kind_want) = &kind_filter {
            if kind != kind_want.as_str() {
                continue;
            }
        }
        rows.push((from_addr, kind.to_string(), target.to_string()));
    }
    rows.sort();
    rows.dedup();
    let total = rows.len();
    let truncated = limit.is_some_and(|l| rows.len() > l);
    if let Some(limit) = limit {
        rows.truncate(limit);
    }

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "xrefs",
            "count": total,
            "truncated": truncated,
            "xrefs": rows.iter().map(|(from, kind, target)| {
                // v1 attribution: nearest seeded function at or below the
                // call site (true containment lands with recovery bounds).
                let from_function = names
                    .range(..=*from)
                    .next_back()
                    .map(|(_, name)| name.clone());
                serde_json::json!({
                    "from": format!("{from:#x}"),
                    "from_function": from_function,
                    "kind": kind,
                    "to": target,
                })
            }).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
    } else {
        println!("xrefs: {total}");
        for (from, kind, target) in &rows {
            println!("  {from:#010x}  {kind:<12} -> {target}");
        }
    }
    Ok(())
}

fn handle_functions(
    project: PathBuf,
    name_filter: Option<String>,
    limit: Option<usize>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, function_summaries, open_store};

    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    let mut summaries = function_summaries(&store).map_err(map_store_error)?;
    if let Some(pattern) = &name_filter {
        summaries.retain(|f| {
            f.name
                .as_deref()
                .is_some_and(|n| n.contains(pattern.as_str()))
        });
    }
    let total = summaries.len();
    let truncated = limit.is_some_and(|l| summaries.len() > l);
    if let Some(limit) = limit {
        summaries.truncate(limit);
    }

    // Join stored bounds (recovery_v1) onto summaries by address.
    let bound_by_address: std::collections::BTreeMap<u64, String> = store
        .facts()
        .map_err(map_store_error)?
        .iter()
        .filter_map(|fact| {
            if fact.kind.as_str() != "function_bound" {
                return None;
            }
            let object = fact.object_id.as_ref()?;
            let address = u64::from_str_radix(object.key().trim_start_matches("0x"), 16).ok()?;
            Some((address, fact.payload.clone()))
        })
        .collect();

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "functions",
            "count": total,
            "truncated": truncated,
            "functions": summaries.iter().map(|f| serde_json::json!({
                "address": format!("{:#x}", f.address),
                "name": f.name,
                "seeds": f.seeds,
                "bound": bound_by_address.get(&f.address),
            })).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
    } else {
        println!("functions: {total}");
        for f in &summaries {
            let name = f.name.as_deref().unwrap_or("");
            // Swift demangling: `_$s...` names show the readable form.
            let display_name = if name.starts_with("_$s") || name.starts_with("$s") {
                damsel_recon_catalog::swift::demangle(name)
                    .map(|d| d.display)
                    .unwrap_or_else(|| name.to_string())
            } else {
                name.to_string()
            };
            let bound = bound_by_address
                .get(&f.address)
                .map(|b| b.as_str())
                .unwrap_or("-");
            println!(
                "  {:#010x}  {:<40} [{:<28}] {}",
                f.address,
                display_name,
                f.seeds.join(","),
                bound
            );
        }
    }
    Ok(())
}

fn handle_analyze_elf(
    path: PathBuf,
    refresh: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{AnalysisProjectMeta, ProjectId, ProjectStore, open_store};

    let image = damsel_elf::load(&path)
        .map_err(|e| CliRunError::command("unsupported_input", e.to_string()))?;
    let project_dir = project_dir_for(&path);
    if project_dir.exists() && !refresh {
        return Err(CliRunError::command(
            "project_exists",
            format!(
                "project already exists at `{}`; pass --refresh to rebuild",
                project_dir.display()
            ),
        ));
    }
    if refresh && project_dir.exists() {
        remove_project_dir(&project_dir)?;
    }
    let name = path
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_string());
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new(fresh_project_id()),
        name,
        analyzer_version: analyzer_version().to_string(),
    };
    let mut store = open_store(
        &project_dir.join("project.db"),
        damsel_project::Create::New,
        &meta,
    )
    .map_err(map_store_error)?;
    // One transaction per analysis, as in `handle_analyze`.
    store.begin_batch().map_err(map_store_error)?;
    let analysis = (|| {
        let outcome = damsel_elf::ingest_elf_image(&mut store, &image, analyzer_version())
            .map_err(|e| CliRunError::command("ingest_error", e.to_string()))?;
        // Engine passes for ELF (xrefs + bounds via the x86_64 decoder).
        let seed_addresses: Vec<u64> = damsel_project::function_summaries(&store)
            .map_err(map_store_error)?
            .iter()
            .map(|f| f.address)
            .collect();
        let engine = damsel_elf::harvest_elf_xrefs(
            &mut store,
            &image,
            outcome.source_id,
            &seed_addresses,
            analyzer_version(),
        )
        .map_err(|e| CliRunError::command("engine_error", e.to_string()))?;
        let strings_outcome = damsel_elf::harvest_elf_strings(
            &mut store,
            &image,
            outcome.source_id,
            analyzer_version(),
        )
        .map_err(|e| CliRunError::command("strings_error", e.to_string()))?;
        Ok::<_, CliRunError>((outcome, engine, strings_outcome))
    })();
    let (outcome, engine, strings_outcome) = match analysis {
        Ok(values) => {
            store.commit_batch().map_err(map_store_error)?;
            values
        }
        Err(error) => {
            let _ = store.rollback_batch();
            return Err(error);
        }
    };
    let source_count = store.sources().map_err(map_store_error)?.len();
    drop(store);
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "analyze",
            "project": meta,
            "project_path": project_dir.display().to_string(),
            "sources": source_count,
            "objects": outcome.object_count,
            "facts": outcome.fact_count,
            "xrefs": engine.xref_count,
            "function_bounds": engine.bounds,
            "strings": strings_outcome.strings,
        });
        println!("{}", project_json(value));
    } else {
        println!("analyzed -> {}", project_dir.display());
        println!("  project_id  = {}", meta.project_id);
        println!(
            "  arch        = {} (ELF, {})",
            image.architecture,
            if image.is_position_independent {
                "PIE"
            } else {
                "static"
            }
        );
        if let Some(soname) = &image.soname {
            println!("  soname      = {soname}");
        }
        println!("  objects     = {}", outcome.object_count);
        println!("  facts       = {}", outcome.fact_count);
        println!(
            "  xrefs       = {} ({} function bounds)",
            engine.xref_count, engine.bounds
        );
        println!("  strings     = {}", strings_outcome.strings);
    }
    Ok(())
}

fn handle_project_command(
    command: ProjectCommand,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, open_store};

    let version = analyzer_version().to_string();
    match command {
        ProjectCommand::Show { project } => {
            let project_dir = resolve_project_dir(&project)?;
            let meta_for_open = AnalysisProjectMetaShim::meta_for_open(&version);
            let store = open_store(
                &project_dir.join("project.db"),
                Create::Existing,
                &meta_for_open,
            )
            .map_err(map_store_error)?;
            let meta = store.meta().map_err(map_store_error)?;
            let sources = store.sources().map_err(map_store_error)?;
            let facts = store.facts().map_err(map_store_error)?;
            if output_settings.format == output::OutputFormat::Json {
                let value = serde_json::json!({
                    "command": "project_show",
                    "project": meta,
                    "sources": sources.iter().map(|s| serde_json::json!({
                        "source_id": s.source_id,
                        "kind": s.kind.as_str(),
                        "label": s.label,
                        "address_spaces": s.address_spaces.iter().map(|a| a.as_str()).collect::<Vec<_>>(),
                    })).collect::<Vec<_>>(),
                    "facts": facts.len(),
                });
                println!("{}", project_json(value));
            } else {
                println!("project {} ({})", meta.name, meta.project_id);
                println!("  analyzer = {}", meta.analyzer_version);
                for source in &sources {
                    println!(
                        "  source {}/{} {} {:?}",
                        source.source_id,
                        source.kind,
                        source.label.as_deref().unwrap_or(""),
                        source
                            .address_spaces
                            .iter()
                            .map(|a| a.as_str())
                            .collect::<Vec<_>>()
                    );
                }
                println!("  facts    = {}", facts.len());
            }
        }
        ProjectCommand::Export { project, out } => {
            let project_dir = resolve_project_dir(&project)?;
            let meta_for_open = AnalysisProjectMetaShim::meta_for_open(&version);
            let store = open_store(
                &project_dir.join("project.db"),
                Create::Existing,
                &meta_for_open,
            )
            .map_err(map_store_error)?;
            let bytes = store.export_canonical().map_err(map_store_error)?;
            match out {
                Some(path) => {
                    std::fs::write(&path, &bytes).map_err(|e| {
                        CliRunError::command(
                            "store_error",
                            format!("failed to write {}: {e}", path.display()),
                        )
                    })?;
                    if output_settings.format == output::OutputFormat::Text {
                        println!("wrote {} bytes to {}", bytes.len(), path.display());
                    } else {
                        println!(
                            "{}",
                            project_json(serde_json::json!({
                                "command": "project_export",
                                "path": path.display().to_string(),
                                "bytes": bytes.len(),
                            }))
                        );
                    }
                }
                None => {
                    use std::io::Write;
                    std::io::stdout()
                        .write_all(&bytes)
                        .map_err(|e| CliRunError::command("store_error", e.to_string()))?;
                }
            }
        }
    }
    Ok(())
}

/// `project show/export` open with the current analyzer version; the store
/// records observed-version drift without rewriting stored metadata.
struct AnalysisProjectMetaShim;
impl AnalysisProjectMetaShim {
    fn meta_for_open(version: &str) -> damsel_project::AnalysisProjectMeta {
        damsel_project::AnalysisProjectMeta {
            project_id: damsel_project::ProjectId::new("open"),
            name: String::new(),
            analyzer_version: version.to_string(),
        }
    }
}

fn handle_cache_command(
    command: CacheCommand,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    match command {
        CacheCommand::Index { cache, symbols } => {
            let session = inspect_shared_cache(cache.clone()).map_err(map_cache_error)?;
            // Synthetic fixtures carry no member bytes to stat; indexing
            // them would be a cache of text documents.
            if session.is_synthetic() {
                return Err(CliRunError::command(
                    "synthetic_not_indexed",
                    "synthetic fixture caches are not indexed; index a real cache",
                ));
            }
            let stats =
                damsel_macho::build_index(session.cache(), &cache).map_err(map_cache_error)?;
            let mut symbol_stats = None;
            if symbols {
                let image_count = session.cache().header().image_count;
                let built = damsel_macho::build_symbol_index(
                    &cache,
                    |image_index| session.symbol_rows_for_image(image_index),
                    image_count,
                )
                .map_err(map_cache_error)?;
                symbol_stats = Some(built);
            }
            if output_settings.format == output::OutputFormat::Json {
                let mut value = serde_json::json!({
                    "command": "cache_index",
                    "index_path": stats.index_path.display().to_string(),
                    "images": stats.images,
                    "mappings": stats.mappings,
                    "members": stats.members,
                    "symbols": serde_json::Value::Null,
                });
                if let Some(built) = &symbol_stats {
                    value["symbols"] = serde_json::json!({
                        "rows": built.symbols,
                        "images_with_symbols": built.images_indexed,
                    });
                }
                println!("{}", project_json(value));
            } else {
                println!("index -> {}", stats.index_path.display());
                println!("  images    = {}", stats.images);
                println!("  mappings  = {}", stats.mappings);
                println!("  members   = {}", stats.members);
                if let Some(built) = &symbol_stats {
                    println!(
                        "  symbols   = {} ({} images with symbols)",
                        built.symbols, built.images_indexed
                    );
                }
            }
        }
        CacheCommand::A2s { cache, vmaddr } => {
            // The session open validates inventory freshness; symbol rows
            // live in the same file and drop with any inventory rebuild.
            let session = inspect_shared_cache(cache.clone()).map_err(map_cache_error)?;
            let index = require_fresh_symbol_index(&cache)?;
            let Some(hit) =
                damsel_macho::query_symbol_at(&index, vmaddr).map_err(map_cache_error)?
            else {
                return Err(CliRunError::command(
                    "symbol_not_found",
                    format!("no symbol at or below {vmaddr:#x}"),
                ));
            };
            let exact = hit.is_exact(vmaddr);
            let image = session.cache().images().get(hit.image_index as usize);
            let install_name = image.map(|image| image.install_name.as_str());
            if output_settings.format == output::OutputFormat::Json {
                let value = serde_json::json!({
                    "command": "cache_a2s",
                    "address": format!("{vmaddr:#x}"),
                    "match": if exact { "exact" } else { "nearest" },
                    "symbol": {
                        "name": hit.name,
                        "address": format!("{:#x}", hit.cache_vmaddr),
                        "offset": vmaddr - hit.cache_vmaddr,
                        "image_index": hit.image_index,
                        "image": install_name,
                        "source": hit.source,
                    },
                });
                println!("{}", project_json(value));
            } else {
                println!("{} {}", if exact { "exact:" } else { "nearest:" }, hit.name);
                println!(
                    "  address = {:#x} (+{:#x})",
                    hit.cache_vmaddr,
                    vmaddr - hit.cache_vmaddr
                );
                println!("  image   = {}", install_name.unwrap_or("?"));
                println!("  source  = {}", hit.source);
            }
        }
        CacheCommand::S2a { cache, name, limit } => {
            let session = inspect_shared_cache(cache.clone()).map_err(map_cache_error)?;
            let index = require_fresh_symbol_index(&cache)?;
            let hits =
                damsel_macho::query_symbols_named(&index, &name, None).map_err(map_cache_error)?;
            if hits.is_empty() {
                return Err(CliRunError::command("symbol_not_found", name));
            }
            let cap = normalize_limit(limit, "--limit")?;
            let total = hits.len();
            let truncated = cap.is_some_and(|cap| total > cap);
            let shown: Vec<_> = hits.into_iter().take(cap.unwrap_or(usize::MAX)).collect();
            if output_settings.format == output::OutputFormat::Json {
                let rows: Vec<_> = shown
                    .iter()
                    .map(|hit| {
                        serde_json::json!({
                            "name": hit.name,
                            "address": format!("{:#x}", hit.cache_vmaddr),
                            "image_index": hit.image_index,
                            "source": hit.source,
                        })
                    })
                    .collect();
                let value = serde_json::json!({
                    "command": "cache_s2a",
                    "symbol": name,
                    "count": total,
                    "truncated": truncated,
                    "addresses": rows,
                });
                println!("{}", project_json(value));
            } else {
                println!(
                    "symbol: {name} ({total} hits{})",
                    if truncated { ", truncated" } else { "" }
                );
                for hit in &shown {
                    let image = session.cache().images().get(hit.image_index as usize);
                    println!(
                        "  {:#012x}  [{}] {}",
                        hit.cache_vmaddr,
                        hit.source,
                        image.map(|i| i.install_name.as_str()).unwrap_or("?")
                    );
                }
            }
        }
        CacheCommand::Info { cache } => {
            let session = inspect_shared_cache(cache).map_err(map_cache_error)?;
            output::print_cache_info(&cache_info_view(session.cache()), output_settings);
        }
        CacheCommand::Images {
            cache,
            name,
            limit,
            sort,
        } => {
            let session = inspect_shared_cache(cache).map_err(map_cache_error)?;
            let mut images = session
                .cache()
                .images()
                .iter()
                .map(|image| cache_image_view(session.cache(), image))
                .collect::<Vec<_>>();
            if let Some(name_filter) = name {
                images.retain(|image| {
                    contains_case_insensitive(&image.id, &name_filter)
                        || contains_case_insensitive(&image.install_name, &name_filter)
                        || contains_case_insensitive(&image.basename, &name_filter)
                });
            }
            match sort {
                CacheImageSortArg::Name => images.sort_by_key(|image| image.install_name.clone()),
                CacheImageSortArg::Address => images.sort_by_key(|image| image.image_base_vmaddr),
            }
            let metadata = collection_metadata(images.len(), normalize_limit(limit, "--limit")?);
            let output_images = apply_limit(images, metadata.returned);
            output::print_cache_images(&metadata, &output_images, output_settings);
        }
        CacheCommand::Image { cache, image } => {
            let session = inspect_shared_cache(cache).map_err(map_cache_error)?;
            let image = session.resolve_image(&image).map_err(map_cache_error)?;
            output::print_cache_image(&cache_image_view(session.cache(), image), output_settings);
        }
        CacheCommand::Exports {
            cache,
            image,
            name,
            kind,
            flag,
            sort,
        } => {
            let session = inspect_shared_cache(cache).map_err(map_cache_error)?;
            let cache_image = session.resolve_image(&image).map_err(map_cache_error)?;
            let mut exports = session.exports_for_image(&image).map_err(map_cache_error)?;
            if let Some(name_filter) = name.as_ref() {
                exports.retain(|export| contains_case_insensitive(&export.name, name_filter));
            }
            if let Some(kind_filter) = kind {
                let expected = output::ExportKindFilter::from(kind_filter);
                exports.retain(|export| matches_cache_export_kind(&export.kind, expected));
            }
            if let Some(flag_filter) = flag {
                exports.retain(|export| cache_export_matches_flag(&export.flags, flag_filter));
            }
            match sort {
                CacheExportSortArg::Address => exports.sort_by_key(|export| export.cache_vmaddr),
                CacheExportSortArg::Name => exports.sort_by_key(|export| export.name.clone()),
            }
            let metadata = collection_metadata(exports.len(), None);
            output::print_cache_exports(
                &cache_image_view(session.cache(), cache_image),
                &metadata,
                &exports
                    .iter()
                    .map(|export| output::CacheExportView {
                        name: export.name.clone(),
                        cache_vmaddr: export.cache_vmaddr,
                        kind: export.kind.clone(),
                        flags: export.flags.clone(),
                    })
                    .collect::<Vec<_>>(),
                output_settings,
            );
        }
        CacheCommand::LookupAddress { cache, vmaddr } => {
            let session = inspect_shared_cache(cache).map_err(map_cache_error)?;
            let result = session
                .lookup_cache_vmaddr(vmaddr)
                .map_err(map_cache_error)?;
            output::print_cache_lookup_address(&cache_lookup_view(&result), output_settings);
        }
        CacheCommand::ResolveSymbol {
            cache,
            symbol,
            image,
            limit,
        } => {
            let session = inspect_shared_cache(cache).map_err(map_cache_error)?;
            let matches = session
                .resolve_exact_symbol(&symbol, image.as_deref(), None)
                .map_err(map_cache_error)?
                .into_iter()
                .map(cache_symbolication_view)
                .collect::<Vec<_>>();
            let metadata = collection_metadata(matches.len(), normalize_limit(limit, "--limit")?);
            let output_matches = apply_limit(matches, metadata.returned);
            output::print_cache_resolve_symbol(&metadata, &output_matches, output_settings);
        }
        CacheCommand::ImageDeps {
            cache,
            image,
            kind,
            limit,
        } => {
            let session = inspect_shared_cache(cache).map_err(map_cache_error)?;
            let cache_image = session.resolve_image(&image).map_err(map_cache_error)?;
            let mut dependencies = session
                .image_dependencies(&image)
                .map_err(map_cache_error)?
                .into_iter()
                .filter(|record| match kind {
                    CacheDependencyKindArg::Internal => record.within_cache,
                    CacheDependencyKindArg::External => !record.within_cache,
                    CacheDependencyKindArg::All => true,
                })
                .map(cache_dependency_view)
                .collect::<Vec<_>>();
            dependencies.sort_by_key(|record| record.target_dylib_install_name.clone());
            let metadata =
                collection_metadata(dependencies.len(), normalize_limit(limit, "--limit")?);
            let output_dependencies = apply_limit(dependencies, metadata.returned);
            output::print_cache_image_deps(
                &cache_image_view(session.cache(), cache_image),
                &metadata,
                &output_dependencies,
                output_settings,
            );
        }
        CacheCommand::Dependents {
            cache,
            image,
            limit,
        } => {
            let session = inspect_shared_cache(cache).map_err(map_cache_error)?;
            let cache_image = session.resolve_image(&image).map_err(map_cache_error)?;
            let mut dependents = session
                .dependents(&image)
                .map_err(map_cache_error)?
                .into_iter()
                .map(cache_dependent_view)
                .collect::<Vec<_>>();
            dependents.sort_by_key(|record| record.install_name.clone());
            let metadata =
                collection_metadata(dependents.len(), normalize_limit(limit, "--limit")?);
            let output_dependents = apply_limit(dependents, metadata.returned);
            output::print_cache_dependents(
                &cache_image_view(session.cache(), cache_image),
                &metadata,
                &output_dependents,
                output_settings,
            );
        }
        CacheCommand::SymbolProviders {
            cache,
            symbol,
            image,
            limit,
        } => {
            let session = inspect_shared_cache(cache).map_err(map_cache_error)?;
            let mut providers = session
                .symbol_providers(&symbol)
                .map_err(map_cache_error)?
                .into_iter()
                .filter(|record| {
                    image.as_ref().map_or(true, |needle| {
                        contains_case_insensitive(&record.provider_image.install_name, needle)
                            || contains_case_insensitive(
                                &record.provider_image.image_id.to_string(),
                                needle,
                            )
                            || contains_case_insensitive(&record.provider_image.basename, needle)
                    })
                })
                .map(cache_provider_view)
                .collect::<Vec<_>>();
            providers.sort_by_key(|record| {
                (
                    record.install_name.clone(),
                    record.provider_kind.clone(),
                    record.target_dylib.clone(),
                    record.target_symbol.clone(),
                )
            });
            if providers.is_empty() {
                return Err(CliRunError::command(
                    "symbol_not_found",
                    format!("symbol not found: {symbol}"),
                ));
            }
            let metadata = collection_metadata(providers.len(), normalize_limit(limit, "--limit")?);
            let output_providers = apply_limit(providers, metadata.returned);
            output::print_cache_symbol_providers(
                &symbol,
                &metadata,
                &output_providers,
                output_settings,
            );
        }
        CacheCommand::SymbolImporters {
            cache,
            symbol,
            image,
            limit,
        } => {
            let session = inspect_shared_cache(cache).map_err(map_cache_error)?;
            let mut importers = session
                .symbol_importers(&symbol)
                .map_err(map_cache_error)?
                .into_iter()
                .filter(|record| {
                    image.as_ref().map_or(true, |needle| {
                        contains_case_insensitive(&record.importer_image.install_name, needle)
                            || contains_case_insensitive(
                                &record.importer_image.image_id.to_string(),
                                needle,
                            )
                            || contains_case_insensitive(&record.importer_image.basename, needle)
                    })
                })
                .map(cache_importer_view)
                .collect::<Vec<_>>();
            importers.sort_by_key(|record| {
                (
                    record.install_name.clone(),
                    record.dylib_name.clone(),
                    record.symbol_name.clone(),
                    record.import_binding_kind.clone(),
                    record.import_binding_source.clone(),
                )
            });
            if importers.is_empty() {
                return Err(CliRunError::command(
                    "symbol_not_found",
                    format!("symbol not found: {symbol}"),
                ));
            }
            let metadata = collection_metadata(importers.len(), normalize_limit(limit, "--limit")?);
            let output_importers = apply_limit(importers, metadata.returned);
            output::print_cache_symbol_importers(
                &symbol,
                &metadata,
                &output_importers,
                output_settings,
            );
        }
        CacheCommand::Reexports {
            cache,
            image,
            name,
            limit,
        } => {
            let session = inspect_shared_cache(cache).map_err(map_cache_error)?;
            let cache_image = session.resolve_image(&image).map_err(map_cache_error)?;
            let mut reexports = session
                .reexports(&image)
                .map_err(map_cache_error)?
                .into_iter()
                .filter(|record| {
                    name.as_ref()
                        .map(|needle| contains_case_insensitive(&record.export_name, needle))
                        .unwrap_or(true)
                })
                .map(cache_reexport_view)
                .collect::<Vec<_>>();
            reexports.sort_by_key(|record| {
                (
                    record.export_name.clone(),
                    record.target_dylib.clone(),
                    record.target_symbol.clone(),
                )
            });
            let metadata = collection_metadata(reexports.len(), normalize_limit(limit, "--limit")?);
            let output_reexports = apply_limit(reexports, metadata.returned);
            output::print_cache_reexports(
                &cache_image_view(session.cache(), cache_image),
                &metadata,
                &output_reexports,
                output_settings,
            );
        }
        CacheCommand::Sections {
            cache,
            image,
            executable_only,
            segment,
            name,
            sort,
        } => {
            let (projected, image_view) = load_projected_cache_image(cache, &image)?;
            let mut sections = projected.image.sections().to_vec();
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
            output::print_cache_sections(&image_view, &sections, output_settings);
        }
        CacheCommand::Symbols {
            cache,
            image,
            defined,
            global,
            section,
            name,
            sort,
        } => {
            let (projected, image_view) = load_projected_cache_image(cache, &image)?;
            let mut symbols = projected.image.symbols().to_vec();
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
            output::print_cache_symbols(&image_view, &symbols, output_settings);
        }
        CacheCommand::Imports {
            cache,
            image,
            dylib,
            name,
            lazy,
            weak,
            resolved,
            sort,
        } => {
            let (projected, image_view) = load_projected_cache_image(cache, &image)?;
            let mut imports = projected.image.imports().to_vec();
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
            output::print_cache_imports(&image_view, &imports, output_settings);
        }
        CacheCommand::Dyld {
            cache,
            image,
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
            let (projected, image_view) = load_projected_cache_image(cache, &image)?;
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
            output::print_cache_dyld(
                &image_view,
                &projected.image,
                &view_options,
                output_settings,
            );
        }
        CacheCommand::Objc {
            cache,
            image,
            detail,
            owner,
            name_source,
            selector_source,
            category_source,
        } => {
            let (projected, image_view) = load_projected_cache_image(cache, &image)?;
            output::print_cache_objc(
                &image_view,
                &projected.image,
                &output::ObjcViewOptions {
                    detail: detail.into(),
                    owner_filter: owner,
                    name_source_filter: name_source.map(Into::into),
                    selector_source_filter: selector_source.map(Into::into),
                    category_source_filter: category_source.map(Into::into),
                },
                output_settings,
            );
        }
        CacheCommand::Disasm {
            cache,
            image,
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
            let session = inspect_shared_cache(cache).map_err(map_cache_error)?;
            let projected = session.project_image(&image).map_err(map_cache_error)?;
            let image_view = cache_image_view_from_projected(&projected);
            let execution = execute_disassembly(
                &projected.image,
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
            let analysis = if analysis {
                let mut analysis = analyze_disassembly_with_image(
                    &projected.image,
                    execution.target.clone(),
                    execution.start_address,
                    execution.end_address,
                    &execution.instructions,
                );
                enrich_cache_analysis(&mut analysis, &session)?;
                Some(analysis)
            } else {
                None
            };
            output::print_cache_disassembly(
                &image_view,
                analysis
                    .as_ref()
                    .map(|analysis| execution.view_with_analysis(analysis))
                    .unwrap_or_else(|| execution.view()),
                output::DisassemblyRenderOptions {
                    include_annotations: !no_annotations,
                    include_references: show_references,
                    include_values: show_values,
                },
                output_settings,
            );
        }
    }
    Ok(())
}

fn cache_info_view(cache: &SharedCache) -> output::CacheInfoView {
    output::CacheInfoView {
        cache_path: cache.path().display().to_string(),
        cache_uuid: cache.header().cache_uuid.clone(),
        architecture: cache.header().architecture.to_string(),
        member_count: cache.members().len(),
        image_count: cache.images().len(),
        has_local_symbols: cache.header().has_local_symbols,
        members: cache
            .members()
            .iter()
            .enumerate()
            .map(|(index, member)| output::CacheMemberView {
                name: member_name(cache, index),
                role: match member.role {
                    SharedCacheMemberRole::Root => "root",
                    SharedCacheMemberRole::Subcache => "subcache",
                    SharedCacheMemberRole::Symbols => "symbols",
                }
                .to_string(),
                path: member.path.display().to_string(),
            })
            .collect(),
    }
}

fn cache_image_view(cache: &SharedCache, image: &CacheImageRecord) -> output::CacheImageView {
    output::CacheImageView {
        id: image.id.to_string(),
        image_index: image.image_index as u64,
        install_name: image.install_name.clone(),
        basename: image.basename.clone(),
        image_base_vmaddr: image.image_base_vmaddr,
        member_name: member_name(cache, image.member_index),
    }
}

fn cache_image_view_from_projected(projected: &ProjectedBinaryImage) -> output::CacheImageView {
    output::CacheImageView {
        id: projected.provenance.image_id.to_string(),
        image_index: projected.provenance.image_id.image_index() as u64,
        install_name: projected.provenance.install_name.clone(),
        basename: projected.provenance.basename.clone(),
        image_base_vmaddr: projected.provenance.image_base_vmaddr,
        member_name: projected.provenance.member_name.clone(),
    }
}

fn load_projected_cache_image(
    cache: PathBuf,
    image: &str,
) -> Result<(ProjectedBinaryImage, output::CacheImageView), CliRunError> {
    let session = inspect_shared_cache(cache).map_err(map_cache_error)?;
    let projected = session.project_image(image).map_err(map_cache_error)?;
    let image_view = cache_image_view_from_projected(&projected);
    Ok((projected, image_view))
}

fn member_name(cache: &SharedCache, member_index: usize) -> String {
    cache
        .members()
        .get(member_index)
        .and_then(|member| member.path.file_name())
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| format!("member-{member_index}"))
}

fn cache_lookup_view(result: &CacheLookupResult) -> output::CacheLookupResultView {
    match result {
        CacheLookupResult::ExactSymbol {
            cache_vmaddr,
            mapping,
            image,
            symbol,
        } => output::CacheLookupResultView {
            kind: output::CacheLookupKind::ExactSymbol,
            cache_vmaddr: *cache_vmaddr,
            member_name: mapping.member_name.clone(),
            mapping_base_vmaddr: mapping.mapping_base_vmaddr,
            mapping_size: mapping.mapping_size,
            member_file_offset: mapping.member_file_offset,
            image_id: Some(symbol.image_id.to_string()),
            install_name: Some(symbol.image_install_name.clone()),
            image_base_vmaddr: Some(image.image_base_vmaddr),
            image_offset: Some(symbol.image_offset),
            symbol: Some(symbol.symbol_name.clone()),
            symbol_source: Some(symbol.symbol_source.to_string()),
            symbol_address: Some(symbol.symbol_vmaddr),
            offset_from_symbol: Some(0),
        },
        CacheLookupResult::NearestSymbol {
            cache_vmaddr,
            mapping,
            image,
            symbol,
            distance,
        } => output::CacheLookupResultView {
            kind: output::CacheLookupKind::NearestSymbol,
            cache_vmaddr: *cache_vmaddr,
            member_name: mapping.member_name.clone(),
            mapping_base_vmaddr: mapping.mapping_base_vmaddr,
            mapping_size: mapping.mapping_size,
            member_file_offset: mapping.member_file_offset,
            image_id: Some(symbol.image_id.to_string()),
            install_name: Some(symbol.image_install_name.clone()),
            image_base_vmaddr: Some(image.image_base_vmaddr),
            image_offset: Some(symbol.image_offset),
            symbol: Some(symbol.symbol_name.clone()),
            symbol_source: Some(symbol.symbol_source.to_string()),
            symbol_address: Some(symbol.symbol_vmaddr),
            offset_from_symbol: Some(*distance),
        },
        CacheLookupResult::MappingOnly {
            cache_vmaddr,
            mapping,
            image,
        } => output::CacheLookupResultView {
            kind: output::CacheLookupKind::MappingOnly,
            cache_vmaddr: *cache_vmaddr,
            member_name: mapping.member_name.clone(),
            mapping_base_vmaddr: mapping.mapping_base_vmaddr,
            mapping_size: mapping.mapping_size,
            member_file_offset: mapping.member_file_offset,
            image_id: image.as_ref().map(|image| image.image_id.to_string()),
            install_name: image.as_ref().map(|image| image.install_name.clone()),
            image_base_vmaddr: image.as_ref().map(|image| image.image_base_vmaddr),
            image_offset: image
                .as_ref()
                .and_then(|image| cache_vmaddr.checked_sub(image.image_base_vmaddr)),
            symbol: None,
            symbol_source: None,
            symbol_address: None,
            offset_from_symbol: None,
        },
    }
}

fn collection_metadata(total: usize, limit: Option<usize>) -> output::CacheCollectionMetadata {
    let returned = limit.unwrap_or(total).min(total);
    output::CacheCollectionMetadata {
        total,
        returned,
        truncated: returned < total,
    }
}

fn apply_limit<T>(mut values: Vec<T>, returned: usize) -> Vec<T> {
    values.truncate(returned);
    values
}

fn normalize_limit(limit: Option<usize>, flag: &str) -> Result<Option<usize>, CliRunError> {
    if matches!(limit, Some(0)) {
        return Err(CliRunError::invalid_args(format!(
            "{flag} must be greater than 0"
        )));
    }
    Ok(limit)
}

fn matches_cache_export_kind(kind: &str, filter: output::ExportKindFilter) -> bool {
    matches!(
        (kind, filter),
        ("regular", output::ExportKindFilter::Regular)
            | ("reexport", output::ExportKindFilter::Reexport)
            | ("resolver", output::ExportKindFilter::Resolver)
            | (
                "stub-and-resolver",
                output::ExportKindFilter::StubAndResolver
            )
            | ("weak-definition", output::ExportKindFilter::WeakDefinition)
            | ("absolute", output::ExportKindFilter::Absolute)
            | ("thread-local", output::ExportKindFilter::ThreadLocal)
            | ("unknown", output::ExportKindFilter::Unknown)
    )
}

fn cache_export_matches_flag(flags: &str, flag: DyldExportFlagArg) -> bool {
    let pattern = match flag {
        DyldExportFlagArg::WeakDefinition => "weak=true",
        DyldExportFlagArg::Reexport => "reexport=true",
        DyldExportFlagArg::StubAndResolver => "stub_and_resolver=true",
        DyldExportFlagArg::ThreadLocal => "thread_local=true",
        DyldExportFlagArg::Absolute => "absolute=true",
    };
    flags.contains(pattern)
}

fn cache_symbolication_view(entry: SymbolicationMatch) -> output::CacheSymbolicationMatchView {
    output::CacheSymbolicationMatchView {
        name: entry.symbol_name,
        image_id: entry.image_id.to_string(),
        install_name: entry.image_install_name,
        member_name: entry.member_name,
        cache_vmaddr: entry.cache_vmaddr,
        image_base_vmaddr: entry.image_base_vmaddr,
        image_offset: entry.image_offset,
        member_file_offset: entry.member_file_offset,
        source: entry.symbol_source.to_string(),
    }
}

fn cache_dependency_view(entry: CacheImageDependencyRecord) -> output::CacheImageDependencyView {
    output::CacheImageDependencyView {
        target_dylib_install_name: entry.target_dylib_install_name,
        target_image_id: entry
            .target_image
            .as_ref()
            .map(|image| image.image_id.to_string()),
        target_install_name: entry
            .target_image
            .as_ref()
            .map(|image| image.install_name.clone()),
        target_member_name: entry
            .target_image
            .as_ref()
            .map(|image| image.member_name.clone()),
        within_cache: entry.within_cache,
        reference_count: entry.reference_count,
    }
}

fn cache_dependent_view(entry: CacheDependentRecord) -> output::CacheDependentView {
    output::CacheDependentView {
        image_id: entry.dependent_image.image_id.to_string(),
        install_name: entry.dependent_image.install_name,
        member_name: entry.dependent_image.member_name,
        dependency_count: entry.dependency_count,
    }
}

fn cache_provider_view(entry: CacheSymbolProviderRecord) -> output::CacheSymbolProviderView {
    output::CacheSymbolProviderView {
        image_id: entry.provider_image.image_id.to_string(),
        install_name: entry.provider_image.install_name,
        member_name: entry.provider_image.member_name,
        symbol_name: entry.symbol_name,
        provider_kind: entry.provider_kind.to_string(),
        target_dylib: entry.target_dylib,
        target_symbol: entry.target_symbol,
        resolved_target_image_id: entry
            .resolved_target_image
            .as_ref()
            .map(|image| image.image_id.to_string()),
        resolved_target_install_name: entry
            .resolved_target_image
            .as_ref()
            .map(|image| image.install_name.clone()),
        resolved_target_member_name: entry
            .resolved_target_image
            .as_ref()
            .map(|image| image.member_name.clone()),
    }
}

fn enrich_cache_analysis(
    analysis: &mut DisassemblyAnalysis,
    session: &SharedCacheSession,
) -> Result<(), CliRunError> {
    let mut seen = BTreeSet::new();
    let mut cache_links = Vec::new();

    for import in &analysis.imports {
        let providers = match session.symbol_providers(&import.name) {
            Ok(providers) => providers,
            Err(damsel_macho::MachoError::SymbolNotFound(_)) => continue,
            Err(error) => return Err(map_cache_error(error)),
        };

        for provider in providers
            .into_iter()
            .filter(|provider| cache_provider_matches_import(provider, &import.dylib))
        {
            let key = (
                import.instruction_address,
                import.name.clone(),
                import.dylib.clone(),
                provider.provider_image.image_id.to_string(),
                provider.target_dylib.clone(),
                provider.target_symbol.clone(),
            );
            if !seen.insert(key) {
                continue;
            }

            cache_links.push(DisassemblyCacheLinkUse {
                instruction_address: import.instruction_address,
                symbol_name: import.name.clone(),
                dylib: import.dylib.clone(),
                provider_image_id: provider.provider_image.image_id.to_string(),
                provider_install_name: provider.provider_image.install_name,
                provider_member_name: provider.provider_image.member_name,
                provider_kind: provider.provider_kind.to_string(),
                target_dylib: provider.target_dylib,
                target_symbol: provider.target_symbol,
                resolved_target_image_id: provider
                    .resolved_target_image
                    .as_ref()
                    .map(|image| image.image_id.to_string()),
                resolved_target_install_name: provider
                    .resolved_target_image
                    .as_ref()
                    .map(|image| image.install_name.clone()),
                resolved_target_member_name: provider
                    .resolved_target_image
                    .as_ref()
                    .map(|image| image.member_name.clone()),
            });
        }
    }

    cache_links.sort_by(|left, right| {
        (
            left.instruction_address,
            left.symbol_name.as_str(),
            left.dylib.as_str(),
            left.provider_install_name.as_str(),
            left.provider_kind.as_str(),
        )
            .cmp(&(
                right.instruction_address,
                right.symbol_name.as_str(),
                right.dylib.as_str(),
                right.provider_install_name.as_str(),
                right.provider_kind.as_str(),
            ))
    });
    analysis.summary.cache_link_count = cache_links.len();
    analysis.overview.cache_links = summarize_cache_link_uses(&cache_links);
    analysis.cache_links = cache_links;
    Ok(())
}

fn summarize_cache_link_uses(
    entries: &[DisassemblyCacheLinkUse],
) -> Vec<DisassemblyCacheLinkSummary> {
    let mut by_link: BTreeMap<
        (
            String,
            String,
            String,
            String,
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        ),
        DisassemblyCacheLinkSummary,
    > = BTreeMap::new();

    for entry in entries {
        let key = (
            entry.symbol_name.clone(),
            entry.dylib.clone(),
            entry.provider_image_id.clone(),
            entry.provider_install_name.clone(),
            entry.provider_member_name.clone(),
            entry.provider_kind.clone(),
            entry.target_dylib.clone(),
            entry.target_symbol.clone(),
            entry.resolved_target_image_id.clone(),
            entry.resolved_target_install_name.clone(),
            entry.resolved_target_member_name.clone(),
        );
        by_link
            .entry(key)
            .and_modify(|summary| {
                summary.count += 1;
                summary.first_instruction_address = summary
                    .first_instruction_address
                    .min(entry.instruction_address);
            })
            .or_insert(DisassemblyCacheLinkSummary {
                symbol_name: entry.symbol_name.clone(),
                dylib: entry.dylib.clone(),
                provider_image_id: entry.provider_image_id.clone(),
                provider_install_name: entry.provider_install_name.clone(),
                provider_member_name: entry.provider_member_name.clone(),
                provider_kind: entry.provider_kind.clone(),
                target_dylib: entry.target_dylib.clone(),
                target_symbol: entry.target_symbol.clone(),
                resolved_target_image_id: entry.resolved_target_image_id.clone(),
                resolved_target_install_name: entry.resolved_target_install_name.clone(),
                resolved_target_member_name: entry.resolved_target_member_name.clone(),
                count: 1,
                first_instruction_address: entry.instruction_address,
            });
    }

    let mut rows = by_link.into_values().collect::<Vec<_>>();
    rows.sort_by(|left, right| {
        (
            left.first_instruction_address,
            left.symbol_name.as_str(),
            left.dylib.as_str(),
            left.provider_install_name.as_str(),
            left.provider_kind.as_str(),
        )
            .cmp(&(
                right.first_instruction_address,
                right.symbol_name.as_str(),
                right.dylib.as_str(),
                right.provider_install_name.as_str(),
                right.provider_kind.as_str(),
            ))
    });
    rows
}

fn cache_provider_matches_import(provider: &CacheSymbolProviderRecord, dylib: &str) -> bool {
    provider.provider_image.install_name == dylib
        || provider.target_dylib.as_deref() == Some(dylib)
        || provider
            .resolved_target_image
            .as_ref()
            .is_some_and(|image| image.install_name == dylib)
}

fn cache_importer_view(entry: CacheSymbolImporterRecord) -> output::CacheSymbolImporterView {
    output::CacheSymbolImporterView {
        image_id: entry.importer_image.image_id.to_string(),
        install_name: entry.importer_image.install_name,
        member_name: entry.importer_image.member_name,
        symbol_name: entry.symbol_name,
        dylib_name: entry.dylib_name,
        import_binding_kind: entry.import_binding_kind.map(|kind| format!("{kind:?}")),
        import_binding_source: entry
            .import_binding_source
            .map(|source| format!("{source:?}")),
        resolved_provider_image_id: entry
            .resolved_provider_image
            .as_ref()
            .map(|image| image.image_id.to_string()),
        resolved_provider_install_name: entry
            .resolved_provider_image
            .as_ref()
            .map(|image| image.install_name.clone()),
        resolved_provider_member_name: entry
            .resolved_provider_image
            .as_ref()
            .map(|image| image.member_name.clone()),
    }
}

fn cache_reexport_view(entry: CacheReexportRecord) -> output::CacheReexportView {
    output::CacheReexportView {
        export_name: entry.export_name,
        target_dylib: entry.target_dylib,
        target_symbol: entry.target_symbol,
        resolved_target_image_id: entry
            .resolved_target_image
            .as_ref()
            .map(|image| image.image_id.to_string()),
        resolved_target_install_name: entry
            .resolved_target_image
            .as_ref()
            .map(|image| image.install_name.clone()),
        resolved_target_member_name: entry
            .resolved_target_image
            .as_ref()
            .map(|image| image.member_name.clone()),
    }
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

fn load_image(path: PathBuf) -> Result<BinaryImage, CliRunError> {
    load(path).map_err(map_macho_error)
}

/// Path to a fresh `.didx` carrying symbol rows, or a typed error
/// explaining how to build one.
fn require_fresh_symbol_index(cache: &Path) -> Result<PathBuf, CliRunError> {
    let index = damsel_macho::index_path_for(cache);
    if damsel_macho::try_load_fresh(cache).is_some() && damsel_macho::symbols_present(&index) {
        return Ok(index);
    }
    Err(CliRunError::command(
        "symbols_not_indexed",
        format!(
            "no fresh symbol index at `{}`; run `damsel cache index {} --symbols`",
            index.display(),
            cache.display()
        ),
    ))
}

pub(crate) fn map_cache_error(error: damsel_macho::MachoError) -> CliRunError {
    match error {
        damsel_macho::MachoError::UnsupportedInputKind(kind) => CliRunError::command(
            "unsupported_input",
            format!("unsupported input kind: {kind}"),
        ),
        damsel_macho::MachoError::UnsupportedSharedCacheArchitecture(_) => {
            CliRunError::command("unsupported_architecture", error.to_string())
        }
        damsel_macho::MachoError::UnsupportedThinArchitecture { .. }
        | damsel_macho::MachoError::MissingArm64SliceInUniversal
        | damsel_macho::MachoError::UnsupportedArchitecture(_) => {
            CliRunError::command("unsupported_architecture", error.to_string())
        }
        damsel_macho::MachoError::IncompleteSharedCacheSet(_) => {
            CliRunError::command("cache_incomplete", error.to_string())
        }
        damsel_macho::MachoError::CacheImageNotFound(_) => {
            CliRunError::command("cache_image_not_found", error.to_string())
        }
        damsel_macho::MachoError::CacheImageAmbiguous(_) => {
            CliRunError::command("cache_image_ambiguous", error.to_string())
        }
        damsel_macho::MachoError::AddressNotMapped(address) => CliRunError::command(
            "address_not_mapped",
            format!("address {address:#x} is not mapped"),
        ),
        damsel_macho::MachoError::SymbolNotFound(symbol) => {
            CliRunError::command("symbol_not_found", format!("symbol not found: {symbol}"))
        }
        damsel_macho::MachoError::MalformedSharedCache(_) => {
            CliRunError::command("malformed_input", error.to_string())
        }
        damsel_macho::MachoError::MalformedFatBinary(_)
        | damsel_macho::MachoError::MalformedDyldPayload(_)
        | damsel_macho::MachoError::SliceOutOfBounds { .. }
        | damsel_macho::MachoError::LinkeditRangeOutOfBounds { .. } => {
            CliRunError::command("malformed_input", error.to_string())
        }
        other => CliRunError::command("load_error", other.to_string()),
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
    target: String,
    start_address: u64,
    bytes_len: usize,
    decoded_bytes: usize,
    end_address: u64,
    instruction_count: usize,
    stop_reason: String,
    window_end: Option<u64>,
    instructions: Vec<DecodedInstruction>,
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
        let symbol_entry = image
            .symbol_by_name(&symbol)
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
    let request_limit = disasm_plan.limit.unwrap_or_else(|| {
        disasm_plan
            .max_instructions
            .map(DisassemblyLimit::Instructions)
            .unwrap_or(DisassemblyLimit::Unlimited)
    });
    let request_range = disasm_plan
        .window_end
        .map(|end| disasm_plan.window_start..end);
    let result = disassemble_v2(
        image,
        &DisassemblyRequestV2 {
            target: disasm_plan.decode_target,
            range: request_range,
            limit: request_limit,
            options: DisassemblyOptions {
                include_annotations,
                include_value_flow,
            },
        },
    )
    .map_err(map_disasm_error)?;

    let instructions = filter_instructions(
        &result.instructions,
        disasm_plan.window_start,
        disasm_plan.window_end,
    );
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

pub(crate) fn map_macho_error(error: damsel_macho::MachoError) -> CliRunError {
    match error {
        damsel_macho::MachoError::UnsupportedInputKind(kind) => CliRunError::command(
            "unsupported_input",
            format!("unsupported input kind: {kind}"),
        ),
        damsel_macho::MachoError::UnsupportedThinArchitecture { .. }
        | damsel_macho::MachoError::MissingArm64SliceInUniversal
        | damsel_macho::MachoError::UnsupportedArchitecture(_) => {
            CliRunError::command("unsupported_architecture", error.to_string())
        }
        damsel_macho::MachoError::SymbolNotFound(symbol) => {
            CliRunError::command("symbol_not_found", format!("symbol not found: {symbol}"))
        }
        damsel_macho::MachoError::SectionNotFound(section) => {
            CliRunError::command("section_not_found", format!("section not found: {section}"))
        }
        damsel_macho::MachoError::AddressNotMapped(address) => CliRunError::command(
            "address_not_mapped",
            format!("address {address:#x} is not mapped"),
        ),
        damsel_macho::MachoError::Decode(inner) => {
            CliRunError::command("decode_error", format!("decode error: {inner}"))
        }
        damsel_macho::MachoError::MalformedFatBinary(_)
        | damsel_macho::MachoError::MalformedDyldPayload(_)
        | damsel_macho::MachoError::SliceOutOfBounds { .. }
        | damsel_macho::MachoError::LinkeditRangeOutOfBounds { .. } => {
            CliRunError::command("malformed_input", error.to_string())
        }
        other => CliRunError::command("load_error", other.to_string()),
    }
}

pub(crate) fn parse_address(value: &str) -> Result<u64, String> {
    let value = value.trim();
    if let Some(stripped) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        u64::from_str_radix(stripped, 16).map_err(|error| error.to_string())
    } else {
        value.parse::<u64>().map_err(|error| error.to_string())
    }
}

fn contains_case_insensitive(value: &str, needle: &str) -> bool {
    value
        .to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

fn sort_sections(sections: &mut [Section], sort: SectionSortArg) {
    match sort {
        SectionSortArg::Address => sections.sort_by_key(|section| section.address),
        SectionSortArg::Name => sections.sort_by_key(|section| section.full_name()),
        SectionSortArg::Size => sections.sort_by_key(|section| section.size),
    }
}

fn sort_symbols(symbols: &mut [Symbol], sort: SymbolSortArg) {
    match sort {
        SymbolSortArg::Address => symbols.sort_by_key(|symbol| symbol.address),
        SymbolSortArg::Name => symbols.sort_by_key(|symbol| symbol.name.clone()),
        SymbolSortArg::Size => symbols.sort_by_key(|symbol| symbol.size),
    }
}

fn sort_imports(imports: &mut [Import], sort: ImportSortArg) {
    match sort {
        ImportSortArg::Address => imports.sort_by_key(|import| import.address.unwrap_or_default()),
        ImportSortArg::Dylib => {
            imports.sort_by_key(|import| (import.dylib.clone(), import.name.clone()))
        }
        ImportSortArg::Name => imports.sort_by_key(|import| import.name.clone()),
    }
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

pub(crate) fn filter_instructions(
    instructions: &[DecodedInstruction],
    from: u64,
    to: Option<u64>,
) -> Vec<DecodedInstruction> {
    instructions
        .iter()
        .filter(|instruction| {
            instruction.address >= from && to.is_none_or(|end| instruction.address < end)
        })
        .cloned()
        .collect()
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
    fn parse_address_accepts_uppercase_hex_prefix() {
        assert_eq!(parse_address("0X1000004b0"), Ok(0x1000004b0));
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
