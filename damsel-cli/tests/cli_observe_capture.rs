//! `damsel observe capture` through the built binary.
//!
//! The tests run a real program under a real gdb: `fixtures/observe/flip.c`,
//! compiled by the test, writes a few bytes of code into an anonymous
//! mapping, makes the mapping executable and calls it. They assert that the
//! bytes captured at the flip are the bytes the program wrote, and that
//! `damsel` disassembles them at the captured address.
//!
//! They need `gdb` (with its Python support) and a C compiler (`cc`). Where
//! one is missing they are skipped with a message, except in CI, where they
//! fail: the job installs both.

#![cfg(unix)]
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

use assert_cmd::Command;
use serde_json::Value;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One test at a time: gdb stops and restarts a program per system call,
/// and four helpers share the machine.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

thread_local! {
    /// The work directories this test (its thread) made.
    static WORK_DIRS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

/// Held by a test for its whole run. When the test ends well the work
/// directories it made are removed; when it fails they are kept, for the
/// one who looks at the failure.
struct Alone {
    _one: MutexGuard<'static, ()>,
}

impl Drop for Alone {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        WORK_DIRS.with(|dirs| {
            for dir in dirs.borrow_mut().drain(..) {
                let _ = std::fs::remove_dir_all(dir);
            }
        });
    }
}

fn alone() -> Alone {
    Alone {
        _one: ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    }
}

fn new_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damsel-observe-capture-{name}-{}-{nanos}-{}",
        std::process::id(),
        DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create work dir");
    dir.canonicalize().expect("real path of the work dir")
}

/// A new directory that the test removes when it ends well (see `Alone`).
fn work_dir(name: &str) -> PathBuf {
    let dir = new_dir(name);
    WORK_DIRS.with(|dirs| dirs.borrow_mut().push(dir.clone()));
    dir
}

static FIXTURE_DIR: OnceLock<PathBuf> = OnceLock::new();

extern "C" fn remove_fixture_dir() {
    if let Some(dir) = FIXTURE_DIR.get() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// SIGINT is ignored by a test process that was started by a shell job in
/// the background or under `nohup`, and a child inherits that; `damsel`
/// keeps an ignored signal ignored, by design. The tests that send SIGINT
/// to the command they start reset it in the child, so that they do not
/// depend on how the test run was started.
#[cfg(unix)]
fn with_default_sigint(command: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::unix::process::CommandExt;
    // SAFETY: the closure runs between fork and exec and calls only
    // `signal`, which is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            Ok(())
        });
    }
    command
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
        .unwrap_or(false)
}

/// Whether the tools these tests need are here. Where they are not the
/// test is skipped with the reason, and in CI it fails.
fn tools_here() -> bool {
    let missing: Vec<&str> = ["gdb", "cc"]
        .into_iter()
        .filter(|tool| !on_path(tool))
        .collect();
    if missing.is_empty() {
        return true;
    }
    let reason = format!("`{}` is not on PATH", missing.join("`, `"));
    assert!(
        std::env::var_os("CI").is_none(),
        "{reason}, and the CI job installs it"
    );
    eprintln!("skipped: {reason}");
    false
}

/// The fixture program, compiled once.
fn fixture() -> &'static Path {
    static PROGRAM: OnceLock<PathBuf> = OnceLock::new();
    PROGRAM.get_or_init(|| {
        let dir = new_dir("fixture");
        let program = dir.join("flip");
        // The program is compiled once for all tests; its directory goes
        // when the test binary ends.
        let _ = FIXTURE_DIR.set(dir);
        // SAFETY: registers a function that only removes a directory.
        unsafe {
            libc::atexit(remove_fixture_dir);
        }
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/observe/flip.c");
        let output = std::process::Command::new("cc")
            .args(["-O0", "-g0", "-pthread", "-o"])
            .arg(&program)
            .arg(source)
            .output()
            .expect("run cc");
        assert!(
            output.status.success(),
            "cc failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        program
    })
}

/// What the fixture writes, by architecture: `mov eax, 42; ret` and
/// `mov w0, #42; ret`.
fn written_code() -> &'static [u8] {
    if cfg!(target_arch = "x86_64") {
        &[0xb8, 0x2a, 0x00, 0x00, 0x00, 0xc3]
    } else {
        &[0x40, 0x05, 0x80, 0x52, 0xc0, 0x03, 0x5f, 0xd6]
    }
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

/// Run the fixture with `arguments` under `observe capture`, with
/// `extra` options, into a new directory; the report and the directory.
fn capture(name: &str, extra: &[&str], arguments: &[&str]) -> (Value, PathBuf) {
    let out = work_dir(name).join("out");
    let mut command = damsel();
    command
        .args(["observe", "capture", "--format", "json"])
        .args(extra)
        .arg("--out")
        .arg(&out)
        .arg("--")
        .arg(fixture())
        .args(arguments);
    let output = command.output().expect("run damsel-cli");
    if !output.status.success() {
        // The events the script wrote are what tells a run that ended early
        // from one that failed: they go into the message.
        let events = std::fs::read(out.join("capture.jsonl")).unwrap_or_default();
        let events = String::from_utf8_lossy(&events);
        let events: String = events.chars().take(20_000).collect();
        panic!(
            "{name}: exit {:?}\nstdout: {}\nstderr: {}\nevents: {events}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    (
        serde_json::from_slice(&output.stdout).expect("JSON on stdout"),
        out,
    )
}

fn address_of(capture: &Value) -> u64 {
    let text = capture["address"].as_str().expect("address is text");
    u64::from_str_radix(text.trim_start_matches("0x"), 16).expect("hex address")
}

#[cfg(target_os = "linux")]
#[test]
fn the_bytes_a_program_wrote_are_saved_at_the_flip_and_disassemble_at_their_address() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, out) = capture("flip", &[], &["flip"]);
    let captures = report["captures"].as_array().expect("captures");
    assert_eq!(captures.len(), 1, "{report:#}");
    let region = &captures[0];
    assert_eq!(region["kind"], "writable_to_executable");
    assert_eq!(region["syscall"], "mprotect");
    assert_eq!(region["old_prot"], "rw-");
    assert_eq!(region["new_prot"], "r-x");
    assert_eq!(region["truncated"], false);
    assert!(region["thread_name"].as_str().is_some(), "{region:#}");
    // The stack names the function that flipped the memory.
    let stack = region["frames"].to_string();
    assert!(stack.contains("unpack_and_run"), "{stack}");
    // The program wrote the code at the start of a zero-filled page.
    let size = region["size"].as_u64().expect("size") as usize;
    assert!(size >= 4096 && size.is_multiple_of(4096), "{region:#}");
    let bytes = std::fs::read(out.join("capture-0001.bin")).expect("saved bytes");
    assert_eq!(bytes.len(), size);
    assert_eq!(&bytes[..written_code().len()], written_code());
    assert!(bytes[written_code().len()..].iter().all(|byte| *byte == 0));
    // The saved region is an image `damsel` opens, at the address it had.
    let address = address_of(region);
    let image = out.join("capture-0001.elf");
    assert_eq!(region["image_file"], "capture-0001.elf");
    // `analyze` makes a project of it and finds the function at the
    // address the code had in the program.
    let analyzed = damsel()
        .arg("analyze")
        .arg(&image)
        .output()
        .expect("run analyze");
    assert!(
        analyzed.status.success(),
        "{}",
        String::from_utf8_lossy(&analyzed.stderr)
    );
    let project = out.join("capture-0001.elf.damsel");
    let output = damsel()
        .arg("disasm")
        .arg(&project)
        .args(["--at", &format!("{address:#x}"), "--count", "2"])
        .output()
        .expect("run disasm");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains(&format!("{address:#x}")), "{text}");
    let expected = if cfg!(target_arch = "x86_64") {
        ["mov eax", "0x2a", "ret"]
    } else {
        ["mov w0", "#0x2a", "ret"]
    };
    for word in expected {
        assert!(text.contains(word), "{word} not in:\n{text}");
    }
    // The program ran to its end, and its own output is not in the report.
    assert_eq!(report["exit_status"], 0);
    assert_eq!(report["ended"], "exited");
}

