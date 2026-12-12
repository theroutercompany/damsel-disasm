//! The dyld info ranges (`LC_DYLD_INFO` and `LC_DYLD_INFO_ONLY`) come from
//! the file and are checked before anything reads them, and reading binds
//! is bounded. Every case loads real bytes through the public loader: a
//! fixture whose dyld info command, or a few bytes of a bind stream, is
//! changed by the test itself. A load runs on its own thread with a time
//! guard, so a load that does not return fails the test and does not hang
//! the run.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use damsel_core::LoadTable;
use damsel_macho::load_bytes;

const LC_DYLD_INFO: u32 = 0x22;
const LC_DYLD_INFO_ONLY: u32 = 0x8000_0022;

/// The five ranges of the command, as (name, index of the offset field).
/// The size field follows the offset field.
const RANGES: [(&str, usize); 5] = [
    ("rebase", 0),
    ("bind", 2),
    ("weak bind", 4),
    ("lazy bind", 6),
    ("export", 8),
];

const GUARD: Duration = Duration::from_secs(20);

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin")
}

fn read_fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixtures_dir().join(name)).expect("read fixture")
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

/// File offset of the first dyld info command of a thin 64-bit
/// little-endian Mach-O, found by walking the load commands.
fn dyld_info_command(bytes: &[u8]) -> Option<usize> {
    let word = |offset: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            bytes.get(offset..offset + 4)?.try_into().ok()?,
        ))
    };
    if bytes.get(..4) != Some(&[0xcf, 0xfa, 0xed, 0xfe]) {
        return None;
    }
    let mut offset = 32usize;
    for _ in 0..word(16)? {
        let cmd = word(offset)?;
        if cmd == LC_DYLD_INFO || cmd == LC_DYLD_INFO_ONLY {
            // The whole command must be there.
            word(offset + 48 - 4)?;
            return Some(offset);
        }
        offset = offset.checked_add(word(offset + 4)? as usize)?;
    }
    None
}

/// File offset of field `index` (0 = rebase offset, 1 = rebase size, 2 =
/// bind offset, and so on) of the dyld info command at `command`.
fn field(command: usize, index: usize) -> usize {
    command + 8 + 4 * index
}

#[derive(Debug)]
enum Outcome {
    /// The load returned. `Err` holds the error text. `Ok` holds the
    /// number of imports of an image that has no load diagnostic.
    Returned(Result<usize, String>, Duration),
    /// The load returned an image with load diagnostics: the tables that
    /// were skipped, with the reason of each, and the number of imports.
    Skipped(Vec<(LoadTable, String)>, usize, Duration),
    /// The load panicked.
    Panicked,
    /// The load did not return within the guard.
    TimedOut,
}

/// Loads `bytes` on a separate thread. A panic or a load that outlives
/// the guard is reported as an outcome, not propagated.
fn load_guarded(bytes: Vec<u8>) -> Outcome {
    let (sender, receiver) = mpsc::channel();
    let started = Instant::now();
    std::thread::spawn(move || {
        let result = load_bytes(None, bytes)
            .map(|image| {
                let diagnostics = image
                    .diagnostics()
                    .iter()
                    .map(|diagnostic| (diagnostic.table, diagnostic.message.clone()))
                    .collect::<Vec<_>>();
                (image.imports().len(), diagnostics)
            })
            .map_err(|error| error.to_string());
        let _ = sender.send(result);
    });
    match receiver.recv_timeout(GUARD) {
        Ok(Ok((count, diagnostics))) if diagnostics.is_empty() => {
            Outcome::Returned(Ok(count), started.elapsed())
        }
        Ok(Ok((count, diagnostics))) => Outcome::Skipped(diagnostics, count, started.elapsed()),
        Ok(Err(message)) => Outcome::Returned(Err(message), started.elapsed()),
        Err(mpsc::RecvTimeoutError::Disconnected) => Outcome::Panicked,
        Err(mpsc::RecvTimeoutError::Timeout) => Outcome::TimedOut,
    }
}

