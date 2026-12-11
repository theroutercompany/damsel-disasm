//! Follow-ups of the review of `damsel observe trace` (issue 386): what
//! a `fork` costs, how the end of a thread that an `execve` took over
//! is told, and logs with times of day that run past midnight.
//!
//! The report is read as the JSON a user gets. Logs under
//! `tests/fixtures/strace-6.8` are recorded (see its README); the
//! others are written here, and each says why a recording cannot give
//! its shape.

use damsel_observe::strace::{ParseLimits, StraceLog, StraceReader};
use damsel_observe::strace_run::read_logs;
use damsel_observe::{TraceFile, TraceFileLoader, build_trace_report};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn fixture(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/strace-6.8")
        .join(path)
}

struct NoFiles;

impl TraceFileLoader for NoFiles {
    fn load(&mut self, path: &str) -> TraceFile {
        TraceFile {
            state: "deleted",
            detail: Some(format!("{path} is not there any more")),
            image: None,
            changed_us: None,
        }
    }
}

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
    serde_json::to_value(build_trace_report(log, &mut NoFiles)).expect("json")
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

// Point 1: a fork costs nothing until one side changes.

#[test]
fn five_thousand_forks_of_two_thousand_mappings_whose_children_run_execve_at_once_use_no_budget() {
    // Written, not recorded: a recording of 5,000 children of a program
    // with 2,000 mappings is a log of many megabytes.
    let parent = {
        let mut text = pages_side_by_side(2_000);
        for index in 0..5_000u32 {
            text.push_str(&format!("2.{index:06} fork() = {}\n", 1_000 + index));
        }
        text
    };
    let child = "3.000000 execve(\"/bin/true\", [\"true\"], 0x7ffd0 /* 1 var */) = 0\n";
    let mut threads: Vec<(u32, &str)> = vec![(100, parent.as_str())];
    threads.extend((0..5_000u32).map(|index| (1_000 + index, child)));
    let started = Instant::now();
    let report = report(read(&threads));
    let took = started.elapsed();
    let notes = notes(&report);
    assert!(
        !notes.iter().any(|note| note.contains("followed up to")
            || note.contains("no memory known")
            || note.contains("not tracked")),
        "{notes:?}"
    );
    assert_eq!(report["alarms_incomplete"], false, "{notes:?}");
    assert!(report["replay_stopped_at"].is_null());
    assert!(took.as_secs() < 30, "{took:?}");
}

