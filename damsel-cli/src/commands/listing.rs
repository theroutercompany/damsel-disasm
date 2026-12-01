use super::common::{
    AnalysisProjectMetaShim, CliRunError, ProjectImageSource, analyzer_version, load_project_image,
    map_store_error, parse_address, project_image_source, project_json, resolve_project_dir,
};
use super::demangle::display_names;
use super::name_filter::{CaseMode, NameMatcher, split_kind_list};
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
/// `--raw-names` on `functions` and `search`. C++ names are demangled by
/// llvm-cxxfilt or c++filt from PATH within DAMSEL_DEMANGLE_TIMEOUT_MS.
pub(crate) const RAW_NAMES_HELP: &str = "Show and match raw names only (C++ names use llvm-cxxfilt or c++filt; time limit DAMSEL_DEMANGLE_TIMEOUT_MS, default 10000)";

/// Kinds `search --kind` knows.
const SEARCH_KINDS: [&str; 7] = [
    "function", "symbol", "import", "section", "string", "comment", "tag",
];

pub(crate) fn handle_search(
    args: SearchArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, function_summaries, open_store};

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
    )?;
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
        /// The readable name; `None` with `--raw-names`.
        display_name: Option<String>,
    }
    let mut rows: Vec<Row> = Vec::new();
    // Rows of kinds whose names can demangle wait here until all their names
    // are known, so the C++ tool runs once.
    let mut pending: Vec<Row> = Vec::new();
    let mut push = |kind_priority: u8,
                    kind: &'static str,
                    name: &str,
                    object: String,
                    address: Option<u64>| {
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
            pending.push(row);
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

    // Functions (kind priority 0) from seed summaries.
    for f in function_summaries(&store).map_err(map_store_error)? {
        if let Some(name) = &f.name {
            push(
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
                push(1, "symbol", object.key(), object.as_str().to_string(), None);
            }
            "import" if fact.kind.as_str() == "import" => {
                push(2, "import", object.key(), object.as_str().to_string(), None);
            }
            "section" if fact.kind.as_str() == "byte_class" => {
                push(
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
                    4,
                    "string",
                    &value,
                    object.as_str().to_string(),
                    Some(address),
                );
            }
        }
    }

    // Comments (5) and tags (6): the annotation text is the name.
    if wants_annotation("comment") || wants_annotation("tag") {
        for record in damsel_project::list_annotations(&store).map_err(map_store_error)? {
            let (kind, kind_priority) = match record.kind.as_str() {
                "comment" => ("comment", 5),
                "tag" => ("tag", 6),
                _ => continue,
            };
            if !wants_annotation(kind) {
                continue;
            }
            let address = record
                .object_id
                .key()
                .strip_prefix("0x")
                .and_then(|hex| u64::from_str_radix(hex, 16).ok());
            push(
                kind_priority,
                kind,
                &record.value,
                record.object_id.as_str().to_string(),
                address,
            );
        }
    }

    // Match the raw and the readable name; the better rank wins.
    let names: Vec<Option<&str>> = pending.iter().map(|row| Some(row.name.as_str())).collect();
    let displays = display_names(&names);
    for (row, display) in pending.into_iter().zip(displays) {
        let display = display.unwrap_or_else(|| row.name.clone());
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
            continue;
        };
        rows.push(Row {
            rank,
            display_name: Some(display),
            ..row
        });
    }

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
    use damsel_project::{Create, ProjectStore, open_store};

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
        .transpose()?;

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
            if let Some(matcher) = &name_filter {
                let Some(v) = &value else { return None };
                if !matcher.is_match(v) {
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
    use damsel_project::{Create, ProjectStore, function_summaries, open_store};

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
        if keep_kinds
            .as_ref()
            .is_some_and(|keep| !keep.iter().any(|want| want == kind))
        {
            continue;
        }
        if drop_kinds.iter().any(|drop| drop == kind) {
            continue;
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
    use damsel_project::{Create, ProjectStore, function_summaries, open_store};

    let FunctionsArgs {
        project,
        name: name_filter,
        limit,
        regex,
        ignore_case,
        smart_case,
        raw_names,
    } = args;
    let name_filter = name_filter
        .map(|pattern| {
            NameMatcher::new(
                &pattern,
                regex,
                CaseMode::from_flags(ignore_case, smart_case, CaseMode::Sensitive),
            )
        })
        .transpose()?;

    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    let mut summaries = function_summaries(&store).map_err(map_store_error)?;
    if let Some(matcher) = &name_filter {
        summaries.retain(|f| f.name.as_deref().is_some_and(|n| matcher.is_match(n)));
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

    // Readable names (Swift, C++) for the listed rows only.
    let displays: Option<Vec<Option<String>>> = (!raw_names).then(|| {
        let names: Vec<Option<&str>> = summaries.iter().map(|f| f.name.as_deref()).collect();
        display_names(&names)
    });

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "functions",
            "count": total,
            "truncated": truncated,
            "functions": summaries.iter().enumerate().map(|(index, f)| {
                let mut row = serde_json::json!({
                    "address": format!("{:#x}", f.address),
                    "name": f.name,
                    "seeds": f.seeds,
                    "bound": bound_by_address.get(&f.address),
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
        for (index, f) in summaries.iter().enumerate() {
            // Swift and C++ names show the readable form unless --raw-names.
            let display_name = displays
                .as_ref()
                .and_then(|displays| displays[index].as_deref())
                .or(f.name.as_deref())
                .unwrap_or("");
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
