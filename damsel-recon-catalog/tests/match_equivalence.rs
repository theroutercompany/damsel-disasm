//! `match_projects` and `match_projects_tiered` give every bounded function
//! the signature of its own disassembly window and pair the functions of two
//! projects. The references below disassemble each function with a separate
//! `disassemble_v2` call; the two entry points must return the same pairs
//! however they share work between the functions of one image.

use damsel_core::{
    BinaryImage, DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2, DisassemblyTarget,
};
use damsel_macho::{harvest_xrefs, ingest_binary_image, load, recover_functions};
use damsel_project::{
    AnalysisProjectMeta, Create, ProjectId, ProjectStore, StoreHandle, function_summaries,
    open_store,
};
use damsel_recon_catalog::matching::{
    FunctionMatch, FuzzyMatch, FuzzySignature, ShapeSignature, fuzzy_signature, match_fuzzy,
    match_projects, match_projects_tiered, shape_signature,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const ANALYZER_VERSION: &str = "0.1.0";

/// `damsel match` passes this threshold without `--fuzzy`: no pair reaches it.
const FUZZY_DISABLED: f64 = 1.1;
/// The default threshold of `damsel match --fuzzy`.
const FUZZY_DEFAULT: f64 = 0.7;
/// A permissive threshold, so that most leftover functions get a partner.
const FUZZY_PERMISSIVE: f64 = 0.3;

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
        project_id: ProjectId::new("00000000-match-000000000001"),
        name: "match".to_string(),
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

/// The address and the two bounds of a `function_bound` fact: the object key
/// is the function address, the payload is `start-end|...`.
fn parse_function_bound(
    fact: &damsel_project::AnalysisFact,
) -> Option<(u64, Option<u64>, Option<u64>)> {
    if fact.kind.as_str() != "function_bound" {
        return None;
    }
    let object = fact.object_id.as_ref()?;
    let address = u64::from_str_radix(object.key().trim_start_matches("0x"), 16).ok()?;
    let start = fact
        .payload
        .split('-')
        .next()
        .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok());
    let end = fact
        .payload
        .split('-')
        .nth(1)
        .map(|s| s.split('|').next().unwrap_or(""))
        .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok());
    Some((address, start, end))
}

/// Bounds as `match_projects` reads them: the last fact of an address wins,
/// and an empty or inverted range drops the function.
fn bounds_last_fact_wins(store: &StoreHandle) -> BTreeMap<u64, (u64, u64)> {
    let mut bounds = BTreeMap::new();
    for fact in store.facts().expect("facts") {
        if let Some((address, Some(start), Some(end))) = parse_function_bound(&fact) {
            bounds.insert(address, (start, end));
        }
    }
    bounds
}

/// Bounds as `match_projects_tiered` reads them: the last fact with a
/// non-empty range wins.
fn bounds_last_non_empty_fact_wins(store: &StoreHandle) -> BTreeMap<u64, (u64, u64)> {
    let mut bounds = BTreeMap::new();
    for fact in store.facts().expect("facts") {
        let Some((address, Some(start), Some(end))) = parse_function_bound(&fact) else {
            continue;
        };
        if end > start {
            bounds.insert(address, (start, end));
        }
    }
    bounds
}

type FunctionRow = (u64, usize, ShapeSignature, FuzzySignature, Option<String>);

/// One row per bounded function with a non-empty window: one `disassemble_v2`
/// call per function.
fn per_function_rows(
    store: &StoreHandle,
    image: &BinaryImage,
    bounds: &BTreeMap<u64, (u64, u64)>,
) -> Vec<FunctionRow> {
    per_function_rows_and_failures(store, image, bounds).0
}