#[cfg(target_os = "linux")]
#[test]
fn a_program_with_no_flip_gives_no_captures() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, _) = capture("none", &[], &["none"]);
    assert_eq!(report["captures"].as_array().expect("captures").len(), 0);
    assert_eq!(report["exit_status"], 0);
}

#[cfg(target_os = "linux")]
#[test]
fn the_number_of_captures_is_limited_and_the_program_still_runs_to_its_end() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, out) = capture("count", &["--max-captures", "2"], &["flip", "5"]);
    assert_eq!(report["captures"].as_array().expect("captures").len(), 2);
    assert_eq!(report["exit_status"], 0, "the program ran on untraced");
    assert_eq!(report["ended"], "limit");
    let notes = report["notes"].to_string();
    assert!(
        notes.contains("limit_reached") && notes.contains("captures"),
        "{notes}"
    );
    assert!(out.join("capture-0002.bin").is_file());
    assert!(!out.join("capture-0003.bin").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn the_bytes_of_a_capture_and_of_all_captures_are_limited() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    // One flip of three pages: only the first page is read.
    let (report, out) = capture("bytes", &["--max-bytes", "4096"], &["flip", "1", "3"]);
    let region = &report["captures"][0];
    assert_eq!(region["size"], 4096, "{region:#}");
    assert_eq!(region["region_size"], 12288);
    assert_eq!(region["truncated"], true);
    assert_eq!(
        std::fs::metadata(out.join("capture-0001.bin"))
            .expect("file")
            .len(),
        4096
    );
    // Three flips of one page each, room for two pages in all.
    let (report, _) = capture("total", &["--max-total-bytes", "8192"], &["flip", "3", "1"]);
    let total: u64 = report["captures"]
        .as_array()
        .expect("captures")
        .iter()
        .map(|region| region["size"].as_u64().expect("size"))
        .sum();
    assert_eq!(total, 8192, "{report:#}");
    assert_eq!(report["ended"], "limit");
}

#[cfg(target_os = "linux")]
#[test]
fn the_time_is_limited_and_a_program_that_runs_on_is_ended() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let started = std::time::Instant::now();
    let (report, _) = capture("time", &["--timeout", "3"], &["hang"]);
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
    assert_eq!(report["ended"], "timeout");
    assert_eq!(report["captures"].as_array().expect("captures").len(), 1);
    // Nothing is left running.
    let pid = report["captures"][0]["pid"].as_u64().expect("pid");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        !Path::new(&format!("/proc/{pid}")).exists(),
        "process {pid} is still there"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn memory_mapped_writable_and_executable_at_once_is_listed_without_bytes() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, _) = capture("wx", &[], &["wx"]);
    assert_eq!(report["captures"].as_array().expect("captures").len(), 0);
    let notes = report["notes"].as_array().expect("notes");
    let note = notes
        .iter()
        .find(|note| note["kind"] == "writable_and_executable_mapping")
        .unwrap_or_else(|| panic!("no note for the mapping: {notes:?}"));
    assert_eq!(note["syscall"], "mmap");
    assert_eq!(note["new_prot"], "rwx");
}

#[cfg(target_os = "linux")]
#[test]
fn the_program_does_not_see_the_settings_of_the_capture_script() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let out = work_dir("env").join("out");
    let output = damsel()
        .args(["observe", "capture", "--out"])
        .arg(&out)
        .arg("--")
        .arg(fixture())
        .arg("env")
        .output()
        .expect("run damsel-cli");
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).expect("text");
    assert!(text.contains("env: 0"), "{text}");
}

#[cfg(target_os = "linux")]
#[test]
fn text_output_names_each_capture_and_how_to_open_it() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let out = work_dir("text").join("out");
    let output = damsel()
        .args(["observe", "capture", "--out"])
        .arg(&out)
        .arg("--")
        .arg(fixture())
        .output()
        .expect("run damsel-cli");
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).expect("text");
    assert!(text.contains("writable_to_executable"), "{text}");
    assert!(text.contains("unpack_and_run"), "{text}");
    assert!(text.contains("capture-0001.elf"), "{text}");
    assert!(text.contains("damsel analyze"), "{text}");
    assert!(text.contains("damsel disasm"), "{text}");
    // The program's own output stays the program's.
    assert!(text.contains("flip 0: code returned 42"), "{text}");
}

#[cfg(target_os = "linux")]
#[test]
fn an_output_directory_that_exists_is_a_typed_error_and_the_program_is_not_run() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let dir = work_dir("exists");
    let output = damsel()
        .args(["observe", "capture", "--format", "json", "--out"])
        .arg(&dir)
        .arg("--")
        .arg(fixture())
        .output()
        .expect("run damsel-cli");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(text.contains("capture_unwritable"), "{text}");
    assert!(!text.contains("flip 0"), "the program ran: {text}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_missing_gdb_is_a_typed_error_with_the_install_hint() {
    let _guard = alone();
    let empty = work_dir("nopath");
    let output = damsel()
        .env("PATH", &empty)
        .args(["observe", "capture", "--format", "json", "--out"])
        .arg(empty.join("out"))
        .args(["--", "/bin/true"])
        .output()
        .expect("run damsel-cli");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(text.contains("tool_missing"), "{text}");
    assert!(text.contains("install the `gdb` package"), "{text}");
}

#[cfg(target_os = "linux")]
#[test]
fn limits_outside_what_is_allowed_are_refused() {
    let _guard = alone();
    let dir = work_dir("limits").join("out");
    for option in [
        ["--max-captures", "0"],
        ["--max-captures", "100000"],
        ["--timeout", "0"],
        ["--max-bytes", "10"],
    ] {
        let output = damsel()
            .args(["observe", "capture", "--format", "json"])
            .args(option)
            .arg("--out")
            .arg(&dir)
            .args(["--", "/bin/true"])
            .output()
            .expect("run damsel-cli");
        assert_eq!(output.status.code(), Some(1), "{option:?}: {output:?}");
        let text = String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr);
        assert!(text.contains("invalid_args"), "{option:?}: {text}");
    }
}

