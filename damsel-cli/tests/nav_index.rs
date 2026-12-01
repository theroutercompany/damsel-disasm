//! The navigation index (`nav.db`) through the command line: `analyze` and
//! `batch` leave a fresh index, `analyze --refresh` and `batch` replace a
//! project that holds one, the delete guard still refuses what `analyze`
//! did not write, and `damsel index` brings the index up to date.

use assert_cmd::Command;
use damsel_project::nav::{self, NavStatus};
use damsel_project::{
    AnalysisProjectMeta, Create, ProjectId, StoreHandle, function_summaries, list_annotations,
    open_store,
};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

/// A directory of its own for one test. It is removed when the test
/// passes and kept for a look when it fails.
struct ScratchDir(PathBuf);

impl std::ops::Deref for ScratchDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for ScratchDir {
    fn as_ref(&self) -> &Path {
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
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("damsel-nav-index-{name}-{nanos}"));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    ScratchDir(dir)
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

/// A copy of the Mach-O fixture in its own directory.
fn macho_target(name: &str) -> (ScratchDir, PathBuf) {
    let dir = scratch_dir(name);
    let target = dir.join("arm64-symbolized");
    std::fs::copy(repo_root().join("fixtures/bin/arm64-symbolized"), &target).unwrap();
    (dir, target)
}

/// The synthetic ELF shared object in its own directory.
fn elf_target(name: &str) -> (ScratchDir, PathBuf) {
    let dir = scratch_dir(name);
    let target = dir.join("libfake.so.1");
    std::fs::write(&target, damsel_elf::synth::shared_object()).unwrap();
    (dir, target)
}

fn project_of(target: &Path) -> PathBuf {
    let name = format!("{}.damsel", target.file_name().unwrap().to_string_lossy());
    target.with_file_name(name)
}

fn open_project(project: &Path) -> StoreHandle {
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("open"),
        name: String::new(),
        analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    open_store(&project.join("project.db"), Create::Existing, &meta).expect("open project")
}

/// `analyze` with the given extra arguments; it must succeed and print
/// nothing on stderr (no index warning).
fn analyze(target: &Path, extra: &[&str]) -> std::process::Output {
    let out = damsel()
        .arg("analyze")
        .arg(target)
        .args(extra)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "analyze failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "",
        "analyze printed on stderr"
    );
    out
}

/// `damsel index <target> --format json`, which must succeed.
fn index_json(target: &Path, extra: &[&str]) -> Value {
    let out = damsel()
        .arg("index")
        .arg(target)
        .args(extra)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "index failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).expect("index json");
    assert_eq!(body["command"], "index");
    body
}

/// The index on disk is fresh for the store and holds what the store holds:
/// one function row per recovered function (one source here), and the same
/// annotations.
fn assert_index_matches_store(project: &Path) {
    let store = open_project(project);
    let (index, status) = nav::open(&store).expect("open index");
    assert_eq!(status, NavStatus::Fresh, "the index on disk is stale");
    let functions = function_summaries(&store).unwrap();
    assert!(!functions.is_empty());
    assert_eq!(index.function_count(None).unwrap(), functions.len() as u64);
    for function in &functions {
        let row = index
            .function_at(function.address)
            .unwrap()
            .unwrap_or_else(|| panic!("no index row for {:#x}", function.address));
        assert_eq!(row.name, function.name, "name of {:#x}", function.address);
    }
    let mut from_store: Vec<(String, String, String)> = list_annotations(&store)
        .unwrap()
        .iter()
        .map(|a| {
            (
                a.object_id.as_str().to_string(),
                a.kind.as_str().to_string(),
                a.value.clone(),
            )
        })
        .collect();
    from_store.sort();
    let mut from_index: Vec<(String, String, String)> = index
        .annotations()
        .unwrap()
        .into_iter()
        .map(|a| (a.object, a.kind, a.value))
        .collect();
    from_index.sort();
    assert_eq!(from_index, from_store);
}

/// Builds an index in process, with the side files a reader may leave.
fn plant_index(project: &Path) {
    let store = open_project(project);
    drop(nav::open(&store).expect("build index"));
    for side in ["nav.db-wal", "nav.db-shm"] {
        let path = project.join(side);
        if !path.exists() {
            std::fs::write(&path, b"").unwrap();
        }
    }
    assert!(project.join("nav.db").is_file());
}

