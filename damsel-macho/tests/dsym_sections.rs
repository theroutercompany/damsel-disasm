//! A dSYM keeps the section headers of the program it describes, but
//! its `__TEXT` and `__DATA` segments hold no file bytes. Those sections
//! have no file data; the `__DWARF` sections keep theirs.

use damsel_macho::load;
use std::path::Path;

fn dsym() -> damsel_core::BinaryImage {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../fixtures/bin/arm64-symbolized-dwarf.dSYM/Contents/Resources/DWARF/arm64-symbolized-dwarf",
    );
    load(&path).expect("load dSYM")
}

#[test]
fn sections_of_segments_without_file_bytes_have_no_file_data() {
    let image = dsym();
    let empty_segments: Vec<&str> = image
        .segments()
        .iter()
        .filter(|segment| segment.file_size == 0)
        .map(|segment| segment.name.as_str())
        .collect();
    assert!(empty_segments.contains(&"__TEXT"), "{empty_segments:?}");

    let mut checked = 0;
    for section in image.sections() {
        if !empty_segments.contains(&section.segment_name.as_str()) {
            continue;
        }
        checked += 1;
        assert_eq!(
            (section.file_offset, section.file_size),
            (None, 0),
            "{},{}",
            section.segment_name,
            section.name
        );
        assert!(!section.executable, "{}", section.name);
        // The section keeps its place in the address space.
        assert!(
            image.containing_section(section.address).is_some() || section.size == 0,
            "{}",
            section.name
        );
    }
    assert!(checked > 0);
}

#[test]
fn dwarf_sections_keep_their_file_data() {
    let image = dsym();
    let dwarf: Vec<_> = image
        .sections()
        .iter()
        .filter(|section| section.segment_name == "__DWARF")
        .collect();
    assert!(!dwarf.is_empty());
    for section in dwarf {
        assert!(section.file_offset.is_some(), "{}", section.name);
        assert!(section.file_size > 0, "{}", section.name);
    }
}
