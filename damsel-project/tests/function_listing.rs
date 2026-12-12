//! `list_functions` answers from the navigation index and from the facts
//! with the rows `function_summaries` gives, windowed, filtered and cut
//! the way the callers did it by hand.

use damsel_project::nav::{self, FunctionRow, NotReady};
use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, AnnotationKind,
    Confidence, Create, FactKind, FactProvenance, ObjectId, ProjectId, SourceRecord, StoreHandle,
    TypedStore, function_summaries, list_functions, open_store, put_annotation,
};
use std::ops::RangeInclusive;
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

/// Two sources. The first has 80 functions from 0x1000, every fifth
/// unnamed, names in mixed case and some outside ASCII, several symbols
/// on some, and four functions above 2^63. The second has functions at
/// some of the same addresses. Two functions are renamed.
fn project(dir: &Path) -> StoreHandle {
    let db = dir.join("p.damsel").join("project.db");
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc9"),
        name: "function-listing-fixture".to_string(),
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
    let first = source(&mut store, "one");
    let second = source(&mut store, "two");
    store.begin_batch().unwrap();
    for i in 0..84u64 {
        let start = if i < 80 {
            0x1000 + i * 0x100
        } else {
            HIGH + i * 0x100
        };
        let object = format!("function:{start:#x}");
        put(&mut store, first, &object, "seed", "function_starts");
        if i % 5 != 4 {
            let name = match i % 4 {
                0 => format!("_Fn_{i:02}"),
                1 => format!("_fn_{i:02}"),
                2 => format!("_ÄRGER_{i:02}"),
                _ => format!("_İstanbul_ß_{i:02}"),
            };
            let payload = format!("symbol_table|name={name}|size=0");
            put(&mut store, first, &object, "seed", &payload);
        }
        if i % 7 == 0 {
            let payload = format!("symbol_table|name=_alias_{i:02}|size=0");
            put(&mut store, first, &object, "seed", &payload);
        }
        if i % 6 == 0 {
            put(&mut store, second, &object, "seed", "entry_point");
            let payload = format!("symbol_table|name=_other_{i:02}|size=0");
            put(&mut store, second, &object, "seed", &payload);
        }
    }
    store.commit_batch().unwrap();
    for (address, name) in [(0x1300u64, "Renamed_By_Hand"), (0x1c00, "fn_second_rename")] {
        put_annotation(
            &mut store,
            &ObjectId::parse(&format!("function:{address:#x}")).unwrap(),
            AnnotationKind::Rename,
            name,
            "tester",
        )
        .unwrap();
    }
    store
}

/// The listing as the routes computed it from every summary.
fn by_hand(
    store: &StoreHandle,
    window: Option<RangeInclusive<u64>>,
    limit: usize,
    keep: &dyn Fn(Option<&str>) -> bool,
) -> Vec<FunctionRow> {
    let functions = function_summaries(store).unwrap();
    let window = window.map(|window| {
        let first = functions
            .iter()
            .map(|f| f.address)
            .filter(|address| address <= window.start())
            .max()
            .unwrap_or(*window.start());
        first..=*window.end()
    });
    functions
        .into_iter()
        .filter(|f| {
            window
                .as_ref()
                .is_none_or(|window| window.contains(&f.address))
        })
        .filter(|f| keep(f.name.as_deref()))
        .take(limit)
        .map(|f| FunctionRow {
            address: f.address,
            source_id: f.source_id,
            name: f.name,
            seeds: f.seeds,
        })
        .collect()
}

type NameTest = Box<dyn Fn(Option<&str>) -> bool>;

/// Every window, test and limit of the sweep; returns how many rows the
/// listings held in all.
fn sweep(store: &StoreHandle) -> usize {
    let windows: Vec<Option<RangeInclusive<u64>>> = vec![
        None,
        Some(0..=u64::MAX),
        Some(0..=0xfff),
        Some(0x1000..=0x1000),
        Some(0x1001..=0x1001),
        Some(0x1280..=0x1c80),
        // An empty window: it ends before it starts.
        Some(RangeInclusive::new(0x1c00, 0x1300)),
        Some(0x5f00..=HIGH),
        Some(HIGH..=u64::MAX),
        Some(HIGH + 80 * 0x100 + 1..=HIGH + 82 * 0x100),
        Some(u64::MAX..=u64::MAX),
        Some(0..=0),
    ];
    let needles = [
        "",
        "_fn_",
        "_FN_",
        "fn",
        "ärger",
        "ÄRGER",
        "i̇stanbul",
        "ß",
        "SS",
        "_1",
        "no such",
        "Hand",
    ];
    let mut rows = 0;
    for window in &windows {
        for limit in [0, 1, 2, 7, 50, 100, usize::MAX] {
            let mut tests: Vec<(String, NameTest)> = vec![
                ("all".into(), Box::new(|_| true)),
                ("none".into(), Box::new(|_| false)),
                ("unnamed".into(), Box::new(|name| name.is_none())),
            ];
            for needle in needles {
                // The functions route: a plain `contains`.
                tests.push((
                    format!("contains {needle:?}"),
                    Box::new(move |name| name.is_some_and(|name| name.contains(needle))),
                ));
                // The search route: both sides in lower case.
                tests.push((
                    format!("lower-case contains {needle:?}"),
                    Box::new(move |name| {
                        name.is_some_and(|name| {
                            name.to_lowercase().contains(&needle.to_lowercase())
                        })
                    }),
                ));
            }
            for (label, keep) in &tests {
                let listed = list_functions(store, window.clone(), limit, keep).unwrap();
                let expected = by_hand(store, window.clone(), limit, keep);
                assert_eq!(listed, expected, "{window:?}, limit {limit}, {label}");
                rows += listed.len();
            }
        }
    }
    rows
}

