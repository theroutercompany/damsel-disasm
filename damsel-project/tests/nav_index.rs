//! Navigation index (`nav.db`): the derived index answers what the facts
//! answer, pages by key, follows annotation changes, and is rebuilt when
//! it is missing, stale or damaged.

use damsel_project::nav::{
    self, FunctionCursor, FunctionOrder, NameKind, NavStatus, XrefCursor, XrefTarget,
};
use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, AnnotationKind,
    CallGraph, Confidence, Create, FactKind, FactProvenance, ObjectId, ProjectId, ProjectStore,
    SourceRecord, StoreHandle, TypedStore, function_summaries, list_annotations, open_store,
    put_annotation, remove_annotation, undo_last_annotation,
};
use std::path::{Path, PathBuf};

const HIGH: u64 = 0xffff_fe00_0700_4000;

fn meta() -> AnalysisProjectMeta {
    AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc8"),
        name: "nav-fixture".to_string(),
        analyzer_version: "0.1.0".to_string(),
    }
}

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

/// A project with 40 small functions, one function above 2^63, call and
/// data references, imports, symbols, a section and strings.
fn project(dir: &Path) -> (PathBuf, StoreHandle) {
    let db = dir.join("p.damsel").join("project.db");
    let mut store = open_store(&db, Create::New, &meta()).unwrap();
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
    for i in 0..40u64 {
        let start = 0x1000 + i * 0x100;
        let object = format!("function:{start:#x}");
        put(&mut store, source, &object, "seed", "function_starts");
        if i % 4 != 3 {
            let name = format!(
                "symbol_table|name=_fn_{}_{i:02}|size=0",
                ["alloc", "free", "Alloc"][i as usize % 3]
            );
            put(&mut store, source, &object, "seed", &name);
        }
        if i == 5 {
            put(
                &mut store,
                source,
                &object,
                "seed",
                "symbol_table|name=_a_first_alias|size=0",
            );
        }
        let bound = format!("{start:#x}-{:#x}|stop=return", start + 0x80);
        put(&mut store, source, &object, "function_bound", &bound);
        // Every function calls the next one and the first one.
        let next = 0x1000 + ((i + 1) % 40) * 0x100;
        let site = format!("instruction:{:#x}", start + 4);
        put(
            &mut store,
            source,
            &site,
            "xref",
            &format!("call|to=function:{next:#x}"),
        );
        let site = format!("instruction:{:#x}", start + 8);
        put(&mut store, source, &site, "xref", "call|to=function:0x1000");
        put(&mut store, source, &site, "xref", "stub|to=import:_free");
        put(&mut store, source, &site, "xref", "data|to=data:0x9000");
    }
    // A call site outside every bound, a register target, a high address.
    put(
        &mut store,
        source,
        "instruction:0x10f0",
        "xref",
        "call|to=function:0x1000",
    );
    put(
        &mut store,
        source,
        "instruction:0x1010",
        "xref",
        "indirect_call|to=register:x8",
    );
    let high = format!("function:{HIGH:#x}");
    put(
        &mut store,
        source,
        &high,
        "seed",
        "symbol_table|name=_kernel_entry|size=0",
    );
    put(
        &mut store,
        source,
        &high,
        "function_bound",
        &format!("{HIGH:#x}-{:#x}|stop=return", HIGH + 0x40),
    );
    put(
        &mut store,
        source,
        &format!("instruction:{:#x}", HIGH + 4),
        "xref",
        "call|to=function:0x1000",
    );
    put(
        &mut store,
        source,
        "instruction:0x1104",
        "xref",
        &format!("data|to=data:{HIGH:#x}"),
    );
    put(
        &mut store,
        source,
        "symbol:_fn_alloc_table",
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
        "section:__TEXT,__text",
        "byte_class",
        "Text|0x1000-0x4000|exec=1",
    );
    put(&mut store, source, "string:0x8000", "string", "utf8|len=12");
    put(&mut store, source, "string:0x8010", "string", "utf8|len=5");
    put(
        &mut store,
        source,
        "string:0x8010",
        "string_class",
        "format",
    );
    store.commit_batch().unwrap();
    (db, store)
}

#[test]
fn bundled_sqlite_has_fts5_trigram() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE VIRTUAL TABLE t USING fts5 (name, tokenize = 'trigram');
         INSERT INTO t (rowid, name) VALUES (1, '_malloc_zone'), (2, '_free');",
    )
    .unwrap();
    let hit: i64 = conn
        .query_row("SELECT rowid FROM t WHERE t MATCH '\"lloc\"'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(hit, 1);
}