#[cfg(not(target_os = "linux"))]
#[test]
fn off_linux_the_command_answers_with_a_typed_error() {
    let output = damsel()
        .args([
            "observe",
            "capture",
            "--format",
            "json",
            "--out",
            "x",
            "--",
            "/bin/true",
        ])
        .output()
        .expect("run damsel-cli");
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(text.contains("unsupported_platform"), "{text}");
}

// ---- Review fixes (issue #520, PR #522) ----

/// The real gdb, for the shims below.
#[cfg(target_os = "linux")]
fn real_gdb() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
        .map(|dir| dir.join("gdb"))
        .find(|path| path.is_file())
        .expect("gdb on PATH")
}

/// A directory with an executable `name` that holds `body`, put in
/// front of PATH for one run.
#[cfg(target_os = "linux")]
fn shim_dir(name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let dir = work_dir("shim");
    let path = dir.join(name);
    std::fs::write(&path, body).expect("write shim");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    dir
}

#[cfg(target_os = "linux")]
fn path_with(front: &Path) -> std::ffi::OsString {
    let mut paths = vec![front.to_path_buf()];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").expect("PATH"),
    ));
    std::env::join_paths(paths).expect("join PATH")
}

/// Whether process `pid` is running (a zombie does not count).
#[cfg(target_os = "linux")]
fn alive(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => {
            let after = &stat[stat.rfind(')').expect("stat") + 1..];
            !matches!(after.trim_start().chars().next(), Some('Z' | 'X'))
        }
        Err(_) => false,
    }
}

#[cfg(target_os = "linux")]
fn parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after = &stat[stat.rfind(')')? + 1..];
    after.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(target_os = "linux")]
fn wait_until(seconds: u64, mut done: impl FnMut() -> bool) -> bool {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    while std::time::Instant::now() < until {
        if done() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    done()
}

#[cfg(target_os = "linux")]
fn kill_all(pids: &[u32]) {
    for pid in pids {
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status();
    }
}

#[cfg(target_os = "linux")]
#[test]
fn catching_is_by_system_call_number_so_a_gdb_without_the_names_still_works() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    // gdb 15.1 on arm64 has no `pkey_mprotect` in its table and refuses the
    // name. This gdb refuses every name in `catch syscall`.
    let dir = work_dir("shim-py");
    let python = dir.join("names.py");
    std::fs::write(
        &python,
        "import gdb\n_real = gdb.execute\ndef execute(command, *rest, **more):\n    parts = command.split()\n    if parts[:2] == ['catch', 'syscall'] and any(not part.isdigit() for part in parts[2:]):\n        raise gdb.error(\"Unknown syscall name '%s'.\" % parts[2])\n    return _real(command, *rest, **more)\ngdb.execute = execute\n",
    )
    .expect("write");
    let shim = shim_dir(
        "gdb",
        &format!(
            "#!/bin/sh\nexec {} -iex \"python exec(open('{}').read())\" \"$@\"\n",
            real_gdb().display(),
            python.display()
        ),
    );
    let out = work_dir("by-number").join("out");
    let report = json_of(
        damsel()
            .env("PATH", path_with(&shim))
            .args(["observe", "capture", "--format", "json", "--out"])
            .arg(&out)
            .arg("--")
            .arg(fixture())
            .arg("flip"),
    );
    assert_eq!(
        report["captures"].as_array().expect("captures").len(),
        1,
        "{report:#}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_fork_is_noted_because_the_child_is_not_followed() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    // gdb 15 does not catch system calls in a child that it keeps, and a
    // parent that waits for a held child would not go on: the child runs
    // untraced, and the report says so.
    let (report, _) = capture("forkflip", &[], &["forkflip"]);
    let notes = report["notes"].as_array().expect("notes");
    assert!(
        notes
            .iter()
            .any(|note| note["kind"] == "child_not_followed"),
        "{notes:?}"
    );
    assert_eq!(report["exit_status"], 0);
    assert_eq!(report["ended"], "exited");
}

/// Run `mode PIDFILE` of the fixture with a time limit of 3 s, and check
/// that the process whose pid it wrote is gone when `damsel` has ended.
#[cfg(target_os = "linux")]
fn time_limit_leaves_no(mode: &str) {
    let dir = work_dir(mode);
    let pidfile = dir.join("child.pid");
    // Files and not pipes: a child that holds a pipe open would hold up
    // the read of the output.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .args([
            "observe",
            "capture",
            "--format",
            "json",
            "--timeout",
            "3",
            "--out",
        ])
        .arg(dir.join("out"))
        .arg("--")
        .arg(fixture())
        .arg(mode)
        .arg(&pidfile)
        .stdin(std::process::Stdio::null())
        .stdout(std::fs::File::create(dir.join("stdout")).expect("file"))
        .stderr(std::fs::File::create(dir.join("stderr")).expect("file"))
        .status()
        .expect("run damsel-cli");
    assert!(output.success(), "{output:?}");
    let report: Value =
        serde_json::from_slice(&std::fs::read(dir.join("stdout")).expect("stdout")).expect("JSON");
    assert_eq!(report["ended"], "timeout");
    let child: u32 = std::fs::read_to_string(&pidfile)
        .expect("child pid")
        .trim()
        .parse()
        .expect("pid");
    let gone = wait_until(5, || !alive(child));
    kill_all(&[child]);
    assert!(gone, "process {child} is still running");
}

#[cfg(target_os = "linux")]
#[test]
fn at_the_time_limit_a_child_of_the_program_is_ended_too() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    time_limit_leaves_no("forkhang");
}

#[cfg(target_os = "linux")]
#[test]
fn at_the_time_limit_a_grandchild_whose_parent_has_exited_is_ended_too() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    time_limit_leaves_no("doublefork");
}

#[cfg(target_os = "linux")]
#[test]
fn a_child_that_outlives_a_program_that_exits_by_itself_is_ended() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let dir = work_dir("forkexit");
    let pidfile = dir.join("child.pid");
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .args(["observe", "capture", "--format", "json", "--out"])
        .arg(dir.join("out"))
        .arg("--")
        .arg(fixture())
        .arg("forkexit")
        .arg(&pidfile)
        .stdin(std::process::Stdio::null())
        .stdout(std::fs::File::create(dir.join("stdout")).expect("file"))
        .stderr(std::fs::File::create(dir.join("stderr")).expect("file"))
        .status()
        .expect("run damsel-cli");
    assert!(status.success(), "{status:?}");
    let report: Value =
        serde_json::from_slice(&std::fs::read(dir.join("stdout")).expect("stdout")).expect("JSON");
    assert_eq!(report["ended"], "exited", "{report:#}");
    let child: u32 = std::fs::read_to_string(&pidfile)
        .expect("child pid")
        .trim()
        .parse()
        .expect("pid");
    let gone = wait_until(5, || !alive(child));
    kill_all(&[child]);
    assert!(
        gone,
        "the child {child} of the exited program is still running"
    );
}

/// Run `forkhang` under `damsel`, send `signal` to `damsel`, and check
/// that neither gdb, the program nor its child is left.
#[cfg(target_os = "linux")]
fn nothing_is_left_after(signal: &str) {
    nothing_is_left_after_mode(signal, "forkhang");
}

