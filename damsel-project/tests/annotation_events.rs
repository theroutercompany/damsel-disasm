//! The audit rows of a short fixed sequence, written out in full.

mod support;

use damsel_project::{AnnotationKind, put_annotation, undo_last_annotation};
use support::{function, project};

type Row = (i64, String, String, String, Option<String>);

fn rows(db: &std::path::Path) -> Vec<Row> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut stmt = conn
        .prepare("SELECT seq, actor, origin, kind, payload, subject FROM events ORDER BY seq")
        .unwrap();
    stmt.query_map([], |r| {
        let payload: String = r.get(4)?;
        // The payload fields that matter, in a fixed order.
        let value: serde_json::Value = serde_json::from_str(&payload).unwrap_or_default();
        let fields = ["kind", "object", "value", "added_seq"]
            .iter()
            .filter_map(|k| value.get(k).map(|v| format!("{k}={v}")))
            .collect::<Vec<_>>()
            .join(",");
        Ok((r.get(0)?, r.get(1)?, r.get(3)?, fields, r.get(5)?))
    })
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

#[test]
fn three_renames_a_comment_and_an_undo() {
    let dir = tempfile::tempdir().unwrap();
    let (db, mut store) = project(dir.path(), 2);
    let object = function(0);
    let name = object.as_str().to_string();
    for value in ["r1", "r2", "r3"] {
        put_annotation(&mut store, &object, AnnotationKind::Rename, value, "alice").unwrap();
    }
    put_annotation(&mut store, &object, AnnotationKind::Comment, "note", "alice").unwrap();
    let undone = undo_last_annotation(&mut store, "alice").unwrap().unwrap();
    assert_eq!(undone.value, "note");

    let row = |seq: i64, actor: &str, kind: &str, fields: String, subject: Option<String>| {
        (seq, actor.to_string(), kind.to_string(), fields, subject)
    };
    let added = |seq: i64, kind: &str, value: &str| {
        row(
            seq,
            "alice",
            "annotation_added",
            format!("kind=\"{kind}\",object=\"{name}\",value=\"{value}\""),
            Some(name.clone()),
        )
    };
    let retired = |seq: i64, of: i64| {
        row(
            seq,
            "damsel",
            "annotation_undone",
            format!("added_seq={of}"),
            Some(of.to_string()),
        )
    };
    let all = rows(&db);
    let first = all[1].0; // the event after `source_added`
    assert_eq!(all[0].2, "source_added");
    assert_eq!(
        all[1..].to_vec(),
        vec![
            added(first, "rename", "r1"),
            added(first + 1, "rename", "r2"),
            retired(first + 2, first),
            added(first + 3, "rename", "r3"),
            retired(first + 4, first + 1),
            added(first + 5, "comment", "note"),
            row(
                first + 6,
                "alice",
                "annotation_undone",
                format!("kind=\"comment\",object=\"{name}\",value=\"note\",added_seq={}", first + 5),
                Some((first + 5).to_string()),
            ),
        ]
    );
}
