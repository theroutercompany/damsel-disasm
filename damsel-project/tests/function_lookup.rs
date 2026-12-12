//! `FunctionLookup` answers single-function questions from the navigation
//! index and from the facts with the same answer, and that answer is what
//! a straightforward read of `function_summaries` gives.

use damsel_project::nav::{self, NotReady};
use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, AnnotationKind,
    Confidence, Create, FactKind, FactProvenance, FunctionBounds, FunctionEntry, FunctionLookup,
    FunctionSummary, ObjectId, ProjectId, ProjectStore, SourceRecord, StoreHandle, TypedStore,
    function_summaries, list_annotations, open_store, put_annotation,
};
use std::collections::BTreeMap;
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

/// A project with two sources and no facts.
fn empty_project(dir: &Path) -> (StoreHandle, i64, i64) {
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
    (store, one, two)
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
    let (mut store, one, two) = empty_project(dir);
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
fn check(store: &StoreHandle) -> usize {
    let lookup = FunctionLookup::open(store).unwrap();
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

    // Without an index the lookup builds it, and the index answers.
    assert_eq!(
        nav::open_fresh(&store).unwrap().err(),
        Some(NotReady::Missing)
    );
    assert!(check(&store) > 100);
    assert!(nav_file.exists());
    assert!(nav::open_fresh(&store).unwrap().is_ok());

    // With one, the index answers.
    drop(nav::rebuild(&store).unwrap());
    assert!(nav::open_fresh(&store).unwrap().is_ok());
    assert!(check(&store) > 100);

    // A rename patches the index; the lookups follow it.
    rename(&mut store, 0x1000, "Renamed_Later");
    assert!(nav::open_fresh(&store).unwrap().is_ok());
    assert!(check(&store) > 100);
    let lookup = FunctionLookup::open(&store).unwrap();
    assert_eq!(lookup.first_named("Renamed_Later").unwrap(), Some(0x1000));
    assert_eq!(lookup.first_named("_alpha").unwrap(), None);
    assert_eq!(
        lookup.symbol_named_addresses("_alpha").unwrap(),
        vec![0x1000]
    );
    drop(lookup);

    // A change the index has not seen makes it stale: the next lookup
    // builds it again, with the new function in it.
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
    assert!(check(&store) > 100);
    assert!(nav::open_fresh(&store).unwrap().is_ok());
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
    assert!(!lookup.loaded_summaries());
    for name in ["_nothing", "_orig", "_clash", "_multi_a", "_dup"] {
        lookup.named_addresses(name).unwrap();
        lookup.symbol_named_addresses(name).unwrap();
        lookup.first_named(name).unwrap();
    }
    lookup.at_or_before(0x1900).unwrap();
    assert!(!lookup.loaded_summaries());

    // Without an index the lookup builds it, and a miss reads no summaries.
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    assert!(nav::open_fresh(&store).unwrap().is_err());
    let lookup = FunctionLookup::open(&store).unwrap();
    lookup.symbol_named_addresses("_nothing").unwrap();
    assert!(!lookup.loaded_summaries());
    assert!(nav::open_fresh(&store).unwrap().is_ok());
}

fn rename_key(store: &mut StoreHandle, key: &str, name: &str) {
    put_annotation(
        store,
        &ObjectId::new("function", key),
        AnnotationKind::Rename,
        name,
        "tester",
    )
    .unwrap();
}

/// `check` on the facts, on a built index, and on that index after
/// `change` patched it; the index must be fresh each time it is read.
fn check_in_every_state(
    dir: &Path,
    mut store: StoreHandle,
    change: impl FnOnce(&mut StoreHandle),
) -> StoreHandle {
    assert!(check(&store) > 20);
    drop(nav::rebuild(&store).unwrap());
    assert!(nav::open_fresh(&store).unwrap().is_ok());
    assert!(check(&store) > 20);
    change(&mut store);
    assert!(
        nav::open_fresh(&store).unwrap().is_ok(),
        "the change patches the index"
    );
    assert!(check(&store) > 20);
    // And the facts of the changed state, with no index.
    std::fs::remove_file(dir.join("p.damsel").join(nav::NAV_FILE)).unwrap();
    assert!(check(&store) > 20);
    store
}

#[test]
fn addresses_under_another_spelling_answer_what_the_summaries_do() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, one, two) = empty_project(dir.path());
    store.begin_batch().unwrap();
    symbol(&mut store, one, 0x10, "_first");
    // The same address as `0x1300` and `0x1e00`, spelled otherwise.
    put(
        &mut store,
        one,
        "function:0x00001300",
        "seed",
        "symbol_table|name=_padded|size=0",
    );
    put(
        &mut store,
        one,
        "function:0x1E00",
        "seed",
        "symbol_table|name=_upper|size=0",
    );
    put(
        &mut store,
        two,
        "function:0x1E00",
        "seed",
        "symbol_table|name=_upper_two|size=0",
    );
    symbol(&mut store, one, 0x1400, "_usual");
    symbol(&mut store, one, 0x1500, "_usual");
    store.commit_batch().unwrap();
    rename(&mut store, 0x1400, "_usual_renamed");
    rename_key(&mut store, "0x00001300", "_padded_renamed");

    let summaries = function_summaries(&store).unwrap();
    assert!(
        summaries
            .iter()
            .any(|function| function.symbol_name.as_deref() == Some("_padded"))
    );
    drop(nav::rebuild(&store).unwrap());
    assert!(
        nav::open_fresh(&store)
            .unwrap()
            .unwrap()
            .other_spellings()
            .unwrap()
    );
    assert!(check(&store) > 50);
    let lookup = FunctionLookup::open(&store).unwrap();
    assert_eq!(
        lookup.symbol_named_addresses("_usual").unwrap(),
        vec![0x1400, 0x1500]
    );
    drop(lookup);

    // A project with other spellings is not patched: a rename leaves the
    // index stale and the facts answer, until it is built again.
    rename(&mut store, 0x1500, "_usual_two");
    assert_eq!(
        nav::open_fresh(&store).unwrap().err(),
        Some(NotReady::Stale)
    );
    assert!(check(&store) > 50);
    drop(nav::rebuild(&store).unwrap());
    assert!(
        nav::open_fresh(&store)
            .unwrap()
            .unwrap()
            .other_spellings()
            .unwrap()
    );
    assert!(check(&store) > 50);
}

