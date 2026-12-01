//! Decompiler fidelity harness (plan feature 8, slice 1): the quality
//! scoreboard. Every named, bounded function in every Mach-O fixture is
//! decompiled; the harness aggregates pseudocode volume, unknown-rate,
//! and per-function worst offenders, then gates on committed thresholds
//! so structuring changes can never silently regress readability.
//!
//! Metrics (v1, honest and cheap):
//! - `functions` — named functions with recovered bounds
//! - `unknown_rate` — unknown pseudo-ops / total instructions lifted
//! - `avg_lines_per_function` — pseudocode volume signal
//!
//! The gate: overall unknown_rate must stay at or below the committed
//! floor, and no fixture may exceed its per-fixture ceiling. PAC/SIMD
//! fixtures carry honest unknowns by design — their ceilings say so.

use assert_cmd::cargo_bin;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};

/// Committed floors — bump DOWN only with evidence (implementation log).
/// Baseline 0.0371 (Q1) → 0.0028 (Q2: csel/blr/width-memory/FP/MADD) →
/// 0.0000 expected after Q3 (PAC sign/verify modeled as no-ops).
const GLOBAL_UNKNOWN_RATE_MAX: f64 = 0.01;
/// Structuring ceiling (SAILR): share of functions with goto output.
const GOTO_RATE_MAX: f64 = 0.55;
/// Fixtures allowed a higher unknown rate (documented honesty cases).
const FIXTURE_CEILINGS: &[(&str, f64)] = &[];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

#[derive(Debug, Clone)]
struct FunctionRow {
    fixture: String,
    name: String,
    instructions: usize,
    lines: usize,
    unknowns: usize,
    has_goto: bool,
    calls: usize,
    calls_rendered: usize,
}

/// Makes the scratch directory of each run its own.
static RUN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn decompile_fixture(fixture_rel: &str) -> Vec<FunctionRow> {
    decompile_fixture_output(fixture_rel).0
}

/// The function rows of a fixture and the raw `decompile --all` output.
fn decompile_fixture_output(fixture_rel: &str) -> (Vec<FunctionRow>, String) {
    let target = repo_root().join("fixtures/bin").join(fixture_rel);
    if !target.is_file() {
        return (Vec::new(), String::new());
    }
    // Reuse the committed CLI surface: analyze, then decompile --all (JSONL).
    let tmp = std::env::temp_dir().join(format!(
        "damsel-fidelity-{}-{}-{:?}",
        std::process::id(),
        RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        fixture_rel.replace('/', "_")
    ));
    std::fs::create_dir_all(&tmp).unwrap();
    let copy = tmp.join(target.file_name().unwrap());
    std::fs::copy(&target, &copy).unwrap();

    let analyze = StdCommand::new(cargo_bin!("damsel-cli"))
        .args(["analyze", copy.to_str().unwrap()])
        .output()
        .expect("analyze");
    assert!(analyze.status.success(), "analyze failed: {:?}", analyze);

    let all = StdCommand::new(cargo_bin!("damsel-cli"))
        .args([
            "decompile",
            tmp.join(format!(
                "{}.damsel",
                copy.file_name().unwrap().to_string_lossy()
            ))
            .to_str()
            .unwrap(),
            "--all",
            "--format",
            "json",
        ])
        .stdout(Stdio::piped())
        .output()
        .expect("decompile --all");
    assert!(all.status.success(), "decompile --all failed");

    let stdout = String::from_utf8_lossy(&all.stdout);
    let mut rows = Vec::new();
    for line in stdout.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        // The counts come from the `stats` object of each record, not
        // from matching text in the rendered lines.
        let stats = &record["stats"];
        if !stats.is_object() {
            continue;
        }
        let count = |key: &str| stats[key].as_u64().unwrap_or(0) as usize;
        rows.push(FunctionRow {
            fixture: fixture_rel.to_string(),
            name: record["function"].as_str().unwrap_or("?").to_string(),
            instructions: count("instructions"),
            lines: count("lines"),
            unknowns: count("unknowns"),
            has_goto: count("goto_lines") > 0,
            calls: count("calls"),
            calls_rendered: count("calls_rendered"),
        });
    }
    let _ = std::fs::remove_dir_all(&tmp);
    (rows, stdout.into_owned())
}

