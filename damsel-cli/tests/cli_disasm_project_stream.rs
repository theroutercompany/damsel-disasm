//! `disasm <project>` writes its listing in pieces as it decodes (issue
//! #440), through the real binary.
//!
//! Two kinds of test:
//!
//! * The recorded bytes. Every window of the fixture projects, in text and
//!   in JSON (compact and pretty), with and without annotations and with
//!   references, is compared with a file under `tests/golden/disasm-project/`.
//!   The recording was made before the listing was streamed, so the files
//!   pin that the pieces add up to the same bytes. `DAMSEL_UPDATE_GOLDEN=1`
//!   rewrites them.
//! * A long listing. A listing of a few hundred thousand instructions is
//!   written in pieces, so it runs in a small address space, and a reader
//!   that has gone away ends it quietly.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_damsel-cli");

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

/// A scratch directory, removed when the value is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "damsel-project-stream-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(BIN)
        .args(args)
        .env_remove("DAMSEL_ACTOR")
        .output()
        .expect("run damsel-cli")
}

fn run_ok(args: &[&str]) {
    let output = run(args);
    assert!(
        output.status.success(),
        "{args:?}: {:?}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// An analyzed copy of `bytes` in a directory of its own.
fn analyzed(scratch: &Scratch, name: &str, bytes: &[u8]) -> String {
    let target = scratch.0.join(name);
    std::fs::write(&target, bytes).expect("write target");
    let target = target.display().to_string();
    run_ok(&["analyze", &target]);
    target
}

// ---------------------------------------------------------------------------
// The recorded bytes
// ---------------------------------------------------------------------------

/// One fixture and the windows to record.
struct Recorded {
    fixture: &'static str,
    /// (function address, new name)
    renames: &'static [(&'static str, &'static str)],
    /// (function address, comment)
    comments: &'static [(&'static str, &'static str)],
    /// (case name, flags after the project)
    cases: &'static [(&'static str, &'static [&'static str])],
}

const RECORDED: &[Recorded] = &[
    Recorded {
        fixture: "arm64-symbolized",
        renames: &[
            ("0x1000004b8", "real_main"),
            ("0x100000460", "total_of_two"),
        ],
        comments: &[("0x1000004b8", "entry of the sample")],
        cases: &[
            ("function-main", &["--function", "real_main"]),
            ("function-total", &["--function", "0x100000460"]),
            ("at-in-function", &["--at", "0x1000004c4"]),
            ("at-count-5", &["--at", "0x100000460", "--count", "5"]),
            ("at-count-1", &["--at", "0x1000004b8", "--count", "1"]),
            (
                "at-count-max",
                &["--at", "0x100000460", "--count", "1000000"],
            ),
            ("at-name-offset", &["--at", "real_main+8", "--count", "4"]),
        ],
    },
    Recorded {
        fixture: "arm64-stripped",
        renames: &[],
        comments: &[],
        cases: &[
            ("at-default", &["--at", "0x100000460"]),
            (
                "at-count-max",
                &["--at", "0x100000460", "--count", "1000000"],
            ),
        ],
    },
    Recorded {
        fixture: "objc-sample",
        renames: &[],
        comments: &[],
        cases: &[("at-count-300", &["--at", "0x100000ab8", "--count", "300"])],
    },
    Recorded {
        fixture: "swift-sample",
        renames: &[],
        comments: &[],
        cases: &[("at-count-300", &["--at", "0x100000648", "--count", "300"])],
    },
    Recorded {
        fixture: "elf-x86_64-sample",
        renames: &[("0x201360", "first_exit")],
        comments: &[("0x2013a0", "several exits")],
        cases: &[
            ("function-early", &["--function", "first_exit"]),
            ("function-several", &["--function", "0x2013a0"]),
            ("at-in-function", &["--at", "0x201370"]),
            ("at-count-7", &["--at", "0x201360", "--count", "7"]),
            ("at-count-max", &["--at", "0x201360", "--count", "1000000"]),
        ],
    },
    Recorded {
        fixture: "elf-aarch64-sample",
        renames: &[("0x210390", "first_exit")],
        comments: &[("0x2103e4", "several exits")],
        cases: &[
            ("function-early", &["--function", "first_exit"]),
            ("function-several", &["--function", "0x2103e4"]),
            ("at-in-function", &["--at", "0x210398"]),
            ("at-count-7", &["--at", "0x210390", "--count", "7"]),
            ("at-count-max", &["--at", "0x210390", "--count", "1000000"]),
        ],
    },
];

/// Flags that change what is printed per row.
const FLAG_SETS: &[&[&str]] = &[&[], &["--no-annotations"], &["--show-references"]];

