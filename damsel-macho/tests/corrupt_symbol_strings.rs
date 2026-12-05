//! A Mach-O slice whose symbol string table runs past the end of the file must
//! still load. Object 0.39 read those names lazily, so only the names were lost.
//! Object 0.41 reads the table while it parses the file, so the loader hides the
//! bad table from it, as the ELF loader does for ELF string tables.

use damsel_macho::load_bytes;
use std::path::PathBuf;

const ARM64: &str = "fixtures/bin/arm64-symbolized";
const LC_SYMTAB: u32 = 0x2;
const HEADER_LEN: usize = 32;

fn fixture() -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(ARM64);
    std::fs::read(path).expect("read the Mach-O fixture")
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn set_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// The offset of the LC_SYMTAB command of a little-endian 64-bit Mach-O file.
fn symtab_command(bytes: &[u8]) -> usize {
    let mut at = HEADER_LEN;
    for _ in 0..u32_at(bytes, 16) {
        if u32_at(bytes, at) == LC_SYMTAB {
            return at;
        }
        at += u32_at(bytes, at + 4) as usize;
    }
    panic!("the fixture has an LC_SYMTAB command");
}

#[test]
fn a_symbol_string_table_past_the_end_still_loads() {
    let mut bytes = fixture();
    let command = symtab_command(&bytes);
    // stroff, the string table's offset, is 16 bytes into the command.
    let past_end = bytes.len() as u32 + 0x1000;
    set_u32(&mut bytes, command + 16, past_end);
    if let Err(error) = load_bytes(None, bytes) {
        panic!("the file should load without its symbol names: {error:?}");
    }
}

#[test]
fn a_symbol_string_table_size_past_the_end_still_loads() {
    let mut bytes = fixture();
    let command = symtab_command(&bytes);
    // strsize, the string table's size, is 20 bytes into the command.
    let past_end = bytes.len() as u32 + 0x1000;
    set_u32(&mut bytes, command + 20, past_end);
    if let Err(error) = load_bytes(None, bytes) {
        panic!("the file should load without its symbol names: {error:?}");
    }
}

#[test]
fn a_fat_file_whose_slice_has_such_a_string_table_still_loads() {
    let mut thin = fixture();
    let command = symtab_command(&thin);
    let past_end = thin.len() as u32 + 0x1000;
    set_u32(&mut thin, command + 16, past_end);

    // A universal file with one slice, whose header is big-endian.
    let slice_at = 0x1000_usize;
    let mut fat = Vec::new();
    fat.extend_from_slice(&0xcafe_babe_u32.to_be_bytes());
    fat.extend_from_slice(&1u32.to_be_bytes());
    fat.extend_from_slice(&u32_at(&thin, 4).to_be_bytes());
    fat.extend_from_slice(&u32_at(&thin, 8).to_be_bytes());
    fat.extend_from_slice(&(slice_at as u32).to_be_bytes());
    fat.extend_from_slice(&(thin.len() as u32).to_be_bytes());
    fat.extend_from_slice(&12u32.to_be_bytes());
    fat.resize(slice_at, 0);
    fat.extend_from_slice(&thin);

    if let Err(error) = load_bytes(None, fat) {
        panic!("the universal file should load without its symbol names: {error:?}");
    }
}
