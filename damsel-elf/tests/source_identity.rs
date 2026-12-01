//! A project records which file it was made from.

mod support;

use damsel_elf::{ElfImage, elf_content_identity, ingest_elf_image, load_bytes};
use damsel_project::{AnalysisProjectMeta, Create, ProjectId, ProjectStore, open_store};
use support::synth;

/// The `content_hash` of the one source an ingest of `image` registers.
fn stored_identity(image: &ElfImage) -> Option<String> {
    let dir = tempfile::tempdir().unwrap();
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("00000000-elf-source-identity-000001"),
        name: "elf-source-identity".to_string(),
        analyzer_version: "0.1.0".to_string(),
    };
    let mut store = open_store(&dir.path().join("project.db"), Create::New, &meta).unwrap();
    ingest_elf_image(&mut store, image, "0.1.0").expect("ingest");
    let sources = store.sources().unwrap();
    assert_eq!(sources.len(), 1);
    sources[0].content_hash.clone()
}

/// The identity is the SHA-256 of the file, the digits `sha256sum`
/// prints for it.
#[test]
fn elf_file_records_the_sha256_of_the_file() {
    let image = load_bytes(Some("sample".into()), synth::static_exec()).expect("loads");
    assert_eq!(
        stored_identity(&image).as_deref(),
        Some("sha256:5e95394ba132e8abc330231573b8dc95c1b73deb7b6756655232e6e59c9c2781")
    );
    // A reader computes the same identity from the file or the image.
    assert_eq!(
        stored_identity(&image),
        Some(damsel_project::content_identity(&synth::static_exec()))
    );
    assert_eq!(stored_identity(&image), Some(elf_content_identity(&image)));
}

/// One changed byte gives another identity.
#[test]
fn a_changed_byte_changes_the_identity() {
    let mut bytes = synth::static_exec();
    let original = load_bytes(Some("sample".into()), bytes.clone()).expect("loads");
    // The last byte of the file; the file still loads.
    let last = bytes.len() - 1;
    bytes[last] ^= 0x01;
    let changed = load_bytes(Some("sample".into()), bytes).expect("changed copy loads");

    let (a, b) = (stored_identity(&original), stored_identity(&changed));
    assert!(
        a.as_deref().is_some_and(|id| id.starts_with("sha256:")),
        "{a:?}"
    );
    assert!(
        b.as_deref().is_some_and(|id| id.starts_with("sha256:")),
        "{b:?}"
    );
    assert_ne!(a, b);
}