#[test]
fn fixture_loads_before_any_change() {
    let bytes = read_fixture("lazy-got-sample");
    let command = dyld_info_command(&bytes).expect("dyld info command");
    // The command is where the load commands say it is, and it has binds.
    assert!(u32_at(&bytes, field(command, 3)) > 0, "bind size");
    match load_guarded(bytes) {
        Outcome::Returned(Ok(count), _) => assert!(count > 0),
        other => panic!("unmodified fixture did not load: {other:?}"),
    }
}

#[test]
fn bind_range_past_the_end_of_the_file_is_skipped_and_named() {
    let mut bytes = read_fixture("lazy-got-sample");
    let command = dyld_info_command(&bytes).expect("dyld info command");
    put_u32(&mut bytes, field(command, 3), 4096);
    match load_guarded(bytes) {
        Outcome::Skipped(diagnostics, _, _) => {
            assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
            assert_eq!(diagnostics[0].0, LoadTable::Bind);
            assert!(
                diagnostics[0].1.contains("outside the file"),
                "{diagnostics:?}"
            );
        }
        other => panic!("a bind range past the end of the file must be skipped: {other:?}"),
    }
}

#[test]
fn a_range_whose_end_overflows_is_skipped_and_named_for_bind_lazy_bind_and_export() {
    // The rebase and weak bind ranges are not read by anything, so a bad
    // one does not stop the load; see the next test.
    for (name, index) in RANGES {
        if name == "rebase" || name == "weak bind" {
            continue;
        }
        for (offset, size) in [
            (u32::MAX, u32::MAX),
            (u32::MAX - 8, 16),
            (0x8000_0000, 0x8000_0000),
        ] {
            let mut bytes = read_fixture("lazy-got-sample");
            let command = dyld_info_command(&bytes).expect("dyld info command");
            put_u32(&mut bytes, field(command, index), offset);
            put_u32(&mut bytes, field(command, index + 1), size);
            let table = match name {
                "bind" => LoadTable::Bind,
                "lazy bind" => LoadTable::LazyBind,
                _ => LoadTable::ExportTrie,
            };
            match load_guarded(bytes) {
                Outcome::Skipped(diagnostics, _, _) => {
                    assert!(
                        diagnostics.iter().any(|(skipped, _)| *skipped == table),
                        "{name}: {diagnostics:?}"
                    );
                }
                other => panic!("{name} range {offset:#x}+{size:#x}: expected a skip: {other:?}"),
            }
        }
    }
}

#[test]
fn a_bad_rebase_or_weak_bind_range_does_not_stop_the_load() {
    let unchanged = match load_guarded(read_fixture("lazy-got-sample")) {
        Outcome::Returned(Ok(count), _) => count,
        other => panic!("fixture did not load: {other:?}"),
    };
    for (name, index) in RANGES {
        if name != "rebase" && name != "weak bind" {
            continue;
        }
        for (offset, size) in [(u32::MAX, u32::MAX), (u32::MAX - 8, 16), (0x4000_0000, 64)] {
            let mut bytes = read_fixture("lazy-got-sample");
            let command = dyld_info_command(&bytes).expect("dyld info command");
            put_u32(&mut bytes, field(command, index), offset);
            put_u32(&mut bytes, field(command, index + 1), size);
            match load_guarded(bytes) {
                Outcome::Returned(Ok(count), _) => assert_eq!(count, unchanged, "{name}"),
                other => panic!("{name} range {offset:#x}+{size:#x} must load: {other:?}"),
            }
        }
    }
}

/// A load result reduced to what two loads are compared by.
fn summary(bytes: Vec<u8>) -> String {
    match load_guarded(bytes) {
        Outcome::Returned(Ok(count), _) => format!("ok, {count} imports"),
        Outcome::Returned(Err(message), _) => format!("error: {message}"),
        Outcome::Skipped(diagnostics, count, _) => {
            format!("skipped {diagnostics:?}, {count} imports")
        }
        other => format!("{other:?}"),
    }
}

