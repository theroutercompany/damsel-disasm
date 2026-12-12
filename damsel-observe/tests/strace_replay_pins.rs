//! Pins on what a trace report says, through its JSON form only.
//!
//! Each test writes a small strace log (the text strace 6.8 prints with
//! `-ff -ttt -T -yy -k`), reads it, builds the report and looks at what
//! a user sees: the alarms and the event they are for, the `memory` of
//! an event, the `memory` a frame without a file is tied to, which
//! frames got a static address. Nothing here names a field of a report
//! type: only the keys of its JSON.

use damsel_observe::strace::{ParseLimits, StraceReader};
use damsel_observe::strace_run::strace_arguments;
use damsel_observe::{
    LoadSegment, ModuleImage, ModuleLayout, SymbolIndex, TraceFile, TraceFileLoader,
    build_trace_report,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::Path;

/// Module files that tests hand out by path; any other path is not
/// there.
#[derive(Default)]
struct Files {
    images: HashMap<String, (ModuleImage, Option<u64>)>,
}

impl TraceFileLoader for Files {
    fn load(&mut self, path: &str) -> TraceFile {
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

/// A file whose segment at file offset and address 0x1000 holds 0x1000
/// bytes: a frame `[0x1010]` is at static address 0x1010.
fn image() -> ModuleImage {
    ModuleImage {
        layout: ModuleLayout {
            segments: vec![LoadSegment {
                address: 0x1000,
                file_offset: 0x1000,
                file_size: 0x1000,
                executable: true,
            }],
        },
        symbols: SymbolIndex::default(),
        build_id: None,
    }
}

/// The logs of several threads, with times that rise with every line
/// added, whatever the thread.
struct Scenario {
    logs: BTreeMap<u32, String>,
    events: usize,
    clock: u32,
    /// `-ttt` seconds since the epoch, or `-tt` time of day.
    dated: bool,
}

impl Scenario {
    fn new() -> Self {
        Self {
            logs: BTreeMap::new(),
            events: 0,
            clock: 0,
            dated: true,
        }
    }

    /// A log with the time of day only, no date.
    fn undated() -> Self {
        Self {
            dated: false,
            ..Self::new()
        }
    }

    /// One event line of thread `tid`; the index of the event in the
    /// report.
    fn event(&mut self, tid: u32, text: &str) -> usize {
        self.clock += 1;
        let time = if self.dated {
            format!("1796134001.{:06}", self.clock)
        } else {
            format!("13:05:01.{:06}", self.clock)
        };
        let log = self.logs.entry(tid).or_default();
        writeln!(log, "{time} {text}").expect("write to a string");
        self.events += 1;
        self.events - 1
    }

    /// A stack line for the last call of `tid`: code at `address` that
    /// strace could not tie to a file.
    fn frame_in_memory(&mut self, tid: u32, address: u64) {
        let log = self.logs.entry(tid).or_default();
        writeln!(log, " > unexpected_backtracing_error [{address:#x}]").expect("write");
    }

    /// A stack line in a file, at a file offset.
    fn frame_in_file(&mut self, tid: u32, module: &str, offset: u64) {
        let log = self.logs.entry(tid).or_default();
        writeln!(log, " > {module}() [{offset:#x}]").expect("write");
    }

    fn map(&mut self, tid: u32, protection: &str, address: u64) -> usize {
        self.map_pages(tid, 1, protection, address)
    }

    fn map_pages(&mut self, tid: u32, pages: u64, protection: &str, address: u64) -> usize {
        self.event(
            tid,
            &format!(
                "mmap(NULL, {}, {protection}, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = {address:#x} <0.000010>",
                pages * 4096
            ),
        )
    }

    fn map_file(&mut self, tid: u32, protection: &str, path: &str, address: u64) -> usize {
        self.event(
            tid,
            &format!(
                "mmap(NULL, 4096, {protection}, MAP_PRIVATE, 3<{path}>, 0) = {address:#x} <0.000010>"
            ),
        )
    }

    fn protect(&mut self, tid: u32, address: u64, protection: &str) -> usize {
        self.event(
            tid,
            &format!("mprotect({address:#x}, 4096, {protection}) = 0 <0.000005>"),
        )
    }

    /// A call that does nothing, to hang a stack on.
    fn probe(&mut self, tid: u32, address: u64) -> usize {
        let index = self.event(tid, "getpid() = 1 <0.000001>");
        self.frame_in_memory(tid, address);
        index
    }

    fn report_with(&self, files: &mut Files) -> Value {
        let mut reader = StraceReader::new(ParseLimits::default());
        for (tid, text) in &self.logs {
            reader
                .read_thread_log(Some(*tid), text.as_bytes())
                .expect("read the log");
        }
        let report = build_trace_report(reader.finish(), files);
        serde_json::to_value(&report).expect("the report as JSON")
    }

    fn report(&self) -> Value {
        self.report_with(&mut Files::default())
    }
}

fn text(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("not text: {value}"))
}

/// The alarms as (event, kinds).
fn alarms(report: &Value) -> Vec<(usize, Vec<String>)> {
    report["alarms"]
        .as_array()
        .expect("alarms")
        .iter()
        .map(|alarm| {
            (
                alarm["event"].as_u64().expect("event") as usize,
                alarm["kinds"]
                    .as_array()
                    .expect("kinds")
                    .iter()
                    .map(|kind| text(kind).to_string())
                    .collect(),
            )
        })
        .collect()
}

fn kinds(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// The `memory` the first frame of event `index` is tied to.
fn frame_memory(report: &Value, index: usize) -> &Value {
    &report["events"][index]["frames"][0]["memory"]
}

const RW: &str = "PROT_READ|PROT_WRITE";
const RX: &str = "PROT_READ|PROT_EXEC";
const R: &str = "PROT_READ";
const PAGE_A: u64 = 0x1000_0000;

#[test]
fn a_mprotect_refused_for_its_arguments_changes_nothing() {
    // `EINVAL`: the kernel refused the call before it looked at a page.
    let mut scenario = Scenario::new();
    scenario.map(100, RW, PAGE_A);
    let failed = scenario.event(
        100,
        &format!(
            "mprotect({:#x}, 4096, {RX}) = -1 EINVAL (Invalid argument) <0.000005>",
            PAGE_A + 1
        ),
    );
    let probe = scenario.probe(100, PAGE_A + 0x10);
    let flip = scenario.protect(100, PAGE_A, RX);
    let report = scenario.report();

    assert_eq!(report["events"][failed]["name"], "mprotect");
    assert!(report["events"][failed]["memory"].is_null());
    // The page is still writable and not executable.
    assert_eq!(frame_memory(&report, probe)["protection"], "rw-");
    // The call that worked is the flip.
    let found = alarms(&report);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, flip);
    assert!(found[0].1.contains(&"writable_to_executable".to_string()));
    assert_eq!(report["alarms"][0]["before"], "rw-");
    assert!(report["alarms"][0].get("call_failed").is_none());
}

#[test]
fn a_mprotect_that_failed_for_access_raises_its_alarm_and_the_next_one_does_too() {
    // `EACCES`: the kernel went through the areas and stopped at one
    // that may not have the protection. The areas before it changed,
    // and the trace does not say which that one was: the alarm is
    // raised and says the call failed, and the page keeps a protection
    // without execute, so the call that works raises the alarm again.
    let mut scenario = Scenario::new();
    scenario.map(100, RW, PAGE_A);
    let failed = scenario.event(
        100,
        &format!("mprotect({PAGE_A:#x}, 4096, {RX}) = -1 EACCES (Permission denied) <0.000005>"),
    );
    let probe = scenario.probe(100, PAGE_A + 0x10);
    let flip = scenario.protect(100, PAGE_A, RX);
    let report = scenario.report();

    assert!(report["events"][failed]["memory"].is_null());
    assert_eq!(frame_memory(&report, probe)["protection"], "rw-");
    let found = alarms(&report);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0].0, failed);
    assert!(found[0].1.contains(&"writable_to_executable".to_string()));
    assert_eq!(report["alarms"][0]["call_failed"], "EACCES");
    assert_eq!(found[1].0, flip);
    assert!(found[1].1.contains(&"writable_to_executable".to_string()));
    assert!(report["alarms"][1].get("call_failed").is_none());
}

