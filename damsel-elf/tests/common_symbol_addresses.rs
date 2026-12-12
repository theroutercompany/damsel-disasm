//! A symbol that a linked file marks SHN_COMMON keeps its value as its address.
//! Object 0.41 reads the value of a common symbol as an alignment and gives 0.
//! Object 0.39 gave the value, and a linked file has no alignment, so damsel reads
//! the value.

use damsel_elf::load_bytes;
use object::{Object, ObjectSection, ObjectSymbol};
use std::path::PathBuf;

const SAMPLE: &str = "fixtures/bin/elf-x86_64-sample";
const SHN_COMMON: u16 = 0xfff2;
const SYMBOL_LEN: usize = 24;

#[test]
fn a_common_symbol_of_a_linked_file_keeps_its_value_as_its_address() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(SAMPLE);
    let mut bytes = std::fs::read(path).expect("read the ELF sample fixture");

    // A defined function, with its name, its value and its place in .symtab.
    let (name, value, entry) = {
        let file = object::read::elf::ElfFile64::<object::Endianness>::parse(bytes.as_slice())
            .expect("the sample parses");
        let symtab = file
            .section_by_name(".symtab")
            .expect("the sample has .symtab");
        let (offset, _) = symtab.file_range().expect("the symbol table has data");
        let found = file
            .symbols()
            .find(|symbol| {
                symbol.elf_symbol().st_type() == object::elf::STT_FUNC
                    && !symbol.is_undefined()
                    && symbol.address() != 0
            })
            .expect("the sample has a defined function");
        let entry = offset as usize + found.index().0 * SYMBOL_LEN;
        (
            found.name().expect("the symbol has a name").to_string(),
            found.address(),
            entry,
        )
    };

    // st_shndx is the two bytes after st_info and st_other.
    bytes[entry + 6..entry + 8].copy_from_slice(&SHN_COMMON.to_le_bytes());
    let image = load_bytes(None, bytes).expect("the sample loads");

    let loaded = image.symbols.iter().find(|symbol| symbol.name == name);
    assert_eq!(loaded.map(|symbol| symbol.address), Some(value));
}
