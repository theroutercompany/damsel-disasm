//! D0 function summaries (Wave 6 spec §1 stage "D0 summaries"):
//! fact-derived, honest, format-neutral. Every entry carries its fact
//! provenance implicitly (the store's pass names); unresolved evidence
//! is surfaced, never dropped.

use crate::diff::{markdown_code, markdown_text};
use damsel_project::{ProjectStore, StoreError, TypedStore, function_summaries};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SummaryError {
    #[error("store error during summary: {0}")]
    Store(#[from] StoreError),
    #[error("function not found: {0}")]
    FunctionNotFound(String),
    #[error("ambiguous function name: {0}")]
    AmbiguousName(String),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct CallSite {
    /// Instruction address inside the function.
    pub from: String,
    /// `call`, `branch`, `indirect_call`, `indirect_branch`, `data`,
    /// `import`, … (xref fact kind segment).
    pub kind: String,
    /// Target object id (`function:0x…`, `import:name`, …).
    pub target: String,
    /// True when the engine could not resolve a concrete target.
    pub unresolved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FunctionSummaryReport {
    pub function: String,
    pub name: Option<String>,
    /// Recovered bound payload (`0xA-0xB|stop=…`) when present.
    pub bound: Option<String>,
    pub seeds: Vec<String>,
    pub calls: Vec<CallSite>,
    /// Import names referenced by instructions in this function.
    pub imports: Vec<String>,
    /// String object ids referenced by instructions in this function.
    pub strings: Vec<String>,
    /// Problem fact payloads attached to this function.
    pub problems: Vec<String>,
}

/// Build the D0 summary for the function at `address` in `source_id`.
pub fn summarize_function<S: ProjectStore + TypedStore>(
    store: &S,
    source_id: i64,
    address: u64,
) -> Result<FunctionSummaryReport, SummaryError> {
    let facts = store.facts_for_source(source_id)?;
    let function_id = format!("function:{address:#x}");

    // Name + seeds + bound + problems from function-scoped facts.
    let summaries = function_summaries(store)?;
    let own = summaries
        .iter()
        .find(|s| s.address == address)
        .ok_or_else(|| SummaryError::FunctionNotFound(function_id.clone()))?;
    let bound = facts
        .iter()
        .find(|f| {
            f.object_id
                .as_ref()
                .is_some_and(|o| o.as_str() == function_id)
                && f.kind.as_str() == "function_bound"
        })
        .map(|f| f.payload.clone());
    let problems: Vec<String> = facts
        .iter()
        .filter(|f| {
            f.object_id
                .as_ref()
                .is_some_and(|o| o.as_str() == function_id)
                && f.kind.as_str() == "function_problem"
        })
        .map(|f| f.payload.clone())
        .collect();

    // Window: bound range when recovered, else the bound-less function
    // still summarizes its instruction-level evidence via xref facts
    // attributed by nearest-below (v1, same heuristic as the CLI): every
    // site from its address up to the next function start.
    let next_start = summaries
        .iter()
        .map(|s| s.address)
        .filter(|a| *a > address)
        .min()
        .unwrap_or(u64::MAX);
    let window = bound
        .as_deref()
        .and_then(bound_window)
        .unwrap_or(address..next_start);

    // String objects (for data-target joins).
    let string_objects: std::collections::BTreeSet<String> = facts
        .iter()
        .filter(|f| f.kind.as_str() == "string")
        .filter_map(|f| f.object_id.as_ref().map(|o| o.as_str().to_string()))
        .collect();

    let references = facts.iter().filter_map(|fact| {
        if fact.kind.as_str() != "xref" {
            return None;
        }
        let object = fact.object_id.as_ref()?;
        if object.kind() != "instruction" {
            return None;
        }
        let from = u64::from_str_radix(object.key().trim_start_matches("0x"), 16).ok()?;
        if !window.contains(&from) {
            return None;
        }
        let (kind, target) = fact.payload.split_once("|to=")?;
        Some((from, kind.to_string(), target.to_string()))
    });
    let (calls, imports, strings) = evidence(references, |data_target| {
        Ok(string_objects.contains(&format!("string:{data_target}")))
    })?;

    Ok(FunctionSummaryReport {
        function: function_id,
        name: own.name.clone(),
        bound,
        seeds: own.seeds.clone(),
        calls,
        imports,
        strings,
        problems,
    })
}

/// The call sites, imports and strings of a summary from the references
/// `(from, kind, target)` of the function's instructions. `is_string`
/// says whether the key of a `data:` target is that of a string object.
#[allow(clippy::type_complexity)]
fn evidence(
    references: impl Iterator<Item = (u64, String, String)>,
    mut is_string: impl FnMut(&str) -> Result<bool, StoreError>,
) -> Result<(Vec<CallSite>, Vec<String>, Vec<String>), StoreError> {
    let mut calls = Vec::new();
    let mut imports = Vec::new();
    let mut strings = Vec::new();
    for (from, kind, target) in references {
        let unresolved = kind.starts_with("indirect") || target.starts_with("register:");
        if kind == "import" {
            if let Some(name) = target.strip_prefix("import:") {
                imports.push(name.to_string());
            }
        }
        if let Some(data_target) = target.strip_prefix("data:") {
            if is_string(data_target)? {
                strings.push(format!("string:{data_target}"));
            }
        }
        calls.push(CallSite {
            from: format!("{from:#x}"),
            kind,
            target,
            unresolved,
        });
    }
    calls.sort();
    calls.dedup_by(|a, b| a.from == b.from && a.target == b.target);
    imports.sort();
    imports.dedup();
    strings.sort();
    strings.dedup();
    Ok((calls, imports, strings))
}

/// The address range a `function_bound` payload (`0xA-0xB|stop=...`) covers.
fn bound_window(payload: &str) -> Option<std::ops::Range<u64>> {
    let (range, _stop) = payload.split_once("|stop=")?;
    let (start, end) = range.split_once('-')?;
    let start = u64::from_str_radix(start.trim_start_matches("0x"), 16).ok()?;
    let end = u64::from_str_radix(end.trim_start_matches("0x"), 16).ok()?;
    Some(start..end)
}

/// [`summarize_named`], answered from the navigation index when the
/// project has a single source, and from the facts otherwise (the index
/// does not record the source of a reference or a string). The index is
/// brought up to date first ([`damsel_project::nav::open_for_reader`]); an
/// index that cannot be had is an error, not a reason to read the facts.
/// The report is the same either way for the facts the analyzers write;
/// with the index only the function's own rows are read. Facts put after
/// the last build without a rebuild are not in its rows.
pub fn summarize_named_indexed(
    store: &damsel_project::StoreHandle,
    source_id: i64,
    selector: &str,
) -> Result<FunctionSummaryReport, SummaryError> {
    match summarize_from_index(store, source_id, selector)? {
        Some(report) => report,
        None => summarize_named(store, source_id, selector),
    }
}

/// The summary from the navigation index alone. `None` when the index
/// cannot answer for the facts: the project has another source than
/// `source_id` (the index does not record the source of a reference or a
/// string). An index that cannot be brought up to date is an error. `Some(Err(..))` is the
/// answer the facts would give for a function that is not there.
pub fn summarize_from_index(
    store: &damsel_project::StoreHandle,
    source_id: i64,
    selector: &str,
) -> Result<Option<Result<FunctionSummaryReport, SummaryError>>, SummaryError> {
    use damsel_project::nav;

    let sources = store.sources()?;
    if sources.len() != 1 || sources[0].source_id != source_id {
        return Ok(None);
    }
    let nav = nav::open_for_reader(store)?;
    // An index that is damaged is built again, and the summary is read
    // once more from that one.
    let report = |error: SummaryError, nav: &nav::Nav| match error {
        SummaryError::Store(error) => SummaryError::Store(nav.report(error)),
        other => other,
    };
    match summarize_on(store, &nav, source_id, selector).map_err(|error| report(error, &nav)) {
        Err(SummaryError::Store(StoreError::IndexDamaged(_))) => {
            drop(nav);
            let nav = nav::open_for_reader(store)?;
            summarize_on(store, &nav, source_id, selector).map_err(|error| report(error, &nav))
        }
        other => other,
    }
}

/// [`summarize_from_index`] on an open index of a project with the single
/// source `source_id`.
fn summarize_on(
    store: &damsel_project::StoreHandle,
    nav: &damsel_project::nav::Nav,
    source_id: i64,
    selector: &str,
) -> Result<Option<Result<FunctionSummaryReport, SummaryError>>, SummaryError> {
    use damsel_project::nav::FunctionCursor;

    let not_found = |what: String| Ok(Some(Err(SummaryError::FunctionNotFound(what))));
    let own = if let Some(hex) = selector.strip_prefix("0x") {
        let Ok(address) = u64::from_str_radix(hex, 16) else {
            return not_found(selector.to_string());
        };
        match nav.function_at(address)? {
            Some(function) => function,
            None => return not_found(format!("function:{address:#x}")),
        }
    } else {
        // The rows named `selector` follow this position in name order.
        let before = FunctionCursor {
            address: 0,
            source_id: i64::MIN,
        };
        let mut named = nav
            .functions_by_name(Some((selector, before)), 2)?
            .into_iter()
            .filter(|function| function.name.as_deref() == Some(selector));
        match (named.next(), named.next()) {
            (Some(function), None) => function,
            (None, _) => return not_found(selector.to_string()),
            (Some(_), Some(_)) => {
                return Ok(Some(Err(SummaryError::AmbiguousName(selector.to_string()))));
            }
        }
    };
    let address = own.address;
    let function_id = format!("function:{address:#x}");

    let object = damsel_project::ObjectId::new("function", format!("{address:#x}"));
    let problems: Vec<String> = store
        .facts_of_object(source_id, &object, "function_problem")?
        .into_iter()
        .map(|fact| fact.payload)
        .collect();
    // Of several bounds the function row shows the widest; the summary
    // reports the first in fact order, as from the facts.
    let bound = store
        .facts_of_object(source_id, &object, "function_bound")?
        .into_iter()
        .next()
        .map(|fact| fact.payload);

    let window = match bound.as_deref().and_then(bound_window) {
        Some(window) => window,
        None => {
            // No bound: up to the next function start, as from the facts.
            let after = FunctionCursor {
                address,
                source_id: i64::MAX,
            };
            let next = nav.functions(Some(after), None, 1)?;
            address..next.first().map_or(u64::MAX, |function| function.address)
        }
    };

    let mut references = Vec::new();
    if window.start < window.end {
        const PAGE: usize = 4096;
        let mut after = None;
        loop {
            let page = nav.xrefs_from(window.start, window.end - 1, after, PAGE)?;
            after = page.last().map(|xref| xref.cursor);
            let last = page.len() < PAGE;
            references.extend(
                page.into_iter()
                    .map(|xref| (xref.from, xref.kind, xref.target)),
            );
            if last {
                break;
            }
        }
    }
    let (calls, imports, strings) = evidence(references.into_iter(), |data_target| {
        // A string object's key is its address as `{:#x}` prints it.
        let Some(address) = data_target
            .strip_prefix("0x")
            .and_then(|hex| u64::from_str_radix(hex, 16).ok())
            .filter(|address| format!("{address:#x}") == data_target)
        else {
            return Ok(false);
        };
        let at = nav.strings(address.checked_sub(1), None, 1)?;
        Ok(match address {
            0 => at.first().is_some_and(|string| string.address == 0),
            _ => at.first().is_some_and(|string| string.address == address),
        })
    })?;

    Ok(Some(Ok(FunctionSummaryReport {
        function: function_id,
        name: own.name,
        bound,
        seeds: own.seeds,
        calls,
        imports,
        strings,
        problems,
    })))
}

/// Resolve a function by name (or `0x…` address) and summarize it.
pub fn summarize_named<S: ProjectStore + TypedStore>(
    store: &S,
    source_id: i64,
    selector: &str,
) -> Result<FunctionSummaryReport, SummaryError> {
    if let Some(hex) = selector.strip_prefix("0x") {
        let address = u64::from_str_radix(hex, 16)
            .map_err(|_| SummaryError::FunctionNotFound(selector.into()))?;
        return summarize_function(store, source_id, address);
    }
    let matches: Vec<u64> = function_summaries(store)?
        .into_iter()
        .filter(|s| s.name.as_deref() == Some(selector))
        .map(|s| s.address)
        .collect();
    match matches.as_slice() {
        [address] => summarize_function(store, source_id, *address),
        [] => Err(SummaryError::FunctionNotFound(selector.to_string())),
        _ => Err(SummaryError::AmbiguousName(selector.to_string())),
    }
}

/// Render a D0 summary as Markdown (evidence profile).
pub fn render_summary_markdown(report: &FunctionSummaryReport) -> String {
    let mut out = String::new();
    let name = markdown_text(report.name.as_deref().unwrap_or("—"));
    out.push_str(&format!("# Function: {name}\n\n"));
    out.push_str(&format!(
        "**ID:** {}\n\n",
        markdown_code(&report.function, false)
    ));
    if let Some(bound) = &report.bound {
        out.push_str(&format!("**Bound:** {}\n\n", markdown_code(bound, false)));
    }
    if !report.seeds.is_empty() {
        let seeds: Vec<String> = report.seeds.iter().map(|s| markdown_text(s)).collect();
        out.push_str(&format!("**Seeds:** {}\n\n", seeds.join(", ")));
    }
    if !report.calls.is_empty() {
        out.push_str("## Call Sites\n\n| From | Kind | Target | Unresolved |\n|---|---|---|---|\n");
        for call in &report.calls {
            let flag = if call.unresolved { "⚠️" } else { "" };
            out.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                markdown_code(&call.from, true),
                markdown_text(&call.kind),
                markdown_code(&call.target, true),
                flag
            ));
        }
        out.push('\n');
    }
    if !report.imports.is_empty() {
        out.push_str("## Imports\n\n");
        for import in &report.imports {
            out.push_str(&format!("- {}\n", markdown_code(import, false)));
        }
        out.push('\n');
    }
    if !report.strings.is_empty() {
        out.push_str("## Strings Referenced\n\n");
        for string in &report.strings {
            out.push_str(&format!("- {}\n", markdown_code(string, false)));
        }
        out.push('\n');
    }
    if !report.problems.is_empty() {
        out.push_str("## Problems\n\n");
        for problem in &report.problems {
            out.push_str(&format!("- ⚠️ {}\n", markdown_code(problem, false)));
        }
    }
    out
}
