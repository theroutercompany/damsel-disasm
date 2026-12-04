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

/// Keep only facts relevant to function summaries (used by tests and the
/// upcoming recovery worker).
#[allow(dead_code)]
pub fn seed_facts(facts: &[AnalysisFact]) -> Vec<&AnalysisFact> {
    facts.iter().filter(|f| f.kind.as_str() == "seed").collect()
}
