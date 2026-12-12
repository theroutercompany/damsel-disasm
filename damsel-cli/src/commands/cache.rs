use super::common::{
    CliRunError, contains_case_insensitive, map_cache_error, project_json, sort_imports,
    sort_sections, sort_symbols,
};
use super::common::{ImportSortArg, SectionSortArg, SymbolSortArg, parse_address};
use super::disasm::ObjcMethodKindArg;
use super::disasm::{DisasmFlagArgs, execute_disassembly};
use super::image::{
    DyldBindingKindArg, DyldExportFlagArg, DyldExportKindArg, DyldSortArg, DyldSourceArg,
    DyldStubKindArg, ObjcCategorySourceArg, ObjcDetailArg, ObjcNameSourceArg,
    ObjcSelectorSourceArg,
};
use crate::output;
use clap::{ArgGroup, Args, Subcommand, ValueEnum};
use damsel_core::{
    CacheDependentRecord, CacheImageDependencyRecord, CacheImageRecord, CacheLookupResult,
    CacheReexportRecord, CacheSymbolImporterRecord, CacheSymbolProviderRecord, DisassemblyAnalysis,
    DisassemblyCacheLinkSummary, DisassemblyCacheLinkUse, ProjectedBinaryImage, SharedCache,
    SharedCacheMemberRole, SymbolicationMatch,
};
use damsel_macho::{SharedCacheSession, analyze_disassembly_with_image, inspect_shared_cache};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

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

#[derive(Debug, Args)]
#[group(id = "Cache")]
#[command(about = "Inspect a dyld shared cache and the images inside it (read only)")]
pub(crate) struct CacheArgs {
    #[command(subcommand)]
    pub(crate) command: CacheCommand,
}

#[derive(Debug, Subcommand)]
pub(crate) enum CacheCommand {
    /// Build the cache's lookup index (a `.didx` file).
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
    /// Show the cache header: UUID, architecture, member files, image count.
    Info {
        cache: PathBuf,
    },
    /// List the images in the cache.
    Images {
        cache: PathBuf,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long, value_enum, default_value_t = CacheImageSortArg::Name)]
        sort: CacheImageSortArg,
    },
    /// Show one image of the cache: install name, base address, member file.
    Image {
        cache: PathBuf,
        image: String,
    },
    /// List the exports of one image.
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
    /// Name the mapping, image and symbol at a cache address.
    LookupAddress {
        cache: PathBuf,
        #[arg(value_parser = parse_address)]
        vmaddr: u64,
    },
    /// Find the addresses of a symbol in the cache's images.
    ResolveSymbol {
        cache: PathBuf,
        symbol: String,
        #[arg(long)]
        image: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
    /// List the libraries one image links against.
    ImageDeps {
        cache: PathBuf,
        image: String,
        #[arg(long, value_enum, default_value_t = CacheDependencyKindArg::All)]
        kind: CacheDependencyKindArg,
        #[arg(long)]
        limit: Option<usize>,
    },
    /// List the images that link against one image.
    Dependents {
        cache: PathBuf,
        image: String,
        #[arg(long)]
        limit: Option<usize>,
    },
    /// List the images that export a symbol.
    SymbolProviders {
        cache: PathBuf,
        symbol: String,
        #[arg(long)]
        image: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
    /// List the images that import a symbol.
    SymbolImporters {
        cache: PathBuf,
        symbol: String,
        #[arg(long)]
        image: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
    /// List the symbols one image re-exports.
    Reexports {
        cache: PathBuf,
        image: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
    /// List the sections of one image.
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
    /// List the symbols of one image.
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
    /// List the imports of one image.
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
    /// Show the dyld load data of one image.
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
    /// List the Objective-C metadata of one image.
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
    /// Disassemble part of one image.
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

pub(crate) fn handle_cache_command(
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
