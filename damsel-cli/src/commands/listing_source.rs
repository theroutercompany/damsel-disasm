//! Where the four listings (`functions`, `xrefs`, `strings`, `search`) get
//! their rows: the navigation index (`nav.db`) or the project's facts.
//!
//! The index answers from indexed tables; the facts are the reference. Both
//! sources of a listing return the same rows and the same exact total, and
//! the matching, sorting and printing after them is shared, so both print
//! the same bytes. `DAMSEL_NAV_INDEX` picks the source: `auto` (the default)
//! and `require` read the index, built first when it is missing, stale or
//! damaged, and report a failure to open, build or read it as `store_error`
//! (a command never answers from the facts instead); `off` reads the facts
//! only, the explicit choice. Each call returns its whole result before the
//! caller prints anything.
//!
//! The entry point takes an open project store and gives typed rows, so the
//! UI server and the MCP tools can use it as well.

use super::common::{
    CliRunError, ProjectImageSource, StringValues, map_store_error, project_image_source,
};
use super::name_filter::NameMatcher;
use damsel_project::nav::{self, NameKind, Nav, NavFunction, NavXref, XrefTarget};
use damsel_project::{ProjectStore, StoreError, StoreHandle, function_summaries};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

/// The environment variable that picks the source of the listings.
pub(crate) const NAV_INDEX_ENV: &str = "DAMSEL_NAV_INDEX";

/// The environment variable that bounds how long a command waits for
/// another process that builds the index, in milliseconds.
pub(crate) const NAV_WAIT_ENV: &str = "DAMSEL_NAV_WAIT_MS";

/// How long a command waits for another process that holds the index (a
/// build in progress) when [`NAV_WAIT_ENV`] is not set: as long as
/// `damsel index` waits. A build of a large project takes seconds, and a
/// reader that starts beside one answers from the index it builds. Past
/// the wait the command fails with `store_error`. The wait bounds waiting
/// only: when nothing holds the index and it is missing or stale, the
/// command builds it.
const INDEX_WAIT: Duration = Duration::from_secs(600);

/// The wait for another process that holds the index: [`NAV_WAIT_ENV`] in
/// milliseconds, else [`INDEX_WAIT`]. A value that is not a number of
/// milliseconds, or is longer than [`INDEX_WAIT`] (the longest wait of the
/// index), is an error, not the default.
pub(crate) fn index_wait() -> Result<Duration, String> {
    match std::env::var_os(NAV_WAIT_ENV) {
        None => Ok(INDEX_WAIT),
        Some(value) => value
            .to_str()
            .and_then(|text| text.trim().parse::<u64>().ok())
            .map(Duration::from_millis)
            .filter(|wait| *wait <= INDEX_WAIT)
            .ok_or_else(|| {
                format!(
                    "{NAV_WAIT_ENV} must be a number of milliseconds up to 600000, got `{}`",
                    value.to_string_lossy()
                )
            }),
    }
}

/// Rows read from the index per call where a listing scans a table.
const PAGE: usize = 4096;

/// Which source the listings read, from `DAMSEL_NAV_INDEX`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IndexMode {
    /// The index; when it cannot be opened, built or read the command
    /// fails, it does not read the facts instead.
    Auto,
    /// The facts only: an explicit choice (`DAMSEL_NAV_INDEX=off`).
    Off,
    /// The index only; a failure is an error. For the listings `auto`
    /// fails likewise, so there it differs only by name. `resolve`, `at`
    /// and `inspect` differ: `auto` builds a missing or stale index and
    /// waits for another builder, `require` reads a fresh index as it is
    /// and never builds one.
    Require,
}

impl IndexMode {
    /// The mode `DAMSEL_NAV_INDEX` names: unset or empty is `auto`, and any
    /// other value than `auto`, `off` and `require` is an invalid argument.
    pub(crate) fn from_env() -> Result<Self, CliRunError> {
        let Some(value) = std::env::var_os(NAV_INDEX_ENV) else {
            return Ok(Self::Auto);
        };
        match value.to_str() {
            Some("" | "auto") => Ok(Self::Auto),
            Some("off") => Ok(Self::Off),
            Some("require") => Ok(Self::Require),
            _ => Err(CliRunError::invalid_args(format!(
                "{NAV_INDEX_ENV} must be auto, off or require, got `{}`",
                value.to_string_lossy()
            ))),
        }
    }
}

/// The `store_error` for an index that cannot be used: the cause, and the
/// explicit way to read the facts.
pub(crate) fn index_error(cause: &str) -> CliRunError {
    CliRunError {
        code: "store_error",
        message: format!(
            "the navigation index could not be used: {cause}; set {NAV_INDEX_ENV}=off to read the facts instead"
        ),
        details: None,
    }
}