/// The formats: the global flags before the command.
const FORMATS: &[(&str, &[&str])] = &[
    ("text", &[]),
    ("json", &["--format", "json"]),
    ("json-pretty", &["--format", "json", "--pretty"]),
];

/// What one run printed, as one block of a recording. `piece_rows` is the
/// number of rows per piece of a debug build; a release build ignores it.
fn transcript(args: &[&str], piece_rows: Option<&str>) -> String {
    let mut command = Command::new(BIN);
    command.args(args).env_remove("DAMSEL_ACTOR");
    if let Some(rows) = piece_rows {
        command.env("DAMSEL_DEBUG_PIECE_ROWS", rows);
    }
    let output = command.output().expect("run damsel-cli");
    format!(
        "exit: {:?}\nstdout:\n{}stderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn golden_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden/disasm-project")
        .join(name)
}

/// Compares `actual` with the recorded file. Returns what differs.
fn check_golden(name: &str, actual: &str) -> Option<String> {
    let path = golden_path(name);
    if std::env::var_os("DAMSEL_UPDATE_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, actual).unwrap();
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
                "{name}: differs from the recording at line {}: expected {:?}, got {:?}",
                line + 1,
                expected.lines().nth(line),
                actual.lines().nth(line)
            ))
        }
        Err(error) => Some(format!("{name}: no recording ({error})")),
    }
}

