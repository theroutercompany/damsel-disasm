//! The cost of one rename does not grow with the annotations already
//! made. Cost is the number of virtual machine instructions SQLite runs,
//! not time.

mod support;

use damsel_project::{AnnotationKind, list_annotations, put_annotation};
use support::{function, install_step_counter, project, steps_of};

/// Steps of one rename that replaces an earlier rename, in a project whose
/// audit log already holds `history` annotation events.
fn rename_steps(history: u64) -> u64 {
    install_step_counter();
    let dir = tempfile::tempdir().unwrap();
    let (db, mut store) = project(dir.path(), 4);
    let object = function(0);
    // A few annotations through the API, the rest of the history as audit
    // rows written directly: building 10,000 through the API is the
    // quadratic cost under test.
    for i in 0..50 {
        let other = function(1 + i % 3);
        put_annotation(&mut store, &other, AnnotationKind::Tag, &format!("t{i}"), "alice").unwrap();
    }
    put_annotation(&mut store, &object, AnnotationKind::Rename, "before", "alice").unwrap();
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch("BEGIN").unwrap();
        let mut insert = conn
            .prepare(
                "INSERT INTO events (actor, origin, kind, payload, subject)
                 VALUES ('alice', 'annotation', 'annotation_added', ?1, ?2)",
            )
            .unwrap();
        for i in 0..history {
            let object = format!("function:{:#x}", 0x9000 + i);
            let payload = serde_json::json!({
                "source_id": 1,
                "object": object,
                "kind": "comment",
                "value": format!("note {i}"),
            })
            .to_string();
            insert.execute([payload, object]).unwrap();
        }
        drop(insert);
        conn.execute_batch("COMMIT").unwrap();
    }
    let (result, steps) = steps_of(|| {
        put_annotation(&mut store, &object, AnnotationKind::Rename, "after", "alice")
    });
    result.unwrap();
    steps
}

#[test]
fn one_rename_costs_the_same_at_any_history_size() {
    let small = rename_steps(100);
    let large = rename_steps(10_000);
    assert!(
        large <= small * 2,
        "a rename took {small} steps at 100 earlier annotations and {large} at 10,000"
    );
}

/// Steps of `list_annotations` with five annotations among `functions`
/// functions (three facts each).
fn list_steps(functions: u64) -> u64 {
    install_step_counter();
    let dir = tempfile::tempdir().unwrap();
    let (_, mut store) = project(dir.path(), functions);
    for i in 0..5 {
        put_annotation(&mut store, &function(i), AnnotationKind::Tag, "t", "alice").unwrap();
    }
    let (listed, steps) = steps_of(|| list_annotations(&store));
    assert_eq!(listed.unwrap().len(), 5);
    steps
}

#[test]
fn listing_costs_the_same_at_any_number_of_facts() {
    let small = list_steps(100);
    let large = list_steps(10_000);
    assert!(
        large <= small * 2,
        "listing took {small} steps at 300 facts and {large} at 30,000"
    );
}
