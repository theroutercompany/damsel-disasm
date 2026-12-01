//! The xref and recovery passes as one pipeline: the store holds what
//! the two passes write when run one after the other.

use damsel_macho::{
    harvest_xrefs, harvest_xrefs_and_recover, ingest_binary_image, load, recover_functions,
};
use damsel_project::{
    AnalysisFact, AnalysisProjectMeta, Confidence, Create, FactKind, FactProvenance, ObjectId,
    ProjectId, ProjectStore, StoreHandle, TypedStore, function_summaries, open_store,
};
use std::path::{Path, PathBuf};

const VERSION: &str = "0.1.0";

fn meta() -> AnalysisProjectMeta {
    AnalysisProjectMeta {
        project_id: ProjectId::new("00000000-pipeline-test-0000000001"),
        name: "pipeline-test".to_string(),
        analyzer_version: VERSION.to_string(),
    }
}

/// Every file under `fixtures/bin` and `fixtures/bin/adversarial`.
fn fixture_paths() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin");
    let mut paths = Vec::new();
    for directory in [root.clone(), root.join("adversarial")] {
        for entry in std::fs::read_dir(&directory).expect("read fixture directory") {
            let path = entry.expect("fixture directory entry").path();
            if path.is_file() {
                paths.push(path);
            }
        }
    }
    paths.sort();
    paths
}

/// The rows of `facts` in the order they were written.
fn fact_rows(
    db: &Path,
) -> Vec<(
    i64,
    i64,
    Option<i64>,
    String,
    String,
    String,
    String,
    String,
)> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT fact_id, source_id, object_id, kind, payload, confidence,
                    provenance_pass, analyzer_version
             FROM facts ORDER BY fact_id",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            ))
        })
        .unwrap();
    rows.map(Result::unwrap).collect()
}

struct Analyzed {
    store: StoreHandle,
    db: PathBuf,
    source_id: i64,
    seeds: Vec<u64>,
}

/// Ingest `image` into a new store under `dir`, optionally with one xref
/// fact that an earlier run left behind.
fn ingested(
    dir: &Path,
    image: &damsel_core::BinaryImage,
    earlier_call_target: Option<u64>,
) -> Option<Analyzed> {
    let db = dir.join("project.db");
    let mut store = open_store(&db, Create::New, &meta()).unwrap();
    let outcome = ingest_binary_image(&mut store, image, VERSION).ok()?;
    let seeds: Vec<u64> = function_summaries(&store)
        .unwrap()
        .iter()
        .map(|function| function.address)
        .collect();
    if let Some(target) = earlier_call_target {
        store
            .put_fact(AnalysisFact {
                source_id: outcome.source_id,
                object_id: Some(ObjectId::new("instruction", "0x1".to_string())),
                kind: FactKind::new("xref"),
                payload: format!("call|to=function:{target:#x}"),
                confidence: Confidence::Strong,
                provenance: FactProvenance::analyzer("xref_v1", VERSION),
            })
            .unwrap();
    }
    Some(Analyzed {
        store,
        db,
        source_id: outcome.source_id,
        seeds,
    })
}

/// Runs both ways on one image and compares outcomes, canonical exports
/// and the fact rows in write order. Returns the number of xref facts.
fn compare(image: &damsel_core::BinaryImage, earlier_call_target: Option<u64>) -> Option<usize> {
    let two_dir = tempfile::tempdir().unwrap();
    let one_dir = tempfile::tempdir().unwrap();
    let mut two = ingested(two_dir.path(), image, earlier_call_target)?;
    let mut one = ingested(one_dir.path(), image, earlier_call_target)?;

    let xrefs = harvest_xrefs(&mut two.store, image, two.source_id, &two.seeds, VERSION);
    let recovery = recover_functions(&mut two.store, image, two.source_id, &two.seeds, VERSION);
    let both = harvest_xrefs_and_recover(&mut one.store, image, one.source_id, &one.seeds, VERSION);
    let (Ok(xrefs), Ok(recovery)) = (xrefs, recovery) else {
        assert!(both.is_err(), "the pipeline succeeded where a pass failed");
        return None;
    };
    assert_eq!(both.expect("pipeline"), (xrefs, recovery));
    assert_eq!(
        one.store.export_canonical().unwrap(),
        two.store.export_canonical().unwrap()
    );
    drop((one.store, two.store));
    assert_eq!(fact_rows(&one.db), fact_rows(&two.db));
    Some(xrefs.xref_count)
}

