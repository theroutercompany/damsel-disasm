//! Store integrity: fact identity, per-actor annotations, atomic
//! annotation writes, deterministic source choice, and no mutation of a
//! file that is not a damsel project.
//!
//! `fixtures/project_v1.db` is a schema v1 project (the N-1 fixture). It
//! was written with the v1 DDL from `store/migrations.rs` and holds one
//! object-less fact twice, as v1 stored it after two analyze runs.

use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, AnnotationKind,
    Confidence, Create, FactKind, FactProvenance, ObjectId, ProjectId, ProjectStore,
    SCHEMA_VERSION, SourceRecord, TypedStore, list_annotations, open_store, put_annotation,
    undo_last_annotation,
};
use std::path::Path;

fn meta() -> AnalysisProjectMeta {
    AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc8"),
        name: "integrity-fixture".to_string(),
        analyzer_version: "0.1.0".to_string(),
    }
}

fn source(label: &str) -> SourceRecord {
    SourceRecord {
        source_id: 0,
        kind: AnalysisSourceKind::MachOImage,
        label: Some(label.to_string()),
        content_hash: None,
        parent_source_id: None,
        address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
    }
}

fn fact(source_id: i64, object: Option<&ObjectId>, kind: &str, payload: &str) -> AnalysisFact {
    AnalysisFact {
        source_id,
        object_id: object.cloned(),
        kind: FactKind::new(kind),
        payload: payload.to_string(),
        confidence: Confidence::Exact,
        provenance: FactProvenance::analyzer("ingest_v1", "0.1.0"),
    }
}

fn project_notes(store: &impl ProjectStore) -> usize {
    store
        .facts()
        .unwrap()
        .iter()
        .filter(|f| f.object_id.is_none() && f.kind.as_str() == "project_note")
        .count()
}

#[test]
fn objectless_fact_inserted_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("p.damsel").join("project.db");
    let mut store = open_store(&db, Create::New, &meta()).unwrap();
    let source_id = store.add_source(source("bin")).unwrap();
    for _ in 0..2 {
        store
            .put_fact(fact(source_id, None, "project_note", "ingest_complete"))
            .unwrap();
    }
    assert_eq!(project_notes(&store), 1, "an object-less fact is stored once");
}

#[test]
fn v1_with_duplicates_migrates() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("project.db");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/project_v1.db"),
        &db,
    )
    .unwrap();
    let mut store = open_store(&db, Create::Existing, &meta()).unwrap();
    let (_, _, version) = store.pragmas().unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    assert_eq!(project_notes(&store), 1, "the migration keeps one copy");
    assert_eq!(store.facts().unwrap().len(), 2, "the seed fact survives");
    // The migrated store keeps the identity rule for new writes.
    store
        .put_fact(fact(1, None, "project_note", "ingest_complete"))
        .unwrap();
    assert_eq!(project_notes(&store), 1);
}

#[test]
fn undo_does_not_remove_other_actor() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("p.damsel").join("project.db");
    let object = ObjectId::parse("function:0x1000").unwrap();
    let mut store = open_store(&db, Create::New, &meta()).unwrap();
    let source_id = store.add_source(source("bin")).unwrap();
    store
        .put_fact(fact(source_id, Some(&object), "seed", "symbol_table"))
        .unwrap();
    put_annotation(&mut store, &object, AnnotationKind::Tag, "crypto", "alice").unwrap();
    put_annotation(&mut store, &object, AnnotationKind::Tag, "crypto", "bob").unwrap();

    let undone = undo_last_annotation(&mut store, "bob").unwrap();
    assert!(undone.is_some(), "bob has an annotation to undo");

    let tags: Vec<_> = list_annotations(&store)
        .unwrap()
        .into_iter()
        .filter(|a| a.kind == AnnotationKind::Tag && a.value == "crypto")
        .map(|a| a.actor)
        .collect();
    assert_eq!(tags, vec!["alice".to_string()], "alice's tag survives bob's undo");
}

#[test]
fn failed_put_keeps_prior_rename() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("p.damsel").join("project.db");
    let object = ObjectId::parse("function:0x1000").unwrap();
    {
        let mut store = open_store(&db, Create::New, &meta()).unwrap();
        let source_id = store.add_source(source("bin")).unwrap();
        store
            .put_fact(fact(source_id, Some(&object), "seed", "symbol_table"))
            .unwrap();
        put_annotation(&mut store, &object, AnnotationKind::Rename, "first", "alice").unwrap();
    }
    // Fault injection: the audit-log write of the next annotation fails, as
    // it would on a full disk or an I/O error after the fact was written.
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fail_annotation_event BEFORE INSERT ON events
             WHEN NEW.kind = 'annotation_added'
             BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )
        .unwrap();
    }
    let mut store = open_store(&db, Create::Existing, &meta()).unwrap();
    let result = put_annotation(&mut store, &object, AnnotationKind::Rename, "second", "alice");
    assert!(result.is_err(), "the injected failure surfaces");

    let renames: Vec<_> = list_annotations(&store)
        .unwrap()
        .into_iter()
        .filter(|a| a.kind == AnnotationKind::Rename)
        .map(|a| a.value)
        .collect();
    assert_eq!(renames, vec!["first".to_string()], "the failed rename changes nothing");
}

