//! `damsel observe trace`: how a run ends, what `--keep` takes, and the
//! reading of logs and modules (issue 386, points 2 to 7, 13 and 14).
//!
//! The run tests need the real `strace`; where it is missing they are
//! skipped with a message, except in CI, where they fail: the job
//! installs it.

#![cfg(target_os = "linux")]

mod support;

use assert_cmd::Command;
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use support::WorkDir;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn work_dir(name: &str) -> WorkDir {
    support::work_dir("damsel-observe-followups", name)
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
            !support::in_ci(),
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

// ---- signals while and after a program runs (review of #497, 2 to 4, 7) ----

fn alive(pid: i32) -> bool {
    // A zombie of another parent counts as gone: its state is Z.
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        !stat
            .rsplit(')')
            .next()
            .unwrap_or("")
            .trim_start()
            .starts_with('Z')
    })
}

fn number_in(path: &Path) -> Option<i32> {
    std::fs::read_to_string(path)
        .ok()
        .filter(|text| text.ends_with('\n'))
        .and_then(|text| text.trim().parse().ok())
}

/// `damsel observe trace -- /bin/sh -c SCRIPT sh ARGS...` started with its
/// logs in `tmp`; stdout and stderr are files so that nothing blocks.
fn spawn_traced_sh(tmp: &Path, work: &Path, script: &str, args: &[&Path]) -> std::process::Child {
    let mut command = std::process::Command::new(assert_cmd::cargo::cargo_bin("damsel-cli"));
    command
        .env("TMPDIR", tmp)
        .args([
            "observe", "trace", "--format", "json", "--", "/bin/sh", "-c",
        ])
        .arg(script)
        .arg("sh")
        .args(args)
        .stdout(std::fs::File::create(work.join("out")).expect("out"))
        .stderr(std::fs::File::create(work.join("err")).expect("err"));
    command.spawn().expect("start damsel-cli")
}

fn wait_for(what: &str, limit: Duration, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < limit, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn end_of(child: &mut std::process::Child, limit: Duration) -> Option<std::process::ExitStatus> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().expect("wait") {
            return Some(status);
        }
        if started.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn kill(pid: i32, signal: i32) {
    // SAFETY: plain system call with the id of a process this test started.
    unsafe {
        libc::kill(pid, signal);
    }
}

#[test]
fn a_program_that_survives_the_signal_gives_a_report() {
    use std::os::unix::process::ExitStatusExt;
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("survive");
    let tmp = work.join("tmp");
    std::fs::create_dir(&tmp).expect("tmp");
    let (ready, got) = (work.join("ready"), work.join("got"));
    let mut child = spawn_traced_sh(
        &tmp,
        &work,
        "trap 'echo got > \"$2\"' INT TERM; echo $$ > \"$1\"; while [ ! -s \"$2\" ]; do sleep 0.05; done; exit 0",
        &[&ready, &got],
    );
    wait_for("the program", Duration::from_secs(20), || {
        number_in(&ready).is_some()
    });
    kill(child.id() as i32, libc::SIGINT);
    let status = end_of(&mut child, Duration::from_secs(20)).expect("damsel ended");
    let out = std::fs::read_to_string(work.join("out")).unwrap_or_default();
    let err = std::fs::read_to_string(work.join("err")).unwrap_or_default();
    assert_eq!(status.signal(), None, "{err}");
    assert_eq!(
        status.code(),
        Some(0),
        "stdout {out:.300} stderr {err:.300}"
    );
    let report: Value = serde_json::from_str(&out).expect("a report on stdout");
    assert!(
        report["notes"].to_string().contains("signal"),
        "no note of the signal: {:#}",
        report["notes"]
    );
    assert!(logs_left(&tmp).is_empty(), "left: {:?}", logs_left(&tmp));
}

#[test]
fn a_signal_reaches_every_process_of_the_program() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("grandchild");
    let tmp = work.join("tmp");
    std::fs::create_dir(&tmp).expect("tmp");
    let grandchild = work.join("grandchild");
    let mut child = spawn_traced_sh(
        &tmp,
        &work,
        "sleep 60 & echo $! > \"$1\"; wait",
        &[&grandchild],
    );
    wait_for("the grandchild", Duration::from_secs(20), || {
        number_in(&grandchild).is_some()
    });
    let sleeper = number_in(&grandchild).expect("pid");
    // Let strace attach to the grandchild.
    std::thread::sleep(Duration::from_millis(500));
    kill(child.id() as i32, libc::SIGTERM);
    let ended = end_of(&mut child, Duration::from_secs(10));
    let still = alive(sleeper);
    kill(sleeper, libc::SIGKILL);
    assert!(ended.is_some(), "damsel waits for a process that went on");
    assert!(!still, "the grandchild runs on");
    assert!(logs_left(&tmp).is_empty(), "left: {:?}", logs_left(&tmp));
}