/// The `store_error` for an index that another process still held after
/// [`index_wait`].
pub(crate) fn busy_error(reason: nav::NotReady) -> CliRunError {
    index_error(&format!(
        "the navigation index is not ready ({reason:?}): another process holds it"
    ))
}

/// The index of an `auto` or `require` command: a missing, stale or
/// damaged index is built first, and another process that holds it is
/// waited for no longer than [`index_wait`]. A failure is an error that
/// names the index; the facts are read only for `off`, which is none.
pub(crate) fn open_index(store: &StoreHandle, mode: IndexMode) -> Result<Option<Nav>, CliRunError> {
    if mode == IndexMode::Off {
        return Ok(None);
    }
    let wait = index_wait().map_err(CliRunError::invalid_args)?;
    match super::demangle::open_index_within(store, wait) {
        Ok(Ok(index)) => Ok(Some(index)),
        Ok(Err(reason)) => Err(busy_error(reason)),
        Err(error) => Err(index_error(&map_store_error(error).message)),
    }
}

/// A page of rows and the number of all matching rows.
pub(crate) struct Page<T> {
    pub(crate) rows: Vec<T>,
    pub(crate) total: usize,
}

/// The source of one listing call.
pub(crate) struct ListingSource<'a> {
    store: &'a StoreHandle,
    mode: IndexMode,
    /// Replaced by a rebuilt index when a read finds this one damaged.
    index: std::cell::RefCell<Option<Nav>>,
}

impl<'a> ListingSource<'a> {
    /// Opens the index of `store`'s project as `mode` says. A missing or
    /// stale index is built first (`nav::open`); an index that cannot be
    /// opened or built is an error, except for `off`.
    pub(crate) fn open(store: &'a StoreHandle, mode: IndexMode) -> Result<Self, CliRunError> {
        let index = open_index(store, mode)?;
        Ok(Self {
            store,
            mode,
            index: std::cell::RefCell::new(index),
        })
    }

    /// The answer of `from_index` when there is an index; its error is the
    /// error of the call. Without an index (`off`) the answer of
    /// `from_facts`.
    ///
    /// An index that proves damaged on the read (see [`Nav::report`]) is
    /// invalidated and opened again, which builds it, and `from_index`
    /// runs once more on that one. Damage found again is the error, which
    /// names the index and `damsel index --force`.
    fn read<T>(
        &self,
        from_index: impl Fn(&Nav) -> Result<T, StoreError>,
        from_facts: impl FnOnce(&StoreHandle) -> Result<T, CliRunError>,
    ) -> Result<T, CliRunError> {
        let fail = |error: StoreError| index_error(&map_store_error(error).message);
        let first = match &*self.index.borrow() {
            Some(index) => from_index(index).map_err(|error| index.report(error)),
            None => return from_facts(self.store),
        };
        match first {
            Err(StoreError::IndexDamaged(_)) => {
                let fresh = open_index(self.store, self.mode)?;
                *self.index.borrow_mut() = fresh;
                match &*self.index.borrow() {
                    Some(index) => from_index(index).map_err(|error| fail(index.report(error))),
                    None => from_facts(self.store),
                }
            }
            other => other.map_err(fail),
        }
    }

    pub(crate) fn functions(
        &self,
        query: &FunctionQuery<'_>,
    ) -> Result<Page<FunctionRow>, CliRunError> {
        self.read(
            |index| functions_from_index(index, query),
            |store| functions_from_facts(store, query),
        )
    }

    pub(crate) fn xrefs(&self, query: &XrefQuery<'_>) -> Result<Page<XrefRow>, CliRunError> {
        self.read(
            |index| xrefs_from_index(index, query),
            |store| xrefs_from_facts(store, query),
        )
    }

    pub(crate) fn strings(&self, query: &StringQuery<'_>) -> Result<Page<StringRow>, CliRunError> {
        self.read(
            |index| strings_from_index(index, query),
            |store| strings_from_facts(store, query),
        )
    }

    pub(crate) fn search(&self, query: &SearchQuery<'_>) -> Result<Vec<Candidate>, CliRunError> {
        self.read(
            |index| search_from_index(index, query),
            |store| search_from_facts(store, query),
        )
    }
}

// ---------------------------------------------------------------------
// functions
// ---------------------------------------------------------------------

/// What `functions` lists.
pub(crate) struct FunctionQuery<'a> {
    /// The `--name` filter on the raw name; unnamed functions never match.
    pub(crate) filter: Option<&'a NameMatcher>,
    /// The filter's pattern when it is a non-empty, case-sensitive literal:
    /// the index answers it directly.
    pub(crate) literal: Option<&'a str>,
    pub(crate) limit: Option<usize>,
}

/// One function: address order, then source.
pub(crate) struct FunctionRow {
    pub(crate) address: u64,
    pub(crate) name: Option<String>,
    pub(crate) seeds: Vec<String>,
    pub(crate) bound: Option<String>,
}

