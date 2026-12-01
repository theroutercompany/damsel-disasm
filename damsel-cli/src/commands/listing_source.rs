//! Rows for the four project listings (`functions`, `xrefs`, `strings`,
//! `search`).
//!
//! Each listing has two providers that give the same rows and the same
//! exact total. One reads the navigation index (`nav.db`): a page costs
//! about what the page holds. The other derives the rows from every fact
//! of the project, as the listings did before the index. It stays as the
//! fallback, and it is what the index path is compared against.
//!
//! The entry points take an open project store and plain arguments and
//! return typed rows. They print nothing, and they return the whole result
//! or an error: a caller writes its first byte after the source is
//! decided, so rows from the two sources never mix.
//!
//! `DAMSEL_NAV_INDEX` chooses the source ([`IndexMode`]).
//!
//! Where the index path still reads the `facts` table: `search` with a
//! pattern that is not a case-sensitive literal (`-i`, a folding `-S`,
//! `--regex`, the empty query) reads the facts of the symbol, import and
//! section kinds that were asked for, because the index cannot list every
//! name of a kind.

use super::common::{CliRunError, map_store_error};
use super::demangle::display_names;
use super::name_filter::{CaseMode, NameMatcher};
use damsel_core::BinaryImage;
use damsel_project::nav::{self, FunctionCursor, NameHit, NameKind, Nav, NavXref, XrefTarget};
use damsel_project::{ProjectStore, StoreError, StoreHandle, function_summaries};
use std::collections::BTreeMap;

/// The environment variable that chooses the source of the listings.
pub(crate) const INDEX_VARIABLE: &str = "DAMSEL_NAV_INDEX";

/// Rows read per index query when a filter runs in this process.
const SCAN_PAGE: usize = 4096;

/// Which source a listing reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IndexMode {
    /// The index; the facts when the index cannot be opened or built, or
    /// when a query on it fails. The default.
    Auto,
    /// The facts only. The index is not opened.
    Off,
    /// The index only: an index failure is an error.
    Require,
}

impl IndexMode {
    /// The mode `DAMSEL_NAV_INDEX` names: `auto` (also unset or empty),
    /// `off` or `require`. Any other value is an argument error.
    pub(crate) fn from_env() -> Result<Self, CliRunError> {
        let Some(value) = std::env::var_os(INDEX_VARIABLE) else {
            return Ok(Self::Auto);
        };
        match value.to_str() {
            Some("" | "auto") => Ok(Self::Auto),
            Some("off") => Ok(Self::Off),
            Some("require") => Ok(Self::Require),
            _ => Err(CliRunError::invalid_args(format!(
                "{INDEX_VARIABLE} must be auto|off|require, got `{}`",
                value.to_string_lossy()
            ))),
        }
    }
}

/// The rows of one listing call and the number of rows that match in all.
#[derive(Debug)]
pub(crate) struct Listing<T> {
    /// The matching rows in listing order, cut at the limit.
    pub(crate) rows: Vec<T>,
    /// Matching rows before the limit. Exact.
    pub(crate) total: usize,
}

impl<T> Listing<T> {
    /// All of `rows` match; keeps the first `limit`.
    fn cut(mut rows: Vec<T>, limit: Option<usize>) -> Self {
        let total = rows.len();
        if let Some(limit) = limit {
            rows.truncate(limit);
        }
        Self { rows, total }
    }

    /// Whether the limit left rows out.
    pub(crate) fn truncated(&self, limit: Option<usize>) -> bool {
        limit.is_some_and(|limit| self.total > limit)
    }
}

/// Opens the navigation index for a listing. This is the one place that
/// decides how a listing gets its index: a missing or stale index is
/// built first, and a build by another process is waited for.
fn open_index(store: &StoreHandle) -> Result<Nav, StoreError> {
    nav::open(store).map(|(index, _)| index)
}

/// Runs the provider `mode` asks for. Both return the complete result, so
/// a fallback discards whatever the index provider had read.
fn answer<T>(
    store: &StoreHandle,
    mode: IndexMode,
    from_index: impl FnOnce(&Nav) -> Result<T, StoreError>,
    from_facts: impl FnOnce() -> Result<T, StoreError>,
) -> Result<T, CliRunError> {
    let indexed = || open_index(store).and_then(|index| from_index(&index));
    match mode {
        IndexMode::Off => from_facts(),
        IndexMode::Require => indexed(),
        // Every index failure means "no index": a directory that cannot
        // be written, a busy or damaged file, a failed query.
        IndexMode::Auto => indexed().or_else(|_| from_facts()),
    }
    .map_err(map_store_error)
}

