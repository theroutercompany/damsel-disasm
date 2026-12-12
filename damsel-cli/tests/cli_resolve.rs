//! The location resolver and the commands on top of it (`resolve`, `at`,
//! `inspect`), through the real binary on checked-in fixtures: every
//! expression form on Mach-O and on ELF, with the navigation index and
//! without it, the error details, and agreement with the server route.

use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, Confidence, Create,
    FactKind, FactProvenance, ObjectId, ProjectId, SourceRecord, TypedStore, open_store,
};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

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
            "damsel-cli-resolve-{tag}-{}-{}",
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

/// What one run of the binary gave.
#[derive(Debug, PartialEq, Eq)]
struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Run {
    fn json(&self) -> Value {
        assert_eq!(self.code, Some(0), "{self:?}");
        serde_json::from_str(&self.stdout).unwrap_or_else(|error| panic!("{error}: {self:?}"))
    }

    /// The error envelope on stderr of a failed `--format json` run.
    fn error(&self) -> Value {
        assert_eq!(self.code, Some(1), "{self:?}");
        assert!(self.stdout.is_empty(), "{self:?}");
        let envelope: Value =
            serde_json::from_str(&self.stderr).unwrap_or_else(|error| panic!("{error}: {self:?}"));
        assert_eq!(envelope["command"], "error", "{self:?}");
        envelope["data"].clone()
    }
}

fn run(args: &[&str]) -> Run {
    let output = Command::new(BIN)
        .args(args)
        .env_remove("DAMSEL_ACTOR")
        .output()
        .expect("run damsel-cli");
    Run {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(output.stderr).expect("stderr is UTF-8"),
    }
}

/// An analyzed copy of a binary in its own scratch directory.
struct Project {
    _scratch: Scratch,
    /// What the commands take: the analyzed file, or a project directory.
    arg: String,
    dir: PathBuf,
}

impl Project {
    fn fixture(name: &str) -> Self {
        let bytes = std::fs::read(repo_root().join("fixtures/bin").join(name)).expect("fixture");
        Self::of_bytes(name, &bytes)
    }

    fn of_bytes(name: &str, bytes: &[u8]) -> Self {
        let scratch = Scratch::new(name);
        let target = scratch.0.join(name);
        std::fs::write(&target, bytes).expect("write target");
        let analyzed = run(&["analyze", &target.display().to_string()]);
        assert_eq!(analyzed.code, Some(0), "{analyzed:?}");
        Self {
            dir: PathBuf::from(format!("{}.damsel", target.display())),
            arg: target.display().to_string(),
            _scratch: scratch,
        }
    }

    /// `damsel <command> <project> <rest>`, as text.
    fn text(&self, command: &str, rest: &[&str]) -> Run {
        let mut args = vec![command, self.arg.as_str()];
        args.extend_from_slice(rest);
        run(&args)
    }

    /// `damsel --format json <command> <project> <rest>`.
    fn json(&self, command: &str, rest: &[&str]) -> Run {
        let mut args = vec!["--format", "json", command, self.arg.as_str()];
        args.extend_from_slice(rest);
        run(&args)
    }

    fn rename(&self, function: &str, name: &str) {
        let renamed = self.text("annotate", &["--function", function, "--rename", name]);
        assert_eq!(renamed.code, Some(0), "{renamed:?}");
    }

    fn index_file(&self) -> PathBuf {
        self.dir.join("nav.db")
    }

    fn remove_index(&self) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(self.dir.join(format!("nav.db{suffix}")));
        }
        assert!(!self.index_file().exists());
    }
}

/// `arm64-symbolized` with three renames: `_helper` (0x1000004a0) is
/// `entry_helper`, `_exported_sum` (0x100000460) is `sub_1000004b8` (the
/// printed spelling of another address) and `_main` (0x1000004b8) is
/// `deadbeef` (a name made of hex digits).
fn renamed_macho() -> Project {
    let project = Project::fixture("arm64-symbolized");
    project.rename("_helper", "entry_helper");
    project.rename("_exported_sum", "sub_1000004b8");
    project.rename("_main", "deadbeef");
    project
}

/// `elf-x86_64-sample` with `sum_to` (0x2012d0) renamed to `total`.
fn renamed_elf() -> Project {
    let project = Project::fixture("elf-x86_64-sample");
    project.rename("sum_to", "total");
    project
}

/// One expected answer of `resolve`.
struct Row {
    expr: &'static str,
    form: &'static str,
    /// `None` for an import.
    address: Option<&'static str>,
    kind: &'static str,
    /// Start, symbol name, rename, offset.
    function: Option<(
        &'static str,
        Option<&'static str>,
        Option<&'static str>,
        &'static str,
    )>,
    section: Option<&'static str>,
}

const fn row(
    expr: &'static str,
    form: &'static str,
    address: &'static str,
    kind: &'static str,
    function: Option<(
        &'static str,
        Option<&'static str>,
        Option<&'static str>,
        &'static str,
    )>,
    section: Option<&'static str>,
) -> Row {
    Row {
        expr,
        form,
        address: Some(address),
        kind,
        function,
        section,
    }
}

const fn import(expr: &'static str) -> Row {
    Row {
        expr,
        form: "import",
        address: None,
        kind: "import",
        function: None,
        section: None,
    }
}

const TEXT: Option<&str> = Some("__TEXT:__text");
const MAIN: Option<(&str, Option<&str>, Option<&str>, &str)> =
    Some(("0x1000004b8", Some("_main"), None, "0x0"));
const HELPER: Option<(&str, Option<&str>, Option<&str>, &str)> =
    Some(("0x1000004a0", Some("_helper"), None, "0x0"));

