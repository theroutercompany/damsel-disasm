//! `damsel annotate` and `damsel import-symbols`: comments on any address,
//! list filters, rename by pattern, export and import, symbols from CSV or
//! IDC.
//!
//! The fixture is `arm64-symbolized`: `_exported_sum` at 0x100000460,
//! `_helper` at 0x1000004a0 and `_main` at 0x1000004b8 (to 0x1000004f4).

use assert_cmd::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const SUM: &str = "0x100000460";
const HELPER: &str = "0x1000004a0";
const MAIN: &str = "0x1000004b8";
const MAIN_MID: &str = "0x1000004c0";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn scratch(name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "damsel-annotate-{name}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

/// An analyzed copy of a fixture binary; the project directory.
fn project_of(fixture: &str, name: &str) -> PathBuf {
    let dir = scratch(name);
    let target = dir.join(fixture);
    std::fs::copy(repo_root().join("fixtures/bin").join(fixture), &target).unwrap();
    damsel().arg("analyze").arg(&target).assert().success();
    dir.join(format!("{fixture}.damsel"))
}

fn project(name: &str) -> PathBuf {
    project_of("arm64-symbolized", name)
}

struct Run {
    code: Option<i32>,
    out: String,
    err: String,
}

impl Run {
    fn ok(&self) -> bool {
        self.code == Some(0)
    }
    fn json(&self) -> Value {
        serde_json::from_str(&self.out)
            .unwrap_or_else(|error| panic!("stdout is not JSON ({error}): {}", self.out))
    }
}

fn run_with(envs: &[(&str, &str)], args: &[&str]) -> Run {
    let mut command = damsel();
    command.args(args);
    for (key, value) in envs {
        command.env(key, value);
    }
    let output = command.output().expect("run damsel-cli");
    Run {
        code: output.status.code(),
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn run(args: &[&str]) -> Run {
    run_with(&[], args)
}

fn annotate(project: &Path, rest: &[&str]) -> Run {
    let project = project.to_str().unwrap();
    let mut args = vec!["annotate", project];
    args.extend_from_slice(rest);
    run(&args)
}

fn annotate_as(actor: &str, project: &Path, rest: &[&str]) -> Run {
    let project = project.to_str().unwrap();
    let mut args = vec!["annotate", project];
    args.extend_from_slice(rest);
    run_with(&[("DAMSEL_ACTOR", actor)], &args)
}

fn listed(project: &Path) -> Vec<Value> {
    let run = annotate(project, &["--list", "--format", "json"]);
    assert!(run.ok(), "{}", run.err);
    run.json()["annotations"].as_array().unwrap().clone()
}

fn names(project: &Path) -> Vec<String> {
    let run = run(&["functions", project.to_str().unwrap(), "--format", "json"]);
    assert!(run.ok(), "{}", run.err);
    run.json()["functions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|function| function["name"].as_str().map(str::to_string))
        .collect()
}

fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

// ---------------------------------------------------------------------
// A comment or tag on any address
// ---------------------------------------------------------------------

#[test]
fn at_stores_a_comment_on_an_address_inside_a_function() {
    let project = project("at-comment");
    let run = annotate(&project, &["--at", MAIN_MID, "--comment", "loads the key"]);
    assert!(run.ok(), "{}", run.err);
    assert!(run.out.contains("loads the key"), "{}", run.out);
    let rows = listed(&project);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["object"], format!("function:{MAIN_MID}"));
    assert_eq!(rows[0]["kind"], "comment");
    let text = annotate(&project, &["--list"]);
    assert!(text.out.contains("loads the key"), "{}", text.out);
}

#[test]
fn at_takes_any_place_the_resolver_accepts() {
    let project = project("at-places");
    for (place, address) in [
        ("_main+0x8", "0x1000004c0"),
        ("_helper", HELPER),
        ("1000004bch", "0x1000004bc"),
    ] {
        let run = annotate(&project, &["--at", place, "--tag", "seen"]);
        assert!(run.ok(), "{place}: {}", run.err);
        assert!(
            listed(&project)
                .iter()
                .any(|row| row["object"] == format!("function:{address}")),
            "{place} -> {address}"
        );
    }
}

#[test]
fn at_rename_is_accepted_only_at_the_start_of_a_function() {
    let project = project("at-rename");
    let refused = annotate(&project, &["--at", MAIN_MID, "--rename", "inner"]);
    assert_eq!(refused.code, Some(1));
    assert!(refused.err.contains("invalid_args"), "{}", refused.err);
    assert!(
        refused.err.contains("start of a function"),
        "{}",
        refused.err
    );
    assert!(
        listed(&project).is_empty(),
        "a refused rename writes nothing"
    );

    let accepted = annotate(&project, &["--at", "_helper", "--rename", "helper2"]);
    assert!(accepted.ok(), "{}", accepted.err);
    assert!(names(&project).contains(&"helper2".to_string()));
}

#[test]
fn at_refuses_an_import_and_a_name_that_is_not_there() {
    let project = project("at-refused");
    let missing = annotate(&project, &["--at", "no_such_name", "--comment", "x"]);
    assert_eq!(missing.code, Some(1));
    assert!(missing.err.contains("not_found"), "{}", missing.err);
    let import = annotate(&project, &["--at", "import:_nothing", "--comment", "x"]);
    assert_eq!(import.code, Some(1));
    assert!(listed(&project).is_empty());
}

#[test]
fn at_and_function_are_exclusive_and_one_is_needed() {
    let project = project("at-exclusive");
    let both = annotate(
        &project,
        &["--at", MAIN, "--function", MAIN, "--comment", "x"],
    );
    assert_eq!(both.code, Some(2), "clap usage error: {}", both.err);
    let none = annotate(&project, &["--comment", "x"]);
    assert_eq!(none.code, Some(1));
    assert!(none.err.contains("invalid_args"), "{}", none.err);
}

#[test]
fn function_still_stores_on_the_address_it_is_given() {
    let project = project("function-mid");
    let run = annotate(&project, &["--function", MAIN_MID, "--comment", "kept"]);
    assert!(run.ok(), "{}", run.err);
    assert_eq!(
        listed(&project)[0]["object"],
        format!("function:{MAIN_MID}")
    );
}

// ---------------------------------------------------------------------
// Filters for the list
// ---------------------------------------------------------------------

/// Three annotations by `cli` and one by `alice`.
fn annotated(name: &str) -> PathBuf {
    let project = project(name);
    for args in [
        ["--function", "_helper", "--rename", "helper_v2"].as_slice(),
        ["--function", MAIN_MID, "--comment", "checks the license"].as_slice(),
        ["--function", "_main", "--tag", "entry"].as_slice(),
    ] {
        assert!(annotate(&project, args).ok());
    }
    let alice = annotate_as(
        "alice",
        &project,
        &[
            "--function",
            "_exported_sum",
            "--comment",
            "adds two numbers",
        ],
    );
    assert!(alice.ok(), "{}", alice.err);
    project
}

fn kinds_and_values(rows: &[Value]) -> Vec<(String, String)> {
    rows.iter()
        .map(|row| {
            (
                row["kind"].as_str().unwrap().to_string(),
                row["value"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn filtered(project: &Path, filter: &[&str]) -> Vec<Value> {
    let mut args = vec!["--list", "--format", "json"];
    args.extend_from_slice(filter);
    let run = annotate(project, &args);
    assert!(run.ok(), "{}: {}", filter.join(" "), run.err);
    let body = run.json();
    assert_eq!(body["count"], body["annotations"].as_array().unwrap().len());
    body["annotations"].as_array().unwrap().clone()
}

#[test]
fn list_filter_by_kind_and_repeated_kind() {
    let project = annotated("filter-kind");
    let comments = filtered(&project, &["--kind", "comment"]);
    assert_eq!(comments.len(), 2);
    assert!(comments.iter().all(|row| row["kind"] == "comment"));
    let two = filtered(&project, &["--kind", "rename", "--kind", "tag"]);
    assert_eq!(
        kinds_and_values(&two),
        vec![
            ("rename".to_string(), "helper_v2".to_string()),
            ("tag".to_string(), "entry".to_string())
        ]
    );
    let bad = annotate(&project, &["--list", "--kind", "note"]);
    assert_eq!(bad.code, Some(2), "{}", bad.err);
}

#[test]
fn list_filter_by_value_text() {
    let project = annotated("filter-value");
    let rows = filtered(&project, &["--value", "licen"]);
    assert_eq!(
        kinds_and_values(&rows),
        vec![("comment".to_string(), "checks the license".to_string())]
    );
    assert!(filtered(&project, &["--value", "LICEN"]).is_empty());
    assert!(filtered(&project, &["--value", "nothing like it"]).is_empty());
    assert_eq!(filtered(&project, &["--value", ""]).len(), 4);
}

#[test]
fn list_filter_by_actor() {
    let project = annotated("filter-actor");
    let alice = filtered(&project, &["--actor", "alice"]);
    assert_eq!(alice.len(), 1);
    assert_eq!(alice[0]["actor"], "alice");
    assert_eq!(filtered(&project, &["--actor", "cli"]).len(), 3);
    assert!(filtered(&project, &["--actor", "al"]).is_empty());
}

#[test]
fn list_filter_by_function_selects_addresses_inside_it() {
    let project = annotated("filter-function");
    for target in ["_main", MAIN, MAIN_MID] {
        let rows = filtered(&project, &["--function", target]);
        let objects: Vec<_> = rows
            .iter()
            .map(|row| row["object"].as_str().unwrap())
            .collect();
        assert_eq!(
            objects,
            vec![
                format!("function:{MAIN}").as_str(),
                format!("function:{MAIN_MID}").as_str()
            ],
            "{target}"
        );
    }
    let helper = filtered(&project, &["--function", "helper_v2"]);
    assert_eq!(helper.len(), 1);
    assert_eq!(helper[0]["value"], "helper_v2");
    let missing = annotate(&project, &["--list", "--function", "no_such_function"]);
    assert_eq!(missing.code, Some(1));
    assert!(
        missing.err.contains("function_not_found"),
        "{}",
        missing.err
    );
}

#[test]
fn list_filters_combine_and_write_nothing() {
    let project = annotated("filter-combined");
    let before = std::fs::read(project.join("project.db")).unwrap();
    let rows = filtered(
        &project,
        &["--function", "_main", "--kind", "comment", "--actor", "cli"],
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["value"], "checks the license");
    assert!(
        filtered(&project, &["--function", "_main", "--actor", "alice"]).is_empty(),
        "a filter that nothing meets lists nothing"
    );
    let text = annotate(&project, &["--list", "--kind", "tag"]);
    assert_eq!(
        text.out,
        "annotations: 1\n  function:0x1000004b8 tag entry  [cli]\n"
    );
    let after = std::fs::read(project.join("project.db")).unwrap();
    assert_eq!(before, after, "listing writes nothing");
}

#[test]
fn list_filters_need_list() {
    let project = annotated("filter-needs-list");
    let run = annotate(
        &project,
        &["--kind", "tag", "--function", "_main", "--tag", "x"],
    );
    assert_eq!(run.code, Some(2), "{}", run.err);
    assert!(run.err.contains("--list"), "{}", run.err);
}

#[test]
fn unfiltered_list_is_unchanged() {
    let project = annotated("list-golden");
    let text = annotate(&project, &["--list"]);
    assert_eq!(
        text.out,
        "annotations: 4\n\
         \x20 function:0x100000460 comment adds two numbers  [alice]\n\
         \x20 function:0x1000004a0 rename helper_v2  [cli]\n\
         \x20 function:0x1000004b8 tag entry  [cli]\n\
         \x20 function:0x1000004c0 comment checks the license  [cli]\n"
    );
    let json = annotate(&project, &["--list", "--format", "json"]).json();
    assert_eq!(json["command"], "annotate");
    assert_eq!(json["action"], "list");
    assert_eq!(json["count"], 4);
    assert_eq!(
        json["annotations"][1],
        serde_json::json!({
            "object": "function:0x1000004a0",
            "kind": "rename",
            "value": "helper_v2",
            "actor": "cli",
            "source_id": 1,
        })
    );
}

#[test]
fn list_text_escapes_control_characters_in_values() {
    let project = project("list-hostile");
    let hostile = "bad\u{1b}[31m\nnext\u{202e}line";
    assert!(annotate(&project, &["--function", MAIN, "--comment", hostile]).ok());
    let text = annotate(&project, &["--list"]);
    assert!(!text.out.contains('\u{1b}'), "{:?}", text.out);
    assert!(!text.out.contains('\u{202e}'), "{:?}", text.out);
    assert_eq!(text.out.lines().count(), 2, "{:?}", text.out);
    let json = annotate(&project, &["--list", "--format", "json"]).json();
    assert_eq!(json["annotations"][0]["value"], hostile);
}

// ---------------------------------------------------------------------
// Rename by pattern
// ---------------------------------------------------------------------

const PREFIX: [&str; 4] = ["--rename-regex", "^_([a-z].*)$", "--to", "fn_$1"];

#[test]
fn pattern_rename_is_a_dry_run_without_apply() {
    let project = project("regex-dry");
    let before = std::fs::read(project.join("project.db")).unwrap();
    let run = annotate(&project, &PREFIX);
    assert!(run.ok(), "{}", run.err);
    assert!(run.out.contains("_helper -> fn_helper"), "{}", run.out);
    assert!(run.out.contains("_main -> fn_main"), "{}", run.out);
    assert!(
        run.out.contains("_exported_sum -> fn_exported_sum"),
        "{}",
        run.out
    );
    assert!(!run.out.contains("__mh_execute_header"), "{}", run.out);
    assert!(run.out.contains("changes: 3"), "{}", run.out);
    let last = run.out.lines().last().unwrap();
    assert!(
        last.contains("dry run") && last.contains("--apply"),
        "{last}"
    );
    assert!(listed(&project).is_empty());
    assert_eq!(before, std::fs::read(project.join("project.db")).unwrap());

    let json = annotate(
        &project,
        &[PREFIX.as_slice(), &["--format", "json"]].concat(),
    )
    .json();
    assert_eq!(json["command"], "annotate");
    assert_eq!(json["action"], "rename_regex");
    assert_eq!(json["dry_run"], true);
    assert_eq!(json["matched"], 3);
    assert_eq!(json["changes"], 3);
    assert_eq!(json["written"], 0);
    assert_eq!(json["max_changes"], 10_000);
    assert_eq!(json["rows"][0]["old"], "_exported_sum");
    assert_eq!(json["rows"][0]["new"], "fn_exported_sum");
    assert_eq!(json["rows"][0]["address"], SUM);
}

#[test]
fn pattern_rename_with_apply_writes_and_reports_the_count() {
    let project = project("regex-apply");
    let run = annotate(&project, &[PREFIX.as_slice(), &["--apply"]].concat());
    assert!(run.ok(), "{}", run.err);
    let last = run.out.lines().last().unwrap();
    assert!(last.contains("written: 3"), "{last}");
    let names = names(&project);
    for name in [
        "fn_main",
        "fn_helper",
        "fn_exported_sum",
        "__mh_execute_header",
    ] {
        assert!(names.contains(&name.to_string()), "{name} in {names:?}");
    }
    let rows = listed(&project);
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row["kind"] == "rename"));
    // The new names are the current names now: a second run changes nothing.
    let again = annotate(&project, &[PREFIX.as_slice(), &["--apply"]].concat());
    assert!(again.ok(), "{}", again.err);
    assert!(again.out.contains("changes: 0"), "{}", again.out);

    let json = annotate(
        &project,
        &[
            "--rename-regex",
            "^fn_(.*)$",
            "--to",
            "$1",
            "--apply",
            "--format",
            "json",
        ],
    )
    .json();
    assert_eq!(json["dry_run"], false);
    assert_eq!(json["written"], 3);
    assert!(names_contain(&project, "main"));
}

fn names_contain(project: &Path, name: &str) -> bool {
    names(project).iter().any(|found| found == name)
}

#[test]
fn pattern_rename_expands_named_groups_and_skips_unchanged_names() {
    let project = project("regex-groups");
    let run = annotate(
        &project,
        &[
            "--rename-regex",
            "^_(?<stem>help|ma)(?<rest>.*)$",
            "--to",
            "${rest}_${stem}",
            "--apply",
        ],
    );
    assert!(run.ok(), "{}", run.err);
    assert!(names_contain(&project, "er_help"));
    assert!(names_contain(&project, "in_ma"));

    let same = annotate(
        &project,
        &[
            "--rename-regex",
            "^_exported_sum$",
            "--to",
            "_exported_sum",
            "--format",
            "json",
        ],
    )
    .json();
    assert_eq!(same["matched"], 1);
    assert_eq!(same["changes"], 0);
    assert_eq!(same["unchanged"], 1);
    assert_eq!(same["rows"].as_array().unwrap().len(), 0);
}

#[test]
fn pattern_rename_refuses_two_functions_with_one_new_name() {
    let project = project("regex-duplicate");
    let run = annotate(
        &project,
        &[
            "--rename-regex",
            "^_(helper|main)$",
            "--to",
            "same",
            "--apply",
        ],
    );
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("invalid_args"), "{}", run.err);
    assert!(run.err.contains("same"), "{}", run.err);
    assert!(listed(&project).is_empty(), "nothing is written");
    assert!(names_contain(&project, "_main"));
}

#[test]
fn pattern_rename_refuses_an_empty_name_and_a_control_character() {
    let project = project("regex-bad-names");
    for to in ["", "a\nb", "a\u{1b}b", "a\u{7f}b"] {
        let run = annotate(
            &project,
            &["--rename-regex", "^_helper$", "--to", to, "--apply"],
        );
        assert_eq!(run.code, Some(1), "{to:?}");
        assert!(run.err.contains("invalid_args"), "{to:?}: {}", run.err);
        assert!(
            !run.err.contains('\u{1b}'),
            "the error is escaped: {:?}",
            run.err
        );
    }
    assert!(listed(&project).is_empty());
}

#[test]
fn pattern_rename_is_bounded_by_max_changes() {
    let project = project("regex-bound");
    let over = annotate(
        &project,
        &[PREFIX.as_slice(), &["--max-changes", "2", "--apply"]].concat(),
    );
    assert_eq!(over.code, Some(1));
    assert!(over.err.contains("limit_exceeded"), "{}", over.err);
    assert!(listed(&project).is_empty(), "refused before any write");
    // Exactly the limit is allowed.
    let exact = annotate(
        &project,
        &[PREFIX.as_slice(), &["--max-changes", "3", "--apply"]].concat(),
    );
    assert!(exact.ok(), "{}", exact.err);
    assert_eq!(listed(&project).len(), 3);
    // The dry run is bounded the same way.
    let dry = annotate(
        &project,
        &[
            "--rename-regex",
            "^fn_(.*)$",
            "--to",
            "$1",
            "--max-changes",
            "1",
        ],
    );
    assert_eq!(dry.code, Some(1), "{}", dry.out);
    for bad in ["0", "1000001", "-1", "many"] {
        let run = annotate(
            &project,
            &[PREFIX.as_slice(), &["--max-changes", bad]].concat(),
        );
        assert_eq!(run.code, Some(2), "{bad}: {}", run.err);
    }
    let top = annotate(
        &project,
        &[
            "--rename-regex",
            "^zzz$",
            "--to",
            "y",
            "--max-changes",
            "1000000",
        ],
    );
    assert!(top.ok(), "{}", top.err);
}

#[test]
fn pattern_rename_reports_a_bad_pattern_and_missing_parts() {
    let project = project("regex-usage");
    let bad = annotate(&project, &["--rename-regex", "(", "--to", "x"]);
    assert_eq!(bad.code, Some(1));
    assert!(
        bad.err.contains("invalid regular expression"),
        "{}",
        bad.err
    );
    let no_to = annotate(&project, &["--rename-regex", "^_"]);
    assert_eq!(no_to.code, Some(2), "{}", no_to.err);
    let no_pattern = annotate(&project, &["--to", "x"]);
    assert_eq!(no_pattern.code, Some(2), "{}", no_pattern.err);
    let mixed = annotate(
        &project,
        &[
            "--rename-regex",
            "^_",
            "--to",
            "x",
            "--function",
            "_main",
            "--rename",
            "y",
        ],
    );
    assert_eq!(mixed.code, Some(2), "{}", mixed.err);
    let apply_alone = annotate(
        &project,
        &["--function", "_main", "--rename", "y", "--apply"],
    );
    assert_eq!(apply_alone.code, Some(2), "{}", apply_alone.err);
}

#[test]
fn pattern_rename_escapes_names_in_text_output() {
    let project = project("regex-hostile");
    let hostile = "evil\u{1b}[2Jname\u{202e}";
    assert!(annotate(&project, &["--function", "_helper", "--rename", hostile]).ok());
    let run = annotate(&project, &["--rename-regex", "^evil", "--to", "good\u{1b}"]);
    assert_eq!(
        run.code,
        Some(1),
        "a control character in the new name is refused"
    );
    let run = annotate(&project, &["--rename-regex", "^evil.*$", "--to", "x\ty"]);
    assert_eq!(run.code, Some(1), "{}", run.out);
    let run = annotate(&project, &["--rename-regex", "^evil.*$", "--to", "ok"]);
    assert!(run.ok(), "{}", run.err);
    assert!(!run.out.contains('\u{1b}'), "{:?}", run.out);
    assert!(!run.out.contains('\u{202e}'), "{:?}", run.out);
    assert!(run.out.contains("evil\\u{1b}[2J"), "{:?}", run.out);
    let json = annotate(
        &project,
        &[
            "--rename-regex",
            "^evil.*$",
            "--to",
            "ok",
            "--format",
            "json",
        ],
    )
    .json();
    assert_eq!(json["rows"][0]["old"], hostile);
}

// ---------------------------------------------------------------------
// Export and import
// ---------------------------------------------------------------------

fn lines_of(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).expect("one JSON object per line"))
        .collect()
}

#[test]
fn export_writes_one_json_object_per_annotation() {
    let project = annotated("export");
    let file = project.parent().unwrap().join("out.jsonl");
    let run = annotate(&project, &["--export", file.to_str().unwrap()]);
    assert!(run.ok(), "{}", run.err);
    assert!(run.out.contains("4"), "{}", run.out);
    let lines = lines_of(&file);
    assert_eq!(lines.len(), 4);
    assert_eq!(
        lines[1],
        serde_json::json!({
            "address": HELPER,
            "kind": "rename",
            "value": "helper_v2",
            "actor": "cli",
        })
    );
    assert_eq!(lines[3]["address"], MAIN_MID);
    assert!(lines.iter().all(|line| line.get("source").is_none()));
}

#[test]
fn export_to_stdout_carries_only_the_lines() {
    let project = annotated("export-stdout");
    let run = annotate(&project, &["--export", "-"]);
    assert!(run.ok(), "{}", run.err);
    assert_eq!(run.out.lines().count(), 4, "{}", run.out);
    for line in run.out.lines() {
        let value: Value = serde_json::from_str(line).unwrap();
        assert!(value["address"].as_str().unwrap().starts_with("0x"));
    }
}

#[test]
fn import_round_trips_into_a_second_project_of_the_same_binary() {
    let first = annotated("round-trip-a");
    let second = project("round-trip-b");
    let file = first.parent().unwrap().join("out.jsonl");
    assert!(annotate(&first, &["--export", file.to_str().unwrap()]).ok());
    let file = file.to_str().unwrap();

    let dry = annotate(&second, &["--import", file]);
    assert!(dry.ok(), "{}", dry.err);
    let last = dry.out.lines().last().unwrap();
    assert!(
        last.contains("dry run") && last.contains("--apply"),
        "{last}"
    );
    assert!(listed(&second).is_empty(), "a dry run writes nothing");

    let applied = annotate(&second, &["--import", file, "--apply"]);
    assert!(applied.ok(), "{}", applied.err);
    assert!(applied.out.contains("written: 4"), "{}", applied.out);
    assert_eq!(listed(&second), listed(&first));
    assert!(names_contain(&second, "helper_v2"));

    let again = annotate(&second, &["--import", file, "--apply", "--format", "json"]);
    assert!(again.ok(), "{}", again.err);
    let body = again.json();
    assert_eq!(body["action"], "import");
    assert_eq!(body["read"], 4);
    assert_eq!(body["to_add"], 0);
    assert_eq!(body["already_present"], 4);
    assert_eq!(body["written"], 0);
    assert_eq!(
        listed(&second),
        listed(&first),
        "the second import adds nothing"
    );
}

#[test]
fn import_replaces_a_rename_and_keeps_the_actor_of_each_line() {
    let project = project("import-rename");
    assert!(annotate(&project, &["--function", "_helper", "--rename", "old_name"]).ok());
    let file = write_file(
        project.parent().unwrap(),
        "in.jsonl",
        format!(
            "{{\"address\":\"{HELPER}\",\"kind\":\"rename\",\"value\":\"new_name\",\"actor\":\"bob\"}}\n\
             {{\"address\":\"{MAIN_MID}\",\"kind\":\"comment\",\"value\":\"c\",\"actor\":\"bob\",\"extra\":[1]}}\n"
        )
        .as_bytes(),
    );
    let run = annotate(&project, &["--import", file.to_str().unwrap(), "--apply"]);
    assert!(run.ok(), "{}", run.err);
    let rows = listed(&project);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(names_contain(&project, "new_name"));
    assert!(!names_contain(&project, "old_name"));
    assert!(rows.iter().all(|row| row["actor"] == "bob"), "{rows:?}");
}

#[test]
fn import_refuses_a_bad_line_with_its_number_before_any_write() {
    let project = project("import-bad");
    let dir = project.parent().unwrap();
    let good =
        format!("{{\"address\":\"{MAIN}\",\"kind\":\"tag\",\"value\":\"t\",\"actor\":\"cli\"}}\n");
    for (name, line, wants) in [
        ("array", "[1,2]", "not an object"),
        ("text", "not json", "not valid JSON"),
        (
            "no-kind",
            "{\"address\":\"0x1\",\"value\":\"v\",\"actor\":\"a\"}",
            "kind",
        ),
        (
            "no-value",
            "{\"address\":\"0x1\",\"kind\":\"tag\",\"actor\":\"a\"}",
            "value",
        ),
        (
            "no-actor",
            "{\"address\":\"0x1\",\"kind\":\"tag\",\"value\":\"v\"}",
            "actor",
        ),
        (
            "no-address",
            "{\"kind\":\"tag\",\"value\":\"v\",\"actor\":\"a\"}",
            "address",
        ),
        (
            "bad-address",
            "{\"address\":\"zz\",\"kind\":\"tag\",\"value\":\"v\",\"actor\":\"a\"}",
            "address",
        ),
        (
            "bad-kind",
            "{\"address\":\"0x1\",\"kind\":\"note\",\"value\":\"v\",\"actor\":\"a\"}",
            "kind",
        ),
        (
            "number-value",
            "{\"address\":\"0x1\",\"kind\":\"tag\",\"value\":5,\"actor\":\"a\"}",
            "value",
        ),
        (
            "empty-actor",
            "{\"address\":\"0x1\",\"kind\":\"tag\",\"value\":\"v\",\"actor\":\"\"}",
            "actor",
        ),
        (
            "empty-rename",
            "{\"address\":\"0x1\",\"kind\":\"rename\",\"value\":\"\",\"actor\":\"a\"}",
            "empty",
        ),
    ] {
        let file = write_file(
            dir,
            &format!("{name}.jsonl"),
            format!("{good}{line}\n").as_bytes(),
        );
        let run = annotate(&project, &["--import", file.to_str().unwrap(), "--apply"]);
        assert_eq!(run.code, Some(1), "{name}: {}", run.out);
        assert!(run.err.contains("invalid_args"), "{name}: {}", run.err);
        assert!(run.err.contains("line 2"), "{name}: {}", run.err);
        assert!(run.err.contains(wants), "{name}: {}", run.err);
        assert!(listed(&project).is_empty(), "{name}: nothing is written");
    }
    let missing = annotate(
        &project,
        &["--import", dir.join("absent").to_str().unwrap()],
    );
    assert_eq!(missing.code, Some(1));
}

#[test]
fn import_skips_a_rename_that_is_not_at_a_function_start() {
    let project = project("import-skip");
    let file = write_file(
        project.parent().unwrap(),
        "in.jsonl",
        format!(
            "{{\"address\":\"{MAIN_MID}\",\"kind\":\"rename\",\"value\":\"inner\",\"actor\":\"cli\"}}\n\
             {{\"address\":\"{MAIN}\",\"kind\":\"rename\",\"value\":\"entry\",\"actor\":\"cli\"}}\n"
        )
        .as_bytes(),
    );
    let run = annotate(
        &project,
        &[
            "--import",
            file.to_str().unwrap(),
            "--apply",
            "--format",
            "json",
        ],
    );
    assert!(run.ok(), "{}", run.err);
    let body = run.json();
    assert_eq!(body["read"], 2);
    assert_eq!(body["written"], 1);
    assert_eq!(body["skipped"]["count"], 1);
    assert_eq!(body["skipped"]["rows"][0]["line"], 1);
    assert_eq!(listed(&project).len(), 1);
}

#[test]
fn import_is_bounded_by_file_line_and_value_size() {
    let project = project("import-limits");
    let dir = project.parent().unwrap();
    let line = |value: &str| {
        format!(
            "{{\"address\":\"{MAIN}\",\"kind\":\"comment\",\"value\":\"{value}\",\"actor\":\"cli\"}}\n"
        )
    };
    // A value of exactly 4096 bytes is fine; one byte more is refused.
    let at_limit = write_file(dir, "value-ok.jsonl", line(&"v".repeat(4096)).as_bytes());
    let ok = annotate(&project, &["--import", at_limit.to_str().unwrap()]);
    assert!(ok.ok(), "{}", ok.err);
    let over_value = write_file(dir, "value.jsonl", line(&"v".repeat(4097)).as_bytes());
    let run = annotate(
        &project,
        &["--import", over_value.to_str().unwrap(), "--apply"],
    );
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("limit_exceeded"), "{}", run.err);
    assert!(run.err.contains("line 1"), "{}", run.err);

    // A line over 64 KiB, with the rest of the file fine.
    let mut long = line("ok");
    long.push_str(&" ".repeat(64 * 1024 + 1));
    long.push('\n');
    let over_line = write_file(dir, "line.jsonl", long.as_bytes());
    let run = annotate(
        &project,
        &["--import", over_line.to_str().unwrap(), "--apply"],
    );
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("limit_exceeded"), "{}", run.err);
    assert!(run.err.contains("line 2"), "{}", run.err);

    // A file over 64 MiB is refused without being read: a sparse file.
    let huge = dir.join("huge.jsonl");
    let file = std::fs::File::create(&huge).unwrap();
    file.set_len(64 * 1024 * 1024 + 1).unwrap();
    let run = annotate(&project, &["--import", huge.to_str().unwrap(), "--apply"]);
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("limit_exceeded"), "{}", run.err);
    assert!(listed(&project).is_empty());

    // More additions than --max-changes.
    let many = write_file(
        dir,
        "many.jsonl",
        [line("a"), line("b"), line("c")].concat().as_bytes(),
    );
    let run = annotate(
        &project,
        &[
            "--import",
            many.to_str().unwrap(),
            "--max-changes",
            "2",
            "--apply",
        ],
    );
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("limit_exceeded"), "{}", run.err);
    assert!(listed(&project).is_empty());
}

