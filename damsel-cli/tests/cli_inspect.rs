//! The inspection commands, through the real binary: `disasm` on a project
//! (with the user's renames and comments, on Mach-O and ELF), `hexdump` and
//! `explain`; and `disasm` on a plain file, which prints what it always
//! printed.
//!
//! Recorded output lives under `tests/golden/inspect/`;
//! `DAMSEL_UPDATE_GOLDEN=1` rewrites it.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_damsel-cli");

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn fixture_path(name: &str) -> PathBuf {
    repo_root().join("fixtures/bin").join(name)
}

/// A scratch directory, removed when the value is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "damsel-cli-inspect-{tag}-{}-{}",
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
    fn ok(&self) -> &Self {
        assert_eq!(self.code, Some(0), "{self:?}");
        self
    }

    fn json(&self) -> Value {
        self.ok();
        serde_json::from_str(&self.stdout).unwrap_or_else(|error| panic!("{error}: {self:?}"))
    }

    /// The `data` of the error envelope on stderr of a failed
    /// `--format json` run.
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

/// An analyzed copy of a binary in a directory of its own.
struct Project {
    _scratch: Scratch,
    /// What the commands take: the analyzed file.
    arg: String,
    target: PathBuf,
}

impl Project {
    fn fixture(name: &str) -> Self {
        let bytes = std::fs::read(fixture_path(name)).expect("fixture");
        Self::of_bytes(name, &bytes)
    }

    fn of_bytes(name: &str, bytes: &[u8]) -> Self {
        let scratch = Scratch::new(name);
        let target = scratch.0.join(name);
        std::fs::write(&target, bytes).expect("write target");
        let analyzed = run(&["analyze", &target.display().to_string()]);
        assert_eq!(analyzed.code, Some(0), "{analyzed:?}");
        Self {
            arg: target.display().to_string(),
            target,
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

    fn annotate(&self, function: &str, flag: &str, value: &str) {
        let done = self.text("annotate", &["--function", function, flag, value]);
        assert_eq!(done.code, Some(0), "{done:?}");
    }

    fn rename(&self, function: &str, name: &str) {
        self.annotate(function, "--rename", name);
    }

    fn comment(&self, function: &str, text: &str) {
        self.annotate(function, "--comment", text);
    }

    /// The stored bound of the function at `address`, as `damsel functions`
    /// prints it: the start and the exclusive end.
    fn bound(&self, address: u64) -> (u64, u64) {
        let listing = self.json("functions", &[]).json();
        let function = listing["functions"]
            .as_array()
            .expect("functions")
            .iter()
            .find(|function| function["address"] == format!("{address:#x}").as_str())
            .unwrap_or_else(|| panic!("no function at {address:#x}: {listing}"));
        let bound = function["bound"].as_str().expect("bound");
        let (from, to) = bound
            .split('|')
            .next()
            .and_then(|range| range.split_once('-'))
            .expect("bound range");
        (hex(from), hex(to))
    }
}

/// A `0x` address as the commands print it.
fn hex(text: &str) -> u64 {
    let digits = text.strip_prefix("0x").expect("0x address");
    u64::from_str_radix(digits, 16).expect("hex address")
}

// ---------------------------------------------------------------------------
// `disasm <file>`: recorded output
// ---------------------------------------------------------------------------

fn golden_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden/inspect")
        .join(name)
}

/// Compares `actual` with the recorded file `name`. Returns what differs.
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
                "{name}: output differs from the recorded one at line {}: expected {:?}, got {:?}",
                line + 1,
                expected.lines().nth(line),
                actual.lines().nth(line)
            ))
        }
        Err(error) => Some(format!("{name}: no recorded output ({error})")),
    }
}

/// The start of `__text` of each Mach-O fixture.
const FIXTURE_TEXT: &[(&str, &str)] = &[
    ("arm64-symbolized", "0x100000460"),
    ("arm64-stripped", "0x100000460"),
    ("arm64e-sample", "0x100000460"),
    ("import-rich", "0x100000460"),
    ("import-lazy", "0x1000005b8"),
    ("semantic-switch", "0x1000004b0"),
    ("indirect-dispatch", "0x1000003e0"),
    ("objc-sample", "0x100000ab8"),
    ("swift-sample", "0x100000648"),
    ("export-kinds", "0x1000004f8"),
];

/// The fixtures whose whole `__text` is a short listing.
const SMALL_TEXT: &[&str] = &[
    "arm64-symbolized",
    "arm64-stripped",
    "arm64e-sample",
    "import-rich",
    "import-lazy",
    "semantic-switch",
    "indirect-dispatch",
    "export-kinds",
];

/// One `disasm <file>` run to record: a case name and the flags after the
/// file.
fn plain_cases(fixture: &str, text: &str) -> Vec<(String, Vec<String>)> {
    let strings = |flags: &[&str]| flags.iter().map(|flag| flag.to_string()).collect();
    let start = hex(text);
    let mut cases = vec![(
        "addr".to_string(),
        strings(&["--addr", text, "--count", "12"]),
    )];
    if SMALL_TEXT.contains(&fixture) {
        cases.push(("section".to_string(), strings(&["--section", "__text"])));
    } else {
        cases.push((
            "bytes".to_string(),
            vec![
                "--addr".to_string(),
                format!("{:#x}", start + 0x40),
                "--bytes".to_string(),
                "96".to_string(),
            ],
        ));
    }
    if fixture == "arm64-symbolized" {
        cases.push((
            "symbol".to_string(),
            strings(&["--symbol", "_main", "--count", "8"]),
        ));
        cases.push((
            "plain".to_string(),
            strings(&["--addr", text, "--count", "6", "--no-annotations"]),
        ));
    }
    if fixture == "semantic-switch" {
        cases.push((
            "refs".to_string(),
            strings(&["--addr", "0x1000004c4", "--count", "6", "--show-references"]),
        ));
    }
    cases
}

