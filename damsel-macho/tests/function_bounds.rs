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
    bounds_of(&load(&path).expect("fixture loads")).expect("fixture analyzes")
}

/// The bounds of an image; `None` when it cannot be ingested.
fn bounds_of(image: &damsel_core::BinaryImage) -> Option<BTreeMap<u64, (u64, String)>> {
    let dir = tempfile::tempdir().unwrap();
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("00000000-bounds-test-00000000001"),
        name: "bounds-test".to_string(),
        analyzer_version: VERSION.to_string(),
    };
    let mut store = open_store(&dir.path().join("project.db"), Create::New, &meta).unwrap();
    let outcome = ingest_binary_image(&mut store, image, VERSION).ok()?;
    let seeds: Vec<u64> = function_summaries(&store)
        .unwrap()
        .iter()
        .map(|function| function.address)
        .collect();
    harvest_xrefs_and_recover(&mut store, image, outcome.source_id, &seeds, VERSION).ok()?;

    let hex = |text: &str| u64::from_str_radix(text.trim_start_matches("0x"), 16).unwrap();
    Some(
        store
            .facts_of_kinds(&["function_bound"])
            .unwrap()
            .iter()
            .map(|fact| {
                let (range, stop) = fact.payload.split_once("|stop=").expect("bound payload");
                let (start, end) = range.split_once('-').expect("bound range");
                (hex(start), (hex(end), stop.to_string()))
            })
            .collect(),
    )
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

/// Cold paths after the return end in a branch back into the function,
/// so no terminator closes the bound: it runs to the next function.
#[test]
fn bound_covers_cold_paths_after_the_return() {
    let bounds = bounds("adversarial/swift-rich-arm64");
    // _main: three b.hs go to blocks at 0x100000fb0, 0x100000fd0 and
    // 0x100000ff0, after the ret at 0x100000fac; each ends in `b` back.
    assert_eq!(
        bounds[&0x1_0000_0d68],
        (0x1_0000_1010, "seed_boundary".to_string())
    );
}

/// A function with nothing after its return keeps its bound.
#[test]
fn bound_still_ends_at_a_return_nothing_passes() {
    let bounds = bounds("swift-sample");
    assert_eq!(
        bounds[&0x1_0000_08b0],
        (0x1_0000_08dc, "return".to_string())
    );
    let bounds = bounds_of(
        &load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/arm64-symbolized"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        bounds[&0x1_0000_0460],
        (0x1_0000_04a0, "return".to_string())
    );
}

/// In every fixture, no bound is empty and none crosses the start of the
/// next function.
#[test]
fn bounds_never_cross_the_next_function() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin");
    let mut checked = 0;
    for directory in [root.clone(), root.join("adversarial")] {
        for entry in std::fs::read_dir(&directory).expect("fixture directory") {
            let path = entry.expect("directory entry").path();
            let Ok(image) = load(&path) else { continue };
            let Some(bounds) = bounds_of(&image) else {
                continue;
            };
            let starts: Vec<u64> = bounds.keys().copied().collect();
            for (index, (start, (end, _))) in bounds.iter().enumerate() {
                assert!(end > start, "{}: {start:#x}", path.display());
                if let Some(next) = starts.get(index + 1) {
                    assert!(
                        end <= next,
                        "{}: {start:#x}-{end:#x} crosses {next:#x}",
                        path.display()
                    );
                }
                checked += 1;
            }
        }
    }
    assert!(checked > 100, "only {checked} bounds checked");
}
