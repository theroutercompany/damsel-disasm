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
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One test at a time: gdb stops and restarts a program per system call,
/// and four helpers share the machine.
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
        "damsel-observe-capture-{name}-{}-{nanos}-{}",
        std::process::id(),
        DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create work dir");
    dir.canonicalize().expect("real path of the work dir")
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
        let dir = work_dir("fixture");
        let program = dir.join("flip");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/observe/flip.c");
        let output = std::process::Command::new("cc")
            .args(["-O0", "-g0", "-o"])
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
    let report = json_of(
        damsel()
            .args(["observe", "capture", "--format", "json"])
            .args(extra)
            .arg("--out")
            .arg(&out)
            .arg("--")
            .arg(fixture())
            .args(arguments),
    );
    (report, out)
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
