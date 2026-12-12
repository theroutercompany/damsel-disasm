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

#[path = "support/store_gone.rs"]
mod store_gone;

/// Tells apart scratch directories made in the same clock tick: the
/// clock of some hosts counts only microseconds, and tests run in parallel.
static SCRATCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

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
    let seq = SCRATCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("damsel-nav-index-{name}-{nanos}-{seq}"));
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

/// Name and size of every entry of `dir`, sorted by name.
fn dir_listing(dir: &Path) -> Vec<(String, u64)> {
    let mut entries: Vec<(String, u64)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            (name, entry.metadata().unwrap().len())
        })
        .collect();
    entries.sort();
    entries
}

/// The bytes of a navigation index as `analyze` leaves it: a project is
/// analyzed in a directory of its own and its `nav.db` is read once the
/// command has closed it.
fn real_index_bytes(name: &str) -> Vec<u8> {
    let (_dir, target) = macho_target(name);
    analyze(&target, &[]);
    let project = project_of(&target);
    assert!(
        !project.join("nav.db-wal").exists(),
        "the index is not folded into nav.db"
    );
    let bytes = std::fs::read(project.join("nav.db")).unwrap();
    assert!(bytes.starts_with(b"SQLite format 3\0"));
    bytes
}

/// Names and bytes of files to write.
type Files<'a> = Vec<(&'a str, &'a [u8])>;

/// A project directory built by hand beside a copy of the fixture: no
/// `analyze` has run in it.
fn hand_built_project(name: &str, files: &[(&str, &[u8])]) -> (ScratchDir, PathBuf, PathBuf) {
    let (dir, target) = macho_target(name);
    let project = project_of(&target);
    std::fs::create_dir(&project).unwrap();
    for (file, bytes) in files {
        std::fs::write(project.join(file), bytes).unwrap();
    }
    (dir, target, project)
}

/// `analyze --refresh` succeeds and the project then lists its functions.
fn assert_refresh_rebuilds(target: &Path, project: &Path, state: &str) {
    let out = damsel()
        .arg("analyze")
        .arg(target)
        .arg("--refresh")
        .output()
        .unwrap();
    assert!(out.status.success(), "{state}: {}", error_text(&out));
    let out = damsel()
        .arg("functions")
        .arg(project)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();
    assert!(out.status.success(), "{state}: {}", error_text(&out));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(body["count"].as_u64().unwrap() > 0, "{state}: {body}");
    assert_index_matches_store(project);
}

/// `analyze --refresh` answers `not_a_project` and leaves every file of
/// the directory as it was, byte for byte.
fn assert_refresh_refuses(target: &Path, project: &Path, state: &str) -> String {
    let before: Vec<(String, Vec<u8>)> = dir_listing(project)
        .into_iter()
        .map(|(name, _)| {
            let bytes = std::fs::read(project.join(&name)).unwrap();
            (name, bytes)
        })
        .collect();
    let out = damsel()
        .arg("analyze")
        .arg(target)
        .arg("--refresh")
        .output()
        .unwrap();
    let text = error_text(&out);
    assert_eq!(out.status.code(), Some(1), "{state}: {text}");
    assert!(text.contains("error [not_a_project]"), "{state}: {text}");
    let after: Vec<(String, Vec<u8>)> = dir_listing(project)
        .into_iter()
        .map(|(name, _)| {
            let bytes = std::fs::read(project.join(&name)).unwrap();
            (name, bytes)
        })
        .collect();
    assert!(after == before, "{state}: the directory changed");
    text
}

/// What a reader that raced a refresh leaves: an index of the deleted
/// project beside an empty `project.db`. The next refresh takes the
/// directory back.
#[test]
fn refresh_replaces_an_index_beside_an_empty_store() {
    let index = real_index_bytes("orphan-empty-store-src");
    let (_dir, target, project) = hand_built_project(
        "orphan-empty-store",
        &[("project.db", b""), ("nav.db", &index)],
    );
    assert_refresh_rebuilds(&target, &project, "index beside an empty store");
}