#[cfg(target_os = "linux")]
fn nothing_is_left_after_mode(signal: &str, mode: &str) {
    let dir = work_dir("signal");
    let out = dir.join("out");
    let pidfile = dir.join("child.pid");
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_damsel-cli"));
    command
        .args([
            "observe",
            "capture",
            "--format",
            "json",
            "--timeout",
            "100",
            "--out",
        ])
        .arg(&out)
        .arg("--")
        .arg(fixture())
        .arg(mode)
        .arg(&pidfile)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut run = with_default_sigint(&mut command)
        .spawn()
        .expect("spawn damsel-cli");
    let log = out.join("capture.jsonl");
    let ready = wait_until(30, || {
        std::fs::read_to_string(&log).is_ok_and(|text| text.contains("\"event\":\"capture\""))
            && pidfile.is_file()
    });
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    let program = text
        .lines()
        .find(|line| line.contains("\"event\":\"running\""))
        .and_then(|line| serde_json::from_str::<Value>(line).ok())
        .and_then(|event| event["pid"].as_u64())
        .map(|pid| pid as u32);
    let (Some(program), true) = (program, ready) else {
        let _ = run.kill();
        panic!("the program did not get as far as its flip: {text}");
    };
    let gdb = parent_of(program).expect("gdb");
    let child: u32 = std::fs::read_to_string(&pidfile)
        .expect("child pid")
        .trim()
        .parse()
        .expect("pid");
    std::process::Command::new("kill")
        .args([&format!("-{signal}"), &run.id().to_string()])
        .status()
        .expect("kill");
    let ended = wait_until(20, || matches!(run.try_wait(), Ok(Some(_))));
    let gone = wait_until(10, || ![program, child, gdb].iter().any(|pid| alive(*pid)));
    let left: Vec<u32> = [program, child, gdb]
        .into_iter()
        .filter(|pid| alive(*pid))
        .collect();
    kill_all(&[program, child, gdb]);
    let _ = run.kill();
    assert!(ended, "damsel-cli did not end after {signal}");
    assert!(
        gone,
        "still running after {signal}: {left:?} (program {program}, child {child}, gdb {gdb})"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn sigterm_to_damsel_ends_the_run_and_leaves_no_process() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    nothing_is_left_after("TERM");
}

#[cfg(target_os = "linux")]
#[test]
fn sigint_to_damsel_ends_the_run_and_leaves_no_process() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    nothing_is_left_after("INT");
}

#[cfg(target_os = "linux")]
#[test]
fn killing_damsel_still_leaves_no_process() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    nothing_is_left_after("KILL");
}

#[cfg(target_os = "linux")]
#[test]
fn sigterm_to_damsel_leaves_no_grandchild_whose_parent_has_exited() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    nothing_is_left_after_mode("TERM", "doublefork");
}

#[cfg(target_os = "linux")]
#[test]
fn killing_damsel_leaves_no_grandchild_whose_parent_has_exited() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    nothing_is_left_after_mode("KILL", "doublefork");
}

/// A flip in two steps of memory that no caught call made writable.
#[cfg(target_os = "linux")]
fn two_step_of(mode: &str) {
    let (report, out) = capture(mode, &[], &[mode]);
    let captures = report["captures"].as_array().expect("captures");
    assert_eq!(captures.len(), 1, "{mode}: {report:#}");
    assert_eq!(captures[0]["kind"], "writable_to_executable", "{mode}");
    assert_eq!(captures[0]["old_prot"], "r--", "{mode}");
    assert_eq!(captures[0]["new_prot"], "r-x", "{mode}");
    let bytes = std::fs::read(out.join("capture-0001.bin")).expect("bytes");
    assert_eq!(&bytes[..written_code().len()], written_code(), "{mode}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_flip_in_two_steps_of_the_heap_is_captured() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    two_step_of("brk");
}

#[cfg(target_os = "linux")]
#[test]
fn a_flip_in_two_steps_of_data_and_bss_is_captured() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    two_step_of("data");
    two_step_of("bss");
}

#[cfg(target_os = "linux")]
#[test]
fn a_flip_in_two_steps_of_the_stack_is_captured() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    two_step_of("stack");
}

#[cfg(target_os = "linux")]
#[test]
fn a_flip_in_two_steps_of_memory_that_mremap_moved_is_captured() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    // R before the move, and R after it.
    two_step_of("moved");
    two_step_of("movedrw");
}