#[test]
fn import_and_export_escape_text_and_carry_json_as_it_is() {
    let project = project("import-hostile");
    let hostile = "x\u{1b}[31m\u{202e}y\nz";
    let escaped = serde_json::to_string(hostile).unwrap();
    let file = write_file(
        project.parent().unwrap(),
        "in.jsonl",
        format!(
            "{{\"address\":\"{MAIN}\",\"kind\":\"comment\",\"value\":{escaped},\"actor\":\"a\\u001bb\"}}\n"
        )
        .as_bytes(),
    );
    let run = annotate(&project, &["--import", file.to_str().unwrap(), "--apply"]);
    assert!(run.ok(), "{}", run.err);
    assert!(!run.out.contains('\u{1b}'), "{:?}", run.out);
    let export = annotate(&project, &["--export", "-"]);
    let line: Value = serde_json::from_str(export.out.lines().next().unwrap()).unwrap();
    assert_eq!(line["value"], hostile);
    assert_eq!(line["actor"], "a\u{1b}b");
}

// ---------------------------------------------------------------------
// Names from another tool
// ---------------------------------------------------------------------

fn import_symbols(project: &Path, file: &Path, rest: &[&str]) -> Run {
    let mut args = vec![
        "import-symbols",
        project.to_str().unwrap(),
        file.to_str().unwrap(),
    ];
    args.extend_from_slice(rest);
    run(&args)
}