/// `arm64-symbolized`: `_exported_sum` 0x100000460, `_helper` 0x1000004a0,
/// `_main` 0x1000004b8; `__TEXT:__text` is 0x100000460-0x1000004f4 and
/// `__TEXT:__cstring` starts at 0x100000500.
const MACHO_ROWS: &[Row] = &[
    row("0x1000004b8", "hex", "0x1000004b8", "function", MAIN, TEXT),
    row("0X1000004B8", "hex", "0x1000004b8", "function", MAIN, TEXT),
    row(
        "1000004b8h",
        "hex_suffix",
        "0x1000004b8",
        "function",
        MAIN,
        TEXT,
    ),
    row(
        "4294968504",
        "decimal",
        "0x1000004b8",
        "function",
        MAIN,
        TEXT,
    ),
    row("_main", "name", "0x1000004b8", "function", MAIN, TEXT),
    row(
        "_main+0x10",
        "name",
        "0x1000004c8",
        "in_function",
        Some(("0x1000004b8", Some("_main"), None, "0x10")),
        TEXT,
    ),
    row(
        " _main + 16 ",
        "name",
        "0x1000004c8",
        "in_function",
        Some(("0x1000004b8", Some("_main"), None, "0x10")),
        TEXT,
    ),
    row(
        "_main+10h",
        "name",
        "0x1000004c8",
        "in_function",
        Some(("0x1000004b8", Some("_main"), None, "0x10")),
        TEXT,
    ),
    row(
        "_main-4",
        "name",
        "0x1000004b4",
        "in_function",
        Some(("0x1000004a0", Some("_helper"), None, "0x14")),
        TEXT,
    ),
    row(
        "sub_1000004a0",
        "sub",
        "0x1000004a0",
        "function",
        HELPER,
        TEXT,
    ),
    row(
        "sub_1000004a0+4",
        "sub",
        "0x1000004a4",
        "in_function",
        Some(("0x1000004a0", Some("_helper"), None, "0x4")),
        TEXT,
    ),
    row(
        "__TEXT:__text:0x40",
        "section",
        "0x1000004a0",
        "function",
        HELPER,
        TEXT,
    ),
    row(
        "__TEXT,__text:0x40",
        "section",
        "0x1000004a0",
        "function",
        HELPER,
        TEXT,
    ),
    row(
        "__text:0x40",
        "section",
        "0x1000004a0",
        "function",
        HELPER,
        TEXT,
    ),
    row(
        "__text:64",
        "section",
        "0x1000004a0",
        "function",
        HELPER,
        TEXT,
    ),
    row(
        "__text:0x40+4",
        "section",
        "0x1000004a4",
        "in_function",
        Some(("0x1000004a0", Some("_helper"), None, "0x4")),
        TEXT,
    ),
    row(
        "__cstring:0",
        "section",
        "0x100000500",
        "section",
        None,
        Some("__TEXT:__cstring"),
    ),
    // In `__TEXT:__stubs`, after the last function's section.
    row(
        "0x1000004f4",
        "hex",
        "0x1000004f4",
        "section",
        None,
        Some("__TEXT:__stubs"),
    ),
    row("0x0", "hex", "0x0", "unmapped", None, None),
    import("import:_puts"),
];

/// The renames of [`renamed_macho`].
const RENAMED_MACHO_ROWS: &[Row] = &[
    row(
        "entry_helper",
        "name",
        "0x1000004a0",
        "function",
        Some(("0x1000004a0", Some("_helper"), Some("entry_helper"), "0x0")),
        TEXT,
    ),
    row(
        "entry_helper+4",
        "name",
        "0x1000004a4",
        "in_function",
        Some(("0x1000004a0", Some("_helper"), Some("entry_helper"), "0x4")),
        TEXT,
    ),
    // The symbol name of a renamed function still resolves.
    row(
        "_helper",
        "name",
        "0x1000004a0",
        "function",
        Some(("0x1000004a0", Some("_helper"), Some("entry_helper"), "0x0")),
        TEXT,
    ),
    // A real name spelled `sub_<hex>` wins over the address it spells.
    row(
        "sub_1000004b8",
        "name",
        "0x100000460",
        "function",
        Some((
            "0x100000460",
            Some("_exported_sum"),
            Some("sub_1000004b8"),
            "0x0",
        )),
        TEXT,
    ),
    // A name made of hex digits is a name.
    row(
        "deadbeef",
        "name",
        "0x1000004b8",
        "function",
        Some(("0x1000004b8", Some("_main"), Some("deadbeef"), "0x0")),
        TEXT,
    ),
    row(
        "deadbeef+0x10",
        "name",
        "0x1000004c8",
        "in_function",
        Some(("0x1000004b8", Some("_main"), Some("deadbeef"), "0x10")),
        TEXT,
    ),
];

/// `objc-sample`: names with a leading hyphen, spaces and colons, and a
/// data symbol.
const OBJC_ROWS: &[Row] = &[
    row(
        "-[Speaker init]",
        "name",
        "0x100000ad4",
        "function",
        Some(("0x100000ad4", Some("-[Speaker init]"), None, "0x0")),
        TEXT,
    ),
    row(
        "-[Speaker setTitle:]+4",
        "name",
        "0x100000bdc",
        "in_function",
        Some(("0x100000bd8", Some("-[Speaker setTitle:]"), None, "0x4")),
        TEXT,
    ),
    row(
        "+[Speaker speakerKind]",
        "name",
        "0x100000ab8",
        "function",
        Some(("0x100000ab8", Some("+[Speaker speakerKind]"), None, "0x0")),
        TEXT,
    ),
    row(
        "_OBJC_CLASS_$_Greeter",
        "name",
        "0x1000086a0",
        "symbol",
        None,
        Some("__DATA:__objc_data"),
    ),
    import("import:_NSLog"),
];

const ELF_TEXT: Option<&str> = Some(".text");
const SUM_TO: Option<(&str, Option<&str>, Option<&str>, &str)> =
    Some(("0x2012d0", Some("sum_to"), None, "0x0"));

/// `elf-x86_64-sample`: `add_bias` 0x2012c0 (size 4), `sum_to` 0x2012d0
/// (size 45); `.text` is 0x2012c0-0x2013dd.
const ELF_ROWS: &[Row] = &[
    row("0x2012d0", "hex", "0x2012d0", "function", SUM_TO, ELF_TEXT),
    row("0X2012D0", "hex", "0x2012d0", "function", SUM_TO, ELF_TEXT),
    row(
        "2012d0h",
        "hex_suffix",
        "0x2012d0",
        "function",
        SUM_TO,
        ELF_TEXT,
    ),
    row(
        "2101968", "decimal", "0x2012d0", "function", SUM_TO, ELF_TEXT,
    ),
    row("sum_to", "name", "0x2012d0", "function", SUM_TO, ELF_TEXT),
    row(
        "sum_to+0x10",
        "name",
        "0x2012e0",
        "in_function",
        Some(("0x2012d0", Some("sum_to"), None, "0x10")),
        ELF_TEXT,
    ),
    // Past the 4 bytes of `add_bias` and before `sum_to`: in no function.
    row("sum_to-4", "name", "0x2012cc", "section", None, ELF_TEXT),
    row(
        "sub_2012d0",
        "sub",
        "0x2012d0",
        "function",
        SUM_TO,
        ELF_TEXT,
    ),
    row(
        ".text:0x10",
        "section",
        "0x2012d0",
        "function",
        SUM_TO,
        ELF_TEXT,
    ),
    row("0x0", "hex", "0x0", "unmapped", None, None),
];

const RENAMED_ELF_ROWS: &[Row] = &[
    row(
        "total",
        "name",
        "0x2012d0",
        "function",
        Some(("0x2012d0", Some("sum_to"), Some("total"), "0x0")),
        ELF_TEXT,
    ),
    row(
        "sum_to",
        "name",
        "0x2012d0",
        "function",
        Some(("0x2012d0", Some("sum_to"), Some("total"), "0x0")),
        ELF_TEXT,
    ),
    row(
        "total+0x10",
        "name",
        "0x2012e0",
        "in_function",
        Some(("0x2012d0", Some("sum_to"), Some("total"), "0x10")),
        ELF_TEXT,
    ),
];

