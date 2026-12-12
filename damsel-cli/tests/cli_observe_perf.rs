//! `damsel observe perf` through the built binary.
//!
//! The import tests read saved `perf script` text (the fixed field
//! list of the command) whose module is a small ELF file that the test
//! writes itself, so that no compiler and no perf are needed. Its text
//! sits at file offset 0x1000 but address 0x11000, so a file offset
//! (what perf prints) and a static address differ.
//!
//! The live test records that program with the real `perf`. It is
//! skipped, with the reason printed, where perf is not installed or the
//! kernel refuses it to this user (`perf_event_paranoid` is 3 or 4 on
//! many CI machines and distributions); the job does not install perf,
//! so the parser and report tests above carry the command there.

#![cfg(unix)]
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

use assert_cmd::Command;
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

fn work_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damsel-observe-perf-{name}-{}-{nanos}-{}",
        std::process::id(),
        DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create work dir");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    dir.canonicalize().expect("real path of the work dir")
}

/// One test at a time that writes a program and runs it: a program started
/// by another thread between the write and the close would hold the file
/// open for writing, and running it would fail with "text file busy".
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn alone() -> std::sync::MutexGuard<'static, ()> {
    ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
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

fn error_of(command: &mut Command, exit: i32) -> String {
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
    String::from_utf8_lossy(&text).into_owned()
}

/// Where the text is in the file, and where it is meant to be.
const TEXT_OFFSET: u64 = 0x1000;
const TEXT: u64 = 0x11000;
/// Static addresses of the functions of the test program.
const HOT: u64 = TEXT + 0x20;
const WARM: u64 = TEXT + 0x40;
const NEVER: u64 = TEXT + 0x60;