#[test]
fn annotation_source_is_deterministic() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("p.damsel").join("project.db");
    let object = ObjectId::parse("function:0x1000").unwrap();
    let mut store = open_store(&db, Create::New, &meta()).unwrap();
    let first = store.add_source(source("first")).unwrap();
    let second = store.add_source(source("second")).unwrap();
    // The object is interned by the second source before the first.
    store
        .put_fact(fact(second, Some(&object), "seed", "symbol_table"))
        .unwrap();
    store
        .put_fact(fact(first, Some(&object), "seed", "symbol_table"))
        .unwrap();
    let stored = put_annotation(&mut store, &object, AnnotationKind::Rename, "f", "alice").unwrap();
    assert_eq!(
        stored.source_id, first,
        "the annotation goes to the lowest source that owns the object"
    );
}

#[test]
fn existing_open_does_not_mutate_foreign_file() {
    let dir = tempfile::tempdir().unwrap();

    // An empty file.
    let empty = dir.path().join("empty.db");
    std::fs::write(&empty, b"").unwrap();
    assert!(open_store(&empty, Create::Existing, &meta()).is_err());
    assert_eq!(std::fs::metadata(&empty).unwrap().len(), 0, "empty file untouched");
    assert!(!dir.path().join("empty.db-wal").exists());

    // A SQLite database that some other program owns.
    let foreign = dir.path().join("foreign.db");
    {
        let conn = rusqlite::Connection::open(&foreign).unwrap();
        conn.execute_batch("CREATE TABLE notes (body TEXT); INSERT INTO notes VALUES ('x');")
            .unwrap();
    }
    let before = std::fs::read(&foreign).unwrap();
    assert!(open_store(&foreign, Create::Existing, &meta()).is_err());
    assert_eq!(std::fs::read(&foreign).unwrap(), before, "foreign database untouched");
    assert!(!dir.path().join("foreign.db-wal").exists());
}

#[test]
fn remove_annotation_deletes_one() {
    use damsel_project::remove_annotation;

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("p.damsel").join("project.db");
    let object = ObjectId::parse("function:0x1000").unwrap();
    let mut store = open_store(&db, Create::New, &meta()).unwrap();
    let source_id = store.add_source(source("bin")).unwrap();
    store
        .put_fact(fact(source_id, Some(&object), "seed", "symbol_table"))
        .unwrap();
    put_annotation(&mut store, &object, AnnotationKind::Tag, "crypto", "alice").unwrap();
    put_annotation(&mut store, &object, AnnotationKind::Tag, "crypto", "bob").unwrap();
    put_annotation(&mut store, &object, AnnotationKind::Tag, "network", "alice").unwrap();

    assert!(remove_annotation(&mut store, &object, AnnotationKind::Tag, "crypto", "alice").unwrap());
    assert!(
        !remove_annotation(&mut store, &object, AnnotationKind::Tag, "crypto", "alice").unwrap(),
        "a second remove finds nothing"
    );

    let mut tags: Vec<_> = list_annotations(&store)
        .unwrap()
        .into_iter()
        .map(|a| (a.value, a.actor))
        .collect();
    tags.sort();
    assert_eq!(
        tags,
        vec![
            ("crypto".to_string(), "bob".to_string()),
            ("network".to_string(), "alice".to_string()),
        ]
    );
    // Undo skips the removed annotation and returns alice's newest live one.
    let undone = undo_last_annotation(&mut store, "alice").unwrap().unwrap();
    assert_eq!(undone.value, "network");
    assert!(undo_last_annotation(&mut store, "alice").unwrap().is_none());
}