/// The synthetic ELF shared object: `exported_func` at 0xe8 and the
/// import `malloc`.
const ELF_SHARED_ROWS: &[Row] = &[
    row(
        "exported_func+4",
        "name",
        "0xec",
        "in_function",
        Some(("0xe8", Some("exported_func"), None, "0x4")),
        ELF_TEXT,
    ),
    import("import:malloc"),
];

/// Every table with its project.
fn tables() -> Vec<(&'static str, Project, &'static [Row])> {
    vec![
        (
            "arm64-symbolized",
            Project::fixture("arm64-symbolized"),
            MACHO_ROWS,
        ),
        (
            "arm64-symbolized, renamed",
            renamed_macho(),
            RENAMED_MACHO_ROWS,
        ),
        ("objc-sample", Project::fixture("objc-sample"), OBJC_ROWS),
        (
            "elf-x86_64-sample",
            Project::fixture("elf-x86_64-sample"),
            ELF_ROWS,
        ),
        (
            "elf-x86_64-sample, renamed",
            renamed_elf(),
            RENAMED_ELF_ROWS,
        ),
        (
            "elf shared object",
            Project::of_bytes("libfake.so.1", &damsel_elf::synth::shared_object()),
            ELF_SHARED_ROWS,
        ),
    ]
}

fn check_row(label: &str, project: &Project, row: &Row) {
    let context = format!("{label}: `{}`", row.expr);
    let answer = project.json("resolve", &[row.expr]).json();
    assert_eq!(answer["command"], "resolve", "{context}: {answer}");
    assert_eq!(answer["expr"], row.expr.trim(), "{context}: {answer}");
    assert_eq!(answer["form"], row.form, "{context}: {answer}");
    assert_eq!(answer["address"], json!(row.address), "{context}: {answer}");
    assert_eq!(answer["kind"], row.kind, "{context}: {answer}");
    match row.function {
        Some((address, name, rename, offset)) => assert_eq!(
            answer["function"],
            json!({
                "address": address,
                "name": name,
                "rename": rename,
                "offset": offset,
                "source": 1,
            }),
            "{context}: {answer}"
        ),
        None => assert!(answer["function"].is_null(), "{context}: {answer}"),
    }
    assert_eq!(answer["section"], json!(row.section), "{context}: {answer}");
    if row.kind == "import" {
        assert_eq!(
            answer["import"]["name"],
            row.expr.strip_prefix("import:").expect("import row"),
            "{context}: {answer}"
        );
        assert!(
            answer["import"]["library"].is_string(),
            "{context}: {answer}"
        );
    } else {
        assert!(answer["import"].is_null(), "{context}: {answer}");
    }
}

/// Every expression form resolves to the expected place on Mach-O and on
/// ELF, with the navigation index and after it is deleted.
#[test]
fn resolver_table() {
    for (label, project, rows) in tables() {
        assert!(
            project.index_file().exists(),
            "{label}: analyze builds the index"
        );
        for row in rows {
            check_row(label, &project, row);
        }
        project.remove_index();
        for row in rows {
            check_row(&format!("{label}, no index"), &project, row);
        }
        assert!(!project.index_file().exists(), "{label}: no index is built");
    }

    // A name made of hex digits that no function has is not an address.
    let macho = Project::fixture("arm64-symbolized");
    for expr in ["add", "deadbeef", "face", "cafeh", "each"] {
        let error = macho.json("resolve", &[expr]).error();
        assert_eq!(error["code"], "symbol_not_found", "{expr}: {error}");
    }
}

/// The commands print the same bytes whether they read the navigation
/// index or the facts.
#[test]
fn index_and_fact_answers_are_the_same_bytes() {
    let mut cases: Vec<(&str, Project, Vec<Vec<&str>>)> = Vec::new();
    for (label, project, rows) in tables() {
        let mut commands: Vec<Vec<&str>> =
            rows.iter().map(|row| vec!["resolve", row.expr]).collect();
        commands.extend(
            rows.iter()
                .filter(|row| row.address.is_some())
                .map(|row| vec!["at", row.expr]),
        );
        commands.extend(
            rows.iter()
                .filter(|row| row.function.is_some())
                .map(|row| vec!["inspect", row.expr]),
        );
        // Failures too.
        commands.push(vec!["resolve", "_mian"]);
        commands.push(vec!["resolve", "no_such_name_anywhere"]);
        commands.push(vec!["inspect", "0x0"]);
        commands.push(vec!["resolve", "nosection:4"]);
        cases.push((label, project, commands));
    }
    let strings = Project::fixture("import-rich");
    cases.push((
        "import-rich",
        strings,
        vec![
            vec!["inspect", "_main"],
            vec!["inspect", "_decorate", "--limit", "1"],
            vec!["at", "0x1000005e3"],
            vec!["at", "0x1000005e5"],
        ],
    ));

    for (label, project, commands) in &cases {
        let both = |project: &Project| -> Vec<(Run, Run)> {
            commands
                .iter()
                .map(|command| {
                    (
                        project.text(command[0], &command[1..]),
                        project.json(command[0], &command[1..]),
                    )
                })
                .collect()
        };
        let indexed = both(project);
        project.remove_index();
        let from_facts = both(project);
        for ((command, indexed), from_facts) in commands.iter().zip(&indexed).zip(&from_facts) {
            assert_eq!(indexed, from_facts, "{label}: {command:?}");
            assert!(
                matches!(indexed.0.code, Some(0 | 1)),
                "{label}: {command:?}: {indexed:?}"
            );
        }
    }
}

/// A missing index is never built by the three commands, and never an
/// error.
#[test]
fn resolve_never_creates_the_index() {
    let project = Project::fixture("arm64-symbolized");
    project.remove_index();
    for command in [
        vec!["resolve", "_main+4"],
        vec!["at", "0x1000004b8"],
        vec!["inspect", "_main"],
    ] {
        let done = project.text(command[0], &command[1..]);
        assert_eq!(done.code, Some(0), "{command:?}: {done:?}");
        assert!(!project.index_file().exists(), "{command:?} built an index");
    }
    // A file that is no index is left alone and not an error either.
    std::fs::write(project.index_file(), b"not a database").expect("write");
    let done = project.json("resolve", &["_main"]).json();
    assert_eq!(done["address"], "0x1000004b8");
    assert_eq!(
        std::fs::read(project.index_file()).expect("read"),
        b"not a database"
    );
}