#[test]
fn functions_match_the_fact_summaries() {
    let dir = tempfile::tempdir().unwrap();
    let (_, store) = project(dir.path());
    let (index, status) = nav::open(&store).unwrap();
    assert_eq!(
        status,
        NavStatus::Rebuilt,
        "the first open builds the index"
    );

    let expected = function_summaries(&store).unwrap();
    assert_eq!(index.function_count(None).unwrap(), expected.len() as u64);

    // Pages of 7 by key reproduce the whole list, in address order,
    // including the function above 2^63 at the end.
    let mut listed = Vec::new();
    let mut after = None;
    loop {
        let page = index.functions(after, None, 7).unwrap();
        if page.is_empty() {
            break;
        }
        assert!(page.len() <= 7);
        after = page.last().map(|f| f.cursor());
        listed.extend(page);
    }
    assert_eq!(listed.len(), expected.len());
    for (got, want) in listed.iter().zip(&expected) {
        assert_eq!(
            (got.address, &got.name, &got.seeds),
            (want.address, &want.name, &want.seeds)
        );
    }
    assert_eq!(listed.last().unwrap().address, HIGH);
    let fifth = index.function_at(0x1500).unwrap().unwrap();
    assert_eq!(
        fifth.name.as_deref(),
        Some("_a_first_alias"),
        "smallest symbol name"
    );
    assert_eq!(fifth.bound.as_deref(), Some("0x1500-0x1580|stop=return"));
    assert_eq!(fifth.size, Some(0x80));

    // Name filter: case-sensitive substring, as the listing has it today.
    let want: Vec<u64> = expected
        .iter()
        .filter(|f| f.name.as_deref().is_some_and(|n| n.contains("alloc")))
        .map(|f| f.address)
        .collect();
    let got: Vec<u64> = index
        .functions(None, Some("alloc"), 1000)
        .unwrap()
        .iter()
        .map(|f| f.address)
        .collect();
    assert!(!want.is_empty());
    assert_eq!(got, want);
    assert_eq!(
        index.function_count(Some("alloc")).unwrap(),
        want.len() as u64
    );
    // Two characters: below the trigram length, same answer by scan.
    assert_eq!(index.function_count(Some("_k")).unwrap(), 1);

    // Name order.
    let by_name = index.functions_by_name(None, 3).unwrap();
    let mut names: Vec<(String, u64)> = expected
        .iter()
        .filter_map(|f| f.name.clone().map(|n| (n, f.address)))
        .collect();
    names.sort();
    let got: Vec<(String, u64)> = by_name
        .iter()
        .map(|f| (f.name.clone().unwrap(), f.address))
        .collect();
    assert_eq!(got, names[..3]);
    let next = index
        .functions_by_name(Some((names[2].0.as_str(), by_name[2].cursor())), 2)
        .unwrap();
    assert_eq!(next[0].name.as_deref(), Some(names[3].0.as_str()));
}

