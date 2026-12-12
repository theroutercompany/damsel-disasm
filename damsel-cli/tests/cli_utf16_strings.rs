//! A `utf16le` string (a Mach-O `__ustring` literal) through the real
//! binary: its recorded length counts 16-bit units, and `strings`,
//! `search`, `at` and `inspect` show its whole text, in text and in JSON.
//!
//! The target is a copy of the checked-in `arm64-symbolized` fixture whose
//! `__cstring` section becomes `__ustring` and holds one UTF-16LE string of
//! eight units (a non-ASCII letter and a surrogate pair among them), the
//! one that `_main` refers to.

use assert_cmd::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const TEXT: &str = "caf\u{e9}\u{1f600}ok";
const UNITS: u64 = 8;
const ADDRESS: &str = "0x100000500";

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

fn run(args: &[&str]) -> String {
    let out = damsel().args(args).output().expect("run damsel");
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("stdout is UTF-8")
}

fn json(args: &[&str]) -> Value {
    let mut full = vec!["--format", "json"];
    full.extend_from_slice(args);
    serde_json::from_str(&run(&full)).expect("JSON output")
}

/// An analyzed copy of the fixture with the UTF-16 string, in a scratch
/// directory that is removed on drop.
struct Target {
    dir: PathBuf,
    path: String,
}

impl Target {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "damsel-cli-utf16-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .join("fixtures/bin/arm64-symbolized");
        let target = dir.join("utf16-sample");
        let mut bytes = std::fs::read(source).expect("read fixture");
        let mut name = [0u8; 16];
        name[..9].copy_from_slice(b"__cstring");
        let header = bytes
            .windows(16)
            .position(|window| window == name)
            .expect("section header");
        // `__ustring` is as long as `__cstring`.
        bytes[header..header + 9].copy_from_slice(b"__ustring");
        let section = json(&["sections", &fixture_arg()]);
        let row = section["data"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["name"] == "__cstring"))
            .expect("__cstring section")
            .clone();
        let offset = row["file_offset"].as_u64().expect("offset") as usize;
        let size = row["size"].as_u64().expect("size") as usize;
        let text: Vec<u8> = TEXT
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(text.len(), size, "the string fills the section");
        bytes[offset..offset + size].copy_from_slice(&text);
        std::fs::write(&target, bytes).expect("write copy");
        let path = target.display().to_string();
        run(&["analyze", &path]);
        Self { dir, path }
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture_arg() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .join("fixtures/bin/arm64-symbolized")
        .display()
        .to_string()
}

#[test]
fn strings_shows_the_whole_utf16_text() {
    let target = Target::new();
    let answer = json(&["strings", &target.path]);
    let rows = answer["strings"].as_array().expect("strings");
    assert_eq!(rows.len(), 1, "{answer}");
    assert_eq!(rows[0]["encoding"], "utf16le", "{answer}");
    assert_eq!(rows[0]["value"], TEXT, "{answer}");
    // The existing field keeps its meaning (16-bit units); the byte length
    // sits beside it.
    assert_eq!(rows[0]["bytes"], UNITS, "{answer}");
    assert_eq!(rows[0]["byte_len"], UNITS * 2, "{answer}");

    let text = run(&["strings", &target.path]);
    assert!(text.contains(TEXT), "{text}");
}

#[test]
fn search_finds_a_utf16_string_by_its_text() {
    let target = Target::new();
    let answer = json(&["search", &target.path, "ok", "--kind", "string"]);
    let rows = answer["results"].as_array().expect("results");
    assert_eq!(rows.len(), 1, "{answer}");
    assert_eq!(rows[0]["name"], TEXT, "{answer}");
    assert_eq!(rows[0]["address"], ADDRESS, "{answer}");

    let text = run(&["search", &target.path, "caf", "--kind", "string"]);
    assert!(text.contains(TEXT), "{text}");
}

#[test]
fn at_shows_the_whole_utf16_text() {
    let target = Target::new();
    let answer = json(&["at", &target.path, ADDRESS]);
    assert_eq!(answer["string"]["encoding"], "utf16le", "{answer}");
    assert_eq!(answer["string"]["value"], TEXT, "{answer}");
    assert_eq!(answer["string"]["len"], UNITS, "{answer}");
    assert_eq!(answer["string"]["byte_len"], UNITS * 2, "{answer}");

    let text = run(&["at", &target.path, ADDRESS]);
    assert!(text.contains(&format!("{TEXT:?}")), "{text}");
}

#[test]
fn inspect_shows_the_whole_utf16_text() {
    let target = Target::new();
    let answer = json(&["inspect", &target.path, "_main"]);
    let items = answer["strings"]["items"].as_array().expect("strings");
    assert_eq!(items.len(), 1, "{answer}");
    assert_eq!(items[0]["encoding"], "utf16le", "{answer}");
    assert_eq!(items[0]["value"], TEXT, "{answer}");
    assert_eq!(items[0]["len"], UNITS, "{answer}");
    assert_eq!(items[0]["byte_len"], UNITS * 2, "{answer}");

    let text = run(&["inspect", &target.path, "_main"]);
    assert!(text.contains(&format!("{TEXT:?}")), "{text}");
}
