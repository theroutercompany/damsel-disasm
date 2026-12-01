//! Readable names in the navigation index: stored at build time through
//! a function the caller supplies, searched together with the raw names.

use damsel_project::nav::{self, NameDisplay, NameKind, NavStatus, NotReady};
use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, AnnotationKind,
    Confidence, Create, FactKind, FactProvenance, ObjectId, ProjectId, SourceRecord, StoreHandle,
    TypedStore, open_store, put_annotation, undo_last_annotation,
};
use std::path::Path;
use std::sync::Mutex;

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

const FUNCTIONS: [(u64, &str); 6] = [
    (0x1000, "_Z3fooi"),
    (0x1100, "_Z3barv"),
    (0x1200, "plain_name"),
    (0x1300, "_Zsame"),
    (0x1400, "_Zbroken"),
    (0x1500, "$s4main3fooyyF"),
];

fn project(dir: &Path) -> StoreHandle {
    let db = dir.join("p.damsel").join("project.db");
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bca"),
        name: "nav-display-fixture".to_string(),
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
    for (start, name) in FUNCTIONS {
        let object = format!("function:{start:#x}");
        put(&mut store, source, &object, "seed", "function_starts");
        let seed = format!("symbol_table|name={name}|size=0");
        put(&mut store, source, &object, "seed", &seed);
        let bound = format!("{start:#x}-{:#x}|stop=return", start + 0x80);
        put(&mut store, source, &object, "function_bound", &bound);
    }
    put(
        &mut store,
        source,
        "symbol:_ZN4core3fmtE",
        "symbol",
        "data|0x9000|size=0",
    );
    put(
        &mut store,
        source,
        "import:_free",
        "import",
        "dylib=/usr/lib/libSystem.B.dylib|lazy=0|weak=0",
    );
    put(
        &mut store,
        source,
        "import:__ZdlPv",
        "import",
        "dylib=/usr/lib/libc++.1.dylib|lazy=0|weak=0",
    );
    store.commit_batch().unwrap();
    store
}

/// A stand-in for a demangler. It notes every name it is asked about.
static ASKED: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn readable(name: &str) -> Option<String> {
    ASKED.lock().unwrap().push(name.to_string());
    match name {
        "_Z3fooi" => Some("foo(int)".to_string()),
        "_Z3barv" => Some("bar()".to_string()),
        "_Zsame" => Some("_Zsame".to_string()),
        "$s4main3fooyyF" => Some("main.foo() -> ()".to_string()),
        "_ZN4core3fmtE" => Some("core::fmt".to_string()),
        "__ZdlPv" => Some("operator delete(void*)".to_string()),
        "plain_name" | "_free" => Some("never asked".to_string()),
        _ => None,
    }
}

const SHOWN: NameDisplay<'static> = NameDisplay {
    id: "test-names-1",
    render: &readable,
};

fn display_of(index: &nav::Nav, name: &str) -> Option<String> {
    let rows = index.names(None, None, usize::MAX).unwrap();
    let mut found = rows.into_iter().filter(|row| row.name == name);
    let row = found.next().unwrap_or_else(|| panic!("no name {name}"));
    assert!(found.next().is_none());
    row.display
}

