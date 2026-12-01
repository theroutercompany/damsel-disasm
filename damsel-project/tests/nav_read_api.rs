//! Reads on the navigation index that listings need: names in id order,
//! strings by cursor, opening an index only when it is ready, and the key
//! of the state an index was built from.

use damsel_project::nav::{self, NameKind, NavStatus, NotReady};
use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, AnnotationKind,
    Confidence, Create, FactKind, FactProvenance, ObjectId, ProjectId, SourceRecord, StoreHandle,
    TypedStore, open_store, put_annotation,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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

/// 60 functions (every fourth unnamed), 25 symbols, 9 imports, 3
/// sections, 300 strings of which every third has a class.
fn project(dir: &Path) -> (PathBuf, StoreHandle) {
    let db = dir.join("p.damsel").join("project.db");
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc9"),
        name: "nav-read-fixture".to_string(),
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
    for i in 0..60u64 {
        let start = 0x1000 + i * 0x100;
        let object = format!("function:{start:#x}");
        put(&mut store, source, &object, "seed", "function_starts");
        if i % 4 != 3 {
            let name = format!("symbol_table|name=_fn_{i:02}|size=0");
            put(&mut store, source, &object, "seed", &name);
        }
        let bound = format!("{start:#x}-{:#x}|stop=return", start + 0x80);
        put(&mut store, source, &object, "function_bound", &bound);
    }
    for i in 0..25 {
        let object = format!("symbol:_data_{i:02}");
        let payload = format!("data|{:#x}|size=0", 0x9000 + i * 8);
        put(&mut store, source, &object, "symbol", &payload);
    }
    for i in 0..9 {
        let object = format!("import:_imp_{i}");
        put(
            &mut store,
            source,
            &object,
            "import",
            "dylib=/usr/lib/libSystem.B.dylib|lazy=0|weak=0",
        );
    }
    for (name, range) in [
        ("__TEXT,__text", "0x1000-0x5000"),
        ("__TEXT,__cstring", "0x8000-0x9000"),
        ("__DATA,__data", "0x9000-0xa000"),
    ] {
        let object = format!("section:{name}");
        let payload = format!("Text|{range}|exec=1");
        put(&mut store, source, &object, "byte_class", &payload);
    }
    for i in 0..300u64 {
        // The last strings sit above 2^63.
        let address = if i < 290 {
            0x8000 + i * 8
        } else {
            0xffff_fe00_0700_0000 + i * 8
        };
        let object = format!("string:{address:#x}");
        put(
            &mut store,
            source,
            &object,
            "string",
            &format!("utf8|len={i}"),
        );
        if i % 3 == 0 {
            let class = ["format", "path"][(i / 3 % 2) as usize];
            put(&mut store, source, &object, "string_class", class);
        }
    }
    store.commit_batch().unwrap();
    (db, store)
}

#[test]
fn names_list_every_searchable_name_in_id_order() {
    let dir = tempfile::tempdir().unwrap();
    let (_, store) = project(dir.path());
    let (index, _) = nav::open(&store).unwrap();

    let all = index.names(None, None, usize::MAX).unwrap();
    assert_eq!(all.len(), 45 + 25 + 9 + 3);
    assert!(all.windows(2).all(|pair| pair[0].id < pair[1].id));
    for kind in [
        NameKind::Function,
        NameKind::Symbol,
        NameKind::Import,
        NameKind::Section,
    ] {
        let of_kind = index.names(Some(kind), None, usize::MAX).unwrap();
        let expected: Vec<_> = all.iter().filter(|row| row.kind == kind).cloned().collect();
        assert_eq!(of_kind, expected, "{kind:?}");
        assert!(!of_kind.is_empty());
        // Functions carry their address, the other kinds none.
        assert!(
            of_kind
                .iter()
                .all(|row| row.address.is_some() == (kind == NameKind::Function))
        );
    }

    // Pages by cursor give the same rows, with and without a kind.
    for kind in [None, Some(NameKind::Function), Some(NameKind::Import)] {
        let expected = index.names(kind, None, usize::MAX).unwrap();
        for page in [1usize, 7, 82, 1000] {
            let mut walked = Vec::new();
            let mut after = None;
            for call in 0.. {
                assert!(
                    call <= expected.len() / page + 1,
                    "the cursor does not advance"
                );
                let rows = index.names(kind, after, page).unwrap();
                assert!(rows.len() <= page);
                let Some(last) = rows.last() else { break };
                after = Some(last.id);
                walked.extend(rows);
            }
            assert_eq!(walked, expected, "{kind:?} page {page}");
        }
    }
    assert_eq!(index.names(None, None, 0).unwrap(), vec![]);
    assert_eq!(
        index.names(None, Some(all.last().unwrap().id), 10).unwrap(),
        vec![]
    );

    // The rows are the ones a name search can return: every fixture name
    // contains an underscore.
    let listed: BTreeSet<_> = all
        .iter()
        .map(|row| (row.kind, row.name.clone(), row.address))
        .collect();
    let searched: BTreeSet<_> = index
        .search_names("_", None, usize::MAX)
        .unwrap()
        .into_iter()
        .map(|hit| (hit.kind, hit.name, hit.address))
        .collect();
    assert_eq!(listed, searched);
    assert_eq!(listed.len(), all.len());
}

