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
fn a_trace_with_a_second_mapping_says_that_its_pages_count_as_written() {
    let mut log = Log::new();
    log.call(&format!(
        "mmap(NULL, 8192, PROT_READ, MAP_SHARED, 3</tmp/f>, 0) = {A:#x}"
    ));
    let second = second_mapping(&mut log, A, 8192, B);
    let report = log.report();
    assert!(
        has_note(
            &report,
            &format!("1 calls made a second mapping of shared pages (the first is event {second})")
        ),
        "{:?}",
        notes(&report)
    );
    // And a trace with none does not.
    let mut log = Log::new();
    log.map(1, RW, A);
    assert!(!has_note(&log.report(), "second mapping"));
}

#[test]
fn a_second_mapping_has_one_protection_and_the_history_of_each_page() {
    // The kernel makes the second mapping one area with the protection
    // of the area at the old address (checked on Linux 6.18: `r--s` for
    // both pages here, though the second page of the first mapping is
    // `rw-s`). What each page was is the page's own.
    let mut log = Log::new();
    log.call(&format!(
        "mmap(NULL, 8192, PROT_READ, MAP_SHARED|MAP_ANONYMOUS, -1, 0) = {A:#x}"
    ));
    log.protect(A + 0x1000, 4096, RW);
    second_mapping(&mut log, A, 8192, B);
    let first = log.probe(B + 0x10);
    let second = log.probe(B + 0x1010);
    let report = log.report();
    assert_eq!(frame_memory(&report, first)["protection"], "r--");
    assert_eq!(frame_memory(&report, first)["were_writable"], false);
    assert_eq!(frame_memory(&report, second)["protection"], "r--");
    assert_eq!(frame_memory(&report, second)["were_writable"], true);
}

#[test]
fn a_page_that_was_never_writable_is_not_one_in_a_second_mapping() {
    // The first page of the two: no page of the second mapping takes
    // what another page was.
    let mut log = second_mapping_of_a_written_page("MAP_SHARED|MAP_ANONYMOUS, -1");
    log.protect(B, 4096, RX);
    let report = log.report();
    assert_eq!(kinds(&report), [["executable_without_file"]]);
}

#[test]
fn a_first_page_that_was_writable_does_not_make_the_pages_after_it_so_in_a_second_mapping() {
    let mut log = Log::new();
    log.call(&format!(
        "mmap(NULL, 8192, PROT_READ, MAP_SHARED|MAP_ANONYMOUS, -1, 0) = {A:#x}"
    ));
    log.protect(A, 4096, RW);
    log.protect(A, 4096, R);
    second_mapping(&mut log, A, 8192, B);
    let first = log.probe(B + 0x10);
    let second = log.probe(B + 0x1010);
    let report = log.report();
    assert_eq!(frame_memory(&report, first)["were_writable"], true);
    assert_eq!(frame_memory(&report, second)["were_writable"], false);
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
}

#[test]
fn a_trace_that_was_followed_to_its_end_says_so_with_a_null_replay_stopped_at() {
    let mut log = Log::new();
    log.map(1, RW, A);
    log.protect(A, 4096, RX);
    let report = log.report();
    assert_eq!(report.get("replay_stopped_at"), Some(&Value::Null));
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