/// The same index with no `project.db` at all.
#[test]
fn refresh_replaces_an_index_without_a_store() {
    let index = real_index_bytes("orphan-no-store-src");
    let (_dir, target, project) = hand_built_project("orphan-no-store", &[("nav.db", &index)]);
    assert_refresh_rebuilds(&target, &project, "index without a store");
}

/// Both states again with the index's three side files, which belong to
/// the index beside them whatever they hold.
#[test]
fn refresh_replaces_an_orphan_index_with_its_side_files() {
    let index = real_index_bytes("orphan-side-src");
    for store in [None, Some(&b""[..])] {
        let mut files: Vec<(&str, &[u8])> = vec![
            ("nav.db", &index),
            ("nav.db-wal", b"log"),
            ("nav.db-shm", b"shared"),
            ("nav.db-journal", b"journal"),
        ];
        files.extend(store.map(|bytes| ("project.db", bytes)));
        let state = format!("index and side files, store: {store:?}");
        let (_dir, target, project) = hand_built_project("orphan-side", &files);
        assert_refresh_rebuilds(&target, &project, &state);
    }
}

/// The size SQLite gives its shared-memory file: one page of 32 KiB, here
/// with nothing in it.
static SHM_PAGE: [u8; 32768] = [0; 32768];

/// An index file that a build created and never wrote to holds nothing.
/// Beside it only side files without data of their own are taken: the
/// rebuildable `-shm`, and an empty `-wal` or `-journal`.
#[test]
fn refresh_replaces_an_empty_index_file() {
    for store in [None, Some(&b""[..])] {
        for side in [false, true] {
            let mut files: Vec<(&str, &[u8])> = vec![("nav.db", b"")];
            if side {
                files.extend([
                    ("nav.db-wal", &b""[..]),
                    ("nav.db-shm", &SHM_PAGE),
                    ("nav.db-journal", b""),
                ]);
            }
            files.extend(store.map(|bytes| ("project.db", bytes)));
            let state = format!("empty nav.db, side files: {side}, store: {store:?}");
            let (_dir, target, project) = hand_built_project("orphan-empty-index", &files);
            assert_refresh_rebuilds(&target, &project, &state);
        }
    }
}

/// A `nav.db` that is not a navigation index is a file damsel did not
/// write: beside an empty store, and beside none, the directory is refused
/// and the file is intact. So is a write-ahead log with content beside an
/// index file that holds nothing: the log cannot be told from another
/// program's.
#[test]
fn refresh_refuses_a_foreign_index_file() {
    // A valid SQLite database that is not an index: a project store.
    let store_bytes = {
        let (_dir, target) = macho_target("foreign-src");
        analyze(&target, &[]);
        std::fs::read(project_of(&target).join("project.db")).unwrap()
    };
    assert!(store_bytes.starts_with(b"SQLite format 3\0"));
    let garbage = [0xAAu8; 8192];
    let foreign: [(&str, Files); 5] = [
        ("a few other bytes", vec![("nav.db", b"index")]),
        ("two pages of other bytes", vec![("nav.db", &garbage)]),
        ("another database", vec![("nav.db", &store_bytes)]),
        (
            "a log with content beside an empty nav.db",
            vec![("nav.db", b""), ("nav.db-wal", b"log")],
        ),
        (
            "a journal with content and no nav.db",
            vec![("nav.db-journal", b"journal")],
        ),
    ];
    for (what, files) in &foreign {
        for store in [None, Some(&b""[..])] {
            let mut files = files.clone();
            files.extend(store.map(|bytes| ("project.db", bytes)));
            let state = format!("{what}, store: {store:?}");
            let (_dir, target, project) = hand_built_project("foreign", &files);
            let text = assert_refresh_refuses(&target, &project, &state);
            assert!(
                text.contains("is not shown to be part of a damsel navigation index"),
                "{state}: {text}"
            );
            assert!(
                text.contains(if store.is_some() {
                    "sits beside an empty project.db"
                } else {
                    "it holds no damsel project.db"
                }),
                "{state}: {text}"
            );
        }
    }
}