fn csv_file(project: &Path, name: &str, text: &str) -> PathBuf {
    write_file(project.parent().unwrap(), name, text.as_bytes())
}

#[test]
fn csv_import_is_a_dry_run_and_reports_good_and_skipped_rows() {
    let project = project("csv");
    let before = std::fs::read(project.join("project.db")).unwrap();
    let file = csv_file(
        &project,
        "syms.csv",
        &format!(
            "address,name\n\
             {HELPER},help_me\n\
             {SUM},\"quoted, \"\"name\"\"\"\n\
             4294968504,decimal_main\n\
             0x100000004,not_a_function\n\
             \n"
        ),
    );
    let run = import_symbols(&project, &file, &["--from", "csv"]);
    assert!(run.ok(), "{}", run.err);
    assert!(run.out.contains("3 renames"), "{}", run.out);
    assert!(run.out.contains("1 skipped"), "{}", run.out);
    assert!(run.out.contains("line 5"), "{}", run.out);
    let last = run.out.lines().last().unwrap();
    assert!(
        last.contains("dry run") && last.contains("--apply"),
        "{last}"
    );
    assert_eq!(before, std::fs::read(project.join("project.db")).unwrap());

    let applied = import_symbols(&project, &file, &["--from", "csv", "--apply"]);
    assert!(applied.ok(), "{}", applied.err);
    assert!(applied.out.contains("written: 3"), "{}", applied.out);
    let names = names(&project);
    for name in ["help_me", "quoted, \"name\"", "decimal_main"] {
        assert!(names.contains(&name.to_string()), "{name}: {names:?}");
    }
    let rows = listed(&project);
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row["kind"] == "rename"));

    let again = import_symbols(
        &project,
        &file,
        &["--from", "csv", "--apply", "--format", "json"],
    );
    assert!(again.ok(), "{}", again.err);
    let body = again.json();
    assert_eq!(body["renames"], 0);
    assert_eq!(body["unchanged"], 3);
    assert_eq!(body["written"], 0);
}

