//! `put_annotations_of_actors`: annotations of several actors in one
//! transaction, all of them or none, with the navigation index kept fresh.
//!
//! One test only: it sets a process-wide debug hook, so no other test of
//! this binary may run beside it.

mod support;

use damsel_project::nav::{self, NavStatus};
use damsel_project::{
    AnnotationKind, NewAnnotation, list_annotations, put_annotations_of_actors,
};
use support::{function, project};

fn item(actor: &str, index: u64, value: &str) -> (String, NewAnnotation) {
    (
        actor.to_string(),
        NewAnnotation {
            object_id: function(index),
            kind: AnnotationKind::Comment,
            value: value.to_string(),
        },
    )
}

fn event_count(db: &std::path::Path) -> i64 {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0)).unwrap()
}

#[test]
fn several_actors_are_stored_all_or_none() {
    let dir = tempfile::tempdir().unwrap();
    let (db, mut store) = project(dir.path(), 3);
    drop(nav::open(&store).unwrap());

    // All of it: each row under its own actor, in input order.
    let both = [item("alice", 0, "a0"), item("bob", 1, "b1"), item("alice", 2, "a2")];
    let stored = put_annotations_of_actors(&mut store, &both).unwrap();
    assert_eq!(stored.len(), 3);
    let rows = list_annotations(&store).unwrap();
    let mut seen: Vec<_> = rows.iter().map(|r| (r.actor.as_str(), r.value.as_str())).collect();
    seen.sort();
    assert_eq!(seen, [("alice", "a0"), ("alice", "a2"), ("bob", "b1")]);
    let (_, status) = nav::open(&store).unwrap();
    assert_eq!(status, NavStatus::Fresh);
    let events_before = event_count(&db);

    // None of it: the write for the second actor fails after the first
    // actor's rows were written.
    // SAFETY: this is the only test of the binary; no other thread reads
    // the environment.
    unsafe { std::env::set_var("DAMSEL_DEBUG_FAIL_ANNOTATION_ACTOR", "carol") };
    let failing = [item("dave", 0, "d0"), item("carol", 1, "c1"), item("dave", 2, "d2")];
    let result = put_annotations_of_actors(&mut store, &failing);
    unsafe { std::env::remove_var("DAMSEL_DEBUG_FAIL_ANNOTATION_ACTOR") };
    assert!(result.is_err());
    let rows = list_annotations(&store).unwrap();
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows.iter().all(|r| r.actor != "dave"), "{rows:?}");
    assert_eq!(event_count(&db), events_before, "no audit event of the failed write");
    let (index, status) = nav::open(&store).unwrap();
    assert_eq!(status, NavStatus::Fresh, "a failed write leaves the index in step");
    assert_eq!(index.annotations().unwrap().len(), 3);
}
