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
    let rows = search_rows(
        project,
        "_main|elp|_e",
        &["--regex", "--kind", "function"],
    );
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
        vec!["--format", "json", "functions", project, "--name", "(", "--regex"],
        vec!["--format", "json", "strings", project, "--name", "(", "--regex"],
        vec!["--format", "json", "search", project, "(", "--regex"],
        vec!["--format", "json", "symbols", &binary, "--name", "(", "--regex"],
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

    assert_eq!(function_names(project, &["--name", "MAIN", "-i"]), ["_main"]);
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
    let rows = search_rows(project, "_MAIN|_E", &["--kind", "function", "-i", "--regex"]);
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
