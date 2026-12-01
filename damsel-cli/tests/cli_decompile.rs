//! `damsel decompile` through the real binary: the real ELF64 fixtures
//! (`fixtures/bin/elf-*-sample`) analyze and decompile.
//!
//! Pseudocode text changes as the decompiler grows (callee names, elided
//! lines), so these tests assert line counts, source addresses, error
//! codes and fact counts, not statement text.

use assert_cmd::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn scratch_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damsel-cli-decompile-{name}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

/// Copy a fixture into a fresh directory and analyze it there.
fn analyzed_fixture(fixture: &str, scratch: &str) -> PathBuf {
    let dir = scratch_dir(scratch);
    let target = dir.join(fixture);
    std::fs::copy(repo_root().join("fixtures/bin").join(fixture), &target)
        .unwrap_or_else(|e| panic!("copy {fixture}: {e}"));
    damsel().arg("analyze").arg(&target).assert().success();
    target
}

fn decompile_json(target: &Path, args: &[&str]) -> Value {
    let out = damsel()
        .arg("--format")
        .arg("json")
        .arg("decompile")
        .arg(target)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "decompile {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("decompile json")
}

fn lines(body: &Value) -> &Vec<Value> {
    body["pseudocode"]["lines"]
        .as_array()
        .expect("pseudocode lines")
}

/// Pseudocode lines inside the function body (the header and the
/// closing brace sit at indent 0).
fn statement_count(body: &Value) -> usize {
    lines(body)
        .iter()
        .filter(|line| line["indent"].as_u64().unwrap_or(0) > 0)
        .count()
}

// ---------------------------------------------------------------------------
// TEST-D05: real ELF64 fixtures
// ---------------------------------------------------------------------------

const ELF_FUNCTIONS: [&str; 5] = ["add_bias", "sum_to", "classify", "sample_main", "_start"];

#[test]
fn real_elf_fixtures_analyze_and_decompile() {
    for fixture in ["elf-aarch64-sample", "elf-x86_64-sample"] {
        let target = analyzed_fixture(fixture, fixture);

        let out = damsel()
            .arg("functions")
            .arg(&target)
            .arg("--format")
            .arg("json")
            .output()
            .unwrap();
        assert!(out.status.success(), "{fixture}: functions failed");
        let body: Value = serde_json::from_slice(&out.stdout).expect("functions json");
        let listed = body.to_string();
        for name in ELF_FUNCTIONS {
            assert!(
                listed.contains(&format!("\"{name}\"")),
                "{fixture}: {name} not listed: {listed}"
            );
        }

        let body = decompile_json(&target, &["--function", "sum_to"]);
        assert!(
            statement_count(&body) > 0,
            "{fixture}: empty pseudocode: {body}"
        );
    }
}
