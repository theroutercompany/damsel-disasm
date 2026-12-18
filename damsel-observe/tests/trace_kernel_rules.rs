//! The replay follows memory changes as the kernel makes them: a
//! `mprotect` that fails half way has changed the pages before the
//! hole, `mremap` moves each page with its own history, keeps the old
//! range where the kernel keeps it, and says when it does not know a
//! flag. A stack line is placed in a file only on grounds that hold, and
//! the alarms that need no history do not stop when the replay does.
//!
//! The report is read as the JSON a user gets. Some logs are recorded
//! (`tests/fixtures/strace-6.8/README.md`), the others are written here.

use damsel_observe::strace::{ParseLimits, StraceLog, StraceReader};
use damsel_observe::strace_run::read_logs;
use damsel_observe::{
    LoadSegment, ModuleImage, ModuleLayout, SymbolIndex, TraceFile, TraceFileLoader,
    build_trace_report,
};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn fixture(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/strace-6.8")
        .join(path)
}

/// Module files handed out by path; any other path is not there. The
/// paths asked for are kept.
#[derive(Default)]
struct Files {
    images: HashMap<String, (ModuleImage, Option<u64>)>,
    asked: Vec<String>,
}

impl TraceFileLoader for Files {
    fn load(&mut self, path: &str) -> TraceFile {
        self.asked.push(path.to_string());
        match self.images.get(path) {
            Some((image, changed_us)) => TraceFile {
                state: "read",
                detail: None,
                image: Some(image.clone()),
                changed_us: *changed_us,
            },
            None => TraceFile {
                state: "deleted",
                detail: Some(format!("{path} is not there any more")),
                image: None,
                changed_us: None,
            },
        }
    }
}

/// A file with one executable segment at 0x1000 and the symbols given.
fn image(symbols: &[(u64, u64, &str)]) -> ModuleImage {
    ModuleImage {
        layout: ModuleLayout {
            segments: vec![LoadSegment {
                address: 0x1000,
                file_offset: 0x1000,
                file_size: 0x1000,
                executable: true,
            }],
        },
        symbols: SymbolIndex::from_entries(
            symbols
                .iter()
                .map(|(address, size, name)| (*address, *size, name.to_string())),
            [(0x1000, 0x2000)],
        ),
        build_id: None,
    }
}

/// The logs of threads, one text per thread id.
fn read(threads: &[(u32, &str)]) -> StraceLog {
    let mut reader = StraceReader::new(ParseLimits::default());
    for (tid, text) in threads {
        reader
            .read_thread_log(Some(*tid), text.as_bytes())
            .expect("log");
    }
    reader.finish()
}

fn report(log: StraceLog, files: &mut Files) -> Value {
    serde_json::to_value(build_trace_report(log, files)).expect("json")
}

fn notes(report: &Value) -> Vec<&str> {
    report["notes"]
        .as_array()
        .expect("notes")
        .iter()
        .filter_map(Value::as_str)
        .collect()
}

fn kinds(report: &Value) -> Vec<Vec<&str>> {
    report["alarms"]
        .as_array()
        .expect("alarms")
        .iter()
        .map(|alarm| {
            alarm["kinds"]
                .as_array()
                .expect("kinds")
                .iter()
                .filter_map(Value::as_str)
                .collect()
        })
        .collect()
}

fn has_note(report: &Value, start: &str) -> bool {
    notes(report).iter().any(|note| note.contains(start))
}

/// Index of the last event named `name`; the report's events count
/// from 0 in the order of the log.
fn last_event(report: &Value, name: &str) -> usize {
    report["events"]
        .as_array()
        .expect("events")
        .iter()
        .rposition(|event| event["name"] == name)
        .unwrap_or_else(|| panic!("no event {name}"))
}

/// The alarms whose kinds hold `kind`.
fn alarms_with<'a>(report: &'a Value, kind: &str) -> Vec<&'a Value> {
    report["alarms"]
        .as_array()
        .expect("alarms")
        .iter()
        .filter(|alarm| {
            alarm["kinds"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|one| one == kind))
        })
        .collect()
}

/// A written log: one call to a line, with times that rise.
struct Log {
    text: String,
    events: usize,
}

impl Log {
    fn new() -> Self {
        Self {
            text: String::new(),
            events: 0,
        }
    }

    /// The index of the event in the report.
    fn call(&mut self, call: &str) -> usize {
        let tick = self.events as u64;
        writeln!(
            self.text,
            "{}.{:06} {call}",
            1_796_134_000 + tick / 1_000_000,
            tick % 1_000_000
        )
        .expect("write to a string");
        self.events += 1;
        self.events - 1
    }

    fn map(&mut self, pages: u64, protection: &str, address: u64) -> usize {
        self.call(&format!(
            "mmap(NULL, {}, {protection}, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = {address:#x}",
            pages * 4096
        ))
    }

    fn protect(&mut self, address: u64, length: u64, protection: &str) -> usize {
        self.call(&format!(
            "mprotect({address:#x}, {length}, {protection}) = 0"
        ))
    }

    /// A call whose first frame is code at `address` that strace could
    /// not tie to a file: the report says which memory it is in.
    fn probe(&mut self, address: u64) -> usize {
        let index = self.call("getpid() = 1");
        writeln!(self.text, " > unexpected_backtracing_error [{address:#x}]")
            .expect("write to a string");
        index
    }

    fn report(&self) -> Value {
        report(read(&[(100, &self.text)]), &mut Files::default())
    }
}

/// What the first frame of event `index` stands in.
fn frame_memory(report: &Value, index: usize) -> &Value {
    &report["events"][index]["frames"][0]["memory"]
}

const RW: &str = "PROT_READ|PROT_WRITE";
const RX: &str = "PROT_READ|PROT_EXEC";
const R: &str = "PROT_READ";
const W_TO_X: [&str; 2] = ["writable_to_executable", "executable_without_file"];
const A: u64 = 0x7f00_0000_0000;

// A `mprotect` that fails half way (`e4.c`).

#[test]
fn a_mprotect_that_fails_at_a_hole_after_changing_the_first_page_raises_its_alarm() {
    // Real run: two pages read-write, the second unmapped, then one
    // `mprotect` over both to read-execute. The kernel changes the first
    // page and fails with ENOMEM at the hole.
    let log = read_logs(&fixture("mprotect-fails-midway/t"), ParseLimits::default()).expect("log");
    let report = report(log, &mut Files::default());
    let call = last_event(&report, "mprotect");
    assert_eq!(kinds(&report), [W_TO_X]);
    let alarm = &report["alarms"][0];
    assert_eq!(alarm["event"], call);
    assert_eq!(alarm["start"], "0x7f54d28fb000");
    assert_eq!(alarm["length"], 4096);
    assert_eq!(alarm["call_failed"], "ENOMEM");
}

#[test]
fn a_written_mprotect_that_fails_with_enomem_at_a_hole_changes_the_pages_before_it() {
    let mut log = Log::new();
    log.map(2, RW, A);
    log.call(&format!("munmap({:#x}, 4096) = 0", A + 0x1000));
    let call = log.call(&format!(
        "mprotect({A:#x}, 8192, {RX}) = -1 ENOMEM (Cannot allocate memory)"
    ));
    let probe = log.probe(A + 0x10);
    let report = log.report();
    assert_eq!(kinds(&report), [W_TO_X]);
    let alarm = &report["alarms"][0];
    assert_eq!(alarm["event"], call);
    assert_eq!(alarm["start"], "0x7f0000000000");
    assert_eq!(alarm["length"], 4096);
    assert_eq!(alarm["before"], "rw-");
    assert_eq!(alarm["call_failed"], "ENOMEM");
    // The first page is read-execute now, as in the kernel.
    assert_eq!(frame_memory(&report, probe)["protection"], "r-x");
}

#[test]
fn a_written_mprotect_that_fails_with_einval_changes_nothing_and_raises_nothing() {
    // An address that is not on a page: the kernel refuses before it
    // looks at any page. (This one holds today; it keeps the rule that a
    // call refused whole changes nothing.)
    let mut log = Log::new();
    log.map(2, RW, A);
    log.call(&format!(
        "mprotect({:#x}, 4096, {RX}) = -1 EINVAL (Invalid argument)",
        A + 1
    ));
    let probe = log.probe(A + 0x10);
    let report = log.report();
    assert_eq!(kinds(&report), Vec::<Vec<&str>>::new());
    assert_eq!(frame_memory(&report, probe)["protection"], "rw-");
}