#[test]
fn a_program_that_ignores_the_signal_is_ended_by_the_third() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("ignoring");
    let tmp = work.join("tmp");
    std::fs::create_dir(&tmp).expect("tmp");
    let ready = work.join("ready");
    let mut child = spawn_traced_sh(
        &tmp,
        &work,
        "trap '' INT TERM HUP; echo $$ > \"$1\"; while true; do sleep 1; done",
        &[&ready],
    );
    wait_for("the program", Duration::from_secs(20), || {
        number_in(&ready).is_some()
    });
    let program = number_in(&ready).expect("pid");
    for _ in 0..3 {
        kill(child.id() as i32, libc::SIGINT);
        std::thread::sleep(Duration::from_millis(150));
    }
    let ended = end_of(&mut child, Duration::from_secs(10));
    let still = alive(program);
    kill(program, libc::SIGKILL);
    assert!(ended.is_some(), "three signals did not end the command");
    assert!(!still, "the program runs on");
    assert!(logs_left(&tmp).is_empty(), "left: {:?}", logs_left(&tmp));
}

#[test]
fn two_signals_after_strace_ended_leave_no_log_directory() {
    use std::os::unix::process::ExitStatusExt;
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("after");
    let tmp = work.join("tmp");
    std::fs::create_dir(&tmp).expect("tmp");
    let done = work.join("done");
    // Many short processes: the logs are large and reading them takes
    // time after strace has ended.
    let mut child = spawn_traced_sh(
        &tmp,
        &work,
        "i=0; while [ $i -lt 1500 ]; do /bin/true; i=$((i+1)); done; echo $$ > \"$1\"",
        &[&done],
    );
    // 1,500 traced processes took over 60 s on a loaded CI runner.
    wait_for("the program", Duration::from_secs(300), || {
        number_in(&done).is_some()
    });
    std::thread::sleep(Duration::from_millis(300));
    for _ in 0..2 {
        kill(child.id() as i32, libc::SIGINT);
        std::thread::sleep(Duration::from_millis(100));
    }
    let status = end_of(&mut child, Duration::from_secs(60)).expect("damsel ended");
    // The test says nothing if the report was written before the
    // signals came: damsel must have been ended by them.
    assert!(
        status.signal() == Some(libc::SIGINT) || status.code() == Some(1),
        "damsel did not end by the signals: {status:?}"
    );
    assert!(logs_left(&tmp).is_empty(), "left: {:?}", logs_left(&tmp));
}

#[test]
fn a_quit_signal_leaves_no_log_directory() {
    use std::os::unix::process::ExitStatusExt;
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("quit");
    let tmp = work.join("tmp");
    std::fs::create_dir(&tmp).expect("tmp");
    let ready = work.join("ready");
    let mut child = spawn_traced_sh(&tmp, &work, "echo $$ > \"$1\"; exec sleep 60", &[&ready]);
    wait_for("the program", Duration::from_secs(20), || {
        number_in(&ready).is_some()
    });
    let program = number_in(&ready).expect("pid");
    std::thread::sleep(Duration::from_millis(300));
    kill(child.id() as i32, libc::SIGQUIT);
    let ended = end_of(&mut child, Duration::from_secs(15));
    kill(program, libc::SIGKILL);
    let status = ended.expect("damsel ended");
    assert_eq!(status.signal(), None, "ended by the signal itself");
    assert!(logs_left(&tmp).is_empty(), "left: {:?}", logs_left(&tmp));
}