#[test]
fn a_range_past_unknown_pages_keeps_its_protection_when_a_mprotect_fails_at_a_hole() {
    // Read-write pages, pages no traced call mapped, read-write pages,
    // and one call over all of them to read-execute that fails with
    // `ENOMEM`. The hole is in the pages not known: the range before
    // them changed. The range after them changed only if the hole is
    // further on, so the alarm covers it and it stays as it was.
    let mut scenario = Scenario::new();
    scenario.map(100, RW, PAGE_A);
    scenario.map(100, RW, PAGE_A + 0x2000);
    let failed = scenario.event(
        100,
        &format!(
            "mprotect({PAGE_A:#x}, 16384, {RX}) = -1 ENOMEM (Cannot allocate memory) <0.000005>"
        ),
    );
    let before_the_gap = scenario.probe(100, PAGE_A + 0x10);
    let after_the_gap = scenario.probe(100, PAGE_A + 0x2010);
    let in_the_gap = scenario.probe(100, PAGE_A + 0x1010);
    let report = scenario.report();

    let found = alarms(&report);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, failed);
    assert_eq!(report["alarms"][0]["call_failed"], "ENOMEM");
    assert_eq!(report["alarms"][0]["start"], format!("{PAGE_A:#x}"));
    // To the end of the last range known, not into the pages after it.
    assert_eq!(report["alarms"][0]["length"], 0x3000);
    assert_eq!(frame_memory(&report, before_the_gap)["protection"], "r-x");
    assert_eq!(frame_memory(&report, after_the_gap)["protection"], "rw-");
    assert!(frame_memory(&report, in_the_gap).is_null());
}

