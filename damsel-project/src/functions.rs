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
    let mut by_key: BTreeMap<(u64, i64), FunctionSummary> = BTreeMap::new();

    for fact in &facts {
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
    for fact in &facts {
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
    Ok(by_key.into_values().collect())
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
/// - A read error of the index is returned as an error, like
///   [`list_functions`] does; it does not fall back to the facts. Only an
///   index that is missing or does not match the project at
///   [`FunctionLookup::open`] makes the lookups read the facts.
/// - Facts written without an event leave the index fresh: the freshness
///   key of the index is the project's event state, so such facts are not
///   seen by an indexed lookup until the index is built again.
pub struct FunctionLookup<'a> {
    store: &'a crate::StoreHandle,
    nav: Option<crate::nav::Nav>,
    facts: std::cell::OnceCell<Vec<FunctionSummary>>,
}

impl<'a> FunctionLookup<'a> {
    pub fn open(store: &'a crate::StoreHandle) -> Result<Self, StoreError> {
        Ok(Self {
            store,
            nav: crate::nav::open_fresh(store)?.ok(),
            facts: std::cell::OnceCell::new(),
        })
    }

    /// True when the lookups read the navigation index.
    pub fn is_indexed(&self) -> bool {
        self.nav.is_some()
    }

    /// True once a lookup has read the summaries from the facts. A lookup
    /// that the index answers never does; tests observe that.
    #[doc(hidden)]
    pub fn loaded_summaries(&self) -> bool {
        self.facts.get().is_some()
    }

    /// The summaries in the order of [`function_summaries`], read on first
    /// use.
    fn summaries(&self) -> Result<&[FunctionSummary], StoreError> {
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
        if let Some(nav) = &self.nav {
            let start = crate::nav::FunctionCursor {
                address: 0,
                source_id: i64::MIN,
            };
            let first = nav.functions_by_name(Some((name, start)), 1)?;
            return Ok(first
                .into_iter()
                .find(|function| function.name.as_deref() == Some(name))
                .map(|function| function.address));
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
        let mut addresses = Vec::new();
        if let Some(nav) = &self.nav {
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
        }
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
        let Some(nav) = &self.nav else {
            return self.symbol_named_from_summaries(name);
        };
        if nav.other_spellings()? {
            return self.symbol_named_from_summaries(name);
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
        Ok(addresses)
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
        let Some(nav) = &self.nav else {
            let functions = self.summaries()?;
            let after = functions.partition_point(|function| function.address <= address);
            let Some(last) = after.checked_sub(1).map(|index| &functions[index]) else {
                return Ok(None);
            };
            return Ok(self.lowest_source_at(last.address)?.and_then(|source| {
                functions
                    .iter()
                    .find(|function| {
                        function.address == last.address && function.source_id == source
                    })
                    .map(|function| FunctionAt {
                        address: function.address,
                        source_id: function.source_id,
                        name: function.name.clone(),
                        symbol_name: function.symbol_name.clone(),
                    })
            }));
        };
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
        if let Some(nav) = &self.nav {
            let Some(from) = address.checked_add(1) else {
                return Ok(None);
            };
            let first = nav.scan_functions(from..=u64::MAX, 1, |name| name.is_some())?;
            return Ok(first.first().map(|function| function.address));
        }
        Ok(self
            .summaries()?
            .iter()
            .filter(|function| function.name.is_some() && function.address > address)
            .map(|function| function.address)
            .min())
    }

    /// True when a function of any source starts at `address`.
    pub fn exists_at(&self, address: u64) -> Result<bool, StoreError> {
        if let Some(nav) = &self.nav {
            return Ok(nav.function_at(address)?.is_some());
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