#[test]
fn a_refused_keep_leaves_nothing_it_made() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("keep-refused");
    let open = work.join("open");
    std::fs::create_dir(&open).expect("open");
    set_mode(&open, 0o777);
    let output = damsel()
        .args(["observe", "trace", "--format", "json", "--keep"])
        .arg(open.join("sub/logs"))
        .args(["--", "/bin/true"])
        .output()
        .expect("run damsel-cli");
    let text = shown(&output);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("trace_unwritable"), "{text}");
    assert!(
        std::fs::read_dir(&open).expect("open").next().is_none(),
        "left behind: {:?}",
        logs_left(&open)
    );
}

#[test]
fn a_signal_from_the_terminal_reaches_the_program_once() {
    use std::os::fd::FromRawFd;
    use std::os::unix::process::CommandExt;
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("tty");
    let tmp = work.join("tmp");
    std::fs::create_dir(&tmp).expect("tmp");
    let (ready, got) = (work.join("ready"), work.join("got"));
    let (mut master, mut slave) = (0, 0);
    // SAFETY: opens a pseudo-terminal; the ids are used below.
    let opened = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    assert_eq!(opened, 0, "no pseudo-terminal");
    // SAFETY: the descriptors were just made and are owned here.
    let (master, slave) = unsafe {
        (
            std::fs::File::from_raw_fd(master),
            std::fs::File::from_raw_fd(slave),
        )
    };
    let mut command = std::process::Command::new(assert_cmd::cargo::cargo_bin("damsel-cli"));
    command
        .env("TMPDIR", &tmp)
        .args([
            "observe", "trace", "--format", "json", "--", "/bin/sh", "-c",
        ])
        .arg("trap 'echo got >> \"$2\"' INT; echo $$ > \"$1\"; while [ ! -s \"$2\" ]; do sleep 0.05; done; sleep 1")
        .arg("sh")
        .arg(&ready)
        .arg(&got)
        .stdin(slave.try_clone().expect("slave"))
        .stdout(std::fs::File::create(work.join("out")).expect("out"))
        .stderr(slave);
    // SAFETY: only async-signal-safe calls between fork and exec: a new
    // session with the terminal as its own.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().expect("start damsel-cli");
    wait_for("the program", Duration::from_secs(20), || {
        number_in(&ready).is_some()
    });
    {
        use std::io::Write;
        (&master).write_all(b"\x03").expect("Ctrl-C");
    }
    let status = end_of(&mut child, Duration::from_secs(20)).expect("damsel ended");
    let times = std::fs::read_to_string(&got)
        .unwrap_or_default()
        .lines()
        .count();
    assert_eq!(
        times, 1,
        "the program got the signal {times} times ({status:?})"
    );
    // The terminal passed it on, not this command: the note says so.
    let out = std::fs::read_to_string(work.join("out")).unwrap_or_default();
    let report: Value = serde_json::from_str(&out).expect("a report on stdout");
    let notes = report["notes"].to_string();
    assert!(notes.contains("signal"), "no note of the signal: {notes}");
    assert!(
        !notes.contains("passed on to the program"),
        "the note says this command passed it on: {notes}"
    );
}

// ---- second review of #497 (findings A to C, E) ----

#[test]
fn keep_takes_a_new_directory_under_a_sticky_one() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    // Like `--keep /tmp/new`: the nearest directory that exists is sticky
    // and open to others, which is fine on the way to the directory made.
    let work = work_dir("keep-sticky");
    let sticky = work.join("sticky");
    std::fs::create_dir(&sticky).expect("sticky");
    set_mode(&sticky, 0o1777);
    for name in ["new", "new2/a/b"] {
        let logs = sticky.join(name);
        let output = damsel()
            .args(["observe", "trace", "--format", "json", "--keep"])
            .arg(&logs)
            .args(["--", "/bin/true"])
            .output()
            .expect("run damsel-cli");
        let text = shown(&output);
        assert!(output.status.success(), "{name}: {text}");
        assert!(
            std::fs::read_dir(&logs)
                .expect("logs")
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().starts_with("trace.")),
            "{name}: no logs kept"
        );
    }
    // The directory itself stays closed to others.
    let mode = std::fs::metadata(sticky.join("new"))
        .expect("new")
        .permissions()
        .mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
    // A sticky directory that is the one named is still refused.
    let refused = damsel()
        .args(["observe", "trace", "--format", "json", "--keep"])
        .arg(&sticky)
        .args(["--", "/bin/true"])
        .output()
        .expect("run damsel-cli");
    assert_eq!(refused.status.code(), Some(1), "{}", shown(&refused));
}

