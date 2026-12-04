//! A project written before the audit-log lookup column opens, is
//! migrated, and keeps undo and replace behaviour; the lookup is an index
//! search.

mod support;

use damsel_project::{
    AnnotationKind, Create, SCHEMA_VERSION, list_annotations, open_store, put_annotation,
    undo_last_annotation,
};
use rusqlite::Connection;
use std::path::Path;
use support::{function, meta, project};

/// Rewrite a project file into the previous layout: no lookup column, no
/// lookup index, the previous schema version.
fn downgrade(db: &std::path::Path) {
    let conn = Connection::open(db).unwrap();
    conn.execute_batch("DROP INDEX IF EXISTS events_kind_subject; DROP INDEX IF EXISTS facts_annotation").unwrap();
    let has_column: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('events') WHERE name = 'subject')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    if has_column {
        conn.execute_batch("ALTER TABLE events DROP COLUMN subject").unwrap();
        conn.pragma_update(None, "user_version", SCHEMA_VERSION - 1).unwrap();
    }
}

#[test]
fn a_project_of_the_previous_layout_opens_and_behaves() {
    let dir = tempfile::tempdir().unwrap();
    let (db, mut store) = project(dir.path(), 4);
    let (f0, f1) = (function(0), function(1));
    put_annotation(&mut store, &f0, AnnotationKind::Rename, "a", "alice").unwrap();
    put_annotation(&mut store, &f0, AnnotationKind::Rename, "b", "bob").unwrap();
    put_annotation(&mut store, &f1, AnnotationKind::Rename, "kept", "alice").unwrap();
    put_annotation(&mut store, &f1, AnnotationKind::Comment, "c", "alice").unwrap();
    drop(store);
    downgrade(&db);

    let mut store = open_store(&db, Create::Existing, &meta()).unwrap();
    assert_eq!(store.pragmas().unwrap().2, SCHEMA_VERSION);
    let conn = Connection::open(&db).unwrap();
    let filled: i64 = conn
        .query_row(
            "SELECT count(*) FROM events WHERE kind = 'annotation_added' AND subject IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(filled, 4, "the migration fills the column of the old events");

    let undone_events = || -> i64 {
        conn.query_row(
            "SELECT count(*) FROM events WHERE kind = 'annotation_undone'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(undone_events(), 1, "alice's first rename was replaced by bob's");
    // The rename of the old file is found and replaced.
    put_annotation(&mut store, &f0, AnnotationKind::Rename, "c", "alice").unwrap();
    assert_eq!(
        undone_events(),
        2,
        "bob's rename is retired once; the already retired one is left alone"
    );
    let names: Vec<_> = list_annotations(&store)
        .unwrap()
        .into_iter()
        .filter(|a| a.kind == AnnotationKind::Rename)
        .map(|a| (a.object_id.as_str().to_string(), a.value))
        .collect();
    assert_eq!(
        names,
        vec![
            (f0.as_str().to_string(), "c".to_string()),
            (f1.as_str().to_string(), "kept".to_string())
        ]
    );
    // Undo returns the new rename, the replaced ones stay replaced, then
    // the older annotations of alice come back newest first.
    let mut undone = Vec::new();
    while let Some(record) = undo_last_annotation(&mut store, "alice").unwrap() {
        undone.push(record.value);
    }
    assert_eq!(undone, vec!["c", "c", "kept"]);
    let bob = undo_last_annotation(&mut store, "bob").unwrap();
    assert_eq!(bob, None, "bob's rename was replaced by alice's");
}

#[test]
fn several_active_renames_are_retired_oldest_first() {
    let dir = tempfile::tempdir().unwrap();
    let (db, mut store) = project(dir.path(), 2);
    let object = function(0);
    // Two active rename events of one object, as two sources can leave.
    {
        let conn = Connection::open(&db).unwrap();
        for value in ["x", "y"] {
            let payload = serde_json::json!({
                "source_id": 1, "object": object.as_str(), "kind": "rename", "value": value,
            })
            .to_string();
            conn.execute(
                "INSERT INTO events (actor, origin, kind, payload, subject)
                 VALUES ('alice', 'annotation', 'annotation_added', ?1, ?2)",
                rusqlite::params![payload, object.as_str()],
            )
            .unwrap();
        }
    }
    put_annotation(&mut store, &object, AnnotationKind::Rename, "z", "alice").unwrap();
    let conn = Connection::open(&db).unwrap();
    let retired: Vec<String> = conn
        .prepare("SELECT payload FROM events WHERE kind = 'annotation_undone' ORDER BY seq")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let seqs: Vec<i64> = retired
        .iter()
        .map(|p| serde_json::from_str::<serde_json::Value>(p).unwrap()["added_seq"].as_i64().unwrap())
        .collect();
    assert_eq!(seqs.len(), 2);
    assert_eq!(seqs[1], seqs[0] + 1, "the older rename first");
}

fn events_with_subject(db: &Path) -> Vec<(i64, String, String, Option<String>)> {
    let conn = Connection::open(db).unwrap();
    let mut stmt = conn
        .prepare("SELECT seq, actor, kind, subject FROM events ORDER BY seq")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// `tests/fixtures/project_v2.db` was written by the build of schema
/// version 2 (the commit this change branched from), from the smallest
/// ELF fixture of the repository (`fixtures/bin/elf-x86_64-sample`):
///
/// ```text
/// damsel analyze sample
/// DAMSEL_ACTOR=alice damsel annotate sample.damsel --function 0x2012c0 --rename first_name
/// DAMSEL_ACTOR=alice damsel annotate sample.damsel --function 0x2012c0 --rename second_name
/// DAMSEL_ACTOR=alice damsel annotate sample.damsel --function 0x2012d0 --rename undo_me
/// DAMSEL_ACTOR=alice damsel annotate sample.damsel --undo
/// DAMSEL_ACTOR=alice damsel annotate sample.damsel --function 0x2012d0 --comment "loop sum"
/// DAMSEL_ACTOR=alice damsel annotate sample.damsel --function 0x2012c0 --tag helper
/// DAMSEL_ACTOR=bob   damsel annotate sample.damsel --function 0x201300 --rename bob_name
/// DAMSEL_ACTOR=bob   damsel annotate sample.damsel --function 0x201300 --rename bob_name_two
/// ```
///
/// then `PRAGMA wal_checkpoint(TRUNCATE)` and `VACUUM`, keeping only
/// `project.db`.
fn fixture_v2(dir: &Path) -> std::path::PathBuf {
    let db = dir.join("project.db");
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/project_v2.db"), &db)
        .unwrap();
    db
}

#[test]
fn the_version_2_fixture_migrates_and_behaves() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture_v2(dir.path());
    let mut store = open_store(&db, Create::Existing, &meta()).unwrap();
    assert_eq!(store.pragmas().unwrap().2, SCHEMA_VERSION);
    let subjects: Vec<(i64, Option<String>)> = events_with_subject(&db)
        .into_iter()
        .map(|(seq, _, _, subject)| (seq, subject))
        .collect();
    let object = |a: &str| Some(format!("function:{a}"));
    assert_eq!(
        subjects,
        vec![
            (1, None),
            (2, object("0x2012c0")),
            (3, object("0x2012c0")),
            (4, Some("2".to_string())),
            (5, object("0x2012d0")),
            (6, Some("5".to_string())),
            (7, object("0x2012d0")),
            (8, object("0x2012c0")),
            (9, object("0x201300")),
            (10, object("0x201300")),
            (11, Some("9".to_string())),
        ]
    );
    let listed = |store: &damsel_project::StoreHandle| -> Vec<(String, String, String, String)> {
        list_annotations(store)
            .unwrap()
            .into_iter()
            .map(|a| (a.object_id.as_str().to_string(), a.kind.to_string(), a.value, a.actor))
            .collect()
    };
    let row = |o: &str, k: &str, v: &str, a: &str| {
        (format!("function:{o}"), k.to_string(), v.to_string(), a.to_string())
    };
    assert_eq!(
        listed(&store),
        vec![
            row("0x2012c0", "rename", "second_name", "alice"),
            row("0x2012c0", "tag", "helper", "alice"),
            row("0x2012d0", "comment", "loop sum", "alice"),
            row("0x201300", "rename", "bob_name_two", "bob"),
        ]
    );
    // A rename retires the active rename of the old file, and only that.
    let f0 = damsel_project::ObjectId::parse("function:0x2012c0").unwrap();
    put_annotation(&mut store, &f0, AnnotationKind::Rename, "third", "alice").unwrap();
    let after = events_with_subject(&db);
    assert_eq!(after.len(), 13);
    assert_eq!(after[11], (12, "alice".to_string(), "annotation_added".to_string(), Some("function:0x2012c0".to_string())));
    assert_eq!(after[12], (13, "damsel".to_string(), "annotation_undone".to_string(), Some("3".to_string())));
    let mut undone = Vec::new();
    while let Some(record) = undo_last_annotation(&mut store, "alice").unwrap() {
        undone.push((record.kind.to_string(), record.value));
    }
    assert_eq!(
        undone,
        vec![
            ("rename".to_string(), "third".to_string()),
            ("tag".to_string(), "helper".to_string()),
            ("comment".to_string(), "loop sum".to_string()),
        ]
    );
}

/// Rewrite the version 2 fixture's `events` rows after the file is built:
/// add rows the way a version 2 build writes them (no `subject` column).
fn raw_event(db: &Path, actor: &str, kind: &str, payload: &str) {
    let conn = Connection::open(db).unwrap();
    conn.execute(
        "INSERT INTO events (actor, origin, kind, payload) VALUES (?1, 'annotation', ?2, ?3)",
        rusqlite::params![actor, kind, payload],
    )
    .unwrap();
}

#[test]
fn the_migration_survives_payloads_that_are_not_json() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture_v2(dir.path());
    raw_event(&db, "alice", "annotation_added", r#"{"object": "function:0x1", "kind": "#);
    raw_event(&db, "alice", "annotation_added", "not json at all");
    raw_event(&db, "alice", "annotation_undone", r#"{"added_seq": "#);
    raw_event(&db, "alice", "annotation_undone", "plain text");
    let mut store = open_store(&db, Create::Existing, &meta()).unwrap();
    assert_eq!(store.pragmas().unwrap().2, SCHEMA_VERSION);
    let rows = events_with_subject(&db);
    assert_eq!(rows.len(), 15);
    for row in &rows[11..] {
        assert_eq!(row.3, None, "event {} keeps no subject", row.0);
    }
    let f1 = damsel_project::ObjectId::parse("function:0x2012d0").unwrap();
    put_annotation(&mut store, &f1, AnnotationKind::Rename, "later", "alice").unwrap();
}

#[test]
fn two_openers_of_a_version_2_store_both_succeed() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture_v2(dir.path());
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let handles: Vec<_> = (0..2)
        .map(|_| {
            let (db, barrier) = (db.clone(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                let store = open_store(&db, Create::Existing, &meta()).unwrap();
                store.pragmas().unwrap().2
            })
        })
        .collect();
    for handle in handles {
        assert_eq!(handle.join().unwrap(), SCHEMA_VERSION);
    }
    let conn = Connection::open(&db).unwrap();
    let indexes: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'events_kind_subject'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(indexes, 1);
    assert_eq!(events_with_subject(&db).len(), 11, "the migration added no event");
}

#[test]
fn a_row_written_by_the_older_build_after_the_migration_is_retired() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture_v2(dir.path());
    let mut store = open_store(&db, Create::Existing, &meta()).unwrap();
    // A process of the older build that held the project open keeps
    // writing rows without `subject`.
    let payload = serde_json::json!({
        "source_id": 1, "object": "function:0x2012d0", "kind": "rename", "value": "from_old_build",
    })
    .to_string();
    raw_event(&db, "olduser", "annotation_added", &payload);
    let old_seq = events_with_subject(&db).last().unwrap().0;
    let f1 = damsel_project::ObjectId::parse("function:0x2012d0").unwrap();
    put_annotation(&mut store, &f1, AnnotationKind::Rename, "from_new_build", "newuser").unwrap();
    let rows = events_with_subject(&db);
    let retire = rows.last().unwrap();
    assert_eq!((retire.2.as_str(), retire.1.as_str()), ("annotation_undone", "damsel"));
    let conn = Connection::open(&db).unwrap();
    let payload: String = conn
        .query_row("SELECT payload FROM events WHERE seq = ?1", [retire.0], |r| r.get(0))
        .unwrap();
    assert_eq!(payload, format!(r#"{{"added_seq":{old_seq}}}"#));
    assert_eq!(undo_last_annotation(&mut store, "olduser").unwrap(), None);
}

#[test]
fn an_undone_row_of_the_older_build_is_honoured() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture_v2(dir.path());
    let mut store = open_store(&db, Create::Existing, &meta()).unwrap();
    let payload = serde_json::json!({
        "source_id": 1, "object": "function:0x2012d0", "kind": "rename", "value": "old_then_undone",
    })
    .to_string();
    raw_event(&db, "olduser", "annotation_added", &payload);
    let old_seq = events_with_subject(&db).last().unwrap().0;
    // Its undo, written by the older build without `subject`.
    raw_event(&db, "olduser", "annotation_undone", &format!(r#"{{"added_seq":{old_seq}}}"#));
    let before = events_with_subject(&db).len();
    let f1 = damsel_project::ObjectId::parse("function:0x2012d0").unwrap();
    put_annotation(&mut store, &f1, AnnotationKind::Rename, "next", "newuser").unwrap();
    assert_eq!(
        events_with_subject(&db).len(),
        before + 1,
        "an undone rename is not retired a second time"
    );
}

#[test]
fn an_event_that_names_another_object_is_not_retired() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture_v2(dir.path());
    let mut store = open_store(&db, Create::Existing, &meta()).unwrap();
    // Same subject text as the object below, but the payload is of
    // another object: the subject only finds candidates.
    let payload = serde_json::json!({
        "source_id": 1, "object": "function:0x201300", "kind": "rename", "value": "elsewhere",
    })
    .to_string();
    Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO events (actor, origin, kind, payload, subject)
             VALUES ('alice', 'annotation', 'annotation_added', ?1, 'function:0x2012d0')",
            [payload],
        )
        .unwrap();
    let before = events_with_subject(&db).len();
    let f1 = damsel_project::ObjectId::parse("function:0x2012d0").unwrap();
    put_annotation(&mut store, &f1, AnnotationKind::Rename, "mine", "alice").unwrap();
    assert_eq!(events_with_subject(&db).len(), before + 1, "no retire row was written");
}

#[test]
fn a_read_only_version_2_project_says_how_to_upgrade_it() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let db = fixture_v2(dir.path());
    std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o444)).unwrap();
    if std::fs::OpenOptions::new().write(true).open(&db).is_ok() {
        eprintln!("skipped: file permissions do not apply to this user");
        return;
    }
    let error = open_store(&db, Create::Existing, &meta()).err().expect("cannot migrate");
    let text = error.to_string();
    assert!(matches!(error, damsel_project::StoreError::Sqlite(_)), "{text}");
    assert!(
        text.contains("written by an older version")
            && text.contains("opened once with write access"),
        "{text}"
    );
}
