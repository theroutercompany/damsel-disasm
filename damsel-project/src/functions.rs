//! Function summaries: query facade over the `ingest_v1` fact vocabulary
//! (Wave 4 spec §5 seed fusion, read side).
//!
//! Groups every `function:<0xADDR>` object with its seed facts into a
//! deterministic summary. The recovery worker (bounds, blocks, conflicts)
//! extends this in later units; the read model stays fact-derived so the
//! canonical export remains the single source of truth.

use crate::facts::AnalysisFact;
use crate::store::{ProjectStore, StoreError};
use std::collections::BTreeMap;

/// Seed-source tags, mirroring the ingest payload vocabulary.
// Consumers land with the recovery worker + tests; kept as the canonical
// spelling of the fact payload vocabulary.
#[allow(dead_code)]
pub const SEED_SYMBOL_TABLE: &str = "symbol_table";
#[allow(dead_code)]
pub const SEED_FUNCTION_STARTS: &str = "function_starts";
#[allow(dead_code)]
pub const SEED_OBJC_METHOD: &str = "objc_method";
#[allow(dead_code)]
pub const SEED_ENTRY_POINT: &str = "entry_point";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionSummary {
    /// Function address in the owning source's image space.
    pub address: u64,
    /// The source that owns the function. Two sources can each have a
    /// function at one address; each gets its own summary.
    pub source_id: i64,
    /// Best name: from the lexicographically smallest `symbol_table` seed
    /// payload (deterministic when several symbols share an address).
    pub name: Option<String>,
    /// The name from the symbol table alone: what `name` is without a
    /// user rename.
    pub symbol_name: Option<String>,
    /// Seed sources contributing to this function, sorted, deduplicated.
    pub seeds: Vec<String>,
}

impl FunctionSummary {
    /// True when at least one exact-rank seed (symbol table, function
    /// starts, ObjC IMP, entry point) claims this address.
    pub fn is_exact_seed(&self) -> bool {
        !self.seeds.is_empty()
    }
}

/// The address in a `function:` object key, by the rule the navigation
/// index reads keys with, so that both list the same functions.
fn parse_function_address(object_key: &str) -> Option<u64> {
    crate::nav::parse_address(object_key)
}

fn seed_tag(payload: &str) -> &str {
    // Payloads are `<source>|...` — the first segment is the tag.
    payload.split('|').next().unwrap_or(payload)
}

/// The smallest `symbol_table` name among the seed facts of one function.
fn smallest_symbol_name(facts: &[AnalysisFact]) -> Option<&str> {
    let mut best: Option<&str> = None;
    for fact in facts {
        if seed_tag(&fact.payload) != SEED_SYMBOL_TABLE {
            continue;
        }
        if let Some(name) = symbol_name(&fact.payload)
            && best.is_none_or(|current| name < current)
        {
            best = Some(name);
        }
    }
    best
}

fn symbol_name(payload: &str) -> Option<&str> {
    payload
        .split('|')
        .find_map(|part| part.strip_prefix("name="))
}

/// Collect function summaries from stored facts, one per `(source,
/// address)`, sorted by address, then source.
pub fn function_summaries(store: &impl ProjectStore) -> Result<Vec<FunctionSummary>, StoreError> {
    let facts = store.facts_of_kinds(&["seed", crate::annotations::ANNOTATION_FACT_KIND])?;
    Ok(summaries_from_facts(&facts))
}