#[test]
fn a_signal_while_the_directory_is_removed_leaves_nothing() {
    use std::os::unix::process::ExitStatusExt;
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("removal");
    let tmp = work.join("tmp");
    std::fs::create_dir(&tmp).expect("tmp");
    let done = work.join("done");
    // damsel runs under another strace that holds every `unlinkat` for
    // three seconds, which widens the time the directory takes to remove.
    // It does not follow children, so the strace of the run is its own.
    let mut outer = std::process::Command::new("strace")
        .args([
            "-o",
            work.join("outer").to_str().expect("path"),
            "-e",
            "trace=unlinkat",
            "-e",
            "inject=unlinkat:delay_enter=3s",
            "--",
        ])
        .arg(assert_cmd::cargo::cargo_bin("damsel-cli"))
        .args([
            "observe", "trace", "--format", "json", "--", "/bin/sh", "-c",
        ])
        .arg("echo $$ > \"$1\"")
        .arg("sh")
        .arg(&done)
        .env("TMPDIR", &tmp)
        .stdout(std::fs::File::create(work.join("out")).expect("out"))
        .stderr(std::fs::File::create(work.join("err")).expect("err"))
        .spawn()
        .expect("start strace");
    wait_for("the program", Duration::from_secs(30), || {
        number_in(&done).is_some()
    });
    // The removal has begun when the outer strace has the first
    // `unlinkat` in its log; it then waits three seconds for the call.
    let outer_log = work.join("outer");
    wait_for("the first unlinkat", Duration::from_secs(30), || {
        std::fs::read_to_string(&outer_log).is_ok_and(|log| log.contains("unlinkat("))
    });
    let outer_id = outer.id();
    let damsel_id: i32 =
        std::fs::read_to_string(format!("/proc/{outer_id}/task/{outer_id}/children"))
            .unwrap_or_default()
            .split_whitespace()
            .next()
            .and_then(|id| id.parse().ok())
            .expect("the id of damsel");
    kill(damsel_id, libc::SIGINT);
    let status = end_of(&mut outer, Duration::from_secs(60)).expect("ended");
    let err = std::fs::read_to_string(work.join("err")).unwrap_or_default();
    // strace ends with the status of damsel: 1 for `interrupted`.
    assert_eq!(status.signal(), None, "{status:?} {err:.300}");
    assert_eq!(status.code(), Some(1), "{err:.300}");
    assert!(err.contains("interrupted"), "{err:.300}");
    assert!(logs_left(&tmp).is_empty(), "left: {:?}", logs_left(&tmp));
}

/// A `strace` that is a script and does not `exec` the real one: no
/// process names the script as its tracer.
fn wrapper_strace(dir: &Path) -> PathBuf {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    let real = std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
        .map(|dir| dir.join("strace"))
        .find(|path| path.is_file())
        .expect("strace");
    let script = bin.join("strace");
    std::fs::write(
        &script,
        format!("#!/bin/sh\n{} \"$@\"\nexit $?\n", real.display()),
    )
    .expect("script");
    set_mode(&script, 0o755);
    bin
}

