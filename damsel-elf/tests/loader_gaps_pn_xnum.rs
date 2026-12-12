//! A program header count too large for `e_phnum` (PN_XNUM) (#564).
//!
//! `e_phnum` is 0xffff and the real count is in `sh_info` of section 0.
//! `image.segments` and the address map must come from the same table.

use damsel_elf::load_bytes;

const E_PHNUM: usize = 0x38;
const E_SHOFF: usize = 0x28;
const SHDR_SH_INFO: usize = 0x2c;
const PN_XNUM: u16 = 0xffff;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/../fixtures/bin/{name}", env!("CARGO_MANIFEST_DIR"))).expect("fixture")
}

/// The same file with the program header count moved into section 0.
fn with_extended_count(mut bytes: Vec<u8>) -> Vec<u8> {
    let count = u16::from_le_bytes([bytes[E_PHNUM], bytes[E_PHNUM + 1]]);
    let shoff = u64::from_le_bytes(bytes[E_SHOFF..E_SHOFF + 8].try_into().unwrap()) as usize;
    assert!(shoff != 0 && count < PN_XNUM);
    bytes[E_PHNUM..E_PHNUM + 2].copy_from_slice(&PN_XNUM.to_le_bytes());
    let at = shoff + SHDR_SH_INFO;
    bytes[at..at + 4].copy_from_slice(&u32::from(count).to_le_bytes());
    bytes
}

#[test]
fn extended_program_header_count_gives_the_same_address_map_as_the_segments() {
    for name in ["elf-x86_64-dynamic", "elf-plt-aarch64"] {
        let plain = fixture(name);
        let reference = load_bytes(Some(name.into()), plain.clone()).expect("reference loads");
        let image = load_bytes(Some(name.into()), with_extended_count(plain)).expect("loads");

        assert_eq!(image.segments, reference.segments, "{name}: segments");
        let loads: Vec<_> = image.segments.iter().filter(|s| s.kind == "load").collect();
        assert!(!loads.is_empty());
        for segment in loads {
            let wanted = segment.file_size.min(16) as usize;
            let expected = reference.bytes_from_vaddr(segment.address, wanted);
            assert_eq!(expected.len(), wanted, "{name}: reference reads {:#x}", segment.address);
            assert_eq!(
                image.bytes_from_vaddr(segment.address, wanted),
                expected,
                "{name}: bytes at {:#x}",
                segment.address
            );
        }
        assert_eq!(image.relocations, reference.relocations, "{name}: relocations");
        assert_eq!(image.build_id, reference.build_id, "{name}: build id");
    }
}

const E_SHNUM: usize = 0x3c;

/// A file whose section header table is announced (`e_shoff`) but counted as
/// empty (`e_shnum` 0): the loader takes it for a file without sections.
fn without_section_count(mut bytes: Vec<u8>) -> Vec<u8> {
    bytes[E_SHNUM..E_SHNUM + 2].copy_from_slice(&0u16.to_le_bytes());
    bytes
}

#[test]
fn extended_program_header_count_is_read_on_the_path_without_sections_too() {
    let name = "elf-x86_64-dynamic";
    let plain = without_section_count(fixture(name));
    let reference = load_bytes(Some(name.into()), plain.clone()).expect("reference loads");
    assert!(!reference.segments.is_empty());
    let image = load_bytes(Some(name.into()), with_extended_count(plain))
        .expect("a table counted in section 0 loads");

    assert_eq!(image.segments, reference.segments, "segments");
    assert_eq!(image.dynamic, reference.dynamic, "dynamic entries");
    let first_load = image.segments.iter().find(|s| s.kind == "load").expect("a load");
    assert_eq!(
        image.bytes_from_vaddr(first_load.address, 16),
        reference.bytes_from_vaddr(first_load.address, 16)
    );
}

const E_PHENTSIZE: usize = 0x36;

/// Without section headers the program headers are read through `object`,
/// as with them: an entry size other than 56 is refused. The loader used to
/// read such a file with a 56-byte stride.
#[test]
fn a_file_without_sections_and_a_wrong_program_header_entry_size_is_malformed() {
    let name = "elf-x86_64-dynamic";
    let plain = without_section_count(fixture(name));
    load_bytes(Some(name.into()), plain.clone()).expect("the unchanged file loads");

    for size in [0u16, 32, 55, 57, 64] {
        let mut bytes = plain.clone();
        bytes[E_PHENTSIZE..E_PHENTSIZE + 2].copy_from_slice(&size.to_le_bytes());
        let error = load_bytes(Some(name.into()), bytes).expect_err("refused");
        assert!(
            matches!(error, damsel_elf::ElfError::Malformed(_)),
            "e_phentsize {size}: {error:?}"
        );
    }
}
