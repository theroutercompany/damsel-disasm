use super::common::{
    AnalysisProjectMetaShim, CliRunError, IndexGuard, StringValues, analyzer_version,
    map_store_error, parse_address, project_image_source, project_json, resolve_project_dir,
    string_byte_len,
};
use super::demangle::{display_from_index, display_name, display_names, report_listing_renders};
use super::listing_source::{
    FunctionQuery, IndexMode, ListingSource, Readable, SearchKinds, SearchQuery, StringQuery,
    StringRow, XrefQuery, target_looks_loadable,
};
use super::name_filter::{CaseMode, NameMatcher, pattern_error, split_kind_list};
use crate::output;
use clap::Args;
use std::path::PathBuf;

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
/// `--raw-names` on `functions` and `search`.
pub(crate) const RAW_NAMES_HELP: &str = "Show and match raw names only, with no display_name in JSON. By default Swift and C++ names are demangled in process; a name over 4096 bytes stays raw";

/// Kinds `search --kind` knows.
const SEARCH_KINDS: [&str; 7] = [
    "function", "symbol", "import", "section", "string", "comment", "tag",
];

pub(crate) fn handle_search(
    args: SearchArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, open_store};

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
    let query = query.as_str();
    let matcher = NameMatcher::ranking(
        query,
        regex,
        CaseMode::from_flags(ignore_case, smart_case, CaseMode::Sensitive),
    )
    .map_err(pattern_error(output_settings.format))?;
    let mode = IndexMode::from_env()?;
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
    let wants = |kind: &str| {
        kinds
            .as_ref()
            .is_none_or(|kinds| kinds.iter().any(|want| want == kind))
    };
    // Annotation kinds are searched only when `--kind` names them.
    let wants_annotation = |kind: &str| {
        kinds
            .as_ref()
            .is_some_and(|kinds| kinds.iter().any(|want| want == kind))
    };

    let project_dir = resolve_project_dir(&project)?;
    // See `IndexGuard`: declared before the store and the index source.
    let mut guard = IndexGuard::new(&project_dir, &project);
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    guard.arm();
    let source = ListingSource::open(&store, mode)?;
    guard.check()?;

    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    struct Row {
        rank: u8, // 0 exact, 1 prefix, 2 substring
        kind_priority: u8,
        name: String,
        kind: &'static str,
        object: String,
        address: Option<u64>,
        /// The readable name; `None` with `--raw-names`.
        display_name: Option<String>,
    }
    let mut rows: Vec<Row> = Vec::new();
    let mut push = |kind_priority: u8,
                    kind: &'static str,
                    name: &str,
                    object: String,
                    address: Option<u64>,
                    readable: Readable| {
        if !wants(kind) {
            return;
        }
        let row = Row {
            rank: u8::MAX,
            kind_priority,
            name: name.to_string(),
            kind,
            object,
            address,
            display_name: None,
        };
        if !raw_names && matches!(kind, "function" | "symbol" | "import") {
            // The readable form of one row at a time: it is dropped as soon
            // as the row is ranked, and kept only when the row matches. The
            // index's stored form is taken as it is, never made again.
            let display = match readable {
                Readable::Stored(stored) => display_from_index(&row.name, stored),
                Readable::Unknown => display_name(&row.name),
            };
            let display_rank = if display == row.name {
                None
            } else {
                matcher.rank(&display)
            };
            let Some(rank) = [matcher.rank(&row.name), display_rank]
                .into_iter()
                .flatten()
                .min()
            else {
                return;
            };
            rows.push(Row {
                rank,
                display_name: Some(display),
                ..row
            });
            return;
        }
        let Some(rank) = matcher.rank(name) else {
            return;
        };
        rows.push(Row {
            rank,
            display_name: (!raw_names).then(|| row.name.clone()),
            ..row
        });
    };

    // Strings are searched by value in the target image. Without `string`
    // among the kinds the image is not loaded, and a look at the target's
    // header says whether it could be.
    let search_kinds = SearchKinds {
        function: wants("function"),
        symbol: wants("symbol"),
        import: wants("import"),
        section: wants("section"),
        string: wants("string"),
        comment: wants_annotation("comment"),
        tag: wants_annotation("tag"),
    };
    let values = search_kinds.string.then(|| {
        // ELF values are not searched, and a target that cannot be resolved
        // has none.
        StringValues::new(project_image_source(&project_dir).ok().flatten(), false)
    });
    let candidates = source.search(&SearchQuery {
        literal: (!regex && !ignore_case && !smart_case && !query.is_empty()).then_some(query),
        raw_names,
        kinds: search_kinds,
        strings: values.as_ref(),
    })?;
    // The target is open only if a string row was considered; the header
    // says whether it could have been.
    let strings_searchable = values
        .as_ref()
        .and_then(StringValues::image_opened)
        .unwrap_or_else(|| target_looks_loadable(&project_dir));
    for candidate in candidates {
        push(
            candidate.kind_priority,
            candidate.kind,
            &candidate.name,
            candidate.object,
            candidate.address,
            candidate.readable,
        );
    }
    report_listing_renders();

    rows.sort();
    // Rows of the built-in kinds with the same object always share kind and
    // name, so the extra keys only keep distinct comments and tags apart.
    rows.dedup_by(|a, b| {
        a.object == b.object && a.rank == b.rank && a.kind == b.kind && a.name == b.name
    });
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
            if r.kind == "string" {
                println!(
                    "  {address}  {:<8} {}",
                    r.kind,
                    damsel_core::escape_string_line(&r.name)
                );
            } else {
                println!("  {address}  {:<8} {}", r.kind, r.name);
            }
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
    use damsel_project::{Create, open_store};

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
    let name_filter = name_filter
        .map(|pattern| {
            NameMatcher::new(
                &pattern,
                regex,
                CaseMode::from_flags(ignore_case, smart_case, CaseMode::Sensitive),
            )
        })
        .transpose()
        .map_err(pattern_error(output_settings.format))?;
    let mode = IndexMode::from_env()?;

    let project_dir = resolve_project_dir(&project)?;
    // See `IndexGuard`: declared before the store and the index source.
    let mut guard = IndexGuard::new(&project_dir, &project);
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    guard.arm();
    let listing = ListingSource::open(&store, mode)?;
    guard.check()?;
    // With a filter on the values every row of the class is read; without,
    // only the page.
    let value_filters = name_filter.is_some() || min_len.is_some();
    let page = listing.strings(&StringQuery {
        class: class_filter.as_deref(),
        limit,
        all: value_filters,
    })?;

    // Value display requires the target (bytes stay out of the project by
    // privacy design). It is resolved best-effort and opened by the first
    // value printed or filtered on: an ELF object through its string reader,
    // a Mach-O file through its own, and cache projections through the
    // project image loader. The two readers read only the bytes of the rows
    // they print.
    let values = StringValues::new(project_image_source(&project_dir)?, true);

    let mut display: Vec<(StringRow, Option<String>)> = page
        .rows
        .into_iter()
        .filter_map(|row| {
            let (address, len) = (row.address, row.len);
            let value = values.text(address, &row.encoding, len);
            if let Some(min) = min_len {
                let chars = value.as_deref().map(|v| v.chars().count()).unwrap_or(len);
                if chars < min {
                    return None;
                }
            }
            if let Some(matcher) = &name_filter {
                let Some(v) = &value else { return None };
                if !matcher.is_match(v) {
                    return None;
                }
            }
            Some((row, value))
        })
        .collect();
    let total = if value_filters {
        display.len()
    } else {
        page.total
    };
    let truncated = limit.is_some_and(|l| total > l);
    if let Some(limit) = limit {
        display.truncate(limit);
    }

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "strings",
            "count": total,
            "truncated": truncated,
            "values_available": values.image_available(),
            "strings": display.iter().map(|(row, value)| {
                serde_json::json!({
                    "address": format!("{:#x}", row.address),
                    "encoding": row.encoding,
                    // `bytes` is the recorded length: bytes for utf8, 16-bit
                    // units for utf16le. `byte_len` is always bytes.
                    "bytes": row.len,
                    "byte_len": string_byte_len(&row.encoding, row.len as u64),
                    "class": row.class,
                    "value": value,
                })
            }).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
    } else {
        println!("strings: {total}");
        for (row, value) in &display {
            let (address, encoding) = (row.address, &row.encoding);
            let class_text = row.class.as_deref().unwrap_or("");
            let value_text = value
                .as_deref()
                .map(damsel_core::escape_string_line)
                .unwrap_or_default();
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
    use damsel_project::{Create, open_store};

    let XrefsArgs {
        project,
        to,
        from,
        kind,
        exclude_kind,
        limit,
    } = args;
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
    let mode = IndexMode::from_env()?;
    let project_dir = resolve_project_dir(&project)?;
    // See `IndexGuard`: declared before the store and the index source.
    let mut guard = IndexGuard::new(&project_dir, &project);
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    guard.arm();

    let source = ListingSource::open(&store, mode)?;
    guard.check()?;
    let page = source.xrefs(&XrefQuery {
        to,
        from,
        keep: keep_kinds.as_deref(),
        drop: &drop_kinds,
        limit,
        from_functions: output_settings.format == output::OutputFormat::Json,
    })?;
    let total = page.total;
    let truncated = limit.is_some_and(|l| total > l);
    let rows = page.rows;

    if output_settings.format == output::OutputFormat::Json {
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
            println!("  {:#010x}  {:<12} -> {}", row.from, row.kind, row.target);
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
    use damsel_project::{Create, open_store};

    let FunctionsArgs {
        project,
        name: name_filter,
        limit,
        regex,
        ignore_case,
        smart_case,
        raw_names,
    } = args;
    let matcher = name_filter
        .as_deref()
        .map(|pattern| {
            NameMatcher::new(
                pattern,
                regex,
                CaseMode::from_flags(ignore_case, smart_case, CaseMode::Sensitive),
            )
        })
        .transpose()
        .map_err(pattern_error(output_settings.format))?;
    // A non-empty, case-sensitive literal goes to the index as it is.
    let literal = name_filter
        .as_deref()
        .filter(|pattern| !regex && !ignore_case && !smart_case && !pattern.is_empty());
    let mode = IndexMode::from_env()?;

    let project_dir = resolve_project_dir(&project)?;
    // See `IndexGuard`: declared before the store and the index source.
    let mut guard = IndexGuard::new(&project_dir, &project);
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    guard.arm();
    let source = ListingSource::open(&store, mode)?;
    guard.check()?;
    let page = source.functions(&FunctionQuery {
        filter: matcher.as_ref(),
        literal,
        limit,
    })?;
    let total = page.total;
    let truncated = limit.is_some_and(|l| total > l);
    let summaries = page.rows;

    // Readable names for the listed rows only. The JSON document needs them
    // together; the text listing makes each one as its row is printed.
    let json = output_settings.format == output::OutputFormat::Json;
    let displays: Option<Vec<Option<String>>> = (!raw_names && json).then(|| {
        let names: Vec<Option<&str>> = summaries.iter().map(|f| f.name.as_deref()).collect();
        display_names(&names)
    });

    if json {
        let value = serde_json::json!({
            "command": "functions",
            "count": total,
            "truncated": truncated,
            "functions": summaries.iter().enumerate().map(|(index, f)| {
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
        for f in &summaries {
            // Swift and C++ names show the readable form unless --raw-names.
            let shown = match f.name.as_deref() {
                Some(name) if !raw_names => display_name(name),
                name => name.unwrap_or("").to_string(),
            };
            let bound = f.bound.as_deref().unwrap_or("-");
            println!(
                "  {:#010x}  {:<40} [{:<28}] {}",
                f.address,
                shown,
                f.seeds.join(","),
                bound
            );
        }
    }
    Ok(())
}
