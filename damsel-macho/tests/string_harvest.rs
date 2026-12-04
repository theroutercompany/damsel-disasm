//! The string pass reads every string of a string section: a string it
//! does not keep (empty, with a control character other than a newline,
//! a tab or a carriage return, not UTF-8) is skipped,
//! and the strings after it are still read.

use damsel_macho::{harvest_strings, ingest_binary_image, load};
use damsel_project::{AnalysisProjectMeta, Create, ProjectId, TypedStore, open_store};
use std::path::Path;

fn meta() -> AnalysisProjectMeta {
    AnalysisProjectMeta {
        project_id: ProjectId::new("00000000-strings-test-0000000000001"),
        name: "strings-test".to_string(),
        analyzer_version: "0.1.0".to_string(),
    }
}

/// A copy of the `objc-sample` fixture whose `__cstring` holds
/// `contents` followed by zeros, and the section's address.
fn with_cstring(dir: &Path, contents: &[u8]) -> (std::path::PathBuf, u64) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/objc-sample");
    let image = load(&source).expect("load fixture");
    let section = image
        .sections()
        .iter()
        .find(|section| section.name == "__cstring")
        .expect("__cstring")
        .clone();
    let offset = section.file_offset.expect("file offset") as usize;
    let size = section.size as usize;
    assert!(contents.len() <= size, "contents fit the section");
    let mut bytes = std::fs::read(&source).unwrap();
    bytes[offset..offset + size].fill(0);
    bytes[offset..offset + contents.len()].copy_from_slice(contents);
    let path = dir.join("objc-sample");
    std::fs::write(&path, bytes).unwrap();
    (path, section.address)
}

/// Addresses of the `string` facts after ingest and the string pass.
fn string_addresses(path: &Path, dir: &Path) -> Vec<u64> {
    let image = load(path).expect("load patched copy");
    let mut store = open_store(&dir.join("project.db"), Create::New, &meta()).unwrap();
    let outcome = ingest_binary_image(&mut store, &image, "0.1.0").unwrap();
    harvest_strings(&mut store, &image, outcome.source_id, "0.1.0").unwrap();
    let mut addresses: Vec<u64> = store
        .facts_for_source(outcome.source_id)
        .unwrap()
        .into_iter()
        .filter(|fact| fact.kind.as_str() == "string")
        .map(|fact| {
            let object = fact.object_id.unwrap();
            u64::from_str_radix(object.key().trim_start_matches("0x"), 16).unwrap()
        })
        .collect();
    addresses.sort_unstable();
    addresses
}

#[test]
fn strings_after_a_rejected_string_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let parts: [&[u8]; 5] = [
        b"first string\0",
        b"\0",
        b"ring\x07 the bell\0",
        b"bad \xff\xfe bytes\0",
        b"last string\0",
    ];
    let contents = parts.concat();
    let (path, base) = with_cstring(dir.path(), &contents);
    let last = base + (contents.len() - b"last string\0".len()) as u64;

    let addresses = string_addresses(&path, dir.path());
    assert!(addresses.contains(&base), "{addresses:#x?}");
    assert!(addresses.contains(&last), "{addresses:#x?}");
    // The two in the middle are not text a reader wants: they are
    // skipped, not stored.
    assert_eq!(addresses, vec![base, last], "{addresses:#x?}");
}

#[test]
fn leading_empty_strings_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let (path, base) = with_cstring(dir.path(), b"\0\0\0\0kept string\0");
    let addresses = string_addresses(&path, dir.path());
    assert_eq!(addresses, vec![base + 4], "{addresses:#x?}");
}
