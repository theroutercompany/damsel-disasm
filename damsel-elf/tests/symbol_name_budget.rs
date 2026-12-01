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
    long_string(b'a', NAME_LEN)
}

/// A string table whose one string, at offset 1, is `len` times `byte`.
fn long_string(byte: u8, len: usize) -> Vec<u8> {
    let mut strings = vec![0u8];
    strings.extend(std::iter::repeat_n(byte, len));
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
    with_symbol_section(2, string_table()) // SHT_SYMTAB
}

/// As `with_sections`, with the symbol table as a section of `kind` and
/// `strtab` as its strings.
fn with_symbol_section(kind: u32, strtab: Vec<u8>) -> Vec<u8> {
    let text = 0xd65f03c0u32.to_le_bytes(); // ret
    let symtab = symbol_table(SYMBOLS);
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
    // The symbol table, linked to .strtab
    section_header(
        &mut out,
        7,
        kind,
        0,
        0,
        symtab_off,
        symtab.len() as u64,
        3,
        24,
    );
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
    segment_only(symbol_table(SYMBOLS), string_table(), &[], &[])
}

/// A file without section headers. `tail` follows the string table;
/// each of `more_dynamic` is a tag with a value that is taken as an
/// offset into `tail` when `in_tail` is set, else as it is.
fn segment_only(
    symtab: Vec<u8>,
    strtab: Vec<u8>,
    more_dynamic: &[(u64, u64, bool)],
    tail: &[u8],
) -> Vec<u8> {
    let dynamic_off = 64 + 2 * 56u64;
    let dynamic_len = (5 + more_dynamic.len() as u64) * 16;
    let symtab_off = dynamic_off + dynamic_len;
    let strtab_off = symtab_off + symtab.len() as u64;
    let tail_off = strtab_off + strtab.len() as u64;
    let file_len = tail_off + tail.len() as u64;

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
    let mut dynamic = vec![
        (6u64, symtab_off),        // DT_SYMTAB
        (5, strtab_off),           // DT_STRTAB
        (10, strtab.len() as u64), // DT_STRSZ
        (11, 24),                  // DT_SYMENT
    ];
    for (tag, value, in_tail) in more_dynamic {
        dynamic.push((*tag, if *in_tail { tail_off + value } else { *value }));
    }
    dynamic.push((0, 0));
    for (tag, value) in dynamic {
        put64(&mut out, tag);
        put64(&mut out, value);
    }
    out.extend_from_slice(&symtab);
    out.extend_from_slice(&strtab);
    out.extend_from_slice(tail);
    out
}

fn load(bytes: Vec<u8>) -> (damsel_elf::ElfImage, usize) {
    let file_len = bytes.len();
    assert!(file_len < 512 * 1024, "{file_len}");
    let image = damsel_elf::load_bytes(Some("crafted".to_string()), bytes).unwrap();
    (image, file_len)
}