/// A page size for an index query: `usize::MAX` reads every row.
fn page(limit: Option<usize>) -> usize {
    limit.unwrap_or(usize::MAX)
}

/// The pattern of a name filter when the filter is a case-sensitive
/// literal that the index can match itself: not a regular expression, no
/// case folding, not empty. Follows the rule by which [`NameMatcher`]
/// compares a pattern with `contains`.
pub(crate) fn literal_pattern(pattern: &str, regex: bool, case: CaseMode) -> Option<&str> {
    let folds = match case {
        CaseMode::Sensitive => false,
        CaseMode::Insensitive | CaseMode::AsciiInsensitive => true,
        CaseMode::Smart => !pattern.chars().any(char::is_uppercase),
    };
    (!regex && !folds && !pattern.is_empty()).then_some(pattern)
}

/// A name filter: the matcher, and its pattern when the index can apply
/// it ([`literal_pattern`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct NameFilter<'a> {
    pub(crate) matcher: &'a NameMatcher,
    pub(crate) literal: Option<&'a str>,
}

// ---------------------------------------------------------------------------
// functions
// ---------------------------------------------------------------------------

/// One function of the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FunctionRow {
    pub(crate) address: u64,
    pub(crate) name: Option<String>,
    /// Seed sources, sorted.
    pub(crate) seeds: Vec<String>,
    /// The stored bound payload.
    pub(crate) bound: Option<String>,
}

/// Functions in address order (then source), optionally only those whose
/// raw name matches `filter`. A function without a name matches no filter.
pub(crate) fn functions(
    store: &StoreHandle,
    mode: IndexMode,
    filter: Option<NameFilter<'_>>,
    limit: Option<usize>,
) -> Result<Listing<FunctionRow>, CliRunError> {
    answer(
        store,
        mode,
        |index| functions_from_index(index, filter, limit),
        || functions_from_facts(store, filter, limit),
    )
}

fn functions_from_index(
    index: &Nav,
    filter: Option<NameFilter<'_>>,
    limit: Option<usize>,
) -> Result<Listing<FunctionRow>, StoreError> {
    let row = |function: nav::NavFunction| FunctionRow {
        address: function.address,
        name: function.name,
        seeds: function.seeds,
        bound: function.bound,
    };
    let Some(filter) = filter else {
        return Ok(Listing {
            rows: index
                .functions(None, None, page(limit))?
                .into_iter()
                .map(row)
                .collect(),
            total: index.function_count(None)? as usize,
        });
    };
    if let Some(text) = filter.literal {
        return Ok(Listing {
            rows: index
                .functions(None, Some(text), page(limit))?
                .into_iter()
                .map(row)
                .collect(),
            total: index.function_count(Some(text))? as usize,
        });
    }
    // The matcher runs here: every function row is read, because the
    // total is part of the output.
    let mut rows = Vec::new();
    let mut total = 0;
    let mut after = None;
    loop {
        let functions = index.functions(after, None, SCAN_PAGE)?;
        let more = functions.len() == SCAN_PAGE;
        after = functions.last().map(nav::NavFunction::cursor);
        for function in functions {
            let matches = function
                .name
                .as_deref()
                .is_some_and(|name| filter.matcher.is_match(name));
            if !matches {
                continue;
            }
            total += 1;
            if limit.is_none_or(|limit| rows.len() < limit) {
                rows.push(row(function));
            }
        }
        if !more {
            break;
        }
    }
    Ok(Listing { rows, total })
}

fn functions_from_facts(
    store: &StoreHandle,
    filter: Option<NameFilter<'_>>,
    limit: Option<usize>,
) -> Result<Listing<FunctionRow>, StoreError> {
    let mut summaries = function_summaries(store)?;
    if let Some(filter) = filter {
        summaries.retain(|f| {
            f.name
                .as_deref()
                .is_some_and(|name| filter.matcher.is_match(name))
        });
    }
    let listing = Listing::cut(summaries, limit);

    // Join stored bounds (recovery_v1) onto summaries by address.
    let bound_by_address: BTreeMap<u64, String> = store
        .facts()?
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
    Ok(Listing {
        rows: listing
            .rows
            .into_iter()
            .map(|f| FunctionRow {
                bound: bound_by_address.get(&f.address).cloned(),
                address: f.address,
                name: f.name,
                seeds: f.seeds,
            })
            .collect(),
        total: listing.total,
    })
}

// ---------------------------------------------------------------------------
// xrefs
// ---------------------------------------------------------------------------

