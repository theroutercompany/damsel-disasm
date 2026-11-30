//! `analyze` and `batch` safety contracts: refresh deletes only what damsel
//! wrote, same-name targets never overwrite each other, a failed ELF analysis
//! leaves no partial facts, and a closed stdout is not a panic.

use assert_cmd::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

const SYMBOLIZED: &str = "fixtures/bin/arm64-symbolized";
const AMBIGUOUS_CACHE: &str = "fixtures/shared-cache-corpus/ambiguous-basename.cache";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

/// A fresh, empty scratch directory per test.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cli-analyze-safety-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

fn copy_fixture(fixture: &str, to: &Path) {
    std::fs::copy(repo_root().join(fixture), to).expect("copy fixture");
}

/// A directory that shares a project's name but was not written by damsel.
fn make_decoy(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).expect("create decoy dir");
    let sentinel = dir.join("notes.txt");
    std::fs::write(&sentinel, "user data").expect("write sentinel");
    sentinel
}

fn assert_refused(output: &std::process::Output, sentinel: &Path) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let (path, status) = (sentinel.display(), output.status);
    let context = format!("{path}: {status}, stderr: {stderr}");
    assert_eq!(output.status.code(), Some(1), "{context}");
    assert!(stderr.contains("error [not_a_project]"), "{context}");
    let kept = std::fs::symlink_metadata(sentinel).is_ok();
    assert!(kept, "refresh deleted {}", sentinel.display());
}

fn fact_count(project: &Path) -> u64 {
    let show = damsel()
        .args(["project", "show", "--format", "json"])
        .arg(project)
        .output()
        .expect("run project show");
    assert!(
        show.status.success(),
        "{}",
        String::from_utf8_lossy(&show.stderr)
    );
    let body: Value = serde_json::from_slice(&show.stdout).expect("project show json");
    body["facts"].as_u64().expect("facts count")
}

#[test]
fn refresh_refuses_non_project_dir() {
    let dir = scratch("refresh-decoy");

    let macho = dir.join("tool");
    copy_fixture(SYMBOLIZED, &macho);
    let sentinel = make_decoy(&dir.join("tool.damsel"));
    let output = damsel()
        .arg("analyze")
        .arg(&macho)
        .arg("--refresh")
        .output()
        .unwrap();
    assert_refused(&output, &sentinel);

    let elf = dir.join("libfake.so.1");
    std::fs::write(&elf, damsel_elf::synth::shared_object()).unwrap();
    let sentinel = make_decoy(&dir.join("libfake.so.1.damsel"));
    let output = damsel()
        .arg("analyze")
        .arg(&elf)
        .arg("--refresh")
        .output()
        .unwrap();
    assert_refused(&output, &sentinel);

    let cache = dir.join("ambiguous-basename.cache");
    copy_fixture(AMBIGUOUS_CACHE, &cache);
    let sentinel = make_decoy(&dir.join("ambiguous-basename.cache.libsqlite3.dylib.damsel"));
    let output = damsel()
        .arg("analyze")
        .arg(&cache)
        .args(["--image", "/usr/lib/libsqlite3.dylib", "--refresh"])
        .output()
        .unwrap();
    assert_refused(&output, &sentinel);
}

/// An `analyze` interrupted before it creates `project.db`, or a refresh
/// interrupted before `remove_dir`, can leave an empty project directory.
/// Plain `analyze` still says `project_exists` there, as the base build
/// does; a refresh rebuilds it, also with Finder's `.DS_Store` inside.
#[test]
fn refresh_rebuilds_empty_project_dir() {
    let dir = scratch("refresh-empty-dir");
    for (name, file) in [("empty", None), ("finder-only", Some(".DS_Store"))] {
        let target = dir.join(name);
        copy_fixture(SYMBOLIZED, &target);
        let project = dir.join(format!("{name}.damsel"));
        std::fs::create_dir(&project).unwrap();
        if let Some(file) = file {
            std::fs::write(project.join(file), b"Bud1").unwrap();
        }

        let plain = damsel().arg("analyze").arg(&target).output().unwrap();
        let stderr = String::from_utf8_lossy(&plain.stderr);
        assert_eq!(plain.status.code(), Some(1), "{name}: {stderr}");
        let exists = stderr.contains("error [project_exists]");
        assert!(exists, "{name}: {stderr}");

        damsel()
            .arg("analyze")
            .arg(&target)
            .arg("--refresh")
            .assert()
            .success();
        assert!(fact_count(&project) > 0, "{name}");
    }
}

