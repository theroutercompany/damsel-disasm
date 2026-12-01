//! `match_projects` and `match_projects_tiered` give every bounded function
//! the signature of its own disassembly window and pair the functions of two
//! projects. The references below disassemble each function with a separate
//! `disassemble_v2` call; the two entry points must return the same pairs
//! however they share work between the functions of one image.
//!
//! The fuzzy tier has its own reference, which calls neither `match_fuzzy`
//! nor `sequence_similarity`: it scores every pair of leftover functions and
//! pairs them at any threshold, so the tier must return the same pairs
//! however it decides which scores it needs.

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

/// A function as the fuzzy tier takes it: address, instruction count, token
/// sequence, name.
type FuzzyRow = (u64, usize, FuzzySignature, Option<String>);

/// The similarity of two token sequences: twice the length of their longest
/// common subsequence over the sum of their lengths, and 0.0 when one of
/// them is empty. So a score is never below 0.0, never above 1.0, never NaN,
/// and it is 1.0 only for two equal sequences.
fn reference_similarity(left: &[u64], right: &[u64]) -> f64 {
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    // `after[j]`: the longest common subsequence of the left tokens behind
    // the current one and `right[j..]`. `from[j]`: the same with the current
    // left token included.
    let mut after = vec![0usize; right.len() + 1];
    let mut from = vec![0usize; right.len() + 1];
    for left_token in left.iter().rev() {
        for j in (0..right.len()).rev() {
            from[j] = if *left_token == right[j] {
                after[j + 1] + 1
            } else {
                after[j].max(from[j + 1])
            };
        }
        std::mem::swap(&mut after, &mut from);
    }
    (2 * after[0]) as f64 / (left.len() + right.len()) as f64
}

/// The score of every left function with every right function.
fn reference_scores(left: &[FuzzyRow], right: &[FuzzyRow]) -> Vec<Vec<f64>> {
    left.iter()
        .map(|left_row| {
            right
                .iter()
                .map(|right_row| reference_similarity(&left_row.2.tokens, &right_row.2.tokens))
                .collect()
        })
        .collect()
}

/// The fuzzy pairing at one threshold: the pairs with a score at or above
/// the threshold, best score first, each function in at most one pair.
fn reference_fuzzy_pairs(
    left: &[FuzzyRow],
    right: &[FuzzyRow],
    scores: &[Vec<f64>],
    threshold: f64,
) -> Vec<FuzzyMatch> {
    let mut candidates: Vec<(f64, usize, usize)> = Vec::new();
    for (left_index, row) in scores.iter().enumerate() {
        for (right_index, score) in row.iter().enumerate() {
            // False for every score when the threshold is NaN.
            if *score >= threshold {
                candidates.push((*score, left_index, right_index));
            }
        }
    }
    // Among equal scores the earlier left function goes first, then the
    // earlier right function.
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));

    let mut left_taken: BTreeSet<usize> = BTreeSet::new();
    let mut right_taken: BTreeSet<usize> = BTreeSet::new();
    let mut pairs = Vec::new();
    for (score, left_index, right_index) in candidates {
        if left_taken.contains(&left_index) || right_taken.contains(&right_index) {
            continue;
        }
        left_taken.insert(left_index);
        right_taken.insert(right_index);
        pairs.push(FuzzyMatch {
            left_address: left[left_index].0,
            right_address: right[right_index].0,
            right_name: right[right_index].3.clone(),
            // Scores are reported to four decimals.
            score: (score * 10_000.0).round() / 10_000.0,
            instruction_count: left[left_index].1,
        });
    }
    pairs.sort_by_key(|pair| pair.left_address);
    pairs
}

/// The pairing of `match_projects_tiered` for one pair of projects: a right
/// function is used by at most one exact pair, and the fuzzy tier runs over
/// the functions that no exact pair used. The scores of the leftover
/// functions do not depend on the threshold, so they are computed once.
struct TieredReference {
    exact: Vec<FunctionMatch>,
    fuzzy_left: Vec<FuzzyRow>,
    fuzzy_right: Vec<FuzzyRow>,
    scores: Vec<Vec<f64>>,
}

impl TieredReference {
    fn new(left_rows: &[FunctionRow], right_rows: &[FunctionRow]) -> Self {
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
            // Only the first left function of a shape gets the exact pair;
            // later ones go to the fuzzy tier.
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
        exact.sort_by_key(|m| m.left_address);

        let leftovers = |rows: &[FunctionRow], matched: &BTreeSet<usize>| -> Vec<FuzzyRow> {
            rows.iter()
                .enumerate()
                .filter(|(index, _)| !matched.contains(index))
                .map(|(_, row)| (row.0, row.1, row.3.clone(), row.4.clone()))
                .collect()
        };
        let fuzzy_left = leftovers(left_rows, &left_matched);
        let fuzzy_right = leftovers(right_rows, &right_matched);
        let scores = reference_scores(&fuzzy_left, &fuzzy_right);
        Self {
            exact,
            fuzzy_left,
            fuzzy_right,
            scores,
        }
    }