#[test]
fn names_follow_a_rename() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut store) = project(dir.path());
    nav::open(&store).unwrap();
    put_annotation(
        &mut store,
        &ObjectId::parse("function:0x1300").unwrap(),
        AnnotationKind::Rename,
        "renamed_by_hand",
        "tester",
    )
    .unwrap();
    let index = nav::open_fresh(&store)
        .unwrap()
        .expect("patched, not stale");
    let functions = index
        .names(Some(NameKind::Function), None, usize::MAX)
        .unwrap();
    assert_eq!(functions.len(), 46);
    assert_eq!(
        functions
            .iter()
            .filter(|row| row.name == "renamed_by_hand" && row.address == Some(0x1300))
            .count(),
        1
    );

    // A function that has a name keeps its row: only the state key tells
    // a cursor past it that the list changed.
    let key = index.state_key().unwrap();
    let first = functions
        .iter()
        .find(|row| row.address == Some(0x1000))
        .unwrap()
        .clone();
    assert_eq!(first.name, "_fn_00");
    drop(index);
    put_annotation(
        &mut store,
        &ObjectId::parse("function:0x1000").unwrap(),
        AnnotationKind::Rename,
        "renamed_named",
        "tester",
    )
    .unwrap();
    let index = nav::open_fresh(&store)
        .unwrap()
        .expect("patched, not stale");
    assert_ne!(index.state_key().unwrap(), key);
    let functions = index
        .names(Some(NameKind::Function), None, usize::MAX)
        .unwrap();
    let renamed = functions
        .iter()
        .find(|row| row.address == Some(0x1000))
        .unwrap();
    assert_eq!(
        (renamed.id, renamed.name.as_str()),
        (first.id, "renamed_named")
    );
}

#[test]
fn strings_page_by_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let (_, store) = project(dir.path());
    let (index, _) = nav::open(&store).unwrap();
    for class in [None, Some("format"), Some("path"), Some("none-such")] {
        let expected = index.strings(None, class, usize::MAX).unwrap();
        assert_eq!(
            expected.len() as u64,
            index.string_count(class).unwrap(),
            "{class:?}"
        );
        assert!(
            expected
                .windows(2)
                .all(|pair| pair[0].address < pair[1].address)
        );
        for page in [1usize, 7, 50, 300, 1000] {
            let mut walked = Vec::new();
            let mut after = None;
            for call in 0.. {
                assert!(
                    call <= expected.len() / page + 1,
                    "the cursor does not advance"
                );
                let rows = index.strings(after, class, page).unwrap();
                assert!(rows.len() <= page);
                let Some(last) = rows.last() else { break };
                after = Some(last.address);
                walked.extend(rows);
            }
            assert_eq!(walked, expected, "{class:?} page {page}");
        }
    }
    let all = index.strings(None, None, usize::MAX).unwrap();
    assert_eq!(all.len(), 300);
    assert!(all.last().unwrap().address > 1 << 63);
    // A cursor between two strings, at zero, and at the top.
    assert_eq!(
        index.strings(Some(0x8003), None, 2).unwrap(),
        all[1..3].to_vec()
    );
    assert_eq!(index.strings(Some(0), None, 1).unwrap(), all[..1].to_vec());
    assert_eq!(index.strings(Some(u64::MAX), None, 5).unwrap(), vec![]);
}

fn index_files(db: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = std::fs::read_dir(db.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("nav.db"))
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                std::fs::read(entry.path()).unwrap(),
            )
        })
        .collect();
    files.sort();
    files
}

