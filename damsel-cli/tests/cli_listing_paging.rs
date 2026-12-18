//! The four listings (`functions`, `xrefs`, `strings`, `search`) read the
//! navigation index (`nav.db`) and print what the fact path prints
//! (issue #211). `DAMSEL_NAV_INDEX=require` reads the index only (an
//! unusable index is an error), `off` reads the facts only, and the default
//! uses the index, built first when it is missing, stale or damaged, and
//! fails with an error that names the index when it cannot be had.
//!
//! Every test runs the real binary on projects made by `damsel analyze`, or
//! on projects written through `damsel_project` for shapes no fixture has
//! (thousands of functions and references, two sources).

use assert_cmd::Command;
use damsel_project::nav::{self, XrefTarget};
use damsel_project::{AnalysisProjectMeta, Create, ProjectId, StoreHandle, open_store};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const NAV_INDEX: &str = "DAMSEL_NAV_INDEX";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

/// A directory of its own for one test. It is removed when the test passes
/// and kept for a look when it fails.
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
        "damsel-listing-paging-{name}-{}-{nanos}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    ScratchDir(dir)
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Which source the listings may read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// `DAMSEL_NAV_INDEX` not set: the default.
    Unset,
    Off,
    Require,
}

/// `damsel [--format json] <command> <project> <rest...>`.
fn run(project: &Path, mode: Mode, json: bool, args: &[String]) -> Output {
    let mut command = damsel();
    match mode {
        Mode::Unset => command.env_remove(NAV_INDEX),
        Mode::Off => command.env(NAV_INDEX, "off"),
        Mode::Require => command.env(NAV_INDEX, "require"),
    };
    if json {
        command.args(["--format", "json"]);
    }
    command
        .arg(&args[0])
        .arg(project)
        .args(&args[1..])
        .output()
        .expect("run damsel")
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|arg| arg.to_string()).collect()
}