#[test]
fn resolve_json() {
    let project = Project::fixture("arm64-symbolized");
    assert_eq!(
        project.json("resolve", &["_main+0x4"]).json(),
        json!({
            "command": "resolve",
            "expr": "_main+0x4",
            "form": "name",
            "address": "0x1000004bc",
            "kind": "in_function",
            "function": {
                "address": "0x1000004b8",
                "name": "_main",
                "rename": null,
                "offset": "0x4",
                "source": 1,
            },
            "segment": "__TEXT",
            "section": "__TEXT:__text",
            "section_offset": "0x5c",
            "import": null,
        })
    );
    assert_eq!(
        project.json("resolve", &["import:_puts"]).json(),
        json!({
            "command": "resolve",
            "expr": "import:_puts",
            "form": "import",
            "address": null,
            "kind": "import",
            "function": null,
            "segment": null,
            "section": null,
            "section_offset": null,
            "import": { "name": "_puts", "library": "/usr/lib/libSystem.B.dylib" },
        })
    );
    // An ELF answer has no segment.
    let elf = Project::fixture("elf-x86_64-sample");
    let answer = elf.json("resolve", &["sum_to"]).json();
    assert!(answer["segment"].is_null(), "{answer}");
    assert_eq!(answer["section_offset"], "0x10", "{answer}");
}

#[test]
fn resolve_text() {
    let project = renamed_macho();
    let run = project.text("resolve", &["entry_helper+4"]);
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(
        run.stdout,
        "address:  0x1000004a4\n\
         kind:     in_function\n\
         function: entry_helper+0x4 (0x1000004a0)\n\
         section:  __TEXT:__text+0x44\n\
         segment:  __TEXT\n"
    );
    assert!(run.stderr.is_empty(), "{run:?}");

    let run = project.text("resolve", &["import:_puts"]);
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(
        run.stdout,
        "address:  -\n\
         kind:     import\n\
         function: -\n\
         section:  -\n\
         segment:  -\n\
         import:   _puts (/usr/lib/libSystem.B.dylib)\n"
    );

    let run = project.text("resolve", &["0x0"]);
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(
        run.stdout,
        "address:  0x0\n\
         kind:     unmapped\n\
         function: -\n\
         section:  -\n\
         segment:  -\n"
    );
}

/// `at` says what is at an address: the place, and the string that holds
/// it.
#[test]
fn at_reports_location() {
    let project = Project::fixture("arm64-symbolized");
    let at = |expr: &str| project.json("at", &[expr]).json();

    let inside = at("0x1000004c8");
    assert_eq!(inside["command"], "at");
    assert_eq!(inside["address"], "0x1000004c8");
    assert_eq!(inside["kind"], "in_function");
    assert_eq!(inside["function"]["name"], "_main");
    assert_eq!(inside["function"]["offset"], "0x10");
    assert_eq!(inside["section"], "__TEXT:__text");
    assert_eq!(inside["section_offset"], "0x68");
    assert_eq!(inside["segment"], "__TEXT");
    assert!(inside["string"].is_null(), "{inside}");

    let start = at("0x1000004b8");
    assert_eq!(start["kind"], "function");
    assert_eq!(start["function"]["offset"], "0x0");
    // An expression is taken too.
    assert_eq!(at("_main")["address"], "0x1000004b8");

    let string = at("0x100000500");
    assert_eq!(string["kind"], "string", "{string}");
    assert!(string["function"].is_null(), "{string}");
    assert_eq!(string["section"], "__TEXT:__cstring");
    assert_eq!(
        string["string"],
        json!({
            "address": "0x100000500",
            "offset": "0x0",
            "encoding": "utf8",
            "len": 17,
            "byte_len": 17,
            "class": null,
            "value": "hello from damsel",
        })
    );
    // Inside the string.
    let inside_string = at("0x100000506");
    assert_eq!(inside_string["kind"], "string", "{inside_string}");
    assert_eq!(inside_string["string"]["address"], "0x100000500");
    assert_eq!(inside_string["string"]["offset"], "0x6");
    // The byte after its terminator is in no string.
    let after = at("0x100000512");
    assert!(after["string"].is_null(), "{after}");

    // In a section, in no function.
    let stubs = at("0x1000004f4");
    assert_eq!(stubs["kind"], "section", "{stubs}");
    assert!(stubs["function"].is_null(), "{stubs}");
    assert_eq!(stubs["section"], "__TEXT:__stubs");

    let unmapped = at("0x0");
    assert_eq!(unmapped["kind"], "unmapped", "{unmapped}");
    assert!(unmapped["section"].is_null() && unmapped["segment"].is_null());

    let text = project.text("at", &["0x100000506"]);
    assert_eq!(text.code, Some(0), "{text:?}");
    assert_eq!(
        text.stdout,
        "address:  0x100000506\n\
         kind:     string\n\
         function: -\n\
         section:  __TEXT:__cstring+0x6\n\
         segment:  __TEXT\n\
         string:   0x100000500+0x6 utf8 len=17 \"hello from damsel\"\n"
    );
    let text = project.text("at", &["0x0"]);
    assert_eq!(text.code, Some(0), "{text:?}");
    assert!(text.stdout.contains("kind:     unmapped\n"), "{text:?}");

    // An import has no address.
    let error = project.json("at", &["import:_puts"]).error();
    assert_eq!(error["code"], "invalid_args", "{error}");

    // Without the binary the string is still found; its value is not.
    std::fs::remove_file(&project.arg).expect("remove target");
    let string = at("0x100000500");
    assert_eq!(string["kind"], "string", "{string}");
    assert_eq!(string["string"]["len"], 17);
    assert!(string["string"]["value"].is_null(), "{string}");

    // ELF.
    let elf = Project::fixture("elf-x86_64-sample");
    let inside = elf.json("at", &["sum_to+4"]).json();
    assert_eq!(inside["kind"], "in_function", "{inside}");
    assert_eq!(inside["function"]["name"], "sum_to");
    assert_eq!(inside["section"], ".text");
    assert!(inside["segment"].is_null(), "{inside}");
}

fn put(
    store: &mut damsel_project::StoreHandle,
    source: i64,
    object: &str,
    kind: &str,
    payload: &str,
) {
    store
        .put_fact(AnalysisFact {
            source_id: source,
            object_id: Some(ObjectId::parse(object).expect("object id")),
            kind: FactKind::new(kind),
            payload: payload.to_string(),
            confidence: Confidence::Exact,
            provenance: FactProvenance::analyzer("ingest_v1", "0.1.0"),
        })
        .expect("put fact");
}

