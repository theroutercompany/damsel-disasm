//! The four project listings: `search`, `strings`, `xrefs`, `functions`.
//! The handlers parse the arguments, open the project, ask
//! [`super::listing_source`] for the rows and print them. The rows come
//! from the navigation index or, as a fallback, from the facts; both give
//! the same output.

use super::common::{
    AnalysisProjectMetaShim, CliRunError, ProjectImageSource, analyzer_version, load_project_image,
    map_store_error, parse_address, project_image_source, project_json, resolve_project_dir,
};
use super::demangle::display_names;
use super::listing_source::{
    self, IndexMode, NameFilter, SEARCH_KINDS, SearchQuery, StringQuery, XrefQuery, literal_pattern,
};
use super::name_filter::{CaseMode, NameMatcher, split_kind_list};
use crate::output;
use clap::Args;
use std::path::{Path, PathBuf};

/// Opens the store of the project `project` names.
fn open_project(project: &Path) -> Result<(PathBuf, damsel_project::StoreHandle), CliRunError> {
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

/// Whether the project's target binary is there to read string values
/// from, without loading it: the target resolves and, for a file, starts
/// with the magic of a 64-bit or universal Mach-O; for a shared-cache
/// image, the cache path exists. A full load can still fail on a file
/// that passes; a target that does not pass cannot be loaded.
fn target_looks_loadable(project_dir: &Path) -> bool {
    const MAGICS: [[u8; 4]; 4] = [
        [0xcf, 0xfa, 0xed, 0xfe], // 64-bit, little-endian
        [0xfe, 0xed, 0xfa, 0xcf], // 64-bit, big-endian
        [0xca, 0xfe, 0xba, 0xbe], // universal
        [0xca, 0xfe, 0xba, 0xbf], // universal, 64-bit offsets
    ];
    match project_image_source(project_dir) {
        Ok(Some(ProjectImageSource::File(path))) => {
            use std::io::Read;
            let mut magic = [0u8; 4];
            std::fs::File::open(path)
                .and_then(|mut file| file.read_exact(&mut magic))
                .is_ok_and(|()| MAGICS.contains(&magic))
        }
        Ok(Some(ProjectImageSource::SharedCache { cache, .. })) => cache.exists(),
        Ok(None) | Err(_) => false,
    }
}

#[derive(Debug, Args)]
#[group(id = "Search")]
#[command(about = "Search functions, symbols, imports, sections, and strings")]
pub(crate) struct SearchArgs {
    pub(crate) project: PathBuf,
    pub(crate) query: String,
    #[arg(
        long,
        help = "Restrict to kinds, comma-separated (function, symbol, import, section, string, comment, tag)"
    )]
    pub(crate) kind: Option<String>,
    #[arg(long, help = "Maximum rows to print")]
    pub(crate) limit: Option<usize>,
    #[arg(long, help = "Treat the query as a regular expression (unanchored)")]
    pub(crate) regex: bool,
    #[arg(
        short = 'i',
        long,
        conflicts_with = "smart_case",
        help = "Match the query without regard to case"
    )]
    pub(crate) ignore_case: bool,
    #[arg(
        short = 'S',
        long,
        help = "Match without regard to case unless the query has an upper-case letter (escapes such as \\S do not count)"
    )]
    pub(crate) smart_case: bool,
    #[arg(long, help = RAW_NAMES_HELP)]
    pub(crate) raw_names: bool,
}

/// Help text shared by the name filters of the listing commands.
pub(crate) const REGEX_HELP: &str = "Treat the name filter as a regular expression (unanchored)";
pub(crate) const IGNORE_CASE_HELP: &str = "Match the name filter without regard to case";
pub(crate) const SMART_CASE_HELP: &str = "Match without regard to case unless the filter has an upper-case letter (escapes such as \\S do not count)";
/// `--raw-names` on `functions` and `search`. C++ names are demangled by
/// llvm-cxxfilt or c++filt from PATH within DAMSEL_DEMANGLE_TIMEOUT_MS.
pub(crate) const RAW_NAMES_HELP: &str = "Show and match raw names only (C++ names use llvm-cxxfilt or c++filt; time limit DAMSEL_DEMANGLE_TIMEOUT_MS, default 10000)";

