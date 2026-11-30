//! `shape_map` gives every bounded function the shape of its own
//! disassembly window. The reference below disassembles each function with
//! a separate `disassemble_v2` call; `shape_map` must return the same map
//! however it shares work between the functions of one image.

use damsel_core::{
    BinaryImage, DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2, DisassemblyTarget,
};
use damsel_macho::{harvest_xrefs, ingest_binary_image, load, recover_functions};
use damsel_project::{
    AnalysisProjectMeta, Create, ProjectId, ProjectStore, StoreHandle, function_summaries,
    open_store,
};
use damsel_recon_catalog::matching::{shape_map, shape_signature};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const ANALYZER_VERSION: &str = "0.1.0";

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(name: &str) -> Self {
        let path =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create scratch directory");
        Self(path)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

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

/// Runs the analysis passes that produce function bounds, as `analyze` does.
fn analyzed_store(directory: &Path, image: &BinaryImage) -> Option<StoreHandle> {
    std::fs::create_dir_all(directory).expect("create project directory");
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("00000000-shape-map-000000000001"),
        name: "shape-map".to_string(),
        analyzer_version: ANALYZER_VERSION.to_string(),
    };
    let mut store = open_store(&directory.join("project.db"), Create::New, &meta).ok()?;
    let outcome = ingest_binary_image(&mut store, image, ANALYZER_VERSION).ok()?;
    let seeds: Vec<u64> = function_summaries(&store)
        .ok()?
        .iter()
        .map(|function| function.address)
        .collect();
    harvest_xrefs(
        &mut store,
        image,
        outcome.source_id,
        &seeds,
        ANALYZER_VERSION,
    )
    .ok()?;
    recover_functions(
        &mut store,
        image,
        outcome.source_id,
        &seeds,
        ANALYZER_VERSION,
    )
    .ok()?;
    Some(store)
}

/// One `disassemble_v2` call per bounded function.
fn per_function_shape_map(store: &StoreHandle, image: &BinaryImage) -> BTreeMap<u64, (u64, usize)> {
    let mut bounds: BTreeMap<u64, (u64, u64)> = BTreeMap::new();
    for fact in store.facts().expect("facts") {
        if fact.kind.as_str() != "function_bound" {
            continue;
        }
        let Some(object) = &fact.object_id else {
            continue;
        };
        let Ok(address) = u64::from_str_radix(object.key().trim_start_matches("0x"), 16) else {
            continue;
        };
        let Some(start) = fact
            .payload
            .split('-')
            .next()
            .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        else {
            continue;
        };
        let Some(end) = fact
            .payload
            .split('-')
            .nth(1)
            .map(|rest| rest.split('|').next().unwrap_or(""))
            .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        else {
            continue;
        };
        if end > start {
            bounds.insert(address, (start, end));
        }
    }

    let mut map = BTreeMap::new();
    for summary in function_summaries(store).expect("function summaries") {
        let Some((start, end)) = bounds.get(&summary.address) else {
            continue;
        };
        let request = DisassemblyRequestV2 {
            target: DisassemblyTarget::Address(*start),
            range: Some(*start..*end),
            limit: DisassemblyLimit::Unlimited,
            options: DisassemblyOptions {
                include_annotations: false,
                include_value_flow: false,
            },
        };
        let Ok(result) = damsel_macho::disassemble_v2(image, &request) else {
            continue;
        };
        if result.instructions.is_empty() {
            continue;
        }
        let signature = shape_signature(&result.instructions);
        map.insert(
            summary.address,
            (signature.hash, signature.instruction_count),
        );
    }
    map
}

#[test]
fn shape_map_matches_one_disassembly_per_function_on_every_fixture() {
    let scratch = ScratchDir::new("shape-map-equivalence");
    let mut images = 0usize;
    let mut functions = 0usize;
    for (index, path) in fixture_paths().iter().enumerate() {
        let Ok(image) = load(path) else {
            continue;
        };
        let name = path.file_name().unwrap().to_string_lossy();
        let Some(store) = analyzed_store(&scratch.0.join(index.to_string()), &image) else {
            continue;
        };
        let expected = per_function_shape_map(&store, &image);
        let actual = shape_map(&store, &image).expect("shape map");
        assert_eq!(actual, expected, "{name}: shape map");
        images += 1;
        functions += expected.len();
    }
    assert!(images >= 20, "only {images} fixture images analyzed");
    assert!(functions > 100, "only {functions} functions compared");
}
