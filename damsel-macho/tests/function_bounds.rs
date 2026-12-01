//! Stored function bounds cover the blocks a function branches to after
//! its first return.

use damsel_macho::{harvest_xrefs_and_recover, ingest_binary_image, load};
use damsel_project::{
    AnalysisProjectMeta, Create, ProjectId, ProjectStore, function_summaries, open_store,
};
use std::collections::BTreeMap;
use std::path::Path;

const VERSION: &str = "0.1.0";

/// Analyze a fixture and return its bounds: start to `(end, stop reason)`.
fn bounds(fixture: &str) -> BTreeMap<u64, (u64, String)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(fixture);
    let image = load(&path).expect("fixture loads");
    let dir = tempfile::tempdir().unwrap();
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("00000000-bounds-test-00000000001"),
        name: "bounds-test".to_string(),
        analyzer_version: VERSION.to_string(),
    };
    let mut store = open_store(&dir.path().join("project.db"), Create::New, &meta).unwrap();
    let outcome = ingest_binary_image(&mut store, &image, VERSION).expect("ingest");
    let seeds: Vec<u64> = function_summaries(&store)
        .unwrap()
        .iter()
        .map(|function| function.address)
        .collect();
    harvest_xrefs_and_recover(&mut store, &image, outcome.source_id, &seeds, VERSION)
        .expect("xrefs and recovery");

    let hex = |text: &str| u64::from_str_radix(text.trim_start_matches("0x"), 16).unwrap();
    store
        .facts_of_kinds(&["function_bound"])
        .unwrap()
        .iter()
        .map(|fact| {
            let (range, stop) = fact.payload.split_once("|stop=").expect("bound payload");
            let (start, end) = range.split_once('-').expect("bound range");
            (hex(start), (hex(end), stop.to_string()))
        })
        .collect()
}

/// `publicAdd` and `chooseValue` branch to overflow traps that the
/// compiler placed after their `ret`.
#[test]
fn bound_covers_trap_blocks_after_the_return() {
    let bounds = bounds("swift-sample");
    // publicAdd: tbnz at 0x100000858 goes to the brk at 0x10000086c,
    // after the ret at 0x100000868.
    assert_eq!(
        bounds[&0x1_0000_0840],
        (0x1_0000_0870, "trap".to_string()),
        "publicAdd"
    );
    // chooseValue: two brk blocks at 0x1000009e4 and 0x1000009e8.
    assert_eq!(
        bounds[&0x1_0000_0908],
        (0x1_0000_09ec, "trap".to_string()),
        "chooseValue"
    );
}
