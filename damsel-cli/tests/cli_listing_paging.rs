//! The four project listings (`functions`, `xrefs`, `strings`, `search`)
//! answer from the navigation index (`nav.db`) and keep the fact-derived
//! path as the fallback (issue #211).
//!
//! `DAMSEL_NAV_INDEX` chooses the source: `require` reads the index and
//! reports an index failure, `off` reads the facts, and without the
//! variable (`auto`) the index is used and every index failure ends in
//! the fact path. The fact path is the oracle: every test below compares
//! the bytes the two print.
//!
//! No test uses a demangler of the host: `PATH` is a directory that is
//! empty or holds a fake `llvm-cxxfilt` written by the test. No expected
//! value holds a readable C++ name: with or without a C++ demangler the
//! two paths must agree, and that is what the tests compare.

use assert_cmd::Command;
use damsel_project::nav::{self, NameKind, XrefTarget};
use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, Confidence, Create,
    FactKind, FactProvenance, ObjectId, ProjectId, ProjectStore, SourceRecord, StoreHandle,
    TypedStore, function_summaries, open_store,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const VARIABLE: &str = "DAMSEL_NAV_INDEX";
/// Read the index; an index failure is an error.
const INDEX: Option<&str> = Some("require");
/// Read the facts.
const FACTS: Option<&str> = Some("off");
/// The default: the variable is not set.
const AUTO: Option<&str> = None;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn scratch_dir(name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let unique = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "damsel-listing-paging-{name}-{}-{nanos}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

// ---------------------------------------------------------------------------
// Projects
// ---------------------------------------------------------------------------

/// One project under test.
struct Case {
    label: String,
    /// The project directory (`<target>.damsel`).
    dir: PathBuf,
    /// `PATH` of every run on this project.
    tools: PathBuf,
    /// Name and query patterns that hit something in this project.
    patterns: Vec<&'static str>,
    depth: Depth,
}

/// How much of the argument matrix a project gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Depth {
    /// Every combination.
    Full,
    /// Every kind of argument, without the repetitions.
    Core,
    /// The list for the large synthetic project (`large_shapes`).
    Large,
}

impl Case {
    fn project(&self) -> String {
        self.dir.to_str().expect("utf-8 path").to_string()
    }

    fn nav_file(&self) -> PathBuf {
        self.dir.join("nav.db")
    }

