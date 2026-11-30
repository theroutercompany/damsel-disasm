//! Regression tests for the diff, summary, timeline and pseudocode-diff
//! reports. Every test runs on real fixture binaries ingested into a real
//! project store; names that reach the reports come from the same user
//! rename path the CLI uses.

mod support;

use damsel_decomp::{
    IntervalInput, MatchStrategy, build_timeline, diff_functions,
    render_diff_html, render_diff_markdown, render_summary_markdown, summarize_named,
};
use damsel_project::{
    AnalysisProjectMeta, AnnotationKind, Create, ObjectId, ProjectId, StoreHandle as SqliteStore,
    function_summaries, open_store, put_annotation,
};

fn meta(name: &str) -> AnalysisProjectMeta {
    AnalysisProjectMeta {
        project_id: ProjectId::new(format!("report-regressions-{name}")),
        name: name.to_string(),
        analyzer_version: "0.1.0".to_string(),
    }
}

/// Ingest a fixture into a fresh store. Returns the store and its source id.
fn ingest(dir: &std::path::Path, db: &str, fixture: &str) -> (SqliteStore, i64) {
    let image = damsel_macho::load(support::fixture(fixture)).unwrap();
    let mut store = open_store(&dir.join(format!("{db}.db")), Create::New, &meta(db)).unwrap();
    let outcome = damsel_macho::ingest_binary_image(&mut store, &image, "0.1.0").unwrap();
    (store, outcome.source_id)
}

fn rename(store: &mut SqliteStore, address: u64, name: &str) {
    let object = ObjectId::new("function", format!("{address:#x}"));
    put_annotation(store, &object, AnnotationKind::Rename, name, "tester").unwrap();
}

fn function_addresses(store: &SqliteStore) -> Vec<u64> {
    function_summaries(store)
        .unwrap()
        .iter()
        .map(|f| f.address)
        .collect()
}

fn address_of(store: &SqliteStore, name: &str) -> u64 {
    function_summaries(store)
        .unwrap()
        .into_iter()
        .find(|f| f.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("fixture has no function named {name}"))
        .address
}

// ---------------------------------------------------------------------------
// CLI-D03: report renderers must escape every interpolated string.

#[test]
fn html_report_escapes_names() {
    let dir = tempfile::tempdir().unwrap();
    let (mut left, _) = ingest(dir.path(), "left", "arm64-symbolized");
    let (mut right, _) = ingest(dir.path(), "right", "arm64-symbolized");
    let main_left = address_of(&left, "_main");
    let main_right = address_of(&right, "_main");
    let hostile = "<b>bold</b> & #MATCHED#";
    rename(&mut left, main_left, hostile);
    rename(&mut right, main_right, hostile);

    let report = diff_functions(&left, &right, "<i>left</i>", "#ADDED#").unwrap();
    let html = render_diff_html(&report);

    assert!(
        !html.contains("<b>") && !html.contains("<i>"),
        "markup from a name reached the page unescaped:\n{html}"
    );
    assert!(
        html.contains("&lt;b&gt;bold&lt;/b&gt; &amp; #MATCHED#"),
        "function name must appear escaped and with its placeholder text intact:\n{html}"
    );
    assert!(
        html.contains("&lt;i&gt;left&lt;/i&gt;"),
        "left project name must appear escaped:\n{html}"
    );
    assert!(
        html.contains("<strong>#ADDED#</strong>"),
        "a project name that looks like a placeholder must stay literal:\n{html}"
    );
}

#[test]
fn markdown_escapes_table_chars() {
    let dir = tempfile::tempdir().unwrap();
    let (mut left, _) = ingest(dir.path(), "left", "arm64-symbolized");
    let (mut right, _) = ingest(dir.path(), "right", "arm64-symbolized");
    let main_left = address_of(&left, "_main");
    let main_right = address_of(&right, "_main");
    let hostile = "a|b\n| x | y |";
    rename(&mut left, main_left, hostile);
    rename(&mut right, main_right, hostile);

    let report = diff_functions(&left, &right, "left", "right").unwrap();
    let markdown = render_diff_markdown(&report);
    let row = markdown
        .lines()
        .find(|line| line.contains(&format!("`{main_left:#x}`")))
        .unwrap_or_else(|| panic!("no matched row for _main:\n{markdown}"));
    // A well-formed row of the four-column table has exactly five
    // unescaped pipes.
    let unescaped_pipes = row
        .char_indices()
        .filter(|(i, c)| *c == '|' && (*i == 0 || row.as_bytes()[i - 1] != b'\\'))
        .count();
    assert_eq!(
        unescaped_pipes, 5,
        "a name must not add table cells or rows: {row:?}\n{markdown}"
    );
    assert!(
        !markdown.contains("\n| x | y |"),
        "a newline in a name must not start a new table row:\n{markdown}"
    );
}

