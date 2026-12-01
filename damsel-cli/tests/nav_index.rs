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
use std::time::{SystemTime, UNIX_EPOCH};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn scratch_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("damsel-nav-index-{name}-{nanos}"));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

/// A copy of the Mach-O fixture in its own directory.
fn macho_target(name: &str) -> (PathBuf, PathBuf) {
    let dir = scratch_dir(name);
    let target = dir.join("arm64-symbolized");
    std::fs::copy(repo_root().join("fixtures/bin/arm64-symbolized"), &target).unwrap();
    (dir, target)
}

/// The synthetic ELF shared object in its own directory.
fn elf_target(name: &str) -> (PathBuf, PathBuf) {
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
    assert!(body["elapsed_ms"].is_u64());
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
    assert!(project.join("nav.db").exists(), "nav.db was deleted");
    assert!(!project.join("project.db").exists());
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
fn index_force_rebuilds_and_text_reports_the_status() {
    let (_dir, target) = macho_target("force");
    analyze(&target, &[]);
    assert_eq!(index_json(&target, &["--force"])["status"], "rebuilt");
    assert_index_matches_store(&project_of(&target));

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