/// [`function_summaries`] of facts already read: the seed and annotation
/// facts among `facts` in the store's order; facts of other kinds are
/// ignored.
fn summaries_from_facts(facts: &[AnalysisFact]) -> Vec<FunctionSummary> {
    let mut by_key: BTreeMap<(u64, i64), FunctionSummary> = BTreeMap::new();

    for fact in facts {
        if fact.kind.as_str() != "seed" {
            continue;
        }
        let Some(object) = &fact.object_id else {
            continue;
        };
        if object.kind() != "function" {
            continue;
        }
        let Some(address) = parse_function_address(object.key()) else {
            continue;
        };
        let entry = by_key
            .entry((address, fact.source_id))
            .or_insert_with(|| FunctionSummary {
                address,
                source_id: fact.source_id,
                name: None,
                symbol_name: None,
                seeds: Vec::new(),
            });
        let tag = seed_tag(&fact.payload);
        if !entry.seeds.iter().any(|s| s == tag) {
            entry.seeds.push(tag.to_string());
        }
        if tag == SEED_SYMBOL_TABLE {
            if let Some(name) = symbol_name(&fact.payload) {
                let better = entry
                    .name
                    .as_ref()
                    .is_none_or(|current| name < current.as_str());
                if better {
                    entry.name = Some(name.to_string());
                }
            }
        }
    }
    for summary in by_key.values_mut() {
        summary.seeds.sort();
        summary.seeds.dedup();
        summary.symbol_name = summary.name.clone();
    }

    // User renames (`user_v1` annotations) override seed names: every
    // consumer of function summaries — listings, search, exports — sees
    // the renamed function without a separate query path. A rename names
    // the function of the source it is stored on. An annotation lands on
    // the lowest source that has the object, which may know the address
    // without having the function: such a rename names every function at
    // that address that has no rename of its own.
    let mut renamed: std::collections::BTreeSet<(u64, i64)> = Default::default();
    let mut elsewhere: BTreeMap<u64, &str> = BTreeMap::new();
    for fact in facts {
        if !crate::annotations::is_user_annotation(fact) {
            continue;
        }
        let Some(object) = &fact.object_id else {
            continue;
        };
        if object.kind() != "function" {
            continue;
        }
        let Some((crate::annotations::AnnotationKind::Rename, name)) =
            crate::annotations::parse_payload(&fact.payload)
        else {
            continue;
        };
        let Some(address) = parse_function_address(object.key()) else {
            continue;
        };
        if let Some(summary) = by_key.get_mut(&(address, fact.source_id)) {
            summary.name = Some(name.to_string());
            renamed.insert((address, fact.source_id));
        } else {
            elsewhere.insert(address, name);
        }
    }
    for (key, summary) in by_key.iter_mut() {
        if let Some(name) = elsewhere.get(&key.0) {
            if !renamed.contains(key) {
                summary.name = Some(name.to_string());
            }
        }
    }
    by_key.into_values().collect()
}

/// The first `limit` functions whose name `keep` accepts, in the order
/// of [`function_summaries`] (address, then source), as that function's
/// rows would answer. `keep` is asked once per function in that order
/// until the limit is reached; an unnamed function is asked about as
/// `None`.
///
/// `window` is an address window `from..=to`: the functions that start
/// in it and those that start at the highest function start at or before
/// `from`, which is the function `from` itself is in.
///
/// Reads the navigation index when the project has one that matches it
/// ([`crate::nav::open_fresh`]: never builds, writes or waits for one),
/// and the facts otherwise, with the same answer.
pub fn list_functions(
    store: &crate::StoreHandle,
    window: Option<std::ops::RangeInclusive<u64>>,
    limit: usize,
    mut keep: impl FnMut(Option<&str>) -> bool,
) -> Result<Vec<crate::nav::FunctionRow>, StoreError> {
    let widened = |first: Option<u64>| match &window {
        None => 0..=u64::MAX,
        Some(window) => first.unwrap_or(*window.start())..=*window.end(),
    };
    if let Ok(nav) = crate::nav::open_fresh(store)? {
        let first = match &window {
            Some(window) => nav.function_start_at_or_before(*window.start())?,
            None => None,
        };
        return nav.scan_functions(widened(first), limit, keep);
    }
    let functions = function_summaries(store)?;
    let first = window.as_ref().and_then(|window| {
        functions
            .iter()
            .map(|function| function.address)
            .filter(|address| address <= window.start())
            .max()
    });
    let starts = widened(first);
    Ok(functions
        .into_iter()
        .filter(|function| starts.contains(&function.address))
        .filter(|function| keep(function.name.as_deref()))
        .take(limit)
        .map(|function| crate::nav::FunctionRow {
            address: function.address,
            source_id: function.source_id,
            name: function.name,
            seeds: function.seeds,
        })
        .collect())
}

/// The function a lookup found at or before an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionAt {
    pub address: u64,
    /// The source that owns the function.
    pub source_id: i64,
    /// The current name: the user's rename, else the symbol name.
    pub name: Option<String>,
    /// The smallest symbol-table name, whatever the user renamed it to.
    pub symbol_name: Option<String>,
}

/// A function as the decompile window needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionEntry {
    pub address: u64,
    /// The current name; none for a start that only a stored bound names.
    pub name: Option<String>,
    /// The stored `function_bound` payload: the widest of the bounds of
    /// the address, of every source.
    pub bound: Option<String>,
}