#[test]
fn display_is_stored_where_it_differs() {
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    ASKED.lock().unwrap().clear();
    let index = nav::rebuild_with(&store, &SHOWN).unwrap();
    assert_eq!(display_of(&index, "_Z3fooi").as_deref(), Some("foo(int)"));
    assert_eq!(display_of(&index, "_Z3barv").as_deref(), Some("bar()"));
    assert_eq!(
        display_of(&index, "$s4main3fooyyF").as_deref(),
        Some("main.foo() -> ()")
    );
    assert_eq!(
        display_of(&index, "_ZN4core3fmtE").as_deref(),
        Some("core::fmt")
    );
    assert_eq!(
        display_of(&index, "__ZdlPv").as_deref(),
        Some("operator delete(void*)")
    );
    // The same text back, or nothing: no display.
    assert_eq!(display_of(&index, "_Zsame"), None);
    assert_eq!(display_of(&index, "_Zbroken"), None);
    // Names that cannot be mangled are not asked about.
    assert_eq!(display_of(&index, "plain_name"), None);
    assert_eq!(display_of(&index, "_free"), None);
    let asked = ASKED.lock().unwrap().clone();
    assert!(
        !asked
            .iter()
            .any(|name| name == "plain_name" || name == "_free")
    );
    assert!(asked.iter().any(|name| name == "_Z3fooi"));

    // A build without the function stores none.
    let plain = nav::rebuild(&store).unwrap();
    assert!(
        plain
            .names(None, None, usize::MAX)
            .unwrap()
            .iter()
            .all(|row| row.display.is_none())
    );
}

fn hits(index: &nav::Nav, query: &str) -> Vec<(u8, NameKind, String, Option<String>)> {
    index
        .search_names(query, None, 100)
        .unwrap()
        .into_iter()
        .map(|hit| (hit.rank, hit.kind, hit.name, hit.display))
        .collect()
}

#[test]
fn search_matches_the_raw_name_or_the_display() {
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    let index = nav::rebuild_with(&store, &SHOWN).unwrap();
    let foo = (
        NameKind::Function,
        "_Z3fooi".to_string(),
        Some("foo(int)".to_string()),
    );

    // The display equals the query: rank 0.
    assert_eq!(
        hits(&index, "foo(int)"),
        vec![(0, foo.0, foo.1.clone(), foo.2.clone())]
    );
    // The display starts with it: rank 1. The Swift name contains it.
    assert_eq!(
        hits(&index, "foo("),
        vec![
            (1, foo.0, foo.1.clone(), foo.2.clone()),
            (
                2,
                NameKind::Function,
                "$s4main3fooyyF".to_string(),
                Some("main.foo() -> ()".to_string())
            ),
        ]
    );
    // The better of the two ranks counts: the raw name starts with
    // `_Z3`, the display does not contain it.
    let by_raw = hits(&index, "_Z3");
    assert_eq!(by_raw.len(), 2);
    assert!(by_raw.iter().all(|hit| hit.0 == 1));
    // Shorter than a trigram, found by the scan.
    assert_eq!(
        hits(&index, "r("),
        vec![(
            2,
            NameKind::Function,
            "_Z3barv".to_string(),
            Some("bar()".to_string())
        )]
    );
    // Other kinds: a symbol by its display, an import by its display.
    assert_eq!(hits(&index, "core::fmt")[0].1, NameKind::Symbol);
    assert_eq!(hits(&index, "operator delete")[0].1, NameKind::Import);
    // Case-sensitive, as for raw names.
    assert_eq!(hits(&index, "FOO(INT)"), vec![]);
    // The kind filter and the limit apply to both.
    assert_eq!(
        index
            .search_names("foo", Some(NameKind::Symbol), 100)
            .unwrap(),
        vec![]
    );
    assert_eq!(index.search_names("foo", None, 1).unwrap().len(), 1);

    // The raw search does not look at the display.
    assert_eq!(index.search_names_raw("foo(", None, 100).unwrap(), vec![]);
    assert_eq!(index.search_names_raw("r(", None, 100).unwrap(), vec![]);
    let raw = index.search_names_raw("_Z3fooi", None, 100).unwrap();
    assert_eq!(raw.len(), 1);
    assert_eq!(
        (raw[0].rank, raw[0].name.as_str(), raw[0].display.as_deref()),
        (0, "_Z3fooi", Some("foo(int)"))
    );
    // `fooyyF` is in a raw name only; `foo` is in raw names and displays.
    assert_eq!(index.search_names_raw("foo", None, 100).unwrap().len(), 2);
    assert_eq!(index.search_names("foo", None, 100).unwrap().len(), 2);
    assert_eq!(index.search_names_raw("bar", None, 100).unwrap().len(), 1);
}

