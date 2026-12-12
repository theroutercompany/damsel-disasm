//! The export trie comes from the file, so reading it is bounded: every
//! read stays inside the declared range, a node is visited once, the depth
//! is limited, and a library ordinal must name a library.
//!
//! Every case loads real bytes through the public loader: a fixture whose
//! export range is pointed at a trie that the test builds.
//!
//! A trie that loops back on itself makes an unbounded reader recurse
//! until the stack overflows, which aborts the process; that cannot be
//! caught, and it would take the test run with it. So each malformed case
//! loads in a child process, which is this test binary run again with an
//! environment switch, and the test asserts on the child's exit status and
//! on what it printed. A defect then fails one test and does not end the
//! run. The comparisons with the parsing dependency run in this process,
//! because they use valid tries only.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use damsel_core::LoadTable;
use damsel_macho::load_bytes;

const LC_DYLD_INFO: u32 = 0x22;
const LC_DYLD_INFO_ONLY: u32 = 0x8000_0022;
const LC_DYLD_EXPORTS_TRIE: u32 = 0x8000_0033;

const GUARD: Duration = Duration::from_secs(20);
const CHILD_GUARD: Duration = Duration::from_secs(120);

const CASE_ENV: &str = "DAMSEL_EXPORT_TRIE_CASE";
const MUTATE_ENV: &str = "DAMSEL_EXPORT_TRIE_MUTATE";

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

/// The positions of the export offset and size fields of the command that
/// names the export trie of a thin 64-bit little-endian Mach-O. The last
/// such command wins, as it does in the loader.
fn export_fields(bytes: &[u8]) -> Option<(usize, usize)> {
    let word = |offset: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            bytes.get(offset..offset + 4)?.try_into().ok()?,
        ))
    };
    if bytes.get(..4) != Some(&[0xcf, 0xfa, 0xed, 0xfe]) {
        return None;
    }
    let mut found = None;
    let mut offset = 32usize;
    for _ in 0..word(16)? {
        let cmd = word(offset)?;
        match cmd {
            LC_DYLD_INFO | LC_DYLD_INFO_ONLY => {
                word(offset + 48 - 4)?;
                found = Some((offset + 8 + 4 * 8, offset + 8 + 4 * 9));
            }
            LC_DYLD_EXPORTS_TRIE => {
                word(offset + 16 - 4)?;
                found = Some((offset + 8, offset + 12));
            }
            _ => {}
        }
        offset = offset.checked_add(word(offset + 4)? as usize)?;
    }
    found
}

/// The number of libraries the parsing dependency lists, `self` included.
fn library_count(bytes: &[u8]) -> usize {
    goblin::mach::MachO::parse(bytes, 0)
        .expect("parse fixture")
        .libs
        .len()
}

/// `fixture` with `trie` appended to the file and the export range pointed
/// at it, followed by `padding` bytes of `fill` that the range does not
/// cover.
fn with_trie(fixture: &[u8], trie: &[u8], padding: usize, fill: u8) -> Vec<u8> {
    let (offset_field, size_field) = export_fields(fixture).expect("export command");
    let mut bytes = fixture.to_vec();
    let start = bytes.len() as u32;
    bytes.extend_from_slice(trie);
    bytes.extend(std::iter::repeat_n(fill, padding));
    put_u32(&mut bytes, offset_field, start);
    put_u32(&mut bytes, size_field, trie.len() as u32);
    bytes
}