/// `(start, end)` of a `function_bound` payload; an empty or reversed
/// range is not a window.
fn bound_range(payload: &str) -> Option<(u64, u64)> {
    crate::FunctionBounds::parse_payload(payload).filter(|(start, end)| end > start)
}

/// Keep `payload` in `best` when its range is wider than the one there; a
/// payload that is no range is as wide as an empty one. Of equal widths the
/// first stays.
fn widest_bound(best: &mut Option<(u64, String)>, payload: &str) {
    let width = bound_range(payload).map_or(0, |(start, end)| end - start);
    if best.as_ref().is_none_or(|(old, _)| width > *old) {
        *best = Some((width, payload.to_string()));
    }
}

/// The address a fact's `function:` object is named by, however it is
/// spelled (`0x` is optional; a `+` sign and upper case digits pass).
fn function_object_address(fact: &AnalysisFact) -> Option<u64> {
    let object = fact.object_id.as_ref().filter(|o| o.kind() == "function")?;
    let key = object.key();
    u64::from_str_radix(key.strip_prefix("0x").unwrap_or(key), 16).ok()
}

/// The end of the code a seed records at `address`: the FDE range of an
/// `eh_frame` seed that starts there, or the size of a `symbol_table`
/// seed.
pub fn seed_extent_end(address: u64, payload: &str) -> Option<u64> {
    let (tag, rest) = payload.split_once('|')?;
    match tag {
        "eh_frame" => bound_range(rest)
            .filter(|(start, _)| *start == address)
            .map(|(_, end)| end),
        SEED_SYMBOL_TABLE => rest
            .split('|')
            .find_map(|part| part.strip_prefix("size="))
            .and_then(|size| size.parse::<u64>().ok())
            .filter(|size| *size > 0)
            .map(|size| address.saturating_add(size)),
        _ => None,
    }
}

/// What a read of the facts gives for the questions of a function window,
/// from one read of the seed, annotation and bound facts.
struct FactState {
    summaries: Vec<FunctionSummary>,
    /// The widest bound payload by function address, of every source.
    bounds: BTreeMap<u64, String>,
    /// The larger seed extent end by function address.
    extents: BTreeMap<u64, u64>,
    /// The annotation facts, for the type annotations.
    annotations: Vec<AnalysisFact>,
}

impl FactState {
    fn read(store: &impl ProjectStore) -> Result<Self, StoreError> {
        let facts = store.facts_of_kinds(&[
            "seed",
            crate::annotations::ANNOTATION_FACT_KIND,
            "function_bound",
        ])?;
        let mut widest: BTreeMap<u64, Option<(u64, String)>> = BTreeMap::new();
        let mut extents: BTreeMap<u64, u64> = BTreeMap::new();
        for fact in &facts {
            let Some(address) = function_object_address(fact) else {
                continue;
            };
            match fact.kind.as_str() {
                "function_bound" => widest_bound(widest.entry(address).or_default(), &fact.payload),
                "seed" => {
                    if let Some(end) = seed_extent_end(address, &fact.payload) {
                        let entry = extents.entry(address).or_insert(end);
                        *entry = (*entry).max(end);
                    }
                }
                _ => {}
            }
        }
        Ok(Self {
            summaries: summaries_from_facts(&facts),
            bounds: widest
                .into_iter()
                .filter_map(|(address, best)| Some((address, best?.1)))
                .collect(),
            extents,
            annotations: facts
                .into_iter()
                .filter(|fact| fact.kind.as_str() == crate::annotations::ANNOTATION_FACT_KIND)
                .collect(),
        })
    }
}

