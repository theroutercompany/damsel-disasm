//! A malformed optional dyld table does not fail the load. The image loads
//! with what could be read, and a load diagnostic names the table that was
//! skipped. Every case loads real fixture bytes, changed by the test itself
//! at positions it reads from the load commands.

use std::path::{Path, PathBuf};

use damsel_core::LoadTable;
use damsel_macho::{MachoError, load_bytes};

const LC_DYLD_INFO: u32 = 0x22;
const LC_DYLD_INFO_ONLY: u32 = 0x8000_0022;
const LC_DYLD_EXPORTS_TRIE: u32 = 0x8000_0033;
const LC_DYLD_CHAINED_FIXUPS: u32 = 0x8000_0034;

fn fixture(name: &str) -> Vec<u8> {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(name);
    std::fs::read(path).expect("read fixture")
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn put(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

/// The file offset of the first load command `wanted` of a thin 64-bit
/// little-endian Mach-O, found by walking the load commands.
fn command(bytes: &[u8], wanted: &[u32]) -> usize {
    assert_eq!(
        &bytes[..4],
        &[0xcf, 0xfa, 0xed, 0xfe],
        "thin 64-bit fixture"
    );
    let mut offset = 32usize;
    for _ in 0..word(bytes, 16) {
        if wanted.contains(&word(bytes, offset)) {
            return offset;
        }
        offset += word(bytes, offset + 4) as usize;
    }
    panic!("fixture has none of the load commands {wanted:x?}");
}

/// Field `index` of the dyld info command: 0 rebase offset, 1 rebase size,
/// 2 bind offset, 3 bind size, 6 lazy bind offset, 7 lazy bind size, 8
/// export offset, 9 export size.
fn dyld_info_field(bytes: &[u8], index: usize) -> usize {
    command(bytes, &[LC_DYLD_INFO, LC_DYLD_INFO_ONLY]) + 8 + 4 * index
}

fn tables(bytes: Vec<u8>) -> (damsel_core::BinaryImage, Vec<LoadTable>) {
    let image = load_bytes(Some("case".to_string()), bytes).expect("the image loads");
    let tables = image
        .diagnostics()
        .iter()
        .map(|diagnostic| diagnostic.table)
        .collect();
    (image, tables)
}

/// The image still shows what was readable: the function starts, the
/// symbols and the sections are those of the good file.
fn assert_still_usable(good: &damsel_core::BinaryImage, image: &damsel_core::BinaryImage) {
    assert!(!good.dyld().function_starts.is_empty());
    assert_eq!(image.dyld().function_starts, good.dyld().function_starts);
    assert_eq!(image.symbols().len(), good.symbols().len());
    assert_eq!(image.sections().len(), good.sections().len());
}

fn good(name: &str) -> damsel_core::BinaryImage {
    let image = load_bytes(Some(name.to_string()), fixture(name)).expect("good fixture loads");
    assert!(
        image.diagnostics().is_empty(),
        "{name}: {:?}",
        image.diagnostics()
    );
    image
}

#[test]
fn well_formed_fixtures_have_no_diagnostics() {
    for name in [
        "import-lazy",
        "lazy-got-sample",
        "indirect-dispatch",
        "arm64-symbolized",
        "arm64-stripped",
        "import-rich",
        "export-kinds",
        "arm64e-sample",
    ] {
        good(name);
    }
}

#[test]
fn a_bind_stream_outside_the_file_is_skipped_and_named() {
    let reference = good("import-lazy");
    let mut bytes = fixture("import-lazy");
    let size = dyld_info_field(&bytes, 3);
    assert!(word(&bytes, size) > 0, "the fixture has a bind stream");
    let len = bytes.len() as u32;
    put(&mut bytes, size, len);
    let (image, tables) = tables(bytes);
    assert_eq!(tables, vec![LoadTable::Bind]);
    assert!(image.diagnostics()[0].message.contains("outside the file"));
    assert_still_usable(&reference, &image);
}

#[test]
fn a_bind_stream_naming_a_missing_library_is_skipped_and_named() {
    let reference = good("import-lazy");
    let mut bytes = fixture("import-lazy");
    let offset = word(&bytes, dyld_info_field(&bytes, 2)) as usize;
    let size = word(&bytes, dyld_info_field(&bytes, 3)) as usize;
    assert!(size >= 8);
    // SET_DYLIB_ORDINAL_IMM 15, SET_SYMBOL "x", DO_BIND: a library the
    // file does not have.
    let stream = [0x1f, 0x40, b'x', 0x00, 0x90];
    bytes[offset..offset + stream.len()].copy_from_slice(&stream);
    let (image, tables) = tables(bytes);
    assert_eq!(tables, vec![LoadTable::Bind]);
    assert_still_usable(&reference, &image);
}

#[test]
fn a_lazy_bind_stream_outside_the_file_is_skipped_and_named() {
    let reference = good("import-lazy");
    let mut bytes = fixture("import-lazy");
    let size = dyld_info_field(&bytes, 7);
    assert!(word(&bytes, size) > 0, "the fixture has a lazy bind stream");
    let len = bytes.len() as u32;
    put(&mut bytes, size, len);
    let (image, tables) = tables(bytes);
    assert!(tables.contains(&LoadTable::LazyBind), "{tables:?}");
    assert_still_usable(&reference, &image);
}

#[test]
fn an_export_trie_outside_the_file_is_skipped_and_named() {
    let reference = good("import-lazy");
    let mut bytes = fixture("import-lazy");
    let size = dyld_info_field(&bytes, 9);
    assert!(word(&bytes, size) > 0, "the fixture has an export trie");
    let len = bytes.len() as u32;
    put(&mut bytes, size, len);
    let (image, tables) = tables(bytes);
    assert_eq!(tables, vec![LoadTable::ExportTrie]);
    assert!(image.dyld().exported_symbols.is_empty());
    assert_still_usable(&reference, &image);
}

#[test]
fn an_export_trie_with_a_bad_node_is_skipped_and_named() {
    let reference = good("arm64-symbolized");
    let mut bytes = fixture("arm64-symbolized");
    let at = command(&bytes, &[LC_DYLD_EXPORTS_TRIE]);
    let (offset, size) = (
        word(&bytes, at + 8) as usize,
        word(&bytes, at + 12) as usize,
    );
    assert!(size > 8);
    // A ULEB128 that never ends: the root's terminal size.
    bytes[offset..offset + size].fill(0xff);
    let (image, tables) = tables(bytes);
    assert_eq!(tables, vec![LoadTable::ExportTrie]);
    assert_still_usable(&reference, &image);
}

#[test]
fn chained_fixups_with_a_bad_header_are_skipped_and_named() {
    let reference = good("arm64-symbolized");
    let mut bytes = fixture("arm64-symbolized");
    let at = command(&bytes, &[LC_DYLD_CHAINED_FIXUPS]);
    let (offset, size) = (word(&bytes, at + 8) as usize, word(&bytes, at + 12));
    // The starts offset lies past the end of the payload.
    put(&mut bytes, offset + 4, size + 0x100);
    let (image, tables) = tables(bytes);
    assert_eq!(tables, vec![LoadTable::ChainedFixups]);
    assert_still_usable(&reference, &image);
}

#[test]
fn a_bad_indirect_symbol_table_is_skipped_and_named() {
    let (image, tables) = tables(fixture("malformed-dysymtab-indirect"));
    assert_eq!(tables, vec![LoadTable::IndirectSymbols]);
    assert!(!image.dyld().function_starts.is_empty());
    assert!(image.dyld().stubs.is_empty());
}

#[test]
fn a_bad_stub_helper_section_is_skipped_and_named() {
    for name in ["malformed-stub-helper-size", "malformed-stub-reserved2"] {
        let (image, tables) = tables(fixture(name));
        assert!(!tables.is_empty(), "{name}");
        assert!(
            tables
                .iter()
                .all(|t| matches!(t, LoadTable::StubHelpers | LoadTable::IndirectSymbols)),
            "{name}: {tables:?}"
        );
        assert!(!image.dyld().function_starts.is_empty(), "{name}");
    }
}

#[test]
fn a_bad_header_or_load_command_is_still_a_load_error() {
    // A load command whose size is smaller than its own header.
    let mut bytes = fixture("import-lazy");
    put(&mut bytes, 32 + 4, 3);
    assert!(load_bytes(Some("case".to_string()), bytes).is_err());
    // A truncated file is a load error.
    let truncated = fixture("malformed-truncated");
    assert!(matches!(
        load_bytes(Some("case".to_string()), truncated),
        Err(MachoError::MalformedFatBinary(_))
    ));
}

const LC_DYSYMTAB: u32 = 0x0b;

/// Field `index` of the dysymtab command (u32 fields after the command
/// header): 0 ilocalsym, 1 nlocalsym, 2 iextdefsym, 3 nextdefsym, 4
/// iundefsym, 5 nundefsym, 12 indirectsymoff, 13 nindirectsyms.
fn dysymtab_field(bytes: &[u8], index: usize) -> usize {
    command(bytes, &[LC_DYSYMTAB]) + 8 + 4 * index
}

/// Load on a thread and give up waiting after a bound, so a regression
/// that spins fails the test and does not hang the run.
fn load_bounded(bytes: Vec<u8>) -> Result<damsel_core::BinaryImage, MachoError> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(load_bytes(Some("case".to_string()), bytes));
    });
    receiver
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("the load returns; its cost is bound by the file, not by a header field")
}