/// `disasm <file>` prints, byte for byte, what it printed before project
/// listings existed: text and JSON, on every Mach-O fixture, for each way
/// of naming the target.
#[test]
fn plain_disasm_prints_the_recorded_bytes_on_fixtures() {
    let mut failures = Vec::new();
    for (fixture, text) in FIXTURE_TEXT {
        let path = fixture_path(fixture).display().to_string();
        for (case, flags) in plain_cases(fixture, text) {
            for (format, extension) in [("text", "txt"), ("json", "json")] {
                let mut args = vec!["--format", format, "disasm", path.as_str()];
                args.extend(flags.iter().map(String::as_str));
                let result = run(&args);
                assert_eq!(result.code, Some(0), "{fixture} {case}: {result:?}");
                assert!(result.stderr.is_empty(), "{fixture} {case}: {result:?}");
                let name = format!("disasm-{fixture}-{case}.{extension}");
                failures.extend(check_golden(&name, &result.stdout));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// An ELF file given directly to `disasm` is refused as before, with the
/// same code and exit status; the message points to `analyze`.
#[test]
fn plain_disasm_of_an_elf_file_is_refused_as_before() {
    let mut failures = Vec::new();
    for fixture in ["elf-x86_64-sample", "elf-aarch64-sample"] {
        let path = fixture_path(fixture).display().to_string();
        for format in ["text", "json"] {
            let result = run(&["--format", format, "disasm", &path, "--addr", "0x2012c0"]);
            let transcript = format!(
                "exit: {:?}\nstdout:\n{}stderr:\n{}",
                result.code, result.stdout, result.stderr
            );
            failures.extend(check_golden(
                &format!("disasm-{fixture}-refused.{format}.txt"),
                &transcript,
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A file that has a project next to it is still a file for the target flags
/// that name a place in a binary: the listing is the one of the plain file.
#[test]
fn plain_disasm_of_an_analyzed_file_is_unchanged() {
    let project = Project::fixture("arm64-symbolized");
    let analyzed = project.text("disasm", &["--symbol", "_main", "--count", "8"]);
    let plain = run(&[
        "disasm",
        &fixture_path("arm64-symbolized").display().to_string(),
        "--symbol",
        "_main",
        "--count",
        "8",
    ]);
    assert_eq!(analyzed.code, Some(0), "{analyzed:?}");
    assert_eq!(analyzed, plain);
}

// ---------------------------------------------------------------------------
// `disasm <project>`
// ---------------------------------------------------------------------------

/// The text rows of a listing: the lines that hold an instruction.
fn instruction_lines(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|line| line.trim_start().starts_with("0x"))
        .collect()
}

/// The line of the instruction at `address` and the lines before it.
fn lines_up_to<'a>(text: &'a str, address: &str) -> Vec<&'a str> {
    let lines: Vec<&str> = text.lines().collect();
    let at = lines
        .iter()
        .position(|line| line.trim_start().starts_with(&format!("{address} ")))
        .unwrap_or_else(|| panic!("no row at {address}:\n{text}"));
    lines[..=at].to_vec()
}

#[test]
fn macho_project_listing_shows_renames_and_comments() {
    let project = Project::fixture("arm64-symbolized");
    project.rename("0x1000004b8", "real_main");
    project.rename("0x100000460", "total_of_two");
    project.comment("0x1000004b8", "entry of the sample");

    let listing = project.text("disasm", &["--function", "real_main"]);
    listing.ok();
    // The function by the new name: its label, its comment, then the code.
    let before = lines_up_to(&listing.stdout, "0x1000004b8");
    let n = before.len();
    assert_eq!(before[n - 3], "real_main:", "{}", listing.stdout);
    assert_eq!(before[n - 2], "; entry of the sample", "{}", listing.stdout);
    assert!(before[n - 1].contains("sub sp, sp, #0x20"), "{before:?}");
    // The call to the renamed function names it.
    let call = instruction_lines(&listing.stdout)
        .into_iter()
        .find(|line| line.trim_start().starts_with("0x1000004dc "))
        .expect("call row");
    assert!(call.contains("target total_of_two (0x100000460)"), "{call}");
    assert!(
        !listing.stdout.contains("_exported_sum"),
        "{}",
        listing.stdout
    );
    assert!(
        !listing.stdout.contains("symbol _main"),
        "{}",
        listing.stdout
    );

    // The listing is the function: from its start to the end of its bound.
    let rows = instruction_lines(&listing.stdout);
    assert_eq!(rows.len(), 15, "{}", listing.stdout);
    assert!(rows.last().unwrap().contains("ret"), "{rows:?}");
}

#[test]
fn macho_project_listing_json_has_label_and_comment() {
    let project = Project::fixture("arm64-symbolized");
    project.rename("0x1000004b8", "real_main");
    project.rename("0x100000460", "total_of_two");
    project.comment("0x1000004b8", "entry of the sample");

    let answer = project
        .json("disasm", &["--function", "0x1000004b8"])
        .json();
    assert_eq!(answer["command"], "disasm");
    let rows = answer["data"]["instructions"].as_array().expect("rows");
    assert_eq!(rows.len(), 15);
    assert_eq!(rows[0]["address"], 0x1000004b8_u64);
    assert_eq!(rows[0]["label"], "real_main");
    assert_eq!(rows[0]["comment"], "entry of the sample");
    assert_eq!(rows[1]["label"], Value::Null);
    assert_eq!(rows[1]["comment"], Value::Null);
    // The fields of the plain listing keep their meaning.
    assert_eq!(rows[0]["mnemonic"], "sub");
    assert_eq!(rows[0]["rendered"], "sub sp, sp, #0x20");
    let call = rows
        .iter()
        .find(|row| row["address"] == 0x1000004dc_u64)
        .expect("call row");
    let named = call["annotations"]
        .as_array()
        .expect("annotations")
        .iter()
        .any(|annotation| annotation["name"] == "total_of_two");
    assert!(named, "{call}");
}

#[test]
fn no_annotations_gives_the_plain_listing_of_a_project() {
    let project = Project::fixture("arm64-symbolized");
    project.rename("0x1000004b8", "real_main");
    project.rename("0x100000460", "total_of_two");
    project.comment("0x1000004b8", "entry of the sample");

    let plain = project.text("disasm", &["--function", "0x1000004b8", "--no-annotations"]);
    plain.ok();
    for hidden in ["real_main", "total_of_two", "entry of the sample"] {
        assert!(!plain.stdout.contains(hidden), "{hidden}: {}", plain.stdout);
    }
    let annotated = project.text("disasm", &["--function", "0x1000004b8"]);
    // The same instructions at the same addresses.
    let address = |line: &str| line.split_whitespace().next().map(str::to_string);
    let plain_rows: Vec<_> = instruction_lines(&plain.stdout)
        .into_iter()
        .map(address)
        .collect();
    let annotated_rows: Vec<_> = instruction_lines(&annotated.stdout)
        .into_iter()
        .map(address)
        .collect();
    assert_eq!(plain_rows, annotated_rows);

    let json = project
        .json("disasm", &["--function", "0x1000004b8", "--no-annotations"])
        .json();
    let rows = json["data"]["instructions"].as_array().expect("rows");
    assert_eq!(rows[0]["label"], Value::Null);
    assert_eq!(rows[0]["comment"], Value::Null);
    assert_eq!(rows[0]["annotations"], serde_json::json!([]));
}

#[test]
fn macho_project_at_with_count_lists_from_an_address() {
    let project = Project::fixture("arm64-symbolized");
    project.rename("0x1000004a0", "helper_renamed");
    // Anything the resolver takes: an address, a name with an offset.
    for place in ["0x1000004a4", "helper_renamed+4"] {
        let listing = project.text("disasm", &["--at", place, "--count", "3"]);
        listing.ok();
        let rows = instruction_lines(&listing.stdout);
        assert_eq!(rows.len(), 3, "{place}: {}", listing.stdout);
        assert!(rows[0].trim_start().starts_with("0x1000004a4 "), "{rows:?}");
        assert!(rows[2].trim_start().starts_with("0x1000004ac "), "{rows:?}");
    }
    // From the start of the renamed function: its label comes first.
    let from_start = project.text("disasm", &["--at", "helper_renamed", "--count", "2"]);
    from_start.ok();
    assert!(
        from_start
            .stdout
            .lines()
            .any(|line| line == "helper_renamed:"),
        "{}",
        from_start.stdout
    );
    let json = project
        .json("disasm", &["--at", "0x1000004a0", "--count", "2"])
        .json();
    assert_eq!(json["data"]["instruction_count"], 2);
    assert_eq!(json["data"]["instructions"][0]["label"], "helper_renamed");
}

/// The rows of a function listing are the instructions of the stored bound:
/// the first address is the start, the sizes add up to the bound, and the
/// instructions are those of the machine.
fn assert_rows_fill_the_bound(project: &Project, function: &str, start: u64) {
    let (from, end) = project.bound(start);
    assert_eq!(from, start);
    let answer = project.json("disasm", &["--function", function]).json();
    let rows = answer["data"]["instructions"].as_array().expect("rows");
    assert!(!rows.is_empty());
    let mut next = start;
    for row in rows {
        assert_eq!(row["address"], next, "{function}: {row}");
        next += row["size"].as_u64().expect("size");
    }
    assert_eq!(next, end, "{function}: rows end where the bound ends");
    assert_eq!(answer["data"]["instruction_count"], rows.len());
}

#[test]
fn elf_x86_64_project_lists_the_instructions_of_a_function() {
    let project = Project::fixture("elf-x86_64-sample");
    assert_rows_fill_the_bound(&project, "sum_to", 0x2012d0);
    assert_rows_fill_the_bound(&project, "sample_main", 0x201310);
    let answer = project.json("disasm", &["--function", "sum_to"]).json();
    let rows = answer["data"]["instructions"].as_array().expect("rows");
    assert_eq!(rows.len(), 22);
    assert_eq!(rows[0]["mnemonic"], "push");
    assert_eq!(rows[21]["mnemonic"], "ret");
    let call = rows
        .iter()
        .find(|row| row["address"] == 0x2012e3_u64)
        .expect("call row");
    assert_eq!(call["mnemonic"], "call");
    assert_eq!(call["rendered"], "call 0x2012c0");
    let text = project.text("disasm", &["--function", "sum_to"]);
    text.ok();
    assert!(
        text.stdout.contains("target add_bias (0x2012c0)"),
        "{}",
        text.stdout
    );
    assert!(text.stdout.lines().any(|line| line == "sum_to:"));
}

#[test]
fn elf_arm64_project_lists_the_instructions_of_a_function() {
    let project = Project::fixture("elf-aarch64-sample");
    assert_rows_fill_the_bound(&project, "sum_to", 0x2102dc);
    assert_rows_fill_the_bound(&project, "several_returns", 0x2103e4);
    let answer = project.json("disasm", &["--function", "sum_to"]).json();
    let rows = answer["data"]["instructions"].as_array().expect("rows");
    // An arm64 instruction is one word: the count follows from the bound.
    assert_eq!(rows.len(), 0x58 / 4);
    assert!(rows.iter().all(|row| row["size"] == 4));
    assert_eq!(rows[0]["mnemonic"], "stp");
    let call = rows
        .iter()
        .find(|row| row["address"] == 0x210304_u64)
        .expect("call row");
    assert_eq!(call["mnemonic"], "bl");
    assert_eq!(call["rendered"], "bl 0x2102d4");
    // The same bytes as an x86_64 decoder would give are not produced.
    assert!(rows.iter().all(|row| row["mnemonic"] != "call"));
}

#[test]
fn elf_project_listing_shows_renames_and_comments() {
    for (fixture, callee, caller, call_site) in [
        ("elf-x86_64-sample", "0x2012c0", "0x2012d0", "0x2012e3"),
        ("elf-aarch64-sample", "0x2102d4", "0x2102dc", "0x210304"),
    ] {
        let project = Project::fixture(fixture);
        project.rename(callee, "bias_adder");
        project.rename(caller, "accumulate");
        project.comment(caller, "sums the first n values");

        let listing = project.text("disasm", &["--function", "accumulate"]);
        listing.ok();
        let row = format!("{call_site} ");
        let call = instruction_lines(&listing.stdout)
            .into_iter()
            .find(|line| line.trim_start().starts_with(&row))
            .expect("call row");
        assert!(call.contains("target bias_adder ("), "{fixture}: {call}");
        assert!(!listing.stdout.contains("add_bias"), "{fixture}");
        let first = lines_up_to(
            &listing.stdout,
            if fixture == "elf-x86_64-sample" {
                "0x2012d0"
            } else {
                "0x2102dc"
            },
        );
        let n = first.len();
        assert_eq!(first[n - 3], "accumulate:", "{fixture}: {first:?}");
        assert_eq!(first[n - 2], "; sums the first n values", "{fixture}");

        let plain = project.text("disasm", &["--function", "accumulate", "--no-annotations"]);
        plain.ok();
        for hidden in ["bias_adder", "accumulate", "sums the first"] {
            assert!(!plain.stdout.contains(hidden), "{fixture} {hidden}");
        }
    }
}

#[test]
fn elf_project_at_with_count() {
    let project = Project::fixture("elf-aarch64-sample");
    let answer = project
        .json("disasm", &["--at", "sum_to+4", "--count", "3"])
        .json();
    let rows = answer["data"]["instructions"].as_array().expect("rows");
    let addresses: Vec<u64> = rows
        .iter()
        .map(|row| row["address"].as_u64().unwrap())
        .collect();
    assert_eq!(addresses, [0x2102e0, 0x2102e4, 0x2102e8]);

    let project = Project::fixture("elf-x86_64-sample");
    let answer = project
        .json("disasm", &["--at", "0x2012d0", "--count", "4"])
        .json();
    let mnemonics: Vec<&str> = answer["data"]["instructions"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| row["mnemonic"].as_str().unwrap())
        .collect();
    assert_eq!(mnemonics, ["push", "push", "push", "test"]);
}

#[test]
fn an_elf_machine_that_is_not_supported_is_named() {
    let project = Project::fixture("elf-x86_64-sample");
    let mut bytes = std::fs::read(&project.target).expect("target");
    // `e_machine` of an ELF64 header; 40 is 32-bit ARM.
    bytes[18..20].copy_from_slice(&40_u16.to_le_bytes());
    std::fs::write(&project.target, bytes).expect("rewrite target");
    let result = project.json("disasm", &["--function", "sum_to"]);
    let error = result.error();
    assert_eq!(error["code"], "unsupported_input");
    let message = error["message"].as_str().expect("message");
    assert!(message.contains("machine type 40"), "{message}");
}

#[test]
fn project_flags_and_file_flags_do_not_mix() {
    let project = Project::fixture("arm64-symbolized");
    let dir = PathBuf::from(format!("{}.damsel", project.arg));
    let dir = dir.display().to_string();
    // A project directory with the flags for a file.
    for flags in [
        &["--symbol", "_main"][..],
        &["--addr", "0x1000004b8"],
        &["--section", "__text"],
    ] {
        let mut args = vec!["--format", "json", "disasm", dir.as_str()];
        args.extend_from_slice(flags);
        let error = run(&args).error();
        assert_eq!(error["code"], "invalid_args", "{flags:?}: {error}");
        let message = error["message"].as_str().expect("message");
        assert!(
            message.contains("--function") && message.contains("--at"),
            "{flags:?}: {message}"
        );
    }
    // A file that has no project, with the flags for a project.
    let plain = fixture_path("arm64-symbolized").display().to_string();
    for flags in [&["--function", "_main"][..], &["--at", "0x1000004b8"]] {
        let mut args = vec!["--format", "json", "disasm", plain.as_str()];
        args.extend_from_slice(flags);
        let error = run(&args).error();
        assert_eq!(error["code"], "invalid_args", "{flags:?}: {error}");
        let message = error["message"].as_str().expect("message");
        assert!(
            message.contains("--symbol") && message.contains("--addr"),
            "{flags:?}: {message}"
        );
    }
    // The two kinds of target exclude each other.
    let both = run(&[
        "disasm",
        &project.arg,
        "--function",
        "_main",
        "--symbol",
        "_main",
    ]);
    assert_ne!(both.code, Some(0), "{both:?}");
}

#[test]
fn project_listing_errors_have_the_codes_of_the_other_commands() {
    let project = Project::fixture("arm64-symbolized");
    let error = project.json("disasm", &["--function", "no_such"]).error();
    assert_eq!(error["code"], "function_not_found");
    let error = project.json("disasm", &["--function", "0x10"]).error();
    assert_eq!(error["code"], "function_not_found");
    let error = project.json("disasm", &["--at", "0x10"]).error();
    assert_eq!(error["code"], "address_not_mapped");
    let error = project.json("disasm", &["--at", "import:_puts"]).error();
    assert_eq!(error["code"], "invalid_args");
    // `--count` belongs to `--at`.
    let error = project
        .json("disasm", &["--function", "_main", "--count", "3"])
        .error();
    assert_eq!(error["code"], "invalid_args");
}

// ---------------------------------------------------------------------------
// `hexdump`
// ---------------------------------------------------------------------------

/// The rows of a hex listing: address, bytes, and the text column.
fn hex_rows(text: &str) -> Vec<(u64, Vec<u8>, String)> {
    text.lines()
        .filter(|line| line.starts_with("0x"))
        .map(|line| {
            let first = line.find('|').expect("text column");
            let last = line.rfind('|').expect("end of the text column");
            let mut words = line[..first].split_whitespace();
            let address = hex(words.next().expect("address"));
            let bytes = words
                .map(|byte| u8::from_str_radix(byte, 16).expect("hex byte"))
                .collect();
            (address, bytes, line[first + 1..last].to_string())
        })
        .collect()
}

/// The text column the bytes must have.
fn text_column(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&byte| {
            if (0x20..0x7f).contains(&byte) {
                byte as char
            } else {
                '.'
            }
        })
        .collect()
}

/// The bytes of a Mach-O fixture from `address`, read by the section table.
fn macho_bytes(project: &Project, address: u64, len: usize) -> Vec<u8> {
    let sections = run(&["--format", "json", "sections", &project.arg]).json();
    let file = std::fs::read(&project.target).expect("target");
    for section in sections["data"].as_array().expect("sections") {
        let start = section["address"].as_u64().unwrap();
        let size = section["file_size"]
            .as_u64()
            .unwrap()
            .min(section["size"].as_u64().unwrap());
        if (start..start + size).contains(&address) {
            let offset = section["file_offset"].as_u64().unwrap() + (address - start);
            let end = (address - start + len as u64).min(size);
            let end = section["file_offset"].as_u64().unwrap() + end;
            return file[offset as usize..end as usize].to_vec();
        }
    }
    panic!("{address:#x} is in no section");
}

/// The bytes of an ELF file at a virtual address, by its program headers.
fn elf_bytes(project: &Project, address: u64, len: usize) -> Vec<u8> {
    let file = std::fs::read(&project.target).expect("target");
    let word = |at: usize, size: usize| {
        let mut bytes = [0_u8; 8];
        bytes[..size].copy_from_slice(&file[at..at + size]);
        u64::from_le_bytes(bytes)
    };
    let table = word(0x20, 8) as usize;
    let entry_size = word(0x36, 2) as usize;
    let count = word(0x38, 2) as usize;
    for index in 0..count {
        let header = table + index * entry_size;
        if word(header, 4) != 1 {
            continue;
        }
        let (offset, vaddr, filesz) = (
            word(header + 8, 8),
            word(header + 16, 8),
            word(header + 32, 8),
        );
        if (vaddr..vaddr + filesz).contains(&address) {
            let from = (offset + address - vaddr) as usize;
            let end = (address - vaddr + len as u64).min(filesz);
            return file[from..(offset + end) as usize].to_vec();
        }
    }
    panic!("{address:#x} is in no segment");
}

#[test]
fn hexdump_rows_equal_the_bytes_of_the_file() {
    let project = Project::fixture("objc-sample");
    // The default length is 256 bytes: 16 rows of 16.
    let dump = project.text("hexdump", &["0x100000ab8"]);
    dump.ok();
    let rows = hex_rows(&dump.stdout);
    assert_eq!(rows.len(), 16, "{}", dump.stdout);
    let expected = macho_bytes(&project, 0x100000ab8, 256);
    assert_eq!(expected.len(), 256);
    let mut seen: Vec<u8> = Vec::new();
    for (index, (address, bytes, text)) in rows.iter().enumerate() {
        assert_eq!(*address, 0x100000ab8 + 16 * index as u64);
        assert_eq!(bytes.len(), 16);
        assert_eq!(text, &text_column(bytes));
        seen.extend(bytes.iter().copied());
    }
    assert_eq!(seen, expected);
    assert!(!dump.stdout.contains("truncated"), "{}", dump.stdout);

    // A name is a place; an offset moves the start; a short length ends in
    // a short row.
    let short = project.text("hexdump", &["0x100000ac0", "--len", "21"]);
    short.ok();
    let rows = hex_rows(&short.stdout);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, 0x100000ac0);
    assert_eq!(rows[1].1.len(), 5);
    let mut seen = rows[0].1.clone();
    seen.extend(&rows[1].1);
    assert_eq!(seen, macho_bytes(&project, 0x100000ac0, 21));
}

#[test]
fn hexdump_json_has_the_start_the_length_and_one_hex_string() {
    let project = Project::fixture("objc-sample");
    let answer = project
        .json("hexdump", &["0x100000ab8", "--len", "40"])
        .json();
    assert_eq!(answer["command"], "hexdump");
    assert_eq!(answer["address"], "0x100000ab8");
    assert_eq!(answer["length"], 40);
    assert_eq!(answer["truncated"], false);
    let expected: String = macho_bytes(&project, 0x100000ab8, 40)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(answer["bytes"], expected.as_str());
    // The default length.
    let answer = project.json("hexdump", &["0x100000ab8"]).json();
    assert_eq!(answer["length"], 256);
    assert_eq!(answer["bytes"].as_str().unwrap().len(), 512);
}

#[test]
fn hexdump_follows_names_and_renames() {
    let project = Project::fixture("arm64-symbolized");
    project.rename("0x1000004a0", "helper_renamed");
    let by_name = project
        .json("hexdump", &["helper_renamed", "--len", "16"])
        .json();
    let by_address = project
        .json("hexdump", &["0x1000004a0", "--len", "16"])
        .json();
    assert_eq!(by_name["address"], "0x1000004a0");
    assert_eq!(by_name["bytes"], by_address["bytes"]);
    let expected: String = macho_bytes(&project, 0x1000004a0, 16)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(by_name["bytes"], expected.as_str());
    let offset = project
        .json("hexdump", &["helper_renamed+8", "--len", "4"])
        .json();
    assert_eq!(offset["address"], "0x1000004a8");
}

#[test]
fn hexdump_reads_elf_projects() {
    for (fixture, place, address) in [
        ("elf-x86_64-sample", "sum_to", 0x2012d0_u64),
        ("elf-aarch64-sample", "sum_to", 0x2102dc),
    ] {
        let project = Project::fixture(fixture);
        let dump = project.text("hexdump", &[place, "--len", "48"]);
        dump.ok();
        let rows = hex_rows(&dump.stdout);
        assert_eq!(rows.len(), 3, "{fixture}: {}", dump.stdout);
        assert_eq!(rows[0].0, address);
        let seen: Vec<u8> = rows.iter().flat_map(|row| row.1.clone()).collect();
        assert_eq!(seen, elf_bytes(&project, address, 48), "{fixture}");
    }
}

#[test]
fn hexdump_near_the_end_of_a_section_is_cut_and_marked() {
    let project = Project::fixture("arm64-symbolized");
    // `__text` is 0x94 bytes at 0x100000460: it ends at 0x1000004f4.
    let answer = project
        .json("hexdump", &["0x1000004f0", "--len", "16"])
        .json();
    assert_eq!(answer["length"], 4);
    assert_eq!(answer["truncated"], true);
    let expected: String = macho_bytes(&project, 0x1000004f0, 4)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(answer["bytes"], expected.as_str());

    let dump = project.text("hexdump", &["0x1000004f0", "--len", "16"]);
    dump.ok();
    let rows = hex_rows(&dump.stdout);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1.len(), 4);
    assert!(dump.stdout.contains("truncated"), "{}", dump.stdout);

    // The last byte of the section: one byte, cut.
    let last = project
        .json("hexdump", &["0x1000004f3", "--len", "2"])
        .json();
    assert_eq!(last["length"], 1);
    assert_eq!(last["truncated"], true);
    // A range that ends exactly at the end of the section is whole.
    let exact = project
        .json("hexdump", &["0x1000004e4", "--len", "16"])
        .json();
    assert_eq!(exact["length"], 16);
    assert_eq!(exact["truncated"], false);
}

#[test]
fn hexdump_of_an_address_that_is_not_mapped_is_an_error() {
    let project = Project::fixture("arm64-symbolized");
    for place in ["0x10", "0x100000000", "0xffffffffffffff00"] {
        let error = project.json("hexdump", &[place]).error();
        assert_eq!(error["code"], "address_not_mapped", "{place}: {error}");
        let message = error["message"].as_str().expect("message");
        assert!(
            message.contains(place.trim_start_matches("0x")),
            "{message}"
        );
    }
    let project = Project::fixture("elf-x86_64-sample");
    let error = project.json("hexdump", &["0x10"]).error();
    assert_eq!(error["code"], "address_not_mapped");
    // Text mode reports it the same way, on stderr, with no output.
    let text = project.text("hexdump", &["0x10"]);
    assert_eq!(text.code, Some(1), "{text:?}");
    assert!(text.stdout.is_empty(), "{text:?}");
    assert!(text.stderr.contains("address_not_mapped"), "{text:?}");
}

#[test]
fn hexdump_len_has_a_default_and_an_upper_limit() {
    // 20000 words of code: 80,000 bytes in `__text`.
    let words = vec![NOP; 20_000];
    let project = Project::of_bytes(
        "longcode",
        &macho_with_text(&words, &[("_start", MACHO_TEXT)]),
    );
    let place = format!("{MACHO_TEXT:#x}");
    let whole = project
        .json("hexdump", &[place.as_str(), "--len", "65536"])
        .json();
    assert_eq!(whole["length"], 65_536);
    assert_eq!(whole["truncated"], false);
    assert_eq!(whole["bytes"].as_str().unwrap().len(), 2 * 65_536);
    // The text form prints every row.
    let text = project.text("hexdump", &[place.as_str(), "--len", "65536"]);
    text.ok();
    assert_eq!(hex_rows(&text.stdout).len(), 4096);

    for len in ["0", "65537", "1000000", "-1", "nope"] {
        let result = project.json("hexdump", &[place.as_str(), "--len", len]);
        assert_ne!(result.code, Some(0), "--len {len}: {result:?}");
        assert!(result.stdout.is_empty(), "--len {len}: {result:?}");
    }
    for len in ["0", "65537"] {
        let error = project
            .json("hexdump", &[place.as_str(), "--len", len])
            .error();
        assert_eq!(error["code"], "invalid_args", "--len {len}");
    }
}

// ---------------------------------------------------------------------------
// `explain`
// ---------------------------------------------------------------------------

fn explain(project: &Project, place: &str) -> Value {
    project.json("explain", &[place]).json()
}

/// The first operand of `answer` of the given kind.
fn operand<'a>(answer: &'a Value, kind: &str) -> &'a Value {
    answer["operands"]
        .as_array()
        .expect("operands")
        .iter()
        .find(|operand| operand["kind"] == kind)
        .unwrap_or_else(|| panic!("no {kind} operand: {answer}"))
}

fn target<'a>(answer: &'a Value, kind: &str) -> &'a Value {
    answer["targets"]
        .as_array()
        .expect("targets")
        .iter()
        .find(|target| target["kind"] == kind)
        .unwrap_or_else(|| panic!("no {kind} target: {answer}"))
}