#[test]
fn a_range_that_a_failed_mprotect_may_have_made_writable_raises_its_alarm_when_executable_again() {
    // An executable page, then a page of a shared file opened for
    // reading. A `mprotect` to read-write over both fails at the file
    // (`EACCES`) after the kernel made the first page writable. The
    // replay cannot tell how far the call came: the first page is held
    // as writable, without execute, so that the call that makes it
    // executable again is the flip it is.
    let mut log = Log::new();
    log.call(&format!(
        "mmap({A:#x}, 4096, {RX}, MAP_PRIVATE|MAP_FIXED|MAP_ANONYMOUS, -1, 0) = {A:#x}"
    ));
    log.call(&format!(
        "mmap({:#x}, 4096, {R}, MAP_SHARED|MAP_FIXED, 3</tmp/f>, 0) = {:#x}",
        A + 0x1000,
        A + 0x1000
    ));
    log.call(&format!(
        "mprotect({A:#x}, 8192, {RW}) = -1 EACCES (Permission denied)"
    ));
    let between = log.probe(A + 0x10);
    let flip = log.protect(A, 4096, RX);
    let report = log.report();
    assert_eq!(frame_memory(&report, between)["protection"], "rw-");
    let flips = alarms_with(&report, "writable_to_executable");
    assert_eq!(flips.len(), 1, "{:?}", report["alarms"]);
    assert_eq!(flips[0]["event"], flip);
    assert_eq!(flips[0]["before"], "rw-");
}

// `mremap` that leaves the old range (`e2.c`).

#[test]
fn mremap_with_dontunmap_leaves_the_old_range_so_a_later_mprotect_of_it_is_a_flip() {
    // Real run: the old page stays mapped and writable, the code is
    // written there and the old address is made executable.
    let log = read_logs(&fixture("mremap-dontunmap/t"), ParseLimits::default()).expect("log");
    let report = report(log, &mut Files::default());
    let flips = alarms_with(&report, "writable_to_executable");
    assert_eq!(flips.len(), 1, "{:?}", report["alarms"]);
    assert_eq!(flips[0]["event"], last_event(&report, "mprotect"));
    assert_eq!(flips[0]["start"], "0x7ff7c52ca000");
    assert_eq!(flips[0]["length"], 4096);
}

#[test]
fn mremap_of_size_zero_on_a_shared_mapping_leaves_the_old_mapping_so_it_can_be_a_flip() {
    // Real run: `mremap(s, 0, 4096, MREMAP_MAYMOVE)` makes a second
    // mapping of the same pages at a new address; the old one stays. The
    // old address is then made executable.
    let log = read_logs(&fixture("mremap-old-size-zero/t"), ParseLimits::default()).expect("log");
    let report = report(log, &mut Files::default());
    let flips = alarms_with(&report, "writable_to_executable");
    assert_eq!(flips.len(), 1, "{:?}", report["alarms"]);
    assert_eq!(flips[0]["event"], last_event(&report, "mprotect"));
    assert_eq!(flips[0]["start"], "0x7fad19221000");
}

/// A second mapping of `length` bytes of the shared pages at `old`.
fn second_mapping(log: &mut Log, old: u64, length: u64, new: u64) -> usize {
    log.call(&format!(
        "mremap({old:#x}, 0, {length}, MREMAP_MAYMOVE) = {new:#x}"
    ))
}

/// Two shared pages mapped read-only; the second is writable for a
/// while and read-only again. Then a second mapping of both.
fn second_mapping_of_a_written_page(mapping: &str) -> Log {
    let mut log = Log::new();
    log.call(&format!(
        "mmap(NULL, 8192, PROT_READ, {mapping}, 0) = {A:#x}"
    ));
    log.protect(A + 0x1000, 4096, RW);
    log.protect(A + 0x1000, 4096, R);
    second_mapping(&mut log, A, 8192, B);
    log
}

const B: u64 = A + 0x80_0000;

#[test]
fn a_page_written_through_one_mapping_and_made_executable_in_a_second_raises_its_alarm() {
    // Each page of the second mapping is the page of the first at the
    // same place: the second page was writable, the first never was.
    let mut log = second_mapping_of_a_written_page("MAP_SHARED|MAP_ANONYMOUS, -1");
    let flip = log.protect(B + 0x1000, 4096, RX);
    let report = log.report();
    assert_eq!(kinds(&report), [W_TO_X]);
    assert_eq!(report["alarms"][0]["event"], flip);
    assert_eq!(report["alarms"][0]["start"], "0x7f0000801000");
    assert_eq!(report["alarms"][0]["before"], "r--");
}

#[test]
fn a_written_page_of_a_shared_file_made_executable_in_a_second_mapping_raises_its_alarm() {
    // With a file behind the pages this is the only alarm there is.
    let mut log = second_mapping_of_a_written_page("MAP_SHARED, 3</tmp/f>");
    let flip = log.protect(B + 0x1000, 4096, RX);
    let report = log.report();
    assert_eq!(kinds(&report), [["writable_to_executable"]]);
    assert_eq!(report["alarms"][0]["event"], flip);
}

#[test]
fn a_page_written_through_one_mapping_and_run_through_the_other_raises_its_alarm_in_any_order() {
    // The second mapping is made first, while no page was ever
    // writable. Then a page is written through one of the two and made
    // executable in the other: what is written through one is in both.
    for (written_at, run_at) in [(A, B), (B, A)] {
        let mut log = Log::new();
        log.call(&format!(
            "mmap(NULL, 8192, PROT_READ, MAP_SHARED, 3</tmp/f>, 0) = {A:#x}"
        ));
        second_mapping(&mut log, A, 8192, B);
        log.protect(written_at + 0x1000, 4096, RW);
        log.protect(written_at + 0x1000, 4096, R);
        let flip = log.protect(run_at + 0x1000, 4096, RX);
        let report = log.report();
        assert_eq!(
            kinds(&report),
            [["writable_to_executable"]],
            "written at {written_at:#x}, run at {run_at:#x}"
        );
        assert_eq!(report["alarms"][0]["event"], flip);
    }
}

#[test]
fn a_second_mapping_has_the_protection_of_the_area_at_the_old_address() {
    // The kernel makes the second mapping one area with the protection
    // of the area at the old address (checked on Linux 6.18: `r--s` for
    // both pages here, though the second page of the first mapping is
    // `rw-s`). The memory was writable through the first mapping, and
    // every page of it that was written says so: the second page, in
    // both mappings, and not the first or the third (pages are followed
    // by their place in the memory).
    let mut log = Log::new();
    log.call(&format!(
        "mmap(NULL, 12288, PROT_READ, MAP_SHARED|MAP_ANONYMOUS, -1, 0) = {A:#x}"
    ));
    log.protect(A + 0x1000, 4096, RW);
    let before = log.probe(A + 0x2010);
    let second = second_mapping(&mut log, A, 8192, B);
    let probes =
        [B + 0x10, B + 0x1010, A + 0x10, A + 0x1010, A + 0x2010].map(|address| log.probe(address));
    let report = log.report();
    assert_eq!(frame_memory(&report, before)["were_writable"], false);
    let seen = probes.map(|probe| {
        let memory = frame_memory(&report, probe);
        (
            memory["protection"].as_str().expect("protection"),
            memory["were_writable"].as_bool().expect("were_writable"),
        )
    });
    assert_eq!(
        seen,
        [
            ("r--", false),
            ("r--", true),
            ("r--", false),
            ("rw-", true),
            ("r--", false)
        ]
    );
    // The second mapping is a mapping the call made.
    assert_eq!(report["events"][second]["memory"]["operation"], "map");
    assert_eq!(report["events"][second]["memory"]["protection"], "r--");
    assert_eq!(frame_memory(&report, probes[0])["mapped_by"], second);
    assert_eq!(kinds(&report), Vec::<Vec<&str>>::new());
}

