//! Listing filters and readable names (issue #172) through the real binary
//! on checked-in fixtures: `--regex`, `-i/--ignore-case`, `-S/--smart-case`
//! on `functions`, `strings`, `search` and `symbols`; kind lists on `search`
//! and `xrefs`; comment and tag search.

use assert_cmd::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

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
        "damsel-cli-search-{name}-{}-{nanos}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

/// A copy of the `arm64-symbolized` fixture, analyzed. Its functions are
/// `__mh_execute_header`, `_exported_sum`, `_helper` and `_main`; its one
/// string is `hello from damsel`.
fn analyzed_fixture(name: &str) -> PathBuf {
    let dir = scratch_dir(name);
    let target = dir.join("arm64-symbolized");
    std::fs::copy(repo_root().join("fixtures/bin/arm64-symbolized"), &target).unwrap();
    damsel().arg("analyze").arg(&target).assert().success();
    target
}

fn run(args: &[&str]) -> std::process::Output {
    damsel().args(args).output().expect("run damsel")
}

fn json_stdout(args: &[&str]) -> Value {
    let out = run(args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("stdout is JSON")
}

fn names(rows: &Value, field: &str) -> Vec<String> {
    rows.as_array()
        .expect("rows array")
        .iter()
        .map(|row| row[field].as_str().unwrap_or("").to_string())
        .collect()
}

fn function_names(project: &str, extra: &[&str]) -> Vec<String> {
    let mut args = vec!["--format", "json", "functions", project];
    args.extend_from_slice(extra);
    names(&json_stdout(&args)["functions"], "name")
}

fn string_values(project: &str, extra: &[&str]) -> Vec<String> {
    let mut args = vec!["--format", "json", "strings", project];
    args.extend_from_slice(extra);
    names(&json_stdout(&args)["strings"], "value")
}

fn symbol_names(binary: &str, extra: &[&str]) -> Vec<String> {
    let mut args = vec!["--format", "json", "symbols", binary];
    args.extend_from_slice(extra);
    names(&json_stdout(&args)["data"], "name")
}

fn search_rows(project: &str, query: &str, extra: &[&str]) -> Value {
    let mut args = vec!["--format", "json", "search", project, query];
    args.extend_from_slice(extra);
    json_stdout(&args)["results"].clone()
}

fn function_address(project: &str, name: &str) -> String {
    let body = json_stdout(&["--format", "json", "functions", project]);
    body["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == name)
        .unwrap_or_else(|| panic!("{name} listed"))["address"]
        .as_str()
        .unwrap()
        .to_string()
}

fn fixture_binary() -> String {
    repo_root()
        .join("fixtures/bin/arm64-symbolized")
        .display()
        .to_string()
}

// ---------------------------------------------------------------------------
// CLI-F04: --regex
// ---------------------------------------------------------------------------

#[test]
fn f04_regex_filters_functions_strings_and_symbols() {
    let target = analyzed_fixture("f04-filters");
    let project = target.to_str().unwrap();

    assert_eq!(
        function_names(project, &["--name", "^_(main|helper)$", "--regex"]),
        ["_helper", "_main"]
    );
    // Unanchored: a match anywhere in the name keeps the row.
    assert_eq!(
        function_names(project, &["--name", "x.o", "--regex"]),
        ["_exported_sum"]
    );
    assert_eq!(
        string_values(project, &["--name", "h.llo .+ damsel$", "--regex"]),
        ["hello from damsel"]
    );
    assert_eq!(
        symbol_names(&fixture_binary(), &["--name", "^_ma", "--regex"]),
        ["_main"]
    );
}

#[test]
fn f04_regex_search_ranks_whole_then_start_then_other() {
    let target = analyzed_fixture("f04-rank");
    let project = target.to_str().unwrap();

    // `_main` is a whole match (0), `_exported_sum` matches at the start (1),
    // `__mh_execute_header` and `_helper` match inside the name (2).
    let rows = search_rows(project, "_main|elp|_e", &["--regex", "--kind", "function"]);
    assert_eq!(
        names(&rows, "name"),
        ["_main", "_exported_sum", "__mh_execute_header", "_helper"]
    );
}

#[test]
fn f04_invalid_regex_is_a_typed_invalid_args_error() {
    let target = analyzed_fixture("f04-invalid");
    let project = target.to_str().unwrap();
    let binary = fixture_binary();

    // Precedent for an invalid argument value: `xrefs` without an address.
    let precedent = run(&["--format", "json", "xrefs", project]);
    assert_eq!(precedent.status.code(), Some(1));

    for args in [
        vec![
            "--format",
            "json",
            "functions",
            project,
            "--name",
            "(",
            "--regex",
        ],
        vec![
            "--format", "json", "strings", project, "--name", "(", "--regex",
        ],
        vec!["--format", "json", "search", project, "(", "--regex"],
        vec![
            "--format", "json", "symbols", &binary, "--name", "(", "--regex",
        ],
    ] {
        let out = run(&args);
        assert_eq!(out.status.code(), precedent.status.code(), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}: nothing on stdout");
        let body: Value = serde_json::from_slice(&out.stderr).unwrap_or_else(|_| {
            panic!(
                "{args:?}: stderr is the JSON error envelope: {}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        assert_eq!(body["command"], "error", "{args:?}");
        assert_eq!(body["data"]["code"], "invalid_args", "{args:?}");
    }
}

// ---------------------------------------------------------------------------
// CLI-F05: -i/--ignore-case and -S/--smart-case
// ---------------------------------------------------------------------------

#[test]
fn f05_ignore_case_and_smart_case_on_functions() {
    let target = analyzed_fixture("f05-functions");
    let project = target.to_str().unwrap();
    damsel()
        .args(["annotate", project, "--function", "_helper", "--rename"])
        .arg("_HelperFn")
        .assert()
        .success();

    // Default matching stays case-sensitive.
    assert!(function_names(project, &["--name", "MAIN"]).is_empty());
    assert!(function_names(project, &["--name", "helperfn"]).is_empty());

    assert_eq!(
        function_names(project, &["--name", "MAIN", "-i"]),
        ["_main"]
    );
    assert_eq!(
        function_names(project, &["--name", "MAIN", "--ignore-case"]),
        ["_main"]
    );
    // Smart case: no upper-case letter ignores case, any upper-case letter
    // matches exactly.
    assert_eq!(
        function_names(project, &["--name", "helperfn", "-S"]),
        ["_HelperFn"]
    );
    assert!(function_names(project, &["--name", "HelperFN", "--smart-case"]).is_empty());
    assert_eq!(
        function_names(project, &["--name", "HelperFn", "-S"]),
        ["_HelperFn"]
    );
    // Both work with --regex.
    assert_eq!(
        function_names(project, &["--name", "^_MA", "--regex", "-i"]),
        ["_main"]
    );
    assert_eq!(
        function_names(project, &["--name", "^_helper", "--regex", "-S"]),
        ["_HelperFn"]
    );
    assert!(function_names(project, &["--name", "^_Helperfn$", "--regex", "-S"]).is_empty());

    // -i and -S together are rejected by clap (usage error, exit 2).
    let out = run(&["functions", project, "--name", "x", "-i", "-S"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}

#[test]
fn f05_case_flags_on_strings_search_and_symbols() {
    let target = analyzed_fixture("f05-others");
    let project = target.to_str().unwrap();
    let binary = fixture_binary();

    assert!(string_values(project, &["--name", "HELLO"]).is_empty());
    assert_eq!(
        string_values(project, &["--name", "HELLO", "-i"]),
        ["hello from damsel"]
    );
    assert!(string_values(project, &["--name", "Hello", "-S"]).is_empty());

    // search: without a flag the query is compared exactly, as today.
    assert!(
        search_rows(project, "MAIN", &["--kind", "function"])
            .as_array()
            .unwrap()
            .is_empty()
    );
    let rows = search_rows(project, "_MAIN", &["--kind", "function", "-i"]);
    assert_eq!(names(&rows, "name"), ["_main"]);
    // Ranks compare without case under -i: the exact (0) `_main` row comes
    // before the substring (2) rows.
    let rows = search_rows(
        project,
        "_MAIN|_E",
        &["--kind", "function", "-i", "--regex"],
    );
    assert_eq!(
        names(&rows, "name"),
        ["_main", "_exported_sum", "__mh_execute_header"]
    );

    // symbols: `--name` already ignored ASCII case and still does; -S makes
    // a pattern with an upper-case letter exact.
    assert_eq!(symbol_names(&binary, &["--name", "MAIN"]), ["_main"]);
    assert!(symbol_names(&binary, &["--name", "MAIN", "-S"]).is_empty());
    assert_eq!(symbol_names(&binary, &["--name", "main", "-S"]), ["_main"]);
    assert_eq!(symbol_names(&binary, &["--name", "MAIN", "-i"]), ["_main"]);
}

// ---------------------------------------------------------------------------
// CLI-F21: search --kind as a comma list
// ---------------------------------------------------------------------------

#[test]
fn f21_search_kind_takes_a_comma_list() {
    let target = analyzed_fixture("f21");
    let project = target.to_str().unwrap();

    let rows = search_rows(project, "e", &["--kind", "function,string"]);
    let mut kinds = names(&rows, "kind");
    kinds.dedup();
    assert_eq!(kinds, ["function", "string"], "{rows}");
    assert_eq!(
        names(&rows, "name"),
        [
            "__mh_execute_header",
            "_exported_sum",
            "_helper",
            "hello from damsel"
        ]
    );

    // An unknown kind in the list: the known kinds still match, one warning
    // line on stderr, success.
    let out = run(&[
        "--format",
        "json",
        "search",
        project,
        "_main",
        "--kind",
        "function,bogus",
    ]);
    assert!(out.status.success());
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(names(&body["results"], "kind"), ["function"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(stderr.contains("bogus"), "{stderr}");

    // Only unknown kinds: no rows and success, as today.
    let out = run(&["search", project, "_main", "--kind", "bogus"]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "search `_main`: 0\n");
}

// ---------------------------------------------------------------------------
// CLI-F30: xrefs --kind and --exclude-kind lists
// ---------------------------------------------------------------------------

#[test]
fn f30_xrefs_kind_and_exclude_kind_lists() {
    let target = analyzed_fixture("f30");
    let project = target.to_str().unwrap();
    // The call to `_puts` in `_main` has a call, an import and a stub xref.
    let site = "0x1000004d0";
    let kinds = |extra: &[&str]| {
        let mut args = vec!["--format", "json", "xrefs", project, "--from", site];
        args.extend_from_slice(extra);
        names(&json_stdout(&args)["xrefs"], "kind")
    };
    assert_eq!(kinds(&[]), ["call", "import", "stub"]);

    assert_eq!(kinds(&["--kind", "call,stub"]), ["call", "stub"]);
    assert_eq!(kinds(&["--exclude-kind", "import"]), ["call", "stub"]);
    assert_eq!(kinds(&["--exclude-kind", "import,stub"]), ["call"]);
    assert_eq!(
        kinds(&["--kind", "call,import", "--exclude-kind", "import"]),
        ["call"]
    );
}

// ---------------------------------------------------------------------------
// CLI-F19: search --kind comment,tag
// ---------------------------------------------------------------------------

#[test]
fn f19_search_finds_comments_and_tags_only_when_asked() {
    let target = analyzed_fixture("f19");
    let project = target.to_str().unwrap();
    let main_address = function_address(project, "_main");
    damsel()
        .args(["annotate", project, "--function", "_main"])
        .args(["--comment", "needle in main", "--tag", "needle-tag"])
        .assert()
        .success();

    let rows = search_rows(project, "needle", &["--kind", "comment"]);
    assert_eq!(rows.as_array().unwrap().len(), 1, "{rows}");
    assert_eq!(rows[0]["kind"], "comment");
    assert_eq!(rows[0]["name"], "needle in main");
    assert_eq!(rows[0]["id"], format!("function:{main_address}"));
    assert_eq!(rows[0]["address"], main_address.as_str());

    let rows = search_rows(project, "NEEDLE", &["--kind", "comment,tag", "-i"]);
    assert_eq!(names(&rows, "kind"), ["comment", "tag"], "{rows}");
    assert_eq!(names(&rows, "name"), ["needle in main", "needle-tag"]);
    assert_eq!(rows[1]["id"], format!("function:{main_address}"));

    // Without --kind, annotations are not searched: same result as before.
    let rows = search_rows(project, "needle", &[]);
    assert!(rows.as_array().unwrap().is_empty(), "{rows}");
}

// ---------------------------------------------------------------------------
// Readable names. The C++ tests never use the tools of the host: `PATH` is
// set to a directory that holds only a fake demangler written by the test,
// or to an empty directory.
// ---------------------------------------------------------------------------

/// Fake demangler: logs each run and each input line, maps `_Z3fooi` and
/// `_Z3barv`, echoes every other line. `after` runs after the loop.
#[cfg(unix)]
const FAKE_DEMANGLER: &str = r#"#!/bin/sh
printf 'run\n' >> '@LOG@/runs'
while IFS= read -r line; do
  printf '%s\n' "$line" >> '@LOG@/stdin'
  case "$line" in
    _Z3fooi) printf '%s\n' 'foo(int)' ;;
    _Z3barv) printf '%s\n' 'bar()' ;;
    *) printf '%s\n' "$line" ;;
  esac
done
@AFTER@
"#;

#[cfg(unix)]
struct FakeTools {
    path: PathBuf,
    log: PathBuf,
}

#[cfg(unix)]
impl FakeTools {
    fn new(name: &str) -> Self {
        let root = scratch_dir(name);
        let path = root.join("bin");
        let log = root.join("log");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::create_dir_all(&log).unwrap();
        Self { path, log }
    }

    fn install(&self, tool: &str, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        let file = self.path.join(tool);
        let script = script.replace("@LOG@", self.log.to_str().unwrap());
        std::fs::write(&file, script).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn demangler(&self, tool: &str, after: &str) {
        self.install(tool, &FAKE_DEMANGLER.replace("@AFTER@", after));
    }

    fn runs(&self) -> usize {
        std::fs::read_to_string(self.log.join("runs"))
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }

    fn stdin_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = std::fs::read_to_string(self.log.join("stdin"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect();
        lines.sort();
        lines
    }
}

fn run_with_path(path: &Path, args: &[&str]) -> std::process::Output {
    damsel()
        .env("PATH", path)
        .env_remove("DAMSEL_DEMANGLE_TIMEOUT_MS")
        .args(args)
        .output()
        .expect("run damsel")
}

fn json_with_path(path: &Path, args: &[&str]) -> Value {
    let out = run_with_path(path, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("stdout is JSON")
}

fn rename(project: &str, function: &str, new_name: &str) {
    damsel()
        .args(["annotate", project, "--function", function, "--rename"])
        .arg(new_name)
        .assert()
        .success();
}

fn row_at<'a>(rows: &'a Value, address: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|row| row["address"] == address)
        .unwrap_or_else(|| panic!("row at {address}: {rows}"))
}

fn analyzed_copy(fixture: &str, name: &str) -> PathBuf {
    let dir = scratch_dir(name);
    let target = dir.join(fixture);
    std::fs::copy(repo_root().join("fixtures/bin").join(fixture), &target).unwrap();
    damsel().arg("analyze").arg(&target).assert().success();
    target
}

// ---------------------------------------------------------------------------
// CLI-F09: display_name in JSON rows
// ---------------------------------------------------------------------------

#[test]
fn f09_json_rows_carry_display_name_unless_raw_names() {
    let no_tool = scratch_dir("f09-empty-path");

    // A name nothing demangles: display_name is the same text.
    let target = analyzed_fixture("f09");
    let project = target.to_str().unwrap();
    let body = json_with_path(&no_tool, &["--format", "json", "functions", project]);
    for row in body["functions"].as_array().unwrap() {
        assert_eq!(row["display_name"], row["name"], "{row}");
    }
    let body = json_with_path(
        &no_tool,
        &["--format", "json", "functions", project, "--raw-names"],
    );
    for row in body["functions"].as_array().unwrap() {
        assert!(row.get("display_name").is_none(), "{row}");
    }
    let body = json_with_path(&no_tool, &["--format", "json", "search", project, "_main"]);
    assert_eq!(body["results"][0]["display_name"], "_main");
    let body = json_with_path(
        &no_tool,
        &[
            "--format",
            "json",
            "search",
            project,
            "_main",
            "--raw-names",
        ],
    );
    assert!(body["results"][0].get("display_name").is_none());
    assert_eq!(body["results"][0]["name"], "_main");

    // A row without a name: display_name is null.
    let target = analyzed_copy("arm64-stripped", "f09-stripped");
    let body = json_with_path(
        &no_tool,
        &["--format", "json", "functions", target.to_str().unwrap()],
    );
    let unnamed = body["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"].is_null())
        .expect("an unnamed function");
    assert!(unnamed.as_object().unwrap().contains_key("display_name"));
    assert!(unnamed["display_name"].is_null());

    // Swift names: the in-tree demangler, as the text output already shows.
    let target = analyzed_copy("swift-sample", "f09-swift");
    let project = target.to_str().unwrap();
    let body = json_with_path(&no_tool, &["--format", "json", "functions", project]);
    let swift = body["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "_$s17DamselSwiftSample9publicAddyS2iF")
        .expect("publicAdd listed");
    assert_eq!(swift["display_name"], "DamselSwiftSample.publicAdd");
    // --raw-names turns the Swift text form off too.
    let out = run_with_path(&no_tool, &["functions", project, "--raw-names"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("_$s17DamselSwiftSample9publicAddyS2iF"),
        "{text}"
    );
    assert!(!text.contains("DamselSwiftSample.publicAdd"), "{text}");

    // `symbols` JSON rows carry display_name too; `--raw-names` drops it.
    let binary = repo_root().join("fixtures/bin/swift-sample");
    let binary = binary.to_str().unwrap();
    let body = json_with_path(&no_tool, &["--format", "json", "symbols", binary]);
    let rows = body["data"].as_array().unwrap();
    assert!(!rows.is_empty());
    for row in rows {
        if row["name"] == "_$s17DamselSwiftSample9publicAddyS2iF" {
            assert_eq!(row["display_name"], "DamselSwiftSample.publicAdd");
        } else if row["name"] == "_main" {
            assert_eq!(row["display_name"], "_main");
        } else {
            assert!(row["display_name"].is_string(), "{row}");
        }
    }
    let body = json_with_path(
        &no_tool,
        &["--format", "json", "symbols", binary, "--raw-names"],
    );
    for row in body["data"].as_array().unwrap() {
        assert!(row.get("display_name").is_none(), "{row}");
    }
    // The filter still sees raw names, and display_name follows the rows.
    let body = json_with_path(
        &no_tool,
        &["--format", "json", "symbols", binary, "--name", "publicAdd"],
    );
    assert_eq!(
        names(&body["data"], "display_name"),
        ["DamselSwiftSample.publicAdd"]
    );
    // `symbols` text output keeps raw names, with or without --raw-names.
    let text = run_with_path(&no_tool, &["symbols", binary]);
    let raw_text = run_with_path(&no_tool, &["symbols", binary, "--raw-names"]);
    assert!(text.status.success());
    assert_eq!(text.stdout, raw_text.stdout);
    assert!(
        String::from_utf8_lossy(&text.stdout).contains("_$s17DamselSwiftSample9publicAddyS2iF")
    );
}

#[cfg(unix)]
#[test]
fn f09_symbols_json_demangles_cxx_names_through_the_tool() {
    // No checked-in binary has an Itanium symbol, and symbol names cannot be
    // renamed, so this pins the other side: with a tool on PATH and no C++
    // name, the tool is not run and display_name is the raw name.
    let tools = FakeTools::new("f09-symbols-tools");
    tools.demangler("llvm-cxxfilt", "");
    let body = json_with_path(
        &tools.path,
        &["--format", "json", "symbols", &fixture_binary()],
    );
    for row in body["data"].as_array().unwrap() {
        assert_eq!(row["display_name"], row["name"], "{row}");
    }
    assert_eq!(tools.runs(), 0, "no C++ name, no tool run");
}

// ---------------------------------------------------------------------------
// CLI-F10: C++ names through llvm-cxxfilt / c++filt on PATH
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn f10_cxx_names_demangle_through_one_tool_run() {
    let target = analyzed_fixture("f10");
    let project = target.to_str().unwrap();
    let helper = function_address(project, "_helper");
    let exported = function_address(project, "_exported_sum");
    // Mach-O form (one more underscore) and the plain Itanium form.
    rename(project, "_helper", "__Z3fooi");
    rename(project, "_exported_sum", "_Z3barv");

    let tools = FakeTools::new("f10-tools");
    tools.demangler("llvm-cxxfilt", "");
    // llvm-cxxfilt comes first; this one must not be used.
    tools.install(
        "c++filt",
        "#!/bin/sh\nwhile IFS= read -r line; do echo WRONG; done\n",
    );

    let out = run_with_path(&tools.path, &["functions", project]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("foo(int)"), "{text}");
    assert!(text.contains("bar()"), "{text}");
    assert!(!text.contains("__Z3fooi"), "{text}");
    assert!(!text.contains("WRONG"), "{text}");
    assert_eq!(tools.runs(), 1, "one tool run per command");
    // The extra Mach-O underscore is stripped before sending.
    assert_eq!(tools.stdin_lines(), ["_Z3barv", "_Z3fooi"]);

    let body = json_with_path(&tools.path, &["--format", "json", "functions", project]);
    assert_eq!(
        row_at(&body["functions"], &helper)["display_name"],
        "foo(int)"
    );
    assert_eq!(row_at(&body["functions"], &helper)["name"], "__Z3fooi");
    assert_eq!(
        row_at(&body["functions"], &exported)["display_name"],
        "bar()"
    );
    assert_eq!(tools.runs(), 2);

    // --raw-names: raw names, and the tool is not run.
    let out = run_with_path(&tools.path, &["functions", project, "--raw-names"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("__Z3fooi"), "{text}");
    assert!(!text.contains("foo(int)"), "{text}");
    assert_eq!(tools.runs(), 2);

    // c++filt is used when llvm-cxxfilt is absent.
    let only_cxxfilt = FakeTools::new("f10-cxxfilt");
    only_cxxfilt.demangler("c++filt", "");
    let out = run_with_path(&only_cxxfilt.path, &["functions", project]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("foo(int)"));
    assert_eq!(only_cxxfilt.runs(), 1);
}

#[cfg(unix)]
#[test]
fn f10_falls_back_to_raw_names_when_the_tool_is_missing_or_fails() {
    let target = analyzed_fixture("f10-fallback");
    let project = target.to_str().unwrap();
    rename(project, "_helper", "__Z3fooi");

    let no_tool = scratch_dir("f10-empty-path");
    let baseline = run_with_path(&no_tool, &["functions", project]);
    assert!(baseline.status.success());
    let baseline_text = String::from_utf8_lossy(&baseline.stdout).into_owned();
    assert!(baseline_text.contains("__Z3fooi"), "{baseline_text}");
    assert!(baseline.stderr.is_empty());

    let cases = [
        ("f10-fails", "exit 1"),
        ("f10-extra-line", "printf 'extra\\n'"),
        ("f10-slow", "exec /bin/sleep 30"),
    ];
    for (name, after) in cases {
        let tools = FakeTools::new(name);
        tools.demangler("c++filt", after);
        let started = std::time::Instant::now();
        let out = damsel()
            .env("PATH", &tools.path)
            .env("DAMSEL_DEMANGLE_TIMEOUT_MS", "500")
            .args(["functions", project])
            .output()
            .unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "{name}"
        );
        assert_eq!(out.status.code(), baseline.status.code(), "{name}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            baseline_text,
            "{name}: raw names, nothing else on stdout"
        );
        assert_eq!(tools.runs(), 1, "{name}");
    }
}

#[cfg(unix)]
#[test]
fn f10_only_printable_non_space_names_are_sent() {
    let target = analyzed_fixture("f10-printable");
    let project = target.to_str().unwrap();
    rename(project, "_helper", "_Z3foo i");
    rename(project, "_exported_sum", "_Z3bar\tv");
    rename(project, "_main", "_Z1x\n_Z3barv");
    rename(project, "__mh_execute_header", "__Z3fooi");

    let tools = FakeTools::new("f10-printable-tools");
    tools.demangler("llvm-cxxfilt", "");
    let body = json_with_path(&tools.path, &["--format", "json", "functions", project]);
    assert_eq!(tools.stdin_lines(), ["_Z3fooi"]);
    for row in body["functions"].as_array().unwrap() {
        if row["name"] == "__Z3fooi" {
            assert_eq!(row["display_name"], "foo(int)");
        } else {
            assert_eq!(row["display_name"], row["name"], "{row}");
        }
    }
}

// ---------------------------------------------------------------------------
// CLI-F18: search matches display names
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn f18_search_matches_raw_and_display_names() {
    let target = analyzed_fixture("f18");
    let project = target.to_str().unwrap();
    rename(project, "_helper", "__Z3fooi");
    rename(project, "_exported_sum", "_Afoo(int)");

    let tools = FakeTools::new("f18-tools");
    tools.demangler("llvm-cxxfilt", "");
    let search = |path: &Path, query: &str, extra: &[&str]| {
        let mut args = vec![
            "--format", "json", "search", project, query, "--kind", "function",
        ];
        args.extend_from_slice(extra);
        json_with_path(path, &args)["results"].clone()
    };

    // `__Z3fooi` matches through its display name, exactly (rank 0), so it
    // comes before the substring match `_Afoo(int)` (rank 2).
    let rows = search(&tools.path, "foo(int)", &[]);
    assert_eq!(names(&rows, "name"), ["__Z3fooi", "_Afoo(int)"], "{rows}");
    assert_eq!(rows[0]["display_name"], "foo(int)");
    assert_eq!(tools.runs(), 1, "one tool run per search");

    // Case is ignored on the display name too: `foo(int)` starts with the
    // query (rank 1), `_Afoo(int)` contains it (rank 2).
    let rows = search(&tools.path, "FOO(", &["-i"]);
    assert_eq!(names(&rows, "name"), ["__Z3fooi", "_Afoo(int)"], "{rows}");

    // --raw-names matches raw names only, and does not run the tool.
    let rows = search(&tools.path, "foo(int)", &["--raw-names"]);
    assert_eq!(names(&rows, "name"), ["_Afoo(int)"], "{rows}");
    assert_eq!(tools.runs(), 2);

    // Without a tool the raw name is all there is.
    let no_tool = scratch_dir("f18-empty-path");
    let rows = search(&no_tool, "foo(int)", &[]);
    assert_eq!(names(&rows, "name"), ["_Afoo(int)"], "{rows}");
}

/// CLI-F18 is a default change: `search` also matches readable Swift names.
/// `--raw-names` gives exactly the rows `main` (ba9845c) gave; the ids below
/// come from that binary on this fixture.
#[test]
fn f18_raw_names_search_on_swift_gives_the_old_rows() {
    let no_tool = scratch_dir("f18-swift-empty-path");
    let target = analyzed_copy("swift-sample", "f18-swift");
    let project = target.to_str().unwrap();
    let ids = |query: &str, extra: &[&str]| {
        let mut args = vec!["--format", "json", "search", project, query];
        args.extend_from_slice(extra);
        let body = json_with_path(&no_tool, &args);
        let ids = names(&body["results"], "id");
        assert_eq!(body["count"], ids.len(), "{body}");
        ids
    };

    let old_swift = [
        "function:0x100000908",
        "function:0x1000009ec",
        "function:0x100000840",
        "symbol:_$s17DamselSwiftSample4seedSivp",
    ];
    assert_eq!(ids("Swift", &["--raw-names"]), old_swift);
    assert_eq!(
        ids("init", &["--raw-names"]),
        [
            "function:0x100000870",
            "import:_$ss27_allocateUninitializedArrayySayxG_BptBwlF",
        ]
    );
    assert_eq!(ids("e", &["--kind", "import", "--raw-names"]).len(), 11);

    // By default the readable names match too: more rows, the old ones kept.
    let default_rows = ids("Swift", &[]);
    assert!(default_rows.len() > old_swift.len(), "{default_rows:?}");
    for id in old_swift {
        assert!(default_rows.iter().any(|row| row == id), "{id}");
    }
}

/// `symbols --name` ignores ASCII case by default (as before #172); `-i`
/// ignores case (Unicode); `-S` matches exactly when the pattern has an
/// upper-case letter, so it is stricter than the default there.
#[test]
fn f05_symbols_case_modes_are_deliberate() {
    let binary = fixture_binary();
    assert_eq!(symbol_names(&binary, &["--name", "MAIN"]), ["_main"]);
    assert_eq!(symbol_names(&binary, &["--name", "main"]), ["_main"]);
    assert_eq!(symbol_names(&binary, &["--name", "MAIN", "-i"]), ["_main"]);
    assert!(symbol_names(&binary, &["--name", "MAIN", "-S"]).is_empty());
    assert!(symbol_names(&binary, &["--name", "_Main", "-S"]).is_empty());
    assert_eq!(symbol_names(&binary, &["--name", "main", "-S"]), ["_main"]);
    assert_eq!(symbol_names(&binary, &["--name", "_main", "-S"]), ["_main"]);
}

/// A zero or non-numeric `DAMSEL_DEMANGLE_TIMEOUT_MS` falls back to the
/// default limit: the tool still runs and its names are used.
#[cfg(unix)]
#[test]
fn f10_bad_timeout_values_fall_back_to_the_default() {
    let target = analyzed_fixture("f10-timeout-env");
    let project = target.to_str().unwrap();
    rename(project, "_helper", "__Z3fooi");
    for value in ["0", "abc", "", "-5"] {
        let tools = FakeTools::new("f10-timeout-env-tools");
        tools.demangler("llvm-cxxfilt", "");
        let out = damsel()
            .env("PATH", &tools.path)
            .env("DAMSEL_DEMANGLE_TIMEOUT_MS", value)
            .args(["functions", project])
            .output()
            .unwrap();
        assert!(out.status.success(), "{value:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("foo(int)"), "{value:?}: {text}");
        assert_eq!(tools.runs(), 1, "{value:?}");
    }
}

/// SIGPIPE is ignored only while the tool runs. Whatever way the run ends
/// (success, failure, timeout, spawn failure), a closed stdout afterwards
/// still ends the process by SIGPIPE, as `damsel functions x | head -1`
/// always did, with nothing on stderr.
#[cfg(unix)]
#[test]
fn f10_closed_stdout_still_ends_by_sigpipe_after_the_tool_runs() {
    use std::os::unix::process::ExitStatusExt;

    const SIGPIPE: i32 = 13;
    let target = analyzed_fixture("f10-sigpipe");
    let project = target.to_str().unwrap();
    rename(project, "_helper", "__Z3fooi");

    let cases = [
        ("ok", Some("")),
        ("fails", Some("exit 1")),
        ("slow", Some("exec /bin/sleep 30")),
        ("no-tool", None),
    ];
    for (name, after) in cases {
        let tools = FakeTools::new(&format!("f10-sigpipe-{name}"));
        if let Some(after) = after {
            tools.demangler("llvm-cxxfilt", after);
        }
        let (reader, writer) = std::io::pipe().expect("pipe");
        drop(reader);
        let out = std::process::Command::new(assert_cmd::cargo::cargo_bin("damsel-cli"))
            .env("PATH", &tools.path)
            .env("DAMSEL_DEMANGLE_TIMEOUT_MS", "300")
            .args(["functions", project])
            .stdout(writer)
            .stderr(std::process::Stdio::piped())
            .output()
            .unwrap();
        assert_eq!(
            out.status.signal(),
            Some(SIGPIPE),
            "{name}: {:?} stderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.stderr.is_empty(), "{name}");
    }

    // Spawn failure: an executable whose interpreter does not exist.
    let tools = FakeTools::new("f10-sigpipe-spawn");
    tools.install("llvm-cxxfilt", "#!/nonexistent/interpreter\n");
    let (reader, writer) = std::io::pipe().expect("pipe");
    drop(reader);
    let out = std::process::Command::new(assert_cmd::cargo::cargo_bin("damsel-cli"))
        .env("PATH", &tools.path)
        .args(["functions", project])
        .stdout(writer)
        .stderr(std::process::Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(out.status.signal(), Some(SIGPIPE), "spawn failure");
    assert!(out.stderr.is_empty());
}