    /// Removes the index and its side files.
    fn remove_index(&self) {
        for name in ["nav.db", "nav.db-wal", "nav.db-shm"] {
            let path = self.dir.join(name);
            if path.is_dir() {
                std::fs::remove_dir_all(&path).unwrap();
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    /// One run of the binary. `args` start with the command name; the
    /// project path is put after it.
    fn run(&self, mode: Option<&str>, json: bool, args: &[String]) -> Outcome {
        let mut command = damsel();
        command
            .env("PATH", &self.tools)
            .env_remove("DAMSEL_DEMANGLE_TIMEOUT_MS");
        match mode {
            Some(mode) => command.env(VARIABLE, mode),
            None => command.env_remove(VARIABLE),
        };
        if json {
            command.args(["--format", "json"]);
        }
        let (name, rest) = args.split_first().expect("a command name");
        let out = command
            .arg(name)
            .arg(self.project())
            .args(rest)
            .output()
            .expect("run damsel");
        Outcome {
            code: out.status.code(),
            stdout: out.stdout,
            stderr: out.stderr,
        }
    }

    fn json(&self, mode: Option<&str>, args: &[&str]) -> Value {
        let out = self.run(mode, true, &strings(args));
        assert_eq!(
            out.code,
            Some(0),
            "{} {mode:?} {args:?}: {}",
            self.label,
            text(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("stdout is JSON")
    }

    fn annotate(&self, args: &[&str]) {
        damsel()
            .arg("annotate")
            .arg(self.project())
            .args(args)
            .assert()
            .success();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Outcome {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Outcome {
    fn error_code(&self) -> String {
        let body: Value = serde_json::from_slice(&self.stderr)
            .unwrap_or_else(|_| panic!("stderr is the JSON error: {}", text(&self.stderr)));
        body["data"]["code"].as_str().unwrap_or("").to_string()
    }
}

/// The two outcomes are the same bytes, exit code and stderr. On a
/// difference the message names the run and the first line that differs.
fn assert_same(what: &str, expected: &Outcome, got: &Outcome) {
    if expected == got {
        return;
    }
    let (a, b) = (text(&expected.stdout), text(&got.stdout));
    let line = a
        .lines()
        .zip(b.lines())
        .position(|(x, y)| x != y)
        .unwrap_or_else(|| a.lines().count().min(b.lines().count()));
    let cut = |s: &str| {
        s.lines()
            .nth(line)
            .unwrap_or("<no such line>")
            .chars()
            .take(600)
            .collect::<String>()
    };
    panic!(
        "{what}\n  exit: {:?} / {:?}\n  stdout bytes: {} / {}\n  first difference in line {}:\n    expected: {}\n    got:      {}\n  stderr expected: {}\n  stderr got:      {}",
        expected.code,
        got.code,
        expected.stdout.len(),
        got.stdout.len(),
        line + 1,
        cut(&a),
        cut(&b),
        text(&expected.stderr),
        text(&got.stderr),
    );
}

fn empty_tools(name: &str) -> PathBuf {
    let dir = scratch_dir(name).join("bin");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A directory with a fake `llvm-cxxfilt` that reads `_Z3fooi` and
/// `_Z3barv` as a real demangler does (`foo(int)`, `bar()`) and echoes
/// every other line.
#[cfg(unix)]
fn fake_tools(name: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let dir = empty_tools(name);
    let tool = dir.join("llvm-cxxfilt");
    std::fs::write(
        &tool,
        "#!/bin/sh\nwhile IFS= read -r line; do\n  case \"$line\" in\n    _Z3fooi) printf '%s\\n' 'foo(int)' ;;\n    _Z3barv) printf '%s\\n' 'bar()' ;;\n    *) printf '%s\\n' \"$line\" ;;\n  esac\ndone\n",
    )
    .unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    dir
}

#[cfg(not(unix))]
fn fake_tools(name: &str) -> PathBuf {
    empty_tools(name)
}

fn project_of(target: &Path) -> PathBuf {
    let name = format!("{}.damsel", target.file_name().unwrap().to_string_lossy());
    target.with_file_name(name)
}

fn analyze(target: &Path) {
    damsel().arg("analyze").arg(target).assert().success();
}

/// A checked-in Mach-O fixture, copied and analyzed.
fn fixture_case(fixture: &str, name: &str) -> Case {
    let dir = scratch_dir(name);
    let target = dir.join(fixture);
    std::fs::copy(repo_root().join("fixtures/bin").join(fixture), &target).unwrap();
    analyze(&target);
    Case {
        label: fixture.to_string(),
        dir: project_of(&target),
        tools: empty_tools(&format!("{name}-tools")),
        patterns: Vec::new(),
        depth: Depth::Core,
    }
}

/// The synthetic ELF shared object, analyzed.
fn elf_case(name: &str) -> Case {
    let dir = scratch_dir(name);
    let target = dir.join("libfake.so.1");
    std::fs::write(&target, damsel_elf::synth::shared_object()).unwrap();
    analyze(&target);
    Case {
        label: "elf-shared-object".to_string(),
        dir: project_of(&target),
        tools: empty_tools(&format!("{name}-tools")),
        patterns: Vec::new(),
        depth: Depth::Core,
    }
}

fn meta(name: &str) -> AnalysisProjectMeta {
    AnalysisProjectMeta {
        project_id: ProjectId::new(format!("listing-paging-{name}")),
        name: name.to_string(),
        analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

fn open_project(dir: &Path) -> StoreHandle {
    open_store(&dir.join("project.db"), Create::Existing, &meta("open")).expect("open project")
}

fn add_source(store: &mut StoreHandle, label: &str) -> i64 {
    store
        .add_source(SourceRecord {
            source_id: 0,
            kind: AnalysisSourceKind::MachOImage,
            label: Some(label.to_string()),
            content_hash: Some(label.to_string()),
            parent_source_id: None,
            address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
        })
        .unwrap()
}

fn put(store: &mut StoreHandle, source_id: i64, object: &str, kind: &str, payload: &str) {
    store
        .put_fact(AnalysisFact {
            source_id,
            object_id: Some(ObjectId::parse(object).unwrap()),
            kind: FactKind::new(kind),
            payload: payload.to_string(),
            confidence: Confidence::Exact,
            provenance: FactProvenance::analyzer("ingest_v1", env!("CARGO_PKG_VERSION")),
        })
        .unwrap();
}

/// Address of the function every synthetic function calls.
const HOT: u64 = 0x10000;
/// Functions of the synthetic project besides the special ones.
const SYNTHETIC_FUNCTIONS: u64 = 2100;

/// A project written through the library, without a target binary:
/// 2,100 functions in a row (every seventh without a name) plus special
/// names (shared by functions whose addresses differ in length, not
/// ASCII, with `"`, `%`, `_` and `\`, C++, Swift, two aliases), about
/// 22,000 references of six kinds with function, data, import and
/// register targets and one hot target, 520 strings with classes,
/// symbols, imports and sections.
fn synthetic_case(name: &str) -> Case {
    let root = scratch_dir(name);
    let dir = root.join("synthetic.damsel");
    let mut store = open_store(&dir.join("project.db"), Create::New, &meta("synthetic")).unwrap();
    let source = add_source(&mut store, "synthetic");
    store.begin_batch().unwrap();

    for i in 0..SYNTHETIC_FUNCTIONS {
        let start = HOT + i * 0x40;
        let object = format!("function:{start:#x}");
        put(&mut store, source, &object, "seed", "function_starts");
        if i % 7 != 3 {
            let stem = ["_fn_alloc", "_fn_free", "_Fn_Alloc", "_parse", "_emit"][i as usize % 5];
            let seed = format!("symbol_table|name={stem}_{i}|size=48");
            put(&mut store, source, &object, "seed", &seed);
        }
        let bound = format!("{start:#x}-{:#x}|stop=return", start + 0x30);
        put(&mut store, source, &object, "function_bound", &bound);

        let site = |offset: u64| format!("instruction:{:#x}", start + offset);
        let next = HOT + ((i + 1) % SYNTHETIC_FUNCTIONS) * 0x40;
        let previous = HOT + ((i + SYNTHETIC_FUNCTIONS - 1) % SYNTHETIC_FUNCTIONS) * 0x40;
        let data = 0x30_0000 + (i % 50) * 8;
        let xref = |store: &mut StoreHandle, offset: u64, payload: String| {
            put(store, source, &site(offset), "xref", &payload);
        };
        xref(&mut store, 0x00, format!("call|to=function:{HOT:#x}"));
        xref(&mut store, 0x04, format!("call|to=function:{next:#x}"));
        xref(&mut store, 0x08, format!("data|to=data:{data:#x}"));
        xref(&mut store, 0x0c, format!("stub|to=import:_imp_{}", i % 40));
        xref(
            &mut store,
            0x10,
            format!("branch|to=function:{:#x}", start + 0x20),
        );
        xref(
            &mut store,
            0x14,
            format!("indirect_call|to=register:x{}", i % 29),
        );
        xref(
            &mut store,
            0x18,
            format!("import|to=import:_imp_{}", i % 40),
        );
        if i % 3 == 0 {
            // The hot address as a data target, from the same instruction.
            xref(&mut store, 0x18, format!("data|to=data:{HOT:#x}"));
        }
        xref(&mut store, 0x1c, format!("call|to=function:{previous:#x}"));
        xref(&mut store, 0x20, format!("data|to=data:{data:#x}"));
        xref(&mut store, 0x20, format!("branch|to=function:{HOT:#x}"));
        if i % 10 == 0 {
            // A call site after the bound, before the next function.
            xref(&mut store, 0x34, format!("call|to=function:{HOT:#x}"));
        }
    }
    // A call site below every function.
    put(
        &mut store,
        source,
        "instruction:0x100",
        "xref",
        &format!("call|to=function:{HOT:#x}"),
    );

    let special: [(u64, &[&str]); 20] = [
        // One name at addresses of three lengths: the text order of the
        // object ids is not the address order.
        (0x900, &["dup_name"]),
        (0x9000, &["dup_name"]),
        (0x100_0000, &["dup_name"]),
        (0x2000, &["naïve_café"]),
        (0x2040, &["日本語の関数"]),
        (0x2080, &["say \"hi\""]),
        (0x20c0, &["100%_done"]),
        (0x2100, &["under_score"]),
        (0x2140, &["back\\slash"]),
        (0x2180, &["__Z3fooi"]),
        (0x21c0, &["_Z3barv"]),
        (0x2200, &["_$s17DamselSwiftSample9publicAddyS2iF"]),
        (0x2240, &["STRASSE"]),
        (0x2280, &["straße"]),
        (0x22c0, &["ab"]),
        (0x2300, &["a"]),
        (0x2340, &["MiXeD_Case"]),
        (0x2380, &["_alias_b", "_alias_a"]),
        (0x23c0, &["_Afoo(int)"]),
        // The last function: `annotate_case` renames it.
        (0x200_0000, &["last_function"]),
    ];
    for (address, names) in special {
        let object = format!("function:{address:#x}");
        for name in names {
            let seed = format!("symbol_table|name={name}|size=16");
            put(&mut store, source, &object, "seed", &seed);
        }
        let bound = format!("{address:#x}-{:#x}|stop=return", address + 0x10);
        put(&mut store, source, &object, "function_bound", &bound);
    }

    for i in 0..520u64 {
        let object = format!("string:{:#x}", 0x40_0000 + i * 0x20);
        let encoding = if i % 25 == 0 { "utf16" } else { "utf8" };
        let payload = format!("{encoding}|len={}", 5 + i % 60);
        put(&mut store, source, &object, "string", &payload);
        if let Some(class) = ["url", "path", "format", "selector_like"].get(i as usize % 6) {
            put(&mut store, source, &object, "string_class", class);
        }
    }
    for i in 0..300u64 {
        let object = format!(
            "symbol:_sym_{}_{i}",
            ["table", "Main", "cache"][i as usize % 3]
        );
        let payload = format!("data|{:#x}|size=8", 0x50_0000 + i * 8);
        put(&mut store, source, &object, "symbol", &payload);
    }
    for object in [
        "symbol:__ZN3FooC1Ev",
        "symbol:_$s17DamselSwiftSample4seedSivp",
    ] {
        put(&mut store, source, object, "symbol", "data|0x600000|size=8");
    }
    for i in 0..40u64 {
        let object = format!("import:_imp_{i}");
        put(&mut store, source, &object, "import", "dylib=libSystem");
    }
    put(
        &mut store,
        source,
        "import:__Z3barv",
        "import",
        "dylib=libc++",
    );
    for (section, payload) in [
        ("section:__TEXT,__text", "code|0x10000-0x30000|exec=1"),
        (
            "section:__TEXT,__cstring",
            "cstring|0x400000-0x404100|exec=0",
        ),
        ("section:__DATA,__data", "data|0x300000-0x300200|exec=0"),
    ] {
        put(&mut store, source, section, "byte_class", payload);
    }
    store.commit_batch().unwrap();
    drop(store);

    Case {
        label: "synthetic".to_string(),
        dir,
        tools: fake_tools(&format!("{name}-tools")),
        patterns: vec![
            "dup_name",
            "_fn_alloc_1",
            "Alloc",
            "foo(int)",
            "publicAdd",
            "naïve",
            "日本",
            "\"",
            "%",
            "\\",
            "_Z",
            "$s",
        ],
        depth: Depth::Large,
    }
}

/// A project of two sources written through the library. Both sources
/// have a function at 0x1000 under different names, one at 0x3000 under
/// the same name, and one at 0x4000 that only the first source names.
/// The reference at 0x1100 lies outside every function bound.
fn two_source_case(name: &str) -> Case {
    let root = scratch_dir(name);
    let dir = root.join("two.damsel");
    let mut store = open_store(&dir.join("project.db"), Create::New, &meta("two")).unwrap();
    let first = add_source(&mut store, "first");
    let second = add_source(&mut store, "second");
    store.begin_batch().unwrap();
    for (source, name_1000) in [(first, "alpha_one"), (second, "beta_two")] {
        let seed = format!("symbol_table|name={name_1000}|size=32");
        put(&mut store, source, "function:0x1000", "seed", &seed);
        put(
            &mut store,
            source,
            "function:0x3000",
            "seed",
            "symbol_table|name=shared_name|size=32",
        );
        put(
            &mut store,
            source,
            "function:0x4000",
            "seed",
            "function_starts",
        );
        for address in [0x1000u64, 0x3000, 0x4000] {
            let object = format!("function:{address:#x}");
            let bound = format!("{address:#x}-{:#x}|stop=return", address + 0x20);
            put(&mut store, source, &object, "function_bound", &bound);
        }
        // The same references in both sources.
        for (site, payload) in [
            ("instruction:0x1004", "call|to=function:0x3000"),
            ("instruction:0x3004", "call|to=function:0x1000"),
            ("instruction:0x4004", "call|to=function:0x1000"),
            ("instruction:0x4008", "data|to=data:0x3000"),
            ("instruction:0x1100", "call|to=function:0x3000"),
        ] {
            put(&mut store, source, site, "xref", payload);
        }
    }
    put(
        &mut store,
        first,
        "function:0x4000",
        "seed",
        "symbol_table|name=only_first|size=32",
    );
    put(
        &mut store,
        second,
        "instruction:0x1008",
        "xref",
        "call|to=function:0x4000",
    );
    store.commit_batch().unwrap();
    drop(store);
    Case {
        label: "two-sources".to_string(),
        dir,
        tools: empty_tools(&format!("{name}-tools")),
        patterns: vec!["alpha", "shared_name", "o"],
        depth: Depth::Core,
    }
}

/// A comment and a tag on the first function and a rename of the last
/// one, through the command line (the index is patched, not rebuilt).
fn annotate_case(case: &Case) {
    let store = open_project(&case.dir);
    let functions = function_summaries(&store).unwrap();
    drop(store);
    let first = format!("{:#x}", functions.first().expect("a function").address);
    let last = format!("{:#x}", functions.last().expect("a function").address);
    case.annotate(&["--function", &first, "--comment", "parses the main header"]);
    case.annotate(&["--function", &first, "--tag", "hot_path"]);
    case.annotate(&["--function", &last, "--rename", "renamed_by_test"]);
}

// ---------------------------------------------------------------------------
// The argument matrix
// ---------------------------------------------------------------------------

/// What the facts of a project hold, to choose arguments that hit rows.
struct Probe {
    /// Address targets, most referenced first.
    targets: Vec<u64>,
    /// Instructions with references, the one with most references first.
    sites: Vec<u64>,
    /// One reference as (instruction, target address).
    pair: Option<(u64, u64)>,
    /// Reference kinds, most used first.
    kinds: Vec<String>,
    functions: usize,
    strings: usize,
    classes: Vec<String>,
}

fn by_count<K: Ord + Clone>(counts: BTreeMap<K, usize>) -> Vec<K> {
    let mut rows: Vec<(usize, K)> = counts.into_iter().map(|(key, n)| (n, key)).collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    rows.into_iter().map(|(_, key)| key).collect()
}

fn hex(text: &str) -> Option<u64> {
    u64::from_str_radix(text.strip_prefix("0x")?, 16).ok()
}

fn probe(dir: &Path) -> Probe {
    let store = open_project(dir);
    let facts = store.facts().unwrap();
    let mut targets: BTreeMap<u64, usize> = BTreeMap::new();
    let mut sites: BTreeMap<u64, usize> = BTreeMap::new();
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    let mut classes: BTreeMap<String, usize> = BTreeMap::new();
    let mut pair = None;
    let mut strings = 0;
    for fact in &facts {
        let Some(object) = &fact.object_id else {
            continue;
        };
        match fact.kind.as_str() {
            "xref" if object.kind() == "instruction" => {
                let (Some(site), Some((kind, target))) =
                    (hex(object.key()), fact.payload.split_once("|to="))
                else {
                    continue;
                };
                *sites.entry(site).or_default() += 1;
                *kinds.entry(kind.to_string()).or_default() += 1;
                if let Some(address) = target.split_once(':').and_then(|(_, key)| hex(key)) {
                    *targets.entry(address).or_default() += 1;
                    pair.get_or_insert((site, address));
                }
            }
            "string" => strings += 1,
            "string_class" => *classes.entry(fact.payload.clone()).or_default() += 1,
            _ => {}
        }
    }
    Probe {
        targets: by_count(targets),
        sites: by_count(sites),
        pair,
        kinds: by_count(kinds),
        functions: function_summaries(&store).unwrap().len(),
        strings,
        classes: by_count(classes),
    }
}

/// One command line after the project path, and whether it must succeed.
struct Shape {
    args: Vec<String>,
    succeeds: bool,
}

fn shape(command: &str, rest: &[&str]) -> Shape {
    let mut args = vec![command.to_string()];
    args.extend(rest.iter().map(|arg| arg.to_string()));
    Shape {
        args,
        succeeds: true,
    }
}

fn failing(command: &str, rest: &[&str]) -> Shape {
    Shape {
        succeeds: false,
        ..shape(command, rest)
    }
}

/// The argument list of acceptance item 2 for one analyzed fixture.
/// `Depth::Core` keeps every kind of argument and drops repetitions.
fn shapes(case: &Case, probe: &Probe) -> Vec<Shape> {
    let full = case.depth == Depth::Full;
    let mut out = Vec::new();
    let number = |n: usize| n.to_string();
    let address = |a: u64| format!("{a:#x}");
    let total = |args: &[&str]| case.json(FACTS, args)["count"].as_u64().unwrap() as usize;

    // functions
    out.push(shape("functions", &[]));
    out.push(shape("functions", &["--raw-names"]));
    for limit in [0, 1, probe.functions, probe.functions + 1] {
        out.push(shape("functions", &["--limit", &number(limit)]));
    }
    out.push(shape("functions", &["--raw-names", "--limit", "3"]));
    // No pattern, one character, two, three and more, no match.
    let mut patterns: Vec<&str> = vec!["", "_", "ma", "main", "zz-no-such-name"];
    if full {
        patterns.extend(["e", "_main", "ain", "_m"]);
    }
    for pattern in &case.patterns {
        if !patterns.contains(pattern) {
            patterns.push(pattern);
        }
    }
    for pattern in &patterns {
        out.push(shape("functions", &["--name", pattern]));
        out.push(shape("functions", &["--name", pattern, "-i"]));
        if full {
            out.push(shape("functions", &["--name", pattern, "--limit", "1"]));
            out.push(shape("functions", &["--name", pattern, "-S"]));
        }
    }
    let rows = total(&["functions", "--name", "_"]);
    for limit in [rows, rows + 1] {
        let limit = number(limit);
        out.push(shape("functions", &["--name", "_", "--limit", &limit]));
    }
    out.push(shape("functions", &["--name", "main", "--raw-names"]));
    for arguments in [
        &["--name", "MAIN", "-i"][..],
        &["--name", "Main", "-S"],
        &["--name", "main", "-S", "--limit", "1"],
        &["--name", "^_?m.*n$", "--regex"],
        &["--name", "(?i)MAIN|alloc_1\\d$", "--regex"],
        &["--name", "", "--regex"],
        &["--name", ".", "--regex", "--limit", "2"],
        &["--name", "e", "--regex", "-i", "--raw-names"],
    ] {
        out.push(shape("functions", arguments));
    }
    out.push(failing("functions", &["--name", "(", "--regex"]));

    // xrefs
    out.push(failing("xrefs", &[]));
    let kind = |n: usize| probe.kinds.get(n).cloned().unwrap_or_else(|| "call".into());
    let (k1, k2, k3) = (kind(0), kind(1), kind(2));
    let list2 = format!("{k1},{k2}");
    let list3 = format!("{k1}, {k2},{k3}");
    let twice = format!("{k1},{k1}");
    let mut targets: Vec<u64> = probe.targets.iter().copied().take(1).collect();
    if full {
        targets.extend(probe.targets.iter().copied().skip(1).take(2));
        targets.extend(probe.targets.last().copied());
    }
    targets.dedup();
    for (n, target) in targets.iter().enumerate() {
        let to = address(*target);
        out.push(shape("xrefs", &["--to", &to]));
        out.push(shape("xrefs", &["--to", &to, "--limit", "0"]));
        out.push(shape("xrefs", &["--to", &to, "--limit", "1"]));
        let mut lists = vec![&k1, &list2];
        if full || n == 0 {
            lists.extend([&k2, &list3, &twice]);
        }
        for kinds in lists {
            out.push(shape("xrefs", &["--to", &to, "--kind", kinds]));
            out.push(shape("xrefs", &["--to", &to, "--exclude-kind", kinds]));
        }
        out.push(shape("xrefs", &["--to", &to, "--kind", "no_such_kind"]));
        out.push(shape("xrefs", &["--to", &to, "--kind", ""]));
        out.push(shape(
            "xrefs",
            &["--to", &to, "--kind", &list3, "--exclude-kind", &k2],
        ));
        out.push(shape(
            "xrefs",
            &["--to", &to, "--kind", &k1, "--exclude-kind", &k1],
        ));
        out.push(shape(
            "xrefs",
            &["--to", &to, "--kind", &list2, "--limit", "2"],
        ));
        out.push(shape(
            "xrefs",
            &["--to", &to, "--exclude-kind", &k2, "--limit", "2"],
        ));
        if n == 0 {
            // Limits at and around the row count.
            let rows = total(&["xrefs", "--to", &to]);
            for limit in [rows.saturating_sub(1), rows, rows + 1] {
                out.push(shape("xrefs", &["--to", &to, "--limit", &number(limit)]));
            }
            let rows = total(&["xrefs", "--to", &to, "--kind", &list2]);
            for limit in [rows, rows + 1] {
                let limit = number(limit);
                out.push(shape(
                    "xrefs",
                    &["--to", &to, "--kind", &list2, "--limit", &limit],
                ));
            }
        }
    }
    // An address nothing refers to.
    out.push(shape("xrefs", &["--to", "0xdead0000"]));
    out.push(shape("xrefs", &["--to", "0xdead0000", "--kind", &list2]));
    out.push(shape(
        "xrefs",
        &["--to", "0xdead0000", "--exclude-kind", &k1],
    ));
    let mut sites: Vec<u64> = probe.sites.iter().copied().take(1).collect();
    if full {
        sites.extend(probe.sites.iter().copied().skip(1).take(2));
        sites.extend(probe.sites.last().copied());
    }
    sites.dedup();
    let first_target = targets
        .first()
        .map_or("0xdead0000".to_string(), |a| address(*a));
    for site in &sites {
        let from = address(*site);
        out.push(shape("xrefs", &["--from", &from]));
        out.push(shape("xrefs", &["--from", &from, "--limit", "1"]));
        out.push(shape("xrefs", &["--from", &from, "--kind", &k1]));
        out.push(shape("xrefs", &["--from", &from, "--kind", &list2]));
        out.push(shape("xrefs", &["--from", &from, "--exclude-kind", &k1]));
        out.push(shape("xrefs", &["--from", &from, "--to", &first_target]));
    }
    out.push(shape("xrefs", &["--from", "0xdead0004"]));
    if let Some((site, target)) = probe.pair {
        let (from, to) = (address(site), address(target));
        out.push(shape("xrefs", &["--from", &from, "--to", &to]));
        out.push(shape(
            "xrefs",
            &["--from", &from, "--to", &to, "--kind", &list3],
        ));
        out.push(shape(
            "xrefs",
            &["--from", &from, "--to", &to, "--exclude-kind", &k1],
        ));
    }

    // strings
    out.push(shape("strings", &[]));
    for limit in [0, 1, probe.strings, probe.strings + 1] {
        out.push(shape("strings", &["--limit", &number(limit)]));
    }
    let mut classes: Vec<String> = probe.classes.iter().take(1).cloned().collect();
    if full {
        classes.extend(probe.classes.iter().skip(1).cloned());
    }
    classes.extend(strings(&["no_such_class", ""]));
    for class in &classes {
        out.push(shape("strings", &["--class", class]));
        out.push(shape("strings", &["--class", class, "--limit", "1"]));
        out.push(shape("strings", &["--class", class, "--min-len", "8"]));
    }
    for arguments in [
        &["--name", "e"][..],
        &["--name", "hello"],
        &["--name", ""],
        &["--name", "zz-no-such-value"],
        &["--name", "HELLO", "-i"],
        &["--name", "Hello", "-S"],
        &["--name", "hello", "-S", "--limit", "1"],
        &["--name", "^h.*l", "--regex"],
        &["--min-len", "0"],
        &["--min-len", "8"],
        &["--min-len", "40", "--limit", "3"],
        &["--min-len", "100000"],
        &["--min-len", "6", "--name", "e", "--limit", "1"],
    ] {
        out.push(shape("strings", arguments));
    }
    out.push(failing("strings", &["--name", "(", "--regex"]));

    // search
    // The first `deep` queries get every flag combination.
    let (mut queries, deep): (Vec<&str>, usize) = if full {
        (vec!["main", "_", "e"], 3)
    } else {
        (vec!["main"], 1)
    };
    queries.extend(["", "x", "zz-no-such-name", "hot", "parses"]);
    for pattern in &case.patterns {
        if !queries.contains(pattern) {
            queries.push(pattern);
        }
    }
    for (n, query) in queries.iter().enumerate() {
        out.push(shape("search", &[query]));
        out.push(shape("search", &[query, "--raw-names"]));
        out.push(shape("search", &[query, "-i", "--kind", "function"]));
        if full {
            out.push(shape("search", &[query, "-i"]));
            out.push(shape("search", &[query, "--kind", "comment,tag"]));
        }
        if n < deep {
            search_combinations(query, &total, &mut out);
        }
    }
    search_patterns(&mut out);
    out
}

/// Every flag of `search` on one query.
fn search_combinations(query: &str, total: &dyn Fn(&[&str]) -> usize, out: &mut Vec<Shape>) {
    for limit in ["0", "1", "3"] {
        out.push(shape("search", &[query, "--limit", limit]));
    }
    let rows = total(&["search", query]).to_string();
    out.push(shape("search", &[query, "--limit", &rows]));
    for kind in [
        "function", "symbol", "import", "section", "string", "comment", "tag",
    ] {
        out.push(shape("search", &[query, "--kind", kind]));
        out.push(shape(
            "search",
            &[query, "--kind", kind, "-i", "--raw-names"],
        ));
    }
    for arguments in [
        &["--kind", "function,symbol"][..],
        &["--kind", "function,symbol,import,section", "--raw-names"],
        &["--kind", "import, section,string"],
        &["--kind", "tag,function", "--limit", "2"],
        &["--kind", "symbol,import,section", "-i"],
        &["--kind", "string,comment"],
        &["--kind", "comment,tag"],
        &["--kind", "no_such_kind"],
        &["--kind", "function,no_such_kind"],
        &["-i"],
        &["-S"],
        &["-S", "--raw-names", "--kind", "symbol"],
        &["-i", "--raw-names"],
    ] {
        let mut rest = vec![query];
        rest.extend_from_slice(arguments);
        out.push(shape("search", &rest));
    }
}

/// `search` with case flags and regular expressions.
fn search_patterns(out: &mut Vec<Shape>) {
    for arguments in [
        &["MAIN", "-i"][..],
        &["Main", "-S"],
        &["PARSES", "-i", "--kind", "comment"],
        &["^_?m", "--regex"],
        &["^_?m", "--regex", "--raw-names", "--kind", "function"],
        &[
            "(?i)alloc|^hot",
            "--regex",
            "--kind",
            "function,tag,section",
        ],
        &["a.", "--regex", "--kind", "symbol,import,section"],
        &["", "--regex", "--limit", "4"],
    ] {
        out.push(shape("search", arguments));
    }
    out.push(failing("search", &["(", "--regex"]));
}

/// The argument list for the project of 2,000 functions: what the small
/// fixtures cannot show. Name filters with many hits (the index's trigram
/// path) and with special characters, kind lists on a target with
/// thousands of references, limits around the totals and around the page
/// size of the index reader, same-named functions.
fn large_shapes(case: &Case, probe: &Probe) -> Vec<Shape> {
    let mut out = Vec::new();
    let number = |n: usize| n.to_string();
    let total = |args: &[&str]| case.json(FACTS, args)["count"].as_u64().unwrap() as usize;

    out.push(shape("functions", &[]));
    for limit in [0, 1, 4096, probe.functions, probe.functions + 1] {
        out.push(shape("functions", &["--limit", &number(limit)]));
    }
    for pattern in ["", "_", "ma", "zz-no-such-name"]
        .iter()
        .chain(&case.patterns)
    {
        out.push(shape("functions", &["--name", pattern]));
    }
    let rows = total(&["functions", "--name", "_fn_alloc_1"]);
    for limit in [1, rows, rows + 1] {
        let limit = number(limit);
        out.push(shape(
            "functions",
            &["--name", "_fn_alloc_1", "--limit", &limit],
        ));
    }
    for arguments in [
        &["--name", "ALLOC", "-i", "--limit", "5"][..],
        &["--name", "alloc", "-S"],
        &["--name", "Alloc", "-S"],
        &["--name", "STRASSE", "-i"],
        &["--name", "NAÏVE", "-i"],
        &["--name", "(?i)MAIN|alloc_1\\d$", "--regex"],
        &["--name", "", "--regex", "--limit", "4097"],
        &["--name", "_Z", "--raw-names"],
    ] {
        out.push(shape("functions", arguments));
    }

    let kind = |n: usize| probe.kinds.get(n).cloned().unwrap_or_else(|| "call".into());
    let (k1, k2, k3) = (kind(0), kind(1), kind(2));
    let list2 = format!("{k1},{k2}");
    let list3 = format!("{k1}, {k2},{k3}");
    let twice = format!("{k1},{k1}");
    let to = format!("{:#x}", probe.targets[0]);
    out.push(shape("xrefs", &["--to", &to]));
    for kinds in [&k1, &k2, &list2, &list3, &twice] {
        out.push(shape("xrefs", &["--to", &to, "--kind", kinds]));
        out.push(shape("xrefs", &["--to", &to, "--exclude-kind", kinds]));
    }
    for arguments in [
        &["--kind", "no_such_kind"][..],
        &["--kind", ""],
        &["--kind", &list3, "--exclude-kind", &k2],
        &["--kind", &k1, "--exclude-kind", &k1],
        &["--kind", &list2, "--limit", "2"],
        &["--exclude-kind", &k2, "--limit", "2"],
        &["--exclude-kind", &k1, "--limit", "4097"],
    ] {
        let mut rest = vec!["--to", &to];
        rest.extend_from_slice(arguments);
        out.push(shape("xrefs", &rest));
    }
    let rows = total(&["xrefs", "--to", &to]);
    for limit in [0, 1, 4095, 4096, 4097, rows - 1, rows, rows + 1] {
        out.push(shape("xrefs", &["--to", &to, "--limit", &number(limit)]));
    }
    let rows = total(&["xrefs", "--to", &to, "--kind", &list2]);
    for limit in [rows - 1, rows, rows + 1] {
        let limit = number(limit);
        out.push(shape(
            "xrefs",
            &["--to", &to, "--kind", &list2, "--limit", &limit],
        ));
    }
    for site in [probe.sites[0], HOT + 3 * 0x40 + 4, HOT + 0x34, 0x100] {
        let from = format!("{site:#x}");
        out.push(shape("xrefs", &["--from", &from]));
        out.push(shape("xrefs", &["--from", &from, "--kind", &list2]));
        out.push(shape("xrefs", &["--from", &from, "--to", &to]));
    }

    out.push(shape("strings", &[]));
    for limit in [0, 1, probe.strings, probe.strings + 1] {
        out.push(shape("strings", &["--limit", &number(limit)]));
    }
    for arguments in [
        &["--class", "url"][..],
        &["--class", "path", "--limit", "3"],
        &["--class", "no_such_class"],
        &["--class", "format", "--min-len", "30"],
        &["--min-len", "40", "--limit", "7"],
        &["--name", "e"],
    ] {
        out.push(shape("strings", arguments));
    }

    for query in ["main", "", "parses", "hot"].iter().chain(&case.patterns) {
        out.push(shape("search", &[query]));
        out.push(shape("search", &[query, "--raw-names"]));
    }
    search_combinations("_fn_alloc_1", &total, &mut out);
    search_patterns(&mut out);
    out
}

/// Runs every shape of `case` with the index and with the facts, in text
/// and in JSON, and compares the outcomes. `workers` threads share the
/// shapes; the index must exist when there is more than one. Every shape
/// runs in JSON, every `text_every`-th one also in text.
fn assert_parity(case: &Case, workers: usize, text_every: usize) {
    let probe = probe(&case.dir);
    let shapes = match case.depth {
        Depth::Large => large_shapes(case, &probe),
        Depth::Full | Depth::Core => shapes(case, &probe),
    };
    assert!(
        shapes.len() >= 100,
        "{}: {} shapes",
        case.label,
        shapes.len()
    );
    let check = |(n, shape): (usize, &Shape)| {
        // JSON for every shape; text for every `text_every`-th one.
        for json in [true, false] {
            if !json && n % text_every != 0 {
                continue;
            }
            let facts = case.run(FACTS, json, &shape.args);
            let index = case.run(INDEX, json, &shape.args);
            let what = format!(
                "{}: {:?}{} prints other bytes from the index than from the facts",
                case.label,
                shape.args,
                if json { " (json)" } else { "" }
            );
            assert_same(&what, &facts, &index);
            assert_eq!(
                facts.code == Some(0),
                shape.succeeds,
                "{what}: {}",
                text(&facts.stderr)
            );
            // The unknown-kind warning of `search` is the only text a
            // successful run prints on stderr.
            let warns =
                shape.args[0] == "search" && shape.args.iter().any(|a| a.contains("no_such_kind"));
            if shape.succeeds {
                assert_eq!(!facts.stderr.is_empty(), warns, "{what}");
            }
        }
    };
    std::thread::scope(|scope| {
        let runs: Vec<_> = (0..workers)
            .map(|worker| {
                let (shapes, check) = (&shapes, &check);
                scope.spawn(move || {
                    shapes
                        .iter()
                        .enumerate()
                        .skip(worker)
                        .step_by(workers)
                        .for_each(check);
                })
            })
            .collect();
        for run in runs {
            if let Err(panic) = run.join() {
                std::panic::resume_unwind(panic);
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Guards: the two paths print the same bytes
// ---------------------------------------------------------------------------

#[test]
fn index_and_fact_paths_print_the_same_bytes() {
    let fixtures = [
        "arm64-symbolized",
        "arm64-stripped",
        "swift-sample",
        "objc-sample",
        "import-rich",
        "universal-hello",
    ];
    std::thread::scope(|scope| {
        let mut runs = Vec::new();
        for fixture in fixtures {
            runs.push(scope.spawn(move || {
                let mut case = fixture_case(fixture, &format!("parity-{fixture}"));
                // One fixture gets every combination, in text and in JSON.
                let full = fixture == "arm64-symbolized";
                if full {
                    case.depth = Depth::Full;
                }
                annotate_case(&case);
                assert_parity(&case, 1, if full { 2 } else { 4 });
            }));
        }
        runs.push(scope.spawn(|| {
            let case = elf_case("parity-elf");
            annotate_case(&case);
            assert_parity(&case, 1, 4);
        }));
        runs.push(scope.spawn(|| {
            let case = two_source_case("parity-two");
            case.annotate(&[
                "--function",
                "0x3000",
                "--comment",
                "parses the main header",
            ]);
            case.annotate(&["--function", "0x3000", "--tag", "hot_path"]);
            assert_parity(&case, 1, 1);
            // The case that separates the rules for the name of a call
            // site's function: of two names at one address the one of the
            // highest source is shown.
            let body = case.json(INDEX, &["xrefs", "--from", "0x1004"]);
            assert_eq!(body["xrefs"][0]["from_function"], "beta_two", "{body}");
            let body = case.json(INDEX, &["xrefs", "--from", "0x4004"]);
            assert_eq!(body["xrefs"][0]["from_function"], "only_first", "{body}");
            // The same rule for a call site that no function bound holds.
            for mode in [FACTS, INDEX] {
                let body = case.json(mode, &["xrefs", "--from", "0x1100"]);
                assert_eq!(body["xrefs"][0]["from_function"], "beta_two", "{body}");
            }
        }));
        for run in runs {
            if let Err(panic) = run.join() {
                std::panic::resume_unwind(panic);
            }
        }
    });
}

#[test]
fn synthetic_project_pages_and_filters_agree() {
    let case = synthetic_case("parity-synthetic");
    // The index exists before the first annotation, as after `analyze`:
    // the annotations patch it.
    damsel().arg("index").arg(case.project()).assert().success();
    annotate_case(&case);
    let probe = probe(&case.dir);
    assert!(probe.functions >= 2000, "{} functions", probe.functions);
    let references: usize = case.json(FACTS, &["xrefs", "--to", &format!("{HOT:#x}")])["count"]
        .as_u64()
        .unwrap() as usize;
    assert!(references > 4096, "the hot target spans index pages");
    assert_parity(&case, 4, 4);

    // A call site inside a function without a name: the name shown is the
    // one of the nearest named function below it, in both paths. (The
    // index also knows the containing function, which has no name.)
    let unnamed = HOT + 3 * 0x40;
    for mode in [FACTS, INDEX] {
        let body = case.json(mode, &["xrefs", "--from", &format!("{:#x}", unnamed + 4)]);
        assert_eq!(body["xrefs"][0]["from_function"], "_Fn_Alloc_2", "{body}");
        // Same-named functions order by the text of their object id.
        let body = case.json(mode, &["search", "dup_name", "--kind", "function"]);
        let ids: Vec<&str> = body["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            ["function:0x1000000", "function:0x900", "function:0x9000"],
            "{body}"
        );
        // A name is also found through its readable form: this text is in
        // the readable Swift name only.
        let body = case.json(
            mode,
            &["search", "SwiftSample.public", "--kind", "function"],
        );
        let names: Vec<&str> = body["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["_$s17DamselSwiftSample9publicAddyS2iF"], "{body}");
    }

    // An index built in one go from the annotated project agrees too.
    case.remove_index();
    for (args, json) in sample_shapes(&case) {
        assert_same(
            &format!("rebuilt index: {args:?} (json: {json})"),
            &case.run(FACTS, json, &args),
            &case.run(INDEX, json, &args),
        );
    }

    // Without a demangler the same project still agrees.
    let no_tool = Case {
        label: "synthetic-without-tool".to_string(),
        dir: case.dir.clone(),
        tools: empty_tools("parity-synthetic-no-tool"),
        patterns: Vec::new(),
        depth: Depth::Core,
    };
    for arguments in [
        &["search", "foo"][..],
        &["search", "bar", "--kind", "function,import"],
        &["search", "_Z"],
        &["functions", "--name", "_Z", "--limit", "5"],
    ] {
        for json in [false, true] {
            let args = strings(arguments);
            assert_same(
                &format!("without a demangler: {arguments:?}"),
                &no_tool.run(FACTS, json, &args),
                &no_tool.run(INDEX, json, &args),
            );
        }
    }
}

/// A limit equal to the number of rows leaves no row out: `truncated` is
/// false there and above, and true one below, from both sources.
#[test]
fn a_limit_equal_to_the_row_count_is_not_truncated() {
    let case = fixture_case("arm64-symbolized", "limit-edge");
    let probe = probe(&case.dir);
    let to = format!("{:#x}", probe.targets[0]);
    for mode in [FACTS, INDEX] {
        for arguments in [
            &["functions"][..],
            &["functions", "--name", "main"],
            &["xrefs", "--to", &to],
            &["strings"],
            &["search", "main"],
        ] {
            let rows = case.json(mode, arguments)["count"].as_u64().unwrap();
            assert!(rows >= 1, "{arguments:?} lists nothing");
            for (limit, truncated) in [(rows - 1, true), (rows, false), (rows + 1, false)] {
                let limit = limit.to_string();
                let mut limited = arguments.to_vec();
                limited.extend(["--limit", &limit]);
                let body = case.json(mode, &limited);
                assert_eq!(body["truncated"], truncated, "{mode:?} {limited:?}: {body}");
                assert_eq!(body["count"], rows, "{mode:?} {limited:?}: {body}");
            }
        }
    }
}

/// One run of each listing, in text and in JSON.
fn sample_shapes(case: &Case) -> Vec<(Vec<String>, bool)> {
    let probe = probe(&case.dir);
    let to = format!("{:#x}", probe.targets[0]);
    let from = format!("{:#x}", probe.sites[0]);
    let mut out = Vec::new();
    for arguments in [
        &["functions"][..],
        &["functions", "--name", "main"],
        &["functions", "--name", "MAIN", "-i", "--limit", "2"],
        &["xrefs", "--to", &to],
        &["xrefs", "--from", &from],
        &["strings"],
        &["strings", "--min-len", "4"],
        &["search", "main"],
        &["search", "e", "--raw-names", "--limit", "3"],
        &["search", "parses", "--kind", "comment,tag"],
    ] {
        for json in [false, true] {
            out.push((strings(arguments), json));
        }
    }
    out
}

/// Every sample run without the variable prints what the fact path
/// prints, exits 0 and leaves stderr empty. `prepare` puts the index into
/// the state under test before each run.
fn assert_auto_matches_facts(case: &Case, state: &str, prepare: &dyn Fn()) {
    for (args, json) in sample_shapes(case) {
        let facts = case.run(FACTS, json, &args);
        assert_eq!(facts.code, Some(0), "{args:?}: {}", text(&facts.stderr));
        prepare();
        let auto = case.run(AUTO, json, &args);
        assert_same(
            &format!("index {state}: {args:?} (json: {json})"),
            &facts,
            &auto,
        );
        assert!(auto.stderr.is_empty(), "index {state}: {args:?}");
    }
}

#[test]
fn a_missing_garbage_or_stale_index_changes_nothing() {
    let case = fixture_case("arm64-symbolized", "index-states");
    annotate_case(&case);
    let nav_file = case.nav_file();

    assert_auto_matches_facts(&case, "missing", &|| case.remove_index());
    assert_auto_matches_facts(&case, "garbage", &|| {
        case.remove_index();
        std::fs::write(
            &nav_file,
            b"this is not a database, it is a note\n".repeat(200),
        )
        .unwrap();
    });
    assert_auto_matches_facts(&case, "an empty file", &|| {
        case.remove_index();
        std::fs::write(&nav_file, b"").unwrap();
    });
    assert_auto_matches_facts(&case, "a directory", &|| {
        case.remove_index();
        std::fs::create_dir(&nav_file).unwrap();
    });

    // Stale: an index from before a rename, put back after it.
    case.remove_index();
    damsel().arg("index").arg(case.project()).assert().success();
    assert!(
        !case.dir.join("nav.db-wal").exists(),
        "a closed index is one file"
    );
    let old_index = std::fs::read(&nav_file).unwrap();
    let store = open_project(&case.dir);
    let second = format!("{:#x}", function_summaries(&store).unwrap()[1].address);
    drop(store);
    case.annotate(&["--function", &second, "--rename", "renamed_after_the_copy"]);
    assert_auto_matches_facts(&case, "stale", &|| {
        case.remove_index();
        std::fs::write(&nav_file, &old_index).unwrap();
    });
    case.remove_index();
    std::fs::write(&nav_file, &old_index).unwrap();
    let listed = case.run(AUTO, false, &strings(&["functions"]));
    assert!(
        text(&listed.stdout).contains("renamed_after_the_copy"),
        "the stale index was read: {}",
        text(&listed.stdout)
    );
}

#[test]
fn concurrent_first_listings_all_answer() {
    let case = synthetic_case("concurrent");
    let to = format!("{HOT:#x}");
    let commands: Vec<Vec<String>> = [
        &["functions", "--limit", "5"][..],
        &["xrefs", "--to", &to, "--limit", "5"],
        &["strings", "--limit", "5"],
        &["search", "dup_name"],
        &["functions", "--name", "alloc_1", "--limit", "3"],
        &[
            "xrefs",
            "--to",
            &to,
            "--kind",
            "call,branch",
            "--limit",
            "4",
        ],
        &["strings", "--class", "url", "--limit", "2"],
        &["search", "_imp_1", "--raw-names", "--limit", "4"],
    ]
    .iter()
    .map(|arguments| strings(arguments))
    .collect();
    let expected: Vec<Outcome> = commands
        .iter()
        .map(|args| case.run(FACTS, true, args))
        .collect();
    for outcome in &expected {
        assert_eq!(outcome.code, Some(0), "{}", text(&outcome.stderr));
    }

    for round in 0..3 {
        // No index: every process of the round finds it missing or being
        // built by another one.
        case.remove_index();
        let outcomes: Vec<Outcome> = std::thread::scope(|scope| {
            let runs: Vec<_> = commands
                .iter()
                .map(|args| {
                    let case = &case;
                    scope.spawn(move || case.run(AUTO, true, args))
                })
                .collect();
            runs.into_iter()
                .map(|run| run.join().expect("a listing thread"))
                .collect()
        });
        for ((got, args), expected) in outcomes.iter().zip(&commands).zip(&expected) {
            assert_same(&format!("round {round}: {args:?}"), expected, got);
            assert!(got.stderr.is_empty(), "round {round}: {args:?}");
        }
    }
}

// ---------------------------------------------------------------------------
// The listings read the index
// ---------------------------------------------------------------------------

/// Puts the `facts` table out of reach: it is renamed, and a table of the
/// same name with other columns takes its place, so the store still opens
/// and every fact read fails.
fn hide_facts(dir: &Path) {
    let conn = rusqlite::Connection::open(dir.join("project.db")).unwrap();
    conn.execute_batch(
        "ALTER TABLE facts RENAME TO facts_hidden;
         CREATE TABLE facts (hidden INTEGER);",
    )
    .unwrap();
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
}

fn count(body: &Value) -> u64 {
    body["count"]
        .as_u64()
        .unwrap_or_else(|| panic!("count: {body}"))
}

/// The totals the listings print are the totals the index holds.
fn assert_counts_match_index(case: &Case, when: &str) {
    let store = open_project(&case.dir);
    let (index, _) = nav::open(&store).expect("open index");
    let what = |args: &[&str]| format!("{} {when}: {args:?}", case.label);

    let args = ["functions"];
    let body = case.json(INDEX, &args);
    assert_eq!(
        count(&body),
        index.function_count(None).unwrap(),
        "{}",
        what(&args)
    );
    assert_eq!(
        body["functions"].as_array().unwrap().len() as u64,
        count(&body)
    );
    for pattern in ["ma", "main", "_", "alloc_1"] {
        let args = ["functions", "--name", pattern];
        assert_eq!(
            count(&case.json(INDEX, &args)),
            index.function_count(Some(pattern)).unwrap(),
            "{}",
            what(&args)
        );
    }

    let args = ["strings"];
    assert_eq!(
        count(&case.json(INDEX, &args)),
        index.string_count(None).unwrap(),
        "{}",
        what(&args)
    );
    for class in ["url", "path", "format", "selector_like"] {
        let args = ["strings", "--class", class, "--limit", "1"];
        assert_eq!(
            count(&case.json(INDEX, &args)),
            index.string_count(Some(class)).unwrap(),
            "{}",
            what(&args)
        );
    }

    // Every address some reference of the project targets.
    let mut targets: Vec<u64> = index
        .xrefs_from(0, u64::MAX, None, usize::MAX)
        .unwrap()
        .iter()
        .filter_map(|xref| xref.target.split_once(':').and_then(|(_, key)| hex(key)))
        .collect();
    targets.sort_unstable();
    targets.dedup();
    assert!(!targets.is_empty());
    // Of many targets a sample of about twenty, and the hot one.
    let step = targets.len().div_ceil(20);
    let mut sampled: Vec<u64> = targets.iter().copied().step_by(step).collect();
    if targets.contains(&HOT) {
        sampled.push(HOT);
    }
    for target in sampled {
        let to = format!("{target:#x}");
        let args = ["xrefs", "--to", &to, "--limit", "2"];
        let wanted = index
            .xrefs_to_count(&XrefTarget::Address(target), None)
            .unwrap();
        assert!(wanted > 0);
        assert_eq!(count(&case.json(INDEX, &args)), wanted, "{}", what(&args));
        let args = ["xrefs", "--to", &to, "--kind", "call"];
        assert_eq!(
            count(&case.json(INDEX, &args)),
            index
                .xrefs_to_count(&XrefTarget::Address(target), Some("call"))
                .unwrap(),
            "{}",
            what(&args)
        );
    }

    let name_kinds = "function,symbol,import,section";
    for query in ["ma", "main", "_", "alloc_1", "__TEXT"] {
        let args = ["search", query, "--raw-names", "--kind", name_kinds];
        assert_eq!(
            count(&case.json(INDEX, &args)),
            index.search_names(query, None, usize::MAX).unwrap().len() as u64,
            "{}",
            what(&args)
        );
        for (kind, name) in [
            (NameKind::Function, "function"),
            (NameKind::Symbol, "symbol"),
            (NameKind::Import, "import"),
            (NameKind::Section, "section"),
        ] {
            let args = ["search", query, "--raw-names", "--kind", name];
            assert_eq!(
                count(&case.json(INDEX, &args)),
                index
                    .search_names(query, Some(kind), usize::MAX)
                    .unwrap()
                    .len() as u64,
                "{}",
                what(&args)
            );
        }
    }
}

#[test]
fn listing_counts_match_nav() {
    let fixture = fixture_case("arm64-symbolized", "counts-fixture");
    let import_rich = fixture_case("import-rich", "counts-import-rich");
    let synthetic = synthetic_case("counts-synthetic");
    for case in [&fixture, &import_rich, &synthetic] {
        assert_counts_match_index(case, "with the facts");
        hide_facts(&case.dir);
        assert_counts_match_index(case, "without the facts table");
    }
}

#[test]
fn listings_answer_without_the_facts_table() {
    let fixture = fixture_case("arm64-symbolized", "no-facts-fixture");
    annotate_case(&fixture);
    let synthetic = synthetic_case("no-facts-synthetic");
    annotate_case(&synthetic);

    for case in [&fixture, &synthetic] {
        let probe = probe(&case.dir);
        let to = format!("{:#x}", probe.targets[0]);
        let from = format!("{:#x}", probe.sites[0]);
        let class = probe.classes.first().cloned().unwrap_or("url".to_string());
        let mut runs: Vec<(Vec<String>, bool)> = Vec::new();
        for arguments in [
            &["functions"][..],
            &["functions", "--limit", "3"],
            &["functions", "--name", "main"],
            &["functions", "--name", "a"],
            &["functions", "--name", "MAIN", "-i"],
            &["functions", "--name", "^_", "--regex", "--limit", "2"],
            &["xrefs", "--to", &to],
            &["xrefs", "--to", &to, "--kind", "call,data", "--limit", "3"],
            &["xrefs", "--to", &to, "--exclude-kind", "data"],
            &["xrefs", "--from", &from],
            &["xrefs", "--from", &from, "--to", &to],
            &["strings", "--class", &class],
            &["strings", "--limit", "2"],
            &["search", "main", "--raw-names"],
            &["search", "main"],
            &["search", "e", "--limit", "5"],
            &["search", "parses", "--kind", "comment"],
            &["search", "MAIN", "-i", "--kind", "function,string,tag"],
        ] {
            for json in [false, true] {
                runs.push((strings(arguments), json));
            }
        }
        let before: Vec<Outcome> = runs
            .iter()
            .map(|(args, json)| case.run(INDEX, *json, args))
            .collect();
        for ((args, _), outcome) in runs.iter().zip(&before) {
            assert_eq!(outcome.code, Some(0), "{args:?}: {}", text(&outcome.stderr));
            assert!(!outcome.stdout.is_empty(), "{args:?}");
        }

        hide_facts(&case.dir);
        for ((args, json), before) in runs.iter().zip(&before) {
            let after = case.run(INDEX, *json, args);
            assert_same(
                &format!(
                    "{}: {args:?} (json: {json}) read the facts table",
                    case.label
                ),
                before,
                &after,
            );
        }
        // The fact path does read it: `off` is honoured.
        for args in [
            &["functions"][..],
            &["xrefs", "--to", &to],
            &["strings"],
            &["search", "main"],
        ] {
            let out = case.run(FACTS, true, &strings(args));
            assert_eq!(out.code, Some(1), "{args:?} with {VARIABLE}=off");
            assert_eq!(out.error_code(), "store_error", "{args:?}");
            assert!(out.stdout.is_empty(), "{args:?}");
        }
    }
}

#[test]
fn a_listing_builds_a_missing_index() {
    let case = fixture_case("arm64-symbolized", "builds-index");
    for args in [
        &["functions"][..],
        &["xrefs", "--to", "0x100000460"],
        &["strings"],
        &["search", "main"],
    ] {
        case.remove_index();
        let out = case.run(AUTO, false, &strings(args));
        assert_eq!(out.code, Some(0), "{args:?}");
        assert!(out.stderr.is_empty(), "{args:?}: {}", text(&out.stderr));
        assert!(
            case.nav_file().is_file(),
            "{args:?} left the project without an index"
        );
    }
    // `off` builds nothing.
    case.remove_index();
    let out = case.run(FACTS, false, &strings(&["functions"]));
    assert_eq!(out.code, Some(0));
    assert!(!case.nav_file().exists());
}

// ---------------------------------------------------------------------------
// The variable and index failures
// ---------------------------------------------------------------------------

fn each_listing(to: &str) -> Vec<Vec<String>> {
    vec![
        strings(&["functions"]),
        strings(&["xrefs", "--to", to]),
        strings(&["strings"]),
        strings(&["search", "main"]),
    ]
}

#[test]
fn require_mode_reports_an_unusable_index() {
    let case = fixture_case("arm64-symbolized", "require-mode");
    let listings = each_listing("0x100000460");

    // A value the variable does not know is an argument error, as a bad
    // `--regex` pattern is: code `invalid_args`, exit 1, nothing on stdout.
    for args in &listings {
        for value in ["sometimes", "on", "0"] {
            let out = case.run(Some(value), true, args);
            assert_eq!(out.code, Some(1), "{args:?} with {VARIABLE}={value}");
            assert_eq!(out.error_code(), "invalid_args", "{args:?}");
            assert!(
                text(&out.stderr).contains(VARIABLE),
                "{}",
                text(&out.stderr)
            );
            assert!(out.stdout.is_empty(), "{args:?}");
        }
        let out = case.run(Some("sometimes"), false, args);
        assert_eq!(out.code, Some(1), "{args:?}");
        assert!(
            text(&out.stderr).starts_with("error [invalid_args]: "),
            "{}",
            text(&out.stderr)
        );
    }

    // The three values it knows, and the empty one, all answer.
    for args in &listings {
        let facts = case.run(FACTS, true, args);
        assert_eq!(facts.code, Some(0), "{args:?}");
        for value in ["auto", "require", ""] {
            let out = case.run(Some(value), true, args);
            assert_same(&format!("{args:?} with {VARIABLE}={value:?}"), &facts, &out);
        }
    }

    // An index that cannot be opened: `require` reports it, the default
    // answers from the facts.
    case.remove_index();
    std::fs::create_dir(case.nav_file()).unwrap();
    for args in &listings {
        let facts = case.run(FACTS, true, args);
        let required = case.run(INDEX, true, args);
        assert_eq!(required.code, Some(1), "{args:?} with a directory as index");
        assert_eq!(required.error_code(), "store_error", "{args:?}");
        assert!(required.stdout.is_empty(), "{args:?}");
        let auto = case.run(AUTO, true, args);
        assert_same(
            &format!("{args:?} with a directory as index"),
            &facts,
            &auto,
        );
        assert!(auto.stderr.is_empty(), "{args:?}");
        let explicit = case.run(Some("auto"), true, args);
        assert_same(&format!("{args:?} with auto"), &facts, &explicit);
    }
    assert!(case.nav_file().is_dir(), "the directory is left alone");
}

/// Overwrites the root page of every table and index of `nav.db` except
/// the page of the schema and the table the freshness check reads, or
/// only those of the objects whose name starts with `prefix`.
fn damage_index(nav_file: &Path, prefix: Option<&str>) -> usize {
    let (page_size, roots) = {
        let conn = rusqlite::Connection::open(nav_file).unwrap();
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
        let page_size: i64 = conn
            .query_row("PRAGMA page_size", [], |row| row.get(0))
            .unwrap();
        let mut statement = conn
            .prepare("SELECT name, rootpage FROM sqlite_master WHERE rootpage > 1")
            .unwrap();
        let roots: Vec<(String, i64)> = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        (page_size as usize, roots)
    };
    let mut bytes = std::fs::read(nav_file).unwrap();
    let mut damaged = 0;
    for (name, root) in roots {
        let wanted = match prefix {
            Some(prefix) => name.starts_with(prefix),
            None => !name.contains("nav_meta"),
        };
        if !wanted {
            continue;
        }
        let start = (root as usize - 1) * page_size;
        bytes[start..start + page_size].fill(0xff);
        damaged += 1;
    }
    std::fs::write(nav_file, bytes).unwrap();
    damaged
}

#[test]
fn index_damage_outside_the_freshness_check_falls_back() {
    let case = synthetic_case("damaged-pages");
    annotate_case(&case);
    let to = format!("{HOT:#x}");
    let from = format!("{:#x}", HOT + 0x18);
    let mut runs: Vec<(Vec<String>, bool)> = Vec::new();
    for arguments in [
        &["functions", "--limit", "5"][..],
        &["functions", "--name", "alloc_1"],
        &["functions", "--name", "ALLOC_1", "-i", "--limit", "5"],
        &["xrefs", "--to", &to, "--limit", "5"],
        &[
            "xrefs",
            "--to",
            &to,
            "--kind",
            "call,branch",
            "--limit",
            "5",
        ],
        &["xrefs", "--from", &from],
        &["strings", "--limit", "5"],
        &["strings", "--class", "url", "--min-len", "10"],
        &["search", "dup_name"],
        &["search", "alloc_1", "--raw-names", "--limit", "5"],
        &[
            "search", "ALLOC_1", "-i", "--kind", "function", "--limit", "5",
        ],
        &["search", "parses", "--kind", "comment"],
    ] {
        for json in [false, true] {
            runs.push((strings(arguments), json));
        }
    }
    let expected: Vec<Outcome> = runs
        .iter()
        .map(|(args, json)| case.run(FACTS, *json, args))
        .collect();

    // A good index, kept to start each round from.
    case.remove_index();
    damsel().arg("index").arg(case.project()).assert().success();
    let good = std::fs::read(case.nav_file()).unwrap();

    assert!(damage_index(&case.nav_file(), None) >= 6);
    for ((args, json), expected) in runs.iter().zip(&expected) {
        assert_eq!(expected.code, Some(0), "{args:?}");
        // The damage is real: the index cannot answer, and the freshness
        // check does not see it.
        let required = case.run(INDEX, *json, args);
        assert_eq!(
            required.code,
            Some(1),
            "{args:?} answered from a damaged index: {}",
            text(&required.stdout)
        );
        assert!(required.stdout.is_empty(), "{args:?}");
        let auto = case.run(AUTO, *json, args);
        assert_same(
            &format!("damaged index: {args:?} (json: {json})"),
            expected,
            &auto,
        );
        assert!(auto.stderr.is_empty(), "{args:?}");
    }

    // Only the function table is damaged: the references are read from
    // the index before the names of their functions fail. The output is
    // the fact path's, whole, once.
    std::fs::write(case.nav_file(), &good).unwrap();
    assert!(damage_index(&case.nav_file(), Some("nav_function")) >= 1);
    for (args, json) in &runs {
        if args[0] != "xrefs" {
            continue;
        }
        let facts = case.run(FACTS, *json, args);
        let auto = case.run(AUTO, *json, args);
        assert_same(
            &format!("damaged function table: {args:?} (json: {json})"),
            &facts,
            &auto,
        );
    }
    let json_rows = case.run(
        INDEX,
        true,
        &strings(&["xrefs", "--to", &to, "--limit", "5"]),
    );
    assert_eq!(
        json_rows.code,
        Some(1),
        "the names of the functions come from the damaged table"
    );
}

// ---------------------------------------------------------------------------
// `search` without the string kind does not load the target binary
// ---------------------------------------------------------------------------

#[test]
fn search_without_strings_does_not_load_the_target() {
    let case = fixture_case("arm64-symbolized", "probe");
    let target = case.dir.with_file_name("arm64-symbolized");
    let searchable = |mode: Option<&str>, extra: &[&str]| {
        let mut args = vec!["search", "main"];
        args.extend_from_slice(extra);
        case.json(mode, &args)["strings_searchable"]
            .as_bool()
            .expect("strings_searchable")
    };
    let names_only = ["--kind", "function,symbol,import,section"];

    for mode in [FACTS, INDEX, AUTO] {
        // The intact binary: searchable, whichever kinds are asked for.
        assert!(searchable(mode, &[]), "{mode:?}");
        assert!(searchable(mode, &names_only), "{mode:?}");
    }

    // The file is there and starts like a Mach-O, but no longer parses.
    // With the string kind the binary is loaded and the answer is no.
    // Without it the binary is not loaded: the answer comes from the
    // first bytes of the file. This is the one case where the value
    // differs from the one a full load gives.
    let intact = std::fs::read(&target).unwrap();
    let mut broken = intact[..4].to_vec();
    broken.extend_from_slice(&[0xff; 60]);
    std::fs::write(&target, &broken).unwrap();
    for mode in [FACTS, INDEX, AUTO] {
        assert!(!searchable(mode, &[]), "{mode:?}");
        assert!(
            !searchable(mode, &["--kind", "function,string"]),
            "{mode:?}"
        );
        assert!(
            searchable(mode, &names_only),
            "{mode:?}: the target binary was loaded for a search without strings"
        );
        assert!(searchable(mode, &["--kind", "comment"]), "{mode:?}");
    }

    // Not a Mach-O at all, and no file: not searchable.
    std::fs::write(&target, b"\x7fELF and nothing else").unwrap();
    for mode in [FACTS, INDEX] {
        assert!(!searchable(mode, &names_only), "{mode:?}");
        assert!(!searchable(mode, &[]), "{mode:?}");
    }
    std::fs::remove_file(&target).unwrap();
    for mode in [FACTS, INDEX] {
        assert!(!searchable(mode, &names_only), "{mode:?}");
        assert!(!searchable(mode, &[]), "{mode:?}");
    }

    // The rows of a search without strings do not depend on the binary.
    std::fs::write(&target, &intact).unwrap();
    let with_binary = case.run(
        INDEX,
        true,
        &strings(&["search", "main", "--kind", "function"]),
    );
    std::fs::write(&target, &broken).unwrap();
    let without = case.run(
        INDEX,
        true,
        &strings(&["search", "main", "--kind", "function"]),
    );
    assert_same("search --kind function", &with_binary, &without);
}