#[test]
fn a_second_mapping_longer_than_the_pages_known_at_the_old_address_is_known_to_its_end() {
    // One writable page, and a second mapping of two: the kernel maps
    // both with the protection of the first (checked on Linux 6.18).
    let mut log = Log::new();
    log.call(&format!(
        "mmap(NULL, 4096, {RW}, MAP_SHARED|MAP_ANONYMOUS, -1, 0) = {A:#x}"
    ));
    second_mapping(&mut log, A, 8192, B);
    let after = log.probe(B + 0x1010);
    let flip = log.protect(B + 0x1000, 4096, RX);
    let report = log.report();
    assert_eq!(frame_memory(&report, after)["protection"], "rw-");
    assert_eq!(kinds(&report), [W_TO_X]);
    assert_eq!(report["alarms"][0]["event"], flip);
}

#[test]
fn a_second_mapping_of_pages_the_replay_does_not_know_is_not_known_either() {
    let mut log = Log::new();
    second_mapping(&mut log, A, 4096, B);
    let probe = log.probe(B + 0x10);
    let report = log.report();
    assert!(frame_memory(&report, probe).is_null());
}

// Shared memory has one history: what is done to it through one
// mapping holds for every mapping of it.

/// `pages` pages of the file `/tmp/f`, shared.
fn shared_file(log: &mut Log, pages: u64, protection: &str, address: u64) -> usize {
    log.call(&format!(
        "mmap(NULL, {}, {protection}, MAP_SHARED, 3</tmp/f>, 0) = {address:#x}",
        pages * 4096
    ))
}

/// The one alarm of the report: its event, its kinds, and whether it is
/// for what was done through another mapping.
fn the_alarm(report: &Value) -> (u64, Vec<&str>, bool) {
    let found = report["alarms"].as_array().expect("alarms");
    assert_eq!(found.len(), 1, "{found:?}");
    (
        found[0]["event"].as_u64().expect("event"),
        kinds(report).remove(0),
        found[0]["shared_history"] == true,
    )
}

#[test]
fn executable_shared_pages_set_writable_through_a_second_mapping_raise_an_alarm() {
    // The pages are executable through the first mapping while they are
    // written through the second. Mapped executable:
    let mut log = Log::new();
    shared_file(&mut log, 2, RX, A);
    second_mapping(&mut log, A, 8192, B);
    let second = log.probe(B + 0x10);
    let writable = log.protect(B, 8192, RW);
    let report = log.report();
    assert_eq!(frame_memory(&report, second)["protection"], "r-x");
    assert_eq!(
        the_alarm(&report),
        (writable as u64, vec!["writable_and_executable"], true)
    );

    // Made executable before the second mapping:
    let mut log = Log::new();
    shared_file(&mut log, 2, R, A);
    log.protect(A, 8192, RX);
    second_mapping(&mut log, A, 8192, B);
    let writable = log.protect(B, 8192, RW);
    assert_eq!(
        the_alarm(&log.report()),
        (writable as u64, vec!["writable_and_executable"], true)
    );

    // Only the second page is executable, and the second mapping has
    // the protection of the first:
    let mut log = Log::new();
    shared_file(&mut log, 2, R, A);
    log.protect(A + 0x1000, 4096, RX);
    second_mapping(&mut log, A, 8192, B);
    let writable = log.protect(B + 0x1000, 4096, RW);
    assert_eq!(
        the_alarm(&log.report()),
        (writable as u64, vec!["writable_and_executable"], true)
    );
}

#[test]
fn a_second_mapping_that_is_writable_over_executable_pages_raises_its_alarm_at_once() {
    // The first page is writable and the second executable; the second
    // mapping is writable for both, with no call after it.
    let mut log = Log::new();
    shared_file(&mut log, 2, RW, A);
    log.protect(A + 0x1000, 4096, R);
    let flip = log.protect(A + 0x1000, 4096, RX);
    let second = second_mapping(&mut log, A, 8192, B);
    let report = log.report();
    let found = report["alarms"].as_array().expect("alarms");
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0]["event"], flip);
    assert_eq!(found[1]["event"], second);
    assert_eq!(found[1]["start"], "0x7f0000800000");
    assert_eq!(found[1]["length"], 8192);
    assert_eq!(found[1]["shared_history"], true);
    assert_eq!(kinds(&report)[1], ["writable_and_executable"]);
}

#[test]
fn the_pages_a_shared_mapping_grows_by_have_the_history_of_the_shared_memory() {
    // The first page of two is moved and grown: the page it grows by is
    // the second page of the file, still mapped at the old place. It is
    // written there and made executable at the new place.
    let mut log = Log::new();
    shared_file(&mut log, 2, R, A);
    log.call(&format!(
        "mremap({A:#x}, 4096, 8192, MREMAP_MAYMOVE) = {B:#x}"
    ));
    log.protect(A + 0x1000, 4096, RW);
    log.protect(A + 0x1000, 4096, R);
    let flip = log.protect(B + 0x1000, 4096, RX);
    assert_eq!(
        the_alarm(&log.report()),
        (flip as u64, vec!["writable_to_executable"], true)
    );

    // The second page is moved away and the first grown in place.
    let away = A + 0x40_0000;
    let mut log = Log::new();
    shared_file(&mut log, 2, R, A);
    log.call(&format!(
        "mremap({:#x}, 4096, 4096, MREMAP_MAYMOVE|MREMAP_FIXED, {away:#x}) = {away:#x}",
        A + 0x1000
    ));
    log.call(&format!("mremap({A:#x}, 4096, 8192, 0) = {A:#x}"));
    log.protect(away, 4096, RW);
    log.protect(away, 4096, R);
    let flip = log.protect(A + 0x1000, 4096, RX);
    assert_eq!(
        the_alarm(&log.report()),
        (flip as u64, vec!["writable_to_executable"], true)
    );
}

#[test]
fn one_file_mapped_shared_twice_has_one_history() {
    // Writable in one mapping, then mapped executable in another.
    let mut log = Log::new();
    shared_file(&mut log, 1, RW, A);
    let executable = shared_file(&mut log, 1, RX, B);
    assert_eq!(
        the_alarm(&log.report()),
        (executable as u64, vec!["writable_to_executable"], true)
    );

    // Executable in one mapping, then mapped writable in another.
    let mut log = Log::new();
    shared_file(&mut log, 1, RX, A);
    let writable = shared_file(&mut log, 1, RW, B);
    assert_eq!(
        the_alarm(&log.report()),
        (writable as u64, vec!["writable_and_executable"], true)
    );

    // Written through one mapping and made executable in the other.
    let mut log = Log::new();
    shared_file(&mut log, 1, R, A);
    shared_file(&mut log, 1, R, B);
    log.protect(A, 4096, RW);
    let flip = log.protect(B, 4096, RX);
    let probe = log.probe(B + 0x10);
    let report = log.report();
    assert_eq!(
        the_alarm(&report),
        (flip as u64, vec!["writable_to_executable"], true)
    );
    assert_eq!(frame_memory(&report, probe)["were_writable"], true);
}

#[test]
fn mappings_that_share_no_memory_have_their_own_history() {
    // Another file and another anonymous shared mapping: neither is
    // the memory written. (A private mapping of the same file shows
    // what was written to it: it raises an alarm.)
    let mut log = Log::new();
    shared_file(&mut log, 1, RW, A);
    log.call(&format!(
        "mmap(NULL, 4096, {RX}, MAP_SHARED, 4</tmp/g>, 0) = {:#x}",
        A + 0x10_0000
    ));
    assert_eq!(kinds(&log.report()), Vec::<Vec<&str>>::new());

    let mut log = Log::new();
    log.call(&format!(
        "mmap(NULL, 4096, {RW}, MAP_SHARED|MAP_ANONYMOUS, -1, 0) = {A:#x}"
    ));
    log.call(&format!(
        "mmap(NULL, 4096, {R}, MAP_SHARED|MAP_ANONYMOUS, -1, 0) = {B:#x}"
    ));
    log.protect(B, 4096, RX);
    let report = log.report();
    assert_eq!(kinds(&report), [["executable_without_file"]]);
    assert_eq!(report["alarms"][0].get("shared_history"), None);
}

