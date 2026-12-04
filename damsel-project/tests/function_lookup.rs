//! `FunctionLookup` answers single-function questions from the navigation
//! index and from the facts with the same answer, and that answer is what
//! a straightforward read of `function_summaries` gives.

use damsel_project::nav::{self, NotReady};
use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, AnnotationKind,
    Confidence, Create, FactKind, FactProvenance, FunctionLookup, FunctionSummary, ObjectId,
    ProjectId, SourceRecord, StoreHandle, TypedStore, function_summaries, open_store,
    put_annotation,
};
use std::path::Path;

fn put(store: &mut StoreHandle, source_id: i64, object: &str, kind: &str, payload: &str) {
    store
        .put_fact(AnalysisFact {
            source_id,
            object_id: Some(ObjectId::parse(object).unwrap()),
            kind: FactKind::new(kind),
            payload: payload.to_string(),
            confidence: Confidence::Exact,
            provenance: FactProvenance::analyzer("ingest_v1", "0.1.0"),
        })
        .unwrap();
}

const HIGH: u64 = 0xffff_fe00_0700_0000;

fn symbol(store: &mut StoreHandle, source: i64, address: u64, name: &str) {
    let object = format!("function:{address:#x}");
    put(
        store,
        source,
        &object,
        "seed",
        &format!("symbol_table|name={name}|size=0"),
    );
}

fn bound(store: &mut StoreHandle, source: i64, address: u64, end: u64) {
    let object = format!("function:{address:#x}");
    put(
        store,
        source,
        &object,
        "function_bound",
        &format!("{address:#x}-{end:#x}|stop=return"),
    );
}

/// Two sources.
///
/// - `0x10` is the first function, named; `HIGH` and `u64::MAX` are the
///   last two.
/// - `0x800` is named `_dup` in the second source only; `0x1300`, `0x1500`
///   and `0x1400` (second source) are named `_dup` too.
/// - `0x1000` has a name in the first source and none in the second.
/// - `0x1100` has two names, one per source.
/// - `0x1200` is unnamed and has a stored bound; `0x1700` is unnamed
///   without one.
/// - `0x1600` is renamed by hand; `0x1800` is a function of the second
///   source that the first source only knows by its bound, so its rename
///   lands on the first source and names the function of the second.
/// - `0x1900` has several symbols, the smaller name wins.
/// - `0x1a00` is renamed to `_clash` and `0x1b00` has the symbol `_clash`
///   and is renamed away from it: `_clash` is the current name of one
///   function and the old symbol name of another. `0x1c00` has the symbol
///   `_clash` and no rename.
/// - `0x1d00` has several symbols and is renamed: its smaller symbol name
///   is the old one. `0x1e00` has a different symbol in each source and a
///   rename on the first source's function.
fn project(dir: &Path) -> StoreHandle {
    let db = dir.join("p.damsel").join("project.db");
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc9"),
        name: "function-lookup-fixture".to_string(),
        analyzer_version: "0.1.0".to_string(),
    };
    let mut store = open_store(&db, Create::New, &meta).unwrap();
    let source = |store: &mut StoreHandle, label: &str| {
        store
            .add_source(SourceRecord {
                source_id: 0,
                kind: AnalysisSourceKind::MachOImage,
                label: Some(label.to_string()),
                content_hash: Some(label.to_string()),
                parent_source_id: None,
                address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
            })
            .unwrap()
    };
    let one = source(&mut store, "one");
    let two = source(&mut store, "two");
    store.begin_batch().unwrap();

    symbol(&mut store, one, 0x10, "_first");
    symbol(&mut store, two, 0x800, "_dup");
    symbol(&mut store, one, 0x1000, "_alpha");
    put(&mut store, two, "function:0x1000", "seed", "entry_point");
    symbol(&mut store, one, 0x1100, "_beta");
    symbol(&mut store, two, 0x1100, "_gamma");
    put(
        &mut store,
        one,
        "function:0x1200",
        "seed",
        "function_starts",
    );
    bound(&mut store, one, 0x1200, 0x1240);
    symbol(&mut store, one, 0x1300, "_dup");
    symbol(&mut store, two, 0x1400, "_dup");
    symbol(&mut store, one, 0x1500, "_dup");
    symbol(&mut store, one, 0x1600, "_orig");
    put(
        &mut store,
        one,
        "function:0x1700",
        "seed",
        "function_starts",
    );
    symbol(&mut store, two, 0x1800, "_elsewhere");
    bound(&mut store, one, 0x1800, 0x1830);
    symbol(&mut store, one, 0x1900, "_zeta");
    symbol(&mut store, one, 0x1900, "_eta");
    bound(&mut store, one, 0x1900, 0x1980);
    symbol(&mut store, one, 0x1a00, "_old_clash");
    symbol(&mut store, one, 0x1b00, "_clash");
    symbol(&mut store, one, 0x1c00, "_clash");
    symbol(&mut store, one, 0x1d00, "_multi_b");
    symbol(&mut store, one, 0x1d00, "_multi_a");
    symbol(&mut store, one, 0x1e00, "_shared_one");
    symbol(&mut store, two, 0x1e00, "_shared_two");
    symbol(&mut store, one, HIGH, "_high");
    symbol(&mut store, two, u64::MAX, "_last");
    store.commit_batch().unwrap();

    rename(&mut store, 0x1600, "Renamed_By_Hand");
    rename(&mut store, 0x1800, "Named_Elsewhere");
    rename(&mut store, 0x1a00, "_clash");
    rename(&mut store, 0x1b00, "_moved_away");
    rename(&mut store, 0x1d00, "_multi_new");
    rename(&mut store, 0x1e00, "_shared_renamed");
    store
}