#[test]
fn explain_a_call_on_arm64() {
    let project = Project::fixture("elf-aarch64-sample");
    let answer = explain(&project, "0x210304");
    assert_eq!(answer["command"], "explain");
    assert_eq!(answer["address"], "0x210304");
    assert_eq!(answer["size"], 4);
    assert_eq!(answer["bytes"], "f4ffff97");
    assert_eq!(answer["mnemonic"], "bl");
    assert_eq!(answer["text"], "bl 0x2102d4");
    assert_eq!(answer["class"], "call");
    assert_eq!(answer["indirect"], false);
    let label = operand(&answer, "label");
    assert_eq!(label["address"], "0x2102d4");
    let call = target(&answer, "call");
    assert_eq!(call["address"], "0x2102d4");
    assert_eq!(call["name"], "add_bias");
    // The function that holds it, and the offset in it.
    assert_eq!(answer["function"]["name"], "sum_to");
    assert_eq!(answer["function"]["address"], "0x2102dc");
    assert_eq!(answer["function"]["offset"], "0x28");
    // What the project records from this address.
    assert_eq!(answer["references_from"]["total"], 1);
    assert_eq!(answer["references_from"]["items"][0]["kind"], "call");
    assert_eq!(
        answer["references_from"]["items"][0]["target"],
        "function:0x2102d4"
    );
    assert_eq!(answer["references_to"]["total"], 0);

    // A rename shows in the name at the target and in the function.
    project.rename("0x2102d4", "bias_adder");
    project.rename("0x2102dc", "accumulate");
    let renamed = explain(&project, "0x210304");
    assert_eq!(target(&renamed, "call")["name"], "bias_adder");
    assert_eq!(renamed["function"]["name"], "accumulate");
}