#[test]
fn shared_memory_a_forked_process_wrote_is_written_in_its_parent() {
    // The parent maps shared memory and forks; the child makes it
    // writable; the parent makes it executable.
    let parent = format!(
        "1796134001.000001 mmap(NULL, 4096, {R}, MAP_SHARED, 3</tmp/f>, 0) = {A:#x}\n\
         1796134001.000002 fork() = 101\n\
         1796134001.000004 mprotect({A:#x}, 4096, {RX}) = 0\n"
    );
    let child = format!("1796134001.000003 mprotect({A:#x}, 4096, {RW}) = 0\n");
    let report = report(
        read(&[(100, &parent), (101, &child)]),
        &mut Files::default(),
    );
    let (event, kinds, shared) = the_alarm(&report);
    assert_eq!(report["events"][event as usize]["tid"], 100);
    assert_eq!((kinds, shared), (vec!["writable_to_executable"], true));
}

#[test]
fn a_shared_mapping_is_known_by_its_flag_as_a_name_or_a_number() {
    for flags in [
        "MAP_SHARED_VALIDATE",
        "0x1",
        "0x3",
        "MAP_SHARED|MAP_POPULATE",
    ] {
        let mut log = Log::new();
        log.call(&format!(
            "mmap(NULL, 4096, {RW}, {flags}, 3</tmp/f>, 0) = {A:#x}"
        ));
        let executable = log.call(&format!(
            "mmap(NULL, 4096, {RX}, {flags}, 3</tmp/f>, 0) = {B:#x}"
        ));
        assert_eq!(
            the_alarm(&log.report()),
            (executable as u64, vec!["writable_to_executable"], true),
            "{flags}"
        );
    }
    // A private mapping by number.
    let mut log = Log::new();
    log.call(&format!(
        "mmap(NULL, 4096, {RW}, 0x2, 3</tmp/f>, 0) = {A:#x}"
    ));
    log.call(&format!(
        "mmap(NULL, 4096, {RX}, 0x2, 3</tmp/f>, 0) = {B:#x}"
    ));
    assert_eq!(kinds(&log.report()), Vec::<Vec<&str>>::new());
}

#[test]
fn a_file_is_the_same_shared_memory_after_it_was_deleted() {
    let mut log = Log::new();
    shared_file(&mut log, 1, RW, A);
    let executable = log.call(&format!(
        "mmap(NULL, 4096, {RX}, MAP_SHARED, 3</tmp/f>(deleted), 0) = {B:#x}"
    ));
    assert_eq!(
        the_alarm(&log.report()),
        (executable as u64, vec!["writable_to_executable"], true)
    );
}

#[test]
fn shared_pages_left_behind_by_a_move_are_a_second_mapping() {
    // `MREMAP_DONTUNMAP` keeps the old pages mapped: for shared memory
    // they show the pages that moved.
    let mut log = Log::new();
    shared_file(&mut log, 1, R, A);
    log.call(&format!(
        "mremap({A:#x}, 4096, 4096, MREMAP_MAYMOVE|MREMAP_DONTUNMAP) = {B:#x}"
    ));
    log.protect(A, 4096, RW);
    let flip = log.protect(B, 4096, RX);
    assert_eq!(
        the_alarm(&log.report()),
        (flip as u64, vec!["writable_to_executable"], true)
    );
}

#[test]
fn a_second_mapping_of_pages_not_known_as_shared_has_a_history_that_is_not_known() {
    // Pages from before the trace, known only by a `mprotect` that made
    // them executable. A second mapping of them is executable too, and
    // what was written to them is not known: the call raises the alarm.
    // Setting either mapping writable raises one as well.
    let mut log = Log::new();
    log.protect(A, 8192, RX);
    let second = second_mapping(&mut log, A, 8192, B);
    let writable = log.protect(A, 4096, RW);
    let report = log.report();
    let found = report["alarms"].as_array().expect("alarms");
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0]["event"], second);
    assert_eq!(found[0]["start"], "0x7f0000800000");
    assert_eq!(found[0]["shared_history"], true);
    assert_eq!(found[1]["event"], writable);
    assert_eq!(found[1]["shared_history"], true);
    assert_eq!(
        kinds(&report),
        [["writable_to_executable"], ["writable_and_executable"]]
    );
}

#[test]
fn a_second_mapping_of_pages_not_known_as_shared_knows_which_of_them_are_executable() {
    // Two pages from before the trace: the first read-only, the second
    // executable. A second mapping of both has the protection of the
    // first. Set writable, it writes pages the first mapping runs.
    let mut log = Log::new();
    log.protect(A, 4096, R);
    log.protect(A + 0x1000, 4096, RX);
    second_mapping(&mut log, A, 8192, B);
    let writable = log.protect(B, 8192, RW);
    assert_eq!(
        the_alarm(&log.report()),
        (writable as u64, vec!["writable_and_executable"], true)
    );
}

#[test]
fn an_alarm_is_marked_as_shared_history_only_where_the_pages_have_no_such_history_themselves() {
    // The pages made executable were writable themselves: the alarm is
    // the plain one, whatever other mappings the file has.
    let mut log = Log::new();
    shared_file(&mut log, 1, RW, A);
    shared_file(&mut log, 1, R, B);
    let flip = log.protect(A, 4096, RX);
    assert_eq!(
        the_alarm(&log.report()),
        (flip as u64, vec!["writable_to_executable"], false)
    );
}

#[test]
fn shared_pages_that_are_executable_already_raise_no_second_alarm_when_set_executable_again() {
    let mut log = Log::new();
    shared_file(&mut log, 1, RW, A);
    let executable = shared_file(&mut log, 1, RX, B);
    log.protect(B, 4096, RX);
    assert_eq!(
        the_alarm(&log.report()),
        (executable as u64, vec!["writable_to_executable"], true)
    );
}

#[test]
fn mappings_side_by_side_of_different_shared_memory_keep_their_own_history() {
    // Two anonymous shared mappings, one after the other in memory,
    // set read-only by one call over both; only the first was
    // executable once. A second mapping of the other one, set writable,
    // writes nothing that was executable.
    let mut log = Log::new();
    let anonymous = "MAP_SHARED|MAP_ANONYMOUS, -1, 0";
    let first = log.call(&format!("mmap(NULL, 4096, {RX}, {anonymous}) = {A:#x}"));
    log.call(&format!(
        "mmap(NULL, 4096, {R}, {anonymous}) = {:#x}",
        A + 0x1000
    ));
    log.protect(A, 8192, R);
    second_mapping(&mut log, A + 0x1000, 4096, B);
    log.protect(B, 4096, RW);
    assert_eq!(
        the_alarm(&log.report()),
        (first as u64, vec!["executable_without_file"], false)
    );
}

#[test]
fn a_memory_call_on_a_line_that_is_not_understood_leaves_the_count_of_alarms_incomplete() {
    let mut log = Log::new();
    log.map(1, RW, A);
    log.text.push_str("1796134000.500000 mprotect(???\n");
    let report = log.report();
    assert!(
        has_note(
            &report,
            "1 of the lines not understood name a call that changes memory"
        ),
        "{:?}",
        notes(&report)
    );
    assert_eq!(report["alarms_incomplete"], true);
}

#[test]
fn a_call_that_remaps_the_pages_of_a_file_is_counted_as_not_followed() {
    let mut log = Log::new();
    shared_file(&mut log, 2, R, A);
    log.call(&format!("remap_file_pages({A:#x}, 4096, 0, 1, 0) = 0"));
    let report = log.report();
    assert!(
        has_note(
            &report,
            "1 calls that change memory were not followed (the first is event 1)"
        ),
        "{:?}",
        notes(&report)
    );
    assert_eq!(report["alarms_incomplete"], true);
}