#[test]
fn xrefs_and_call_graph_match_the_facts() {
    let dir = tempfile::tempdir().unwrap();
    let (_, store) = project(dir.path());
    let (index, _) = nav::open(&store).unwrap();
    let facts = store.facts().unwrap();

    // References to an address, as the listing computes them today:
    // (from, kind, target) sorted and deduplicated.
    let mut want: Vec<(u64, String, String)> = facts
        .iter()
        .filter(|f| f.kind.as_str() == "xref")
        .filter_map(|f| {
            let from =
                u64::from_str_radix(f.object_id.as_ref()?.key().trim_start_matches("0x"), 16)
                    .ok()?;
            let (kind, target) = f.payload.split_once("|to=")?;
            target
                .ends_with(":0x1000")
                .then(|| (from, kind.to_string(), target.to_string()))
        })
        .collect();
    want.sort();
    want.dedup();
    assert_eq!(want.len(), 43);
    let target = XrefTarget::Address(0x1000);
    assert_eq!(index.xrefs_to_count(&target, None).unwrap(), 43);
    let mut got = Vec::new();
    let mut after: Option<XrefCursor> = None;
    loop {
        let page = index.xrefs_to(&target, None, after, 10).unwrap();
        if page.is_empty() {
            break;
        }
        after = page.last().map(|x| x.cursor);
        got.extend(page.into_iter().map(|x| (x.from, x.kind, x.target)));
    }
    assert_eq!(got, want);
    assert_eq!(
        got.last().unwrap().0,
        HIGH + 4,
        "a caller above 2^63 sorts last"
    );

    // By kind, by import key, and to a high data address.
    assert_eq!(index.xrefs_to_count(&target, Some("data")).unwrap(), 0);
    assert_eq!(
        index.xrefs_to_count(&target, Some("no_such_kind")).unwrap(),
        0
    );
    let free = XrefTarget::Key("_free".to_string());
    assert_eq!(index.xrefs_to_count(&free, Some("stub")).unwrap(), 40);
    let first = index.xrefs_to(&free, None, None, 1).unwrap();
    assert_eq!(
        (first[0].from, first[0].target.as_str()),
        (0x1008, "import:_free")
    );
    let high = index
        .xrefs_to(&XrefTarget::Address(HIGH), None, None, 10)
        .unwrap();
    assert_eq!(high.len(), 1);
    assert_eq!(high[0].target, format!("data:{HIGH:#x}"));
    assert_eq!(high[0].function, Some(0x1100));

    // From one instruction: ordered by kind, then target.
    let from = index.xrefs_from(0x1008, 0x1008, None, 10).unwrap();
    let got: Vec<(&str, &str)> = from
        .iter()
        .map(|x| (x.kind.as_str(), x.target.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("call", "function:0x1000"),
            ("data", "data:0x9000"),
            ("stub", "import:_free")
        ]
    );
    let register = index.xrefs_from(0x1010, 0x1010, None, 10).unwrap();
    assert_eq!(register[0].target, "register:x8");
    // A window of instructions.
    assert_eq!(
        index.xrefs_from(0x1000, 0x10ff, None, 100).unwrap().len(),
        6
    );

    // Containing function and call graph against the fact-derived graph.
    assert_eq!(index.function_containing(0x1004).unwrap(), Some(0x1000));
    assert_eq!(
        index.function_containing(0x10f0).unwrap(),
        None,
        "between two bounds"
    );
    assert_eq!(index.function_containing(HIGH + 0x3f).unwrap(), Some(HIGH));
    assert_eq!(index.function_containing(0x10).unwrap(), None);
    let graph = CallGraph::from_facts(&facts);
    for function in [0x1000u64, 0x1100, 0x3700, HIGH] {
        assert_eq!(
            index.callers(function).unwrap(),
            graph.callers(function),
            "callers of {function:#x}"
        );
        let callees: Vec<u64> = graph
            .callees(function)
            .into_iter()
            .flatten()
            .copied()
            .collect();
        assert_eq!(
            index.callees(function).unwrap(),
            callees,
            "callees of {function:#x}"
        );
        let row = index.function_at(function).unwrap().unwrap();
        assert_eq!(row.callers, graph.callers(function).len() as u64);
        assert_eq!(row.callees, callees.len() as u64);
    }
}

#[test]
fn strings_and_name_search() {
    let dir = tempfile::tempdir().unwrap();
    let (_, store) = project(dir.path());
    let (index, _) = nav::open(&store).unwrap();

    let strings = index.strings(None, None, 10).unwrap();
    assert_eq!(strings.len(), 2);
    assert_eq!(
        (
            strings[0].address,
            strings[0].len,
            strings[0].class.as_deref()
        ),
        (0x8000, 12, None)
    );
    assert_eq!(
        index.strings(Some(0x8000), None, 10).unwrap()[0].address,
        0x8010
    );
    assert_eq!(index.string_count(Some("format")).unwrap(), 1);

    // Equal, then prefix, then substring; functions before symbols.
    let hits = index.search_names("_free", None, 100).unwrap();
    assert_eq!(
        (hits[0].rank, hits[0].kind, hits[0].name.as_str()),
        (0, NameKind::Import, "_free")
    );
    assert!(
        hits[1..]
            .iter()
            .all(|h| h.rank == 2 && h.kind == NameKind::Function)
    );
    let hits = index.search_names("_fn_alloc", None, 100).unwrap();
    assert!(hits.iter().all(|h| h.rank == 1));
    assert_eq!(hits.last().unwrap().kind, NameKind::Symbol);
    assert_eq!(hits.last().unwrap().address, None);
    assert!(hits[0].address.is_some());
    // Case-sensitive: `Alloc` names do not match `alloc`.
    assert!(hits.iter().all(|h| !h.name.contains("Alloc")));
    let sections = index
        .search_names("__text", Some(NameKind::Section), 10)
        .unwrap();
    assert_eq!(sections.len(), 1);
    assert_eq!(index.search_names("zqxj", None, 10).unwrap(), vec![]);
    assert_eq!(index.search_names("_fn", None, 5).unwrap().len(), 5);
    // A quote in the query is text, not query syntax.
    assert_eq!(index.search_names("a\"b c", None, 10).unwrap(), vec![]);
}