#[test]
fn refresh_refuses_project_with_foreign_files() {
    let dir = scratch("refresh-foreign");
    let target = dir.join("tool");
    copy_fixture(SYMBOLIZED, &target);
    damsel().arg("analyze").arg(&target).assert().success();
    let project = dir.join("tool.damsel");
    let sentinel = project.join("notes.txt");
    std::fs::write(&sentinel, "user data").unwrap();

    let output = damsel()
        .arg("analyze")
        .arg(&target)
        .arg("--refresh")
        .output()
        .unwrap();
    assert_refused(&output, &sentinel);
    assert!(project.join("project.db").is_file());
}

/// Finder writes `.DS_Store` into any folder a user opens. It carries no user
/// data, so it does not block a refresh.
#[test]
fn refresh_tolerates_finder_metadata() {
    let dir = scratch("refresh-ds-store");
    let target = dir.join("tool");
    copy_fixture(SYMBOLIZED, &target);
    damsel().arg("analyze").arg(&target).assert().success();
    let project = dir.join("tool.damsel");
    std::fs::write(project.join(".DS_Store"), b"Bud1").unwrap();

    damsel()
        .arg("analyze")
        .arg(&target)
        .arg("--refresh")
        .assert()
        .success();
    assert!(fact_count(&project) > 0);
}

/// A crash in rollback-journal mode (before the WAL switch) can leave
/// `project.db-journal` beside a real project; a refresh rebuilds it.
#[test]
fn refresh_tolerates_rollback_journal() {
    let dir = scratch("refresh-journal");
    let target = dir.join("tool");
    copy_fixture(SYMBOLIZED, &target);
    damsel().arg("analyze").arg(&target).assert().success();
    let project = dir.join("tool.damsel");
    std::fs::write(project.join("project.db-journal"), b"").unwrap();

    damsel()
        .arg("analyze")
        .arg(&target)
        .arg("--refresh")
        .assert()
        .success();
    assert!(fact_count(&project) > 0);
}

/// A crash before the store writes its header leaves a zero-byte
/// `project.db`: nothing to lose, so a refresh rebuilds it.
#[test]
fn refresh_accepts_zero_byte_project_db() {
    let dir = scratch("refresh-empty-db");
    let target = dir.join("tool");
    copy_fixture(SYMBOLIZED, &target);
    let project = dir.join("tool.damsel");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("project.db"), b"").unwrap();

    damsel()
        .arg("analyze")
        .arg(&target)
        .arg("--refresh")
        .assert()
        .success();
    assert!(fact_count(&project) > 0);
}

/// `analyze` writes `target.json` only after the analysis commits, so a
/// `target.json` beside an empty `project.db` is the user's, not damsel's.
#[test]
fn refresh_refuses_target_json_beside_empty_db() {
    let dir = scratch("refresh-empty-db-target");
    let target = dir.join("tool");
    copy_fixture(SYMBOLIZED, &target);
    let project = dir.join("tool.damsel");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("project.db"), b"").unwrap();
    let sentinel = project.join("target.json");
    std::fs::write(&sentinel, "{\"user\": true}").unwrap();

    let output = damsel()
        .arg("analyze")
        .arg(&target)
        .arg("--refresh")
        .output()
        .unwrap();
    assert_refused(&output, &sentinel);
}

/// A symlink named like the project is not deleted through: the project it
/// points to survives.
#[cfg(unix)]
#[test]
fn refresh_refuses_symlinked_project_dir() {
    let dir = scratch("refresh-symlink");
    let target = dir.join("tool");
    copy_fixture(SYMBOLIZED, &target);
    damsel().arg("analyze").arg(&target).assert().success();
    let real = dir.join("elsewhere.damsel");
    std::fs::rename(dir.join("tool.damsel"), &real).unwrap();
    std::os::unix::fs::symlink(&real, dir.join("tool.damsel")).unwrap();

    let output = damsel()
        .arg("analyze")
        .arg(&target)
        .arg("--refresh")
        .output()
        .unwrap();
    assert_refused(&output, &real.join("project.db"));
}

