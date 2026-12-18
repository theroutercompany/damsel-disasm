//! `decompile` on Swift code: callees and the header print their
//! readable names; names the demangler cannot read completely, such as
//! default-argument thunks, keep the mangled form, and JSON keeps the
//! mangled function name.

use assert_cmd::cargo_bin;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

/// Tells apart scratch directories made in the same clock tick: the
/// clock of some hosts counts only microseconds, and tests run in parallel.
static SCRATCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

const PUBLIC_ADD: &str = "_$s17DamselSwiftSample9publicAddyS2iF";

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
            "damsel-decompile-swift-{name}-{}-{nanos}-{seq}",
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

fn analyze_swift_sample(dir: &Path) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf();
    let target = dir.join("swift-sample");
    std::fs::copy(root.join("fixtures/bin/swift-sample"), &target).expect("copy fixture");
    let status = Command::new(cargo_bin!("damsel-cli"))
        .arg("analyze")
        .arg(&target)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("analyze");
    assert!(status.success(), "analyze failed");
    dir.join("swift-sample.damsel")
}

fn decompile(project: &Path, function: &str, format: &str) -> Output {
    let output = Command::new(cargo_bin!("damsel-cli"))
        .args(["decompile", project.to_str().unwrap()])
        .args(["--function", function, "--format", format])
        .output()
        .expect("run damsel-cli");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// The pseudocode text of each line, without the address gutter.
fn text_lines(output: &Output) -> Vec<String> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| {
            line.split_once("  ")
                .map_or(line, |(_, text)| text)
                .trim()
                .to_string()
        })
        .collect()
}

#[test]
fn swift_callees_print_readable_names() {
    let scratch = Scratch::new("callees");
    let project = analyze_swift_sample(scratch.path());
    let lines = text_lines(&decompile(&project, "_main", "text"));
    let listing = lines.join("\n");
    // The callee prints by its readable name; the arguments the call shows
    // are checked by the decompiler's own tests.
    for expected in [
        "DamselSwiftSample.publicAdd",
        "DamselSwiftSample.chooseValue",
        "DamselSwiftSample.internalMessage",
        "Swift.print",
        "Swift.Array.count.getter",
        "Swift.CommandLine.arguments.getter",
        "Swift._allocateUninitializedArray<A>",
    ] {
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with(&format!("{expected}(")) && line.ends_with(");")),
            "missing a call to {expected:?} in\n{listing}"
        );
    }
    // A default-argument thunk is not the function it belongs to.
    assert!(
        lines
            .iter()
            .any(|line| line == "_$ss5print_9separator10terminatoryypd_S2StFfA0_();"),
        "{listing}"
    );
    assert!(
        !listing.contains("_$s17DamselSwiftSample9publicAdd"),
        "{listing}"
    );
}

#[test]
fn swift_header_is_readable_and_json_keeps_the_mangled_name() {
    let scratch = Scratch::new("header");
    let project = analyze_swift_sample(scratch.path());
    let lines = text_lines(&decompile(&project, PUBLIC_ADD, "text"));
    assert_eq!(
        lines.first().map(String::as_str),
        Some("fn DamselSwiftSample.publicAdd() {"),
        "{}",
        lines.join("\n")
    );

    let output = decompile(&project, PUBLIC_ADD, "json");
    let value: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(value["pseudocode"]["name"], PUBLIC_ADD);
    assert_eq!(
        value["pseudocode"]["lines"][0]["text"],
        "fn DamselSwiftSample.publicAdd() {"
    );
}
