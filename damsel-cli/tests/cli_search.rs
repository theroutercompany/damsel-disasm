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
    SCRATCH.with(|scratch| scratch.dirs.borrow_mut().push(dir.clone()));
    dir
}

/// The scratch directories made on this test's thread. They are removed when
/// the thread ends, unless a panic happened on it (the failure keeps them for
/// a look).
struct Scratch {
    dirs: std::cell::RefCell<Vec<PathBuf>>,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if FAILED.with(std::cell::Cell::get) {
            return;
        }
        for dir in self.dirs.borrow().iter() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

thread_local! {
    static SCRATCH: Scratch = {
        mark_panics();
        Scratch { dirs: std::cell::RefCell::new(Vec::new()) }
    };
    static FAILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Notes a panic on the current thread, then reports it as before.
fn mark_panics() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let report = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = FAILED.try_with(|failed| failed.set(true));
            report(info);
        }));
    });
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

#[test]
fn f04_invalid_regex_error_escapes_control_characters_in_text() {
    let target = analyzed_fixture("f04-invalid-hostile");
    let project = target.to_str().unwrap();
    let pattern = "(\u{1b}x";

    let text = run(&["search", project, pattern, "--regex"]);
    assert_eq!(text.status.code(), Some(1));
    let err = String::from_utf8_lossy(&text.stderr);
    assert!(!err.contains('\u{1b}'), "{err:?}");
    assert!(err.contains("invalid regular expression"), "{err:?}");
    assert!(err.contains("\\u{1b}x"), "{err:?}");
    assert!(err.contains("unclosed group"), "{err:?}");

    // JSON carries the text as it is.
    let json = run(&["--format", "json", "search", project, pattern, "--regex"]);
    assert_eq!(json.status.code(), Some(1));
    assert!(!json.stderr.contains(&0x1b), "JSON escapes it itself");
    let body: Value = serde_json::from_slice(&json.stderr).expect("JSON error");
    let message = body["data"]["message"].as_str().unwrap();
    assert!(message.contains('\u{1b}'), "{message:?}");
}