/// A `project.db` that is a symlink to a damsel store is accepted: the
/// refresh removes the link, and the store it points to survives.
#[cfg(unix)]
#[test]
fn refresh_unlinks_symlinked_project_db() {
    let dir = scratch("refresh-symlink-db");
    let target = dir.join("tool");
    copy_fixture(SYMBOLIZED, &target);
    damsel().arg("analyze").arg(&target).assert().success();
    let project = dir.join("tool.damsel");
    let kept = dir.join("kept.db");
    std::fs::rename(project.join("project.db"), &kept).unwrap();
    std::os::unix::fs::symlink(&kept, project.join("project.db")).unwrap();
    let before = std::fs::read(&kept).unwrap();

    damsel()
        .arg("analyze")
        .arg(&target)
        .arg("--refresh")
        .assert()
        .success();
    assert!(fact_count(&project) > 0);
    assert_eq!(std::fs::read(&kept).unwrap(), before);
}

fn make_fifo(path: &Path) {
    let status = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("run mkfifo");
    assert!(status.success(), "mkfifo {}", path.display());
}

fn make_dir(path: &Path) {
    std::fs::create_dir(path).unwrap();
}

#[cfg(unix)]
fn link_to_dir(path: &Path) {
    std::os::unix::fs::symlink(".", path).unwrap();
}

#[cfg(unix)]
fn link_to_device(path: &Path) {
    std::os::unix::fs::symlink("/dev/null", path).unwrap();
}

/// Each name the guard reads, or SQLite opens beside `project.db`, must be a
/// regular file or a symlink to one. Anything else is refused before it is
/// opened: a FIFO would block the guard.
#[cfg(unix)]
#[test]
fn refresh_refuses_special_entries() {
    let dir = scratch("refresh-special");
    let template = dir.join("template");
    copy_fixture(SYMBOLIZED, &template);
    damsel().arg("analyze").arg(&template).assert().success();
    let real_db = dir.join("template.damsel/project.db");

    let cases = [
        ("project.db", make_fifo as fn(&Path)),
        ("project.db-wal", make_fifo),
        ("project.db-shm", make_fifo),
        ("project.db-journal", make_fifo),
        ("target.json", make_fifo),
        (".DS_Store", make_fifo),
        ("project.db", make_dir),
        ("project.db", link_to_dir),
        ("project.db-shm", link_to_device),
    ];
    for (index, (name, make)) in cases.into_iter().enumerate() {
        let target = dir.join(format!("tool{index}"));
        copy_fixture(SYMBOLIZED, &target);
        let project = dir.join(format!("tool{index}.damsel"));
        std::fs::create_dir(&project).unwrap();
        if name != "project.db" {
            std::fs::copy(&real_db, project.join("project.db")).unwrap();
        }
        let entry = project.join(name);
        make(&entry);

        let output = damsel()
            .arg("analyze")
            .arg(&target)
            .arg("--refresh")
            .timeout(Duration::from_secs(10))
            .output()
            .unwrap();
        assert_refused(&output, &entry);
    }
}

/// Another process holds the project open, so a `-wal` with frames and a
/// `-shm` sit beside `project.db`. A refresh still rebuilds it.
#[cfg(unix)]
#[test]
fn refresh_rebuilds_project_open_elsewhere() {
    let dir = scratch("refresh-open");
    let target = dir.join("tool");
    copy_fixture(SYMBOLIZED, &target);
    damsel().arg("analyze").arg(&target).assert().success();
    let project = dir.join("tool.damsel");
    // A different analyzer version makes the open write one row.
    let store = damsel_project::open_store(
        &project.join("project.db"),
        damsel_project::Create::Existing,
        &store_meta(),
    )
    .unwrap();
    let wal = std::fs::metadata(project.join("project.db-wal")).unwrap();
    assert!(wal.len() > 0);
    assert!(project.join("project.db-shm").is_file());

    damsel()
        .arg("analyze")
        .arg(&target)
        .arg("--refresh")
        .assert()
        .success();
    drop(store);
    assert!(fact_count(&project) > 0);
}

const INTERRUPT_DB: &str = "DAMSEL_TEST_INTERRUPT_DB";

fn store_meta() -> damsel_project::AnalysisProjectMeta {
    damsel_project::AnalysisProjectMeta {
        project_id: damsel_project::ProjectId::new("p"),
        name: "tool".to_string(),
        analyzer_version: "test".to_string(),
    }
}