#[test]
fn decompiler_fidelity_scoreboard_and_gate() {
    let fixtures = [
        "arm64-symbolized",
        "objc-sample",
        "swift-sample",
        "export-kinds",
        "import-rich",
        "arm64e-sample",
        "adversarial/swift-rich-arm64",
    ];
    let mut all_rows = Vec::new();
    for fixture in fixtures {
        all_rows.extend(decompile_fixture(fixture));
    }
    assert!(
        all_rows.len() >= 20,
        "fidelity harness must cover at least 20 functions, got {}",
        all_rows.len()
    );

    // Aggregate scoreboard.
    let total_lines: usize = all_rows.iter().map(|row| row.lines).sum();
    let total_unknowns: usize = all_rows.iter().map(|row| row.unknowns).sum();
    let global_rate = if total_lines > 0 {
        total_unknowns as f64 / total_lines as f64
    } else {
        0.0
    };
    // Structuring signal (SAILR): the share of functions whose
    // rendered output still contains gotos — lower is better-
    // structured. Gated so structuring changes cannot silently
    // regress readability into spaghetti.
    let goto_functions = all_rows.iter().filter(|row| row.has_goto).count();
    let goto_rate = goto_functions as f64 / all_rows.len().max(1) as f64;
    println!(
        "fidelity: functions={} lines={} unknowns={} rate={:.4} goto-rate={:.4} ({goto_functions} fns)",
        all_rows.len(),
        total_lines,
        total_unknowns,
        global_rate,
        goto_rate
    );

    // Per-fixture ceilings.
    for (fixture, ceiling) in FIXTURE_CEILINGS {
        let rows: Vec<&FunctionRow> = all_rows
            .iter()
            .filter(|row| &row.fixture == fixture)
            .collect();
        if rows.is_empty() {
            continue;
        }
        let lines: usize = rows.iter().map(|row| row.lines).sum();
        let unknowns: usize = rows.iter().map(|row| row.unknowns).sum();
        let rate = unknowns as f64 / lines.max(1) as f64;
        println!("  {fixture}: rate={rate:.4} (ceiling {ceiling})");
        assert!(
            rate <= *ceiling,
            "{fixture} unknown-rate {rate:.4} exceeds ceiling {ceiling}"
        );
    }

    // Global gate.
    assert!(
        global_rate <= GLOBAL_UNKNOWN_RATE_MAX,
        "global unknown-rate {global_rate:.4} exceeds floor {GLOBAL_UNKNOWN_RATE_MAX}"
    );

    // Structuring gate: goto share of rendered functions.
    assert!(
        goto_rate <= GOTO_RATE_MAX,
        "goto-rate {goto_rate:.4} exceeds structuring ceiling {GOTO_RATE_MAX}"
    );

    // Worst offenders surfaced for the log.
    let mut worst = all_rows.clone();
    worst.sort_by_key(|row| std::cmp::Reverse(row.unknowns));
    for row in worst.iter().take(5) {
        if row.unknowns > 0 {
            println!(
                "  worst: {} {} unknowns={} lines={}",
                row.fixture, row.name, row.unknowns, row.lines
            );
        }
    }
}

/// Fixtures of the scorecard baseline.
const SCORECARD_FIXTURES: &[&str] = &[
    "arm64-symbolized",
    "arm64-stripped",
    "objc-sample",
    "swift-sample",
    "export-kinds",
    "import-rich",
    "import-lazy",
    "arm64e-sample",
    "semantic-switch",
    "indirect-dispatch",
    "relative-dispatch",
    "adversarial/swift-rich-arm64",
];

const SCORECARD_BASELINE: &str = "tests/fixtures/decompile_scorecard_baseline.json";

/// The scorecard of one fixture: sums over its functions.
fn scorecard(rows: &[FunctionRow]) -> Value {
    let sum = |field: fn(&FunctionRow) -> usize| rows.iter().map(field).sum::<usize>();
    serde_json::json!({
        "functions": rows.len(),
        "instructions": sum(|row| row.instructions),
        "unknowns": sum(|row| row.unknowns),
        "goto_functions": rows.iter().filter(|row| row.has_goto).count(),
        "calls": sum(|row| row.calls),
        "calls_rendered": sum(|row| row.calls_rendered),
    })
}

/// The scorecard is a ratchet: a change may improve a number, never make
/// it worse. Per fixture, against the stored baseline:
/// - `functions` and `instructions` may not fall (coverage),
/// - `unknowns` and `goto_functions` may not rise,
/// - every lifted call has a pseudocode line (`calls_rendered == calls`),
/// - two runs print the same bytes.
///
/// When a change moves a number on purpose, regenerate the baseline with
/// `DAMSEL_UPDATE_SCORECARD=1 cargo test -p damsel-cli --test fidelity`
/// and say why in the pull request.
#[test]
fn scorecard_ratchet() {
    let mut current = serde_json::Map::new();
    for fixture in SCORECARD_FIXTURES {
        let (rows, first) = decompile_fixture_output(fixture);
        assert!(!rows.is_empty(), "{fixture}: no function decompiled");
        let (_, second) = decompile_fixture_output(fixture);
        assert_eq!(first, second, "{fixture}: two runs differ");
        current.insert((*fixture).to_string(), scorecard(&rows));
    }
    let current = Value::Object(current);

    let baseline_path = Path::new(env!("CARGO_MANIFEST_DIR")).join(SCORECARD_BASELINE);
    if std::env::var_os("DAMSEL_UPDATE_SCORECARD").is_some() {
        let mut text = serde_json::to_string_pretty(&current).unwrap();
        text.push(char::from(10));
        std::fs::write(&baseline_path, text).unwrap();
        return;
    }
    let baseline: Value =
        serde_json::from_str(&std::fs::read_to_string(&baseline_path).expect("stored baseline"))
            .expect("baseline is JSON");

    let mut regressions = Vec::new();
    for fixture in SCORECARD_FIXTURES {
        let (now, then) = (&current[*fixture], &baseline[*fixture]);
        assert!(then.is_object(), "{fixture}: not in the baseline");
        let value = |card: &Value, key: &str| card[key].as_u64().unwrap_or(0);
        for key in ["functions", "instructions"] {
            if value(now, key) < value(then, key) {
                regressions.push(format!(
                    "{fixture}: {key} fell from {} to {}",
                    value(then, key),
                    value(now, key)
                ));
            }
        }
        for key in ["unknowns", "goto_functions"] {
            if value(now, key) > value(then, key) {
                regressions.push(format!(
                    "{fixture}: {key} rose from {} to {}",
                    value(then, key),
                    value(now, key)
                ));
            }
        }
        if value(now, "calls_rendered") != value(now, "calls") {
            regressions.push(format!(
                "{fixture}: {} calls lifted, {} rendered",
                value(now, "calls"),
                value(now, "calls_rendered")
            ));
        }
    }
    assert!(
        regressions.is_empty(),
        "scorecard regressions:\n{}",
        regressions.join("\n")
    );
    if current != baseline {
        println!("scorecard improved; regenerate the baseline with DAMSEL_UPDATE_SCORECARD=1");
    }
}