/// A project written through the store, with no binary: `_hub` at 0x1000
/// has 29 callers, 25 callees and 25 strings.
fn wide_project(scratch: &Scratch) -> String {
    let dir = scratch.0.join("wide.damsel");
    std::fs::create_dir_all(&dir).expect("project dir");
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc9"),
        name: "wide".to_string(),
        analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    let mut store = open_store(&dir.join("project.db"), Create::New, &meta).expect("store");
    let source = store
        .add_source(SourceRecord {
            source_id: 0,
            kind: AnalysisSourceKind::MachOImage,
            label: Some("wide".to_string()),
            content_hash: Some("abc".to_string()),
            parent_source_id: None,
            address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
        })
        .expect("source");
    store.begin_batch().expect("batch");
    put(
        &mut store,
        source,
        "section:__TEXT,__text",
        "byte_class",
        "Text|0x1000-0x5000|exec=1",
    );
    put(
        &mut store,
        source,
        "section:__TEXT,__cstring",
        "byte_class",
        "ReadOnlyString|0x8000-0x9000|exec=0",
    );
    for i in 0..30u64 {
        let start = 0x1000 + i * 0x100;
        let object = format!("function:{start:#x}");
        let name = if i == 0 {
            "_hub".to_string()
        } else {
            format!("_fn_{i:02}")
        };
        put(&mut store, source, &object, "seed", "function_starts");
        put(
            &mut store,
            source,
            &object,
            "seed",
            &format!("symbol_table|name={name}|size=0"),
        );
        put(
            &mut store,
            source,
            &object,
            "function_bound",
            &format!("{start:#x}-{:#x}|stop=return", start + 0x80),
        );
        if i > 0 {
            let site = format!("instruction:{:#x}", start + 4);
            put(&mut store, source, &site, "xref", "call|to=function:0x1000");
        }
    }
    for k in 0..25u64 {
        let site = format!("instruction:{:#x}", 0x1000 + k * 4);
        put(
            &mut store,
            source,
            &site,
            "xref",
            &format!("call|to=function:{:#x}", 0x1100 + k * 0x100),
        );
        let string = 0x8000 + k * 8;
        put(
            &mut store,
            source,
            &site,
            "xref",
            &format!("data|to=data:{string:#x}"),
        );
        put(
            &mut store,
            source,
            &format!("string:{string:#x}"),
            "string",
            "utf8|len=5",
        );
    }
    store.commit_batch().expect("commit");
    dir.display().to_string()
}

/// `inspect` is one report on a function; its lists are capped and say so.
#[test]
fn inspect_report() {
    let project = Project::fixture("import-rich");
    let report = project.json("inspect", &["_decorate"]).json();
    assert_eq!(report["command"], "inspect");
    assert_eq!(
        report["function"],
        json!({
            "address": "0x100000510",
            "name": "_decorate",
            "rename": null,
            "display_name": "_decorate",
            "offset": "0x0",
            "source": 1,
        })
    );
    assert_eq!(report["bound"], "0x100000510-0x100000588|stop=return");
    assert_eq!(report["size"], 0x78);
    assert_eq!(report["seeds"], json!(["function_starts", "symbol_table"]));
    assert_eq!(report["section"], "__TEXT:__text");
    assert_eq!(report["segment"], "__TEXT");
    for list in ["callers", "callees", "strings"] {
        assert!(report[list]["total"].is_u64(), "{list}: {report}");
        assert_eq!(report[list]["truncated"], false, "{list}: {report}");
        assert_eq!(
            report[list]["items"].as_array().map(Vec::len),
            report[list]["total"].as_u64().map(|total| total as usize),
            "{list}: {report}"
        );
    }

    // The callers are the ones `query --callers-of` lists.
    for (project, function) in [
        (&project, "_decorate"),
        (&project, "_main"),
        (&Project::fixture("elf-x86_64-sample"), "sum_to"),
    ] {
        let report = project.json("inspect", &[function]).json();
        let query = project.json("query", &["--callers-of", function]).json();
        assert_eq!(report["callers"]["items"], query["callers"], "{function}");
        assert_eq!(
            report["callers"]["total"].as_u64(),
            query["callers"]
                .as_array()
                .map(|callers| callers.len() as u64),
            "{function}"
        );
    }
    assert_eq!(
        report["callers"]["items"],
        json!([{ "address": "0x100000460", "name": "_main" }])
    );

    // The strings a function refers to, with their values.
    let main = project.json("inspect", &["_main"]).json();
    // `_decorate`, and four stubs, which are call targets without a name.
    assert_eq!(
        main["callees"]["items"],
        json!([
            { "address": "0x100000510", "name": "_decorate" },
            { "address": "0x100000594", "name": null },
            { "address": "0x1000005a0", "name": null },
            { "address": "0x1000005ac", "name": null },
            { "address": "0x1000005b8", "name": null },
        ])
    );
    assert_eq!(
        main["strings"]["items"],
        json!([
            { "address": "0x1000005d0", "encoding": "utf8", "len": 6, "byte_len": 6, "class": null,
              "value": "damsel" },
            // A string with a newline in it is a string a reader wants.
            { "address": "0x1000005d7", "encoding": "utf8", "len": 11, "byte_len": 11, "class": "format",
              "value": "stderr: %s\n" },
            { "address": "0x1000005e3", "encoding": "utf8", "len": 17, "byte_len": 17, "class": null,
              "value": "hello, damsel (6)" },
        ])
    );
    // A target inside a function reports the function and the offset.
    let inside = project.json("inspect", &["_main+8"]).json();
    assert_eq!(inside["function"]["address"], "0x100000460");
    assert_eq!(inside["function"]["offset"], "0x8");
    assert_eq!(inside["strings"], main["strings"]);

    let text = project.text("inspect", &["_decorate"]);
    assert_eq!(text.code, Some(0), "{text:?}");
    assert!(
        text.stdout.starts_with(
            "function: _decorate (0x100000510)\n\
             bound:    0x100000510-0x100000588|stop=return\n\
             size:     120\n\
             seeds:    function_starts, symbol_table\n\
             section:  __TEXT:__text\n\
             segment:  __TEXT\n\
             callers:  1\n  0x100000460  _main\n"
        ),
        "{text:?}"
    );

    // A target in no function, an unknown name, an import.
    let error = project.json("inspect", &["0x1000005d0"]).error();
    assert_eq!(error["code"], "function_not_found", "{error}");
    let error = project.json("inspect", &["_nope_nope"]).error();
    assert_eq!(error["code"], "function_not_found", "{error}");
    let error = project.json("inspect", &["import:_puts"]).error();
    assert_eq!(error["code"], "function_not_found", "{error}");

    // The caps: 20 items by default, an exact total, `--limit` raises it.
    let scratch = Scratch::new("wide");
    let wide = wide_project(&scratch);
    for indexed in [false, true] {
        if indexed {
            let built = run(&["index", &wide]);
            assert_eq!(built.code, Some(0), "{built:?}");
        }
        let capped = run(&["--format", "json", "inspect", &wide, "_hub"]).json();
        for (list, total) in [("callers", 29), ("callees", 25), ("strings", 25)] {
            assert_eq!(
                capped[list]["total"], total,
                "{list}, index {indexed}: {capped}"
            );
            assert_eq!(capped[list]["truncated"], true, "{list}: {capped}");
            assert_eq!(
                capped[list]["items"].as_array().map(Vec::len),
                Some(20),
                "{list}"
            );
        }
        assert_eq!(
            capped["callers"]["items"][0],
            json!({ "address": "0x1100", "name": "_fn_01" })
        );
        // No binary: the strings have no value.
        assert_eq!(
            capped["strings"]["items"][0],
            json!({ "address": "0x8000", "encoding": "utf8", "len": 5, "byte_len": 5, "class": null,
                    "value": null })
        );
        let all = run(&[
            "--format", "json", "inspect", &wide, "_hub", "--limit", "100",
        ])
        .json();
        for (list, total) in [("callers", 29), ("callees", 25), ("strings", 25)] {
            assert_eq!(all[list]["total"], total, "{list}: {all}");
            assert_eq!(all[list]["truncated"], false, "{list}: {all}");
            assert_eq!(
                all[list]["items"].as_array().map(Vec::len),
                Some(total),
                "{list}"
            );
        }
        let text = run(&["inspect", &wide, "_hub"]);
        assert_eq!(text.code, Some(0), "{text:?}");
        assert!(
            text.stdout.contains("callers:  29 (first 20)\n"),
            "{text:?}"
        );
    }
}

