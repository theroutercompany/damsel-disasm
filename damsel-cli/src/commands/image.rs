use super::common::{
    CliRunError, ImportSortArg, SectionSortArg, SymbolSortArg, contains_case_insensitive,
    load_image, load_image_quiet, sort_imports, sort_sections, sort_symbols,
};
use super::demangle;
use super::name_filter::{CaseMode, NameMatcher, pattern_error};
use crate::output;
use clap::{Args, ValueEnum};
use damsel_core::{
    ExportFlagName, ImportBindingKind, ObjcNameSource, ObjcSelectorSource, Relocation, StubKind,
};
use std::path::PathBuf;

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

#[derive(Debug, Args)]
#[group(id = "Info")]
#[command(about = "Show the header of a Mach-O file: format, architecture, entry point")]
pub(crate) struct InfoArgs {
    path: PathBuf,
}

pub(crate) fn handle_info(
    args: InfoArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let InfoArgs { path } = args;
    let image = load_image_quiet(path)?;
    output::print_info(&image, output_settings);
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Sections")]
#[command(about = "List the sections of a Mach-O file")]
pub(crate) struct SectionsArgs {
    path: PathBuf,
    #[arg(long = "exec")]
    executable_only: bool,
    #[arg(long)]
    segment: Option<String>,
    #[arg(long)]
    name: Option<String>,
    #[arg(long, value_enum)]
    sort: Option<SectionSortArg>,
}

pub(crate) fn handle_sections(
    args: SectionsArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let SectionsArgs {
        path,
        executable_only,
        segment,
        name,
        sort,
    } = args;
    let image = load_image(path)?;
    let mut sections = image.sections().to_vec();
    if executable_only {
        sections.retain(|section| section.executable);
    }
    if let Some(segment) = segment {
        sections.retain(|section| contains_case_insensitive(&section.segment_name, &segment));
    }
    if let Some(name) = name {
        sections.retain(|section| contains_case_insensitive(&section.name, &name));
    }
    if let Some(sort) = sort {
        sort_sections(&mut sections, sort);
    }
    output::print_sections(&sections, output_settings);
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Symbols")]
#[command(about = "List the symbol table of a Mach-O file")]
pub(crate) struct SymbolsArgs {
    path: PathBuf,
    #[arg(long)]
    defined: bool,
    #[arg(long)]
    global: bool,
    #[arg(long)]
    section: Option<String>,
    #[arg(
        long,
        help = "Keep symbols whose name contains this text (ignores ASCII case by default)"
    )]
    name: Option<String>,
    #[arg(long, value_enum)]
    sort: Option<SymbolSortArg>,
    #[arg(
        long,
        help = "Treat --name as a regular expression (unanchored; ignores case unless -S is given)"
    )]
    regex: bool,
    #[arg(
        short = 'i',
        long,
        conflicts_with = "smart_case",
        help = "Ignore case in --name with Unicode case folding (the default folds only ASCII)"
    )]
    ignore_case: bool,
    #[arg(
        short = 'S',
        long,
        help = "Ignore case in --name unless it has an upper-case letter; then match case exactly (stricter than the default)"
    )]
    smart_case: bool,
    #[arg(
        long,
        help = "Leave display_name out of JSON. Text and --name always use raw names; JSON demangles Swift and C++ names in process"
    )]
    raw_names: bool,
}

pub(crate) fn handle_symbols(
    args: SymbolsArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let SymbolsArgs {
        path,
        defined,
        global,
        section,
        name,
        sort,
        regex,
        ignore_case,
        smart_case,
        raw_names,
    } = args;
    // `--name` has always ignored ASCII case here; that stays the default.
    let name = name
        .map(|pattern| {
            NameMatcher::new(
                &pattern,
                regex,
                CaseMode::from_flags(ignore_case, smart_case, CaseMode::AsciiInsensitive),
            )
        })
        .transpose()
        .map_err(pattern_error(output_settings.format))?;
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
    if let Some(matcher) = name {
        symbols.retain(|symbol| matcher.is_match(&symbol.name));
    }
    if let Some(sort) = sort {
        sort_symbols(&mut symbols, sort);
    }
    // Readable names go to JSON only; text output keeps the raw names.
    let display_names =
        (!raw_names && output_settings.format == output::OutputFormat::Json).then(|| {
            let names: Vec<Option<&str>> = symbols
                .iter()
                .map(|symbol| Some(symbol.name.as_str()))
                .collect();
            demangle::display_names(&names)
        });
    output::print_symbols_with_display_names(&symbols, display_names.as_deref(), output_settings);
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Imports")]
#[command(about = "List the imported symbols of a Mach-O file and their libraries")]
pub(crate) struct ImportsArgs {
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
}

pub(crate) fn handle_imports(
    args: ImportsArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let ImportsArgs {
        path,
        dylib,
        name,
        lazy,
        weak,
        resolved,
        sort,
    } = args;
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
    output::print_imports(&imports, output_settings);
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Relocs")]
#[command(about = "List the relocations of a Mach-O file")]
pub(crate) struct RelocsArgs {
    path: PathBuf,
    #[arg(long)]
    section: Option<String>,
    #[arg(long, value_enum)]
    sort: Option<RelocationSortArg>,
}

pub(crate) fn handle_relocs(
    args: RelocsArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let RelocsArgs {
        path,
        section,
        sort,
    } = args;
    let image = load_image(path)?;
    let mut relocations = image.relocations().to_vec();
    if let Some(section) = section {
        relocations.retain(|relocation| contains_case_insensitive(&relocation.section, &section));
    }
    if let Some(sort) = sort {
        sort_relocations(&mut relocations, sort);
    }
    output::print_relocations(&relocations, output_settings);
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Dyld")]
#[command(about = "Show the dyld load data of a Mach-O file: libraries, run paths, exports, binds, stubs")]
pub(crate) struct DyldArgs {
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
}

pub(crate) fn handle_dyld(
    args: DyldArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let DyldArgs {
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
    } = args;
    let image = load_image(path)?;
    let show_any = dylibs || rpaths || exports || function_starts || bindings || stubs || helpers;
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
    output::print_dyld(&image, &view_options, output_settings);
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Slices")]
#[command(about = "List the architecture slices of a Mach-O or universal file")]
pub(crate) struct SlicesArgs {
    path: PathBuf,
}

pub(crate) fn handle_slices(
    args: SlicesArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let SlicesArgs { path } = args;
    let image = load_image(path)?;
    output::print_slices(&image, output_settings);
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Objc")]
#[command(about = "List the Objective-C classes, protocols, categories and methods of a Mach-O file")]
pub(crate) struct ObjcArgs {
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
}

pub(crate) fn handle_objc(
    args: ObjcArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let ObjcArgs {
        path,
        detail,
        owner,
        name_source,
        selector_source,
        category_source,
    } = args;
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
        output_settings,
    );
    Ok(())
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
