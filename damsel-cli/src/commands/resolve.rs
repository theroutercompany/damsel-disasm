//! `resolve`, `at` and `inspect`: one-shot views of a place in a project,
//! on the shared resolver (`damsel_project::nav::resolve`).
//!
//! The three commands read the project only: the navigation index, built
//! first when it is missing, stale or damaged (`DAMSEL_NAV_INDEX=off` reads
//! the facts, with the same output). The analyzed binary is read for one thing, the text of
//! a string that is about to be printed, and a binary that cannot be read
//! leaves that text out.

use super::common::{
    AnalysisProjectMetaShim, CliRunError, StringValues, analyzer_version, map_store_error,
    project_image_source, project_json, resolve_project_dir, string_byte_len,
};
use super::demangle::display_name;
use super::listing_source::{IndexMode, index_error};
use crate::output;
use clap::Args;
use damsel_project::nav::resolve::{
    Kind, NameSpace, ResolveError, Resolved, Resolver, StringAt, bound_range, candidates_text,
    suggestions_text,
};
use damsel_project::nav::{NavString, XrefCursor};
use damsel_project::{CallGraph, ProjectStore, StoreHandle};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const EXPR_HELP: &str = "Address or expression: 0x1f00, 1f00h, 7936, a function or symbol name, \
                         name+0x10, sub_1f00, import:NAME, SECTION:offset";

#[derive(Debug, Args)]
#[group(id = "Resolve")]
#[command(
    about = "Resolve an expression to an address and its function, section and segment",
    long_about = "Resolve an expression to an address and its function, section and segment.\n\nForms, the first that matches wins: a number (0x1f00, decimal 7936; never a name); a function name, a renamed name or a symbol name, tried as the whole text before any split; import:NAME (an import has no address); sub_1f00 (the printed name of a function without one); SECTION:offset (__TEXT:__text:0x40, __text:0x40, .text:0x40); 1f00h (a leading digit is required); and any of these with + or - one offset (_main+0x10).\n\nReads the project only, never the binary: the navigation index, built first when it is missing, stale or damaged. An address in no section of the project is reported as `unmapped`. DAMSEL_NAV_INDEX=auto|off|require picks the source; auto fails with an error when the index cannot be had, off reads the stored facts, and require never builds the index, so it fails without a fresh one (`damsel functions` builds it)."
)]
pub(crate) struct ResolveArgs {
    #[arg(help = "Project directory or analyzed binary")]
    pub(crate) project: PathBuf,
    #[arg(allow_hyphen_values = true, help = EXPR_HELP)]
    pub(crate) expr: String,
}

#[derive(Debug, Args)]
#[group(id = "At")]
#[command(
    about = "Show what is at an address: segment, section, function and offset, string",
    long_about = "Show what is at an address: segment, section, function and offset, and the string that holds it.\n\nTakes the expressions of `damsel resolve`. The text of a string is read from the analyzed binary; when the binary cannot be read, the string is reported without it. DAMSEL_NAV_INDEX=auto|off|require picks the source; auto fails with an error when the index cannot be had, off reads the stored facts, and require never builds the index, so it fails without a fresh one (`damsel functions` builds it)."
)]
pub(crate) struct AtArgs {
    #[arg(help = "Project directory or analyzed binary")]
    pub(crate) project: PathBuf,
    #[arg(allow_hyphen_values = true, help = EXPR_HELP)]
    pub(crate) expr: String,
}

#[derive(Debug, Args)]
#[group(id = "Inspect")]
#[command(
    about = "Report on one function: name, bound, seeds, callers, callees, strings",
    long_about = "Report on one function: name, bound, seeds, callers, callees and the strings it refers to.\n\nThe target is an expression of `damsel resolve` that lands at or inside a function. Each list prints its exact total and at most --limit items. Callers and callees follow the stored bound, as `damsel query --callers-of` does. DAMSEL_NAV_INDEX=auto|off|require picks the source; auto fails with an error when the index cannot be had, off reads the stored facts, and require never builds the index, so it fails without a fresh one (`damsel functions` builds it)."
)]
pub(crate) struct InspectArgs {
    #[arg(help = "Project directory or analyzed binary")]
    pub(crate) project: PathBuf,
    #[arg(allow_hyphen_values = true, help = EXPR_HELP)]
    pub(crate) target: String,
    #[arg(long, default_value_t = 20, help = "Maximum items to print per list")]
    pub(crate) limit: usize,
}