/// Which cross references to list. One of `to` and `from` is set.
#[derive(Debug, Clone, Copy)]
pub(crate) struct XrefQuery<'a> {
    /// References to this address.
    pub(crate) to: Option<u64>,
    /// References from the instruction at this address.
    pub(crate) from: Option<u64>,
    /// Kinds to keep; `None` keeps every kind.
    pub(crate) keep: Option<&'a [String]>,
    /// Kinds to drop.
    pub(crate) drop: &'a [String],
    pub(crate) limit: Option<usize>,
    /// Whether the rows carry `from_function`.
    pub(crate) with_function: bool,
}

impl XrefQuery<'_> {
    fn keeps(&self, kind: &str) -> bool {
        self.keep
            .is_none_or(|keep| keep.iter().any(|want| want == kind))
            && !self.drop.iter().any(|drop| drop == kind)
    }
}

/// One cross reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct XrefRow {
    pub(crate) from: u64,
    pub(crate) kind: String,
    /// The target object as the fact spells it (`function:0x1000`).
    pub(crate) target: String,
    /// Name of the nearest named function at or below `from`. Set only
    /// when the query asks for it.
    pub(crate) from_function: Option<String>,
}

/// Cross references ordered by instruction, kind and target text.
pub(crate) fn xrefs(
    store: &StoreHandle,
    mode: IndexMode,
    query: &XrefQuery<'_>,
) -> Result<Listing<XrefRow>, CliRunError> {
    answer(
        store,
        mode,
        |index| xrefs_from_index(index, query),
        || xrefs_from_facts(store, query),
    )
}

/// The address a target object names, as the fact path reads it: the key
/// after the first `:`, hexadecimal with or without `0x`.
fn target_address(target: &str) -> Option<u64> {
    let (_, key) = target.split_once(':')?;
    u64::from_str_radix(key.trim_start_matches("0x"), 16).ok()
}

fn distinct(kinds: &[String]) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for kind in kinds {
        if !out.contains(&kind.as_str()) {
            out.push(kind);
        }
    }
    out
}

fn xrefs_from_index(index: &Nav, query: &XrefQuery<'_>) -> Result<Listing<XrefRow>, StoreError> {
    let found = match (query.to, query.from) {
        // The references of one instruction: few rows, filtered here.
        (to, Some(from)) => {
            let mut rows = index.xrefs_from(from, from, None, usize::MAX)?;
            rows.retain(|xref| {
                query.keeps(&xref.kind)
                    && to.is_none_or(|to| target_address(&xref.target) == Some(to))
            });
            Listing::cut(rows, query.limit)
        }
        (Some(to), None) => xrefs_to_from_index(index, to, query)?,
        (None, None) => Listing::cut(Vec::new(), query.limit),
    };
    let mut names = FunctionNames::new(index);
    let mut rows = Vec::with_capacity(found.rows.len());
    for xref in found.rows {
        let from_function = if query.with_function {
            names.at_or_below(xref.function, xref.from)?
        } else {
            None
        };
        rows.push(XrefRow {
            from_function,
            from: xref.from,
            kind: xref.kind,
            target: xref.target,
        });
    }
    Ok(Listing {
        rows,
        total: found.total,
    })
}

/// References to one address. The total comes from count queries: the
/// kinds partition the references of a target.
fn xrefs_to_from_index(
    index: &Nav,
    to: u64,
    query: &XrefQuery<'_>,
) -> Result<Listing<NavXref>, StoreError> {
    let target = XrefTarget::Address(to);
    let count = |kind: Option<&str>| index.xrefs_to_count(&target, kind);
    let dropped = distinct(query.drop);
    let total = match query.keep {
        None if dropped.is_empty() => {
            return Ok(Listing {
                rows: index.xrefs_to(&target, None, None, page(query.limit))?,
                total: count(None)? as usize,
            });
        }
        None => {
            let mut total = count(None)?;
            for kind in &dropped {
                total = total.saturating_sub(count(Some(kind))?);
            }
            total
        }
        Some(keep) => {
            let kept: Vec<&str> = distinct(keep)
                .into_iter()
                .filter(|kind| !dropped.contains(kind))
                .collect();
            if let [kind] = kept.as_slice() {
                return Ok(Listing {
                    rows: index.xrefs_to(&target, Some(*kind), None, page(query.limit))?,
                    total: count(Some(*kind))? as usize,
                });
            }
            let mut total = 0;
            for kind in kept {
                total += count(Some(kind))?;
            }
            total
        }
    };
    // Several kinds: the rows of the target are filtered here, up to the
    // limit.
    let wanted = page(query.limit).min(total as usize);
    let mut rows = Vec::new();
    let mut after = None;
    while rows.len() < wanted {
        let xrefs = index.xrefs_to(&target, None, after, SCAN_PAGE)?;
        let more = xrefs.len() == SCAN_PAGE;
        after = xrefs.last().map(|xref| xref.cursor);
        rows.extend(xrefs.into_iter().filter(|xref| query.keeps(&xref.kind)));
        if !more {
            break;
        }
    }
    rows.truncate(wanted);
    Ok(Listing {
        rows,
        total: total as usize,
    })
}