#[test]
fn a_strace_that_names_no_tracee_is_ended_as_an_interrupt() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("wrapper");
    let tmp = work.join("tmp");
    std::fs::create_dir(&tmp).expect("tmp");
    let bin = wrapper_strace(&work);
    let ready = work.join("ready");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("damsel-cli"))
        .env("TMPDIR", &tmp)
        .env("PATH", path)
        .args([
            "observe", "trace", "--format", "json", "--", "/bin/sh", "-c",
        ])
        .arg("echo $$ > \"$1\"; exec sleep 60")
        .arg("sh")
        .arg(&ready)
        .stdout(std::fs::File::create(work.join("out")).expect("out"))
        .stderr(std::fs::File::create(work.join("err")).expect("err"))
        .spawn()
        .expect("start damsel-cli");
    wait_for("the program", Duration::from_secs(20), || {
        number_in(&ready).is_some()
    });
    let program = number_in(&ready).expect("pid");
    std::thread::sleep(Duration::from_millis(300));
    kill(child.id() as i32, libc::SIGTERM);
    let ended = end_of(&mut child, Duration::from_secs(15));
    kill(program, libc::SIGKILL);
    let status = ended.expect("damsel ended");
    let out = std::fs::read_to_string(work.join("out")).unwrap_or_default();
    let err = std::fs::read_to_string(work.join("err")).unwrap_or_default();
    assert_eq!(
        status.code(),
        Some(1),
        "stdout {out:.200} stderr {err:.300}"
    );
    assert!(err.contains("interrupted"), "{err:.300}");
    assert!(logs_left(&tmp).is_empty(), "left: {:?}", logs_left(&tmp));
}

#[test]
fn the_libdw_hint_is_for_saved_logs_not_for_a_run() {
    let _alone = alone();
    // A log with a frame at an offset in no segment of its file, from a
    // strace that says it unwinds with libunwind.
    let work = work_dir("hint");
    let bin = work.join("bin");
    std::fs::create_dir(&bin).expect("bin");
    let log = "1900000000.000100 getpid() = 4242 <0.000010>\n > /bin/sh() [0x7ffff000]\n";
    std::fs::write(bin.join("fake.log"), log).expect("log to copy");
    let script = bin.join("strace");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ncase \"$1\" in -V) echo 'strace -- version 6.8'; echo 'Optional features enabled: stack-trace=libunwind'; exit 0;; esac\nwhile [ $# -gt 0 ]; do if [ \"$1\" = -o ]; then prefix=\"$2\"; break; fi; shift; done\ncp {}/fake.log \"$prefix.4242\"\n",
            bin.display()
        ),
    )
    .expect("script");
    set_mode(&script, 0o755);
    std::fs::write(work.join("t.4242"), log).expect("saved log");
    let hint = "--unwinder libdw";
    let modules_of = |output: &std::process::Output| -> String {
        assert!(output.status.success(), "{}", shown(output));
        let report: Value = serde_json::from_slice(&output.stdout).expect("JSON on stdout");
        report["modules"].to_string()
    };
    let saved = damsel()
        .args(["observe", "trace", "--format", "json", "--import"])
        .arg(work.join("t"))
        .output()
        .expect("run damsel-cli");
    let saved = modules_of(&saved);
    assert!(saved.contains("no loadable segment"), "{saved}");
    assert!(saved.contains(hint), "the saved log has no hint: {saved}");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let run = damsel()
        .env("PATH", path)
        .args(["observe", "trace", "--format", "json", "--", "/bin/true"])
        .output()
        .expect("run damsel-cli");
    let run = modules_of(&run);
    assert!(run.contains("no loadable segment"), "{run}");
    assert!(
        !run.contains(hint),
        "the run has a hint it cannot follow: {run}"
    );
}

#[test]
fn keep_with_a_parent_step_is_refused_before_anything_is_made() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("keep-dotdot");
    let output = damsel()
        .args(["observe", "trace", "--format", "json", "--keep"])
        .arg(work.join("new").join(".."))
        .args(["--", "/bin/true"])
        .output()
        .expect("run damsel-cli");
    let text = shown(&output);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("trace_unwritable"), "{text}");
    assert!(
        !work.join("new").exists(),
        "a directory was made: {:?}",
        logs_left(&work)
    );
}