pub(crate) fn handle_search(
    args: SearchArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let SearchArgs {
        project,
        query,
        kind: kind_filter,
        limit,
        regex,
        ignore_case,
        smart_case,
        raw_names,
    } = args;
    let mode = IndexMode::from_env()?;
    let query = query.as_str();
    let case = CaseMode::from_flags(ignore_case, smart_case, CaseMode::Sensitive);
    let matcher = NameMatcher::ranking(query, regex, case)?;
    let kinds: Option<Vec<String>> = kind_filter.as_deref().map(split_kind_list);
    if let Some(kinds) = &kinds {
        let mut unknown: Vec<&str> = Vec::new();
        for kind in kinds.iter().map(String::as_str) {
            if !SEARCH_KINDS.contains(&kind) && !unknown.contains(&kind) {
                unknown.push(kind);
            }
        }
        if !unknown.is_empty() {
            eprintln!(
                "warning: unknown search kind {}; known kinds: {}",
                unknown
                    .iter()
                    .map(|kind| format!("`{kind}`"))
                    .collect::<Vec<_>>()
                    .join(", "),
                SEARCH_KINDS.join(", ")
            );
        }
    }
    let search = SearchQuery {
        filter: NameFilter {
            matcher: &matcher,
            literal: literal_pattern(query, regex, case),
        },
        kinds: kinds.as_deref(),
        raw_names,
        limit,
    };

    let (project_dir, store) = open_project(&project)?;
    // Strings are searched by value, which needs the target binary. A
    // search that does not ask for strings does not load it, and reports
    // from a look at the file whether strings could be searched. A target
    // that fails that look cannot be loaded, so it is not read either.
    let looks_loadable = target_looks_loadable(&project_dir);
    let image = if search.wants("string") && looks_loadable {
        load_project_image(&project_dir).ok()
    } else {
        None
    };
    let strings_searchable = if search.wants("string") {
        image.is_some()
    } else {
        looks_loadable
    };
    let found = listing_source::search(&store, mode, &search, image.as_ref())?;
    let truncated = found.truncated(limit);
    let (rows, total) = (found.rows, found.total);

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "search",
            "query": query,
            "count": total,
            "truncated": truncated,
            "strings_searchable": strings_searchable,
            "results": rows.iter().map(|r| {
                let mut row = serde_json::json!({
                    "kind": r.kind,
                    "name": r.name,
                    "id": r.object,
                    "address": r.address.map(|a| format!("{a:#x}")),
                });
                if let Some(display) = &r.display_name {
                    row["display_name"] = serde_json::json!(display);
                }
                row
            }).collect::<Vec<_>>(),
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

#[derive(Debug, Args)]
#[group(id = "Strings")]
#[command(about = "List strings harvested from an analyzed project")]
pub(crate) struct StringsArgs {
    pub(crate) project: PathBuf,
    #[arg(
        long,
        help = "Filter by value substring (requires the target binary on disk)"
    )]
    pub(crate) name: Option<String>,
    #[arg(long, help = "Filter by class (url, path, format, selector_like)")]
    pub(crate) class: Option<String>,
    #[arg(long, help = "Minimum value length in characters")]
    pub(crate) min_len: Option<usize>,
    #[arg(long, help = "Maximum rows to print")]
    pub(crate) limit: Option<usize>,
    #[arg(long, help = REGEX_HELP)]
    pub(crate) regex: bool,
    #[arg(short = 'i', long, conflicts_with = "smart_case", help = IGNORE_CASE_HELP)]
    pub(crate) ignore_case: bool,
    #[arg(short = 'S', long, help = SMART_CASE_HELP)]
    pub(crate) smart_case: bool,
}

pub(crate) fn handle_strings(
    args: StringsArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let StringsArgs {
        project,
        name: name_filter,
        class: class_filter,
        min_len,
        limit,
        regex,
        ignore_case,
        smart_case,
    } = args;
    let mode = IndexMode::from_env()?;
    let name_filter = name_filter
        .map(|pattern| {
            NameMatcher::new(
                &pattern,
                regex,
                CaseMode::from_flags(ignore_case, smart_case, CaseMode::Sensitive),
            )
        })
        .transpose()?;

    let (project_dir, store) = open_project(&project)?;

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
    let value_of = |address: u64, len: usize| {
        image
            .as_ref()
            .and_then(|img| img.read_c_string_at_address(address, len.saturating_add(1)))
            .or_else(|| {
                elf_image
                    .as_ref()
                    .and_then(|img| damsel_elf::read_elf_c_string(img, address, len + 1))
            })
    };

    let found = listing_source::strings(
        &store,
        mode,
        &StringQuery {
            class: class_filter.as_deref(),
            min_len,
            name: name_filter.as_ref(),
            limit,
        },
        &value_of,
    )?;
    let truncated = found.truncated(limit);
    let (display, total) = (found.rows, found.total);

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "strings",
            "count": total,
            "truncated": truncated,
            "values_available": image.is_some(),
            "strings": display.iter().map(|row| {
                serde_json::json!({
                    "address": format!("{:#x}", row.address),
                    "encoding": row.encoding,
                    "bytes": row.len,
                    "class": row.class,
                    "value": row.value,
                })
            }).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
    } else {
        println!("strings: {total}");
        for row in &display {
            let (address, encoding) = (row.address, row.encoding.as_str());
            let class_text = row.class.as_deref().unwrap_or("");
            let value_text = row.value.as_deref().unwrap_or("");
            println!("  {address:#010x}  {encoding:<8} {class_text:<12} {value_text}");
        }
    }
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Xrefs")]
#[command(about = "Query stored cross-references by direction")]
pub(crate) struct XrefsArgs {
    pub(crate) project: PathBuf,
    #[arg(long, value_parser = parse_address, help = "Target address (0x…); references TO it")]
    pub(crate) to: Option<u64>,
    #[arg(long, value_parser = parse_address, help = "Source address (0x…); references FROM it")]
    pub(crate) from: Option<u64>,
    #[arg(
        long,
        help = "Keep xref kinds, comma-separated (call, branch, data, import, …)"
    )]
    pub(crate) kind: Option<String>,
    #[arg(long, help = "Drop xref kinds, comma-separated")]
    pub(crate) exclude_kind: Option<String>,
    #[arg(long, help = "Maximum rows to print")]
    pub(crate) limit: Option<usize>,
}