#[test]
fn more_than_a_page_of_functions_with_one_name() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, one, two) = empty_project(dir.path());
    store.begin_batch().unwrap();
    const COUNT: u64 = 150;
    for i in 0..COUNT {
        let address = 0x1_0000 + i * 0x10;
        if i % 10 == 0 {
            // The lowest source has another name: the function of the
            // second source with the name does not count.
            symbol(&mut store, one, address, "_solo");
            symbol(&mut store, two, address, "_many");
        } else {
            symbol(&mut store, one, address, "_many");
            if i % 3 == 0 {
                symbol(&mut store, two, address, "_many");
            }
        }
    }
    store.commit_batch().unwrap();
    // Some are renamed away and some are renamed to the name.
    for i in (0..COUNT).filter(|i| i % 7 == 0) {
        rename(&mut store, 0x1_0000 + i * 0x10, "_other");
    }
    for i in (0..COUNT).filter(|i| i % 11 == 3) {
        rename(&mut store, 0x1_0000 + i * 0x10, "_many");
    }
    let store = check_in_every_state(dir.path(), store, |store| {
        rename(store, 0x1_0000 + 5 * 0x10, "_many");
        rename(store, 0x1_0000 + 14 * 0x10, "_other");
    });
    // The fixture spans pages of the lookups.
    let lookup = FunctionLookup::open(&store).unwrap();
    assert!(lookup.named_addresses("_many").unwrap().len() > 64);
    assert!(lookup.symbol_named_addresses("_many").unwrap().len() > 64);
    assert!(lookup.named_addresses("_other").unwrap().len() > 10);
}

/// `entries_named` returns the same entries, at most `limit`, from a fresh
/// index and from the facts, for limits around the page size of the index
/// read.
#[test]
fn entries_named_stops_at_the_limit_on_both_paths() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, one, _two) = empty_project(dir.path());
    store.begin_batch().unwrap();
    const COUNT: u64 = 130;
    for i in 0..COUNT {
        symbol(&mut store, one, 0x1_0000 + i * 0x10, "_many");
    }
    for i in 0..10 {
        symbol(&mut store, one, 0x8_0000 + i * 0x10, "_few");
        symbol(&mut store, one, 0x9_0000 + i * 0x10, "_aaa");
    }
    store.commit_batch().unwrap();
    let limits = [0usize, 1, 2, 63, 64, 65, 127, 128, 129, 130, 200];
    let ask = |store: &StoreHandle| {
        let lookup = FunctionLookup::open(store).unwrap();
        let mut answers = Vec::new();
        for name in ["_many", "_few", "_aaa", "_nothing"] {
            for limit in limits {
                let entries = lookup.entries_named(name, limit).unwrap();
                assert!(entries.len() <= limit, "{name} limit {limit}");
                answers.push((name, limit, entries));
            }
        }
        answers
    };
    let facts = ask(&store);
    drop(nav::rebuild(&store).unwrap());
    assert!(nav::open_fresh(&store).unwrap().is_ok());
    let indexed = ask(&store);
    assert_eq!(indexed, facts);
    for limit in limits {
        let expected = limit.min(COUNT as usize);
        let got = indexed
            .iter()
            .find(|(name, l, _)| *name == "_many" && *l == limit)
            .unwrap();
        assert_eq!(got.2.len(), expected, "limit {limit}");
    }
}