pub(crate) fn open(project: &Path) -> Result<(PathBuf, StoreHandle), CliRunError> {
    let project_dir = resolve_project_dir(project)?;
    let store = open_in(&project_dir)?;
    Ok((project_dir, store))
}

/// The store of the project in `project_dir`, as [`resolve_project_dir`]
/// named it.
pub(crate) fn open_in(project_dir: &Path) -> Result<StoreHandle, CliRunError> {
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    damsel_project::open_store(
        &project_dir.join("project.db"),
        damsel_project::Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)
}

/// The typed error of a failed resolution. `function` is true where the
/// expression selects a function: a name that is not found is then
/// `function_not_found`, as for every `--function` flag.
pub(crate) fn resolve_error(error: ResolveError, function: bool, expr: &str) -> CliRunError {
    // A base that is not found inside `base+offset` names the whole
    // expression too.
    let expr = expr.trim();
    let within = |name: &str| {
        if name == expr {
            String::new()
        } else {
            format!(", in `{expr}`")
        }
    };
    match error {
        ResolveError::Invalid(message) => CliRunError::invalid_args(message),
        ResolveError::UnknownName { name, suggestions } => CliRunError {
            code: if function {
                "function_not_found"
            } else {
                "symbol_not_found"
            },
            message: if function {
                format!("no function named `{name}`{}", within(&name))
            } else {
                format!("no name `{name}` in the project{}", within(&name))
            },
            details: suggestions_text(&suggestions),
        },
        ResolveError::UnknownImport { name, suggestions } => CliRunError {
            code: if function {
                "function_not_found"
            } else {
                "symbol_not_found"
            },
            message: format!("no import named `{name}`"),
            details: suggestions_text(&suggestions),
        },
        ResolveError::Ambiguous {
            name,
            total,
            candidates,
        } => CliRunError {
            code: "ambiguous_function",
            message: format!("`{name}` is at {total} addresses; pass one of them"),
            details: Some(candidates_text(&candidates, total)),
        },
        ResolveError::UnknownSection { name, suggestions } => CliRunError {
            code: "section_not_found",
            message: format!("no section named `{name}`"),
            details: suggestions_text(&suggestions),
        },
        ResolveError::AmbiguousSection { name, candidates } => CliRunError {
            code: "ambiguous_section",
            message: format!(
                "`{name}` names {} sections; pass the segment too",
                candidates.len()
            ),
            details: Some(candidates.join(", ")),
        },
        ResolveError::Store(error) => map_store_error(error),
    }
}

/// The resolver of a project as `DAMSEL_NAV_INDEX` says, as for the
/// listings: `auto` reads the index, built first when it is missing, stale
/// or damaged, and fails with a `store_error` that names the index when it
/// cannot be had; `off` reads the facts; `require` reads a fresh index only
/// and never builds one, so without one it is a `store_error`.
fn open_resolver(store: &StoreHandle, mode: IndexMode) -> Result<Resolver<'_>, CliRunError> {
    match mode {
        IndexMode::Auto => Resolver::open(store)
            .map_err(|error| index_error(&map_store_error(error).message)),
        IndexMode::Off => Resolver::open_on_facts(store).map_err(map_store_error),
        IndexMode::Require => Resolver::open_indexed(store)
            .map_err(map_store_error)?
            .map_err(|reason| CliRunError {
                code: "store_error",
                message: format!("the navigation index is not ready ({reason:?})"),
                details: Some(
                    "`damsel index <project>` builds it; DAMSEL_NAV_INDEX=auto builds it as it reads"
                        .to_string(),
                ),
            }),
    }
}

fn hex(value: u64) -> String {
    format!("{value:#x}")
}

/// A name for one line of a terminal: control characters escaped.
fn shown(text: &str) -> String {
    text.chars()
        .flat_map(|ch| {
            if ch.is_control() {
                ch.escape_default().collect::<Vec<char>>()
            } else {
                vec![ch]
            }
        })
        .collect()
}

/// The name a function prints under: its current name, else `sub_<hex>`.
fn function_label(name: Option<&str>, address: u64) -> String {
    name.map_or_else(|| format!("sub_{address:x}"), shown)
}

