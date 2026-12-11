//! `damsel observe trace`: how a run ends, what `--keep` takes, and the
//! reading of logs and modules (issue 386, points 2 to 7, 13 and 14).
//!
//! The run tests need the real `strace`; where it is missing they are
//! skipped with a message, except in CI, where they fail: the job
//! installs it.

#![cfg(target_os = "linux")]

use assert_cmd::Command;
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn work_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damsel-observe-followups-{name}-{}-{nanos}-{}",
        std::process::id(),
        DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create work dir");
    set_mode(&dir, 0o755);
    dir.canonicalize().expect("real path of the work dir")
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

fn strace_present() -> bool {
    let found = std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            std::fs::metadata(dir.join("strace"))
                .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
        })
    });
    if !found {
        assert!(
            std::env::var_os("CI").is_none(),
            "strace is not on PATH; CI installs strace for these tests"
        );
        eprintln!("skipped: strace is not on PATH");
    }
    found
}

fn report_of_import(prefix: &Path) -> Value {
    let output = damsel()
        .args(["observe", "trace", "--format", "json", "--import"])
        .arg(prefix)
        .output()
        .expect("run damsel-cli");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("JSON on stdout")
}

/// What a command printed, cut for a failure message.
fn shown(output: &std::process::Output) -> String {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    text.chars().take(600).collect()
}

fn logs_left(tmp: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(tmp)
        .expect("tmp")
        .flatten()
        .map(|entry| entry.path())
        .collect()
}

/// Run `sleep` under damsel, with the logs in `tmp`, send `signal` to
/// damsel alone (or to its whole process group, as a terminal does),
/// and return how it ended.
fn interrupted_run(
    name: &str,
    whole_group: bool,
) -> (Option<i32>, Option<i32>, Vec<PathBuf>, String) {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    let work = work_dir(name);
    let tmp = work.join("tmp");
    std::fs::create_dir(&tmp).expect("tmp");
    let pidfile = work.join("pid");
    let mut command = std::process::Command::new(assert_cmd::cargo::cargo_bin("damsel-cli"));
    command
        .env("TMPDIR", &tmp)
        .args([
            "observe", "trace", "--format", "json", "--", "/bin/sh", "-c",
        ])
        .arg("echo $$ > \"$1\"; exec sleep 60")
        .arg("sh")
        .arg(&pidfile)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if whole_group {
        command.process_group(0);
    }
    let mut child = command.spawn().expect("start damsel-cli");
    let started = Instant::now();
    // The program is running under strace once it has written its id,
    // and the log of strace is there.
    let ready = || {
        std::fs::read_to_string(&pidfile).is_ok_and(|text| text.ends_with('\n'))
            && logs_left(&tmp)
                .iter()
                .any(|dir| std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some()))
    };
    while !ready() {
        assert!(started.elapsed() < Duration::from_secs(20), "never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    let program: i32 = std::fs::read_to_string(&pidfile)
        .expect("pid")
        .trim()
        .parse()
        .expect("pid number");
    let target = child.id() as i32;
    // SAFETY: plain system call with ids of processes this test started.
    unsafe {
        libc::kill(if whole_group { -target } else { target }, libc::SIGINT);
    }
    let ended = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break Some(status);
        }
        if ended.elapsed() > Duration::from_secs(15) {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // The program is not ours to leave running.
    // SAFETY: as above.
    unsafe {
        libc::kill(program, libc::SIGKILL);
    }
    let output = child.wait_with_output().expect("output");
    let left = logs_left(&tmp);
    (
        status.and_then(|status| status.code()),
        status.and_then(|status| status.signal()),
        left,
        shown(&output),
    )
}

#[test]
fn an_interrupt_sent_to_damsel_alone_leaves_no_log_directory() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let (code, signal, left, text) = interrupted_run("int-alone", false);
    assert!(
        left.is_empty(),
        "left behind: {left:?} ({code:?} {signal:?}) {text}"
    );
    assert_eq!(signal, None, "ended by a signal: {text}");
    assert!(code.is_some_and(|code| code != 0), "{code:?} {text}");
    assert!(text.contains("interrupted"), "{text}");
}

