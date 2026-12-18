//! Two follow-ups of the project commands (issue #440), through the real
//! binary:
//!
//! * `explain` follows `DAMSEL_NAV_INDEX` as the listings do: `auto` reads
//!   the navigation index (building a missing one, and reading the facts
//!   when another process holds it), `off` reads the facts only, `require`
//!   reads the index only and fails where it cannot.
//! * `hexdump` on an ELF file, cut at the end of a segment where no section
//!   ends, says "segment".

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_damsel-cli");
const NAV_INDEX: &str = "DAMSEL_NAV_INDEX";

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
            "damsel-project-followups-{tag}-{}-{}",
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

/// `damsel <args>` with `DAMSEL_NAV_INDEX` set to `mode` (`None`: not set).
fn run(mode: Option<&str>, args: &[&str]) -> Output {
    let mut command = Command::new(BIN);
    // A held index stands for a stuck build: give up on it quickly.
    command
        .args(args)
        .env_remove("DAMSEL_ACTOR")
        .env("DAMSEL_NAV_WAIT_MS", "250");
    match mode {
        Some(mode) => command.env(NAV_INDEX, mode),
        None => command.env_remove(NAV_INDEX),
    };
    command.output().expect("run damsel-cli")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn analyzed(scratch: &Scratch, name: &str, bytes: &[u8]) -> String {
    let target = scratch.0.join(name);
    std::fs::write(&target, bytes).expect("write target");
    let target = target.display().to_string();
    let output = run(None, &["analyze", &target]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    target
}

// ---------------------------------------------------------------------------
// `explain` and DAMSEL_NAV_INDEX
// ---------------------------------------------------------------------------

/// A `bl` in `_main` of `arm64-symbolized`.
const CALL: &str = "0x1000004dc";

struct ExplainProject {
    _scratch: Scratch,
    target: String,
    dir: PathBuf,
}

impl ExplainProject {
    fn new(tag: &str) -> Self {
        let scratch = Scratch::new(tag);
        let bytes = std::fs::read(repo_root().join("fixtures/bin/arm64-symbolized")).unwrap();
        let target = analyzed(&scratch, "arm64-symbolized", &bytes);
        let dir = PathBuf::from(format!("{target}.damsel"));
        assert!(dir.join("project.db").is_file(), "the project directory");
        Self {
            _scratch: scratch,
            target,
            dir,
        }
    }

    fn explain(&self, mode: Option<&str>) -> Output {
        run(mode, &["explain", &self.target, CALL])
    }

    fn nav(&self) -> PathBuf {
        self.dir.join("nav.db")
    }

    /// Takes away the index, so that a command that follows the mode has to
    /// build it, or has to go without.
    fn remove_index(&self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(self.dir.join(format!("nav.db{suffix}")));
        }
        assert!(!self.nav().exists());
    }
}

/// A connection that keeps the index away from every other connection (an
/// exclusive lock and an open transaction), until it is dropped.
fn hold_index(project_dir: &Path) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open(project_dir.join("nav.db")).unwrap();
    conn.execute_batch(
        "PRAGMA locking_mode = EXCLUSIVE;
         BEGIN EXCLUSIVE;
         SELECT count(*) FROM sqlite_master;",
    )
    .unwrap();
    conn
}

/// Every mode that reads the index or the facts gives the same answer.
#[test]
fn explain_prints_the_same_answer_in_every_mode() {
    let project = ExplainProject::new("same");
    let reference = project.explain(Some("off"));
    assert!(reference.status.success(), "{}", text(&reference.stderr));
    assert!(text(&reference.stdout).contains("class:        call"));
    for mode in [None, Some("auto"), Some("require")] {
        let output = project.explain(mode);
        assert!(
            output.status.success(),
            "{mode:?}: {}",
            text(&output.stderr)
        );
        assert_eq!(output.stdout, reference.stdout, "{mode:?}");
    }
}

/// A value that is not a mode is an invalid argument, as for the listings.
#[test]
fn explain_refuses_a_value_that_is_not_a_mode() {
    let project = ExplainProject::new("bogus");
    let output = project.explain(Some("sometimes"));
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(output.stdout.is_empty());
    let stderr = text(&output.stderr);
    assert!(stderr.contains("invalid_args"), "{stderr}");
    assert!(stderr.contains(NAV_INDEX), "{stderr}");
}

