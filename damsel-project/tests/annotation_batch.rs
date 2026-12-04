//! `put_annotations`: many annotations of one actor in one transaction,
//! the same stored result as writing them one by one, a cost that grows
//! with the batch and not with its square, and `list_annotations` equal
//! to a filter over all facts.

mod support;

use damsel_project::nav::{self, NavStatus};
use damsel_project::{
    AnnotationKind, AnnotationRecord, Confidence, NewAnnotation, ProjectStore, StoreHandle, StoredAnnotation, list_annotations, put_annotation,
    put_annotations, undo_last_annotation,
};
use std::path::Path;
use support::{function, install_step_counter, project, steps_of};

use AnnotationKind::{Comment, Rename, Tag};

type Step = (u64, AnnotationKind, &'static str);

/// Batches of one actor each: renames, comments and tags mixed, an object
/// renamed three times in one batch, an object renamed again by another
/// actor in a later batch, and an empty batch.
fn scenario() -> Vec<(&'static str, Vec<Step>)> {
    vec![
        (
            "alice",
            vec![
                (1, Rename, "one"),
                (1, Comment, "note"),
                (2, Rename, "two"),
                (2, Tag, "x"),
            ],
        ),
        ("bob", vec![(1, Rename, "bob_one"), (1, Tag, "x")]),
        (
            "alice",
            vec![
                (1, Rename, "t1"),
                (1, Rename, "t2"),
                (1, Rename, "t3"),
                (3, Comment, "c"),
                (1, Tag, "x"),
                (3, Rename, "r3"),
                (3, Rename, "r3b"),
                (2, Comment, "note"),
            ],
        ),
        ("alice", vec![]),
        ("bob", vec![(3, Rename, "bob_three"), (2, Rename, "bob_two")]),
    ]
}

fn events(db: &Path) -> Vec<(i64, String, String, String, String)> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut stmt = conn
        .prepare("SELECT seq, actor, origin, kind, payload FROM events ORDER BY seq")
        .unwrap();
    stmt.query_map([], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
    })
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

fn facts(store: &StoreHandle) -> Vec<String> {
    store.facts().unwrap().iter().map(|f| format!("{f:?}")).collect()
}

fn nav_rows(store: &StoreHandle, functions: u64) -> (Vec<String>, Vec<Option<String>>) {
    let (index, status) = nav::open(store).unwrap();
    assert_eq!(status, NavStatus::Fresh, "the write patched the index");
    let annotations = index
        .annotations()
        .unwrap()
        .into_iter()
        .map(|a| format!("{}|{}|{}|{}", a.object, a.kind, a.value, a.actor))
        .collect();
    let names = (0..functions)
        .map(|i| {
            let address = 0x1000 + i * 0x100;
            index.function_at(address).unwrap().and_then(|f| f.name)
        })
        .collect();
    (annotations, names)
}

fn items(steps: &[Step]) -> Vec<NewAnnotation> {
    steps
        .iter()
        .map(|(f, kind, value)| NewAnnotation {
            object_id: function(*f),
            kind: *kind,
            value: value.to_string(),
        })
        .collect()
}

fn undo_all(store: &mut StoreHandle, db: &Path) -> Vec<(Option<AnnotationRecord>, Vec<String>, usize)> {
    let mut log = Vec::new();
    for actor in ["alice", "bob"] {
        loop {
            let undone = undo_last_annotation(store, actor).unwrap();
            let done = undone.is_none();
            log.push((undone, facts(store), events(db).len()));
            if done {
                break;
            }
        }
    }
    log
}

#[test]
fn batch_equals_one_by_one() {
    let one_dir = tempfile::tempdir().unwrap();
    let batch_dir = tempfile::tempdir().unwrap();
    let (one_db, mut one) = project(one_dir.path(), 4);
    let (batch_db, mut batch) = project(batch_dir.path(), 4);
    // Both projects keep a navigation index that each write patches.
    drop(nav::open(&one).unwrap());
    drop(nav::open(&batch).unwrap());

    let mut one_stored: Vec<StoredAnnotation> = Vec::new();
    let mut batch_stored: Vec<StoredAnnotation> = Vec::new();
    for (actor, steps) in scenario() {
        for (f, kind, value) in &steps {
            one_stored.push(put_annotation(&mut one, &function(*f), *kind, value, actor).unwrap());
        }
        let stored = put_annotations(&mut batch, &items(&steps), actor).unwrap();
        assert_eq!(stored.len(), steps.len());
        batch_stored.extend(stored);
    }
    assert_eq!(one_stored, batch_stored, "source ids and event seqs");
    assert_eq!(facts(&one), facts(&batch));
    assert_eq!(events(&one_db), events(&batch_db), "events, retired events included");
    assert_eq!(
        list_annotations(&one).unwrap(),
        list_annotations(&batch).unwrap()
    );
    let patched = nav_rows(&batch, 4);
    assert_eq!(patched, nav_rows(&one, 4), "index rows");
    // The patched index holds what a rebuild holds.
    let rebuilt = nav::rebuild(&batch).unwrap();
    let rebuilt_annotations: Vec<String> = rebuilt
        .annotations()
        .unwrap()
        .into_iter()
        .map(|a| format!("{}|{}|{}|{}", a.object, a.kind, a.value, a.actor))
        .collect();
    assert_eq!(patched.0, rebuilt_annotations);
    drop(rebuilt);

    // Undo one step at a time until nothing is left.
    let one_undo = undo_all(&mut one, &one_db);
    let batch_undo = undo_all(&mut batch, &batch_db);
    assert_eq!(one_undo, batch_undo);
    assert_eq!(events(&one_db), events(&batch_db));
    assert_eq!(nav_rows(&batch, 4), nav_rows(&one, 4));
}

