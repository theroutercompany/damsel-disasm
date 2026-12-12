//! The function fingerprints of `corpus-export` and `identify` are
//! computed from the instructions of the file's own architecture.

use assert_cmd::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Tells apart scratch directories made in the same clock tick: the
/// clock of some hosts counts only microseconds, and tests run in parallel.
static SCRATCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

/// An arm64 instruction is four bytes, so a function's instruction count
/// is a quarter of its bound; `sum_to` calls `add_bias` once with `bl`.
#[test]
fn arm64_elf_fingerprints_count_arm64_instructions() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let seq = SCRATCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("damsel-identify-elf-arch-{nanos}-{seq}"));
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("elf-aarch64-sample");
    std::fs::copy(repo_root().join("fixtures/bin/elf-aarch64-sample"), &target).unwrap();
    let project = dir.join("elf-aarch64-sample.damsel");
    damsel().arg("analyze").arg(&target).assert().success();

    let functions = damsel()
        .arg("functions")
        .arg(&project)
        .args(["--format", "json"])
        .output()
        .unwrap();
    assert!(functions.status.success());
    let functions: Value = serde_json::from_slice(&functions.stdout).unwrap();
    let corpus_path = dir.join("corpus.json");
    damsel()
        .arg("corpus-export")
        .arg(&project)
        .arg("--out")
        .arg(&corpus_path)
        .args(["--library", "sample"])
        .assert()
        .success();
    let corpus: Value = serde_json::from_slice(&std::fs::read(&corpus_path).unwrap()).unwrap();
    let corpus = corpus.as_array().unwrap();
    let fingerprint = |name: &str| {
        &corpus
            .iter()
            .find(|known| known["name"] == name)
            .unwrap_or_else(|| panic!("{name} is in the corpus"))["fingerprint"]
    };

    let mut checked = 0;
    for function in functions["functions"].as_array().unwrap() {
        let name = function["name"].as_str().expect("the sample has names");
        let bound = function["bound"].as_str().expect("the sample has bounds");
        let (range, _) = bound.split_once('|').unwrap();
        let (start, end) = range.split_once('-').unwrap();
        let hex = |text: &str| u64::from_str_radix(text.trim_start_matches("0x"), 16).unwrap();
        let instructions = (hex(end) - hex(start)) / 4;
        assert_eq!(
            fingerprint(name)["instruction_count"],
            instructions,
            "{name} {bound}"
        );
        checked += 1;
    }
    assert!(checked >= 5, "{checked}");
    assert_eq!(fingerprint("add_bias")["call_count"], 0);
    assert_eq!(fingerprint("sum_to")["call_count"], 1);
    let _ = std::fs::remove_dir_all(dir);
}
