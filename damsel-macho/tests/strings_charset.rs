//! A Mach-O C string with a newline, a tab and non-ASCII UTF-8 text is
//! a `string` fact and reads back at its address.

use damsel_macho::{harvest_strings, ingest_binary_image, load};
use damsel_project::{AnalysisProjectMeta, Create, ProjectId, TypedStore, open_store};

/// `fixtures/bin/arm64-symbolized` with its one C string overwritten in
/// place by text of the same length.
fn patched_fixture(dir: &std::path::Path, text: &[u8]) -> std::path::PathBuf {
    const ORIGINAL: &[u8] = b"hello from damsel\0";
    assert_eq!(text.len() + 1, ORIGINAL.len());
    let source =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/arm64-symbolized");
    let mut bytes = std::fs::read(source).unwrap();
    let at = bytes
        .windows(ORIGINAL.len())
        .position(|window| window == ORIGINAL)
        .expect("the fixture holds its string");
    bytes[at..at + text.len()].copy_from_slice(text);
    let path = dir.join("patched");
    std::fs::write(&path, bytes).unwrap();
    path
}

fn string_values(text: &[u8]) -> Vec<Option<String>> {
    let dir = tempfile::tempdir().unwrap();
    let image = load(patched_fixture(dir.path(), text)).unwrap();
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("00000000-strings-test-00000000001"),
        name: "strings-test".to_string(),
        analyzer_version: "0.1.0".to_string(),
    };
    let mut store = open_store(&dir.path().join("project.db"), Create::New, &meta).unwrap();
    let outcome = ingest_binary_image(&mut store, &image, "0.1.0").unwrap();
    harvest_strings(&mut store, &image, outcome.source_id, "0.1.0").unwrap();
    store
        .facts_for_source(outcome.source_id)
        .unwrap()
        .iter()
        .filter(|fact| fact.kind.as_str() == "string")
        .map(|fact| {
            let key = fact.object_id.as_ref().unwrap().key().to_string();
            let address = u64::from_str_radix(key.trim_start_matches("0x"), 16).unwrap();
            let (_, len) = fact.payload.split_once("|len=").unwrap();
            image.read_c_string_at_address(address, len.parse::<usize>().unwrap() + 1)
        })
        .collect()
}

#[test]
fn string_with_newline_tab_and_non_ascii_text_is_harvested() {
    let text = "caf\u{e9}: %s\tdamsel\n";
    assert_eq!(string_values(text.as_bytes()), [Some(text.to_string())]);
}

#[test]
fn bytes_that_are_not_text_are_not_strings() {
    // A bell character, then bytes that are not UTF-8.
    assert_eq!(string_values(b"ring\x07 from damsel"), []);
    assert_eq!(string_values(b"hello\xff\xfe from dams"), []);
}