#[test]
fn csv_import_json_has_counts_and_rows() {
    let project = project("csv-json");
    let file = csv_file(
        &project,
        "syms.csv",
        &format!("{HELPER},help_me\n0x1,nowhere\n{MAIN},_main\n"),
    );
    let run = import_symbols(&project, &file, &["--from", "csv", "--format", "json"]);
    assert!(run.ok(), "{}", run.err);
    let body = run.json();
    assert_eq!(body["command"], "import-symbols");
    assert_eq!(body["dry_run"], true);
    assert_eq!(body["read"], 3);
    assert_eq!(body["renames"], 1);
    assert_eq!(body["unchanged"], 1);
    assert_eq!(body["written"], 0);
    assert_eq!(body["skipped"]["count"], 1);
    assert_eq!(body["skipped"]["rows"][0]["line"], 2);
    assert_eq!(body["rows"][0]["address"], HELPER);
    assert_eq!(body["rows"][0]["old"], "_helper");
    assert_eq!(body["rows"][0]["new"], "help_me");
}

#[test]
fn csv_import_skipped_rows_are_listed_up_to_twenty() {
    let project = project("csv-skipped");
    let mut text = String::new();
    for index in 0..25 {
        text.push_str(&format!("{:#x},n{index}\n", 0x2000 + index));
    }
    let file = csv_file(&project, "syms.csv", &text);
    let run = import_symbols(&project, &file, &["--from", "csv"]);
    assert!(run.ok(), "{}", run.err);
    assert!(run.out.contains("25 skipped"), "{}", run.out);
    assert_eq!(run.out.matches("skipped line").count(), 20, "{}", run.out);
    assert!(run.out.contains("5 more"), "{}", run.out);
    let json = import_symbols(&project, &file, &["--from", "csv", "--format", "json"]).json();
    assert_eq!(json["skipped"]["count"], 25);
    assert_eq!(json["skipped"]["rows"].as_array().unwrap().len(), 20);
}