#[test]
fn explain_a_conditional_branch_on_arm64() {
    let project = Project::fixture("elf-aarch64-sample");
    let answer = explain(&project, "0x2102f0");
    assert_eq!(answer["mnemonic"], "b.lt");
    assert_eq!(answer["class"], "conditional_branch");
    let branch = target(&answer, "branch");
    assert_eq!(branch["address"], "0x21031c");
    assert_eq!(answer["function"]["name"], "sum_to");
    assert_eq!(answer["function"]["offset"], "0x14");
    // Seen from the other end: the branch is a reference to its target.
    let at_target = explain(&project, "0x21031c");
    let from: Vec<&str> = at_target["references_to"]["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item["from"].as_str().unwrap())
        .collect();
    assert!(from.contains(&"0x2102f0"), "{at_target}");
}

#[test]
fn explain_a_return_and_an_instruction_the_decoder_does_not_class() {
    let project = Project::fixture("elf-aarch64-sample");
    let ret = explain(&project, "0x2102d8");
    assert_eq!(ret["mnemonic"], "ret");
    assert_eq!(ret["class"], "return");
    assert_eq!(ret["targets"], serde_json::json!([]));
    // A plain `add`: the decoder gives no class, and none is made up.
    let add = explain(&project, "0x2102d4");
    assert_eq!(add["mnemonic"], "add");
    assert_eq!(add["class"], Value::Null);
    let text = project.text("explain", &["0x2102d4"]);
    text.ok();
    assert!(
        !text.stdout.lines().any(|line| line.starts_with("class:")),
        "{}",
        text.stdout
    );
}

/// A Mach-O with an arm64 function that calls, branches on a condition and
/// loads a value from the literal pool after its code, then a second
/// function whose name is the one given.
fn explain_sample(callee: &str) -> Vec<u8> {
    let words = [
        0xa9bf_7bfd, // 0x100001000 stp x29, x30, [sp, #-16]!
        0x9400_0007, // 0x100001004 bl 0x100001020
        0x5400_0060, // 0x100001008 b.eq 0x100001014
        0x5800_0081, // 0x10000100c ldr x1, 0x10000101c
        0xd280_0020, // 0x100001010 mov x0, #1
        0xa8c1_7bfd, // 0x100001014 ldp x29, x30, [sp], #16
        RET,         // 0x100001018 ret
        0x1234_5678, // 0x10000101c the literal
        0xd280_0060, // 0x100001020 mov x0, #3
        RET,         // 0x100001024 ret
    ];
    macho_with_text(
        &words,
        &[("_start", MACHO_TEXT), (callee, MACHO_TEXT + 0x20)],
    )
}

#[test]
fn explain_a_call_a_branch_and_a_pc_relative_load_on_arm64() {
    let project = Project::of_bytes("sample", &explain_sample("_callee"));
    let call = explain(&project, "0x100001004");
    assert_eq!(call["mnemonic"], "bl");
    assert_eq!(call["class"], "call");
    assert_eq!(target(&call, "call")["address"], "0x100001020");
    assert_eq!(target(&call, "call")["name"], "_callee");
    assert_eq!(call["function"]["name"], "_start");
    assert_eq!(call["function"]["offset"], "0x4");

    let branch = explain(&project, "0x100001008");
    assert_eq!(branch["mnemonic"], "b.eq");
    assert_eq!(branch["class"], "conditional_branch");
    assert_eq!(target(&branch, "branch")["address"], "0x100001014");

    let load = explain(&project, "0x10000100c");
    assert_eq!(load["mnemonic"], "ldr");
    assert_eq!(load["class"], Value::Null);
    assert_eq!(operand(&load, "register")["register"], "x1");
    let literal = target(&load, "data");
    assert_eq!(literal["address"], "0x10000101c");
    assert_eq!(operand(&load, "immediate")["hex"], "0x10000101c");
    assert_eq!(load["function"]["name"], "_start");
    assert_eq!(load["function"]["offset"], "0xc");
}

#[test]
fn explain_a_call_and_a_rip_relative_operand_on_x86_64() {
    let project = Project::fixture("elf-x86_64-sample");
    let call = explain(&project, "0x2012e3");
    assert_eq!(call["mnemonic"], "call");
    assert_eq!(call["size"], 5);
    assert_eq!(call["bytes"], "e8d8ffffff");
    assert_eq!(call["class"], "call");
    assert_eq!(call["indirect"], false);
    assert_eq!(target(&call, "call")["address"], "0x2012c0");
    assert_eq!(target(&call, "call")["name"], "add_bias");
    assert_eq!(call["function"]["name"], "sum_to");
    assert_eq!(call["function"]["offset"], "0x13");

    // `mov edi, dword ptr [rip + 0x10c9]`.
    let load = explain(&project, "0x201311");
    assert_eq!(load["mnemonic"], "mov");
    assert_eq!(load["bytes"], "8b3dc9100000");
    let memory = operand(&load, "memory");
    assert_eq!(memory["base"], "rip");
    assert_eq!(memory["index"], Value::Null);
    assert_eq!(memory["displacement"], 0x10c9);
    assert_eq!(memory["displacement_hex"], "0x10c9");
    let data = target(&load, "data");
    assert_eq!(data["address"], "0x2023e0");
    assert_eq!(data["name"], "sample_sink");
    assert_eq!(operand(&load, "register")["register"], "edi");
}

#[test]
fn explain_gives_the_parts_of_operands() {
    let project = Project::fixture("elf-x86_64-sample");
    // `lea eax, [rcx + rcx*2]`
    let lea = explain(&project, "0x201375");
    let memory = operand(&lea, "memory");
    assert_eq!(memory["base"], "rcx");
    assert_eq!(memory["index"], "rcx");
    assert_eq!(memory["scale"], 2);
    assert_eq!(memory["displacement"], 0);
    // `add edi, 4`
    let add = explain(&project, "0x201317");
    let immediate = operand(&add, "immediate");
    assert_eq!(immediate["hex"], "0x4");
    assert_eq!(immediate["decimal"], "4");
    // A negative immediate in both spellings: `add eax, 0xfffffffd`.
    let negative = explain(&project, "0x201378");
    let immediate = operand(&negative, "immediate");
    assert_eq!(immediate["decimal"], "-3");
    assert_eq!(immediate["hex"], "-0x3");
    // `ret`
    let ret = explain(&project, "0x2012fc");
    assert_eq!(ret["class"], "return");
    assert_eq!(ret["operands"], serde_json::json!([]));
    // `jne`, direct.
    let jne = explain(&project, "0x2012f0");
    assert_eq!(jne["class"], "conditional_branch");
    assert_eq!(target(&jne, "branch")["address"], "0x2012e0");
}

#[test]
fn explain_text_has_one_line_per_part() {
    let project = Project::fixture("elf-x86_64-sample");
    let text = project.text("explain", &["0x2012e3"]);
    text.ok();
    let field = |key: &str| -> String {
        text.stdout
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .unwrap_or_else(|| panic!("no `{key}` line:\n{}", text.stdout))
            .trim()
            .to_string()
    };
    assert_eq!(field("address:"), "0x2012e3");
    assert_eq!(field("bytes:"), "e8 d8 ff ff ff");
    assert_eq!(field("instruction:"), "call 0x2012c0");
    assert_eq!(field("class:"), "call");
    assert_eq!(field("function:"), "sum_to+0x13 (0x2012d0)");
    assert!(
        field("target:").contains("0x2012c0 add_bias"),
        "{}",
        text.stdout
    );
    assert!(
        text.stdout.contains("call -> function:0x2012c0"),
        "{}",
        text.stdout
    );
}

#[test]
fn explain_lists_the_references_to_an_address() {
    let project = Project::fixture("elf-x86_64-sample");
    let answer = explain(&project, "0x2012c0");
    let from: Vec<&str> = answer["references_to"]["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item["from"].as_str().unwrap())
        .collect();
    assert_eq!(answer["references_to"]["total"], 1);
    assert_eq!(from, ["0x2012e3"]);
    assert_eq!(answer["references_to"]["items"][0]["kind"], "call");
}

#[test]
fn explain_on_macho_gives_names_from_the_project() {
    let project = Project::fixture("arm64-symbolized");
    project.rename("0x100000460", "total_of_two");
    let call = explain(&project, "0x1000004dc");
    assert_eq!(call["mnemonic"], "bl");
    assert_eq!(call["class"], "call");
    assert_eq!(target(&call, "call")["name"], "total_of_two");
    assert_eq!(call["function"]["name"], "_main");
    assert_eq!(call["function"]["offset"], "0x24");
    // A call through a stub names the stub's import in the annotations.
    let stub = explain(&project, "0x1000004d0");
    assert!(
        stub["annotations"]
            .as_array()
            .expect("annotations")
            .iter()
            .any(|annotation| annotation.as_str().unwrap().contains("_puts")),
        "{stub}"
    );
}

#[test]
fn explain_of_data_and_of_an_unmapped_address_are_errors() {
    for fixture in ["arm64-symbolized", "elf-x86_64-sample"] {
        let project = Project::fixture(fixture);
        let data = if fixture == "arm64-symbolized" {
            "0x100000500"
        } else {
            "0x2023e0"
        };
        let error = project.json("explain", &[data]).error();
        assert_eq!(error["code"], "decode_error", "{fixture}: {error}");
        let message = error["message"].as_str().expect("message");
        assert!(message.contains("data"), "{fixture}: {message}");
        assert!(message.contains(&data[2..]), "{fixture}: {message}");

        let error = project.json("explain", &["0x10"]).error();
        assert_eq!(error["code"], "address_not_mapped", "{fixture}: {error}");
        let text = project.text("explain", &["0x10"]);
        assert_eq!(text.code, Some(1), "{text:?}");
        assert!(text.stdout.is_empty(), "{text:?}");
    }
    let project = Project::fixture("arm64-symbolized");
    let error = project.json("explain", &["no_such"]).error();
    assert_eq!(error["code"], "symbol_not_found");
    let error = project.json("explain", &["import:_puts"]).error();
    assert_eq!(error["code"], "invalid_args");
}

// ---------------------------------------------------------------------------
// Text that comes from a binary or from the user
// ---------------------------------------------------------------------------

/// A function name with an escape sequence, a line break, a bell and a
/// right-to-left override.
const HOSTILE: &str = "bad\u{1b}[31m\nline\u{7}end\u{202e}x";
/// What the one-line rule prints for it.
const HOSTILE_ESCAPED: &str = "bad\\u{1b}[31m\\nline\\u{7}end\\u{202e}x";

/// No text of a terminal listing may carry a character that moves the
/// cursor, rings, recolors or reorders: a line break ends a row, and
/// nothing else of the C0 and C1 ranges or the bidirectional controls is
/// raw.
fn assert_safe_for_a_terminal(label: &str, text: &str) {
    for ch in text.chars() {
        let bad = (ch.is_control() && ch != '\n')
            || ('\u{200b}'..='\u{200f}').contains(&ch)
            || ('\u{202a}'..='\u{202e}').contains(&ch)
            || ('\u{2066}'..='\u{2069}').contains(&ch);
        assert!(!bad, "{label}: raw {ch:?} in\n{text}");
    }
}

#[test]
fn a_hostile_function_name_does_not_reach_the_terminal_raw() {
    let project = Project::of_bytes("hostile", &explain_sample(HOSTILE));
    // The name at the call target and at the label.
    let listing = project.text("disasm", &["--at", "0x100001000", "--count", "10"]);
    listing.ok();
    assert_safe_for_a_terminal("disasm call target", &listing.stdout);
    assert!(
        listing.stdout.contains(HOSTILE_ESCAPED),
        "{}",
        listing.stdout
    );
    let at_callee = project.text("disasm", &["--function", "0x100001020"]);
    at_callee.ok();
    assert_safe_for_a_terminal("disasm label", &at_callee.stdout);
    assert!(
        at_callee
            .stdout
            .lines()
            .any(|line| line == format!("{HOSTILE_ESCAPED}:")),
        "{}",
        at_callee.stdout
    );
    // JSON keeps the name as it is.
    let json = project
        .json("disasm", &["--function", "0x100001020"])
        .json();
    assert_eq!(json["data"]["instructions"][0]["label"], HOSTILE);

    let dump = project.text("hexdump", &["0x100001020", "--len", "8"]);
    dump.ok();
    assert_safe_for_a_terminal("hexdump", &dump.stdout);
    assert!(dump.stdout.contains(HOSTILE_ESCAPED), "{}", dump.stdout);

    let call = project.text("explain", &["0x100001004"]);
    call.ok();
    assert_safe_for_a_terminal("explain", &call.stdout);
    assert!(call.stdout.contains(HOSTILE_ESCAPED), "{}", call.stdout);
    let at_callee = project.text("explain", &["0x100001020"]);
    at_callee.ok();
    assert_safe_for_a_terminal("explain function", &at_callee.stdout);
    let json = explain(&project, "0x100001004");
    assert_eq!(target(&json, "call")["name"], HOSTILE);
}

#[test]
fn a_hostile_rename_and_comment_do_not_reach_the_terminal_raw() {
    let project = Project::of_bytes("hostile-user", &explain_sample("_callee"));
    project.rename("0x100001020", HOSTILE);
    project.comment("0x100001000", HOSTILE);
    project.comment("0x100001020", "line one\nline two\u{1b}]0;title\u{7}");

    let listing = project.text("disasm", &["--at", "0x100001000", "--count", "10"]);
    listing.ok();
    assert_safe_for_a_terminal("disasm", &listing.stdout);
    assert!(
        listing
            .stdout
            .lines()
            .any(|line| line == format!("; {HOSTILE_ESCAPED}")),
        "{}",
        listing.stdout
    );
    let function = project.text("disasm", &["--function", "0x100001020"]);
    function.ok();
    assert_safe_for_a_terminal("disasm function", &function.stdout);
    assert!(
        function
            .stdout
            .lines()
            .any(|line| line == "; line one\\nline two\\u{1b}]0;title\\u{7}"),
        "{}",
        function.stdout
    );
    // The row count does not grow with the line breaks of a comment.
    assert_eq!(instruction_lines(&function.stdout).len(), 2);
    // JSON keeps the text as it is.
    let json = project
        .json("disasm", &["--function", "0x100001020"])
        .json();
    assert_eq!(
        json["data"]["instructions"][0]["comment"],
        "line one\nline two\u{1b}]0;title\u{7}"
    );

    for command in [
        ["hexdump", "0x100001020"],
        ["explain", "0x100001004"],
        ["explain", "0x100001020"],
    ] {
        let result = project.text(command[0], &[command[1]]);
        result.ok();
        assert_safe_for_a_terminal(&command.join(" "), &result.stdout);
    }
}

// ---------------------------------------------------------------------------
// Help
// ---------------------------------------------------------------------------

#[test]
fn the_new_commands_and_flags_have_examples_in_their_help() {
    let help = |args: &[&str]| {
        let mut all = args.to_vec();
        all.push("--help");
        let result = run(&all);
        result.ok();
        result.stdout
    };
    let hexdump = help(&["hexdump"]);
    assert!(hexdump.contains("damsel hexdump"), "{hexdump}");
    assert!(hexdump.contains("--len"), "{hexdump}");
    assert!(
        hexdump.contains("65536") || hexdump.contains("65,536"),
        "{hexdump}"
    );
    let explain = help(&["explain"]);
    assert!(explain.contains("damsel explain"), "{explain}");
    let disasm = help(&["disasm"]);
    assert!(disasm.contains("--function"), "{disasm}");
    assert!(disasm.contains("--at"), "{disasm}");
    assert!(disasm.contains("damsel disasm"), "{disasm}");
}

// ---------------------------------------------------------------------------
// An arm64 Mach-O built in memory
// ---------------------------------------------------------------------------

/// Start of `__text` in an image of `macho_with_text`.
const MACHO_TEXT: u64 = 0x1_0000_1000;
const NOP: u32 = 0xd503_201f;
const RET: u32 = 0xd65f_03c0;

/// An arm64 Mach-O executable whose `__text` at `MACHO_TEXT` holds the
/// instructions `words`. The `symbols`, a name and an address each, are
/// in a `__LINKEDIT` symbol table and have no sizes.
fn macho_with_text(words: &[u32], symbols: &[(&str, u64)]) -> Vec<u8> {
    const TEXT_OFFSET: usize = 0x1000;
    const VM_BASE: u64 = 0x1_0000_0000;
    let text: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let text_size = text.len() as u64;
    let linkedit_offset = (TEXT_OFFSET + text.len()) as u64;

    let mut strings = vec![0_u8];
    let mut nlist = Vec::new();
    for &(name, address) in symbols {
        nlist.extend(u32::try_from(strings.len()).expect("strx").to_le_bytes());
        nlist.push(0x0f); // N_SECT | N_EXT
        nlist.push(1); // section 1
        nlist.extend(0_u16.to_le_bytes());
        nlist.extend(address.to_le_bytes());
        strings.extend(name.as_bytes());
        strings.push(0);
    }
    let symbol_offset = linkedit_offset;
    let string_offset = symbol_offset + nlist.len() as u64;
    let mut linkedit = nlist;
    linkedit.extend(&strings);
    linkedit.resize(linkedit.len().next_multiple_of(8), 0);
    let file_size = linkedit_offset + linkedit.len() as u64;

    let mut commands = Vec::new();
    // LC_SEGMENT_64 __TEXT with one section.
    commands.extend(0x19_u32.to_le_bytes());
    commands.extend((72_u32 + 80).to_le_bytes());
    commands.extend(*b"__TEXT\0\0\0\0\0\0\0\0\0\0");
    commands.extend(VM_BASE.to_le_bytes());
    commands.extend(linkedit_offset.to_le_bytes());
    commands.extend(0_u64.to_le_bytes());
    commands.extend(linkedit_offset.to_le_bytes());
    commands.extend(5_u32.to_le_bytes()); // maxprot r-x
    commands.extend(5_u32.to_le_bytes()); // initprot r-x
    commands.extend(1_u32.to_le_bytes()); // nsects
    commands.extend(0_u32.to_le_bytes()); // flags
    // section_64 __text.
    commands.extend(*b"__text\0\0\0\0\0\0\0\0\0\0");
    commands.extend(*b"__TEXT\0\0\0\0\0\0\0\0\0\0");
    commands.extend(MACHO_TEXT.to_le_bytes());
    commands.extend(text_size.to_le_bytes());
    commands.extend((TEXT_OFFSET as u32).to_le_bytes());
    commands.extend(2_u32.to_le_bytes()); // align 2^2
    commands.extend([0_u8; 8]); // reloff, nreloc
    commands.extend(0x8000_0400_u32.to_le_bytes()); // pure + some instructions
    commands.extend([0_u8; 12]); // reserved1..3
    // LC_SEGMENT_64 __LINKEDIT.
    commands.extend(0x19_u32.to_le_bytes());
    commands.extend(72_u32.to_le_bytes());
    commands.extend(*b"__LINKEDIT\0\0\0\0\0\0");
    commands.extend((VM_BASE + linkedit_offset).to_le_bytes());
    commands.extend((linkedit.len() as u64).to_le_bytes());
    commands.extend(linkedit_offset.to_le_bytes());
    commands.extend((linkedit.len() as u64).to_le_bytes());
    commands.extend(1_u32.to_le_bytes()); // maxprot r
    commands.extend(1_u32.to_le_bytes()); // initprot r
    commands.extend(0_u32.to_le_bytes()); // nsects
    commands.extend(0_u32.to_le_bytes()); // flags
    // LC_SYMTAB.
    commands.extend(2_u32.to_le_bytes());
    commands.extend(24_u32.to_le_bytes());
    commands.extend(u32::try_from(symbol_offset).expect("symoff").to_le_bytes());
    commands.extend(u32::try_from(symbols.len()).expect("nsyms").to_le_bytes());
    commands.extend(u32::try_from(string_offset).expect("stroff").to_le_bytes());
    commands.extend(u32::try_from(strings.len()).expect("strsize").to_le_bytes());

    let mut bytes = Vec::with_capacity(usize::try_from(file_size).expect("file size"));
    bytes.extend(0xfeed_facf_u32.to_le_bytes()); // MH_MAGIC_64
    bytes.extend(0x0100_000c_u32.to_le_bytes()); // CPU_TYPE_ARM64
    bytes.extend(0_u32.to_le_bytes()); // subtype
    bytes.extend(2_u32.to_le_bytes()); // MH_EXECUTE
    bytes.extend(3_u32.to_le_bytes()); // ncmds
    bytes.extend(
        u32::try_from(commands.len())
            .expect("sizeofcmds")
            .to_le_bytes(),
    );
    bytes.extend([0_u8; 8]); // flags, reserved
    bytes.extend(commands);
    bytes.resize(TEXT_OFFSET, 0);
    bytes.extend(text);
    bytes.extend(linkedit);
    bytes
}

// ---------------------------------------------------------------------------
// Fix round: names after a rename, instruction starts, the x86_64 encoding
// column, the bound of `--at`, the marker of a cut, data, message grammar
// ---------------------------------------------------------------------------

#[test]
fn explain_after_a_rename_shows_only_the_new_name() {
    // (fixture, rename of, old name, caller, callee start)
    for (fixture, callee, old, caller) in [
        (
            "arm64-symbolized",
            "0x100000460",
            "_exported_sum",
            "0x1000004dc",
        ),
        ("elf-x86_64-sample", "0x2012c0", "add_bias", "0x2012e3"),
        ("elf-aarch64-sample", "0x2102d4", "add_bias", "0x210304"),
    ] {
        let project = Project::fixture(fixture);
        project.rename(callee, "new_name");
        for place in [caller, callee] {
            let text = project.text("explain", &[place]);
            text.ok();
            assert!(
                !text.stdout.contains(old),
                "{fixture} {place}: {}",
                text.stdout
            );
            let json = project.json("explain", &[place]);
            json.ok();
            assert!(
                !json.stdout.contains(old),
                "{fixture} {place}: {}",
                json.stdout
            );
        }
        let call = explain(&project, caller);
        assert_eq!(target(&call, "call")["name"], "new_name", "{fixture}");
        let text = project.text("explain", &[caller]);
        assert!(
            text.stdout.contains("new_name"),
            "{fixture}: {}",
            text.stdout
        );
    }
}

#[test]
fn explain_refuses_an_address_that_is_not_an_instruction_start() {
    // arm64: not a multiple of four.
    for (fixture, place) in [
        ("arm64-symbolized", "0x1000004dd"),
        ("elf-aarch64-sample", "0x2102d5"),
    ] {
        let project = Project::fixture(fixture);
        let error = project.json("explain", &[place]).error();
        assert_eq!(error["code"], "decode_error", "{fixture}: {error}");
        let message = error["message"].as_str().expect("message");
        assert!(message.contains("aligned"), "{fixture}: {message}");
        assert!(message.contains(&place[2..]), "{fixture}: {message}");
    }
    // x86_64 inside a known function: `sub ecx, eax` is at 0x2013d2, 2 bytes.
    let project = Project::fixture("elf-x86_64-sample");
    let error = project.json("explain", &["0x2013d3"]).error();
    assert_eq!(error["code"], "decode_error");
    let message = error["message"].as_str().expect("message");
    assert!(message.contains("0x2013d2"), "{message}");
    assert!(message.contains("2 bytes"), "{message}");
    // The start itself, and its neighbours, explain.
    let at_start = explain(&project, "0x2013d2");
    assert_eq!(at_start["mnemonic"], "sub");
    assert_eq!(at_start["start_checked"], true);
    // x86_64 outside any known function: explained, and said to be unchecked.
    let padding = explain(&project, "0x2012c4");
    assert_eq!(padding["function"], Value::Null);
    assert_eq!(padding["start_checked"], false);
    let text = project.text("explain", &["0x2012c4"]);
    text.ok();
    assert!(text.stdout.contains("note:"), "{}", text.stdout);
    assert!(
        text.stdout.contains("could not be checked"),
        "{}",
        text.stdout
    );
    // M8: a memory operand with an index and no modifier has scale 1.
    let memory = operand(&padding, "memory");
    assert_eq!(memory["base"], "rax");
    assert_eq!(memory["index"], "rax");
    assert_eq!(memory["scale"], 1);
}

#[test]
fn x86_64_listing_shows_the_bytes_of_each_instruction() {
    let project = Project::fixture("elf-x86_64-sample");
    let text = project.text("disasm", &["--function", "sum_to"]);
    text.ok();
    let rows = instruction_lines(&text.stdout);
    assert!(
        !rows.iter().any(|row| row.contains("00000000")),
        "{}",
        text.stdout
    );
    let row = |address: &str| {
        rows.iter()
            .find(|row| row.trim_start().starts_with(&format!("{address} ")))
            .unwrap_or_else(|| panic!("no row at {address}"))
            .to_string()
    };
    assert!(row("0x2012d0").contains("  55  "), "{}", row("0x2012d0"));
    assert!(row("0x2012d1").contains("  41 56  "), "{}", row("0x2012d1"));
    assert!(
        row("0x2012e3").contains("  e8 d8 ff ff ff  "),
        "{}",
        row("0x2012e3")
    );
    let json = project.json("disasm", &["--function", "sum_to"]).json();
    let rows = json["data"]["instructions"].as_array().expect("rows");
    assert_eq!(rows[1]["bytes"], "4156");
    for row in rows {
        assert!(row.get("opcode").is_none(), "{row}");
        let bytes = row["bytes"].as_str().expect("bytes");
        assert_eq!(bytes.len(), 2 * row["size"].as_u64().unwrap() as usize);
    }
    // arm64 keeps its opcode word and has no `bytes`.
    let project = Project::fixture("elf-aarch64-sample");
    let json = project.json("disasm", &["--function", "add_bias"]).json();
    let rows = json["data"]["instructions"].as_array().expect("rows");
    assert_eq!(rows[0]["opcode"], 0x1100_1400_u64);
    assert!(rows[0].get("bytes").is_none());
    let text = project.text("disasm", &["--function", "add_bias"]);
    assert!(text.stdout.contains("  11001400  add"), "{}", text.stdout);
}

#[test]
fn elf_x86_64_at_with_long_instructions_keeps_the_count() {
    // `movl $0, 0x1086(%rip)` is 10 bytes: two instructions are 11 bytes.
    let project = Project::fixture("elf-x86_64-sample");
    let json = project
        .json("disasm", &["--at", "0x201350", "--count", "2"])
        .json();
    let addresses: Vec<u64> = json["data"]["instructions"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| row["address"].as_u64().unwrap())
        .collect();
    assert_eq!(addresses, [0x201350, 0x20135a]);
}

#[test]
fn at_without_count_stops_at_the_end_of_the_function() {
    let project = Project::fixture("arm64-symbolized");
    // `_helper` is 0x1000004a0 to 0x1000004b8.
    let text = project.text("disasm", &["--at", "0x1000004a4"]);
    text.ok();
    let rows = instruction_lines(&text.stdout);
    assert_eq!(rows.len(), 5, "{}", text.stdout);
    assert!(rows[4].trim_start().starts_with("0x1000004b4 "), "{rows:?}");
    assert_eq!(
        text.stdout.lines().last().unwrap(),
        "; stopped at the end of _helper"
    );
    let json = project.json("disasm", &["--at", "0x1000004a4"]).json();
    assert_eq!(json["data"]["stopped"], "function_end");
    assert_eq!(json["data"]["instruction_count"], 5);
    // `--count` is not a stop for the default: no line, no field.
    let counted = project.text("disasm", &["--at", "0x1000004a4", "--count", "3"]);
    assert!(!counted.stdout.contains("stopped"), "{}", counted.stdout);
    let json = project
        .json("disasm", &["--at", "0x1000004a4", "--count", "3"])
        .json();
    assert_eq!(json["data"]["stopped"], Value::Null);
    // An ELF project: to the end of the function, in both machines.
    let project = Project::fixture("elf-aarch64-sample");
    let json = project.json("disasm", &["--at", "0x2102dc"]).json();
    assert_eq!(json["data"]["stopped"], "function_end");
    assert_eq!(json["data"]["instruction_count"], 0x58 / 4);
    let project = Project::fixture("elf-x86_64-sample");
    let json = project.json("disasm", &["--at", "0x2012d0"]).json();
    assert_eq!(json["data"]["stopped"], "function_end");
    assert_eq!(json["data"]["instruction_count"], 22);
}

#[test]
fn at_without_count_outside_a_function_lists_256_instructions() {
    // 20000 nops, and a function that starts after the place.
    let words = vec![NOP; 20_000];
    let project = Project::of_bytes(
        "nofunction",
        &macho_with_text(&words, &[("_start", MACHO_TEXT + 0x10000)]),
    );
    let place = format!("{MACHO_TEXT:#x}");
    let text = project.text("disasm", &["--at", place.as_str()]);
    text.ok();
    assert_eq!(
        instruction_lines(&text.stdout).len(),
        256,
        "{}",
        text.stdout.len()
    );
    assert_eq!(
        text.stdout.lines().last().unwrap(),
        "; stopped after 256 instructions, pass --count for more"
    );
    let json = project.json("disasm", &["--at", place.as_str()]).json();
    assert_eq!(json["data"]["stopped"], "default_count");
    assert_eq!(json["data"]["instruction_count"], 256);
    // With a count, the count rules.
    let counted = project
        .json("disasm", &["--at", place.as_str(), "--count", "300"])
        .json();
    assert_eq!(counted["data"]["instruction_count"], 300);
    assert_eq!(counted["data"]["stopped"], Value::Null);
}

#[test]
fn at_count_must_be_from_1_to_1000000() {
    let project = Project::fixture("arm64-symbolized");
    for count in ["0", "1000001", "18446744073709551615"] {
        let error = project
            .json("disasm", &["--at", "0x1000004a0", "--count", count])
            .error();
        assert_eq!(error["code"], "invalid_args", "--count {count}: {error}");
    }
    let one = project
        .json("disasm", &["--at", "0x1000004a0", "--count", "1"])
        .json();
    assert_eq!(one["data"]["instruction_count"], 1);
}

#[test]
fn hexdump_names_the_section_that_ends_at_the_cut() {
    let project = Project::fixture("elf-x86_64-sample");
    // The dump starts in `.eh_frame_hdr`, which ends at 0x2001e0; the cut is
    // at 0x2002bc, where `.eh_frame` ends, so that is the section named.
    let dump = project.text("hexdump", &["0x200190", "--len", "700"]);
    dump.ok();
    let marker = dump
        .stdout
        .lines()
        .find(|line| line.starts_with("; truncated"))
        .expect("marker");
    assert!(marker.contains("0x2002bc"), "{marker}");
    assert!(marker.contains("(end of .eh_frame)"), "{marker}");
    assert!(!marker.contains(".eh_frame_hdr"), "{marker}");
    // A cut at the end of a section names the section.
    let dump = project.text("hexdump", &["0x2013d0", "--len", "700"]);
    dump.ok();
    let marker = dump
        .stdout
        .lines()
        .find(|line| line.starts_with("; truncated"))
        .expect("marker");
    assert!(marker.contains("(end of .text)"), "{marker}");
}

#[test]
fn hexdump_marker_gives_the_exact_end_and_dumps_show_del_as_a_dot() {
    let project = Project::fixture("arm64-symbolized");
    let dump = project.text("hexdump", &["0x1000004f0", "--len", "16"]);
    dump.ok();
    assert!(
        dump.stdout.contains("end at 0x1000004f4"),
        "{}",
        dump.stdout
    );
    // A 0x7f byte is not printable.
    let words = [0x7f7f_7f7f_u32, 0x2020_207e, RET];
    let project = Project::of_bytes("del", &macho_with_text(&words, &[("_start", MACHO_TEXT)]));
    let place = format!("{MACHO_TEXT:#x}");
    let dump = project.text("hexdump", &[place.as_str(), "--len", "12"]);
    dump.ok();
    let rows = hex_rows(&dump.stdout);
    assert_eq!(rows[0].2, "....~   .._.");
}

#[test]
fn explain_return_is_not_indirect() {
    let project = Project::fixture("elf-aarch64-sample");
    let ret = explain(&project, "0x2102d8");
    assert_eq!(ret["class"], "return");
    assert_eq!(ret["indirect"], Value::Null);
}

#[test]
fn listing_at_data_is_an_error_like_explain() {
    for (fixture, place, section) in [
        ("arm64-symbolized", "0x100000500", "__TEXT:__cstring"),
        ("elf-x86_64-sample", "0x200190", ".eh_frame_hdr"),
    ] {
        let project = Project::fixture(fixture);
        let error = project
            .json("disasm", &["--at", place, "--count", "2"])
            .error();
        assert_eq!(error["code"], "decode_error", "{fixture}: {error}");
        let message = error["message"].as_str().expect("message");
        let explained = project.json("explain", &[place]).error();
        assert_eq!(message, explained["message"].as_str().unwrap(), "{fixture}");
        assert!(message.contains(section), "{fixture}: {message}");
    }
}

#[test]
fn file_flag_messages_use_is_and_are() {
    let project = Project::fixture("arm64-symbolized");
    let message = |flags: &[&str]| {
        let mut args = vec!["--function", "0x1000004b8"];
        args.extend_from_slice(flags);
        let error = project.json("disasm", &args).error();
        assert_eq!(error["code"], "invalid_args", "{flags:?}: {error}");
        error["message"].as_str().expect("message").to_string()
    };
    let one = message(&["--bytes", "8"]);
    assert!(one.starts_with("--bytes is for"), "{one}");
    let two = message(&["--bytes", "8", "--from", "0x10"]);
    assert!(two.starts_with("--bytes, --from are for"), "{two}");
    let values = message(&["--show-values"]);
    assert!(values.starts_with("--show-values is for"), "{values}");
    // Each of the range flags is refused on a project.
    for flags in [&["--from", "0x10"][..], &["--to", "0x20"], &["--analysis"]] {
        message(flags);
    }
}

#[test]
fn a_hostile_name_with_del_c1_and_cr_does_not_reach_the_terminal_raw() {
    let name = "d\u{7f}e\u{9b}f\rg";
    let project = Project::of_bytes("hostile-del", &explain_sample(name));
    let listing = project.text("disasm", &["--function", "0x100001020"]);
    listing.ok();
    assert_safe_for_a_terminal("disasm", &listing.stdout);
    assert!(
        listing
            .stdout
            .lines()
            .any(|line| line == "d\\u{7f}e\\u{9b}f\\rg:"),
        "{}",
        listing.stdout
    );
}

#[test]
fn two_comments_on_one_address_are_two_lines_and_one_joined_json_value() {
    let project = Project::fixture("arm64-symbolized");
    project.comment("0x1000004b8", "alpha");
    project.comment("0x1000004b8", "beta");
    let text = project.text("disasm", &["--function", "0x1000004b8"]);
    text.ok();
    let lines: Vec<&str> = text.stdout.lines().collect();
    let at = lines
        .iter()
        .position(|line| *line == "; alpha")
        .expect("alpha");
    assert_eq!(lines[at + 1], "; beta");
    let json = project
        .json("disasm", &["--function", "0x1000004b8"])
        .json();
    assert_eq!(json["data"]["instructions"][0]["comment"], "alpha\nbeta");
}

#[test]
fn a_function_without_a_name_is_labelled_sub_and_hex() {
    let project = Project::fixture("arm64-stripped");
    let listing = project.text("disasm", &["--function", "0x1000004a0"]);
    listing.ok();
    assert!(
        listing.stdout.lines().any(|line| line == "sub_1000004a0:"),
        "{}",
        listing.stdout
    );
}

/// Every file named `name` under `dir`.
fn files_named(dir: &Path, name: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).expect("read dir").flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files_named(&path, name));
        } else if path.file_name().is_some_and(|file| file == name) {
            found.push(path);
        }
    }
    found
}