fn rename(store: &mut StoreHandle, address: u64, name: &str) {
    put_annotation(
        store,
        &ObjectId::parse(&format!("function:{address:#x}")).unwrap(),
        AnnotationKind::Rename,
        name,
        "tester",
    )
    .unwrap();
}

/// The summaries, one per address (the lowest source's), as the routes
/// that read them whole took them.
fn deduped(summaries: &[FunctionSummary]) -> Vec<&FunctionSummary> {
    let mut seen = std::collections::BTreeSet::new();
    summaries
        .iter()
        .filter(|function| seen.insert(function.address))
        .collect()
}

/// Every lookup, asked for every interesting address and name, against
/// the same rule read straight from the summaries.
fn check(store: &StoreHandle, indexed: bool) -> usize {
    let lookup = FunctionLookup::open(store).unwrap();
    assert_eq!(lookup.is_indexed(), indexed);
    let summaries = function_summaries(store).unwrap();
    let unique = deduped(&summaries);
    let mut asked = 0;

    let mut addresses = vec![
        0,
        1,
        0x0f,
        0x10,
        0x11,
        u64::MAX,
        u64::MAX - 1,
        HIGH - 1,
        HIGH + 1,
    ];
    for function in &summaries {
        addresses.extend([
            function.address.saturating_sub(1),
            function.address,
            function.address.saturating_add(1),
        ]);
    }
    addresses.sort_unstable();
    addresses.dedup();
    for &address in &addresses {
        let at = lookup.at_or_before(address).unwrap();
        let expected = unique
            .iter()
            .rev()
            .find(|function| function.address <= address);
        assert_eq!(
            at.as_ref().map(|at| (
                at.address,
                at.source_id,
                at.name.clone(),
                at.symbol_name.clone()
            )),
            expected.map(|function| (
                function.address,
                function.source_id,
                function.name.clone(),
                function.symbol_name.clone()
            )),
            "at or before {address:#x}"
        );
        let next = summaries
            .iter()
            .filter(|function| function.name.is_some() && function.address > address)
            .map(|function| function.address)
            .min();
        assert_eq!(
            lookup.next_named_start_after(address).unwrap(),
            next,
            "next named start after {address:#x}"
        );
        assert_eq!(
            lookup.exists_at(address).unwrap(),
            summaries.iter().any(|function| function.address == address),
            "exists at {address:#x}"
        );
        asked += 3;
    }

    let mut names: Vec<String> = [
        "",
        "_dup",
        "_nothing",
        "Renamed_By_Hand",
        "_orig",
        "_gamma",
        "_clash",
        "_old_clash",
        "_multi_a",
        "_multi_b",
        "_shared_one",
        "_shared_two",
        "_shared_renamed",
    ]
    .map(String::from)
    .to_vec();
    for function in &summaries {
        names.extend(function.name.clone());
        names.extend(function.symbol_name.clone());
    }
    names.sort();
    names.dedup();
    for name in &names {
        let first = summaries
            .iter()
            .find(|function| function.name.as_deref() == Some(name))
            .map(|function| function.address);
        assert_eq!(lookup.first_named(name).unwrap(), first, "first {name:?}");
        let named: Vec<u64> = unique
            .iter()
            .filter(|function| function.name.as_deref() == Some(name))
            .map(|function| function.address)
            .collect();
        assert_eq!(
            lookup.named_addresses(name).unwrap(),
            named,
            "named {name:?}"
        );
        let by_symbol: Vec<u64> = unique
            .iter()
            .filter(|function| function.symbol_name.as_deref() == Some(name))
            .map(|function| function.address)
            .collect();
        assert_eq!(
            lookup.symbol_named_addresses(name).unwrap(),
            by_symbol,
            "symbol named {name:?}"
        );
        asked += 3;
    }
    asked
}