#[test]
fn concurrent_first_opens_of_v1_all_succeed() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("project.db");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/project_v1.db"),
        &db,
    )
    .unwrap();
    // A writer holds the lock while two openers start, so both read schema
    // version 1 and then queue for the migration.
    let holder = rusqlite::Connection::open(&db).unwrap();
    holder
        .execute_batch("PRAGMA journal_mode = WAL; BEGIN IMMEDIATE;")
        .unwrap();
    let openers: Vec<_> = (0..2)
        .map(|_| {
            let db = db.clone();
            std::thread::spawn(move || {
                open_store(&db, Create::Existing, &meta()).map(|store| project_notes(&store))
            })
        })
        .collect();
    std::thread::sleep(std::time::Duration::from_millis(500));
    holder.execute_batch("ROLLBACK").unwrap();
    for opener in openers {
        let notes = opener.join().unwrap();
        assert_eq!(notes.ok(), Some(1), "every opener gets the migrated project");
    }
}

#[test]
fn existing_open_keeps_foreign_wal() {
    let dir = tempfile::tempdir().unwrap();
    let live = dir.path().join("live.db");
    let foreign = dir.path().join("foreign.db");
    let wal = dir.path().join("foreign.db-wal");
    {
        // Copy a WAL database while its owner still has it open: the copy
        // keeps a `-wal` with frames that are not yet in the main file.
        let conn = rusqlite::Connection::open(&live).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE notes (body TEXT);
             PRAGMA wal_checkpoint(TRUNCATE);
             INSERT INTO notes VALUES ('x');",
        )
        .unwrap();
        std::fs::copy(&live, &foreign).unwrap();
        std::fs::copy(dir.path().join("live.db-wal"), &wal).unwrap();
    }
    let main_before = std::fs::read(&foreign).unwrap();
    let wal_before = std::fs::read(&wal).unwrap();
    assert!(!wal_before.is_empty());

    assert!(open_store(&foreign, Create::Existing, &meta()).is_err());

    assert!(std::fs::read(&foreign).unwrap() == main_before, "main file untouched");
    assert!(
        std::fs::read(&wal).ok() == Some(wal_before),
        "the other program's write-ahead log is kept"
    );
}

#[test]
fn facts_of_one_object_are_an_index_search() {
    // Annotation writes look facts up by (source, object). The identity
    // index must serve that lookup: a scan of every fact of the source
    // costs 0.3 s per annotation on a project with 4 million facts.
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("p.damsel").join("project.db");
    let mut store = open_store(&db, Create::New, &meta()).unwrap();
    store.add_source(source("bin")).unwrap();
    drop(store);
    let conn = rusqlite::Connection::open(&db).unwrap();
    let plan: Vec<String> = conn
        .prepare(
            "EXPLAIN QUERY PLAN SELECT fact_id FROM facts
             WHERE source_id = ?1 AND object_id = ?2 AND kind = 'annotation'",
        )
        .unwrap()
        .query_map([1, 1], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        plan.iter().any(|step| step.contains("object_id=?")),
        "lookup by object is not an index search: {plan:?}"
    );
}

#[test]
fn remove_finds_an_annotation_in_a_later_source() {
    use damsel_project::remove_annotation;

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("p.damsel").join("project.db");
    let object = ObjectId::parse("function:0x1000").unwrap();
    let mut store = open_store(&db, Create::New, &meta()).unwrap();
    let first = store.add_source(source("first")).unwrap();
    let second = store.add_source(source("second")).unwrap();
    // Only the second source owns the object when the tag is written.
    store
        .put_fact(fact(second, Some(&object), "seed", "symbol_table"))
        .unwrap();
    let stored = put_annotation(&mut store, &object, AnnotationKind::Tag, "crypto", "alice").unwrap();
    assert_eq!(stored.source_id, second);
    // Then the first source gains the same object.
    store
        .put_fact(fact(first, Some(&object), "seed", "symbol_table"))
        .unwrap();

    assert!(
        remove_annotation(&mut store, &object, AnnotationKind::Tag, "crypto", "alice").unwrap(),
        "the tag stored on the second source is found"
    );
    assert!(list_annotations(&store).unwrap().is_empty());
}

#[test]
fn losing_a_create_race_keeps_the_winner() {
    // Several creators of one path: one wins, and a loser must not delete
    // the winner's files on its way out.
    for round in 0..20 {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("p.damsel").join("project.db");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let creators: Vec<_> = (0..8)
            .map(|_| {
                let db = db.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    open_store(&db, Create::New, &meta()).map(|mut store| {
                        store.add_source(source("bin")).unwrap();
                    })
                })
            })
            .collect();
        let won = creators
            .into_iter()
            .map(|creator| creator.join().unwrap())
            .filter(Result::is_ok)
            .count();
        assert_eq!(won, 1, "round {round}: one creator wins");
        let store = open_store(&db, Create::Existing, &meta())
            .unwrap_or_else(|error| panic!("round {round}: the winner's project is gone: {error}"));
        assert_eq!(store.sources().unwrap().len(), 1, "round {round}");
    }
}
