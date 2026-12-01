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
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/elf-x86_64-strings");
    let image = load_bytes(Some("strings".into()), std::fs::read(path).unwrap()).expect("loads");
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
