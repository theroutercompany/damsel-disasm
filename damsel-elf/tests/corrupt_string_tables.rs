//! A string table that runs past the end of an ELF file must not stop the
//! load. Object 0.39 kept those tables lazy, so only the names they held were
//! lost and the rest of the file loaded. Object 0.41 reads them while it
//! parses the file, so the loader has to hide the bad header from it.

use damsel_elf::{load_bytes, tolerate_string_tables};
use object::{Object, ObjectSection};
use std::path::PathBuf;

const SAMPLE: &str = "fixtures/bin/elf-x86_64-sample";

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

/// The sample file, as it is on disk.
fn read_sample() -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(SAMPLE);
    std::fs::read(path).expect("read the ELF sample fixture")
}

/// The sample with the named section's `sh_offset` moved past the end of the file.
fn sample_with_section_past_end(name: &str) -> Vec<u8> {
    let mut bytes = read_sample();
    let shoff = u64_at(&bytes, 0x28) as usize;
    let shnum = u16_at(&bytes, 0x3c) as usize;
    let shstrndx = u16_at(&bytes, 0x3e) as usize;
    let header = |index: usize| shoff + index * 64;
    let names = u64_at(&bytes, header(shstrndx) + 0x18) as usize;
    let target = (0..shnum)
        .find(|&index| {
            let start = names + u32_at(&bytes, header(index)) as usize;
            let end = start + bytes[start..].iter().position(|&b| b == 0).unwrap();
            &bytes[start..end] == name.as_bytes()
        })
        .expect("the sample has the named section");
    let field = header(target) + 0x18;
    let past_end = bytes.len() as u64 + 0x1000;
    bytes[field..field + 8].copy_from_slice(&past_end.to_le_bytes());
    bytes
}

#[test]
fn symbol_string_table_past_the_end_still_loads() {
    let bytes = sample_with_section_past_end(".strtab");
    if let Err(error) = load_bytes(None, bytes) {
        panic!("the file should load without its names: {error:?}");
    }
}

#[test]
fn section_name_table_past_the_end_still_loads() {
    let bytes = sample_with_section_past_end(".shstrtab");
    if let Err(error) = load_bytes(None, bytes) {
        panic!("the file should load without its section names: {error:?}");
    }
}

/// Moves the section-name table's index into section 0 and sets e_shstrndx to
/// SHN_XINDEX, the form object reads when the index does not fit in the header.
fn shstrndx_overflow(bytes: &mut [u8]) {
    let shoff = u64_at(bytes, 0x28) as usize;
    let names = u32::from(u16_at(bytes, 0x3e));
    bytes[shoff + 0x28..shoff + 0x2c].copy_from_slice(&names.to_le_bytes());
    bytes[0x3e..0x40].copy_from_slice(&0xffffu16.to_le_bytes());
}

#[test]
fn section_name_table_past_the_end_still_loads_when_its_index_overflows() {
    let mut bytes = sample_with_section_past_end(".shstrtab");
    shstrndx_overflow(&mut bytes);
    if let Err(error) = load_bytes(None, bytes) {
        panic!("the file should load without its section names: {error:?}");
    }
}

#[test]
fn relocation_section_linked_to_a_string_table_past_the_end_still_loads() {
    // With no symbol table, object checks a relocation section's sh_info only when
    // its link matches the symbol table's index (0 here). The link to .strtab (8)
    // must stay as it is.
    let mut bytes = sample_with_section_past_end(".strtab");
    let shoff = u64_at(&bytes, 0x28) as usize;
    let header = |index: usize| shoff + index * 64;
    // .symtab (6) becomes a PROGBITS section.
    bytes[header(6) + 0x04..header(6) + 0x08].copy_from_slice(&1u32.to_le_bytes());
    // .comment (5) becomes a RELA section linked to .strtab, with sh_info 200.
    bytes[header(5) + 0x04..header(5) + 0x08].copy_from_slice(&4u32.to_le_bytes());
    bytes[header(5) + 0x28..header(5) + 0x2c].copy_from_slice(&8u32.to_le_bytes());
    bytes[header(5) + 0x2c..header(5) + 0x30].copy_from_slice(&200u32.to_le_bytes());
    if let Err(error) = load_bytes(None, bytes) {
        panic!("the file should load without its names: {error:?}");
    }
}

