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
