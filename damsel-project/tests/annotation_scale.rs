//! Wall-clock measurement of batches on a real project, for the pull
//! request. Ignored: set `DAMSEL_SCALE_PROJECT` to the path of a copy of a
//! project database (it is modified) and run
//! `cargo test --release -p damsel-project --test annotation_scale -- --ignored --nocapture`.

use damsel_project::{
    AnnotationKind, Create, NewAnnotation, ObjectId, ProjectStore, open_store, put_annotation,
    put_annotations, undo_last_annotation,
};
use std::time::Instant;

#[test]
#[ignore]
fn batch_timings() {
    let path = std::env::var("DAMSEL_SCALE_PROJECT").expect("DAMSEL_SCALE_PROJECT");
    let path = std::path::PathBuf::from(path);
    let meta = {
        let store = open_store(&path, Create::Existing, &placeholder()).unwrap();
        store.meta().unwrap()
    };
    let mut store = open_store(&path, Create::Existing, &meta).unwrap();
    let objects: Vec<ObjectId> = store
        .facts_of_kinds(&["function_bound"])
        .unwrap()
        .into_iter()
        .filter_map(|f| f.object_id)
        .collect();
    println!("functions: {}", objects.len());
    let batch = |from: usize, count: usize, tag: &str| -> Vec<NewAnnotation> {
        (0..count)
            .map(|i| NewAnnotation {
                object_id: objects[(from + i) % objects.len()].clone(),
                kind: AnnotationKind::Rename,
                value: format!("{tag}_{i}"),
            })
            .collect()
    };
    let started = Instant::now();
    for item in batch(0, 1000, "single") {
        put_annotation(&mut store, &item.object_id, item.kind, &item.value, "bench").unwrap();
    }
    println!("1,000 one by one: {:?}", started.elapsed());
    for count in [1_000usize, 10_000, 100_000] {
        let items = batch(0, count, "batch");
        let started = Instant::now();
        put_annotations(&mut store, &items, "bench").unwrap();
        println!("batch of {count} renames: {:?}", started.elapsed());
    }
    let started = Instant::now();
    undo_last_annotation(&mut store, "bench").unwrap();
    println!("one undo after the batches: {:?}", started.elapsed());
}

fn placeholder() -> damsel_project::AnalysisProjectMeta {
    damsel_project::AnalysisProjectMeta {
        project_id: damsel_project::ProjectId::new("x"),
        name: "x".to_string(),
        analyzer_version: "x".to_string(),
    }
}