#[test]
fn csv_import_refuses_a_malformed_row_with_its_line_number() {
    let project = project("csv-bad");
    for (name, text, wants) in [
        ("one-field", format!("{HELPER},a\n{MAIN}\n"), "line 2"),
        (
            "three-fields",
            format!("{HELPER},a\n{MAIN},b,c\n"),
            "line 2",
        ),
        ("bad-address", format!("{HELPER},a\nxyz,b\n"), "line 2"),
        ("empty-name", format!("{HELPER},a\n{MAIN},\n"), "line 2"),
        ("open-quote", format!("{HELPER},a\n{MAIN},\"b\n"), "line 2"),
        (
            "quote-in-field",
            format!("{HELPER},a\n{MAIN},b\"c\n"),
            "line 2",
        ),
        (
            "control",
            format!("{HELPER},a\n{MAIN},b\u{1b}c\n"),
            "line 2",
        ),
        (
            "same-address",
            format!("{HELPER},a\n{HELPER},b\n"),
            "line 2",
        ),
        ("same-name", format!("{HELPER},a\n{MAIN},a\n"), "`a`"),
    ] {
        let file = csv_file(&project, &format!("{name}.csv"), &text);
        let run = import_symbols(&project, &file, &["--from", "csv", "--apply"]);
        assert_eq!(run.code, Some(1), "{name}: {}", run.out);
        assert!(run.err.contains("invalid_args"), "{name}: {}", run.err);
        assert!(run.err.contains(wants), "{name}: {}", run.err);
        assert!(!run.err.contains('\u{1b}'), "{name}: {:?}", run.err);
        assert!(listed(&project).is_empty(), "{name}: nothing is written");
    }
    let bytes = write_file(project.parent().unwrap(), "bytes.csv", &[0xff, 0xfe, b'\n']);
    let run = import_symbols(&project, &bytes, &["--from", "csv", "--apply"]);
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("line 1"), "{}", run.err);
}

#[test]
fn csv_import_header_is_optional_and_only_the_first_line() {
    let project = project("csv-header");
    let file = csv_file(&project, "a.csv", &format!("Address , Name\n{HELPER},h\n"));
    let run = import_symbols(&project, &file, &["--from", "csv", "--format", "json"]);
    assert!(run.ok(), "{}", run.err);
    assert_eq!(run.json()["renames"], 1);
    let file = csv_file(&project, "b.csv", &format!("{HELPER},h\naddress,name\n"));
    let run = import_symbols(&project, &file, &["--from", "csv"]);
    assert_eq!(
        run.code,
        Some(1),
        "a header after the first line is a bad row"
    );
    assert!(run.err.contains("line 2"), "{}", run.err);
}

#[test]
fn idc_import_reads_the_two_line_forms_and_counts_the_rest() {
    let project = project("idc");
    let text = format!(
        "#include <idc.idc>\n\
         static main() {{\n\
         MakeName({HELPER}, \"idc_helper\");\n\
         \x20 set_name( 0x1000004B8 , 'idc_main' , SN_NOWARN );\n\
         MakeName({SUM}, \"a\\\"q\\\\\");\n\
         MakeName(0x100000004, \"not_a_function\");\n\
         MakeName(0x100000460 \"missing_comma\");\n\
         MakeName(notanumber, \"x\");\n\
         MakeName(4294968504, \"decimal\");\n\
         // MakeName(0x1, \"commented\");\n\
         }}\n"
    );
    let file = csv_file(&project, "syms.idc", &text);
    let dry = import_symbols(&project, &file, &["--from", "idc", "--format", "json"]);
    assert!(dry.ok(), "{}", dry.err);
    let body = dry.json();
    assert_eq!(body["format"], "idc");
    assert_eq!(body["renames"], 3);
    assert_eq!(body["skipped"]["count"], 1);
    assert_eq!(body["ignored"], 7);
    assert_eq!(body["written"], 0);
    assert!(listed(&project).is_empty());

    let applied = import_symbols(&project, &file, &["--from", "idc", "--apply"]);
    assert!(applied.ok(), "{}", applied.err);
    assert!(applied.out.contains("7 ignored"), "{}", applied.out);
    let names = names(&project);
    for name in ["idc_helper", "idc_main", "a\"q\\"] {
        assert!(names.contains(&name.to_string()), "{name}: {names:?}");
    }
}

#[test]
fn idc_import_takes_binary_input_without_failing() {
    let project = project("idc-bytes");
    let mut bytes: Vec<u8> = (0..=255u8).collect();
    bytes.extend_from_slice(b"\nMakeName(0x1000004a0, \"ok\");\n\xff\xfeMakeName(\xc3\n");
    let file = write_file(project.parent().unwrap(), "bin.idc", &bytes);
    let run = import_symbols(&project, &file, &["--from", "idc", "--format", "json"]);
    assert!(run.ok(), "{}", run.err);
    assert_eq!(run.json()["renames"], 1);
}