#[test]
fn a_failed_mmap_maps_nothing() {
    let mut scenario = Scenario::new();
    let failed = scenario.event(
        100,
        &format!(
            "mmap(NULL, 4096, {RX}, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = -1 ENOMEM (Cannot allocate memory) <0.000010>"
        ),
    );
    let report = scenario.report();
    assert!(report["events"][failed]["memory"].is_null());
    assert!(report["alarms"].as_array().expect("alarms").is_empty());
}

#[test]
fn a_fork_gets_a_copy_of_the_address_space() {
    let mut scenario = Scenario::new();
    scenario.map(100, RW, PAGE_A);
    scenario.event(100, "fork() = 101 <0.000100>");
    let child = scenario.protect(101, PAGE_A, RX);
    let parent = scenario.protect(100, PAGE_A, RX);
    let report = scenario.report();

    // The child's page is its own: the parent's is still writable when
    // the parent flips it.
    let found = alarms(&report);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0].0, child);
    assert_eq!(found[1].0, parent);
    for (_, kinds) in &found {
        assert!(kinds.contains(&"writable_to_executable".to_string()));
    }
}

#[test]
fn a_clone_without_clone_vm_gets_a_copy_of_the_address_space() {
    let mut scenario = Scenario::new();
    scenario.map(100, RW, PAGE_A);
    scenario.event(
        100,
        "clone(child_stack=NULL, flags=CLONE_CHILD_CLEARTID|CLONE_CHILD_SETTID|SIGCHLD, child_tidptr=0x7f0000001000) = 101 <0.000100>",
    );
    let child = scenario.protect(101, PAGE_A, RX);
    let parent = scenario.protect(100, PAGE_A, RX);
    let report = scenario.report();

    let found = alarms(&report);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0].0, child);
    assert_eq!(found[1].0, parent);
    for (_, kinds) in &found {
        assert!(kinds.contains(&"writable_to_executable".to_string()));
    }
}

#[test]
fn a_thread_made_with_clone_vm_shares_the_address_space() {
    let mut scenario = Scenario::new();
    scenario.map(100, RW, PAGE_A);
    scenario.event(
        100,
        "clone3({flags=CLONE_VM|CLONE_FS|CLONE_FILES|CLONE_SIGHAND|CLONE_THREAD|CLONE_SYSVSEM|CLONE_SETTLS|CLONE_PARENT_SETTID|CLONE_CHILD_CLEARTID, child_tid=0x7f0000002000, parent_tid=0x7f0000002000, exit_signal=0, stack=0x7f0000003000, stack_size=0x7fff80, tls=0x7f0000002740}, 88) = 101 <0.000100>",
    );
    scenario.protect(101, PAGE_A, RX);
    let probe = scenario.probe(100, PAGE_A + 0x10);
    let report = scenario.report();

    // What the thread did to the page is what the parent's code sits in.
    let memory = frame_memory(&report, probe);
    assert_eq!(memory["protection"], "r-x", "{memory:#}");
    assert_eq!(memory["were_writable"], true);
}