/// The rows, and whether a window that failed to disassemble came before a
/// window that gave a row.
fn per_function_rows_and_failures(
    store: &StoreHandle,
    image: &BinaryImage,
    bounds: &BTreeMap<u64, (u64, u64)>,
) -> (Vec<FunctionRow>, bool) {
    let mut rows = Vec::new();
    let mut failed = false;
    let mut row_after_failure = false;
    for summary in function_summaries(store).expect("function summaries") {
        let Some((start, end)) = bounds.get(&summary.address) else {
            continue;
        };
        if end <= start {
            continue;
        }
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
            failed = true;
            continue;
        };
        if result.instructions.is_empty() {
            continue;
        }
        row_after_failure |= failed;
        rows.push((
            summary.address,
            result.instructions.len(),
            shape_signature(&result.instructions),
            fuzzy_signature(&result.instructions),
            summary.name,
        ));
    }
    (rows, row_after_failure)
}

/// One fixture, loaded by the real loader and analyzed into its own store,
/// with its reference rows.
struct Project {
    name: String,
    image: BinaryImage,
    store: StoreHandle,
    /// Reference rows from the bounds as `match_projects` reads them.
    rows: Vec<FunctionRow>,
    /// Reference rows from the bounds as `match_projects_tiered` reads them.
    tiered_rows: Vec<FunctionRow>,
}

/// Loads and analyzes every fixture that the loader and the passes accept.
/// `copy` keeps the stores of two loads of one file apart.
fn analyzed_fixtures(scratch: &Path, copy: &str) -> Vec<Project> {
    let mut projects = Vec::new();
    for (index, path) in fixture_paths().iter().enumerate() {
        let Ok(image) = load(path) else {
            continue;
        };
        let directory = scratch.join(format!("{copy}-{index}"));
        let Some(store) = analyzed_store(&directory, &image) else {
            continue;
        };
        let rows = per_function_rows(&store, &image, &bounds_last_fact_wins(&store));
        let tiered_rows =
            per_function_rows(&store, &image, &bounds_last_non_empty_fact_wins(&store));
        projects.push(Project {
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            image,
            store,
            rows,
            tiered_rows,
        });
    }
    projects
}

/// The pairing of `match_projects`: every left function takes the first
/// right function of the same shape and instruction count.
fn pair_exact(left_rows: &[FunctionRow], right_rows: &[FunctionRow]) -> Vec<FunctionMatch> {
    // The first right function of each shape, in row order.
    let mut first_right_by_shape: BTreeMap<(u64, usize), &FunctionRow> = BTreeMap::new();
    for row in right_rows {
        first_right_by_shape
            .entry((row.2.hash, row.1))
            .or_insert(row);
    }

    let mut matches = Vec::new();
    for (address, count, signature, _, _) in left_rows {
        let Some(right) = first_right_by_shape.get(&(signature.hash, *count)) else {
            continue;
        };
        matches.push(FunctionMatch {
            left_address: *address,
            right_address: right.0,
            right_name: right.4.clone(),
            instruction_count: *count,
            tier: "shape-exact",
        });
    }
    matches.sort_by_key(|m| m.left_address);
    matches
}

/// The pairing of `match_projects_tiered`: a right function is used by at
/// most one exact pair, and the fuzzy tier runs over the functions that no
/// exact pair used.
fn pair_tiered(
    left_rows: &[FunctionRow],
    right_rows: &[FunctionRow],
    fuzzy_threshold: f64,
) -> (Vec<FunctionMatch>, Vec<FuzzyMatch>) {
    // The first right function of each shape, in row order.
    let mut first_right_by_shape: BTreeMap<(u64, usize), usize> = BTreeMap::new();
    for (index, (_address, count, shape, _, _)) in right_rows.iter().enumerate() {
        first_right_by_shape
            .entry((shape.hash, *count))
            .or_insert(index);
    }
    let mut exact = Vec::new();
    let mut left_matched: BTreeSet<usize> = BTreeSet::new();
    let mut right_matched: BTreeSet<usize> = BTreeSet::new();
    for (left_index, (address, count, shape, _, _)) in left_rows.iter().enumerate() {
        let Some(&right_index) = first_right_by_shape.get(&(shape.hash, *count)) else {
            continue;
        };
        // Only the first left function of a shape gets the exact pair; later
        // ones go to the fuzzy tier.
        if !right_matched.insert(right_index) {
            continue;
        }
        left_matched.insert(left_index);
        exact.push(FunctionMatch {
            left_address: *address,
            right_address: right_rows[right_index].0,
            right_name: right_rows[right_index].4.clone(),
            instruction_count: *count,
            tier: "shape-exact",
        });
    }

    let fuzzy_left: Vec<_> = left_rows
        .iter()
        .enumerate()
        .filter(|(index, _)| !left_matched.contains(index))
        .map(|(_, row)| (row.0, row.1, row.3.clone(), row.4.clone()))
        .collect();
    let fuzzy_right: Vec<_> = right_rows
        .iter()
        .enumerate()
        .filter(|(index, _)| !right_matched.contains(index))
        .map(|(_, row)| (row.0, row.1, row.3.clone(), row.4.clone()))
        .collect();
    let fuzzy = match_fuzzy(&fuzzy_left, &fuzzy_right, fuzzy_threshold);

    exact.sort_by_key(|m| m.left_address);
    (exact, fuzzy)
}