#[test]
fn functions_at_the_ends_of_the_address_space() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, one, two) = empty_project(dir.path());
    store.begin_batch().unwrap();
    symbol(&mut store, one, 0, "_zero");
    symbol(&mut store, two, 0, "_zero_two");
    symbol(&mut store, two, 0x100, "_middle");
    symbol(&mut store, one, u64::MAX, "_top");
    symbol(&mut store, two, u64::MAX, "_top_two");
    store.commit_batch().unwrap();
    rename(&mut store, u64::MAX, "_top_renamed");
    let store = check_in_every_state(dir.path(), store, |store| {
        rename(store, 0, "_zero_renamed");
        rename(store, 0x100, "_middle_renamed");
    });
    let lookup = FunctionLookup::open(&store).unwrap();
    assert_eq!(lookup.at_or_before(0).unwrap().unwrap().address, 0);
    assert_eq!(lookup.first_named("_zero_renamed").unwrap(), Some(0));
    assert_eq!(lookup.symbol_named_addresses("_zero").unwrap(), vec![0]);
    assert_eq!(
        lookup.symbol_named_addresses("_top").unwrap(),
        vec![u64::MAX]
    );
    assert_eq!(lookup.next_named_start_after(0).unwrap(), Some(0x100));
    assert_eq!(lookup.next_named_start_after(u64::MAX).unwrap(), None);
}

#[test]
fn undo_and_remove_of_a_rename_patch_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = project(dir.path());
    drop(nav::rebuild(&store).unwrap());
    assert!(check(&store) > 100);

    // A rename, then its undo.
    rename(&mut store, 0x1000, "Renamed_Later");
    assert!(check(&store) > 100);
    let lookup = FunctionLookup::open(&store).unwrap();
    assert_eq!(lookup.first_named("Renamed_Later").unwrap(), Some(0x1000));
    drop(lookup);
    let undone = damsel_project::undo_last_annotation(&mut store, "tester")
        .unwrap()
        .unwrap();
    assert_eq!(undone.value, "Renamed_Later");
    assert!(nav::open_fresh(&store).unwrap().is_ok());
    assert!(check(&store) > 100);
    let lookup = FunctionLookup::open(&store).unwrap();
    assert_eq!(lookup.first_named("Renamed_Later").unwrap(), None);
    assert_eq!(lookup.first_named("_alpha").unwrap(), Some(0x1000));
    drop(lookup);

    // The removal of a rename of the fixture: the symbol name is the name
    // again.
    assert!(
        damsel_project::remove_annotation(
            &mut store,
            &ObjectId::parse("function:0x1600").unwrap(),
            AnnotationKind::Rename,
            "Renamed_By_Hand",
            "tester",
        )
        .unwrap()
    );
    assert!(nav::open_fresh(&store).unwrap().is_ok());
    assert!(check(&store) > 100);
    let lookup = FunctionLookup::open(&store).unwrap();
    assert_eq!(lookup.named_addresses("_orig").unwrap(), vec![0x1600]);
    assert_eq!(
        lookup.named_addresses("Renamed_By_Hand").unwrap(),
        Vec::<u64>::new()
    );
    drop(lookup);

    // Every other rename undone, newest first, each step checked.
    while damsel_project::undo_last_annotation(&mut store, "tester")
        .unwrap()
        .is_some()
    {
        assert!(nav::open_fresh(&store).unwrap().is_ok());
        assert!(check(&store) > 100);
    }
    let lookup = FunctionLookup::open(&store).unwrap();
    assert_eq!(
        lookup.symbol_named_addresses("_clash").unwrap(),
        vec![0x1b00, 0x1c00]
    );
    assert_eq!(
        lookup.named_addresses("_clash").unwrap(),
        vec![0x1b00, 0x1c00]
    );
}