#[test]
fn shared_memory_with_one_mapping_is_followed_range_by_range() {
    // No other mapping can reach the pages: setting an executable
    // mapping writable raises nothing, and the flip back is the alarm,
    // by what the range itself was.
    let mut log = Log::new();
    shared_file(&mut log, 2, RX, A);
    log.protect(A, 8192, RW);
    let flip = log.protect(A, 8192, RX);
    let report = log.report();
    assert_eq!(kinds(&report), [["writable_to_executable"]]);
    assert_eq!(report["alarms"][0]["event"], flip);
    assert_eq!(report["alarms"][0].get("shared_history"), None);

    // And a page of it that was never writable is not one because
    // another page was.
    let mut log = Log::new();
    shared_file(&mut log, 2, R, A);
    log.protect(A, 4096, RW);
    log.protect(A + 0x1000, 4096, RX);
    let probe = log.probe(A + 0x1010);
    let report = log.report();
    assert_eq!(kinds(&report), Vec::<Vec<&str>>::new());
    assert_eq!(frame_memory(&report, probe)["were_writable"], false);
}

// `mremap` that moves pages with different histories (`e6.c`).

#[test]
fn two_pages_with_different_histories_moved_by_one_mremap_keep_them() {
    // Real run: two pages of a file, never writable for the first,
    // writable once for the second; one `mremap` moves both; the second
    // page is made executable at its new address.
    let log = read_logs(&fixture("mremap-two-pages/t"), ParseLimits::default()).expect("log");
    let report = report(log, &mut Files::default());
    let flips = alarms_with(&report, "writable_to_executable");
    assert_eq!(flips.len(), 1, "{:?}", report["alarms"]);
    assert_eq!(flips[0]["event"], last_event(&report, "mprotect"));
    assert_eq!(flips[0]["start"], "0x7fd74e52e000");
    assert_eq!(flips[0]["length"], 4096);
}

#[test]
fn three_one_page_ranges_moved_together_by_mremap_keep_their_own_protections() {
    let (old, new) = (A, A + 0x10_0000);
    let mut log = Log::new();
    log.map(3, RW, old);
    log.protect(old, 4096, R);
    // The middle page stays read-write.
    log.protect(old + 0x2000, 4096, "PROT_NONE");
    log.call(&format!(
        "mremap({old:#x}, 12288, 12288, MREMAP_MAYMOVE|MREMAP_FIXED, {new:#x}) = {new:#x}"
    ));
    let first = log.probe(new + 0x10);
    let second = log.probe(new + 0x1010);
    let third = log.probe(new + 0x2010);
    let left_behind = log.probe(old + 0x10);
    let report = log.report();
    assert_eq!(frame_memory(&report, first)["protection"], "r--");
    assert_eq!(frame_memory(&report, second)["protection"], "rw-");
    assert_eq!(frame_memory(&report, third)["protection"], "---");
    assert!(frame_memory(&report, left_behind).is_null());
}

// `mremap` in place and with a flag the replay does not know.

#[test]
fn mremap_that_shrinks_a_range_in_place_unmaps_the_tail() {
    let mut log = Log::new();
    log.map(2, RW, A);
    log.call(&format!("mremap({A:#x}, 8192, 4096, 0) = {A:#x}"));
    let kept = log.probe(A + 0x10);
    let tail = log.probe(A + 0x1010);
    let report = log.report();
    assert!(!frame_memory(&report, kept).is_null());
    assert!(frame_memory(&report, tail).is_null());
}

#[test]
fn mremap_that_grows_a_range_in_place_gives_the_tail_the_protection_it_grew_from() {
    // Two pages, the last one made read-only; the range grows by a page
    // and the new page is read-only like the page before it.
    let mut log = Log::new();
    log.map(2, RW, A);
    log.protect(A + 0x1000, 4096, R);
    log.call(&format!("mremap({A:#x}, 8192, 12288, 0) = {A:#x}"));
    let grown = log.probe(A + 0x2010);
    let report = log.report();
    assert_eq!(frame_memory(&report, grown)["protection"], "r--");
}

#[test]
fn mremap_with_a_flag_the_replay_does_not_know_is_counted_as_not_followed() {
    let mut log = Log::new();
    log.map(1, RW, A);
    log.call(&format!(
        "mremap({A:#x}, 4096, 4096, MREMAP_SOMETHING_NEW) = {:#x}",
        A + 0x10_0000
    ));
    log.call("getpid() = 1");
    let report = log.report();
    assert!(
        has_note(
            &report,
            "1 calls that change memory were not followed (the first is event 1)"
        ),
        "{:?}",
        notes(&report)
    );
}

// Names strace printed and files that cannot be the traced file.

#[test]
fn a_name_strace_printed_that_a_file_with_no_symbol_at_all_does_not_have_is_marked() {
    let mut files = Files::default();
    files
        .images
        .insert("/opt/app".to_string(), (image(&[]), None));
    let text = "1700000000.000000 getpid() = 100\n > /opt/app(helper+0x5) [0x1005]\n";
    let report = report(read(&[(100, text)]), &mut files);
    let frame = &report["events"][0]["frames"][0];
    assert_eq!(frame["static_address"], "0x1005");
    assert_eq!(frame["tool_symbol_absent"], true);
    assert_eq!(report["modules"][0]["tool_symbols_absent"], 1);
    assert!(
        has_note(
            &report,
            "strace named 1 frames with symbols their files do not have"
        ),
        "{:?}",
        notes(&report)
    );
}

#[test]
fn a_frame_at_an_offset_in_no_segment_makes_every_frame_of_the_file_a_mismatch() {
    // An honest file has a segment at every offset a frame names. The
    // frame of the first call is at a good offset and is taken back.
    let mut files = Files::default();
    files.images.insert(
        "/opt/app".to_string(),
        (image(&[(0x1000, 0x100, "main")]), None),
    );
    let text = "1700000000.000000 getpid() = 100\n > /opt/app(main+0x5) [0x1005]\n\
                1700000000.000001 getpid() = 100\n > /opt/app() [0x9000]\n";
    let report = report(read(&[(100, text)]), &mut files);
    for event in 0..2 {
        let frame = &report["events"][event]["frames"][0];
        assert_eq!(frame["static_address"], Value::Null, "event {event}");
        assert_eq!(
            frame["unresolved"]["reason"], "file_mismatch",
            "event {event}"
        );
    }
    assert_eq!(report["modules"][0]["state"], "mismatch");
}

/// `/opt/app` with `count` segments of one page each, side by side
/// from 0x1000 in the file and in memory.
fn app_of_segments(count: u64) -> Files {
    let mut image = image(&[(0x1000, 0x100, "main")]);
    image.layout.segments = (0..count)
        .map(|index| LoadSegment {
            address: 0x1000 + index * 0x1000,
            file_offset: 0x1000 + index * 0x1000,
            file_size: 0x1000,
            executable: true,
        })
        .collect();
    let mut files = Files::default();
    files.images.insert("/opt/app".to_string(), (image, None));
    files
}

#[test]
fn a_file_with_more_segments_than_a_loader_would_take_is_not_searched_for_every_frame() {
    // Every frame is looked for in every segment of its file, and a log
    // names millions of frames: a file is taken with 1,024 segments at
    // most, the limit of `observe snapshot`. Past that its frames are
    // not placed, and the file is not called a mismatch for it.
    let text = "1700000000.000000 getpid() = 100\n > /opt/app() [0x1005]\n";
    let placed = report(read(&[(100, text)]), &mut app_of_segments(1_024));
    assert_eq!(placed["events"][0]["frames"][0]["static_address"], "0x1005");
    let past = report(read(&[(100, text)]), &mut app_of_segments(1_025));
    let frame = &past["events"][0]["frames"][0];
    assert_eq!(frame["static_address"], Value::Null);
    assert_eq!(frame["unresolved"]["reason"], "too_many_segments");
    assert_ne!(past["modules"][0]["state"], "mismatch");
}

/// One page of 64 KiB mapped writable, its first byte unmapped, one
/// byte mapped read-only in its place, and the page made executable.
fn a_large_page_replaced_and_made_executable(page_size: Option<u64>) -> Value {
    let mut log = Log::new();
    log.call(&format!(
        "mmap(NULL, 65536, {RW}, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = {A:#x}"
    ));
    log.call(&format!("munmap({A:#x}, 1) = 0"));
    log.call(&format!(
        "mmap({A:#x}, 1, {R}, MAP_PRIVATE|MAP_FIXED|MAP_ANONYMOUS, -1, 0) = {A:#x}"
    ));
    log.protect(A, 65536, RX);
    let mut read = read(&[(100, &log.text)]);
    read.page_size = page_size;
    report(read, &mut Files::default())
}