/// What the comparisons of one test saw, so that the test can refuse to pass
/// on inputs that could not tell a right result from a wrong one.
#[derive(Default)]
struct Coverage {
    pairs: usize,
    exact_pairs: usize,
    fuzzy_pairs: usize,
    partial_fuzzy_pairs: usize,
    pairs_with_unmatched_left: usize,
}

/// Compares both entry points with their references for one ordered pair.
fn assert_pair_matches_reference(left: &Project, right: &Project, coverage: &mut Coverage) {
    let label = format!("{} -> {}", left.name, right.name);

    let expected = pair_exact(&left.rows, &right.rows);
    let actual = match_projects(&left.store, &right.store, &left.image, &right.image)
        .expect("match_projects");
    assert_eq!(actual, expected, "{label}: match_projects");
    coverage.pairs += 1;
    coverage.exact_pairs += expected.len();
    if expected.len() < left.rows.len() {
        coverage.pairs_with_unmatched_left += 1;
    }

    for threshold in [FUZZY_DISABLED, FUZZY_DEFAULT, FUZZY_PERMISSIVE] {
        let expected = pair_tiered(&left.tiered_rows, &right.tiered_rows, threshold);
        let actual = match_projects_tiered(
            &left.store,
            &right.store,
            &left.image,
            &right.image,
            threshold,
        )
        .expect("match_projects_tiered");
        assert_eq!(
            actual, expected,
            "{label}: match_projects_tiered at threshold {threshold}"
        );
        if threshold == FUZZY_DISABLED {
            assert!(
                expected.1.is_empty(),
                "{label}: a fuzzy pair at a threshold above every score"
            );
        } else {
            coverage.fuzzy_pairs += expected.1.len();
            coverage.partial_fuzzy_pairs += expected.1.iter().filter(|m| m.score < 1.0).count();
        }
    }
}

#[test]
fn matching_a_fixture_with_itself_matches_one_disassembly_per_function() {
    let scratch = ScratchDir::new("match-equivalence-self");
    let first = analyzed_fixtures(&scratch.0, "first");
    // A second load of the same file: another image and another store, as
    // `damsel match <project> <project>` opens them.
    let second = analyzed_fixtures(&scratch.0, "second");
    assert_eq!(
        first.len(),
        second.len(),
        "both loads accept the same files"
    );
    assert!(first.len() >= 20, "only {} fixtures analyzed", first.len());

    let mut coverage = Coverage::default();
    let mut functions = 0usize;
    for (one, other) in first.iter().zip(&second) {
        assert_eq!(one.name, other.name);
        // The same image and store on both sides.
        assert_pair_matches_reference(one, one, &mut coverage);
        // Two loads of the same binary.
        assert_pair_matches_reference(one, other, &mut coverage);
        assert_pair_matches_reference(other, one, &mut coverage);
        functions += one.rows.len();
    }
    assert_eq!(coverage.pairs, 3 * first.len());
    assert!(functions > 100, "only {functions} functions compared");
    // Every function of a binary has an exact partner in the same binary.
    assert_eq!(coverage.exact_pairs, 3 * functions);
    assert_eq!(coverage.pairs_with_unmatched_left, 0);
}