#[test]
fn two_renames_at_one_address_one_per_source() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, one, two) = empty_project(dir.path());
    store.begin_batch().unwrap();
    symbol(&mut store, two, 0x2000, "_two_sym");
    symbol(&mut store, one, 0x3000, "_plain");
    store.commit_batch().unwrap();
    // The rename lands on the source that has the object: the second.
    rename(&mut store, 0x2000, "Renamed_Two");
    // Then the first source gets a function there, and its own rename.
    store.begin_batch().unwrap();
    symbol(&mut store, one, 0x2000, "_one_sym");
    store.commit_batch().unwrap();
    rename(&mut store, 0x2000, "Renamed_One");

    let summaries = function_summaries(&store).unwrap();
    let name_at = |source: i64| {
        summaries
            .iter()
            .find(|f| f.address == 0x2000 && f.source_id == source)
            .map(|f| (f.name.clone(), f.symbol_name.clone()))
    };
    assert_eq!(
        name_at(one),
        Some((Some("Renamed_One".into()), Some("_one_sym".into())))
    );
    assert_eq!(
        name_at(two),
        Some((Some("Renamed_Two".into()), Some("_two_sym".into())))
    );
    let store = check_in_every_state(dir.path(), store, |store| {
        rename(store, 0x3000, "_plain_renamed");
        rename(store, 0x2000, "Renamed_Again");
    });
    let lookup = FunctionLookup::open(&store).unwrap();
    assert_eq!(lookup.first_named("Renamed_Again").unwrap(), Some(0x2000));
}

// ---------------------------------------------------------------------------
// The questions of a function window: bounds, seed extents, the next start
// ---------------------------------------------------------------------------

/// What a reader of the whole facts takes for the window of one function:
/// the summaries, the widest stored bound by address across sources (the
/// first among equals in the store's order), the larger seed extent end by
/// address, and the annotations. This is the reader the lookups replace;
/// the lookups must answer as it does.
struct Whole {
    functions: Vec<FunctionSummary>,
    bounds: BTreeMap<u64, String>,
    extents: BTreeMap<u64, u64>,
}

fn object_address(fact: &AnalysisFact) -> Option<u64> {
    let object = fact.object_id.as_ref().filter(|o| o.kind() == "function")?;
    let key = object.key();
    u64::from_str_radix(key.strip_prefix("0x").unwrap_or(key), 16).ok()
}

fn range_of(payload: &str) -> Option<(u64, u64)> {
    FunctionBounds::parse_payload(payload).filter(|(start, end)| end > start)
}

fn extent_end(address: u64, payload: &str) -> Option<u64> {
    let (tag, rest) = payload.split_once('|')?;
    match tag {
        "eh_frame" => range_of(rest)
            .filter(|(start, _)| *start == address)
            .map(|(_, end)| end),
        "symbol_table" => rest
            .split('|')
            .find_map(|part| part.strip_prefix("size="))
            .and_then(|size| size.parse::<u64>().ok())
            .filter(|size| *size > 0)
            .map(|size| address.saturating_add(size)),
        _ => None,
    }
}

fn whole(store: &StoreHandle) -> Whole {
    let mut widest: BTreeMap<u64, (u64, String)> = BTreeMap::new();
    for fact in store.facts_of_kinds(&["function_bound"]).unwrap() {
        let Some(address) = object_address(&fact) else {
            continue;
        };
        let width = range_of(&fact.payload).map_or(0, |(start, end)| end - start);
        if widest.get(&address).is_none_or(|(old, _)| width > *old) {
            widest.insert(address, (width, fact.payload.clone()));
        }
    }
    let mut extents: BTreeMap<u64, u64> = BTreeMap::new();
    for fact in store.facts_of_kinds(&["seed"]).unwrap() {
        let Some(address) = object_address(&fact) else {
            continue;
        };
        if let Some(end) = extent_end(address, &fact.payload) {
            let entry = extents.entry(address).or_insert(end);
            *entry = (*entry).max(end);
        }
    }
    Whole {
        functions: function_summaries(store).unwrap(),
        bounds: widest
            .into_iter()
            .map(|(address, (_, payload))| (address, payload))
            .collect(),
        extents,
    }
}

impl Whole {
    /// The function that starts at `address`: of several sources the
    /// highest one's name, or a stored bound that starts there.
    fn at(&self, address: u64) -> Option<FunctionEntry> {
        let bound = self.bounds.get(&address).cloned();
        match self.functions.iter().rev().find(|f| f.address == address) {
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
        }
    }

    fn named(&self, name: &str, limit: usize) -> Vec<FunctionEntry> {
        self.functions
            .iter()
            .filter(|f| f.name.as_deref() == Some(name))
            .take(limit)
            .map(|f| FunctionEntry {
                address: f.address,
                name: f.name.clone(),
                bound: self.bounds.get(&f.address).cloned(),
            })
            .collect()
    }

    fn next_start_after(&self, address: u64) -> Option<u64> {
        let function = self
            .functions
            .iter()
            .map(|f| f.address)
            .filter(|a| *a > address)
            .min();
        let bound = self.bounds.keys().copied().filter(|a| *a > address).min();
        function.into_iter().chain(bound).min()
    }

    fn containing_start(&self, address: u64) -> Option<u64> {
        let function = self
            .functions
            .iter()
            .map(|f| f.address)
            .filter(|a| *a <= address)
            .max();
        let bound = self.bounds.keys().copied().filter(|a| *a <= address).max();
        function.into_iter().chain(bound).max()
    }
}