#[test]
fn summary_markdown_escapes_names() {
    let dir = tempfile::tempdir().unwrap();
    let image = damsel_macho::load(support::fixture("arm64-symbolized")).unwrap();
    let mut store = open_store(&dir.path().join("p.db"), Create::New, &meta("p")).unwrap();
    let outcome = damsel_macho::ingest_binary_image(&mut store, &image, "0.1.0").unwrap();
    let seeds = function_addresses(&store);
    damsel_macho::harvest_xrefs(&mut store, &image, outcome.source_id, &seeds, "0.1.0").unwrap();
    damsel_macho::recover_functions(&mut store, &image, outcome.source_id, &seeds, "0.1.0")
        .unwrap();
    let main = address_of(&store, "_main");
    rename(&mut store, main, "x\n## Injected <img>");

    let report = summarize_named(&store, outcome.source_id, &format!("{main:#x}")).unwrap();
    let markdown = render_summary_markdown(&report);
    assert!(
        !markdown.contains("\n## Injected"),
        "a newline in a name must not start a new heading:\n{markdown}"
    );
    assert!(
        !markdown.contains("<img>"),
        "raw markup from a name must be escaped:\n{markdown}"
    );
}

// ---------------------------------------------------------------------------
// DECOMP-D13: a function without a recovered bound must still summarize
// the evidence attributed to it (nearest function at or below each site).

#[test]
fn boundless_summary_uses_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let image = damsel_macho::load(support::fixture("arm64-symbolized")).unwrap();
    let mut store = open_store(&dir.path().join("p.db"), Create::New, &meta("p")).unwrap();
    let outcome = damsel_macho::ingest_binary_image(&mut store, &image, "0.1.0").unwrap();
    let seeds = function_addresses(&store);
    damsel_macho::harvest_xrefs(&mut store, &image, outcome.source_id, &seeds, "0.1.0").unwrap();
    // No `recover_functions`: no function has a bound.

    let report = summarize_named(&store, outcome.source_id, "_main").unwrap();
    assert!(report.bound.is_none(), "precondition: no bound recovered");
    assert!(
        report.calls.iter().any(|c| c.kind == "call" && !c.unresolved),
        "boundless _main lost its direct calls: {report:#?}"
    );
    assert!(
        report.imports.iter().any(|i| i.contains("puts")),
        "boundless _main lost its import reference: {report:#?}"
    );
    // Attribution stops at the next function start.
    let main = address_of(&store, "_main");
    let next = seeds.iter().copied().filter(|a| *a > main).min();
    for call in &report.calls {
        let from = u64::from_str_radix(call.from.trim_start_matches("0x"), 16).unwrap();
        assert!(from >= main, "site {from:#x} is below _main");
        if let Some(next) = next {
            assert!(from < next, "site {from:#x} belongs to the next function");
        }
    }
}

// ---------------------------------------------------------------------------
// DECOMP-D14: duplicate names must pair one to one.

#[test]
fn duplicate_names_pair_once() {
    let dir = tempfile::tempdir().unwrap();
    let (mut left, _) = ingest(dir.path(), "left", "arm64-symbolized");
    let (mut right, _) = ingest(dir.path(), "right", "arm64-symbolized");
    let left_addrs = function_addresses(&left);
    let right_addrs = function_addresses(&right);
    assert!(left_addrs.len() >= 2 && right_addrs.len() >= 2);
    // Two functions on each side share one name (static functions with
    // the same name in different translation units look like this).
    for &address in &left_addrs[..2] {
        rename(&mut left, address, "dup");
    }
    for &address in &right_addrs[..2] {
        rename(&mut right, address, "dup");
    }

    let report = diff_functions(&left, &right, "left", "right").unwrap();
    let mut rights: Vec<u64> = report.matched.iter().map(|m| m.right_address).collect();
    let total = rights.len();
    rights.sort_unstable();
    rights.dedup();
    assert_eq!(
        rights.len(),
        total,
        "one right function was paired with several left functions: {:#?}",
        report.matched
    );
    let dup_pairs: Vec<(u64, u64)> = report
        .matched
        .iter()
        .filter(|m| m.name.as_deref() == Some("dup"))
        .map(|m| (m.left_address, m.right_address))
        .collect();
    assert_eq!(
        dup_pairs,
        vec![(left_addrs[0], right_addrs[0]), (left_addrs[1], right_addrs[1])],
        "same-name functions pair in address order"
    );
    assert!(report.added.is_empty() && report.removed.is_empty());
}

