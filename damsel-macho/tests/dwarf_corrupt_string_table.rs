//! DWARF import from a Mach-O file whose symbol string table runs past the end.
//!
//! Object 0.39 read those names lazily, and the DWARF sections do not need them, so
//! the structs of such a file still import. Object 0.41 reads the table while it
//! parses the file, so the import has to parse a copy in which the table is hidden.

use damsel_macho::import_structs;
use std::path::PathBuf;

const LC_SYMTAB: u32 = 0x2;
const HEADER_LEN: usize = 32;

fn dsym_path(bundle: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(bundle)
        .with_extension("dSYM")
        .join("Contents/Resources/DWARF")
        .join(bundle)
}

/// The offset of the LC_SYMTAB command of a little-endian 64-bit Mach-O file.
fn symtab_command(bytes: &[u8]) -> usize {
    let ncmds = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
    let mut at = HEADER_LEN;
    for _ in 0..ncmds {
        let command = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        if command == LC_SYMTAB {
            return at;
        }
        at += u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
    }
    panic!("the file has an LC_SYMTAB command");
}

#[test]
fn a_dwarf_file_whose_symbol_string_table_runs_past_the_end_imports_as_before() {
    let clean = dsym_path("arm64-symbolized-dwarf");
    let expected = import_structs(&clean).expect("the clean DWARF file imports");

    let mut bytes = std::fs::read(&clean).expect("read the DWARF file");
    let symtab = symtab_command(&bytes);
    let past_end = bytes.len() as u32 + 0x1000;
    bytes[symtab + 16..symtab + 20].copy_from_slice(&past_end.to_le_bytes());
    let copy = std::env::temp_dir().join(format!("damsel-dwarf-stroff-{}", std::process::id()));
    std::fs::write(&copy, &bytes).expect("write the corrupt copy");

    let imported = import_structs(&copy);
    let _ = std::fs::remove_file(&copy);

    assert_eq!(imported.expect("the corrupt copy imports"), expected);
}