#[test]
fn pipeline_stores_what_the_two_passes_store() {
    let mut compared = 0;
    let mut xref_facts = 0;
    for path in fixture_paths() {
        let Ok(image) = load(&path) else {
            continue;
        };
        if let Some(count) = compare(&image, None) {
            compared += 1;
            xref_facts += count;
        }
    }
    assert!(compared >= 10, "only {compared} fixtures compared");
    assert!(xref_facts > 100, "only {xref_facts} xref facts compared");
}

/// Recovery promotes the call targets of every stored xref fact of the
/// source, also of one that an earlier run wrote. The pipeline reads
/// those before it starts.
#[test]
fn pipeline_sees_call_targets_stored_earlier() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/arm64-symbolized");
    let image = load(&path).unwrap();
    let text = image
        .sections()
        .iter()
        .find(|section| section.executable && section.size >= 16 && !section.name.contains("stub"))
        .expect("an executable section");

    // An address inside the text that is no seed: recovery makes it a
    // rank-6 function only because of the earlier fact.
    let dir = tempfile::tempdir().unwrap();
    let probe = ingested(dir.path(), &image, None).unwrap();
    let target = (text.address..text.address + text.size)
        .step_by(4)
        .find(|address| !probe.seeds.contains(address))
        .expect("a non-seed address");
    drop(probe);

    compare(&image, Some(target)).expect("both ways analyze the fixture");

    let dir = tempfile::tempdir().unwrap();
    let mut analyzed = ingested(dir.path(), &image, Some(target)).unwrap();
    let (_, recovery) = harvest_xrefs_and_recover(
        &mut analyzed.store,
        &image,
        analyzed.source_id,
        &analyzed.seeds,
        VERSION,
    )
    .unwrap();
    assert!(recovery.rank6_seeded >= 1);
    let promoted = analyzed
        .store
        .facts_for_source(analyzed.source_id)
        .unwrap()
        .into_iter()
        .any(|fact| {
            fact.kind.as_str() == "seed"
                && fact.payload == "call_target"
                && fact
                    .object_id
                    .as_ref()
                    .map(|object| object.as_str().to_string())
                    == Some(format!("function:{target:#x}"))
        });
    assert!(promoted, "no rank-6 seed at {target:#x}");
}

/// Called from a rayon worker, the passes must not wait for the pool the
/// caller is blocking: with one worker that would never end.
#[test]
fn passes_finish_when_called_from_a_pool_worker() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/objc-sample");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let image = load(&path).unwrap();
        // A seed at the start of every executable section: several chunks.
        let seeds: Vec<u64> = image
            .sections()
            .iter()
            .filter(|section| section.executable && section.size > 0)
            .map(|section| section.address)
            .collect();
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        let outcomes = pool.install(|| {
            let two_dir = tempfile::tempdir().unwrap();
            let mut two = ingested(two_dir.path(), &image, None).unwrap();
            let xrefs = harvest_xrefs(&mut two.store, &image, two.source_id, &seeds, VERSION);
            let recovery =
                recover_functions(&mut two.store, &image, two.source_id, &seeds, VERSION);
            let one_dir = tempfile::tempdir().unwrap();
            let mut one = ingested(one_dir.path(), &image, None).unwrap();
            let both =
                harvest_xrefs_and_recover(&mut one.store, &image, one.source_id, &seeds, VERSION);
            (xrefs.unwrap(), recovery.unwrap(), both.unwrap())
        });
        let _ = sender.send(outcomes);
    });
    let (xrefs, recovery, both) = receiver
        .recv_timeout(std::time::Duration::from_secs(120))
        .expect("the passes did not finish on a pool worker");
    assert_eq!(both, (xrefs, recovery));
    assert!(xrefs.xref_count > 0);
}