/// A name that several functions have fails with every candidate.
#[test]
fn ambiguous_lists_candidates() {
    let project = Project::fixture("arm64-symbolized");
    // `_helper` gets the name `_main` has.
    project.rename("0x1000004a0", "_main");
    let candidates = "0x1000004a0 source=1, 0x1000004b8 source=1";
    for indexed in [true, false] {
        if !indexed {
            project.remove_index();
        }
        for command in [
            vec!["resolve", "_main"],
            vec!["resolve", "_main+4"],
            vec!["at", "_main"],
            vec!["inspect", "_main"],
            vec!["annotate", "--function", "_main", "--comment", "x"],
            vec!["query", "--callers-of", "_main"],
        ] {
            let failed = project.json(command[0], &command[1..]);
            let error = failed.error();
            assert_eq!(error["code"], "ambiguous_function", "{command:?}: {error}");
            assert_eq!(error["details"], candidates, "{command:?}: {error}");
            let text = project.text(command[0], &command[1..]);
            assert_eq!(text.code, Some(1), "{command:?}: {text:?}");
            assert!(text.stderr.contains(candidates), "{command:?}: {text:?}");
        }
        // The existing helpers keep their message.
        let error = project
            .json("annotate", &["--function", "_main", "--comment", "x"])
            .error();
        assert_eq!(error["message"], "`_main` matches 2 functions; pass 0xADDR");
        // Each of them still resolves by address.
        let answer = project.json("resolve", &["0x1000004a0"]).json();
        assert_eq!(answer["function"]["rename"], "_main");
    }
}

/// A name that is not found comes with the names it could have meant.
#[test]
fn did_you_mean() {
    let project = Project::fixture("arm64-symbolized");
    for indexed in [true, false] {
        if !indexed {
            project.remove_index();
        }
        for (command, code) in [
            (vec!["resolve", "_mian"], "symbol_not_found"),
            (vec!["at", "_mian+4"], "symbol_not_found"),
            (vec!["inspect", "_mian"], "function_not_found"),
            (
                vec!["annotate", "--function", "_mian", "--comment", "x"],
                "function_not_found",
            ),
            (vec!["query", "--callers-of", "_mian"], "function_not_found"),
        ] {
            let error = project.json(command[0], &command[1..]).error();
            assert_eq!(error["code"], code, "{command:?}: {error}");
            assert_eq!(
                error["details"], "did you mean: _main",
                "{command:?}: {error}"
            );
        }
        // Case, and a missing underscore.
        let error = project.json("resolve", &["_MAIN"]).error();
        assert_eq!(error["details"], "did you mean: _main", "{error}");
        let error = project.json("resolve", &["helper"]).error();
        assert_eq!(error["details"], "did you mean: _helper", "{error}");
        // `resolve` knows imports and sections; a function selector
        // suggests functions only.
        let error = project.json("resolve", &["_putz"]).error();
        assert_eq!(error["details"], "did you mean: _puts", "{error}");
        let error = project.json("inspect", &["_putz"]).error();
        assert!(error["details"].is_null(), "{error}");
        let error = project.json("resolve", &["import:_putz"]).error();
        assert_eq!(error["code"], "symbol_not_found", "{error}");
        assert_eq!(error["details"], "did you mean: _puts", "{error}");
        let error = project.json("resolve", &["__txt:4"]).error();
        assert_eq!(error["code"], "section_not_found", "{error}");
        assert_eq!(error["details"], "did you mean: __TEXT,__text", "{error}");
        // Nothing close: no details.
        let error = project.json("resolve", &["zzzzzzzzqqqq"]).error();
        assert_eq!(error["code"], "symbol_not_found", "{error}");
        assert!(error["details"].is_null(), "{error}");
    }

    // At most five names, nearest first.
    let scratch = Scratch::new("many");
    let wide = wide_project(&scratch);
    let error = run(&["--format", "json", "resolve", &wide, "_fn_0"]).error();
    assert_eq!(
        error["details"], "did you mean: _fn_01, _fn_02, _fn_03, _fn_04, _fn_05",
        "{error}"
    );
    let text = run(&["resolve", &wide, "_fn_0"]);
    assert_eq!(text.code, Some(1));
    assert_eq!(
        text.stderr,
        "error [symbol_not_found]: no name `_fn_0` in the project \
         (did you mean: _fn_01, _fn_02, _fn_03, _fn_04, _fn_05)\n"
    );
}

