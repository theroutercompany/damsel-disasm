//! `MachoStringReader` against the full loader: the reader that reads
//! only the headers of a file gives the answers of the loaded image.

use damsel_core::BinaryImage;
use damsel_macho::{MAX_HEADER_PREFIX, MachoStringReader, load, looks_like_macho};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(name)
}

fn fixture_bytes(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).expect("fixture")
}

struct Temp {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

fn temp_file(bytes: &[u8]) -> Temp {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("file");
    std::fs::write(&path, bytes).expect("write");
    Temp { _dir: dir, path }
}

/// The reader's bytes at an address, as the image gives them.
fn image_bytes(image: &BinaryImage, address: u64, len: usize) -> Option<Vec<u8>> {
    image
        .bytes_for_virtual_range(address, len)
        .map(|(_, data)| data.to_vec())
}

/// Checks one address with several lengths. Returns how many strings and
/// how many byte spans the image answered, which the reader answered the
/// same.
fn agree_at(
    image: &BinaryImage,
    reader: &MachoStringReader,
    address: u64,
    label: &str,
) -> (usize, usize) {
    agree_lens(image, reader, address, &[0, 1, 2, 7, 64, 300, 5000], label)
}

fn agree_lens(
    image: &BinaryImage,
    reader: &MachoStringReader,
    address: u64,
    lens: &[usize],
    label: &str,
) -> (usize, usize) {
    let (mut strings, mut spans) = (0, 0);
    for &len in lens {
        let by_image = image.read_c_string_at_address(address, len);
        assert_eq!(
            reader.read_c_string(address, len),
            by_image,
            "{label}: string at {address:#x}, {len} bytes"
        );
        strings += usize::from(by_image.is_some());
        let span = image_bytes(image, address, len);
        assert_eq!(
            reader.read_bytes(address, len),
            span,
            "{label}: bytes at {address:#x}, {len} bytes"
        );
        spans += usize::from(span.is_some());
    }
    (strings, spans)
}

/// Addresses around and across every segment and section of the loaded
/// image, each with several lengths: the reader and the image must agree
/// on all of them. Returns how many strings were read.
fn agree_everywhere(path: &Path) -> usize {
    let label = path.display().to_string();
    let image = load(path).expect("loads");
    let reader = MachoStringReader::open(path).expect("opens");
    let mut strings = 0;
    for segment in image.segments() {
        let span = segment.size.max(segment.file_size).saturating_add(64);
        let step = (span / 1500).max(1);
        let start = segment.address.saturating_sub(32);
        let mut address = start;
        while address < start.saturating_add(span) {
            strings += agree_at(&image, &reader, address, &label).0;
            address += step;
        }
    }
    for section in image.sections() {
        let end = section.address.saturating_add(section.size);
        for address in [
            section.address.wrapping_sub(1),
            section.address,
            section.address.saturating_add(1),
            end.wrapping_sub(1),
            end,
        ] {
            strings += agree_at(&image, &reader, address, &label).0;
        }
        // Every string start of a section that holds bytes, and one byte
        // into each string.
        if let Some(bytes) = image.bytes_for_section(section) {
            let mut start = 0usize;
            for (index, byte) in bytes.iter().enumerate() {
                if *byte == 0 {
                    for at in [start, start + 1] {
                        strings += agree_at(&image, &reader, section.address + at as u64, &label).0;
                    }
                    start = index + 1;
                }
            }
        }
        // The whole section, and one byte more.
        for len in [section.size as usize, section.size as usize + 1] {
            let address = section.address;
            assert_eq!(
                reader.read_bytes(address, len),
                image_bytes(&image, address, len),
                "{label}: section {} bytes",
                section.name
            );
        }
    }
    for address in [0u64, 1, 0x1000, u64::MAX, u64::MAX - 3, 1 << 63] {
        strings += agree_at(&image, &reader, address, &label).0;
    }
    strings
}

/// The Mach-O files of the fixture directory and its subdirectories that
/// the loader takes, named by their path in the directory.
fn loadable_fixtures() -> Vec<(String, PathBuf)> {
    fn walk(dir: &Path, root: &Path, found: &mut Vec<(String, PathBuf)>) {
        for entry in std::fs::read_dir(dir).expect("fixture dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                walk(&path, root, found);
            } else if looks_like_macho(&path).unwrap_or(false) && load(&path).is_ok() {
                let name = path.strip_prefix(root).expect("inside the fixtures");
                found.push((name.to_string_lossy().to_string(), path));
            }
        }
    }
    let root = fixture("");
    let mut found = Vec::new();
    walk(&root, &root, &mut found);
    found.sort();
    found
}

#[test]
fn every_loadable_fixture_agrees_with_its_image() {
    let fixtures = loadable_fixtures();
    let names: Vec<&str> = fixtures.iter().map(|(name, _)| name.as_str()).collect();
    for expected in [
        "universal-hello",
        "arm64e-sample",
        "arm64-stripped",
        "adversarial/timing-arm64",
        "adversarial/strcrypt-arm64",
        "arm64-symbolized-dwarf.dSYM/Contents/Resources/DWARF/arm64-symbolized-dwarf",
    ] {
        assert!(names.contains(&expected), "{expected} not in {names:?}");
    }
    let mut strings = 0;
    for (_, path) in &fixtures {
        strings += agree_everywhere(path);
    }
    assert!(strings > 100, "only {strings} strings were read");
}

#[test]
fn thin_and_universal_fixtures_are_served_from_their_headers() {
    for name in ["arm64-stripped", "arm64e-sample", "universal-hello"] {
        let path = fixture(name);
        let reader = MachoStringReader::open(&path).expect("opens");
        assert!(reader.reads_on_demand(), "{name}");
        assert!(agree_everywhere(&path) > 0, "{name}: no string was read");
    }
    assert!(
        load(fixture("universal-hello"))
            .unwrap()
            .selected_slice()
            .is_universal
    );
}

/// Every cstring of the arm64e fixture is read with the image's text.
#[test]
fn c_strings_of_the_cstring_section_are_read() {
    let path = fixture("arm64e-sample");
    let image = load(&path).expect("loads");
    let reader = MachoStringReader::open(&path).expect("opens");
    let section = image
        .sections()
        .iter()
        .find(|section| section.name == "__cstring")
        .expect("a cstring section");
    let mut found = 0;
    let bytes = image.bytes_for_section(section).expect("bytes");
    let mut start = 0;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == 0 {
            if index > start {
                let address = section.address + start as u64;
                let text = reader.read_c_string(address, 4096).expect("a string");
                assert_eq!(text.as_bytes(), &bytes[start..index]);
                found += 1;
            }
            start = index + 1;
        }
    }
    assert!(found > 0);
}

/// A fat file of `slices` (raw Mach-O bytes) with the given arch
/// entries `(cputype, cpusubtype)`, each slice at a 16 KiB boundary.
fn fat_file(arches: &[(u32, u32, &[u8])]) -> Vec<u8> {
    let mut table = Vec::new();
    let mut body = Vec::new();
    let first = (8 + 20 * arches.len()).div_ceil(16384) * 16384;
    for (cputype, cpusubtype, slice) in arches {
        let offset = first + body.len();
        table.extend_from_slice(&cputype.to_be_bytes());
        table.extend_from_slice(&cpusubtype.to_be_bytes());
        table.extend_from_slice(&(offset as u32).to_be_bytes());
        table.extend_from_slice(&(slice.len() as u32).to_be_bytes());
        table.extend_from_slice(&14u32.to_be_bytes());
        body.extend_from_slice(slice);
        body.resize(body.len().div_ceil(16384) * 16384, 0);
    }
    let mut out = vec![0xca, 0xfe, 0xba, 0xbe];
    out.extend_from_slice(&(arches.len() as u32).to_be_bytes());
    out.extend_from_slice(&table);
    out.resize(first, 0);
    out.extend_from_slice(&body);
    out
}