fn function_row(function: NavFunction) -> FunctionRow {
    FunctionRow {
        address: function.address,
        name: function.name,
        seeds: function.seeds,
        bound: function.bound,
    }
}

fn functions_from_index(
    index: &Nav,
    query: &FunctionQuery<'_>,
) -> Result<Page<FunctionRow>, StoreError> {
    let limit = query.limit.unwrap_or(usize::MAX);
    let Some(matcher) = query.filter.filter(|_| query.literal.is_none()) else {
        let rows = index.functions(None, query.literal, limit)?;
        return Ok(Page {
            rows: rows.into_iter().map(function_row).collect(),
            total: index.function_count(query.literal)? as usize,
        });
    };
    // Case folding, a regex or an empty pattern: every function is read
    // once, because the total counts every match.
    let mut rows = Vec::new();
    let mut total = 0;
    let mut after = None;
    loop {
        let page = index.functions(after, None, PAGE)?;
        let last_page = page.len() < PAGE;
        after = page.last().map(NavFunction::cursor);
        for function in page {
            if function
                .name
                .as_deref()
                .is_some_and(|name| matcher.is_match(name))
            {
                total += 1;
                if rows.len() < limit {
                    rows.push(function_row(function));
                }
            }
        }
        if last_page {
            break;
        }
    }
    Ok(Page { rows, total })
}

fn functions_from_facts(
    store: &StoreHandle,
    query: &FunctionQuery<'_>,
) -> Result<Page<FunctionRow>, CliRunError> {
    let mut summaries = function_summaries(store).map_err(map_store_error)?;
    if let Some(matcher) = query.filter {
        summaries.retain(|f| f.name.as_deref().is_some_and(|n| matcher.is_match(n)));
    }
    let total = summaries.len();
    if let Some(limit) = query.limit {
        summaries.truncate(limit);
    }

    // Join stored bounds (recovery_v1) onto summaries by address.
    let bound_by_address: BTreeMap<u64, String> = store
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
    let rows = summaries
        .into_iter()
        .map(|f| FunctionRow {
            address: f.address,
            bound: bound_by_address.get(&f.address).cloned(),
            name: f.name,
            seeds: f.seeds,
        })
        .collect();
    Ok(Page { rows, total })
}

// ---------------------------------------------------------------------
// xrefs
// ---------------------------------------------------------------------

/// What `xrefs` lists: references to `to`, from `from`, or both.
pub(crate) struct XrefQuery<'a> {
    pub(crate) to: Option<u64>,
    pub(crate) from: Option<u64>,
    /// `--kind`: keep only these kinds.
    pub(crate) keep: Option<&'a [String]>,
    /// `--exclude-kind`: drop these kinds.
    pub(crate) drop: &'a [String],
    pub(crate) limit: Option<usize>,
    /// Fill `from_function` (JSON only).
    pub(crate) from_functions: bool,
}

impl XrefQuery<'_> {
    fn wants(&self, kind: &str) -> bool {
        self.keep
            .is_none_or(|keep| keep.iter().any(|want| want == kind))
            && !self.drop.iter().any(|drop| drop == kind)
    }
}

/// One reference, ordered by instruction, kind, target.
pub(crate) struct XrefRow {
    pub(crate) from: u64,
    pub(crate) kind: String,
    pub(crate) target: String,
    /// The nearest named function at or below `from`, when asked for.
    pub(crate) from_function: Option<String>,
}

/// The fact path's test of a reference target against `--to`: the key
/// after the object kind, read as hexadecimal with or without `0x`.
fn target_is_address(target: &str, address: u64) -> bool {
    let Some((_, key)) = target.split_once(':') else {
        return false;
    };
    u64::from_str_radix(key.trim_start_matches("0x"), 16) == Ok(address)
}