/// What `annotate` and `query` refused before, they refuse the same way.
#[test]
fn existing_selector_errors_keep_code_and_exit() {
    let project = Project::fixture("arm64-symbolized");
    let cases: [(&[&str], &str, &str); 8] = [
        (
            &["annotate", "--function", "_nope", "--comment", "x"],
            "function_not_found",
            "no function named `_nope` (renames included); pass 0xADDR otherwise",
        ),
        (
            &["query", "--callers-of", "_nope"],
            "function_not_found",
            "no function named `_nope` (renames included)",
        ),
        (
            &["annotate", "--function", "0xzz", "--comment", "x"],
            "invalid_args",
            "bad address: 0xzz",
        ),
        (
            &["query", "--callers-of", "0xzz"],
            "invalid_args",
            "bad address: 0xzz",
        ),
        // The forms of the resolver are not taken by these flags.
        (
            &["annotate", "--function", "4294968504", "--comment", "x"],
            "function_not_found",
            "no function named `4294968504` (renames included); pass 0xADDR otherwise",
        ),
        (
            &["query", "--callers-of", "_main+4"],
            "function_not_found",
            "no function named `_main+4` (renames included)",
        ),
        (
            &["annotate", "--function", "sub_1000004a0", "--comment", "x"],
            "function_not_found",
            "no function named `sub_1000004a0` (renames included); pass 0xADDR otherwise",
        ),
        (
            &["query", "--callers-of", "0X1000004b8"],
            "function_not_found",
            "no function named `0X1000004b8` (renames included)",
        ),
    ];
    for (command, code, message) in cases {
        let failed = project.json(command[0], &command[1..]);
        let error = failed.error();
        assert_eq!(error["code"], code, "{command:?}: {error}");
        assert_eq!(error["message"], message, "{command:?}: {error}");
        let text = project.text(command[0], &command[1..]);
        assert_eq!(text.code, Some(1), "{command:?}: {text:?}");
        assert!(
            text.stderr
                .starts_with(&format!("error [{code}]: {message}")),
            "{command:?}: {text:?}"
        );
    }
    // What they took before, they take.
    let done = project.json("query", &["--callers-of", "_helper"]);
    assert_eq!(done.json()["address"], "0x1000004a0");
    let done = project.json("annotate", &["--function", "0x1000004a0", "--comment", "x"]);
    assert_eq!(done.json()["object"], "function:0x1000004a0");

    // A failed `doctor --check` is still exit 2, a usage error too.
    let doctor = Command::new(BIN)
        .args(["doctor", "--check", "all", "--require-status", "supported"])
        .env("DAMSEL_DOCTOR_TEST_SCENARIO", "linux-arm64")
        .output()
        .expect("doctor");
    assert_eq!(doctor.status.code(), Some(2));
    assert_eq!(run(&["resolve"]).code, Some(2));
    assert_eq!(run(&["resolve", &project.arg]).code, Some(2));
    assert_eq!(
        run(&["inspect", &project.arg, "_main", "--limit", "x"]).code,
        Some(2)
    );
}

/// Expressions that are no expression.
#[test]
fn malformed_expressions_are_invalid_args() {
    let project = Project::fixture("arm64-symbolized");
    let long = format!("_main+0x{}4", "0".repeat(1024));
    let mut malformed = vec![
        "",
        "  ",
        "_main+",
        "_main+0xzz",
        "0xzz",
        "0x",
        "-4",
        "+4",
        "_main+-4",
        "_main++4",
        "_main+4+4",
        "_main-4-4",
        "0xffffffffffffffff+1",
        "0x10-0x11",
        "_main+0xffffffffffffffff",
        "0x1ffffffffffffffff",
        // Past the end of the section (0x94 bytes).
        "__text:0x94",
        "__text:0xffffffffffffffff",
        "import:_puts+4",
    ];
    malformed.push(&long);
    for expr in malformed {
        for command in ["resolve", "at", "inspect"] {
            let error = project.json(command, &[expr]).error();
            assert_eq!(error["code"], "invalid_args", "{command} `{expr}`: {error}");
        }
    }
    // The longest expression that is read.
    let longest = format!("_main+0x{}4", "0".repeat(1024 - "_main+0x4".len()));
    assert_eq!(longest.len(), 1024);
    assert_eq!(
        project.json("resolve", &[&longest]).json()["address"],
        "0x1000004bc"
    );

    // An unknown section, and a short name that two segments have.
    let error = project.json("resolve", &["__nowhere:0"]).error();
    assert_eq!(error["code"], "section_not_found", "{error}");
    let scratch = Scratch::new("twoconst");
    let dir = scratch.0.join("two.damsel");
    std::fs::create_dir_all(&dir).expect("project dir");
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc9"),
        name: "two".to_string(),
        analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    let mut store = open_store(&dir.join("project.db"), Create::New, &meta).expect("store");
    let source = store
        .add_source(SourceRecord {
            source_id: 0,
            kind: AnalysisSourceKind::MachOImage,
            label: Some("two".to_string()),
            content_hash: Some("abc".to_string()),
            parent_source_id: None,
            address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
        })
        .expect("source");
    put(
        &mut store,
        source,
        "section:__TEXT,__const",
        "byte_class",
        "Data|0x1000-0x2000|exec=0",
    );
    put(
        &mut store,
        source,
        "section:__DATA,__const",
        "byte_class",
        "Data|0x4000-0x5000|exec=0",
    );
    drop(store);
    let two = dir.display().to_string();
    let error = run(&["--format", "json", "resolve", &two, "__const:8"]).error();
    assert_eq!(error["code"], "ambiguous_section", "{error}");
    assert_eq!(
        error["details"], "__DATA,__const, __TEXT,__const",
        "{error}"
    );
    let answer = run(&["--format", "json", "resolve", &two, "__DATA:__const:8"]).json();
    assert_eq!(answer["address"], "0x4008");
    assert_eq!(answer["section"], "__DATA:__const");
    assert_eq!(answer["segment"], "__DATA");
}

struct UiServer {
    child: Child,
    base_url: String,
    token: String,
}

impl Drop for UiServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl UiServer {
    fn spawn() -> Self {
        let mut child = Command::new(BIN)
            .args(["ui", "--no-open", "--port", "0"])
            .env_remove("DAMSEL_ACTOR")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ui server");
        let mut stdout = BufReader::new(child.stdout.take().expect("stdout pipe"));
        let mut line = String::new();
        stdout.read_line(&mut line).expect("read ui server line");
        let printed = line.split_whitespace().last().expect("ui server url");
        let (base_url, token) = printed.split_once("/#token=").expect("token in ui url");
        let server = Self {
            child,
            base_url: base_url.to_string(),
            token: token.to_string(),
        };
        let client = server.client();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !client
            .get(&server.base_url)
            .send()
            .is_ok_and(|response| response.status().is_success())
        {
            assert!(Instant::now() < deadline, "ui server did not become ready");
            std::thread::sleep(Duration::from_millis(50));
        }
        server
    }

    fn client(&self) -> reqwest::blocking::Client {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "x-damsel-token",
            reqwest::header::HeaderValue::from_str(&self.token).expect("token header"),
        );
        reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(5))
            .default_headers(headers)
            .build()
            .expect("http client")
    }

    /// The route's status and body for `expr` on `project`.
    fn resolve(&self, project: &Project, expr: &str) -> (u16, Value) {
        let id: String = project
            .dir
            .display()
            .to_string()
            .bytes()
            .map(|byte| match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (byte as char).to_string()
                }
                _ => format!("%{byte:02X}"),
            })
            .collect();
        let response = self
            .client()
            .get(format!("{}/api/projects/{id}/resolve", self.base_url))
            .query(&[("expr", expr)])
            .send()
            .expect("resolve request");
        (
            response.status().as_u16(),
            response.json().expect("json body"),
        )
    }
}

