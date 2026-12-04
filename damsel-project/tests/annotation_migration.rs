//! A project written before the audit-log lookup column opens, is
//! migrated, and keeps undo and replace behaviour; the lookup is an index
//! search.

mod support;

use damsel_project::{
    AnnotationKind, Create, SCHEMA_VERSION, list_annotations, open_store, put_annotation,
    undo_last_annotation,
};
use rusqlite::Connection;
use support::{function, meta, project};

/// Rewrite a project file into the previous layout: no lookup column, no
/// lookup index, the previous schema version.
fn downgrade(db: &std::path::Path) {
    let conn = Connection::open(db).unwrap();
    conn.execute_batch("DROP INDEX IF EXISTS events_kind_subject").unwrap();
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
fn the_rename_lookup_is_an_index_search() {
    let dir = tempfile::tempdir().unwrap();
    let (db, store) = project(dir.path(), 2);
    drop(store);
    let conn = Connection::open(&db).unwrap();
    let plan: Vec<String> = conn
        .prepare(
            "EXPLAIN QUERY PLAN SELECT seq, payload FROM events
             WHERE kind = 'annotation_added' AND subject = ?1 ORDER BY seq",
        )
        .unwrap()
        .query_map(["function:0x1000"], |r| r.get::<_, String>(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let plan = plan.join("; ");
    assert!(
        plan.contains("USING INDEX events_kind_subject (kind=? AND subject=?)"),
        "plan: {plan}"
    );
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