/// The members every location answer has.
fn location_json(command: &str, expr: &str, resolved: &Resolved, kind: &str) -> Value {
    json!({
        "command": command,
        "expr": expr.trim(),
        "form": resolved.form.as_str(),
        "address": resolved.address.map(hex),
        "kind": kind,
        "function": resolved.function.as_ref().map(|function| json!({
            "address": hex(function.address),
            "name": function.name,
            "rename": function.rename,
            "offset": hex(function.offset),
            "source": function.source_id,
        })),
        "segment": resolved.section.as_ref().and_then(|section| section.segment.clone()),
        "section": resolved.section.as_ref().map(|section| section.name.clone()),
        "section_offset": resolved.section.as_ref().map(|section| hex(section.offset)),
        "import": resolved.import.as_ref().map(|import| json!({
            "name": import.name,
            "library": import.library,
        })),
    })
}

/// The lines every location answer has, the address first.
fn print_location(resolved: &Resolved, kind: &str) {
    let dash = || "-".to_string();
    println!("address:  {}", resolved.address.map_or_else(dash, hex));
    println!("kind:     {kind}");
    let function = resolved.function.as_ref().map_or_else(dash, |function| {
        let label = function_label(function.current_name(), function.address);
        match function.offset {
            0 => format!("{label} ({:#x})", function.address),
            offset => format!("{label}+{offset:#x} ({:#x})", function.address),
        }
    });
    println!("function: {function}");
    let section = resolved.section.as_ref();
    println!(
        "section:  {}",
        section.map_or_else(dash, |section| format!(
            "{}+{:#x}",
            shown(&section.name),
            section.offset
        ))
    );
    println!(
        "segment:  {}",
        section
            .and_then(|section| section.segment.as_deref())
            .map_or_else(dash, shown)
    );
    if let Some(import) = &resolved.import {
        match &import.library {
            Some(library) => println!("import:   {} ({})", shown(&import.name), shown(library)),
            None => println!("import:   {}", shown(&import.name)),
        }
    }
}

pub(crate) fn handle_resolve(
    args: ResolveArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let mode = IndexMode::from_env()?;
    let (_, store) = open(&args.project)?;
    let resolver = open_resolver(&store, mode)?;
    let resolved = resolver
        .resolve(&args.expr, NameSpace::All)
        .map_err(|error| resolve_error(error, false, &args.expr))?;
    let kind = resolved.kind.as_str();
    if output_settings.format == output::OutputFormat::Json {
        println!(
            "{}",
            project_json(location_json("resolve", &args.expr, &resolved, kind))
        );
    } else {
        print_location(&resolved, kind);
    }
    Ok(())
}

/// The text of a string, read from the analyzed binary by the one reader
/// of string values. A binary that is missing or cannot be loaded gives no
/// text.
fn string_text(values: &StringValues, string: &NavString) -> Option<String> {
    values.text(
        string.address,
        &string.encoding,
        usize::try_from(string.len).ok()?,
    )
}

pub(crate) fn handle_at(
    args: AtArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let mode = IndexMode::from_env()?;
    let (project_dir, store) = open(&args.project)?;
    let resolver = open_resolver(&store, mode)?;
    let resolved = resolver
        .resolve(&args.expr, NameSpace::All)
        .map_err(|error| resolve_error(error, false, &args.expr))?;
    let Some(address) = resolved.address else {
        return Err(CliRunError::invalid_args(
            "an import has no address; `damsel resolve` describes it",
        ));
    };
    let string = resolver.string_at(address).map_err(map_store_error)?;
    let value = string.as_ref().and_then(|found| {
        string_text(
            &StringValues::new(project_image_source(&project_dir).ok().flatten(), true),
            &found.string,
        )
    });
    let kind = match string {
        Some(_) => "string",
        None => resolved.kind.as_str(),
    };
    if output_settings.format == output::OutputFormat::Json {
        let mut answer = location_json("at", &args.expr, &resolved, kind);
        answer["string"] = match &string {
            Some(StringAt { string, offset }) => json!({
                "address": hex(string.address),
                "offset": hex(*offset),
                "encoding": string.encoding,
                "len": string.len,
                "byte_len": string_byte_len(&string.encoding, string.len),
                "class": string.class,
                "value": value,
            }),
            None => Value::Null,
        };
        println!("{}", project_json(answer));
    } else {
        print_location(&resolved, kind);
        if let Some(StringAt { string, offset }) = &string {
            let mut line = format!(
                "string:   {:#x}+{offset:#x} {} len={}",
                string.address,
                shown(&string.encoding),
                string.len
            );
            if let Some(class) = &string.class {
                line.push_str(&format!(" class={}", shown(class)));
            }
            if let Some(value) = &value {
                line.push_str(&format!(" {value:?}"));
            }
            println!("{line}");
        }
    }
    Ok(())
}