/// `damsel resolve` and the server route give the same answer for the
/// expressions both take, and refuse the same ones. The places where the
/// route knows more, because it reads the binary, are asserted as such.
#[test]
fn resolve_matches_the_server_route() {
    let server = UiServer::spawn();
    let same = |project: &Project, expr: &str, segment: bool| {
        let (status, route) = server.resolve(project, expr);
        assert_eq!(status, 200, "`{expr}`: {route}");
        let cli = project.json("resolve", &[expr]).json();
        assert_eq!(cli["address"], route["address"], "`{expr}`");
        assert_eq!(cli["section"], route["section"], "`{expr}`");
        if segment {
            assert_eq!(cli["segment"], route["segment"], "`{expr}`");
        }
        match route["function"].as_object() {
            Some(function) => {
                for member in ["address", "name", "rename", "offset"] {
                    assert_eq!(
                        cli["function"][member], function[member],
                        "`{expr}` {member}"
                    );
                }
            }
            None => assert!(cli["function"].is_null(), "`{expr}`: {cli}"),
        }
    };
    let refused = |project: &Project, expr: &str, status: u16, code: &str| {
        let (got, route) = server.resolve(project, expr);
        assert_eq!(
            (got, route["code"].as_str()),
            (status, Some(code)),
            "`{expr}`: {route}"
        );
        let error = project.json("resolve", &[expr]).error();
        assert_eq!(error["code"], code, "`{expr}`: {error}");
    };

    // `arm64-stripped`: `_exported_sum` 0x100000460, a function without a
    // name at 0x1000004a0, `_main` 0x1000004b8.
    let stripped = Project::fixture("arm64-stripped");
    for expr in [
        "_main+0x24",
        "_main+36",
        " _main + 0x24 ",
        "0x1000004dc",
        "4294968540",
        "0x1000004b8+0x24",
        "0x1000004e0-4",
        "_main",
        "0x1000004b8",
        "0x1000004a4",
        "_main-0x14",
        "_exported_sum+8",
        "0x1000004f4",
        "0X1000004DC",
    ] {
        same(&stripped, expr, true);
    }
    for expr in [
        "_main+",
        "_main+0xzz",
        "0xzz",
        "-4",
        "+4",
        "_main+-4",
        "_main++4",
        "_main+4+4",
        "_main-4-4",
        "0xffffffffffffffff+1",
        "0x10-0x11",
        "_main+0xffffffffffffffff",
    ] {
        refused(&stripped, expr, 400, "invalid_args");
    }
    refused(&stripped, "_nope", 404, "symbol_not_found");
    refused(&stripped, "_nope+4", 404, "symbol_not_found");

    // Renames, and a name two functions share.
    stripped.rename("_main", "entry");
    stripped.rename("0x1000004a0", "helper");
    for expr in ["entry+0x24", "_main+0x24", "helper+4", "0x1000004dc"] {
        same(&stripped, expr, true);
    }
    stripped.rename("0x1000004a0", "entry");
    refused(&stripped, "entry", 400, "ambiguous_function");
    refused(&stripped, "entry+4", 400, "ambiguous_function");

    // A Mach-O data symbol is a project fact: the same answer.
    let objc = Project::fixture("objc-sample");
    same(&objc, "_OBJC_CLASS_$_Greeter", true);
    same(&objc, "-[Speaker setTitle:]+4", true);

    // ELF: the same place; the route names the segment `load`.
    let shared = Project::of_bytes("libfake.so.1", &damsel_elf::synth::shared_object());
    for expr in ["exported_func+4", "0xec", "0xf4", "0xf7"] {
        same(&shared, expr, false);
    }
    let elf = Project::fixture("elf-x86_64-sample");
    for expr in [
        "sum_to",
        "sum_to+0x10",
        "sum_to-4",
        "0x2012d0",
        "add_bias+3",
    ] {
        same(&elf, expr, false);
    }

    // The known differences. The route reads the binary; the command reads
    // the project only.
    // 1. An ELF answer has no segment here.
    let (_, route) = server.resolve(&shared, "exported_func+4");
    assert_eq!(route["segment"], "load");
    assert!(shared.json("resolve", &["exported_func+4"]).json()["segment"].is_null());
    // 2. A Mach-O address in a segment but in no section is unmapped here.
    let stripped = Project::fixture("arm64-stripped");
    for (expr, segment) in [("0x10", "__PAGEZERO"), ("0x100000010", "__TEXT")] {
        let (status, route) = server.resolve(&stripped, expr);
        assert_eq!(
            (status, &route["segment"]),
            (200, &json!(segment)),
            "{route}"
        );
        assert!(route["section"].is_null(), "{route}");
        let cli = stripped.json("resolve", &[expr]).json();
        assert_eq!(cli["kind"], "unmapped", "{cli}");
        assert_eq!(cli["address"], route["address"]);
    }
    //    An address outside the image is refused there and unmapped here.
    let (status, route) = server.resolve(&stripped, "_main+0x10000000");
    assert_eq!(
        (status, route["code"].as_str()),
        (404, Some("address_unmapped"))
    );
    let cli = stripped.json("resolve", &["_main+0x10000000"]).json();
    assert_eq!(
        (&cli["kind"], &cli["address"]),
        (&json!("unmapped"), &json!("0x1100004b8"))
    );
    // 3. An ELF data symbol is not a project fact.
    let (status, route) = server.resolve(&elf, "sample_sink");
    assert_eq!(
        (status, &route["address"]),
        (200, &json!("0x2023e0")),
        "{route}"
    );
    let error = elf.json("resolve", &["sample_sink"]).error();
    assert_eq!(error["code"], "symbol_not_found", "{error}");
    // 4. A second text symbol at a function's address (an alias) is not a
    //    name here: the project keeps one name per function. `main_func`
    //    and `helper_func` both at 0x40.
    let mut bytes = damsel_elf::synth::static_exec();
    let symbol: Vec<u8> = [0x4fu64, 1].iter().flat_map(|v| v.to_le_bytes()).collect();
    let at = bytes
        .windows(symbol.len())
        .position(|window| window == symbol)
        .expect("the helper_func symbol");
    bytes[at..at + 8].copy_from_slice(&0x40u64.to_le_bytes());
    let alias = Project::of_bytes("static-alias", &bytes);
    let (status, route) = server.resolve(&alias, "main_func");
    assert_eq!(
        (status, &route["address"]),
        (200, &json!("0x40")),
        "{route}"
    );
    let (status, route) = server.resolve(&alias, "helper_func");
    assert_eq!(
        (status, &route["address"]),
        (200, &json!("0x40")),
        "{route}"
    );
    assert_eq!(
        alias.json("resolve", &["helper_func"]).json()["address"],
        "0x40"
    );
    let error = alias.json("resolve", &["main_func"]).error();
    assert_eq!(error["code"], "symbol_not_found", "{error}");
}