#[test]
fn a_listing_builds_the_index_and_lists_what_the_summaries_do() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = project(dir.path());
    let nav_file = dir.path().join("p.damsel").join(nav::NAV_FILE);

    // Without an index the listing builds it, and the index answers.
    assert_eq!(
        nav::open_fresh(&store).unwrap().err(),
        Some(NotReady::Missing)
    );
    assert!(sweep(&store) > 1000);
    assert!(nav_file.exists());
    assert!(nav::open_fresh(&store).unwrap().is_ok());

    // With one, the index answers.
    drop(nav::rebuild(&store).unwrap());
    assert!(nav::open_fresh(&store).unwrap().is_ok());
    assert!(sweep(&store) > 1000);

    // A rename patches the index; the listing follows it.
    put_annotation(
        &mut store,
        &ObjectId::parse("function:0x2000").unwrap(),
        AnnotationKind::Rename,
        "_FN_after_the_index",
        "tester",
    )
    .unwrap();
    assert!(nav::open_fresh(&store).unwrap().is_ok());
    assert!(sweep(&store) > 1000);
    let renamed = list_functions(&store, None, usize::MAX, |name| {
        name == Some("_FN_after_the_index")
    })
    .unwrap();
    assert!(!renamed.is_empty());
    assert!(renamed.iter().all(|row| row.address == 0x2000));
}

#[test]
fn the_test_is_asked_in_order_and_no_further_than_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    for indexed in [false, true] {
        if indexed {
            drop(nav::rebuild(&store).unwrap());
        }
        let mut asked = 0usize;
        let listed = list_functions(&store, None, 3, |_| {
            asked += 1;
            true
        })
        .unwrap();
        assert_eq!(listed.len(), 3);
        if indexed {
            // The index stops reading at the limit.
            assert_eq!(asked, 3);
        }
        let mut asked = 0usize;
        assert!(
            list_functions(&store, None, 0, |_| {
                asked += 1;
                true
            })
            .unwrap()
            .is_empty()
        );
        assert_eq!(asked, 0);
    }
}

/// Functions whose facts are spelled in ways the analyzer does not write:
/// an empty seed tag, a seed tag with a comma, the same tag twice, and
/// object keys that are not `0x` plus hex digits.
#[test]
fn odd_seed_tags_and_keys_list_the_same_from_the_facts_and_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("p.damsel").join("project.db");
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc9"),
        name: "odd-facts".to_string(),
        analyzer_version: "0.1.0".to_string(),
    };
    let mut store = open_store(&db, Create::New, &meta).unwrap();
    let source = store
        .add_source(SourceRecord {
            source_id: 0,
            kind: AnalysisSourceKind::MachOImage,
            label: Some("bin".to_string()),
            content_hash: Some("abc".to_string()),
            parent_source_id: None,
            address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
        })
        .unwrap();
    store.begin_batch().unwrap();
    for (object, payload) in [
        ("function:0x1000", "|x"),
        ("function:0x1100", "a,b|name=q"),
        ("function:0x1200", ""),
        ("function:0x1200", "function_starts"),
        ("function:0x1300", ",|y"),
        ("function:0x1400", "entry_point"),
        ("function:0x1400", "entry_point|again"),
        ("function:0x1400", "symbol_table|name=_main|size=0"),
        ("function:0x0x30", "function_starts"),
        ("function:0x", "function_starts"),
        ("function:40", "function_starts"),
        ("function:0X50", "function_starts"),
        ("function:+60", "function_starts"),
    ] {
        put(&mut store, source, object, "seed", payload);
    }
    store.commit_batch().unwrap();

    // What the facts give, read from the summaries.
    let from_facts: Vec<FunctionRow> = function_summaries(&store)
        .unwrap()
        .into_iter()
        .map(|function| FunctionRow {
            address: function.address,
            source_id: function.source_id,
            name: function.name,
            seeds: function.seeds,
        })
        .collect();
    assert_eq!(
        nav::open_fresh(&store).unwrap().err(),
        Some(NotReady::Missing)
    );
    drop(nav::rebuild(&store).unwrap());
    assert!(nav::open_fresh(&store).unwrap().is_ok());
    let from_index = list_functions(&store, None, usize::MAX, |_| true).unwrap();
    assert_eq!(from_index, from_facts);

    let seeds_at = |address: u64| -> Vec<&str> {
        let row = from_facts
            .iter()
            .find(|row| row.address == address)
            .unwrap_or_else(|| panic!("no function at {address:#x}"));
        row.seeds.iter().map(String::as_str).collect()
    };
    assert_eq!(seeds_at(0x1000), [""]);
    assert_eq!(seeds_at(0x1100), ["a,b"]);
    assert_eq!(seeds_at(0x1200), ["", "function_starts"]);
    assert_eq!(seeds_at(0x1300), [","]);
    assert_eq!(seeds_at(0x1400), ["entry_point", "symbol_table"]);
    // An address is `0x` once, or bare, then what Rust reads as a hex
    // number (a leading `+` included).
    let addresses: Vec<u64> = from_facts.iter().map(|row| row.address).collect();
    assert_eq!(
        addresses,
        [0x40, 0x60, 0x1000, 0x1100, 0x1200, 0x1300, 0x1400]
    );
}