#[test]
fn section_count_in_section_zero_still_parses_for_the_observer() {
    // The observer parses the file itself. With e_shnum 0, object reads the section
    // count from section 0's size, so the copy must keep that count readable.
    let mut bytes = sample_with_section_past_end(".strtab");
    let shoff = u64_at(&bytes, 0x28) as usize;
    let count = u64::from(u16_at(&bytes, 0x3c));
    bytes[shoff + 0x20..shoff + 0x28].copy_from_slice(&count.to_le_bytes());
    bytes[0x3c..0x3e].copy_from_slice(&0u16.to_le_bytes());
    let copy = tolerate_string_tables(&bytes);
    if let Err(error) = object::read::elf::ElfFile64::<object::Endianness>::parse(copy.as_ref()) {
        panic!("the observer should parse the copy: {error:?}");
    }
}

#[test]
fn section_zero_past_the_end_does_not_stop_the_load() {
    // Object reads the section names from section 0 when e_shstrndx is SHN_XINDEX, so
    // section 0 must not hold them where the file cannot supply them.
    let mut bytes = sample_with_section_past_end(".shstrtab");
    let shoff = u64_at(&bytes, 0x28) as usize;
    let past_end = bytes.len() as u64 + 0x2000;
    bytes[shoff + 0x18..shoff + 0x20].copy_from_slice(&past_end.to_le_bytes());
    bytes[shoff + 0x20..shoff + 0x28].copy_from_slice(&0x20u64.to_le_bytes());
    if let Err(error) = load_bytes(None, bytes) {
        panic!("the file should load without its section names: {error:?}");
    }
}

#[test]
fn section_zero_with_data_gives_no_section_names_to_the_parser() {
    // Section 0 has data in the file. Every section name must still fail to read.
    let mut bytes = sample_with_section_past_end(".shstrtab");
    let shoff = u64_at(&bytes, 0x28) as usize;
    bytes[shoff + 0x18..shoff + 0x20].copy_from_slice(&0x40u64.to_le_bytes());
    bytes[shoff + 0x20..shoff + 0x28].copy_from_slice(&0x20u64.to_le_bytes());
    let copy = tolerate_string_tables(&bytes);
    let file = object::read::elf::ElfFile64::<object::Endianness>::parse(copy.as_ref())
        .expect("the copy should parse");
    for section in file.sections() {
        assert!(
            section.name().is_err(),
            "section {} has a readable name",
            section.index().0
        );
    }
}

#[test]
fn section_name_table_past_the_end_still_loads_without_a_nobits_section() {
    // With no NOBITS section, tolerance turns section 0 into one. The file must load.
    let mut bytes = sample_with_section_past_end(".shstrtab");
    let shoff = u64_at(&bytes, 0x28) as usize;
    let count = u16_at(&bytes, 0x3c) as usize;
    for index in 0..count {
        let kind = shoff + index * 64 + 0x04;
        if u32_at(&bytes, kind) == 8 {
            bytes[kind..kind + 4].copy_from_slice(&1u32.to_le_bytes());
        }
    }
    if let Err(error) = load_bytes(None, bytes) {
        panic!("the file should load without its section names: {error:?}");
    }
}

/// The sample with its section table extended to 0xff10 headers, the added ones empty.
fn sample_with_wide_section_table() -> Vec<u8> {
    let mut bytes = read_sample();
    let shoff = u64_at(&bytes, 0x28) as usize;
    bytes.resize(shoff + 0xff10 * 64, 0);
    bytes[0x3c..0x3e].copy_from_slice(&0xff10u16.to_le_bytes());
    bytes
}

/// The names of the sections that the loader kept, in index order.
fn loaded_section_names(bytes: Vec<u8>) -> Vec<String> {
    match load_bytes(None, bytes) {
        Ok(image) => image
            .sections
            .into_iter()
            .map(|section| section.name)
            .collect(),
        Err(error) => panic!("the file should load: {error:?}"),
    }
}

