//! Which strings of an ELF file become `string` facts: text a reader
//! wants, with a newline, a tab or non-ASCII UTF-8 text in it, and not
//! bytes with another control character or bytes that are not UTF-8.

use damsel_elf::{harvest_elf_strings, ingest_elf_image, load_bytes, read_elf_c_string};
use damsel_project::{Create, ProjectStore, open_store};
use std::collections::BTreeMap;

fn meta() -> damsel_project::AnalysisProjectMeta {
    damsel_project::AnalysisProjectMeta {
        project_id: damsel_project::ProjectId::new("00000000-elf-strings-0000000001"),
        name: "elf-strings".to_string(),
        analyzer_version: "0.1.0".to_string(),
    }
}

/// The harvested strings of `fixtures/bin/elf-x86_64-strings`, as read
/// back at their addresses.
fn harvested() -> BTreeMap<u64, Option<String>> {
    harvested_with(|_| {})
}

/// The harvested strings of the fixture after `patch` changed its bytes.
fn harvested_with(patch: impl FnOnce(&mut Vec<u8>)) -> BTreeMap<u64, Option<String>> {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/elf-x86_64-strings");
    let mut bytes = std::fs::read(path).unwrap();
    patch(&mut bytes);
    let image = load_bytes(Some("strings".into()), bytes).expect("loads");
    let dir = tempfile::tempdir().unwrap();
    let mut store = open_store(&dir.path().join("project.db"), Create::New, &meta()).unwrap();
    let outcome = ingest_elf_image(&mut store, &image, "0.1.0").unwrap();
    harvest_elf_strings(&mut store, &image, outcome.source_id, "0.1.0").unwrap();
    store
        .facts()
        .unwrap()
        .iter()
        .filter(|fact| fact.kind.as_str() == "string")
        .map(|fact| {
            let key = fact.object_id.as_ref().unwrap().key().to_string();
            let address = u64::from_str_radix(key.trim_start_matches("0x"), 16).unwrap();
            let (_, len) = fact.payload.split_once("|len=").unwrap();
            let len: usize = len.parse().unwrap();
            (address, read_elf_c_string(&image, address, len + 1))
        })
        .collect()
}

#[test]
fn strings_with_newline_tab_or_non_ascii_text_are_harvested() {
    let strings = harvested();
    let values: Vec<&str> = strings.values().filter_map(|v| v.as_deref()).collect();
    for wanted in [
        "usage: %s\n",
        "name\tvalue",
        "caf\u{e9} ouvert",
        "plain text",
    ] {
        assert!(
            values.contains(&wanted),
            "{wanted:?} is a string fact that reads back: {strings:?}"
        );
    }
}

#[test]
fn bytes_that_are_not_text_are_not_strings() {
    let strings = harvested();
    assert_eq!(strings.len(), 4, "only the four texts: {strings:?}");
    assert!(
        strings.values().all(Option::is_some),
        "every string fact reads back: {strings:?}"
    );
}

/// Overwrite the fixture's `plain text` string with `text` and zeros.
fn replace_plain_text(bytes: &mut [u8], text: &str) {
    const ORIGINAL: &[u8] = b"plain text\0";
    assert!(text.len() < ORIGINAL.len());
    let at = bytes
        .windows(ORIGINAL.len())
        .position(|window| window == ORIGINAL)
        .expect("the fixture holds its string");
    bytes[at..at + ORIGINAL.len()].fill(0);
    bytes[at..at + text.len()].copy_from_slice(text.as_bytes());
}

#[test]
fn the_minimum_length_counts_characters_not_bytes() {
    // Three characters (nine bytes) are too short; four (eight bytes) are
    // not, as in a Mach-O file.
    let short = harvested_with(|bytes| replace_plain_text(bytes, "\u{65e5}\u{672c}\u{8a9e}"));
    assert_eq!(short.len(), 3, "{short:?}");
    let long = harvested_with(|bytes| replace_plain_text(bytes, "\u{e9}\u{e9}\u{e9}\u{e9}"));
    assert!(
        long.values()
            .any(|v| v.as_deref() == Some("\u{e9}\u{e9}\u{e9}\u{e9}")),
        "{long:?}"
    );
}

#[test]
fn a_string_cut_inside_a_character_keeps_the_characters_before_the_cut() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/elf-x86_64-strings");
    let image = load_bytes(Some("strings".into()), std::fs::read(path).unwrap()).expect("loads");
    let (&address, _) = harvested()
        .iter()
        .find(|(_, value)| value.as_deref() == Some("caf\u{e9} ouvert"))
        .map(|(address, value)| (address, value.clone()))
        .expect("the accent string");
    // `caf` and the first byte of the two-byte `\u{e9}`.
    assert_eq!(
        read_elf_c_string(&image, address, 4).as_deref(),
        Some("caf")
    );
    assert_eq!(
        read_elf_c_string(&image, address, 5).as_deref(),
        Some("caf\u{e9}")
    );
}
