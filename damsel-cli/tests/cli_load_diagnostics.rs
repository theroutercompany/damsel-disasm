//! A file with a malformed optional dyld table opens, and the commands that
//! load a file say what was skipped: `info` in its text and its JSON, and
//! every other loading command on stderr. A well-formed file has none.

use assert_cmd::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(name)
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

/// `import-lazy` with the size of its bind stream set past the end of the
/// file. The field is found through the load commands.
fn with_broken_bind_stream(dir: &Path) -> PathBuf {
    const LC_DYLD_INFO_ONLY: u32 = 0x8000_0022;
    let mut bytes = std::fs::read(fixture("import-lazy")).expect("read fixture");
    let mut offset = 32usize;
    let mut size_field = None;
    for _ in 0..word(&bytes, 16) {
        if word(&bytes, offset) == LC_DYLD_INFO_ONLY {
            size_field = Some(offset + 8 + 4 * 3);
        }
        offset += word(&bytes, offset + 4) as usize;
    }
    let size_field = size_field.expect("dyld info command");
    assert!(word(&bytes, size_field) > 0);
    let len = bytes.len() as u32;
    bytes[size_field..size_field + 4].copy_from_slice(&len.to_le_bytes());
    let path = dir.join("broken-bind");
    std::fs::write(&path, bytes).expect("write copy");
    path
}

fn run(args: &[&str]) -> (String, String) {
    let output = Command::cargo_bin("damsel-cli")
        .expect("binary")
        .args(args)
        .assert()
        .success()
        .get_output()
        .clone();
    (
        String::from_utf8(output.stdout).expect("utf8"),
        String::from_utf8(output.stderr).expect("utf8"),
    )
}

#[test]
fn info_json_lists_the_skipped_table() {
    let dir = tempfile_dir("json");
    let path = with_broken_bind_stream(&dir);
    let (out, _) = run(&["--format", "json", "info", path.to_str().unwrap()]);
    let json: Value = serde_json::from_str(&out).expect("json");
    let diagnostics = json["data"]["diagnostics"].as_array().expect("array");
    assert_eq!(diagnostics.len(), 1, "{out}");
    assert_eq!(diagnostics[0]["table"], "bind");
    assert!(diagnostics[0]["message"].as_str().unwrap().contains("bind"));
    assert!(json["data"]["dyld"]["function_starts"].as_u64().unwrap() > 0);
}

#[test]
fn info_json_has_an_empty_array_for_a_good_file() {
    let good = fixture("import-lazy");
    let (out, err) = run(&["--format", "json", "info", good.to_str().unwrap()]);
    let json: Value = serde_json::from_str(&out).expect("json");
    assert_eq!(json["data"]["diagnostics"], Value::Array(vec![]));
    assert_eq!(err, "");
}

#[test]
fn info_text_has_a_diagnostics_section_only_when_there_is_one() {
    let dir = tempfile_dir("text");
    let path = with_broken_bind_stream(&dir);
    let (out, _) = run(&["info", path.to_str().unwrap()]);
    assert!(out.contains("diagnostics:"), "{out}");
    assert!(out.contains("bind"), "{out}");
    let good = fixture("import-lazy");
    let (out, _) = run(&["info", good.to_str().unwrap()]);
    assert!(!out.contains("diagnostics"), "{out}");
}

#[test]
fn another_loading_command_reports_the_skipped_table_on_stderr() {
    let dir = tempfile_dir("stderr");
    let path = with_broken_bind_stream(&dir);
    for command in ["sections", "symbols", "dyld"] {
        let (_, err) = run(&["--format", "json", command, path.to_str().unwrap()]);
        assert!(
            err.contains("warning: bind:"),
            "{command}: stderr was {err:?}"
        );
    }
    let good = fixture("import-lazy");
    let (_, err) = run(&["sections", good.to_str().unwrap()]);
    assert_eq!(err, "");
}

fn tempfile_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("damsel-load-diag-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}
