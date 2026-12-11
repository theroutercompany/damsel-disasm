//! What a trace costs and what it may claim, on logs written to be
//! hostile: the work and the memory of the replay stay bounded and the
//! report says when a bound was met; a call that changes memory is not
//! dropped in silence; a frame is not placed in a file on weak grounds.
//!
//! The report is read as the JSON a user gets.

use damsel_observe::strace::{ParseLimits, StraceLog, StraceReader};
use damsel_observe::strace_run::read_logs;
use damsel_observe::{
    LoadSegment, ModuleImage, ModuleLayout, SymbolIndex, TraceFile, TraceFileLoader,
    build_trace_report,
};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn fixture(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/strace-6.8")
        .join(path)
}

/// Module files handed out by path; any other path is not there.
#[derive(Default)]
struct Files {
    images: HashMap<String, (ModuleImage, Option<u64>)>,
    /// How many times a file was asked for.
    asked: usize,
}

impl TraceFileLoader for Files {
    fn load(&mut self, path: &str) -> TraceFile {
        self.asked += 1;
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

const BASE: u64 = 0x7f00_0000_0000;

/// `count` calls of `mmap`, one page each, side by side from `BASE`,
/// readable and writable, at times `1.000000` and on.
fn pages_side_by_side(count: u64) -> String {
    let mut text = String::new();
    for index in 0..count {
        text.push_str(&format!(
            "1.{index:06} mmap({:#x}, 4096, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_FIXED|MAP_ANONYMOUS, -1, 0) = {:#x}\n",
            BASE + index * 0x1000,
            BASE + index * 0x1000
        ));
    }
    text
}

#[test]
fn a_trace_that_goes_over_its_ranges_again_and_again_is_followed_up_to_a_point_and_says_so() {
    // 3,000 one-page mappings side by side, by turns read-write and
    // read-only: a page that was writable and one that never was are
    // not one range, whatever is done to both. One call makes them
    // executable (an alarm), and 3,000 calls change all of them back
    // and forth: nine million ranges to go over for a log of half a
    // megabyte.
    const PAGES: u64 = 3_000;
    let mut text = String::new();
    for index in 0..PAGES {
        let protection = if index % 2 == 0 {
            "PROT_READ|PROT_WRITE"
        } else {
            "PROT_READ"
        };
        text.push_str(&format!(
            "1.{index:06} mmap({:#x}, 4096, {protection}, MAP_PRIVATE|MAP_FIXED|MAP_ANONYMOUS, -1, 0) = {:#x}\n",
            BASE + index * 0x1000,
            BASE + index * 0x1000
        ));
    }
    let all = PAGES * 0x1000;
    text.push_str(&format!(
        "2.000000 mprotect({BASE:#x}, {all}, PROT_READ|PROT_EXEC) = 0\n"
    ));
    for index in 0..PAGES {
        let protection = if index % 2 == 0 {
            "PROT_READ"
        } else {
            "PROT_NONE"
        };
        text.push_str(&format!(
            "3.{index:06} mprotect({BASE:#x}, {all}, {protection}) = 0\n"
        ));
    }
    // Past the point where the replay stops: a call that makes written
    // pages executable, and one that says by itself what it does.
    text.push_str(&format!(
        "4.000000 mprotect({BASE:#x}, {all}, PROT_READ|PROT_EXEC) = 0\n"
    ));
    text.push_str(&format!(
        "4.000001 mprotect({BASE:#x}, {all}, PROT_READ|PROT_WRITE|PROT_EXEC) = 0\n"
    ));
    let report = report(read(&[(100, &text)]), &mut Files::default());
    assert_eq!(report["events"].as_array().map(Vec::len), Some(6_003));
    let notes = notes(&report);
    assert!(
        notes
            .iter()
            .any(|note| note.contains("the memory changes are followed up to event")),
        "{notes:?}"
    );
    let stopped = report["replay_stopped_at"].as_u64().expect("stopped");
    assert!((3_001..6_001).contains(&stopped), "{stopped}");
    // The alarm from before the stop stands. After it the first call
    // raises none (the note says so), and the second raises the one
    // that needs no history.
    assert_eq!(
        kinds(&report),
        [
            vec!["writable_to_executable", "executable_without_file"],
            vec!["writable_and_executable"]
        ]
    );
    assert_eq!(report["alarms"][1]["event"], 6_002);
}

#[test]
fn processes_forked_past_the_ranges_held_start_with_no_memory_and_the_report_says_so() {
    // 2,000 mappings, then 1,000 forks whose children never end and
    // each go over one page of what they have (a child that does not
    // shares the ranges of its parent, and holds none of its own): two
    // million ranges if every child kept a copy.
    let mut text = pages_side_by_side(2_000);
    for index in 0..1_000u32 {
        text.push_str(&format!("2.{index:06} fork() = {}\n", 1_000 + index));
    }
    let child = format!("3.000000 mprotect({BASE:#x}, 4096, PROT_READ|PROT_WRITE) = 0\n");
    let mut threads: Vec<(u32, &str)> = vec![(100, text.as_str())];
    threads.extend((0..1_000u32).map(|index| (1_000 + index, child.as_str())));
    let report = report(read(&threads), &mut Files::default());
    let notes = notes(&report);
    assert!(
        notes
            .iter()
            .any(|note| note.contains("forked processes start with no memory known")),
        "{notes:?}"
    );
    assert!(
        !notes
            .iter()
            .any(|note| note.contains("followed up to event")),
        "{notes:?}"
    );
    // Every mapping was tracked, and still the alarms may not be all:
    // what those processes do to the memory they started with is not
    // seen.
    assert!(
        !notes.iter().any(|note| note.contains("not tracked")),
        "{notes:?}"
    );
    assert_eq!(report["alarms_incomplete"], true);
}

#[test]
fn the_ranges_of_a_process_that_ended_are_held_no_longer() {
    // The same forks, but every child ends before the next begins:
    // nothing is left out.
    let parent = {
        let mut text = pages_side_by_side(2_000);
        for index in 0..1_000u32 {
            text.push_str(&format!(
                "{}.000000 fork() = {}\n",
                2 + 2 * index,
                1_000 + index
            ));
        }
        text
    };
    let children: Vec<(u32, String)> = (0..1_000u32)
        .map(|index| {
            (
                1_000 + index,
                format!("{}.000000 +++ exited with 0 +++\n", 3 + 2 * index),
            )
        })
        .collect();
    let mut threads: Vec<(u32, &str)> = vec![(100, parent.as_str())];
    threads.extend(children.iter().map(|(tid, text)| (*tid, text.as_str())));
    let report = report(read(&threads), &mut Files::default());
    let notes = notes(&report);
    assert!(
        !notes
            .iter()
            .any(|note| note.contains("no memory known") || note.contains("followed up to")),
        "{notes:?}"
    );
}

#[test]
fn the_path_behind_memory_is_held_once_however_many_alarms_name_it() {
    let path = format!("/{}", "p".repeat(20_000));
    let mut text = format!(
        "1.000000 mmap(NULL, 4096, PROT_READ|PROT_WRITE, MAP_SHARED, 3<{path}>, 0) = {BASE:#x}\n"
    );
    for index in 0..50 {
        text.push_str(&format!(
            "2.{:06} mprotect({BASE:#x}, 4096, PROT_READ|PROT_WRITE|PROT_EXEC) = 0\n",
            2 * index
        ));
        text.push_str(&format!(
            "2.{:06} mprotect({BASE:#x}, 4096, PROT_READ|PROT_WRITE) = 0\n",
            2 * index + 1
        ));
    }
    let report = report(read(&[(100, &text)]), &mut Files::default());
    assert_eq!(report["alarms"].as_array().map(Vec::len), Some(50));
    let json = serde_json::to_string(&report).expect("json");
    // Once in the arguments of the call that mapped it, once as what
    // stands behind the memory.
    assert_eq!(json.matches(&path).count(), 2, "{} bytes", json.len());
}

#[test]
fn protection_bits_given_as_numbers_raise_the_same_alarms() {
    let text = format!(
        "1.000000 mmap(NULL, 4096, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = {a:#x}\n\
         1.000001 mprotect({a:#x}, 4096, PROT_READ|PROT_EXEC|0x100) = 0\n\
         1.000002 mmap(NULL, 4096, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = {b:#x}\n\
         1.000003 mprotect({b:#x}, 4096, 0x5) = 0\n\
         1.000004 mmap(NULL, 4096, 0x7, 0x22, -1, 0) = {c:#x}\n",
        a = BASE,
        b = BASE + 0x10000,
        c = BASE + 0x20000,
    );
    let report = report(read(&[(100, &text)]), &mut Files::default());
    assert_eq!(
        kinds(&report),
        [
            vec!["writable_to_executable", "executable_without_file"],
            vec!["writable_to_executable", "executable_without_file"],
            vec!["writable_and_executable", "executable_without_file"],
        ]
    );
    assert!(
        !notes(&report)
            .iter()
            .any(|note| note.contains("not followed")),
        "{:?}",
        notes(&report)
    );
}

#[test]
fn the_three_writable_and_executable_mappings_of_a_real_run_are_all_reported() {
    // A huge page size as a shift, a protection bit strace has no name
    // for, and a file whose name ends in `-` (fixtures/strace-6.8).
    let log = read_logs(&fixture("mmap-variants/t"), ParseLimits::default()).expect("logs");
    let report = report(log, &mut Files::default());
    assert_eq!(
        kinds(&report),
        [
            vec!["writable_and_executable", "executable_without_file"],
            vec!["writable_and_executable", "executable_without_file"],
            vec!["writable_and_executable"],
        ]
    );
}

#[test]
fn a_call_that_changes_memory_and_is_not_followed_is_counted_in_a_note() {
    let text = format!(
        "1.000000 shmat(3, NULL, SHM_EXEC) = {BASE:#x}\n\
         1.000001 mprotect({BASE:#x}, 4096, SOMETHING_NEW) = 0\n\
         1.000002 getpid() = 100\n"
    );
    let report = report(read(&[(100, &text)]), &mut Files::default());
    let notes = notes(&report);
    assert!(
        notes.iter().any(|note| note
            .starts_with("2 calls that change memory were not followed (the first is event 0)")),
        "{notes:?}"
    );
}

#[test]
fn the_program_after_an_execve_of_another_thread_does_not_inherit_the_memory_before_it() {
    // The line that says a thread took over is enough: the second half
    // of the `execve` may be cut off or not understood.
    let text = format!(
        "1.000000 mmap(NULL, 4096, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = {BASE:#x}\n\
         2.000000 +++ superseded by execve in pid 101 +++\n\
         3.000000 mprotect({BASE:#x}, 4096, PROT_READ|PROT_EXEC) = 0\n"
    );
    let report = report(read(&[(100, &text)]), &mut Files::default());
    // The new program's memory at that address was not seen mapped: it
    // is not the writable memory of the program before.
    assert_eq!(kinds(&report), Vec::<Vec<&str>>::new());
}

fn frames_of(report: &Value, event: usize) -> &Vec<Value> {
    report["events"][event]["frames"]
        .as_array()
        .expect("frames")
}

#[test]
fn a_name_strace_printed_that_the_file_does_not_have_is_shown_and_counted() {
    let mut files = Files::default();
    files.images.insert(
        "/opt/app".to_string(),
        (image(&[(0x1000, 0x100, "main")]), None),
    );
    // strace says `helper+0x5` where this file has `main+0x5`: no
    // `helper` is in the file at all.
    let text = "1700000000.000000 getpid() = 100\n > /opt/app(helper+0x5) [0x1005]\n";
    let report = report(read(&[(100, text)]), &mut files);
    let frame = &frames_of(&report, 0)[0];
    assert_eq!(frame["static_address"], "0x1005");
    assert_eq!(frame["tool_symbol"], "helper+0x5");
    assert_eq!(frame["tool_symbol_absent"], true);
    assert_eq!(report["modules"][0]["tool_symbols_absent"], 1);
    let notes = notes(&report);
    assert!(
        notes
            .iter()
            .any(|note| note.contains("strace named 1 frames with symbols their files do not have")),
        "{notes:?}"
    );
}

#[test]
fn a_file_that_was_read_is_not_claimed_to_be_the_file_that_ran() {
    let mut files = Files::default();
    files.images.insert(
        "/opt/app".to_string(),
        (image(&[(0x1000, 0x100, "main")]), None),
    );
    let text = "1700000000.000000 getpid() = 100\n > /opt/app(main+0x5) [0x1005]\n";
    let report = report(read(&[(100, text)]), &mut files);
    assert_eq!(report["modules"][0]["state"], "read");
    assert_eq!(report["modules"][0]["identity"], "unverified");
    assert_eq!(frames_of(&report, 0)[0]["tool_symbol_absent"], Value::Null);
}

#[test]
fn a_path_that_may_hold_a_newline_is_not_placed_in_a_file() {
    // `\012` in a path printed from a memory map is a newline, or those
    // four characters: two different files.
    let mut files = Files::default();
    files.images.insert(
        "/opt/a\\012b".to_string(),
        (image(&[(0x1000, 0x100, "main")]), None),
    );
    let text = "1700000000.000000 getpid() = 100\n > /opt/a\\012b(main+0x5) [0x1005]\n";
    let report = report(read(&[(100, text)]), &mut files);
    let frame = &frames_of(&report, 0)[0];
    assert_eq!(frame["static_address"], Value::Null);
    assert_eq!(frame["unresolved"]["reason"], "path_ambiguous");
    assert_eq!(report["modules"][0]["state"], "path_ambiguous");
}

#[test]
fn a_file_changed_less_than_a_tick_of_the_clock_before_a_call_does_not_place_it() {
    // The time of a change is taken from a clock that moves once a
    // tick (up to 10 ms), so it can be that much before the change.
    let text = "1700000000.000000 getpid() = 100\n > /opt/app(main+0x5) [0x1005]\n\
                1700000000.020000 getpid() = 100\n > /opt/app(main+0x5) [0x1005]\n";
    let mut files = Files::default();
    files.images.insert(
        "/opt/app".to_string(),
        (
            image(&[(0x1000, 0x100, "main")]),
            Some(1_700_000_000_000_000 - 5_000),
        ),
    );
    let report = report(read(&[(100, text)]), &mut files);
    let first = &frames_of(&report, 0)[0];
    assert_eq!(first["static_address"], Value::Null);
    assert_eq!(first["unresolved"]["reason"], "file_changed");
    // 25 ms after the change: placed.
    assert_eq!(frames_of(&report, 1)[0]["static_address"], "0x1005");
}

#[test]
fn an_offset_from_a_symbol_as_large_as_a_number_can_be_is_a_mismatch_and_no_more() {
    let mut files = Files::default();
    files.images.insert(
        "/opt/app".to_string(),
        (image(&[(0x1000, 0x100, "main")]), None),
    );
    let text = "1700000000.000000 getpid() = 100\n > /opt/app(main+0xffffffffffffffff) [0x1005]\n";
    let report = report(read(&[(100, text)]), &mut files);
    let frame = &frames_of(&report, 0)[0];
    assert_eq!(frame["static_address"], Value::Null);
    assert_eq!(frame["unresolved"]["reason"], "file_mismatch");
}

#[test]
fn the_name_of_a_function_is_held_once_however_many_frames_are_in_it() {
    // A file can give a function a name far longer than the line of a
    // frame in the log.
    let name = "n".repeat(5_000);
    let mut files = Files::default();
    files.images.insert(
        "/opt/app".to_string(),
        (image(&[(0x1000, 0x100, &name)]), None),
    );
    let mut text = String::new();
    for index in 0..50 {
        text.push_str(&format!(
            "1700000000.{index:06} getpid() = 100\n > /opt/app() [{:#x}]\n",
            0x1000 + index
        ));
    }
    let report = report(read(&[(100, &text)]), &mut files);
    for event in 0..50 {
        assert_eq!(
            frames_of(&report, event)[0]["static_address"],
            format!("{:#x}", 0x1000 + event)
        );
    }
    let json = serde_json::to_string(&report).expect("json");
    assert_eq!(json.matches(&name).count(), 1, "{} bytes", json.len());
}

#[test]
fn only_so_many_files_are_looked_at_for_one_trace() {
    // 65,600 frames, each in a file of its own: a log chooses how many
    // files a trace names, and each one costs an open and an entry in
    // the report.
    const LIMIT: usize = 65_536;
    let mut text = String::new();
    for call in 0..1_025 {
        text.push_str(&format!("1700000000.{call:06} getpid() = 100\n"));
        for frame in 0..64 {
            text.push_str(&format!(" > /z{}() [0x10]\n", call * 64 + frame));
        }
    }
    let mut files = Files::default();
    let report = report(read(&[(100, &text)]), &mut files);
    assert_eq!(files.asked, LIMIT);
    assert_eq!(report["modules"].as_array().map(Vec::len), Some(LIMIT));
    // The last call's frames are all past the limit.
    let last = frames_of(&report, 1_024);
    assert_eq!(last.len(), 64);
    for frame in last {
        assert_eq!(frame["unresolved"]["reason"], "module_over_limit");
        assert_eq!(frame["static_address"], Value::Null);
    }
    // The first call's frames were looked up (the files are not there).
    assert_eq!(
        frames_of(&report, 0)[0]["unresolved"]["reason"],
        "file_deleted"
    );
    let notes = notes(&report);
    assert!(
        notes.iter().any(|note| note.starts_with(
            "64 stack frames are in files past the limit of 65536 files for one trace"
        )),
        "{notes:?}"
    );
}

#[test]
fn only_so_many_functions_are_held_for_one_trace() {
    // A file with a symbol for every frame of the log: 1,048,640 frames,
    // each in a function of its own. A function costs an entry, and a
    // file chooses how many it has.
    const LIMIT: u64 = 1 << 20;
    const CALLS: u64 = LIMIT / 64 + 1;
    const BASE: u64 = 0x10_0000;
    let mut files = Files::default();
    files.images.insert(
        "/opt/app".to_string(),
        (
            ModuleImage {
                layout: ModuleLayout {
                    segments: vec![LoadSegment {
                        address: BASE,
                        file_offset: BASE,
                        file_size: 0x20_0000,
                        executable: true,
                    }],
                },
                symbols: SymbolIndex::from_entries(
                    (0..CALLS * 64).map(|index| (BASE + index, 1, "f".to_string())),
                    [(BASE, BASE + 0x20_0000)],
                ),
                build_id: None,
            },
            None,
        ),
    );
    let mut text = String::new();
    for call in 0..CALLS {
        text.push_str(&format!("1700000000.{call:06} getpid() = 100\n"));
        for frame in 0..64 {
            text.push_str(&format!(
                " > /opt/app() [{:#x}]\n",
                BASE + call * 64 + frame
            ));
        }
    }
    // Read as the report itself: a million frames as JSON values would
    // be the larger part of this test.
    let report = build_trace_report(read(&[(100, &text)]), &mut files);
    assert_eq!(report.functions.len() as u64, LIMIT);
    let frames: Vec<_> = report
        .events
        .iter()
        .flat_map(|event| event.frames.iter())
        .collect();
    assert_eq!(frames.len() as u64, CALLS * 64);
    // Every frame is placed; the last 64 are in no function.
    assert!(frames.iter().all(|frame| frame.static_address.is_some()));
    assert_eq!(
        frames
            .iter()
            .filter(|frame| frame.function.is_none())
            .count(),
        64
    );
    assert!(
        frames[LIMIT as usize..]
            .iter()
            .all(|frame| frame.function.is_none())
    );
    assert!(
        report.notes.iter().any(|note| note.starts_with(
            "64 stack frames are in functions past the limit of 1048576 functions for one trace"
        )),
        "{:?}",
        report.notes
    );
}

#[test]
fn an_offset_in_a_file_that_a_mremap_would_carry_past_the_end_of_a_number_does_not_overflow() {
    // Written: the offset is the sixth argument of `mmap`, as the log
    // has it. A shared mapping at the last page a 64-bit offset can
    // name, and a `mremap` with an old size of 0 that reaches the page
    // after the first one.
    let text = "1.000000 mmap(NULL, 8192, PROT_READ, MAP_SHARED, 3</tmp/f>, 0xfffffffffffff000) = 0x7f0000000000\n\
                1.000001 mremap(0x7f0000001000, 0, 4096, MREMAP_MAYMOVE) = 0x7f0000010000\n\
                1.000002 exit_group(0) = ?\n";
    let report = report(read(&[(100, text)]), &mut Files::default());
    assert_eq!(report["events"].as_array().map(Vec::len), Some(3));
    assert!(report["alarms"].as_array().unwrap().is_empty());
}