#[test]
fn a_dysymtab_range_outside_the_symbol_table_does_not_spin_the_load() {
    // Each count is a 4-byte header field. A count far past the symbol
    // table must end the load in time; it must not make the loader walk 4
    // billion indices. The ranges the loader reads (undefined symbols,
    // indirect table) must also say so: a diagnostic, or a plain error.
    // The local and external ranges are not read by the loader, so they
    // only have to stay cheap.
    for (index, field, read_by_loader) in [
        (1, "nlocalsym", false),
        (3, "nextdefsym", false),
        (5, "nundefsym", true),
        (13, "nindirectsyms", true),
    ] {
        let mut bytes = fixture("import-lazy");
        let at = dysymtab_field(&bytes, index);
        put(&mut bytes, at, 0xFFFF_FFFF);
        if let Ok(image) = load_bounded(bytes) {
            assert!(
                !read_by_loader || !image.diagnostics().is_empty(),
                "{field}: an out-of-range table loads silently"
            );
        }
    }
}

const LC_SYMTAB: u32 = 0x02;

fn table_names(image: &damsel_core::BinaryImage) -> Vec<&'static str> {
    image
        .diagnostics()
        .iter()
        .map(|diagnostic| diagnostic.table.as_str())
        .collect()
}

/// The file offset of `n_desc` of the first undefined symbol, read from the
/// symbol table and dysymtab commands of the file.
fn first_undefined_n_desc(bytes: &[u8]) -> usize {
    let symoff = word(bytes, command(bytes, &[LC_SYMTAB]) + 8) as usize;
    let first = word(bytes, dysymtab_field(bytes, 4)) as usize;
    assert!(word(bytes, dysymtab_field(bytes, 5)) > 0);
    symoff + first * 16 + 6
}