/// Function rows read per query when looking for a name near a call site.
const NEARBY: usize = 16;
/// Queries spent near one call site before every name is read instead.
const NEARBY_QUERIES: usize = 4;

/// Answers "the nearest named function at or below this address" from the
/// index, the rule of the fact path ([`function_at_or_below`]).
///
/// The index has no query for it. It knows the bound that contains a call
/// site, so the search starts at that bound's function: when a named
/// function starts between there and the call site, the highest one is
/// the answer, and a few rows were read. Otherwise the answer lies below
/// the bound (or there is no bound), and the names of all functions are
/// read once.
struct FunctionNames<'a> {
    index: &'a Nav,
    /// Name per address of every named function, once it was needed.
    all: Option<BTreeMap<u64, String>>,
    /// The last answer: the rows of a listing repeat call sites.
    last: Option<(u64, Option<String>)>,
}

impl<'a> FunctionNames<'a> {
    fn new(index: &'a Nav) -> Self {
        Self {
            index,
            all: None,
            last: None,
        }
    }

    /// `bound` is the start of the bound that contains `address`, when
    /// the index has one.
    fn at_or_below(
        &mut self,
        bound: Option<u64>,
        address: u64,
    ) -> Result<Option<String>, StoreError> {
        if let Some((last, name)) = &self.last
            && *last == address
        {
            return Ok(name.clone());
        }
        let name = match self.near(bound, address)? {
            Some(name) => Some(name),
            None => {
                let all = match &mut self.all {
                    Some(all) => all,
                    all => all.insert(named_functions_from_index(self.index)?),
                };
                function_at_or_below(all, address)
            }
        };
        self.last = Some((address, name.clone()));
        Ok(name)
    }

    /// The name of the highest named function that starts in
    /// `bound..=address`; of several sources at one address the highest.
    /// `None` when there is none, or when it was not found within a few
    /// queries.
    fn near(&self, bound: Option<u64>, address: u64) -> Result<Option<String>, StoreError> {
        let Some(start) = bound.filter(|start| *start <= address) else {
            return Ok(None);
        };
        // Every row at `start` comes after this position.
        let mut after = FunctionCursor {
            address: start,
            source_id: i64::MIN,
        };
        let mut best = None;
        for _ in 0..NEARBY_QUERIES {
            let functions = self.index.functions(Some(after), None, NEARBY)?;
            let more = functions.len() == NEARBY;
            for function in functions {
                if function.address > address {
                    return Ok(best);
                }
                after = function.cursor();
                if function.name.is_some() {
                    best = function.name;
                }
            }
            if !more {
                return Ok(best);
            }
        }
        // Many functions start between the bound and the call site.
        Ok(None)
    }
}

/// Name per address of every named function; of several sources with a
/// name at one address the highest wins, as in the fact path.
fn named_functions_from_index(index: &Nav) -> Result<BTreeMap<u64, String>, StoreError> {
    let mut names: BTreeMap<u64, (i64, String)> = BTreeMap::new();
    for function in index.functions_by_name(None, usize::MAX)? {
        let Some(name) = function.name else { continue };
        match names.get(&function.address) {
            Some((source, _)) if *source > function.source_id => {}
            _ => {
                names.insert(function.address, (function.source_id, name));
            }
        }
    }
    Ok(names
        .into_iter()
        .map(|(address, (_, name))| (address, name))
        .collect())
}

/// v1 attribution: the nearest named function at or below the call site
/// (not the function whose bound contains it).
fn function_at_or_below(names: &BTreeMap<u64, String>, address: u64) -> Option<String> {
    names
        .range(..=address)
        .next_back()
        .map(|(_, name)| name.clone())
}