#[test]
fn an_index_without_display_searches_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    let (index, _) = nav::open(&store).unwrap();
    for query in ["_Z", "foo", "plain_name", "e", "_free", "zz"] {
        assert_eq!(
            index.search_names(query, None, 100).unwrap(),
            index.search_names_raw(query, None, 100).unwrap(),
            "{query}"
        );
    }
    assert_eq!(hits(&index, "foo(int)"), vec![]);
}

#[test]
fn the_with_forms_want_their_display_the_plain_forms_take_any() {
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    let other = NameDisplay {
        id: "test-names-2",
        render: &readable,
    };

    // Built without display.
    let (_, status) = nav::open(&store).unwrap();
    assert_eq!(status, NavStatus::Rebuilt);
    assert_eq!(
        nav::open_fresh_with(&store, &SHOWN).unwrap().err(),
        Some(NotReady::Stale)
    );
    let (index, status) = nav::open_with(&store, &SHOWN).unwrap();
    assert_eq!(status, NavStatus::Rebuilt);
    assert_eq!(hits(&index, "foo(int)").len(), 1);
    drop(index);

    // Built with it: every form but another display's takes it.
    assert_eq!(nav::open_with(&store, &SHOWN).unwrap().1, NavStatus::Fresh);
    assert!(nav::open_fresh_with(&store, &SHOWN).unwrap().is_ok());
    assert!(
        nav::open_within_with(&store, std::time::Duration::from_secs(5), &SHOWN)
            .unwrap()
            .is_ok()
    );
    let (index, status) = nav::open(&store).unwrap();
    assert_eq!(status, NavStatus::Fresh);
    assert_eq!(hits(&index, "foo(int)").len(), 1);
    drop(index);
    assert!(nav::open_fresh(&store).unwrap().is_ok());
    assert_eq!(
        nav::open_fresh_with(&store, &other).unwrap().err(),
        Some(NotReady::Stale)
    );
    assert_eq!(
        nav::open_with(&store, &other).unwrap().1,
        NavStatus::Rebuilt
    );
    assert_eq!(
        nav::open_fresh_with(&store, &SHOWN).unwrap().err(),
        Some(NotReady::Stale)
    );

    // A plain rebuild drops the display names.
    nav::rebuild(&store).unwrap();
    assert_eq!(
        nav::open_fresh_with(&store, &other).unwrap().err(),
        Some(NotReady::Stale)
    );
    let built = nav::open_within_with(&store, std::time::Duration::from_secs(5), &other)
        .unwrap()
        .expect("built with display");
    assert_eq!(hits(&built, "bar()").len(), 1);
}

#[test]
fn a_rename_by_hand_keeps_the_index_right() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = project(dir.path());
    nav::rebuild_with(&store, &SHOWN).unwrap();
    put_annotation(
        &mut store,
        &ObjectId::parse("function:0x1000").unwrap(),
        AnnotationKind::Rename,
        "my_name",
        "tester",
    )
    .unwrap();
    // Patched in place: the name by hand has no display, and the old one
    // is gone from the search.
    let index = nav::open_fresh_with(&store, &SHOWN)
        .unwrap()
        .expect("patched");
    assert_eq!(
        hits(&index, "my_name"),
        vec![(0, NameKind::Function, "my_name".to_string(), None)]
    );
    assert_eq!(hits(&index, "foo(int)"), vec![]);
    assert_eq!(hits(&index, "_Z3fooi"), vec![]);
    drop(index);
    assert_search_index_matches_names(dir.path());

    // Undone: the name is the mangled one again. Its display cannot be
    // made without the function, so the index must not pass as fresh
    // with the display missing.
    undo_last_annotation(&mut store, "tester").unwrap();
    match nav::open_fresh_with(&store, &SHOWN).unwrap() {
        Ok(index) => assert_eq!(
            hits(&index, "foo(int)"),
            vec![(
                0,
                NameKind::Function,
                "_Z3fooi".to_string(),
                Some("foo(int)".to_string())
            )]
        ),
        Err(reason) => assert_eq!(reason, NotReady::Stale),
    }
    let (index, _) = nav::open_with(&store, &SHOWN).unwrap();
    assert_eq!(hits(&index, "foo(int)").len(), 1);
    assert_eq!(hits(&index, "my_name"), vec![]);
    drop(index);
    assert_search_index_matches_names(dir.path());
}

