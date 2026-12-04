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

/// Checks one address with several lengths. Returns how many strings
/// were read.
fn agree_at(image: &BinaryImage, reader: &MachoStringReader, address: u64, label: &str) -> usize {
    let mut strings = 0;
    for len in [0usize, 1, 2, 7, 64, 300, 5000] {
        let by_image = image.read_c_string_at_address(address, len);
        assert_eq!(
            reader.read_c_string(address, len),
            by_image,
            "{label}: string at {address:#x}, {len} bytes"
        );
        strings += usize::from(by_image.is_some());
        assert_eq!(
            reader.read_bytes(address, len),
            image_bytes(image, address, len),
            "{label}: bytes at {address:#x}, {len} bytes"
        );
    }
    strings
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
            strings += agree_at(&image, &reader, address, &label);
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
            strings += agree_at(&image, &reader, address, &label);
        }
        // Every string start of a section that holds bytes, and one byte
        // into each string.
        if let Some(bytes) = image.bytes_for_section(section) {
            let mut start = 0usize;
            for (index, byte) in bytes.iter().enumerate() {
                if *byte == 0 {
                    for at in [start, start + 1] {
                        strings += agree_at(&image, &reader, section.address + at as u64, &label);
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
        agree_at(&image, &reader, address, &label);
    }
    strings
}

/// The Mach-O files of the fixture directory that the loader takes.
fn loadable_fixtures() -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    let dir = fixture("");
    for entry in std::fs::read_dir(dir).expect("fixture dir") {
        let path = entry.expect("entry").path();
        if !path.is_file() || !looks_like_macho(&path).unwrap_or(false) {
            continue;
        }
        if load(&path).is_ok() {
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            found.push((name, path));
        }
    }
    found.sort();
    found
}

#[test]
fn every_loadable_fixture_agrees_with_its_image() {
    let fixtures = loadable_fixtures();
    let names: Vec<&str> = fixtures.iter().map(|(name, _)| name.as_str()).collect();
    for expected in ["universal-hello", "arm64e-sample", "arm64-stripped"] {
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
    for (name, bytes) in &cases {
        let file = temp_file(bytes);
        if let Err(error) = load(&file.path) {
            wrong.push(format!("{name}: the loader refused it: {error}"));
            continue;
        }
        match MachoStringReader::open(&file.path) {
            Ok(reader) if reader.reads_on_demand() => {
                agree_everywhere(&file.path);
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

/// What a crafted file must do: a reader opens it or fails with the
/// loader's error; where the loader takes the file, every answer equals
/// the image's; huge lengths read nothing.
fn check_crafted(name: &str, bytes: &[u8]) {
    let file = temp_file(bytes);
    let loaded = load(&file.path);
    let reader = match MachoStringReader::open(&file.path) {
        Ok(reader) => reader,
        Err(error) => {
            let by_loader = loaded.err().map(|error| error.to_string());
            assert_eq!(Some(error.to_string()), by_loader, "{name}");
            return;
        }
    };
    let mut addresses = vec![0u64, 1, 0x1000, 0x1_0000_0000, u64::MAX, u64::MAX - 1];
    if let Ok(image) = &loaded {
        for section in image.sections() {
            addresses.push(section.address);
            addresses.push(section.address.wrapping_add(section.size));
        }
        for segment in image.segments() {
            addresses.push(segment.address);
        }
        for address in &addresses {
            agree_at(image, &reader, *address, name);
        }
    }
    for address in &addresses {
        for len in [bytes.len() + 1, 1 << 40, isize::MAX as usize, usize::MAX] {
            if let Ok(image) = &loaded {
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
            } else {
                // Nothing in a file can hold more than the file.
                assert_eq!(reader.read_bytes(*address, len), None, "{name}: {len}");
            }
        }
        // A read of any size must not abort.
        let _ = reader.read_c_string(*address, usize::MAX);
    }
}

#[test]
fn crafted_thin_headers_read_nothing_wrong() {
    let cases = crafted_thin();
    assert!(cases.len() > 30);
    for (name, bytes) in &cases {
        check_crafted(name, bytes);
    }
    // The check is not empty: some crafted files load and are served
    // from their headers, and some are left to the loader.
    let (mut served, mut loaded) = (0, 0);
    for (_, bytes) in &cases {
        let file = temp_file(bytes);
        loaded += usize::from(load(&file.path).is_ok());
        if let Ok(reader) = MachoStringReader::open(&file.path) {
            served += usize::from(reader.reads_on_demand());
        }
    }
    assert!(served > 5 && loaded > 5, "served {served}, loaded {loaded}");
    assert!(served < cases.len(), "every crafted file was served");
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
    for (name, bytes) in &cases {
        check_crafted(name, bytes);
    }
    // The unchanged file is served from its headers.
    let file = temp_file(&good);
    assert!(
        MachoStringReader::open(&file.path)
            .expect("opens")
            .reads_on_demand()
    );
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

#[cfg(target_os = "linux")]
mod bytes_read {
    use super::*;
    use std::sync::Mutex;

    static IO_LOCK: Mutex<()> = Mutex::new(());
    const FILE_SIZE: u64 = 16 * 1024 * 1024;
    const LIMIT: u64 = 256 * 1024;

    /// `rchar` of `/proc/self/io` counts every `read` of the process, so
    /// the checks of this module share one lock; a read by another test
    /// thread in the window would count too.
    fn rchar() -> u64 {
        std::fs::read_to_string("/proc/self/io")
            .expect("read /proc/self/io")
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

    fn check(name: &str, bytes: &[u8]) {
        let _guard = IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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
        for index in 0..10u64 {
            let address = addresses[0] + index;
            found += usize::from(reader.read_c_string(address, 64).is_some());
            found += usize::from(reader.read_bytes(address, 8).is_some());
        }
        let read = rchar().saturating_sub(before);
        assert!(reader.reads_on_demand(), "{name}");
        assert!(found > 0, "{name}");
        assert!(
            read < LIMIT,
            "{name}: open and 10 reads took {read} bytes of a {FILE_SIZE} byte file"
        );
    }

    #[test]
    fn open_and_a_few_reads_of_a_large_thin_file_read_a_prefix() {
        check("thin", &fixture_bytes("arm64e-sample"));
    }

    #[test]
    fn open_and_a_few_reads_of_a_large_universal_file_read_a_prefix() {
        check("universal", &fixture_bytes("universal-hello"));
    }
}