#[test]
fn an_execve_starts_an_address_space_with_nothing_known() {
    let mut scenario = Scenario::new();
    scenario.map(100, RW, PAGE_A);
    // A call that fails leaves the program as it is.
    scenario.event(
        100,
        "execve(\"/nowhere\", [\"x\"], 0x7ffc1f2a3b48 /* 27 vars */) = -1 ENOENT (No such file or directory) <0.000100>",
    );
    let before = scenario.probe(100, PAGE_A + 0x10);
    scenario.event(
        100,
        "execve(\"/usr/bin/true\", [\"true\"], 0x7ffc1f2a3b48 /* 27 vars */) = 0 <0.000300>",
    );
    let after = scenario.probe(100, PAGE_A + 0x10);
    scenario.protect(100, PAGE_A, RX);
    let report = scenario.report();

    assert_eq!(frame_memory(&report, before)["protection"], "rw-");
    assert!(frame_memory(&report, after).is_null());
    // The page of the old program is not there to flip.
    assert!(alarms(&report).is_empty(), "{:#}", report["alarms"]);
}

#[test]
fn an_unmapped_page_is_no_longer_known() {
    let mut scenario = Scenario::new();
    scenario.map_pages(100, 3, RW, PAGE_A);
    let unmap = scenario.event(
        100,
        &format!("munmap({:#x}, 4096) = 0 <0.000010>", PAGE_A + 0x1000),
    );
    let first = scenario.probe(100, PAGE_A + 0x10);
    let middle = scenario.probe(100, PAGE_A + 0x1010);
    let last = scenario.probe(100, PAGE_A + 0x2010);
    let report = scenario.report();

    assert_eq!(report["events"][unmap]["memory"]["operation"], "unmap");
    assert_eq!(frame_memory(&report, first)["protection"], "rw-");
    assert_eq!(
        frame_memory(&report, first)["start"],
        format!("{PAGE_A:#x}")
    );
    assert!(frame_memory(&report, middle).is_null());
    assert_eq!(frame_memory(&report, last)["protection"], "rw-");
    assert_eq!(
        frame_memory(&report, last)["start"],
        format!("{:#x}", PAGE_A + 0x2000)
    );
}

#[test]
fn a_moved_mapping_is_known_where_it_went() {
    const MOVED: u64 = 0x2000_0000;
    let mut scenario = Scenario::new();
    scenario.map(100, RW, PAGE_A);
    let moved = scenario.event(
        100,
        &format!("mremap({PAGE_A:#x}, 4096, 8192, MREMAP_MAYMOVE) = {MOVED:#x} <0.000010>"),
    );
    let there = scenario.probe(100, MOVED + 0x10);
    let here = scenario.probe(100, PAGE_A + 0x10);
    let report = scenario.report();

    assert_eq!(report["events"][moved]["memory"]["operation"], "move");
    let memory = frame_memory(&report, there);
    assert_eq!(memory["protection"], "rw-", "{memory:#}");
    assert_eq!(memory["start"], format!("{MOVED:#x}"));
    assert_eq!(memory["mapped_by"], 0);
    assert!(frame_memory(&report, here).is_null());
}

#[test]
fn brk_maps_the_heap_it_grows() {
    const HEAP: u64 = 0x5555_0000;
    let mut scenario = Scenario::new();
    scenario.event(100, &format!("brk(NULL) = {HEAP:#x} <0.000010>"));
    let grown = scenario.event(
        100,
        &format!(
            "brk({:#x}) = {:#x} <0.000010>",
            HEAP + 0x21000,
            HEAP + 0x21000
        ),
    );
    let inside = scenario.probe(100, HEAP + 0x10);
    let shrunk = scenario.event(
        100,
        &format!(
            "brk({:#x}) = {:#x} <0.000010>",
            HEAP + 0x10000,
            HEAP + 0x10000
        ),
    );
    let kept = scenario.probe(100, HEAP + 0x5010);
    let given_back = scenario.probe(100, HEAP + 0x15010);
    let report = scenario.report();

    assert_eq!(report["events"][grown]["memory"]["operation"], "heap");
    assert_eq!(
        report["events"][grown]["memory"]["start"],
        format!("{HEAP:#x}")
    );
    assert_eq!(report["events"][grown]["memory"]["length"], 0x21000);
    assert_eq!(report["events"][grown]["memory"]["protection"], "rw-");
    let memory = frame_memory(&report, inside);
    assert_eq!(memory["protection"], "rw-", "{memory:#}");
    assert_eq!(memory["start"], format!("{HEAP:#x}"));
    assert!(report["events"][shrunk]["memory"].is_null());
    assert_eq!(frame_memory(&report, kept)["protection"], "rw-");
    assert!(frame_memory(&report, given_back).is_null());
}