#[test]
fn an_undefined_range_past_the_symbol_table_is_named_as_the_import_table() {
    let reference = good("import-lazy");
    let mut bytes = fixture("import-lazy");
    let at = dysymtab_field(&bytes, 5);
    put(&mut bytes, at, 0xFFFF_FFFF);
    let image = load_bounded(bytes).expect("the image loads");
    // The bind streams were read; the fault is in the dysymtab range, so
    // no bind table is blamed for it.
    assert_eq!(table_names(&image), vec!["imports"]);
    assert_still_usable(&reference, &image);
}

#[test]
fn a_bad_library_ordinal_is_named_as_the_import_table() {
    let reference = good("import-lazy");
    let mut bytes = fixture("import-lazy");
    let at = first_undefined_n_desc(&bytes);
    // Library ordinal 0x7f, far past the linked libraries.
    bytes[at..at + 2].copy_from_slice(&0x7f00u16.to_le_bytes());
    let image = load_bounded(bytes).expect("the image loads");
    assert_eq!(table_names(&image), vec!["imports"]);
    assert_still_usable(&reference, &image);
}

#[test]
fn a_bad_import_table_is_reported_next_to_a_bad_bind_stream() {
    let mut bytes = fixture("import-lazy");
    let at = first_undefined_n_desc(&bytes);
    bytes[at..at + 2].copy_from_slice(&0x7f00u16.to_le_bytes());
    let size = dyld_info_field(&bytes, 3);
    let len = bytes.len() as u32;
    put(&mut bytes, size, len);
    let image = load_bounded(bytes).expect("the image loads");
    let names = table_names(&image);
    assert!(names.contains(&"bind"), "{names:?}");
    assert!(names.contains(&"imports"), "{names:?}");
}

