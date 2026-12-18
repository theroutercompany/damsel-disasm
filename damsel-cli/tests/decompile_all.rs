//! `decompile --all`: every recovered function, the selected output
//! format, bounded file names, and errors that are reported.

use assert_cmd::cargo_bin;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

/// Tells apart scratch directories made in the same clock tick: the
/// clock of some hosts counts only microseconds, and tests run in parallel.
static SCRATCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A scratch directory that is removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let seq = SCRATCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "damsel-decompile-all-{name}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

/// Copy a fixture into `dir`, analyze it, and return the project path.
fn analyze_fixture(dir: &Path, name: &str) -> PathBuf {
    let target = dir.join(name);
    std::fs::copy(repo_root().join("fixtures/bin").join(name), &target).expect("copy fixture");
    let status = Command::new(cargo_bin!("damsel-cli"))
        .arg("analyze")
        .arg(&target)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("analyze");
    assert!(status.success(), "analyze failed");
    dir.join(format!("{name}.damsel"))
}

fn damsel(args: &[&str]) -> Output {
    Command::new(cargo_bin!("damsel-cli"))
        .args(args)
        .output()
        .expect("run damsel-cli")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn json_lines(output: &Output) -> Vec<Value> {
    stdout(output)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
        .collect()
}

#[test]
fn all_covers_stripped_functions() {
    let scratch = Scratch::new("stripped");
    let project = analyze_fixture(scratch.path(), "arm64-stripped");
    let output = damsel(&[
        "decompile",
        project.to_str().unwrap(),
        "--all",
        "--format",
        "json",
    ]);
    assert!(output.status.success());
    let records = json_lines(&output);
    let addresses: Vec<&str> = records
        .iter()
        .filter_map(|record| record["address"].as_str())
        .collect();
    // The fixture has three recovered functions; the one at 0x1000004a0
    // has no symbol.
    assert_eq!(
        addresses,
        ["0x100000460", "0x1000004a0", "0x1000004b8"],
        "one record per recovered function"
    );
    let unnamed = &records[1];
    assert_eq!(unnamed["function"], "sub_1000004a0");
    let lines: Vec<&str> = unnamed["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(lines.first(), Some(&"fn sub_1000004a0() {"));
    // The function ends at its own return: nothing of the next function.
    assert_eq!(
        lines.iter().filter(|line| line.starts_with("return")).count(),
        1,
        "{lines:?}"
    );
}

#[test]
fn all_missing_target_is_error() {
    let scratch = Scratch::new("missing");
    let project = analyze_fixture(scratch.path(), "arm64-symbolized");
    std::fs::remove_file(scratch.path().join("arm64-symbolized")).unwrap();
    let output = damsel(&["decompile", project.to_str().unwrap(), "--all"]);
    assert!(
        !output.status.success(),
        "a project without its target cannot be decompiled"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("error ["), "stderr: {stderr}");
    assert!(output.stdout.is_empty());
}

#[test]
fn all_honours_format_and_pretty() {
    let scratch = Scratch::new("format");
    let project = analyze_fixture(scratch.path(), "arm64-symbolized");
    let project = project.to_str().unwrap();

    // Text is the default format: pseudocode, not JSON.
    let text = stdout(&damsel(&["decompile", project, "--all"]));
    assert!(
        text.starts_with("fn _exported_sum() {\n"),
        "text output: {}",
        &text[..text.len().min(200)]
    );
    assert!(text.contains("\nfn _main() {\n"));

    // `--format json --pretty` is one document.
    let pretty = stdout(&damsel(&[
        "decompile",
        project,
        "--all",
        "--format",
        "json",
        "--pretty",
    ]));
    let document: Value = serde_json::from_str(&pretty).expect("one JSON document");
    assert_eq!(document["command"], "decompile");
    let functions = document["functions"].as_array().expect("functions");
    assert_eq!(functions.len(), 3);
    assert_eq!(functions[0]["function"], "_exported_sum");
    assert!(pretty.lines().count() > functions.len(), "pretty-printed");
}

#[test]
fn all_file_names_unique_and_bounded() {
    let scratch = Scratch::new("names");
    let project = analyze_fixture(scratch.path(), "arm64-symbolized");
    let project = project.to_str().unwrap();
    // Two functions with one name, and a name longer than a file name
    // can be.
    let long_name = "n".repeat(300);
    for (function, name) in [
        ("_exported_sum", "same/name"),
        ("_helper", "same_name"),
        ("_main", long_name.as_str()),
    ] {
        let renamed = damsel(&[
            "annotate",
            project,
            "--function",
            function,
            "--rename",
            name,
        ]);
        assert!(renamed.status.success(), "rename {function}: {renamed:?}");
    }
    let out = scratch.path().join("out");
    let output = damsel(&[
        "decompile",
        project,
        "--all",
        "--out",
        out.to_str().unwrap(),
    ]);
    assert!(output.status.success(), "{output:?}");

    let mut names: Vec<String> = std::fs::read_dir(&out)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names.len(), 3, "one file per function: {names:?}");
    for (name, address) in names.iter().zip(["100000460", "1000004a0", "1000004b8"]) {
        assert!(name.starts_with(&format!("{address}_")), "{name}");
        assert!(name.ends_with(".pseudo"), "{name}");
        assert!(name.len() <= 200, "{} bytes", name.len());
    }
    assert!(stdout(&output).contains("decompiled 3 functions"));
}

#[test]
fn all_json_records_carry_stats() {
    let scratch = Scratch::new("stats");
    let project = analyze_fixture(scratch.path(), "arm64-symbolized");
    let output = damsel(&[
        "decompile",
        project.to_str().unwrap(),
        "--all",
        "--format",
        "json",
    ]);
    let records = json_lines(&output);
    let main = records
        .iter()
        .find(|record| record["function"] == "_main")
        .expect("_main");
    let stats = &main["stats"];
    // _main: 15 instructions and two calls (puts and _exported_sum).
    assert_eq!(stats["instructions"], 15);
    assert_eq!(stats["calls"], 2);
    assert_eq!(stats["calls_resolved"], 2);
    assert_eq!(stats["goto_lines"], 0);
    assert_eq!(stats["lines"], main["line_count"]);
    assert_eq!(stats["unknowns"], main["unknown_count"]);
}

#[test]
fn all_out_with_json_prints_a_summary() {
    let scratch = Scratch::new("out-json");
    let project = analyze_fixture(scratch.path(), "arm64-symbolized");
    let out = scratch.path().join("out");
    let output = damsel(&[
        "decompile",
        project.to_str().unwrap(),
        "--all",
        "--out",
        out.to_str().unwrap(),
        "--format",
        "json",
    ]);
    assert!(output.status.success());
    let summary: Value = serde_json::from_str(&stdout(&output)).expect("one JSON document");
    assert_eq!(summary["command"], "decompile");
    assert_eq!(summary["count"], 3);
    assert_eq!(summary["failures"], serde_json::json!([]));
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 3);
}

#[test]
fn all_reports_a_target_that_is_not_the_analyzed_file() {
    let scratch = Scratch::new("swapped");
    let project = analyze_fixture(scratch.path(), "arm64-symbolized");
    // Another binary under the analyzed name: its code is elsewhere.
    std::fs::copy(
        repo_root().join("fixtures/bin/objc-sample"),
        scratch.path().join("arm64-symbolized"),
    )
    .unwrap();
    let output = damsel(&[
        "decompile",
        project.to_str().unwrap(),
        "--all",
        "--format",
        "json",
    ]);
    let records = json_lines(&output);
    assert_eq!(records.len(), 3, "one record per stored function");
    for record in &records {
        assert!(
            record["error"]["code"].is_string() || record["stats"].is_object(),
            "{record}"
        );
    }
}