#[test]
fn the_thread_that_ran_execve_takes_the_address_space_of_the_one_it_replaced() {
    let mut scenario = Scenario::new();
    scenario.map(100, RW, PAGE_A);
    scenario.event(
        100,
        "clone3({flags=CLONE_VM|CLONE_FS|CLONE_FILES|CLONE_SIGHAND|CLONE_THREAD|CLONE_SYSVSEM, exit_signal=0, stack=0x7f0000003000, stack_size=0x7fff80}, 88) = 101 <0.000100>",
    );
    scenario.event(
        101,
        "execve(\"/usr/bin/true\", [\"true\"], 0x7ffc1f2a3b48 /* 27 vars */) = 0 <0.000300>",
    );
    let superseded = scenario.event(100, "+++ superseded by execve in pid 101 +++");
    scenario.protect(100, PAGE_A, RX);
    let report = scenario.report();

    assert_eq!(report["events"][superseded]["event"], "superseded");
    // Thread 100 now runs the new program: the page of the old one is
    // not known to it.
    assert!(alarms(&report).is_empty(), "{:#}", report["alarms"]);
}

/// 2,048 ranges in thread 100, `forks` forks whose children each go
/// over a page of the ranges they have (a fork shares the ranges of its
/// parent until one of them changes them, so a child that does not
/// holds none of its own), then one more mapping and two probes: in the last of the 2,048
/// ranges, and in the mapping made after the forks. The report, and the
/// indexes of the mapping and the probes.
fn ranges_after_forks(forks: u32) -> (Value, usize, usize, usize) {
    const RANGES: u64 = 2_048;
    let mut scenario = Scenario::new();
    for page in 0..RANGES {
        scenario.map(100, R, PAGE_A + page * 0x1000);
    }
    for child in 0..forks {
        scenario.event(100, &format!("fork() = {} <0.000100>", 1_000 + child));
        scenario.protect(1_000 + child, PAGE_A, R);
    }
    let later = PAGE_A + 0x1000_0000;
    let map = scenario.map(100, R, later);
    let last_kept = scenario.probe(100, PAGE_A + (RANGES - 1) * 0x1000 + 0x10);
    let past = scenario.probe(100, later + 0x10);
    (scenario.report(), map, last_kept, past)
}

#[test]
fn only_so_many_ranges_are_tracked_at_one_time_all_processes_together() {
    // The limit is 1,048,576 ranges: 512 address spaces of 2,048 ranges
    // fill it. The next mapping is counted and not tracked, though its
    // own `map` is still in the timeline.
    let (report, map, last_kept, past) = ranges_after_forks(511);
    assert_eq!(report["events"][map]["memory"]["operation"], "map");
    assert_eq!(frame_memory(&report, last_kept)["protection"], "r--");
    assert!(frame_memory(&report, past).is_null());
    let notes = report["notes"].to_string();
    assert!(
        notes.contains("1 memory changes were not tracked: more than 1048576 ranges"),
        "{notes}"
    );
    assert!(!notes.contains("no memory known"), "{notes}");
    assert_eq!(report["alarms_incomplete"], true);

    // One address space fewer, and there is room for it.
    let (report, _, _, past) = ranges_after_forks(510);
    assert_eq!(frame_memory(&report, past)["protection"], "r--");
    assert_eq!(report["alarms_incomplete"], false);
    assert!(
        !report["notes"].to_string().contains("not tracked"),
        "{}",
        report["notes"]
    );

    // One more, and the last fork gets no copy.
    let (report, _, _, _) = ranges_after_forks(512);
    let notes = report["notes"].to_string();
    assert!(
        notes.contains("1 forked processes start with no memory known"),
        "{notes}"
    );
    // What such a process does to memory it had from its parent raises
    // no alarm: the count of alarms says that it may not be whole.
    assert_eq!(report["alarms_incomplete"], true);
}