/// Single-function questions about a project, each answered as one read
/// of [`function_summaries`] would answer it, without that read where the
/// navigation index can answer.
///
/// [`FunctionLookup::open`] takes the index when the project has one that
/// matches it ([`crate::nav::open_fresh`]: never builds, writes or waits
/// for one) and holds it for every lookup of the route, so that it is
/// opened once. Without an index each lookup reads the summaries from the
/// facts, once, on first use. Both ways give the same answer; the doc of
/// each lookup states the rule.
///
/// What the answers hold for:
///
/// - The lookups of one request are several reads, not one snapshot. A
///   rename or a rebuild committed between two of them can mix project
///   states in the answers of that request. The answers equal the facts
///   for a project that does not change during the request.
/// - An index that is missing or does not match the project at
///   [`FunctionLookup::open`] makes the lookups read the facts. So does an
///   index that matches and then fails a read (it lost a table, say): an
///   error raised inside an index-backed read, including a narrow read of
///   the facts made as part of it, makes the lookup stop using the index;
///   that lookup and every later one answer from the whole facts, which
///   are read once. An error is returned only when the read of the whole
///   facts fails.
/// - Facts written without an event leave the index fresh: the freshness
///   key of the index is the project's event state, so such facts are not
///   seen by an indexed lookup until the index is built again. No damsel
///   command writes facts that way.
pub struct FunctionLookup<'a> {
    store: &'a crate::StoreHandle,
    nav: Option<crate::nav::Nav>,
    /// Set when a read of the index failed: the lookups use the facts.
    given_up: std::cell::Cell<bool>,
    facts: std::cell::OnceCell<Vec<FunctionSummary>>,
    /// What the questions of a function window read from the facts: the
    /// summaries with the bounds, extents and annotations.
    state: std::cell::OnceCell<FactState>,
    /// Whether the index says the project has an address under another
    /// spelling, once asked.
    spellings: std::cell::Cell<Option<bool>>,
}

impl<'a> FunctionLookup<'a> {
    pub fn open(store: &'a crate::StoreHandle) -> Result<Self, StoreError> {
        Ok(Self {
            store,
            nav: crate::nav::open_fresh(store)?.ok(),
            given_up: std::cell::Cell::new(false),
            facts: std::cell::OnceCell::new(),
            state: std::cell::OnceCell::new(),
            spellings: std::cell::Cell::new(None),
        })
    }

    /// True when the lookups read the navigation index: not when there is
    /// none, nor after a read of it failed.
    pub fn is_indexed(&self) -> bool {
        self.nav.is_some() && !self.given_up.get()
    }

    /// Run `read` on the index and give its answer; None where the lookup
    /// is to read the whole facts: there is no index, or it was given up,
    /// or `read` failed, which gives it up. `read` fails on an error of
    /// the index and also on one of a narrow read of the facts made inside
    /// it. Every lookup reads the index through here, so that none returns
    /// an error of such a read: only the read of the whole facts does.
    fn indexed<T>(
        &self,
        read: impl FnOnce(&crate::nav::Nav) -> Result<T, StoreError>,
    ) -> Option<T> {
        let nav = self.nav.as_ref().filter(|_| !self.given_up.get())?;
        match read(nav) {
            Ok(answer) => Some(answer),
            Err(_) => {
                self.given_up.set(true);
                None
            }
        }
    }

    /// True once a lookup has read the summaries from the facts. A lookup
    /// that the index answers never does; tests observe that.
    #[doc(hidden)]
    pub fn loaded_summaries(&self) -> bool {
        self.facts.get().is_some() || self.state.get().is_some()
    }

    /// The summaries in the order of [`function_summaries`], read on first
    /// use; from the facts of the window questions when those were read.
    fn summaries(&self) -> Result<&[FunctionSummary], StoreError> {
        if let Some(state) = self.state.get() {
            return Ok(&state.summaries);
        }
        if self.facts.get().is_none() {
            let _ = self.facts.set(function_summaries(self.store)?);
        }
        Ok(self.facts.get().map(Vec::as_slice).unwrap_or_default())
    }

    /// The address of the first function, in the order of
    /// [`function_summaries`] (address, then source), whose current name
    /// is `name`. A function of any source counts, also one that another
    /// source's function at the same address hides from
    /// [`FunctionLookup::named_addresses`].
    pub fn first_named(&self, name: &str) -> Result<Option<u64>, StoreError> {
        if let Some(found) = self.indexed(|nav| {
            let start = crate::nav::FunctionCursor {
                address: 0,
                source_id: i64::MIN,
            };
            let first = nav.functions_by_name(Some((name, start)), 1)?;
            Ok(first
                .into_iter()
                .find(|function| function.name.as_deref() == Some(name))
                .map(|function| function.address))
        }) {
            return Ok(found);
        }
        Ok(self
            .summaries()?
            .iter()
            .find(|function| function.name.as_deref() == Some(name))
            .map(|function| function.address))
    }