fn xrefs_from_index(index: &Nav, query: &XrefQuery<'_>) -> Result<Page<XrefRow>, StoreError> {
    let limit = query.limit.unwrap_or(usize::MAX);
    let (rows, total): (Vec<NavXref>, usize) = match (query.to, query.from) {
        (_, Some(from)) => {
            // The references of one instruction: few, all read.
            let mut rows: Vec<NavXref> = index
                .xrefs_from(from, from, None, usize::MAX)?
                .into_iter()
                .filter(|xref| query.wants(&xref.kind))
                .filter(|xref| {
                    query
                        .to
                        .is_none_or(|to| target_is_address(&xref.target, to))
                })
                .collect();
            let total = rows.len();
            rows.truncate(limit);
            (rows, total)
        }
        (Some(to), None) => {
            let target = XrefTarget::Address(to);
            let keep: Option<BTreeSet<&str>> = query
                .keep
                .map(|keep| keep.iter().map(String::as_str).collect());
            let drop: BTreeSet<&str> = query.drop.iter().map(String::as_str).collect();
            let one_kind = match &keep {
                None if drop.is_empty() => Some(None),
                Some(keep) if drop.is_empty() && keep.len() == 1 => {
                    Some(keep.iter().next().copied())
                }
                _ => None,
            };
            match one_kind {
                Some(kind) => (
                    index.xrefs_to(&target, kind, None, limit)?,
                    index.xrefs_to_count(&target, kind)? as usize,
                ),
                None => {
                    // Kinds split the references, so the total is a sum of
                    // per-kind counts.
                    let mut total: u64 = match &keep {
                        Some(keep) => {
                            let mut sum = 0;
                            for kind in keep.difference(&drop) {
                                sum += index.xrefs_to_count(&target, Some(kind))?;
                            }
                            sum
                        }
                        None => index.xrefs_to_count(&target, None)?,
                    };
                    if keep.is_none() {
                        for kind in &drop {
                            let dropped = index.xrefs_to_count(&target, Some(kind))?;
                            total = total.saturating_sub(dropped);
                        }
                    }
                    let mut rows = Vec::new();
                    let mut after = None;
                    while total > 0 && rows.len() < limit {
                        let page = index.xrefs_to(&target, None, after, PAGE)?;
                        let last_page = page.len() < PAGE;
                        after = page.last().map(|xref| xref.cursor);
                        rows.extend(
                            page.into_iter()
                                .filter(|xref| query.wants(&xref.kind))
                                .take(limit - rows.len()),
                        );
                        if last_page {
                            break;
                        }
                    }
                    (rows, total as usize)
                }
            }
        }
        (None, None) => (Vec::new(), 0),
    };

    // Today's rule for `from_function`: the nearest named function at or
    // below the instruction; of several at one address, the highest source.
    let names: BTreeMap<u64, (i64, String)> = if query.from_functions && !rows.is_empty() {
        let mut names = BTreeMap::new();
        for function in index.functions_by_name(None, usize::MAX)? {
            let Some(name) = function.name else { continue };
            let entry = names
                .entry(function.address)
                .or_insert((function.source_id, name.clone()));
            if function.source_id > entry.0 {
                *entry = (function.source_id, name);
            }
        }
        names
    } else {
        BTreeMap::new()
    };
    let rows = rows
        .into_iter()
        .map(|xref| XrefRow {
            from_function: names
                .range(..=xref.from)
                .next_back()
                .map(|(_, (_, name))| name.clone()),
            from: xref.from,
            kind: xref.kind,
            target: xref.target,
        })
        .collect();
    Ok(Page { rows, total })
}

fn xrefs_from_facts(
    store: &StoreHandle,
    query: &XrefQuery<'_>,
) -> Result<Page<XrefRow>, CliRunError> {
    let names: BTreeMap<u64, String> = if query.from_functions {
        function_summaries(store)
            .map_err(map_store_error)?
            .into_iter()
            .filter_map(|f| f.name.map(|n| (f.address, n)))
            .collect()
    } else {
        BTreeMap::new()
    };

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
        if query.from.is_some_and(|want| from_addr != want) {
            continue;
        }
        // Match any target object whose address component equals the
        // requested address (function/data/stub objects).
        if query
            .to
            .is_some_and(|want| !target_is_address(target, want))
        {
            continue;
        }
        if !query.wants(kind) {
            continue;
        }
        rows.push((from_addr, kind.to_string(), target.to_string()));
    }
    rows.sort();
    rows.dedup();
    let total = rows.len();
    if let Some(limit) = query.limit {
        rows.truncate(limit);
    }
    let rows = rows
        .into_iter()
        .map(|(from, kind, target)| XrefRow {
            // v1 attribution: nearest seeded function at or below the
            // call site (true containment lands with recovery bounds).
            from_function: names.range(..=from).next_back().map(|(_, n)| n.clone()),
            from,
            kind,
            target,
        })
        .collect();
    Ok(Page { rows, total })
}

// ---------------------------------------------------------------------
// strings
// ---------------------------------------------------------------------

/// What `strings` lists.
pub(crate) struct StringQuery<'a> {
    pub(crate) class: Option<&'a str>,
    pub(crate) limit: Option<usize>,
    /// A filter on the values follows: give every row of the class, and
    /// their number as the total.
    pub(crate) all: bool,
}

/// One string, in address order. The value is not stored in the project.
pub(crate) struct StringRow {
    pub(crate) address: u64,
    pub(crate) encoding: String,
    pub(crate) len: usize,
    pub(crate) class: Option<String>,
}