/// The count in the problem of this kind; panics when there is none.
fn skipped(image: &damsel_elf::ElfImage, kind: &str) -> usize {
    let prefix = format!("{kind}_over_budget|");
    let problem = image
        .problems
        .iter()
        .find(|problem| problem.starts_with(&prefix))
        .unwrap_or_else(|| panic!("no {kind} problem in {:?}", image.problems));
    problem
        .rsplit_once("|names_skipped=")
        .and_then(|(_, count)| count.parse().ok())
        .unwrap_or_else(|| panic!("{problem}"))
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
    let (image, file_len) = load(bytes);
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
    assert_eq!(
        skipped(&image, "symbol_names"),
        SYMBOLS - image.symbols.len()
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

#[test]
fn shared_long_name_in_dynsym_counts_both_copies() {
    // SHT_DYNSYM: each name is also kept in the by-index table.
    let (image, file_len) = load(with_symbol_section(11, string_table()));
    let held = names_held(&image);
    assert!(held <= file_len, "{held} from a file of {file_len}");
    assert!(image.symbols.iter().all(|symbol| symbol.dynamic));
    assert_eq!(
        skipped(&image, "symbol_names"),
        SYMBOLS - image.symbols.len()
    );
}

#[test]
fn name_that_is_not_utf8_is_charged_at_the_size_it_is_kept_at() {
    // Each 0xff byte becomes a three-byte replacement character.
    let (image, file_len) = load(with_symbol_section(2, long_string(0xff, NAME_LEN)));
    let held = names_held(&image);
    assert!(held <= 2 * file_len, "{held} from a file of {file_len}");
    assert!(!image.symbols.is_empty());
    assert!(skipped(&image, "symbol_names") > 0);
}

#[test]
fn relocations_that_share_one_long_name_stay_within_the_budget() {
    const RELOCATIONS: usize = 8_000;
    let mut rela = Vec::new();
    for index in 0..RELOCATIONS as u64 {
        put64(&mut rela, 0x2000 + index * 8);
        put64(&mut rela, (1 << 32) | 1026); // symbol 1, R_AARCH64_JUMP_SLOT
        put64(&mut rela, 0);
    }
    let bytes = segment_only(
        symbol_table(1),
        long_string(b'a', 150 * 1024),
        &[(7, 0, true), (8, rela.len() as u64, false)], // DT_RELA, DT_RELASZ
        &rela,
    );
    let (image, file_len) = load(bytes);
    let held: usize = image
        .relocations
        .iter()
        .filter_map(|relocation| relocation.symbol.as_ref())
        .map(|symbol| symbol.name.len())
        .sum();
    assert!(held <= 2 * file_len, "{held} from a file of {file_len}");
    // A relocation is kept with its name or left out, never unnamed.
    assert!(!image.relocations.is_empty());
    assert!(image.relocations.iter().all(|r| r.symbol.is_some()));
    assert_eq!(
        skipped(&image, "relocation_names"),
        RELOCATIONS - image.relocations.len()
    );
}

#[test]
fn needed_entries_that_share_one_long_string_stay_within_the_budget() {
    const NEEDED: usize = 8_000;
    let more: Vec<(u64, u64, bool)> = (0..NEEDED).map(|_| (1, 1, false)).collect(); // DT_NEEDED
    let bytes = segment_only(symbol_table(1), long_string(b'a', 150 * 1024), &more, &[]);
    let (image, file_len) = load(bytes);
    let held: usize = image
        .dynamic
        .iter()
        .map(|entry| match entry {
            damsel_elf::ElfDynamicEntry::Needed(text)
            | damsel_elf::ElfDynamicEntry::Soname(text)
            | damsel_elf::ElfDynamicEntry::Rpath(text)
            | damsel_elf::ElfDynamicEntry::Runpath(text)
            | damsel_elf::ElfDynamicEntry::Flags(text) => text.len(),
        })
        .sum();
    assert!(held <= 2 * file_len, "{held} from a file of {file_len}");
    assert!(!image.dynamic.is_empty());
    assert_eq!(
        skipped(&image, "dynamic_strings"),
        NEEDED - image.dynamic.len()
    );
}

#[test]
fn version_names_that_share_one_long_string_are_counted() {
    // 64 needed-version records of 256 names each, every name the same
    // 64 KiB string. They are not visible in the image, so the test
    // reads the count of the ones left out.
    const RECORDS: usize = 64;
    const NAMES: usize = 256;
    let mut verneed = Vec::new();
    for record in 0..RECORDS {
        let last = record + 1 == RECORDS;
        put16(&mut verneed, 1);
        put16(&mut verneed, NAMES as u16);
        put32(&mut verneed, 0);
        put32(&mut verneed, 16); // vn_aux
        put32(&mut verneed, if last { 0 } else { 16 + NAMES as u32 * 16 });
        for name in 0..NAMES {
            put32(&mut verneed, 0);
            put16(&mut verneed, 0);
            put16(&mut verneed, (2 + record * NAMES + name) as u16); // vna_other
            put32(&mut verneed, 1); // vna_name
            put32(&mut verneed, if name + 1 == NAMES { 0 } else { 16 });
        }
    }
    let bytes = segment_only(
        symbol_table(1),
        long_string(b'a', 64 * 1024),
        &[(0x6fff_fffe, 0, true)], // DT_VERNEED
        &verneed,
    );
    let (image, file_len) = load(bytes);
    let budget = 2 * file_len;
    let kept = budget / (64 * 1024);
    let left_out = skipped(&image, "symbol_names");
    assert!(
        left_out >= RECORDS * NAMES - kept - 1,
        "{left_out} left out, room for {kept}"
    );
}

#[test]
fn sections_that_share_one_long_name_stay_within_the_budget() {
    const SECTIONS: usize = 4_000;
    let names = long_string(b'a', 120 * 1024);
    let names_off = 64u64;
    let shoff = (names_off + names.len() as u64).next_multiple_of(8);
    let mut out = Vec::new();
    elf_header(&mut out, 0, 0, shoff, SECTIONS as u16 + 2, 1);
    out.extend_from_slice(&names);
    out.resize(shoff as usize, 0);
    out.extend_from_slice(&[0; 64]);
    section_header(&mut out, 0, 3, 0, 0, names_off, names.len() as u64, 0, 0);
    for index in 0..SECTIONS as u64 {
        // SHT_NOBITS, SHF_ALLOC | SHF_WRITE
        section_header(&mut out, 1, 8, 3, 0x10000 + index * 16, 0, 16, 0, 0);
    }
    let (image, file_len) = load(out);
    let held: usize = image
        .sections
        .iter()
        .map(|section| section.name.len())
        .sum();
    assert!(held <= 2 * file_len, "{held} from a file of {file_len}");
    assert!(!image.sections.is_empty());
    assert_eq!(
        skipped(&image, "section_names"),
        SECTIONS - image.sections.len()
    );
}

/// A string table with no terminator: every name read runs to the end
/// of the table and fails. The reads are counted, so the loader stops
/// after a bounded number of them and says so.
#[test]
fn names_without_a_terminator_stop_being_read() {
    let mut strings = vec![0u8];
    strings.extend(std::iter::repeat_n(b'a', NAME_LEN));
    let (image, _) = load(with_symbol_section(2, strings));
    assert!(image.symbols.is_empty());
    let skipped = skipped(&image, "symbol_names");
    assert!(skipped > SYMBOLS / 2 && skipped < SYMBOLS, "{skipped}");
}

/// A relocation against a symbol whose name was left out is left out
/// too and counted: kept without the name it would read as a
/// relocation that has no symbol.
#[test]
fn relocation_against_a_symbol_left_out_is_not_kept_unnamed() {
    const RELOCATIONS: usize = 4;
    let mut rela = Vec::new();
    for index in 0..RELOCATIONS as u64 {
        put64(&mut rela, 0x2000 + index * 8);
        put64(&mut rela, ((SYMBOLS as u64) << 32) | 1026); // the last symbol
        put64(&mut rela, 0);
    }
    let bytes = segment_only(
        symbol_table(SYMBOLS),
        string_table(),
        &[(7, 0, true), (8, rela.len() as u64, false)], // DT_RELA, DT_RELASZ
        &rela,
    );
    let (image, _) = load(bytes);
    assert!(skipped(&image, "symbol_names") > 0);
    assert!(
        image.relocations.iter().all(|r| r.symbol.is_some()),
        "{:?}",
        image.relocations
    );
    assert_eq!(skipped(&image, "relocation_names"), RELOCATIONS);
}