#[test]
fn a_range_of_size_zero_is_not_read_whatever_its_offset() {
    // Nothing is read from a range of size 0, so its offset cannot change
    // the result of the load. The reference is the same file with the
    // offset 0.
    let mut compared = 0;
    for (name, original) in mach_o_fixtures() {
        let len = original.len() as u32;
        for (range, index) in RANGES {
            let command = dyld_info_command(&original).expect("dyld info command");
            let mut reference = original.clone();
            put_u32(&mut reference, field(command, index), 0);
            put_u32(&mut reference, field(command, index + 1), 0);
            let expected = summary(reference);
            for offset in [1, len / 2, len - 1, len, len + 1, u32::MAX] {
                let mut bytes = original.clone();
                put_u32(&mut bytes, field(command, index), offset);
                put_u32(&mut bytes, field(command, index + 1), 0);
                assert_eq!(
                    summary(bytes),
                    expected,
                    "{name}, {range} offset {offset:#x}"
                );
                compared += 1;
            }
        }
    }
    assert!(compared >= 90, "{compared} cases");
}

/// `lazy-got-sample` with its bind stream replaced by `stream`, which must
/// fit where the old one was.
fn with_stream(stream: &[u8]) -> Vec<u8> {
    let mut bytes = read_fixture("lazy-got-sample");
    let command = dyld_info_command(&bytes).expect("dyld info command");
    let offset = u32_at(&bytes, field(command, 2)) as usize;
    let size = u32_at(&bytes, field(command, 3)) as usize;
    assert!(
        stream.len() <= size,
        "the stream fits where the old one was"
    );
    let mut padded = stream.to_vec();
    padded.resize(size, 0);
    bytes[offset..offset + size].copy_from_slice(&padded);
    bytes
}

/// Loads `bytes` and returns the imports as (dylib, name, address).
fn imports_of(bytes: Vec<u8>) -> Result<Vec<(String, String, Option<u64>)>, String> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let result = load_bytes(None, bytes)
            .map(|image| {
                image
                    .imports()
                    .iter()
                    .map(|import| (import.dylib.clone(), import.name.clone(), import.address))
                    .collect()
            })
            .map_err(|error| error.to_string());
        let _ = sender.send(result);
    });
    receiver.recv_timeout(GUARD).expect("the load returns")
}

/// Loads `bytes`, which must load, and returns the messages of its load
/// diagnostics.
fn diagnostics_of(bytes: Vec<u8>) -> Vec<String> {
    match load_guarded(bytes) {
        Outcome::Skipped(diagnostics, _, _) => diagnostics
            .into_iter()
            .map(|(_, message)| message)
            .collect(),
        other => panic!("expected a load with diagnostics: {other:?}"),
    }
}

#[test]
fn threaded_binds_list_their_names_and_claim_no_slot() {
    // The first operand byte of the table size (0x90) is also the opcode
    // for a bind, and 0x01 is an end-of-sequence opcode. If the operand
    // were read as opcodes, `_a` would be bound to a slot.
    let imports = imports_of(with_stream(&[
        0x11, // library 1
        0x40, b'_', b'a', 0, // symbol "_a"
        0xd0, 0x90, 0x01, // threaded: table of 144 entries
        0x90, // adds "_a" to the table
        0x40, b'_', b'b', 0,    // symbol "_b"
        0x90, // adds "_b" to the table
        0xd1, // apply: not interpreted
    ]))
    .expect("a threaded stream loads");
    for name in ["_a", "_b"] {
        let found: Vec<_> = imports.iter().filter(|import| import.1 == name).collect();
        assert_eq!(found.len(), 1, "{name}: {imports:?}");
        assert_eq!(found[0].2, None, "{name} claims no slot");
    }
}

#[test]
fn a_threaded_table_size_over_the_cap_is_skipped_and_named() {
    let mut stream = vec![0xd0];
    stream.extend_from_slice(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x01]); // 2^35
    let messages = diagnostics_of(with_stream(&stream));
    assert!(messages[0].contains("bind stream"), "{messages:?}");
}

#[test]
fn a_library_ordinal_keeps_its_full_value() {
    // 256 is not library 0, and a library the file does not have skips
    // the stream.
    for ordinal in [&[0x80, 0x02][..], &[0x81, 0x02][..], &[0x05][..]] {
        let mut stream = vec![0x20];
        stream.extend_from_slice(ordinal);
        stream.extend_from_slice(&[0x40, b'_', b'a', 0, 0x72, 0x00, 0x90]);
        let messages = diagnostics_of(with_stream(&stream));
        assert!(messages[0].contains("library"), "{messages:?}");
    }
}