/// Child of `refresh_rebuilds_interrupted_analyze`; does nothing on its own.
/// Creates the store at `$DAMSEL_TEST_INTERRUPT_DB`, writes facts in a batch
/// and exits with neither commit nor close, as an `analyze` that is killed
/// does.
#[test]
fn child_interrupts_analyze() {
    use damsel_project::{
        AddressSpaceId, AnalysisFact, AnalysisSourceKind, Confidence, FactKind, FactProvenance,
        ObjectId, SourceRecord, TypedStore,
    };

    let Some(path) = std::env::var_os(INTERRUPT_DB) else {
        return;
    };
    let mut store =
        damsel_project::open_store(Path::new(&path), damsel_project::Create::New, &store_meta())
            .unwrap();
    let source_id = store
        .add_source(SourceRecord {
            source_id: 0,
            kind: AnalysisSourceKind::MachOImage,
            label: Some("tool".to_string()),
            content_hash: None,
            parent_source_id: None,
            address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
        })
        .unwrap();
    store.begin_batch().unwrap();
    for address in 0..20_000u64 {
        let fact = AnalysisFact {
            source_id,
            object_id: Some(ObjectId::new("function", format!("{address:#x}"))),
            kind: FactKind::new("seed"),
            payload: "symbol_table".to_string(),
            confidence: Confidence::Exact,
            provenance: FactProvenance::analyzer("test", "0"),
        };
        store.put_fact(fact).unwrap();
    }
    std::process::exit(0);
}

/// `analyze` commits the schema to the WAL, then writes every fact in one
/// transaction, so a killed `analyze` leaves the schema in `project.db-wal`
/// only. A refresh rebuilds it, and these subsets of its files:
/// - `project.db` alone, which holds a header and no tables;
/// - `project.db` and `-wal` without `-shm`: the store check creates `-shm`;
/// - `-shm` alone, which a refresh that failed after deleting the store left.
///
/// The `-wal` alone may still hold another store's data, so it is refused.
#[test]
fn refresh_rebuilds_interrupted_analyze() {
    let dir = scratch("refresh-interrupted");
    let interrupted = dir.join("interrupted");
    std::fs::create_dir(&interrupted).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_interrupts_analyze", "--test-threads=1"])
        .env(INTERRUPT_DB, interrupted.join("project.db"))
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let wal = std::fs::metadata(interrupted.join("project.db-wal")).unwrap();
    assert!(wal.len() > 0);
    assert!(interrupted.join("project.db-shm").is_file());

    // A target and a `<target>.damsel` that holds copies of `files`.
    let project_with = |name: &str, files: &[&str]| {
        let target = dir.join(name);
        copy_fixture(SYMBOLIZED, &target);
        let project = dir.join(format!("{name}.damsel"));
        std::fs::create_dir(&project).unwrap();
        for file in files {
            std::fs::copy(interrupted.join(file), project.join(file)).unwrap();
        }
        (target, project)
    };
    let rebuilt = [
        project_with("tool", &["project.db", "project.db-wal", "project.db-shm"]),
        project_with("header-only", &["project.db"]),
        project_with("no-shm", &["project.db", "project.db-wal"]),
        project_with("shm-only", &["project.db-shm"]),
    ];
    let (wal_only_target, wal_only) = project_with("wal-only", &["project.db-wal"]);

    for (target, project) in &rebuilt {
        damsel()
            .arg("analyze")
            .arg(target)
            .arg("--refresh")
            .assert()
            .success();
        assert!(fact_count(project) > 0, "{}", project.display());
    }

    let sentinel = wal_only.join("project.db-wal");
    let before = std::fs::read(&sentinel).unwrap();
    let output = damsel()
        .arg("analyze")
        .arg(&wal_only_target)
        .arg("--refresh")
        .output()
        .unwrap();
    assert_refused(&output, &sentinel);
    assert_eq!(std::fs::read(&sentinel).unwrap(), before);
}