#[test]
fn diagnostics_keep_the_order_of_the_tables() {
    // The imports are read before the dyld tables, so a bad import table
    // is named before a bad export trie.
    let mut bytes = fixture("import-lazy");
    let at = first_undefined_n_desc(&bytes);
    bytes[at..at + 2].copy_from_slice(&0x7f00u16.to_le_bytes());
    let size = dyld_info_field(&bytes, 9);
    assert!(word(&bytes, size) > 0, "the fixture has an export trie");
    let len = bytes.len() as u32;
    put(&mut bytes, size, len);
    let image = load_bounded(bytes).expect("the image loads");
    assert_eq!(table_names(&image), vec!["imports", "export_trie"]);
}

/// The file offset of `n_strx` of symbol `index`, read from `LC_SYMTAB`.
fn symbol_name_field(bytes: &[u8], index: usize) -> usize {
    let symoff = word(bytes, command(bytes, &[LC_SYMTAB]) + 8) as usize;
    symoff + index * 16
}

/// Make the name of symbol `index` unreadable: a string offset far past the
/// string table.
fn break_symbol_name(bytes: &mut [u8], index: usize) {
    let at = symbol_name_field(bytes, index);
    put(bytes, at, 0x7fff_fff0);
}

/// `import-lazy` has two local symbols (index 0 and 1) that no indirect
/// symbol entry names, and nine undefined symbols from index 4 on that the
/// indirect table names.
fn assert_local_symbols_are_unrelated(bytes: &[u8]) {
    assert_eq!(word(bytes, dysymtab_field(bytes, 0)), 0, "ilocalsym");
    assert!(word(bytes, dysymtab_field(bytes, 1)) >= 2, "nlocalsym");
    assert_eq!(word(bytes, dysymtab_field(bytes, 4)), 4, "iundefsym");
}

#[test]
fn a_bad_indirect_table_degrades_whatever_an_unrelated_local_name_is() {
    // The indirect symbol table is optional: its fault is a diagnostic. An
    // unreadable name of a local symbol, which the table does not use, does
    // not turn that fault into a load error.
    let reference = good("import-lazy");
    // Fault 1: the table starts outside the file. Fault 2: an entry names a
    // symbol index past the symbol table.
    for fault in ["offset", "entry"] {
        let mut bytes = fixture("import-lazy");
        assert_local_symbols_are_unrelated(&bytes);
        let table = dysymtab_field(&bytes, 12);
        match fault {
            "offset" => put(&mut bytes, table, 0xFFFF_FFFE),
            _ => {
                let first = word(&bytes, table) as usize;
                put(&mut bytes, first, 100_000);
            }
        }
        break_symbol_name(&mut bytes, 0);
        let image = load_bounded(bytes)
            .unwrap_or_else(|error| panic!("{fault}: a bad indirect table must degrade: {error}"));
        assert_eq!(table_names(&image), vec!["indirect_symbols"], "{fault}");
        assert!(image.dyld().stubs.is_empty(), "{fault}");
        assert_eq!(
            image.dyld().function_starts,
            reference.dyld().function_starts,
            "{fault}"
        );
    }
}