#[test]
fn a_page_that_was_never_writable_is_not_a_flip() {
    let mut scenario = Scenario::new();
    // A file mapped read only, then executable: what a loader does.
    scenario.map_file(100, R, "/usr/lib/libx.so", PAGE_A);
    scenario.protect(100, PAGE_A, RX);
    // Anonymous memory that was never writable: code with no file, but
    // not written first.
    scenario.map(100, R, PAGE_A + 0x1000);
    let anonymous = scenario.protect(100, PAGE_A + 0x1000, RX);
    let report = scenario.report();

    let found = alarms(&report);
    assert_eq!(
        found,
        [(anonymous, kinds(&["executable_without_file"]))],
        "{found:?}"
    );
}

#[test]
fn a_page_that_is_executable_already_is_not_flipped_again() {
    let mut scenario = Scenario::new();
    scenario.map(100, RW, PAGE_A);
    let first = scenario.protect(100, PAGE_A, RX);
    let second = scenario.protect(100, PAGE_A, RX);
    let report = scenario.report();

    assert_eq!(
        alarms(&report),
        [
            (
                first,
                kinds(&["writable_to_executable", "executable_without_file"])
            ),
            (second, kinds(&["executable_without_file"])),
        ]
    );
}

#[test]
fn a_page_made_writable_later_and_then_executable_is_a_flip() {
    let mut scenario = Scenario::new();
    scenario.map_file(100, R, "/usr/lib/libx.so", PAGE_A);
    scenario.protect(100, PAGE_A, RW);
    let probe = scenario.probe(100, PAGE_A + 0x10);
    let flip = scenario.protect(100, PAGE_A, RX);
    let report = scenario.report();

    assert_eq!(frame_memory(&report, probe)["were_writable"], true);
    assert_eq!(
        alarms(&report),
        [(flip, kinds(&["writable_to_executable"]))]
    );
}

#[test]
fn the_file_change_check_is_made_only_on_logs_with_dates() {
    // The file changed in 2030; the log is of 2026 or has no date.
    let changed_us = 1_900_000_000_000_000;
    let mut files = Files::default();
    files
        .images
        .insert("/opt/app".to_string(), (image(), Some(changed_us)));

    let mut dated = Scenario::new();
    dated.event(100, "getpid() = 1 <0.000001>");
    dated.frame_in_file(100, "/opt/app", 0x1010);
    let report = dated.report_with(&mut files);
    let frame = &report["events"][0]["frames"][0];
    assert!(frame["static_address"].is_null(), "{frame:#}");
    assert_eq!(frame["unresolved"]["reason"], "file_changed");

    let mut undated = Scenario::undated();
    undated.event(100, "getpid() = 1 <0.000001>");
    undated.frame_in_file(100, "/opt/app", 0x1010);
    let report = undated.report_with(&mut files);
    let frame = &report["events"][0]["frames"][0];
    assert_eq!(frame["static_address"], "0x1010", "{frame:#}");
    assert!(frame["unresolved"].is_null());
}

fn memfd_and_deleted_frames() -> Value {
    let mut files = Files::default();
    files
        .images
        .insert("/memfd:stage2".to_string(), (image(), None));
    files
        .images
        .insert("/opt/gone".to_string(), (image(), None));
    let mut scenario = Scenario::new();
    scenario.event(100, "getpid() = 1 <0.000001>");
    let log = scenario.logs.entry(100).or_default();
    // As strace prints them: a memfd is a deleted file; and a file
    // without the mark, which a real directory named `/memfd:...` has.
    log.push_str(" > /memfd:stage2 (deleted)() [0x1010]\n");
    log.push_str(" > /memfd:stage2() [0x1010]\n");
    log.push_str(" > /opt/gone (deleted)() [0x1010]\n");
    scenario.report_with(&mut files)
}

#[test]
fn frames_in_a_memfd_have_no_file_to_be_placed_in() {
    let report = memfd_and_deleted_frames();
    let frames = &report["events"][0]["frames"];
    let frame = &frames[0];
    assert!(frame["static_address"].is_null(), "{frame:#}");
    assert_eq!(frame["unresolved"]["reason"], "no_file", "{frame:#}");
    // The same name without the mark of a deleted file is a file at that
    // path (a real directory can be named `/memfd:...`), and is placed.
    let frame = &frames[1];
    assert!(!frame["static_address"].is_null(), "{frame:#}");
    assert!(frame["unresolved"].is_null(), "{frame:#}");
}