    /// The addresses, ascending and each once, of the functions whose
    /// current name is `name`, when each address is taken as its function
    /// of the lowest source alone: a function of a higher source with the
    /// name does not count where the lowest source's function has another
    /// name or none.
    pub fn named_addresses(&self, name: &str) -> Result<Vec<u64>, StoreError> {
        if let Some(found) = self.indexed(|nav| {
            let mut addresses = Vec::new();
            const PAGE: usize = 64;
            let mut cursor = crate::nav::FunctionCursor {
                address: 0,
                source_id: i64::MIN,
            };
            loop {
                let page = nav.functions_by_name(Some((name, cursor)), PAGE)?;
                for function in &page {
                    if function.name.as_deref() != Some(name) {
                        return Ok(addresses);
                    }
                    cursor = function.cursor();
                    let lowest = nav.function_at(function.address)?;
                    if lowest.is_some_and(|lowest| lowest.source_id == function.source_id) {
                        addresses.push(function.address);
                    }
                }
                if page.len() < PAGE {
                    return Ok(addresses);
                }
            }
        }) {
            return Ok(found);
        }
        let mut addresses = Vec::new();
        for function in self.summaries()? {
            if function.name.as_deref() == Some(name) && addresses.last() != Some(&function.address)
            {
                // The first function of an address is the lowest source's;
                // a later one with the name is skipped by the check below.
                if self.lowest_source_at(function.address)? == Some(function.source_id) {
                    addresses.push(function.address);
                }
            }
        }
        Ok(addresses)
    }

    /// The lowest source with a function at `address`, from the summaries.
    fn lowest_source_at(&self, address: u64) -> Result<Option<i64>, StoreError> {
        let functions = self.summaries()?;
        let first = functions.partition_point(|function| function.address < address);
        Ok(functions
            .get(first)
            .filter(|function| function.address == address)
            .map(|function| function.source_id))
    }

    /// Like [`FunctionLookup::named_addresses`], for the symbol name: the
    /// smallest `symbol_table` name of a function, whatever the user
    /// renamed it to.
    ///
    /// The index holds the current name, which is the symbol name for a
    /// function that no rename reaches. A rename reaches the functions at
    /// its address: the one of its own source, and where that source has
    /// none, every function there without a rename of its own. So the
    /// functions with the symbol name `name` are those with that current
    /// name at an address no rename names, and those at an address a
    /// rename names whose seed facts (an index seek each) say so. Where a
    /// project has an address under another spelling the facts are
    /// read whole instead.
    pub fn symbol_named_addresses(&self, name: &str) -> Result<Vec<u64>, StoreError> {
        if let Some(Some(found)) = self.indexed(|nav| self.symbol_named_from_index(nav, name)) {
            return Ok(found);
        }
        self.symbol_named_from_summaries(name)
    }

    /// The addresses of [`FunctionLookup::symbol_named_addresses`] from
    /// the index; None where the project has another spelling of an
    /// address.
    fn symbol_named_from_index(
        &self,
        nav: &crate::nav::Nav,
        name: &str,
    ) -> Result<Option<Vec<u64>>, StoreError> {
        if nav.other_spellings()? {
            return Ok(None);
        }
        let renamed: std::collections::BTreeSet<u64> =
            nav.renamed_function_addresses()?.into_iter().collect();
        let mut found: std::collections::BTreeSet<(u64, i64)> = Default::default();
        // No rename reaches these: the current name is the symbol name.
        const PAGE: usize = 64;
        let mut cursor = crate::nav::FunctionCursor {
            address: 0,
            source_id: i64::MIN,
        };
        loop {
            let page = nav.functions_by_name(Some((name, cursor)), PAGE)?;
            for function in &page {
                if function.name.as_deref() != Some(name) {
                    break;
                }
                cursor = function.cursor();
                if !renamed.contains(&function.address) {
                    found.insert((function.address, function.source_id));
                }
            }
            if page.len() < PAGE || page.last().is_some_and(|f| f.name.as_deref() != Some(name)) {
                break;
            }
        }
        // A rename names these: their own seed facts say what the symbol is.
        for &address in &renamed {
            for function in nav.scan_functions(address..=address, usize::MAX, |_| true)? {
                let object = crate::ObjectId::new("function", format!("{address:#x}"));
                let facts = self
                    .store
                    .facts_of_object(function.source_id, &object, "seed")?;
                if smallest_symbol_name(&facts) == Some(name) {
                    found.insert((address, function.source_id));
                }
            }
        }
        // Only the function of the lowest source at an address counts.
        let mut addresses = Vec::new();
        for (address, source_id) in found {
            let lowest = nav.function_at(address)?;
            if lowest.is_some_and(|lowest| lowest.source_id == source_id)
                && addresses.last() != Some(&address)
            {
                addresses.push(address);
            }
        }
        Ok(Some(addresses))
    }