#[test]
fn explain_lists_a_self_reference_in_both_directions_from_either_source() {
    // `b .` refers to its own address.
    let words = [0x1400_0000_u32, RET];
    let project = Project::of_bytes(
        "selfref",
        &macho_with_text(&words, &[("_start", MACHO_TEXT)]),
    );
    let place = format!("{MACHO_TEXT:#x}");
    let answers = |project: &Project| {
        let json = explain(project, &place);
        let text = project.text("explain", &[place.as_str()]);
        text.ok();
        (json, text.stdout)
    };
    // With the navigation index, then on the stored facts alone.
    let mut seen = vec![answers(&project)];
    let dir = project.target.parent().expect("project directory");
    let indexes = files_named(dir, "nav.db");
    assert!(!indexes.is_empty(), "no navigation index was built");
    for index in indexes {
        std::fs::remove_file(index).expect("remove the index");
    }
    seen.push(answers(&project));
    for (source, (json, text)) in ["index", "facts"].iter().zip(&seen) {
        assert_eq!(json["references_from"]["total"], 1, "{source}: {json}");
        assert_eq!(json["references_to"]["total"], 1, "{source}: {json}");
        assert!(text.contains("references from: 1"), "{source}: {text}");
        assert!(text.contains("references to: 1"), "{source}: {text}");
    }
    assert_eq!(seen[0].0["references_to"], seen[1].0["references_to"]);
    assert_eq!(seen[0].0["references_from"], seen[1].0["references_from"]);
}