#[test]
fn open_fresh_never_builds() {
    let dir = tempfile::tempdir().unwrap();
    let (db, mut store) = project(dir.path());
    let nav_file = db.parent().unwrap().join(nav::NAV_FILE);

    // No index: none is made.
    assert_eq!(
        nav::open_fresh(&store).unwrap().err(),
        Some(NotReady::Missing)
    );
    assert!(index_files(&db).is_empty());

    // A built index opens, and answers.
    let (built, status) = nav::open(&store).unwrap();
    assert_eq!(status, NavStatus::Rebuilt);
    let key = built.state_key().unwrap();
    assert!(!key.is_empty());
    drop(built);
    let fresh = nav::open_fresh(&store).unwrap().expect("a fresh index");
    assert_eq!(fresh.state_key().unwrap(), key);
    assert_eq!(fresh.string_count(None).unwrap(), 300);
    drop(fresh);
    // Its side files go with the connection; the index file stays.
    assert_eq!(
        index_files(&db)
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["nav.db"]
    );

    // A stale index: an old copy put back after a change to the project.
    let old = std::fs::read(&nav_file).unwrap();
    put_annotation(
        &mut store,
        &ObjectId::parse("function:0x1300").unwrap(),
        AnnotationKind::Rename,
        "renamed_by_hand",
        "tester",
    )
    .unwrap();
    let patched = nav::open_fresh(&store).unwrap().expect("patched in step");
    let new_key = patched.state_key().unwrap();
    assert_ne!(new_key, key);
    drop(patched);
    for (name, _) in index_files(&db) {
        std::fs::remove_file(db.parent().unwrap().join(name)).unwrap();
    }
    std::fs::write(&nav_file, &old).unwrap();
    let before = index_files(&db);
    assert_eq!(
        nav::open_fresh(&store).unwrap().err(),
        Some(NotReady::Stale)
    );
    assert_eq!(index_files(&db), before, "a stale index is left as it is");

    // Not a database.
    for (name, _) in index_files(&db) {
        std::fs::remove_file(db.parent().unwrap().join(name)).unwrap();
    }
    std::fs::write(&nav_file, b"this is not a database, it is a note").unwrap();
    let before = index_files(&db);
    assert_eq!(
        nav::open_fresh(&store).unwrap().err(),
        Some(NotReady::Stale)
    );
    assert_eq!(index_files(&db), before, "a damaged index is left as it is");

    // `open` still repairs it, and then it is fresh.
    let (_, status) = nav::open(&store).unwrap();
    assert_eq!(status, NavStatus::Rebuilt);
    let fresh = nav::open_fresh(&store).unwrap().expect("rebuilt");
    // The same project state, another build.
    let rebuilt_key = fresh.state_key().unwrap();
    assert_ne!(rebuilt_key, new_key);
    let project_part = |key: &str| key.split("|built=").next().unwrap().to_string();
    assert_eq!(project_part(&rebuilt_key), project_part(&new_key));
}

/// While another connection holds a new index file for its first build,
/// `open_fresh` answers at once instead of waiting for it.
#[test]
fn open_fresh_does_not_wait_for_a_busy_file() {
    let dir = tempfile::tempdir().unwrap();
    let (db, store) = project(dir.path());
    let nav_file = db.parent().unwrap().join(nav::NAV_FILE);
    let builder = rusqlite::Connection::open(&nav_file).unwrap();
    builder
        .execute_batch("BEGIN EXCLUSIVE; CREATE TABLE held (a);")
        .unwrap();
    let started = Instant::now();
    assert_eq!(nav::open_fresh(&store).unwrap().err(), Some(NotReady::Busy));
    assert!(started.elapsed() < Duration::from_secs(5));
    builder.execute_batch("ROLLBACK").unwrap();
}