fn bound_fact(store: &mut StoreHandle, source: i64, key: &str, payload: &str) {
    put(
        store,
        source,
        &format!("function:{key}"),
        "function_bound",
        payload,
    );
}

/// Two sources. What each function tests is named in its comment.
fn window_project(dir: &Path) -> StoreHandle {
    let (mut store, one, two) = empty_project(dir);
    store.begin_batch().unwrap();
    // Several bounds of one function: the widest wins, across sources; of
    // equal widths the first in the store's order, which is source one's.
    symbol(&mut store, one, 0x1000, "_widest");
    bound_fact(&mut store, one, "0x1000", "0x1000-0x1010|stop=return");
    bound_fact(&mut store, one, "0x1000", "0x1000-0x1020|stop=return");
    bound_fact(&mut store, two, "0x1000", "0x1000-0x1020|stop=trap");
    // Seed extents: the larger end wins, a symbol size of 0 and an FDE
    // that starts elsewhere count for nothing.
    put(
        &mut store,
        one,
        "function:0x1000",
        "seed",
        "eh_frame|0x1000-0x1030",
    );
    put(
        &mut store,
        two,
        "function:0x1000",
        "seed",
        "symbol_table|name=_widest|size=64",
    );
    symbol(&mut store, one, 0x1080, "_zero_size");
    put(
        &mut store,
        one,
        "function:0x1080",
        "seed",
        "eh_frame|0x1070-0x10a0",
    );
    // Bound starts that no seed claims, in either source.
    bound_fact(&mut store, one, "0x1100", "0x1100-0x1140|stop=return");
    bound_fact(&mut store, two, "0x1200", "0x1200-0x1210|stop=return");
    bound_fact(&mut store, two, "0x1200", "0x1200-0x1280|stop=return");
    // A payload that is no range, an empty range, a reversed one.
    bound_fact(&mut store, one, "0x1180", "garbage");
    bound_fact(&mut store, one, "0x1300", "0x1300-0x1300|stop=return");
    bound_fact(&mut store, two, "0x1310", "0x1330-0x1310|stop=return");
    // A malformed payload is replaced by any range, and kept otherwise.
    bound_fact(&mut store, one, "0x1380", "garbage");
    bound_fact(&mut store, one, "0x1380", "0x1380-0x1388|stop=return");
    // A seeded function without a bound; one with a bound whose payload
    // starts elsewhere; one with a bound on an object that is no function.
    put(
        &mut store,
        one,
        "function:0x1400",
        "seed",
        "function_starts",
    );
    symbol(&mut store, one, 0x1500, "_elsewhere");
    bound_fact(&mut store, one, "0x1500", "0x1510-0x1520|stop=return");
    symbol(&mut store, one, 0x1600, "_block_bound");
    put(
        &mut store,
        one,
        "block:0x1600",
        "function_bound",
        "0x1600-0x1680|stop=return",
    );
    // Two sources, two names at one address.
    symbol(&mut store, one, 0x1700, "_low");
    symbol(&mut store, two, 0x1700, "_high");
    bound_fact(&mut store, two, "0x1700", "0x1700-0x1720|stop=return");
    // Three functions of one name.
    for address in [0x1800, 0x1900, 0x1a00] {
        symbol(&mut store, one, address, "_twin");
    }
    // Starts of every digit count, the end of the address space and 0.
    bound_fact(&mut store, one, "0x0", "0x0-0x8|stop=return");
    symbol(&mut store, one, 0x10, "_tiny");
    bound_fact(&mut store, one, "0xfff", "0xfff-0x1000|stop=return");
    bound_fact(&mut store, one, "0xfffff", "0xfffff-0x100000|stop=return");
    bound_fact(
        &mut store,
        two,
        "0x12345678",
        "0x12345678-0x12345680|stop=return",
    );
    bound_fact(&mut store, one, &format!("{HIGH:#x}"), "garbage");
    bound_fact(
        &mut store,
        one,
        &format!("{:#x}", u64::MAX - 0x10),
        "garbage",
    );
    symbol(&mut store, two, u64::MAX, "_last");
    put(
        &mut store,
        one,
        "function:0x7fffffffffffffff",
        "seed",
        "function_starts",
    );
    bound_fact(
        &mut store,
        one,
        "0x8000000000000000",
        "0x8000000000000000-0x8000000000000010|stop=return",
    );
    store.commit_batch().unwrap();
    rename(&mut store, 0x1700, "Renamed_Window");
    rename(&mut store, 0x1100, "Named_Bound_Only");
    for (object, value) in [
        ("type:struct:S", "struct|S"),
        ("type:bind:fp", "bind|fp"),
        ("function:0x1000", "plain tag"),
    ] {
        put_annotation(
            &mut store,
            &ObjectId::parse(object).unwrap(),
            AnnotationKind::Tag,
            value,
            "tester",
        )
        .unwrap();
    }
    put_annotation(
        &mut store,
        &ObjectId::parse("function:0x1400").unwrap(),
        AnnotationKind::Comment,
        "a comment",
        "tester",
    )
    .unwrap();
    store
}

