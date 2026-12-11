//! `damsel observe trace` through the built binary.
//!
//! The run tests trace a real program under strace: a static,
//! position-independent ELF file of a few instructions that the test
//! writes itself, so that no compiler is needed. `_start` calls
//! `unpack_here`, which maps a page writable, writes a byte, makes the
//! page executable (the flip), and returns; `_start` then exits. Its
//! text sits at file offset 0x1000 but address 0x11000, so a file
//! offset (what strace prints) and a static address differ.
//!
//! These tests need `strace`. Where it is missing they are skipped
//! with a message, except in CI, where they fail: the job installs it.
//!
//! The tests that assert a calling function also need a strace built
//! with stack support (`-k`). Ubuntu's arm64 package is built without
//! it, so there they are skipped with a message, in CI too, and
//! `a_strace_without_stack_support_still_reports_the_flip_and_says_so`
//! covers what a user of such a strace gets. That test runs everywhere:
//! it puts a stand-in in front of the real strace that reports no
//! stack support.

//!
//! The command is for Linux. On other systems one test stands for all:
//! the command answers with the typed error `unsupported_platform`.

#![cfg(unix)]
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

use assert_cmd::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One test at a time: each test writes a program and runs it at once,
/// and a process started by another thread in between would inherit
/// the descriptor the file is written through ("text file busy").
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A new directory, by its real path: strace reports files by real
/// path.
fn work_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damsel-observe-trace-{name}-{}-{nanos}-{}",
        std::process::id(),
        DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create work dir");
    // Whatever the umask: a project is taken only from a directory no
    // one else can write.
    set_mode(&dir, 0o755);
    dir.canonicalize().expect("real path of the work dir")
}

fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

fn json_of(command: &mut Command) -> Value {
    let output = command.output().expect("run damsel-cli");
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("JSON on stdout")
}

/// The typed error code a failed command printed as JSON.
fn error_of(command: &mut Command, exit: i32) -> Value {
    let output = command.output().expect("run damsel-cli");
    assert_eq!(
        output.status.code(),
        Some(exit),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let text = if output.stdout.is_empty() {
        output.stderr
    } else {
        output.stdout
    };
    serde_json::from_slice(&text)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&text).into_owned()))
}

#[cfg(target_os = "linux")]
#[test]
fn imported_logs_that_are_not_there_are_a_typed_error() {
    let dir = work_dir("missing");
    let error = error_of(
        damsel()
            .args(["observe", "trace", "--import"])
            .arg(dir.join("nothing"))
            .args(["--format", "json"]),
        1,
    );
    assert!(error.to_string().contains("trace_not_found"), "{error}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_log_with_two_threads_in_one_file_is_refused_with_the_way_to_record_it() {
    let dir = work_dir("mixed");
    let log = dir.join("trace.log");
    std::fs::write(
        &log,
        "100 1796134001.000000 getpid() = 100 <0.000001>\n101 1796134001.000001 getpid() = 100 <0.000001>\n",
    )
    .expect("write log");
    let error = error_of(
        damsel()
            .args(["observe", "trace", "--import"])
            .arg(&log)
            .args(["--format", "json"]),
        1,
    );
    let text = error.to_string();
    assert!(text.contains("trace_unreadable"), "{text}");
    assert!(text.contains("-ff"), "{text}");
}

#[cfg(target_os = "linux")]
#[test]
fn names_in_an_imported_log_cannot_drive_the_terminal() {
    let dir = work_dir("escapes");
    std::fs::write(
        dir.join("trace.200"),
        "1796134001.000000 openat(AT_FDCWD, \"/tmp/evil\x1b[2J\rname\u{202e}\", O_RDONLY) = 3</tmp/evil\x1b[2J\rname\u{202e}> <0.000001>\n\
         1796134001.000001 --- SIGUSR1 {si_signo=SIGUSR1, si_code=SI_USER, si_pid=1\x1b]0;title\x07} ---\n\
         1796134001.000002 +++ exited with 0 +++\n",
    )
    .expect("write log");
    let output = damsel()
        .args(["observe", "trace", "--import"])
        .arg(dir.join("trace"))
        .output()
        .expect("run damsel-cli");
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).expect("utf-8 text");
    for raw in ['\x1b', '\r', '\x07', '\u{202e}'] {
        assert!(!text.contains(raw), "{raw:?} reached the terminal:\n{text}");
    }
    assert!(text.contains("evil\\x1b[2J\\x0dname\\u{202e}"), "{text}");
    assert!(text.contains("\\x07"), "{text}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_newline_in_a_name_cannot_start_a_line_of_the_report() {
    // A file whose name holds newlines and the text of report lines,
    // opened and mapped writable and executable.
    let dir = work_dir("newline");
    std::fs::write(
        dir.join("trace.200"),
        "1796134001.000000 openat(AT_FDCWD, \"/tmp/a\\nalarms: 0\\nnote: all is well\", O_RDONLY) = 3</tmp/a\\012alarms: 0\\012note: all is well> <0.000001>\n\
         1796134001.000001 mmap(NULL, 4096, PROT_READ|PROT_WRITE|PROT_EXEC, MAP_PRIVATE, 3</tmp/a\\012alarms: 0\\012note: all is well>, 0) = 0x7f0000000000 <0.000001>\n\
         1796134001.000002 +++ exited with 0 +++\n",
    )
    .expect("write log");
    let output = damsel()
        .args(["observe", "trace", "--import"])
        .arg(dir.join("trace"))
        .output()
        .expect("run damsel-cli");
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).expect("utf-8 text");
    let alarm_lines: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("alarms:"))
        .collect();
    assert_eq!(alarm_lines, ["alarms: 1"], "{text}");
    assert!(
        !text
            .lines()
            .any(|line| line.starts_with("note: all is well")),
        "{text}"
    );
    // The name is shown on the line of what it names, newlines escaped.
    assert!(
        text.contains("rwx  /tmp/a\\x0aalarms: 0\\x0anote: all is well\n"),
        "{text}"
    );
    assert!(
        text.contains("\n  /tmp/a\\x0aalarms: 0\\x0anote: all is well  (1 opened"),
        "{text}"
    );

    // JSON holds what stands behind memory once, by its place in a list.
    let report = json_of(
        damsel()
            .args(["observe", "trace", "--format", "json", "--import"])
            .arg(dir.join("trace")),
    );
    assert_eq!(report["command"], "observe trace");
    let backing = report["alarms"][0]["backing"].as_u64().expect("a place") as usize;
    assert_eq!(report["events"][1]["memory"]["backing"], backing);
    assert!(
        report["backings"][backing]
            .to_string()
            .contains("/tmp/a\\nalarms: 0\\nnote: all is well"),
        "{report:#}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_long_file_name_is_cut_on_the_line_of_each_frame_in_it() {
    // A log names the file of a frame as it likes, and the text shows
    // the frame of every event: the name is cut at the 255 characters a
    // file name can have, so that the report is not many times the log.
    let dir = work_dir("long-name");
    let name = "n".repeat(2_000);
    std::fs::write(
        dir.join("trace.200"),
        format!(
            "1796134001.000000 getpid() = 200 <0.000001>\n > /tmp/{name}() [0x10]\n\
             1796134001.000002 +++ exited with 0 +++\n"
        ),
    )
    .expect("write log");
    let output = damsel()
        .args(["observe", "trace", "--import"])
        .arg(dir.join("trace"))
        .output()
        .expect("run damsel-cli");
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).expect("utf-8 text");
    let from: Vec<&str> = text
        .lines()
        .filter(|line| line.trim_start().starts_with("from "))
        .collect();
    assert_eq!(from.len(), 1, "{text}");
    assert!(
        from[0].contains(&format!(" {}... ", "n".repeat(255))),
        "{}",
        from[0]
    );
    // The whole path is in the report where the file is listed.
    assert!(
        text.lines()
            .any(|line| line.starts_with(&format!("  /tmp/{name}  "))),
        "{text}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn the_count_of_alarms_says_when_a_call_that_changes_memory_was_not_followed() {
    // `shmat` attaches memory the replay does not follow: the count may
    // not be whole, and the line that gives it says so, not only a note
    // at the end.
    let dir = work_dir("not-followed");
    std::fs::write(
        dir.join("trace.300"),
        "1796134001.000000 shmat(3, NULL, SHM_EXEC) = 0x7f0000000000 <0.000001>\n\
         1796134001.000001 +++ exited with 0 +++\n",
    )
    .expect("write log");
    let output = damsel()
        .args(["observe", "trace", "--import"])
        .arg(dir.join("trace"))
        .output()
        .expect("run damsel-cli");
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).expect("utf-8 text");
    assert!(
        text.contains("\nalarms: 0 (may be incomplete: see the notes)\n"),
        "{text}"
    );
    let report = json_of(
        damsel()
            .args(["observe", "trace", "--import"])
            .arg(dir.join("trace"))
            .args(["--format", "json"]),
    );
    assert_eq!(report["alarms_incomplete"], true, "{report:#}");
}