fn strings_from_index(index: &Nav, query: &StringQuery<'_>) -> Result<Page<StringRow>, StoreError> {
    let limit = if query.all {
        usize::MAX
    } else {
        query.limit.unwrap_or(usize::MAX)
    };
    let rows: Vec<StringRow> = index
        .strings(None, query.class, limit)?
        .into_iter()
        .map(|string| StringRow {
            address: string.address,
            encoding: string.encoding,
            len: string.len as usize,
            class: string.class,
        })
        .collect();
    let total = if query.all {
        rows.len()
    } else {
        index.string_count(query.class)? as usize
    };
    Ok(Page { rows, total })
}

fn strings_from_facts(
    store: &StoreHandle,
    query: &StringQuery<'_>,
) -> Result<Page<StringRow>, CliRunError> {
    let facts = store.facts().map_err(map_store_error)?;

    // String facts: object `string:<addr>`, payload `utf8|len=N`.
    // Class facts attach to the same objects.
    let mut classes: BTreeMap<String, String> = Default::default();
    for fact in &facts {
        if fact.kind.as_str() == "string_class"
            && let Some(object) = &fact.object_id
        {
            classes.insert(object.as_str().to_string(), fact.payload.clone());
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
        if query.class.is_some_and(|want| class != Some(want)) {
            continue;
        }
        rows.push((address, encoding, byte_len, class));
    }
    rows.sort();
    let total = rows.len();
    if !query.all
        && let Some(limit) = query.limit
    {
        rows.truncate(limit);
    }
    let rows = rows
        .into_iter()
        .map(|(address, encoding, len, class)| StringRow {
            address,
            encoding: encoding.to_string(),
            len,
            class: class.map(str::to_string),
        })
        .collect();
    Ok(Page { rows, total })
}

// ---------------------------------------------------------------------
// search
// ---------------------------------------------------------------------

/// The kinds a search looks at.
pub(crate) struct SearchKinds {
    pub(crate) function: bool,
    pub(crate) symbol: bool,
    pub(crate) import: bool,
    pub(crate) section: bool,
    pub(crate) string: bool,
    pub(crate) comment: bool,
    pub(crate) tag: bool,
}

/// What `search` looks at. The caller ranks every candidate against the
/// query by its raw and its readable name; a source may give more
/// candidates than match, never fewer.
pub(crate) struct SearchQuery<'a> {
    /// The query when it is a non-empty, case-sensitive literal: the index
    /// then gives only the names that contain it, plus every name a
    /// readable form can change.
    pub(crate) literal: Option<&'a str>,
    pub(crate) raw_names: bool,
    pub(crate) kinds: SearchKinds,
    /// The target's string values; `None` searches no strings. The target
    /// is opened by the first value read.
    pub(crate) strings: Option<&'a StringValues>,
}

/// What a source knows of the readable form of a candidate's name.
pub(crate) enum Readable {
    /// Nothing: the caller makes the name readable when it needs the text.
    Unknown,
    /// The index's answer: the stored readable form of a C++ name, `None`
    /// for a name without one (a Swift name, a plain name, a name the
    /// reader does not take, or one past the build budget).
    Stored(Option<String>),
}

/// One named object a search may list.
pub(crate) struct Candidate {
    pub(crate) kind_priority: u8,
    pub(crate) kind: &'static str,
    pub(crate) name: String,
    pub(crate) object: String,
    pub(crate) address: Option<u64>,
    pub(crate) readable: Readable,
}

fn name_candidate(
    kind: NameKind,
    name: String,
    address: Option<u64>,
    readable: Readable,
) -> Candidate {
    let (kind_priority, kind) = match kind {
        NameKind::Function => (0, "function"),
        NameKind::Symbol => (1, "symbol"),
        NameKind::Import => (2, "import"),
        NameKind::Section => (3, "section"),
    };
    let object = match address {
        Some(address) if kind == "function" => format!("function:{address:#x}"),
        _ => format!("{kind}:{name}"),
    };
    Candidate {
        kind_priority,
        kind,
        name,
        object,
        address: address.filter(|_| kind == "function"),
        readable,
    }
}

/// The comment or tag rows of the wanted kinds; the annotation text is the
/// name.
fn annotation_candidate(
    kinds: &SearchKinds,
    kind: &str,
    object: &str,
    value: &str,
) -> Option<Candidate> {
    let (kind, kind_priority) = match kind {
        "comment" if kinds.comment => ("comment", 5),
        "tag" if kinds.tag => ("tag", 6),
        _ => return None,
    };
    let address = object
        .split_once(':')
        .and_then(|(_, key)| key.strip_prefix("0x"))
        .and_then(|hex| u64::from_str_radix(hex, 16).ok());
    Some(Candidate {
        kind_priority,
        kind,
        name: value.to_string(),
        object: object.to_string(),
        address,
        readable: Readable::Unknown,
    })
}

/// The starts of a Swift name. The index stores the readable form of C++
/// names, so a search matches those through the index; a Swift name is
/// made readable when it is shown, and comes from the index's lookup of
/// Swift names ([`Nav::swift_names`]), which reads those rows only.
const SWIFT_STARTS: [&str; 2] = ["$s", "_$s"];