/// Every window question, asked for every interesting address and name,
/// against what the whole facts give.
fn check_window(store: &StoreHandle, indexed: bool) -> usize {
    let lookup = FunctionLookup::open(store).unwrap();
    let whole = whole(store);
    let mut addresses = vec![
        0,
        1,
        7,
        8,
        0xfff,
        0x1000,
        0xffff,
        0x10_0000,
        0x12345677,
        0x12345678,
        0x7fff_ffff_ffff_ffff,
        0x8000_0000_0000_0000,
        HIGH,
        u64::MAX - 0x11,
        u64::MAX - 0x10,
        u64::MAX - 1,
        u64::MAX,
    ];
    for function in &whole.functions {
        addresses.push(function.address);
    }
    addresses.extend(whole.bounds.keys().copied());
    addresses.extend(whole.extents.keys().copied());
    let near: Vec<u64> = addresses
        .iter()
        .flat_map(|a| [a.saturating_sub(1), a.saturating_add(1)])
        .collect();
    addresses.extend(near);
    addresses.sort_unstable();
    addresses.dedup();
    let mut asked = 0;
    for &address in &addresses {
        assert_eq!(
            lookup.entry_at(address).unwrap(),
            whole.at(address),
            "at {address:#x}"
        );
        assert_eq!(
            lookup.next_start_after(address).unwrap(),
            whole.next_start_after(address),
            "next start after {address:#x}"
        );
        assert_eq!(
            lookup.containing_start(address).unwrap(),
            whole.containing_start(address),
            "containing start of {address:#x}"
        );
        assert_eq!(
            lookup.seed_extent_end(address).unwrap(),
            whole.extents.get(&address).copied(),
            "seed extent at {address:#x}"
        );
        asked += 4;
    }
    let mut names: Vec<String> = ["", "_twin", "_nothing", "_low", "_high", "Renamed_Window"]
        .map(String::from)
        .to_vec();
    names.extend(whole.functions.iter().filter_map(|f| f.name.clone()));
    names.sort();
    names.dedup();
    for name in &names {
        for limit in [1, 2, 5] {
            assert_eq!(
                lookup.entries_named(name, limit).unwrap(),
                whole.named(name, limit),
                "named {name:?} (limit {limit})"
            );
            asked += 1;
        }
    }
    let tags: Vec<_> = list_annotations(store)
        .unwrap()
        .into_iter()
        .filter(|a| a.kind == AnnotationKind::Tag)
        .collect();
    assert!(!tags.is_empty());
    assert_eq!(lookup.tag_annotations().unwrap(), tags);
    // A project the index covers answers without reading the summaries.
    if indexed {
        assert!(!lookup.loaded_summaries(), "the index answered");
    }
    asked + 1
}

#[test]
fn window_questions_answer_what_the_whole_facts_do() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = window_project(dir.path());

    // The fixture holds what it means to test.
    let whole_facts = whole(&store);
    assert_eq!(
        whole_facts.bounds[&0x1000], "0x1000-0x1020|stop=return",
        "the widest bound, the first of two equals"
    );
    assert_eq!(whole_facts.bounds[&0x1380], "0x1380-0x1388|stop=return");
    assert_eq!(whole_facts.bounds[&0x1180], "garbage");
    assert_eq!(whole_facts.extents[&0x1000], 0x1040);
    assert!(!whole_facts.extents.contains_key(&0x1080));
    // The rename names the first source's function; the second source's
    // keeps its symbol, and the highest source answers.
    assert_eq!(
        whole_facts.at(0x1700).unwrap().name.as_deref(),
        Some("_high")
    );
    assert_eq!(whole_facts.named("Renamed_Window", 2)[0].address, 0x1700);

    assert!(check_window(&store, false) > 200);
    drop(nav::rebuild(&store).unwrap());
    assert!(nav::open_fresh(&store).unwrap().is_ok());
    assert!(check_window(&store, true) > 200);

    // A rename patches the index; the answers follow it.
    rename(&mut store, 0x1800, "Renamed_After");
    rename(&mut store, 0x1100, "Renamed_Bound_Only");
    assert!(nav::open_fresh(&store).unwrap().is_ok());
    assert!(check_window(&store, true) > 200);

    // A change the index has not seen makes it stale: the facts answer,
    // with the new source's function and bound in them.
    let nav_file = dir.path().join("p.damsel").join(nav::NAV_FILE);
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
    symbol(&mut store, three, 0x1100, "_late");
    bound_fact(&mut store, three, "0x1180", "0x1180-0x11c0|stop=return");
    assert_eq!(
        nav::open_fresh(&store).unwrap().err(),
        Some(NotReady::Stale)
    );
    assert!(check_window(&store, false) > 200);
    std::fs::remove_file(nav_file).unwrap();
    assert!(check_window(&store, false) > 200);
}