    fn symbol_named_from_summaries(&self, name: &str) -> Result<Vec<u64>, StoreError> {
        let mut addresses: Vec<u64> = Vec::new();
        for function in self.summaries()? {
            if function.symbol_name.as_deref() == Some(name)
                && self.lowest_source_at(function.address)? == Some(function.source_id)
                && addresses.last() != Some(&function.address)
            {
                addresses.push(function.address);
            }
        }
        Ok(addresses)
    }

    /// The function that starts last at or before `address`; of the lowest
    /// source where several sources have a function there.
    pub fn at_or_before(&self, address: u64) -> Result<Option<FunctionAt>, StoreError> {
        if let Some(found) = self.indexed(|nav| self.at_or_before_indexed(nav, address)) {
            return Ok(found);
        }
        let functions = self.summaries()?;
        let after = functions.partition_point(|function| function.address <= address);
        let Some(last) = after.checked_sub(1).map(|index| &functions[index]) else {
            return Ok(None);
        };
        Ok(self.lowest_source_at(last.address)?.and_then(|source| {
            functions
                .iter()
                .find(|function| function.address == last.address && function.source_id == source)
                .map(|function| FunctionAt {
                    address: function.address,
                    source_id: function.source_id,
                    name: function.name.clone(),
                    symbol_name: function.symbol_name.clone(),
                })
        }))
    }

    fn at_or_before_indexed(
        &self,
        nav: &crate::nav::Nav,
        address: u64,
    ) -> Result<Option<FunctionAt>, StoreError> {
        let Some(found) = nav.function_at_or_before(address)? else {
            return Ok(None);
        };
        // The index keeps the current name only. Without a name there is
        // no symbol name either; with one, the symbol name is read from
        // the seed facts of that one function, an index seek. Another
        // spelling of an address in the project is not found that way, and
        // the summaries are read instead.
        let symbol_name = match (&found.name, nav.other_spellings()?) {
            (None, _) => None,
            (Some(_), false) => {
                let object = crate::ObjectId::new("function", format!("{:#x}", found.address));
                let facts = self
                    .store
                    .facts_of_object(found.source_id, &object, "seed")?;
                smallest_symbol_name(&facts).map(str::to_string)
            }
            (Some(_), true) => self
                .summaries()?
                .iter()
                .find(|function| {
                    function.address == found.address && function.source_id == found.source_id
                })
                .and_then(|function| function.symbol_name.clone()),
        };
        Ok(Some(FunctionAt {
            address: found.address,
            source_id: found.source_id,
            name: found.name,
            symbol_name,
        }))
    }

    /// The lowest address above `address` where a function with a current
    /// name starts, in any source. A function without a name is not asked
    /// about, with a stored bound or without one.
    pub fn next_named_start_after(&self, address: u64) -> Result<Option<u64>, StoreError> {
        if let Some(found) = self.indexed(|nav| {
            let Some(from) = address.checked_add(1) else {
                return Ok(None);
            };
            let first = nav.scan_functions(from..=u64::MAX, 1, |name| name.is_some())?;
            Ok(first.first().map(|function| function.address))
        }) {
            return Ok(found);
        }
        Ok(self
            .summaries()?
            .iter()
            .filter(|function| function.name.is_some() && function.address > address)
            .map(|function| function.address)
            .min())
    }

    /// The facts of the window questions, read whole on first use, in one
    /// read of the seed, annotation and bound facts.
    fn state(&self) -> Result<&FactState, StoreError> {
        if let Some(state) = self.state.get() {
            return Ok(state);
        }
        let state = FactState::read(self.store)?;
        Ok(self.state.get_or_init(|| state))
    }

    /// [`FunctionLookup::indexed`] for a question about the function at
    /// an address by the key `{:#x}` writes: not when the project has an
    /// address under another spelling, where the facts are read instead.
    fn narrow<T>(&self, read: impl FnOnce(&crate::nav::Nav) -> Result<T, StoreError>) -> Option<T> {
        self.indexed(|nav| {
            let spellings = match self.spellings.get() {
                Some(spellings) => spellings,
                None => {
                    let spellings = nav.other_spellings()?;
                    self.spellings.set(Some(spellings));
                    spellings
                }
            };
            if spellings {
                return Ok(None);
            }
            read(nav).map(Some)
        })
        .flatten()
    }

