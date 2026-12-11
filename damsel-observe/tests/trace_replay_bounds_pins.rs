//! The rules that bound the replay of memory calls and keep its books:
//! which thread an `execve` ends, what a fork costs, and which ranges
//! the kernel holds as one. Each is read in the report a user gets.

use damsel_observe::strace::{ParseLimits, StraceLog, StraceReader};
use damsel_observe::{TraceFile, TraceFileLoader, build_trace_report};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// No module file is there to be read.
#[derive(Default)]
struct Files;

impl TraceFileLoader for Files {
    fn load(&mut self, path: &str) -> TraceFile {
        TraceFile {
            state: "deleted",
            detail: Some(format!("{path} is not there any more")),
            image: None,
            changed_us: None,
        }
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

fn report(log: StraceLog) -> Value {
    serde_json::to_value(build_trace_report(log, &mut Files)).expect("json")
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

/// What the first frame of event `index` stands in.
fn frame_memory(report: &Value, index: usize) -> &Value {
    &report["events"][index]["frames"][0]["memory"]
}

const RW: &str = "PROT_READ|PROT_WRITE";
const RX: &str = "PROT_READ|PROT_EXEC";
const A: u64 = 0x7f00_0000_0000;

/// Written logs of several threads, one call to a line, on one clock
/// that rises with every call.
struct Threads {
    logs: BTreeMap<u32, String>,
    events: usize,
}

impl Threads {
    fn new() -> Self {
        Self {
            logs: BTreeMap::new(),
            events: 0,
        }
    }

    /// The index of the event in the report.
    fn call(&mut self, tid: u32, call: &str) -> usize {
        let tick = self.events as u64;
        let log = self.logs.entry(tid).or_default();
        writeln!(
            log,
            "{}.{:06} {call}",
            1_796_134_000 + tick / 1_000_000,
            tick % 1_000_000
        )
        .expect("write to a string");
        self.events += 1;
        self.events - 1
    }

    fn map(&mut self, tid: u32, pages: u64, protection: &str, address: u64) -> usize {
        self.call(
            tid,
            &format!(
                "mmap(NULL, {}, {protection}, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = {address:#x}",
                pages * 4096
            ),
        )
    }

    fn protect(&mut self, tid: u32, address: u64, length: u64, protection: &str) -> usize {
        self.call(
            tid,
            &format!("mprotect({address:#x}, {length}, {protection}) = 0"),
        )
    }

    /// A call whose first frame is code at `address` that strace could
    /// not tie to a file.
    fn probe(&mut self, tid: u32, address: u64) -> usize {
        let index = self.call(tid, "getpid() = 1");
        let log = self.logs.entry(tid).or_default();
        writeln!(log, " > unexpected_backtracing_error [{address:#x}]").expect("write to a string");
        index
    }

    fn report(&self) -> Value {
        let threads: Vec<(u32, &str)> = self
            .logs
            .iter()
            .map(|(tid, text)| (*tid, text.as_str()))
            .collect();
        report(read(&threads))
    }
}

#[test]
fn the_thread_that_ran_execve_is_gone_and_its_id_does_not_keep_the_old_memory() {
    // Thread 101 shares the memory of 100, runs `execve` and takes the
    // id 100; the line that says so, and the half of the call that its
    // log ends in, are all the log holds of it (the lines under the id
    // 101 stand for a later thread that got the id again; the half is
    // written last here, so that it is not an event among them). The id
    // 101 is gone with the old program: a call under it is not in the
    // memory that was written before.
    let mut threads = Threads::new();
    threads.map(100, 1, RW, A);
    threads.call(
        100,
        "clone3({flags=CLONE_VM|CLONE_FS|CLONE_FILES|CLONE_SIGHAND|CLONE_THREAD|CLONE_SYSVSEM, exit_signal=0, stack=0x7f0000003000, stack_size=0x7fff80}, 88) = 101",
    );
    threads.call(100, "+++ superseded by execve in pid 101 +++");
    let probe = threads.probe(101, A + 0x10);
    threads.protect(101, A, 4096, RX);
    threads.call(
        101,
        "execve(\"./next\", [\"./next\"], 0x7ffd0 /* 1 var */ <pid changed to 100 ...>",
    );
    let report = threads.report();
    assert_eq!(kinds(&report), Vec::<Vec<&str>>::new());
    assert!(frame_memory(&report, probe).is_null());
}

const BASE: u64 = 0x7f10_0000_0000;

#[test]
fn a_child_that_changes_its_ranges_is_charged_for_every_range_it_copies() {
    // 3,000 mappings and 4,000 forks of the process that holds them,
    // whose children each go over a page of them: a child holds the
    // ranges of its parent until then, and copies them when it does,
    // twelve million units of work for a log of about half a
    // megabyte, which allows less than ten million. A copy that cost
    // one unit whatever it copies would never stop the replay.
    const RANGES: u64 = 3_000;
    const FORKS: u32 = 4_000;
    let mut text = String::new();
    for index in 0..RANGES {
        writeln!(
            text,
            "1.{index:06} mmap({:#x}, 4096, {RW}, MAP_PRIVATE|MAP_FIXED|MAP_ANONYMOUS, -1, 0) = {:#x}",
            BASE + index * 0x1000,
            BASE + index * 0x1000
        )
        .expect("write to a string");
    }
    for index in 0..FORKS {
        writeln!(text, "2.{index:06} fork() = {}", 1_000 + index).expect("write to a string");
    }
    let children: Vec<(u32, String)> = (0..FORKS)
        .map(|index| {
            (
                1_000 + index,
                format!("2.{index:06} mprotect({BASE:#x}, 4096, {RW}) = 0\n"),
            )
        })
        .collect();
    let mut threads: Vec<(u32, &str)> = vec![(100, text.as_str())];
    threads.extend(children.iter().map(|(tid, text)| (*tid, text.as_str())));
    let report = report(read(&threads));
    let stopped = report["replay_stopped_at"].as_u64().expect("stopped");
    // The forks and the calls of the children alternate from event
    // 3,000 on.
    let first_fork = RANGES;
    assert!(
        (first_fork..first_fork + 2 * u64::from(FORKS)).contains(&stopped),
        "{stopped}"
    );
    // Ten million units at 3,001 a copy: not past the 3,500th.
    assert!(stopped < first_fork + 2 * 3_500, "{stopped}");
    assert!(
        notes(&report)
            .iter()
            .any(|note| note.contains("the memory changes are followed up to event")),
        "{:?}",
        notes(&report)
    );
}

#[test]
fn pages_mapped_by_different_calls_become_one_range_when_one_mprotect_covers_both() {
    // Two neighbours of one protection, mapped by two calls: they stay
    // apart (each says which call mapped it) until one `mprotect` goes
    // over both and sets the same protection.
    let mut threads = Threads::new();
    threads.map(100, 1, RW, A);
    threads.map(100, 1, RW, A + 0x1000);
    let before = threads.probe(100, A + 0x1010);
    threads.protect(100, A, 8192, "PROT_READ");
    let after = threads.probe(100, A + 0x1010);
    let report = threads.report();
    assert_eq!(
        frame_memory(&report, before)["start"],
        format!("{:#x}", A + 0x1000)
    );
    let memory = frame_memory(&report, after);
    assert_eq!(memory["start"], format!("{A:#x}"), "{memory:#}");
    assert_eq!(memory["protection"], "r--");
    assert!(memory["mapped_by"].is_null(), "{memory:#}");
}

#[test]
fn a_heap_that_grows_in_two_steps_is_one_range() {
    // `brk` maps what the heap grew by with the call that first grew
    // it, so the new pages are of one kind with the old ones and join
    // them.
    const HEAP: u64 = 0x5555_0000;
    let mut threads = Threads::new();
    threads.call(100, &format!("brk(NULL) = {HEAP:#x}"));
    threads.call(
        100,
        &format!("brk({:#x}) = {:#x}", HEAP + 0x1000, HEAP + 0x1000),
    );
    threads.call(
        100,
        &format!("brk({:#x}) = {:#x}", HEAP + 0x2000, HEAP + 0x2000),
    );
    let second_page = threads.probe(100, HEAP + 0x1010);
    let report = threads.report();
    let memory = frame_memory(&report, second_page);
    assert_eq!(memory["start"], format!("{HEAP:#x}"), "{memory:#}");
    assert_eq!(memory["mapped_by"], 1);
}