fn xrefs_from_facts(
    store: &StoreHandle,
    query: &XrefQuery<'_>,
) -> Result<Listing<XrefRow>, StoreError> {
    let names: BTreeMap<u64, String> = function_summaries(store)?
        .into_iter()
        .filter_map(|f| f.name.map(|n| (f.address, n)))
        .collect();

    let facts = store.facts()?;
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
            .is_some_and(|want| target_address(target) != Some(want))
        {
            continue;
        }
        if !query.keeps(kind) {
            continue;
        }
        rows.push((from_addr, kind.to_string(), target.to_string()));
    }
    rows.sort();
    rows.dedup();
    let listing = Listing::cut(rows, query.limit);
    Ok(Listing {
        total: listing.total,
        rows: listing
            .rows
            .into_iter()
            .map(|(from, kind, target)| XrefRow {
                from_function: query
                    .with_function
                    .then(|| function_at_or_below(&names, from))
                    .flatten(),
                from,
                kind,
                target,
            })
            .collect(),
    })
}

// ---------------------------------------------------------------------------
// strings
// ---------------------------------------------------------------------------

/// Which strings to list.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StringQuery<'a> {
    pub(crate) class: Option<&'a str>,
    /// Minimum length in characters of the value (in stored bytes when
    /// the value cannot be read).
    pub(crate) min_len: Option<usize>,
    /// Filter on the value. A string whose value cannot be read does not
    /// match.
    pub(crate) name: Option<&'a NameMatcher>,
    pub(crate) limit: Option<usize>,
}

/// One string of the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StringRow {
    pub(crate) address: u64,
    pub(crate) encoding: String,
    /// Stored length in bytes.
    pub(crate) len: usize,
    pub(crate) class: Option<String>,
    /// The text, when the target binary gives it.
    pub(crate) value: Option<String>,
}

/// A string as the project stores it: no value.
struct StoredString {
    address: u64,
    encoding: String,
    len: usize,
    class: Option<String>,
}

/// Strings in address order. `value_of(address, stored length)` reads a
/// value from the target binary; the project keeps none.
pub(crate) fn strings(
    store: &StoreHandle,
    mode: IndexMode,
    query: &StringQuery<'_>,
    value_of: &dyn Fn(u64, usize) -> Option<String>,
) -> Result<Listing<StringRow>, CliRunError> {
    let by_value = query.min_len.is_some() || query.name.is_some();
    // Without a value filter the stored rows are the listing and only the
    // page is needed. With one, every row of the class is a candidate.
    let stored_limit = if by_value { None } else { query.limit };
    let stored = answer(
        store,
        mode,
        |index| {
            let rows = index.strings(None, query.class, page(stored_limit))?;
            let total = match stored_limit {
                Some(_) => index.string_count(query.class)? as usize,
                None => rows.len(),
            };
            Ok(Listing {
                rows: rows
                    .into_iter()
                    .map(|string| StoredString {
                        address: string.address,
                        encoding: string.encoding,
                        len: string.len as usize,
                        class: string.class,
                    })
                    .collect(),
                total,
            })
        },
        || strings_from_facts(store, query.class).map(|rows| Listing::cut(rows, stored_limit)),
    )?;

    let total = stored.total;
    let rows = stored.rows.into_iter().filter_map(|string| {
        let value = value_of(string.address, string.len);
        if let Some(min) = query.min_len {
            let chars = value
                .as_deref()
                .map(|v| v.chars().count())
                .unwrap_or(string.len);
            if chars < min {
                return None;
            }
        }
        if let Some(matcher) = query.name
            && !matcher.is_match(value.as_deref()?)
        {
            return None;
        }
        Some(StringRow {
            address: string.address,
            encoding: string.encoding,
            len: string.len,
            class: string.class,
            value,
        })
    });
    Ok(if by_value {
        Listing::cut(rows.collect(), query.limit)
    } else {
        Listing {
            rows: rows.collect(),
            total,
        }
    })
}

fn strings_from_facts(
    store: &StoreHandle,
    class_filter: Option<&str>,
) -> Result<Vec<StoredString>, StoreError> {
    let facts = store.facts()?;
    // String facts: object `string:<addr>`, payload `utf8|len=N`.
    // Class facts attach to the same objects.
    let mut classes: BTreeMap<&str, &str> = BTreeMap::new();
    for fact in &facts {
        if fact.kind.as_str() == "string_class"
            && let Some(object) = &fact.object_id
        {
            classes.insert(object.as_str(), fact.payload.as_str());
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
        let class = classes.get(object.as_str()).copied();
        if class_filter.is_some_and(|want| class != Some(want)) {
            continue;
        }
        rows.push((address, encoding, byte_len, class));
    }
    rows.sort();
    Ok(rows
        .into_iter()
        .map(|(address, encoding, len, class)| StoredString {
            address,
            encoding: encoding.to_string(),
            len,
            class: class.map(str::to_string),
        })
        .collect())
}

// ---------------------------------------------------------------------------
// search
// ---------------------------------------------------------------------------

/// Kinds `search --kind` knows.
pub(crate) const SEARCH_KINDS: [&str; 7] = [
    "function", "symbol", "import", "section", "string", "comment", "tag",
];

/// What to search for.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SearchQuery<'a> {
    /// The query, built with [`NameMatcher::ranking`].
    pub(crate) filter: NameFilter<'a>,
    /// Kinds to search; `None` searches every kind but comments and tags.
    pub(crate) kinds: Option<&'a [String]>,
    /// Match and show raw names only: no readable (demangled) names.
    pub(crate) raw_names: bool,
    pub(crate) limit: Option<usize>,
}