    /// The stored bound of the function at `address` read from the facts
    /// of that object alone: the widest across sources, the first of equal
    /// widths in the store's order (source, then payload). Some for any
    /// bound fact, also one that is no range.
    fn bound_of(&self, address: u64) -> Result<Option<String>, StoreError> {
        let object = crate::ObjectId::new("function", format!("{address:#x}"));
        let mut best = None;
        for source in self.store.sources_for_object(&object)? {
            for fact in self
                .store
                .facts_of_object(source, &object, "function_bound")?
            {
                widest_bound(&mut best, &fact.payload);
            }
        }
        Ok(best.map(|(_, payload)| payload))
    }

    /// The function that starts at `address`: a function of any source, or
    /// where none does, a stored bound that starts there. A function that
    /// several sources have is the highest source's, as the reader of the
    /// whole facts that preceded this lookup took it.
    ///
    /// The name is the function's current name; the bound is the widest of
    /// those stored for the address, of every source, as
    /// [`FunctionEntry::bound`] says, also where no source has the
    /// function.
    pub fn entry_at(&self, address: u64) -> Result<Option<FunctionEntry>, StoreError> {
        if let Some(found) = self.narrow(|nav| {
            let rows = nav.scan_functions(address..=address, usize::MAX, |_| true)?;
            let bound = self.bound_of(address)?;
            Ok(match rows.last() {
                Some(function) => Some(FunctionEntry {
                    address,
                    name: function.name.clone(),
                    bound,
                }),
                None => bound.map(|bound| FunctionEntry {
                    address,
                    name: None,
                    bound: Some(bound),
                }),
            })
        }) {
            return Ok(found);
        }
        let state = self.state()?;
        let functions = &state.summaries;
        let end = functions.partition_point(|function| function.address <= address);
        let function = end
            .checked_sub(1)
            .map(|index| &functions[index])
            .filter(|function| function.address == address);
        let bound = state.bounds.get(&address).cloned();
        Ok(match function {
            Some(function) => Some(FunctionEntry {
                address,
                name: function.name.clone(),
                bound,
            }),
            None => bound.map(|bound| FunctionEntry {
                address,
                name: None,
                bound: Some(bound),
            }),
        })
    }