/// A rebuild can give the names other ids without any change to the
/// project's state key (a forced rebuild after a rename of an unnamed
/// function moves that name from the end of the list to its address
/// order). The state key must differ, or a cursor would resume in other
/// rows.
#[test]
fn state_key_changes_with_every_build() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut store) = project(dir.path());
    nav::open(&store).unwrap();
    // 0x1300 is unnamed: the patch appends its name.
    put_annotation(
        &mut store,
        &ObjectId::parse("function:0x1300").unwrap(),
        AnnotationKind::Rename,
        "renamed_by_hand",
        "tester",
    )
    .unwrap();
    let patched = nav::open_fresh(&store).unwrap().expect("patched");
    let key = patched.state_key().unwrap();
    let ids = |index: &nav::Nav| -> Vec<(i64, String)> {
        index
            .names(None, None, usize::MAX)
            .unwrap()
            .into_iter()
            .map(|row| (row.id, row.name))
            .collect()
    };
    let before = ids(&patched);
    // The same connection keeps answering with the same key.
    assert_eq!(patched.state_key().unwrap(), key);
    drop(patched);

    let rebuilt = nav::rebuild(&store).unwrap();
    assert_ne!(ids(&rebuilt), before, "the fixture moves a name");
    assert_ne!(rebuilt.state_key().unwrap(), key);
    // A build of the same rows is still another state for a cursor.
    let again_key = rebuilt.state_key().unwrap();
    drop(rebuilt);
    let again = nav::rebuild(&store).unwrap();
    assert_ne!(again.state_key().unwrap(), again_key);
    // A fresh open is no build.
    let key = again.state_key().unwrap();
    drop(again);
    let (opened, status) = nav::open(&store).unwrap();
    assert_eq!(status, NavStatus::Fresh);
    assert_eq!(opened.state_key().unwrap(), key);
}

/// An index whose last writer died leaves committed pages in the
/// write-ahead log. A refused `open_fresh` must not fold them into the
/// index file on its way out.
#[test]
fn open_fresh_leaves_a_write_ahead_log_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (db, store) = project(dir.path());
    let nav_file = db.parent().unwrap().join(nav::NAV_FILE);
    let wal_file = db.parent().unwrap().join("nav.db-wal");
    nav::open(&store).unwrap();

    // A writer makes the index stale and stays open; the files as they
    // are now are what a writer that died would leave.
    let writer = rusqlite::Connection::open(&nav_file).unwrap();
    writer
        .execute_batch(
            "PRAGMA wal_autocheckpoint = 0;
             UPDATE nav_meta SET value = 'another state' WHERE key = 'key';",
        )
        .unwrap();
    let main = std::fs::read(&nav_file).unwrap();
    let wal = std::fs::read(&wal_file).unwrap();
    assert!(!wal.is_empty());
    drop(writer);
    for (name, _) in index_files(&db) {
        std::fs::remove_file(db.parent().unwrap().join(name)).unwrap();
    }
    std::fs::write(&nav_file, &main).unwrap();
    std::fs::write(&wal_file, &wal).unwrap();

    assert_eq!(
        nav::open_fresh(&store).unwrap().err(),
        Some(NotReady::Stale)
    );
    assert!(
        std::fs::read(&nav_file).unwrap() == main,
        "the index file changed"
    );
    assert!(
        std::fs::read(&wal_file).is_ok_and(|now| now == wal),
        "the write-ahead log changed or is gone"
    );
}

/// Makes the index stale by hand and returns the key it had.
fn make_stale(nav_file: &Path) -> String {
    let conn = rusqlite::Connection::open(nav_file).unwrap();
    let key: String = conn
        .query_row("SELECT value FROM nav_meta WHERE key = 'key'", [], |r| {
            r.get(0)
        })
        .unwrap();
    conn.execute(
        "UPDATE nav_meta SET value = 'another state' WHERE key = 'key'",
        [],
    )
    .unwrap();
    key
}

#[test]
fn open_within_builds_and_opens_like_open() {
    let dir = tempfile::tempdir().unwrap();
    let (db, store) = project(dir.path());
    let budget = Duration::from_secs(2);
    // Missing: built.
    let built = nav::open_within(&store, budget).unwrap().expect("built");
    assert_eq!(built.string_count(None).unwrap(), 300);
    let key = built.state_key().unwrap();
    drop(built);
    // Fresh: opened, not built again.
    let fresh = nav::open_within(&store, budget).unwrap().expect("fresh");
    assert_eq!(fresh.state_key().unwrap(), key);
    drop(fresh);
    // Stale and free: built again.
    make_stale(&db.parent().unwrap().join(nav::NAV_FILE));
    let rebuilt = nav::open_within(&store, budget).unwrap().expect("rebuilt");
    assert_ne!(rebuilt.state_key().unwrap(), key);
    // The longest budget there is means the wait of `open`.
    drop(rebuilt);
    make_stale(&db.parent().unwrap().join(nav::NAV_FILE));
    let rebuilt = nav::open_within(&store, Duration::MAX)
        .unwrap()
        .expect("rebuilt");
    assert!(
        nav::open_within(&store, Duration::from_secs(90 * 24 * 3600))
            .unwrap()
            .is_ok()
    );
    // A zero budget still builds when nothing holds the file.
    drop(rebuilt);
    make_stale(&db.parent().unwrap().join(nav::NAV_FILE));
    assert!(nav::open_within(&store, Duration::ZERO).unwrap().is_ok());
}