impl SearchQuery<'_> {
    /// Whether rows of `kind` are wanted; without a kind list all are.
    pub(crate) fn wants(&self, kind: &str) -> bool {
        self.kinds
            .is_none_or(|kinds| kinds.iter().any(|want| want == kind))
    }

    /// Annotation kinds are searched only when the kind list names them.
    fn wants_annotation(&self, kind: &str) -> bool {
        self.kinds
            .is_some_and(|kinds| kinds.iter().any(|want| want == kind))
    }
}

/// One search result. The field order is the order of the results.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SearchRow {
    /// 0 the whole name matches, 1 a match starts it, 2 any other match.
    pub(crate) rank: u8,
    pub(crate) kind_priority: u8,
    pub(crate) name: String,
    pub(crate) kind: &'static str,
    /// The object id (`function:0x1000`, `symbol:_main`).
    pub(crate) object: String,
    pub(crate) address: Option<u64>,
    /// The readable name; `None` with raw names.
    pub(crate) display_name: Option<String>,
}

/// A named object that may match: a provider may give more candidates
/// than match (the ranking below decides), never fewer.
struct Candidate {
    kind_priority: u8,
    kind: &'static str,
    name: String,
    object: String,
    address: Option<u64>,
}

/// The searchable kinds whose names the index holds.
const NAME_KINDS: [NameKind; 4] = [
    NameKind::Function,
    NameKind::Symbol,
    NameKind::Import,
    NameKind::Section,
];

/// The place of a kind's rows among results of one rank.
fn kind_priority(kind: NameKind) -> u8 {
    match kind {
        NameKind::Function => 0,
        NameKind::Symbol => 1,
        NameKind::Import => 2,
        NameKind::Section => 3,
    }
}

/// Ranked search over functions, symbols, imports, sections, strings
/// (by value, when `image` is the loaded target binary) and, when asked
/// for, comments and tags.
pub(crate) fn search(
    store: &StoreHandle,
    mode: IndexMode,
    query: &SearchQuery<'_>,
    image: Option<&BinaryImage>,
) -> Result<Listing<SearchRow>, CliRunError> {
    let candidates = answer(
        store,
        mode,
        |index| search_candidates_from_index(store, index, query, image),
        || search_candidates_from_facts(store, query, image),
    )?;

    let matcher = query.filter.matcher;
    let mut rows: Vec<SearchRow> = Vec::new();
    // Rows of kinds whose names can demangle wait here until all their
    // names are known, so the C++ tool runs once.
    let mut pending: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        if !query.raw_names && matches!(candidate.kind, "function" | "symbol" | "import") {
            pending.push(candidate);
            continue;
        }
        let Some(rank) = matcher.rank(&candidate.name) else {
            continue;
        };
        rows.push(SearchRow {
            rank,
            kind_priority: candidate.kind_priority,
            display_name: (!query.raw_names).then(|| candidate.name.clone()),
            name: candidate.name,
            kind: candidate.kind,
            object: candidate.object,
            address: candidate.address,
        });
    }

    // Match the raw and the readable name; the better rank wins.
    let names: Vec<Option<&str>> = pending.iter().map(|row| Some(row.name.as_str())).collect();
    let displays = display_names(&names);
    for (candidate, display) in pending.into_iter().zip(displays) {
        let display = display.unwrap_or_else(|| candidate.name.clone());
        let display_rank = if display == candidate.name {
            None
        } else {
            matcher.rank(&display)
        };
        let Some(rank) = [matcher.rank(&candidate.name), display_rank]
            .into_iter()
            .flatten()
            .min()
        else {
            continue;
        };
        rows.push(SearchRow {
            rank,
            kind_priority: candidate.kind_priority,
            name: candidate.name,
            kind: candidate.kind,
            object: candidate.object,
            address: candidate.address,
            display_name: Some(display),
        });
    }

    rows.sort();
    // Rows of the built-in kinds with the same object always share kind and
    // name, so the extra keys only keep distinct comments and tags apart.
    rows.dedup_by(|a, b| {
        a.object == b.object && a.rank == b.rank && a.kind == b.kind && a.name == b.name
    });
    Ok(Listing::cut(rows, query.limit))
}