#[test]
fn memory_is_followed_in_the_pages_of_the_kernel_that_was_traced() {
    // With pages of 64 KiB the kernel unmapped all of the writable
    // page and the page in its place was never writable.
    let large = a_large_page_replaced_and_made_executable(Some(65_536));
    assert_eq!(kinds(&large), [["executable_without_file"]]);
    assert_eq!(large["alarms"][0]["length"], 65_536);
    assert_eq!(large["page_size"], 65_536);
    // With pages of 4 KiB fifteen of the sixteen pages are still the
    // ones that were writable.
    for small in [Some(4_096), None] {
        let small = a_large_page_replaced_and_made_executable(small);
        assert_eq!(kinds(&small), [W_TO_X]);
        assert_eq!(small["page_size"], 4_096);
    }
    // A size no kernel has is not taken.
    for wrong in [0, 1, 4_095, 5_000, 2_048, 1 << 40] {
        let wrong = a_large_page_replaced_and_made_executable(Some(wrong));
        assert_eq!(wrong["page_size"], 4_096);
    }
}

#[test]
fn a_mapping_made_or_moved_is_as_long_as_whole_pages_of_the_traced_kernel() {
    // One byte mapped is one page of 16 KiB; a `mremap` to an address
    // that is not on a page of that size is not followed.
    let mut log = Log::new();
    log.call(&format!(
        "mmap(NULL, 1, {RW}, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = {A:#x}"
    ));
    let last = log.probe(A + 0x3ff0);
    let past = log.probe(A + 0x4000);
    log.call(&format!(
        "mremap({A:#x}, 16384, 16384, MREMAP_MAYMOVE|MREMAP_FIXED, {:#x}) = {:#x}",
        B + 0x1000,
        B + 0x1000
    ));
    let mut read = read(&[(100, &log.text)]);
    read.page_size = Some(16_384);
    let report = report(read, &mut Files::default());
    assert_eq!(frame_memory(&report, last)["protection"], "rw-");
    assert!(frame_memory(&report, past).is_null());
    assert!(
        has_note(&report, "1 calls that change memory were not followed"),
        "{:?}",
        notes(&report)
    );
}

#[test]
fn every_call_that_changes_memory_changes_whole_pages_of_the_traced_kernel() {
    // Pages of 16 KiB, and calls that each name one byte.
    let anonymous = "MAP_PRIVATE|MAP_ANONYMOUS, -1, 0";
    let (c, d, heap) = (A + 0x10_0000, A + 0x20_0000, 0x5555_0000_0000u64);
    let mut log = Log::new();
    // `mprotect`: the whole page was writable and is executable.
    log.call(&format!("mmap(NULL, 16384, {RW}, {anonymous}) = {A:#x}"));
    log.protect(A, 1, RX);
    // `munmap`: the whole page is gone.
    log.call(&format!("mmap(NULL, 16384, {R}, {anonymous}) = {B:#x}"));
    log.call(&format!("munmap({B:#x}, 1) = 0"));
    let unmapped = log.probe(B + 0x3000);
    // `mremap`: the whole page moved.
    log.call(&format!("mmap(NULL, 16384, {R}, {anonymous}) = {c:#x}"));
    log.call(&format!(
        "mremap({c:#x}, 1, 1, MREMAP_MAYMOVE|MREMAP_FIXED, {d:#x}) = {d:#x}"
    ));
    let (moved, left) = (log.probe(d + 0x3000), log.probe(c + 0x3000));
    // `brk`: the heap grew by a whole page.
    log.call(&format!("brk(NULL) = {heap:#x}"));
    log.call(&format!("brk({:#x}) = {:#x}", heap + 1, heap + 1));
    let grown = log.probe(heap + 0x3000);
    // And shrinks by whole pages: the page with the new end stays.
    log.call(&format!("brk({:#x}) = {:#x}", heap + 0x4001, heap + 0x4001));
    log.call(&format!("brk({:#x}) = {:#x}", heap + 1, heap + 1));
    let (kept, given_back) = (log.probe(heap + 0x3000), log.probe(heap + 0x5000));

    let report_with = |page_size| {
        let mut read = read(&[(100, &log.text)]);
        read.page_size = page_size;
        report(read, &mut Files::default())
    };
    let report = report_with(Some(16_384));
    assert_eq!(report["alarms"][0]["length"], 16_384);
    assert!(frame_memory(&report, unmapped).is_null());
    assert_eq!(frame_memory(&report, moved)["protection"], "r--");
    assert!(frame_memory(&report, left).is_null());
    assert_eq!(frame_memory(&report, grown)["protection"], "rw-");
    assert_eq!(frame_memory(&report, kept)["protection"], "rw-");
    assert!(frame_memory(&report, given_back).is_null());
    assert!(
        has_note(&report, "memory is followed in pages of 16384 bytes"),
        "{:?}",
        notes(&report)
    );

    // The same log with pages of 4 KiB: each call changed the first
    // quarter of what it changed above.
    let report = report_with(None);
    assert_eq!(report["alarms"][0]["length"], 4_096);
    assert_eq!(frame_memory(&report, unmapped)["protection"], "r--");
    assert!(frame_memory(&report, moved).is_null());
    assert_eq!(frame_memory(&report, left)["protection"], "r--");
    assert!(frame_memory(&report, grown).is_null());
    assert!(frame_memory(&report, kept).is_null());
    assert!(
        !has_note(&report, "memory is followed in pages of"),
        "{:?}",
        notes(&report)
    );
}

#[test]
fn a_heap_that_grows_within_its_last_page_leaves_that_page_as_it_is() {
    // The kernel maps the pages from the end of the old last page on:
    // a break moved within a page maps nothing, and the page keeps the
    // protection it was given.
    let heap = 0x5555_0000_0000u64;
    let mut log = Log::new();
    log.call(&format!("brk(NULL) = {heap:#x}"));
    log.call(&format!("brk({:#x}) = {:#x}", heap + 1, heap + 1));
    let flip = log.protect(heap, 4096, RX);
    log.call(&format!("brk({:#x}) = {:#x}", heap + 2, heap + 2));
    let page = log.probe(heap + 0x10);
    log.protect(heap, 4096, RX);
    let report = log.report();
    assert_eq!(frame_memory(&report, page)["protection"], "r-x");
    // The second call finds the page executable already: it is still
    // executable memory with no file, and was not written in between.
    assert_eq!(report["alarms"][0]["event"], flip);
    assert_eq!(
        kinds(&report),
        [W_TO_X.to_vec(), vec!["executable_without_file"]]
    );

    // A break that starts within a page: that page was mapped before
    // the trace (the end of the program's data), and the heap's own
    // pages start after it.
    let mut log = Log::new();
    log.call(&format!("brk(NULL) = {:#x}", heap + 0x800));
    log.call(&format!("brk({:#x}) = {:#x}", heap + 0x1800, heap + 0x1800));
    let (before, grown) = (log.probe(heap + 0x900), log.probe(heap + 0x1100));
    let report = log.report();
    assert!(frame_memory(&report, before).is_null());
    assert_eq!(frame_memory(&report, grown)["protection"], "rw-");
}

#[test]
fn a_mprotect_that_reaches_to_the_end_of_a_mapping_that_grows_is_counted_as_not_followed() {
    // With `PROT_GROWSDOWN` the kernel changes the pages from the ones
    // named down to the start of a mapping that grows down, a stack.
    // Which pages those are is not followed: the pages named change,
    // and the count of alarms says that it may not be whole.
    for grows in ["PROT_GROWSDOWN", "PROT_GROWSUP", "0x1000000", "0x2000000"] {
        let mut log = Log::new();
        log.call(&format!(
            "mmap(NULL, 12288, {RX}, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = {A:#x}"
        ));
        log.call(&format!(
            "mprotect({:#x}, 4096, {RW}|{grows}) = 0",
            A + 0x1000
        ));
        let named = log.probe(A + 0x1010);
        let report = log.report();
        assert_eq!(frame_memory(&report, named)["protection"], "rw-", "{grows}");
        assert!(
            has_note(&report, "1 calls that change memory were not followed"),
            "{grows}: {:?}",
            notes(&report)
        );
        assert_eq!(report["alarms_incomplete"], true, "{grows}");
    }
    // Without it the call is followed as any other.
    let mut log = Log::new();
    log.map(3, R, A);
    log.protect(A + 0x1000, 4096, &format!("{RW}|PROT_SEM|0x10"));
    let report = log.report();
    assert_eq!(report["alarms_incomplete"], false);
}