#[test]
fn symbol_import_is_bounded_by_file_line_name_and_change_count() {
    let project = project("symbols-limits");
    let dir = project.parent().unwrap();
    // A name of exactly 4096 bytes passes, one more is refused.
    let ok = csv_file(
        &project,
        "ok.csv",
        &format!("{HELPER},{}\n", "n".repeat(4096)),
    );
    assert!(import_symbols(&project, &ok, &["--from", "csv"]).ok());
    let over = csv_file(
        &project,
        "over.csv",
        &format!("{HELPER},{}\n", "n".repeat(4097)),
    );
    let run = import_symbols(&project, &over, &["--from", "csv", "--apply"]);
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("limit_exceeded"), "{}", run.err);
    assert!(run.err.contains("line 1"), "{}", run.err);

    let long = csv_file(
        &project,
        "long.csv",
        &format!("{HELPER},a\n{}\n", "x".repeat(64 * 1024 + 1)),
    );
    let run = import_symbols(&project, &long, &["--from", "csv", "--apply"]);
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("limit_exceeded"), "{}", run.err);
    assert!(run.err.contains("line 2"), "{}", run.err);
    let idc_long = write_file(dir, "long.idc", "x".repeat(64 * 1024 + 1).as_bytes());
    let run = import_symbols(&project, &idc_long, &["--from", "idc", "--apply"]);
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("limit_exceeded"), "{}", run.err);

    let huge = dir.join("huge.csv");
    std::fs::File::create(&huge)
        .unwrap()
        .set_len(64 * 1024 * 1024 + 1)
        .unwrap();
    let run = import_symbols(&project, &huge, &["--from", "csv", "--apply"]);
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("limit_exceeded"), "{}", run.err);

    let three = csv_file(
        &project,
        "three.csv",
        &format!("{SUM},a\n{HELPER},b\n{MAIN},c\n"),
    );
    let run = import_symbols(
        &project,
        &three,
        &["--from", "csv", "--max-changes", "2", "--apply"],
    );
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("limit_exceeded"), "{}", run.err);
    let exact = import_symbols(
        &project,
        &three,
        &["--from", "csv", "--max-changes", "3", "--apply"],
    );
    assert!(exact.ok(), "{}", exact.err);
    assert_eq!(listed(&project).len(), 3);
}

#[test]
fn symbol_import_escapes_names_in_text_output() {
    let project = project("symbols-hostile");
    assert!(
        annotate(
            &project,
            &["--function", "_helper", "--rename", "old\u{1b}[2Jname"]
        )
        .ok()
    );
    let file = csv_file(&project, "syms.csv", &format!("{HELPER},new_name\n0x1,x\n"));
    let run = import_symbols(&project, &file, &["--from", "csv"]);
    assert!(run.ok(), "{}", run.err);
    assert!(!run.out.contains('\u{1b}'), "{:?}", run.out);
    assert!(
        run.out.contains("old\\u{1b}[2Jname -> new_name"),
        "{:?}",
        run.out
    );
}

#[test]
fn symbol_import_needs_a_known_format_and_a_readable_file() {
    let project = project("symbols-usage");
    let file = csv_file(&project, "syms.csv", &format!("{HELPER},a\n"));
    let none = run(&[
        "import-symbols",
        project.to_str().unwrap(),
        file.to_str().unwrap(),
    ]);
    assert_eq!(none.code, Some(2), "{}", none.err);
    let bad = import_symbols(&project, &file, &["--from", "xml"]);
    assert_eq!(bad.code, Some(2), "{}", bad.err);
    let gone = import_symbols(&project, &project.join("absent.csv"), &["--from", "csv"]);
    assert_eq!(gone.code, Some(1));
    let help = run(&["import-symbols", "--help"]);
    assert!(help.out.contains("64 MiB"), "{}", help.out);
    assert!(help.out.contains("64 KiB"), "{}", help.out);
    assert!(help.out.contains("4096"), "{}", help.out);
    assert!(help.out.contains("--max-changes"), "{}", help.out);
}

#[test]
fn input_exactly_at_the_line_and_file_limits_is_accepted() {
    let project = project("limits-exact");
    let dir = project.parent().unwrap();
    // A line of exactly 65536 bytes (JSON allows blanks after the object).
    let mut line =
        format!("{{\"address\":\"{MAIN}\",\"kind\":\"tag\",\"value\":\"t\",\"actor\":\"cli\"}}");
    line.push_str(&" ".repeat(64 * 1024 - line.len()));
    assert_eq!(line.len(), 64 * 1024);
    let file = write_file(dir, "line.jsonl", format!("{line}\n").as_bytes());
    let run = annotate(&project, &["--import", file.to_str().unwrap(), "--apply"]);
    assert!(run.ok(), "{}", run.err);
    assert_eq!(listed(&project).len(), 1);

    // A file of exactly 64 MiB: blank lines of 64 KiB each.
    let blank = format!("{}\n", " ".repeat(64 * 1024 - 1));
    let exact = write_file(dir, "exact.jsonl", blank.repeat(1024).as_bytes());
    assert_eq!(std::fs::metadata(&exact).unwrap().len(), 64 * 1024 * 1024);
    let run = annotate(&project, &["--import", exact.to_str().unwrap()]);
    assert!(run.ok(), "{}", run.err);
    let over = write_file(
        dir,
        "over.jsonl",
        format!("{}\n", blank.repeat(1024)).as_bytes(),
    );
    let run = annotate(&project, &["--import", over.to_str().unwrap()]);
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("limit_exceeded"), "{}", run.err);
}

// ---------------------------------------------------------------------
// Fix round 1
// ---------------------------------------------------------------------

fn import_file(project: &Path, name: &str, lines: &[String]) -> PathBuf {
    write_file(
        project.parent().unwrap(),
        name,
        format!("{}\n", lines.join("\n")).as_bytes(),
    )
}

fn entry(address: &str, kind: &str, value: &str, actor: &str) -> String {
    serde_json::json!({"address": address, "kind": kind, "value": value, "actor": actor})
        .to_string()
}

#[test]
fn a_comment_on_a_mid_function_address_is_shown_by_list_and_by_disasm() {
    let project = project("disasm-comment");
    assert!(annotate(&project, &["--at", MAIN_MID, "--comment", "mid note"]).ok());
    assert!(annotate(&project, &["--list"]).out.contains("mid note"));
    let run = run(&[
        "disasm",
        project.to_str().unwrap(),
        "--at",
        "_main",
        "--count",
        "6",
    ]);
    assert!(run.ok(), "{}", run.err);
    let lines: Vec<&str> = run.out.lines().collect();
    let at = lines.iter().position(|line| *line == "; mid note");
    let at = at.unwrap_or_else(|| panic!("no comment line in {}", run.out));
    assert!(lines[at + 1].contains("0x1000004c0"), "{}", run.out);
}

#[test]
fn at_refuses_an_address_that_no_section_holds() {
    let project = project("at-unmapped");
    for place in ["0x5", "0x100000800", "0x4b8"] {
        let run = annotate(&project, &["--at", place, "--comment", "x"]);
        assert_eq!(run.code, Some(1), "{place}: {}", run.out);
        assert!(run.err.contains("invalid_args"), "{place}: {}", run.err);
        assert!(run.err.contains("not in the image"), "{place}: {}", run.err);
    }
    assert!(listed(&project).is_empty(), "nothing is written");
}

#[test]
fn import_skips_a_row_at_an_unmapped_address() {
    let project = project("import-unmapped");
    let file = import_file(
        &project,
        "in.jsonl",
        &[
            entry("0x5", "comment", "nowhere", "cli"),
            entry(MAIN_MID, "comment", "here", "cli"),
        ],
    );
    let run = annotate(
        &project,
        &[
            "--import",
            file.to_str().unwrap(),
            "--apply",
            "--format",
            "json",
        ],
    );
    assert!(run.ok(), "{}", run.err);
    let body = run.json();
    assert_eq!(body["written"], 1);
    assert_eq!(body["skipped"]["count"], 1);
    assert_eq!(body["skipped"]["rows"][0]["line"], 1);
    assert_eq!(listed(&project).len(), 1);
}

#[test]
fn at_does_not_combine_with_list() {
    let project = project("at-list");
    let run = annotate(&project, &["--list", "--at", MAIN]);
    assert_eq!(run.code, Some(2), "{}", run.err);
}

#[test]
fn at_does_not_combine_with_undo() {
    let project = project("at-undo");
    let run = annotate(&project, &["--undo", "--at", MAIN, "--comment", "y"]);
    assert_eq!(run.code, Some(2), "{}", run.err);
}

#[test]
fn undo_does_not_combine_with_a_target_or_a_value() {
    let project = project("undo-flags");
    assert!(annotate(&project, &["--function", MAIN, "--comment", "kept"]).ok());
    for extra in [
        ["--rename", "x"],
        ["--comment", "x"],
        ["--tag", "x"],
        ["--function", MAIN],
    ] {
        let mut args = vec!["--undo"];
        args.extend_from_slice(&extra);
        let run = annotate(&project, &args);
        assert_eq!(run.code, Some(2), "{args:?}: {}", run.err);
    }
    assert_eq!(listed(&project).len(), 1, "nothing was undone");
}