/// `auto` builds a missing index, as a listing does.
#[test]
fn explain_in_auto_builds_a_missing_index() {
    let project = ExplainProject::new("auto");
    project.remove_index();
    let output = project.explain(Some("auto"));
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(project.nav().is_file(), "auto builds the index");
}

/// `off` reads the facts only: a missing index stays missing.
#[test]
fn explain_in_off_does_not_build_the_index() {
    let project = ExplainProject::new("off");
    project.remove_index();
    let output = project.explain(Some("off"));
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(!project.nav().exists(), "off leaves the index alone");
}

/// `require` builds a missing index and reads it.
#[test]
fn explain_in_require_builds_a_missing_index() {
    let project = ExplainProject::new("require");
    project.remove_index();
    let output = project.explain(Some("require"));
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(project.nav().is_file(), "require builds the index");
}

/// While another connection holds the index, `off` answers from the facts;
/// `auto` and `require` report `store_error`.
#[test]
fn explain_with_a_held_index_follows_the_mode() {
    let project = ExplainProject::new("held");
    let reference = project.explain(Some("off"));
    assert!(reference.status.success());
    let _held = hold_index(&project.dir);
    let output = project.explain(Some("off"));
    assert!(output.status.success(), "off: {}", text(&output.stderr));
    assert_eq!(output.stdout, reference.stdout, "off");
    for mode in [None, Some("auto")] {
        let output = project.explain(mode);
        assert_eq!(output.status.code(), Some(1), "{mode:?}");
        assert!(output.stdout.is_empty(), "{mode:?}");
        let stderr = text(&output.stderr);
        assert!(
            stderr.contains("store_error") && stderr.contains("DAMSEL_NAV_INDEX=off"),
            "{mode:?}: {stderr}"
        );
    }
    let output = project.explain(Some("require"));
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stdout));
    assert!(output.stdout.is_empty());
    let stderr = text(&output.stderr);
    assert!(stderr.contains("store_error"), "{stderr}");
}

// ---------------------------------------------------------------------------
// `hexdump`: the end of a segment
// ---------------------------------------------------------------------------

const SEGMENT_TEXT: u64 = 0x40_1000;
/// Filled with bytes, not instructions, so that the size is the same on
/// every host.
const SEGMENT_TEXT_SIZE: u64 = 8;
const SEGMENT_PAD_SIZE: u64 = 0x40;

/// A static ELF, of the host's architecture, whose only code segment ends
/// `SEGMENT_PAD_SIZE` bytes after its last section, written to `out`. The file is linked with
/// a section after `.text` that the segment holds, and the section's header
/// then says it is not allocated, so that no section ends where the segment
/// does. `None` without a C compiler.
fn build_elf_with_a_gap(out: &Path) -> Option<()> {
    let source = out.with_extension("s");
    std::fs::write(
        &source,
        format!(
            ".text\n.globl _start\n.type _start,@function\n_start:\n\t.fill {SEGMENT_TEXT_SIZE},1,0x90\n\
             \t.size _start, .-_start\n\
             .section .pad,\"a\",@progbits\n\t.fill {SEGMENT_PAD_SIZE},1,0xab\n",
        ),
    )
    .ok()?;
    let linked = Command::new("cc")
        .args([
            "-nostdlib",
            "-static",
            "-no-pie",
            "-Wl,-z,noseparate-code",
            &format!("-Wl,-Ttext={SEGMENT_TEXT:#x}"),
            "-o",
        ])
        .arg(out)
        .arg(&source)
        .status()
        .ok()?
        .success();
    if !linked {
        return None;
    }
    let mut bytes = std::fs::read(out).ok()?;
    clear_alloc_flag(&mut bytes, ".pad")?;
    std::fs::write(out, bytes).ok()
}