/// The search index is kept by hand beside the name table; SQLite can
/// compare the two.
fn assert_search_index_matches_names(dir: &Path) {
    let conn = rusqlite::Connection::open(dir.join("p.damsel").join("nav.db")).unwrap();
    conn.execute(
        "INSERT INTO name_fts (name_fts, rank) VALUES ('integrity-check', 1)",
        [],
    )
    .unwrap();
}

#[test]
fn a_display_without_an_id_is_no_display() {
    // An empty id cannot be told from an index built without a function.
    const UNNAMED: NameDisplay<'static> = NameDisplay {
        id: "",
        render: &readable,
    };
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    let index = nav::rebuild_with(&store, &UNNAMED).unwrap();
    assert_eq!(display_of(&index, "_Z3fooi"), None);
    drop(index);
    let (index, status) = nav::open_with(&store, &UNNAMED).unwrap();
    assert_eq!(status, NavStatus::Fresh);
    assert_eq!(display_of(&index, "_Z3fooi"), None);
}

#[test]
fn a_damaged_index_is_built_again_with_its_display() {
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    drop(nav::rebuild_with(&store, &SHOWN).unwrap());
    let file = dir.path().join("p.damsel").join("nav.db");
    std::fs::write(&file, vec![0x5a; 8192]).unwrap();
    let (index, status) = nav::open_with(&store, &SHOWN).unwrap();
    assert_eq!(status, NavStatus::Rebuilt);
    assert_eq!(display_of(&index, "_Z3fooi"), Some("foo(int)".to_string()));
}

/// Lengths of the names the display function below was asked about.
static ASKED_LENGTHS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

fn readable_whatever(name: &str) -> Option<String> {
    ASKED_LENGTHS.lock().unwrap().push(name.len());
    Some(format!("readable {}", name.len()))
}

#[test]
fn a_name_over_the_length_bound_is_not_given_to_the_display_function() {
    const ANY: NameDisplay<'static> = NameDisplay {
        id: "test-any-1",
        render: &readable_whatever,
    };
    let dir = tempfile::tempdir().unwrap();
    let mut store = project(dir.path());
    let at_bound = format!("_Z{}", "a".repeat(nav::MAX_RENDER_NAME_BYTES - 2));
    let over_bound = format!("_Z{}", "b".repeat(nav::MAX_RENDER_NAME_BYTES - 1));
    for name in [&at_bound, &over_bound] {
        put(
            &mut store,
            1,
            &format!("symbol:{name}"),
            "symbol",
            "data|0x9100|size=0",
        );
    }
    let index = nav::rebuild_with(&store, &ANY).unwrap();
    assert_eq!(
        display_of(&index, &at_bound),
        Some(format!("readable {}", nav::MAX_RENDER_NAME_BYTES))
    );
    assert_eq!(display_of(&index, &over_bound), None);
    let asked = ASKED_LENGTHS.lock().unwrap().clone();
    assert!(asked.contains(&nav::MAX_RENDER_NAME_BYTES));
    assert!(asked.iter().all(|len| *len <= nav::MAX_RENDER_NAME_BYTES));
    // The long name is still found by its raw text.
    assert_eq!(index.search_names(&over_bound, None, 10).unwrap().len(), 1);
}