/// An index file that is a link is never read through or deleted here:
/// not a `nav.db` that points at a real index, and not a side file beside
/// a real index.
#[cfg(unix)]
#[test]
fn refresh_refuses_linked_index_files_without_a_store() {
    let index = real_index_bytes("orphan-link-src");
    for linked in ["nav.db", "nav.db-wal"] {
        for store in [None, Some(&b""[..])] {
            let state = format!("linked {linked}, store: {store:?}");
            let mut files: Files = store
                .map(|bytes| ("project.db", bytes))
                .into_iter()
                .collect();
            let pointee: &[u8] = if linked == "nav.db" {
                &index
            } else {
                files.push(("nav.db", &index));
                b""
            };
            let (dir, target, project) = hand_built_project("orphan-link", &files);
            let elsewhere = dir.join("elsewhere");
            std::fs::write(&elsewhere, pointee).unwrap();
            std::os::unix::fs::symlink(&elsewhere, project.join(linked)).unwrap();
            assert_refresh_refuses(&target, &project, &state);
            assert!(
                std::fs::symlink_metadata(project.join(linked))
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                "{state}"
            );
            assert_eq!(std::fs::read(&elsewhere).unwrap(), pointee, "{state}");
        }
    }
}

#[test]
fn refresh_refuses_a_nav_db_that_is_not_an_index_beside_an_empty_store() {
    // A crash before the store writes its header leaves a zero-byte
    // project.db. A nav.db beside it that is not shown to be an index is
    // not damsel's (an index of the deleted project is replaced instead:
    // `refresh_replaces_an_index_beside_an_empty_store`).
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
    assert!(
        text.contains("`nav.db` sits beside an empty project.db"),
        "got: {text}"
    );
    assert!(project.join("nav.db").exists(), "nav.db was deleted");
    assert!(
        project.join("project.db").exists(),
        "project.db was deleted"
    );
}

/// A refresh beside a real store takes a `nav.db` that is not a readable
/// index as derived data: it is deleted and the refresh succeeds. The
/// store vouches for it, so no look at its content is needed.
#[test]
fn refresh_beside_a_real_store_deletes_a_damaged_index() {
    let store_bytes = {
        let (_dir, target) = macho_target("damaged-src");
        analyze(&target, &[]);
        std::fs::read(project_of(&target).join("project.db")).unwrap()
    };
    let garbage = [0xAAu8; 8192];
    // What the file holds, and the log beside it, if any.
    type Damaged<'a> = (&'a str, &'a [u8], Option<&'a [u8]>);
    let damaged: [Damaged; 4] = [
        ("a few other bytes", b"index", None),
        ("two pages of other bytes", &garbage, None),
        ("another database", &store_bytes, None),
        ("bytes and a log with content", b"index", Some(b"log")),
    ];
    for (what, bytes, log) in damaged {
        let (_dir, target) = macho_target("damaged");
        analyze(&target, &[]);
        let project = project_of(&target);
        for name in ["nav.db", "nav.db-wal", "nav.db-shm", "nav.db-journal"] {
            let _ = std::fs::remove_file(project.join(name));
        }
        std::fs::write(project.join("nav.db"), bytes).unwrap();
        if let Some(log) = log {
            std::fs::write(project.join("nav.db-wal"), log).unwrap();
        }
        assert_refresh_rebuilds(&target, &project, what);
    }
}

/// `nav.db-shm` is SQLite's shared-memory file: its size is a multiple of
/// 32 KiB. A file of another size is not SQLite's, so it is not taken as
/// the side file of an index that is missing or holds nothing.
#[test]
fn refresh_refuses_a_shm_file_that_cannot_be_sqlites() {
    for store in [None, Some(&b""[..])] {
        for nav in [None, Some(&b""[..])] {
            let mut files: Files = vec![("nav.db-shm", b"shared")];
            files.extend(nav.map(|bytes| ("nav.db", bytes)));
            files.extend(store.map(|bytes| ("project.db", bytes)));
            let state = format!("odd shm, nav.db: {nav:?}, store: {store:?}");
            let (_dir, target, project) = hand_built_project("odd-shm", &files);
            assert_refresh_refuses(&target, &project, &state);
        }
        // One page of it is what SQLite writes.
        let mut files: Files = vec![("nav.db-shm", &SHM_PAGE)];
        files.extend(store.map(|bytes| ("project.db", bytes)));
        let state = format!("shm of one page, store: {store:?}");
        let (_dir, target, project) = hand_built_project("page-shm", &files);
        assert_refresh_rebuilds(&target, &project, &state);
    }
}