#[test]
fn an_interrupt_from_the_terminal_leaves_no_log_directory() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let (code, signal, left, text) = interrupted_run("int-group", true);
    assert!(
        left.is_empty(),
        "left behind: {left:?} ({code:?} {signal:?}) {text}"
    );
    assert_eq!(signal, None, "ended by a signal: {text}");
    assert!(code.is_some_and(|code| code != 0), "{code:?} {text}");
}

#[test]
fn keep_refuses_a_directory_that_others_can_write() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    for mode in [0o777, 0o707, 0o772, 0o1777] {
        let work = work_dir("keep-open");
        let logs = work.join("logs");
        std::fs::create_dir(&logs).expect("logs");
        set_mode(&logs, mode);
        let marker = work.join("ran");
        let output = damsel()
            .args(["observe", "trace", "--format", "json", "--keep"])
            .arg(&logs)
            .args(["--", "/bin/sh", "-c"])
            .arg(format!("touch {}", marker.display()))
            .output()
            .expect("run damsel-cli");
        let text = shown(&output);
        assert_eq!(output.status.code(), Some(1), "{mode:o}: {text}");
        assert!(text.contains("trace_unwritable"), "{mode:o}: {text}");
        assert!(text.contains("others can write"), "{mode:o}: {text}");
        assert!(!marker.exists(), "{mode:o}: the program ran");
        assert!(
            std::fs::read_dir(&logs).expect("logs").next().is_none(),
            "{mode:o}: logs were written"
        );
    }
}

#[test]
fn keep_takes_a_directory_only_this_user_can_write() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("keep-ok");
    let logs = work.join("logs");
    std::fs::create_dir(&logs).expect("logs");
    set_mode(&logs, 0o755);
    let output = damsel()
        .args(["observe", "trace", "--format", "json", "--keep"])
        .arg(&logs)
        .args(["--", "/bin/true"])
        .output()
        .expect("run damsel-cli");
    assert!(output.status.success(), "{}", shown(&output));
    assert!(
        std::fs::read_dir(&logs)
            .expect("logs")
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().starts_with("trace.")),
        "no logs kept"
    );
}

#[test]
fn keep_refuses_a_name_that_strace_would_run_as_a_command() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    for lead in ["|", "!"] {
        let work = work_dir("keep-command");
        let name = format!("{lead}touch ran #");
        let output = damsel()
            .current_dir(&work)
            .args(["observe", "trace", "--format", "json", "--keep"])
            .arg(&name)
            .args(["--", "/bin/true"])
            .output()
            .expect("run damsel-cli");
        let text = shown(&output);
        assert_eq!(output.status.code(), Some(1), "{lead}: {text}");
        assert!(text.contains("trace_unwritable"), "{lead}: {text}");
        assert!(
            !work.join("ran").exists(),
            "{lead}: the name ran as a command"
        );
        assert!(!work.join(&name).exists(), "{lead}: a directory was made");
    }
}

/// A saved log with one call and one frame in `module`.
fn log_with_frame(dir: &Path, descriptor: &str, module: &str) -> Value {
    std::fs::write(
        dir.join("trace.1"),
        format!(
            "1900000000.000100 mmap(NULL, 4096, PROT_READ|PROT_EXEC, MAP_PRIVATE, {descriptor}, 0) = 0x7f0000001000 <0.000010>\n > {module}() [0x10]\n"
        ),
    )
    .expect("write log");
    report_of_import(&dir.join("trace"))
}