/// A path that is not UTF-8 is carried as text and opened from that
/// text, so `observe trace` refuses it as `observe snapshot` does.
#[test]
fn a_project_path_that_is_not_utf8_is_a_typed_error_for_a_trace() {
    use std::os::unix::ffi::OsStrExt;
    let work = work_dir("odd-project");
    let project = work.join(std::ffi::OsStr::from_bytes(b"app\xff.damsel"));
    std::fs::create_dir_all(&project).expect("project directory");
    std::fs::write(project.join("project.db"), b"").expect("store");
    std::fs::write(
        work.join("trace.1"),
        "1900000000.000100 getpid() = 1 <0.000010>\n",
    )
    .expect("write log");
    let output = damsel()
        .args(["observe", "trace", "--format", "json", "--import"])
        .arg(work.join("trace"))
        .arg("--project")
        .arg(&project)
        .output()
        .expect("run damsel-cli");
    assert_eq!(output.status.code(), Some(1), "{}", shown(&output));
    assert!(output.stdout.is_empty(), "{}", shown(&output));
    let error: Value = serde_json::from_slice(&output.stderr).expect("JSON on stderr");
    assert_eq!(error["data"]["code"], "project_not_found");
    assert!(
        error["data"]["message"]
            .as_str()
            .expect("message")
            .contains("UTF-8"),
        "{error}"
    );
}

/// A `..` in the part of `--keep` that exists makes nothing and is
/// judged by its real path, as before.
#[test]
fn keep_with_a_parent_step_in_the_part_that_exists_is_taken() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("keep-up");
    let sub = work.join("sub");
    std::fs::create_dir(&sub).expect("sub");
    let output = damsel()
        .current_dir(&sub)
        .args(["observe", "trace", "--format", "json", "--keep"])
        .arg("../logs")
        .args(["--", "/bin/true"])
        .output()
        .expect("run damsel-cli");
    let text = shown(&output);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(
        !logs_left(&work.join("logs")).is_empty(),
        "no logs kept in ../logs: {text}"
    );
}

/// A `..` after a directory that is still to be made is refused, with
/// the directory not made, also when the part before it is `..`.
#[test]
fn keep_with_a_parent_step_after_a_directory_to_make_is_refused_from_below() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("keep-up-new");
    let sub = work.join("sub");
    std::fs::create_dir(&sub).expect("sub");
    let output = damsel()
        .current_dir(&sub)
        .args(["observe", "trace", "--format", "json", "--keep"])
        .arg("../new/../logs")
        .args(["--", "/bin/true"])
        .output()
        .expect("run damsel-cli");
    let text = shown(&output);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("trace_unwritable"), "{text}");
    assert!(!work.join("new").exists() && !work.join("logs").exists());
}

/// What `observe trace` was asked to run, as a program that leaves a
/// mark: a program must not run when a project it was given is bad.
fn marking_program(work: &Path) -> (PathBuf, Vec<String>) {
    let mark = work.join("ran");
    (
        mark.clone(),
        vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            format!("touch {}", mark.display()),
        ],
    )
}

#[test]
fn a_project_that_is_missing_is_refused_before_the_program_runs() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("project-missing");
    let (mark, program) = marking_program(&work);
    let output = damsel()
        .args(["observe", "trace", "--format", "json", "--project"])
        .arg(work.join("none.damsel"))
        .arg("--")
        .args(&program)
        .output()
        .expect("run damsel-cli");
    let text = shown(&output);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("project_not_found"), "{text}");
    assert!(!mark.exists(), "the program ran: {text}");
}

#[test]
fn a_project_path_that_is_not_utf8_is_refused_before_the_program_runs() {
    use std::os::unix::ffi::OsStrExt;
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("project-odd-run");
    let project = work.join(std::ffi::OsStr::from_bytes(b"app\xff.damsel"));
    std::fs::create_dir_all(&project).expect("project directory");
    std::fs::write(project.join("project.db"), b"").expect("store");
    let (mark, program) = marking_program(&work);
    let output = damsel()
        .args(["observe", "trace", "--format", "json", "--project"])
        .arg(&project)
        .arg("--")
        .args(&program)
        .output()
        .expect("run damsel-cli");
    let text = shown(&output);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("project_not_found"), "{text}");
    assert!(!mark.exists(), "the program ran: {text}");
}