const ARM64: u32 = 0x0100_000c;
const X86_64: u32 = 0x0100_0007;

#[test]
fn a_universal_file_reads_the_slice_the_loader_selects() {
    let thin = fixture_bytes("arm64-stripped");
    let junk = vec![0u8; 4096];
    // The arm64 slice is not the first entry, and has an offset.
    let bytes = fat_file(&[(X86_64, 3, &junk), (ARM64, 0, &thin)]);
    let file = temp_file(&bytes);
    let image = load(&file.path).expect("loads");
    assert!(image.selected_slice().is_universal);
    assert!(image.selected_slice().offset > 0);
    assert!(
        MachoStringReader::open(&file.path)
            .expect("opens")
            .reads_on_demand()
    );
    assert!(agree_everywhere(&file.path) > 0);
}

#[test]
fn several_arm64_slices_go_to_the_loader() {
    // Which of them the loader takes depends on how each one parses, so
    // the reader leaves the choice to the loader.
    let a = fixture_bytes("arm64-stripped");
    let b = fixture_bytes("arm64e-sample");
    let bytes = fat_file(&[(ARM64, 0, &a), (ARM64, 2, &b)]);
    let file = temp_file(&bytes);
    assert!(load(&file.path).is_ok());
    let reader = MachoStringReader::open(&file.path).expect("opens");
    assert!(!reader.reads_on_demand());
    assert!(agree_everywhere(&file.path) > 0);
}

#[test]
fn a_fat_table_past_the_prefix_goes_to_the_loader() {
    let thin = fixture_bytes("arm64-stripped");
    let count = (MAX_HEADER_PREFIX as usize / 20) + 50;
    let mut arches: Vec<(u32, u32, &[u8])> = Vec::new();
    let junk = [0u8; 16];
    for _ in 0..count - 1 {
        arches.push((X86_64, 3, &junk));
    }
    arches.push((ARM64, 0, &thin));
    let bytes = fat_file(&arches);
    let file = temp_file(&bytes);
    assert!(load(&file.path).is_ok());
    let reader = MachoStringReader::open(&file.path).expect("opens");
    assert!(!reader.reads_on_demand());
    assert!(agree_everywhere(&file.path) > 0);
}