#[test]
fn a_reserved_name_table_index_reads_the_names_of_the_section_it_names() {
    // Object 0.39 read the names from the section at e_shstrndx, even when the index is
    // reserved. Section 0xff05 gets the header of the sample's .shstrtab, so it names
    // the same bytes, and the loader must keep the sample's names.
    let mut bytes = sample_with_wide_section_table();
    let shoff = u64_at(&bytes, 0x28) as usize;
    let names = u16_at(&bytes, 0x3e) as usize;
    bytes.copy_within(
        shoff + names * 64..shoff + (names + 1) * 64,
        shoff + 0xff05 * 64,
    );
    bytes[0x3e..0x40].copy_from_slice(&0xff05u16.to_le_bytes());

    let expected = loaded_section_names(read_sample());
    let got = loaded_section_names(bytes);

    assert_eq!(&got[..expected.len()], expected.as_slice());
}

/// Asserts that the loader refuses `bytes`, with an error that holds `message`.
fn assert_refused_with(bytes: Vec<u8>, message: &str) {
    match load_bytes(None, bytes) {
        Ok(_) => panic!("the file should be refused"),
        Err(error) => assert!(format!("{error:?}").contains(message), "{error:?}"),
    }
}

#[test]
fn a_reserved_name_table_index_past_the_last_section_is_refused_as_before() {
    // Object 0.39 refused an index that names no section, with this message.
    let mut bytes = read_sample();
    bytes[0x3e..0x40].copy_from_slice(&0xff05u16.to_le_bytes());
    assert_refused_with(bytes, "Invalid ELF e_shstrndx");
}

#[test]
fn an_overflowing_name_table_index_of_zero_is_refused_as_before() {
    // SHN_XINDEX with section 0's link at 0 names no section. Object 0.39 refused it.
    let mut bytes = read_sample();
    let shoff = u64_at(&bytes, 0x28) as usize;
    bytes[0x3e..0x40].copy_from_slice(&0xffffu16.to_le_bytes());
    bytes[shoff + 0x28..shoff + 0x2c].copy_from_slice(&0u32.to_le_bytes());
    assert_refused_with(bytes, "Missing ELF e_shstrndx");
}

#[test]
fn a_section_table_at_offset_zero_is_not_edited() {
    // With e_shoff 0 there is no section table, and object reads no sections. The copy must
    // not write into the ELF header, which the reserved index and section 0's link reach.
    // The parser reads the file as one without sections, as object 0.39 did.
    let mut bytes = sample_with_wide_section_table();
    bytes[0x28..0x30].copy_from_slice(&0u64.to_le_bytes());
    bytes[0x3e..0x40].copy_from_slice(&0xff05u16.to_le_bytes());

    let copy = tolerate_string_tables(&bytes);

    assert!(matches!(copy, std::borrow::Cow::Borrowed(_)));
    object::read::elf::ElfFile64::<object::Endianness>::parse(copy.as_ref())
        .expect("the parser should read the file as one without sections");
}

#[test]
fn a_section_table_inside_the_elf_header_is_not_edited() {
    // The table starts at 0x10, inside the ELF header. Its entries are the header's bytes,
    // so an edit to them would change the header that object and damsel both read.
    let mut bytes = sample_with_wide_section_table();
    bytes[0x28..0x30].copy_from_slice(&0x10u64.to_le_bytes());
    bytes[0x3e..0x40].copy_from_slice(&0xff05u16.to_le_bytes());

    assert!(matches!(
        tolerate_string_tables(&bytes),
        std::borrow::Cow::Borrowed(_)
    ));
}

#[test]
fn a_section_table_over_the_program_headers_is_not_edited() {
    // The table starts where the program headers are. Its entries are the segments' bytes,
    // which object reads for the segments as well.
    let mut bytes = sample_with_wide_section_table();
    let phoff = u64_at(&bytes, 0x20);
    bytes[0x28..0x30].copy_from_slice(&phoff.to_le_bytes());
    bytes[0x3e..0x40].copy_from_slice(&0xff05u16.to_le_bytes());

    assert!(matches!(
        tolerate_string_tables(&bytes),
        std::borrow::Cow::Borrowed(_)
    ));
}