#[test]
fn a_mapping_that_grows_down_is_counted_as_not_followed() {
    // A touch below a mapping made with `MAP_GROWSDOWN` extends it
    // downward with no call, as writable as the mapping is (seen on
    // Linux 6.18: one page mapped, the page below written, and the
    // area in `/proc/self/maps` is two pages). A later `mprotect` of
    // such a page to executable is a flip the replay cannot see, so
    // the count of alarms says that it may not be whole.
    for flags in [
        "MAP_PRIVATE|MAP_ANONYMOUS|MAP_GROWSDOWN",
        "MAP_PRIVATE|MAP_ANONYMOUS|0x100",
        "0x122",
    ] {
        let mut log = Log::new();
        log.call(&format!("mmap(NULL, 4096, {RW}, {flags}, -1, 0) = {A:#x}"));
        log.protect(A - 0x1000, 4096, RX);
        let inside = log.probe(A + 0x10);
        let report = log.report();
        // The pages it names are followed as for any mapping.
        assert_eq!(
            frame_memory(&report, inside)["protection"],
            "rw-",
            "{flags}"
        );
        assert!(
            has_note(&report, "1 calls that change memory were not followed"),
            "{flags}: {:?}",
            notes(&report)
        );
        assert_eq!(report["alarms_incomplete"], true, "{flags}");
    }
    // A mapping that does not grow is followed whole. `MAP_STACK`
    // (0x20000) and `MAP_FIXED` (0x10) do not make one grow.
    for flags in [
        "MAP_PRIVATE|MAP_ANONYMOUS|MAP_STACK",
        "MAP_PRIVATE|MAP_ANONYMOUS|0x20010",
    ] {
        let mut log = Log::new();
        log.call(&format!("mmap(NULL, 4096, {RW}, {flags}, -1, 0) = {A:#x}"));
        let report = log.report();
        assert_eq!(report["alarms_incomplete"], false, "{flags}");
    }
    // A call that failed mapped nothing.
    let mut log = Log::new();
    log.call(&format!(
        "mmap(NULL, 4096, {RW}, MAP_PRIVATE|MAP_ANONYMOUS|MAP_GROWSDOWN, -1, 0) = -1 ENOMEM (Cannot allocate memory)"
    ));
    assert_eq!(log.report()["alarms_incomplete"], false);
}

/// The log of a kernel with pages of 4 KiB: a page mapped writable, the
/// page before it mapped read-only, and the first made executable.
fn two_small_pages(page_size: Option<u64>) -> Value {
    let mut log = Log::new();
    log.call(&format!(
        "mmap(NULL, 4096, {RW}, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = {:#x}",
        A + 0x2000
    ));
    log.call(&format!(
        "mmap(NULL, 4096, {R}, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = {:#x}",
        A + 0x1000
    ));
    log.protect(A + 0x2000, 4096, RX);
    let mut read = read(&[(100, &log.text)]);
    read.page_size = page_size;
    report(read, &mut Files::default())
}

#[test]
fn a_page_size_larger_than_the_one_traced_shows_in_the_addresses_and_marks_the_count() {
    // With the size that was traced the flip raises its alarm.
    let right = two_small_pages(None);
    assert_eq!(kinds(&right), [W_TO_X]);
    assert_eq!(right["alarms_incomplete"], false);
    assert!(!has_note(
        &right,
        "1 calls that change memory name an address"
    ));
    // With a larger size given, the second mapping takes the place of
    // the first in the replay and the alarm is lost. The log shows the
    // mistake: every call that changes memory and worked starts on a
    // page of the kernel, and here three do not.
    for size in [16_384u64, 65_536] {
        let wrong = two_small_pages(Some(size));
        assert_eq!(wrong["alarms_incomplete"], true, "{size}");
        assert!(
            has_note(
                &wrong,
                &format!(
                    "3 calls that change memory name an address that is not a multiple of {size} bytes (the first is event 0)"
                )
            ),
            "{size}: {:?}",
            notes(&wrong)
        );
    }
    // Each call that names an address counts, by the address it names
    // or returns; one that failed changed nothing and proves nothing.
    let one = |call: String| {
        let mut log = Log::new();
        log.call(&format!(
            "mmap(NULL, 131072, {RW}, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = {A:#x}"
        ));
        log.call(&call);
        let mut read = read(&[(100, &log.text)]);
        read.page_size = Some(65_536);
        report(read, &mut Files::default())
    };
    let off = A + 0x1000;
    for call in [
        format!("mprotect({off:#x}, 4096, {R}) = 0"),
        format!("pkey_mprotect({off:#x}, 4096, {R}, 0) = 0"),
        format!("munmap({off:#x}, 4096) = 0"),
        // Failed at a hole after the pages before it: the kernel had
        // taken the address.
        format!("mprotect({off:#x}, 4096, {R}) = -1 ENOMEM (Cannot allocate memory)"),
        format!(
            "mremap({off:#x}, 4096, 8192, MREMAP_MAYMOVE) = {:#x}",
            A + 0x10_0000
        ),
        format!(
            "mremap({A:#x}, 4096, 8192, MREMAP_MAYMOVE) = {:#x}",
            A + 0x10_1000
        ),
    ] {
        let report = one(call.clone());
        assert!(
            has_note(
                &report,
                "1 calls that change memory name an address that is not a multiple of 65536 bytes (the first is event 1)"
            ),
            "{call}: {:?}",
            notes(&report)
        );
        assert_eq!(report["alarms_incomplete"], true, "{call}");
    }
    for call in [
        format!("mprotect({A:#x}, 4096, {R}) = 0"),
        format!("munmap({:#x}, 4096) = 0", A + 0x1_0000),
        format!("mprotect({off:#x}, 4096, {R}) = -1 EINVAL (Invalid argument)"),
        format!("munmap({off:#x}, 4096) = -1 EINVAL (Invalid argument)"),
        format!("brk({:#x}) = {:#x}", A + 0x20_0123, A + 0x20_0123),
    ] {
        let report = one(call.clone());
        assert_eq!(report["alarms_incomplete"], false, "{call}");
    }
}

#[test]
fn a_frame_at_the_end_of_an_executable_segment_is_placed_and_the_file_is_not_doubted() {
    // The address after the last instruction of a segment is the place
    // a call made by that instruction returns to: a program written in
    // assembly whose last instruction is `syscall` has a frame there.
    // One byte further is in no segment.
    let mut files = Files::default();
    files.images.insert(
        "/opt/app".to_string(),
        (image(&[(0x1000, 0x100, "main")]), None),
    );
    let text = "1700000000.000000 getpid() = 100\n > /opt/app(main+0x5) [0x1005]\n\
                1700000000.000001 getpid() = 100\n > /opt/app() [0x2000]\n";
    let placed = report(read(&[(100, text)]), &mut files);
    assert_eq!(
        placed["modules"][0]["state"], "read",
        "{:#}",
        placed["modules"]
    );
    assert_eq!(placed["events"][0]["frames"][0]["static_address"], "0x1005");
    assert_eq!(placed["events"][1]["frames"][0]["static_address"], "0x2000");
    assert_eq!(placed["events"][1]["frames"][0]["unresolved"], Value::Null);

    let mut files = Files::default();
    files.images.insert(
        "/opt/app".to_string(),
        (image(&[(0x1000, 0x100, "main")]), None),
    );
    let text = "1700000000.000000 getpid() = 100\n > /opt/app() [0x2001]\n";
    let past = report(read(&[(100, text)]), &mut files);
    assert_eq!(past["modules"][0]["state"], "mismatch");
}

