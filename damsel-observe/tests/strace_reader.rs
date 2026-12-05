//! The strace log reader on hostile and unusual input: reading is
//! bounded, decorations of `-yy` do not swallow a line, an `execve` of
//! another thread is read, times cannot overflow. Logs from real runs
//! are in `fixtures/strace-6.8` (see its README); the rest are written
//! here for the cases a run does not show.

use damsel_observe::strace::{
    Call, CallResult, EventKind, ParseLimits, StraceError, StraceLog, StraceReader, TraceEvent,
    split_top_level,
};
use damsel_observe::strace_run::{TraceError, read_logs, trace_set};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

fn fixture(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/strace-6.8")
        .join(path)
}

fn read_text(text: &str, limits: ParseLimits) -> Result<StraceLog, StraceError> {
    let mut reader = StraceReader::new(limits);
    reader.read_thread_log(None, text.as_bytes())?;
    Ok(reader.finish())
}

fn call(event: &TraceEvent) -> &Call {
    match &event.kind {
        EventKind::Call(call) => call,
        other => panic!("not a call: {other:?}"),
    }
}

fn names(log: &StraceLog) -> Vec<String> {
    log.events
        .iter()
        .map(|event| match &event.kind {
            EventKind::Call(call) => call.name.clone(),
            EventKind::Signal { .. } => "signal".to_string(),
            EventKind::Exited { .. } => "exited".to_string(),
            EventKind::Killed { .. } => "killed".to_string(),
            EventKind::Superseded { .. } => "superseded".to_string(),
        })
        .collect()
}

// B5: reading is bounded.

/// Lines of a log, over and over, with no end.
struct Endless {
    line: &'static [u8],
    at: usize,
}

impl Read for Endless {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        for byte in buffer.iter_mut() {
            *byte = self.line[self.at];
            self.at = (self.at + 1) % self.line.len();
        }
        Ok(buffer.len())
    }
}

#[test]
fn one_endless_line_is_read_up_to_the_limit_and_no_further() {
    let mut reader = StraceReader::new(ParseLimits {
        line_bytes: 100,
        text_bytes: 10_000,
        ..ParseLimits::default()
    });
    // 16 GiB of one line with no end: without a stop this runs for
    // seconds, with a stop it is one buffer.
    let endless = BufReader::new(std::io::repeat(b'x').take(1 << 34));
    let stopped = reader.read_thread_log(Some(1), endless).expect("log");
    let log = reader.finish();
    assert!(stopped);
    // The bytes of the skipped rest of the line count.
    assert_eq!(log.bytes, 10_000);
    assert_eq!(log.text_limit_reached, Some(10_000));
    assert_eq!((log.long_lines, log.dropped_events), (1, 0));
    assert!(log.events.is_empty());
}

#[test]
fn endless_short_lines_are_read_up_to_the_limit_and_no_further() {
    let mut reader = StraceReader::new(ParseLimits {
        text_bytes: 100_000,
        ..ParseLimits::default()
    });
    let line: &'static [u8] = b"1.000000 getpid() = 1\n";
    let stopped = reader
        .read_thread_log(Some(1), BufReader::new(Endless { line, at: 0 }))
        .expect("log");
    let log = reader.finish();
    assert!(stopped);
    // The line that crosses the limit is read whole; the one after it is not.
    let per_line = line.len() as u64;
    assert_eq!(log.bytes, 100_000u64.div_ceil(per_line) * per_line);
    assert_eq!(log.events.len() as u64, log.bytes / per_line);
    // Nothing read after the stop, so nothing counted as dropped.
    assert_eq!(log.dropped_events, 0);
    assert_eq!(log.text_limit_reached, Some(100_000));
}

#[test]
fn a_log_that_ends_exactly_at_the_limit_did_not_hit_it() {
    let text = "1.000000 getpid() = 1\n".repeat(5);
    let mut reader = StraceReader::new(ParseLimits {
        text_bytes: text.len() as u64,
        ..ParseLimits::default()
    });
    let stopped = reader
        .read_thread_log(Some(1), text.as_bytes())
        .expect("log");
    let log = reader.finish();
    assert!(!stopped);
    assert_eq!((log.bytes, log.events.len()), (text.len() as u64, 5));
    assert_eq!(log.text_limit_reached, None);
}