/// Size of the page of `nav.db` that the layout of this fixture gives to
/// each table root, and the root pages used below (1-based).
const NAV_PAGE: u64 = 4096;
const NAV_FUNCTION_PAGE: u64 = 5;
const NAV_XREF_PAGE: u64 = 7;

/// Overwrites one page of `nav.db` with a byte pattern that no SQLite page
/// starts with, after folding nothing: the build leaves no write-ahead log.
fn damage_nav_page(project: &Path, page: u64) {
    use std::io::{Seek, SeekFrom, Write};
    for side in ["nav.db-wal", "nav.db-shm"] {
        let _ = std::fs::remove_file(project.join(side));
    }
    let path = project.join("nav.db");
    let len = std::fs::metadata(&path).unwrap().len();
    assert!(len >= page * NAV_PAGE, "nav.db has fewer than {page} pages");
    let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.seek(SeekFrom::Start((page - 1) * NAV_PAGE)).unwrap();
    file.write_all(&[0xAA; NAV_PAGE as usize]).unwrap();
}

fn nav_page_is_damaged(project: &Path, page: u64) -> bool {
    let bytes = std::fs::read(project.join("nav.db")).unwrap();
    let start = ((page - 1) * NAV_PAGE) as usize;
    bytes
        .get(start..start + NAV_PAGE as usize)
        .is_some_and(|slice| slice.iter().all(|b| *b == 0xAA))
}

/// Bytes of `nav.db` plus its write-ahead log, as `damsel index` reports.
fn nav_bytes(project: &Path) -> u64 {
    ["nav.db", "nav.db-wal"]
        .iter()
        .map(|name| std::fs::metadata(project.join(name)).map_or(0, |m| m.len()))
        .sum()
}

fn error_text(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn analyze_macho_leaves_a_fresh_index() {
    let (_dir, target) = macho_target("macho-fresh");
    analyze(&target, &[]);
    let project = project_of(&target);
    assert!(project.join("nav.db").is_file(), "analyze wrote no nav.db");

    let body = index_json(&target, &[]);
    assert_eq!(body["status"], "fresh");
    let store = open_project(&project);
    let functions = function_summaries(&store).unwrap().len() as u64;
    drop(store);
    assert_eq!(body["function_rows"], functions);
    assert!(body["strings"].as_u64().unwrap() > 0);
    assert!(body["bytes"].as_u64().unwrap() > 0);
    assert_eq!(body["bytes"], nav_bytes(&project));
    assert!(body["elapsed_ms"].is_u64());
    assert_eq!(
        Path::new(body["index_path"].as_str().unwrap()),
        Path::new(body["project_path"].as_str().unwrap()).join("nav.db")
    );
    assert_index_matches_store(&project);
}

#[test]
fn analyze_elf_leaves_a_fresh_index() {
    let (_dir, target) = elf_target("elf-fresh");
    analyze(&target, &[]);
    let project = project_of(&target);
    assert!(project.join("nav.db").is_file(), "analyze wrote no nav.db");
    assert_eq!(index_json(&target, &[])["status"], "fresh");
    assert_index_matches_store(&project);
}

#[test]
fn analyze_cache_image_leaves_a_fresh_index() {
    let dir = scratch_dir("cache-image");
    let cache = dir.join("valid-single-arm64.cache");
    std::fs::copy(
        repo_root().join("fixtures/shared-cache-corpus/valid-single-arm64.cache"),
        &cache,
    )
    .unwrap();
    let project = dir.join("valid-single-arm64.cache.Foundation.damsel");
    analyze(&cache, &["--image", "Foundation"]);
    assert!(project.join("nav.db").is_file(), "analyze wrote no nav.db");
    plant_index(&project);
    analyze(&cache, &["--image", "Foundation", "--refresh"]);
    assert!(project.join("target.json").is_file());
    assert_eq!(index_json(&project, &[])["status"], "fresh");
    assert_index_matches_store(&project);
}

#[test]
fn analyze_stdout_keeps_its_shape() {
    let (_dir, target) = macho_target("stdout");
    let text = String::from_utf8(analyze(&target, &[]).stdout).unwrap();
    let prefixes = [
        "analyzed -> ",
        "  project_id  = ",
        "  sources     = ",
        "  objects     = ",
        "  facts       = ",
        "  xrefs       = ",
        "  bounds      = ",
        "  strings     = ",
    ];
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), prefixes.len(), "got: {text}");
    for (line, prefix) in lines.iter().zip(prefixes) {
        assert!(
            line.starts_with(prefix),
            "`{line}` does not start with `{prefix}`"
        );
    }

    let json = analyze(&target, &["--refresh", "--format", "json"]).stdout;
    let body: Value = serde_json::from_slice(&json).unwrap();
    let mut keys: Vec<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "command",
            "facts",
            "function_bounds",
            "function_windows",
            "objects",
            "project",
            "project_path",
            "rank6_seeded",
            "recovery_problems",
            "sources",
            "strings",
            "xrefs",
        ]
    );

    let (_dir, elf) = elf_target("stdout-elf");
    let json = analyze(&elf, &["--format", "json"]).stdout;
    let body: Value = serde_json::from_slice(&json).unwrap();
    let mut keys: Vec<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "command",
            "facts",
            "function_bounds",
            "objects",
            "project",
            "project_path",
            "sources",
            "strings",
            "xrefs",
        ]
    );
}