#[test]
fn missing_stale_or_damaged_index_is_rebuilt() {
    let dir = tempfile::tempdir().unwrap();
    let (db, mut store) = project(dir.path());
    let nav_db = db.parent().unwrap().join("nav.db");
    // SQLite reports the store's path with links resolved (the macOS
    // temporary directory is one), so compare resolved directories.
    let reported = nav::nav_path(&store).unwrap();
    assert_eq!(reported.file_name(), nav_db.file_name());
    assert_eq!(
        reported.parent().unwrap().canonicalize().unwrap(),
        nav_db.parent().unwrap().canonicalize().unwrap()
    );

    assert_eq!(nav::open(&store).unwrap().1, NavStatus::Rebuilt);
    assert_eq!(nav::open(&store).unwrap().1, NavStatus::Fresh);

    // Deleted.
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", nav_db.display()));
    }
    let (index, status) = nav::open(&store).unwrap();
    assert_eq!(status, NavStatus::Rebuilt);
    assert_eq!(index.function_count(None).unwrap(), 41);
    drop(index);

    // Not a database.
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", nav_db.display()));
    }
    std::fs::write(
        &nav_db,
        b"this is not a database, it is a text file of some length",
    )
    .unwrap();
    let (index, status) = nav::open(&store).unwrap();
    assert_eq!(status, NavStatus::Rebuilt);
    assert_eq!(index.function_count(None).unwrap(), 41);
    drop(index);

    // Stale: an annotation written inside a batch is not patched in.
    let object = ObjectId::parse("function:0x1000").unwrap();
    store.begin_batch().unwrap();
    put_annotation(
        &mut store,
        &object,
        AnnotationKind::Rename,
        "batch_name",
        "alice",
    )
    .unwrap();
    store.commit_batch().unwrap();
    let (index, status) = nav::open(&store).unwrap();
    assert_eq!(status, NavStatus::Rebuilt);
    assert_eq!(
        index.function_at(0x1000).unwrap().unwrap().name.as_deref(),
        Some("batch_name")
    );
    drop(index);

    // A second handle on the same project sees the same index as fresh.
    let other = open_store(&db, Create::Existing, &meta()).unwrap();
    assert_eq!(nav::open(&other).unwrap().1, NavStatus::Fresh);

    // A forced rebuild, as an analysis run asks for one.
    let index = nav::rebuild(&store).unwrap();
    assert_eq!(index.function_count(None).unwrap(), 41);
}

#[test]
fn annotation_changes_patch_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut store) = project(dir.path());
    drop(nav::open(&store).unwrap());
    let named = ObjectId::parse("function:0x1000").unwrap();
    let unnamed = ObjectId::parse("function:0x1300").unwrap();
    let names = |store: &StoreHandle, query: &str| -> Vec<String> {
        let (index, status) = nav::open(store).unwrap();
        assert_eq!(status, NavStatus::Fresh, "the write patched the index");
        index
            .search_names(query, Some(NameKind::Function), 100)
            .unwrap()
            .into_iter()
            .map(|hit| hit.name)
            .collect()
    };

    put_annotation(
        &mut store,
        &named,
        AnnotationKind::Rename,
        "parse_header",
        "alice",
    )
    .unwrap();
    assert_eq!(names(&store, "parse_header"), vec!["parse_header"]);
    assert_eq!(
        names(&store, "_fn_alloc_00"),
        Vec::<String>::new(),
        "the old name is gone"
    );
    {
        let (index, _) = nav::open(&store).unwrap();
        assert_eq!(
            index.function_at(0x1000).unwrap().unwrap().name.as_deref(),
            Some("parse_header")
        );
        assert_eq!(
            index.functions(None, Some("parse_head"), 10).unwrap().len(),
            1
        );
    }

    // A function without a name gains one, a second rename replaces it.
    put_annotation(
        &mut store,
        &unnamed,
        AnnotationKind::Rename,
        "first_try",
        "alice",
    )
    .unwrap();
    put_annotation(
        &mut store,
        &unnamed,
        AnnotationKind::Rename,
        "second_try",
        "alice",
    )
    .unwrap();
    assert_eq!(names(&store, "first_try"), Vec::<String>::new());
    assert_eq!(names(&store, "second_try"), vec!["second_try"]);

    // Tags and comments reach the annotation list.
    put_annotation(&mut store, &named, AnnotationKind::Tag, "crypto", "alice").unwrap();
    put_annotation(&mut store, &named, AnnotationKind::Tag, "crypto", "bob").unwrap();
    put_annotation(
        &mut store,
        &named,
        AnnotationKind::Comment,
        "checks the header",
        "bob",
    )
    .unwrap();
    let listed = |store: &StoreHandle| -> Vec<(String, String, String, String)> {
        let (index, status) = nav::open(store).unwrap();
        assert_eq!(status, NavStatus::Fresh);
        index
            .annotations()
            .unwrap()
            .into_iter()
            .map(|a| (a.object, a.kind, a.value, a.actor))
            .collect()
    };
    let from_facts = |store: &StoreHandle| -> Vec<(String, String, String, String)> {
        let mut rows: Vec<_> = list_annotations(store)
            .unwrap()
            .into_iter()
            .map(|a| {
                (
                    a.object_id.as_str().to_string(),
                    a.kind.as_str().to_string(),
                    a.value,
                    a.actor,
                )
            })
            .collect();
        rows.sort();
        rows
    };
    assert_eq!(listed(&store).len(), 5);
    assert_eq!(listed(&store), from_facts(&store));

    // Remove and undo.
    assert!(remove_annotation(&mut store, &named, AnnotationKind::Tag, "crypto", "alice").unwrap());
    assert_eq!(listed(&store), from_facts(&store));
    undo_last_annotation(&mut store, "alice").unwrap().unwrap();
    assert_eq!(
        names(&store, "second_try"),
        Vec::<String>::new(),
        "undo removes the rename"
    );
    {
        let (index, _) = nav::open(&store).unwrap();
        assert_eq!(index.function_at(0x1300).unwrap().unwrap().name, None);
    }
    undo_last_annotation(&mut store, "alice").unwrap().unwrap();
    assert_eq!(
        names(&store, "_fn_alloc_00"),
        vec!["_fn_alloc_00"],
        "the seed name is back"
    );
    assert_eq!(listed(&store), from_facts(&store));

    // The patched index equals one built from nothing.
    let patched = {
        let (index, _) = nav::open(&store).unwrap();
        (
            index.functions(None, None, 1000).unwrap(),
            index.search_names("_fn", None, 1000).unwrap(),
        )
    };
    let index = nav::rebuild(&store).unwrap();
    assert_eq!(patched.0, index.functions(None, None, 1000).unwrap());
    assert_eq!(patched.1, index.search_names("_fn", None, 1000).unwrap());
}

