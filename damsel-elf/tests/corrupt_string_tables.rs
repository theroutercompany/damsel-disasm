//! A string table that runs past the end of an ELF file must not stop the
//! load. Object 0.39 kept those tables lazy, so only the names they held were
//! lost and the rest of the file loaded. Object 0.41 reads them while it
//! parses the file, so the loader has to hide the bad header from it.

use damsel_elf::load_bytes;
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

/// The sample with the named section's `sh_offset` moved past the end of the file.
fn sample_with_section_past_end(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(SAMPLE);
    let mut bytes = std::fs::read(path).expect("read the ELF sample fixture");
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