/// The string candidates: every stored string whose value `image` gives.
fn string_candidate(
    image: &BinaryImage,
    object: String,
    address: u64,
    len: usize,
) -> Option<Candidate> {
    let value = image.read_c_string_at_address(address, len.saturating_add(1))?;
    Some(Candidate {
        kind_priority: 4,
        kind: "string",
        name: value,
        object,
        address: Some(address),
    })
}

/// A comment or tag as a candidate: the annotation text is the name.
fn annotation_candidate(
    query: &SearchQuery<'_>,
    kind: &str,
    value: &str,
    object: &str,
) -> Option<Candidate> {
    let (kind, kind_priority) = match kind {
        "comment" => ("comment", 5),
        "tag" => ("tag", 6),
        _ => return None,
    };
    if !query.wants_annotation(kind) {
        return None;
    }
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
    })
}

/// Symbols (1), imports (2) and sections (3) from fact objects, for the
/// kinds the query wants.
fn name_candidates_from_facts(
    query: &SearchQuery<'_>,
    facts: &[damsel_project::AnalysisFact],
    out: &mut Vec<Candidate>,
) {
    for fact in facts {
        let Some(object) = &fact.object_id else {
            continue;
        };
        let (kind, kind_priority) = match (object.kind(), fact.kind.as_str()) {
            ("symbol", "symbol") => ("symbol", 1),
            ("import", "import") => ("import", 2),
            ("section", "byte_class") => ("section", 3),
            _ => continue,
        };
        if !query.wants(kind) {
            continue;
        }
        out.push(Candidate {
            kind_priority,
            kind,
            name: object.key().to_string(),
            object: object.as_str().to_string(),
            address: None,
        });
    }
}

/// Every symbol, import and section name of the kinds in `wanted`, as
/// candidates. This is the one place where the index path reads the
/// `facts` table: the index has no query that lists every name of a
/// kind, so the facts of those kinds are read from the store.
fn every_object_name(
    store: &StoreHandle,
    query: &SearchQuery<'_>,
    wanted: &[NameKind],
    out: &mut Vec<Candidate>,
) -> Result<(), StoreError> {
    let fact_kinds: Vec<&str> = wanted
        .iter()
        .filter_map(|kind| match kind {
            NameKind::Function => None,
            NameKind::Symbol => Some("symbol"),
            NameKind::Import => Some("import"),
            NameKind::Section => Some("byte_class"),
        })
        .collect();
    if !fact_kinds.is_empty() {
        name_candidates_from_facts(query, &store.facts_of_kinds(&fact_kinds)?, out);
    }
    Ok(())
}

fn function_candidate(name: String, address: u64) -> Candidate {
    Candidate {
        kind_priority: 0,
        kind: "function",
        name,
        object: format!("function:{address:#x}"),
        address: Some(address),
    }
}

fn search_candidates_from_index(
    store: &StoreHandle,
    index: &Nav,
    query: &SearchQuery<'_>,
    image: Option<&BinaryImage>,
) -> Result<Vec<Candidate>, StoreError> {
    let mut out = Vec::new();
    let wanted: Vec<NameKind> = NAME_KINDS
        .into_iter()
        .filter(|kind| query.wants(kind.as_str()))
        .collect();

    if let Some(text) = query.filter.literal {
        // Names of the wanted kinds that contain `text`; with
        // `readable_only`, of the kinds whose names can demangle.
        let mut fetch = |text: &str, readable_only: bool| -> Result<(), StoreError> {
            let kinds: Vec<NameKind> = wanted
                .iter()
                .copied()
                .filter(|kind| !readable_only || *kind != NameKind::Section)
                .collect();
            // One query: for a short text it is a pass over every name.
            let hits: Vec<NameHit> = match kinds.as_slice() {
                [] => return Ok(()),
                [kind] => index.search_names(text, Some(*kind), usize::MAX)?,
                _ => index.search_names(text, None, usize::MAX)?,
            };
            for hit in hits {
                if !kinds.contains(&hit.kind) {
                    continue;
                }
                out.push(match (hit.kind, hit.address) {
                    (NameKind::Function, Some(address)) => function_candidate(hit.name, address),
                    // A function row always has its address.
                    (NameKind::Function, None) => continue,
                    (kind, _) => Candidate {
                        kind_priority: kind_priority(kind),
                        kind: kind.as_str(),
                        object: format!("{}:{}", kind.as_str(), hit.name),
                        name: hit.name,
                        address: None,
                    },
                });
            }
            Ok(())
        };
        fetch(text, false)?;
        if !query.raw_names {
            // A name can also match through its readable form. A
            // demangler changes only Swift names (`$s…`, `_$s…`) and
            // Itanium C++ names (`_Z…`, `__Z…`), and each of those holds
            // one of these markers.
            fetch("$s", true)?;
            fetch("_Z", true)?;
        }
    } else {
        // Not a literal the index can match: every name is a candidate.
        if query.wants("function") {
            for function in index.functions_by_name(None, usize::MAX)? {
                if let Some(name) = function.name {
                    out.push(function_candidate(name, function.address));
                }
            }
        }
        every_object_name(store, query, &wanted, &mut out)?;
    }

    // Strings (4): searchable by value when the target image is loaded.
    if let Some(image) = image.filter(|_| query.wants("string")) {
        for string in index.strings(None, None, usize::MAX)? {
            out.extend(string_candidate(
                image,
                format!("string:{:#x}", string.address),
                string.address,
                string.len as usize,
            ));
        }
    }

    // Comments (5) and tags (6).
    if query.wants_annotation("comment") || query.wants_annotation("tag") {
        for annotation in index.annotations()? {
            out.extend(annotation_candidate(
                query,
                &annotation.kind,
                &annotation.value,
                &annotation.object,
            ));
        }
    }
    Ok(out)
}

