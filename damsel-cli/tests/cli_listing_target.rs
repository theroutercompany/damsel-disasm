//! `search` and `strings` read the target binary only for what they print
//! (issue #326).
//!
//! Two kinds of check run the real binary on projects made by
//! `damsel analyze`:
//!
//! - Equivalence: for each project, the commands print recorded bytes
//!   (stdout, stderr and exit status) kept under
//!   `tests/golden/listing_target/`. `DAMSEL_UPDATE_GOLDEN=1` rewrites them.
//! - Bytes read (Linux): the `rchar` a command adds to the test process
//!   stays small when the target is large and the command needs a few
//!   bytes of it.

use assert_cmd::Command;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

/// A directory of its own for one test, removed when the test passes.
struct ScratchDir(PathBuf);

impl std::ops::Deref for ScratchDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn scratch_dir(name: &str) -> ScratchDir {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damsel-listing-target-{name}-{}-{nanos}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    ScratchDir(dir)
}

/// Tests of this file run one at a time: the byte counts of a child are
/// added to the `rchar` of this process, so no other test may run a child or
/// read a large file while one is measured.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

fn analyze(target: &Path) {
    let out = damsel().arg("analyze").arg(target).output().unwrap();
    assert!(
        out.status.success(),
        "analyze {}: {}",
        target.display(),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn project_dir_of(target: &Path) -> PathBuf {
    let name = format!("{}.damsel", target.file_name().unwrap().to_string_lossy());
    target.with_file_name(name)
}

fn fixture_bytes(name: &str) -> Vec<u8> {
    std::fs::read(repo_root().join("fixtures/bin").join(name)).expect("fixture")
}

/// `bytes` written as `name` in `dir` and analyzed. Returns the target.
fn analyzed_bytes(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let target = dir.join(name);
    std::fs::write(&target, bytes).unwrap();
    analyze(&target);
    target
}

/// The synthetic ELF shared object with `padding` zero bytes after it. The
/// program headers and the strings stay where they were.
fn padded_elf(padding: usize) -> Vec<u8> {
    let mut bytes = damsel_elf::synth::shared_object();
    bytes.resize(bytes.len() + padding, 0);
    bytes
}

/// One run of the binary: the flags in front of the command, then the
/// command, the project and the rest.
struct Shape {
    json: bool,
    args: &'static [&'static str],
}

const SHAPES: &[Shape] = &[
    Shape {
        json: false,
        args: &["strings"],
    },
    Shape {
        json: false,
        args: &["strings", "--limit", "5"],
    },
    Shape {
        json: true,
        args: &["strings"],
    },
    Shape {
        json: true,
        args: &["strings", "--limit", "5"],
    },
    Shape {
        json: false,
        args: &["strings", "--name", "a"],
    },
    Shape {
        json: false,
        args: &["strings", "--min-len", "6"],
    },
    Shape {
        json: true,
        args: &["strings", "--class", "path"],
    },
    Shape {
        json: false,
        args: &["search", "a"],
    },
    Shape {
        json: false,
        args: &["search", "a", "--kind", "string"],
    },
    Shape {
        json: false,
        args: &["search", "a", "--kind", "function,symbol"],
    },
    Shape {
        json: true,
        args: &["search", "a"],
    },
    Shape {
        json: true,
        args: &["search", "a", "--kind", "string"],
    },
    Shape {
        json: true,
        args: &["search", "a", "--kind", "function,symbol"],
    },
    Shape {
        json: true,
        args: &["search", "hello", "--kind", "string", "--limit", "3"],
    },
];

/// Status, stdout and stderr of each shape on `project`, as one text.
fn transcript(project: &Path) -> String {
    let mut text = String::new();
    for shape in SHAPES {
        let mut command = damsel();
        command.env_remove("DAMSEL_NAV_INDEX");
        if shape.json {
            command.args(["--format", "json"]);
        }
        command
            .arg(shape.args[0])
            .arg(project)
            .args(&shape.args[1..]);
        let out = command.output().expect("run damsel");
        let flags = if shape.json { "--format json " } else { "" };
        text.push_str(&format!(
            "$ {flags}{} <project> {}\nstatus: {}\n--- stdout\n{}--- stderr\n{}===\n",
            shape.args[0],
            shape.args[1..].join(" "),
            out.status
                .code()
                .map_or("signal".to_string(), |c| c.to_string()),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        ));
    }
    text
}

fn golden_path(case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden/listing_target")
        .join(format!("{case}.txt"))
}

/// Compares the transcript of `project` with the recorded one. Returns what
/// differs, if anything.
fn check_golden(case: &str, project: &Path) -> Option<String> {
    let actual = transcript(project);
    let path = golden_path(case);
    if std::env::var_os("DAMSEL_UPDATE_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &actual).unwrap();
        return None;
    }
    match std::fs::read_to_string(&path) {
        Ok(expected) if expected == actual => None,
        Ok(expected) => {
            let line = expected
                .lines()
                .zip(actual.lines())
                .position(|(a, b)| a != b)
                .unwrap_or(expected.lines().count().min(actual.lines().count()));
            Some(format!(
                "{case}: output differs from {} at line {}: expected {:?}, got {:?}",
                path.display(),
                line + 1,
                expected.lines().nth(line),
                actual.lines().nth(line)
            ))
        }
        Err(error) => Some(format!("{case}: no recorded output ({error})")),
    }
}

#[test]
fn listings_print_the_recorded_bytes_for_each_fixture() {
    let _serial = serial();
    let dir = scratch_dir("golden");
    let mut cases: Vec<(String, PathBuf)> = Vec::new();

    cases.push((
        "elf-synth".into(),
        analyzed_bytes(&dir, "libfake.so.1", &damsel_elf::synth::shared_object()),
    ));
    cases.push((
        "elf-synth-padded".into(),
        analyzed_bytes(&dir, "libpadded.so.1", &padded_elf(256 * 1024)),
    ));
    for fixture in ["elf-x86_64-sample", "elf-aarch64-sample"] {
        cases.push((
            fixture.into(),
            analyzed_bytes(&dir, fixture, &fixture_bytes(fixture)),
        ));
    }
    for fixture in [
        "arm64-symbolized",
        "swift-sample",
        "objc-sample",
        "universal-hello",
        "arm64e-sample",
    ] {
        cases.push((
            fixture.into(),
            analyzed_bytes(&dir, fixture, &fixture_bytes(fixture)),
        ));
    }

    // Targets that are gone, cut short, of no known format, or not a file.
    let missing = analyzed_bytes(&dir, "missing-macho", &fixture_bytes("arm64-symbolized"));
    std::fs::remove_file(&missing).unwrap();
    cases.push(("macho-target-missing".into(), missing));

    let missing = analyzed_bytes(&dir, "missing-elf", &damsel_elf::synth::shared_object());
    std::fs::remove_file(&missing).unwrap();
    cases.push(("elf-target-missing".into(), missing));

    let cut = analyzed_bytes(&dir, "cut-macho", &fixture_bytes("arm64-symbolized"));
    std::fs::write(&cut, &fixture_bytes("arm64-symbolized")[..64]).unwrap();
    cases.push(("macho-target-cut-short".into(), cut));

    let cut = analyzed_bytes(&dir, "cut-elf", &damsel_elf::synth::shared_object());
    std::fs::write(&cut, &damsel_elf::synth::shared_object()[..100]).unwrap();
    cases.push(("elf-target-cut-short".into(), cut));

    // An ELF target whose section table can no longer be read (its offset
    // points past the end of the file). The strings are in the segments, and
    // the listings read them through the program headers: values are printed.
    let odd = analyzed_bytes(
        &dir,
        "odd-sections-elf",
        &damsel_elf::synth::shared_object(),
    );
    let mut bytes = damsel_elf::synth::shared_object();
    let past_the_end = bytes.len() as u64 + 0x10_0000;
    bytes[0x28..0x30].copy_from_slice(&past_the_end.to_le_bytes());
    std::fs::write(&odd, &bytes).unwrap();
    cases.push(("elf-target-section-table-past-end".into(), odd));

    let garbage = analyzed_bytes(&dir, "garbage-macho", &fixture_bytes("arm64-symbolized"));
    std::fs::write(&garbage, b"this is not a binary, only text\n").unwrap();
    cases.push(("target-is-text".into(), garbage));

    let swapped = analyzed_bytes(&dir, "swapped", &fixture_bytes("arm64-symbolized"));
    std::fs::write(&swapped, damsel_elf::synth::shared_object()).unwrap();
    cases.push(("macho-project-target-is-now-elf".into(), swapped));

    let swapped = analyzed_bytes(&dir, "swapped-elf", &damsel_elf::synth::shared_object());
    std::fs::write(&swapped, fixture_bytes("arm64-symbolized")).unwrap();
    cases.push(("elf-project-target-is-now-macho".into(), swapped));

    let directory = analyzed_bytes(&dir, "dir-target", &fixture_bytes("arm64-symbolized"));
    let project = project_dir_of(&directory);
    let folder = dir.join("a-folder");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(
        project.join("target.json"),
        serde_json::json!({"kind": "mach_o_image", "path": folder.to_string_lossy()}).to_string(),
    )
    .unwrap();
    cases.push(("target-is-a-folder".into(), project));

    let failures: Vec<String> = cases
        .iter()
        .filter_map(|(case, target)| check_golden(case, target))
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The ELF shared object is larger than what the header reader takes, and
/// the strings it holds are still read.
#[test]
fn strings_of_an_elf_larger_than_the_header_prefix_print_their_values() {
    let _serial = serial();
    let dir = scratch_dir("elf-large");
    let padding = damsel_elf::MAX_HEADER_PREFIX as usize * 4;
    let bytes = padded_elf(padding);
    assert!(bytes.len() as u64 > damsel_elf::MAX_HEADER_PREFIX);
    let target = analyzed_bytes(&dir, "libpadded.so.1", &bytes);

    let out = damsel()
        .args(["--format", "json", "strings"])
        .arg(&target)
        .output()
        .unwrap();
    assert!(out.status.success());
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let values: Vec<&str> = value["strings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["value"].as_str())
        .collect();
    assert!(
        values.contains(&"hello from damsel elf"),
        "values printed: {values:?}"
    );

    let out = damsel().arg("strings").arg(&target).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("hello from damsel elf"), "{text}");
}

#[cfg(target_os = "linux")]
mod bytes_read {
    use super::*;
    use std::process::Stdio;

    const FILE_SIZE: usize = 16 * 1024 * 1024;
    const LIMIT: u64 = 1024 * 1024;

    fn own_rchar() -> u64 {
        std::fs::read_to_string("/proc/self/io")
            .expect("read /proc/self/io")
            .lines()
            .find_map(|line| line.strip_prefix("rchar: "))
            .expect("rchar field")
            .trim()
            .parse()
            .expect("rchar number")
    }

    /// Runs the binary to its end and returns the `rchar` it added to this
    /// process, and whether it succeeded. The kernel adds the counters of a
    /// child that has been waited for to its parent's `/proc/self/io`, and
    /// that needs no privilege. The output goes to files, so the test's own
    /// reads in between are none; every test of this file holds `serial()`
    /// for its whole body, so no other child or read is counted.
    fn rchar_of(project: &Path, scratch: &Path, args: &[&str]) -> (u64, bool) {
        let program = assert_cmd::cargo::cargo_bin("damsel-cli");
        let mut command = std::process::Command::new(program);
        command
            .env_remove("DAMSEL_NAV_INDEX")
            .arg(args[0])
            .arg(project)
            .args(&args[1..])
            .stdout(Stdio::from(
                std::fs::File::create(scratch.join("stdout")).unwrap(),
            ))
            .stderr(Stdio::from(
                std::fs::File::create(scratch.join("stderr")).unwrap(),
            ));
        let before = own_rchar();
        let status = command.status().expect("run damsel");
        let read = own_rchar().saturating_sub(before);
        (read, status.success())
    }

    #[test]
    fn listings_of_an_elf_project_read_a_prefix_of_a_large_target() {
        let _serial = serial();
        let dir = scratch_dir("rchar-elf");
        let target = analyzed_bytes(&dir, "libbig.so.1", &padded_elf(FILE_SIZE));
        let size = std::fs::metadata(&target).unwrap().len();
        assert!(size >= FILE_SIZE as u64);
        let mut failures = Vec::new();
        for args in [
            &["search", "a"][..],
            &["search", "a", "--kind", "string"],
            &["strings", "--limit", "5"],
            &["strings"],
            &["strings", "--name", "hello"],
        ] {
            let (read, ok) = rchar_of(&target, &dir, args);
            if !ok || read >= LIMIT {
                failures.push(format!(
                    "{args:?}: success {ok}, read {read} bytes of a {size} byte target"
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// Bytes a command may read beyond what the same command reads when the
    /// target is gone: a look at the first block of the target.
    const NO_TARGET_SLACK: u64 = 16 * 1024;

    /// Bytes `args` read of `target` beyond the bytes they read when the
    /// target is not there. The target is moved aside for the second run and
    /// put back.
    fn rchar_over_missing_target(target: &Path, scratch: &Path, args: &[&str]) -> (u64, bool) {
        let (read, ok) = rchar_of(target, scratch, args);
        let aside = scratch.join("aside");
        std::fs::rename(target, &aside).unwrap();
        let (baseline, _) = rchar_of(target, scratch, args);
        std::fs::rename(&aside, target).unwrap();
        (read.saturating_sub(baseline), ok)
    }

    /// A 16 MiB Mach-O file: the fixture and zeros after it.
    fn padded_macho() -> Vec<u8> {
        let mut bytes = fixture_bytes("arm64-symbolized");
        bytes.resize(FILE_SIZE, 0);
        bytes
    }

    /// Bytes `strings` may read of a padded Mach-O target. Measured:
    /// 64 KiB and 42 bytes over the bytes the command reads when the target
    /// is gone (the header prefix and a few chunks), for either shape of the
    /// command; the bound is twice that, 0.8% of the 16 MiB target.
    const MACHO_STRINGS_BOUND: u64 = 128 * 1024;

    #[test]
    fn strings_of_a_macho_project_read_a_small_part_of_a_padded_target() {
        let _serial = serial();
        let dir = scratch_dir("rchar-macho");
        let target = analyzed_bytes(&dir, "big-macho", &padded_macho());
        let size = std::fs::metadata(&target).unwrap().len();
        let mut failures = Vec::new();
        for args in [&["strings", "--limit", "5"][..], &["strings"]] {
            let (read, ok) = rchar_over_missing_target(&target, &dir, args);
            if !ok || read >= MACHO_STRINGS_BOUND {
                failures.push(format!(
                    "{args:?}: success {ok}, read {read} bytes of a {size} byte target"
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn listings_of_a_macho_project_read_a_prefix_of_a_large_target() {
        let _serial = serial();
        let dir = scratch_dir("rchar-macho-prefix");
        let target = analyzed_bytes(&dir, "big-macho", &padded_macho());
        let size = std::fs::metadata(&target).unwrap().len();
        let mut failures = Vec::new();
        for args in [
            &["strings", "--limit", "10"][..],
            &["search", "a"],
            &["search", "a", "--kind", "string"],
        ] {
            let (read, ok) = rchar_of(&target, &dir, args);
            if !ok || read >= LIMIT {
                failures.push(format!(
                    "{args:?}: success {ok}, read {read} bytes of a {size} byte target"
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// A command that needs no string value does not open the target, for
    /// each format: kinds that leave out strings, and a page without rows.
    #[test]
    fn listings_that_need_no_value_read_nothing_of_the_target() {
        let _serial = serial();
        let dir = scratch_dir("rchar-no-values");
        let targets = [
            ("macho", analyzed_bytes(&dir, "big-macho", &padded_macho())),
            (
                "elf",
                analyzed_bytes(&dir, "libbig.so.1", &padded_elf(FILE_SIZE)),
            ),
        ];
        let mut failures = Vec::new();
        for (format, target) in &targets {
            for args in [
                &["search", "a", "--kind", "function"][..],
                &["search", "a", "--kind", "function,symbol"],
                &["strings", "--class", "no-such-class"],
            ] {
                let (extra, ok) = rchar_over_missing_target(target, &dir, args);
                if !ok || extra > NO_TARGET_SLACK {
                    failures.push(format!(
                        "{format} {args:?}: success {ok}, read {extra} bytes of the target"
                    ));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
