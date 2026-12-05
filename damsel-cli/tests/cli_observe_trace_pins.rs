//! Pins on `damsel observe trace` through the built binary: the strace
//! command line, the directory of the logs, what goes to standard
//! output with `--format json`, and which project names the frames of
//! a program.
//!
//! The tests that run a program need `strace`. Where it is missing they
//! are skipped with a message, except in CI, where they fail: the job
//! installs it. The tests of projects read a saved log and need no
//! strace.

#![cfg(all(unix, target_os = "linux"))]

use assert_cmd::Command;
use serde_json::Value;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One test at a time: a process started by another test in between
/// writing and running a file could keep it busy.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A new directory, by its real path, open to read for everyone (a
/// project is taken only from a directory no one else can write).
fn work_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damsel-observe-pins-{name}-{}-{nanos}-{}",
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

/// Whether the real `strace` is on PATH. In CI a missing strace fails
/// the test: the job installs it.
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

fn lines_of(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
        .lines()
        .map(str::to_string)
        .collect()
}

/// The program the shell script below is run as, under strace: it
/// writes down the command line of its parent (strace) and the mode of
/// the directory the logs go to, in `$1`.
const LOOK_AT_STRACE: &str = r#"out="$1"
tr '\0' '\n' < "/proc/$PPID/cmdline" > "$out/cmdline"
prefix=$(sed -n '/^-o$/{n;p;}' "$out/cmdline")
dir=${prefix%/*}
stat -c '%a' "$dir" > "$out/mode"
printf '%s\n' "$dir" > "$out/dir"
"#;

/// A run of `LOOK_AT_STRACE` with `TMPDIR` set to `tmp`; the report.
fn look_at_strace(out: &Path, tmp: &Path) -> Value {
    let output = damsel()
        .env("TMPDIR", tmp)
        .args([
            "observe", "trace", "--format", "json", "--", "/bin/sh", "-c",
        ])
        .arg(LOOK_AT_STRACE)
        .arg("sh")
        .arg(out)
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

#[test]
fn strace_gets_the_kernel_filter_and_the_program_after_a_double_dash() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("cmdline");
    let out = work.join("out");
    let tmp = work.join("tmp");
    std::fs::create_dir(&out).expect("out");
    std::fs::create_dir(&tmp).expect("tmp");
    let report = look_at_strace(&out, &tmp);
    assert_eq!(report["run"]["exit_status"], 0, "{report:#}");

    let arguments = lines_of(&out.join("cmdline"));
    assert!(
        arguments.contains(&"--seccomp-bpf".to_string()),
        "{arguments:?}"
    );
    let double_dash = arguments
        .iter()
        .position(|argument| argument == "--")
        .expect("--");
    assert_eq!(arguments[double_dash + 1], "/bin/sh", "{arguments:?}");
}

#[test]
fn a_program_whose_name_starts_with_a_dash_is_run() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("dash");
    std::os::unix::fs::symlink("/bin/true", work.join("-prog")).expect("link");
    let mut path = vec![work.clone()];
    path.extend(std::env::split_paths(
        &std::env::var_os("PATH").expect("PATH"),
    ));
    let path = std::env::join_paths(path).expect("PATH");
    let output = damsel()
        .env("PATH", path)
        .args(["observe", "trace", "--format", "json", "--", "-prog"])
        .output()
        .expect("run damsel-cli");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON on stdout");
    assert_eq!(report["run"]["exit_status"], 0, "{report:#}");
    assert_eq!(report["run"]["program"], serde_json::json!(["-prog"]));
}

#[test]
fn the_directory_of_the_logs_is_private_and_removed_after_the_run() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("logdir");
    let out = work.join("out");
    let tmp = work.join("tmp");
    std::fs::create_dir(&out).expect("out");
    std::fs::create_dir(&tmp).expect("tmp");
    let report = look_at_strace(&out, &tmp);
    assert!(report["run"]["logs"].is_null(), "{report:#}");

    // Seen from inside the run: in the temporary directory, for this
    // user only.
    let logs = lines_of(&out.join("dir"));
    assert_eq!(
        Path::new(&logs[0]).parent(),
        Some(tmp.as_path()),
        "{logs:?}"
    );
    assert_eq!(lines_of(&out.join("mode")), ["700"]);
    // Nothing of it is left.
    let left: Vec<_> = std::fs::read_dir(&tmp)
        .expect("tmp")
        .flatten()
        .map(|entry| entry.path())
        .collect();
    assert!(left.is_empty(), "left behind: {left:?}");
}

#[test]
fn a_temporary_directory_that_is_not_there_is_not_made() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let work = work_dir("no-tmp");
    let tmp = work.join("not-there").join("tmp");
    let marker = work.join("ran");
    let output = damsel()
        .env("TMPDIR", &tmp)
        .args([
            "observe", "trace", "--format", "json", "--", "/bin/sh", "-c",
        ])
        .arg(format!("touch {}", marker.display()))
        .output()
        .expect("run damsel-cli");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(shown.contains("trace_unwritable"), "{shown}");
    assert!(!work.join("not-there").exists());
    assert!(!marker.exists(), "the program ran");
}

#[test]
fn with_json_the_output_of_the_program_does_not_mix_with_the_report() {
    let _alone = alone();
    if !strace_present() {
        return;
    }
    let output = damsel()
        .args([
            "observe", "trace", "--format", "json", "--", "/bin/sh", "-c",
        ])
        .arg("echo said-by-the-program")
        .output()
        .expect("run damsel-cli");
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "standard output is not one JSON document ({error}):\n{}",
            String::from_utf8_lossy(&output.stdout)
        )
    });
    assert_eq!(report["command"], "observe trace");
    // The program's words went where its standard error goes.
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("said-by-the-program"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A program with a project beside it, and a saved log with one stack
/// line in it. The copy of a system program is a real ELF file.
struct Subject {
    dir: PathBuf,
    program: PathBuf,
}

impl Subject {
    /// `None` when there is no system program to copy.
    fn new(name: &str) -> Option<Self> {
        let source = ["/bin/true", "/usr/bin/true"]
            .into_iter()
            .map(Path::new)
            .find(|path| path.is_file());
        let Some(source) = source else {
            eprintln!("skipped: no /bin/true to copy");
            return None;
        };
        let dir = work_dir(name);
        let program = dir.join("app");
        std::fs::copy(source, &program).expect("copy a program");
        set_mode(&program, 0o755);
        damsel().arg("analyze").arg(&program).assert().success();
        set_mode(&dir.join("app.damsel"), 0o755);
        // No date in the log: the time the file was written does not
        // matter to the placing of its frames.
        std::fs::write(
            dir.join("trace.1"),
            format!(
                "13:05:01.000001 getpid() = 1 <0.000001>\n > {}() [0x10]\n",
                program.display()
            ),
        )
        .expect("write the log");
        Some(Self { dir, program })
    }

    /// The module of the program in the report of the saved log.
    fn module(&self) -> Value {
        let output = damsel()
            .args(["observe", "trace", "--format", "json", "--import"])
            .arg(self.dir.join("trace"))
            .output()
            .expect("run damsel-cli");
        assert!(
            output.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).expect("JSON on stdout");
        report["modules"]
            .as_array()
            .expect("modules")
            .iter()
            .find(|module| module["path"] == self.program.to_str().expect("utf-8 path"))
            .unwrap_or_else(|| panic!("no module for the program: {report:#}"))
            .clone()
    }
}

#[test]
fn the_project_beside_a_program_is_used_while_it_is_not_older_than_the_program() {
    let _alone = alone();
    let Some(subject) = Subject::new("older") else {
        return;
    };
    assert_eq!(subject.module()["state"], "read");
    assert_eq!(subject.module()["project"]["used"], true);

    // The program was written after the project was.
    let file = std::fs::File::options()
        .write(true)
        .open(&subject.program)
        .expect("open the program");
    file.set_modified(SystemTime::now() + Duration::from_secs(3600))
        .expect("set the time of the program");
    drop(file);
    let module = subject.module();
    assert_eq!(module["state"], "read", "{module:#}");
    assert_eq!(module["project"]["used"], false, "{module:#}");
}

#[test]
fn a_project_is_not_used_for_a_file_that_was_not_read() {
    let _alone = alone();
    let Some(subject) = Subject::new("not-read") else {
        return;
    };
    assert_eq!(subject.module()["project"]["used"], true);

    std::fs::remove_file(&subject.program).expect("remove the program");
    let module = subject.module();
    assert_ne!(module["state"], "read", "{module:#}");
    assert!(
        module.get("project").is_none_or(Value::is_null),
        "{module:#}"
    );
}

#[test]
fn a_project_of_another_user_is_not_used_unnamed() {
    let _alone = alone();
    // Another user's file needs the right to give it away.
    let probe = work_dir("owner-probe");
    if std::fs::metadata(&probe).expect("metadata").uid() != 0 {
        eprintln!("skipped: not run as root, there is no second user to give the project to");
        return;
    }
    let Some(subject) = Subject::new("owner") else {
        return;
    };
    assert_eq!(subject.module()["project"]["used"], true);

    // The directory stays this user's: only the store is another's.
    std::os::unix::fs::chown(
        subject.dir.join("app.damsel").join("project.db"),
        Some(65534),
        None,
    )
    .expect("give the project store to another user");
    let module = subject.module();
    assert_eq!(module["state"], "read", "{module:#}");
    assert_eq!(module["project"]["used"], false, "{module:#}");
}