#[test]
fn duplicate_names_prefer_same_address() {
    let dir = tempfile::tempdir().unwrap();
    let (mut left, _) = ingest(dir.path(), "left", "arm64-symbolized");
    let (mut right, _) = ingest(dir.path(), "right", "arm64-symbolized");
    let addrs = function_addresses(&left);
    assert!(addrs.len() >= 2);
    // Left has `dup` at A and B; right has `dup` only at B.
    rename(&mut left, addrs[0], "dup");
    rename(&mut left, addrs[1], "dup");
    rename(&mut right, addrs[1], "dup");

    let report = diff_functions(&left, &right, "left", "right").unwrap();
    let dup_pairs: Vec<(u64, u64, MatchStrategy)> = report
        .matched
        .iter()
        .filter(|m| m.name.as_deref() == Some("dup"))
        .map(|m| (m.left_address, m.right_address, m.strategy))
        .collect();
    assert!(
        dup_pairs.contains(&(addrs[1], addrs[1], MatchStrategy::ExactSymbol)),
        "the same-name function at the same address pairs by symbol: {dup_pairs:?}"
    );
    assert!(
        !dup_pairs.contains(&(addrs[0], addrs[1], MatchStrategy::ExactSymbol)),
        "{dup_pairs:?}"
    );
}

// ---------------------------------------------------------------------------
// DECOMP-D15: timeline vectors are indexed by absolute version/interval.

#[test]
fn timeline_markers_absolute() {
    let dir = tempfile::tempdir().unwrap();
    // v1 is one program; v2 and v3 are another. Functions of v2 that the
    // first interval reports as added are born at version 1 and are
    // matched by symbol in the second interval.
    let (v1, _) = ingest(dir.path(), "v1", "arm64-symbolized");
    let (v2, _) = ingest(dir.path(), "v2", "indirect-dispatch");
    let (v3, _) = ingest(dir.path(), "v3", "indirect-dispatch");

    let first = diff_functions(&v1, &v2, "v1", "v2").unwrap();
    let second = diff_functions(&v2, &v3, "v2", "v3").unwrap();
    let born_name = first
        .added
        .iter()
        .find_map(|f| f.name.clone())
        .unwrap_or_else(|| panic!("no named function added in v2: {first:#?}"));
    let second_pair = second
        .matched
        .iter()
        .find(|m| m.name.as_deref() == Some(born_name.as_str()))
        .map(|m| (m.left_address, m.right_address))
        .unwrap_or_else(|| panic!("{born_name} not matched between v2 and v3"));
    let stable_name = first
        .matched
        .iter()
        .find(|m| m.strategy == MatchStrategy::ExactSymbol)
        .and_then(|m| m.name.clone())
        .unwrap_or_else(|| panic!("no symbol match between v1 and v2: {first:#?}"));

    let timeline = build_timeline(&[
        IntervalInput {
            report: first,
            changed_pairs: Default::default(),
        },
        IntervalInput {
            report: second,
            changed_pairs: [second_pair].into(),
        },
    ]);
    let history = |name: &str| {
        timeline
            .iter()
            .find(|h| h.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("no history for {name}: {timeline:#?}"))
            .clone()
    };

    let born = history(&born_name);
    assert_eq!(born.first_version, 1, "{born:#?}");
    assert_eq!(born.changed, vec![false, true], "one entry per interval: {born:#?}");
    assert_eq!(born.strategies.len(), 3, "one entry per version: {born:#?}");
    assert_eq!(born.strategies[2], Some(MatchStrategy::ExactSymbol), "{born:#?}");
    assert_eq!(born.timeline_text(), "-+c", "{born:#?}");

    let stable = history(&stable_name);
    assert_eq!(stable.changed, vec![false, false], "{stable:#?}");
    assert_eq!(stable.strategies.len(), 3, "one entry per version: {stable:#?}");
    assert_eq!(
        stable.strategies[2],
        Some(MatchStrategy::ExactSymbol),
        "the second interval's strategy belongs to version 2: {stable:#?}"
    );
}
