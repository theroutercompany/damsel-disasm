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

/// The `utf16le` string facts of a copy of `objc-sample` whose `__cstring`
/// section is renamed `__ustring` and holds `units` (16-bit, little-endian)
/// followed by zeros: each fact's address offset from the section start
/// and its recorded length.
fn utf16_lengths(units: &[u16]) -> Vec<(u64, u64)> {
    let dir = tempfile::tempdir().unwrap();
    let source =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/objc-sample");
    let section = load(&source)
        .unwrap()
        .sections()
        .iter()
        .find(|section| section.name == "__cstring")
        .expect("__cstring")
        .clone();
    let mut bytes = std::fs::read(&source).unwrap();
    // The section name is `__cstring` and `__ustring` is as long.
    let mut name = [0u8; 16];
    name[..9].copy_from_slice(b"__cstring");
    let mut renamed = name;
    renamed[..9].copy_from_slice(b"__ustring");
    let mut found = 0;
    for at in 0..bytes.len() - 16 {
        if bytes[at..at + 16] == name {
            bytes[at..at + 16].copy_from_slice(&renamed);
            found += 1;
        }
    }
    assert_eq!(found, 1, "one section header names `__cstring`");
    let offset = section.file_offset.unwrap() as usize;
    let size = section.size as usize;
    assert!(units.len() * 2 <= size, "contents fit the section");
    bytes[offset..offset + size].fill(0);
    for (index, unit) in units.iter().enumerate() {
        bytes[offset + index * 2..offset + index * 2 + 2].copy_from_slice(&unit.to_le_bytes());
    }
    let path = dir.path().join("objc-sample");
    std::fs::write(&path, bytes).unwrap();

    let image = load(&path).unwrap();
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("00000000-strings-test-00000000002"),
        name: "strings-test".to_string(),
        analyzer_version: "0.1.0".to_string(),
    };
    let mut store = open_store(&dir.path().join("project.db"), Create::New, &meta).unwrap();
    let outcome = ingest_binary_image(&mut store, &image, "0.1.0").unwrap();
    harvest_strings(&mut store, &image, outcome.source_id, "0.1.0").unwrap();
    let mut facts: Vec<(u64, u64)> = store
        .facts_for_source(outcome.source_id)
        .unwrap()
        .iter()
        .filter(|fact| fact.kind.as_str() == "string")
        .map(|fact| {
            let key = fact.object_id.as_ref().unwrap().key().to_string();
            let address = u64::from_str_radix(key.trim_start_matches("0x"), 16).unwrap();
            let (encoding, len) = fact.payload.split_once("|len=").unwrap();
            assert_eq!(encoding, "utf16le");
            (address - section.address, len.parse().unwrap())
        })
        .collect();
    facts.sort_unstable();
    facts
}

#[test]
fn utf16_string_length_is_a_count_of_16_bit_units() {
    // "café" (4 units, 5 bytes of UTF-8), then directly "a😀bc" (a surrogate
    // pair: 5 units, 4 characters, 7 bytes of UTF-8).
    let mut units: Vec<u16> = "caf\u{e9}".encode_utf16().collect();
    units.push(0);
    units.extend("a\u{1f600}bc".encode_utf16());
    units.push(0);
    assert_eq!(utf16_lengths(&units), [(0, 4), (10, 5)]);
}