#[test]
fn a_child_that_changes_its_memory_leaves_the_memory_of_its_parent_as_it_was() {
    // The parent maps a page writable. The child unmaps it and maps
    // another one; the parent then makes its page executable: the page
    // is still there, and it was writable.
    let parent = format!(
        "1.000000 mmap({BASE:#x}, 4096, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_FIXED|MAP_ANONYMOUS, -1, 0) = {BASE:#x}\n\
         1.000001 fork() = 200\n\
         3.000000 mprotect({BASE:#x}, 4096, PROT_READ|PROT_EXEC) = 0\n"
    );
    let child = format!(
        "2.000000 munmap({BASE:#x}, 4096) = 0\n\
         2.000001 mmap({BASE:#x}, 4096, PROT_READ, MAP_PRIVATE|MAP_FIXED|MAP_ANONYMOUS, -1, 0) = {BASE:#x}\n\
         2.500000 mprotect({BASE:#x}, 4096, PROT_READ|PROT_EXEC) = 0\n"
    );
    let report = report(read(&[(100, &parent), (200, &child)]));
    // Only the parent's page was ever writable: the child's new page
    // made executable raises no alarm for being written, the parent's
    // does.
    let alarms = report["alarms"].as_array().expect("alarms");
    let of_parent: Vec<_> = alarms.iter().filter(|alarm| alarm["tid"] == 100).collect();
    let of_child: Vec<_> = alarms.iter().filter(|alarm| alarm["tid"] == 200).collect();
    assert_eq!(of_parent.len(), 1, "{alarms:?}");
    assert!(
        of_parent[0]["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|kind| kind == "writable_to_executable")
    );
    assert!(
        of_child.iter().all(|alarm| {
            !alarm["kinds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|kind| kind == "writable_to_executable")
        }),
        "{of_child:?}"
    );
}

#[test]
fn the_child_of_a_fork_has_the_pages_of_its_parent_as_they_were_when_it_forked() {
    // A page the parent changes after the fork is not changed in the
    // child, and a page it maps after the fork is not in the child.
    let parent = format!(
        "1.000000 mmap({BASE:#x}, 4096, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_FIXED|MAP_ANONYMOUS, -1, 0) = {BASE:#x}\n\
         1.000001 fork() = 200\n\
         2.000000 mprotect({BASE:#x}, 4096, PROT_READ) = 0\n\
         2.000001 munmap({BASE:#x}, 4096) = 0\n"
    );
    let child = format!("3.000000 mprotect({BASE:#x}, 4096, PROT_READ|PROT_EXEC) = 0\n");
    let report = report(read(&[(100, &parent), (200, &child)]));
    assert_eq!(
        kinds(&report),
        [vec!["writable_to_executable", "executable_without_file"]],
        "{:?}",
        report["alarms"]
    );
    assert_eq!(report["alarms"][0]["tid"], 200);
}

// Point 15: a thread ends by execve only when its own log says so.

#[test]
fn the_recorded_exec_thread_logs_are_not_marked() {
    let log = read_logs(&fixture("exec-thread/t"), ParseLimits::default()).expect("logs");
    let report = report(log);
    assert_eq!(report["alarms_incomplete"], false, "{:?}", notes(&report));
    assert!(
        !notes(&report).iter().any(|note| note.contains("execve")),
        "{:?}",
        notes(&report)
    );
}

#[test]
fn a_log_of_the_thread_cut_before_its_execve_is_marked_incomplete() {
    // The leader's log whole (recorded), the log of the thread that ran
    // `execve` cut before the call: the calls of that thread after its
    // last line are missing.
    let leader = std::fs::read_to_string(fixture("exec-thread/t.32684")).expect("leader");
    let cut = "1796155309.038300 mmap(NULL, 4096, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = 0x7f0000001000\n";
    let report = report(read(&[(32684, &leader), (32685, cut)]));
    assert_eq!(report["alarms_incomplete"], true);
    assert!(
        notes(&report)
            .iter()
            .any(|note| note.contains("does not end in an execve")),
        "{:?}",
        notes(&report)
    );
    let thread = report["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|thread| thread["tid"] == 32685)
        .expect("thread");
    assert!(thread["end"].is_null(), "{thread}");
}

#[test]
fn a_thread_with_no_log_that_a_superseded_line_names_is_marked_incomplete() {
    let leader = std::fs::read_to_string(fixture("exec-thread/t.32684")).expect("leader");
    let report = report(read(&[(32684, &leader)]));
    assert_eq!(report["alarms_incomplete"], true);
}

// Point 17: times of day that run past midnight.

fn alarm_shapes(report: &Value) -> Vec<(Vec<String>, u64)> {
    // The kinds and the length of each alarm, in order; thread ids and
    // addresses differ between two runs.
    report["alarms"]
        .as_array()
        .expect("alarms")
        .iter()
        .map(|alarm| {
            (
                alarm["kinds"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|kind| kind.as_str().map(str::to_string))
                    .collect(),
                alarm["length"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn a_recorded_tt_trace_over_midnight_raises_the_alarms_of_the_same_trace_with_ttt() {
    let day =
        report(read_logs(&fixture("over-midnight-tt/t"), ParseLimits::default()).expect("logs"));
    let epoch =
        report(read_logs(&fixture("over-midnight-ttt/t"), ParseLimits::default()).expect("logs"));
    assert_eq!(alarm_shapes(&day).len(), 4, "{:?}", day["alarms"]);
    assert_eq!(alarm_shapes(&day), alarm_shapes(&epoch));
    // The events of the -tt trace are in the order the calls ran in.
    let tids: Vec<u64> = day["alarms"]
        .as_array()
        .unwrap()
        .iter()
        .map(|alarm| alarm["tid"].as_u64().unwrap())
        .collect();
    assert_eq!(tids, [20223, 20224, 20811, 20223], "{tids:?}");
    // Nothing is marked for the order: midnight is seen.
    let notes = notes(&day);
    assert!(
        !notes.iter().any(|note| note.contains("midnight")
            || note.contains("times of day")
            || note.contains("time before the line")),
        "{notes:?}"
    );
    assert_eq!(day["alarms_incomplete"], false);
}

#[test]
fn a_log_that_starts_after_midnight_goes_after_the_logs_that_ran_through_it() {
    // Written: one log passes midnight (23:59:59 then 00:00:01); a
    // second log has only times after it, a third only times before it.
    let through = format!(
        "23:59:58.000000 mmap({BASE:#x}, 4096, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_FIXED|MAP_ANONYMOUS, -1, 0) = {BASE:#x}\n\
         23:59:59.000000 clone(child_stack=NULL, flags=SIGCHLD) = 201\n\
         00:00:03.000000 mprotect({BASE:#x}, 4096, PROT_READ|PROT_EXEC) = 0\n"
    );
    let after = "00:00:01.000000 getpid() = 201\n00:00:02.000000 exit_group(0) = ?\n";
    let before = "23:59:57.000000 getpid() = 202\n";
    let report = report(read(&[(100, &through), (201, after), (202, before)]));
    let order: Vec<u64> = report["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["tid"].as_u64().unwrap())
        .collect();
    assert_eq!(order, [202, 100, 100, 201, 201, 100], "{order:?}");
    assert_eq!(
        kinds(&report),
        [vec!["writable_to_executable", "executable_without_file"]]
    );
}

#[test]
fn a_clock_set_back_by_a_little_is_still_marked() {
    let text = format!(
        "10:00:05.000000 getpid() = 100\n\
         10:00:01.000000 mmap({BASE:#x}, 4096, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_FIXED|MAP_ANONYMOUS, -1, 0) = {BASE:#x}\n"
    );
    let report = report(read(&[(100, &text)]));
    assert_eq!(report["alarms_incomplete"], true);
    assert!(
        notes(&report)
            .iter()
            .any(|note| note.contains("time before the line before")),
        "{:?}",
        notes(&report)
    );
}

// Points 8, 9 and 11: memory shared by pages, a refused `mprotect`, and
// a private mapping of a file written through a shared one. Recorded
// (see the README of the fixtures); each program ends by running the
// pages it names.

fn recorded(directory: &str) -> Value {
    report(read_logs(&fixture(directory), ParseLimits::default()).expect("logs"))
}

/// The arguments of the call an alarm names.
fn arguments_of<'a>(report: &'a Value, alarm: &Value) -> &'a str {
    let event = alarm["event"].as_u64().expect("event") as usize;
    report["events"][event]["arguments"]
        .as_str()
        .expect("arguments")
}

#[test]
fn a_page_of_a_shared_file_that_was_not_written_raises_no_alarm_when_another_page_was() {
    // Page 0 of a file is written through a shared mapping. Page 1 is
    // mapped executable: no alarm. Page 0 is mapped executable: one.
    let report = recorded("shared-other-page/t");
    let alarms = report["alarms"].as_array().expect("alarms");
    assert_eq!(alarms.len(), 1, "{alarms:?}");
    assert_eq!(
        kinds(&report),
        [vec!["writable_to_executable"]],
        "{alarms:?}"
    );
    assert_eq!(alarms[0]["shared_history"], true);
    let arguments = arguments_of(&report, &alarms[0]);
    assert!(
        arguments.ends_with("</work/filemap.bin>, 0"),
        "the alarm is for page 0: {arguments}"
    );
    assert_eq!(report["alarms_incomplete"], false);
}

#[test]
fn a_page_made_executable_by_mprotect_that_no_mapping_wrote_raises_no_alarm() {
    // Two mappings of a file: the second writes page 0. Page 1 of the
    // first is made executable: no alarm. Page 0: one.
    let report = recorded("shared-mprotect-other-page/t");
    let alarms = report["alarms"].as_array().expect("alarms");
    assert_eq!(alarms.len(), 1, "{alarms:?}");
    assert_eq!(kinds(&report), [vec!["writable_to_executable"]]);
    assert_eq!(alarms[0]["shared_history"], true);
    assert_eq!(alarms[0]["length"], 4096);
    // The last `mprotect` to executable of the log, the one on page 0.
    let last = report["events"]
        .as_array()
        .unwrap()
        .iter()
        .rposition(|event| {
            event["name"] == "mprotect"
                && event["arguments"]
                    .as_str()
                    .is_some_and(|text| text.contains("PROT_EXEC"))
        })
        .expect("mprotect");
    assert_eq!(alarms[0]["event"], last);
}

#[test]
fn a_mprotect_to_writable_that_fails_with_eacces_marks_nothing_written() {
    // A file opened read-only: the mapping cannot be made writable.
    // Mapping its page executable raises no alarm. A descriptor that
    // can write does the same steps for page 1, and that raises one.
    let report = recorded("mprotect-eacces/t");
    let alarms = report["alarms"].as_array().expect("alarms");
    assert_eq!(alarms.len(), 1, "{alarms:?}");
    assert_eq!(kinds(&report), [vec!["writable_to_executable"]]);
    let arguments = arguments_of(&report, &alarms[0]);
    assert!(
        arguments.ends_with("</work/filemap.bin>, 0x1000"),
        "the alarm is for page 1: {arguments}"
    );
}

#[test]
fn a_private_mapping_that_runs_pages_written_through_a_shared_mapping_raises_an_alarm() {
    // Page 0 is written through a shared mapping. A private mapping of
    // page 1 runs: no alarm. A private mapping of page 0 runs, and a
    // private read-only mapping of page 0 is made executable: two.
    let report = recorded("private-runs-written-file/t");
    let alarms = report["alarms"].as_array().expect("alarms");
    assert_eq!(
        kinds(&report),
        [
            vec!["writable_to_executable"],
            vec!["writable_to_executable"]
        ],
        "{alarms:?}"
    );
    assert_eq!(alarms[0]["shared_history"], true);
    assert!(arguments_of(&report, &alarms[0]).contains("MAP_PRIVATE"));
    assert!(arguments_of(&report, &alarms[1]).contains("PROT_EXEC"));
    assert_eq!(
        report["events"][alarms[1]["event"].as_u64().unwrap() as usize]["name"],
        "mprotect"
    );
}

// Point 16: huge pages.

#[test]
fn the_alarm_of_a_huge_page_mapping_covers_the_whole_mapping() {
    // Written, not recorded: this machine has no huge pages reserved,
    // so a `mmap` with `MAP_HUGETLB` fails here. On Linux 6.18 a call
    // of 4,096 bytes maps 2 MiB (issue 386).
    let text = format!(
        "1.000000 mmap(NULL, 4096, PROT_READ|PROT_WRITE|PROT_EXEC, MAP_PRIVATE|MAP_ANONYMOUS|MAP_HUGETLB, -1, 0) = {BASE:#x}\n\
         1.000001 mmap(NULL, 4096, PROT_READ|PROT_WRITE|PROT_EXEC, MAP_PRIVATE|MAP_ANONYMOUS|MAP_HUGETLB|MAP_HUGE_1GB, -1, 0) = {:#x}\n",
        BASE + 0x4000_0000
    );
    let report = report(read(&[(100, &text)]));
    let lengths: Vec<u64> = report["alarms"]
        .as_array()
        .unwrap()
        .iter()
        .map(|alarm| alarm["length"].as_u64().unwrap())
        .collect();
    assert_eq!(lengths, [0x20_0000, 0x4000_0000]);
}