/// What a function calls, what calls it, and the strings it refers to:
/// all of each list, in address order.
struct Neighbours {
    callers: Vec<u64>,
    callees: Vec<u64>,
    strings: Vec<NavString>,
}

/// The target address of a reference to data.
fn data_target(target: &str) -> Option<u64> {
    u64::from_str_radix(target.strip_prefix("data:0x")?, 16).ok()
}

/// The neighbours of the function at `start`. `bound` is its stored
/// bound; the references of the instructions inside it are the
/// function's. Callers and callees are those of the call graph.
fn neighbours(
    store: &StoreHandle,
    resolver: &Resolver<'_>,
    start: u64,
    bound: Option<(u64, u64)>,
) -> Result<Neighbours, damsel_project::StoreError> {
    let read =
        |index: &damsel_project::nav::Nav| -> Result<Neighbours, damsel_project::StoreError> {
            let mut targets = BTreeSet::new();
            if let Some((from, end)) = bound {
                let mut after: Option<XrefCursor> = None;
                loop {
                    let page = index.xrefs_from(from, end - 1, after, 4096)?;
                    let Some(last) = page.last() else { break };
                    after = Some(last.cursor);
                    targets.extend(page.iter().filter_map(|xref| data_target(&xref.target)));
                }
            }
            let mut strings = Vec::new();
            for target in targets {
                if let Some(string) = index
                    .string_at_or_before(target)?
                    .filter(|string| string.address == target)
                {
                    strings.push(string);
                }
            }
            Ok(Neighbours {
                callers: index.callers(start)?,
                callees: index.callees(start)?,
                strings,
            })
        };
    // Damage of the index is reported, and the read runs once more on the
    // index built again.
    if let Some(neighbours) = resolver.read_index(read) {
        return neighbours;
    }

    let facts = store.facts_of_kinds(&["function_bound", "xref", "string", "string_class"])?;
    let graph = CallGraph::from_facts(&facts);
    let address_of = |fact: &damsel_project::AnalysisFact| {
        let key = fact.object_id.as_ref()?.key();
        u64::from_str_radix(key.strip_prefix("0x").unwrap_or(key), 16).ok()
    };
    let mut known: BTreeMap<u64, NavString> = BTreeMap::new();
    let mut classes: BTreeMap<u64, String> = BTreeMap::new();
    let mut targets = BTreeSet::new();
    for fact in &facts {
        let Some(address) = address_of(fact) else {
            continue;
        };
        match fact.kind.as_str() {
            "string" => {
                let (encoding, len) = fact.payload.split_once("|len=").unwrap_or(("utf8", "0"));
                known.insert(
                    address,
                    NavString {
                        address,
                        encoding: encoding.to_string(),
                        len: len.parse().unwrap_or(0),
                        class: None,
                    },
                );
            }
            "string_class" => {
                classes.insert(address, fact.payload.clone());
            }
            "xref" if bound.is_some_and(|(from, end)| (from..end).contains(&address)) => {
                if let Some(target) = fact
                    .payload
                    .split_once("|to=")
                    .and_then(|(_, target)| data_target(target))
                {
                    targets.insert(target);
                }
            }
            _ => {}
        }
    }
    let strings = targets
        .into_iter()
        .filter_map(|target| {
            let mut string = known.remove(&target)?;
            string.class = classes.remove(&target);
            Some(string)
        })
        .collect();
    Ok(Neighbours {
        callers: graph.callers(start),
        callees: graph
            .callees(start)
            .map(|callees| callees.iter().copied().collect())
            .unwrap_or_default(),
        strings,
    })
}