#[test]
fn project_listings_are_the_recorded_bytes() {
    let mut failures = Vec::new();
    for recorded in RECORDED {
        let scratch = Scratch::new(recorded.fixture);
        let bytes = std::fs::read(repo_root().join("fixtures/bin").join(recorded.fixture))
            .expect("fixture");
        let project = analyzed(&scratch, recorded.fixture, &bytes);
        for (address, name) in recorded.renames {
            run_ok(&[
                "annotate",
                &project,
                "--function",
                address,
                "--rename",
                name,
            ]);
        }
        for (address, text) in recorded.comments {
            run_ok(&[
                "annotate",
                &project,
                "--function",
                address,
                "--comment",
                text,
            ]);
        }
        for (case, flags) in recorded.cases {
            // The listing is the same whatever the size of its pieces: one
            // row per piece, a few rows, and the size of the command.
            for piece_rows in [None, Some("1"), Some("7")] {
                let mut recording = String::new();
                for (format, globals) in FORMATS {
                    for extra in FLAG_SETS {
                        let mut args: Vec<&str> = globals.to_vec();
                        args.extend(["disasm", project.as_str()]);
                        args.extend_from_slice(flags);
                        args.extend_from_slice(extra);
                        recording.push_str(&format!("=== {format} {extra:?}\n"));
                        recording.push_str(&transcript(&args, piece_rows));
                    }
                }
                // The scratch path is not part of a recording.
                let recording = recording.replace(&project, "<project>");
                let name = format!("{}-{case}.txt", recorded.fixture);
                if piece_rows.is_some() && std::env::var_os("DAMSEL_UPDATE_GOLDEN").is_some() {
                    continue;
                }
                failures.extend(
                    check_golden(&name, &recording)
                        .map(|failure| format!("{failure} (piece rows {piece_rows:?})")),
                );
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ---------------------------------------------------------------------------
// A long listing
// ---------------------------------------------------------------------------

/// Pairs of instructions in the long listing: a call and a load with a
/// scaled index, which carry a reference and a name each.
const LONG_PAIRS: usize = 100_000;

/// A static x86_64 ELF of `LONG_PAIRS` pairs in one function, built with
/// the C compiler. `None` where there is no compiler or it is not x86_64.
fn build_long_elf(scratch: &Scratch) -> Option<String> {
    if !cfg!(target_arch = "x86_64") {
        return None;
    }
    let source = scratch.0.join("long.s");
    std::fs::write(
        &source,
        format!(
            ".text\n.globl _start\n.type _start,@function\n_start:\n\t.rept {LONG_PAIRS}\n\
             \tcall _start\n\tmov 8(%rax,%rbx,4), %rcx\n\t.endr\n\tret\n\t.size _start, .-_start\n"
        ),
    )
    .expect("write source");
    let target = scratch.0.join("long");
    let built = Command::new("cc")
        .args([
            "-nostdlib",
            "-static",
            "-no-pie",
            "-Wl,-Ttext=0x401000",
            "-o",
        ])
        .arg(&target)
        .arg(&source)
        .status()
        .is_ok_and(|status| status.success());
    if !built {
        return None;
    }
    Some(analyzed(
        scratch,
        "long",
        &std::fs::read(&target).expect("elf"),
    ))
}

/// The address space the long listing may use. The whole listing held in
/// memory takes about 220 MB; the pieces take a fraction of it.
const ADDRESS_SPACE_KB: u32 = 200_000;

/// A reader that has gone away ends a long listing the way it ends `cat`:
/// killed by SIGPIPE, with nothing on stderr. The listing runs in a limited
/// address space, so a listing that holds all its rows before it writes the
/// first one is killed by the allocator instead.
#[cfg(unix)]
#[test]
fn closed_stdout_ends_a_long_project_listing_quietly() {
    use std::os::unix::process::ExitStatusExt;

    const SIGPIPE: i32 = 13;
    let scratch = Scratch::new("long");
    let Some(project) = build_long_elf(&scratch) else {
        eprintln!("skipped: needs an x86_64 host with a C compiler");
        return;
    };
    for format in [&[][..], &["--format", "json"][..]] {
        let (reader, writer) = std::io::pipe().expect("pipe");
        drop(reader);
        let output = Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("ulimit -v {ADDRESS_SPACE_KB}; exec \"$0\" \"$@\""))
            .arg(BIN)
            .args(format)
            .args(["disasm", &project, "--at", "0x401000", "--count", "1000000"])
            .stdout(writer)
            .stderr(Stdio::piped())
            .output()
            .expect("run damsel");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.signal(),
            Some(SIGPIPE),
            "{format:?}: status {:?}, stderr: {stderr}",
            output.status
        );
        assert!(stderr.is_empty(), "{format:?}: stderr: {stderr}");
    }
}

/// The same listing read to its end in the same address space: complete,
/// with the row count its header gives.
#[cfg(unix)]
#[test]
fn a_long_project_listing_runs_in_a_small_address_space() {
    let scratch = Scratch::new("long-read");
    let Some(project) = build_long_elf(&scratch) else {
        eprintln!("skipped: needs an x86_64 host with a C compiler");
        return;
    };
    for format in [&[][..], &["--format", "json"][..]] {
        let output = Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("ulimit -v {ADDRESS_SPACE_KB}; exec \"$0\" \"$@\""))
            .arg(BIN)
            .args(format)
            .args(["disasm", &project, "--at", "0x401000", "--count", "1000000"])
            .output()
            .expect("run damsel");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "{format:?}: {:?}: {stderr}",
            output.status
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let rows = 2 * LONG_PAIRS + 1;
        if format.is_empty() {
            assert!(
                stdout.starts_with("target: 0x401000 start=0x401000 end="),
                "{}",
                &stdout[..stdout.len().min(200)]
            );
            assert!(stdout.contains(&format!("instructions={rows} ")), "header");
            assert_eq!(
                stdout
                    .lines()
                    .filter(|line| line.trim_start().starts_with("0x"))
                    .count(),
                rows
            );
        } else {
            assert!(
                stdout.contains(&format!("\"instruction_count\":{rows},")),
                "header"
            );
            assert_eq!(stdout.matches("\"mnemonic\"").count(), rows);
        }
    }
}

// ---------------------------------------------------------------------------
// A window that ends inside an instruction word
// ---------------------------------------------------------------------------

/// A Mach-O window whose size is not a whole number of words says in its
/// header why it stopped, whatever the size of the pieces: `--at` two bytes
/// into a function reaches the end of the function with two bytes left over,
/// and the listing is the same bytes as with one piece. A piece boundary
/// that left those two bytes as a piece of their own, with no instruction in
/// it, changed the stop reason. The rows per piece are those of a debug
/// build; a release build ignores them.
#[test]
fn a_window_ending_inside_a_word_keeps_its_stop_reason() {
    let scratch = Scratch::new("tail");
    let bytes = std::fs::read(repo_root().join("fixtures/bin/arm64-symbolized")).expect("fixture");
    let project = analyzed(&scratch, "arm64-symbolized", &bytes);
    // The function at 0x100000460 is 0x40 bytes long; two bytes in leaves 0x3e.
    let args = |format: &'static [&'static str]| {
        let mut args: Vec<&str> = format.to_vec();
        args.extend(["disasm", project.as_str(), "--at", "0x100000462"]);
        args.into_iter().map(String::from).collect::<Vec<_>>()
    };
    for format in [&[][..], &["--format", "json"][..]] {
        let args = args(format);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let whole = transcript(&args, None);
        assert!(whole.starts_with("exit: Some(0)"), "{whole}");
        assert!(whole.contains("ByteLimitReached"), "one piece: {whole}");
        for rows in ["1", "3", "4", "7"] {
            let pieces = transcript(&args, Some(rows));
            assert_eq!(pieces, whole, "{rows} rows per piece, {format:?}");
        }
    }
}
