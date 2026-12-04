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
    /// The load returned. `Err` holds the error text.
    Returned(Result<usize, String>, Duration),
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
            .map(|image| image.imports().len())
            .map_err(|error| error.to_string());
        let _ = sender.send(result);
    });
    match receiver.recv_timeout(GUARD) {
        Ok(result) => Outcome::Returned(result, started.elapsed()),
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
fn bind_range_past_the_end_of_the_file_is_reported() {
    let mut bytes = read_fixture("lazy-got-sample");
    let command = dyld_info_command(&bytes).expect("dyld info command");
    put_u32(&mut bytes, field(command, 3), 4096);
    match load_guarded(bytes) {
        Outcome::Returned(Err(message), _) => {
            assert!(message.contains("LC_DYLD_INFO"), "{message}");
            assert!(message.contains("bind range"), "{message}");
        }
        other => panic!("a bind range past the end of the file must be an error: {other:?}"),
    }
}

#[test]
fn a_range_whose_end_overflows_is_reported_for_each_of_the_five() {
    for (name, index) in RANGES {
        for (offset, size) in [
            (u32::MAX, u32::MAX),
            (u32::MAX - 8, 16),
            (0x8000_0000, 0x8000_0000),
        ] {
            let mut bytes = read_fixture("lazy-got-sample");
            let command = dyld_info_command(&bytes).expect("dyld info command");
            put_u32(&mut bytes, field(command, index), offset);
            put_u32(&mut bytes, field(command, index + 1), size);
            match load_guarded(bytes) {
                Outcome::Returned(Err(message), _) => {
                    assert!(message.contains("LC_DYLD_INFO"), "{name}: {message}");
                    assert!(
                        message.contains(&format!("{name} range")),
                        "{name}: {message}"
                    );
                }
                other => panic!("{name} range {offset:#x}+{size:#x}: expected an error: {other:?}"),
            }
        }
    }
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
fn a_short_stream_that_describes_a_huge_number_of_binds_returns_an_error() {
    // The work is bounded by what the stream describes, so the result is
    // an error and not millions of imports.
    match load_guarded(with_repeating_bind(2_000_000)) {
        Outcome::Returned(Err(message), _) => {
            assert!(message.contains("bind"), "{message}");
        }
        other => panic!("an over-describing bind stream must be an error: {other:?}"),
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
                let (_, index) = RANGES[if rng.below(2) == 0 { 1 } else { 3 }];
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
            other => {
                failures.push(format!("round {round}, {name}, {description}: {other:?}"));
                if matches!(other, Outcome::TimedOut) {
                    break;
                }
            }
        }
    }
    eprintln!("slowest load {slowest:?}, {errors} of {mutations} mutations were errors");
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(
        errors > 0,
        "no mutation produced an error: the mutations do nothing"
    );
}

#[test]
fn a_bind_stream_that_starts_at_the_top_of_the_file_returns() {
    // The stream is then the Mach-O header read as opcodes, which describe
    // tens of millions of binds.
    let mut bytes = read_fixture("lazy-got-sample");
    let command = dyld_info_command(&bytes).expect("dyld info command");
    put_u32(&mut bytes, field(command, 2), 0);
    match load_guarded(bytes) {
        Outcome::Returned(Err(message), elapsed) => {
            assert!(message.contains("bind"), "{message}");
            assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
        }
        other => panic!("a stream that over-describes must be an error: {other:?}"),
    }
}