#[test]
fn index_stays_out_of_the_project_store() {
    let dir = tempfile::tempdir().unwrap();
    let (db, store) = project(dir.path());
    let export_before = store.export_canonical().unwrap();
    let facts_before = store.facts().unwrap().len();
    drop(nav::open(&store).unwrap());
    assert_eq!(store.export_canonical().unwrap(), export_before);
    assert_eq!(store.facts().unwrap().len(), facts_before);
    drop(store);
    let conn = rusqlite::Connection::open(&db).unwrap();
    let nav_tables: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name LIKE 'nav%' OR name LIKE 'name_fts%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(nav_tables, 0);
}

/// A new index file is switched to WAL by whoever opens it first. SQLite
/// answers "busy" to that switch at once while another connection has the
/// file open, so the open has to wait for it itself.
#[test]
fn concurrent_first_opens_wait_for_a_busy_file() {
    const THREADS: usize = 8;
    for round in 0..80 {
        let dir = tempfile::tempdir().unwrap();
        let (db, store) = project(dir.path());
        drop(store);
        let start = std::sync::Arc::new(std::sync::Barrier::new(THREADS));
        let workers: Vec<_> = (0..THREADS)
            .map(|_| {
                let db = db.clone();
                let start = std::sync::Arc::clone(&start);
                std::thread::spawn(move || {
                    let store = open_store(&db, Create::Existing, &meta()).unwrap();
                    start.wait();
                    nav::open(&store).map(|(index, _)| index.function_count(None).unwrap())
                })
            })
            .collect();
        for worker in workers {
            match worker.join().unwrap() {
                Ok(count) => assert_eq!(count, 41),
                Err(error) => panic!("round {round}: an open failed: {error:?}"),
            }
        }
    }
}

#[test]
fn concurrent_opens_build_once_each_gets_an_index() {
    let dir = tempfile::tempdir().unwrap();
    let (db, store) = project(dir.path());
    drop(store);
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let db = db.clone();
            std::thread::spawn(move || {
                let store = open_store(&db, Create::Existing, &meta()).unwrap();
                let (index, status) = nav::open(&store).unwrap();
                (index.function_count(None).unwrap(), status)
            })
        })
        .collect();
    let results: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
    assert!(results.iter().all(|(count, _)| *count == 41));
    assert_eq!(
        results
            .iter()
            .filter(|(_, status)| *status == NavStatus::Rebuilt)
            .count(),
        1,
        "one builder, the others find it built"
    );
}

fn rename(store: &mut StoreHandle, object: &str, name: &str) {
    put_annotation(
        store,
        &ObjectId::parse(object).unwrap(),
        AnnotationKind::Rename,
        name,
        "tester",
    )
    .unwrap();
}

fn name_at(index: &nav::Nav, address: u64) -> Option<String> {
    index.function_at(address).unwrap().unwrap().name
}