#[test]
fn refresh_replaces_a_project_that_holds_an_index() {
    for (name, (_dir, target)) in [
        ("refresh-macho", macho_target("refresh-macho")),
        ("refresh-elf", elf_target("refresh-elf")),
    ] {
        analyze(&target, &[]);
        let project = project_of(&target);
        plant_index(&project);
        analyze(&target, &["--refresh"]);
        assert!(project.join("nav.db").is_file(), "{name}: no nav.db");
        assert_index_matches_store(&project);
    }
}

#[test]
fn batch_replaces_a_project_that_holds_an_index() {
    let (dir, target) = macho_target("batch");
    let list = dir.join("batch.txt");
    std::fs::write(&list, format!("{}\n", target.display())).unwrap();
    let out_dir = dir.join("results");
    let batch = || {
        let out = damsel()
            .arg("batch")
            .arg("--inputs")
            .arg(&list)
            .arg("--out")
            .arg(&out_dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "batch failed: {}", error_text(&out));
        assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    };
    batch();
    let project = out_dir.join("arm64-symbolized.damsel");
    plant_index(&project);
    batch();
    let jsonl = std::fs::read_to_string(out_dir.join("batch.jsonl")).unwrap();
    let entry: Value = serde_json::from_str(jsonl.lines().next().unwrap()).unwrap();
    assert_eq!(entry["status"], "ok", "got: {jsonl}");
    assert!(project.join("nav.db").is_file(), "batch wrote no nav.db");
    assert_index_matches_store(&project);
}

#[test]
fn refresh_refuses_an_unknown_file_beside_the_index() {
    let (_dir, target) = macho_target("guard-unknown");
    analyze(&target, &[]);
    let project = project_of(&target);
    plant_index(&project);
    std::fs::write(project.join("notes.txt"), b"mine").unwrap();

    let out = damsel()
        .arg("analyze")
        .arg(&target)
        .arg("--refresh")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let text = error_text(&out);
    assert!(text.contains("not_a_project"), "got: {text}");
    assert!(text.contains("notes.txt"), "got: {text}");
    for name in ["project.db", "nav.db", "notes.txt"] {
        assert!(project.join(name).exists(), "{name} was deleted");
    }
}

#[test]
fn refresh_refuses_an_index_without_a_store() {
    let (_dir, target) = macho_target("guard-no-store");
    let project = project_of(&target);
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("nav.db"), b"").unwrap();
    std::fs::write(project.join("nav.db-wal"), b"").unwrap();

    let out = damsel()
        .arg("analyze")
        .arg(&target)
        .arg("--refresh")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let text = error_text(&out);
    assert!(text.contains("not_a_project"), "got: {text}");
    assert!(text.contains("holds no damsel project.db"), "got: {text}");
    assert!(project.join("nav.db").exists(), "nav.db was deleted");
    assert!(!project.join("project.db").exists());
}

#[test]
fn refresh_refuses_an_index_beside_an_empty_store() {
    // A crash before the store writes its header leaves a zero-byte
    // project.db; no index can have been built from it.
    let (_dir, target) = macho_target("guard-empty-store");
    let project = project_of(&target);
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("project.db"), b"").unwrap();
    std::fs::write(project.join("nav.db"), b"index").unwrap();

    let out = damsel()
        .arg("analyze")
        .arg(&target)
        .arg("--refresh")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "got: {}", error_text(&out));
    let text = error_text(&out);
    assert!(text.contains("not_a_project"), "got: {text}");
    assert!(project.join("nav.db").exists(), "nav.db was deleted");
    assert!(
        project.join("project.db").exists(),
        "project.db was deleted"
    );
}