/// A failed analysis rolls its batch back: `project.db` keeps the schema and
/// the metadata, with no facts. A refresh rebuilds it.
#[test]
fn refresh_rebuilds_rolled_back_analyze() {
    use damsel_project::{
        AddressSpaceId, AnalysisSourceKind, ProjectStore, SourceRecord, TypedStore,
    };

    let dir = scratch("refresh-rolled-back");
    let target = dir.join("tool");
    copy_fixture(SYMBOLIZED, &target);
    let project = dir.join("tool.damsel");
    let db = project.join("project.db");
    let mut store =
        damsel_project::open_store(&db, damsel_project::Create::New, &store_meta()).unwrap();
    store.begin_batch().unwrap();
    store
        .add_source(SourceRecord {
            source_id: 0,
            kind: AnalysisSourceKind::MachOImage,
            label: Some("tool".to_string()),
            content_hash: None,
            parent_source_id: None,
            address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
        })
        .unwrap();
    store.rollback_batch().unwrap();
    assert!(store.sources().unwrap().is_empty());
    drop(store);

    damsel()
        .arg("analyze")
        .arg(&target)
        .arg("--refresh")
        .assert()
        .success();
    assert!(fact_count(&project) > 0);
}

/// A valid two-page SQLite database holding one table (`notes`) that is not
/// damsel's, as another application would leave it. Built by hand so the
/// test needs no SQLite library; `sqlite3 <file> .schema` prints
/// `CREATE TABLE notes(body);` and `PRAGMA integrity_check` prints `ok`.
fn foreign_sqlite_db() -> Vec<u8> {
    const PAGE: usize = 4096;
    let mut db = vec![0u8; 2 * PAGE];
    db[..16].copy_from_slice(b"SQLite format 3\0");
    db[16..18].copy_from_slice(&(PAGE as u16).to_be_bytes());
    db[18] = 1; // legacy write format
    db[19] = 1; // legacy read format
    db[21] = 64; // max embedded payload fraction
    db[22] = 32; // min embedded payload fraction
    db[23] = 32; // leaf payload fraction
    db[24..28].copy_from_slice(&1u32.to_be_bytes()); // change counter
    db[28..32].copy_from_slice(&2u32.to_be_bytes()); // size in pages
    db[40..44].copy_from_slice(&1u32.to_be_bytes()); // schema cookie
    db[44..48].copy_from_slice(&4u32.to_be_bytes()); // schema format
    db[56..60].copy_from_slice(&1u32.to_be_bytes()); // UTF-8
    db[92..96].copy_from_slice(&1u32.to_be_bytes()); // version-valid-for
    db[96..100].copy_from_slice(&3_045_000u32.to_be_bytes());

    // Page 1: the schema table, one row ("table", "notes", "notes", 2, sql).
    let sql = b"CREATE TABLE notes(body)";
    let mut record = vec![6, 23, 23, 23, 1, (sql.len() * 2 + 13) as u8];
    record.extend_from_slice(b"tablenotesnotes");
    record.push(2);
    record.extend_from_slice(sql);
    let mut cell = vec![record.len() as u8, 1];
    cell.extend_from_slice(&record);
    let start = PAGE - cell.len();
    db[start..PAGE].copy_from_slice(&cell);
    db[100] = 0x0d; // leaf table b-tree page
    db[103..105].copy_from_slice(&1u16.to_be_bytes()); // one cell
    db[105..107].copy_from_slice(&(start as u16).to_be_bytes());
    db[108..110].copy_from_slice(&(start as u16).to_be_bytes());

    // Page 2: the empty `notes` table.
    db[PAGE] = 0x0d;
    db[PAGE + 5..PAGE + 7].copy_from_slice(&(PAGE as u16).to_be_bytes());
    db
}

/// A directory that holds another application's SQLite `project.db`.
fn make_foreign_sqlite_decoy(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).expect("create decoy dir");
    let db = dir.join("project.db");
    std::fs::write(&db, foreign_sqlite_db()).expect("write foreign db");
    db
}

#[test]
fn refresh_refuses_foreign_sqlite_project_db() {
    let dir = scratch("refresh-foreign-sqlite");
    let target = dir.join("tool");
    copy_fixture(SYMBOLIZED, &target);
    let project = dir.join("tool.damsel");
    let sentinel = make_foreign_sqlite_decoy(&project);

    // Alone, then beside a descriptor-shaped `target.json`.
    for with_descriptor in [false, true] {
        if with_descriptor {
            let descriptor = damsel_project::ProjectTarget::MachOImage {
                path: target.display().to_string(),
            };
            damsel_project::write_project_target(&project, &descriptor).unwrap();
        }
        let before = std::fs::read_dir(&project).unwrap().count();
        let output = damsel()
            .arg("analyze")
            .arg(&target)
            .arg("--refresh")
            .output()
            .unwrap();
        assert_refused(&output, &sentinel);
        assert_eq!(std::fs::read(&sentinel).unwrap(), foreign_sqlite_db());
        let after = std::fs::read_dir(&project).unwrap().count();
        assert_eq!(after, before, "the check left SQLite side files behind");
    }
    assert!(project.join(damsel_project::TARGET_FILE).is_file());
}