#[test]
fn two_writers_queued_behind_a_build_both_reach_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let (db, store) = project(dir.path());
    drop(nav::open(&store).unwrap());
    let events = |store: &StoreHandle| list_annotations(store).unwrap().len();
    let start = events(&store);

    // Hold the index's write lock, as a build in another process does.
    let lock = rusqlite::Connection::open(db.with_file_name(nav::NAV_FILE)).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    let writers: Vec<_> = [("function:0x1000", "first"), ("function:0x1100", "second")]
        .into_iter()
        .map(|(object, name)| {
            let db = db.clone();
            std::thread::spawn(move || {
                let mut store = open_store(&db, Create::Existing, &meta()).unwrap();
                rename(&mut store, object, name);
            })
        })
        .collect();
    // Both renames commit to the project; both index updates wait.
    for _ in 0..500 {
        if events(&store) == start + 2 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(events(&store), start + 2, "both renames are committed");
    std::thread::sleep(std::time::Duration::from_millis(100));
    lock.execute_batch("COMMIT").unwrap();
    drop(lock);
    for writer in writers {
        writer.join().unwrap();
    }

    // Fresh or rebuilt, the index must hold both names.
    let (index, _) = nav::open(&store).unwrap();
    assert_eq!(name_at(&index, 0x1000).as_deref(), Some("first"));
    assert_eq!(name_at(&index, 0x1100).as_deref(), Some("second"));
}

#[test]
fn bounds_sharing_a_start_use_the_widest_like_the_call_graph() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut store) = project(dir.path());
    let second = store
        .add_source(SourceRecord {
            source_id: 0,
            kind: AnalysisSourceKind::MachOImage,
            label: Some("slice".to_string()),
            content_hash: Some("def".to_string()),
            parent_source_id: None,
            address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
        })
        .unwrap();
    // The same function recovered wider in a second source, with a call
    // in the part only the wider bound covers.
    put(
        &mut store,
        second,
        "function:0x1000",
        "function_bound",
        "0x1000-0x10c0|stop=return",
    );
    put(
        &mut store,
        second,
        "instruction:0x10a0",
        "xref",
        "call|to=function:0x2500",
    );
    let graph = CallGraph::from_facts(&store.facts().unwrap());
    assert!(graph.callers(0x2500).contains(&0x1000));

    let (index, _) = nav::open(&store).unwrap();
    assert_eq!(index.function_containing(0x10a0).unwrap(), Some(0x1000));
    assert_eq!(index.callers(0x2500).unwrap(), graph.callers(0x2500));
    let callees: Vec<u64> = graph.callees(0x1000).unwrap().iter().copied().collect();
    assert_eq!(index.callees(0x1000).unwrap(), callees);
}

#[test]
fn a_build_inside_an_open_batch_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut store) = project(dir.path());
    let (held, _) = nav::open(&store).unwrap();

    store.begin_batch().unwrap();
    // Nothing written yet: the index still matches and opens.
    assert_eq!(nav::open(&store).unwrap().1, NavStatus::Fresh);
    rename(&mut store, "function:0x1000", "ghost");
    // A build now would put uncommitted rows into the shared file.
    assert!(nav::open(&store).is_err());
    assert!(nav::rebuild(&store).is_err());
    assert_eq!(name_at(&held, 0x1000).as_deref(), Some("_fn_alloc_00"));
    store.rollback_batch().unwrap();
    assert_eq!(name_at(&held, 0x1000).as_deref(), Some("_fn_alloc_00"));

    // The next committed write reuses the rolled-back event number.
    rename(&mut store, "function:0x1100", "kept");
    let (index, _) = nav::open(&store).unwrap();
    assert_eq!(name_at(&index, 0x1000).as_deref(), Some("_fn_alloc_00"));
    assert_eq!(name_at(&index, 0x1100).as_deref(), Some("kept"));
}

fn second_source(store: &mut StoreHandle, label: &str) -> i64 {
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
}

#[test]
fn a_function_row_shows_its_sources_widest_bound_whatever_the_order() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut store) = project(dir.path());
    // Source 1 has 0x1000-0x1080 already; a wider bound, then a narrower
    // one, in the same source.
    put(
        &mut store,
        1,
        "function:0x1000",
        "function_bound",
        "0x1000-0x10c0|stop=return",
    );
    put(
        &mut store,
        1,
        "function:0x1000",
        "function_bound",
        "0x1000-0x1040|stop=return",
    );
    // Another source recovers the same start wider still: containment
    // follows it, the row of source 1 keeps its own bound.
    let other = second_source(&mut store, "other");
    put(
        &mut store,
        other,
        "function:0x1000",
        "function_bound",
        "0x1000-0x10f0|stop=return",
    );
    let (index, _) = nav::open(&store).unwrap();
    let row = index.function_at(0x1000).unwrap().unwrap();
    assert_eq!(row.source_id, 1);
    assert_eq!(row.size, Some(0xc0));
    assert_eq!(row.bound.as_deref(), Some("0x1000-0x10c0|stop=return"));
    assert_eq!(index.function_containing(0x10a0).unwrap(), Some(0x1000));
    assert_eq!(index.function_containing(0x10e0).unwrap(), Some(0x1000));
}