/// Runs `analyze --refresh` again and again while three other processes
/// read the same project (`index`, `index --force`, `functions`).
///
/// What it proves: a reader that re-creates the index or the store's side
/// files in the directory being deleted never makes the deletion fail
/// (`failed to remove`), every round that succeeds leaves a `project.db`,
/// at least one round succeeds, and once the readers stop a plain refresh
/// works and the project lists its functions: no round leaves a directory
/// that later refreshes refuse.
///
/// What it tolerates, because readers can cause it and the next refresh
/// recovers: a refusal before anything is deleted (`not_a_project`, when the
/// store check catches a reader's change), and a failure to create the new
/// store after the old project was deleted (`project_exists`, when a reader
/// opened the path first and left an empty `project.db`; `store io error`).
/// In those two cases the old facts are gone.
///
/// Bounded in time: at most 60 rounds or 8 seconds.
#[test]
fn refresh_survives_concurrent_readers() {
    let (_dir, target) = macho_target("race");
    analyze(&target, &[]);
    let project = project_of(&target);
    let binary = assert_cmd::cargo::cargo_bin("damsel-cli");
    let stop = Arc::new(AtomicBool::new(false));
    let readers: Vec<_> = [&["index"][..], &["index", "--force"], &["functions"]]
        .iter()
        .map(|argv| {
            let argv: Vec<String> = argv.iter().map(|a| a.to_string()).collect();
            let (binary, project, stop) = (binary.clone(), project.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let _ = std::process::Command::new(&binary)
                        .args(&argv)
                        .arg(&project)
                        .output();
                }
            })
        })
        .collect();

    let deadline = Instant::now() + Duration::from_secs(8);
    let mut failure = None;
    let mut rounds = 0;
    let mut successes = 0;
    while Instant::now() < deadline && rounds < 60 {
        rounds += 1;
        let out = damsel()
            .arg("analyze")
            .arg(&target)
            .arg("--refresh")
            .output()
            .unwrap();
        let text = error_text(&out);
        let tolerated = text.contains("[not_a_project]")
            || text.contains("[project_exists]")
            || text.contains("store io error");
        let ok = out.status.success();
        successes += usize::from(ok);
        if (!ok && (!tolerated || text.contains("failed to remove")))
            || (ok && !project.join("project.db").is_file())
        {
            failure = Some(format!("round {rounds}: {text}"));
            break;
        }
    }
    stop.store(true, Ordering::Relaxed);
    for reader in readers {
        reader.join().unwrap();
    }
    let listing: Vec<String> = std::fs::read_dir(&project)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        failure.is_none(),
        "{failure:?}; directory holds {listing:?}"
    );
    assert!(successes > 0, "no round of {rounds} succeeded");
    // Nothing is stuck: a plain refresh works and the project is usable.
    analyze(&target, &["--refresh"]);
    let out = damsel()
        .arg("functions")
        .arg(&project)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();
    assert!(out.status.success(), "got: {}", error_text(&out));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(body["count"].as_u64().unwrap() > 0, "got: {body}");
    assert_index_matches_store(&project);
}

#[test]
fn index_follows_a_cli_annotation() {
    let (_dir, target) = macho_target("annotate");
    analyze(&target, &[]);
    let project = project_of(&target);
    damsel()
        .arg("annotate")
        .arg(&project)
        .arg("--function")
        .arg("_main")
        .arg("--rename")
        .arg("main_entry")
        .assert()
        .success();
    let body = index_json(&project, &[]);
    assert!(
        body["status"] == "fresh" || body["status"] == "rebuilt",
        "got: {body}"
    );
    assert_index_matches_store(&project);
    let store = open_project(&project);
    let (index, _) = nav::open(&store).unwrap();
    assert_eq!(index.function_count(Some("main_entry")).unwrap(), 1);
    drop((index, store));

    // An index from before the rename, put back, is stale.
    let old = std::fs::read(project.join("nav.db")).unwrap();
    damsel()
        .arg("annotate")
        .arg(&project)
        .arg("--function")
        .arg("main_entry")
        .arg("--comment")
        .arg("entry point")
        .assert()
        .success();
    for side in ["nav.db-wal", "nav.db-shm"] {
        let _ = std::fs::remove_file(project.join(side));
    }
    std::fs::write(project.join("nav.db"), old).unwrap();
    assert_eq!(index_json(&project, &[])["status"], "rebuilt");
    assert_index_matches_store(&project);
}