    /// The fuzzy pairs at one threshold.
    fn fuzzy_at(&self, threshold: f64) -> Vec<FuzzyMatch> {
        reference_fuzzy_pairs(&self.fuzzy_left, &self.fuzzy_right, &self.scores, threshold)
    }

    /// Both tiers at one threshold, as `match_projects_tiered` returns them.
    fn at(&self, threshold: f64) -> (Vec<FunctionMatch>, Vec<FuzzyMatch>) {
        (self.exact.clone(), self.fuzzy_at(threshold))
    }

    /// The number of leftover pairs with a score of exactly 1.0.
    fn leftover_pairs_scoring_one(&self) -> usize {
        self.scores
            .iter()
            .flatten()
            .filter(|score| **score == 1.0)
            .count()
    }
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

    let reference = TieredReference::new(&left.tiered_rows, &right.tiered_rows);
    for threshold in [FUZZY_DISABLED, FUZZY_DEFAULT, FUZZY_PERMISSIVE] {
        let expected = reference.at(threshold);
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
                TieredReference::new(&left.tiered_rows, &other_tiered_rows).at(FUZZY_DEFAULT),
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

/// Thresholds on both sides of 1.0, the largest score a pair can have, and
/// the values that are not ordinary numbers.
fn thresholds_around_the_largest_score() -> Vec<f64> {
    let largest_below_one = 1.0 - f64::EPSILON / 2.0;
    let smallest_above_one = 1.0 + f64::EPSILON;
    assert!(largest_below_one < 1.0 && smallest_above_one > 1.0);
    vec![
        f64::NEG_INFINITY,
        0.0,
        FUZZY_PERMISSIVE,
        FUZZY_DEFAULT,
        largest_below_one,
        1.0,
        smallest_above_one,
        FUZZY_DISABLED,
        f64::INFINITY,
        f64::NAN,
    ]
}

/// What the threshold comparisons saw.
#[derive(Default)]
struct ThresholdCoverage {
    comparisons: usize,
    /// Pairs of row sets with a function on both sides.
    with_rows_on_both_sides: usize,
    /// Pairs of row sets with at least one score of exactly 1.0.
    with_a_score_of_one: usize,
    /// Fuzzy pairs kept at a threshold of exactly 1.0.
    pairs_at_one: usize,
    /// Fuzzy pairs kept at the default threshold with a score below 1.0.
    pairs_below_one: usize,
    /// Fuzzy pairs kept at a threshold of 0.0 with a score of 0.0.
    pairs_scoring_zero: usize,
}

/// Checks the expected fuzzy pairs of one threshold against what follows
/// from the range of the scores alone, and counts what they exercise.
fn check_expected_fuzzy_pairs(
    label: &str,
    threshold: f64,
    expected: &[FuzzyMatch],
    left: &[FuzzyRow],
    right: &[FuzzyRow],
    coverage: &mut ThresholdCoverage,
) {
    coverage.comparisons += 1;
    if threshold.is_nan() || threshold > 1.0 {
        assert!(
            expected.is_empty(),
            "{label}: a fuzzy pair at threshold {threshold}, which no score reaches"
        );
    }
    if threshold <= 0.0 {
        // Every score reaches the threshold, so the smaller side is used up.
        assert_eq!(
            expected.len(),
            left.len().min(right.len()),
            "{label}: fuzzy pairs at threshold {threshold}"
        );
    }
    if threshold == 1.0 {
        assert!(expected.iter().all(|pair| pair.score == 1.0));
        coverage.pairs_at_one += expected.len();
    }
    if threshold == FUZZY_DEFAULT {
        coverage.pairs_below_one += expected.iter().filter(|pair| pair.score < 1.0).count();
    }
    if threshold == 0.0 {
        coverage.pairs_scoring_zero += expected.iter().filter(|pair| pair.score == 0.0).count();
    }
}

/// Compares `match_projects_tiered` with the reference at every threshold.
fn assert_tiers_match_reference_at_every_threshold(
    left: &Project,
    right: &Project,
    coverage: &mut ThresholdCoverage,
) {
    let label = format!("{} -> {}", left.name, right.name);
    let reference = TieredReference::new(&left.tiered_rows, &right.tiered_rows);
    assert!(
        reference
            .scores
            .iter()
            .flatten()
            .all(|score| (0.0..=1.0).contains(score)),
        "{label}: a score outside 0.0..=1.0"
    );
    if !reference.fuzzy_left.is_empty() && !reference.fuzzy_right.is_empty() {
        coverage.with_rows_on_both_sides += 1;
    }
    if reference.leftover_pairs_scoring_one() > 0 {
        coverage.with_a_score_of_one += 1;
    }
    for threshold in thresholds_around_the_largest_score() {
        let expected = reference.at(threshold);
        check_expected_fuzzy_pairs(
            &label,
            threshold,
            &expected.1,
            &reference.fuzzy_left,
            &reference.fuzzy_right,
            coverage,
        );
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
    }
}

#[test]
fn fuzzy_tier_matches_its_reference_at_thresholds_around_the_largest_score() {
    let scratch = ScratchDir::new("match-equivalence-thresholds");
    let projects = analyzed_fixtures(&scratch.0, "only");
    assert!(
        projects.len() >= 20,
        "only {} fixtures analyzed",
        projects.len()
    );

    let mut coverage = ThresholdCoverage::default();
    for left in &projects {
        for right in &projects {
            assert_tiers_match_reference_at_every_threshold(left, right, &mut coverage);
        }
    }
    let project_pairs = projects.len() * projects.len();
    assert_eq!(
        coverage.comparisons,
        project_pairs * thresholds_around_the_largest_score().len()
    );
    println!(
        "{project_pairs} pairs of fixtures: {} with leftover functions on both sides, {} with a \
         leftover pair that scores 1.0; fuzzy pairs kept at threshold 1.0: {}, kept at {FUZZY_DEFAULT} \
         with a lower score: {}, kept at 0.0 with a score of 0.0: {}",
        coverage.with_rows_on_both_sides,
        coverage.with_a_score_of_one,
        coverage.pairs_at_one,
        coverage.pairs_below_one,
        coverage.pairs_scoring_zero
    );
    // The inputs must be able to show a threshold that is cut off at the
    // wrong value: leftover functions on both sides for most pairs, leftover
    // pairs that score exactly 1.0 (kept at 1.0, dropped just above it), and
    // pairs that score less.
    assert!(
        coverage.with_rows_on_both_sides * 2 > project_pairs,
        "only {} of {project_pairs} pairs have leftover functions on both sides",
        coverage.with_rows_on_both_sides
    );
    assert!(
        coverage.with_a_score_of_one >= 10,
        "only {} pairs have a leftover pair that scores 1.0",
        coverage.with_a_score_of_one
    );
    assert!(
        coverage.pairs_at_one >= 50,
        "only {} fuzzy pairs kept at a threshold of 1.0",
        coverage.pairs_at_one
    );
    assert!(
        coverage.pairs_below_one >= 100,
        "only {} fuzzy pairs with a score below 1.0",
        coverage.pairs_below_one
    );
    assert!(
        coverage.pairs_scoring_zero >= 1,
        "no fuzzy pair with a score of 0.0"
    );
}

#[test]
fn match_fuzzy_matches_its_reference_at_thresholds_around_the_largest_score() {
    let scratch = ScratchDir::new("match-equivalence-fuzzy");
    let projects = analyzed_fixtures(&scratch.0, "only");
    assert!(
        projects.len() >= 20,
        "only {} fixtures analyzed",
        projects.len()
    );
    // Every function of every fixture, not only the leftovers of the exact
    // tier: each function of a fixture then has a partner that scores 1.0
    // in the same fixture.
    let rows: Vec<Vec<FuzzyRow>> = projects
        .iter()
        .map(|project| {
            project
                .tiered_rows
                .iter()
                .map(|row| (row.0, row.1, row.3.clone(), row.4.clone()))
                .collect()
        })
        .collect();

    let mut coverage = ThresholdCoverage::default();
    for (left_project, left) in projects.iter().zip(&rows) {
        for (right_project, right) in projects.iter().zip(&rows) {
            let label = format!("{} ~ {}", left_project.name, right_project.name);
            let scores = reference_scores(left, right);
            if !left.is_empty() && !right.is_empty() {
                coverage.with_rows_on_both_sides += 1;
            }
            if scores.iter().flatten().any(|score| *score == 1.0) {
                coverage.with_a_score_of_one += 1;
            }
            for threshold in thresholds_around_the_largest_score() {
                let expected = reference_fuzzy_pairs(left, right, &scores, threshold);
                check_expected_fuzzy_pairs(
                    &label,
                    threshold,
                    &expected,
                    left,
                    right,
                    &mut coverage,
                );
                assert_eq!(
                    match_fuzzy(left, right, threshold),
                    expected,
                    "{label}: match_fuzzy at threshold {threshold}"
                );
            }
        }
    }
    let row_set_pairs = rows.len() * rows.len();
    assert_eq!(
        coverage.comparisons,
        row_set_pairs * thresholds_around_the_largest_score().len()
    );
    println!(
        "{row_set_pairs} pairs of fixtures, every function: {} with a pair that scores 1.0; fuzzy \
         pairs kept at threshold 1.0: {}, kept at {FUZZY_DEFAULT} with a lower score: {}",
        coverage.with_a_score_of_one, coverage.pairs_at_one, coverage.pairs_below_one
    );
    assert!(
        coverage.with_a_score_of_one >= rows.len(),
        "only {} pairs have a pair of functions that scores 1.0",
        coverage.with_a_score_of_one
    );
    assert!(
        coverage.pairs_at_one >= 200,
        "only {} fuzzy pairs kept at a threshold of 1.0",
        coverage.pairs_at_one
    );
    assert!(
        coverage.pairs_below_one >= 100,
        "only {} fuzzy pairs with a score below 1.0",
        coverage.pairs_below_one
    );
}