#[test]
fn frames_in_a_deleted_file_are_not_placed_in_a_file_found_at_its_path() {
    let report = memfd_and_deleted_frames();
    let frame = &report["events"][0]["frames"][2];
    assert!(frame["static_address"].is_null(), "{frame:#}");
    assert_eq!(frame["unresolved"]["reason"], "file_deleted", "{frame:#}");
    for module in report["modules"].as_array().expect("modules") {
        assert_ne!(module["path"], "/opt/gone", "{module:#}");
    }
}

#[test]
fn a_resumed_call_is_joined_only_with_the_call_of_its_name() {
    let mut scenario = Scenario::new();
    scenario.event(100, "read(0,  <unfinished ...>");
    scenario.event(100, "<... write resumed>) = 1 <0.000009>");
    let report = scenario.report();

    assert_eq!(report["unknown_lines"], 1, "{report:#}");
    for event in report["events"].as_array().expect("events") {
        assert_ne!(event["name"], "write", "{event:#}");
    }
}

#[test]
fn escapes_in_a_path_are_undone() {
    let mut scenario = Scenario::new();
    scenario.event(
        100,
        "openat(AT_FDCWD, \"/tmp/a\\tb\", O_RDONLY) = 3</tmp/a\\tb> <0.000010>",
    );
    scenario.event(
        100,
        "openat(AT_FDCWD, \"/tmp/caf\\303\\251\", O_RDONLY) = 4</tmp/caf\\303\\251> <0.000010>",
    );
    let report = scenario.report();

    let paths: Vec<&str> = report["files"]
        .as_array()
        .expect("files")
        .iter()
        .map(|file| text(&file["path"]))
        .collect();
    assert_eq!(paths, ["/tmp/a\tb", "/tmp/caf\u{e9}"]);
}

#[test]
fn a_descriptor_decoration_ends_at_a_closing_bracket_not_at_an_arrow() {
    // The `>` of `->` is part of the decoration; so is what follows it
    // up to the `>` that closes it, a `)` too.
    let mut scenario = Scenario::new();
    scenario.event(
        100,
        "connect(3<TCP:[1.1.1.1:1->2.2.2.2:2)]>, {sa_family=AF_INET}, 16) = 0 <0.000010>",
    );
    let report = scenario.report();

    assert_eq!(report["unknown_lines"], 0, "{report:#}");
    let event = &report["events"][0];
    assert_eq!(event["name"], "connect");
    assert_eq!(
        event["arguments"],
        "3<TCP:[1.1.1.1:1->2.2.2.2:2)]>, {sa_family=AF_INET}, 16"
    );
}

#[test]
fn the_command_line_asks_the_kernel_to_stop_only_the_traced_calls() {
    let program: Vec<OsString> = vec!["/bin/true".into(), "-v".into()];
    let arguments: Vec<String> = strace_arguments(
        Path::new("/x/trace"),
        Some("%memory,getpid"),
        true,
        &program,
    )
    .iter()
    .map(|argument| argument.to_string_lossy().into_owned())
    .collect();

    let seccomp = arguments
        .iter()
        .position(|argument| argument == "--seccomp-bpf")
        .expect("--seccomp-bpf");
    assert_eq!(arguments[seccomp + 1], "-e");
    assert_eq!(arguments[seccomp + 2], "trace=%memory,getpid");
    assert!(arguments.contains(&"-k".to_string()));

    // The program comes after `--`, with its own arguments, so that a
    // name that starts with `-` is not an option of strace.
    let tail = &arguments[arguments.len() - 5..];
    assert_eq!(tail, ["-o", "/x/trace", "--", "/bin/true", "-v"]);

    // Every call traced: no filter, and nothing for the kernel.
    let all: Vec<String> = strace_arguments(Path::new("/x/trace"), None, false, &program)
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    assert!(!all.contains(&"--seccomp-bpf".to_string()));
    assert!(!all.contains(&"-e".to_string()));
    assert!(!all.contains(&"-k".to_string()));
}
