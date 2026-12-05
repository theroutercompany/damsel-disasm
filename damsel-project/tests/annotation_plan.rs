//! The statements that retire a replaced rename and read the annotation
//! facts are index searches, checked on the text the code runs.

mod support;

use damsel_project::{
    AnnotationKind, RETIRE_ADDED_NULL_SQL, RETIRE_ADDED_SQL, RETIRE_UNDONE_NULL_SQL,
    RETIRE_UNDONE_SQL, annotation_facts_sql, put_annotation,
};
use rusqlite::Connection;
use support::{function, project};

fn plan(conn: &Connection, sql: &str, params: &[&dyn rusqlite::ToSql]) -> String {
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let lines: Vec<String> = stmt
        .query_map(params, |r| r.get::<_, String>(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    lines.join("; ")
}

#[test]
fn retirement_reads_through_the_events_index() {
    let dir = tempfile::tempdir().unwrap();
    let (db, mut store) = project(dir.path(), 300);
    for i in 0..300 {
        put_annotation(&mut store, &function(i), AnnotationKind::Tag, "t", "alice").unwrap();
    }
    drop(store);
    let conn = Connection::open(&db).unwrap();
    let added = plan(&conn, RETIRE_ADDED_SQL, &[&"function:0x1000", &5i64]);
    assert!(added.contains("SEARCH events USING INDEX events_kind_subject (kind=? AND subject=?)"), "{added}");
    let added_null = plan(&conn, RETIRE_ADDED_NULL_SQL, &[&5i64]);
    assert!(added_null.contains("SEARCH events USING INDEX events_kind_subject"), "{added_null}");
    assert!(!added_null.contains("SCAN"), "{added_null}");
    let undone = plan(&conn, RETIRE_UNDONE_SQL, &[&"5"]);
    assert!(undone.contains("SEARCH events USING COVERING INDEX events_kind_subject"), "{undone}");
    let undone_null = plan(&conn, RETIRE_UNDONE_NULL_SQL, &[]);
    assert!(undone_null.contains("SEARCH events USING INDEX events_kind_subject"), "{undone_null}");
    assert!(!undone_null.contains("SCAN"), "{undone_null}");
}

#[test]
fn the_annotation_read_is_an_index_search() {
    let dir = tempfile::tempdir().unwrap();
    let (db, mut store) = project(dir.path(), 300);
    put_annotation(&mut store, &function(1), AnnotationKind::Tag, "t", "alice").unwrap();
    drop(store);
    let conn = Connection::open(&db).unwrap();
    let plan = plan(&conn, &annotation_facts_sql(), &[]);
    assert!(plan.contains("SEARCH f USING INDEX facts_annotation"), "{plan}");
    assert!(!plan.contains("SCAN f"), "{plan}");
}