#[test]
fn a_log_of_one_more_line_than_the_limit_stops_after_the_line_that_crosses_it() {
    let text = "1.000000 getpid() = 1\n".repeat(5);
    let line = 22u64;
    let mut reader = StraceReader::new(ParseLimits {
        text_bytes: 2 * line + 1,
        ..ParseLimits::default()
    });
    let stopped = reader
        .read_thread_log(Some(1), text.as_bytes())
        .expect("log");
    let log = reader.finish();
    assert!(stopped);
    assert_eq!((log.bytes, log.events.len()), (3 * line, 3));
    assert_eq!(log.dropped_events, 0);
}

#[test]
fn a_sparse_log_beside_a_small_one_is_not_read() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let small = "1.000000 getpid() = 1\n".repeat(3);
    std::fs::write(directory.path().join("trace.1"), &small).expect("write");
    let huge = std::fs::File::create(directory.path().join("trace.4000000000")).expect("create");
    huge.set_len(1 << 40).expect("a sparse file of 1 TiB");
    // A log after it, which is not opened.
    std::fs::write(directory.path().join("trace.4000000001"), "x".repeat(1000)).expect("write");
    let limit = 1 << 20;
    let log = read_logs(
        &directory.path().join("trace"),
        ParseLimits {
            text_bytes: limit,
            ..ParseLimits::default()
        },
    )
    .expect("log");
    assert_eq!(log.bytes, limit);
    assert_eq!(log.text_limit_reached, Some(limit));
    assert_eq!(log.events.len(), 3);
    assert_eq!(log.unread_logs, 2);
    let read_of_huge = limit - small.len() as u64;
    assert_eq!(log.unread_bytes, (1 << 40) - read_of_huge + 1000);
    assert_eq!(log.dropped_events, 0);
}

#[test]
fn a_log_that_fills_the_limit_leaves_the_logs_after_it_unread() {
    let directory = tempfile::tempdir().expect("temporary directory");
    for tid in 1..=4 {
        std::fs::write(
            directory.path().join(format!("trace.{tid}")),
            "1.000000 getpid() = 1\n".repeat(10),
        )
        .expect("write");
    }
    // The limit falls inside the second log.
    let log = read_logs(
        &directory.path().join("trace"),
        ParseLimits {
            text_bytes: 22 * 10 + 22 * 4 + 1,
            ..ParseLimits::default()
        },
    )
    .expect("log");
    assert_eq!(log.bytes, 22 * 15);
    assert_eq!(log.events.len(), 15);
    // The second log is cut after 5 of its 10 lines; the third and the
    // fourth are not opened.
    assert_eq!(log.unread_logs, 3);
    assert_eq!(log.unread_bytes, 22 * 5 + 220 + 220);
    assert!(log.text_limit_reached.is_some());
}

#[test]
fn nothing_is_unread_when_every_log_is_read() {
    let directory = tempfile::tempdir().expect("temporary directory");
    std::fs::write(directory.path().join("trace.1"), "1.000000 getpid() = 1\n").expect("write");
    let log = read_logs(&directory.path().join("trace"), ParseLimits::default()).expect("log");
    assert_eq!((log.unread_logs, log.unread_bytes), (0, 0));
    assert_eq!(log.text_limit_reached, None);
}

// B6: decorations.

fn memory_fixture_calls() -> Vec<Call> {
    let log = read_logs(&fixture("mmap-variants/t"), ParseLimits::default()).expect("log");
    assert_eq!(log.unknown_lines, 0, "{:?}", log.unknown_examples);
    assert_eq!(log.unknown_memory_lines, 0);
    log.events.iter().map(|event| call(event).clone()).collect()
}