#[test]
fn index_rebuilds_a_deleted_index() {
    let (_dir, target) = macho_target("deleted");
    analyze(&target, &[]);
    let project = project_of(&target);
    for name in ["nav.db", "nav.db-wal", "nav.db-shm"] {
        let _ = std::fs::remove_file(project.join(name));
    }
    assert_eq!(index_json(&target, &[])["status"], "rebuilt");
    assert_index_matches_store(&project);
    assert_eq!(index_json(&target, &[])["status"], "fresh");
}

#[test]
fn index_rebuilds_a_garbage_index() {
    let (_dir, target) = macho_target("garbage");
    analyze(&target, &[]);
    let project = project_of(&target);
    for name in ["nav.db-wal", "nav.db-shm"] {
        let _ = std::fs::remove_file(project.join(name));
    }
    std::fs::write(
        project.join("nav.db"),
        b"this is not a database, it is a text file of some length",
    )
    .unwrap();
    assert_eq!(index_json(&target, &[])["status"], "rebuilt");
    assert_index_matches_store(&project);
}

#[test]
fn index_rebuilds_an_index_with_a_damaged_table_page() {
    let (_dir, target) = macho_target("damaged-page");
    analyze(&target, &[]);
    let project = project_of(&target);
    // The page of the function table: the freshness check reads only the
    // meta table, so the index opens as fresh and the counts fail.
    damage_nav_page(&project, NAV_FUNCTION_PAGE);
    assert_eq!(index_json(&target, &[])["status"], "rebuilt");
    assert!(!nav_page_is_damaged(&project, NAV_FUNCTION_PAGE));
    assert_index_matches_store(&project);
    assert_eq!(index_json(&target, &[])["status"], "fresh");
}

#[test]
fn index_force_rebuilds_and_text_reports_the_status() {
    let (dir, target) = macho_target("force");
    analyze(&target, &[]);
    let project = project_of(&target);
    // A page that neither the freshness check nor the counts read: only a
    // real rebuild writes it again.
    damage_nav_page(&project, NAV_XREF_PAGE);
    let body = index_json(&target, &["--force"]);
    assert_eq!(body["status"], "rebuilt");
    assert_eq!(body["bytes"], nav_bytes(&project));
    assert!(
        !nav_page_is_damaged(&project, NAV_XREF_PAGE),
        "--force left the index as it was"
    );
    assert_index_matches_store(&project);

    // Paths are reported as given, like the other project commands.
    let out = damsel()
        .current_dir(&dir)
        .arg("index")
        .arg("arm64-symbolized")
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();
    assert!(out.status.success(), "got: {}", error_text(&out));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["project_path"], "arm64-symbolized.damsel");
    assert_eq!(
        Path::new(body["index_path"].as_str().unwrap()),
        Path::new("arm64-symbolized.damsel/nav.db")
    );

    let out = damsel().arg("index").arg(&target).output().unwrap();
    assert!(out.status.success(), "got: {}", error_text(&out));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("index fresh -> "), "got: {text}");
    for field in ["function_rows", "strings", "bytes", "elapsed_ms"] {
        assert!(text.contains(field), "no {field} in: {text}");
    }
}

#[test]
fn index_without_a_project_is_project_not_found() {
    let (dir, target) = macho_target("missing");
    for argv in [vec![], vec!["--format", "json"]] {
        let out = damsel()
            .arg("index")
            .arg(&target)
            .args(&argv)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        let text = error_text(&out);
        assert!(text.contains("project_not_found"), "got: {text}");
    }
    assert!(!dir.join("arm64-symbolized.damsel").exists());
}

