//! Finding and starting `perf`: what is run, with which arguments, and
//! what is said of a tool outside the range this crate was tested with.

use damsel_observe::perf_run::{
    CallGraph, PerfError, TESTED_VERSIONS, find_perf_in, record_arguments, script_arguments,
    version_is_tested,
};
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// A new directory, removed when the guard is dropped.
/// One test at a time that writes a program and runs it: a program started
/// by another thread between the write and the close would hold the file
/// open for writing, and running it would fail with "text file busy".
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn alone() -> std::sync::MutexGuard<'static, ()> {
    ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn dir(name: &str) -> (tempfile::TempDir, PathBuf) {
    let guard = tempfile::Builder::new()
        .prefix(&format!("damsel-perf-run-{name}-"))
        .tempdir()
        .expect("create");
    let path = guard.path().to_path_buf();
    (guard, path)
}

fn program(path: &Path, script: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{script}\n")).expect("write");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

fn strings(arguments: &[OsString]) -> Vec<String> {
    arguments
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect()
}

#[test]
fn the_version_in_the_text_of_perf_is_tested_or_not() {
    assert_eq!(TESTED_VERSIONS, ["6.8"]);
    assert!(version_is_tested("6.8.12"));
    assert!(version_is_tested("6.8"));
    assert!(!version_is_tested("6.9.1"));
    assert!(!version_is_tested("5.15.0"));
    assert!(!version_is_tested("6.80.1"));
}

#[test]
fn a_perf_on_the_path_that_prints_its_version_is_the_one_used() {
    let _alone = alone();
    let (_keep_bin, bin) = dir("path");
    program(&bin.join("perf"), "echo 'perf version 6.8.12'");
    let tool = find_perf_in(Some(bin.as_os_str()), &[]).expect("found");
    assert_eq!(tool.path, bin.join("perf"));
    assert_eq!(tool.version.as_deref(), Some("6.8.12"));
    assert!(tool.tested);
}

#[test]
fn a_perf_of_another_version_is_used_and_marked_as_not_tested() {
    let _alone = alone();
    let (_keep_bin, bin) = dir("other");
    program(&bin.join("perf"), "echo 'perf version 7.1.0'");
    let tool = find_perf_in(Some(bin.as_os_str()), &[]).expect("found");
    assert!(!tool.tested);
    assert_eq!(tool.version.as_deref(), Some("7.1.0"));
}

#[test]
fn the_wrapper_that_refuses_this_kernel_is_passed_over_for_the_tool_package_binary() {
    let _alone = alone();
    // Ubuntu's /usr/bin/perf asks for a package for the running kernel
    // and exits with an error; the binary of an installed package works.
    let (_keep_bin, bin) = dir("wrapper");
    program(
        &bin.join("perf"),
        "echo 'WARNING: perf not found for kernel 6.18' >&2; exit 2",
    );
    let (_keep_packages, packages) = dir("packages");
    let older = packages.join("6.8.0-1-generic");
    let newer = packages.join("6.8.0-155-generic");
    for version_dir in [&older, &newer] {
        std::fs::create_dir_all(version_dir).expect("create");
    }
    program(&older.join("perf"), "echo 'perf version 6.8.1'");
    program(&newer.join("perf"), "echo 'perf version 6.8.12'");
    let tool = find_perf_in(Some(bin.as_os_str()), &[packages.as_path()]).expect("found");
    assert_eq!(tool.path, newer.join("perf"));
    assert_eq!(tool.version.as_deref(), Some("6.8.12"));
}

#[test]
fn no_perf_is_a_typed_error_with_the_way_to_install_it() {
    let _alone = alone();
    let (_keep_bin, bin) = dir("empty");
    let error = find_perf_in(Some(bin.as_os_str()), &[]).expect_err("none");
    assert!(matches!(error, PerfError::ToolMissing));
    assert!(error.to_string().contains("linux-tools"), "{error}");
}

#[test]
fn a_perf_on_the_path_that_does_not_print_a_version_is_unusable_and_says_what_it_printed() {
    let _alone = alone();
    let (_keep_bin, bin) = dir("unusable");
    program(
        &bin.join("perf"),
        "echo 'please install linux-tools-6.18'; exit 2",
    );
    let error = find_perf_in(Some(bin.as_os_str()), &[]).expect_err("unusable");
    assert!(matches!(error, PerfError::ToolFailed { .. }), "{error:?}");
    assert!(error.to_string().contains("please install"), "{error}");
}

#[test]
fn the_record_arguments_sample_the_clock_with_frame_pointer_call_graphs() {
    let arguments = record_arguments(
        Path::new("/tmp/d/perf.data"),
        499,
        CallGraph::FramePointer,
        &[OsString::from("./prog"), OsString::from("-x")],
    );
    assert_eq!(
        strings(&arguments),
        [
            "record",
            "-q",
            "-N",
            "-e",
            "cpu-clock",
            "-F",
            "499",
            "-g",
            "-o",
            "/tmp/d/perf.data",
            "--",
            "./prog",
            "-x"
        ]
    );
    let arguments = record_arguments(Path::new("d"), 99, CallGraph::Off, &[OsString::from("p")]);
    let arguments = strings(&arguments);
    assert!(!arguments.contains(&"-g".to_string()));
}

#[test]
fn the_script_arguments_hold_the_fixed_field_list_and_a_stack_limit() {
    let arguments = script_arguments(Path::new("/tmp/d/perf.data"), 127);
    assert_eq!(
        strings(&arguments),
        [
            "script",
            "-i",
            "/tmp/d/perf.data",
            "-F",
            "comm,pid,tid,time,event,period,ip,dsoff",
            "--max-stack",
            "127"
        ]
    );
}

#[test]
fn the_record_arguments_leave_the_build_id_cache_alone() {
    // Without `-N` perf copies every profiled binary into ~/.debug.
    let arguments = strings(&record_arguments(
        Path::new("d"),
        99,
        CallGraph::Off,
        &[OsString::from("p")],
    ));
    let before_program = &arguments[..arguments.iter().position(|a| a == "--").expect("--")];
    assert!(before_program.contains(&"-N".to_string()), "{arguments:?}");
}