/// A user file named `target.json` inside a Mach-O project (which never
/// writes one) is not a damsel descriptor, so it blocks the refresh.
#[test]
fn refresh_refuses_user_target_json() {
    let dir = scratch("refresh-user-target");
    let target = dir.join("tool");
    copy_fixture(SYMBOLIZED, &target);
    damsel().arg("analyze").arg(&target).assert().success();
    let sentinel = dir.join("tool.damsel/target.json");
    std::fs::write(&sentinel, "{\"user\": true}").unwrap();

    let output = damsel()
        .arg("analyze")
        .arg(&target)
        .arg("--refresh")
        .output()
        .unwrap();
    assert_refused(&output, &sentinel);
}

#[test]
fn batch_refuses_non_project_dir() {
    assert_batch_refuses("batch-decoy", make_decoy);
}

#[test]
fn batch_refuses_foreign_sqlite_dir() {
    assert_batch_refuses("batch-foreign-sqlite", make_foreign_sqlite_decoy);
}

fn assert_batch_refuses(scratch_name: &str, make_decoy: fn(&Path) -> PathBuf) {
    let dir = scratch(scratch_name);
    let target = dir.join("tool");
    copy_fixture(SYMBOLIZED, &target);
    let out = dir.join("out");
    let sentinel = make_decoy(&out.join("tool.damsel"));
    let list = dir.join("list.txt");
    std::fs::write(&list, format!("{}\n", target.display())).unwrap();

    let output = damsel()
        .arg("batch")
        .arg("--inputs")
        .arg(&list)
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(sentinel.is_file(), "batch deleted {}", sentinel.display());
    let jsonl = std::fs::read_to_string(out.join("batch.jsonl")).unwrap();
    let entry: Value = serde_json::from_str(jsonl.lines().next().unwrap()).unwrap();
    assert_eq!(entry["status"], "error");
    assert_eq!(entry["error"], "not_a_project");
}

#[test]
fn batch_same_stem_keeps_both() {
    assert_batch_keeps_both("batch-same-stem", "tool", "tool");
}

/// Stems that differ only in case name one directory on a case-insensitive
/// volume (the macOS default), so they count as the same stem.
#[test]
fn batch_case_variant_stems_keep_both() {
    assert_batch_keeps_both("batch-case-stem", "Tool", "tool");
}

fn assert_batch_keeps_both(scratch_name: &str, first_name: &str, second_name: &str) {
    let dir = scratch(scratch_name);
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    let first = dir.join("a").join(first_name);
    let second = dir.join("b").join(second_name);
    copy_fixture(SYMBOLIZED, &first);
    copy_fixture(SYMBOLIZED, &second);
    let list = dir.join("list.txt");
    std::fs::write(
        &list,
        format!("{}\n{}\n", first.display(), second.display()),
    )
    .unwrap();
    let out = dir.join("out");

    damsel()
        .arg("batch")
        .arg("--inputs")
        .arg(&list)
        .arg("--out")
        .arg(&out)
        .assert()
        .success();

    let projects: Vec<PathBuf> = std::fs::read_dir(&out)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.join("project.db").is_file())
        .collect();
    assert_eq!(projects.len(), 2, "projects: {projects:?}");
    for project in &projects {
        assert!(fact_count(project) > 0, "{} is empty", project.display());
    }
}

#[test]
fn batch_json_summary_parses() {
    let dir = scratch("batch-json");
    let target = dir.join("tool");
    copy_fixture(SYMBOLIZED, &target);
    let missing = dir.join("missing");
    let list = dir.join("list.txt");
    std::fs::write(
        &list,
        format!("{}\n{}\n", target.display(), missing.display()),
    )
    .unwrap();
    let out = dir.join("out");

    let output = damsel()
        .args(["--format", "json", "batch", "--inputs"])
        .arg(&list)
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "one failure keeps exit 1");
    let summary: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "stdout is not JSON ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    });
    assert_eq!(summary["command"], "batch");
    assert_eq!(summary["passed"], 1);
    assert_eq!(summary["failed"], 1);
    let stderr: Value = serde_json::from_slice(&output.stderr).expect("stderr error json");
    assert_eq!(stderr["data"]["code"], "batch_failed");
}