fn uleb(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// A ULEB128 of `width` bytes: the same value, with padding. Padding keeps
/// the size of a node independent of the offsets it holds.
fn uleb_padded(value: u64, width: usize) -> Vec<u8> {
    let mut out = uleb(value);
    assert!(out.len() <= width);
    while out.len() < width {
        let last = out.len() - 1;
        out[last] |= 0x80;
        out.push(0);
    }
    out
}

/// One node: the terminal information, then the children as (label,
/// offset), the offsets in `width` bytes.
fn node(terminal: &[u8], children: &[(&[u8], u64)], width: usize) -> Vec<u8> {
    let mut out = uleb(terminal.len() as u64);
    out.extend_from_slice(terminal);
    out.extend(uleb(children.len() as u64));
    for (label, offset) in children {
        out.extend_from_slice(label);
        out.push(0);
        out.extend(uleb_padded(*offset, width));
    }
    out
}

/// Terminal information of a regular export at `address`.
fn regular(address: u64) -> Vec<u8> {
    let mut out = uleb(0);
    out.extend(uleb(address));
    out
}

/// Terminal information of a re-export of `name` from library `ordinal`.
fn reexport(ordinal: u64, name: &[u8]) -> Vec<u8> {
    let mut out = uleb(0x08);
    out.extend(uleb(ordinal));
    out.extend_from_slice(name);
    out.push(0);
    out
}

#[derive(Debug)]
enum Expect {
    /// The load succeeds with no exports, and a load diagnostic for the
    /// export trie whose text contains this.
    Error(&'static str),
    /// The load succeeds with this many exports.
    Exports(usize),
}

/// A case: the file to load and what the load must do.
fn case(name: &str) -> (Vec<u8>, Expect) {
    let fixture = read_fixture("lazy-got-sample");
    let libs = library_count(&fixture) as u64;
    match name {
        "empty_trie" => (with_trie(&fixture, &[], 0, 0), Expect::Exports(0)),
        "single_terminal_root" => (
            with_trie(&fixture, &node(&regular(0x10), &[], 1), 0, 0),
            Expect::Exports(1),
        ),
        "self_cycle" => (
            with_trie(&fixture, &node(&[], &[(b"_a", 0)], 1), 64, 0),
            Expect::Error("reached twice"),
        ),
        "ancestor_cycle" => {
            let first = node(&[], &[(b"_a", 0)], 1);
            let second_offset = first.len() as u64;
            let mut trie = node(&[], &[(b"_a", second_offset)], 1);
            assert_eq!(trie.len() as u64, second_offset);
            // The second node points back at the root.
            trie.extend(node(&[], &[(b"_b", 0)], 1));
            (
                with_trie(&fixture, &trie, 64, 0),
                Expect::Error("reached twice"),
            )
        }
        "terminal_node_cycle" => {
            // A terminal node whose child is the node itself.
            let trie = node(&regular(0x20), &[(b"_a", 0)], 1);
            (
                with_trie(&fixture, &trie, 64, 0),
                Expect::Error("reached twice"),
            )
        }
        "node_reached_from_two_parents" => {
            let root_len = node(&[], &[(b"_a", 0), (b"_b", 0)], 1).len() as u64;
            let mut trie = node(&[], &[(b"_a", root_len), (b"_b", root_len)], 1);
            trie.extend(node(&regular(0x30), &[], 1));
            (
                with_trie(&fixture, &trie, 64, 0),
                Expect::Error("reached twice"),
            )
        }
        "chain_deeper_than_the_limit" => {
            // 100,000 nodes in a chain, each one edge of one byte.
            const NODES: u64 = 100_000;
            let size = node(&[], &[(b"a", 0)], 4).len() as u64;
            let mut trie = Vec::new();
            for index in 0..NODES - 1 {
                trie.extend(node(&[], &[(b"a", (index + 1) * size)], 4));
            }
            trie.extend(node(&regular(0x40), &[], 4));
            (
                with_trie(&fixture, &trie, 64, 0),
                Expect::Error("deeper than"),
            )
        }
        "child_offset_past_the_range" => {
            // The file goes on past the range, so the offset names bytes
            // of the file.
            let trie = node(&[], &[(b"_a", 5000)], 2);
            (
                with_trie(&fixture, &trie, 20_000, 0),
                Expect::Error("outside the trie"),
            )
        }
        "terminal_size_past_the_range" => {
            let trie = [200u8, 0, 0, 0];
            (
                with_trie(&fixture, &trie, 400, 0),
                Expect::Error("terminal information"),
            )
        }
        "terminal_payload_longer_than_its_size" => {
            // Terminal size 1 holds the flags byte; the address would be
            // read from the byte that holds the number of children.
            let trie = [1u8, 0x00, 0x00, 0x00];
            (
                with_trie(&fixture, &trie, 64, 0),
                Expect::Error("terminal information"),
            )
        }
        "reexport_ordinal_one_past_the_libraries" => {
            let child = node(&reexport(libs, b""), &[], 1);
            let mut trie = node(&[], &[(b"_a", 0)], 1);
            let offset = trie.len() as u64;
            trie = node(&[], &[(b"_a", offset)], 1);
            trie.extend(child);
            (
                with_trie(&fixture, &trie, 64, 0),
                Expect::Error("library ordinal"),
            )
        }
        "reexport_ordinal_far_past_the_libraries" => {
            let child = node(&reexport(u64::MAX, b""), &[], 1);
            let offset = node(&[], &[(b"_a", 0)], 1).len() as u64;
            let mut trie = node(&[], &[(b"_a", offset)], 1);
            trie.extend(child);
            (
                with_trie(&fixture, &trie, 64, 0),
                Expect::Error("library ordinal"),
            )
        }
        "reexport_ordinal_of_the_last_library" | "reexport_ordinal_zero" => {
            let ordinal = if name.ends_with("zero") { 0 } else { libs - 1 };
            let child = node(&reexport(ordinal, b"_target"), &[], 1);
            let offset = node(&[], &[(b"_a", 0)], 1).len() as u64;
            let mut trie = node(&[], &[(b"_a", offset)], 1);
            trie.extend(child);
            (with_trie(&fixture, &trie, 64, 0), Expect::Exports(1))
        }
        "unterminated_edge_label" => {
            // The label runs to the end of the range. The bytes after the
            // range are not zero, so a reader that goes past the range
            // does not find the end of the label there either.
            let trie = [0u8, 1, b'_', b'a', b'b'];
            (
                with_trie(&fixture, &trie, 64, 0x41),
                Expect::Error("not terminated"),
            )
        }
        "unterminated_reexport_name" => {
            let mut terminal = uleb(0x08);
            terminal.extend(uleb(1));
            terminal.extend_from_slice(b"xy");
            let offset = node(&[], &[(b"_a", 0)], 1).len() as u64;
            let mut trie = node(&[], &[(b"_a", offset)], 1);
            trie.extend(node(&terminal, &[], 1));
            // The last byte of the range is the last byte of the name.
            let last = trie.len() - 1;
            assert_eq!(trie[last], 0, "the node ends with its child count");
            trie.pop();
            // The terminal size now counts a node without the count.
            (
                with_trie(&fixture, &trie, 64, 0),
                Expect::Error("export trie"),
            )
        }
        "edge_label_that_is_not_utf8" => {
            let offset = node(&[], &[(b"\xff\xfe", 0)], 1).len() as u64;
            let mut trie = node(&[], &[(b"\xff\xfe", offset)], 1);
            trie.extend(node(&regular(0x50), &[], 1));
            (
                with_trie(&fixture, &trie, 64, 0),
                Expect::Error("not UTF-8"),
            )
        }
        "more_children_than_bytes" => {
            let mut trie = vec![0u8];
            trie.extend(uleb(1 << 40));
            (
                with_trie(&fixture, &trie, 64, 0),
                Expect::Error("more children"),
            )
        }
        other => panic!("no case {other}"),
    }
}

const CASES: [&str; 17] = [
    "empty_trie",
    "single_terminal_root",
    "self_cycle",
    "ancestor_cycle",
    "terminal_node_cycle",
    "node_reached_from_two_parents",
    "chain_deeper_than_the_limit",
    "child_offset_past_the_range",
    "terminal_size_past_the_range",
    "terminal_payload_longer_than_its_size",
    "reexport_ordinal_one_past_the_libraries",
    "reexport_ordinal_far_past_the_libraries",
    "reexport_ordinal_of_the_last_library",
    "reexport_ordinal_zero",
    "unterminated_edge_label",
    "unterminated_reexport_name",
    "edge_label_that_is_not_utf8",
];

/// A load of `bytes` on a thread of its own, bounded by the guard. The
/// result is one line of text.
fn load_line(bytes: Vec<u8>) -> (String, Duration) {
    let (sender, receiver) = mpsc::channel();
    let started = Instant::now();
    std::thread::spawn(move || {
        let result = load_bytes(None, bytes)
            .map(|image| {
                let skipped = image
                    .diagnostics()
                    .iter()
                    .find(|diagnostic| diagnostic.table == LoadTable::ExportTrie)
                    .map(|diagnostic| diagnostic.message.clone());
                (image.dyld().exported_symbols.len(), skipped)
            })
            .map_err(|error| error.to_string());
        let _ = sender.send(result);
    });
    let line = match receiver.recv_timeout(GUARD) {
        // A skipped trie leaves no exports.
        Ok(Ok((0, Some(message)))) => format!("skipped {}", message.replace('\n', " ")),
        Ok(Ok((count, skipped))) => {
            assert!(skipped.is_none(), "a skipped trie gave {count} exports");
            format!("ok {count}")
        }
        Ok(Err(message)) => format!("err {}", message.replace('\n', " ")),
        Err(mpsc::RecvTimeoutError::Disconnected) => "panic".to_string(),
        Err(mpsc::RecvTimeoutError::Timeout) => "timeout".to_string(),
    };
    (line, started.elapsed())
}

/// The child half of the cases: loads the case named by the environment
/// and prints one result line. Without the switch it does nothing.
#[test]
fn child_case() {
    let Ok(name) = std::env::var(CASE_ENV) else {
        return;
    };
    let (bytes, _) = case(&name);
    let (line, _) = load_line(bytes);
    // The harness has printed the name of the test on this line.
    println!();
    println!("CASE-RESULT {line}");
}

struct ChildRun {
    success: bool,
    status: String,
    stdout: String,
    timed_out: bool,
}

/// Runs one test of this binary again, in its own process, with `env` set.
/// The child's output goes to a file, so a child that is killed by the
/// system still leaves what it printed.
fn run_child(test: &str, env: (&str, &str)) -> ChildRun {
    let dir = tempfile::tempdir().expect("temp dir");
    let out_path = dir.path().join("stdout");
    let out = std::fs::File::create(&out_path).expect("child output");
    let mut child = Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(env.0, env.1)
        .stdout(Stdio::from(out))
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the child");
    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break status;
        }
        if started.elapsed() > CHILD_GUARD {
            timed_out = true;
            let _ = child.kill();
            break child.wait().expect("wait after kill");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut stdout = String::new();
    let _ = std::fs::File::open(&out_path)
        .and_then(|mut file| file.read_to_string(&mut stdout).map(|_| ()));
    ChildRun {
        success: status.success() && !timed_out,
        status: status.to_string(),
        stdout,
        timed_out,
    }
}

#[test]
fn malformed_tries_are_skipped_and_named_and_valid_edge_cases_load() {
    let mut failures = Vec::new();
    for name in CASES {
        let (_, expect) = case(name);
        let run = run_child("child_case", (CASE_ENV, name));
        let result = run
            .stdout
            .lines()
            .find_map(|line| line.strip_prefix("CASE-RESULT "))
            .map(str::to_owned);
        let Some(result) = result.filter(|_| run.success) else {
            failures.push(format!(
                "{name}: the load did not return normally ({}{})",
                run.status,
                if run.timed_out { ", timed out" } else { "" }
            ));
            continue;
        };
        let good = match &expect {
            Expect::Error(text) => {
                result.starts_with("skipped ")
                    && result.contains("export trie")
                    && result.contains(text)
            }
            Expect::Exports(count) => result == format!("ok {count}"),
        };
        if !good {
            failures.push(format!("{name}: expected {expect:?}, got `{result}`"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases failed:\n{}",
        failures.len(),
        CASES.len(),
        failures.join("\n")
    );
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

    fn chance(&mut self, one_in: u64) -> bool {
        self.below(one_in) == 0
    }
}

/// An export of a generated trie, as the generator wrote it.
struct Symbol {
    name: Vec<u8>,
    terminal: Vec<u8>,
}

/// How goblin reads the terminal information of an export with these flags.
enum Shape {
    Regular,
    Reexport,
    Stub,
}

fn shape(flags: u64) -> Shape {
    match flags & 3 {
        3 => Shape::Regular,
        kind => {
            if flags & 0x08 != 0 {
                Shape::Reexport
            } else if kind == 0 && flags & 0x10 != 0 {
                Shape::Stub
            } else {
                Shape::Regular
            }
        }
    }
}

/// A ULEB128 of a random magnitude, sometimes padded to a longer form.
fn random_uleb(rng: &mut Rng) -> Vec<u8> {
    let value = match rng.below(6) {
        0 => 0,
        1 => rng.below(128),
        2 => rng.below(1 << 14),
        3 => rng.below(1 << 32),
        4 => rng.next() >> rng.below(40),
        _ => {
            if rng.chance(8) {
                u64::MAX
            } else {
                rng.next()
            }
        }
    };
    let natural = uleb(value);
    if value < 1 << 32 && rng.chance(6) {
        uleb_padded(value, natural.len() + 1 + rng.below(3) as usize)
    } else {
        natural
    }
}

fn random_terminal(rng: &mut Rng, libs: u64) -> Vec<u8> {
    // Kinds and the weak bit, the re-export, stub and unknown bits.
    let mut flags = rng.below(4);
    if rng.chance(3) {
        flags |= 0x04;
    }
    match rng.below(8) {
        0 | 1 => flags |= 0x08,
        2 | 3 => flags |= 0x10,
        4 => flags |= 0x08 | 0x10,
        _ => {}
    }
    if rng.chance(8) {
        flags |= [0x20, 0x40, 0x80, 0x100][rng.below(4) as usize];
    }
    let mut out = uleb(flags);
    match shape(flags) {
        Shape::Regular => out.extend(random_uleb(rng)),
        Shape::Reexport => {
            out.extend(uleb(rng.below(libs)));
            if rng.chance(2) {
                for _ in 0..1 + rng.below(12) {
                    out.push(b"_abcdefXYZ019$.".to_vec()[rng.below(15) as usize]);
                }
            }
            out.push(0);
        }
        Shape::Stub => {
            out.extend(random_uleb(rng));
            out.extend(random_uleb(rng));
        }
    }
    out
}

/// Symbols with names that share prefixes, one of them sometimes the
/// empty name, each with random terminal information. ASCII only: a
/// shared prefix may end anywhere in a name, and a label cut inside a
/// character is not text.
fn random_symbols(rng: &mut Rng, libs: u64) -> Vec<Symbol> {
    let mut prefixes: Vec<Vec<u8>> = vec![b"_".to_vec(), b"_OBJC_".to_vec(), b"__Z".to_vec()];
    for _ in 0..rng.below(6) {
        let mut prefix = prefixes[rng.below(prefixes.len() as u64) as usize].clone();
        for _ in 0..1 + rng.below(5) {
            prefix.push(b"abcxyz0189_"[rng.below(11) as usize]);
        }
        prefixes.push(prefix);
    }
    let mut names = BTreeMap::new();
    let wanted = 1 + rng.below(60) as usize;
    for _ in 0..wanted {
        let mut name = prefixes[rng.below(prefixes.len() as u64) as usize].clone();
        for _ in 0..rng.below(8) {
            name.push(b"abcxyz0189_"[rng.below(11) as usize]);
        }
        names.insert(name, ());
    }
    if rng.chance(20) {
        names.insert(Vec::new(), ());
    }
    names
        .into_keys()
        .map(|name| Symbol {
            name,
            terminal: random_terminal(rng, libs),
        })
        .collect()
}

/// A node of a generated trie, in an arena. Children are indexes.
struct Built {
    terminal: Vec<u8>,
    children: Vec<(Vec<u8>, usize)>,
}

/// Adds the node for `items` (names with the prefix removed, sorted) to
/// the arena, before its children, and returns its index.
fn build(arena: &mut Vec<Built>, items: &[(Vec<u8>, Vec<u8>)]) -> usize {
    let index = arena.len();
    arena.push(Built {
        terminal: Vec::new(),
        children: Vec::new(),
    });
    let mut rest = items;
    if let Some((name, terminal)) = rest.first()
        && name.is_empty()
    {
        arena[index].terminal = terminal.clone();
        rest = &rest[1..];
    }
    let mut at = 0;
    while at < rest.len() {
        let first = rest[at].0[0];
        let end = at
            + rest[at..]
                .iter()
                .take_while(|(name, _)| name[0] == first)
                .count();
        let group = &rest[at..end];
        let mut common = group[0].0.len();
        for (name, _) in group {
            common = common.min(
                name.iter()
                    .zip(&group[0].0)
                    .take_while(|(left, right)| left == right)
                    .count(),
            );
        }
        let label = group[0].0[..common].to_vec();
        let stripped: Vec<(Vec<u8>, Vec<u8>)> = group
            .iter()
            .map(|(name, terminal)| (name[common..].to_vec(), terminal.clone()))
            .collect();
        let child = build(arena, &stripped);
        arena[index].children.push((label, child));
        at = end;
    }
    index
}

/// The bytes of a trie of `symbols`. Offsets are in their shortest form;
/// the layout is repeated until the offsets and the sizes agree.
fn encode_trie(symbols: &[Symbol]) -> Vec<u8> {
    let items: Vec<(Vec<u8>, Vec<u8>)> = symbols
        .iter()
        .map(|symbol| (symbol.name.clone(), symbol.terminal.clone()))
        .collect();
    let mut arena = Vec::new();
    build(&mut arena, &items);
    let mut offsets = vec![0u64; arena.len()];
    loop {
        let mut next = Vec::with_capacity(arena.len());
        let mut position = 0u64;
        for built in &arena {
            next.push(position);
            let mut size = uleb(built.terminal.len() as u64).len()
                + built.terminal.len()
                + uleb(built.children.len() as u64).len();
            for (label, child) in &built.children {
                size += label.len() + 1 + uleb(offsets[*child]).len();
            }
            position += size as u64;
        }
        if next == offsets {
            break;
        }
        offsets = next;
    }
    let mut out = Vec::new();
    for built in &arena {
        out.extend(uleb(built.terminal.len() as u64));
        out.extend_from_slice(&built.terminal);
        out.extend(uleb(built.children.len() as u64));
        for (label, child) in &built.children {
            out.extend_from_slice(label);
            out.push(0);
            out.extend(uleb(offsets[*child]));
        }
    }
    out
}

/// What the parsing dependency reads from `bytes`: for each export, its
/// name and the text of its terminal information and offset, which is
/// what the loader keeps as `raw_flags`.
fn goblin_exports(bytes: &[u8]) -> Vec<(String, String)> {
    let macho = goblin::mach::MachO::parse(bytes, 0).expect("parse");
    macho
        .exports()
        .expect("the dependency reads a valid trie")
        .into_iter()
        .map(|export| {
            (
                export.name.clone(),
                format!("{:?};offset={:#x}", export.info, export.offset),
            )
        })
        .collect()
}

/// What the loader keeps, in the same form.
fn loaded_exports(bytes: Vec<u8>) -> Result<Vec<(String, String)>, String> {
    load_bytes(None, bytes)
        .map(|image| {
            image
                .dyld()
                .exported_symbols
                .iter()
                .map(|export| (export.name.clone(), export.raw_flags.clone()))
                .collect()
        })
        .map_err(|error| error.to_string())
}

#[test]
fn generated_valid_tries_give_the_same_exports_as_the_dependency() {
    let fixture = read_fixture("lazy-got-sample");
    let libs = library_count(&fixture) as u64;
    let mut rng = Rng(0x4a8f_3c21_d5e7_9b06);
    let mut compared = 0usize;
    let mut total = 0usize;
    for round in 0..3000 {
        let symbols = random_symbols(&mut rng, libs);
        let trie = encode_trie(&symbols);
        let bytes = with_trie(&fixture, &trie, 0, 0);
        let expected = goblin_exports(&bytes);
        let loaded = loaded_exports(bytes)
            .unwrap_or_else(|error| panic!("round {round}: a valid trie did not load: {error}"));
        assert_eq!(loaded, expected, "round {round}");
        // The generator knows what it wrote: the names, in the order of
        // the walk, which is the order of the sorted names.
        let names: Vec<_> = loaded.iter().map(|(name, _)| name.clone()).collect();
        let written: Vec<_> = symbols
            .iter()
            .map(|symbol| String::from_utf8(symbol.name.clone()).unwrap())
            .collect();
        assert_eq!(names, written, "round {round}");
        compared += 1;
        total += loaded.len();
    }
    assert_eq!(compared, 3000);
    assert!(total > 30_000, "{total} exports");
}

/// Every thin Mach-O of `fixtures/bin`, and every slice of a universal
/// one, that has an export trie.
fn fixtures_with_tries() -> Vec<(String, Vec<u8>)> {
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
    let mut found = Vec::new();
    for path in paths {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        match goblin::mach::Mach::parse(&bytes) {
            Ok(goblin::mach::Mach::Binary(macho))
                if macho.exports().is_ok_and(|exports| !exports.is_empty()) =>
            {
                found.push((name, bytes));
            }
            Ok(goblin::mach::Mach::Fat(fat)) => {
                for arch in fat.iter_arches().flatten() {
                    let slice = &bytes[arch.offset as usize..(arch.offset + arch.size) as usize];
                    if let Ok(goblin::mach::Mach::Binary(macho)) = goblin::mach::Mach::parse(slice)
                        && macho.exports().is_ok_and(|exports| !exports.is_empty())
                    {
                        found.push((format!("{name}#{}", arch.cputype), slice.to_vec()));
                    }
                }
            }
            _ => {}
        }
    }
    found
}

#[test]
fn fixture_tries_give_the_same_exports_as_the_dependency() {
    let mut compared = 0usize;
    let mut total = 0usize;
    for (name, bytes) in fixtures_with_tries() {
        let Ok(loaded) = loaded_exports(bytes.clone()) else {
            // A fixture that is malformed for another reason.
            continue;
        };
        assert_eq!(loaded, goblin_exports(&bytes), "{name}");
        compared += 1;
        total += loaded.len();
    }
    assert!(compared >= 15, "{compared} fixtures compared");
    assert!(total >= 50, "{total} exports compared");
}

/// The thin 64-bit fixtures that load and have an export trie.
fn mutable_fixtures() -> Vec<(String, Vec<u8>)> {
    fixtures_with_tries()
        .into_iter()
        .filter(|(_, bytes)| {
            export_fields(bytes).is_some_and(|(_, size)| u32_at(bytes, size) > 0)
                && load_bytes(None, bytes.clone()).is_ok()
        })
        .collect()
}

/// The bytes of mutation round `round`: a file and a description.
fn mutated_file(round: u64, fixtures: &[(String, Vec<u8>)]) -> (Vec<u8>, String) {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ round.wrapping_mul(0xd1b5_4a32_d192_ed03) | 1);
    for _ in 0..4 {
        rng.next();
    }
    let (name, original) = &fixtures[rng.below(fixtures.len() as u64) as usize];
    let (offset_field, size_field) = export_fields(original).expect("export command");
    let libs = library_count(original) as u64;
    match round % 4 {
        0 | 1 => {
            // A generated trie, then a few bytes changed. Half of the
            // changes write a value that is an offset inside the trie, so
            // an edge is likely to point somewhere in it, as a cycle does.
            let symbols = random_symbols(&mut rng, libs);
            let mut trie = encode_trie(&symbols);
            let count = 1 + rng.below(4);
            for _ in 0..count {
                let at = rng.below(trie.len() as u64) as usize;
                trie[at] = if rng.chance(2) {
                    rng.below(trie.len() as u64) as u8
                } else {
                    rng.next() as u8
                };
            }
            (
                with_trie(original, &trie, 16, 0),
                format!("{name}: {} symbols, {count} bytes changed", symbols.len()),
            )
        }
        2 => {
            // The trie of the fixture, a few bytes changed in place.
            let mut bytes = original.clone();
            let start = u32_at(&bytes, offset_field) as usize;
            let size = u32_at(&bytes, size_field) as usize;
            let count = 1 + rng.below(4);
            for _ in 0..count {
                let at = start + rng.below(size as u64) as usize;
                bytes[at] = if rng.chance(2) {
                    rng.below(size as u64) as u8
                } else {
                    rng.next() as u8
                };
            }
            (
                bytes,
                format!("{name}: {count} bytes changed in its own trie"),
            )
        }
        _ => {
            // The range changed: anywhere in the file, any size.
            let mut bytes = original.clone();
            let len = bytes.len() as u64;
            let offset = match rng.below(4) {
                0 => rng.below(len + 64),
                1 => rng.below(len),
                2 => 0,
                _ => u32::MAX as u64 - rng.below(16),
            } as u32;
            let size = match rng.below(4) {
                0 => rng.below(64),
                1 => rng.below(0x4000),
                2 => rng.below(len + 64),
                _ => u32::MAX as u64 - rng.below(16),
            } as u32;
            put_u32(&mut bytes, offset_field, offset);
            put_u32(&mut bytes, size_field, size);
            (bytes, format!("{name}: export range {offset:#x}+{size:#x}"))
        }
    }
}

const ROUNDS: u64 = 6000;

/// The child half of the mutation test: loads every round on a thread of
/// its own and prints what happened. A round that is going to abort the
/// process leaves its number as the last "ROUND" line.
#[test]
fn child_mutations() {
    if std::env::var(MUTATE_ENV).is_err() {
        return;
    }
    let fixtures = mutable_fixtures();
    assert!(fixtures.len() >= 3, "{} fixtures", fixtures.len());
    // The harness has printed the name of the test on this line.
    println!();
    let mut slowest = Duration::ZERO;
    let (mut ok, mut errors, mut failures) = (0u64, 0u64, 0u64);
    for round in 0..ROUNDS {
        let (bytes, description) = mutated_file(round, &fixtures);
        println!("ROUND {round} {description}");
        let (line, elapsed) = load_line(bytes);
        slowest = slowest.max(elapsed);
        if line.starts_with("ok ") {
            ok += 1;
        } else if line.starts_with("skipped ") || line.starts_with("err ") {
            errors += 1;
        } else {
            failures += 1;
            println!("FAIL {round} {description}: {line}");
        }
    }
    println!(
        "SUMMARY rounds={ROUNDS} ok={ok} errors={errors} failures={failures} slowest_ms={}",
        slowest.as_millis()
    );
}

#[test]
fn seeded_mutations_of_the_export_trie_and_range_always_return() {
    let run = run_child("child_mutations", (MUTATE_ENV, "1"));
    let summary = run
        .stdout
        .lines()
        .find_map(|line| line.strip_prefix("SUMMARY "))
        .map(str::to_owned);
    let last_round = run
        .stdout
        .lines()
        .rev()
        .find(|line| line.starts_with("ROUND "))
        .unwrap_or("no round started")
        .to_owned();
    let fails: Vec<_> = run
        .stdout
        .lines()
        .filter(|line| line.starts_with("FAIL "))
        .take(10)
        .collect();
    let Some(summary) = summary.filter(|_| run.success) else {
        panic!(
            "the mutation run did not finish ({}{}); the last round it started: {last_round}",
            run.status,
            if run.timed_out { ", timed out" } else { "" }
        );
    };
    assert!(fails.is_empty(), "{summary}\n{}", fails.join("\n"));
    eprintln!("{summary}");
    let field = |name: &str| -> u64 {
        summary
            .split_whitespace()
            .find_map(|part| part.strip_prefix(&format!("{name}=")))
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| panic!("no {name} in `{summary}`"))
    };
    assert_eq!(field("rounds"), ROUNDS);
    assert_eq!(field("failures"), 0);
    assert!(
        field("errors") > 0,
        "the mutations produce no skipped trie: {summary}"
    );
    assert!(field("ok") > 0, "every mutation is an error: {summary}");
    assert!(field("slowest_ms") < 5000, "{summary}");
}