/// Runs `argv` under an open-file limit, from the lowest limit up, in a new
/// directory each time, and returns the first run that succeeds. The store
/// needs fewer descriptors than the store and the index together, so the
/// first limit that lets the analysis finish is one that fails the index
/// build. `make` sets up the directory and returns the argv.
#[cfg(unix)]
fn first_success_under_fd_limit(
    name: &str,
    make: impl Fn(&Path) -> Vec<std::ffi::OsString>,
) -> (ScratchDir, std::process::Output, u32) {
    let binary = assert_cmd::cargo::cargo_bin("damsel-cli");
    for limit in 3..=64u32 {
        let dir = scratch_dir(&format!("{name}-{limit}"));
        let argv = make(&dir);
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("ulimit -n {limit} && exec \"$0\" \"$@\""))
            .arg(&binary)
            .args(&argv)
            .output()
            .unwrap();
        if out.status.success() {
            return (dir, out, limit);
        }
    }
    panic!("no open-file limit up to 64 lets {name} finish");
}

#[cfg(unix)]
fn warning_lines(out: &std::process::Output) -> Vec<String> {
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .map(str::to_string)
        .collect()
}

#[cfg(unix)]
#[test]
fn analyze_index_failure_is_one_warning() {
    let (dir, out, limit) = first_success_under_fd_limit("fd-analyze", |dir| {
        let target = dir.join("arm64-symbolized");
        std::fs::copy(repo_root().join("fixtures/bin/arm64-symbolized"), &target).unwrap();
        vec![
            "analyze".into(),
            target.into_os_string(),
            "--format".into(),
            "json".into(),
        ]
    });
    let target = dir.join("arm64-symbolized");
    let project = project_of(&target);
    let lines = warning_lines(&out);
    assert_eq!(lines.len(), 1, "limit {limit}, stderr: {lines:?}");
    assert!(
        lines[0].starts_with("warning: navigation index not built"),
        "got: {lines:?}"
    );
    assert!(
        lines[0].contains(&project.display().to_string()),
        "the warning names no project: {lines:?}"
    );

    // Same stdout as a run without the limit, apart from the id and path.
    let (_other_dir, other) = macho_target("fd-analyze-normal");
    let normal = analyze(&other, &["--format", "json"]).stdout;
    let strip = |bytes: &[u8]| {
        let mut value: Value = serde_json::from_slice(bytes).unwrap();
        value["project"]["project_id"] = Value::Null;
        value["project_path"] = Value::Null;
        value
    };
    assert_eq!(strip(&out.stdout), strip(&normal));

    // The facts are committed, so a listing still answers: the same rows as
    // a listing read from the facts alone.
    let listing = |mode: &str| {
        let out = damsel()
            .arg("functions")
            .arg(&target)
            .args(["--format", "json"])
            .env("DAMSEL_NAV_INDEX", mode)
            .output()
            .unwrap();
        assert!(out.status.success(), "{mode}: {}", error_text(&out));
        out
    };
    let from_facts = listing("off");
    let listed = listing("auto");
    assert_eq!(listed.stdout, from_facts.stdout);
    assert!(listed.stderr.is_empty(), "{}", error_text(&listed));

    // A listing builds a missing index, so the index is up to date after it
    // and `damsel index` has nothing left to rebuild.
    assert_eq!(index_json(&target, &[])["status"], "fresh");
    assert_index_matches_store(&project);
}

#[cfg(unix)]
#[test]
fn batch_index_failure_is_one_warning_naming_the_project() {
    let (dir, out, limit) = first_success_under_fd_limit("fd-batch", |dir| {
        let target = dir.join("arm64-symbolized");
        std::fs::copy(repo_root().join("fixtures/bin/arm64-symbolized"), &target).unwrap();
        let list = dir.join("batch.txt");
        std::fs::write(&list, format!("{}\n", target.display())).unwrap();
        vec![
            "batch".into(),
            "--inputs".into(),
            list.into_os_string(),
            "--out".into(),
            dir.join("results").into_os_string(),
        ]
    });
    let project = dir.join("results/arm64-symbolized.damsel");
    let lines = warning_lines(&out);
    assert_eq!(lines.len(), 1, "limit {limit}, stderr: {lines:?}");
    assert!(
        lines[0].starts_with("warning: navigation index not built"),
        "got: {lines:?}"
    );
    assert!(
        lines[0].contains(&project.display().to_string()),
        "the warning names no project: {lines:?}"
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.starts_with("batch: 1 passed, 0 failed -> "),
        "got: {stdout}"
    );
    assert_eq!(index_json(&project, &[])["status"], "rebuilt");
    assert_index_matches_store(&project);
}