/// The JSON output of a listing that must succeed.
fn json_of(project: &Path, mode: Mode, list: &[String]) -> Value {
    let out = run(project, mode, true, list);
    assert!(
        out.status.success(),
        "{mode:?} {list:?}: {}",
        text(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("stdout is JSON")
}

fn count_of(value: &Value) -> u64 {
    value["count"].as_u64().expect("count")
}

/// A copy of a checked-in fixture, analyzed. Returns the target path, which
/// the listings take.
fn analyzed_fixture(dir: &Path, fixture: &str) -> PathBuf {
    let target = dir.join(fixture);
    std::fs::copy(repo_root().join("fixtures/bin").join(fixture), &target).unwrap();
    analyze(&target);
    target
}

/// The synthetic ELF shared object, analyzed.
fn analyzed_elf(dir: &Path) -> PathBuf {
    let target = dir.join("libfake.so.1");
    std::fs::write(&target, damsel_elf::synth::shared_object()).unwrap();
    analyze(&target);
    target
}

fn analyze(target: &Path) {
    let out = damsel().arg("analyze").arg(target).output().unwrap();
    assert!(
        out.status.success(),
        "analyze {}: {}",
        target.display(),
        text(&out.stderr)
    );
}

fn project_dir_of(target: &Path) -> PathBuf {
    if target.join("project.db").is_file() {
        return target.to_path_buf();
    }
    let name = format!("{}.damsel", target.file_name().unwrap().to_string_lossy());
    target.with_file_name(name)
}

fn store_meta() -> AnalysisProjectMeta {
    AnalysisProjectMeta {
        project_id: ProjectId::new("listing-paging"),
        name: String::new(),
        analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

fn open_project(project_dir: &Path) -> StoreHandle {
    open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &store_meta(),
    )
    .expect("open project")
}

/// Removes `nav.db` and its side files.
fn remove_index(project_dir: &Path) {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let path = project_dir.join(format!("nav.db{suffix}"));
        if path.is_dir() {
            std::fs::remove_dir_all(&path).unwrap();
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Moves the `facts` table aside so that any read of a fact fails. A table
/// named `facts` stays, without the fact columns: opening a store checks
/// that the table exists.
fn hide_facts(project_dir: &Path) {
    let conn = rusqlite::Connection::open(project_dir.join("project.db")).unwrap();
    conn.execute_batch(
        "ALTER TABLE facts RENAME TO facts_hidden;
         CREATE TABLE facts (hidden INTEGER);",
    )
    .unwrap();
}

/// A project written through the store: `functions` functions (one in ten
/// unnamed, names with `"`, `%`, `_`, non-ASCII text and a Swift name, one
/// name at addresses of different length), eight or nine references from
/// each function of five kinds (one hot target, call sites outside every
/// bound, a reference written twice), 500 classed strings, symbols, imports
/// and sections. No target binary.
fn synthetic_project(dir: &Path, functions: u64) -> PathBuf {
    use damsel_project::{
        AddressSpaceId, AnalysisFact, AnalysisSourceKind, Confidence, FactKind, FactProvenance,
        ObjectId, SourceRecord, TypedStore,
    };

    let project = dir.join("synthetic.damsel");
    std::fs::create_dir_all(&project).unwrap();
    let mut store = open_store(&project.join("project.db"), Create::New, &store_meta()).unwrap();
    store.begin_batch().unwrap();
    let source = store
        .add_source(SourceRecord {
            source_id: 0,
            kind: AnalysisSourceKind::MachOImage,
            label: Some("synthetic".to_string()),
            content_hash: None,
            parent_source_id: None,
            address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
        })
        .unwrap();
    let mut put = |kind: &str, key: String, fact: &str, payload: String| {
        store
            .put_fact(AnalysisFact {
                source_id: source,
                object_id: Some(ObjectId::new(kind, key)),
                kind: FactKind::new(fact),
                payload,
                confidence: Confidence::Exact,
                provenance: FactProvenance::analyzer("synthetic", "0"),
            })
            .unwrap();
    };
    const SWIFT: &str = "_$s17DamselSwiftSample9publicAddyS2iF";
    let base = 0x10_0000u64;
    let hot = base;
    let address_of = |index: u64| base + index * 0x40;
    for index in 0..functions {
        let address = address_of(index);
        let name = match index % 10 {
            3 => None,
            0 => Some(format!("fn_{index:05}")),
            1 => Some(format!("_handler_{index}")),
            2 => Some(format!("Process%{index}")),
            4 => Some(format!("quote\"{index}")),
            5 => Some(format!("función_{index}")),
            6 if index % 100 == 6 => Some(SWIFT.to_string()),
            6 => Some(format!("_sym_shared_{}", index % 7)),
            7 => Some(format!("_Z3fooi{index}")),
            _ => Some(format!("helper_{index}_x")),
        };
        let key = format!("{address:#x}");
        match &name {
            Some(name) => put(
                "function",
                key.clone(),
                "seed",
                format!("symbol_table|name={name}"),
            ),
            None => put("function", key.clone(), "seed", "function_starts".into()),
        }
        if index % 4 == 0 {
            put("function", key.clone(), "seed", "function_starts".into());
        }
        if index % 5 != 4 {
            put(
                "function",
                key.clone(),
                "function_bound",
                format!("{address:#x}-{:#x}|recovery_v1", address + 0x30),
            );
        }
        let site = |offset: u64| format!("{:#x}", address + offset);
        let target = address_of((index * 7 + 3) % functions);
        put(
            "instruction",
            site(4),
            "xref",
            format!("call|to=function:{target:#x}"),
        );
        put(
            "instruction",
            site(8),
            "xref",
            format!("branch|to=function:{:#x}", address + 0x10),
        );
        put(
            "instruction",
            site(0xc),
            "xref",
            format!("data|to=data:{:#x}", 0x90_0000 + (index % 50) * 8),
        );
        put(
            "instruction",
            site(0x10),
            "xref",
            "import|to=import:_malloc".to_string(),
        );
        if index % 3 == 0 {
            put(
                "instruction",
                site(0x10),
                "xref",
                "stub|to=import:_free".to_string(),
            );
        }
        put(
            "instruction",
            site(0x14),
            "xref",
            "register|to=register:x16".to_string(),
        );
        put(
            "instruction",
            site(0x18),
            "xref",
            format!("call|to=function:{hot:#x}"),
        );
        put(
            "instruction",
            site(0x18),
            "xref",
            format!("data|to=data:{hot:#x}"),
        );
        // Past the end of the bound: outside every function.
        put(
            "instruction",
            site(0x3c),
            "xref",
            format!("call|to=function:{hot:#x}"),
        );
    }
    // One name at an address with fewer digits than the others.
    put(
        "function",
        "0x900".to_string(),
        "seed",
        "symbol_table|name=fn_00010".to_string(),
    );
    put(
        "instruction",
        "0x904".to_string(),
        "xref",
        format!("call|to=function:{hot:#x}"),
    );
    for index in 0..500u64 {
        let address = 0x80_0000 + index * 0x20;
        put(
            "string",
            format!("{address:#x}"),
            "string",
            format!("utf8|len={}", 5 + index % 40),
        );
        let class = ["url", "path", "format", ""][(index % 4) as usize];
        if !class.is_empty() {
            put(
                "string",
                format!("{address:#x}"),
                "string_class",
                class.to_string(),
            );
        }
    }
    for index in 0..300u64 {
        put(
            "symbol",
            format!("_sym_shared_{}", index % 40),
            "symbol",
            format!("addr={:#x}", base + index),
        );
        put(
            "symbol",
            format!("_symbol_{index}"),
            "symbol",
            format!("addr={:#x}", base + index),
        );
    }
    for name in ["_malloc", "_free", "_objc_msgSend", "$s4Main3fooyyF"] {
        put("import", name.to_string(), "import", "lib=libSystem".into());
    }
    for name in ["__TEXT,__text", "__DATA,__data", "__TEXT,__cstring"] {
        put("section", name.to_string(), "byte_class", "code".into());
    }
    store.commit_batch().unwrap();
    drop(store);
    project
}

/// Two sources with a function at one address under two names, the higher
/// source's name first in name order, and the same reference from both.
fn two_source_project(dir: &Path) -> PathBuf {
    use damsel_project::{
        AddressSpaceId, AnalysisFact, AnalysisSourceKind, Confidence, FactKind, FactProvenance,
        ObjectId, SourceRecord, TypedStore,
    };

    let project = dir.join("two-source.damsel");
    std::fs::create_dir_all(&project).unwrap();
    let mut store = open_store(&project.join("project.db"), Create::New, &store_meta()).unwrap();
    store.begin_batch().unwrap();
    let mut sources = Vec::new();
    for label in ["first", "second"] {
        sources.push(
            store
                .add_source(SourceRecord {
                    source_id: 0,
                    kind: AnalysisSourceKind::MachOImage,
                    label: Some(label.to_string()),
                    content_hash: None,
                    parent_source_id: None,
                    address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
                })
                .unwrap(),
        );
    }
    let facts: [(usize, &str, &str, &str, &str); 12] = [
        (0, "function", "0x1000", "seed", "symbol_table|name=zz_one"),
        (
            0,
            "function",
            "0x1000",
            "function_bound",
            "0x1000-0x1100|v1",
        ),
        (
            0,
            "function",
            "0x2000",
            "seed",
            "symbol_table|name=only_first",
        ),
        (1, "function", "0x1000", "seed", "symbol_table|name=aa_two"),
        (
            1,
            "function",
            "0x1000",
            "function_bound",
            "0x1000-0x1100|v1",
        ),
        (1, "function", "0x3000", "seed", "function_starts"),
        (
            0,
            "instruction",
            "0x1010",
            "xref",
            "call|to=function:0x2000",
        ),
        (
            0,
            "instruction",
            "0x2010",
            "xref",
            "call|to=function:0x1000",
        ),
        (
            1,
            "instruction",
            "0x2010",
            "xref",
            "call|to=function:0x1000",
        ),
        (
            1,
            "instruction",
            "0x3010",
            "xref",
            "call|to=function:0x1000",
        ),
        (1, "instruction", "0x1020", "xref", "data|to=data:0x2000"),
        (1, "symbol", "_two_symbol", "symbol", "addr=0x1000"),
    ];
    for (source, kind, key, fact, payload) in facts {
        store
            .put_fact(AnalysisFact {
                source_id: sources[source],
                object_id: Some(ObjectId::new(kind, key)),
                kind: FactKind::new(fact),
                payload: payload.to_string(),
                confidence: Confidence::Exact,
                provenance: FactProvenance::analyzer("synthetic", "0"),
            })
            .unwrap();
    }
    store.commit_batch().unwrap();
    drop(store);
    project
}

/// Adds a rename, comments and tags through `damsel annotate`.
fn annotate(project: &Path, function: &str) {
    for extra in [
        ["--comment", "needle checks the license"],
        ["--tag", "needle-tag"],
        ["--comment", "second note"],
    ] {
        let out = damsel()
            .arg("annotate")
            .arg(project)
            .args(["--function", function])
            .args(extra)
            .output()
            .unwrap();
        assert!(out.status.success(), "annotate: {}", text(&out.stderr));
    }
}

fn string_field(row: &Value, field: &str) -> Option<String> {
    row[field].as_str().map(str::to_string)
}

/// The first `count` characters of `name` after `skip`.
fn chars_of(name: &str, skip: usize, count: usize) -> String {
    name.chars().skip(skip).take(count).collect()
}

/// The argument lists of the parity matrix for one project, derived from
/// what the fact path lists.
fn matrix(project: &Path, extra_targets: &[u64]) -> Vec<Vec<String>> {
    let mut shapes: Vec<Vec<String>> = Vec::new();
    let mut add = |list: Vec<String>| shapes.push(list);
    let off = |list: &[String]| json_of(project, Mode::Off, list);

    // functions
    let functions = off(&args(&["functions"]));
    let rows = functions["functions"].as_array().unwrap().clone();
    let total = count_of(&functions);
    let names: Vec<String> = rows
        .iter()
        .filter_map(|row| string_field(row, "name"))
        .collect();
    let sample = names
        .iter()
        .find(|name| name.chars().count() >= 5 && name.chars().any(char::is_lowercase))
        .or(names.first())
        .cloned()
        .unwrap_or_else(|| "main".to_string());
    let one = chars_of(&sample, 1, 1);
    let two = chars_of(&sample, 1, 2);
    let three = chars_of(&sample, 1, 4);
    let upper = three.to_uppercase();
    let lower = three.to_lowercase();
    add(args(&["functions"]));
    for limit in [0, 1, total, total + 1] {
        add(args(&["functions", "--limit", &limit.to_string()]));
    }
    for name in [&one, &two, &three, &sample] {
        add(args(&["functions", "--name", name]));
    }
    add(args(&["functions", "--name", &three, "--limit", "1"]));
    add(args(&["functions", "--name", ""]));
    add(args(&["functions", "--name", "", "--limit", "2"]));
    add(args(&["functions", "--name", &upper, "-i"]));
    add(args(&["functions", "--name", &lower, "-S"]));
    add(args(&["functions", "--name", &upper, "-S"]));
    add(args(&["functions", "--name", "^_[a-z]", "--regex"]));
    add(args(&[
        "functions",
        "--name",
        "[0-9]$",
        "--regex",
        "--limit",
        "3",
    ]));
    add(args(&["functions", "--name", &three, "--raw-names"]));
    add(args(&["functions", "--raw-names", "--limit", "5"]));
    add(args(&["functions", "--name", "no_such_function_name"]));

    // xrefs: the most referenced of the first functions and the extra
    // targets, a second target, and two call sites.
    let mut targets: Vec<u64> = rows
        .iter()
        .take(12)
        .filter_map(|row| row["address"].as_str())
        .map(|address| u64::from_str_radix(address.trim_start_matches("0x"), 16).unwrap())
        .collect();
    targets.extend_from_slice(extra_targets);
    targets.sort_unstable();
    targets.dedup();
    let mut counted: Vec<(u64, u64, Value)> = targets
        .iter()
        .map(|target| {
            let value = off(&args(&["xrefs", "--to", &format!("{target:#x}")]));
            (count_of(&value), *target, value)
        })
        .collect();
    counted.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let (hot_count, hot, hot_rows) = counted.first().cloned().unwrap_or((0, 0x1000, Value::Null));
    let second = counted
        .iter()
        .skip(1)
        .find(|(count, _, _)| *count > 0)
        .map(|(_, target, _)| *target)
        .unwrap_or(hot + 4);
    let refs = hot_rows["xrefs"].as_array().cloned().unwrap_or_default();
    let from = refs
        .first()
        .and_then(|row| string_field(row, "from"))
        .unwrap_or_else(|| "0x1000".to_string());
    let from_other = refs
        .last()
        .and_then(|row| string_field(row, "from"))
        .unwrap_or_else(|| "0x1004".to_string());
    let kind = refs
        .first()
        .and_then(|row| string_field(row, "kind"))
        .unwrap_or_else(|| "call".to_string());
    let other_kind = refs
        .iter()
        .filter_map(|row| string_field(row, "kind"))
        .find(|other| *other != kind)
        .unwrap_or_else(|| "data".to_string());
    let hot = format!("{hot:#x}");
    let second = format!("{second:#x}");
    let both = format!("{kind},{other_kind}");
    add(args(&["xrefs", "--to", &hot]));
    for limit in [0, 1, hot_count, hot_count + 1] {
        add(args(&[
            "xrefs",
            "--to",
            &hot,
            "--limit",
            &limit.to_string(),
        ]));
    }
    add(args(&["xrefs", "--to", &second]));
    add(args(&["xrefs", "--from", &from]));
    add(args(&["xrefs", "--from", &from_other]));
    add(args(&["xrefs", "--from", &from, "--to", &hot]));
    add(args(&["xrefs", "--from", &from, "--to", &second]));
    add(args(&["xrefs", "--to", &hot, "--kind", &kind]));
    add(args(&[
        "xrefs", "--to", &hot, "--kind", &kind, "--limit", "1",
    ]));
    add(args(&["xrefs", "--to", &hot, "--kind", &both]));
    add(args(&[
        "xrefs", "--to", &hot, "--kind", &both, "--limit", "2",
    ]));
    add(args(&[
        "xrefs",
        "--to",
        &hot,
        "--kind",
        &format!("{kind},{kind}"),
    ]));
    add(args(&["xrefs", "--to", &hot, "--kind", "no_such_kind"]));
    add(args(&["xrefs", "--to", &hot, "--exclude-kind", &kind]));
    add(args(&[
        "xrefs",
        "--to",
        &hot,
        "--exclude-kind",
        &format!("{kind},{kind},no_such_kind"),
    ]));
    add(args(&[
        "xrefs",
        "--to",
        &hot,
        "--kind",
        &both,
        "--exclude-kind",
        &other_kind,
    ]));
    add(args(&["xrefs", "--from", &from, "--kind", &kind]));
    add(args(&["xrefs", "--from", &from, "--exclude-kind", &kind]));
    add(args(&["xrefs", "--to", "0xdeadbeef"]));

    // strings
    let strings = off(&args(&["strings"]));
    let string_rows = strings["strings"].as_array().unwrap().clone();
    let string_total = count_of(&strings);
    let class = string_rows
        .iter()
        .find_map(|row| string_field(row, "class"))
        .unwrap_or_else(|| "url".to_string());
    let value = string_rows
        .iter()
        .find_map(|row| string_field(row, "value"))
        .unwrap_or_else(|| "hello".to_string());
    let value_part = chars_of(&value, 1, 3);
    add(args(&["strings"]));
    for limit in [0, 1, string_total, string_total + 1] {
        add(args(&["strings", "--limit", &limit.to_string()]));
    }
    add(args(&["strings", "--class", &class]));
    add(args(&["strings", "--class", &class, "--limit", "1"]));
    add(args(&["strings", "--class", "no_such_class"]));
    add(args(&["strings", "--name", &value_part]));
    add(args(&[
        "strings",
        "--name",
        &value_part.to_uppercase(),
        "-i",
    ]));
    add(args(&["strings", "--name", "^[a-z]", "--regex"]));
    add(args(&["strings", "--min-len", "8"]));
    add(args(&[
        "strings",
        "--min-len",
        "8",
        "--class",
        &class,
        "--limit",
        "2",
    ]));

    // search
    let value_query = chars_of(&value, 0, 4);
    for query in [&three, &sample, &one] {
        add(args(&["search", query]));
    }
    add(args(&["search", &three, "--raw-names"]));
    add(args(&["search", &three, "--limit", "1"]));
    add(args(&["search", &three, "--limit", "0"]));
    for kind in [
        "function", "symbol", "import", "section", "string", "comment", "tag",
    ] {
        add(args(&["search", &three, "--kind", kind]));
    }
    add(args(&["search", &three, "--kind", "function,symbol"]));
    add(args(&["search", &three, "--kind", "symbol,import,section"]));
    add(args(&[
        "search",
        &three,
        "--raw-names",
        "--kind",
        "function,symbol,import,section",
    ]));
    add(args(&[
        "search",
        "_",
        "--kind",
        "function,symbol,import,section",
    ]));
    add(args(&["search", "needle", "--kind", "comment,tag"]));
    add(args(&["search", "needle", "--kind", "comment"]));
    add(args(&["search", "NEEDLE", "--kind", "comment,tag", "-i"]));
    add(args(&["search", &upper, "-i"]));
    add(args(&["search", &lower, "-S"]));
    add(args(&["search", "^_[a-z]", "--regex", "--limit", "20"]));
    add(args(&[
        "search",
        "Sample",
        "--regex",
        "--kind",
        "function,symbol",
    ]));
    add(args(&["search", "DamselSwift"]));
    add(args(&["search", "publicAdd", "--raw-names"]));
    add(args(&["search", "zz_no_such_name_zz"]));
    add(args(&["search", ""]));
    add(args(&["search", &value_query, "--kind", "string"]));
    add(args(&["search", "a", "--kind", "symbol,unknown_kind"]));
    shapes
}

/// Runs every shape in text and JSON with the index required and with the
/// facts only, and returns one line per difference.
fn parity_failures(label: &str, project: &Path, shapes: &[Vec<String>]) -> Vec<String> {
    let mut failures = Vec::new();
    for shape in shapes {
        for json in [false, true] {
            let index = run(project, Mode::Require, json, shape);
            let facts = run(project, Mode::Off, json, shape);
            if index.status.code() != facts.status.code()
                || index.stdout != facts.stdout
                || index.stderr != facts.stderr
            {
                failures.push(format!(
                    "{label} json={json} {shape:?}:\n  require: {:?} {:?} {:?}\n  off:     {:?} {:?} {:?}",
                    index.status.code(),
                    text(&index.stdout).chars().take(600).collect::<String>(),
                    text(&index.stderr),
                    facts.status.code(),
                    text(&facts.stdout).chars().take(600).collect::<String>(),
                    text(&facts.stderr),
                ));
            }
        }
    }
    failures
}

/// Acceptance item 2: every listing shape prints the same bytes, exit code
/// and stderr from the index and from the facts.
#[test]
fn index_and_fact_paths_print_the_same_bytes() {
    let dir = scratch_dir("parity");
    let mut projects: Vec<(String, PathBuf, Vec<u64>)> = Vec::new();
    for fixture in [
        "arm64-symbolized",
        "arm64-stripped",
        "swift-sample",
        "objc-sample",
        "import-rich",
    ] {
        let target = analyzed_fixture(&dir, fixture);
        projects.push((fixture.to_string(), target, Vec::new()));
    }
    projects.push(("elf".to_string(), analyzed_elf(&dir), Vec::new()));
    let synthetic = synthetic_project(&dir, 2500);
    projects.push((
        "synthetic".to_string(),
        synthetic,
        vec![0x90_0000, 0x10_0000],
    ));
    projects.push((
        "two-source".to_string(),
        two_source_project(&dir),
        vec![0x2000, 0x1000],
    ));
    for (label, project, _) in &projects {
        if label != "two-source" {
            let functions = json_of(project, Mode::Off, &args(&["functions"]));
            let address = functions["functions"]
                .as_array()
                .unwrap()
                .iter()
                .find_map(|row| string_field(row, "address"))
                .unwrap_or_else(|| panic!("{label}: no function"));
            annotate(project, &address);
        }
    }
    let synthetic = &projects
        .iter()
        .find(|(label, _, _)| label == "synthetic")
        .unwrap()
        .1;
    let functions = json_of(synthetic, Mode::Off, &args(&["functions"]));
    assert!(count_of(&functions) >= 2000, "synthetic functions");
    let xrefs = json_of(synthetic, Mode::Off, &args(&["xrefs", "--to", "0x100000"]));
    assert!(count_of(&xrefs) >= 5000, "synthetic hot target");

    let failures: Vec<String> = std::thread::scope(|scope| {
        let handles: Vec<_> = projects
            .chunks(3)
            .map(|chunk| {
                scope.spawn(move || {
                    let mut failures = Vec::new();
                    for (label, project, extra) in chunk {
                        let shapes = matrix(project, extra);
                        failures.extend(parity_failures(label, project, &shapes));
                    }
                    failures
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("parity thread"))
            .collect()
    });
    assert!(
        failures.is_empty(),
        "{} differences:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The totals the listings print against the index's own counts, read in
/// process, before and after the `facts` table is hidden.
#[test]
fn listing_counts_match_nav() {
    let dir = scratch_dir("counts");
    let projects = [
        analyzed_fixture(&dir, "arm64-symbolized"),
        analyzed_fixture(&dir, "swift-sample"),
        analyzed_elf(&dir),
        synthetic_project(&dir, 2500),
    ];
    for project in &projects {
        let project_dir = project_dir_of(project);
        let store = open_project(&project_dir);
        let (index, _) = nav::open(&store).expect("open the index");
        let functions = index.functions(None, None, usize::MAX).unwrap();
        let sample = functions
            .iter()
            .filter_map(|function| function.name.clone())
            .find(|name| name.chars().count() >= 5)
            .expect("a named function");
        let literal = chars_of(&sample, 1, 3);
        let strings = index.strings(None, None, usize::MAX).unwrap();
        let class = strings
            .iter()
            .find_map(|string| string.class.clone())
            .unwrap_or_else(|| "url".to_string());
        let targets: Vec<u64> = functions
            .iter()
            .map(|function| function.address)
            .take(25)
            .collect();
        let named = index.functions_by_name(None, usize::MAX).unwrap().len() as u64;
        let mut expected: Vec<(Vec<String>, u64)> = vec![
            (args(&["functions"]), index.function_count(None).unwrap()),
            // An empty filter keeps the named functions.
            (args(&["functions", "--name", ""]), named),
            (
                args(&["functions", "--name", &literal]),
                index.function_count(Some(&literal)).unwrap(),
            ),
            (args(&["strings"]), index.string_count(None).unwrap()),
            (
                args(&["strings", "--class", &class]),
                index.string_count(Some(&class)).unwrap(),
            ),
            (
                args(&[
                    "search",
                    &literal,
                    "--raw-names",
                    "--kind",
                    "function,symbol,import,section",
                ]),
                index
                    .search_names_raw(&literal, None, usize::MAX)
                    .unwrap()
                    .len() as u64,
            ),
        ];
        for target in targets {
            expected.push((
                args(&["xrefs", "--to", &format!("{target:#x}")]),
                index
                    .xrefs_to_count(&XrefTarget::Address(target), None)
                    .unwrap(),
            ));
        }
        drop(index);
        drop(store);
        let check = |stage: &str| {
            for (shape, count) in &expected {
                let value = json_of(project, Mode::Require, shape);
                assert_eq!(
                    count_of(&value),
                    *count,
                    "{stage} {}: {shape:?}",
                    project.display()
                );
                // The total stays exact under a limit, and `truncated` says
                // whether rows were left out.
                let mut limited = shape.clone();
                limited.extend(args(&["--limit", "1"]));
                let value = json_of(project, Mode::Require, &limited);
                assert_eq!(count_of(&value), *count, "{stage}: {limited:?}");
                assert_eq!(value["truncated"], *count > 1, "{stage}: {limited:?}");
            }
        };
        check("with facts");
        hide_facts(&project_dir);
        check("without facts");
    }
}

/// CLI-P13: with the `facts` table renamed, the listings answer from the
/// index alone, with the bytes they printed before; the fact path cannot.
#[test]
fn listings_answer_without_the_facts_table() {
    let dir = scratch_dir("no-facts");
    let symbolized = analyzed_fixture(&dir, "arm64-symbolized");
    annotate(&symbolized, "_main");
    let synthetic = synthetic_project(&dir, 600);
    annotate(&synthetic, "0x100000");
    let main = json_of(
        &symbolized,
        Mode::Off,
        &args(&["functions", "--name", "_main"]),
    );
    let main = string_field(&main["functions"][0], "address").expect("_main");
    let calls = json_of(&symbolized, Mode::Off, &args(&["xrefs", "--to", &main]));
    let call_site = string_field(&calls["xrefs"][0], "from").unwrap_or_else(|| main.clone());

    let shapes: Vec<(&PathBuf, bool, Vec<String>)> = vec![
        (&symbolized, false, args(&["functions"])),
        (&symbolized, true, args(&["functions"])),
        (&symbolized, false, args(&["functions", "--name", "_ma"])),
        (
            &symbolized,
            true,
            args(&["functions", "--name", "MAIN", "-i"]),
        ),
        (&symbolized, false, args(&["xrefs", "--to", &main])),
        (&symbolized, true, args(&["xrefs", "--to", &main])),
        (&symbolized, false, args(&["xrefs", "--from", &call_site])),
        (&symbolized, true, args(&["xrefs", "--from", &call_site])),
        (&symbolized, true, args(&["strings", "--class", "format"])),
        (&symbolized, true, args(&["search", "main", "--raw-names"])),
        (&symbolized, true, args(&["search", "hello"])),
        (&symbolized, false, args(&["search", "_ma"])),
        (
            &symbolized,
            true,
            args(&["search", "needle", "--kind", "comment"]),
        ),
        (&synthetic, false, args(&["functions", "--limit", "10"])),
        (
            &synthetic,
            true,
            args(&["functions", "--name", "PROCESS", "-i"]),
        ),
        (
            &synthetic,
            true,
            args(&["xrefs", "--to", "0x100000", "--limit", "100"]),
        ),
        (&synthetic, true, args(&["xrefs", "--from", "0x100018"])),
        (
            &synthetic,
            true,
            args(&["strings", "--class", "url", "--limit", "5"]),
        ),
        (
            &synthetic,
            true,
            args(&["search", "handler", "--raw-names"]),
        ),
        (&synthetic, true, args(&["search", "fn_0"])),
        (
            &synthetic,
            true,
            args(&["search", "needle", "--kind", "comment"]),
        ),
        (
            &synthetic,
            true,
            args(&["search", "^fn_00[0-9]+$", "--regex"]),
        ),
    ];
    let before: Vec<Output> = shapes
        .iter()
        .map(|(project, json, shape)| run(project, Mode::Require, *json, shape))
        .collect();
    for ((project, json, shape), out) in shapes.iter().zip(&before) {
        assert!(
            out.status.success(),
            "{} json={json} {shape:?}: {}",
            project.display(),
            text(&out.stderr)
        );
        let facts = run(project, Mode::Off, *json, shape);
        assert_eq!(text(&out.stdout), text(&facts.stdout), "{shape:?}");
    }

    hide_facts(&project_dir_of(&symbolized));
    hide_facts(&project_dir_of(&synthetic));
    for ((project, json, shape), was) in shapes.iter().zip(&before) {
        let out = run(project, Mode::Require, *json, shape);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{} json={json} {shape:?}: {}",
            project.display(),
            text(&out.stderr)
        );
        assert_eq!(text(&out.stdout), text(&was.stdout), "{shape:?}");
        assert_eq!(text(&out.stderr), "", "{shape:?}");
    }
    // The fact path really reads the table that is gone.
    for (project, shape) in [
        (&symbolized, args(&["functions"])),
        (&synthetic, args(&["strings"])),
    ] {
        let out = run(project, Mode::Off, false, &shape);
        assert_eq!(out.status.code(), Some(1), "{shape:?} with the facts only");
        assert!(text(&out.stderr).contains("store_error"), "{shape:?}");
    }
}

/// An index that cannot be used is a `store_error` in `require` and in the
/// default alike (the default does not read the facts instead); `off` reads
/// the facts. An unknown `DAMSEL_NAV_INDEX` value is refused like any invalid argument.
#[test]
fn require_mode_reports_an_unusable_index() {
    let dir = scratch_dir("require");
    let target = analyzed_fixture(&dir, "arm64-symbolized");
    let project_dir = project_dir_of(&target);
    let listings = [
        args(&["functions"]),
        args(&["xrefs", "--to", "0x100003f60"]),
        args(&["strings"]),
        args(&["search", "main"]),
    ];

    for listing in &listings {
        let out = damsel()
            .env(NAV_INDEX, "sometimes")
            .arg(&listing[0])
            .arg(&target)
            .args(&listing[1..])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{listing:?}");
        assert_eq!(text(&out.stdout), "", "{listing:?}");
        let stderr = text(&out.stderr);
        assert!(stderr.contains("invalid_args"), "{listing:?}: {stderr}");
        assert!(stderr.contains(NAV_INDEX), "{listing:?}: {stderr}");
    }

    let expected: Vec<Output> = listings
        .iter()
        .map(|listing| run(&target, Mode::Off, false, listing))
        .collect();
    remove_index(&project_dir);
    std::fs::create_dir(project_dir.join("nav.db")).unwrap();
    for (listing, want) in listings.iter().zip(&expected) {
        let out = run(&target, Mode::Require, false, listing);
        assert_eq!(out.status.code(), Some(1), "{listing:?}");
        assert_eq!(text(&out.stdout), "", "{listing:?}");
        assert!(
            text(&out.stderr).contains("store_error"),
            "{listing:?}: {}",
            text(&out.stderr)
        );
        let out = run(&target, Mode::Unset, false, listing);
        assert_eq!(out.status.code(), Some(1), "{listing:?}");
        assert_eq!(text(&out.stdout), "", "{listing:?}");
        let stderr = text(&out.stderr);
        assert!(stderr.contains("store_error"), "{listing:?}: {stderr}");
        assert!(
            stderr.contains("navigation index") && stderr.contains("DAMSEL_NAV_INDEX=off"),
            "{listing:?}: {stderr}"
        );
        let out = run(&target, Mode::Off, false, listing);
        assert_eq!(out.status.code(), Some(0), "{listing:?}");
        assert_eq!(text(&out.stdout), text(&want.stdout), "{listing:?}");
    }

    // A listing builds a missing index once, silently.
    remove_index(&project_dir);
    let out = run(&target, Mode::Unset, false, &listings[0]);
    assert_eq!(text(&out.stdout), text(&expected[0].stdout));
    assert_eq!(text(&out.stderr), "");
    assert!(project_dir.join("nav.db").is_file(), "a listing builds it");
}

/// Acceptance item 5: a missing, garbage or stale `nav.db` changes nothing
/// in the default mode (the index is built again); a directory where it
/// belongs is an error that names the index.
#[test]
fn a_missing_garbage_or_stale_index_changes_nothing() {
    let dir = scratch_dir("states");
    let target = analyzed_fixture(&dir, "arm64-symbolized");
    let project_dir = project_dir_of(&target);
    let main = json_of(&target, Mode::Off, &args(&["functions", "--name", "_main"]));
    let main = string_field(&main["functions"][0], "address").expect("_main");
    annotate(&target, &main);
    let listings = vec![
        (false, args(&["functions"])),
        (true, args(&["functions", "--name", "_"])),
        (true, args(&["xrefs", "--to", &main])),
        (false, args(&["strings"])),
        (true, args(&["search", "ma"])),
        (true, args(&["search", "needle", "--kind", "comment,tag"])),
    ];
    let check = |state: &str| {
        for (json, listing) in &listings {
            let want = run(&target, Mode::Off, *json, listing);
            let out = run(&target, Mode::Unset, *json, listing);
            assert_eq!(out.status.code(), Some(0), "{state} {listing:?}");
            assert_eq!(text(&out.stdout), text(&want.stdout), "{state} {listing:?}");
            assert_eq!(text(&out.stderr), "", "{state} {listing:?}");
        }
    };
    check("fresh");

    remove_index(&project_dir);
    check("missing");

    remove_index(&project_dir);
    std::fs::write(project_dir.join("nav.db"), b"this is not a database at all").unwrap();
    check("garbage");

    // An index of an older state of the project: copied aside before a
    // rename, put back after it.
    let aside = dir.join("nav.db.old");
    std::fs::copy(project_dir.join("nav.db"), &aside).unwrap();
    let out = damsel()
        .arg("annotate")
        .arg(&target)
        .args(["--function", &main, "--rename", "renamed_entry"])
        .output()
        .unwrap();
    assert!(out.status.success(), "rename: {}", text(&out.stderr));
    remove_index(&project_dir);
    std::fs::copy(&aside, project_dir.join("nav.db")).unwrap();
    check("stale");
    let listed = run(&target, Mode::Unset, false, &args(&["functions"]));
    assert!(text(&listed.stdout).contains("renamed_entry"));

    remove_index(&project_dir);
    std::fs::create_dir(project_dir.join("nav.db")).unwrap();
    for (json, listing) in &listings {
        let out = run(&target, Mode::Unset, *json, listing);
        assert_eq!(out.status.code(), Some(1), "directory {listing:?}");
        assert_eq!(text(&out.stdout), "", "directory {listing:?}");
        assert!(
            text(&out.stderr).contains("DAMSEL_NAV_INDEX=off"),
            "directory {listing:?}: {}",
            text(&out.stderr)
        );
    }
}

/// Several listings at once on a project without an index: one builds it,
/// the others wait for it or use the facts. Every one prints the expected
/// bytes and nothing on stderr.
#[test]
fn concurrent_first_listings_agree() {
    let dir = scratch_dir("concurrent");
    let project = synthetic_project(&dir, 1500);
    let listings = [
        (true, args(&["functions", "--limit", "10"])),
        (false, args(&["xrefs", "--to", "0x100000", "--limit", "50"])),
        (true, args(&["search", "handler_1", "--raw-names"])),
        (false, args(&["strings", "--class", "url"])),
    ];
    let expected: Vec<Output> = listings
        .iter()
        .map(|(json, listing)| run(&project, Mode::Off, *json, listing))
        .collect();
    for round in 0..3 {
        remove_index(&project);
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|worker| {
                    let (json, listing) = &listings[worker % listings.len()];
                    let want = &expected[worker % listings.len()];
                    let project = &project;
                    scope.spawn(move || {
                        let out = run(project, Mode::Unset, *json, listing);
                        assert_eq!(out.status.code(), Some(0), "round {round} {listing:?}");
                        assert_eq!(
                            text(&out.stdout),
                            text(&want.stdout),
                            "round {round} {listing:?}"
                        );
                        assert_eq!(text(&out.stderr), "", "round {round} {listing:?}");
                    })
                })
                .collect();
            for handle in handles {
                handle.join().expect("listing thread");
            }
        });
    }
}

/// An index whose freshness check passes but one of whose tables is
/// damaged (a page of it, or the table itself): the default mode and
/// `require` answer as they did before, from an index that the read
/// rebuilt, and the index is fresh again afterwards.
fn a_damaged_index_table_is_rebuilt_and_answers(drop_table: bool) {
    let dir = scratch_dir(if drop_table { "dropped" } else { "damaged" });
    let target = analyzed_fixture(&dir, "arm64-symbolized");
    let project_dir = project_dir_of(&target);
    // A function with callers, so the JSON rows name their functions.
    let functions = json_of(&target, Mode::Off, &args(&["functions"]));
    let called = functions["functions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| string_field(row, "address"))
        .find(|address| {
            count_of(&json_of(
                &target,
                Mode::Off,
                &args(&["xrefs", "--to", address]),
            )) > 0
        })
        .expect("a function with callers");
    let listings = [
        (false, args(&["functions"])),
        (true, args(&["functions", "--name", "main"])),
        (true, args(&["xrefs", "--to", &called])),
    ];
    let expected: Vec<Output> = listings
        .iter()
        .map(|(json, listing)| run(&target, Mode::Unset, *json, listing))
        .collect();
    let nav_file = project_dir.join("nav.db");
    for ((json, listing), want) in listings.iter().zip(&expected) {
        for mode in [Mode::Unset, Mode::Require] {
            damage_index(&nav_file, "nav_function", drop_table);
            let out = run(&target, mode, *json, listing);
            assert_eq!(
                out.status.code(),
                Some(0),
                "{mode:?} {listing:?}: {}",
                text(&out.stderr)
            );
            assert_eq!(text(&out.stdout), text(&want.stdout), "{mode:?} {listing:?}");
            let store = open_project(&project_dir);
            assert!(
                matches!(nav::open_fresh(&store), Ok(Ok(_))),
                "{mode:?} {listing:?}: the index is fresh again"
            );
        }
    }
}

/// Damage the index so that its key still matches: drop `table`, or
/// overwrite its root page.
fn damage_index(nav_file: &Path, table: &str, drop_table: bool) {
    let conn = rusqlite::Connection::open(nav_file).unwrap();
    if drop_table {
        conn.execute_batch(&format!("DROP TABLE {table}")).unwrap();
        return;
    }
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
    let mut bytes = std::fs::read(nav_file).unwrap();
    let start = ((root - 1) * page_size) as usize;
    bytes[start..start + page_size as usize].fill(0xff);
    std::fs::write(nav_file, bytes).unwrap();
}

#[test]
fn a_corrupt_index_page_is_rebuilt_and_answers() {
    a_damaged_index_table_is_rebuilt_and_answers(false);
}

/// `explain`, `inspect` and `disasm --function` read the index through a
/// resolver, after its open check: a corrupt page of `nav_xref` is found
/// by a later read. The call rebuilds the index and answers as before, and
/// the index is fresh again.
#[test]
fn explain_inspect_and_disasm_rebuild_a_damaged_xref_table() {
    let dir = scratch_dir("resolver-readers");
    let target = analyzed_fixture(&dir, "arm64-symbolized");
    let project_dir = project_dir_of(&target);
    let functions = json_of(&target, Mode::Off, &args(&["functions", "--name", "main"]));
    let address = functions["functions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| string_field(row, "address"))
        .next()
        .expect("main");
    let commands = [
        args(&["explain", &address]),
        args(&["inspect", &address]),
        args(&["disasm", "--function", &address]),
    ];
    let nav_file = project_dir.join("nav.db");
    for command in &commands {
        let want = run(&target, Mode::Unset, true, command);
        assert_eq!(want.status.code(), Some(0), "{command:?}: {}", text(&want.stderr));
        damage_index(&nav_file, "nav_xref", false);
        let out = run(&target, Mode::Unset, true, command);
        assert_eq!(out.status.code(), Some(0), "{command:?}: {}", text(&out.stderr));
        assert_eq!(text(&out.stdout), text(&want.stdout), "{command:?}");
        let store = open_project(&project_dir);
        assert!(
            matches!(nav::open_fresh(&store), Ok(Ok(_))),
            "{command:?}: the index is fresh again"
        );
    }
}

#[test]
fn a_dropped_index_table_is_rebuilt_and_answers() {
    a_damaged_index_table_is_rebuilt_and_answers(true);
}

/// `search` without `string` in `--kind` does not load the target binary:
/// `strings_searchable` then comes from a look at the target's header. Where
/// the file parses, the value is the one the load gives; a file that has an
/// arm64 Mach-O header and no longer parses is the one case where they
/// differ (the header says yes, the load says no).
#[test]
fn search_without_strings_probes_the_target() {
    let dir = scratch_dir("probe");
    let searchable = |project: &Path, mode: Mode, kinds: Option<&str>| -> bool {
        let mut list = args(&["search", "a"]);
        if let Some(kinds) = kinds {
            list.extend(args(&["--kind", kinds]));
        }
        json_of(project, mode, &list)["strings_searchable"]
            .as_bool()
            .expect("strings_searchable")
    };
    let mut targets = Vec::new();
    for fixture in ["arm64-symbolized", "universal-hello", "arm64e-sample"] {
        targets.push(analyzed_fixture(&dir, fixture));
    }
    targets.push(analyzed_elf(&dir));
    for target in &targets {
        for mode in [Mode::Off, Mode::Require] {
            assert_eq!(
                searchable(target, mode, Some("function,symbol")),
                searchable(target, mode, None),
                "{} {mode:?}",
                target.display()
            );
        }
    }

    let target = &targets[0];
    let bytes = std::fs::read(target).unwrap();
    std::fs::write(target, &bytes[..64]).unwrap();
    for mode in [Mode::Off, Mode::Require] {
        assert!(!searchable(target, mode, None), "{mode:?}: the load fails");
        assert!(
            searchable(target, mode, Some("function")),
            "{mode:?}: the header looks loadable"
        );
    }
    std::fs::remove_file(target).unwrap();
    for mode in [Mode::Off, Mode::Require] {
        assert!(!searchable(target, mode, Some("function")), "{mode:?}");
    }
}

// ---------------------------------------------------------------------
// Listings and an index that another process holds (issue #377).
// ---------------------------------------------------------------------

/// The longest one listing may take while another connection holds the
/// index. Reading the facts takes well under a second; the limit is
/// generous for a loaded host. Waiting for the lock takes ten minutes.
const LOCK_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);

/// The four listings, one command each.
fn four_listings() -> Vec<Vec<String>> {
    vec![
        args(&["functions"]),
        args(&["xrefs", "--to", "0x100003f60"]),
        args(&["strings"]),
        args(&["search", "main"]),
    ]
}

/// Runs a listing with `DAMSEL_NAV_INDEX` set to `mode` (`None`: not set)
/// and kills it when it takes longer than `limit`. The answer is the
/// process output, or a message naming the command that did not finish.
fn run_limited(
    project: &Path,
    mode: Option<&str>,
    listing: &[String],
    limit: std::time::Duration,
) -> Result<Output, String> {
    // A held index stands for a stuck build: give up on it quickly.
    run_limited_waiting(project, mode, listing, limit, Some("250"))
}

/// [`run_limited`] with `DAMSEL_NAV_WAIT_MS` set to `wait` (`None`: not
/// set, the command's own wait).
fn run_limited_waiting(
    project: &Path,
    mode: Option<&str>,
    listing: &[String],
    limit: std::time::Duration,
    wait: Option<&str>,
) -> Result<Output, String> {
    use std::process::{Command as Process, Stdio};
    let scratch = scratch_dir("limited");
    let (out_path, err_path) = (scratch.join("stdout"), scratch.join("stderr"));
    let mut command = Process::new(damsel().get_program());
    match wait {
        Some(wait) => command.env("DAMSEL_NAV_WAIT_MS", wait),
        None => command.env_remove("DAMSEL_NAV_WAIT_MS"),
    };
    match mode {
        Some(mode) => command.env(NAV_INDEX, mode),
        None => command.env_remove(NAV_INDEX),
    };
    let mut child = command
        .arg(&listing[0])
        .arg(project)
        .args(&listing[1..])
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(&out_path).unwrap())
        .stderr(std::fs::File::create(&err_path).unwrap())
        .spawn()
        .expect("spawn damsel");
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait for damsel") {
            break status;
        }
        if started.elapsed() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "{listing:?} with {NAV_INDEX}={mode:?} did not finish in {limit:?}; killed"
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    Ok(Output {
        status,
        stdout: std::fs::read(&out_path).unwrap(),
        stderr: std::fs::read(&err_path).unwrap(),
    })
}

/// A connection that keeps the index away from every other connection: it
/// takes the file for itself (exclusive locking mode, as a process that
/// switches the file to its journal mode or is stopped in the middle of
/// work holds it) and keeps a transaction open until it is dropped.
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

/// A project with a fresh index and the output of the four listings
/// from the facts, read while nobody holds a lock.
fn fresh_index_and_facts_output() -> (ScratchDir, PathBuf, PathBuf, Vec<Output>) {
    let dir = scratch_dir("lock-wait");
    let target = analyzed_fixture(&dir, "arm64-symbolized");
    let project_dir = project_dir_of(&target);
    let listings = four_listings();
    // The first listing builds the index if `analyze` did not.
    run(&target, Mode::Unset, false, &listings[0]);
    assert!(project_dir.join("nav.db").is_file(), "a fresh index");
    let expected: Vec<Output> = listings
        .iter()
        .map(|listing| run(&target, Mode::Off, false, listing))
        .collect();
    for (listing, out) in listings.iter().zip(&expected) {
        assert_eq!(out.status.code(), Some(0), "{listing:?}");
        assert!(!out.stdout.is_empty(), "{listing:?}");
    }
    (dir, target, project_dir, expected)
}

/// With the index held by another connection past `DAMSEL_NAV_WAIT_MS` (a
/// stuck build), a listing in `auto` fails with a `store_error` that names
/// the index, and `off` reads the facts.
#[test]
fn listings_do_not_wait_behind_a_locked_index() {
    let (_dir, target, project_dir, expected) = fresh_index_and_facts_output();
    let _held = hold_index(&project_dir);
    for mode in [None, Some("auto")] {
        for listing in &four_listings() {
            let out =
                run_limited(&target, mode, listing, LOCK_LIMIT).unwrap_or_else(|m| panic!("{m}"));
            assert_eq!(out.status.code(), Some(1), "{mode:?} {listing:?}");
            assert_eq!(text(&out.stdout), "", "{mode:?} {listing:?}");
            let stderr = text(&out.stderr);
            assert!(
                stderr.contains("store_error") && stderr.contains("DAMSEL_NAV_INDEX=off"),
                "{mode:?} {listing:?}: {stderr}"
            );
        }
    }
    for (listing, want) in four_listings().iter().zip(&expected) {
        let out = run_limited(&target, Some("off"), listing, LOCK_LIMIT)
            .unwrap_or_else(|m| panic!("{m}"));
        assert_eq!(out.status.code(), want.status.code(), "off {listing:?}");
        assert_eq!(text(&out.stdout), text(&want.stdout), "off {listing:?}");
    }
}

/// A listing that starts while another process builds the index waits
/// for that build and answers from the index, the same as from the facts:
/// a build beside a reader is ordinary, not an error.
#[test]
fn a_listing_waits_for_another_build_and_answers() {
    let (_dir, target, project_dir, expected) = fresh_index_and_facts_output();
    for (listing, want) in four_listings().iter().zip(&expected) {
        remove_index(&project_dir);
        // Another process starts a build: it holds a new index file.
        let builder = rusqlite::Connection::open(project_dir.join("nav.db")).unwrap();
        builder
            .execute_batch("BEGIN EXCLUSIVE; CREATE TABLE building (a);")
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            drop(builder);
        });
        let out = run_limited_waiting(&target, None, listing, LOCK_LIMIT, None)
            .unwrap_or_else(|m| panic!("{m}"));
        release.join().unwrap();
        assert_eq!(out.status.code(), Some(0), "{listing:?}: {}", text(&out.stderr));
        assert_eq!(text(&out.stdout), text(&want.stdout), "{listing:?}");
    }
}

/// `DAMSEL_NAV_WAIT_MS` takes milliseconds up to the index's own longest
/// wait (600 s); any other value is an error, not quietly another wait.
#[test]
fn a_bad_index_wait_is_an_error() {
    let (_dir, target, _project_dir, _expected) = fresh_index_and_facts_output();
    for wait in ["soon", "-1", "600001"] {
        let out = run_limited_waiting(&target, None, &args(&["functions"]), LOCK_LIMIT, Some(wait))
            .unwrap_or_else(|m| panic!("{m}"));
        assert_eq!(out.status.code(), Some(1), "{wait}");
        let stderr = text(&out.stderr);
        assert!(
            stderr.contains("invalid_args") && stderr.contains("DAMSEL_NAV_WAIT_MS"),
            "{wait}: {stderr}"
        );
    }
    let out = run_limited_waiting(&target, None, &args(&["functions"]), LOCK_LIMIT, Some("600000"))
        .unwrap_or_else(|m| panic!("{m}"));
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
}

/// In `require` the same held index is an error, reported at once as
/// `store_error`, with nothing on stdout.
#[test]
fn require_mode_fails_fast_behind_a_locked_index() {
    let (_dir, target, project_dir, _expected) = fresh_index_and_facts_output();
    let _held = hold_index(&project_dir);
    for listing in &four_listings() {
        let out = run_limited(&target, Some("require"), listing, LOCK_LIMIT)
            .unwrap_or_else(|m| panic!("{m}"));
        assert_eq!(out.status.code(), Some(1), "{listing:?}");
        assert_eq!(text(&out.stdout), "", "{listing:?}");
        assert!(
            text(&out.stderr).contains("store_error"),
            "{listing:?}: {}",
            text(&out.stderr)
        );
    }
}

/// Name, size and modification time of every file in `dir`.
fn directory_state(dir: &Path) -> Vec<(String, u64, SystemTime)> {
    let mut state: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let meta = entry.metadata().unwrap();
            (
                entry.file_name().to_string_lossy().into_owned(),
                meta.len(),
                meta.modified().unwrap(),
            )
        })
        .collect();
    state.sort();
    state
}

/// While another connection builds the index (it holds the write lock of
/// a stale index, or the whole file of a new one), a listing in `auto`
/// fails within the limit with a `store_error` and neither builds a second
/// index nor touches the files of the first.
#[test]
fn no_second_build_while_another_process_builds() {
    let (_dir, target, project_dir, _expected) = fresh_index_and_facts_output();
    let nav_file = project_dir.join("nav.db");

    for state in ["stale", "missing"] {
        let builder = match state {
            "stale" => {
                let conn = rusqlite::Connection::open(&nav_file).unwrap();
                conn.execute(
                    "UPDATE nav_meta SET value = 'another state' WHERE key = 'key'",
                    [],
                )
                .unwrap();
                conn.execute_batch("BEGIN IMMEDIATE").unwrap();
                conn
            }
            _ => {
                remove_index(&project_dir);
                let conn = rusqlite::Connection::open(&nav_file).unwrap();
                conn.execute_batch("BEGIN EXCLUSIVE; CREATE TABLE building (a);")
                    .unwrap();
                conn
            }
        };
        let before = directory_state(&project_dir);
        for listing in &four_listings() {
            let out = run_limited(&target, None, listing, LOCK_LIMIT)
                .unwrap_or_else(|m| panic!("{state}: {m}"));
            assert_eq!(out.status.code(), Some(1), "{state} {listing:?}");
            assert_eq!(text(&out.stdout), "", "{state} {listing:?}");
            assert!(
                text(&out.stderr).contains("store_error"),
                "{state} {listing:?}: {}",
                text(&out.stderr)
            );
        }
        assert_eq!(
            directory_state(&project_dir),
            before,
            "{state}: the listings changed the index files"
        );
        builder.execute_batch("ROLLBACK").unwrap();
        drop(builder);
    }
}
