//! A project records which bytes it was made from.

use damsel_macho::{ingest_binary_image, load, load_bytes, macho_content_identity};
use damsel_project::{AnalysisProjectMeta, Create, ProjectId, ProjectStore, open_store};
use std::path::PathBuf;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(name)
}

/// The `content_hash` of the one source an ingest of `image` registers.
fn stored_identity(image: &damsel_core::BinaryImage) -> Option<String> {
    let dir = tempfile::tempdir().unwrap();
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("00000000-macho-source-identity-0001"),
        name: "macho-source-identity".to_string(),
        analyzer_version: "0.1.0".to_string(),
    };
    let mut store = open_store(&dir.path().join("project.db"), Create::New, &meta).unwrap();
    ingest_binary_image(&mut store, image, "0.1.0").expect("ingest");
    let sources = store.sources().unwrap();
    assert_eq!(sources.len(), 1);
    sources[0].content_hash.clone()
}

/// A thin Mach-O file: the identity is the SHA-256 of the file, the
/// digits `sha256sum` prints for it.
#[test]
fn thin_file_records_the_sha256_of_the_file() {
    let image = load(fixture("arm64-symbolized")).expect("load fixture");
    assert_eq!(
        stored_identity(&image).as_deref(),
        Some("sha256:f1550c7234dbef3fb1218e3b3edbf8b8d9f17c9d742109463f8517569f1530c9")
    );
    // A reader computes the same identity from the file or the image.
    let file = std::fs::read(fixture("arm64-symbolized")).unwrap();
    assert_eq!(
        stored_identity(&image),
        Some(damsel_project::content_identity(&file))
    );
    assert_eq!(
        stored_identity(&image),
        Some(macho_content_identity(&image))
    );
}

/// One changed byte gives another identity.
#[test]
fn a_changed_byte_changes_the_identity() {
    let mut bytes = std::fs::read(fixture("arm64-symbolized")).unwrap();
    let original = load_bytes(None, bytes.clone()).expect("load original");
    let last = bytes.len() - 1;
    bytes[last] ^= 0x01;
    let changed = load_bytes(None, bytes).expect("load changed copy");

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

/// A universal file: the identity covers the analyzed slice, so it is
/// not the digest of the whole file.
#[test]
fn universal_file_records_the_analyzed_slice() {
    let image = load(fixture("universal-hello")).expect("load fixture");
    let identity = stored_identity(&image).expect("identity recorded");
    assert!(identity.starts_with("sha256:"), "{identity}");
    assert_eq!(identity, macho_content_identity(&image));
    assert_eq!(
        identity,
        damsel_project::content_identity(image.slice_bytes())
    );
    assert_ne!(
        identity,
        "sha256:d02c320d54e579378b3781c73f0322605873f0c9d681371fe635691cd1199c87"
    );
}