#[test]
fn cache_same_basename_distinct_dirs() {
    let dir = scratch("cache-same-basename");
    let cache = dir.join("ambiguous-basename.cache");
    copy_fixture(AMBIGUOUS_CACHE, &cache);

    let mut project_paths = Vec::new();
    for install_name in [
        "/usr/lib/CommonCrypto",
        "/System/Library/PrivateFrameworks/CommonCrypto.framework/CommonCrypto",
    ] {
        let output = damsel()
            .args(["--format", "json", "analyze"])
            .arg(&cache)
            .args(["--image", install_name])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{install_name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let body: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(body["image"]["install_name"], install_name);
        project_paths.push(body["project_path"].as_str().unwrap().to_string());
    }
    assert_ne!(project_paths[0], project_paths[1]);
    for path in &project_paths {
        assert!(Path::new(path).join("project.db").is_file(), "{path}");
    }
}

/// The ELF passes write their facts in one transaction, so a store failure
/// part-way through leaves no partial facts. The failure is a real I/O error:
/// the child runs under a file-size limit with SIGXFSZ ignored, so a write
/// past the limit fails with EFBIG. Autocommit grows the WAL by several pages
/// per fact and hits the limit; one transaction stays well below it.
#[cfg(unix)]
#[test]
fn elf_failure_leaves_no_partial_facts() {
    let dir = scratch("elf-partial");
    let target = dir.join("libfake.so.1");
    std::fs::write(&target, damsel_elf::synth::shared_object()).unwrap();
    let project = dir.join("libfake.so.1.damsel");

    // bash counts `ulimit -f` in KiB outside POSIX mode (macOS and Linux).
    // Measured with the synthetic ELF: the schema alone needs about 64 KiB,
    // autocommit fails below 1 MiB, one transaction succeeds from 128 KiB.
    let output = std::process::Command::new("/bin/bash")
        .arg("-c")
        .arg(r#"trap '' XFSZ; ulimit -f 256 && exec "$0" analyze "$1""#)
        .arg(assert_cmd::cargo::cargo_bin("damsel-cli"))
        .arg(&target)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        assert!(stderr.contains("error ["), "untyped failure: {stderr}");
        if project.join("project.db").is_file() {
            assert_eq!(fact_count(&project), 0, "partial facts after: {stderr}");
        }
    }
}

/// `serve` (MCP over stdio) is a long-running server: a client that closes
/// the server's stdout does not kill it. It ignores the failed write, as it
/// always did, and exits 0 when stdin closes.
#[cfg(unix)]
#[test]
fn serve_survives_closed_stdout() {
    use std::io::Write;
    use std::os::unix::process::ExitStatusExt;

    let (reader, writer) = std::io::pipe().expect("pipe");
    drop(reader);
    let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("damsel-cli"))
        .arg("serve")
        .stdin(Stdio::piped())
        .stdout(writer)
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn damsel serve");
    let mut stdin = child.stdin.take().expect("serve stdin");
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list"}}"#).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        output.status.signal(),
        None,
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(0));
}

/// Every command writes through `println!`. A reader that has gone away
/// (`damsel symbols x | head -1`) must end the process the way it ends `cat`:
/// killed by SIGPIPE, with nothing on stderr. Before the fix `println!`
/// panicked with exit status 101.
#[cfg(unix)]
#[test]
fn closed_stdout_exits_quietly() {
    use std::os::unix::process::ExitStatusExt;

    const SIGPIPE: i32 = 13;
    let fixture = repo_root().join(SYMBOLIZED);
    for args in [&["symbols"][..], &["--format", "json", "info"][..]] {
        let (reader, writer) = std::io::pipe().expect("pipe");
        drop(reader);
        let output = std::process::Command::new(assert_cmd::cargo::cargo_bin("damsel-cli"))
            .args(args)
            .arg(&fixture)
            .stdout(writer)
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.signal(),
            Some(SIGPIPE),
            "{args:?}: status {:?}, stderr: {stderr}",
            output.status
        );
        assert!(stderr.is_empty(), "{args:?}: stderr: {stderr}");
    }
}