/// SQLite itself leaves the shared-memory file at 3 bytes (a first
/// connection truncates it before mapping the first region) or at a
/// multiple of 4096 (while it is being extended); a process stopped at
/// that moment leaves such a file. Both are taken, other sizes are not.
#[test]
fn refresh_takes_the_transient_shm_sizes_sqlite_leaves() {
    let sizes: [(usize, bool); 5] = [
        (3, true),
        (4096, true),
        (8192, true),
        (5, false),
        (4097, false),
    ];
    for (len, taken) in sizes {
        let shm = vec![0u8; len];
        for store in [None, Some(&b""[..])] {
            for nav in [None, Some(&b""[..])] {
                let mut files: Files = vec![("nav.db-shm", &shm)];
                files.extend(nav.map(|bytes| ("nav.db", bytes)));
                files.extend(store.map(|bytes| ("project.db", bytes)));
                let state = format!("shm of {len} bytes, nav.db: {nav:?}, store: {store:?}");
                let (_dir, target, project) = hand_built_project("transient-shm", &files);
                if taken {
                    assert_refresh_rebuilds(&target, &project, &state);
                } else {
                    assert_refresh_refuses(&target, &project, &state);
                }
            }
        }
    }
}

/// A read command on a directory that holds no project fails with
/// `project_not_found` and creates nothing there: not an empty
/// `project.db`, and no index beside one. Run on an empty directory, on
/// one whose `project.db` has no bytes, and on that one with another
/// program's `nav.db`, which no command may take for an index to remove.
#[test]
fn read_commands_leave_a_directory_without_a_project_alone() {
    let commands: [&[&str]; 9] = [
        &["functions", "<dir>"],
        &["xrefs", "<dir>", "--to", "0x100000460"],
        &["strings", "<dir>"],
        &["search", "<dir>", "x"],
        &["index", "<dir>"],
        &["index", "<dir>", "--force"],
        &["project", "show", "<dir>"],
        &["functions", "<dir>", "--format", "json"],
        &["index", "<dir>", "--format", "json"],
    ];
    let states: [&[(&str, &[u8])]; 3] = [
        &[],
        &[("project.db", b"")],
        &[("project.db", b""), ("nav.db", b"mine")],
    ];
    for files in states {
        let (_dir, _target, project) = hand_built_project("no-project", files);
        let before = dir_listing(&project);
        for command in commands {
            let argv: Vec<&std::ffi::OsStr> = command
                .iter()
                .map(|arg| match *arg {
                    "<dir>" => project.as_os_str(),
                    other => other.as_ref(),
                })
                .collect();
            let out = damsel().args(&argv).output().unwrap();
            let text = error_text(&out);
            assert_eq!(out.status.code(), Some(1), "{command:?}: {text}");
            assert!(text.contains("project_not_found"), "{command:?}: {text}");
            assert_eq!(
                dir_listing(&project),
                before,
                "{command:?} changed the directory"
            );
        }
    }
}

