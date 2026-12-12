//! `ElfStringReader` and `looks_like_elf` against the full loader: the
//! reader that reads only headers gives the answers of the loaded image.

use damsel_elf::{ElfStringReader, load, looks_like_elf, read_elf_c_string, synth};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(name)
}

fn temp_file(name: &str, bytes: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("damsel-elf-peek-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("file");
    std::fs::write(&path, bytes).expect("write");
    path
}

/// Addresses around and across every segment of the loaded image, each
/// with several lengths: the reader and the image must agree on all of
/// them. Returns how many strings were read.
fn agree_everywhere(path: &Path) -> usize {
    let image = load(path).expect("loads");
    let reader = ElfStringReader::open(path).expect("opens");
    let mut strings = 0;
    for segment in &image.segments {
        let span = segment.size.max(segment.file_size).saturating_add(64);
        let step = (span / 3000).max(1);
        let start = segment.address.saturating_sub(32);
        let mut address = start;
        while address < start.saturating_add(span) {
            for len in [1usize, 2, 7, 64, 300, 5000] {
                let by_image = read_elf_c_string(&image, address, len);
                let by_reader = reader.read_c_string(address, len);
                assert_eq!(
                    by_reader,
                    by_image,
                    "{} at {address:#x}, {len} bytes",
                    path.display()
                );
                strings += usize::from(by_image.is_some());
            }
            address += step;
        }
    }
    for address in [0u64, 1, u64::MAX, u64::MAX - 3] {
        assert_eq!(
            reader.read_c_string(address, 16),
            read_elf_c_string(&image, address, 16)
        );
    }
    strings
}

#[test]
fn linked_fixtures_are_served_from_their_headers_with_the_image_s_answers() {
    for name in ["elf-x86_64-sample", "elf-aarch64-sample"] {
        let path = fixture(name);
        assert!(looks_like_elf(&path).expect("read"));
        assert!(
            ElfStringReader::open(&path)
                .expect("opens")
                .reads_on_demand(),
            "{name}"
        );
        assert!(agree_everywhere(&path) > 0, "{name}: no string was read");
    }
}

#[test]
fn built_fixtures_agree_with_the_image() {
    for (name, bytes) in [
        ("static-exec", synth::static_exec()),
        ("nosections", synth::elf_nosections()),
        ("shared-object", synth::shared_object()),
    ] {
        let path = temp_file(name, &bytes);
        assert!(
            ElfStringReader::open(&path)
                .expect("opens")
                .reads_on_demand(),
            "{name}"
        );
        agree_everywhere(&path);
        std::fs::remove_file(&path).ok();
    }
}

#[test]
fn an_object_file_is_loaded_in_full_and_agrees() {
    for name in ["elf-object-x86_64.o", "elf-object-arm64.o"] {
        let path = fixture(name);
        assert!(
            !ElfStringReader::open(&path)
                .expect("opens")
                .reads_on_demand(),
            "{name}"
        );
        agree_everywhere(&path);
    }
}

/// This test binary is a large linked file where the host is Linux.
#[test]
fn the_running_test_binary_agrees_with_its_image() {
    let path = std::env::current_exe().expect("test binary");
    if !looks_like_elf(&path).expect("read") {
        return;
    }
    assert!(
        ElfStringReader::open(&path)
            .expect("opens")
            .reads_on_demand()
    );
    assert!(agree_everywhere(&path) > 100);
}

#[test]
fn a_file_the_loader_refuses_is_refused_with_the_loader_s_error() {
    let mut big_endian = synth::static_exec();
    big_endian[5] = 2;
    let mut elf32 = synth::static_exec();
    elf32[4] = 1;
    let mut other_machine = synth::static_exec();
    other_machine[18] = 3; // EM_386
    other_machine[19] = 0;
    let cases: [(&str, Vec<u8>); 7] = [
        ("empty", Vec::new()),
        ("short", b"\x7fELF\x02\x01".to_vec()),
        ("text", b"not an elf file at all, only text".to_vec()),
        (
            "macho",
            vec![
                0xcf, 0xfa, 0xed, 0xfe, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        ),
        ("big-endian", big_endian),
        ("elf32", elf32),
        ("other-machine", other_machine),
    ];
    for (name, bytes) in cases {
        let path = temp_file(name, &bytes);
        assert_eq!(
            looks_like_elf(&path).expect("read"),
            bytes.starts_with(b"\x7fELF"),
            "{name}"
        );
        let by_loader = load(&path).err().map(|error| error.to_string());
        let by_reader = ElfStringReader::open(&path)
            .err()
            .map(|error| error.to_string());
        assert!(by_loader.is_some(), "{name}: the loader took it");
        assert_eq!(by_reader, by_loader, "{name}");
        std::fs::remove_file(&path).ok();
    }
}

#[test]
fn a_program_header_table_far_into_the_file_goes_to_the_loader() {
    // Move the table past the prefix the reader takes: pad the file and
    // point e_phoff at a copy of the table there.
    let mut bytes = synth::shared_object();
    let phoff = u64::from_le_bytes(bytes[32..40].try_into().unwrap()) as usize;
    let phnum = u16::from_le_bytes(bytes[56..58].try_into().unwrap()) as usize;
    let table = bytes[phoff..phoff + phnum * 56].to_vec();
    let far = (damsel_elf::MAX_HEADER_PREFIX as usize).max(bytes.len()) + 4096;
    bytes.resize(far, 0);
    bytes.extend_from_slice(&table);
    bytes[32..40].copy_from_slice(&(far as u64).to_le_bytes());
    let path = temp_file("far-table", &bytes);
    assert!(load(&path).is_ok());
    assert!(
        !ElfStringReader::open(&path)
            .expect("opens")
            .reads_on_demand()
    );
    assert!(agree_everywhere(&path) > 0);
    std::fs::remove_file(&path).ok();
}

#[test]
fn a_length_no_file_can_hold_reads_nothing() {
    // A segment that claims every byte there is, asked for more bytes
    // than a buffer can have: the loaded image answers `None`.
    let mut bytes = synth::shared_object();
    let phoff = u64::from_le_bytes(bytes[32..40].try_into().unwrap()) as usize;
    let phnum = u16::from_le_bytes(bytes[56..58].try_into().unwrap()) as usize;
    let entry = (0..phnum)
        .map(|index| phoff + index * 56)
        .find(|entry| bytes[*entry..*entry + 4] == 1u32.to_le_bytes())
        .expect("a PT_LOAD");
    bytes[entry + 8..entry + 16].copy_from_slice(&0u64.to_le_bytes());
    bytes[entry + 16..entry + 24].copy_from_slice(&0u64.to_le_bytes());
    bytes[entry + 32..entry + 40].copy_from_slice(&u64::MAX.to_le_bytes());
    let path = temp_file("huge-span", &bytes);
    let image = load(&path).expect("loads");
    let reader = ElfStringReader::open(&path).expect("opens");
    assert!(reader.reads_on_demand());
    for len in [bytes.len() + 1, 1 << 40, isize::MAX as usize, usize::MAX] {
        assert_eq!(read_elf_c_string(&image, 0, len), None, "{len}");
        assert_eq!(reader.read_c_string(0, len), None, "{len}");
    }
    // Up to the end of the file the two still agree.
    for len in [1, 64, bytes.len()] {
        assert_eq!(
            reader.read_c_string(0, len),
            read_elf_c_string(&image, 0, len),
            "{len}"
        );
    }
    std::fs::remove_file(&path).ok();
}

#[test]
fn a_missing_file_is_an_error() {
    let path = std::env::temp_dir().join("damsel-elf-peek-no-such-file");
    assert!(looks_like_elf(&path).is_err());
    assert!(ElfStringReader::open(&path).is_err());
}

/// `e_phoff` 0 means no program header table whatever `e_phnum` says. The
/// loader maps nothing for such a file; the reader must not take the ELF
/// header and what follows for program headers.
#[test]
fn a_file_with_no_program_header_table_is_not_read_from_its_first_bytes() {
    let mut bytes = std::fs::read(fixture("elf-x86_64-dynamic")).expect("fixture");
    // A string to point a made-up PT_LOAD at: the first run of printable
    // bytes past the headers that ends in a NUL.
    let text_at = (0x200..bytes.len() - 8)
        .find(|&at| bytes[at..at + 6].iter().all(|b| b.is_ascii_alphabetic()) && bytes[at + 6] == 0)
        .expect("a short string");
    // With e_phoff 0 and three entries, entry 2 sits at bytes 112..168.
    bytes[0x20..0x28].copy_from_slice(&0u64.to_le_bytes());
    bytes[0x38..0x3a].copy_from_slice(&3u16.to_le_bytes());
    let entry = 2 * 56;
    bytes[entry..entry + 4].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
    bytes[entry + 4..entry + 8].copy_from_slice(&4u32.to_le_bytes());
    bytes[entry + 8..entry + 16].copy_from_slice(&(text_at as u64).to_le_bytes());
    bytes[entry + 16..entry + 24].copy_from_slice(&0x7000_0000u64.to_le_bytes());
    bytes[entry + 32..entry + 40].copy_from_slice(&16u64.to_le_bytes());
    bytes[entry + 40..entry + 48].copy_from_slice(&16u64.to_le_bytes());
    let path = temp_file("no-phoff", &bytes);

    let image = load(&path).expect("loads");
    assert_eq!(
        read_elf_c_string(&image, 0x7000_0000, 16),
        None,
        "the loader maps nothing"
    );
    let reader = ElfStringReader::open(&path).expect("opens");
    assert_eq!(reader.read_c_string(0x7000_0000, 16), None);
}
