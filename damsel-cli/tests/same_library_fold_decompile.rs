//! `decompile` of a function that calls three imports of one library whose
//! names differ only in case and leading underscores shows three distinct
//! callee names, each at its own call site. Fixtures:
//! `fixtures/bin/same-lib-fold-*`, built from `fixtures/src/same-lib-fold.c`,
//! and `fixtures/bin/dynamic-lookup-fold-*` (`_F9` and `__f9`, looked up
//! dynamically), built from `fixtures/src/dynamic-lookup-fold.c`.

use assert_cmd::Command;
use std::path::{Path, PathBuf};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn decompile_main(fixture: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damsel-cli-same-lib-fold-{fixture}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let dir = Scratch(dir);
    let target = dir.0.join(fixture);
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(fixture);
    std::fs::copy(source, &target).expect("copy fixture");
    Command::cargo_bin("damsel-cli")
        .unwrap()
        .arg("analyze")
        .arg(&target)
        .assert()
        .success();
    let out = Command::cargo_bin("damsel-cli")
        .unwrap()
        .arg("decompile")
        .arg(&target)
        .args(["--function", "_main"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Each call site of `_main` (address, callee). The pseudocode drops one
/// leading underscore of an import name: the symbols `_exit_like`,
/// `__exit_like` and `_Exit_like` read `exit_like`, `_exit_like` and
/// `Exit_like`, and `_F9` and `__f9` read `F9` and `_f9`.
fn check(fixture: &str, calls: &[(u64, &str)]) {
    let text = decompile_main(fixture);
    for (address, callee) in calls {
        let prefix = format!("{address:#x}  ");
        let line = text
            .lines()
            .find(|line| line.starts_with(&prefix))
            .unwrap_or_else(|| panic!("{fixture}: no call at {address:#x} in\n{text}"));
        let expected = format!("{prefix}{callee}(");
        assert!(
            line.starts_with(&expected),
            "{fixture}: the call at {address:#x} must be {callee}, got `{line}` in\n{text}"
        );
    }
}

const FOLD_NAMES: [&str; 3] = ["exit_like", "_exit_like", "Exit_like"];

#[test]
fn classic_calls_decompile_to_their_exact_names() {
    let [a, b, c] = FOLD_NAMES;
    check(
        "same-lib-fold-classic",
        &[(0x1_0000_0550, a), (0x1_0000_0558, b), (0x1_0000_056c, c)],
    );
}

#[test]
fn chained_calls_decompile_to_their_exact_names() {
    let [a, b, c] = FOLD_NAMES;
    check(
        "same-lib-fold-chained",
        &[(0x1_0000_0408, a), (0x1_0000_0410, b), (0x1_0000_0424, c)],
    );
}

#[test]
fn flat_namespace_calls_decompile_to_their_exact_names() {
    let [a, b, c] = FOLD_NAMES;
    check(
        "same-lib-fold-flat-chained",
        &[(0x1_0000_03d8, a), (0x1_0000_03e0, b), (0x1_0000_03f4, c)],
    );
}

#[test]
fn dynamic_lookup_calls_decompile_to_their_exact_names() {
    check(
        "dynamic-lookup-fold-classic",
        &[(0x1_0000_0520, "F9"), (0x1_0000_0528, "_f9")],
    );
    check(
        "dynamic-lookup-fold-chained",
        &[(0x1_0000_03d8, "F9"), (0x1_0000_03e0, "_f9")],
    );
}