/// Whether a literal search takes the Swift names for readable-form
/// matches the index does not hold: not with `--raw-names`, nor when no
/// wanted kind has a readable form.
fn takes_swift_names(raw_names: bool, wanted: bool) -> bool {
    !raw_names && wanted
}

fn search_from_index(index: &Nav, query: &SearchQuery<'_>) -> Result<Vec<Candidate>, StoreError> {
    let kinds = &query.kinds;
    let name_kinds: Vec<NameKind> = [
        (NameKind::Function, kinds.function),
        (NameKind::Symbol, kinds.symbol),
        (NameKind::Import, kinds.import),
        (NameKind::Section, kinds.section),
    ]
    .into_iter()
    .filter_map(|(kind, wanted)| wanted.then_some(kind))
    .collect();
    // One call for all kinds, else one per wanted kind.
    let per_kind: Vec<Option<NameKind>> = if name_kinds.len() == 4 {
        vec![None]
    } else {
        name_kinds.iter().copied().map(Some).collect()
    };
    let mut candidates = Vec::new();
    match query.literal {
        Some(literal) => {
            for kind in &per_kind {
                // The raw text or the stored readable form contains the
                // literal; `--raw-names` looks at the raw text alone.
                let hits = if query.raw_names {
                    index.search_names_raw(literal, *kind, usize::MAX)?
                } else {
                    index.search_names(literal, *kind, usize::MAX)?
                };
                for hit in hits {
                    candidates.push(name_candidate(
                        hit.kind,
                        hit.name,
                        hit.address,
                        Readable::Stored(hit.display),
                    ));
                }
            }
            // The index stores no readable form for a Swift name (`$s` or
            // `_$s` first), so these are all the names that can match by
            // their readable form alone.
            // One lookup of the Swift names for all kinds.
            let readable = |kind: NameKind| kind != NameKind::Section && name_kinds.contains(&kind);
            let wanted = name_kinds.iter().any(|kind| readable(*kind));
            if takes_swift_names(query.raw_names, wanted) {
                for hit in index.swift_names()? {
                    if readable(hit.kind)
                        && !hit.name.contains(literal)
                        && SWIFT_STARTS.iter().any(|start| hit.name.starts_with(start))
                    {
                        candidates.push(name_candidate(
                            hit.kind,
                            hit.name,
                            hit.address,
                            Readable::Stored(hit.display),
                        ));
                    }
                }
            }
        }
        None => {
            // Case folding, a regex or an empty query: every name.
            for kind in &per_kind {
                let mut after = None;
                loop {
                    let page = index.names(*kind, after, PAGE)?;
                    let last_page = page.len() < PAGE;
                    after = page.last().map(|row| row.id);
                    for row in page {
                        candidates.push(name_candidate(
                            row.kind,
                            row.name,
                            row.address,
                            Readable::Stored(row.display),
                        ));
                    }
                    if last_page {
                        break;
                    }
                }
            }
        }
    }
    if kinds.string
        && let Some(values) = query.strings
    {
        for string in index.strings(None, None, usize::MAX)? {
            let len = string.len as usize;
            if let Some(value) = values.text(string.address, &string.encoding, len) {
                candidates.push(Candidate {
                    kind_priority: 4,
                    kind: "string",
                    name: value,
                    object: format!("string:{:#x}", string.address),
                    address: Some(string.address),
                    readable: Readable::Unknown,
                });
            }
        }
    }
    if kinds.comment || kinds.tag {
        for annotation in index.annotations()? {
            candidates.extend(annotation_candidate(
                kinds,
                &annotation.kind,
                &annotation.object,
                &annotation.value,
            ));
        }
    }
    Ok(candidates)
}