#[test]
fn a_file_in_a_directory_named_like_a_memfd_is_a_file() {
    let dir = work_dir("memfd-dir");
    let report = log_with_frame(&dir, "3</memfd:dir/lib.so>", "/memfd:dir/lib.so");
    let frame = &report["events"][0]["frames"][0];
    assert_ne!(
        frame["unresolved"]["reason"], "no_file",
        "taken for a memfd: {frame:#}"
    );
    let backings = report["backings"].to_string();
    assert!(backings.contains(r#""kind":"file""#), "{backings}");
    assert!(!backings.contains(r#""kind":"memfd""#), "{backings}");
    // A real memfd is shown with (deleted), and stays in memory only.
    let report = log_with_frame(&dir, "3</memfd:stage2>(deleted)", "/memfd:stage2 (deleted)");
    let frame = &report["events"][0]["frames"][0];
    assert_eq!(frame["unresolved"]["reason"], "no_file", "{frame:#}");
}

fn many_segments_elf(segments: u16) -> Vec<u8> {
    let mut file = b"\x7fELF".to_vec();
    file.extend_from_slice(&[2, 1, 1, 0]);
    file.extend_from_slice(&[0; 8]);
    file.extend_from_slice(&3u16.to_le_bytes()); // ET_DYN
    file.extend_from_slice(&62u16.to_le_bytes());
    file.extend_from_slice(&1u32.to_le_bytes());
    file.extend_from_slice(&0u64.to_le_bytes());
    file.extend_from_slice(&64u64.to_le_bytes());
    file.extend_from_slice(&0u64.to_le_bytes());
    file.extend_from_slice(&0u32.to_le_bytes());
    file.extend_from_slice(&64u16.to_le_bytes());
    file.extend_from_slice(&56u16.to_le_bytes());
    file.extend_from_slice(&segments.to_le_bytes());
    file.extend_from_slice(&64u16.to_le_bytes());
    file.extend_from_slice(&0u16.to_le_bytes());
    file.extend_from_slice(&0u16.to_le_bytes());
    for index in 0..u64::from(segments) {
        file.extend_from_slice(&1u32.to_le_bytes());
        file.extend_from_slice(&5u32.to_le_bytes());
        file.extend_from_slice(&(index * 0x20).to_le_bytes());
        file.extend_from_slice(&(index * 0x20).to_le_bytes());
        file.extend_from_slice(&(index * 0x20).to_le_bytes());
        file.extend_from_slice(&0x20u64.to_le_bytes());
        file.extend_from_slice(&0x20u64.to_le_bytes());
        file.extend_from_slice(&0x20u64.to_le_bytes());
    }
    file.resize(file.len().max(0x1_0000), 0);
    file
}

#[test]
fn a_file_with_too_many_loadable_segments_says_so_on_its_module_and_in_a_note() {
    let dir = work_dir("segments");
    let elf = dir.join("big.so");
    std::fs::write(&elf, many_segments_elf(1025)).expect("write elf");
    let report = log_with_frame(
        &dir,
        &format!("3<{}>", elf.display()),
        &elf.display().to_string(),
    );
    let frame = &report["events"][0]["frames"][0];
    assert_eq!(
        frame["unresolved"]["reason"], "too_many_segments",
        "{report:#}"
    );
    let module = &report["modules"][0];
    assert!(
        module["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("1,024")),
        "{module:#}"
    );
    assert!(
        report["notes"].to_string().contains("loadable segments"),
        "{:#}",
        report["notes"]
    );
    // A file with the most that is searched has none of it.
    std::fs::write(&elf, many_segments_elf(1024)).expect("write elf");
    let report = log_with_frame(
        &dir,
        &format!("3<{}>", elf.display()),
        &elf.display().to_string(),
    );
    assert!(
        !report["notes"].to_string().contains("loadable segments"),
        "{:#}",
        report["notes"]
    );
}

#[test]
fn several_threads_that_start_before_their_creators_are_named_in_the_note() {
    let dir = work_dir("made-before-many");
    let flags = "CLONE_CHILD_CLEARTID|CLONE_CHILD_SETTID|SIGCHLD, child_tidptr=0x7f0000000000";
    std::fs::write(
        dir.join("t.300"),
        format!(
            "1796134001.000100 clone(child_stack=NULL, flags={flags}) = 301 <0.000050>\n1796134001.000110 clone(child_stack=NULL, flags={flags}) = 302 <0.000050>\n1796134001.000300 +++ exited with 0 +++\n"
        ),
    )
    .expect("write log");
    for tid in [301, 302] {
        std::fs::write(
            dir.join(format!("t.{tid}")),
            format!(
                "1796134001.000050 getpid() = {tid} <0.000001>\n1796134001.000060 +++ exited with 0 +++\n"
            ),
        )
        .expect("write log");
    }
    let report = report_of_import(&dir.join("t"));
    assert_eq!(report["alarms_incomplete"], true, "{report:#}");
    let notes = report["notes"].to_string();
    assert!(
        notes.contains("2 threads start before the calls that created them"),
        "{notes}"
    );
    assert!(!notes.contains("before the call that created"), "{notes}");
}

#[test]
fn the_help_says_what_happens_at_a_mount_that_does_not_answer_and_at_the_limits() {
    let output = damsel()
        .args(["observe", "trace", "--help"])
        .output()
        .expect("run damsel-cli");
    let help = String::from_utf8_lossy(&output.stdout).replace('\n', " ");
    let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
    for wanted in [
        "mount that does not answer",
        "by thread id, not by time",
        "up to 2,097,152",
    ] {
        assert!(help.contains(wanted), "help lacks `{wanted}`");
    }
}

#[test]
fn saved_logs_from_a_libdw_strace_are_read_and_named_as_such() {
    let prefix = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../damsel-observe/tests/fixtures/strace-6.8/libdw/t");
    let output = damsel()
        .args([
            "observe",
            "trace",
            "--format",
            "json",
            "--unwinder",
            "libdw",
            "--import",
        ])
        .arg(&prefix)
        .output()
        .expect("run damsel-cli");
    assert!(output.status.success(), "{}", shown(&output));
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON on stdout");
    assert_eq!(report["run"]["unwinder"], "libdw", "{}", report["run"]);
    assert!(
        report["notes"]
            .to_string()
            .contains("unwinds stacks with libdw"),
        "{}",
        report["notes"]
    );
    // The line libdw ends a stack with is not a line that was not understood.
    assert_eq!(report["unknown_lines"], 0, "{}", report["notes"]);
    // Only for saved logs.
    let refused = damsel()
        .args(["observe", "trace", "--unwinder", "libdw", "--", "/bin/true"])
        .output()
        .expect("run damsel-cli");
    assert_eq!(refused.status.code(), Some(2), "{}", shown(&refused));
}

/// A saved log of a memfd that is mapped executable, the descriptor as
/// strace printed it.
fn memfd_run(dir: &Path, descriptor: &str) -> Value {
    std::fs::write(
        dir.join("trace.1"),
        format!(
            "1900000000.000100 memfd_create(\"stage2\", 0) = 3</memfd:stage2 (deleted)> <0.000010>\n1900000000.000200 mmap(NULL, 4096, PROT_READ|PROT_EXEC, MAP_PRIVATE, {descriptor}, 0) = 0x7f0000001000 <0.000010>\n"
        ),
    )
    .expect("write log");
    report_of_import(&dir.join("trace"))
}

#[test]
fn a_memfd_is_one_in_the_form_strace_before_5_19_printed() {
    // strace before 5.19 prints the mark inside the brackets, from 5.19
    // it is after them; both are a memfd and both raise the alarm.
    for (name, descriptor) in [
        ("memfd-new", "3</memfd:stage2>(deleted)"),
        ("memfd-old", "3</memfd:stage2 (deleted)>"),
    ] {
        let dir = work_dir(name);
        let report = memfd_run(&dir, descriptor);
        let alarms = report["alarms"].to_string();
        assert!(
            alarms.contains("executable_without_file"),
            "{name}: no alarm: {alarms}"
        );
        let backings = report["backings"].to_string();
        assert!(backings.contains(r#""kind":"memfd""#), "{name}: {backings}");
        assert!(!backings.contains(r#""kind":"file""#), "{name}: {backings}");
    }
}