pub(crate) fn handle_xrefs(
    args: XrefsArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let XrefsArgs {
        project,
        to,
        from,
        kind,
        exclude_kind,
        limit,
    } = args;
    let mode = IndexMode::from_env()?;
    let keep_kinds: Option<Vec<String>> = kind.as_deref().map(split_kind_list);
    let drop_kinds: Vec<String> = exclude_kind
        .as_deref()
        .map(split_kind_list)
        .unwrap_or_default();

    if to.is_none() && from.is_none() {
        return Err(CliRunError::invalid_args(
            "xrefs requires --to <addr> or --from <addr>",
        ));
    }
    let json = output_settings.format == output::OutputFormat::Json;
    let (_, store) = open_project(&project)?;
    let found = listing_source::xrefs(
        &store,
        mode,
        &XrefQuery {
            to,
            from,
            keep: keep_kinds.as_deref(),
            drop: &drop_kinds,
            limit,
            // Only the JSON rows name the function of the call site.
            with_function: json,
        },
    )?;
    let truncated = found.truncated(limit);
    let (rows, total) = (found.rows, found.total);

    if json {
        let value = serde_json::json!({
            "command": "xrefs",
            "count": total,
            "truncated": truncated,
            "xrefs": rows.iter().map(|row| {
                serde_json::json!({
                    "from": format!("{:#x}", row.from),
                    "from_function": row.from_function,
                    "kind": row.kind,
                    "to": row.target,
                })
            }).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
    } else {
        println!("xrefs: {total}");
        for row in &rows {
            let (from, kind, target) = (row.from, row.kind.as_str(), row.target.as_str());
            println!("  {from:#010x}  {kind:<12} -> {target}");
        }
    }
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Functions")]
#[command(about = "List functions discovered in an analyzed project")]
pub(crate) struct FunctionsArgs {
    pub(crate) project: PathBuf,
    #[arg(long, help = "Filter by name substring")]
    pub(crate) name: Option<String>,
    #[arg(long, help = "Maximum rows to print")]
    pub(crate) limit: Option<usize>,
    #[arg(long, help = REGEX_HELP)]
    pub(crate) regex: bool,
    #[arg(short = 'i', long, conflicts_with = "smart_case", help = IGNORE_CASE_HELP)]
    pub(crate) ignore_case: bool,
    #[arg(short = 'S', long, help = SMART_CASE_HELP)]
    pub(crate) smart_case: bool,
    #[arg(long, help = RAW_NAMES_HELP)]
    pub(crate) raw_names: bool,
}

pub(crate) fn handle_functions(
    args: FunctionsArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let FunctionsArgs {
        project,
        name: name_filter,
        limit,
        regex,
        ignore_case,
        smart_case,
        raw_names,
    } = args;
    let mode = IndexMode::from_env()?;
    let case = CaseMode::from_flags(ignore_case, smart_case, CaseMode::Sensitive);
    let matcher = name_filter
        .as_deref()
        .map(|pattern| NameMatcher::new(pattern, regex, case))
        .transpose()?;
    let filter = matcher.as_ref().map(|matcher| NameFilter {
        matcher,
        literal: name_filter
            .as_deref()
            .and_then(|pattern| literal_pattern(pattern, regex, case)),
    });

    let (_, store) = open_project(&project)?;
    let found = listing_source::functions(&store, mode, filter, limit)?;
    let truncated = found.truncated(limit);
    let (rows, total) = (found.rows, found.total);

    // Readable names (Swift, C++) for the listed rows only.
    let displays: Option<Vec<Option<String>>> = (!raw_names).then(|| {
        let names: Vec<Option<&str>> = rows.iter().map(|f| f.name.as_deref()).collect();
        display_names(&names)
    });

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "functions",
            "count": total,
            "truncated": truncated,
            "functions": rows.iter().enumerate().map(|(index, f)| {
                let mut row = serde_json::json!({
                    "address": format!("{:#x}", f.address),
                    "name": f.name,
                    "seeds": f.seeds,
                    "bound": f.bound,
                });
                if let Some(displays) = &displays {
                    row["display_name"] = serde_json::json!(displays[index]);
                }
                row
            }).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
    } else {
        println!("functions: {total}");
        for (index, f) in rows.iter().enumerate() {
            // Swift and C++ names show the readable form unless --raw-names.
            let display_name = displays
                .as_ref()
                .and_then(|displays| displays[index].as_deref())
                .or(f.name.as_deref())
                .unwrap_or("");
            let bound = f.bound.as_deref().unwrap_or("-");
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