fn search_from_facts(
    store: &StoreHandle,
    query: &SearchQuery<'_>,
) -> Result<Vec<Candidate>, CliRunError> {
    let facts = store.facts().map_err(map_store_error)?;
    let mut candidates = Vec::new();
    let mut push = |kind_priority: u8,
                    kind: &'static str,
                    name: &str,
                    object: String,
                    address: Option<u64>| {
        candidates.push(Candidate {
            kind_priority,
            kind,
            name: name.to_string(),
            object,
            address,
            readable: Readable::Unknown,
        });
    };

    // Functions (kind priority 0) from seed summaries.
    for f in function_summaries(store).map_err(map_store_error)? {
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
    if let Some(values) = query.strings {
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
            let len: usize = len_part.parse().unwrap_or(0);
            if let Some(value) = values.text(address, encoding, len) {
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

    // Comments (5) and tags (6).
    if query.kinds.comment || query.kinds.tag {
        for record in damsel_project::list_annotations(store).map_err(map_store_error)? {
            candidates.extend(annotation_candidate(
                &query.kinds,
                record.kind.as_str(),
                record.object_id.as_str(),
                &record.value,
            ));
        }
    }
    Ok(candidates)
}

/// Whether the project's target could be loaded for string values, without
/// loading it: the target resolves and the file starts with a Mach-O header
/// that has an arm64 image (the loader's rule), or, for an image from a
/// shared cache, the cache file exists. The answer differs from a load only
/// when such a file no longer parses.
pub(crate) fn target_looks_loadable(project_dir: &Path) -> bool {
    match project_image_source(project_dir) {
        Ok(Some(ProjectImageSource::File(path))) => has_arm64_macho_header(&path),
        Ok(Some(ProjectImageSource::SharedCache { cache, .. })) => cache.is_file(),
        _ => false,
    }
}

fn has_arm64_macho_header(path: &Path) -> bool {
    use std::io::Read;

    const CPU_TYPE_ARM64: u32 = 0x0100_000c;
    let mut head = Vec::new();
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    if file.take(4096).read_to_end(&mut head).is_err() {
        return false;
    }
    let word = |at: usize, big_endian: bool| -> Option<u32> {
        let bytes: [u8; 4] = head.get(at..at + 4)?.try_into().ok()?;
        Some(if big_endian {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        })
    };
    match head.get(..4) {
        Some([0xcf, 0xfa, 0xed, 0xfe]) => word(4, false) == Some(CPU_TYPE_ARM64),
        Some([0xfe, 0xed, 0xfa, 0xcf]) => word(4, true) == Some(CPU_TYPE_ARM64),
        Some([0xca, 0xfe, 0xba, magic @ (0xbe | 0xbf)]) => {
            // fat_arch is 20 bytes, fat_arch_64 32; the CPU type comes first.
            let entry = if *magic == 0xbe { 20 } else { 32 };
            let count = word(4, true).unwrap_or(0) as usize;
            (0..count.min(head.len() / entry))
                .any(|slot| word(8 + slot * entry, true) == Some(CPU_TYPE_ARM64))
        }
        _ => false,
    }
}

#[cfg(test)]
mod readable_scan_tests {
    use super::*;

    #[test]
    fn raw_names_makes_no_readable_scan() {
        assert!(!takes_swift_names(true, true));
        assert!(!takes_swift_names(false, false));
        assert!(takes_swift_names(false, true));
    }

    #[test]
    fn the_scan_takes_swift_names_only() {
        for (name, taken) in [
            ("$s4main", true),
            ("_$s4main", true),
            ("_Z3fooi", false),
            ("__Z3fooi", false),
            ("_Z1a$s", false),
        ] {
            let scanned = SWIFT_STARTS.iter().any(|start| name.starts_with(start));
            assert_eq!(scanned, taken, "{name}");
        }
    }

    /// The C++ names that reach `search` by their readable form come from
    /// the index, which stores it: a name with `_Z` inside it has none, and
    /// a name that holds the query text comes once.
    #[test]
    fn the_readable_scan_takes_neither_a_late_start_nor_the_query_text() {
        use damsel_project::{
            AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, Confidence,
            Create, FactKind, FactProvenance, ObjectId, ProjectId, SourceRecord, TypedStore,
            open_store,
        };

        let dir = std::env::temp_dir().join(format!(
            "damsel-readable-scan-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos())
        ));
        let meta = AnalysisProjectMeta {
            project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc9"),
            name: "readable-scan".to_string(),
            analyzer_version: "0.1.0".to_string(),
        };
        let mut store = open_store(&dir.join("p.damsel").join("project.db"), Create::New, &meta)
            .expect("open store");
        let source = store
            .add_source(SourceRecord {
                source_id: 0,
                kind: AnalysisSourceKind::MachOImage,
                label: Some("names".to_string()),
                content_hash: Some("names".to_string()),
                parent_source_id: None,
                address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
            })
            .expect("add source");
        // The first name is read by its readable form alone. The second has
        // `_Z` inside it. The third holds the query text.
        let names = ["_Z3barv", "x_Z3barv", "_Z3foov"];
        store.begin_batch().expect("begin");
        for (index, name) in names.iter().enumerate() {
            let object = format!("function:{:#x}", 0x1000 + index * 0x100);
            for payload in [
                "function_starts".to_string(),
                format!("symbol_table|name={name}|size=0"),
            ] {
                store
                    .put_fact(AnalysisFact {
                        source_id: source,
                        object_id: Some(ObjectId::parse(&object).expect("object")),
                        kind: FactKind::new("seed"),
                        payload,
                        confidence: Confidence::Exact,
                        provenance: FactProvenance::analyzer("ingest_v1", "0.1.0"),
                    })
                    .expect("put fact");
            }
        }
        store.commit_batch().expect("commit");

        let source = ListingSource::open(&store, IndexMode::Require).expect("open index");
        let search = |literal: &str| {
            let found = source
                .search(&SearchQuery {
                    literal: Some(literal),
                    raw_names: false,
                    kinds: SearchKinds {
                        function: true,
                        symbol: false,
                        import: false,
                        section: false,
                        string: false,
                        comment: false,
                        tag: false,
                    },
                    strings: None,
                })
                .expect("search");
            let mut found: Vec<(String, Option<String>)> = found
                .into_iter()
                .map(|c| match c.readable {
                    Readable::Stored(stored) => (c.name, stored),
                    Readable::Unknown => panic!("the index gave no stored answer for {}", c.name),
                })
                .collect();
            found.sort();
            found
        };
        // The name with the query text comes once, with its stored form.
        assert_eq!(
            search("foo"),
            [("_Z3foov".to_string(), Some("foo()".to_string()))]
        );
        // A readable form alone matches; `x_Z3barv` has none.
        assert_eq!(
            search("bar()"),
            [("_Z3barv".to_string(), Some("bar()".to_string()))]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The bytes this thread has read from files so far (`rchar`): every
    /// page SQLite reads from the index is a read call on this thread.
    #[cfg(target_os = "linux")]
    fn bytes_read_by_this_thread() -> u64 {
        let io = std::fs::read_to_string("/proc/thread-self/io").expect("read the thread's io");
        io.lines()
            .find_map(|line| line.strip_prefix("rchar:"))
            .and_then(|value| value.trim().parse().ok())
            .expect("rchar in the thread's io")
    }

    /// The Swift names of a search come from a lookup of those names, not
    /// from a read of the whole name table: a search whose query matches
    /// no name reads less than a quarter of the bytes of the names. The
    /// count of bytes read stands in for the rows visited, which decide
    /// the time.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_search_finds_the_swift_names_without_reading_every_name() {
        use damsel_project::{
            AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, Confidence,
            Create, FactKind, FactProvenance, ObjectId, ProjectId, SourceRecord, TypedStore,
            open_store,
        };

        let dir = std::env::temp_dir().join(format!(
            "damsel-swift-lookup-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos())
        ));
        let meta = AnalysisProjectMeta {
            project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bca"),
            name: "swift-lookup".to_string(),
            analyzer_version: "0.1.0".to_string(),
        };
        let mut store = open_store(&dir.join("p.damsel").join("project.db"), Create::New, &meta)
            .expect("open store");
        let source = store
            .add_source(SourceRecord {
                source_id: 0,
                kind: AnalysisSourceKind::MachOImage,
                label: Some("names".to_string()),
                content_hash: Some("names".to_string()),
                parent_source_id: None,
                address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
            })
            .expect("add source");
        // Many long C++ names and two Swift names.
        let nest = "12abcdefghijkl".repeat(10);
        let mut names: Vec<String> = (0..3000)
            .map(|n| format!("_ZN{nest}5n{n:04}3fooEi"))
            .collect();
        let swift = ["$s4main3fooyyF", "_$s4main3baryyF"];
        names.extend(swift.iter().map(|name| name.to_string()));
        let name_bytes: usize = names.iter().map(String::len).sum();
        store.begin_batch().expect("begin");
        for (index, name) in names.iter().enumerate() {
            let object = format!("function:{:#x}", 0x1000 + index * 0x100);
            for payload in [
                "function_starts".to_string(),
                format!("symbol_table|name={name}|size=0"),
            ] {
                store
                    .put_fact(AnalysisFact {
                        source_id: source,
                        object_id: Some(ObjectId::parse(&object).expect("object")),
                        kind: FactKind::new("seed"),
                        payload,
                        confidence: Confidence::Exact,
                        provenance: FactProvenance::analyzer("ingest_v1", "0.1.0"),
                    })
                    .expect("put fact");
            }
        }
        store.commit_batch().expect("commit");

        // The first open builds the index; the second opens it afresh, with
        // no page of it in memory.
        drop(ListingSource::open(&store, IndexMode::Require).expect("build the index"));
        let source = ListingSource::open(&store, IndexMode::Require).expect("open the index");
        let before = bytes_read_by_this_thread();
        let found = source
            .search(&SearchQuery {
                literal: Some("zzzz"),
                raw_names: false,
                kinds: SearchKinds {
                    function: true,
                    symbol: false,
                    import: false,
                    section: false,
                    string: false,
                    comment: false,
                    tag: false,
                },
                strings: None,
            })
            .expect("search");
        let read = bytes_read_by_this_thread() - before;
        let mut found: Vec<String> = found.into_iter().map(|c| c.name).collect();
        found.sort();
        assert_eq!(found, ["$s4main3fooyyF", "_$s4main3baryyF"]);
        assert!(
            read * 4 < name_bytes as u64,
            "the search read {read} bytes of the index; the names hold {name_bytes}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