fn u16le(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}
fn u32le(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}
fn u64le(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// x86-64 code of the test program: `_start` calls `hot` and `warm`
/// and exits; `hot` and `warm` count a register down (`hot` four times
/// as long); `never` is not called. Each function is 0x20 bytes.
fn code() -> Vec<u8> {
    let mut code = vec![
        0xe8, 0x1b, 0x00, 0x00, 0x00, // call hot
        0xe8, 0x36, 0x00, 0x00, 0x00, // call warm
        0x31, 0xff, // xor edi, edi
        0xb8, 0xe7, 0x00, 0x00, 0x00, // mov eax, 231 (exit_group)
        0x0f, 0x05, // syscall
        0x0f, 0x0b, // ud2
    ];
    code.resize(0x20, 0xcc);
    for count in [0x3000_0000u32, 0x0c00_0000] {
        code.push(0xb9); // mov ecx, count
        code.extend_from_slice(&count.to_le_bytes());
        code.extend_from_slice(&[0xff, 0xc9, 0x75, 0xfc, 0xc3]); // dec ecx; jnz -4; ret
        code.resize(code.len().div_ceil(0x20) * 0x20, 0xcc);
    }
    code.push(0xc3); // never: ret
    code.resize(0x80, 0xcc);
    code
}

/// The test program as an ELF file. Two `PT_LOAD` segments: the
/// headers (file offset 0, address 0) and the code (file offset 0x1000,
/// address 0x11000). Sections: `.text`, `.symtab`, `.strtab`,
/// `.shstrtab`. `symbols` says whether the file keeps its function
/// names.
fn program(symbols: bool) -> Vec<u8> {
    let code = code();
    let code_len = code.len() as u64;
    let strtab = b"\0_start\0hot\0warm\0never\0";
    // (name, value, size)
    let functions: [(u32, u64, u64); 4] = [
        (1, TEXT, 0x20),
        (8, HOT, 0x20),
        (12, WARM, 0x20),
        (17, NEVER, 0x20),
    ];
    let mut symtab = vec![0u8; 24];
    if symbols {
        for (name, value, size) in functions {
            u32le(&mut symtab, name);
            symtab.push(0x12);
            symtab.push(0);
            u16le(&mut symtab, 1);
            u64le(&mut symtab, value);
            u64le(&mut symtab, size);
        }
    }
    let shstrtab = b"\0.text\0.symtab\0.strtab\0.shstrtab\0";

    let mut file = vec![0u8; TEXT_OFFSET as usize];
    file.extend_from_slice(&code);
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
    u16le(&mut header, 62); // EM_X86_64
    u32le(&mut header, 1);
    u64le(&mut header, TEXT);
    u64le(&mut header, HEADER);
    u64le(&mut header, sections_at);
    u32le(&mut header, 0);
    u16le(&mut header, HEADER as u16);
    u16le(&mut header, PROGRAM_HEADER as u16);
    u16le(&mut header, 2);
    u16le(&mut header, 64);
    u16le(&mut header, sections.len() as u16);
    u16le(&mut header, sections.len() as u16 - 1);
    let headers_len = HEADER + 2 * PROGRAM_HEADER;
    for (flags, offset, address, size) in [
        (4u32, 0u64, 0u64, headers_len),
        (5, TEXT_OFFSET, TEXT, code_len),
    ] {
        u32le(&mut header, 1);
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

fn write_program(path: &Path, symbols: bool) {
    std::fs::write(path, program(symbols)).expect("write the test program");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

/// Saved `perf script` text of `samples` at (file offset, count) places
/// of `module`, in the fixed field list of the command.
fn script_text(module: &Path, places: &[(u64, u32)]) -> String {
    let mut text = String::new();
    let mut time = 1_000_000u64;
    for (offset, count) in places {
        for _ in 0..*count {
            time += 2000;
            text.push_str(&format!(
                "prog 4242/4242 {}.{:06}: 2004008 cpu-clock: \n\t{:>16x} ({}+{offset:#x})\n\n",
                time / 1_000_000,
                time % 1_000_000,
                0x5555_0000_0000u64 + offset,
                module.display(),
            ));
        }
    }
    text
}

fn perf_json(import: &Path, more: &[&std::ffi::OsStr]) -> Value {
    json_of(
        damsel()
            .args(["observe", "perf", "--format", "json", "--import"])
            .arg(import)
            .args(more),
    )
}

fn function<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["functions"]
        .as_array()
        .expect("functions")
        .iter()
        .find(|function| function["name"] == name)
        .unwrap_or_else(|| panic!("no function {name}: {report:#}"))
}

fn module<'a>(report: &'a Value, path: &Path) -> &'a Value {
    report["modules"]
        .as_array()
        .expect("modules")
        .iter()
        .find(|module| module["path"] == path.to_str().expect("utf-8"))
        .unwrap_or_else(|| panic!("no module {}: {report:#}", path.display()))
}

#[cfg(target_os = "linux")]
#[test]
fn saved_samples_give_heat_per_function_and_coverage_of_the_symbols_of_the_file() {
    let dir = work_dir("import");
    let program_path = dir.join("burner");
    write_program(&program_path, true);
    // hot: 6 samples at file offset 0x1020+, warm: 3, and 1 in the loader.
    let script = dir.join("samples.txt");
    std::fs::write(
        &script,
        script_text(&program_path, &[(0x1024, 4), (0x1028, 2), (0x1044, 3)]),
    )
    .expect("write");
    let report = perf_json(&script, &[]);
    assert_eq!(report["command"], "observe perf");
    assert_eq!(report["run"]["mode"], "import");
    assert_eq!(report["samples"], 9);
    assert_eq!(report["event"], "cpu-clock");

    let hot = function(&report, "hot");
    assert_eq!(hot["address"], format!("{HOT:#x}"));
    assert_eq!(hot["self_samples"], 6);
    assert_eq!(hot["source"], "elf_symbols");
    assert_eq!(report["functions"][0]["name"], "hot");
    assert_eq!(function(&report, "warm")["self_samples"], 3);
    assert_eq!(hot["self_percent"], 66.67);

    let module = module(&report, &program_path);
    assert_eq!(module["state"], "read");
    assert_eq!(module["identity"], "unverified");
    assert_eq!(module["functions_known"], 4);
    assert_eq!(module["functions_sampled"], 2);
    assert_eq!(module["coverage_percent"], 50.0);
    assert_eq!(module["known_from"], "symbols");

    let text = String::from_utf8(
        damsel()
            .args(["observe", "perf", "--import"])
            .arg(&script)
            .output()
            .expect("run")
            .stdout,
    )
    .expect("text");
    assert!(text.contains("9 samples"), "{text}");
    assert!(text.contains("hot"), "{text}");
    assert!(text.contains("2 of 4 functions"), "{text}");
    let hot_line = text.find("hot").expect("hot");
    let warm_line = text.find("warm").expect("warm");
    assert!(hot_line < warm_line, "{text}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_stripped_file_reports_its_module_and_says_that_no_function_is_known() {
    let dir = work_dir("stripped");
    let program_path = dir.join("stripped");
    write_program(&program_path, false);
    let script = dir.join("samples.txt");
    std::fs::write(&script, script_text(&program_path, &[(0x1024, 3)])).expect("write");
    let report = perf_json(&script, &[]);
    assert!(
        report["functions"]
            .as_array()
            .expect("functions")
            .is_empty()
    );
    let module = module(&report, &program_path);
    assert_eq!(module["samples_without_function"], 3);
    assert_eq!(module["functions_known"], 0);
}

#[cfg(target_os = "linux")]
#[test]
fn the_project_beside_the_file_names_the_function_the_analyst_renamed() {
    let dir = work_dir("project");
    let program_path = dir.join("burner");
    write_program(&program_path, true);
    damsel()
        .arg("analyze")
        .arg(&program_path)
        .assert()
        .success();
    std::fs::set_permissions(
        dir.join("burner.damsel"),
        std::fs::Permissions::from_mode(0o755),
    )
    .expect("chmod");
    damsel()
        .arg("annotate")
        .arg(dir.join("burner.damsel"))
        .args(["--function", "hot", "--rename", "spin_long"])
        .assert()
        .success();
    let script = dir.join("samples.txt");
    std::fs::write(&script, script_text(&program_path, &[(0x1024, 5)])).expect("write");
    let report = perf_json(&script, &[]);
    let named = function(&report, "spin_long");
    assert_eq!(named["source"], "project");
    assert_eq!(named["address"], format!("{HOT:#x}"));
    let module = module(&report, &program_path);
    assert_eq!(module["known_from"], "project");
    assert_eq!(module["project"]["used"], true);
}

#[cfg(target_os = "linux")]
#[test]
fn text_that_perf_did_not_print_is_counted_and_not_guessed_at() {
    let dir = work_dir("unknown");
    let program_path = dir.join("burner");
    write_program(&program_path, true);
    let mut text = script_text(&program_path, &[(0x1024, 2)]);
    text.push_str("this is not perf output\n\x1b[2Jneither is this\n");
    let script = dir.join("samples.txt");
    std::fs::write(&script, text).expect("write");
    let report = perf_json(&script, &[]);
    assert_eq!(report["samples"], 2);
    assert_eq!(report["unknown_lines"], 2);
    let shown = damsel()
        .args(["observe", "perf", "--import"])
        .arg(&script)
        .output()
        .expect("run");
    let text = String::from_utf8(shown.stdout).expect("text");
    assert!(text.contains("not understood"), "{text}");
    assert!(!text.contains('\x1b'), "{text:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_file_name_in_saved_samples_cannot_drive_the_terminal() {
    let dir = work_dir("escapes");
    let script = dir.join("samples.txt");
    std::fs::write(
        &script,
        "prog 1/1 1.000000: 1 cpu-clock: \n\t   401000 (/tmp/evil\x1b[2Jname/x+0x1000)\n\n",
    )
    .expect("write");
    let output = damsel()
        .args(["observe", "perf", "--import"])
        .arg(&script)
        .output()
        .expect("run");
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).expect("text");
    assert!(!text.contains('\x1b'), "{text:?}");
    assert!(text.contains("evil\\x1b[2Jname"), "{text}");
}

#[cfg(target_os = "linux")]
#[test]
fn an_import_that_is_not_there_or_not_a_file_is_a_typed_error() {
    let dir = work_dir("missing");
    let error = error_of(
        damsel()
            .args(["observe", "perf", "--format", "json", "--import"])
            .arg(dir.join("nothing")),
        1,
    );
    assert!(error.contains("perf_data_not_found"), "{error}");
    let error = error_of(
        damsel()
            .args(["observe", "perf", "--format", "json", "--import"])
            .arg(&dir),
        1,
    );
    assert!(error.contains("perf_data_not_found"), "{error}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_perf_that_is_not_there_is_a_typed_error_with_the_way_to_install_it() {
    let _alone = alone();
    let dir = work_dir("data");
    let data = dir.join("perf.data");
    let mut bytes = b"PERFILE2".to_vec();
    bytes.resize(4096, 0);
    std::fs::write(&data, bytes).expect("write");
    let error = error_of(
        damsel()
            .args(["observe", "perf", "--format", "json", "--perf"])
            .arg(dir.join("no-such-perf"))
            .arg("--import")
            .arg(&data),
        1,
    );
    assert!(error.contains("tool_missing"), "{error}");
    assert!(error.contains("linux-tools"), "{error}");
    // A program that is no perf is refused with what it printed.
    let fake = dir.join("fake-perf");
    std::fs::write(
        &fake,
        "#!/bin/sh\necho 'please install linux-tools-x'\nexit 2\n",
    )
    .expect("write");
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let error = error_of(
        damsel()
            .args(["observe", "perf", "--format", "json", "--perf"])
            .arg(&fake)
            .arg("--import")
            .arg(&data),
        1,
    );
    assert!(error.contains("tool_failed"), "{error}");
    assert!(error.contains("please install"), "{error}");
}

#[cfg(target_os = "linux")]
#[test]
fn perf_data_that_perf_cannot_read_is_a_typed_error() {
    let _alone = alone();
    // The stand-in prints a version and then fails as perf does on a
    // file that is not perf data.
    let dir = work_dir("bad-data");
    let data = dir.join("perf.data");
    let mut bytes = b"PERFILE2".to_vec();
    bytes.resize(4096, 0);
    std::fs::write(&data, bytes).expect("write");
    let fake = dir.join("perf");
    std::fs::write(
        &fake,
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'perf version 6.8.12'; exit 0; fi\necho 'incompatible file format' >&2\nexit 255\n",
    )
    .expect("write");
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let error = error_of(
        damsel()
            .args(["observe", "perf", "--format", "json", "--perf"])
            .arg(&fake)
            .arg("--import")
            .arg(&data),
        1,
    );
    assert!(error.contains("perf_data_unreadable"), "{error}");
    assert!(error.contains("incompatible file format"), "{error}");
}

#[test]
fn a_run_needs_a_program_or_an_import_and_a_frequency_has_bounds() {
    let error = error_of(damsel().args(["observe", "perf", "--format", "json"]), 2);
    assert!(
        error.contains("PROGRAM") || error.contains("import"),
        "{error}"
    );
    let error = error_of(
        damsel().args([
            "observe",
            "perf",
            "--frequency",
            "0",
            "--format",
            "json",
            "--",
            "/bin/true",
        ]),
        2,
    );
    assert!(error.contains("frequency"), "{error}");
}

fn perf_help() -> String {
    let output = damsel()
        .args(["observe", "perf", "--help"])
        .output()
        .expect("run");
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout)
        .expect("text")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn the_help_says_which_perf_is_used_first() {
    let help = perf_help();
    assert!(
        help.contains("the one `--perf` names when it is given"),
        "{help}"
    );
    assert!(
        !help.contains("else the one `--perf` names"),
        "the order of the sentence is backwards"
    );
}

#[test]
fn the_help_says_that_the_exit_status_of_the_program_is_not_passed_on() {
    let help = perf_help();
    assert!(
        help.contains("The exit status of the program is not passed on"),
        "{help}"
    );
}

#[test]
fn the_help_warns_about_the_perf_data_of_someone_else() {
    let help = perf_help();
    assert!(help.contains("from someone you do not trust"), "{help}");
    assert!(help.contains("opens the files"), "{help}");
}

/// A stand-in for perf that prints a version, writes the arguments of
/// every other call to `log`, and prints no samples.
#[cfg(target_os = "linux")]
fn recording_perf(dir: &Path, log: &Path) -> PathBuf {
    let fake = dir.join("perf");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'perf version 6.8.12'; exit 0; fi\necho \"$@\" >> {}\nexit 0\n",
            log.display()
        ),
    )
    .expect("write");
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    fake
}

#[cfg(target_os = "linux")]
#[test]
fn perf_data_is_read_through_the_file_that_was_checked_not_through_its_path_again() {
    let _alone = alone();
    let dir = work_dir("fd");
    let data = dir.join("perf.data");
    let mut bytes = b"PERFILE2".to_vec();
    bytes.resize(4096, 0);
    std::fs::write(&data, bytes).expect("write");
    let log = dir.join("args.log");
    let fake = recording_perf(&dir, &log);
    let output = damsel()
        .args(["observe", "perf", "--format", "json", "--perf"])
        .arg(&fake)
        .arg("--import")
        .arg(&data)
        .output()
        .expect("run");
    assert!(output.status.success(), "{output:?}");
    let logged = std::fs::read_to_string(&log).expect("perf was asked to read");
    assert!(logged.contains("script -i /proc/self/fd/"), "{logged}");
    assert!(!logged.contains(data.to_str().expect("utf-8")), "{logged}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_dangling_link_named_perf_data_in_the_kept_directory_is_refused() {
    let _alone = alone();
    let dir = work_dir("dangling");
    let kept = dir.join("kept");
    std::fs::create_dir(&kept).expect("mkdir");
    std::os::unix::fs::symlink(dir.join("somewhere-else"), kept.join("perf.data")).expect("link");
    let log = dir.join("args.log");
    let fake = recording_perf(&dir, &log);
    let error = error_of(
        damsel()
            .args(["observe", "perf", "--format", "json", "--perf"])
            .arg(&fake)
            .arg("--keep")
            .arg(&kept)
            .args(["--", "/bin/true"]),
        1,
    );
    assert!(error.contains("perf_unwritable"), "{error}");
    assert!(!log.exists(), "perf was run");
    assert!(!dir.join("somewhere-else").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn a_stripped_file_says_that_there_are_no_symbols_to_know_functions_from() {
    let dir = work_dir("stripped-text");
    let program_path = dir.join("stripped");
    write_program(&program_path, false);
    let script = dir.join("samples.txt");
    std::fs::write(&script, script_text(&program_path, &[(0x1024, 3)])).expect("write");
    let output = damsel()
        .args(["observe", "perf", "--import"])
        .arg(&script)
        .output()
        .expect("run");
    let text = String::from_utf8(output.stdout).expect("text");
    assert!(text.contains("no symbols to know functions from"), "{text}");
    assert!(!text.contains("0 of 0 functions"), "{text}");
}

#[cfg(not(target_os = "linux"))]
#[test]
fn the_command_is_a_typed_error_where_perf_does_not_exist() {
    let error = error_of(
        damsel().args(["observe", "perf", "--format", "json", "--", "/bin/true"]),
        1,
    );
    assert!(error.contains("unsupported_platform"), "{error}");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod live {
    use super::*;

    /// A perf that can record a program here, or the reason it cannot.
    fn perf_here() -> Result<(), String> {
        let check = damsel()
            .args(["observe", "perf", "--format", "json", "--", "/bin/true"])
            .output()
            .map_err(|error| error.to_string())?;
        if check.status.success() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&check.stdout).into_owned()
            + &String::from_utf8_lossy(&check.stderr);
        Err(text.lines().take(3).collect::<Vec<_>>().join(" / "))
    }

    #[test]
    fn a_real_run_under_perf_finds_the_hot_function_first_and_the_one_never_called_unsampled() {
        let _alone = alone();
        if let Err(reason) = perf_here() {
            eprintln!("skipped: perf cannot record here: {reason}");
            return;
        }
        let dir = work_dir("live");
        let program_path = dir.join("burner");
        write_program(&program_path, true);
        let report = json_of(
            damsel()
                .args([
                    "observe",
                    "perf",
                    "--format",
                    "json",
                    "--frequency",
                    "999",
                    "--",
                ])
                .arg(&program_path),
        );
        assert_eq!(report["run"]["mode"], "run");
        assert_eq!(report["event"], "cpu-clock");
        assert!(
            report["samples"].as_u64().expect("samples") > 20,
            "{report:#}"
        );
        assert_eq!(report["functions"][0]["name"], "hot", "{report:#}");
        assert!(
            report["functions"]
                .as_array()
                .expect("functions")
                .iter()
                .all(|function| function["name"] != "never"),
            "{report:#}"
        );
        let module = module(&report, &program_path);
        assert_eq!(module["functions_known"], 4);
        assert!(module["functions_sampled"].as_u64().expect("count") < 4);
    }

    #[test]
    fn the_perf_data_of_a_run_can_be_kept_and_read_again() {
        let _alone = alone();
        if let Err(reason) = perf_here() {
            eprintln!("skipped: perf cannot record here: {reason}");
            return;
        }
        let dir = work_dir("keep");
        let program_path = dir.join("burner");
        write_program(&program_path, true);
        let kept = dir.join("kept");
        let first = json_of(
            damsel()
                .args(["observe", "perf", "--format", "json", "--keep"])
                .arg(&kept)
                .arg("--")
                .arg(&program_path),
        );
        let data = kept.join("perf.data");
        assert!(data.is_file(), "{first:#}");
        let second = perf_json(&data, &[]);
        assert_eq!(second["run"]["mode"], "import");
        assert_eq!(second["samples"], first["samples"]);
        assert_eq!(second["functions"][0]["name"], "hot");
    }

    /// Stops the process when dropped: a test that fails must not leave
    /// the program it started running.
    struct KillOnDrop(PathBuf);

    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            if let Ok(pid) = std::fs::read_to_string(&self.0) {
                let _ = std::process::Command::new("kill")
                    .args(["-KILL", pid.trim()])
                    .output();
            }
        }
    }

    fn alive(pid: &str) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => !stat
                .rsplit(')')
                .next()
                .unwrap_or("")
                .trim()
                .starts_with('Z'),
            Err(_) => false,
        }
    }

    #[test]
    fn a_program_that_ignores_sigterm_is_killed_and_the_profile_of_the_part_that_ran_is_shown() {
        let _alone = alone();
        if let Err(reason) = perf_here() {
            eprintln!("skipped: perf cannot record here: {reason}");
            return;
        }
        let dir = work_dir("ignores-term");
        let pidfile = dir.join("pid");
        let _guard = KillOnDrop(pidfile.clone());
        let script = format!(
            "exec >/dev/null 2>&1; echo $$ > {}; trap '' TERM; while :; do :; done",
            pidfile.display()
        );
        let report = json_of(
            damsel()
                .args([
                    "observe",
                    "perf",
                    "--format",
                    "json",
                    "--max-seconds",
                    "1",
                    "--frequency",
                    "999",
                    "--",
                    "/bin/sh",
                    "-c",
                ])
                .arg(&script),
        );
        assert_eq!(report["run"]["stopped_early"], "time", "{report:#}");
        assert!(
            report["samples"].as_u64().expect("samples") > 5,
            "{report:#}"
        );
        let pid = std::fs::read_to_string(&pidfile).expect("pid");
        assert!(!alive(pid.trim()), "the program is still running");
    }

    fn run_stopped(dir: &Path, seconds: &str, shell: &str) -> Value {
        json_of(
            damsel()
                .args([
                    "observe",
                    "perf",
                    "--format",
                    "json",
                    "--max-seconds",
                    seconds,
                    "--frequency",
                    "999",
                    "--",
                    "/bin/sh",
                    "-c",
                ])
                .arg(shell)
                .current_dir(dir),
        )
    }

    #[test]
    fn the_program_a_shell_wrapper_started_is_stopped_with_it_when_the_time_is_up() {
        let _alone = alone();
        if let Err(reason) = perf_here() {
            eprintln!("skipped: perf cannot record here: {reason}");
            return;
        }
        let dir = work_dir("wrapper");
        let pidfile = dir.join("inner.pid");
        let _guard = KillOnDrop(pidfile.clone());
        let inner = dir.join("inner.sh");
        std::fs::write(
            &inner,
            format!(
                "#!/bin/sh\necho $$ > {}\nwhile :; do :; done\n",
                pidfile.display()
            ),
        )
        .expect("write");
        std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let report = run_stopped(
            &dir,
            "2",
            &format!("exec >/dev/null 2>&1; {}; echo done", inner.display()),
        );
        assert_eq!(report["run"]["stopped_early"], "time", "{report:#}");
        let pid = std::fs::read_to_string(&pidfile).expect("pid");
        assert!(
            !alive(pid.trim()),
            "the program the wrapper started is still running"
        );
    }

    #[test]
    fn a_background_child_that_ignores_sigterm_is_killed_when_the_run_is_stopped() {
        let _alone = alone();
        if let Err(reason) = perf_here() {
            eprintln!("skipped: perf cannot record here: {reason}");
            return;
        }
        let dir = work_dir("background");
        let background = dir.join("background.pid");
        let foreground = dir.join("foreground.pid");
        let _guard_background = KillOnDrop(background.clone());
        let _guard_foreground = KillOnDrop(foreground.clone());
        let ignterm = dir.join("ignterm.sh");
        std::fs::write(
            &ignterm,
            "#!/bin/sh\necho $$ > \"$1\"\ntrap '' TERM\nwhile :; do :; done\n",
        )
        .expect("write");
        std::fs::set_permissions(&ignterm, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let shell = format!(
            "exec >/dev/null 2>&1; {0} {1} & exec {0} {2}",
            ignterm.display(),
            background.display(),
            foreground.display()
        );
        let report = run_stopped(&dir, "2", &shell);
        assert_eq!(report["run"]["stopped_early"], "time", "{report:#}");
        let pid = std::fs::read_to_string(&background).expect("pid");
        assert!(!alive(pid.trim()), "the background child is still running");
        let pid = std::fs::read_to_string(&foreground).expect("pid");
        assert!(!alive(pid.trim()), "the program is still running");
    }

    #[test]
    fn a_program_that_cannot_be_started_is_said_not_to_have_started() {
        let _alone = alone();
        if let Err(reason) = perf_here() {
            eprintln!("skipped: perf cannot record here: {reason}");
            return;
        }
        let error = error_of(
            damsel().args([
                "observe",
                "perf",
                "--format",
                "json",
                "--",
                "/nonexistent/program",
            ]),
            1,
        );
        assert!(error.contains("tool_failed"), "{error}");
        assert!(error.contains("did not start"), "{error}");
    }

    #[test]
    fn the_name_of_a_program_that_did_not_start_cannot_drive_the_terminal() {
        use std::os::unix::ffi::OsStrExt;
        let _alone = alone();
        if let Err(reason) = perf_here() {
            eprintln!("skipped: perf cannot record here: {reason}");
            return;
        }
        let output = damsel()
            .args(["observe", "perf", "--"])
            .arg(std::ffi::OsStr::from_bytes(b"/nonexistent/\x1b[2Jprogram"))
            .output()
            .expect("run");
        assert!(!output.status.success());
        let text = [output.stdout, output.stderr].concat();
        assert!(
            String::from_utf8_lossy(&text).contains("did not start"),
            "{}",
            String::from_utf8_lossy(&text)
        );
        assert!(!text.contains(&0x1b), "an escape reached the terminal");
    }

    #[test]
    fn a_hangup_that_was_ignored_before_is_ignored_during_the_run() {
        let _alone = alone();
        if let Err(reason) = perf_here() {
            eprintln!("skipped: perf cannot record here: {reason}");
            return;
        }
        // As under `nohup`: the signal is ignored when the command starts.
        let binary = assert_cmd::cargo::cargo_bin("damsel-cli");
        let mut child = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "trap '' HUP; exec \"$0\" \"$@\"",
                binary.to_str().expect("utf-8"),
            ])
            .args([
                "observe",
                "perf",
                "--format",
                "json",
                "--",
                "/bin/sleep",
                "3",
            ])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn");
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let _ = std::process::Command::new("kill")
            .args(["-HUP", &child.id().to_string()])
            .output();
        let started = std::time::Instant::now();
        let mut out = String::new();
        std::io::Read::read_to_string(child.stdout.as_mut().expect("stdout"), &mut out)
            .expect("read");
        let status = child.wait().expect("wait");
        assert!(status.success(), "{status:?} {out}");
        let report: Value = serde_json::from_str(&out).expect("JSON");
        assert!(report["run"]["stopped_early"].is_null(), "{report:#}");
        assert!(started.elapsed().as_millis() > 800, "stopped early");
    }
}