#[test]
fn an_unreadable_local_name_alone_does_not_fail_the_load() {
    // The behaviour the case above must not change: nothing reads the name.
    let mut bytes = fixture("import-lazy");
    assert_local_symbols_are_unrelated(&bytes);
    break_symbol_name(&mut bytes, 0);
    let image = load_bounded(bytes).expect("the image loads");
    assert_eq!(table_names(&image), Vec::<&str>::new());
}

#[test]
fn an_unreadable_name_of_a_symbol_the_indirect_table_needs_is_a_load_error() {
    // Symbol 4 (`___snprintf_chk`) is named by a stub and a lazy pointer.
    let mut bytes = fixture("import-lazy");
    assert_local_symbols_are_unrelated(&bytes);
    break_symbol_name(&mut bytes, 4);
    assert!(load_bounded(bytes).is_err());
}

#[test]
fn an_indirect_entry_naming_a_defined_symbol_with_an_unreadable_name_is_a_load_error() {
    // Unlike the case above, the unreadable name is read by the indirect
    // table step, not by the import table. The first indirect entry points
    // at local symbol 0, which defines a name no import covers, and the name
    // cannot be read: the load must stay an error, not degrade to an
    // `indirect_symbols` diagnostic.
    let mut bytes = fixture("import-lazy");
    assert_local_symbols_are_unrelated(&bytes);
    let table = dysymtab_field(&bytes, 12);
    let first = word(&bytes, table) as usize;
    put(&mut bytes, first, 0);
    break_symbol_name(&mut bytes, 0);
    let error = load_bounded(bytes).expect_err("an unreadable name the table needs must fail");
    let message = error.to_string();
    assert!(
        message.contains("indirect symbol 0 name"),
        "the error comes from the indirect table step: {message}"
    );
}

#[test]
fn a_skipped_lazy_bind_stream_is_one_diagnostic() {
    // The stub helpers name the lazy bind records by sequence. With the
    // stream skipped there are none, so the helpers cannot be matched: that
    // is a consequence of the one fault, not a second fault, and it is not
    // reported as one.
    let reference = good("import-lazy");
    assert!(!reference.dyld().stub_helpers.is_empty());
    let mut bytes = fixture("import-lazy");
    let size = dyld_info_field(&bytes, 7);
    assert!(word(&bytes, size) > 0, "the fixture has a lazy bind stream");
    let len = bytes.len() as u32;
    put(&mut bytes, size, len);
    let (image, tables) = tables(bytes);
    assert_eq!(tables, vec![LoadTable::LazyBind]);
    assert!(image.diagnostics()[0].message.contains("outside the file"));
    assert_still_usable(&reference, &image);
}

#[test]
fn a_bad_stub_helper_section_is_still_named_next_to_a_skipped_lazy_bind_stream() {
    // A second, independent fault stays reported: the helper section is cut
    // short as well as the lazy bind stream being skipped.
    let mut bytes = fixture("malformed-stub-helper-size");
    let size = dyld_info_field(&bytes, 7);
    assert!(word(&bytes, size) > 0, "the fixture has a lazy bind stream");
    let len = bytes.len() as u32;
    put(&mut bytes, size, len);
    let (_, tables) = tables(bytes);
    assert!(tables.contains(&LoadTable::LazyBind), "{tables:?}");
    assert!(tables.contains(&LoadTable::StubHelpers), "{tables:?}");
}