#[test]
fn special_library_ordinals_name_what_they_stand_for() {
    for (immediate, expected) in [
        (0x0, "self"),
        (0xf, "main-executable"),
        (0xe, "flat-lookup"),
        (0xd, "weak-lookup"),
    ] {
        let imports = imports_of(with_stream(&[
            0x11, // library 1, replaced by the special ordinal
            0x30 | immediate,
            0x40,
            b'_',
            b'a',
            0,
            0x72,
            0x00,
            0x90,
        ]))
        .expect("a special ordinal loads");
        let found: Vec<_> = imports.iter().filter(|import| import.1 == "_a").collect();
        assert_eq!(found.len(), 1, "{imports:?}");
        assert_eq!(found[0].0, expected);
    }
    // A later library ordinal replaces the special one.
    let imports = imports_of(with_stream(&[
        0x3e, 0x11, 0x40, b'_', b'a', 0, 0x72, 0x00, 0x90,
    ]))
    .expect("loads");
    let found: Vec<_> = imports.iter().filter(|import| import.1 == "_a").collect();
    assert_eq!(found[0].0, "/usr/lib/libSystem.B.dylib");
}

#[test]
fn a_bind_slot_outside_its_segment_is_skipped_and_named() {
    // Segment 2 is a few pages. A slot at 1 GiB is outside it.
    let messages = diagnostics_of(with_stream(&[
        0x11, 0x40, b'_', b'a', 0, 0x72, 0x80, 0x80, 0x80, 0x80, 0x04, 0x90,
    ]));
    assert!(messages[0].contains("segment"), "{messages:?}");
}

/// The bind stream of `lazy-got-sample`, replaced by one that sets a
/// segment, a library and a symbol and then binds `count` slots with one
/// repeat opcode. The stream is short; what it describes is large.
fn with_repeating_bind(count: u64) -> Vec<u8> {
    let mut bytes = read_fixture("lazy-got-sample");
    let command = dyld_info_command(&bytes).expect("dyld info command");
    let offset = u32_at(&bytes, field(command, 2)) as usize;
    let size = u32_at(&bytes, field(command, 3)) as usize;
    let mut stream = vec![
        0x11, // set dylib ordinal 1
        0x40, b'_', b'x', 0,    // set symbol "_x"
        0x51, // set type pointer
        0x72, 0x00, // segment 2, offset 0
        0xc0, // bind `count` times
    ];
    let mut value = count;
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            stream.push(byte);
            break;
        }
        stream.push(byte | 0x80);
    }
    stream.push(0); // skip 0
    assert!(
        stream.len() <= size,
        "the stream fits where the old one was"
    );
    stream.resize(size, 0);
    bytes[offset..offset + size].copy_from_slice(&stream);
    bytes
}

#[test]
fn a_short_stream_that_describes_a_huge_number_of_binds_is_skipped_and_named() {
    // The work is bounded by what the stream describes, so the stream is
    // skipped and the image does not hold millions of imports.
    match load_guarded(with_repeating_bind(2_000_000)) {
        Outcome::Skipped(diagnostics, count, _) => {
            assert!(diagnostics[0].1.contains("bind"), "{diagnostics:?}");
            assert!(count < 1000, "{count} imports");
        }
        other => panic!("an over-describing bind stream must be skipped: {other:?}"),
    }
}

#[test]
fn a_bind_stream_with_a_modest_repeat_count_still_loads() {
    match load_guarded(with_repeating_bind(100)) {
        Outcome::Returned(Ok(count), _) => assert!(count >= 100, "{count}"),
        other => panic!("a modest repeat count must load: {other:?}"),
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound.max(1)
    }
}

fn mach_o_fixtures() -> Vec<(String, Vec<u8>)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read fixture dir") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut paths = Vec::new();
    walk(&fixtures_dir(), &mut paths);
    paths.sort();
    paths
        .into_iter()
        .filter_map(|path| {
            let bytes = std::fs::read(&path).ok()?;
            dyld_info_command(&bytes)?;
            // Only fixtures that load unchanged are worth mutating.
            let loads = load_bytes(None, bytes.clone()).is_ok();
            let name = path.file_name()?.to_string_lossy().into_owned();
            loads.then_some((name, bytes))
        })
        .collect()
}