#[cfg(target_os = "linux")]
#[test]
fn a_read_only_file_page_is_not_a_flip_after_a_failed_request_for_write_or_an_unmap() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    // A call that asked for write and failed did not make the page
    // writable; a page that was unmapped holds no history for the next
    // mapping at its address.
    for mode in ["failw", "unmapped"] {
        let (report, _) = capture(mode, &[], &[mode]);
        assert_eq!(report["exit_status"], 0, "{mode}: {report:#}");
        assert_eq!(report["captures"], serde_json::json!([]), "{mode}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_flip_in_two_steps_is_captured() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    for (mode, old) in [("twostep", "r--"), ("nonerwx", "---")] {
        let (report, out) = capture(mode, &[], &[mode]);
        let captures = report["captures"].as_array().expect("captures");
        assert_eq!(captures.len(), 1, "{mode}: {report:#}");
        assert_eq!(captures[0]["kind"], "writable_to_executable", "{mode}");
        assert_eq!(captures[0]["old_prot"], old, "{mode}");
        let bytes = std::fs::read(out.join("capture-0001.bin")).expect("bytes");
        assert_eq!(&bytes[..written_code().len()], written_code(), "{mode}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn an_unreadable_page_does_not_drop_the_readable_ones() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, out) = capture("shortfile", &[], &["shortfile"]);
    let captures = report["captures"].as_array().expect("captures");
    assert_eq!(captures.len(), 1, "{report:#}");
    assert_eq!(captures[0]["size"], 4096, "{report:#}");
    let bytes = std::fs::read(out.join("capture-0001.bin")).expect("bytes");
    assert_eq!(&bytes[..written_code().len()], written_code());
    assert!(
        report["notes"].to_string().contains("unreadable"),
        "{report:#}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn the_note_of_an_unreadable_page_gives_the_address_of_that_page() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, _) = capture("shortfile", &[], &["shortfile"]);
    let saved = address_of(&report["captures"][0]);
    let notes = report["notes"].as_array().expect("notes");
    let note = notes
        .iter()
        .find(|note| note["why"] == "unreadable")
        .unwrap_or_else(|| panic!("no note for the unreadable page: {report:#}"));
    assert_eq!(note["size"], 4096, "{note}");
    assert_eq!(address_of(note), saved + 4096, "{note}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_program_ended_by_a_signal_is_reported_as_such() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, _) = capture("killed", &[], &["killed"]);
    assert_eq!(report["ended"], "exited", "{report:#}");
    assert_eq!(report["exit_status"], Value::Null, "{report:#}");
    assert_eq!(report["exit_signal"], 6, "{report:#}");
    let out = work_dir("killed-text").join("out");
    let output = damsel()
        .args(["observe", "capture", "--out"])
        .arg(&out)
        .arg("--")
        .arg(fixture())
        .arg("killed")
        .output()
        .expect("run");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("ended by signal 6 (SIGABRT)"), "{text}");
}

/// Start `hang` under `damsel` with `before` run in the shell first, wait
/// for the flip, and give back the child, the output directory and the
/// directory that holds its standard output.
#[cfg(target_os = "linux")]
fn start_hang(name: &str, before: &str) -> (std::process::Child, PathBuf, PathBuf) {
    let dir = work_dir(name);
    let out = dir.join("out");
    let mut command = std::process::Command::new("sh");
    command
        .arg("-c")
        .arg(format!("{before}exec \"$0\" \"$@\""))
        .arg(env!("CARGO_BIN_EXE_damsel-cli"))
        .args(["observe", "capture", "--format", "json", "--timeout", "100"])
        .arg("--out")
        .arg(&out)
        .arg("--")
        .arg(fixture())
        .arg("hang")
        .stdin(std::process::Stdio::null())
        .stdout(std::fs::File::create(dir.join("stdout")).expect("file"))
        .stderr(std::process::Stdio::null());
    let mut run = with_default_sigint(&mut command).spawn().expect("spawn");
    let log = out.join("capture.jsonl");
    let ready = wait_until(30, || {
        std::fs::read_to_string(&log).is_ok_and(|text| text.contains("\"event\":\"capture\""))
    });
    if !ready {
        let _ = run.kill();
        panic!("the program did not get as far as its flip");
    }
    (run, out, dir)
}

#[cfg(target_os = "linux")]
#[test]
fn an_interrupted_run_exits_non_zero_and_the_report_names_the_signal() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (mut run, _, dir) = start_hang("interrupted", "");
    std::process::Command::new("kill")
        .args(["-TERM", &run.id().to_string()])
        .status()
        .expect("kill");
    let ended = wait_until(20, || matches!(run.try_wait(), Ok(Some(_))));
    let status = run.try_wait().ok().flatten();
    let _ = run.kill();
    assert!(ended, "damsel-cli did not end after TERM");
    assert_eq!(status.and_then(|status| status.code()), Some(143));
    let report: Value =
        serde_json::from_slice(&std::fs::read(dir.join("stdout")).expect("stdout")).expect("JSON");
    assert_eq!(report["ended"], "interrupted", "{report:#}");
    assert_eq!(report["interrupted_by_signal"], 15, "{report:#}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_signal_that_the_caller_ignores_does_not_end_the_run() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    // As under `nohup`: SIGHUP is ignored when damsel starts.
    let (mut run, _, _) = start_hang("nohup", "trap '' HUP; ");
    std::process::Command::new("kill")
        .args(["-HUP", &run.id().to_string()])
        .status()
        .expect("kill");
    let ended_by_hup = wait_until(3, || matches!(run.try_wait(), Ok(Some(_))));
    std::process::Command::new("kill")
        .args(["-TERM", &run.id().to_string()])
        .status()
        .expect("kill");
    let ended = wait_until(20, || matches!(run.try_wait(), Ok(Some(_))));
    let _ = run.kill();
    assert!(!ended_by_hup, "SIGHUP ended a run that ignored it");
    assert!(ended, "damsel-cli did not end after TERM");
}

#[cfg(target_os = "linux")]
#[test]
fn a_program_file_without_execute_permission_gets_its_own_error() {
    use std::os::unix::fs::PermissionsExt;
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let dir = work_dir("noexec");
    let copy = dir.join("flip-no-x");
    std::fs::copy(fixture(), &copy).expect("copy");
    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    let (code, text, out) = error_text(&[], &copy);
    assert_eq!(code, Some(1), "{text}");
    assert!(text.contains("program_not_executable"), "{text}");
    assert!(!out.exists(), "the output directory was made");
}

#[cfg(target_os = "linux")]
#[test]
fn the_saved_bytes_are_the_bytes_that_the_page_holds_once_it_is_executable() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let rounds = 200;
    let counters = work_dir("race").join("counters.txt");
    let (report, out) = capture(
        "race",
        &["--max-captures", "400"],
        &["race", &rounds.to_string(), &counters.display().to_string()],
    );
    let captures = report["captures"].as_array().expect("captures");
    assert_eq!(captures.len(), rounds, "{}", report["notes"]);
    let text = std::fs::read_to_string(&counters).expect("counters");
    let finals: Vec<u64> = text
        .lines()
        .map(|line| line.parse().expect("number"))
        .collect();
    assert_eq!(finals.len(), rounds);
    for (index, final_value) in finals.iter().enumerate() {
        let bytes =
            std::fs::read(out.join(format!("capture-{:04}.bin", index + 1))).expect("bytes");
        let saved = u64::from_le_bytes(bytes[..8].try_into().expect("8 bytes"));
        assert_eq!(
            saved,
            *final_value,
            "capture {} differs from what the page holds",
            index + 1
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_call_that_failed_is_marked_and_a_real_flip_is_not() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, _) = capture("badcall", &[], &["badcall"]);
    let captures = report["captures"].as_array().expect("captures");
    let flag = |capture: &Value| {
        capture["call_failed"]
            .as_bool()
            .expect("call_failed is a bool")
    };
    assert_eq!(captures.iter().filter(|c| flag(c)).count(), 1, "{report:#}");
    assert_eq!(
        captures.iter().filter(|c| !flag(c)).count(),
        1,
        "{report:#}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_file_mapped_writable_and_executable_is_saved_with_its_code() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, out) = capture("wxfile", &[], &["wxfile"]);
    let captures = report["captures"].as_array().expect("captures");
    assert_eq!(captures.len(), 1, "{report:#}");
    assert_eq!(captures[0]["syscall"], "mmap");
    assert_eq!(captures[0]["kind"], "writable_and_executable");
    let bytes = std::fs::read(out.join("capture-0001.bin")).expect("bytes");
    assert_eq!(&bytes[..written_code().len()], written_code());
    assert!(
        !report["notes"].to_string().contains("holds no code"),
        "{report:#}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_shared_writable_mapping_of_a_memory_file_is_noted() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, _) = capture("memfd", &[], &["memfd"]);
    let notes = report["notes"].as_array().expect("notes");
    assert!(
        notes
            .iter()
            .any(|note| note["kind"] == "memfd_shared_writable"),
        "{notes:?}"
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn read_implies_exec_is_noted() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, _) = capture("rie", &[], &["rie"]);
    let notes = report["notes"].as_array().expect("notes");
    assert!(
        notes.iter().any(|note| note["kind"] == "read_implies_exec"),
        "{notes:?}"
    );
}

#[cfg(target_os = "linux")]
fn error_text(arguments: &[&str], program: &Path) -> (Option<i32>, String, PathBuf) {
    let out = work_dir("program-error").join("out");
    let output = damsel()
        .args(["observe", "capture", "--format", "json", "--out"])
        .arg(&out)
        .arg("--")
        .arg(program)
        .args(arguments)
        .output()
        .expect("run damsel-cli");
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    (output.status.code(), text, out)
}

#[cfg(target_os = "linux")]
#[test]
fn a_missing_program_a_script_and_a_32_bit_program_each_get_their_own_error() {
    let _guard = alone();
    let dir = work_dir("programs");
    let (code, text, out) = error_text(&[], &dir.join("nope"));
    assert_eq!(code, Some(1), "{text}");
    assert!(text.contains("program_not_found"), "{text}");
    assert!(
        !out.exists(),
        "the output directory was made for a program that is not there"
    );

    let script = dir.join("run.sh");
    std::fs::write(&script, "#!/bin/sh\necho hi\n").expect("write");
    let (code, text, _) = error_text(&[], &script);
    assert_eq!(code, Some(1), "{text}");
    assert!(
        text.contains("program_not_elf64") && text.contains("script"),
        "{text}"
    );

    let small = dir.join("small");
    let mut header = vec![0x7f, b'E', b'L', b'F', 1, 1, 1, 0];
    header.resize(64, 0);
    header[18] = 3; // EM_386
    std::fs::write(&small, header).expect("write");
    let (code, text, _) = error_text(&[], &small);
    assert_eq!(code, Some(1), "{text}");
    assert!(
        text.contains("unsupported_architecture") && text.contains("32-bit"),
        "{text}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_log_over_the_limit_gives_a_partial_result_with_a_note() {
    if !on_path("gdb") {
        return;
    }
    let _guard = alone();
    // A gdb that answers the probes like gdb and writes a log of about
    // 70 MiB when it is asked to run the script.
    let shim = shim_dir(
        "gdb",
        &format!(
            "#!/bin/sh\ncase \"$*\" in *--version*|*\"python print\"*) exec {} \"$@\";; esac\nlog=\"$DAMSEL_CAPTURE_DIR/capture.jsonl\"\nprintf '%s\\n' '{{\"event\":\"start\",\"script_version\":1,\"gdb_version\":\"15.1\",\"arch\":\"i386:x86-64\"}}' '{{\"event\":\"running\",\"pid\":1}}' > \"$log\"\nyes '{{\"event\":\"note\",\"kind\":\"padding\",\"why\":\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"}}' | head -n 700000 >> \"$log\"\nexit 0\n",
            real_gdb().display()
        ),
    );
    let out = work_dir("biglog").join("out");
    let report = json_of(
        damsel()
            .env("PATH", path_with(&shim))
            .args(["observe", "capture", "--format", "json", "--out"])
            .arg(&out)
            .args(["--", "/bin/true"]),
    );
    let notes = report["notes"].to_string();
    assert!(notes.contains("log_cut"), "{notes}");
}

#[cfg(target_os = "linux")]
#[test]
fn gdb_does_not_start_the_program_through_a_shell() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let dir = work_dir("shell");
    let marker = dir.join("shell-ran");
    let shell = shim_dir(
        "myshell",
        &format!(
            "#!/bin/sh\ntouch {}\nexec /bin/sh \"$@\"\n",
            marker.display()
        ),
    );
    let out = dir.join("out");
    let report = json_of(
        damsel()
            .env("SHELL", shell.join("myshell"))
            .args(["observe", "capture", "--format", "json", "--out"])
            .arg(&out)
            .arg("--")
            .arg(fixture())
            .arg("none"),
    );
    assert_eq!(report["exit_status"], 0, "{report:#}");
    assert!(!marker.exists(), "the program was started through $SHELL");
}

#[cfg(target_os = "linux")]
#[test]
fn only_the_known_setting_names_are_removed_from_the_programs_environment() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let dir = work_dir("envname");
    let marker = dir.join("injected");
    let out = dir.join("out");
    // A name from the caller's environment that is also a gdb command.
    let name = format!("DAMSEL_CAPTURE_X\nshell touch {}", marker.display());
    let output = damsel()
        .env(&name, "1")
        .args(["observe", "capture", "--format", "json", "--out"])
        .arg(&out)
        .arg("--")
        .arg(fixture())
        .arg("none")
        .output()
        .expect("run damsel-cli");
    assert!(output.status.success(), "{output:?}");
    assert!(
        !marker.exists(),
        "a command in an environment name ran in gdb"
    );
}

/// The address in the file the fixture wrote.
#[cfg(target_os = "linux")]
fn address_in(file: &Path) -> u64 {
    let text = std::fs::read_to_string(file).expect("address file");
    u64::from_str_radix(text.trim(), 16).expect("hex address")
}

/// `mode FILE` of the fixture: the one capture covers the page with the
/// code (its address is in FILE), the code is in the saved bytes there, and
/// the protection went from `old` to `r-x`.
#[cfg(target_os = "linux")]
fn growsdown_of(mode: &str, old: &str) {
    let file = work_dir(mode).join("address");
    let (report, out) = capture(mode, &[], &[mode, file.to_str().expect("utf-8 path")]);
    assert_eq!(report["exit_status"], 0, "{mode}: {report:#}");
    let captures = report["captures"].as_array().expect("captures");
    assert_eq!(captures.len(), 1, "{mode}: {report:#}");
    assert_eq!(captures[0]["kind"], "writable_to_executable", "{mode}");
    assert_eq!(captures[0]["old_prot"], old, "{mode}");
    assert_eq!(captures[0]["new_prot"], "r-x", "{mode}");
    let code = address_in(&file);
    let start = address_of(&captures[0]);
    let size = captures[0]["size"].as_u64().expect("size");
    assert!(
        start <= code && code < start + size,
        "{mode}: the page with the code ({code:#x}) is not in {start:#x}+{size}"
    );
    let bytes = std::fs::read(out.join("capture-0001.bin")).expect("bytes");
    let at = (code - start) as usize;
    assert_eq!(
        &bytes[at..at + written_code().len()],
        written_code(),
        "{mode}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_flip_of_the_stack_through_prot_growsdown_in_one_call_is_captured() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    growsdown_of("growone", "rw-");
}

#[cfg(target_os = "linux")]
#[test]
fn a_flip_of_the_stack_through_prot_growsdown_in_two_calls_is_captured() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    growsdown_of("growtwo", "r--");
}

#[cfg(target_os = "linux")]
fn one_capture_of(mode: &str, syscall: &str, old: &str) -> Value {
    let (report, out) = capture(mode, &[], &[mode]);
    assert_eq!(report["exit_status"], 0, "{mode}: {report:#}");
    let captures = report["captures"].as_array().expect("captures");
    assert_eq!(captures.len(), 1, "{mode}: {report:#}");
    assert_eq!(captures[0]["kind"], "writable_to_executable", "{mode}");
    assert_eq!(captures[0]["syscall"], syscall, "{mode}");
    assert_eq!(captures[0]["old_prot"], old, "{mode}");
    assert_eq!(captures[0]["new_prot"], "r-x", "{mode}");
    let bytes = std::fs::read(out.join("capture-0001.bin")).expect("bytes");
    assert_eq!(&bytes[..written_code().len()], written_code(), "{mode}");
    report
}

#[cfg(target_os = "linux")]
#[test]
fn a_second_mapping_of_shared_memory_that_mremap_makes_is_followed() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    // R, then mremap with an old size of 0 (a second mapping), then RX of
    // the second; and RW kept in the first while the second is made R, RX.
    one_capture_of("alias", "mprotect", "r--");
    one_capture_of("aliasrw", "mprotect", "r--");
}

#[cfg(target_os = "linux")]
#[test]
fn a_sysv_segment_attached_executable_after_it_was_attached_writable_is_captured() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    one_capture_of("shm", "shmat", "rw-");
}