#[test]
fn undo_does_not_combine_with_list() {
    let project = project("undo-list");
    assert!(annotate(&project, &["--function", MAIN, "--comment", "kept"]).ok());
    let run = annotate(&project, &["--undo", "--list"]);
    assert_eq!(run.code, Some(2), "{}", run.err);
    assert_eq!(listed(&project).len(), 1, "nothing was undone");
}

#[test]
fn import_leaves_out_a_rename_to_the_name_the_function_has() {
    let project = project("import-same-name");
    let file = import_file(
        &project,
        "in.jsonl",
        &[entry(HELPER, "rename", "_helper", "bob")],
    );
    let path = file.to_str().unwrap();
    let dry = annotate(&project, &["--import", path, "--format", "json"]).json();
    assert_eq!(dry["to_add"], 0, "{dry}");
    assert_eq!(dry["already_present"], 1, "{dry}");
    let applied = annotate(&project, &["--import", path, "--apply", "--format", "json"]).json();
    assert_eq!(applied["written"], 0, "{applied}");
    assert!(listed(&project).is_empty());

    // Back to the symbol name from a rename is a change.
    assert!(annotate(&project, &["--function", "_helper", "--rename", "mine"]).ok());
    let dry = annotate(&project, &["--import", path, "--format", "json"]).json();
    assert_eq!(dry["to_add"], 1, "{dry}");
    assert_eq!(dry["rows"][0]["previous"], "mine");
}

#[test]
fn the_error_texts_name_at() {
    let project = project("at-texts");
    let none = annotate(&project, &["--comment", "x"]);
    assert!(none.err.contains("--at"), "{}", none.err);
    let nothing = annotate(&project, &["--at", MAIN]);
    assert_eq!(nothing.code, Some(1));
    assert!(
        nothing.err.contains("--rename, --comment, or --tag"),
        "{}",
        nothing.err
    );
}

#[test]
fn import_dry_run_shows_what_a_rename_replaces() {
    let project = project("import-previous");
    assert!(annotate(&project, &["--function", "_helper", "--rename", "mine"]).ok());
    let file = import_file(
        &project,
        "in.jsonl",
        &[entry(HELPER, "rename", "theirs", "bob")],
    );
    let text = annotate(&project, &["--import", file.to_str().unwrap()]);
    assert!(text.ok(), "{}", text.err);
    assert!(text.out.contains("mine -> theirs"), "{}", text.out);
    let json = annotate(
        &project,
        &["--import", file.to_str().unwrap(), "--format", "json"],
    )
    .json();
    assert_eq!(json["rows"][0]["previous"], "mine");
    assert_eq!(json["rows"][0]["value"], "theirs");
}

#[test]
fn a_bad_pattern_leaves_no_control_character_on_stderr() {
    let project = project("regex-stderr");
    let run = annotate(&project, &["--rename-regex", "(\u{1b}[31m", "--to", "x"]);
    assert_eq!(run.code, Some(1));
    assert!(
        run.err.contains("invalid regular expression"),
        "{}",
        run.err
    );
    for ch in run.err.chars() {
        assert!(ch == '\n' || !ch.is_control(), "{:?}", run.err);
    }
    assert!(
        run.err.lines().count() > 1,
        "the line breaks stay: {:?}",
        run.err
    );
}

#[test]
fn a_new_name_may_not_equal_the_name_of_an_untouched_function() {
    let project = project("collide-untouched");
    let run = annotate(
        &project,
        &["--rename-regex", "^_helper$", "--to", "_main", "--apply"],
    );
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("`_main`"), "{}", run.err);
    assert!(listed(&project).is_empty());
    // A swap is fine: both names go.
    let swap = annotate(
        &project,
        &[
            "--rename-regex",
            "^_(helper|main)$",
            "--to",
            "t_$1",
            "--apply",
        ],
    );
    assert!(swap.ok(), "{}", swap.err);
    // A name another function leaves in the same change is free.
    let chain = annotate(
        &project,
        &["--rename-regex", "^t_(helper|main)$", "--to", "_$1"],
    );
    assert!(chain.ok(), "{}", chain.err);
}

#[test]
fn import_refuses_names_that_collide_and_skip_duplicates_leaves_them_out() {
    let project = project("import-collide");
    let file = import_file(
        &project,
        "in.jsonl",
        &[
            entry(HELPER, "rename", "same", "cli"),
            entry(SUM, "rename", "same", "cli"),
            entry(MAIN, "rename", "_exported_sum", "cli"),
            entry(MAIN_MID, "comment", "kept", "cli"),
        ],
    );
    let path = file.to_str().unwrap();
    let refused = annotate(&project, &["--import", path, "--apply"]);
    assert_eq!(refused.code, Some(1));
    assert!(refused.err.contains("`same`"), "{}", refused.err);
    assert!(refused.err.contains("`_exported_sum`"), "{}", refused.err);
    assert!(listed(&project).is_empty());

    let run = annotate(
        &project,
        &[
            "--import",
            path,
            "--apply",
            "--skip-duplicates",
            "--format",
            "json",
        ],
    );
    assert!(run.ok(), "{}", run.err);
    let body = run.json();
    assert_eq!(body["duplicates"]["count"], 3, "{body}");
    assert_eq!(body["duplicates"]["rows"].as_array().unwrap().len(), 3);
    assert_eq!(body["written"], 1, "only the comment is left: {body}");
    assert_eq!(listed(&project).len(), 1);
}

#[test]
fn symbol_import_checks_names_against_untouched_functions_and_can_skip() {
    let project = project("symbols-collide");
    let file = csv_file(
        &project,
        "syms.csv",
        &format!("{HELPER},_main\n{SUM},fine\n"),
    );
    let refused = import_symbols(&project, &file, &["--from", "csv", "--apply"]);
    assert_eq!(refused.code, Some(1));
    assert!(refused.err.contains("`_main`"), "{}", refused.err);
    assert!(listed(&project).is_empty());
    let run = import_symbols(
        &project,
        &file,
        &[
            "--from",
            "csv",
            "--apply",
            "--skip-duplicates",
            "--format",
            "json",
        ],
    );
    assert!(run.ok(), "{}", run.err);
    let body = run.json();
    assert_eq!(body["duplicates"]["count"], 1);
    assert_eq!(body["written"], 1);
    assert!(names_contain(&project, "fine"));
    assert!(names_contain(&project, "_helper"));
}

#[test]
fn skip_duplicates_belongs_to_import_and_import_symbols_only() {
    let project = project("skip-flag");
    let run = annotate(
        &project,
        &["--rename-regex", "^_", "--to", "x", "--skip-duplicates"],
    );
    assert_eq!(run.code, Some(2), "{}", run.err);
    assert!(run.err.contains("--skip-duplicates"), "{}", run.err);
    let run = annotate(&project, &["--list", "--skip-duplicates"]);
    assert_eq!(run.code, Some(2), "{}", run.err);
    assert!(run.err.contains("--skip-duplicates"), "{}", run.err);
}

#[test]
fn a_template_that_names_a_missing_group_is_refused() {
    let project = project("regex-groups-missing");
    for to in ["$2_x", "${3}", "$2_$1", "${nope}", "$1_$name", "$1x"] {
        let run = annotate(&project, &["--rename-regex", "^_([a-z].*)$", "--to", to]);
        assert_eq!(run.code, Some(1), "{to}: {}", run.out);
        assert!(run.err.contains("invalid_args"), "{to}: {}", run.err);
        assert!(run.err.contains("group"), "{to}: {}", run.err);
    }
    for to in ["${1}_x", "$1", "$$1", "a$", "${", "$0"] {
        let run = annotate(&project, &["--rename-regex", "^_(helper)$", "--to", to]);
        assert!(run.ok(), "{to}: {}", run.err);
    }
    let help = run(&["annotate", "--help"]);
    assert!(help.out.contains("${1}_x"), "{}", help.out);
}

#[test]
fn of_several_renames_for_one_address_the_last_counts() {
    let project = project("import-last-rename");
    let file = import_file(
        &project,
        "in.jsonl",
        &[
            entry(HELPER, "rename", "r1", "cli"),
            entry(HELPER, "rename", "r2", "cli"),
        ],
    );
    let path = file.to_str().unwrap();
    let run = annotate(&project, &["--import", path, "--apply", "--format", "json"]);
    assert!(run.ok(), "{}", run.err);
    let body = run.json();
    assert_eq!(body["to_add"], 1, "{body}");
    assert_eq!(body["superseded"], 1, "{body}");
    assert!(names_contain(&project, "r2"));
    let again = annotate(&project, &["--import", path, "--apply", "--format", "json"]).json();
    assert_eq!(again["to_add"], 0, "{again}");
    assert_eq!(again["written"], 0);
    assert!(names_contain(&project, "r2"));
}

