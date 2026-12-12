//! `DT_FLAGS_1` is read into the dynamic entries (#564), so that a static
//! PIE (`DF_1_PIE`, no SONAME) is told from a shared object.

use damsel_elf::{ElfDynamicEntry, load_bytes};

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/../fixtures/bin/{name}", env!("CARGO_MANIFEST_DIR"))).expect("fixture")
}

fn flags(name: &str) -> Vec<String> {
    let image = load_bytes(Some(name.into()), fixture(name)).expect("loads");
    image
        .dynamic
        .iter()
        .filter_map(|entry| match entry {
            ElfDynamicEntry::Flags(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn pie_executables_carry_the_pie_flag() {
    // `readelf -d`: FLAGS_1 `Flags: PIE`.
    assert_eq!(flags("elf-plt-x86_64"), ["PIE"]);
    // `Flags: NOW PIE`.
    assert_eq!(flags("elf-x86_64-dynamic"), ["NOW PIE"]);
}

#[test]
fn a_shared_object_without_the_flag_has_none() {
    assert!(flags("elf-x86_64-shared").is_empty());
}

#[test]
fn the_flag_is_read_without_section_headers_too() {
    let mut bytes = fixture("elf-plt-x86_64");
    bytes[0x28..0x30].fill(0); // e_shoff
    bytes[0x3c..0x3e].fill(0); // e_shnum
    let image = load_bytes(Some("stripped".into()), bytes).expect("loads");
    assert!(image.sections.is_empty());
    assert!(
        image
            .dynamic
            .iter()
            .any(|entry| *entry == ElfDynamicEntry::Flags("PIE".into()))
    );
}