#[test]
fn window_questions_hold_with_addresses_under_another_spelling() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, one, two) = empty_project(dir.path());
    store.begin_batch().unwrap();
    symbol(&mut store, one, 0x1000, "_usual");
    bound_fact(&mut store, one, "0x1000", "0x1000-0x1010|stop=return");
    // The bound of 0x1100 under a padded key, the extent of 0x1200 under
    // an upper-case one, and a bound start that only a padded key names.
    symbol(&mut store, one, 0x1100, "_padded");
    bound_fact(&mut store, one, "0x00001100", "0x1100-0x1180|stop=return");
    put(
        &mut store,
        two,
        "function:0x1200",
        "seed",
        "symbol_table|name=_upper|size=32",
    );
    put(
        &mut store,
        one,
        "function:0x1200",
        "seed",
        "symbol_table|name=_upper|size=16",
    );
    bound_fact(&mut store, one, "0X1200", "0x1200-0x1240|stop=return");
    bound_fact(&mut store, two, "0x00001300", "0x1300-0x1310|stop=return");
    store.commit_batch().unwrap();
    put_annotation(
        &mut store,
        &ObjectId::parse("type:struct:S").unwrap(),
        AnnotationKind::Tag,
        "struct|S",
        "tester",
    )
    .unwrap();

    assert!(check_window(&store, false) > 50);
    drop(nav::rebuild(&store).unwrap());
    let fresh = nav::open_fresh(&store).unwrap().unwrap();
    assert!(fresh.other_spellings().unwrap());
    drop(fresh);
    // The facts are read: the index cannot answer for another spelling.
    let lookup = FunctionLookup::open(&store).unwrap();
    drop(lookup);
    assert!(check_window_with_summaries(&store) > 40);
}

/// `check_window` for a project whose index defers to the facts.
fn check_window_with_summaries(store: &StoreHandle) -> usize {
    let lookup = FunctionLookup::open(store).unwrap();
    let whole = whole(store);
    let mut asked = 0;
    for address in [
        0,
        0xfff,
        0x1000,
        0x1100,
        0x1180,
        0x1200,
        0x1240,
        0x1300,
        0x1310,
        u64::MAX,
    ] {
        assert_eq!(
            lookup.entry_at(address).unwrap(),
            whole.at(address),
            "{address:#x}"
        );
        assert_eq!(
            lookup.next_start_after(address).unwrap(),
            whole.next_start_after(address),
            "{address:#x}"
        );
        assert_eq!(
            lookup.containing_start(address).unwrap(),
            whole.containing_start(address),
            "{address:#x}"
        );
        assert_eq!(
            lookup.seed_extent_end(address).unwrap(),
            whole.extents.get(&address).copied(),
            "{address:#x}"
        );
        asked += 4;
    }
    assert!(lookup.loaded_summaries());
    for name in ["_usual", "_padded", "_upper", "_nothing"] {
        assert_eq!(lookup.entries_named(name, 2).unwrap(), whole.named(name, 2));
        asked += 1;
    }
    asked
}

#[test]
fn a_project_without_tag_annotations_reads_no_annotation_facts() {
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    for indexed in [false, true] {
        if indexed {
            drop(nav::rebuild(&store).unwrap());
        }
        let lookup = FunctionLookup::open(&store).unwrap();
        // The fixture has renames only.
        assert_eq!(lookup.tag_annotations().unwrap(), Vec::new());
        assert!(!lookup.loaded_summaries());
    }
}

/// Damage the index so that its key still matches: drop `table`, or
/// overwrite its root page.
fn damage_index(index: &Path, table: &str, drop_table: bool) {
    let conn = rusqlite::Connection::open(index).unwrap();
    if drop_table {
        conn.execute_batch(&format!("DROP TABLE {table}")).unwrap();
        return;
    }
    let page_size: u64 = conn
        .query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))
        .unwrap() as u64;
    let root: u64 = conn
        .query_row(
            "SELECT rootpage FROM sqlite_master WHERE name = ?1",
            [table],
            |r| r.get::<_, i64>(0),
        )
        .unwrap() as u64;
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
    drop(conn);
    let mut bytes = std::fs::read(index).unwrap();
    let start = ((root - 1) * page_size) as usize;
    bytes[start..start + page_size as usize].fill(0xff);
    std::fs::write(index, bytes).unwrap();
}