#[test]
fn seeded_mutations_of_the_dyld_info_and_the_bind_streams_always_return() {
    let fixtures = mach_o_fixtures();
    assert!(
        fixtures.len() >= 3,
        "{} fixtures with dyld info",
        fixtures.len()
    );
    let mut rng = Rng(0x2b27_2b27_9e37_79b9);
    let mut failures = Vec::new();
    let mut slowest = Duration::ZERO;
    let mut errors = 0usize;
    let mutations = 3000;
    for round in 0..mutations {
        let (name, original) = &fixtures[rng.below(fixtures.len() as u64) as usize];
        let mut bytes = original.clone();
        let len = bytes.len() as u32;
        let command = dyld_info_command(&bytes).expect("dyld info command");
        let description;
        match rng.below(3) {
            0 => {
                // All five ranges, the export range (fields 8 and 9)
                // included. The bytes of the export trie are mutated below.
                let index = rng.below(10) as usize;
                let interesting = [
                    1,
                    len - 1,
                    len,
                    len + 1,
                    u32::MAX,
                    u32::MAX - 7,
                    0x8000_0000,
                    4096,
                    rng.next() as u32,
                    rng.below(len as u64) as u32,
                ];
                let value = interesting[rng.below(interesting.len() as u64) as usize];
                put_u32(&mut bytes, field(command, index), value);
                description = format!("field {index} = {value:#x}");
            }
            1 => {
                let (_, index) = RANGES[rng.below(5) as usize];
                let offset = rng.below(len as u64 + 64) as u32;
                let size = rng.below(0x3000) as u32;
                // A bind stream that starts at the very top of the file
                // is covered by its own case.
                let offset = if index == 2 || index == 6 {
                    offset.max(1)
                } else {
                    offset
                };
                put_u32(&mut bytes, field(command, index), offset);
                put_u32(&mut bytes, field(command, index + 1), size);
                description = format!("range {index}: {offset:#x}+{size:#x}");
            }
            _ => {
                let (_, index) = RANGES[[1, 3, 4][rng.below(3) as usize]];
                let start = u32_at(&bytes, field(command, index)) as usize;
                let size = u32_at(&bytes, field(command, index + 1)) as usize;
                let stream_end = (start + size).min(bytes.len());
                if start >= stream_end {
                    continue;
                }
                let count = 1 + rng.below(4);
                for _ in 0..count {
                    let at = start + rng.below((stream_end - start) as u64) as usize;
                    bytes[at] = rng.next() as u8;
                }
                description = format!("{count} byte(s) in the stream at {start:#x}");
            }
        }
        match load_guarded(bytes) {
            Outcome::Returned(result, elapsed) => {
                slowest = slowest.max(elapsed);
                errors += result.is_err() as usize;
            }
            Outcome::Skipped(_, _, elapsed) => {
                slowest = slowest.max(elapsed);
                errors += 1;
            }
            other => {
                failures.push(format!("round {round}, {name}, {description}: {other:?}"));
                if matches!(other, Outcome::TimedOut) {
                    break;
                }
            }
        }
    }
    eprintln!(
        "slowest load {slowest:?}, {errors} of {mutations} mutations were errors or skipped tables"
    );
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(
        errors > 0,
        "no mutation produced an error or a skipped table: the mutations do nothing"
    );
}

#[test]
fn a_bind_stream_that_starts_at_the_top_of_the_file_is_skipped() {
    // The stream is then the Mach-O header read as opcodes, which describe
    // tens of millions of binds.
    let mut bytes = read_fixture("lazy-got-sample");
    let command = dyld_info_command(&bytes).expect("dyld info command");
    put_u32(&mut bytes, field(command, 2), 0);
    match load_guarded(bytes) {
        Outcome::Skipped(diagnostics, _, elapsed) => {
            assert!(diagnostics[0].1.contains("bind"), "{diagnostics:?}");
            assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
        }
        other => panic!("a stream that over-describes must be skipped: {other:?}"),
    }
}