    /// The first `limit` functions, in the order of [`function_summaries`]
    /// (address, then source), whose current name is `name`; one per
    /// source where several sources have one at an address.
    pub fn entries_named(
        &self,
        name: &str,
        limit: usize,
    ) -> Result<Vec<FunctionEntry>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        if let Some(found) = self.narrow(|nav| {
            const PAGE: usize = 64;
            let mut entries = Vec::new();
            let mut cursor = crate::nav::FunctionCursor {
                address: 0,
                source_id: i64::MIN,
            };
            'pages: while entries.len() < limit {
                let asked = PAGE.min(limit - entries.len());
                let page = nav.functions_by_name(Some((name, cursor)), asked)?;
                for function in &page {
                    if function.name.as_deref() != Some(name) {
                        break 'pages;
                    }
                    cursor = function.cursor();
                    entries.push(FunctionEntry {
                        address: function.address,
                        name: function.name.clone(),
                        bound: self.bound_of(function.address)?,
                    });
                }
                if page.len() < asked {
                    break;
                }
            }
            Ok(entries)
        }) {
            return Ok(found);
        }
        let state = self.state()?;
        Ok(state
            .summaries
            .iter()
            .filter(|function| function.name.as_deref() == Some(name))
            .take(limit)
            .map(|function| FunctionEntry {
                address: function.address,
                name: function.name.clone(),
                bound: state.bounds.get(&function.address).cloned(),
            })
            .collect())
    }

    /// The lowest address above `address` where a function of any source
    /// starts, or where a function bound is stored for the `function:`
    /// object of that address, a bound that is no range too.
    pub fn next_start_after(&self, address: u64) -> Result<Option<u64>, StoreError> {
        let Some(from) = address.checked_add(1) else {
            return Ok(None);
        };
        if let Some(found) = self.narrow(|nav| {
            let function = nav
                .scan_functions(from..=u64::MAX, 1, |_| true)?
                .first()
                .map(|function| function.address);
            // A bound start that a function does not claim lies below the
            // next function: only that stretch is asked about.
            let below = function.map_or(u64::MAX, |function| function - 1);
            let bound = if from <= below {
                nav.bound_start_in(from..=below, false)?
            } else {
                None
            };
            Ok(function.into_iter().chain(bound).min())
        }) {
            return Ok(found);
        }
        let state = self.state()?;
        let functions = &state.summaries;
        let index = functions.partition_point(|function| function.address <= address);
        let function = functions.get(index).map(|function| function.address);
        let bound = state.bounds.range(from..).next().map(|(start, _)| *start);
        Ok(function.into_iter().chain(bound).min())
    }

    /// The highest address at or below `address` where a function of any
    /// source starts or a function bound is stored, as for
    /// [`FunctionLookup::next_start_after`]: the nearest start whose window
    /// can contain `address`.
    pub fn containing_start(&self, address: u64) -> Result<Option<u64>, StoreError> {
        if let Some(found) = self.narrow(|nav| {
            let function = nav.function_start_at_or_before(address)?;
            // A bound start above that function is one no function claims.
            let above = match function {
                Some(function) => function.checked_add(1),
                None => Some(0),
            };
            let bound = match above {
                Some(above) if above <= address => nav.bound_start_in(above..=address, true)?,
                _ => None,
            };
            Ok(function.into_iter().chain(bound).max())
        }) {
            return Ok(found);
        }
        let state = self.state()?;
        let functions = &state.summaries;
        let function = functions
            .partition_point(|function| function.address <= address)
            .checked_sub(1)
            .map(|index| functions[index].address);
        let bound = state
            .bounds
            .range(..=address)
            .next_back()
            .map(|(start, _)| *start);
        Ok(function.into_iter().chain(bound).max())
    }

    /// The end of the code the seeds record at `address`: the larger of
    /// the ends of the FDE ranges that start there and the sizes of the
    /// symbols there, of every source ([`seed_extent_end`]).
    pub fn seed_extent_end(&self, address: u64) -> Result<Option<u64>, StoreError> {
        if let Some(found) = self.narrow(|_| {
            let object = crate::ObjectId::new("function", format!("{address:#x}"));
            let mut end: Option<u64> = None;
            for source in self.store.sources_for_object(&object)? {
                for fact in self.store.facts_of_object(source, &object, "seed")? {
                    if let Some(found) = seed_extent_end(address, &fact.payload) {
                        end = Some(end.map_or(found, |end| end.max(found)));
                    }
                }
            }
            Ok(end)
        }) {
            return Ok(found);
        }
        Ok(self.state()?.extents.get(&address).copied())
    }

    /// The annotations of kind `tag`, in the order of [`list_annotations`]:
    /// what the project's user types are declared by.
    ///
    /// A fresh index that holds no such annotation says there are none,
    /// and the facts are not read. Otherwise the annotation facts are.
    ///
    /// [`list_annotations`]: crate::list_annotations
    pub fn tag_annotations(&self) -> Result<Vec<crate::AnnotationRecord>, StoreError> {
        use crate::AnnotationKind;
        let tags = |facts: &[AnalysisFact]| -> Vec<crate::AnnotationRecord> {
            crate::annotations::annotations_of_facts(facts)
                .into_iter()
                .filter(|annotation| annotation.kind == AnnotationKind::Tag)
                .collect()
        };
        // Only the check is the index's: the facts it sends on are read
        // by the facts, where an error of theirs is returned.
        if let Some(any) = self.indexed(|nav| nav.has_annotation_of_kind(AnnotationKind::Tag)) {
            if !any {
                return Ok(Vec::new());
            }
            if let Some(state) = self.state.get() {
                return Ok(tags(&state.annotations));
            }
            let facts = self
                .store
                .facts_of_kinds(&[crate::annotations::ANNOTATION_FACT_KIND])?;
            return Ok(tags(&facts));
        }
        Ok(tags(&self.state()?.annotations))
    }

    /// True when a function of any source starts at `address`.
    pub fn exists_at(&self, address: u64) -> Result<bool, StoreError> {
        if let Some(found) = self.indexed(|nav| Ok(nav.function_at(address)?.is_some())) {
            return Ok(found);
        }
        Ok(self
            .summaries()?
            .iter()
            .any(|function| function.address == address))
    }
}

/// Keep only facts relevant to function summaries (used by tests and the
/// upcoming recovery worker).
#[allow(dead_code)]
pub fn seed_facts(facts: &[AnalysisFact]) -> Vec<&AnalysisFact> {
    facts.iter().filter(|f| f.kind.as_str() == "seed").collect()
}