/// A stale index that another connection is writing: the wait ends at
/// the budget.
#[test]
fn open_within_gives_up_at_its_budget() {
    let dir = tempfile::tempdir().unwrap();
    let (db, store) = project(dir.path());
    let nav_file = db.parent().unwrap().join(nav::NAV_FILE);
    nav::open(&store).unwrap();
    make_stale(&nav_file);
    let builder = rusqlite::Connection::open(&nav_file).unwrap();
    builder.execute_batch("BEGIN IMMEDIATE").unwrap();

    let started = Instant::now();
    let answer = nav::open_within(&store, Duration::from_millis(400)).unwrap();
    let waited = started.elapsed();
    assert_eq!(answer.err(), Some(NotReady::Busy));
    assert!(waited >= Duration::from_millis(350), "waited {waited:?}");
    assert!(waited < Duration::from_secs(5), "waited {waited:?}");

    let started = Instant::now();
    let answer = nav::open_within(&store, Duration::ZERO).unwrap();
    assert_eq!(answer.err(), Some(NotReady::Busy));
    assert!(started.elapsed() < Duration::from_secs(2));

    // The same on a new file that another connection holds to itself.
    builder.execute_batch("ROLLBACK").unwrap();
    drop(builder);
    for (name, _) in index_files(&db) {
        std::fs::remove_file(db.parent().unwrap().join(name)).unwrap();
    }
    let builder = rusqlite::Connection::open(&nav_file).unwrap();
    builder
        .execute_batch("BEGIN EXCLUSIVE; CREATE TABLE held (a);")
        .unwrap();
    let started = Instant::now();
    let answer = nav::open_within(&store, Duration::from_millis(300)).unwrap();
    assert_eq!(answer.err(), Some(NotReady::Busy));
    assert!(started.elapsed() >= Duration::from_millis(250));
    assert!(started.elapsed() < Duration::from_secs(5));
    builder.execute_batch("ROLLBACK").unwrap();
}

/// A build by another connection that ends within the budget is waited
/// for and used: no second build.
#[test]
fn open_within_waits_for_a_running_build() {
    let dir = tempfile::tempdir().unwrap();
    let (db, store) = project(dir.path());
    let nav_file = db.parent().unwrap().join(nav::NAV_FILE);
    let (built, _) = nav::open(&store).unwrap();
    let state = built.state_key().unwrap();
    drop(built);
    let key = make_stale(&nav_file);

    let builder = rusqlite::Connection::open(&nav_file).unwrap();
    builder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let other = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        builder
            .execute("UPDATE nav_meta SET value = ?1 WHERE key = 'key'", [key])
            .unwrap();
        builder.execute_batch("COMMIT").unwrap();
    });
    let started = Instant::now();
    let index = nav::open_within(&store, Duration::from_secs(20))
        .unwrap()
        .expect("the other build finished in time");
    assert!(started.elapsed() >= Duration::from_millis(350));
    other.join().unwrap();
    // The build token is the one from before: nothing was built here.
    assert_eq!(index.state_key().unwrap(), state);
}

/// A reader with an open snapshot of a stale index does not hold the
/// write lock: the build goes ahead. Folding the build into the index
/// file afterwards would wait for that reader; with a budget it must not.
#[test]
fn open_within_does_not_wait_for_a_reader_after_its_build() {
    let dir = tempfile::tempdir().unwrap();
    let (db, store) = project(dir.path());
    let nav_file = db.parent().unwrap().join(nav::NAV_FILE);
    nav::open(&store).unwrap();
    make_stale(&nav_file);
    let reader = rusqlite::Connection::open(&nav_file).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    let rows: i64 = reader
        .query_row("SELECT count(*) FROM nav_string", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 300);

    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let started = Instant::now();
        let built = nav::open_within(&store, Duration::from_millis(200))
            .unwrap()
            .is_ok();
        let _ = sender.send((built, started.elapsed()));
    });
    let (built, waited) = receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("open_within is waiting for the reader");
    assert!(built);
    assert!(waited < Duration::from_secs(10), "waited {waited:?}");
    reader.execute_batch("ROLLBACK").unwrap();
}
