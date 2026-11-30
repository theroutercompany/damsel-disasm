//! Reads near the end of a section must stay inside the section and still
//! succeed when the value fits.

use damsel_core::{
    Architecture, BinaryFormat, BinaryImage, DyldMetadata, Endianness, ObjcMetadata, Section,
    SliceInfo,
};
use std::sync::Arc;

const CSTRING_ADDRESS: u64 = 0x1_0000_4000;
const CSTRING_SIZE: usize = 64;

/// A `__TEXT,__cstring` section shaped the way the Mach-O loader emits it,
/// followed in the file by non-zero bytes that belong to no section.
fn image_with_cstring_section(contents: &[u8]) -> BinaryImage {
    assert_eq!(contents.len(), CSTRING_SIZE);
    let mut file = contents.to_vec();
    file.extend_from_slice(&[b'X'; 64]);
    let file_len = file.len() as u64;
    let data: Arc<[u8]> = file.into();
    BinaryImage::from_memory_bytes(
        Some("model-bounds".to_string()),
        BinaryFormat::MachO,
        Architecture::Arm64,
        Endianness::Little,
        None,
        None,
        SliceInfo {
            offset: 0,
            size: file_len,
            is_universal: false,
            cpu_subtype: 0,
        },
        vec![],
        vec![Section {
            segment_name: "__TEXT".to_string(),
            name: "__cstring".to_string(),
            address: CSTRING_ADDRESS,
            size: CSTRING_SIZE as u64,
            file_offset: Some(0),
            file_size: CSTRING_SIZE as u64,
            kind: "ReadOnlyString".to_string(),
            executable: false,
        }],
        vec![],
        vec![],
        vec![],
        ObjcMetadata::default(),
        DyldMetadata::default(),
        data,
    )
}

#[test]
fn cstring_near_section_end() {
    let mut contents = [0u8; CSTRING_SIZE];
    contents[..6].copy_from_slice(b"first\0");
    contents[CSTRING_SIZE - 10..].copy_from_slice(b"last-one!\0");
    let image = image_with_cstring_section(&contents);

    assert_eq!(
        image
            .read_c_string_at_address(CSTRING_ADDRESS, 128)
            .as_deref(),
        Some("first")
    );
    assert_eq!(
        image
            .read_c_string_at_address(CSTRING_ADDRESS + CSTRING_SIZE as u64 - 10, 128)
            .as_deref(),
        Some("last-one!")
    );
}

#[test]
fn cstring_without_terminator_before_section_end_is_rejected() {
    let mut contents = [0u8; CSTRING_SIZE];
    contents[CSTRING_SIZE - 4..].copy_from_slice(b"tail");
    let image = image_with_cstring_section(&contents);

    assert_eq!(
        image.read_c_string_at_address(CSTRING_ADDRESS + CSTRING_SIZE as u64 - 4, 128),
        None,
        "bytes cut off by the section end are not a C string"
    );
}