#[test]
fn a_rename_replaced_in_a_batch_is_not_returned_by_undo() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut store) = project(dir.path(), 2);
    put_annotations(
        &mut store,
        &items(&[(0, Rename, "a"), (0, Rename, "b"), (0, Rename, "c")]),
        "alice",
    )
    .unwrap();
    let undone = undo_last_annotation(&mut store, "alice").unwrap().unwrap();
    assert_eq!(undone.value, "c");
    assert_eq!(undo_last_annotation(&mut store, "alice").unwrap(), None);
}

#[test]
fn an_empty_batch_stores_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (db, mut store) = project(dir.path(), 2);
    let before = (facts(&store), events(&db));
    assert_eq!(put_annotations(&mut store, &[], "alice").unwrap(), vec![]);
    assert_eq!((facts(&store), events(&db)), before);
}

#[test]
fn a_failing_item_stores_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (db, mut store) = project(dir.path(), 4);
    put_annotation(&mut store, &function(0), Rename, "kept", "alice").unwrap();
    let before = (facts(&store), events(&db));
    // Fault injection: the audit row of one value fails, after the rows
    // of the items before it were written.
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER fail_one BEFORE INSERT ON events
             WHEN NEW.kind = 'annotation_added' AND NEW.payload LIKE '%poison%'
             BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )
        .unwrap();
    let result = put_annotations(
        &mut store,
        &items(&[
            (0, Rename, "replaces_kept"),
            (1, Comment, "fine"),
            (2, Rename, "poison"),
            (3, Tag, "never"),
        ]),
        "alice",
    );
    assert!(result.is_err());
    assert_eq!((facts(&store), events(&db)), before);
    // The store still writes afterwards.
    put_annotations(&mut store, &items(&[(1, Comment, "fine")]), "alice").unwrap();
}

#[test]
fn an_undone_rename_is_not_retired_again() {
    let dir = tempfile::tempdir().unwrap();
    let (db, mut store) = project(dir.path(), 2);
    put_annotation(&mut store, &function(0), Rename, "a", "alice").unwrap();
    undo_last_annotation(&mut store, "alice").unwrap().unwrap();
    put_annotations(&mut store, &items(&[(0, Rename, "b")]), "alice").unwrap();
    let undone = events(&db).iter().filter(|e| e.3 == "annotation_undone").count();
    assert_eq!(undone, 1, "only the undo itself is an undone event");
}

#[test]
fn an_unusual_spelling_leaves_the_index_to_a_rebuild() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut store) = project(dir.path(), 2);
    drop(nav::open(&store).unwrap());
    let odd = damsel_project::ObjectId::new("function", "0x01000");
    let mut batch = items(&[(1, Rename, "fine")]);
    batch.push(NewAnnotation { object_id: odd, kind: Rename, value: "odd".to_string() });
    put_annotations(&mut store, &batch, "alice").unwrap();
    let (index, status) = nav::open(&store).unwrap();
    assert_eq!(status, NavStatus::Rebuilt, "the index was not moved to a key it does not match");
    assert_eq!(index.function_at(0x1100).unwrap().unwrap().name.as_deref(), Some("fine"));
}

/// Steps of a batch of `count` renames, each object renamed twice.
fn batch_steps(count: u64) -> u64 {
    install_step_counter();
    let dir = tempfile::tempdir().unwrap();
    let (_, mut store) = project(dir.path(), 1000);
    let batch: Vec<NewAnnotation> = (0..count)
        .map(|i| NewAnnotation {
            object_id: function(i / 2),
            kind: Rename,
            value: format!("name_{i}"),
        })
        .collect();
    let (result, steps) = steps_of(|| put_annotations(&mut store, &batch, "alice"));
    assert_eq!(result.unwrap().len() as u64, count);
    steps
}

#[test]
fn a_batch_costs_in_proportion_to_its_size() {
    let small = batch_steps(1000);
    let large = batch_steps(2000);
    assert!(
        large < small * 3,
        "1,000 renames took {small} steps and 2,000 took {large}"
    );
}

#[test]
fn listing_equals_a_filter_over_all_facts() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut store) = project(dir.path(), 60);
    put_annotations(&mut store, &items(&[(5, Rename, "five"), (5, Comment, "c")]), "alice").unwrap();
    put_annotations(&mut store, &items(&[(5, Rename, "five_bob"), (7, Tag, "t")]), "bob").unwrap();
    put_annotation(&mut store, &function(7), Tag, "t", "alice").unwrap();
    let mut expected: Vec<AnnotationRecord> = Vec::new();
    for fact in store.facts().unwrap() {
        let is_annotation = fact.kind.as_str() == "annotation"
            && fact.confidence == Confidence::UserAsserted
            && fact.provenance.pass == "user_v1";
        if !is_annotation {
            continue;
        }
        let (kind, rest) = fact.payload.split_once('|').unwrap();
        let (_, value) = rest.split_once('=').unwrap();
        expected.push(AnnotationRecord {
            source_id: fact.source_id,
            object_id: fact.object_id.clone().unwrap(),
            kind: AnnotationKind::from_str(kind).unwrap(),
            value: value.to_string(),
            actor: fact.provenance.analyzer_version.clone(),
        });
    }
    expected.sort_by(|l, r| {
        (l.object_id.as_str(), l.kind.as_str(), l.value.as_str()).cmp(&(
            r.object_id.as_str(),
            r.kind.as_str(),
            r.value.as_str(),
        ))
    });
    assert_eq!(expected.len(), 4);
    assert_eq!(list_annotations(&store).unwrap(), expected);
}
