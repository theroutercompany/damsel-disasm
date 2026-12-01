//! What the loader copies out of the symbol tables stays within a small
//! multiple of the file size, however many symbols share one long name.

mod support;

const SYMBOLS: usize = 12_000;
const NAME_LEN: usize = 96 * 1024;

fn put16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}
fn put32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}
fn put64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// `count` function symbols at 0x1000 that all name the string at
/// offset 1 of the string table.
fn symbol_table(count: usize) -> Vec<u8> {
    let mut table = vec![0u8; 24]; // null symbol
    for _ in 0..count {
        put32(&mut table, 1); // st_name
        table.push(0x12); // STB_GLOBAL, STT_FUNC
        table.push(0);
        put16(&mut table, 1); // st_shndx: the code
        put64(&mut table, 0x1000);
        put64(&mut table, 4);
    }
    table
}

fn string_table() -> Vec<u8> {
    let mut strings = vec![0u8];
    strings.extend(std::iter::repeat_n(b'a', NAME_LEN));
    strings.push(0);
    strings
}

#[allow(clippy::too_many_arguments)]
fn section_header(
    out: &mut Vec<u8>,
    name: u32,
    kind: u32,
    flags: u64,
    address: u64,
    offset: u64,
    size: u64,
    link: u32,
    entry_size: u64,
) {
    put32(out, name);
    put32(out, kind);
    put64(out, flags);
    put64(out, address);
    put64(out, offset);
    put64(out, size);
    put32(out, link);
    put32(out, 0);
    put64(out, 4);
    put64(out, entry_size);
}

fn elf_header(out: &mut Vec<u8>, phoff: u64, phnum: u16, shoff: u64, shnum: u16, shstrndx: u16) {
    out.extend_from_slice(b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
    put16(out, 3); // ET_DYN
    put16(out, 183); // EM_AARCH64
    put32(out, 1);
    put64(out, 0x1000); // e_entry
    put64(out, phoff);
    put64(out, shoff);
    put32(out, 0);
    put16(out, 64);
    put16(out, 56);
    put16(out, phnum);
    put16(out, 64);
    put16(out, shnum);
    put16(out, shstrndx);
}

/// With section headers: `.text`, `.symtab`, `.strtab`, `.shstrtab`.
fn with_sections() -> Vec<u8> {
    let text = 0xd65f03c0u32.to_le_bytes(); // ret
    let symtab = symbol_table(SYMBOLS);
    let strtab = string_table();
    let shstrtab = b"\0.text\0.symtab\0.strtab\0.shstrtab\0";
    let text_off = 64u64;
    let symtab_off = 72u64;
    let strtab_off = symtab_off + symtab.len() as u64;
    let shstrtab_off = strtab_off + strtab.len() as u64;
    let shoff = (shstrtab_off + shstrtab.len() as u64).next_multiple_of(8);

    let mut out = Vec::new();
    elf_header(&mut out, 0, 0, shoff, 5, 4);
    out.extend_from_slice(&text);
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&symtab);
    out.extend_from_slice(&strtab);
    out.extend_from_slice(shstrtab);
    out.resize(shoff as usize, 0);
    out.extend_from_slice(&[0; 64]);
    // SHT_PROGBITS, SHF_ALLOC | SHF_EXECINSTR
    section_header(&mut out, 1, 1, 6, 0x1000, text_off, 4, 0, 0);
    // SHT_SYMTAB, linked to .strtab
    section_header(&mut out, 7, 2, 0, 0, symtab_off, symtab.len() as u64, 3, 24);
    section_header(&mut out, 15, 3, 0, 0, strtab_off, strtab.len() as u64, 0, 0);
    section_header(
        &mut out,
        23,
        3,
        0,
        0,
        shstrtab_off,
        shstrtab.len() as u64,
        0,
        0,
    );
    out
}

/// Without section headers: one load segment over the whole file and a
/// dynamic table that names the symbol and string tables.
fn without_sections() -> Vec<u8> {
    let symtab = symbol_table(SYMBOLS);
    let strtab = string_table();
    let dynamic_off = 64 + 2 * 56u64;
    let dynamic_len = 5 * 16u64;
    let symtab_off = dynamic_off + dynamic_len;
    let strtab_off = symtab_off + symtab.len() as u64;
    let file_len = strtab_off + strtab.len() as u64;

    let mut out = Vec::new();
    elf_header(&mut out, 64, 2, 0, 0, 0);
    // PT_LOAD, R|X, the whole file at address 0.
    put32(&mut out, 1);
    put32(&mut out, 5);
    put64(&mut out, 0);
    put64(&mut out, 0);
    put64(&mut out, 0);
    put64(&mut out, file_len);
    put64(&mut out, file_len);
    put64(&mut out, 0x1000);
    // PT_DYNAMIC
    put32(&mut out, 2);
    put32(&mut out, 4);
    put64(&mut out, dynamic_off);
    put64(&mut out, dynamic_off);
    put64(&mut out, dynamic_off);
    put64(&mut out, dynamic_len);
    put64(&mut out, dynamic_len);
    put64(&mut out, 8);
    for (tag, value) in [
        (6u64, symtab_off),        // DT_SYMTAB
        (5, strtab_off),           // DT_STRTAB
        (10, strtab.len() as u64), // DT_STRSZ
        (11, 24),                  // DT_SYMENT
        (0, 0),
    ] {
        put64(&mut out, tag);
        put64(&mut out, value);
    }
    out.extend_from_slice(&symtab);
    out.extend_from_slice(&strtab);
    out
}

/// Bytes of names and versions the image holds.
fn names_held(image: &damsel_elf::ElfImage) -> usize {
    image
        .symbols
        .iter()
        .map(|symbol| symbol.name.len() + symbol.version.as_ref().map_or(0, String::len))
        .sum()
}

fn assert_bounded(bytes: Vec<u8>) {
    let file_len = bytes.len();
    assert!(file_len < 512 * 1024, "{file_len}");
    let image = damsel_elf::load_bytes(Some("crafted".to_string()), bytes).unwrap();
    let held = names_held(&image);
    assert!(
        held <= 2 * file_len,
        "{held} bytes of names from a file of {file_len}"
    );
    // The symbols that fit are kept, the rest are counted.
    assert!(!image.symbols.is_empty());
    assert!(
        image
            .symbols
            .iter()
            .all(|symbol| symbol.name.len() == NAME_LEN)
    );
    let problem = image
        .problems
        .iter()
        .find(|problem| problem.starts_with("symbol_names_over_budget|"))
        .unwrap_or_else(|| panic!("{:?}", image.problems));
    let skipped = SYMBOLS - image.symbols.len();
    assert!(
        problem.ends_with(&format!("|names_skipped={skipped}")),
        "{problem}"
    );
}

#[test]
fn shared_long_name_in_symtab_stays_within_the_file_budget() {
    assert_bounded(with_sections());
}

#[test]
fn shared_long_name_without_sections_stays_within_the_file_budget() {
    assert_bounded(without_sections());
}

#[test]
fn ordinary_file_keeps_every_symbol_and_records_no_problem() {
    let image = damsel_elf::load_bytes(None, support::synth::aarch64_shared_object()).unwrap();
    assert!(image.problems.is_empty(), "{:?}", image.problems);
    assert!(
        image
            .symbols
            .iter()
            .any(|s| s.name == "exported_func" && s.dynamic)
    );
    assert!(
        image
            .symbols
            .iter()
            .any(|s| s.name == "exported_func" && !s.dynamic)
    );
}