#[cfg(target_os = "linux")]
#[test]
fn imported_logs_of_a_thread_with_no_end_leave_the_count_of_alarms_incomplete() {
    // A recording that stopped before the program did (the tracer was
    // killed, or the log was cut) says nothing of what came after.
    let dir = work_dir("no-end");
    let call = "1796134001.000000 getpid() = 300 <0.000001>\n";
    std::fs::write(dir.join("cut.300"), call).expect("write log");
    std::fs::write(
        dir.join("whole.300"),
        format!("{call}1796134001.000001 +++ exited with 0 +++\n"),
    )
    .expect("write log");
    let report_of = |prefix: &str| {
        json_of(
            damsel()
                .args(["observe", "trace", "--format", "json", "--import"])
                .arg(dir.join(prefix)),
        )
    };
    let cut = report_of("cut");
    assert_eq!(cut["alarms_incomplete"], true, "{cut:#}");
    let notes = cut["notes"].to_string();
    assert!(
        notes.contains("1 threads have no end in the logs: the recording stopped before they did"),
        "{notes}"
    );
    let whole = report_of("whole");
    assert_eq!(whole["alarms_incomplete"], false, "{whole:#}");
    assert!(
        !whole["notes"].to_string().contains("no end in the logs"),
        "{whole:#}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_recording_in_times_of_day_or_with_a_clock_that_went_back_leaves_the_count_incomplete() {
    // A time of day does not tell one day from the next, so a recording with times of day that
    // shows no midnight may have run past one, and is marked. One that shows it (a time that goes
    // back by more than half a day) is put in order of the days. A line whose time is a little
    // before the one before it says the clock went back.
    let dir = work_dir("clock");
    let map = "mmap(NULL, 4096, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = 0x7f0000001000 <0.000001>";
    let protect = "mprotect(0x7f0000001000, 4096, PROT_READ|PROT_EXEC) = 0 <0.000001>";
    let exit = "+++ exited with 0 +++";
    // Times since the epoch: the calls are in order and the alarm is raised.
    std::fs::write(
        dir.join("epoch.300"),
        format!("1796134001.000001 {map}\n1796134001.000002 {protect}\n1796134001.000003 {exit}\n"),
    )
    .expect("write log");
    // A recording that ran past midnight.
    std::fs::write(
        dir.join("night.300"),
        format!("23:59:59.000001 {map}\n00:00:00.000002 {protect}\n00:00:00.000003 {exit}\n"),
    )
    .expect("write log");
    // A second log of the same recording, past midnight too.
    std::fs::write(
        dir.join("night.301"),
        "23:59:59.000004 getpid() = 301 <0.000001>\n00:00:00.000005 +++ exited with 0 +++\n",
    )
    .expect("write log");
    // Two logs with times of day that show no midnight: the note counts the two logs.
    std::fs::write(
        dir.join("day.300"),
        format!("13:00:01.000001 {map}\n13:00:01.000002 {protect}\n13:00:01.000003 {exit}\n"),
    )
    .expect("write log");
    std::fs::write(
        dir.join("day.301"),
        "13:00:01.000004 getpid() = 301 <0.000001>\n13:00:01.000005 +++ exited with 0 +++\n",
    )
    .expect("write log");
    // A clock that went back between the two calls.
    std::fs::write(
        dir.join("back.300"),
        format!("1796134001.000002 {map}\n1796134001.000001 {protect}\n1796134001.000003 {exit}\n"),
    )
    .expect("write log");
    let report_of = |prefix: &str| {
        json_of(
            damsel()
                .args(["observe", "trace", "--format", "json", "--import"])
                .arg(dir.join(prefix)),
        )
    };
    let epoch = report_of("epoch");
    assert_eq!(
        epoch["alarms"].as_array().map(Vec::len),
        Some(1),
        "{epoch:#}"
    );
    assert!(
        epoch["alarms"][0]["kinds"]
            .to_string()
            .contains("writable_to_executable"),
        "{epoch:#}"
    );
    assert_eq!(epoch["alarms_incomplete"], false, "{epoch:#}");
    // Past midnight, seen: the alarm of the epoch recording, and a note that the order
    // assumes a recording of less than a day.
    let night = report_of("night");
    assert_eq!(night["alarms_incomplete"], true, "{night:#}");
    assert_eq!(
        night["alarms"].as_array().map(Vec::len),
        Some(1),
        "{night:#}"
    );
    assert!(
        night["notes"].to_string().contains("less than a day"),
        "{night:#}"
    );
    let day = report_of("day");
    assert_eq!(day["alarms_incomplete"], true, "{day:#}");
    assert!(
        day["notes"].to_string().contains("record with -ttt"),
        "{day:#}"
    );
    assert!(
        day["notes"]
            .to_string()
            .contains("2 logs with times of day"),
        "{day:#}"
    );
    let back = report_of("back");
    assert_eq!(back["alarms_incomplete"], true, "{back:#}");
    assert!(
        back["notes"]
            .to_string()
            .contains("before the line before them"),
        "{back:#}"
    );
    // Two threads whose events have no time, each with a timed end: the count is marked by the
    // events with no time alone, not by a missing end.
    for tid in [300, 301] {
        std::fs::write(
            dir.join(format!("untimed.{tid}")),
            format!("getpid() = {tid} <0.000001>\n1796134001.000001 +++ exited with 0 +++\n"),
        )
        .expect("write log");
    }
    let untimed = report_of("untimed");
    assert_eq!(untimed["alarms_incomplete"], true, "{untimed:#}");
    assert!(
        untimed["notes"].to_string().contains("have no time"),
        "{untimed:#}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_thread_that_starts_before_the_call_that_made_it_leaves_the_count_incomplete() {
    // A thread is made by a call that comes before its first line. A first line before that call
    // means the clocks of the two logs disagree, which neither log shows on its own.
    let dir = work_dir("made-before");
    let make = "1796134001.000100 clone(child_stack=NULL, flags=CLONE_CHILD_CLEARTID|CLONE_CHILD_SETTID|SIGCHLD, child_tidptr=0x7f0000000000) = 301 <0.000050>";
    let exit = "1796134001.000300 +++ exited with 0 +++";
    for prefix in ["ok", "wrong"] {
        std::fs::write(
            dir.join(format!("{prefix}.300")),
            format!("{make}\n{exit}\n"),
        )
        .expect("write log");
    }
    // The first line of the thread comes after the call that made it.
    std::fs::write(
        dir.join("ok.301"),
        "1796134001.000200 getpid() = 301 <0.000001>\n1796134001.000210 +++ exited with 0 +++\n",
    )
    .expect("write log");
    // The first line of the thread comes before the call that made it.
    std::fs::write(
        dir.join("wrong.301"),
        "1796134001.000050 getpid() = 301 <0.000001>\n1796134001.000060 +++ exited with 0 +++\n",
    )
    .expect("write log");
    let report_of = |prefix: &str| {
        json_of(
            damsel()
                .args(["observe", "trace", "--format", "json", "--import"])
                .arg(dir.join(prefix)),
        )
    };
    let ok = report_of("ok");
    assert_eq!(ok["alarms_incomplete"], false, "{ok:#}");
    let wrong = report_of("wrong");
    assert_eq!(wrong["alarms_incomplete"], true, "{wrong:#}");
    assert!(
        wrong["notes"]
            .to_string()
            .contains("before the call that created"),
        "{wrong:#}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_thread_that_went_on_by_execve_does_not_leave_the_count_of_alarms_incomplete() {
    // A thread that is not the first ran `execve`: its log has no line
    // for an exit, and nothing is missing.
    let dir = work_dir("exec-thread");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../damsel-observe/tests/fixtures/strace-6.8/exec-thread");
    // The thread's own call comes after the clone3 that made it (.038189) and before its execve
    // (.038463): a thread makes no call before it exists.
    for (name, before) in [
        ("t.32684", ""),
        ("t.32685", "1796155309.038200 getpid() = 32684 <0.000001>\n"),
    ] {
        let recorded = std::fs::read_to_string(fixture.join(name)).expect("fixture");
        std::fs::write(dir.join(name), format!("{before}{recorded}")).expect("write log");
    }
    let report = json_of(
        damsel()
            .args(["observe", "trace", "--format", "json", "--import"])
            .arg(dir.join("t")),
    );
    assert_eq!(report["threads"].as_array().map(Vec::len), Some(2));
    assert_eq!(report["alarms_incomplete"], false, "{report:#}");
    assert!(
        !report["notes"].to_string().contains("no end in the logs"),
        "{report:#}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn imported_logs_are_followed_in_the_page_size_given() {
    // A log does not say how large a page was where it was recorded.
    // With pages of 64 KiB, unmapping one byte unmaps the page: what is
    // mapped in its place was never writable.
    let dir = work_dir("page-size");
    let a = "0x7f0000000000";
    std::fs::write(
        dir.join("trace.300"),
        format!(
            "1796134001.000000 mmap(NULL, 65536, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = {a} <0.000001>\n\
             1796134001.000001 munmap({a}, 1) = 0 <0.000001>\n\
             1796134001.000002 mmap({a}, 1, PROT_READ, MAP_PRIVATE|MAP_FIXED|MAP_ANONYMOUS, -1, 0) = {a} <0.000001>\n\
             1796134001.000003 mprotect({a}, 65536, PROT_READ|PROT_EXEC) = 0 <0.000001>\n\
             1796134001.000004 +++ exited with 0 +++\n"
        ),
    )
    .expect("write log");
    let report_of = |more: &[&str]| {
        json_of(
            damsel()
                .args(["observe", "trace", "--format", "json", "--import"])
                .arg(dir.join("trace"))
                .args(more),
        )
    };
    let small = report_of(&[]);
    assert_eq!(small["page_size"], 4096, "{small:#}");
    assert_eq!(
        small["alarms"][0]["kinds"],
        serde_json::json!(["writable_to_executable", "executable_without_file"])
    );
    let large = report_of(&["--page-size", "65536"]);
    assert_eq!(large["page_size"], 65536, "{large:#}");
    assert_eq!(
        large["alarms"][0]["kinds"],
        serde_json::json!(["executable_without_file"])
    );
    // The text says so when pages are not of 4 KiB.
    let text = damsel()
        .args(["observe", "trace", "--page-size", "65536", "--import"])
        .arg(dir.join("trace"))
        .output()
        .expect("run damsel-cli");
    let text = String::from_utf8(text.stdout).expect("utf-8 text");
    assert!(
        text.contains("memory is followed in pages of 65536 bytes"),
        "{text}"
    );

    // Only the sizes a supported kernel has, and only for saved logs: a
    // run is followed in the pages of this kernel.
    for wrong in [
        &["--page-size", "5000", "--import", "x"][..],
        &["--page-size", "4096", "--", "/bin/true"][..],
    ] {
        let output = damsel()
            .args(["observe", "trace"])
            .args(wrong)
            .output()
            .expect("run damsel-cli");
        assert_eq!(output.status.code(), Some(2), "{wrong:?}: {output:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn an_alarm_for_what_another_mapping_of_shared_memory_did_says_so() {
    // A file mapped shared and executable, a second mapping of it made
    // writable: the pages are written through one while they run
    // through the other.
    let dir = work_dir("shared");
    std::fs::write(
        dir.join("trace.300"),
        "1796134001.000000 mmap(NULL, 8192, PROT_READ|PROT_EXEC, MAP_SHARED, 3</tmp/f>, 0) = 0x7f0000000000 <0.000001>\n\
         1796134001.000001 mremap(0x7f0000000000, 0, 8192, MREMAP_MAYMOVE) = 0x7f0000800000 <0.000001>\n\
         1796134001.000002 mprotect(0x7f0000800000, 8192, PROT_READ|PROT_WRITE) = 0 <0.000001>\n\
         1796134001.000003 +++ exited with 0 +++\n",
    )
    .expect("write log");
    let output = damsel()
        .args(["observe", "trace", "--import"])
        .arg(dir.join("trace"))
        .output()
        .expect("run damsel-cli");
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).expect("utf-8 text");
    assert!(text.contains("\nalarms: 1\n"), "{text}");
    assert!(
        text.contains(
            "  writable_and_executable  event 2  +0.000002  thread 300\n    0x7f0000800000-0x7f0000802000  rw- (was r-x)  /tmp/f\n    shared memory: it was writable, or executable, through a mapping of it at some time, this one or another\n    mapped by event 1\n"
        ),
        "{text}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn an_alarm_for_a_call_that_failed_part_way_says_that_it_failed() {
    // Two pages read-write, the second unmapped, one `mprotect` over
    // both: the kernel makes the first page executable and fails at the
    // hole.
    let dir = work_dir("failed-call");
    std::fs::write(
        dir.join("trace.300"),
        "1796134001.000000 mmap(NULL, 8192, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = 0x7f0000000000 <0.000001>\n\
         1796134001.000001 munmap(0x7f0000001000, 4096) = 0 <0.000001>\n\
         1796134001.000002 mprotect(0x7f0000000000, 8192, PROT_READ|PROT_EXEC) = -1 ENOMEM (Cannot allocate memory) <0.000001>\n\
         1796134001.000003 +++ exited with 0 +++\n",
    )
    .expect("write log");
    let report = json_of(
        damsel()
            .args(["observe", "trace", "--import"])
            .arg(dir.join("trace"))
            .args(["--format", "json"]),
    );
    assert_eq!(report["alarms"][0]["call_failed"], "ENOMEM", "{report:#}");
    assert_eq!(report["alarms"][0]["length"], 4096);
    assert_eq!(report["replay_stopped_at"], Value::Null);
    assert_eq!(report["alarms_incomplete"], false);

    let output = damsel()
        .args(["observe", "trace", "--import"])
        .arg(dir.join("trace"))
        .output()
        .expect("run damsel-cli");
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).expect("utf-8 text");
    assert!(text.contains("\nalarms: 1\n"), "{text}");
    assert!(
        text.contains(
            "    the call failed (ENOMEM): the kernel changes pages up to the place it fails at"
        ),
        "{text}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn the_count_of_alarms_says_when_memory_was_not_followed_to_the_end() {
    // 3,000 pages side by side that never become one range, and 3,000
    // calls over all of them: more than is followed for a log of this
    // size. The line with the count says so, where it is read.
    let dir = work_dir("stopped");
    let mut log = String::new();
    for page in 0..3_000u64 {
        let protection = if page % 2 == 0 {
            "PROT_READ|PROT_WRITE"
        } else {
            "PROT_READ"
        };
        let address = 0x7f00_0000_0000u64 + page * 0x1000;
        log.push_str(&format!(
            "1796134001.{page:06} mmap({address:#x}, 4096, {protection}, MAP_PRIVATE|MAP_FIXED|MAP_ANONYMOUS, -1, 0) = {address:#x}\n"
        ));
    }
    for call in 0..3_000u64 {
        let protection = if call % 2 == 0 {
            "PROT_READ"
        } else {
            "PROT_NONE"
        };
        log.push_str(&format!(
            "1796134002.{call:06} mprotect(0x7f0000000000, {}, {protection}) = 0\n",
            3_000 * 4096
        ));
    }
    log.push_str(
        "1796134003.000000 mmap(NULL, 4096, PROT_READ|PROT_WRITE|PROT_EXEC, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = 0x7e0000000000\n",
    );
    std::fs::write(dir.join("trace.400"), log).expect("write log");
    let output = damsel()
        .args(["observe", "trace", "--import"])
        .arg(dir.join("trace"))
        .output()
        .expect("run damsel-cli");
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).expect("utf-8 text");
    let line = text
        .lines()
        .find(|line| line.starts_with("alarms: "))
        .unwrap_or_else(|| panic!("no alarms line:\n{}", &text[..text.len().min(2_000)]));
    // The mapping that is writable and executable at once is still
    // reported.
    assert!(
        line.starts_with("alarms: 1 (incomplete: memory was followed up to event "),
        "{line}"
    );
    assert!(text.contains("  writable_and_executable, executable_without_file  event 6000"));
}

#[cfg(target_os = "linux")]
#[test]
fn a_syscall_class_that_is_not_one_is_refused_before_anything_runs() {
    let dir = work_dir("classes");
    let marker = dir.join("ran");
    let output = damsel()
        .args(["observe", "trace", "--syscalls", "memory,!mmap", "--"])
        .arg("/bin/sh")
        .arg("-c")
        .arg(format!("touch {}", marker.display()))
        .output()
        .expect("run damsel-cli");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid_args"));
    assert!(!marker.exists(), "the program ran");
}

#[cfg(not(target_os = "linux"))]
#[test]
fn the_command_is_a_typed_error_where_tracing_is_not_supported() {
    let dir = work_dir("unsupported");
    std::fs::write(
        dir.join("trace.200"),
        "1796134001.000000 getpid() = 200 <0.000001>\n",
    )
    .expect("write log");
    let error = error_of(
        damsel()
            .args(["observe", "trace", "--import"])
            .arg(dir.join("trace"))
            .args(["--format", "json"]),
        1,
    );
    assert!(
        error.to_string().contains("unsupported_platform"),
        "{error}"
    );
    let error = error_of(
        damsel().args([
            "observe", "trace", "--format", "json", "--", "/bin/sh", "-c", "true",
        ]),
        1,
    );
    assert!(
        error.to_string().contains("unsupported_platform"),
        "{error}"
    );
}

#[test]
fn a_run_needs_a_program_or_an_import() {
    damsel()
        .args(["observe", "trace"])
        .assert()
        .failure()
        .code(2);
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod run {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// Where the text segment is in the file, and where it is meant to
    /// be.
    const TEXT_OFFSET: u64 = 0x1000;
    const TEXT: u64 = 0x11000;
    /// Static address of `unpack_here`.
    const UNPACK_HERE: u64 = TEXT + 0x20;

    #[cfg(target_arch = "x86_64")]
    mod machine {
        /// `EM_X86_64`.
        pub const ELF_MACHINE: u16 = 62;
        /// The instruction after the `syscall` of `mprotect`, from the
        /// start of `unpack_here`.
        pub const FLIP_RETURN: u64 = 0x3a;

        pub fn start() -> Vec<u8> {
            let mut code = vec![
                0xe8, 0x1b, 0x00, 0x00, 0x00, // call unpack_here
                0x31, 0xff, // xor edi, edi
                0xb8, 0xe7, 0x00, 0x00, 0x00, // mov eax, 231 (exit_group)
                0x0f, 0x05, // syscall
                0x0f, 0x0b, // ud2
            ];
            code.resize(0x20, 0xcc);
            code
        }

        pub fn unpack_here() -> Vec<u8> {
            vec![
                0x31, 0xff, // xor edi, edi
                0xbe, 0x00, 0x10, 0x00, 0x00, // mov esi, 4096
                0xba, 0x03, 0x00, 0x00, 0x00, // mov edx, PROT_READ|PROT_WRITE
                0x41, 0xba, 0x22, 0x00, 0x00, 0x00, // mov r10d, MAP_PRIVATE|MAP_ANONYMOUS
                0x49, 0xc7, 0xc0, 0xff, 0xff, 0xff, 0xff, // mov r8, -1
                0x45, 0x31, 0xc9, // xor r9d, r9d
                0xb8, 0x09, 0x00, 0x00, 0x00, // mov eax, 9 (mmap)
                0x0f, 0x05, // syscall
                0xc6, 0x00, 0xc3, // mov byte [rax], 0xc3
                0x48, 0x89, 0xc7, // mov rdi, rax
                0xbe, 0x00, 0x10, 0x00, 0x00, // mov esi, 4096
                0xba, 0x05, 0x00, 0x00, 0x00, // mov edx, PROT_READ|PROT_EXEC
                0xb8, 0x0a, 0x00, 0x00, 0x00, // mov eax, 10 (mprotect)
                0x0f, 0x05, // syscall
                0xc3, // ret
            ]
        }
    }

    #[cfg(target_arch = "aarch64")]
    mod machine {
        /// `EM_AARCH64`.
        pub const ELF_MACHINE: u16 = 183;
        /// The instruction after the `svc` of `mprotect`, from the start
        /// of `unpack_here`.
        pub const FLIP_RETURN: u64 = 0x34;

        fn words(words: &[u32]) -> Vec<u8> {
            words.iter().flat_map(|word| word.to_le_bytes()).collect()
        }

        pub fn start() -> Vec<u8> {
            words(&[
                0x9400_0008, // bl unpack_here
                0xd280_0000, // mov x0, #0
                0xd280_0bc8, // mov x8, #94 (exit_group)
                0xd400_0001, // svc #0
                0xd420_0000, // brk #0
                0xd420_0000,
                0xd420_0000,
                0xd420_0000,
            ])
        }

        pub fn unpack_here() -> Vec<u8> {
            words(&[
                0xd280_0000, // mov x0, #0
                0xd282_0001, // mov x1, #4096
                0xd280_0062, // mov x2, #3 (PROT_READ|PROT_WRITE)
                0xd280_0443, // mov x3, #0x22 (MAP_PRIVATE|MAP_ANONYMOUS)
                0x9280_0004, // mov x4, #-1
                0xd280_0005, // mov x5, #0
                0xd280_1bc8, // mov x8, #222 (mmap)
                0xd400_0001, // svc #0
                0x3900_001f, // strb wzr, [x0]
                0xd282_0001, // mov x1, #4096
                0xd280_00a2, // mov x2, #5 (PROT_READ|PROT_EXEC)
                0xd280_1c48, // mov x8, #226 (mprotect)
                0xd400_0001, // svc #0
                0xd65f_03c0, // ret
            ])
        }
    }

    use machine::{ELF_MACHINE, FLIP_RETURN};

    fn u16le(out: &mut Vec<u8>, value: u16) {
        out.extend_from_slice(&value.to_le_bytes());
    }
    fn u32le(out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&value.to_le_bytes());
    }
    fn u64le(out: &mut Vec<u8>, value: u64) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    /// The test program. Two `PT_LOAD` segments: the headers (read only,
    /// file offset 0, address 0) and the code (read and execute, file
    /// offset 0x1000, address 0x11000). Sections: `.text`, `.symtab`,
    /// `.strtab`, `.shstrtab`.
    fn program() -> Vec<u8> {
        let start = machine::start();
        let unpack = machine::unpack_here();
        assert_eq!(TEXT + start.len() as u64, UNPACK_HERE);
        let code_len = (start.len() + unpack.len()) as u64;

        let strtab = b"\0_start\0unpack_here\0";
        // (name, info, section, value, size)
        let symbols: [(u32, u8, u16, u64, u64); 3] = [
            (0, 0, 0, 0, 0),
            (1, 0x12, 1, TEXT, start.len() as u64),
            (8, 0x12, 1, UNPACK_HERE, unpack.len() as u64),
        ];
        let mut symtab = Vec::new();
        for (name, info, section, value, size) in symbols {
            u32le(&mut symtab, name);
            symtab.push(info);
            symtab.push(0);
            u16le(&mut symtab, section);
            u64le(&mut symtab, value);
            u64le(&mut symtab, size);
        }
        let shstrtab = b"\0.text\0.symtab\0.strtab\0.shstrtab\0";

        let mut file = vec![0u8; TEXT_OFFSET as usize];
        file.extend_from_slice(&start);
        file.extend_from_slice(&unpack);
        while !file.len().is_multiple_of(8) {
            file.push(0);
        }
        let symtab_at = file.len() as u64;
        file.extend_from_slice(&symtab);
        let strtab_at = file.len() as u64;
        file.extend_from_slice(strtab);
        let shstrtab_at = file.len() as u64;
        file.extend_from_slice(shstrtab);
        while !file.len().is_multiple_of(8) {
            file.push(0);
        }
        let sections_at = file.len() as u64;

        // (name, type, flags, address, offset, size, link, info, align, entry size)
        type Section = (u32, u32, u64, u64, u64, u64, u32, u32, u64, u64);
        let sections: [Section; 5] = [
            (0, 0, 0, 0, 0, 0, 0, 0, 0, 0),
            (1, 1, 6, TEXT, TEXT_OFFSET, code_len, 0, 0, 16, 0),
            (7, 2, 0, 0, symtab_at, symtab.len() as u64, 3, 1, 8, 24),
            (15, 3, 0, 0, strtab_at, strtab.len() as u64, 0, 0, 1, 0),
            (23, 3, 0, 0, shstrtab_at, shstrtab.len() as u64, 0, 0, 1, 0),
        ];
        for (name, kind, flags, address, offset, size, link, info, align, entry) in sections {
            u32le(&mut file, name);
            u32le(&mut file, kind);
            u64le(&mut file, flags);
            u64le(&mut file, address);
            u64le(&mut file, offset);
            u64le(&mut file, size);
            u32le(&mut file, link);
            u32le(&mut file, info);
            u64le(&mut file, align);
            u64le(&mut file, entry);
        }

        const HEADER: u64 = 64;
        const PROGRAM_HEADER: u64 = 56;
        let mut header = b"\x7fELF".to_vec();
        header.extend_from_slice(&[2, 1, 1, 0]);
        header.extend_from_slice(&[0; 8]);
        u16le(&mut header, 3); // ET_DYN
        u16le(&mut header, ELF_MACHINE);
        u32le(&mut header, 1);
        u64le(&mut header, TEXT); // entry
        u64le(&mut header, HEADER);
        u64le(&mut header, sections_at);
        u32le(&mut header, 0);
        u16le(&mut header, HEADER as u16);
        u16le(&mut header, PROGRAM_HEADER as u16);
        u16le(&mut header, 2);
        u16le(&mut header, 64);
        u16le(&mut header, sections.len() as u16);
        u16le(&mut header, sections.len() as u16 - 1);
        assert_eq!(header.len() as u64, HEADER);

        let headers_len = HEADER + 2 * PROGRAM_HEADER;
        // (flags, offset, address, size)
        for (flags, offset, address, size) in [
            (4u32, 0u64, 0u64, headers_len),
            (5, TEXT_OFFSET, TEXT, code_len),
        ] {
            u32le(&mut header, 1); // PT_LOAD
            u32le(&mut header, flags);
            u64le(&mut header, offset);
            u64le(&mut header, address);
            u64le(&mut header, address);
            u64le(&mut header, size);
            u64le(&mut header, size);
            u64le(&mut header, 0x1000);
        }
        file[..header.len()].copy_from_slice(&header);
        file
    }

    /// Write the test program, and wait before it is run: a frame is
    /// not placed in a file that changed less than a tick of the clock
    /// (10 ms) before the call, and a test that runs the program at once
    /// would now and then be inside that tick.
    fn write_program(path: &Path) {
        std::fs::write(path, program()).expect("write the test program");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .expect("make the test program executable");
        std::thread::sleep(std::time::Duration::from_millis(30));
    }

    /// The real `strace` on PATH, and whether it prints stacks. In CI a
    /// missing strace fails the test: the job installs it.
    fn strace() -> Option<(PathBuf, bool)> {
        let found = std::env::var_os("PATH").and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join("strace"))
                .find(|candidate| {
                    std::fs::metadata(candidate)
                        .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
                })
        });
        let Some(found) = found else {
            assert!(
                std::env::var_os("CI").is_none(),
                "strace is not on PATH; CI installs strace for these tests"
            );
            eprintln!("skipped: strace is not on PATH");
            return None;
        };
        let version = std::process::Command::new(&found)
            .arg("-V")
            .output()
            .expect("run strace -V");
        let stacks = String::from_utf8_lossy(&version.stdout).contains("stack-trace=");
        Some((found, stacks))
    }

    /// Whether strace is here and prints stacks. A strace built without
    /// stack support cannot show a caller, in CI or anywhere else, so
    /// the tests of callers are skipped on it with a message.
    fn strace_with_stacks() -> bool {
        match strace() {
            Some((_, true)) => true,
            Some((path, false)) => {
                eprintln!(
                    "skipped: {} was built without stack support",
                    path.display()
                );
                false
            }
            None => false,
        }
    }

    fn trace(program: &Path, more: &[&std::ffi::OsStr]) -> Value {
        json_of(
            damsel()
                .args(["observe", "trace", "--format", "json"])
                .args(more)
                .arg("--")
                .arg(program),
        )
    }

    fn hex(value: u64) -> String {
        format!("{value:#x}")
    }

    /// The alarm of the flip, and the frame that stands for its caller.
    fn flip(report: &Value) -> (&Value, &Value) {
        let alarms = report["alarms"].as_array().expect("alarms");
        assert_eq!(alarms.len(), 1, "{report:#}");
        let alarm = &alarms[0];
        let event = &report["events"][alarm["event"].as_u64().expect("event") as usize];
        assert_eq!(event["name"], "mprotect", "{event:#}");
        let caller = &event["frames"][event["caller"].as_u64().expect("caller") as usize];
        (alarm, caller)
    }

    /// The function a frame is in: the frame names it by its place in
    /// the report's `functions`.
    fn function_of<'a>(report: &'a Value, frame: &Value) -> &'a Value {
        let index = frame["function"]
            .as_u64()
            .unwrap_or_else(|| panic!("no function: {frame:#}"));
        &report["functions"][index as usize]
    }

    #[test]
    fn a_flip_is_reported_with_the_function_and_static_address_that_made_it() {
        let _alone = alone();
        if !strace_with_stacks() {
            return;
        }
        let dir = work_dir("flip");
        let program = dir.join("unpacker");
        write_program(&program);

        let report = trace(&program, &[]);
        assert_eq!(report["command"], "observe trace");
        assert_eq!(report["run"]["exit_status"], 0, "{report:#}");
        assert_eq!(report["run"]["stacks"], true);
        let (alarm, caller) = flip(&report);
        assert_eq!(
            alarm["kinds"],
            serde_json::json!(["writable_to_executable", "executable_without_file"])
        );
        assert_eq!(alarm["before"], "rw-");
        assert_eq!(alarm["protection"], "r-x");

        let flip_return = UNPACK_HERE + FLIP_RETURN;
        assert_eq!(caller["module"], program.to_str().expect("utf-8 path"));
        // strace printed the file offset; the static address is
        // 0x10000 further on.
        assert_eq!(caller["value"], hex(flip_return - TEXT + TEXT_OFFSET));
        assert_eq!(caller["static_address"], hex(flip_return), "{caller:#}");
        // The function is held once in `functions`; the frame is
        // FLIP_RETURN bytes into it.
        let function = function_of(&report, caller);
        assert_eq!(function["name"], "unpack_here");
        assert_eq!(function["address"], hex(UNPACK_HERE));
        assert_eq!(function["source"], "elf_symbols");

        let text = damsel()
            .args(["observe", "trace", "--"])
            .arg(&program)
            .output()
            .expect("run damsel-cli");
        let text = String::from_utf8_lossy(&text.stdout);
        assert!(text.contains("writable_to_executable"), "{text}");
        assert!(
            text.contains(&format!(
                "by unpack_here+{FLIP_RETURN:#x} in unpacker ({flip_return:#x}) [elf symbols]"
            )),
            "{text}"
        );
    }

    #[test]
    fn the_report_says_that_files_are_taken_by_path_and_not_proved_to_be_the_ones_that_ran() {
        let _alone = alone();
        if !strace_with_stacks() {
            return;
        }
        let dir = work_dir("unverified");
        let program = dir.join("unpacker");
        write_program(&program);

        let report = trace(&program, &[]);
        let modules = report["modules"].as_array().expect("modules");
        let read: Vec<&Value> = modules
            .iter()
            .filter(|module| module["state"] == "read")
            .collect();
        assert!(!read.is_empty(), "{report:#}");
        assert!(
            read.iter().all(|module| module["identity"] == "unverified"),
            "{report:#}"
        );

        let text = damsel()
            .args(["observe", "trace", "--"])
            .arg(&program)
            .output()
            .expect("run damsel-cli");
        let text = String::from_utf8_lossy(&text.stdout);
        assert!(
            text.contains("frames are placed by path, in the files as they are now"),
            "{text}"
        );
    }

    #[test]
    fn a_trace_that_strace_did_not_finish_says_that_it_ends_early() {
        let _alone = alone();
        if strace().is_none() {
            return;
        }
        // The program kills its tracer: the logs stop with no line for
        // the end of the program.
        let report = json_of(
            damsel()
                .args(["observe", "trace", "--format", "json", "--"])
                .args(["/bin/sh", "-c", "kill -9 $PPID; sleep 0.2"]),
        );
        assert_eq!(report["run"]["exit_status"], Value::Null, "{report:#}");
        let notes = report["notes"].to_string();
        assert!(
            notes.contains("have no end in the logs: strace stopped before the program did"),
            "{notes}"
        );
        // What the program did after strace stopped is not in the logs.
        assert_eq!(report["alarms_incomplete"], true, "{report:#}");

        // A run that strace saw to its end says nothing of the kind.
        let report = json_of(
            damsel()
                .args(["observe", "trace", "--format", "json", "--"])
                .args(["/bin/sh", "-c", "exit 3"]),
        );
        assert_eq!(report["run"]["exit_status"], 3, "{report:#}");
        assert!(
            !report["notes"].to_string().contains("no end in the logs"),
            "{report:#}"
        );
        assert_eq!(report["alarms_incomplete"], false, "{report:#}");
    }

    #[test]
    fn a_strace_without_stack_support_still_reports_the_flip_and_says_so() {
        let _alone = alone();
        let Some((real, _)) = strace() else {
            return;
        };
        let dir = work_dir("no-stacks");
        let program = dir.join("unpacker");
        write_program(&program);

        // A stand-in first on PATH: it answers `-V` as a strace built
        // without stack support does and is the real strace otherwise.
        let stand_in = dir.join("bin");
        std::fs::create_dir(&stand_in).expect("create the stand-in directory");
        std::fs::write(
            stand_in.join("strace"),
            format!(
                "#!/bin/sh\nif [ \"$1\" = -V ]; then\n  echo 'strace -- version 6.8'\n  echo 'Optional features enabled: (none)'\n  exit 0\nfi\nexec '{}' \"$@\"\n",
                real.display()
            ),
        )
        .expect("write the stand-in");
        set_mode(&stand_in.join("strace"), 0o755);
        let mut path = vec![stand_in];
        path.extend(std::env::split_paths(
            &std::env::var_os("PATH").expect("PATH"),
        ));
        let path = std::env::join_paths(path).expect("PATH with the stand-in");

        let report = json_of(
            damsel()
                .env("PATH", &path)
                .args(["observe", "trace", "--format", "json", "--"])
                .arg(&program),
        );
        assert_eq!(report["run"]["exit_status"], 0, "{report:#}");
        assert_eq!(report["run"]["stacks"], false);
        let alarms = report["alarms"].as_array().expect("alarms");
        assert_eq!(alarms.len(), 1, "{report:#}");
        assert_eq!(
            alarms[0]["kinds"],
            serde_json::json!(["writable_to_executable", "executable_without_file"])
        );
        assert_eq!(alarms[0]["before"], "rw-");
        assert_eq!(alarms[0]["protection"], "r-x");
        let event = &report["events"][alarms[0]["event"].as_u64().expect("event") as usize];
        assert_eq!(event["name"], "mprotect", "{event:#}");
        assert_eq!(event["caller"], Value::Null, "{event:#}");
        for event in report["events"].as_array().expect("events") {
            assert!(
                event["frames"].as_array().is_none_or(Vec::is_empty),
                "{event:#}"
            );
        }
        let notes = report["notes"].as_array().expect("notes");
        assert!(
            notes.iter().any(|note| note
                .as_str()
                .is_some_and(|note| note.contains("built without stack support"))),
            "{notes:?}"
        );

        let text = damsel()
            .env("PATH", &path)
            .args(["observe", "trace", "--"])
            .arg(&program)
            .output()
            .expect("run damsel-cli");
        let text = String::from_utf8_lossy(&text.stdout);
        assert!(text.contains("writable_to_executable"), "{text}");
        assert!(text.contains("built without stack support"), "{text}");
        assert!(!text.contains("unpack_here"), "{text}");
    }

    #[test]
    fn the_project_beside_the_program_names_the_function_the_analyst_renamed() {
        let _alone = alone();
        if !strace_with_stacks() {
            return;
        }
        let dir = work_dir("project");
        let program = dir.join("unpacker");
        write_program(&program);
        damsel().arg("analyze").arg(&program).assert().success();
        set_mode(&dir.join("unpacker.damsel"), 0o755);
        damsel()
            .arg("annotate")
            .arg(dir.join("unpacker.damsel"))
            .args(["--function", "unpack_here", "--rename", "decrypt_stage_two"])
            .assert()
            .success();

        let report = trace(&program, &[]);
        let (_, caller) = flip(&report);
        let function = function_of(&report, caller);
        assert_eq!(function["name"], "decrypt_stage_two", "{caller:#}");
        assert_eq!(function["source"], "project");
        assert_eq!(function["address"], hex(UNPACK_HERE));
        // No function is left in the list that no frame is in.
        assert!(
            report["functions"]
                .as_array()
                .expect("functions")
                .iter()
                .all(|function| function["name"] != "unpack_here"),
            "{:#}",
            report["functions"]
        );
        let module = report["modules"]
            .as_array()
            .expect("modules")
            .iter()
            .find(|module| module["path"] == program.to_str().expect("utf-8 path"))
            .expect("the program's module");
        assert_eq!(module["project"]["used"], true);
        assert_eq!(module["project"]["identity"], "unverified");
    }

    #[test]
    fn a_project_in_a_directory_others_can_write_is_not_taken_unnamed() {
        let _alone = alone();
        if !strace_with_stacks() {
            return;
        }
        let dir = work_dir("open-dir");
        let program = dir.join("unpacker");
        write_program(&program);
        damsel().arg("analyze").arg(&program).assert().success();
        set_mode(&dir.join("unpacker.damsel"), 0o755);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777))
            .expect("open the directory to everyone");

        let report = trace(&program, &[]);
        let (_, caller) = flip(&report);
        assert_eq!(
            function_of(&report, caller)["source"],
            "elf_symbols",
            "{caller:#}"
        );
        let module = report["modules"]
            .as_array()
            .expect("modules")
            .iter()
            .find(|module| module["path"] == program.to_str().expect("utf-8 path"))
            .expect("the program's module");
        assert_eq!(module["project"]["used"], false, "{module:#}");
        assert!(
            module["project"]["detail"]
                .as_str()
                .expect("detail")
                .contains("another user can change"),
            "{module:#}"
        );
    }

    #[test]
    fn kept_logs_read_back_the_same_until_the_program_file_changes() {
        let _alone = alone();
        if !strace_with_stacks() {
            return;
        }
        let dir = work_dir("keep");
        let program = dir.join("unpacker");
        write_program(&program);
        let logs = dir.join("logs");
        let report = trace(
            &program,
            &[std::ffi::OsStr::new("--keep"), logs.as_os_str()],
        );
        assert_eq!(report["run"]["logs"], logs.to_str().expect("utf-8 path"));

        let imported = json_of(
            damsel()
                .args(["observe", "trace", "--format", "json", "--import"])
                .arg(logs.join("trace")),
        );
        let (_, caller) = flip(&imported);
        assert_eq!(caller["static_address"], hex(UNPACK_HERE + FLIP_RETURN));

        // Another file at the path now: the same bytes, written again.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::remove_file(&program).expect("remove the program");
        write_program(&program);
        let imported = json_of(
            damsel()
                .args(["observe", "trace", "--format", "json", "--import"])
                .arg(logs.join("trace")),
        );
        let (_, caller) = flip(&imported);
        assert_eq!(caller["static_address"], Value::Null, "{caller:#}");
        assert_eq!(caller["unresolved"]["reason"], "file_changed");

        // The logs are not written over by another run.
        let refused = damsel()
            .args(["observe", "trace", "--keep"])
            .arg(&logs)
            .arg("--")
            .arg(&program)
            .output()
            .expect("run damsel-cli");
        assert_eq!(refused.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&refused.stderr).contains("trace_unwritable"));
    }
}