#[test]
fn competing_renames_give_the_name_the_summaries_give() {
    // Two actors rename one function, in both orders; the index, patched
    // and rebuilt, names it as `function_summaries` does.
    for order in [["zeta", "alpha"], ["alpha", "zeta"]] {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut store) = project(dir.path());
        drop(nav::open(&store).unwrap());
        let object = ObjectId::parse("function:0x1000").unwrap();
        for (actor, name) in ["alice", "bob"].into_iter().zip(order) {
            put_annotation(&mut store, &object, AnnotationKind::Rename, name, actor).unwrap();
        }
        let want = function_summaries(&store)
            .unwrap()
            .into_iter()
            .find(|f| f.address == 0x1000)
            .unwrap()
            .name;
        let (index, status) = nav::open(&store).unwrap();
        assert_eq!(status, NavStatus::Fresh);
        assert_eq!(name_at(&index, 0x1000), want, "patched, order {order:?}");
        drop(index);
        let rebuilt = nav::rebuild(&store).unwrap();
        assert_eq!(name_at(&rebuilt, 0x1000), want, "rebuilt, order {order:?}");
    }
}

#[test]
fn a_name_on_another_spelling_survives_a_later_patch() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut store) = project(dir.path());
    drop(nav::open(&store).unwrap());
    let spelled = ObjectId::parse("function:0x01000").unwrap();
    put_annotation(
        &mut store,
        &spelled,
        AnnotationKind::Rename,
        "padded",
        "tester",
    )
    .unwrap();
    drop(nav::open(&store).unwrap());
    // A tag through the usual spelling must not lose the rename.
    put_annotation(
        &mut store,
        &ObjectId::parse("function:0x1000").unwrap(),
        AnnotationKind::Tag,
        "hot",
        "tester",
    )
    .unwrap();
    let (index, _) = nav::open(&store).unwrap();
    let patched = name_at(&index, 0x1000);
    drop(index);
    assert_eq!(patched, name_at(&nav::rebuild(&store).unwrap(), 0x1000));
    assert_eq!(patched.as_deref(), Some("padded"));
}

#[test]
fn a_removal_that_retires_no_event_still_makes_the_index_stale() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut store) = project(dir.path());
    // An object only the second source holds, renamed there.
    let later = second_source(&mut store, "later");
    put(
        &mut store,
        later,
        "function:0x9900",
        "seed",
        "function_starts",
    );
    rename(&mut store, "function:0x9900", "old_name");
    // The first source comes to own it too; a second rename lands there
    // and retires the first rename's event, whose fact stays.
    put(&mut store, 1, "function:0x9900", "seed", "function_starts");
    rename(&mut store, "function:0x9900", "new_name");
    drop(nav::rebuild(&store).unwrap());

    let listed = |store: &StoreHandle| -> Vec<(String, String)> {
        let mut rows: Vec<_> = list_annotations(store)
            .unwrap()
            .into_iter()
            .map(|a| (a.object_id.as_str().to_string(), a.value))
            .collect();
        rows.sort();
        rows
    };
    let indexed = |store: &StoreHandle| -> Vec<(String, String)> {
        let (index, _) = nav::open(store).unwrap();
        let mut rows: Vec<_> = index
            .annotations()
            .unwrap()
            .into_iter()
            .map(|a| (a.object, a.value))
            .collect();
        rows.sort();
        rows
    };
    assert_eq!(indexed(&store), listed(&store));
    assert_eq!(listed(&store).len(), 2, "both rename facts exist");

    store.begin_batch().unwrap();
    assert!(
        remove_annotation(
            &mut store,
            &ObjectId::parse("function:0x9900").unwrap(),
            AnnotationKind::Rename,
            "old_name",
            "tester",
        )
        .unwrap()
    );
    store.commit_batch().unwrap();
    assert_eq!(listed(&store).len(), 1);
    assert_eq!(indexed(&store), listed(&store));
}

#[test]
fn a_patch_through_another_spelling_of_the_address_matches_a_rebuild() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut store) = project(dir.path());
    drop(nav::open(&store).unwrap());
    let spelled = ObjectId::parse("function:0x01000").unwrap();
    put_annotation(
        &mut store,
        &spelled,
        AnnotationKind::Rename,
        "padded",
        "tester",
    )
    .unwrap();
    assert!(
        remove_annotation(
            &mut store,
            &spelled,
            AnnotationKind::Rename,
            "padded",
            "tester"
        )
        .unwrap()
    );
    let (index, _) = nav::open(&store).unwrap();
    let patched = name_at(&index, 0x1000);
    drop(index);
    let rebuilt = name_at(&nav::rebuild(&store).unwrap(), 0x1000);
    assert_eq!(patched, rebuilt);
    assert_eq!(rebuilt.as_deref(), Some("_fn_alloc_00"));
}