#[test]
fn the_facts_and_the_index_answer_what_the_summaries_do() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = project(dir.path());
    let nav_file = dir.path().join("p.damsel").join(nav::NAV_FILE);

    // The summaries hold what the fixture means to test.
    let summaries = function_summaries(&store).unwrap();
    let name_at = |address: u64, source: i64| {
        summaries
            .iter()
            .find(|f| f.address == address && f.source_id == source)
            .map(|f| (f.name.clone(), f.symbol_name.clone()))
    };
    assert_eq!(
        name_at(0x1000, 1),
        Some((Some("_alpha".into()), Some("_alpha".into())))
    );
    assert_eq!(name_at(0x1000, 2), Some((None, None)));
    assert_eq!(
        name_at(0x1600, 1),
        Some((Some("Renamed_By_Hand".into()), Some("_orig".into())))
    );
    assert_eq!(
        name_at(0x1800, 2),
        Some((Some("Named_Elsewhere".into()), Some("_elsewhere".into())))
    );
    assert_eq!(name_at(0x1800, 1), None);
    assert_eq!(
        name_at(0x1900, 1),
        Some((Some("_eta".into()), Some("_eta".into())))
    );
    assert_eq!(name_at(0x1200, 1), Some((None, None)));

    // Without an index the facts answer, and no index is made.
    assert_eq!(
        nav::open_fresh(&store).unwrap().err(),
        Some(NotReady::Missing)
    );
    assert!(check(&store, false) > 100);
    assert!(!nav_file.exists());

    // With one, the index answers.
    drop(nav::rebuild(&store).unwrap());
    assert!(nav::open_fresh(&store).unwrap().is_ok());
    assert!(check(&store, true) > 100);

    // A rename patches the index; the lookups follow it.
    rename(&mut store, 0x1000, "Renamed_Later");
    assert!(nav::open_fresh(&store).unwrap().is_ok());
    assert!(check(&store, true) > 100);
    let lookup = FunctionLookup::open(&store).unwrap();
    assert_eq!(lookup.first_named("Renamed_Later").unwrap(), Some(0x1000));
    assert_eq!(lookup.first_named("_alpha").unwrap(), None);
    assert_eq!(
        lookup.symbol_named_addresses("_alpha").unwrap(),
        vec![0x1000]
    );
    drop(lookup);

    // A change the index has not seen makes it stale: the facts answer
    // again, with the new function in them.
    // A new source is an event the index does not hold.
    let three = store
        .add_source(SourceRecord {
            source_id: 0,
            kind: AnalysisSourceKind::MachOImage,
            label: Some("three".to_string()),
            content_hash: Some("three".to_string()),
            parent_source_id: None,
            address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
        })
        .unwrap();
    symbol(&mut store, three, 0x2000, "_new");
    assert_eq!(
        nav::open_fresh(&store).unwrap().err(),
        Some(NotReady::Stale)
    );
    assert!(check(&store, false) > 100);
    let lookup = FunctionLookup::open(&store).unwrap();
    assert_eq!(lookup.first_named("_new").unwrap(), Some(0x2000));
}