#[test]
fn import_strips_a_byte_order_mark() {
    let project = project("import-bom");
    let mut bytes = vec![0xef, 0xbb, 0xbf];
    bytes.extend_from_slice(entry(MAIN_MID, "tag", "t", "cli").as_bytes());
    bytes.push(b'\n');
    let file = write_file(project.parent().unwrap(), "bom.jsonl", &bytes);
    let run = annotate(&project, &["--import", file.to_str().unwrap(), "--apply"]);
    assert!(run.ok(), "{}", run.err);
    assert_eq!(listed(&project).len(), 1);
}

#[test]
fn a_symbol_file_with_no_recognised_line_says_so() {
    let project = project("symbols-wrong-from");
    let file = csv_file(&project, "syms.csv", &format!("{HELPER},a\n{MAIN},b\n"));
    let run = import_symbols(&project, &file, &["--from", "idc"]);
    assert!(run.ok(), "{}", run.err);
    assert!(
        run.out.contains("no recognised line; wrong --from?"),
        "{}",
        run.out
    );
    let json = import_symbols(&project, &file, &["--from", "idc", "--format", "json"]).json();
    assert_eq!(json["note"], "no recognised line; wrong --from?");
    let good = csv_file(&project, "ok.csv", &format!("{HELPER},a\n"));
    let run = import_symbols(&project, &good, &["--from", "csv"]);
    assert!(!run.out.contains("wrong --from"), "{}", run.out);
    let help = run_help_of_import_symbols();
    assert!(help.contains("decimal"), "{help}");
}

fn run_help_of_import_symbols() -> String {
    run(&["import-symbols", "--help"]).out
}

#[test]
fn a_dry_run_with_nothing_to_write_does_not_offer_to_apply() {
    let project = project("zero-changes");
    let run = annotate(&project, &["--rename-regex", "^zzz$", "--to", "y"]);
    assert!(run.ok(), "{}", run.err);
    let last = run.out.lines().last().unwrap();
    assert!(last.contains("nothing to write"), "{last}");
    assert!(!last.contains("--apply"), "{last}");
}

#[cfg(unix)]
#[test]
fn export_replaces_the_target_whole_and_leaves_no_temporary_file() {
    let project = annotated("export-atomic");
    let dir = project.parent().unwrap();
    let target = dir.join("out.jsonl");
    std::fs::write(&target, "old content\n".repeat(100)).unwrap();
    let before: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(annotate(&project, &["--export", target.to_str().unwrap()]).ok());
    assert_eq!(lines_of(&target).len(), 4);
    let after: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(before.len(), after.len(), "{before:?} {after:?}");

    // A symlink is replaced, not followed.
    let real = dir.join("real.txt");
    std::fs::write(&real, "keep me").unwrap();
    let link = dir.join("link.jsonl");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert!(annotate(&project, &["--export", link.to_str().unwrap()]).ok());
    assert_eq!(std::fs::read_to_string(&real).unwrap(), "keep me");
    assert_eq!(lines_of(&link).len(), 4);

    // A directory is not overwritten and nothing is left beside it.
    let subdir = dir.join("subdir");
    std::fs::create_dir(&subdir).unwrap();
    let count = std::fs::read_dir(dir).unwrap().count();
    let run = annotate(&project, &["--export", subdir.to_str().unwrap()]);
    assert_eq!(run.code, Some(1));
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), count);
}

// Tests for edits that had survived.

#[cfg(unix)]
#[test]
fn input_from_a_pipe_is_bounded_by_the_file_limit() {
    let project = project("pipe-limit");
    let blank = format!("{}\n", " ".repeat(64 * 1024 - 1));
    let mut input = blank.repeat(1024);
    input.push_str(&blank);
    let output = damsel()
        .args([
            "annotate",
            project.to_str().unwrap(),
            "--import",
            "/dev/stdin",
        ])
        .write_stdin(input)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("limit_exceeded"));
}

#[test]
fn a_repeated_identical_csv_row_is_counted_not_refused() {
    let project = project("csv-repeated");
    let file = csv_file(&project, "syms.csv", &format!("{HELPER},a\n{HELPER},a\n"));
    let run = import_symbols(&project, &file, &["--from", "csv"]);
    assert!(run.ok(), "{}", run.err);
    assert!(run.out.contains("1 repeated"), "{}", run.out);
    assert!(run.out.contains("1 renames"), "{}", run.out);
}

#[test]
fn identical_lines_in_an_import_file_are_added_once() {
    let project = project("import-dup-lines");
    let line = entry(MAIN_MID, "comment", "same", "cli");
    let file = import_file(&project, "in.jsonl", &[line.clone(), line]);
    let body = annotate(
        &project,
        &["--import", file.to_str().unwrap(), "--format", "json"],
    )
    .json();
    assert_eq!(body["to_add"], 1);
    assert_eq!(body["already_present"], 1);
}

#[test]
fn the_tail_of_the_skipped_list_counts_the_rest() {
    let project = project("skipped-tail");
    let mut text = String::new();
    for index in 0..23 {
        text.push_str(&format!("{:#x},n{index}\n", 0x2000 + index));
    }
    let file = csv_file(&project, "syms.csv", &text);
    let run = import_symbols(&project, &file, &["--from", "csv"]);
    assert!(run.out.contains("... and 3 more skipped"), "{}", run.out);
}

#[test]
fn a_backslash_in_a_value_is_shown_as_it_is() {
    let project = project("backslash");
    let run = annotate(&project, &["--at", MAIN_MID, "--comment", r"C:\dir\file"]);
    assert!(run.out.contains(r"`C:\dir\file`"), "{}", run.out);
    let list = annotate(&project, &["--list"]);
    assert!(list.out.contains(r"C:\dir\file  [cli]"), "{}", list.out);
}

#[test]
fn rename_by_pattern_refuses_a_new_name_over_the_value_limit() {
    let project = project("regex-long");
    let long = "x".repeat(4097);
    let run = annotate(&project, &["--rename-regex", "^_helper$", "--to", &long]);
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("limit_exceeded"), "{}", run.err);
    let ok = "x".repeat(4096);
    assert!(annotate(&project, &["--rename-regex", "^_helper$", "--to", &ok]).ok());
}

#[test]
fn import_refuses_an_actor_over_the_value_limit() {
    let project = project("import-actor");
    let at_limit = import_file(
        &project,
        "ok.jsonl",
        &[entry(MAIN_MID, "tag", "t", &"a".repeat(4096))],
    );
    assert!(annotate(&project, &["--import", at_limit.to_str().unwrap()]).ok());
    let over = import_file(
        &project,
        "over.jsonl",
        &[entry(MAIN_MID, "tag", "t", &"a".repeat(4097))],
    );
    let run = annotate(&project, &["--import", over.to_str().unwrap()]);
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("limit_exceeded"), "{}", run.err);
}

// ---------------------------------------------------------------------
// A bulk write is all or nothing across actors
// ---------------------------------------------------------------------

#[test]
fn import_with_a_failing_second_actor_stores_nothing() {
    let project = project("import-atomic");
    assert!(annotate_as("seed", &project, &["--function", "_helper", "--comment", "kept"]).ok());
    let index = run(&["index", project.to_str().unwrap(), "--format", "json"]);
    assert!(index.ok(), "{}", index.err);
    let before = listed(&project);
    let file = write_file(
        project.parent().unwrap(),
        "two-actors.jsonl",
        format!(
            "{{\"address\":\"{MAIN}\",\"kind\":\"comment\",\"value\":\"first\",\"actor\":\"alice\"}}\n\
             {{\"address\":\"{HELPER}\",\"kind\":\"tag\",\"value\":\"second\",\"actor\":\"bob\"}}\n"
        )
        .as_bytes(),
    );
    let failed = run_with(
        &[("DAMSEL_DEBUG_FAIL_ANNOTATION_ACTOR", "bob")],
        &[
            "annotate",
            project.to_str().unwrap(),
            "--import",
            file.to_str().unwrap(),
            "--apply",
        ],
    );
    assert_eq!(failed.code, Some(1), "{}", failed.err);
    assert!(failed.err.contains("write_failed"), "{}", failed.err);
    assert!(failed.err.contains("nothing was written"), "{}", failed.err);
    assert_eq!(listed(&project), before, "the failed import stored rows");
    let index = run(&["index", project.to_str().unwrap(), "--format", "json"]);
    assert!(index.ok(), "{}", index.err);
    assert_eq!(index.json()["status"], "fresh", "{}", index.out);
}