pub(crate) fn handle_inspect(
    args: InspectArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let mode = IndexMode::from_env()?;
    let (project_dir, store) = open(&args.project)?;
    let resolver = open_resolver(&store, mode)?;
    let resolved = resolver
        .resolve(&args.target, NameSpace::Functions)
        .map_err(|error| resolve_error(error, true, &args.target))?;
    let Some(function) = &resolved.function else {
        let message = match (resolved.kind, resolved.address) {
            (Kind::Import, _) | (_, None) => "an import is not a function of the project".into(),
            (_, Some(address)) => format!("no function at or around {address:#x}"),
        };
        return Err(CliRunError::command("function_not_found", message));
    };
    let start = function.address;
    let read = || -> Result<_, damsel_project::StoreError> {
        let seeds = resolver.seeds(start, function.source_id)?;
        let bound = resolver.bound(start, function.source_id)?;
        let range = bound.as_deref().and_then(bound_range);
        let place = resolver.locate(start)?;
        let neighbours = neighbours(&store, &resolver, start, range)?;
        let named =
            |addresses: &[u64]| -> Result<Vec<(u64, Option<String>)>, damsel_project::StoreError> {
                addresses
                    .iter()
                    .take(args.limit)
                    .map(|address| Ok((*address, resolver.function_name(*address)?)))
                    .collect()
            };
        let callers = named(&neighbours.callers)?;
        let callees = named(&neighbours.callees)?;
        Ok((seeds, bound, range, place, neighbours, callers, callees))
    };
    let (seeds, bound, range, place, neighbours, callers, callees) =
        read().map_err(map_store_error)?;
    let size = range.map(|(from, end)| end - from);
    let section = place.section.as_ref();

    // The binary is read only when a string is about to be printed.
    let strings: Vec<&NavString> = neighbours.strings.iter().take(args.limit).collect();
    let values = (!strings.is_empty())
        .then(|| StringValues::new(project_image_source(&project_dir).ok().flatten(), true));
    let text = |string: &NavString| values.as_ref().and_then(|values| string_text(values, string));

    if output_settings.format == output::OutputFormat::Json {
        let list = |total: usize, items: Vec<Value>| json!({ "total": total, "truncated": total > items.len(), "items": items });
        let functions = |rows: &[(u64, Option<String>)]| -> Vec<Value> {
            rows.iter()
                .map(|(address, name)| json!({ "address": hex(*address), "name": name }))
                .collect()
        };
        let value = json!({
            "command": "inspect",
            "function": {
                "address": hex(start),
                "name": function.name,
                "rename": function.rename,
                "display_name": function.current_name().map(display_name),
                "offset": hex(function.offset),
                "source": function.source_id,
            },
            "bound": bound,
            "size": size,
            "seeds": seeds.tags,
            "section": section.map(|section| section.name.clone()),
            "segment": section.and_then(|section| section.segment.clone()),
            "callers": list(neighbours.callers.len(), functions(&callers)),
            "callees": list(neighbours.callees.len(), functions(&callees)),
            "strings": list(
                neighbours.strings.len(),
                strings
                    .iter()
                    .map(|string| json!({
                        "address": hex(string.address),
                        "encoding": string.encoding,
                        "len": string.len,
                        "byte_len": string_byte_len(&string.encoding, string.len),
                        "class": string.class,
                        "value": text(string),
                    }))
                    .collect(),
            ),
        });
        println!("{}", project_json(value));
        return Ok(());
    }

    let dash = || "-".to_string();
    let label = function_label(function.current_name(), start);
    match function.offset {
        0 => println!("function: {label} ({start:#x})"),
        offset => println!("function: {label}+{offset:#x} ({start:#x})"),
    }
    if let Some(readable) = function
        .current_name()
        .map(|name| (name, display_name(name)))
        .filter(|(name, readable)| name != readable)
        .map(|(_, readable)| readable)
    {
        println!("readable: {}", shown(&readable));
    }
    println!("bound:    {}", bound.as_deref().map_or_else(dash, shown));
    println!(
        "size:     {}",
        size.map_or_else(dash, |size| size.to_string())
    );
    println!("seeds:    {}", shown(&seeds.tags.join(", ")));
    println!(
        "section:  {}",
        section.map_or_else(dash, |section| shown(&section.name))
    );
    println!(
        "segment:  {}",
        section
            .and_then(|section| section.segment.as_deref())
            .map_or_else(dash, shown)
    );
    let count = |total: usize, printed: usize| {
        if total > printed {
            format!("{total} (first {printed})")
        } else {
            total.to_string()
        }
    };
    for (title, total, rows) in [
        ("callers:", neighbours.callers.len(), &callers),
        ("callees:", neighbours.callees.len(), &callees),
    ] {
        println!("{title}  {}", count(total, rows.len()));
        for (address, name) in rows {
            println!(
                "  {address:#x}  {}",
                function_label(name.as_deref(), *address)
            );
        }
    }
    println!(
        "strings:  {}",
        count(neighbours.strings.len(), strings.len())
    );
    for string in strings {
        let mut line = format!("  {:#x}  {}", string.address, shown(&string.encoding));
        if let Some(class) = &string.class {
            line.push_str(&format!(" class={}", shown(class)));
        }
        match text(string) {
            Some(value) => line.push_str(&format!("  {value:?}")),
            None => line.push_str(&format!("  len={}", string.len)),
        }
        println!("{line}");
    }
    Ok(())
}