#[test]
fn f04_invalid_name_regex_error_escapes_control_characters_in_text() {
    let target = analyzed_fixture("f04-invalid-name-hostile");
    let project = target.to_str().unwrap();
    let binary = fixture_binary();
    let pattern = "(\u{1b}x";

    for (command, input) in [
        ("functions", project),
        ("strings", project),
        ("symbols", binary.as_str()),
    ] {
        let text = run(&[command, input, "--name", pattern, "--regex"]);
        assert_eq!(text.status.code(), Some(1), "{command}");
        let err = String::from_utf8_lossy(&text.stderr);
        assert!(!err.contains('\u{1b}'), "{command}: {err:?}");
        assert!(
            err.contains("invalid regular expression"),
            "{command}: {err:?}"
        );
        assert!(err.contains("\\u{1b}x"), "{command}: {err:?}");
        assert!(err.contains("unclosed group"), "{command}: {err:?}");

        // JSON carries the text as it is.
        let json = run(&[
            "--format", "json", command, input, "--name", pattern, "--regex",
        ]);
        assert_eq!(json.status.code(), Some(1), "{command}");
        assert!(!json.stderr.contains(&0x1b), "{command}: JSON escapes it");
        let body: Value = serde_json::from_slice(&json.stderr).expect("JSON error");
        let message = body["data"]["message"].as_str().unwrap();
        assert!(message.contains('\u{1b}'), "{command}: {message:?}");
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
// Readable names. Swift and C++ names are demangled in process. The tests run with an empty `PATH`, so no tool of the host can
// take part.
// ---------------------------------------------------------------------------

fn run_with_path(path: &Path, args: &[&str]) -> std::process::Output {
    damsel()
        .env("PATH", path)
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

/// A copy of `arm64-symbolized` with two symbol names changed in its string
/// table (same byte length): `_exported_sum` becomes the Mach-O C++ name
/// `__Z8exportedv`, and `_helper` becomes `_hÉlpe` (non-ASCII).
fn patched_symbols_binary(name: &str) -> PathBuf {
    let mut bytes = std::fs::read(repo_root().join("fixtures/bin/arm64-symbolized")).unwrap();
    for (old, new) in [
        (&b"_exported_sum\0"[..], "__Z8exportedv\0".as_bytes()),
        (&b"_helper\0"[..], "_h\u{c9}lpe\0".as_bytes()),
    ] {
        assert_eq!(old.len(), new.len());
        let at: Vec<usize> = (0..bytes.len())
            .filter(|&i| bytes[i..].starts_with(old))
            .collect();
        assert_eq!(at.len(), 1, "one string-table entry");
        bytes[at[0]..at[0] + new.len()].copy_from_slice(new);
    }
    let target = scratch_dir(name).join("arm64-patched");
    std::fs::write(&target, bytes).unwrap();
    target
}

/// A minimal x86-64 ELF executable with one function per name: `.text` of
/// `ret` instructions and a `.symtab` with one global function symbol of
/// one byte each. Layout follows `damsel_elf::synth::static_exec`.
fn elf_with_functions(names: &[String]) -> Vec<u8> {
    fn strtab(strings: &[&str]) -> (Vec<u8>, Vec<u32>) {
        let mut data = vec![0u8];
        let mut offsets = Vec::new();
        for string in strings {
            offsets.push(u32::try_from(data.len()).unwrap());
            data.extend_from_slice(string.as_bytes());
            data.push(0);
        }
        (data, offsets)
    }
    fn shdr(
        name: u32,
        kind: u32,
        flags: u64,
        offset: usize,
        size: usize,
        link: u32,
        entsize: u64,
    ) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        out.extend(name.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(flags.to_le_bytes());
        out.extend((offset as u64).to_le_bytes()); // addr == offset
        out.extend((offset as u64).to_le_bytes());
        out.extend((size as u64).to_le_bytes());
        out.extend(link.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend(1u64.to_le_bytes());
        out.extend(entsize.to_le_bytes());
        out
    }
    let text = vec![0xC3u8; names.len()];
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let (strings, offsets) = strtab(&refs);
    let text_off = 0x40usize;
    let strtab_off = text_off + text.len();
    let symtab_off = (strtab_off + strings.len()).next_multiple_of(8);
    let symtab_len = 24 * (names.len() + 1);
    let shstrtab_off = symtab_off + symtab_len;
    let (shstrtab, section_names) = strtab(&[".text", ".symtab", ".strtab", ".shstrtab"]);
    let shoff = (shstrtab_off + shstrtab.len()).next_multiple_of(8);

    let mut file = Vec::new();
    file.extend_from_slice(b"\x7fELF");
    file.extend_from_slice(&[2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    file.extend(2u16.to_le_bytes()); // ET_EXEC
    file.extend(62u16.to_le_bytes()); // EM_X86_64
    file.extend(1u32.to_le_bytes());
    file.extend(0u64.to_le_bytes()); // entry
    file.extend(0u64.to_le_bytes()); // phoff
    file.extend((shoff as u64).to_le_bytes());
    file.extend(0u32.to_le_bytes());
    file.extend(64u16.to_le_bytes());
    file.extend(56u16.to_le_bytes());
    file.extend(0u16.to_le_bytes()); // phnum
    file.extend(64u16.to_le_bytes());
    file.extend(5u16.to_le_bytes()); // shnum
    file.extend(4u16.to_le_bytes()); // shstrndx
    file.resize(text_off, 0);
    file.extend_from_slice(&text);
    file.extend_from_slice(&strings);
    file.resize(symtab_off, 0);
    file.extend_from_slice(&[0u8; 24]);
    for (index, offset) in offsets.iter().enumerate() {
        file.extend(offset.to_le_bytes());
        file.push(0x12); // STB_GLOBAL | STT_FUNC
        file.push(0);
        file.extend(1u16.to_le_bytes()); // .text
        file.extend(((text_off + index) as u64).to_le_bytes());
        file.extend(1u64.to_le_bytes());
    }
    file.extend_from_slice(&shstrtab);
    file.resize(shoff, 0);
    file.extend_from_slice(&[0u8; 64]);
    file.extend(shdr(section_names[0], 1, 0x6, text_off, text.len(), 0, 0));
    file.extend(shdr(section_names[1], 2, 0, symtab_off, symtab_len, 3, 24));
    file.extend(shdr(
        section_names[2],
        3,
        0,
        strtab_off,
        strings.len(),
        0,
        0,
    ));
    file.extend(shdr(
        section_names[3],
        3,
        0,
        shstrtab_off,
        shstrtab.len(),
        0,
        0,
    ));
    file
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
    // Rows that never demangle (strings, sections) carry their name too.
    for (query, kind) in [("hello", "string"), ("text", "section")] {
        let body = json_with_path(
            &no_tool,
            &["--format", "json", "search", project, query, "--kind", kind],
        );
        let rows = body["results"].as_array().unwrap();
        assert!(!rows.is_empty(), "{kind}: {body}");
        for row in rows {
            assert_eq!(row["display_name"], row["name"], "{row}");
        }
    }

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

#[test]
fn f09_symbols_json_shows_cxx_names_readable() {
    let binary = patched_symbols_binary("f09-symbols-cxx");
    let binary = binary.to_str().unwrap();
    let no_tool = scratch_dir("f09-symbols-empty-path");

    let out = run_with_path(&no_tool, &["symbols", binary]);
    assert!(out.status.success());
    assert!(out.stderr.is_empty());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("__Z8exportedv"), "{text}");
    assert!(!text.contains("exported()"), "{text}");

    // JSON: the C++ name has its readable form, every other row keeps its raw name.
    let body = json_with_path(&no_tool, &["--format", "json", "symbols", binary]);
    let mut seen = false;
    for row in body["data"].as_array().unwrap() {
        if row["name"] == "__Z8exportedv" {
            seen = true;
            assert_eq!(row["display_name"], "exported()", "{row}");
        } else {
            assert_eq!(row["display_name"], row["name"], "{row}");
        }
    }
    assert!(seen);
    let body = json_with_path(
        &no_tool,
        &["--format", "json", "symbols", binary, "--raw-names"],
    );
    for row in body["data"].as_array().unwrap() {
        assert!(row.get("display_name").is_none(), "{row}");
    }
}

// ---------------------------------------------------------------------------
// C++ names show their readable form (issue #289)
// ---------------------------------------------------------------------------

#[test]
fn cxx_names_show_their_readable_form() {
    let target = analyzed_fixture("cxx-raw");
    let project = target.to_str().unwrap();
    let helper = function_address(project, "_helper");
    let exported = function_address(project, "_exported_sum");
    // Mach-O form (one more underscore) and the plain Itanium form.
    rename(project, "_helper", "__ZN3foo3barEv");
    rename(project, "_exported_sum", "_ZN3baz3barEi");
    let no_tool = scratch_dir("cxx-raw-empty-path");

    let out = run_with_path(&no_tool, &["functions", project]);
    assert!(out.status.success());
    assert!(out.stderr.is_empty());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("foo::bar()"), "{text}");
    assert!(text.contains("baz::bar(int)"), "{text}");
    assert!(!text.contains("_ZN3foo3barEv"), "{text}");
    assert!(!text.contains("_ZN3baz3barEi"), "{text}");
    let raw = run_with_path(&no_tool, &["functions", project, "--raw-names"]);
    let raw = String::from_utf8_lossy(&raw.stdout);
    assert!(raw.contains("__ZN3foo3barEv"), "{raw}");
    assert!(raw.contains("_ZN3baz3barEi"), "{raw}");

    let body = json_with_path(&no_tool, &["--format", "json", "functions", project]);
    let rows = &body["functions"];
    assert_eq!(row_at(rows, &helper)["name"], "__ZN3foo3barEv");
    assert_eq!(row_at(rows, &helper)["display_name"], "foo::bar()");
    assert_eq!(row_at(rows, &exported)["display_name"], "baz::bar(int)");

    // search matches the raw and the readable names.
    let search = |query: &str| {
        json_with_path(
            &no_tool,
            &[
                "--format", "json", "search", project, query, "--kind", "function",
            ],
        )["results"]
            .clone()
    };
    // Both raw names contain `bar` (rank 2); equal ranks keep address order.
    let rows = search("bar");
    assert_eq!(
        names(&rows, "name"),
        ["_ZN3baz3barEi", "__ZN3foo3barEv"],
        "{rows}"
    );
    let found = search("foo::bar");
    assert_eq!(names(&found, "name"), ["__ZN3foo3barEv"], "{found}");
    assert_eq!(found[0]["display_name"], "foo::bar()");
    let found = search("bar(int)");
    assert_eq!(names(&found, "name"), ["_ZN3baz3barEi"], "{found}");
}

#[test]
fn cxx_looking_names_that_do_not_parse_stay_raw() {
    let target = analyzed_fixture("cxx-invalid");
    let project = target.to_str().unwrap();
    rename(project, "_helper", "_Zinvalid");
    rename(project, "_exported_sum", "_Z3fooiXYZ");
    rename(project, "_main", "_Z3foo i");
    rename(project, "__mh_execute_header", "___Z3fooi");
    let no_tool = scratch_dir("cxx-invalid-empty-path");
    let out = run_with_path(&no_tool, &["--format", "json", "functions", project]);
    assert!(out.status.success());
    assert!(out.stderr.is_empty());
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    for row in body["functions"].as_array().unwrap() {
        assert_eq!(row["display_name"], row["name"], "{row}");
    }
}

/// A Swift-looking name longer than the input cap of 4096 bytes keeps its raw
/// name and is not parsed; the command stays fast.
#[test]
fn a_name_over_the_input_cap_stays_raw_quickly() {
    let target = analyzed_fixture("over-cap");
    let project = target.to_str().unwrap();
    let long = format!("_$s17DamselSwiftSample4100{}yS2iF", "a".repeat(4100));
    assert!(long.len() > 4096);
    rename(project, "_helper", &long);
    rename(
        project,
        "_exported_sum",
        "_$s17DamselSwiftSample9publicAddyS2iF",
    );
    let no_tool = scratch_dir("over-cap-empty-path");
    for args in [
        &["functions", project][..],
        &["--format", "json", "functions", project][..],
        &[
            "--format", "json", "search", project, "_", "--kind", "function",
        ][..],
    ] {
        let started = std::time::Instant::now();
        let out = run_with_path(&no_tool, args);
        let elapsed = started.elapsed();
        assert!(out.status.success(), "{args:?}");
        assert!(out.stderr.is_empty(), "{args:?}");
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "{args:?}: {elapsed:?}"
        );
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains(&long), "{args:?}");
        assert!(!text.contains(&format!("DamselSwiftSample.{}", "a".repeat(4100))));
        assert!(
            text.contains("DamselSwiftSample.publicAdd"),
            "{args:?}: {text}"
        );
    }
    let body = json_with_path(&no_tool, &["--format", "json", "functions", project]);
    let row = body["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == long.as_str())
        .expect("long name listed");
    assert_eq!(row["display_name"], long.as_str());
}

/// Many names in one project all get their readable form: there is a cap
/// per name, none for the whole list.
#[test]
fn every_name_of_a_large_project_gets_its_readable_form() {
    const COUNT: usize = 20_000;
    let names: Vec<String> = (0..COUNT)
        .map(|index| format!("_$s17DamselSwiftSample6f{index:05}yS2iF"))
        .collect();
    let dir = scratch_dir("many-names");
    let target = dir.join("many-functions");
    std::fs::write(&target, elf_with_functions(&names)).unwrap();
    damsel().arg("analyze").arg(&target).assert().success();
    let project = target.to_str().unwrap();
    let no_tool = scratch_dir("many-names-empty-path");
    let body = json_with_path(&no_tool, &["--format", "json", "functions", project]);
    let rows = body["functions"].as_array().unwrap();
    let mut readable = 0;
    for row in rows {
        let Some(name) = row["name"].as_str() else {
            continue;
        };
        let Some(index) = name
            .strip_prefix("_$s17DamselSwiftSample6f")
            .and_then(|rest| rest.strip_suffix("yS2iF"))
        else {
            continue;
        };
        assert_eq!(
            row["display_name"],
            format!("DamselSwiftSample.f{index}"),
            "{row}"
        );
        readable += 1;
    }
    assert_eq!(readable, COUNT);
}

// ---------------------------------------------------------------------------
// CLI-F18: search matches display names
// ---------------------------------------------------------------------------

#[test]
fn f18_search_matches_raw_and_display_names() {
    let target = analyzed_fixture("f18");
    let project = target.to_str().unwrap();
    rename(project, "_helper", "_$s17DamselSwiftSample9publicAddyS2iF");
    rename(project, "_exported_sum", "_ADamselSwiftSample.publicAdd");
    let swift = "_$s17DamselSwiftSample9publicAddyS2iF";
    let other = "_ADamselSwiftSample.publicAdd";

    let no_tool = scratch_dir("f18-empty-path");
    let search = |path: &Path, query: &str, extra: &[&str]| {
        let mut args = vec![
            "--format", "json", "search", project, query, "--kind", "function",
        ];
        args.extend_from_slice(extra);
        json_with_path(path, &args)["results"].clone()
    };

    // The Swift name matches through its display name, exactly (rank 0), so
    // it comes before the substring match (rank 2).
    let rows = search(&no_tool, "DamselSwiftSample.publicAdd", &[]);
    assert_eq!(names(&rows, "name"), [swift, other], "{rows}");
    assert_eq!(rows[0]["display_name"], "DamselSwiftSample.publicAdd");

    // Case is ignored on the display name too: it starts with the query
    // (rank 1), the other name contains it (rank 2).
    let rows = search(&no_tool, "DAMSELSWIFTSAMPLE.P", &["-i"]);
    assert_eq!(names(&rows, "name"), [swift, other], "{rows}");

    // Both forms match: the better rank wins. The raw Swift name contains
    // `Damsel` (rank 2); its display name starts with it (rank 1).
    let rows = search(&no_tool, "Damsel", &[]);
    assert_eq!(names(&rows, "name"), [swift, other], "{rows}");

    // --raw-names matches raw names only.
    let rows = search(&no_tool, "DamselSwiftSample.publicAdd", &["--raw-names"]);
    assert_eq!(names(&rows, "name"), [other], "{rows}");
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

    // Only -i folds non-ASCII letters; the default folds ASCII only.
    let patched = patched_symbols_binary("f05-symbols-unicode");
    let patched = patched.to_str().unwrap();
    assert!(symbol_names(patched, &["--name", "_hélpe"]).is_empty());
    assert_eq!(
        symbol_names(patched, &["--name", "_hélpe", "-i"]),
        ["_hÉlpe"]
    );
    assert_eq!(
        symbol_names(patched, &["--name", "_HÉLPE", "-i"]),
        ["_hÉlpe"]
    );
}

// ---------------------------------------------------------------------------
// Filters: verbose patterns, smart case on regexes, kind list items
// ---------------------------------------------------------------------------

/// A verbose-mode pattern that ends in a comment ranks like any other.
#[test]
fn f04_verbose_regex_with_a_trailing_comment_ranks() {
    let target = analyzed_fixture("f04-verbose");
    let project = target.to_str().unwrap();
    let rows = search_rows(project, "(?x)_main # c", &["--regex"]);
    assert_eq!(
        names(&rows, "name").first().map(String::as_str),
        Some("_main"),
        "{rows}"
    );
    let rows = search_rows(project, "(?x) _ma # c", &["--regex", "--kind", "function"]);
    assert_eq!(names(&rows, "name"), ["_main"], "{rows}");
}

/// Smart case looks at literal characters only: escapes and classes such as
/// `\S` or `\W` are not upper-case letters.
#[test]
fn f05_smart_case_ignores_regex_escapes() {
    let target = analyzed_fixture("f05-smart-escapes");
    let project = target.to_str().unwrap();
    rename(project, "_helper", "_HELPER");
    assert_eq!(
        function_names(project, &["--name", r"_help\S+", "--regex", "-S"]),
        ["_HELPER"]
    );
    assert_eq!(
        function_names(project, &["--name", r"_hel\w\W*\D+", "--regex", "-S"]),
        ["_HELPER"]
    );
    assert!(function_names(project, &["--name", r"_Help\S+", "--regex", "-S"]).is_empty());
    // A literal upper-case letter in a class range counts.
    assert!(function_names(project, &["--name", r"_[A-Z]elper", "--regex", "-S"]).is_empty());
    assert_eq!(
        function_names(project, &["--name", r"_[A-Z]ELPER", "--regex", "-S"]),
        ["_HELPER"]
    );
}

/// Empty items in a kind list are ignored; an unknown kind is reported once.
#[test]
fn f21_kind_lists_ignore_empty_items_and_report_unknown_kinds_once() {
    let target = analyzed_fixture("f21-empty-items");
    let project = target.to_str().unwrap();
    let out = run(&["search", project, "_main", "--kind", "function,"]);
    assert!(out.status.success());
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run(&["search", project, "_main", "--kind", "bogus,bogus"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(stderr.matches("`bogus`").count(), 1, "{stderr}");
    // An empty list still matches nothing, as before lists.
    let body = json_stdout(&["--format", "json", "search", project, "_main", "--kind", ""]);
    assert_eq!(body["count"], 0);
    let out = run(&["search", project, "_main", "--kind", ""]);
    assert!(out.stderr.is_empty());
}
