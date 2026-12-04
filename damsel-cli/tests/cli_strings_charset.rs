//! Strings with a newline, a tab or non-ASCII text (issue #310) through the
//! real binary on `fixtures/bin/elf-x86_64-strings`: JSON holds the raw
//! values, and text output escapes `\n`, `\t`, `\r` and backslash so each
//! string stays on one line, in `strings` and in `search` string hits.

use assert_cmd::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

/// An analyzed copy of the fixture, in a scratch directory of its own.
fn analyzed_fixture() -> (PathBuf, PathBuf) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damsel-cli-strings-charset-{}-{nanos}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .join("fixtures/bin/elf-x86_64-strings");
    let target = dir.join("elf-x86_64-strings");
    std::fs::copy(source, &target).expect("copy fixture");
    damsel().arg("analyze").arg(&target).assert().success();
    (dir, target)
}

fn stdout(args: &[&str]) -> String {
    let out = damsel().args(args).output().expect("run damsel");
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("stdout is UTF-8")
}

#[test]
fn strings_text_output_keeps_one_string_per_line() {
    let (dir, target) = analyzed_fixture();
    let project = target.to_str().unwrap();

    let json: Value =
        serde_json::from_str(&stdout(&["--format", "json", "strings", project])).unwrap();
    let values: Vec<&str> = json["strings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["value"].as_str().unwrap())
        .collect();
    assert!(values.contains(&"usage: %s\n"), "{values:?}");
    assert!(values.contains(&"name\tvalue"), "{values:?}");
    assert!(values.contains(&"café ouvert"), "{values:?}");
    assert!(values.iter().all(|v| !v.contains('\u{7}')), "{values:?}");
    assert!(values.iter().all(|v| !v.contains('\u{fffd}')), "{values:?}");

    let text = stdout(&["strings", project]);
    let rows: Vec<&str> = text.lines().skip(1).collect();
    assert_eq!(rows.len(), values.len(), "one line per string:\n{text}");
    assert!(rows.iter().any(|l| l.ends_with(r" usage: %s\n")), "{text}");
    assert!(rows.iter().any(|l| l.ends_with(r" name\tvalue")), "{text}");
    assert!(rows.iter().any(|l| l.ends_with(" café ouvert")), "{text}");
    assert!(!text.contains('\u{7}') && !text.contains('\t'), "{text}");
    let _ = std::fs::remove_dir_all(dir);
}

/// `fixtures/bin/arm64-symbolized` (a Mach-O, where `search` reads string
/// values) with its one C string overwritten in place by text of the same
/// length, analyzed.
fn analyzed_patched_macho(text: &[u8]) -> (PathBuf, PathBuf) {
    const ORIGINAL: &[u8] = b"hello from damsel\0";
    assert_eq!(text.len() + 1, ORIGINAL.len());
    let (dir, _) = analyzed_fixture();
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .join("fixtures/bin/arm64-symbolized");
    let mut bytes = std::fs::read(source).expect("read fixture");
    let at = bytes
        .windows(ORIGINAL.len())
        .position(|window| window == ORIGINAL)
        .expect("the fixture holds its string");
    bytes[at..at + text.len()].copy_from_slice(text);
    let target = dir.join("patched-macho");
    std::fs::write(&target, bytes).expect("write patched fixture");
    damsel().arg("analyze").arg(&target).assert().success();
    (dir, target)
}

#[test]
fn search_string_hits_stay_on_one_line() {
    let (dir, target) = analyzed_patched_macho(b"hi\tthere\nfoo\\bar!");
    let project = target.to_str().unwrap();

    let json: Value = serde_json::from_str(&stdout(&[
        "--format", "json", "search", project, "there", "--kind", "string",
    ]))
    .unwrap();
    let names: Vec<&str> = json["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["hi\tthere\nfoo\\bar!"], "{json}");

    let text = stdout(&["search", project, "there", "--kind", "string"]);
    let rows: Vec<&str> = text.lines().skip(1).collect();
    assert_eq!(rows.len(), names.len(), "one line per hit:\n{text}");
    assert!(rows[0].ends_with(r"hi\tthere\nfoo\\bar!"), "{text}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn search_string_hits_escape_characters_that_reorder_a_row() {
    // A right-to-left override (three bytes) inside the text.
    let (dir, target) = analyzed_patched_macho("ab\u{202e}cdefghijklmn".as_bytes());
    let project = target.to_str().unwrap();

    let text = stdout(&["search", project, "cdefgh", "--kind", "string"]);
    let rows: Vec<&str> = text.lines().skip(1).collect();
    assert_eq!(rows.len(), 1, "{text}");
    assert!(rows[0].ends_with(r"ab\u{202e}cdefghijklmn"), "{text}");
    assert!(!text.contains('\u{202e}'), "{text}");
    let _ = std::fs::remove_dir_all(dir);
}