#[test]
fn the_end_of_a_segment_that_is_not_executable_is_in_no_segment() {
    // No call returns to the byte after data.
    let mut data = image(&[(0x1000, 0x100, "main")]);
    data.layout.segments[0].executable = false;
    let mut files = Files::default();
    files.images.insert("/opt/app".to_string(), (data, None));
    let text = "1700000000.000000 getpid() = 100\n > /opt/app() [0x2000]\n";
    let report = report(read(&[(100, text)]), &mut files);
    assert_eq!(report["modules"][0]["state"], "mismatch");
}

#[test]
fn a_frame_with_a_relative_path_is_not_placed_and_no_file_is_asked_for() {
    // The same path means another file in another directory.
    let mut files = Files::default();
    files
        .images
        .insert("app".to_string(), (image(&[(0x1000, 0x100, "main")]), None));
    let text = "1700000000.000000 getpid() = 100\n > app(main+0x5) [0x1005]\n";
    let report = report(read(&[(100, text)]), &mut files);
    let frame = &report["events"][0]["frames"][0];
    assert_eq!(frame["static_address"], Value::Null);
    assert_eq!(frame["unresolved"]["reason"], "path_relative");
    assert_eq!(files.asked, Vec::<String>::new());
}

// The replay stops for lack of work; what needs no history goes on.

/// `pages` one-page calls side by side from `A`, each made by its own
/// call, alternately read-write and read-only, then `calls` calls over
/// all of them alternately to read-only and to no access. No two ranges
/// can join: a neighbour was writable and the next one never was.
fn ranges_that_never_join(pages: u64, calls: u64) -> Log {
    ranges_that_never_join_but(pages, calls, None)
}

/// The same, but for the event `other.0`, which asks for the protection
/// `other.1`.
fn ranges_that_never_join_but(pages: u64, calls: u64, other: Option<(usize, &str)>) -> Log {
    let mut log = Log::new();
    for page in 0..pages {
        let protection = if page % 2 == 0 { RW } else { R };
        log.call(&format!(
            "mmap({:#x}, 4096, {protection}, MAP_PRIVATE|MAP_FIXED|MAP_ANONYMOUS, -1, 0) = {:#x}",
            A + page * 0x1000,
            A + page * 0x1000
        ));
    }
    for call in 0..calls {
        let protection = match other {
            Some((event, protection)) if event == log.events => protection,
            _ if call % 2 == 0 => R,
            _ => "PROT_NONE",
        };
        log.protect(A, pages * 4096, protection);
    }
    log
}

#[test]
fn alarms_that_need_no_history_still_come_after_the_replay_stopped() {
    let mut log = ranges_that_never_join(3_200, 3_200);
    let map = log.call(
        "mmap(NULL, 4096, PROT_READ|PROT_WRITE|PROT_EXEC, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = 0x7e0000000000",
    );
    let protect = log.call("mprotect(0x7e0000100000, 4096, PROT_READ|PROT_WRITE|PROT_EXEC) = 0");
    let report = log.report();
    assert!(
        has_note(&report, "the memory changes are followed up to event"),
        "{:?}",
        notes(&report)
    );
    let found = report["alarms"].as_array().expect("alarms");
    let at = |event: usize| found.iter().find(|alarm| alarm["event"] == event);
    let map_alarm = at(map).unwrap_or_else(|| panic!("no alarm for the mmap: {found:?}"));
    assert_eq!(
        map_alarm["kinds"],
        serde_json::json!(["writable_and_executable", "executable_without_file"])
    );
    let protect_alarm = at(protect).unwrap_or_else(|| panic!("no alarm for the mprotect"));
    assert_eq!(
        protect_alarm["kinds"],
        serde_json::json!(["writable_and_executable"])
    );
}

#[test]
fn a_followed_huge_mapping_keeps_its_huge_length_once_the_replay_stopped() {
    // The call is one the replay can follow (the size is known), so its
    // alarm names the whole huge page, as it does before the work ran
    // out. A size no kernel has is a call not followed, and the length
    // the call gave is the one named for it.
    let mut log = ranges_that_never_join(3_200, 3_200);
    let huge = log.call(
        "mmap(NULL, 4096, PROT_READ|PROT_WRITE|PROT_EXEC, MAP_PRIVATE|MAP_ANONYMOUS|MAP_HUGETLB|21<<MAP_HUGE_SHIFT, -1, 0) = 0x7e0000400000",
    );
    let odd = log.call(
        "mmap(NULL, 4096, PROT_READ|PROT_WRITE|PROT_EXEC, MAP_PRIVATE|MAP_ANONYMOUS|MAP_HUGETLB|63<<MAP_HUGE_SHIFT, -1, 0) = 0x7e0000800000",
    );
    let report = log.report();
    assert!(report["replay_stopped_at"].is_u64(), "the replay stops");
    let found = report["alarms"].as_array().expect("alarms");
    let length_at = |event: usize| {
        found
            .iter()
            .find(|alarm| alarm["event"] == event)
            .unwrap_or_else(|| panic!("no alarm for event {event}: {found:?}"))["length"]
            .as_u64()
    };
    assert_eq!(length_at(huge), Some(0x20_0000));
    assert_eq!(length_at(odd), Some(4096));
}

#[test]
fn the_call_at_which_the_replay_stops_still_raises_the_alarm_it_tells_alone() {
    // The same log twice: the second time the call the replay stopped
    // at asks for writable and executable pages. The work for it runs
    // out at the same place, and the alarm that needs no history is
    // raised for it too.
    let stopped = ranges_that_never_join(3_200, 3_200).report()["replay_stopped_at"]
        .as_u64()
        .expect("the replay stops") as usize;
    assert!(stopped >= 3_200, "stopped at {stopped}, at a mapping");
    let log = ranges_that_never_join_but(
        3_200,
        3_200,
        Some((stopped, "PROT_READ|PROT_WRITE|PROT_EXEC")),
    );
    let report = log.report();
    assert_eq!(report["replay_stopped_at"], stopped);
    let found = report["alarms"].as_array().expect("alarms");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["event"], stopped);
    assert_eq!(
        found[0]["kinds"],
        serde_json::json!(["writable_and_executable"])
    );
}

#[test]
fn a_replay_that_stopped_says_at_which_event_in_the_report() {
    let mut log = ranges_that_never_join(3_200, 3_200);
    let after = log.call("getpid() = 1");
    let report = log.report();
    assert!(
        has_note(&report, "the memory changes are followed up to event"),
        "{:?}",
        notes(&report)
    );
    let stopped = report["replay_stopped_at"]
        .as_u64()
        .unwrap_or_else(|| panic!("replay_stopped_at: {}", report["replay_stopped_at"]));
    assert!(
        stopped < after as u64,
        "stopped at {stopped}, last event {after}"
    );
    assert_eq!(report["alarms_incomplete"], true);
}

#[test]
fn a_trace_that_was_followed_to_its_end_says_so_with_a_null_replay_stopped_at() {
    let mut log = Log::new();
    log.map(1, RW, A);
    log.protect(A, 4096, RX);
    let report = log.report();
    assert_eq!(report.get("replay_stopped_at"), Some(&Value::Null));
    assert_eq!(report["alarms_incomplete"], false);
    assert!(!has_note(&report, "followed up to event"));
}

#[test]
fn many_one_page_mappings_and_many_calls_over_all_of_them_are_followed_to_the_end() {
    // 2,000 pages, each mapped by its own call, 5,000 calls over all of
    // them, then one call that makes all of them executable. They are
    // one area in the kernel, and the replay holds them as one: 10
    // million ranges gone over would be more than the work it allows.
    let mut log = Log::new();
    for page in 0..2_000u64 {
        log.call(&format!(
            "mmap({:#x}, 4096, {RW}, MAP_PRIVATE|MAP_FIXED|MAP_ANONYMOUS, -1, 0) = {:#x}",
            A + page * 0x1000,
            A + page * 0x1000
        ));
    }
    let all = 2_000 * 4096;
    for call in 0..5_000 {
        log.protect(A, all, if call % 2 == 0 { R } else { RW });
    }
    let last = log.protect(A, all, RX);
    let report = log.report();
    assert!(
        !has_note(&report, "followed up to event"),
        "{:?}",
        notes(&report)
    );
    let flips = alarms_with(&report, "writable_to_executable");
    assert_eq!(flips.len(), 1, "{:?}", report["alarms"]);
    assert_eq!(flips[0]["event"], last);
}