/// What the five lookups below answer.
#[allow(clippy::type_complexity)]
fn answers(
    lookup: &FunctionLookup<'_>,
) -> (
    bool,
    Vec<damsel_project::AnnotationRecord>,
    Option<damsel_project::FunctionEntry>,
    Option<u64>,
    Option<damsel_project::FunctionAt>,
) {
    (
        lookup.exists_at(0x10).unwrap(),
        lookup.tag_annotations().unwrap(),
        lookup.entry_at(0x1000).unwrap(),
        lookup.next_start_after(0x1000).unwrap(),
        lookup.at_or_before(0x1000).unwrap(),
    )
}

/// A fresh index that lost one of its tables, or a page of one, is
/// rebuilt by the lookup that hits it, which answers as before from the
/// rebuilt index: no lookup reads the summaries, and the index is fresh
/// afterwards.
fn damaged_index_is_rebuilt_not_scanned(table: &str, drop_table: bool) {
    for make in [project as fn(&Path) -> StoreHandle, window_project] {
        let dir = tempfile::tempdir().unwrap();
        let store = make(dir.path());
        drop(nav::rebuild(&store).unwrap());
        let index = dir.path().join("p.damsel").join(nav::NAV_FILE);
        let expected = answers(&FunctionLookup::open(&store).unwrap());
        damage_index(&index, table, drop_table);

        // The key still matches, so the index is taken at open.
        let lookup = FunctionLookup::open(&store).unwrap();
        assert_eq!(answers(&lookup), expected, "{table}: the answers");
        assert!(!lookup.loaded_summaries(), "{table}: the facts were read");
        drop(lookup);
        assert!(
            matches!(nav::open_fresh(&store), Ok(Ok(_))),
            "{table}: the index is fresh again"
        );
    }
}

#[test]
fn an_index_without_its_function_table_is_rebuilt() {
    damaged_index_is_rebuilt_not_scanned("nav_function", true);
}

#[test]
fn an_index_without_its_annotation_table_is_rebuilt() {
    damaged_index_is_rebuilt_not_scanned("nav_annotation", true);
}

#[test]
fn an_index_without_its_bound_start_table_is_rebuilt() {
    damaged_index_is_rebuilt_not_scanned("nav_bound_start", true);
}

#[test]
fn an_index_with_a_corrupt_function_page_is_rebuilt() {
    damaged_index_is_rebuilt_not_scanned("nav_function", false);
}

/// A read that cannot retry reports damage of the index as an error that
/// names the index and the way to rebuild it, and leaves the index stale,
/// so that the next open builds it. An error of another cause, also a
/// missing table of `project.db`, is given back as it is.
#[test]
fn a_damaged_index_is_reported_naming_the_rebuild_and_left_stale() {
    for drop_table in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let store = project(dir.path());
        drop(nav::rebuild(&store).unwrap());
        let index = dir.path().join("p.damsel").join(nav::NAV_FILE);
        damage_index(&index, "nav_function", drop_table);

        let nav = nav::open_for_reader(&store).unwrap();
        let error = nav.function_count(None).expect_err("the read fails");
        let reported = nav.report(error);
        assert!(
            matches!(&reported, damsel_project::StoreError::IndexDamaged(text)
                if text.contains("navigation index") && text.contains("damsel index --force")),
            "{reported:?}"
        );
        // An error of another cause is not taken for damage of the index.
        let other = rusqlite::Connection::open_in_memory()
            .unwrap()
            .query_row("SELECT 1 FROM missing_table", [], |r| r.get::<_, i64>(0))
            .expect_err("no such table");
        let other = nav.report(damsel_project::StoreError::Sqlite(other));
        assert!(
            matches!(other, damsel_project::StoreError::Sqlite(_)),
            "{other:?}"
        );
        drop(nav);
        assert!(matches!(nav::open_fresh(&store), Ok(Err(_))), "stale");
        let nav = nav::open_for_reader(&store).unwrap();
        assert!(nav.function_count(None).is_ok(), "rebuilt");
    }
}

/// `Resolver::open` rebuilds a damaged index once and answers from it.
#[test]
fn the_resolver_rebuilds_a_damaged_index() {
    for drop_table in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let store = project(dir.path());
        drop(nav::rebuild(&store).unwrap());
        let index = dir.path().join("p.damsel").join(nav::NAV_FILE);
        damage_index(&index, "nav_function", drop_table);
        assert!(nav::resolve::Resolver::open(&store).is_ok());
        assert!(matches!(nav::open_fresh(&store), Ok(Ok(_))));
    }
}
