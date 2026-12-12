//! `decompile` of a function that calls three imports of one library whose
//! names differ only in case and leading underscores shows three distinct
//! callee names. Fixtures: `fixtures/bin/same-lib-fold-*`, built from
//! `fixtures/src/same-lib-fold.c`.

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

fn check(fixture: &str) {
    let text = decompile_main(fixture);
    // The pseudocode drops one leading underscore of an import name, so the
    // callees read `exit_like`, `_exit_like` and `Exit_like`. Compare whole
    // identifiers: `exit_like` is a suffix of `_exit_like`.
    let callees = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .collect::<Vec<_>>();
    for name in ["exit_like", "_exit_like", "Exit_like"] {
        assert!(
            callees.contains(&name),
            "{fixture}: no callee {name} in\n{text}"
        );
    }
}

#[test]
fn classic_calls_decompile_to_their_exact_names() {
    check("same-lib-fold-classic");
}

#[test]
fn chained_calls_decompile_to_their_exact_names() {
    check("same-lib-fold-chained");
}