#[cfg(target_os = "linux")]
#[test]
fn a_sysv_segment_attached_writable_and_executable_is_noted() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, _) = capture("shmrwx", &[], &["shmrwx"]);
    assert_eq!(report["exit_status"], 0, "{report:#}");
    let notes = report["notes"].as_array().expect("notes");
    assert!(
        notes.iter().any(|note| {
            note["kind"] == "writable_and_executable_mapping" && note["syscall"] == "shmat"
        }),
        "{notes:?}"
    );
}

/// The notes of `report` of this `kind`.
#[cfg(target_os = "linux")]
fn notes_of<'a>(report: &'a Value, kind: &str) -> Vec<&'a Value> {
    report["notes"]
        .as_array()
        .expect("notes")
        .iter()
        .filter(|note| note["kind"] == kind)
        .collect()
}

#[cfg(target_os = "linux")]
#[test]
fn a_segment_attached_read_only_after_it_was_written_is_followed_to_its_flip() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    // RW attach and write; a second attach without write; mprotect R+X of
    // the second: the segment was written, so this is a flip.
    one_capture_of("shmro2", "mprotect", "r--");
}

#[cfg(target_os = "linux")]
#[test]
fn a_segment_that_is_writable_at_one_address_and_executable_at_another_is_noted_in_both_orders() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    // RW first, then R+X (captured at the attach; a later write through
    // the first is not seen), and R+X first, then RW.
    for mode in ["shm", "shmrev"] {
        let (report, _) = capture(mode, &[], &[mode]);
        assert_eq!(report["exit_status"], 0, "{mode}: {report:#}");
        let notes = notes_of(&report, "shared_writable_and_executable");
        assert_eq!(notes.len(), 1, "{mode}: {report:#}");
        assert_eq!(notes[0]["syscall"], "shmat", "{mode}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_second_mapping_that_mremap_makes_of_shared_memory_is_noted() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    for mode in ["alias", "aliasrw"] {
        let (report, _) = capture(mode, &[], &[mode]);
        let notes = notes_of(&report, "shared_mapping_aliased");
        assert_eq!(notes.len(), 1, "{mode}: {report:#}");
        assert_eq!(notes[0]["syscall"], "mremap", "{mode}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn history_is_dropped_for_a_segment_that_is_detached() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    no_flip_of("shmdt");
}

#[cfg(target_os = "linux")]
#[test]
fn a_detach_that_leaves_the_memory_in_place_does_not_drop_its_write_history() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    // The call succeeds, but the page at its address is not what went away.
    one_capture_of("dtdrop", "mprotect", "r--");
}

#[cfg(target_os = "linux")]
#[test]
fn a_detach_of_an_attachment_that_mprotect_split_forgets_all_its_parts() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    no_flip_of("dtsplit");
}

