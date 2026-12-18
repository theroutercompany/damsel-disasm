//! `decompile --function` answers its questions about one function from the
//! navigation index when the project has a fresh one, and from the facts
//! otherwise, with the same output either way; the index spares it the
//! read of every fact of the project.
//!
//! The first test runs one set of selectors against one project in three
//! index states (fresh, stale, missing) and asserts that stdout, stderr
//! and the exit code do not depend on the state. The second measures what
//! the command reads of a large project in each state.
//!
//! "The same answers" holds for a project changed by damsel commands. A fact
//! written straight to the store without an event after the index was built
//! (no damsel command does this) is not seen by the index until it is
//! rebuilt, so the states can differ for such a project; the tests here add
//! facts of that kind only before the index of the run is built.

use assert_cmd::Command;
use damsel_project::nav::{self, NotReady};
use damsel_project::{
    AnalysisFact, AnalysisProjectMeta, Confidence, Create, FactKind, FactProvenance, ObjectId,
    ProjectId, ProjectStore, TypedStore, open_store,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

/// A fresh directory under the system temp directory, removed with
/// everything in it when the value drops.
struct Scratch {
    dir: PathBuf,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Tests of one process run in parallel. On the macOS runners the clock has
/// microsecond resolution, so two tests that start in the same microsecond
/// with the same fixture would get the same directory; the counter keeps
/// the names apart.
static SCRATCH_SEQ: AtomicU64 = AtomicU64::new(0);

fn scratch_dir(name: &str) -> Scratch {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let seq = SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "damsel-cli-decompile-lookup-{name}-{}-{nanos}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir(&dir).expect("create scratch dir");
    Scratch { dir }
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

/// The files of the navigation index beside `project.db`.
const NAV_FILES: [&str; 3] = ["nav.db", "nav.db-wal", "nav.db-shm"];

/// An analyzed copy of a fixture: the binary and its project.
struct Analyzed {
    _scratch: Scratch,
    target: PathBuf,
    project: PathBuf,
    aside: PathBuf,
}

fn analyzed(fixture: &str) -> Analyzed {
    let scratch = scratch_dir(fixture);
    let target = scratch.dir.join(fixture);
    std::fs::copy(repo_root().join("fixtures/bin").join(fixture), &target)
        .unwrap_or_else(|e| panic!("copy {fixture}: {e}"));
    damsel().arg("analyze").arg(&target).assert().success();
    let project = scratch.dir.join(format!("{fixture}.damsel"));
    assert!(project.join("nav.db").is_file(), "analyze builds the index");
    let aside = scratch.dir.join("aside");
    std::fs::create_dir(&aside).unwrap();
    Analyzed {
        _scratch: scratch,
        target,
        project,
        aside,
    }
}

impl Analyzed {
    /// Take the index out of the project; what the project holds stays.
    fn move_nav_aside(&self) {
        for name in NAV_FILES {
            let from = self.project.join(name);
            if from.exists() {
                std::fs::rename(&from, self.aside.join(name)).unwrap();
            }
        }
    }

    /// Put the index taken aside back.
    fn restore_nav(&self) {
        for name in NAV_FILES {
            let from = self.aside.join(name);
            if from.exists() {
                std::fs::rename(&from, self.project.join(name)).unwrap();
            }
        }
    }

    fn remove_nav(&self) {
        for name in NAV_FILES {
            let _ = std::fs::remove_file(self.project.join(name));
        }
    }

    fn nav_exists(&self) -> bool {
        NAV_FILES
            .iter()
            .any(|name| self.project.join(name).exists())
    }

    fn open_store(&self) -> damsel_project::StoreHandle {
        let probe = AnalysisProjectMeta {
            project_id: ProjectId::new("probe"),
            name: "probe".to_string(),
            analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
        };
        open_store(&self.project.join("project.db"), Create::Existing, &probe).unwrap()
    }

    /// What the index state of the project is to a reader that never
    /// builds one.
    fn nav_state(&self) -> Result<(), NotReady> {
        let store = self.open_store();
        nav::open_fresh(&store).unwrap().map(drop)
    }

    /// Store `function_bound` facts for the given `start..end` ranges as
    /// objects of their own: starts that no seed claims. The store writes
    /// no event for a fact, so the index is brought up to date by the
    /// caller.
    fn add_bounds(&self, ranges: &[(u64, u64)]) {
        let mut store = self.open_store();
        let source_id = store.sources().unwrap().first().unwrap().source_id;
        for (start, end) in ranges {
            store
                .put_fact(AnalysisFact {
                    source_id,
                    object_id: Some(ObjectId::new("function", format!("{start:#x}"))),
                    kind: FactKind::new("function_bound"),
                    payload: format!("{start:#x}-{end:#x}|stop=return"),
                    confidence: Confidence::Exact,
                    provenance: FactProvenance::analyzer("recovery_v1", "0.1.0"),
                })
                .unwrap();
        }
    }

    fn rename(&self, function: &str, name: &str) {
        damsel()
            .arg("annotate")
            .arg(&self.target)
            .arg("--function")
            .arg(function)
            .arg("--rename")
            .arg(name)
            .assert()
            .success();
    }
}

/// What one invocation printed and returned.
#[derive(Debug, PartialEq, Eq)]
struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn decompile(target: &Path, format: &str, selector: &str) -> Run {
    let out = damsel()
        .arg("--format")
        .arg(format)
        .arg("decompile")
        .arg(target)
        .arg("--function")
        .arg(selector)
        .output()
        .unwrap();
    Run {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// Every selector in both output formats.
fn decompile_all(target: &Path, selectors: &[&str]) -> Vec<(String, Run)> {
    let mut runs = Vec::new();
    for selector in selectors {
        for format in ["text", "json"] {
            runs.push((
                format!("{selector} ({format})"),
                decompile(target, format, selector),
            ));
        }
    }
    runs
}

/// The project in the three index states, with the same facts in each.
///
/// The index is built by `analyze`. It is taken aside; the project then
/// changes (bound starts no seed claims, written without an event, and
/// renames, which write one); the index of before comes back, stale; it
/// goes, missing; and it is built again, fresh. The command builds the
/// index in the stale and the missing state, and answers the same in all.
fn runs_in_every_state(
    fixture: &str,
    bounds: &[(u64, u64)],
    renames: &[(&str, &str)],
    selectors: &[&str],
) -> Vec<(String, Run)> {
    let project = analyzed(fixture);
    project.move_nav_aside();
    project.add_bounds(bounds);
    for (function, name) in renames {
        project.rename(function, name);
    }
    assert!(!project.nav_exists(), "a rename builds no index");

    project.restore_nav();
    assert_eq!(project.nav_state(), Err(NotReady::Stale));
    let stale = decompile_all(&project.target, selectors);
    assert_eq!(
        project.nav_state(),
        Ok(()),
        "decompile rebuilds a stale index"
    );

    project.remove_nav();
    let missing = decompile_all(&project.target, selectors);
    assert!(project.nav_exists(), "decompile builds a missing index");

    damsel()
        .arg("index")
        .arg(&project.target)
        .assert()
        .success();
    assert_eq!(project.nav_state(), Ok(()));
    let fresh = decompile_all(&project.target, selectors);

    assert_eq!(missing.len(), stale.len());
    assert_eq!(missing.len(), fresh.len());
    for ((label, missing), (stale, fresh)) in missing.iter().zip(stale.iter().zip(&fresh)) {
        assert_eq!(&stale.0, label);
        assert_eq!(&stale.1, missing, "{fixture} {label}: stale index");
        assert_eq!(&fresh.1, missing, "{fixture} {label}: fresh index");
    }
    // The selectors are not all errors, and not all answers.
    let answered = missing
        .iter()
        .filter(|(_, run)| run.code == Some(0))
        .count();
    assert!(
        answered * 3 > missing.len() && answered < missing.len(),
        "{fixture}: {answered} of {} selectors answered",
        missing.len()
    );
    // An index that is in use is not changed by the command.
    assert_eq!(project.nav_state(), Ok(()));
    missing
}

#[test]
fn macho_output_does_not_depend_on_the_index() {
    // `arm64-stripped`: `_exported_sum` 0x100000460, an unnamed function
    // at 0x1000004a0, `_main` at 0x1000004b8 (the last function; its
    // bound ends at 0x1000004f4).
    let runs = runs_in_every_state(
        "arm64-stripped",
        // Starts no seed claims: one inside the unnamed function, one
        // inside `_main`.
        &[
            (0x1_0000_04a8, 0x1_0000_04b0),
            (0x1_0000_04cc, 0x1_0000_04d4),
        ],
        &[("_exported_sum", "mysum")],
        &[
            "_main",
            "_exported_sum",
            "mysum",
            "__mh_execute_header",
            "_nope",
            "0x100000460",
            "0x100000464",
            "0x1000004a0",
            "0x1000004a4",
            "0x1000004a8",
            "0x1000004b8",
            "0x1000004c0",
            "0x1000004cc",
            "0x1000004f0",
            "0x1000004f4",
            "0x100000000",
            "0xdead",
            "0xffffffffffffffff",
            "0xzz",
        ],
    );
    // The start of a bound no seed claims is a function.
    let run = |label: &str| &runs.iter().find(|(l, _)| l == label).unwrap().1;
    assert_eq!(run("0x1000004a8 (text)").code, Some(0));
    // An address inside one is an error that names the function.
    let inside = run("0x1000004a4 (text)");
    assert_ne!(inside.code, Some(0));
    assert!(inside.stderr.contains("0x1000004a4"), "{}", inside.stderr);
}

#[test]
fn elf_output_does_not_depend_on_the_index() {
    // `elf-x86_64-sample`: eight functions from 0x2012c0 to 0x2013a0, whose
    // bound ends at 0x2013dd.
    runs_in_every_state(
        "elf-x86_64-sample",
        // A start inside `early_return` that no seed claims.
        &[(0x20_1370, 0x20_1378)],
        &[("checked_div", "dup"), ("several_returns", "dup")],
        &[
            "add_bias",
            "sum_to",
            "checked_div",
            "several_returns",
            "_start",
            "dup",
            "_nope",
            "0x2012c0",
            "0x2012c1",
            "0x201340",
            "0x201360",
            "0x201370",
            "0x201390",
            "0x20139a",
            "0x2013a0",
            "0x2013dd",
            "0x200000",
            "0xffffffffffffffff",
        ],
    );
}

/// An index that is fresh by its key and lost a table, or a page of one,
/// is rebuilt by the command that reads it, which answers as it does with
/// a missing index; a table the command does not read changes nothing.
fn damaged_index_is_rebuilt(table: &str, drop_table: bool) {
    let project = analyzed("elf-x86_64-sample");
    project.rename("checked_div", "mydiv");
    let selectors = [
        "add_bias",
        "sum_to",
        "mydiv",
        "checked_div",
        "_nope",
        "0x2012c0",
        "0x201340",
        "0x201341",
        "0x2013dd",
        "0xffffffffffffffff",
    ];
    project.remove_nav();
    let missing = decompile_all(&project.target, &selectors);
    let answered = missing
        .iter()
        .filter(|(_, run)| run.code == Some(0))
        .count();
    assert!(answered > 0 && answered < missing.len());

    damsel()
        .arg("index")
        .arg(&project.target)
        .assert()
        .success();
    assert_eq!(project.nav_state(), Ok(()));
    let index = project.project.join("nav.db");
    let conn = rusqlite::Connection::open(&index).unwrap();
    if drop_table {
        conn.execute_batch(&format!("DROP TABLE {table}")).unwrap();
    } else {
        let page_size: u64 = conn
            .query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))
            .unwrap() as u64;
        let root: u64 = conn
            .query_row(
                "SELECT rootpage FROM sqlite_master WHERE name = ?1",
                [table],
                |r| r.get::<_, i64>(0),
            )
            .unwrap() as u64;
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
        drop(conn);
        let mut bytes = std::fs::read(&index).unwrap();
        let start = ((root - 1) * page_size) as usize;
        bytes[start..start + page_size as usize].fill(0xff);
        std::fs::write(&index, bytes).unwrap();
    }
    assert_eq!(project.nav_state(), Ok(()), "the damaged index is fresh");

    let repaired = decompile_all(&project.target, &selectors);
    for ((label, repaired), (_, missing)) in repaired.iter().zip(&missing) {
        assert_eq!(repaired, missing, "{label}");
    }
    assert_eq!(project.nav_state(), Ok(()), "the index is fresh again");
}

#[test]
fn an_index_without_its_function_table_is_rebuilt() {
    damaged_index_is_rebuilt("nav_function", true);
}

#[test]
fn an_index_with_a_corrupt_function_page_is_rebuilt() {
    damaged_index_is_rebuilt("nav_function", false);
}

#[test]
fn an_unread_damaged_table_does_not_fail_the_command() {
    damaged_index_is_rebuilt("nav_annotation", true);
}

/// The bytes the process `args` and its children read, as the kernel
/// counts them (`rchar`), without the output of the command. A shell runs
/// the command and reports its own counter, which includes the children
/// it waited for, whatever its exit code; the exit code of the command is
/// given with the count. None
/// where the kernel gives no such counter (no `/proc`,
/// or a kernel without task I/O accounting, or a sandbox that hides it).
#[cfg(target_os = "linux")]
fn bytes_read(args: &[&std::ffi::OsStr]) -> Option<(u64, i32)> {
    if std::fs::read_to_string("/proc/self/io").is_err() {
        return None;
    }
    let program = damsel().get_program().to_owned();
    let script = r#"program=$1; shift
"$program" "$@" >/dev/null 2>&1
status=$?
while read -r key value; do
  if [ "$key" = "rchar:" ]; then echo "$value $status"; fi
done < /proc/$$/io"#;
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(script)
        .arg("sh")
        .arg(program)
        .args(args)
        .output()
        .unwrap();
    // The command may fail (an error is an answer); the shell must not.
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).ok()?;
    let (bytes, status) = text.trim().split_once(' ')?;
    Some((bytes.parse().ok()?, status.parse().ok()?))
}

/// Seeds and bounds for `count` functions far above the image, enough for
/// a read of every fact to show next to the read of a few.
#[cfg(target_os = "linux")]
fn add_many_functions(project: &Analyzed, count: u64) {
    let mut store = project.open_store();
    let source_id = store.sources().unwrap().first().unwrap().source_id;
    store.begin_batch().unwrap();
    for n in 0..count {
        let start = 0x7000_0000_0000 + n * 0x40;
        let object = ObjectId::new("function", format!("{start:#x}"));
        let fact = |kind: &str, payload: String| AnalysisFact {
            source_id,
            object_id: Some(object.clone()),
            kind: FactKind::new(kind),
            payload,
            confidence: Confidence::Exact,
            provenance: FactProvenance::analyzer("ingest_v1", "0.1.0"),
        };
        store
            .put_fact(fact(
                "seed",
                format!("symbol_table|name=_synthetic_function_{n}|size=64"),
            ))
            .unwrap();
        // The last function has no bound: the end of its window is the next
        // start above it, of which there is none.
        if n + 1 < count {
            store
                .put_fact(fact(
                    "function_bound",
                    format!("{start:#x}-{:#x}|stop=return", start + 0x40),
                ))
                .unwrap();
        }
    }
    store.commit_batch().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn a_fresh_index_spares_the_read_of_every_fact() {
    use std::ffi::OsStr;
    let project = analyzed("arm64-stripped");
    add_many_functions(&project, 60_000);
    damsel()
        .arg("index")
        .arg(&project.target)
        .arg("--force")
        .assert()
        .success();
    assert_eq!(project.nav_state(), Ok(()));
    let args = |selector: &'static str| -> Vec<&OsStr> {
        vec![
            OsStr::new("decompile"),
            project.target.as_os_str(),
            OsStr::new("--function"),
            OsStr::new(selector),
        ]
    };

    let store_size = std::fs::metadata(project.project.join("project.db"))
        .unwrap()
        .len();
    assert!(store_size > 8_000_000, "the project is large: {store_size}");
    // The last function of the project, and an address above all of them:
    // nothing above to find. Each selector has the outcome it has today: a
    // command that fails early reads little, so the bound on the bytes
    // read means something only for the outcome that is expected.
    // (`_synthetic_function_59999` is found by no name lookup today.)
    let not_found = "[symbol_not_found]";
    let not_mapped = "[address_not_mapped]";
    for (selector, failure) in [
        ("_main", None),
        ("0x1000004a0", None),
        ("_exported_sum", None),
        ("_synthetic_function_59999", Some(not_found)),
        ("0x7ffffffffff00000", Some(not_mapped)),
        ("0x10", Some(not_mapped)),
    ] {
        // The exit code of the measured run and the message of a plain one.
        let expect = |state: &str, measured: Option<(u64, i32)>| {
            let run = decompile(&project.target, "text", selector);
            let code = if failure.is_some() { 1 } else { 0 };
            assert_eq!(run.code, Some(code), "{selector}, {state}: {}", run.stderr);
            if let Some((_, measured_code)) = measured {
                assert_eq!(measured_code, code, "{selector}, {state}");
            }
            if let Some(marker) = failure {
                assert!(
                    run.stderr.contains(marker),
                    "{selector}, {state}: {}",
                    run.stderr
                );
            }
        };
        let fresh = bytes_read(&args(selector));
        expect("fresh index", fresh);
        project.remove_nav();
        let missing = bytes_read(&args(selector));
        expect("missing index", missing);
        let (Some((fresh, _)), Some((missing, _))) = (fresh, missing) else {
            eprintln!("skipped: /proc/<pid>/io gives no read counter here");
            return;
        };
        // Put the index back for the next selector.
        damsel()
            .arg("index")
            .arg(&project.target)
            .assert()
            .success();
        // Without an index every fact is read; with one, a small part.
        assert!(
            missing > store_size / 2,
            "{selector}: without an index the command read {missing} bytes of a {store_size} byte store"
        );
        // The start of the next function or bound is asked from the index
        // too: that is a seek, not a walk over the keys of the project.
        assert!(
            fresh < store_size / 20,
            "{selector}: with a fresh index the command read {fresh} bytes of a {store_size} byte store"
        );
        assert!(
            fresh * 2 < missing,
            "{selector}: with a fresh index the command read {fresh} bytes, without one {missing}"
        );
    }
}