#[test]
fn matching_two_different_fixtures_matches_one_disassembly_per_function() {
    let scratch = ScratchDir::new("match-equivalence-cross");
    let projects = analyzed_fixtures(&scratch.0, "only");
    assert!(
        projects.len() >= 20,
        "only {} fixtures analyzed",
        projects.len()
    );

    let mut coverage = Coverage::default();
    let mut other_image_changes_rows = 0usize;
    let mut failed_window_before_a_row = 0usize;
    for (left_index, left) in projects.iter().enumerate() {
        for (right_index, right) in projects.iter().enumerate() {
            if left_index == right_index {
                continue;
            }
            assert_pair_matches_reference(left, right, &mut coverage);

            // A project whose binary was replaced after the analysis: the
            // bounds of the right project are read from the left image.
            // Windows that the image cannot serve are skipped, and the rest
            // are paired as before.
            let label = format!("{} -> {} read from {}", left.name, right.name, left.name);
            let (other_rows, _) = per_function_rows_and_failures(
                &right.store,
                &left.image,
                &bounds_last_fact_wins(&right.store),
            );
            let (other_tiered_rows, failure_before_row) = per_function_rows_and_failures(
                &right.store,
                &left.image,
                &bounds_last_non_empty_fact_wins(&right.store),
            );
            let actual = match_projects(&left.store, &right.store, &left.image, &left.image)
                .expect("match_projects");
            assert_eq!(
                actual,
                pair_exact(&left.rows, &other_rows),
                "{label}: match_projects"
            );
            let actual = match_projects_tiered(
                &left.store,
                &right.store,
                &left.image,
                &left.image,
                FUZZY_DEFAULT,
            )
            .expect("match_projects_tiered");
            assert_eq!(
                actual,
                pair_tiered(&left.tiered_rows, &other_tiered_rows, FUZZY_DEFAULT),
                "{label}: match_projects_tiered"
            );
            // The replaced binary matched with itself: every window that
            // still disassembles has a partner, so a dropped row shows.
            let actual = match_projects(&right.store, &right.store, &left.image, &left.image)
                .expect("match_projects");
            assert_eq!(
                actual,
                pair_exact(&other_rows, &other_rows),
                "{} with itself, read from {}: match_projects",
                right.name,
                left.name
            );
            assert_eq!(actual.len(), other_rows.len());

            // The pairs must be able to show a mistake: the other image
            // gives other rows for most pairs, and for some a window that
            // fails is followed by one that does not.
            if other_tiered_rows != right.tiered_rows {
                other_image_changes_rows += 1;
            }
            if failure_before_row {
                failed_window_before_a_row += 1;
            }
        }
    }

    let ordered_pairs = projects.len() * (projects.len() - 1);
    assert_eq!(coverage.pairs, ordered_pairs);
    assert!(
        coverage.exact_pairs >= 100,
        "only {} exact pairs compared",
        coverage.exact_pairs
    );
    assert!(
        coverage.fuzzy_pairs >= 500,
        "only {} fuzzy pairs compared",
        coverage.fuzzy_pairs
    );
    assert!(
        coverage.partial_fuzzy_pairs >= 500,
        "only {} fuzzy pairs below a score of 1.0",
        coverage.partial_fuzzy_pairs
    );
    assert!(
        coverage.pairs_with_unmatched_left * 2 > ordered_pairs,
        "only {} of {ordered_pairs} pairs leave a function without an exact partner",
        coverage.pairs_with_unmatched_left
    );
    assert!(
        other_image_changes_rows * 2 > ordered_pairs,
        "only {other_image_changes_rows} of {ordered_pairs} pairs depend on the image"
    );
    assert!(
        failed_window_before_a_row >= 10,
        "only {failed_window_before_a_row} pairs have a failed window before a good one"
    );
}