#[cfg(target_os = "linux")]
#[test]
fn a_detach_of_an_address_with_no_mapping_forgets_the_attachment_above_it() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    // Nothing starts at the address, the kernel detaches the pages above it.
    no_flip_of("dthole");
}

#[cfg(target_os = "linux")]
#[test]
fn the_note_of_a_segment_pair_is_made_once_however_often_mprotect_repeats() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, _) = capture("shmagain", &[], &["shmagain"]);
    assert_eq!(report["exit_status"], 0, "{report:#}");
    let notes = notes_of(&report, "shared_writable_and_executable");
    assert_eq!(notes.len(), 1, "{report:#}");
    assert_eq!(notes[0]["syscall"], "mprotect", "{report:#}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_segment_attached_again_at_the_same_addresses_after_a_detach_is_noted_again() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, _) = capture("shmreattach", &[], &["shmreattach"]);
    assert_eq!(report["exit_status"], 0, "{report:#}");
    let notes = notes_of(&report, "shared_writable_and_executable");
    assert_eq!(notes.len(), 2, "{report:#}");
}

/// A copy of the fixture whose ELF interpreter is a path that is not
/// there: the program cannot start, whatever gdb does.
#[cfg(target_os = "linux")]
fn fixture_without_interpreter(dir: &Path) -> Option<PathBuf> {
    let mut bytes = std::fs::read(fixture()).expect("read the fixture");
    let needle = b"/lib64/ld-linux-x86-64.so.2\0";
    let alt = b"/lib/ld-linux-aarch64.so.1\0";
    let at = bytes
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|at| (at, needle.len()))
        .or_else(|| {
            bytes
                .windows(alt.len())
                .position(|window| window == alt)
                .map(|at| (at, alt.len()))
        })?;
    // The same length, a name that is not there.
    bytes[at.0 + 1..at.0 + 6].copy_from_slice(b"nonex");
    let program = dir.join("no-interpreter");
    std::fs::write(&program, bytes).expect("write the copy");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    Some(program)
}

#[cfg(target_os = "linux")]
#[test]
fn a_program_that_cannot_start_under_gdb_is_a_tool_failure_and_not_a_report() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let dir = work_dir("nointerp");
    let Some(program) = fixture_without_interpreter(&dir) else {
        eprintln!("skipped: the fixture has no known interpreter path");
        return;
    };
    let output = damsel()
        .args(["observe", "capture", "--format", "json", "--out"])
        .arg(dir.join("out"))
        .arg("--")
        .arg(&program)
        .arg("none")
        .output()
        .expect("run damsel-cli");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("tool_failed") || stderr.contains("tool_failed"),
        "{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains("ptrace") || stderr.contains("ptrace"),
        "{stdout}\n{stderr}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_full_table_of_written_segments_is_noted_and_a_later_executable_attach_is_captured() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    // More segments than the table holds (2,048), each attached writable.
    let (report, _) = capture("shmcapdt", &[], &["shmcapdt", "2100"]);
    assert_eq!(report["exit_status"], 0, "{report:#}");
    assert_eq!(
        notes_of(&report, "writable_history_full").len(),
        1,
        "{report:#}"
    );
    let captures = report["captures"].as_array().expect("captures");
    assert_eq!(captures.len(), 1, "{report:#}");
    assert_eq!(captures[0]["syscall"], "shmat", "{report:#}");
    assert_eq!(captures[0]["kind"], "writable_to_executable", "{report:#}");
}