#[test]
fn an_mmap_with_a_shifted_flag_or_a_file_named_with_a_dash_is_understood() {
    let calls = memory_fixture_calls();
    let mmaps: Vec<&Call> = calls.iter().filter(|call| call.name == "mmap").collect();
    assert_eq!(mmaps.len(), 3);
    for call in &mmaps {
        assert_eq!(
            split_top_level(&call.arguments).len(),
            6,
            "{}",
            call.arguments
        );
        assert!(matches!(call.result, CallResult::Value { .. }));
    }
    let parts = split_top_level(&mmaps[1].arguments);
    assert_eq!(parts[2], "PROT_READ|PROT_WRITE|PROT_EXEC|0x100");
    let parts = split_top_level(&mmaps[0].arguments);
    assert_eq!(parts[3], "MAP_PRIVATE|MAP_ANONYMOUS|21<<MAP_HUGE_SHIFT");
    assert_eq!(parts[4..], ["-1", "0"]);
    let parts = split_top_level(&mmaps[2].arguments);
    assert_eq!(parts[4], "3</work/lib->");
    assert_eq!(parts[5], "0");
    // The descriptor of the path that ends in a dash is read too.
    let open = calls
        .iter()
        .find(|call| call.name == "openat")
        .expect("openat");
    assert_eq!(
        split_top_level(&open.arguments),
        [
            "AT_FDCWD</work>",
            "\"/work/lib-\"",
            "O_RDWR|O_CREAT|O_TRUNC",
            "0700"
        ]
    );
    match &open.result {
        CallResult::Value { descriptor, .. } => {
            assert_eq!(descriptor.as_deref(), Some("/work/lib-"))
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_shift_is_not_a_decoration_and_a_decoration_needs_a_descriptor_before_it() {
    let log = read_text(
        "1.000000 mmap(NULL, 4096, PROT_READ, 1<<MAP_HUGE_SHIFT, -1, 0) = 0x1 <0.000001>\n\
         1.000001 mmap(NULL, 4096, PROT_READ, 1<<<MAP_HUGE_SHIFT, -1, 0) = 0x2 <0.000001>\n\
         1.000002 mmap(NULL, 4096, PROT_READ, FLAG<x, -1, 0) = 0x3 <0.000001>\n",
        ParseLimits::default(),
    )
    .expect("log");
    assert_eq!(log.unknown_lines, 0, "{:?}", log.unknown_examples);
    for event in &log.events {
        assert_eq!(split_top_level(&call(event).arguments).len(), 6);
    }
    assert_eq!(log.events.len(), 3);
}

#[test]
fn a_path_decoration_ends_at_its_first_close_and_a_socket_decoration_keeps_its_arrow() {
    let log = read_text(
        "1.000000 read(3</tmp/a-, \"x\", 1) = 1 <0.000001>\n\
         1.000001 read(3</tmp/a->, \"x\", 1) = 1 <0.000001>\n\
         1.000002 read(3</tmp/a\\76b->, \"x\", 1) = 1 <0.000001>\n\
         1.000003 read(3<TCP:[1.2.3.4:5->6.7.8.9:10]>, \"x\", 1) = 1 <0.000001>\n\
         1.000004 read(3<UNIX:[1->2]>, \"x\", 1) = 1 <0.000001>\n\
         1.000005 read(3<pipe:[3]>, \"x\", 1) = 1 <0.000001>\n\
         1.000006 read(3<anon_inode:[eventfd]>, \"x\", 1) = 1 <0.000001>\n\
         1.000007 read(AT_FDCWD</tmp/x->, \"x\", 1) = 1 <0.000001>\n",
        ParseLimits::default(),
    )
    .expect("log");
    // The first line has no closing `>` at all: it is the one line not understood.
    assert_eq!(log.unknown_lines, 1, "{:?}", log.unknown_examples);
    let all: Vec<Vec<&str>> = log
        .events
        .iter()
        .map(|event| split_top_level(&call(event).arguments))
        .collect();
    assert_eq!(
        all,
        [
            vec!["3</tmp/a->", "\"x\"", "1"],
            vec!["3</tmp/a\\76b->", "\"x\"", "1"],
            vec!["3<TCP:[1.2.3.4:5->6.7.8.9:10]>", "\"x\"", "1"],
            vec!["3<UNIX:[1->2]>", "\"x\"", "1"],
            vec!["3<pipe:[3]>", "\"x\"", "1"],
            vec!["3<anon_inode:[eventfd]>", "\"x\"", "1"],
            vec!["AT_FDCWD</tmp/x->", "\"x\"", "1"],
        ]
    );
}

#[test]
fn the_decorations_of_sockets_in_a_real_log_are_read() {
    let log = read_logs(&fixture("net/t"), ParseLimits::default()).expect("log");
    assert_eq!(log.unknown_lines, 0, "{:?}", log.unknown_examples);
    assert_eq!(log.events.len(), 8);
    let accept = call(&log.events[3]);
    assert_eq!(accept.name, "accept4");
    assert_eq!(
        split_top_level(&accept.arguments),
        ["3<TCP:[127.0.0.1:58897]>", "NULL", "NULL", "0"]
    );
    match &accept.result {
        CallResult::Value { descriptor, .. } => assert_eq!(
            descriptor.as_deref(),
            Some("TCP:[127.0.0.1:58897->127.0.0.1:37500]")
        ),
        other => panic!("{other:?}"),
    }
    let write = call(&log.events[4]);
    assert_eq!(
        split_top_level(&write.arguments),
        ["4<TCP:[127.0.0.1:37500->127.0.0.1:58897]>", "\"x\"", "1"]
    );
    let pair = call(&log.events[5]);
    assert_eq!(
        split_top_level(&pair.arguments),
        [
            "AF_UNIX",
            "SOCK_STREAM",
            "0",
            "[6<UNIX-STREAM:[1414548->1414549]>, 7<UNIX-STREAM:[1414549->1414548]>]"
        ]
    );
}

#[test]
fn lines_of_memory_calls_that_are_not_understood_are_counted_apart() {
    let calls = [
        "mmap",
        "mmap2",
        "mprotect",
        "pkey_mprotect",
        "munmap",
        "mremap",
        "brk",
        "execve",
        "execveat",
        "clone",
        "clone3",
        "fork",
        "vfork",
        "shmat",
    ];
    let mut text = String::new();
    for name in calls {
        // No closing parenthesis: not understood.
        text.push_str(&format!("1.000000 {name}(0, 4096\n"));
    }
    // With a thread id column, and without a time.
    text.push_str("77 1.000001 mmap(0, 4096\n");
    text.push_str("mprotect(0, 4096\n");
    // Not memory calls, or not at the start of the text.
    text.push_str("1.000002 getpid(0, 1\n");
    text.push_str("1.000003 mmapx(0, 1\n");
    text.push_str("1.000004 xmmap(0, 1\n");
    text.push_str("1.000005 <... mmap resumed>garbage\n");
    let log = read_text(&text, ParseLimits::default()).expect("log");
    assert_eq!(log.unknown_lines, 14 + 2 + 4);
    assert_eq!(log.unknown_memory_lines, 16);
}

// B9: execve from a thread that is not the leader.

fn exec_events(log: &StraceLog, tid: u32) -> Vec<&TraceEvent> {
    log.events
        .iter()
        .filter(|event| {
            event.tid == tid && matches!(&event.kind, EventKind::Call(c) if c.name == "execve")
        })
        .collect()
}

const FIRST_ARGUMENTS: &str = "\"./stage2\", [\"./stage2\"], 0x7fff97908d38 /* 209 vars */";

fn assert_second_half_is_one_execve_of_the_leader(log: &StraceLog, leader: u32) {
    let execs = exec_events(log, leader);
    assert_eq!(execs.len(), 2, "{:?}", names(log));
    let second = call(execs[1]);
    assert_eq!(second.arguments, FIRST_ARGUMENTS);
    assert_eq!(second.duration_us, Some(831));
    assert_eq!(
        second.result,
        CallResult::Value {
            value: Some(12),
            text: "12".to_string(),
            descriptor: None,
            deleted: false
        }
    );
    // The time of the resumed line.
    assert_eq!(execs[1].time_us, Some(1_796_155_309_039_315));
    // It follows the superseded event, and nothing sits between them.
    let at = log
        .events
        .iter()
        .position(|event| matches!(event.kind, EventKind::Superseded { .. }))
        .expect("superseded");
    assert!(std::ptr::eq(&log.events[at + 1], execs[1]));
    assert!(matches!(
        log.events[at].kind,
        EventKind::Superseded { by: 32685 }
    ));
}

#[test]
fn an_execve_of_another_thread_is_one_call_of_the_leader() {
    let log = read_logs(&fixture("exec-thread/t"), ParseLimits::default()).expect("log");
    assert_eq!(log.unknown_lines, 0, "{:?}", log.unknown_examples);
    assert_eq!(log.unknown_memory_lines, 0);
    assert_second_half_is_one_execve_of_the_leader(&log, 32684);
    // The thread that called it has no call of its own left over.
    assert!(log.events.iter().all(|event| event.tid != 32685));
    assert_eq!(log.orphan_frames, 0);
}

/// The two logs of the fixture under other thread ids, so that the
/// thread of the call is read before the leader.
fn exec_logs_renumbered(leader: u32, thread: u32, edit: impl Fn(&str) -> String) -> StraceLog {
    let directory = tempfile::tempdir().expect("temporary directory");
    for (old, new) in [(32684, leader), (32685, thread)] {
        let text = std::fs::read_to_string(fixture(&format!("exec-thread/t.{old}"))).expect("read");
        let text = text
            .replace("pid changed to 32684", &format!("pid changed to {leader}"))
            .replace("execve in pid 32685", &format!("execve in pid {thread}"));
        std::fs::write(directory.path().join(format!("t.{new}")), edit(&text)).expect("write");
    }
    read_logs(&directory.path().join("t"), ParseLimits::default()).expect("log")
}

#[test]
fn the_second_half_is_found_when_the_thread_is_read_before_the_leader() {
    let log = exec_logs_renumbered(900, 100, |text| text.to_string());
    assert_eq!(log.unknown_lines, 0, "{:?}", log.unknown_examples);
    let execs = exec_events(&log, 900);
    assert_eq!(execs.len(), 2);
    assert_eq!(call(execs[1]).arguments, FIRST_ARGUMENTS);
    assert!(exec_events(&log, 100).is_empty());
    assert!(log.events.iter().all(|event| event.tid != 100));
}

#[test]
fn a_resumed_execve_without_a_superseded_line_before_it_is_not_understood() {
    let log = exec_logs_renumbered(32684, 32685, |text| {
        text.lines()
            .filter(|line| !line.contains("superseded"))
            .map(|line| format!("{line}\n"))
            .collect()
    });
    assert_eq!(log.unknown_lines, 1);
    assert!(log.unknown_examples[0].contains("<... execve resumed>"));
    assert_eq!(log.unknown_memory_lines, 0);
    // One execve for the leader (its own, first) and the first half of the
    // thread stays an unfinished call of the thread.
    assert_eq!(exec_events(&log, 32684).len(), 1);
    let thread = exec_events(&log, 32685);
    assert_eq!(thread.len(), 1);
    let unfinished = call(thread[0]);
    assert_eq!(unfinished.result, CallResult::Unfinished);
    assert_eq!(unfinished.arguments, FIRST_ARGUMENTS);
    assert_eq!(thread[0].time_us, Some(1_796_155_309_038_463));
}

#[test]
fn a_resumed_execve_before_the_superseded_line_is_not_understood() {
    let log = read_text(
        "1.000000 <... execve resumed>) = 0 <0.000001>\n\
         1.000001 +++ superseded by execve in pid 9 +++\n",
        ParseLimits::default(),
    )
    .expect("log");
    assert_eq!((log.unknown_lines, log.events.len()), (1, 1));
}

#[test]
fn a_first_half_that_no_line_claims_is_an_unfinished_call_of_its_thread() {
    // Only the file of the thread: the leader's file is lost.
    let directory = tempfile::tempdir().expect("temporary directory");
    std::fs::copy(
        fixture("exec-thread/t.32685"),
        directory.path().join("t.32685"),
    )
    .expect("copy");
    let log = read_logs(&directory.path().join("t"), ParseLimits::default()).expect("log");
    assert_eq!(log.unknown_lines, 0);
    assert_eq!(log.events.len(), 1);
    assert_eq!(log.events[0].tid, 32685);
    assert_eq!(call(&log.events[0]).result, CallResult::Unfinished);
    assert_eq!(call(&log.events[0]).name, "execve");
}

#[test]
fn a_second_half_that_names_another_thread_does_not_take_the_arguments() {
    let log = exec_logs_renumbered(32684, 32685, |text| {
        text.replace("execve in pid 32685", "execve in pid 7")
    });
    let execs = exec_events(&log, 32684);
    assert_eq!(execs.len(), 2);
    assert_eq!(call(execs[1]).arguments, "");
    assert_eq!(exec_events(&log, 32685).len(), 1);
    assert_eq!(
        call(exec_events(&log, 32685)[0]).result,
        CallResult::Unfinished
    );
}

#[test]
fn a_call_pending_in_the_leader_is_not_lost_to_the_second_half() {
    let log = read_text(
        "1.000000 wait4(-1,  <unfinished ...>\n\
         1.000001 +++ superseded by execve in pid 9 +++\n\
         1.000002 <... execve resumed>) = 0 <0.000001>\n",
        ParseLimits::default(),
    )
    .expect("log");
    assert_eq!(log.unknown_lines, 0);
    assert_eq!(names(&log), ["wait4", "superseded", "execve"]);
    assert_eq!(call(&log.events[0]).result, CallResult::Unfinished);
}

#[test]
fn the_stack_after_a_second_half_belongs_to_it() {
    let log = read_text(
        "1.000000 +++ superseded by execve in pid 9 +++\n\
         1.000001 <... execve resumed>) = 0 <0.000001>\n \
         > /lib/libc.so.6(execve+0x5) [0x100]\n",
        ParseLimits::default(),
    )
    .expect("log");
    assert_eq!(log.orphan_frames, 0);
    assert_eq!(log.events[1].frames.len(), 1);
}

#[test]
fn first_halves_are_kept_only_as_many_as_events_may_be() {
    let mut text = String::new();
    for index in 0..10 {
        text.push_str(&format!(
            "1.00000{index} execve(\"a\", [], 0x1 /* 1 vars */ <pid changed to 5 ...>\n"
        ));
    }
    let log = read_text(
        &text,
        ParseLimits {
            events: 3,
            ..ParseLimits::default()
        },
    )
    .expect("log");
    assert_eq!(log.unknown_lines, 0);
    assert_eq!(log.events.len(), 3);
    assert_eq!(log.dropped_events, 7);
}

// B10: overflow in a time.

#[test]
fn a_time_that_overflows_is_not_a_time() {
    let log = read_text(
        "18446744073709551615:00:00.000000 getpid() = 1 <0.000001>\n\
         5124095576030432:00:00.000000 getpid() = 1 <0.000001>\n\
         0:307445734561825861:00.000000 getpid() = 1 <0.000001>\n\
         18446744073709551615:18446744073709551615:18446744073709551615.000000 getpid() = 1 <0.000001>\n",
        ParseLimits::default(),
    )
    .expect("log");
    assert_eq!(log.unknown_lines, 4);
    assert!(log.events.is_empty());
}

#[test]
fn a_duration_that_overflows_is_not_a_duration() {
    let log = read_text(
        "1.000000 getpid() = 1 <18446744073709551615:00:00.000000>\n\
         1.000001 getpid() = 1 <0:307445734561825861:00.000000>\n\
         1.000002 getpid() = 1 <13:05:01.000001>\n",
        ParseLimits::default(),
    )
    .expect("log");
    assert_eq!(log.events.len(), 3);
    assert_eq!(call(&log.events[0]).duration_us, None);
    assert_eq!(call(&log.events[1]).duration_us, None);
    assert_eq!(
        call(&log.events[2]).duration_us,
        Some(((13 * 60 + 5) * 60 + 1) * 1_000_000 + 1)
    );
    // What is left of the text is the value as printed.
    match &call(&log.events[0]).result {
        CallResult::Value { text, .. } => assert_eq!(text, "1 <18446744073709551615:00:00.000000>"),
        other => panic!("{other:?}"),
    }
}

// N2: an event without a time.

#[test]
fn an_event_without_a_time_stays_after_the_timed_events_that_came_before_it() {
    let log = read_text(
        "1.000001 mmap(0x10000000, 4096, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = 0x10000000 <0.000001>\n\
         mprotect(0x10000000, 4096, PROT_READ|PROT_EXEC) = 0\n\
         1.000003 getpid() = 1 <0.000001>\n",
        ParseLimits::default(),
    )
    .expect("log");
    assert_eq!(names(&log), ["mmap", "mprotect", "getpid"]);
}

#[test]
fn events_without_a_time_before_any_timed_one_come_first_and_keep_their_order() {
    let log = read_text(
        "a1() = 0\n\
         a2() = 0\n\
         5.000000 b1() = 0\n\
         b2() = 0\n\
         b3() = 0\n\
         4.000000 c1() = 0\n\
         c2() = 0\n",
        ParseLimits::default(),
    )
    .expect("log");
    assert_eq!(names(&log), ["a1", "a2", "c1", "c2", "b1", "b2", "b3"]);
}

#[test]
fn an_unfinished_call_without_a_time_is_placed_by_the_time_before_it() {
    let log = read_text(
        "2.000000 getpid() = 1\n\
         read(0,  <unfinished ...>\n\
         3.000000 getppid() = 1\n",
        ParseLimits::default(),
    )
    .expect("log");
    assert_eq!(names(&log), ["getpid", "read", "getppid"]);
}

#[test]
fn untimed_events_of_one_file_do_not_move_into_the_time_of_another() {
    let directory = tempfile::tempdir().expect("temporary directory");
    std::fs::write(
        directory.path().join("t.1"),
        "9.000000 one() = 0\ntwo() = 0\n",
    )
    .expect("write");
    std::fs::write(
        directory.path().join("t.2"),
        "three() = 0\n4.000000 four() = 0\n",
    )
    .expect("write");
    let log = read_logs(&directory.path().join("t"), ParseLimits::default()).expect("log");
    assert_eq!(names(&log), ["three", "four", "one", "two"]);
}

// N5: a line that is not UTF-8.

#[test]
fn a_line_that_is_not_utf8_ends_the_stack_of_the_call_before_it() {
    let mut bytes = b"1.000000 getpid() = 1\n > /lib/libc.so.6(getpid+0x5) [0x100]\n".to_vec();
    bytes.extend_from_slice(b"1.000001 openat(AT_FDCWD, \"\xff\xfe\", O_RDONLY) = 3\n");
    bytes.extend_from_slice(b" > /lib/libc.so.6(openat+0x5) [0x200]\n");
    let mut reader = StraceReader::new(ParseLimits::default());
    reader
        .read_thread_log(Some(1), bytes.as_slice())
        .expect("log");
    let log = reader.finish();
    assert_eq!(log.undecodable_lines, 1);
    assert_eq!(log.events.len(), 1);
    assert_eq!(log.events[0].frames.len(), 1);
    assert_eq!(log.orphan_frames, 1);
}

// N14: --syscalls none.

#[test]
fn none_is_not_a_system_call_to_trace() {
    for bad in ["none", "memory,none", "none,memory"] {
        match trace_set(&[bad.to_string()]) {
            Err(TraceError::BadSyscalls(message)) => {
                assert!(message.contains("`none`"), "{message}");
                assert!(message.contains("traces nothing"), "{message}");
            }
            other => panic!("{bad}: {other:?}"),
        }
    }
    assert_eq!(
        trace_set(&["none".to_string()]).map_err(|error| error.to_string()),
        Err("`none` traces nothing; name a class (memory, process, files, network, all) or the name of a system call".to_string())
    );
    // The classes and names that were accepted still are.
    assert_eq!(trace_set(&["all".to_string()]).expect("set"), None);
    assert_eq!(
        trace_set(&["memory".to_string(), "nonexistent_call".to_string()]).expect("set"),
        Some("%memory,nonexistent_call".to_string())
    );
}

#[test]
fn two_lines_at_the_same_time_are_in_order_and_an_earlier_one_is_not() {
    // Only a time before the one before it is a clock that went back: two lines at the same
    // microsecond are in order.
    let went_back = |text: &str| {
        let mut reader = StraceReader::new(ParseLimits::default());
        reader
            .read_thread_log(Some(1), text.as_bytes())
            .expect("log");
        reader.finish().time_went_back
    };
    assert_eq!(
        went_back("1.000001 getpid() = 1\n1.000001 getpid() = 1\n"),
        0
    );
    assert_eq!(
        went_back("1.000001 getpid() = 1\n1.000000 getpid() = 1\n"),
        1
    );
}