#[test]
fn the_rules_hold_on_the_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    for indexed in [false, true] {
        if indexed {
            drop(nav::rebuild(&store).unwrap());
        }
        let lookup = FunctionLookup::open(&store).unwrap();
        assert_eq!(lookup.is_indexed(), indexed);

        // The first function in (address, source) order with the name,
        // whichever source it is in.
        assert_eq!(lookup.first_named("_dup").unwrap(), Some(0x800));
        // A name of the second source's function at an address whose
        // first-source function has another name is no current name of
        // that address.
        assert_eq!(lookup.first_named("_gamma").unwrap(), Some(0x1100));
        assert_eq!(lookup.named_addresses("_gamma").unwrap(), Vec::<u64>::new());
        // Duplicate names list every address once.
        assert_eq!(
            lookup.named_addresses("_dup").unwrap(),
            vec![0x800, 0x1300, 0x1400, 0x1500]
        );
        // The unnamed function has no name to ask for.
        assert_eq!(lookup.first_named("").unwrap(), None);
        // A renamed function is its rename, and its symbol is still its
        // symbol.
        assert_eq!(
            lookup.named_addresses("Renamed_By_Hand").unwrap(),
            vec![0x1600]
        );
        assert_eq!(lookup.named_addresses("_orig").unwrap(), Vec::<u64>::new());
        assert_eq!(
            lookup.symbol_named_addresses("_orig").unwrap(),
            vec![0x1600]
        );
        let at = lookup.at_or_before(0x16ff).unwrap().unwrap();
        assert_eq!(
            (at.address, at.name.as_deref(), at.symbol_name.as_deref()),
            (0x1600, Some("Renamed_By_Hand"), Some("_orig"))
        );
        // The function of the lowest source answers where two share an
        // address, also when it has no name there.
        let at = lookup.at_or_before(0x1000).unwrap().unwrap();
        assert_eq!((at.source_id, at.name.as_deref()), (1, Some("_alpha")));
        // The first and the last function, and addresses outside them.
        assert!(lookup.at_or_before(0x0f).unwrap().is_none());
        assert_eq!(lookup.at_or_before(0x10).unwrap().unwrap().address, 0x10);
        assert_eq!(
            lookup.at_or_before(u64::MAX).unwrap().unwrap().address,
            u64::MAX
        );
        assert_eq!(lookup.next_named_start_after(u64::MAX).unwrap(), None);
        assert_eq!(lookup.next_named_start_after(HIGH).unwrap(), Some(u64::MAX));
        assert_eq!(lookup.next_named_start_after(0).unwrap(), Some(0x10));
        // A function without a name is not a start, with a stored bound
        // or without one.
        assert_eq!(lookup.next_named_start_after(0x1100).unwrap(), Some(0x1300));
        assert_eq!(lookup.next_named_start_after(0x1600).unwrap(), Some(0x1800));
        assert!(lookup.exists_at(0x1200).unwrap());
        assert!(lookup.exists_at(0x1700).unwrap());
        assert!(!lookup.exists_at(0x1701).unwrap());
    }
}

#[test]
fn symbol_names_answer_the_same_from_the_facts_and_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    for indexed in [false, true] {
        if indexed {
            drop(nav::rebuild(&store).unwrap());
        }
        let lookup = FunctionLookup::open(&store).unwrap();
        assert_eq!(lookup.is_indexed(), indexed);
        let symbol = |name: &str| lookup.symbol_named_addresses(name).unwrap();
        let current = |name: &str| lookup.named_addresses(name).unwrap();

        // A renamed function is found by its old symbol name.
        assert_eq!(symbol("_orig"), vec![0x1600]);
        // A rename stored on a source that has no function there names
        // the function of another source; its symbol name stays.
        assert_eq!(symbol("_elsewhere"), vec![0x1800]);
        assert_eq!(current("Named_Elsewhere"), vec![0x1800]);
        // A name that is the current name of two functions and the symbol
        // name of two, one renamed away and one not.
        assert_eq!(current("_clash"), vec![0x1a00, 0x1c00]);
        assert_eq!(symbol("_clash"), vec![0x1b00, 0x1c00]);
        assert_eq!(symbol("_old_clash"), vec![0x1a00]);
        // Of several symbol names the smaller one is the symbol name.
        assert_eq!(symbol("_multi_a"), vec![0x1d00]);
        assert_eq!(symbol("_multi_b"), Vec::<u64>::new());
        assert_eq!(current("_multi_new"), vec![0x1d00]);
        // Two sources with a function at one address: the lowest source's.
        assert_eq!(symbol("_shared_one"), vec![0x1e00]);
        assert_eq!(symbol("_shared_two"), Vec::<u64>::new());
        assert_eq!(symbol("_gamma"), Vec::<u64>::new());
        // A name nobody has.
        assert_eq!(symbol("_nothing"), Vec::<u64>::new());
        assert_eq!(symbol(""), Vec::<u64>::new());
    }
}

#[test]
fn a_name_nobody_has_does_not_read_the_summaries_from_a_fresh_index() {
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    drop(nav::rebuild(&store).unwrap());
    let lookup = FunctionLookup::open(&store).unwrap();
    assert!(lookup.is_indexed());
    assert!(!lookup.loaded_summaries());
    for name in ["_nothing", "_orig", "_clash", "_multi_a", "_dup"] {
        lookup.named_addresses(name).unwrap();
        lookup.symbol_named_addresses(name).unwrap();
        lookup.first_named(name).unwrap();
    }
    lookup.at_or_before(0x1900).unwrap();
    assert!(!lookup.loaded_summaries());

    // Without an index a miss reads them, once.
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    let lookup = FunctionLookup::open(&store).unwrap();
    assert!(!lookup.is_indexed());
    lookup.symbol_named_addresses("_nothing").unwrap();
    assert!(lookup.loaded_summaries());
}
