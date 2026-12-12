//! The address lookup of an object file with very many sections (#564).
//!
//! An object file maps its laid-out sections, one load entry each, and the
//! web page reads every section's bytes by address. A lookup that scans
//! the table makes that quadratic in the section count.

use damsel_elf::load_bytes;
use std::time::Instant;

const SECTIONS: usize = 65_000;

/// An x86_64 ET_REL with `SECTIONS` allocated PROGBITS sections of 8 bytes
/// each, then `.shstrtab`.
fn object_with_many_sections() -> Vec<u8> {
    let count = SECTIONS + 2; // null, the sections, .shstrtab
    let mut names = vec![0u8];
    let mut name_offsets = Vec::new();
    for index in 0..SECTIONS {
        name_offsets.push(names.len() as u32);
        names.extend_from_slice(format!(".s{index}\0").as_bytes());
    }
    let shstrtab_name = names.len() as u32;
    names.extend_from_slice(b".shstrtab\0");

    let data_offset = 64usize;
    let names_offset = data_offset + SECTIONS * 8;
    let shoff = (names_offset + names.len()).next_multiple_of(8);

    let mut bytes = vec![0u8; shoff + count * 64];
    bytes[..4].copy_from_slice(b"\x7fELF");
    bytes[4] = 2; // ELFCLASS64
    bytes[5] = 1; // little endian
    bytes[6] = 1; // EV_CURRENT
    bytes[16..18].copy_from_slice(&1u16.to_le_bytes()); // ET_REL
    bytes[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
    bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
    bytes[40..48].copy_from_slice(&(shoff as u64).to_le_bytes());
    bytes[52..54].copy_from_slice(&64u16.to_le_bytes()); // e_ehsize
    bytes[58..60].copy_from_slice(&64u16.to_le_bytes()); // e_shentsize
    bytes[60..62].copy_from_slice(&(count as u16).to_le_bytes());
    bytes[62..64].copy_from_slice(&((count - 1) as u16).to_le_bytes());
    for index in 0..SECTIONS {
        let at = data_offset + index * 8;
        bytes[at..at + 8].copy_from_slice(&(index as u64).to_le_bytes());
    }
    bytes[names_offset..names_offset + names.len()].copy_from_slice(&names);
    let mut header = |slot: usize, name: u32, kind: u32, flags: u64, offset: usize, size: usize| {
        let at = shoff + slot * 64;
        bytes[at..at + 4].copy_from_slice(&name.to_le_bytes());
        bytes[at + 4..at + 8].copy_from_slice(&kind.to_le_bytes());
        bytes[at + 8..at + 16].copy_from_slice(&flags.to_le_bytes());
        bytes[at + 24..at + 32].copy_from_slice(&(offset as u64).to_le_bytes());
        bytes[at + 32..at + 40].copy_from_slice(&(size as u64).to_le_bytes());
        bytes[at + 48..at + 56].copy_from_slice(&1u64.to_le_bytes()); // sh_addralign
    };
    for (index, &name) in name_offsets.iter().enumerate() {
        // SHT_PROGBITS, SHF_ALLOC
        header(index + 1, name, 1, 2, data_offset + index * 8, 8);
    }
    header(count - 1, shstrtab_name, 3, 0, names_offset, names.len());
    bytes
}

#[test]
fn reading_every_section_of_a_large_object_file_does_not_scan_the_load_table() {
    let image = load_bytes(Some("many.o".into()), object_with_many_sections()).expect("loads");
    assert_eq!(image.sections.len(), SECTIONS + 1, "every section and .shstrtab");
    // The object layout is ascending and disjoint, so every lookup is a
    // search by address. This is the property that matters, and it does not
    // depend on the machine.
    assert!(image.load_lookup_is_indexed(), "the load table of an object file is searched");
    let started = Instant::now();
    let mut read = 0usize;
    for section in image.sections.iter().filter(|s| s.allocated) {
        let bytes = image.bytes_from_vaddr(section.address, section.size as usize);
        assert_eq!(bytes.len(), 8, "{}", section.name);
        read += 1;
    }
    let elapsed = started.elapsed();
    assert_eq!(read, SECTIONS);
    // A backstop for a lookup that is indexed in name only. Linear lookups
    // cost about 20 s in a debug build; indexed ones about 0.2 s.
    assert!(
        elapsed.as_secs_f64() < 10.0,
        "reading {SECTIONS} sections by address took {elapsed:?}"
    );
}