/// `damsel index --force` opens a project, and the project's store is
/// then taken away before the index is built, as a refresh that runs
/// beside it does: deleted, or deleted and left as an empty `project.db`
/// by a failed analysis. The command must fail with `project_not_found`
/// and leave no index in a directory that holds no project; the next
/// refresh works.
///
/// The order is fixed, not raced. A second project directory whose
/// `nav.db` is a link to the first one's index is built in this process
/// with a name display that blocks: that build holds the index's write
/// lock. The command is started, its open of the store is seen (the
/// store's `-shm` appears), the store is taken away, and only then is the
/// lock released.
#[cfg(unix)]
#[test]
fn index_leaves_nothing_when_the_store_goes_away() {
    for empty_store in [false, true] {
        let state = format!("store left empty: {empty_store}");
        let (dir, target) = macho_target("index-store-gone");
        analyze(&target, &[]);
        let project = project_of(&target);
        assert_eq!(
            dir_listing(&project)
                .into_iter()
                .map(|(name, _)| name)
                .collect::<Vec<_>>(),
            ["nav.db", "project.db"]
        );

        let lock = store_gone::hold_index_lock(&project, &dir.join("holder.damsel"));
        let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("damsel-cli"))
            .arg("index")
            .arg("--force")
            .arg(&project)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        store_gone::wait_until_store_is_open(&project, &mut child, &state);
        // It has the store open and waits for the index.
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            child.try_wait().unwrap().is_none(),
            "{state}: the command did not wait for the index"
        );
        store_gone::take_store_away(&project, empty_store);
        lock.release();

        let out = child.wait_with_output().unwrap();
        let text = error_text(&out);
        let left: Vec<String> = dir_listing(&project)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(out.status.code(), Some(1), "{state}: {text}; left {left:?}");
        assert!(text.contains("project_not_found"), "{state}: {text}");
        let expected: &[&str] = if empty_store { &["project.db"] } else { &[] };
        assert_eq!(left, expected, "{state}");
        assert_refresh_rebuilds(&target, &project, &state);
    }
}

/// The same race for every other command that builds a missing or stale
/// index: the store goes away while the command waits for the index, and
/// the command then builds it. Each one fails with `project_not_found`,
/// prints nothing, and leaves no index in a directory with no project.
///
/// The index is stale for these commands (built without readable names),
/// so each of them must build it, and the build waits for the lock that
/// the test holds. They wait for it at most a quarter of a second, so
/// the store is taken away and the lock released at once.
#[cfg(unix)]
#[test]
fn commands_that_build_the_index_leave_nothing_when_the_store_goes_away() {
    let commands: [&[&str]; 8] = [
        &["functions", "<dir>"],
        &["xrefs", "<dir>", "--to", "0x100000460"],
        &["strings", "<dir>"],
        &["search", "<dir>", "x"],
        &["callgraph", "<dir>", "--root", "0x100000460"],
        &["query", "<dir>", "--callers-of", "0x100000460"],
        &["summary", "<dir>", "--function", "0x100000460"],
        &["explain", "<dir>", "0x100000460"],
    ];
    let mut problems: Vec<String> = Vec::new();
    for command in commands {
        for empty_store in [false, true] {
            let state = format!("{command:?}, store left empty: {empty_store}");
            let (dir, target) = macho_target("commands-store-gone");
            analyze(&target, &[]);
            let project = project_of(&target);
            store_gone::make_index_stale(&project);

            let lock = store_gone::hold_index_lock(&project, &dir.join("holder.damsel"));
            let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("damsel-cli"));
            child.args(command.iter().map(|arg| match *arg {
                "<dir>" => project.as_os_str(),
                other => other.as_ref(),
            }));
            let mut child = child
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            store_gone::wait_until_store_is_open(&project, &mut child, &state);
            store_gone::take_store_away(&project, empty_store);
            lock.release();

            let out = child.wait_with_output().unwrap();
            let text = error_text(&out);
            let left: Vec<String> = dir_listing(&project)
                .into_iter()
                .map(|(name, _)| name)
                .collect();
            let expected: &[&str] = if empty_store { &["project.db"] } else { &[] };
            if out.status.code() != Some(1)
                || !text.contains("project_not_found")
                || !out.stdout.is_empty()
                || left != expected
            {
                problems.push(format!(
                    "{state}: exit {:?}, left {left:?}, stdout {} bytes: {text}",
                    out.status.code(),
                    out.stdout.len()
                ));
                continue;
            }
            assert_refresh_rebuilds(&target, &project, &state);
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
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
/// store after the old project was deleted (`project_exists`,
/// `store io error`). In those two cases the old facts are gone. A reader
/// no longer leaves an empty `project.db` where it found the store
/// deleted, which was how `project_exists` came about; the tolerance
/// stays, since it hides nothing the final refresh would not catch.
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
