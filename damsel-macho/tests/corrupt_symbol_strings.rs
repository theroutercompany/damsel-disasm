//! A Mach-O slice whose symbol string table runs past the end of the file.
//!
//! Object 0.39 read those names lazily. A file whose load commands need no name from
//! the table still loaded, with its names lost. Object 0.41 reads the table while it
//! parses the file, so the loader hides the bad table from it, as the ELF loader does
//! for ELF string tables. A file whose imports name symbols through the table was
//! refused under object 0.39, and it is still refused.

use damsel_macho::{MachoError, load_bytes};
use std::path::PathBuf;

const ARM64: &str = "fixtures/bin/arm64-symbolized";
const LC_SYMTAB: u32 = 0x2;
const LC_DYSYMTAB: u32 = 0xb;
/// A load command that no reader knows. Object skips it.
const UNKNOWN_COMMAND: u32 = 0x7fff;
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

/// The offset of a load command of a little-endian 64-bit Mach-O file.
fn command_at(bytes: &[u8], wanted: u32) -> usize {
    let mut at = HEADER_LEN;
    for _ in 0..u32_at(bytes, 16) {
        if u32_at(bytes, at) == wanted {
            return at;
        }
        at += u32_at(bytes, at + 4) as usize;
    }
    panic!("the fixture has command {wanted:#x}");
}

/// The fixture without its LC_DYSYMTAB, so that no import names a symbol through
/// the string table. The review inputs for object 0.39 are made the same way.
fn without_dysymtab() -> Vec<u8> {
    let mut bytes = fixture();
    let command = command_at(&bytes, LC_DYSYMTAB);
    set_u32(&mut bytes, command, UNKNOWN_COMMAND);
    bytes
}

/// Moves the string table of the file past its end, as `field` (16 for stroff, 20 for
/// strsize) of its LC_SYMTAB command.
fn with_string_table_past_the_end(mut bytes: Vec<u8>, field: usize) -> Vec<u8> {
    let command = command_at(&bytes, LC_SYMTAB);
    let past_end = bytes.len() as u32 + 0x1000;
    set_u32(&mut bytes, command + field, past_end);
    bytes
}

#[test]
fn a_symbol_string_table_past_the_end_still_loads() {
    let bytes = with_string_table_past_the_end(without_dysymtab(), 16);
    if let Err(error) = load_bytes(None, bytes) {
        panic!("the file should load without its symbol names: {error:?}");
    }
}

#[test]
fn a_symbol_string_size_past_the_end_still_loads() {
    let bytes = with_string_table_past_the_end(without_dysymtab(), 20);
    if let Err(error) = load_bytes(None, bytes) {
        panic!("the file should load without its symbol names: {error:?}");
    }
}

#[test]
fn a_fat_file_whose_slice_has_such_a_string_table_still_loads() {
    let thin = with_string_table_past_the_end(without_dysymtab(), 16);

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

#[test]
fn imports_that_name_symbols_through_the_table_are_refused_as_before() {
    // With its LC_DYSYMTAB, the fixture imports symbols by name. Object 0.39 refused
    // this file, and so does the loader.
    let bytes = with_string_table_past_the_end(fixture(), 16);

    assert!(matches!(
        load_bytes(None, bytes),
        Err(MachoError::MalformedDyldPayload(_))
    ));
}