#[test]
fn a_nul_in_a_name_query_matches_nothing_without_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let (_, store) = project(dir.path());
    let (index, _) = nav::open(&store).unwrap();
    assert!(index.search_names("al\0loc", None, 10).unwrap().is_empty());
    assert!(
        index
            .functions(None, Some("al\0loc"), 10)
            .unwrap()
            .is_empty()
    );
    assert_eq!(index.function_count(Some("al\0loc")).unwrap(), 0);
}

#[test]
fn renames_on_two_spellings_give_the_name_the_summaries_give() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut store) = project(dir.path());
    rename(&mut store, "function:0x1000", "usual");
    rename(&mut store, "function:0x01000", "padded");
    let want = function_summaries(&store)
        .unwrap()
        .into_iter()
        .find(|f| f.address == 0x1000)
        .unwrap()
        .name;
    let (index, _) = nav::open(&store).unwrap();
    assert_eq!(name_at(&index, 0x1000), want);
}

/// The rows a listing of `order` and `filter` has, from the fact
/// summaries: a filter keeps the functions whose name contains it
/// (case-sensitive; an unnamed function never matches), the name order
/// leaves the unnamed ones out and sorts by name, address, source.
fn listing_of(
    store: &StoreHandle,
    order: FunctionOrder,
    filter: Option<&str>,
) -> Vec<(u64, i64, Option<String>)> {
    let mut rows: Vec<_> = function_summaries(store)
        .unwrap()
        .into_iter()
        .filter(|f| match (filter, &f.name) {
            (Some(text), name) => name.as_deref().is_some_and(|name| name.contains(text)),
            (None, name) => order == FunctionOrder::Address || name.is_some(),
        })
        .map(|f| (f.address, f.source_id, f.name))
        .collect();
    if order == FunctionOrder::Name {
        rows.sort_by(|a, b| (&a.2, a.0, a.1).cmp(&(&b.2, b.0, b.1)));
    }
    rows
}

#[test]
fn function_listings_by_name_with_a_filter_page_by_key() {
    let dir = tempfile::tempdir().unwrap();
    let (_, store) = project(dir.path());
    let (index, _) = nav::open(&store).unwrap();
    // No filter, a filter of three characters or more (through the name
    // search), one of two, a name no function has, and the empty text.
    for filter in [
        None,
        Some("alloc"),
        Some("Alloc"),
        Some("_k"),
        Some("zzz"),
        Some(""),
    ] {
        let want = listing_of(&store, FunctionOrder::Name, filter);
        let mut got = Vec::new();
        let mut after: Option<(String, FunctionCursor)> = None;
        loop {
            let page = index
                .functions_by_name_containing(
                    after
                        .as_ref()
                        .map(|(name, cursor)| (name.as_str(), *cursor)),
                    filter,
                    7,
                )
                .unwrap();
            assert!(page.len() <= 7);
            let Some(last) = page.last() else { break };
            after = Some((last.name.clone().unwrap(), last.cursor()));
            got.extend(page.into_iter().map(|f| (f.address, f.source_id, f.name)));
        }
        assert_eq!(got, want, "filter {filter:?}");
        assert_eq!(
            index.named_function_count(filter).unwrap(),
            want.len() as u64,
            "count of {filter:?}"
        );
    }
    assert!(
        index
            .functions_by_name_containing(None, Some("al\0loc"), 10)
            .unwrap()
            .is_empty()
    );
    assert_eq!(index.named_function_count(Some("al\0loc")).unwrap(), 0);
}

#[test]
fn a_function_position_is_the_key_to_page_from() {
    let dir = tempfile::tempdir().unwrap();
    let (_, store) = project(dir.path());
    let (index, _) = nav::open(&store).unwrap();
    for order in [FunctionOrder::Address, FunctionOrder::Name] {
        for filter in [None, Some("alloc"), Some("_k"), Some("")] {
            let want = listing_of(&store, order, filter);
            for (at, row) in want.iter().enumerate() {
                let position = index
                    .function_position(order, filter, at as u64)
                    .unwrap()
                    .unwrap_or_else(|| panic!("{order:?} {filter:?} row {at}"));
                assert_eq!(
                    (
                        position.cursor.address,
                        position.cursor.source_id,
                        position.name
                    ),
                    *row,
                    "{order:?} {filter:?} row {at}"
                );
            }
            // Past the last row there is none.
            assert!(
                index
                    .function_position(order, filter, want.len() as u64)
                    .unwrap()
                    .is_none(),
                "{order:?} {filter:?}"
            );
            assert!(
                index
                    .function_position(order, filter, u64::MAX)
                    .unwrap()
                    .is_none()
            );
        }
    }
    assert!(
        index
            .function_position(FunctionOrder::Name, Some("al\0loc"), 0)
            .unwrap()
            .is_none()
    );
}