#[test]
fn files_the_loader_refuses_are_refused_with_its_error() {
    let cases: [(&str, Vec<u8>); 6] = [
        ("empty", Vec::new()),
        ("short", vec![0xcf, 0xfa, 0xed]),
        ("text", b"not a mach-o file at all, only text".to_vec()),
        ("elf", b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0".to_vec()),
        ("x86_64-thin", fixture_bytes("x86_64-only-hello")),
        ("truncated", fixture_bytes("malformed-truncated")),
    ];
    for (name, bytes) in cases {
        let file = temp_file(&bytes);
        let by_loader = load(&file.path).err().map(|error| error.to_string());
        let by_reader = MachoStringReader::open(&file.path)
            .err()
            .map(|error| error.to_string());
        assert!(by_loader.is_some(), "{name}: the loader took it");
        assert_eq!(by_reader, by_loader, "{name}");
    }
}

/// Load command numbers the header-refusal tests change.
const LC_SEGMENT_64: u32 = 0x19;
const LC_SYMTAB: u32 = 0x2;
const LC_DYSYMTAB: u32 = 0xb;
const LC_CODE_SIGNATURE: u32 = 0x1d;
const LC_FUNCTION_STARTS: u32 = 0x26;
const LC_DATA_IN_CODE: u32 = 0x29;
const LC_DYLD_INFO_ONLY: u32 = 0x8000_0022;
const LC_DYLD_EXPORTS_TRIE: u32 = 0x8000_0033;
const LC_DYLD_CHAINED_FIXUPS: u32 = 0x8000_0034;

/// Offsets of the load commands of a thin arm64 file with the number `cmd`.
fn commands_of(bytes: &[u8], cmd: u32) -> Vec<usize> {
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let mut at = 32;
    let mut found = Vec::new();
    for _ in 0..u32_at(16) {
        if u32_at(at) == cmd {
            found.push(at);
        }
        at += u32_at(at + 4) as usize;
    }
    found
}

fn u32_in(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

/// Variants of two thin files that the loader refuses for a reason the
/// load commands and the file length show: a range that ends past the
/// file, a segment without its `__TEXT` for `LC_MAIN`, and the like.
fn header_refusals() -> Vec<(String, Vec<u8>)> {
    let mut cases: Vec<(String, Vec<u8>)> = Vec::new();
    let mut add = |name: &str, bytes: Vec<u8>, edit: &dyn Fn(&mut Vec<u8>)| {
        let mut bytes = bytes;
        edit(&mut bytes);
        cases.push((name.to_string(), bytes));
    };
    let main = fixture_bytes("arm64e-sample");
    let len = main.len() as u32;
    let past = len + 4096;
    let at = |cmd: u32, index: usize| commands_of(&main, cmd)[index];
    add("truncated-by-one", main.clone(), &|b| {
        b.pop();
    });
    add("truncated-by-100", main.clone(), &|b| {
        b.truncate(b.len() - 100);
    });
    for (index, segment) in commands_of(&main, LC_SEGMENT_64).into_iter().enumerate() {
        add(
            &format!("segment-{index}-filesize-max"),
            main.clone(),
            &|b| put_u64(b, segment + 48, u64::MAX),
        );
        add(
            &format!("segment-{index}-fileoff-eof-size-1"),
            main.clone(),
            &|b| {
                put_u64(b, segment + 40, len as u64);
                put_u64(b, segment + 48, 1);
            },
        );
        add(
            &format!("segment-{index}-fileoff-max-size-1"),
            main.clone(),
            &|b| {
                put_u64(b, segment + 40, u64::MAX);
                put_u64(b, segment + 48, 1);
            },
        );
    }
    // `LC_MAIN` needs a segment named `__TEXT`; a name that is not that
    // (a byte that is not UTF-8 among them) leaves the file without one.
    let text = commands_of(&main, LC_SEGMENT_64)
        .into_iter()
        .find(|at| &main[at + 8..at + 15] == b"__TEXT\0")
        .expect("a text segment");
    add("text-segment-name-not-utf8", main.clone(), &|b| {
        b[text + 8] = 0xff
    });
    add("text-segment-name-renamed", main.clone(), &|b| {
        b[text + 8] = b'x'
    });
    add("text-segment-name-longer", main.clone(), &|b| {
        b[text + 14] = b'x'
    });
    let symtab = at(LC_SYMTAB, 0);
    let symoff = u32_in(&main, symtab + 8);
    add("symtab-symoff-past-eof", main.clone(), &|b| {
        put_u32(b, symtab + 8, past);
        put_u32(b, symtab + 12, 0);
        put_u32(b, symtab + 16, past);
    });
    add("symtab-nsyms-past-eof", main.clone(), &|b| {
        put_u32(b, symtab + 12, (len - symoff) / 16 + 1)
    });
    add("symtab-nsyms-max", main.clone(), &|b| {
        put_u32(b, symtab + 12, u32::MAX)
    });
    add("symtab-stroff-before-symoff", main.clone(), &|b| {
        put_u32(b, symtab + 16, symoff - 1)
    });
    let dysymtab = at(LC_DYSYMTAB, 0);
    let indirect = u32_in(&main, dysymtab + 56);
    add("dysymtab-indirect-offset-past-eof", main.clone(), &|b| {
        put_u32(b, dysymtab + 56, past)
    });
    add("dysymtab-indirect-count-past-eof", main.clone(), &|b| {
        put_u32(b, dysymtab + 60, (len - indirect) / 4 + 1)
    });
    add("dysymtab-indirect-count-max", main.clone(), &|b| {
        put_u32(b, dysymtab + 60, u32::MAX)
    });
    let fixups = at(LC_DYLD_CHAINED_FIXUPS, 0);
    for size in [0u32, 1, 27] {
        add(&format!("chained-fixups-size-{size}"), main.clone(), &|b| {
            put_u32(b, fixups + 12, size)
        });
    }
    add("chained-fixups-size-past-eof", main.clone(), &|b| {
        put_u32(b, fixups + 12, past)
    });
    add("chained-fixups-offset-past-eof", main.clone(), &|b| {
        put_u32(b, fixups + 8, len - 95)
    });
    let trie = at(LC_DYLD_EXPORTS_TRIE, 0);
    add("exports-trie-past-eof", main.clone(), &|b| {
        put_u32(b, trie + 8, len);
        put_u32(b, trie + 12, 1);
    });
    add("exports-trie-size-max", main.clone(), &|b| {
        put_u32(b, trie + 12, u32::MAX)
    });
    // A file with `LC_DYLD_INFO_ONLY`.
    let info_file = fixture_bytes("lazy-got-sample");
    let info_len = info_file.len() as u32;
    let info = commands_of(&info_file, LC_DYLD_INFO_ONLY)[0];
    for (name, field) in [("bind", 16usize), ("lazy-bind", 32)] {
        add(
            &format!("dyld-info-{name}-offset-past-eof"),
            info_file.clone(),
            &|b| {
                put_u32(b, info + field, info_len);
                put_u32(b, info + field + 4, 1);
            },
        );
    }
    add("dyld-info-export-past-eof", info_file.clone(), &|b| {
        put_u32(b, info + 40, info_len);
        put_u32(b, info + 44, 1);
    });
    add("dyld-info-export-size-max", info_file.clone(), &|b| {
        put_u32(b, info + 44, u32::MAX)
    });
    cases.extend(indirect_symbol_refusals());
    cases
}

/// What the loader says when a symbol stubs section has a stub size that is
/// not a positive multiple of 4, and when a section's `reserved1` and size
/// name indirect symbols past the dysymtab's table.
const STUB_SIZE_MESSAGE: &str = "invalid symbol stub size";
const INDIRECT_RANGE_MESSAGE: &str = "Invalid Mach-O indirect symbol index or count";

/// Variants of a file with `__stubs` (36 bytes, stubs of 12), `__got` (2
/// pointers from indirect symbol 3) and `__la_symbol_ptr` (3 pointers from
/// indirect symbol 5) over a table of 8 indirect symbols, by (name,
/// bytes). A name starts with the message the loader gives.
fn indirect_symbol_refusals() -> Vec<(String, Vec<u8>)> {
    let base = fixture_bytes("lazy-got-sample");
    let stubs = section_header(&base, "__stubs");
    let got = section_header(&base, "__got");
    let la = section_header(&base, "__la_symbol_ptr");
    let dysymtab = commands_of(&base, LC_DYSYMTAB)[0];
    assert_eq!(u32_in(&base, dysymtab + 60), 8);
    let mut cases = Vec::new();
    let mut add = |name: &str, edit: &dyn Fn(&mut Vec<u8>)| {
        let mut bytes = base.clone();
        edit(&mut bytes);
        cases.push((name.to_string(), bytes));
    };
    for size in [1u32, 2, 3, 6, 10, 0xffff_fffe] {
        add(&format!("{STUB_SIZE_MESSAGE}: stub-size-{size}"), &|b| {
            put_u32(b, stubs + 72, size)
        });
    }
    // The stub size is judged before the range.
    add(
        &format!("{STUB_SIZE_MESSAGE}: stub-size-2-and-range-past"),
        &|b| {
            put_u32(b, stubs + 72, 2);
            put_u32(b, stubs + 68, 100);
        },
    );
    for (what, at, reserved1) in [
        ("stubs", stubs, 6u32),
        ("stubs", stubs, 9),
        ("stubs", stubs, u32::MAX),
        ("got", got, 7),
        ("got", got, 9),
        ("la", la, 6),
        ("la", la, u32::MAX),
    ] {
        add(
            &format!("{INDIRECT_RANGE_MESSAGE}: {what}-reserved1-{reserved1}"),
            &|b| put_u32(b, at + 68, reserved1),
        );
    }
    for (what, at, size) in [
        ("stubs", stubs, 108u64),
        ("stubs", stubs, u64::MAX),
        ("got", got, 48),
        ("got", got, u64::MAX),
        ("la", la, 32),
        ("la", la, u64::MAX),
    ] {
        add(
            &format!("{INDIRECT_RANGE_MESSAGE}: {what}-size-{size}"),
            &|b| put_u64(b, at + 40, size),
        );
    }
    // Stubs of 4 bytes: 36 / 4 = 9 entries from 0.
    add(&format!("{INDIRECT_RANGE_MESSAGE}: stub-size-4"), &|b| {
        put_u32(b, stubs + 72, 4)
    });
    // Fewer indirect symbols than the sections use.
    add(
        &format!("{INDIRECT_RANGE_MESSAGE}: nindirectsyms-7"),
        &|b| put_u32(b, dysymtab + 60, 7),
    );
    cases
}

/// Variants the loader takes although a range of them ends past the file
/// or a name is odd: the header check must leave them to the reader.
fn header_oddities() -> Vec<(String, Vec<u8>)> {
    let mut cases: Vec<(String, Vec<u8>)> = Vec::new();
    let mut add = |name: &str, bytes: Vec<u8>, edit: &dyn Fn(&mut Vec<u8>)| {
        let mut bytes = bytes;
        edit(&mut bytes);
        cases.push((name.to_string(), bytes));
    };
    let main = fixture_bytes("arm64e-sample");
    let len = main.len() as u32;
    let past = len + 4096;
    let at = |cmd: u32, index: usize| commands_of(&main, cmd)[index];
    for cmd in [LC_CODE_SIGNATURE, LC_FUNCTION_STARTS, LC_DATA_IN_CODE] {
        let command = at(cmd, 0);
        add(
            &format!("linkedit-data-{cmd:#x}-offset-past-eof"),
            main.clone(),
            &|b| put_u32(b, command + 8, past),
        );
        add(
            &format!("linkedit-data-{cmd:#x}-size-max"),
            main.clone(),
            &|b| put_u32(b, command + 12, u32::MAX),
        );
    }
    for (index, segment) in commands_of(&main, LC_SEGMENT_64).into_iter().enumerate() {
        let name_at = segment + 8;
        let text = &main[name_at..name_at + 7] == b"__TEXT\0";
        // The walk of the chained fixups leaves a data segment that has
        // no bytes: that refusal is the payload's, not the headers'.
        if &main[name_at..name_at + 6] != b"__DATA" {
            add(&format!("segment-{index}-filesize-0"), main.clone(), &|b| {
                put_u64(b, segment + 48, 0)
            });
            add(
                &format!("segment-{index}-fileoff-past-eof-size-0"),
                main.clone(),
                &|b| {
                    put_u64(b, segment + 40, past as u64);
                    put_u64(b, segment + 48, 0);
                },
            );
        }
        if !text {
            add(
                &format!("segment-{index}-name-not-utf8"),
                main.clone(),
                &|b| b[name_at] = 0xff,
            );
        }
        let sections = u32_in(&main, segment + 64) as usize;
        for section in (0..sections).map(|n| segment + 72 + n * 80) {
            add(
                &format!("section-{section}-name-not-utf8"),
                main.clone(),
                &|b| b[section] = 0xff,
            );
            add(
                &format!("section-{section}-offset-past-eof"),
                main.clone(),
                &|b| put_u32(b, section + 48, past),
            );
            add(
                &format!("section-{section}-relocations-past-eof"),
                main.clone(),
                &|b| {
                    put_u32(b, section + 56, past);
                    put_u32(b, section + 60, 1000);
                },
            );
        }
    }
    let symtab = at(LC_SYMTAB, 0);
    let symoff = u32_in(&main, symtab + 8);
    add("symtab-ends-at-eof", main.clone(), &|b| {
        put_u32(b, symtab + 12, (len - symoff) / 16)
    });
    add("symtab-stroff-at-symoff", main.clone(), &|b| {
        put_u32(b, symtab + 16, symoff)
    });
    let fixups = at(LC_DYLD_CHAINED_FIXUPS, 0);
    add("chained-fixups-size-97", main.clone(), &|b| {
        put_u32(b, fixups + 12, 97)
    });
    let trie = at(LC_DYLD_EXPORTS_TRIE, 0);
    add("exports-trie-empty-past-eof", main.clone(), &|b| {
        put_u32(b, trie + 8, past);
        put_u32(b, trie + 12, 0);
    });
    let info_file = fixture_bytes("lazy-got-sample");
    let info_len = info_file.len() as u32;
    let info = commands_of(&info_file, LC_DYLD_INFO_ONLY)[0];
    add("dyld-info-rebase-past-eof", info_file.clone(), &|b| {
        put_u32(b, info + 8, info_len);
        put_u32(b, info + 12, 1);
    });
    add("dyld-info-bind-empty-past-eof", info_file.clone(), &|b| {
        put_u32(b, info + 16, info_len);
        put_u32(b, info + 20, 0);
    });
    // Indirect symbols: sections of `lazy-got-sample` (see
    // `indirect_symbol_refusals`) that fit the table of 8 to the last
    // entry, a stub size of 0 (no stubs), one that is no entry, and
    // sections the indirect symbol rules do not look at.
    let stubs = section_header(&info_file, "__stubs");
    let got = section_header(&info_file, "__got");
    let la = section_header(&info_file, "__la_symbol_ptr");
    let cstring = section_header(&info_file, "__cstring");
    let dysymtab = commands_of(&info_file, LC_DYSYMTAB)[0];
    for (name, at, field, value) in [
        ("stubs-reserved1-5", stubs, 68usize, 5u32),
        ("stubs-reserved1-0-stub-size-4-size-32", stubs, 72, 4),
        ("stubs-stub-size-0", stubs, 72, 0),
        ("stubs-stub-size-40", stubs, 72, 40),
        ("stubs-stub-size-0x7ffffffc", stubs, 72, 0x7fff_fffc),
        ("got-reserved1-6", got, 68, 6),
        ("la-reserved1-5-again", la, 68, 5),
        ("cstring-reserved1-max", cstring, 68, u32::MAX),
        ("cstring-reserved2-3", cstring, 72, 3),
    ] {
        add(&format!("indirect-{name}"), info_file.clone(), &|b| {
            put_u32(b, at + field, value);
            if name.contains("size-32") {
                put_u64(b, stubs + 40, 32);
            }
        });
    }
    add("indirect-stubs-size-0", info_file.clone(), &|b| {
        put_u64(b, stubs + 40, 0)
    });
    add("indirect-stubs-size-96", info_file.clone(), &|b| {
        put_u64(b, stubs + 40, 96)
    });
    add("indirect-got-size-7", info_file.clone(), &|b| {
        put_u64(b, got + 40, 7)
    });
    add(
        "indirect-got-size-reserved1-5-size-24",
        info_file.clone(),
        &|b| {
            put_u32(b, got + 68, 5);
            put_u64(b, got + 40, 24)
        },
    );
    add(
        "indirect-la-size-0-reserved1-max",
        info_file.clone(),
        &|b| {
            put_u32(b, la + 68, 8);
            put_u64(b, la + 40, 0)
        },
    );
    add(
        "indirect-dysymtab-8-of-8-no-stub-sections",
        info_file.clone(),
        &|b| {
            put_u32(b, stubs + 64, 0);
        },
    );
    add(
        "indirect-no-dysymtab-bad-stub-size",
        info_file.clone(),
        &|b| {
            // Without a dysymtab the loader looks at no indirect symbols.
            put_u32(b, dysymtab, 0x4000_0000);
            put_u32(b, stubs + 72, 2);
        },
    );
    cases
}

/// Files the loader refuses for a reason the headers and the file length
/// show are refused by `open` with the loader's error, and are not served
/// from their headers: a thin file, and a slice of a universal file
/// shorter than the file.
#[test]
fn files_refused_for_a_reason_the_headers_show_are_refused_with_the_loaders_error() {
    let cases = header_refusals();
    assert!(cases.len() > 30, "{} cases", cases.len());
    let mut wrong = Vec::new();
    for (name, bytes) in &cases {
        let file = temp_file(bytes);
        let by_loader = load(&file.path).err().map(|error| error.to_string());
        if by_loader.is_none() {
            wrong.push(format!("{name}: the loader took it"));
            continue;
        }
        // A case named for a message is refused with that message.
        for message in [STUB_SIZE_MESSAGE, INDIRECT_RANGE_MESSAGE] {
            if name.starts_with(message) && !by_loader.as_deref().unwrap().contains(message) {
                wrong.push(format!("{name}: the loader said {by_loader:?}"));
            }
        }
        match MachoStringReader::open(&file.path) {
            Ok(reader) => wrong.push(format!(
                "{name}: opened, on demand {}",
                reader.reads_on_demand()
            )),
            Err(error) if Some(error.to_string()) != by_loader => {
                wrong.push(format!("{name}: {error} for {by_loader:?}"))
            }
            Err(_) => {}
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {}: {wrong:#?}",
        wrong.len(),
        cases.len()
    );
}

/// The lengths are the slice's: a slice of a universal file that stops
/// short of what its load commands name is refused though the file goes on.
#[test]
fn a_universal_slice_is_judged_by_its_own_length() {
    let base = fixture_bytes("arm64e-sample");
    let cut = &base[..base.len() - 1];
    let file = temp_file(&fat_file(&[(ARM64, 0, cut)]));
    let by_loader = load(&file.path).err().map(|error| error.to_string());
    assert!(by_loader.is_some(), "the loader took the short slice");
    let by_reader = MachoStringReader::open(&file.path)
        .err()
        .map(|error| error.to_string());
    assert_eq!(by_reader, by_loader);
    // The whole slice, with the same padding after it, is served.
    let file = temp_file(&fat_file(&[(ARM64, 0, &base)]));
    assert!(
        MachoStringReader::open(&file.path)
            .expect("opens")
            .reads_on_demand()
    );
}

/// What the loader takes it is not made to refuse: each variant loads, is
/// served from its headers, and gives the image's answers.
#[test]
fn files_the_loader_takes_are_still_served_from_their_headers() {
    let cases = header_oddities();
    assert!(cases.len() > 30, "{} cases", cases.len());
    let mut wrong = Vec::new();
    let mut strings = 0;
    for (name, bytes) in &cases {
        let file = temp_file(bytes);
        if let Err(error) = load(&file.path) {
            wrong.push(format!("{name}: the loader refused it: {error}"));
            continue;
        }
        match MachoStringReader::open(&file.path) {
            Ok(reader) if reader.reads_on_demand() => {
                strings += agree_everywhere(&file.path);
            }
            Ok(_) => wrong.push(format!("{name}: loaded in full")),
            Err(error) => wrong.push(format!("{name}: refused: {error}")),
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {}: {wrong:#?}",
        wrong.len(),
        cases.len()
    );
    assert!(strings > 100, "only {strings} strings were read");
}

/// What the headers do not show is left to `load`, and the documentation
/// says so: these files open on demand and fail to load.
#[test]
fn what_the_headers_do_not_show_opens_and_fails_in_the_loader() {
    let main = fixture_bytes("arm64e-sample");
    let symtab = commands_of(&main, LC_SYMTAB)[0];
    let data_const = commands_of(&main, LC_SEGMENT_64)
        .into_iter()
        .find(|at| &main[at + 8..at + 20] == b"__DATA_CONST")
        .expect("a data segment");
    let mut cases: Vec<(&str, Vec<u8>)> = Vec::new();
    let mut bad_strings = main.clone();
    put_u32(&mut bad_strings, symtab + 20, u32::MAX);
    cases.push(("string-table-size", bad_strings));
    let mut no_data = main.clone();
    put_u64(&mut no_data, data_const + 48, 0);
    cases.push(("chained-fixups-walk-leaves-the-segment", no_data));
    // Symbol indexes of the dynamic symbol table and of the stubs, and
    // the stub helper, are in the payload.
    for name in [
        "malformed-dysymtab-indirect",
        "malformed-stub-helper-size",
        "malformed-stub-reserved2",
    ] {
        cases.push((name, fixture_bytes(name)));
    }
    for (name, bytes) in &cases {
        let file = temp_file(bytes);
        assert!(load(&file.path).is_err(), "{name}: the loader took it");
        assert!(
            MachoStringReader::open(&file.path)
                .expect("opens")
                .reads_on_demand(),
            "{name}"
        );
    }
}

#[test]
fn a_missing_file_is_an_error() {
    let path = std::env::temp_dir().join("damsel-macho-peek-no-such-file");
    assert!(MachoStringReader::open(&path).is_err());
}

/// Offsets of the fields the crafted-header tests change, found in a
/// thin arm64 file.
struct Layout {
    /// `(command offset, section offsets)` of each `LC_SEGMENT_64`.
    segments: Vec<(usize, Vec<usize>)>,
}

fn layout(bytes: &[u8]) -> Layout {
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let ncmds = u32_at(16);
    let mut at = 32;
    let mut segments = Vec::new();
    for _ in 0..ncmds {
        let (cmd, size) = (u32_at(at), u32_at(at + 4));
        if cmd == 0x19 {
            let nsects = u32_at(at + 64);
            let sections = (0..nsects).map(|index| at + 72 + index * 80).collect();
            segments.push((at, sections));
        }
        at += size;
    }
    Layout { segments }
}

fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

/// Crafted variants of a thin file, each named.
fn crafted_thin() -> Vec<(String, Vec<u8>)> {
    let base = fixture_bytes("arm64e-sample");
    let layout = layout(&base);
    let mut cases: Vec<(String, Vec<u8>)> = Vec::new();
    let mut add = |name: &str, edit: &dyn Fn(&mut Vec<u8>)| {
        let mut bytes = base.clone();
        edit(&mut bytes);
        cases.push((name.to_string(), bytes));
    };
    let file_len = base.len() as u64;
    for (index, (segment, sections)) in layout.segments.iter().enumerate() {
        let (segment, section) = (*segment, sections.first().copied());
        add(&format!("segment-{index}-fileoff-past-eof"), &|b| {
            put_u64(b, segment + 40, file_len + 4096)
        });
        add(&format!("segment-{index}-filesize-past-eof"), &|b| {
            put_u64(b, segment + 48, u64::MAX)
        });
        add(&format!("segment-{index}-vm-wraps"), &|b| {
            put_u64(b, segment + 24, u64::MAX - 100);
            put_u64(b, segment + 32, 0x10000);
        });
        add(&format!("segment-{index}-vmsize-max"), &|b| {
            put_u64(b, segment + 32, u64::MAX)
        });
        if let Some(section) = section {
            add(&format!("section-{index}-offset-past-eof"), &|b| {
                put_u32(b, section + 48, (file_len + 100) as u32)
            });
            add(&format!("section-{index}-offset-max"), &|b| {
                put_u32(b, section + 48, u32::MAX)
            });
            add(&format!("section-{index}-size-max"), &|b| {
                put_u64(b, section + 40, u64::MAX)
            });
            add(&format!("section-{index}-addr-wraps"), &|b| {
                put_u64(b, section + 32, u64::MAX - 4);
                put_u64(b, section + 40, 100);
            });
            add(&format!("section-{index}-addr-max-size-max"), &|b| {
                put_u64(b, section + 32, u64::MAX);
                put_u64(b, section + 40, u64::MAX);
            });
        }
        add(&format!("segment-{index}-cmdsize-0"), &|b| {
            put_u32(b, segment + 4, 0)
        });
        add(&format!("segment-{index}-cmdsize-4"), &|b| {
            put_u32(b, segment + 4, 4)
        });
        add(&format!("segment-{index}-cmdsize-max"), &|b| {
            put_u32(b, segment + 4, u32::MAX)
        });
        add(&format!("segment-{index}-nsects-max"), &|b| {
            put_u32(b, segment + 64, u32::MAX)
        });
    }
    add("ncmds-max", &|b| put_u32(b, 16, u32::MAX));
    add("ncmds-zero", &|b| put_u32(b, 16, 0));
    add("sizeofcmds-max", &|b| put_u32(b, 20, u32::MAX));
    add("sizeofcmds-past-prefix", &|b| {
        put_u32(b, 20, MAX_HEADER_PREFIX as u32 + 8)
    });
    add("sizeofcmds-zero", &|b| put_u32(b, 20, 0));
    add("first-cmdsize-0", &|b| put_u32(b, 36, 0));
    add("first-cmdsize-7", &|b| put_u32(b, 36, 7));
    add("header-only", &|b| b.truncate(32));
    add("cut-in-commands", &|b| b.truncate(200));
    cases
}

/// What `check_crafted` found out about one file.
struct Checked {
    /// The loader took the file.
    loaded: bool,
    /// The reader serves it from its headers.
    on_demand: bool,
    /// Answers (strings and byte spans) that the header-served reader
    /// gave and the loaded image gave the same: zero unless both.
    answers: usize,
}

/// What a crafted file must do: a reader opens it or fails with the
/// loader's error; where the loader takes the file, every answer equals
/// the image's; huge lengths read nothing the file does not hold.
fn check_crafted(name: &str, bytes: &[u8]) -> Checked {
    let file = temp_file(bytes);
    let loaded = load(&file.path);
    let reader = match MachoStringReader::open(&file.path) {
        Ok(reader) => reader,
        Err(error) => {
            let by_loader = loaded.err().map(|error| error.to_string());
            assert_eq!(Some(error.to_string()), by_loader, "{name}");
            return Checked {
                loaded: false,
                on_demand: false,
                answers: 0,
            };
        }
    };
    let on_demand = reader.reads_on_demand();
    let mut addresses = vec![0u64, 1, 0x1000, 0x1_0000_0000, u64::MAX, u64::MAX - 1];
    let mut answers = 0;
    match &loaded {
        Ok(image) => {
            for section in image.sections() {
                addresses.push(section.address);
                addresses.push(section.address.wrapping_add(section.size));
            }
            for segment in image.segments() {
                addresses.push(segment.address);
            }
            for address in &addresses {
                let (strings, spans) = agree_at(image, &reader, *address, name);
                if on_demand {
                    answers += strings + spans;
                }
                for len in [bytes.len() + 1, 1 << 40, isize::MAX as usize, usize::MAX] {
                    assert_eq!(
                        reader.read_bytes(*address, len),
                        image_bytes(image, *address, len),
                        "{name}: {len}"
                    );
                    assert_eq!(
                        reader.read_c_string(*address, len),
                        image.read_c_string_at_address(*address, len),
                        "{name}: {len}"
                    );
                }
            }
        }
        Err(_) => {
            for address in &addresses {
                for len in [bytes.len() + 1, 1 << 40, isize::MAX as usize, usize::MAX] {
                    // Nothing in a file can hold more than the file.
                    assert_eq!(reader.read_bytes(*address, len), None, "{name}: {len}");
                }
                let text = reader.read_c_string(*address, usize::MAX);
                assert!(
                    text.is_none_or(|text| text.len() < bytes.len()),
                    "{name}: a string longer than the file"
                );
            }
        }
    }
    Checked {
        loaded: loaded.is_ok(),
        on_demand,
        answers,
    }
}

/// The files that the loader takes and the reader serves from its headers
/// are the ones whose answers were compared: there are some, and they
/// gave answers.
fn assert_compared(checked: &[Checked], at_least: usize) {
    let compared: Vec<&Checked> = checked.iter().filter(|c| c.loaded && c.on_demand).collect();
    assert!(
        compared.len() >= at_least,
        "{} of {} files were loaded and served from their headers",
        compared.len(),
        checked.len()
    );
    let answers: usize = compared.iter().map(|c| c.answers).sum();
    assert!(
        answers >= 10 * compared.len(),
        "{answers} answers of {} files",
        compared.len()
    );
    // Some files are left to the loader, so the loader's side is not
    // the only one that ran.
    assert!(
        checked.iter().any(|c| !c.on_demand),
        "every file was served"
    );
}

#[test]
fn crafted_thin_headers_read_nothing_wrong() {
    let cases = crafted_thin();
    assert!(cases.len() > 30);
    let checked: Vec<Checked> = cases
        .iter()
        .map(|(name, bytes)| check_crafted(name, bytes))
        .collect();
    assert_compared(&checked, 6);
}

#[test]
fn crafted_fat_headers_read_nothing_wrong() {
    let thin = fixture_bytes("arm64-stripped");
    let good = fat_file(&[(X86_64, 3, &[0u8; 64]), (ARM64, 0, &thin)]);
    let len = good.len() as u64;
    // The arm64 entry is the second; its fields start at 8 + 20.
    let entry = 8 + 20;
    let mut cases: Vec<(&str, Vec<u8>)> = Vec::new();
    let mut add = |name: &'static str, edit: &dyn Fn(&mut Vec<u8>)| {
        let mut bytes = good.clone();
        edit(&mut bytes);
        cases.push((name, bytes));
    };
    let put_be = |b: &mut Vec<u8>, at: usize, value: u32| {
        b[at..at + 4].copy_from_slice(&value.to_be_bytes())
    };
    add("offset-past-eof", &|b| put_be(b, entry + 8, len as u32 + 1));
    add("offset-max", &|b| put_be(b, entry + 8, u32::MAX));
    add("size-past-eof", &|b| put_be(b, entry + 12, len as u32));
    add("size-max", &|b| put_be(b, entry + 12, u32::MAX));
    add("size-zero", &|b| put_be(b, entry + 12, 0));
    add("size-one", &|b| put_be(b, entry + 12, 1));
    add("offset-and-size-wrap", &|b| {
        put_be(b, entry + 8, u32::MAX);
        put_be(b, entry + 12, u32::MAX);
    });
    add("nfat-max", &|b| put_be(b, 4, u32::MAX));
    add("nfat-zero", &|b| put_be(b, 4, 0));
    add("nfat-large", &|b| put_be(b, 4, 100_000));
    add("nfat-one", &|b| put_be(b, 4, 1));
    add("header-only", &|b| b.truncate(8));
    add("cut-in-table", &|b| b.truncate(20));
    // A fat64 file whose entry sizes and offsets are 64 bit.
    let mut fat64 = vec![0xca, 0xfe, 0xba, 0xbf];
    fat64.extend_from_slice(&1u32.to_be_bytes());
    fat64.extend_from_slice(&ARM64.to_be_bytes());
    fat64.extend_from_slice(&0u32.to_be_bytes());
    fat64.extend_from_slice(&16384u64.to_be_bytes());
    fat64.extend_from_slice(&(thin.len() as u64).to_be_bytes());
    fat64.extend_from_slice(&14u32.to_be_bytes());
    fat64.extend_from_slice(&0u32.to_be_bytes());
    fat64.resize(16384, 0);
    fat64.extend_from_slice(&thin);
    let mut fat64_wrap = fat64.clone();
    fat64_wrap[16..24].copy_from_slice(&u64::MAX.to_be_bytes());
    let mut fat64_huge = fat64.clone();
    fat64_huge[24..32].copy_from_slice(&u64::MAX.to_be_bytes());
    cases.push(("fat64", fat64));
    cases.push(("fat64-offset-max", fat64_wrap));
    cases.push(("fat64-size-max", fat64_huge));
    cases.push(("good", good.clone()));
    let checked: Vec<Checked> = cases
        .iter()
        .map(|(name, bytes)| check_crafted(name, bytes))
        .collect();
    assert_compared(&checked, 2);
    // The unchanged file, and the fat64 file, are loaded and served from
    // their headers.
    for name in ["good", "fat64"] {
        let at = cases.iter().position(|(case, _)| *case == name).unwrap();
        assert!(checked[at].loaded && checked[at].on_demand, "{name}");
    }
}

#[test]
fn a_file_that_became_shorter_reads_nothing() {
    let bytes = fixture_bytes("arm64e-sample");
    let file = temp_file(&bytes);
    let image = load(&file.path).expect("loads");
    let reader = MachoStringReader::open(&file.path).expect("opens");
    assert!(reader.reads_on_demand());
    let section = image
        .sections()
        .iter()
        .find(|section| section.name == "__cstring")
        .expect("a cstring section");
    let address = section.address;
    assert!(reader.read_c_string(address, 64).is_some());
    assert!(reader.read_bytes(address, 4).is_some());
    std::fs::OpenOptions::new()
        .write(true)
        .open(&file.path)
        .expect("open")
        .set_len(100)
        .expect("truncate");
    assert_eq!(reader.read_c_string(address, 64), None);
    assert_eq!(reader.read_bytes(address, 4), None);
    assert_eq!(reader.read_bytes(address, 0), None);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&file.path)
        .expect("open")
        .set_len(0)
        .expect("truncate");
    assert_eq!(reader.read_c_string(address, 64), None);
}

/// The first section named `name` of the thin file `bytes`: the offset
/// of its header.
fn section_header(bytes: &[u8], name: &str) -> usize {
    let mut wanted = [0u8; 16];
    wanted[..name.len()].copy_from_slice(name.as_bytes());
    layout(bytes)
        .segments
        .iter()
        .flat_map(|(_, sections)| sections.iter().copied())
        .find(|at| bytes[*at..*at + 16] == wanted)
        .expect("a section of that name")
}

/// Where `with_cstring` puts the text: in the zero bytes at the end of the
/// `__TEXT` segment's file range.
const CSTRING_AT: usize = 8192;

/// The thin arm64e fixture with `content` written at `CSTRING_AT` and the
/// `__cstring` section moved there with the declared `size`. Returns the
/// file and the address of the text.
fn with_cstring(content: &[u8], size: u64) -> (Vec<u8>, u64) {
    let mut bytes = fixture_bytes("arm64e-sample");
    let section = section_header(&bytes, "__cstring");
    let old_address = u64::from_le_bytes(bytes[section + 32..section + 40].try_into().unwrap());
    let old_offset = u64::from(u32_in(&bytes, section + 48));
    let address = old_address - old_offset + CSTRING_AT as u64;
    put_u64(&mut bytes, section + 32, address);
    put_u64(&mut bytes, section + 40, size);
    put_u32(&mut bytes, section + 48, CSTRING_AT as u32);
    assert!(
        bytes[CSTRING_AT..CSTRING_AT + content.len()]
            .iter()
            .all(|b| *b == 0)
    );
    bytes[CSTRING_AT..CSTRING_AT + content.len()].copy_from_slice(content);
    (bytes, address)
}

/// Loads and opens `bytes`; the reader must be served from its headers.
fn load_and_open(bytes: &[u8]) -> (Temp, BinaryImage, MachoStringReader) {
    let file = temp_file(bytes);
    let image = load(&file.path).expect("loads");
    let reader = MachoStringReader::open(&file.path).expect("opens");
    assert!(reader.reads_on_demand());
    (file, image, reader)
}

#[test]
fn strings_longer_than_a_scan_chunk_are_read_across_chunks() {
    // A 1500 byte string: its terminator is in the second chunk of the
    // scan. A short string follows it.
    let mut content = vec![b'a'; 1500];
    content.push(0);
    content.extend_from_slice(b"tail\0");
    let (bytes, address) = with_cstring(&content, content.len() as u64);
    let (_file, image, reader) = load_and_open(&bytes);
    let lens = [
        1,
        2,
        1023,
        1024,
        1025,
        1499,
        1500,
        1501,
        1502,
        2047,
        2048,
        5000,
        1 << 20,
    ];
    let (strings, _) = agree_lens(&image, &reader, address, &lens, "long");
    assert_eq!(strings, lens.len());
    let long = "a".repeat(1500);
    assert_eq!(reader.read_c_string(address, 5000), Some(long.clone()));
    assert_eq!(reader.read_c_string(address, 1500), Some(long));
    assert_eq!(reader.read_c_string(address, 1024), Some("a".repeat(1024)));
    assert_eq!(
        reader.read_c_string(address + 1501, 5000).as_deref(),
        Some("tail")
    );
    agree_lens(&image, &reader, address + 1400, &lens, "long, inside");
}

#[test]
fn a_run_without_a_terminator_is_read_to_the_window_or_not_at_all() {
    // 3000 bytes, none of them zero, and the section ends there; the
    // bytes after it in the file are zero.
    for size in [1100usize, 1024, 1025, 2048, 3000] {
        let content = vec![b'b'; size];
        let (bytes, address) = with_cstring(&content, size as u64);
        let (_file, image, reader) = load_and_open(&bytes);
        let lens = [
            1,
            1023,
            1024,
            1025,
            size - 1,
            size,
            size + 1,
            size + 1024,
            1 << 20,
        ];
        agree_lens(&image, &reader, address, &lens, &format!("run of {size}"));
        // Cut by `max_len`: text. Cut by the section: not a C string.
        assert_eq!(reader.read_c_string(address, size), Some("b".repeat(size)));
        assert_eq!(
            reader.read_c_string(address, size - 1),
            Some("b".repeat(size - 1))
        );
        assert_eq!(reader.read_c_string(address, size + 1), None);
        assert_eq!(reader.read_c_string(address, 1 << 20), None);
    }
    // The same run in a section that goes on past it, with the terminator
    // in a later chunk than the window.
    let mut content = vec![b'c'; 2500];
    content.push(0);
    let (bytes, address) = with_cstring(&content, 2501);
    let (_file, image, reader) = load_and_open(&bytes);
    let lens = [1024, 1025, 2047, 2048, 2049, 2499, 2500, 2501, 2502];
    agree_lens(&image, &reader, address, &lens, "later terminator");
    assert_eq!(reader.read_c_string(address, 2048), Some("c".repeat(2048)));
}

#[test]
fn a_multi_byte_character_cut_by_max_len_is_left_out() {
    // One run of characters of each width, each a string of its own.
    let strings = ["aaaaaaaa", "éééééé", "€€€€€€", "𝄞𝄞𝄞𝄞𝄞", "a€é𝄞z"];
    let mut content = Vec::new();
    let mut starts = Vec::new();
    for text in strings {
        starts.push(content.len());
        content.extend_from_slice(text.as_bytes());
        content.push(0);
    }
    // And a string that is not UTF-8.
    starts.push(content.len());
    content.extend_from_slice(&[b'o', b'k', 0xe2, 0x82, 0xff, b'x', 0]);
    let (bytes, address) = with_cstring(&content, content.len() as u64);
    let (_file, image, reader) = load_and_open(&bytes);
    let lens: Vec<usize> = (0..=24).collect();
    for (start, text) in starts.iter().zip(strings) {
        let at = address + *start as u64;
        agree_lens(&image, &reader, at, &lens, text);
        for len in 1..text.len() {
            // The whole characters before the cut.
            let end = (0..=len).rev().find(|n| text.is_char_boundary(*n)).unwrap();
            let expected = (end > 0).then(|| text[..end].to_string());
            assert_eq!(reader.read_c_string(at, len), expected, "{text}: {len}");
        }
        assert_eq!(reader.read_c_string(at, 100).as_deref(), Some(text));
    }
    let at = address + *starts.last().unwrap() as u64;
    agree_lens(&image, &reader, at, &lens, "not UTF-8");
}

#[test]
fn an_earlier_section_over_the_cstring_wins_as_in_the_image() {
    let base = fixture_bytes("arm64e-sample");
    let cstring = section_header(&base, "__cstring");
    let address = u64::from_le_bytes(base[cstring + 32..cstring + 40].try_into().unwrap());
    let text = section_header(&base, "__text");
    // The unchanged file reads the string.
    let (_file, image, reader) = load_and_open(&base);
    assert!(image.read_c_string_at_address(address, 64).is_some());
    assert_eq!(
        reader.read_c_string(address, 64),
        image.read_c_string_at_address(address, 64)
    );
    let near: Vec<u64> = (0..0x30).map(|n| address - 8 + n).collect();
    let lens = [0, 1, 4, 18, 64, 300];
    let mut cases: Vec<(&str, Vec<u8>)> = Vec::new();
    // `__text` grows over the cstring: the first section that holds the
    // address is not a string section.
    let mut over = base.clone();
    put_u64(&mut over, text + 40, 0x400);
    cases.push(("code over the strings", over));
    // The first section is zero-fill and covers the address.
    let mut zero = base.clone();
    put_u64(&mut zero, text + 40, 0x400);
    put_u32(&mut zero, text + 64, 0x1);
    cases.push(("zero-fill over the strings", zero));
    // The first section is a string section of its own, elsewhere in the
    // file, over the same addresses.
    let mut other = base.clone();
    put_u64(&mut other, text + 40, 0x400);
    other[text..text + 16].copy_from_slice(b"__cstring\0\0\0\0\0\0\0");
    cases.push(("another cstring over the strings", other));
    let mut checked = 0;
    for (name, bytes) in &cases {
        let (_file, image, reader) = load_and_open(bytes);
        for at in &near {
            let (strings, spans) = agree_lens(&image, &reader, *at, &lens, name);
            checked += strings + spans;
        }
    }
    assert!(checked > 0);
    // The zero-fill section answers nothing where it covers; the string
    // that is under it is not read.
    let (_file, image, reader) = load_and_open(&cases[1].1);
    assert_eq!(image.read_c_string_at_address(address, 64), None);
    assert_eq!(reader.read_c_string(address, 64), None);
    assert_eq!(reader.read_bytes(address, 4), None);
    let (_file, image, reader) = load_and_open(&cases[0].1);
    assert_eq!(image.read_c_string_at_address(address, 64), None);
    assert_eq!(reader.read_c_string(address, 64), None);
    assert!(reader.read_bytes(address, 4).is_some());
}

#[test]
fn a_section_at_file_offset_zero_reads_the_header() {
    let base = fixture_bytes("arm64e-sample");
    let cstring = section_header(&base, "__cstring");
    let address = u64::from_le_bytes(base[cstring + 32..cstring + 40].try_into().unwrap());
    let lens = [0, 1, 4, 18, 32, 64, 300];
    for (name, size) in [("size 18", 18u64), ("size 4096", 4096), ("size 0", 0)] {
        let mut bytes = base.clone();
        put_u32(&mut bytes, cstring + 48, 0);
        put_u64(&mut bytes, cstring + 40, size);
        let (_file, image, reader) = load_and_open(&bytes);
        let mut spans = 0;
        for at in address - 2..address + 40 {
            spans += agree_lens(&image, &reader, at, &lens, name).1;
        }
        if size > 0 {
            // The bytes are the header's.
            assert_eq!(reader.read_bytes(address, 4).as_deref(), Some(&bytes[..4]));
            assert!(spans > 0, "{name}");
        } else {
            assert_eq!(reader.read_bytes(address, 4), None);
        }
    }
}

#[test]
fn two_fat_entries_for_one_slice_are_served_from_it() {
    let thin = fixture_bytes("arm64e-sample");
    // The labels differ (arm64, arm64e) and the ranges are the same.
    let mut bytes = fat_file(&[(ARM64, 0, &thin), (ARM64, 2, &thin)]);
    let first: [u8; 8] = bytes[8 + 8..8 + 16].try_into().unwrap();
    bytes[8 + 20 + 8..8 + 20 + 16].copy_from_slice(&first);
    let file = temp_file(&bytes);
    let image = load(&file.path).expect("loads");
    assert!(image.selected_slice().is_universal);
    let reader = MachoStringReader::open(&file.path).expect("opens");
    assert!(reader.reads_on_demand());
    assert!(agree_everywhere(&file.path) > 0);
    // The other labelling, arm64e first.
    let mut bytes = fat_file(&[(ARM64, 2, &thin), (ARM64, 0, &thin)]);
    let first: [u8; 8] = bytes[8 + 8..8 + 16].try_into().unwrap();
    bytes[8 + 20 + 8..8 + 20 + 16].copy_from_slice(&first);
    let file = temp_file(&bytes);
    assert!(load(&file.path).is_ok());
    assert!(
        MachoStringReader::open(&file.path)
            .expect("opens")
            .reads_on_demand()
    );
    assert!(agree_everywhere(&file.path) > 0);
}

#[cfg(target_os = "linux")]
mod bytes_read {
    use super::*;

    const FILE_SIZE: u64 = 16 * 1024 * 1024;
    /// Reads of one check: of `read_c_string(address, 64)` and
    /// `read_bytes(address, 8)`, at ten addresses.
    const READS: u64 = 10;
    /// What these reads may take by the documentation: a string read scans
    /// at most its window (64 bytes here, less than a scan chunk) and then
    /// reads the string itself; a span read takes its length.
    const PER_READ: u64 = 64 + 64 + 8;
    /// For what the documentation does not count (a read that is rounded
    /// up, the file system's own).
    const SLACK: u64 = 4 * 1024;

    /// `rchar` of this thread counts every `read` the thread makes, so
    /// reads of other test threads do not count.
    fn rchar() -> u64 {
        std::fs::read_to_string("/proc/thread-self/io")
            .expect("read /proc/thread-self/io")
            .lines()
            .find_map(|line| line.strip_prefix("rchar: "))
            .expect("rchar field")
            .trim()
            .parse()
            .expect("rchar number")
    }

    fn padded(bytes: &[u8]) -> Temp {
        let file = temp_file(bytes);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&file.path)
            .expect("open")
            .set_len(FILE_SIZE)
            .expect("pad");
        file
    }

    /// Open reads `prefixes` times [`MAX_HEADER_PREFIX`] at most: one for
    /// a thin file, two (the fat table, the slice's headers) for a
    /// universal file.
    fn check(name: &str, bytes: &[u8], prefixes: u64) {
        let file = padded(bytes);
        // Addresses to read come from the loaded image, before the count.
        let image = load(&file.path).expect("padded file loads");
        let addresses: Vec<u64> = image
            .sections()
            .iter()
            .filter(|section| section.name == "__cstring")
            .map(|section| section.address)
            .collect();
        assert!(!addresses.is_empty(), "{name}");
        let before = rchar();
        let reader = MachoStringReader::open(&file.path).expect("opens");
        let mut found = 0;
        for index in 0..READS {
            let address = addresses[0] + index;
            found += usize::from(reader.read_c_string(address, 64).is_some());
            found += usize::from(reader.read_bytes(address, 8).is_some());
        }
        let read = rchar().saturating_sub(before);
        assert!(reader.reads_on_demand(), "{name}");
        assert!(found > 0, "{name}");
        let limit = prefixes * MAX_HEADER_PREFIX + READS * PER_READ + SLACK;
        assert!(
            read <= limit,
            "{name}: open and {READS} reads took {read} bytes of a {FILE_SIZE} byte file, \
             more than the {limit} the documentation allows"
        );
    }

    #[test]
    fn open_and_a_few_reads_of_a_large_thin_file_read_a_prefix() {
        check("thin", &fixture_bytes("arm64e-sample"), 1);
    }

    #[test]
    fn open_and_a_few_reads_of_a_large_universal_file_read_two_prefixes() {
        check("universal", &fixture_bytes("universal-hello"), 2);
    }

    /// A read with a huge `max_len` reads the string and the chunk that
    /// holds its terminator, not the file.
    #[test]
    fn a_string_read_with_a_huge_max_len_reads_a_chunk_past_the_string() {
        let file = padded(&fixture_bytes("arm64e-sample"));
        let image = load(&file.path).expect("padded file loads");
        let section = image
            .sections()
            .iter()
            .find(|section| section.name == "__cstring")
            .expect("a cstring section");
        let reader = MachoStringReader::open(&file.path).expect("opens");
        let before = rchar();
        let text = reader.read_c_string(section.address, usize::MAX);
        let read = rchar().saturating_sub(before);
        let text = text.expect("a string");
        // The scan takes one chunk of 1024 bytes (the string is in the
        // first), and then the string again.
        assert!(
            read <= 1024 + text.len() as u64 + SLACK,
            "{read} bytes for a string of {}",
            text.len()
        );
    }
}