fn search_candidates_from_facts(
    store: &StoreHandle,
    query: &SearchQuery<'_>,
    image: Option<&BinaryImage>,
) -> Result<Vec<Candidate>, StoreError> {
    let facts = store.facts()?;
    let mut out = Vec::new();

    // Functions (kind priority 0) from seed summaries.
    for f in function_summaries(store)? {
        if let Some(name) = f.name.filter(|_| query.wants("function")) {
            out.push(function_candidate(name, f.address));
        }
    }
    name_candidates_from_facts(query, &facts, &mut out);

    // Strings (4): searchable by value when the target image is loaded.
    if let Some(image) = image.filter(|_| query.wants("string")) {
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
            out.extend(string_candidate(
                image,
                object.as_str().to_string(),
                address,
                len,
            ));
        }
    }

    // Comments (5) and tags (6): the annotation text is the name.
    if query.wants_annotation("comment") || query.wants_annotation("tag") {
        for record in damsel_project::list_annotations(store)? {
            out.extend(annotation_candidate(
                query,
                record.kind.as_str(),
                &record.value,
                record.object_id.as_str(),
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `literal_pattern` names exactly the patterns that `NameMatcher`
    /// compares with a plain, case-sensitive `contains`.
    #[test]
    fn literal_pattern_follows_the_matcher() {
        let names = [
            "main",
            "Main",
            "MAIN",
            "_main_loop",
            "a.b",
            "axb",
            "",
            "straße",
            "STRASSE",
            "é",
        ];
        let cases = [
            CaseMode::Sensitive,
            CaseMode::Insensitive,
            CaseMode::Smart,
            CaseMode::AsciiInsensitive,
        ];
        for pattern in ["main", "Main", "a.b", "", "ß", "É", "m"] {
            for regex in [false, true] {
                for case in cases {
                    let Some(literal) = literal_pattern(pattern, regex, case) else {
                        continue;
                    };
                    assert_eq!(literal, pattern);
                    assert!(!literal.is_empty() && !regex);
                    let matcher = NameMatcher::ranking(pattern, regex, case).unwrap();
                    for name in names {
                        assert_eq!(
                            matcher.is_match(name),
                            name.contains(pattern),
                            "{pattern:?} {case:?} on {name:?}"
                        );
                    }
                }
            }
        }
        // What is not a literal for the index.
        assert_eq!(literal_pattern("main", true, CaseMode::Sensitive), None);
        assert_eq!(literal_pattern("main", false, CaseMode::Insensitive), None);
        assert_eq!(literal_pattern("main", false, CaseMode::Smart), None);
        assert_eq!(literal_pattern("", false, CaseMode::Sensitive), None);
        assert_eq!(
            literal_pattern("Main", false, CaseMode::Smart),
            Some("Main")
        );
        assert_eq!(
            literal_pattern("main", false, CaseMode::Sensitive),
            Some("main")
        );
    }

    #[test]
    fn target_address_reads_the_key_after_the_first_colon() {
        assert_eq!(target_address("function:0x1000"), Some(0x1000));
        assert_eq!(target_address("data:1000"), Some(0x1000));
        assert_eq!(target_address("import:_free"), None);
        assert_eq!(target_address("0x1000"), None);
    }
}