/// Clears `SHF_ALLOC` in the header of the section `name` of an ELF64
/// little-endian file.
fn clear_alloc_flag(bytes: &mut [u8], name: &str) -> Option<()> {
    let u16_at = |at: usize| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()) as usize;
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) as usize;
    let (shoff, shentsize, shnum, shstrndx) =
        (u64_at(0x28), u16_at(0x3a), u16_at(0x3c), u16_at(0x3e));
    let names = u64_at(shoff + shstrndx * shentsize + 0x18);
    for index in 0..shnum {
        let header = shoff + index * shentsize;
        let at = names + u32_at(header);
        let end = bytes[at..].iter().position(|&byte| byte == 0)? + at;
        if &bytes[at..end] == name.as_bytes() {
            let flags = u64_at(header + 8) & !2;
            bytes[header + 8..header + 16].copy_from_slice(&(flags as u64).to_le_bytes());
            return Some(());
        }
    }
    None
}

/// A dump that runs past the end of a segment which no section ends names
/// the segment.
#[test]
fn hexdump_cut_where_no_section_ends_says_segment() {
    let scratch = Scratch::new("segment");
    let elf = scratch.0.join("gap");
    if build_elf_with_a_gap(&elf).is_none() {
        eprintln!("skipped: no C compiler, or it did not build the file");
        return;
    }
    let target = elf.display().to_string();
    let analyzed = run(None, &["analyze", &target]);
    assert!(analyzed.status.success(), "{}", text(&analyzed.stderr));

    let place = format!("{SEGMENT_TEXT:#x}");
    let dump = run(None, &["hexdump", &target, &place, "--len", "256"]);
    assert!(dump.status.success(), "{}", text(&dump.stderr));
    let stdout = text(&dump.stdout);
    let end = SEGMENT_TEXT + SEGMENT_TEXT_SIZE + SEGMENT_PAD_SIZE;
    let marker = stdout
        .lines()
        .find(|line| line.starts_with("; truncated"))
        .unwrap_or_else(|| panic!("no marker:\n{stdout}"));
    assert!(marker.contains(&format!("end at {end:#x}")), "{marker}");
    assert!(marker.ends_with("(end of segment)"), "{marker}");

    // The same cut in JSON, with the bytes of the gap in the dump.
    let json = run(
        None,
        &[
            "--format", "json", "hexdump", &target, &place, "--len", "256",
        ],
    );
    assert!(json.status.success(), "{}", text(&json.stderr));
    let answer: serde_json::Value = serde_json::from_slice(&json.stdout).expect("json");
    assert_eq!(answer["truncated"], true, "{answer}");
    assert_eq!(
        answer["length"],
        SEGMENT_TEXT_SIZE + SEGMENT_PAD_SIZE,
        "{answer}"
    );
    assert!(
        answer["bytes"]
            .as_str()
            .unwrap()
            .ends_with(&"ab".repeat(SEGMENT_PAD_SIZE as usize))
    );
}

/// A cut at the end of a section still names the section, on a built file
/// too: the same file without the change to its section header.
#[test]
fn hexdump_cut_at_a_section_end_names_the_section() {
    let scratch = Scratch::new("section");
    let elf = scratch.0.join("whole");
    let source = elf.with_extension("s");
    std::fs::write(
        &source,
        ".text\n.globl _start\n_start:\n\tret\n.section .pad,\"a\",@progbits\n\t.fill 64,1,0xab\n",
    )
    .unwrap();
    let linked = Command::new("cc")
        .args([
            "-nostdlib",
            "-static",
            "-no-pie",
            "-Wl,-z,noseparate-code",
            &format!("-Wl,-Ttext={SEGMENT_TEXT:#x}"),
            "-o",
        ])
        .arg(&elf)
        .arg(&source)
        .status();
    if !linked.is_ok_and(|status| status.success()) {
        eprintln!("skipped: no C compiler");
        return;
    }
    let target = elf.display().to_string();
    let analyzed = run(None, &["analyze", &target]);
    assert!(analyzed.status.success(), "{}", text(&analyzed.stderr));
    let dump = run(
        None,
        &[
            "hexdump",
            &target,
            &format!("{SEGMENT_TEXT:#x}"),
            "--len",
            "256",
        ],
    );
    assert!(dump.status.success(), "{}", text(&dump.stderr));
    let stdout = text(&dump.stdout);
    let marker = stdout
        .lines()
        .find(|line| line.starts_with("; truncated"))
        .unwrap_or_else(|| panic!("no marker:\n{stdout}"));
    assert!(marker.ends_with("(end of .pad)"), "{marker}");
}