#[cfg(target_os = "linux")]
#[test]
fn memory_made_executable_by_mprotect_beside_a_writable_attachment_is_noted_in_both_orders() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    // R made R+X, then RW attached: noted at the second attach.
    let (report, _) = capture("shmrev2", &[], &["shmrev2"]);
    assert_eq!(report["exit_status"], 0, "{report:#}");
    let notes = notes_of(&report, "shared_writable_and_executable");
    assert_eq!(notes.len(), 1, "{report:#}");
    assert_eq!(notes[0]["syscall"], "shmat", "{report:#}");
    // RW and R attached, the second made R+X: noted at the mprotect.
    let (report, _) = capture("shmro2late", &[], &["shmro2late"]);
    assert_eq!(report["exit_status"], 0, "{report:#}");
    let notes = notes_of(&report, "shared_writable_and_executable");
    assert_eq!(notes.len(), 1, "{report:#}");
    assert_eq!(notes[0]["syscall"], "mprotect", "{report:#}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_segment_with_id_zero_gets_the_note_too() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    // The first segment of an IPC namespace has id 0, and the memory map
    // shows that id as the inode: a fresh namespace makes that certain.
    let (report, _) = capture("shmrev0", &[], &["shmrev0"]);
    if report["exit_status"] == 77 {
        eprintln!("skipped: the program may not make an IPC namespace here");
        return;
    }
    assert_eq!(report["exit_status"], 0, "{report:#}");
    let notes = notes_of(&report, "shared_writable_and_executable");
    assert_eq!(notes.len(), 1, "{report:#}");
    assert_eq!(notes[0]["syscall"], "shmat", "{report:#}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_mapping_made_writable_again_by_mprotect_beside_an_executable_one_is_noted() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, _) = capture("wlate", &[], &["wlate"]);
    assert_eq!(report["exit_status"], 0, "{report:#}");
    assert_eq!(
        report["captures"].as_array().expect("captures").len(),
        1,
        "{report:#}"
    );
    let notes = notes_of(&report, "shared_writable_and_executable");
    assert_eq!(notes.len(), 1, "{report:#}");
    assert_eq!(notes[0]["syscall"], "mprotect", "{report:#}");
}

#[cfg(target_os = "linux")]
#[test]
fn past_the_table_a_written_segment_attached_read_only_and_made_executable_is_captured() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, out) = capture("capro", &[], &["capro", "2100"]);
    assert_eq!(report["exit_status"], 0, "{report:#}");
    assert_eq!(
        notes_of(&report, "writable_history_full").len(),
        1,
        "{report:#}"
    );
    let captures = report["captures"].as_array().expect("captures");
    assert_eq!(captures.len(), 1, "{report:#}");
    assert_eq!(captures[0]["syscall"], "mprotect", "{report:#}");
    let bytes = std::fs::read(out.join("capture-0001.bin")).expect("bytes");
    assert_eq!(&bytes[..written_code().len()], written_code());
}

#[cfg(target_os = "linux")]
#[test]
fn a_program_that_holds_many_attachments_still_gets_the_note_for_a_segment_attached_both_ways() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, _) = capture("shmheld", &[], &["shmheld", "2100"]);
    assert_eq!(report["exit_status"], 0, "{report:#}");
    assert_eq!(
        notes_of(&report, "shared_writable_and_executable").len(),
        1,
        "{report:#}"
    );
}

/// The text of `damsel observe capture --help`, in one line.
#[cfg(target_os = "linux")]
fn capture_help() -> String {
    let output = damsel()
        .args(["observe", "capture", "--help"])
        .output()
        .expect("run damsel-cli");
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(target_os = "linux")]
#[test]
fn the_help_says_what_is_not_seen_of_memory_mapped_twice_and_of_a_pair_that_is_killed() {
    let help = capture_help();
    for phrase in [
        // Memory that is writable at one address and executable at another.
        "memory that is writable at one address and executable at another at the same time",
        // A program that kills damsel and gdb is not prevented from leaving
        // its processes.
        "kills both `damsel` and gdb leaves its processes running",
        // A cut log exits 0 although the run ended as gdb_stopped.
        "except when the log was cut",
    ] {
        assert!(help.contains(phrase), "the help lacks: {phrase}");
    }
}

/// Each ends with a read-only file page made RX where writable memory
/// was before: not a flip.
#[cfg(target_os = "linux")]
fn no_flip_of(mode: &str) {
    let (report, _) = capture(mode, &[], &[mode]);
    assert_eq!(report["exit_status"], 0, "{mode}: {report:#}");
    assert_eq!(
        report["captures"],
        serde_json::json!([]),
        "{mode}: {report:#}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn history_is_dropped_for_the_tail_that_mremap_cuts_off_in_place() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    no_flip_of("shrinktail");
}

#[cfg(target_os = "linux")]
#[test]
fn history_is_dropped_for_the_address_that_mremap_fixed_replaces() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    no_flip_of("mremapfixed");
}

#[cfg(target_os = "linux")]
#[test]
fn history_is_dropped_when_the_program_executes_another_program() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    no_flip_of("execold");
}

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
#[test]
fn an_address_with_a_tag_in_its_top_byte_is_found() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let (report, _) = capture("tagged", &[], &["tagged"]);
    if report["exit_status"] == 77 {
        // Only a kernel without the tagged address ABI is a reason to skip,
        // and in CI the arm64 kernel has it: a skip there would hide that
        // the arm64 masking is not exercised.
        assert!(
            std::env::var_os("CI").is_none(),
            "the fixture found no tagged address ABI in the kernel of this CI job: {report:#}"
        );
        eprintln!("skipped: no tagged address ABI in this kernel");
        return;
    }
    assert_eq!(report["exit_status"], 0, "{report:#}");
    let captures = report["captures"].as_array().expect("captures");
    assert_eq!(captures.len(), 1, "{report:#}");
    assert_eq!(captures[0]["old_prot"], "r--");
    assert_eq!(address_of(&captures[0]) >> 56, 0, "the address is untagged");
}

#[cfg(target_os = "linux")]
#[test]
fn a_child_that_kills_gdb_is_ended_and_the_run_exits_non_zero_with_a_note() {
    if !tools_here() {
        return;
    }
    let _guard = alone();
    let dir = work_dir("killgdb");
    let pidfile = dir.join("child.pid");
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .args(["observe", "capture", "--format", "json", "--out"])
        .arg(dir.join("out"))
        .arg("--")
        .arg(fixture())
        .arg("killgdb")
        .arg(&pidfile)
        .stdin(std::process::Stdio::null())
        .stdout(std::fs::File::create(dir.join("stdout")).expect("file"))
        .stderr(std::fs::File::create(dir.join("stderr")).expect("file"))
        .status()
        .expect("run damsel-cli");
    let child: Option<u32> = std::fs::read_to_string(&pidfile)
        .ok()
        .and_then(|text| text.trim().parse().ok());
    let still_there = child.is_some_and(|child| !wait_until(5, || !alive(child)));
    if let Some(child) = child {
        kill_all(&[child]);
    }
    let report: Value =
        serde_json::from_slice(&std::fs::read(dir.join("stdout")).expect("stdout")).expect("JSON");
    assert_eq!(report["ended"], "gdb_stopped", "{report:#}");
    assert!(
        report["notes"]
            .as_array()
            .expect("notes")
            .iter()
            .any(|note| note["kind"] == "gdb_stopped"
                && note["why"]
                    .as_str()
                    .is_some_and(|why| why.contains("it was killed or it failed"))),
        "{report:#}"
    );
    // The note says how gdb ended: here the child killed it.
    assert!(
        report["notes"]
            .as_array()
            .expect("notes")
            .iter()
            .any(|note| note["kind"] == "gdb_stopped"
                && note["why"]
                    .as_str()
                    .is_some_and(|why| why.contains("gdb was ended by signal 9"))),
        "{report:#}"
    );
    assert_eq!(status.code(), Some(3), "{status:?}");
    assert!(
        !still_there,
        "the child {child:?} of the program is still running"
    );
}
