//! `damsel decompile` through the real binary: the function window comes
//! from the stored bound, the ELF decoder follows the machine type,
//! `--assert` writes only after the function resolves, and the real ELF64
//! fixtures (`fixtures/bin/elf-*-sample`) analyze and decompile.
//!
//! Pseudocode text changes as the decompiler grows (callee names, elided
//! lines), so these tests assert line counts, source addresses, error
//! codes and fact counts, not statement text.

use assert_cmd::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Tells apart scratch directories made in the same clock tick: the
/// clock of some hosts counts only microseconds, and tests run in parallel.
static SCRATCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

/// A fresh directory under the system temp directory, removed with
/// everything in it when the value drops, at the end of the test whether
/// it passes or fails. It reads as `path`: the directory itself, or a
/// file in it (see [`Scratch::file`]).
struct Scratch {
    dir: PathBuf,
    path: PathBuf,
}

impl Scratch {
    /// The same directory, read as the file `name` in it.
    fn file(mut self, name: &str) -> Self {
        self.path = self.dir.join(name);
        self
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl std::ops::Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<std::ffi::OsStr> for Scratch {
    fn as_ref(&self) -> &std::ffi::OsStr {
        self.path.as_os_str()
    }
}

fn scratch_dir(name: &str) -> Scratch {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let seq = SCRATCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "damsel-cli-decompile-{name}-{}-{nanos}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    Scratch {
        path: dir.clone(),
        dir,
    }
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

/// Copy a fixture into a fresh directory and analyze it there.
fn analyzed_fixture(fixture: &str, scratch: &str) -> Scratch {
    let target = scratch_dir(scratch).file(fixture);
    std::fs::copy(repo_root().join("fixtures/bin").join(fixture), &target)
        .unwrap_or_else(|e| panic!("copy {fixture}: {e}"));
    damsel().arg("analyze").arg(&target).assert().success();
    target
}

fn decompile_json(target: &Path, args: &[&str]) -> Value {
    let out = damsel()
        .arg("--format")
        .arg("json")
        .arg("decompile")
        .arg(target)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "decompile {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("decompile json")
}

fn decompile_text(target: &Path, args: &[&str]) -> std::process::Output {
    damsel()
        .arg("decompile")
        .arg(target)
        .args(args)
        .output()
        .unwrap()
}

fn lines(body: &Value) -> &Vec<Value> {
    body["pseudocode"]["lines"]
        .as_array()
        .expect("pseudocode lines")
}

/// Pseudocode lines inside the function body (the header and the
/// closing brace sit at indent 0).
fn statement_count(body: &Value) -> usize {
    lines(body)
        .iter()
        .filter(|line| line["indent"].as_u64().unwrap_or(0) > 0)
        .count()
}

fn source_addresses(body: &Value) -> Vec<u64> {
    lines(body)
        .iter()
        .flat_map(|line| {
            line["source_addresses"]
                .as_array()
                .expect("source addresses")
                .iter()
                .map(|a| a.as_u64().expect("address"))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn fact_count(target: &Path) -> u64 {
    let out = damsel()
        .arg("project")
        .arg("show")
        .arg(target)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();
    assert!(out.status.success());
    let body: Value = serde_json::from_slice(&out.stdout).expect("project show json");
    body["facts"].as_u64().expect("fact count")
}

fn error_code(out: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    stderr
        .split_once('[')
        .and_then(|(_, rest)| rest.split_once(']'))
        .map(|(code, _)| code.to_string())
        .unwrap_or(stderr)
}

// ---------------------------------------------------------------------------
// TEST-D05: real ELF64 fixtures
// ---------------------------------------------------------------------------

const ELF_FUNCTIONS: [&str; 8] = [
    "add_bias",
    "sum_to",
    "classify",
    "sample_main",
    "_start",
    "early_return",
    "checked_div",
    "several_returns",
];

#[test]
fn real_elf_fixtures_analyze_and_decompile() {
    for fixture in ["elf-aarch64-sample", "elf-x86_64-sample"] {
        let target = analyzed_fixture(fixture, fixture);

        let out = damsel()
            .arg("functions")
            .arg(&target)
            .arg("--format")
            .arg("json")
            .output()
            .unwrap();
        assert!(out.status.success(), "{fixture}: functions failed");
        let body: Value = serde_json::from_slice(&out.stdout).expect("functions json");
        let listed = body.to_string();
        for name in ELF_FUNCTIONS {
            assert!(
                listed.contains(&format!("\"{name}\"")),
                "{fixture}: {name} not listed: {listed}"
            );
        }

        let body = decompile_json(&target, &["--function", "sum_to"]);
        assert!(
            statement_count(&body) > 0,
            "{fixture}: empty pseudocode: {body}"
        );
    }
}

// ---------------------------------------------------------------------------
// CLI-D46: the window is the stored bound
// ---------------------------------------------------------------------------

/// `arm64-stripped`: the unnamed function at 0x1000004a0 has six
/// instructions and ends where `_main` starts (0x1000004b8).
const STRIPPED_FUNCTION: u64 = 0x1_0000_04a0;
const STRIPPED_MAIN: u64 = 0x1_0000_04b8;

#[test]
fn address_selector_uses_function_bound() {
    let target = analyzed_fixture("arm64-stripped", "bound-address");
    let body = decompile_json(&target, &["--function", "0x1000004a0"]);
    assert!(statement_count(&body) > 0, "{body:#}");
    let addresses = source_addresses(&body);
    assert!(
        addresses
            .iter()
            .all(|a| (STRIPPED_FUNCTION..STRIPPED_MAIN).contains(a)),
        "a line from outside the bound: {addresses:x?}"
    );

    // Text output: no line of `_main`.
    let out = decompile_text(&target, &["--function", "0x1000004a0"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(!text.contains("0x1000004b8"), "{text}");
}

#[test]
fn name_selector_uses_function_bound() {
    // `_exported_sum` (0x100000460) has a size-0 symbol; the next symbol
    // is `_main`, so a symbol window also covers the unnamed function.
    let target = analyzed_fixture("arm64-stripped", "bound-name");
    let body = decompile_json(&target, &["--function", "_exported_sum"]);
    let addresses = source_addresses(&body);
    assert!(
        addresses.iter().all(|a| *a < STRIPPED_FUNCTION),
        "a line from outside the bound: {addresses:x?}"
    );
}

#[test]
fn address_inside_a_function_is_a_typed_error() {
    let target = analyzed_fixture("arm64-stripped", "bound-inside");
    let out = decompile_text(&target, &["--function", "0x1000004a4"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(error_code(&out), "function_not_found");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("0x1000004a0"),
        "names the containing function: {stderr}"
    );
    assert!(out.stdout.is_empty());
}

// ---------------------------------------------------------------------------
// CLI-D23: --assert writes only after the function resolves
// ---------------------------------------------------------------------------

#[test]
fn failed_assert_writes_nothing() {
    let target = analyzed_fixture("arm64-symbolized", "assert-order");
    let before = fact_count(&target);

    for selector in ["_no_such_function", "0x1000004bc"] {
        let out = decompile_text(&target, &["--function", selector, "--assert", "x8=0x1000"]);
        assert_eq!(out.status.code(), Some(1), "{selector}: {out:?}");
        assert_eq!(fact_count(&target), before, "{selector}: facts written");
    }

    // A malformed assertion after a good one writes nothing either.
    let out = decompile_text(
        &target,
        &[
            "--function",
            "_main",
            "--assert",
            "x8=0x1000",
            "--assert",
            "nope",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(error_code(&out), "invalid_args");
    assert_eq!(fact_count(&target), before);

    // The success path still persists its assertion.
    let body = decompile_json(&target, &["--function", "_main", "--assert", "x8=0x1000"]);
    assert_eq!(body["steered"], true);
    assert_eq!(fact_count(&target), before + 1);
}

// ---------------------------------------------------------------------------
// CLI-F35: the ELF decoder follows the machine type
// ---------------------------------------------------------------------------

#[test]
fn aarch64_elf_decompile_uses_arm64() {
    let target = analyzed_fixture("elf-aarch64-sample", "aarch64-lift");
    // add_bias: `add w0, w0, #0x5; ret` (two instructions).
    let body = decompile_json(&target, &["--function", "add_bias"]);
    assert_eq!(body["unknown_count"], 0, "{body:#}");
    assert!(statement_count(&body) > 0, "{body:#}");
    let text = body.to_string();
    for x86_register in ["eax", "rax", "rdi"] {
        assert!(
            !text.contains(x86_register),
            "x86 lift of arm64 code: {text}"
        );
    }
    assert!(text.contains("w0"), "arm64 registers: {text}");

    // sum_to has a loop and a call; it lifts without unknown operations.
    let body = decompile_json(&target, &["--function", "sum_to"]);
    assert_eq!(body["unknown_count"], 0, "{body:#}");
}

// ---------------------------------------------------------------------------
// CLI-D37: an ELF function without a stored bound
// ---------------------------------------------------------------------------

/// Grow the `.text` section header of an ELF64 little-endian file by
/// `extra` bytes, past the end of its loadable segment.
fn grow_text_section(bytes: &mut [u8], extra: u64) {
    let u16_at = |b: &[u8], at: usize| u16::from_le_bytes(b[at..at + 2].try_into().unwrap());
    let u32_at = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
    let u64_at = |b: &[u8], at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    let shoff = u64_at(bytes, 0x28) as usize;
    let shentsize = u16_at(bytes, 0x3a) as usize;
    let shnum = u16_at(bytes, 0x3c) as usize;
    let shstrndx = u16_at(bytes, 0x3e) as usize;
    let names = u64_at(bytes, shoff + shstrndx * shentsize + 0x18) as usize;
    for index in 0..shnum {
        let header = shoff + index * shentsize;
        let name = names + u32_at(bytes, header) as usize;
        if bytes[name..].starts_with(b".text\0") {
            let size = u64_at(bytes, header + 0x20) + extra;
            bytes[header + 0x20..header + 0x28].copy_from_slice(&size.to_le_bytes());
            return;
        }
    }
    panic!("no .text section");
}

#[test]
fn elf_seed_without_bound_is_error() {
    // `.text` claims more bytes than its segment holds: the window of the
    // last function (`several_returns`, which recovery reads to the
    // section end) cannot be read, so analysis seeds it but records no
    // bound for it.
    let dir = scratch_dir("no-bound");
    let target = dir.join("elf-x86_64-sample");
    let mut bytes = std::fs::read(repo_root().join("fixtures/bin/elf-x86_64-sample")).unwrap();
    grow_text_section(&mut bytes, 0x1000);
    std::fs::write(&target, bytes).unwrap();
    damsel().arg("analyze").arg(&target).assert().success();

    let out = damsel()
        .arg("functions")
        .arg(&target)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();
    assert!(out.status.success());
    let listing: Value = serde_json::from_slice(&out.stdout).expect("functions json");
    let row = listing["functions"]
        .as_array()
        .expect("functions")
        .iter()
        .find(|row| row["name"] == "several_returns")
        .unwrap_or_else(|| panic!("several_returns is seeded: {listing}"));
    assert_eq!(row["address"], "0x2013a0", "{row}");
    assert!(row["bound"].is_null(), "no bound: {row}");

    for selector in ["several_returns", "0x2013a0"] {
        let out = decompile_text(&target, &["--function", selector]);
        assert_eq!(out.status.code(), Some(1), "{selector}: {out:?}");
        assert_eq!(error_code(&out), "function_not_found", "{selector}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("bound"), "{selector}: {stderr}");
        assert!(out.stdout.is_empty(), "{selector}");
    }

    // The functions with a bound still decompile.
    let body = decompile_json(&target, &["--function", "sum_to"]);
    assert!(statement_count(&body) > 0);
}

// ---------------------------------------------------------------------------
// CLI-F38: --addresses
// ---------------------------------------------------------------------------

fn assert_address_column(text: &str) {
    let mut width = None;
    let mut prefixed = 0;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("0x") {
            let digits = rest
                .find(|c: char| !c.is_ascii_hexdigit())
                .unwrap_or(rest.len());
            assert!(digits > 0, "{line}");
            let column = 2 + digits;
            assert_eq!(&line[column..column + 2], "  ", "{line}");
            assert_eq!(
                *width.get_or_insert(column),
                column,
                "ragged column: {text}"
            );
            prefixed += 1;
        }
    }
    let width = width.expect("at least one prefixed line");
    for line in text.lines().filter(|l| !l.starts_with("0x")) {
        assert!(
            line.len() >= width + 2 && line[..width + 2].trim().is_empty(),
            "unprefixed line not indented to the column: {line:?}"
        );
    }
    assert!(prefixed > 1, "{text}");
}

#[test]
fn addresses_prefix() {
    // ELF: plain pseudocode without the flag, an address column with it.
    let target = analyzed_fixture("elf-x86_64-sample", "addresses-elf");
    let plain = decompile_text(&target, &["--function", "sum_to"]);
    assert!(plain.status.success());
    let plain = String::from_utf8(plain.stdout).unwrap();
    assert!(plain.starts_with("fn "), "{plain}");

    let out = decompile_text(&target, &["--function", "sum_to", "--addresses"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("0x2012d0  fn "), "{text}");
    assert_address_column(&text);
    // Same pseudocode, one line each.
    assert_eq!(text.lines().count(), plain.lines().count());
    for (with, without) in text.lines().zip(plain.lines()) {
        assert!(with.ends_with(without), "{with:?} vs {without:?}");
    }

    // JSON output does not change with the flag.
    let json = decompile_json(&target, &["--function", "sum_to"]);
    let json_flag = decompile_json(&target, &["--function", "sum_to", "--addresses"]);
    assert_eq!(json, json_flag);

    // Mach-O: the flag shows the first source address only.
    let target = analyzed_fixture("arm64-symbolized", "addresses-macho");
    let out = decompile_text(&target, &["--function", "_main", "--addresses"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    for line in text.lines() {
        let column = line.split("  ").next().unwrap_or_default();
        assert!(!column.contains(','), "one address per line: {line}");
    }
    assert_address_column(&text);
}

/// `checked_div` on x86_64: `cdq` and `idiv` lift to unknown lines that
/// carry their own instruction address, and nothing else.
#[test]
fn address_column_matches_json() {
    let target = analyzed_fixture("elf-x86_64-sample", "addresses-json");
    let body = decompile_json(&target, &["--function", "checked_div"]);
    let expected: Vec<String> = lines(&body)
        .iter()
        .map(|line| {
            line["source_addresses"]
                .as_array()
                .expect("source addresses")
                .last()
                .map(|a| format!("{:#x}", a.as_u64().expect("address")))
                .unwrap_or_default()
        })
        .collect();
    let cdq = lines(&body)
        .iter()
        .find(|line| {
            line["text"]
                .as_str()
                .is_some_and(|t| t.contains("unknown: cdq"))
        })
        .unwrap_or_else(|| panic!("a `cdq` line: {body:#}"));
    assert_eq!(
        cdq["source_addresses"],
        serde_json::json!([0x201396]),
        "{body:#}"
    );

    let out = decompile_text(&target, &["--function", "checked_div", "--addresses"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let column: Vec<String> = text
        .lines()
        .map(|line| {
            line.split("  ")
                .next()
                .unwrap_or_default()
                .trim()
                .to_string()
        })
        .collect();
    assert_eq!(column, expected, "{text}");
}

#[test]
fn addresses_with_all_is_a_usage_error() {
    let target = analyzed_fixture("arm64-stripped", "addresses-all");
    let out_dir = scratch_dir("addresses-all-out");
    let out = damsel()
        .arg("decompile")
        .arg(&target)
        .arg("--all")
        .arg("--out")
        .arg(&out_dir)
        .arg("--addresses")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(error_code(&out), "invalid_args");
    assert_eq!(std::fs::read_dir(&out_dir).unwrap().count(), 0);
}

// ---------------------------------------------------------------------------
// CLI-D46: the window extends from the bound to the next function start
// ---------------------------------------------------------------------------

/// `swift-sample`: the overflow traps that branches reach sit after the
/// first `ret`, before the next function; the window keeps them whether
/// the stored bound stops at that `ret` (older recovery) or covers them.
/// (name, start, trap addresses, next function start)
const SWIFT_TRAPS: [(&str, &str, &[u64], u64); 2] = [
    (
        "_$s17DamselSwiftSample9publicAddyS2iF",
        "0x100000840",
        &[0x1_0000_086c],
        0x1_0000_0870,
    ),
    (
        "_$s17DamselSwiftSample11chooseValueyS2iF",
        "0x100000908",
        &[0x1_0000_09e4, 0x1_0000_09e8],
        0x1_0000_09ec,
    ),
];

#[test]
fn name_window_keeps_trailing_trap_blocks() {
    let target = analyzed_fixture("swift-sample", "traps-name");
    for (name, _, traps, next) in SWIFT_TRAPS {
        let body = decompile_json(&target, &["--function", name]);
        let addresses = source_addresses(&body);
        for trap in traps {
            assert!(
                addresses.contains(trap),
                "{name}: trap block {trap:#x} missing: {addresses:x?}"
            );
        }
        assert!(
            addresses.iter().all(|a| *a < next),
            "{name}: a line of the next function: {addresses:x?}"
        );
    }
}

/// Lines of a decompile body without the header (it names the selector).
fn body_lines(body: &Value) -> Vec<Value> {
    lines(body).iter().skip(1).cloned().collect()
}

#[test]
fn address_window_matches_name_window() {
    let target = analyzed_fixture("swift-sample", "traps-address");
    for (name, address, _, _) in SWIFT_TRAPS {
        let by_name = decompile_json(&target, &["--function", name]);
        let by_address = decompile_json(&target, &["--function", address]);
        assert_eq!(
            body_lines(&by_name),
            body_lines(&by_address),
            "{name} vs {address}"
        );
        assert_eq!(by_name["frame"], by_address["frame"], "{name}");
    }
}

#[test]
fn address_inside_trap_block_names_its_function() {
    // 0x10000086c is publicAdd's trap, inside its window (past the
    // stored bound where recovery stops at the first `ret`).
    let target = analyzed_fixture("swift-sample", "traps-inside");
    let out = decompile_text(&target, &["--function", "0x10000086c"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(error_code(&out), "function_not_found");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("inside the function at 0x100000840"),
        "names the containing function: {stderr}"
    );
}

#[test]
fn elf_address_past_the_bound_names_its_function() {
    // 0x20139a is checked_div's trap (`ud2`), after its first `ret`.
    let target = analyzed_fixture("elf-x86_64-sample", "elf-inside");
    let out = decompile_text(&target, &["--function", "0x20139a"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(error_code(&out), "function_not_found");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("inside the function at 0x201390 (checked_div)"),
        "names the containing function: {stderr}"
    );
}

fn annotate_rename(target: &Path, function: &str, name: &str) {
    damsel()
        .arg("annotate")
        .arg(target)
        .arg("--function")
        .arg(function)
        .arg("--rename")
        .arg(name)
        .assert()
        .success();
}

#[test]
fn renamed_function_keeps_its_window_by_symbol_name() {
    let target = analyzed_fixture("arm64-stripped", "rename-window");
    annotate_rename(&target, "_exported_sum", "mysum");
    for selector in ["_exported_sum", "mysum"] {
        let body = decompile_json(&target, &["--function", selector]);
        let addresses = source_addresses(&body);
        assert!(!addresses.is_empty(), "{selector}");
        assert!(
            addresses.iter().all(|a| *a < STRIPPED_FUNCTION),
            "{selector}: a line from outside the function: {addresses:x?}"
        );
    }
}

#[test]
fn duplicate_elf_names_take_the_lowest_address() {
    let target = analyzed_fixture("elf-aarch64-sample", "duplicate-names");
    annotate_rename(&target, "checked_div", "dup");
    annotate_rename(&target, "several_returns", "dup");
    let by_name = decompile_json(&target, &["--function", "dup"]);
    let by_address = decompile_json(&target, &["--function", "0x2103d4"]);
    assert_eq!(body_lines(&by_name), body_lines(&by_address));
}

// A defined ELF symbol may carry `|` in its name; the exact name selects it.
#[test]
fn elf_symbol_name_with_pipe_selects_the_function() {
    let target = scratch_dir("pipe-name").file("pipe-named");
    if !build_pipe_named_elf(&target) {
        eprintln!("skipping: no C compiler for an x86_64 ELF");
        return;
    }
    damsel().arg("analyze").arg(&target).assert().success();

    let by_name = decompile_json(&target, &["--function", "weird|name"]);
    let by_address = decompile_json(&target, &["--function", &format!("{PIPE_FN_ADDRESS:#x}")]);
    assert!(!lines(&by_name).is_empty());
    assert_eq!(body_lines(&by_name), body_lines(&by_address));
}

const PIPE_FN_ADDRESS: u64 = 0x401010;

// A symbol named `weird` and another named `weird|name`: each exact name
// selects its own function, although the seed of `weird|name` is named
// `weird` (the seed payload cuts names at `|`).
#[test]
fn elf_name_before_a_pipe_selects_its_own_symbol() {
    let target = scratch_dir("pipe-prefix").file("pipe-prefix");
    if !build_elf(&target, PIPE_AND_PREFIX_ASM) {
        eprintln!("skipping: no C compiler for an x86_64 ELF");
        return;
    }
    damsel().arg("analyze").arg(&target).assert().success();

    for (name, address) in [("weird", PREFIX_FN_ADDRESS), ("weird|name", PIPE_FN_ADDRESS)] {
        let by_name = decompile_json(&target, &["--function", name]);
        let by_address = decompile_json(&target, &["--function", &format!("{address:#x}")]);
        assert!(!lines(&by_name).is_empty(), "{name}");
        assert_eq!(body_lines(&by_name), body_lines(&by_address), "{name}");
    }
}

const PREFIX_FN_ADDRESS: u64 = 0x401020;

// A function renamed to the part of its `|` symbol name before the `|` is
// selected by that name when no symbol has it as its whole name.
#[test]
fn elf_rename_to_the_part_before_a_pipe_selects_the_function() {
    let target = scratch_dir("pipe-rename").file("pipe-named");
    if !build_pipe_named_elf(&target) {
        eprintln!("skipping: no C compiler for an x86_64 ELF");
        return;
    }
    damsel().arg("analyze").arg(&target).assert().success();
    damsel()
        .arg("annotate")
        .arg(&target)
        .args(["--function", &format!("{PIPE_FN_ADDRESS:#x}"), "--rename", "weird"])
        .assert()
        .success();

    let by_name = decompile_json(&target, &["--function", "weird"]);
    let by_address = decompile_json(&target, &["--function", &format!("{PIPE_FN_ADDRESS:#x}")]);
    assert!(!lines(&by_name).is_empty());
    assert_eq!(body_lines(&by_name), body_lines(&by_address));
}

// A function with both `weird|name` and a local `weird` keeps `weird` as a
// whole name of its own, so another function's local `weird` does not take
// the selection from it.
#[test]
fn elf_whole_name_alias_keeps_the_lower_function() {
    let target = scratch_dir("pipe-alias").file("pipe-alias");
    if !build_elf_from(&target, &[PIPE_WITH_ALIAS_ASM, LOCAL_WEIRD_ASM]) {
        eprintln!("skipping: no C compiler for an x86_64 ELF");
        return;
    }
    damsel().arg("analyze").arg(&target).assert().success();

    let by_name = decompile_json(&target, &["--function", "weird"]);
    let by_address = decompile_json(&target, &["--function", &format!("{PIPE_FN_ADDRESS:#x}")]);
    assert!(!lines(&by_name).is_empty());
    assert_eq!(body_lines(&by_name), body_lines(&by_address));
}

// A data symbol named `weird` is no function, so it does not make the
// function `weird|name` give up the name `weird`.
#[test]
fn elf_data_symbol_does_not_take_a_cut_name() {
    let target = scratch_dir("pipe-data").file("pipe-data");
    let asm = ".text\n.globl _start\n.type _start,@function\n_start:\n\tret\n\t.size _start, .-_start\n\
         .p2align 4\n.globl \"weird|name\"\n.type \"weird|name\",@function\n\"weird|name\":\n\
         \tmov $7, %eax\n\tadd $5, %eax\n\tret\n\t.size \"weird|name\", .-\"weird|name\"\n\
         .data\n.globl weird\n.type weird,@object\nweird:\n\t.quad 1\n\t.size weird, 8\n";
    if !build_elf(&target, asm) {
        eprintln!("skipping: no C compiler for an x86_64 ELF");
        return;
    }
    damsel().arg("analyze").arg(&target).assert().success();

    let by_name = decompile_json(&target, &["--function", "weird"]);
    let by_address = decompile_json(&target, &["--function", &format!("{PIPE_FN_ADDRESS:#x}")]);
    assert!(!lines(&by_name).is_empty());
    assert_eq!(body_lines(&by_name), body_lines(&by_address));
}

/// `_start` at 0x401000, `weird|a` at 0x401010, `weird|b` at 0x401020,
/// `other` at `RENAMED_FN_ADDRESS` and `weird` at 0x401040, each a
/// different body.
const TWO_CUTS_ASM: &str = ".text\n.globl _start\n.type _start,@function\n_start:\n\tret\n\t.size _start, .-_start\n\
     .p2align 4\n.globl \"weird|a\"\n.type \"weird|a\",@function\n\"weird|a\":\n\tmov $2, %eax\n\tret\n\t.size \"weird|a\", .-\"weird|a\"\n\
     .p2align 4\n.globl \"weird|b\"\n.type \"weird|b\",@function\n\"weird|b\":\n\tmov $3, %eax\n\tret\n\t.size \"weird|b\", .-\"weird|b\"\n\
     .p2align 4\n.globl other\n.type other,@function\nother:\n\tmov $4, %eax\n\tret\n\t.size other, .-other\n\
     .p2align 4\n.globl weird\n.type weird,@function\nweird:\n\tmov $5, %eax\n\tret\n\t.size weird, .-weird\n";

const RENAMED_FN_ADDRESS: u64 = 0x401030;

// Two cut names before it do not hide a function renamed to the selector:
// the rename is found before the symbol of that whole name.
#[test]
fn elf_rename_after_two_cut_names_is_found() {
    let target = scratch_dir("pipe-two-cuts").file("pipe-two-cuts");
    if !build_elf(&target, TWO_CUTS_ASM) {
        eprintln!("skipping: no C compiler for an x86_64 ELF");
        return;
    }
    damsel().arg("analyze").arg(&target).assert().success();
    damsel()
        .arg("annotate")
        .arg(&target)
        .args(["--function", &format!("{RENAMED_FN_ADDRESS:#x}"), "--rename", "weird"])
        .assert()
        .success();

    let by_name = decompile_json(&target, &["--function", "weird"]);
    let by_address =
        decompile_json(&target, &["--function", &format!("{RENAMED_FN_ADDRESS:#x}")]);
    assert!(!lines(&by_name).is_empty());
    assert_eq!(body_lines(&by_name), body_lines(&by_address));
}

/// `_start` at 0x401000 and, at `PIPE_FN_ADDRESS`, a function with the
/// global symbol `weird|name` and the local alias `weird` (returns 12).
const PIPE_WITH_ALIAS_ASM: &str = ".text\n.globl _start\n.type _start,@function\n_start:\n\tret\n\t.size _start, .-_start\n\
     .p2align 4\n.globl \"weird|name\"\n.type \"weird|name\",@function\n.type weird,@function\n\"weird|name\":\nweird:\n\
     \tmov $7, %eax\n\tadd $5, %eax\n\tret\n\t.size \"weird|name\", .-\"weird|name\"\n\t.size weird, .-weird\n";

/// A second object whose local function `weird` (returns 1) links after
/// the first object's text.
const LOCAL_WEIRD_ASM: &str = ".text\n.p2align 4\n.type weird,@function\nweird:\n\
     \tmov $1, %eax\n\tret\n\t.size weird, .-weird\n";

/// Assemble and link `sources`, in order, into a static x86_64 ELF at `out`
/// with its text at 0x401000; `false` without a C compiler.
fn build_elf_from(out: &Path, sources: &[&str]) -> bool {
    let mut command = std::process::Command::new("cc");
    command.args(["-nostdlib", "-static", "-no-pie", "-Wl,-Ttext=0x401000", "-o"]).arg(out);
    for (index, asm) in sources.iter().enumerate() {
        let source = out.with_extension(format!("{index}.s"));
        std::fs::write(&source, asm).expect("write asm");
        command.arg(&source);
    }
    command.status().is_ok_and(|status| status.success())
}

/// `_start` at 0x401000, `weird|name` at `PIPE_FN_ADDRESS` (returns 12)
/// and `weird` at `PREFIX_FN_ADDRESS` (returns 1).
const PIPE_AND_PREFIX_ASM: &str = ".text\n.globl _start\n.type _start,@function\n_start:\n\tret\n\t.size _start, .-_start\n\
     .p2align 4\n.globl \"weird|name\"\n.type \"weird|name\",@function\n\"weird|name\":\n\
     \tmov $7, %eax\n\tadd $5, %eax\n\tret\n\t.size \"weird|name\", .-\"weird|name\"\n\
     .p2align 4\n.globl weird\n.type weird,@function\nweird:\n\
     \tmov $1, %eax\n\tret\n\t.size weird, .-weird\n";

/// Assemble and link `asm` into a static x86_64 ELF at `out` with its text
/// at 0x401000; `false` without a C compiler.
fn build_elf(out: &Path, asm: &str) -> bool {
    let source = out.with_extension("s");
    std::fs::write(&source, asm).expect("write asm");
    std::process::Command::new("cc")
        .args(["-nostdlib", "-static", "-no-pie", "-Wl,-Ttext=0x401000", "-o"])
        .arg(out)
        .arg(&source)
        .status()
        .is_ok_and(|status| status.success())
}

/// A static x86_64 ELF with `_start` at 0x401000 and a function
/// symbol `weird|name` at `PIPE_FN_ADDRESS`, written to `out` beside its
/// assembly source; `false` without a C compiler.
fn build_pipe_named_elf(out: &Path) -> bool {
    let asm = out.with_extension("s");
    std::fs::write(
        &asm,
        ".text\n.globl _start\n.type _start,@function\n_start:\n\tret\n\t.size _start, .-_start\n\
         .p2align 4\n.globl \"weird|name\"\n.type \"weird|name\",@function\n\"weird|name\":\n\
         \tmov $7, %eax\n\tadd $5, %eax\n\tret\n\t.size \"weird|name\", .-\"weird|name\"\n",
    )
    .expect("write asm");
    std::process::Command::new("cc")
        .args(["-nostdlib", "-static", "-no-pie", "-Wl,-Ttext=0x401000", "-o"])
        .arg(out)
        .arg(&asm)
        .status()
        .is_ok_and(|status| status.success())
}

// ---------------------------------------------------------------------------
// CLI-D46 (ELF): the window covers code after the first return
// ---------------------------------------------------------------------------

/// Functions of `elf-sample.c` with code after their first `ret`:
/// (name, symbol start, symbol size, `return` lines, trap block).
type ElfShape = (&'static str, u64, u64, usize, Option<u64>);

const ELF_SHAPES: [(&str, [ElfShape; 3]); 2] = [
    (
        "elf-x86_64-sample",
        [
            ("early_return", 0x20_1360, 46, 2, None),
            ("checked_div", 0x20_1390, 12, 1, Some(0x20_139a)),
            ("several_returns", 0x20_13a0, 61, 4, None),
        ],
    ),
    (
        "elf-aarch64-sample",
        [
            ("early_return", 0x21_0390, 68, 2, None),
            ("checked_div", 0x21_03d4, 16, 1, Some(0x21_03e0)),
            ("several_returns", 0x21_03e4, 88, 4, None),
        ],
    ),
];

/// Targets of `goto sub_<hex>` in the pseudocode text.
fn goto_targets(body: &Value) -> Vec<u64> {
    lines(body)
        .iter()
        .flat_map(|line| {
            let text = line["text"].as_str().unwrap_or_default().to_string();
            text.split("goto sub_")
                .skip(1)
                .filter_map(|rest| {
                    let digits: String = rest.chars().take_while(char::is_ascii_hexdigit).collect();
                    u64::from_str_radix(&digits, 16).ok()
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The listing of each shape covers its symbol extent and nothing else.
fn assert_covers_shapes(target: &Path, fixture: &str, shapes: &[ElfShape]) {
    for &(name, start, size, returns, trap) in shapes {
        let end = start + size;
        let body = decompile_json(target, &["--function", name]);
        let addresses = source_addresses(&body);
        assert!(
            addresses.iter().all(|a| (start..end).contains(a)),
            "{fixture} {name}: a line outside the symbol: {addresses:x?}"
        );
        // Every goto stays inside the symbol. The JSON lines carry block
        // starts, not block ends, and the x86_64 lift does not split a
        // block at a jump into its middle, so a target may sit inside a
        // listed block; the `return` count and the trap block show the
        // listing reaches the end of the symbol.
        for target in goto_targets(&body) {
            assert!(
                (start..end).contains(&target),
                "{fixture} {name}: goto {target:#x} outside the symbol: {body:#}"
            );
        }
        let return_lines = lines(&body)
            .iter()
            .filter(|line| {
                let text = line["text"].as_str().unwrap_or_default().trim();
                text == "return;" || text.starts_with("return ") || text.starts_with("return;")
            })
            .count();
        assert_eq!(return_lines, returns, "{fixture} {name}: {body:#}");
        if let Some(trap) = trap {
            assert!(
                addresses.contains(&trap),
                "{fixture} {name}: trap block {trap:#x} missing: {addresses:x?}"
            );
        }
    }
}

#[test]
fn elf_window_covers_the_symbol_extent() {
    for (fixture, shapes) in ELF_SHAPES {
        let target = analyzed_fixture(fixture, "elf-extent");
        assert_covers_shapes(&target, fixture, &shapes);
    }
}

/// Rebuild the project of `target` with the stored bound of the function
/// at each start replaced by `start..end` (`stop=return`), the bound that
/// recovery stored before it covered whole functions (projects analyzed
/// then keep it). The store only inserts facts, so the project is
/// rebuilt through the store API from its own sources and facts.
fn with_short_bounds(target: &Path, bounds: &[(u64, u64)]) {
    use damsel_project::{
        AnalysisProjectMeta, Create, FactKind, ProjectId, ProjectStore, TypedStore, open_store,
    };
    let name = target.file_name().unwrap().to_str().unwrap();
    let project = target.with_file_name(format!("{name}.damsel"));
    let probe = AnalysisProjectMeta {
        project_id: ProjectId::new("probe"),
        name: name.to_string(),
        analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    let (meta, sources, facts) = {
        let store = open_store(&project.join("project.db"), Create::Existing, &probe).unwrap();
        (
            store.meta().unwrap(),
            store.sources().unwrap(),
            store.facts().unwrap(),
        )
    };
    std::fs::remove_dir_all(&project).unwrap();
    std::fs::create_dir(&project).unwrap();
    let mut store = open_store(&project.join("project.db"), Create::New, &meta).unwrap();
    let mut source_ids = std::collections::BTreeMap::new();
    for source in sources {
        let old = source.source_id;
        let parent = source.parent_source_id.map(|id| source_ids[&id]);
        let new = store
            .add_source(damsel_project::SourceRecord {
                parent_source_id: parent,
                ..source
            })
            .unwrap();
        source_ids.insert(old, new);
    }
    let replaced = |fact: &damsel_project::AnalysisFact| {
        fact.kind.as_str() == "function_bound"
            && fact
                .object_id
                .as_ref()
                .and_then(|object| {
                    bounds.iter().find(|(start, _)| {
                        object.kind() == "function" && object.key() == format!("{start:#x}")
                    })
                })
                .is_some()
    };
    let mut written = 0;
    for mut fact in facts {
        fact.source_id = source_ids[&fact.source_id];
        if replaced(&fact) {
            let key = fact.object_id.as_ref().unwrap().key().to_string();
            let (start, end) = bounds
                .iter()
                .find(|(start, _)| key == format!("{start:#x}"))
                .unwrap();
            fact.payload = format!("{start:#x}-{end:#x}|stop=return");
            fact.kind = FactKind::new("function_bound");
            written += 1;
        }
        store.put_fact(fact).unwrap();
    }
    assert!(written >= bounds.len(), "a stored bound per start");
}

#[test]
fn elf_window_covers_the_extent_past_a_short_stored_bound() {
    for (fixture, shapes) in ELF_SHAPES {
        let target = analyzed_fixture(fixture, "elf-short-bound");
        let bounds: Vec<(u64, u64)> = shapes
            .iter()
            .map(|(_, start, _, _, _)| (*start, start + 4))
            .collect();
        with_short_bounds(&target, &bounds);
        assert_covers_shapes(&target, fixture, &shapes);
    }
    // An address past the short bound names its function.
    let target = analyzed_fixture("elf-x86_64-sample", "elf-short-inside");
    with_short_bounds(&target, &[(0x20_1390, 0x20_1394)]);
    let out = decompile_text(&target, &["--function", "0x20139a"]);
    assert_eq!(error_code(&out), "function_not_found");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("inside the function at 0x201390 (checked_div)"),
        "{stderr}"
    );
}

#[test]
fn macho_window_covers_traps_past_a_short_stored_bound() {
    let target = analyzed_fixture("swift-sample", "macho-short-bound");
    let bounds: Vec<(u64, u64)> = SWIFT_TRAPS
        .iter()
        .map(|(_, start, _, _)| {
            let start = u64::from_str_radix(start.trim_start_matches("0x"), 16).unwrap();
            (start, start + 4)
        })
        .collect();
    with_short_bounds(&target, &bounds);
    for (name, address, traps, next) in SWIFT_TRAPS {
        let by_name = decompile_json(&target, &["--function", name]);
        let addresses = source_addresses(&by_name);
        for trap in traps {
            assert!(
                addresses.contains(trap),
                "{name}: trap block {trap:#x} missing: {addresses:x?}"
            );
        }
        assert!(
            addresses.iter().all(|a| *a < next),
            "{name}: a line of the next function: {addresses:x?}"
        );
        let by_address = decompile_json(&target, &["--function", address]);
        assert_eq!(body_lines(&by_name), body_lines(&by_address), "{name}");
    }
    let out = decompile_text(&target, &["--function", "0x10000086c"]);
    assert_eq!(error_code(&out), "function_not_found");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("inside the function at 0x100000840"),
        "{stderr}"
    );
}

/// File offset of the section header named `name`.
fn section_header(bytes: &[u8], name: &[u8]) -> Option<usize> {
    let u16_at = |at: usize| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap());
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let shoff = u64_at(0x28) as usize;
    let shentsize = u16_at(0x3a) as usize;
    let shnum = u16_at(0x3c) as usize;
    let names = u64_at(shoff + u16_at(0x3e) as usize * shentsize + 0x18) as usize;
    (0..shnum)
        .map(|index| shoff + index * shentsize)
        .find(|header| {
            let at = names + u32_at(*header) as usize;
            bytes[at..].starts_with(name) && bytes[at + name.len()] == 0
        })
}

/// An ELF64 copy of `elf-x86_64-sample` without frame information (the
/// `.eh_frame` section renamed), with `edit` applied to the `.symtab`
/// entry at `address` (its value and size fields).
fn tampered_x86_64(scratch: &str, address: u64, edit: impl Fn(&mut [u8])) -> Scratch {
    let mut bytes = std::fs::read(repo_root().join("fixtures/bin/elf-x86_64-sample")).unwrap();
    let eh_frame = section_header(&bytes, b".eh_frame").expect(".eh_frame");
    let shoff = u64::from_le_bytes(bytes[0x28..0x30].try_into().unwrap()) as usize;
    let shentsize = u16::from_le_bytes(bytes[0x3a..0x3c].try_into().unwrap()) as usize;
    let shstrndx = u16::from_le_bytes(bytes[0x3e..0x40].try_into().unwrap()) as usize;
    let names = u64::from_le_bytes(
        bytes[shoff + shstrndx * shentsize + 0x18..shoff + shstrndx * shentsize + 0x20]
            .try_into()
            .unwrap(),
    ) as usize;
    let name =
        names + u32::from_le_bytes(bytes[eh_frame..eh_frame + 4].try_into().unwrap()) as usize;
    bytes[name + ".eh_fram".len()] = b'x';

    let symtab = section_header(&bytes, b".symtab").expect(".symtab");
    let offset =
        u64::from_le_bytes(bytes[symtab + 0x18..symtab + 0x20].try_into().unwrap()) as usize;
    let size = u64::from_le_bytes(bytes[symtab + 0x20..symtab + 0x28].try_into().unwrap()) as usize;
    let entry = (offset..offset + size)
        .step_by(24)
        .find(|entry| {
            u64::from_le_bytes(bytes[entry + 8..entry + 16].try_into().unwrap()) == address
        })
        .expect("symbol at address");
    edit(&mut bytes[entry + 8..entry + 24]);

    let target = scratch_dir(scratch).file("elf-x86_64-sample");
    std::fs::write(&target, bytes).unwrap();
    damsel().arg("analyze").arg(&target).assert().success();
    target
}

#[test]
fn elf_window_keeps_the_bound_past_a_short_symbol() {
    // several_returns (0x2013a0) with a 4-byte symbol and no FDE: the
    // window still covers whatever the stored bound covers. Every block
    // a branch reaches below the bound's end is listed.
    let target = tampered_x86_64("short-symbol", 0x20_13a0, |field| {
        field[8..16].copy_from_slice(&4u64.to_le_bytes());
    });
    let out = damsel()
        .arg("functions")
        .arg(&target)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();
    let listing: Value = serde_json::from_slice(&out.stdout).expect("functions json");
    let bound = listing["functions"]
        .as_array()
        .expect("functions")
        .iter()
        .find(|row| row["address"] == "0x2013a0")
        .and_then(|row| row["bound"].as_str())
        .unwrap_or_else(|| panic!("a bound for several_returns: {listing}"))
        .to_string();
    let bound_end = bound
        .split('|')
        .next()
        .and_then(|range| range.split_once('-'))
        .and_then(|(_, end)| u64::from_str_radix(end.trim_start_matches("0x"), 16).ok())
        .expect("bound end");

    let body = decompile_json(&target, &["--function", "several_returns"]);
    let addresses = source_addresses(&body);
    if bound_end > 0x20_13a4 {
        assert!(
            addresses.iter().any(|a| *a > 0x20_13a4),
            "the bound {bound} reaches past the symbol size: {body:#}"
        );
    }
    for target in goto_targets(&body) {
        if target < bound_end {
            assert!(
                addresses.contains(&target),
                "block {target:#x} inside the bound {bound} is missing: {body:#}"
            );
        }
    }
}

#[test]
fn elf_window_stops_at_the_symbol_extent() {
    // checked_div (0x201390) loses its symbol and has no FDE, so nothing
    // starts there: early_return's window ends at its symbol size
    // (0x20138e), not at the next function start (0x2013a0).
    let target = tampered_x86_64("unseeded-next", 0x20_1390, |field| {
        field[0..8].copy_from_slice(&0u64.to_le_bytes());
    });
    let body = decompile_json(&target, &["--function", "early_return"]);
    let addresses = source_addresses(&body);
    assert!(
        addresses.iter().all(|a| *a < 0x20_138e),
        "checked_div's code in early_return: {addresses:x?}"
    );
}

// ---------------------------------------------------------------------------
// CLI-D46: an unknown ELF name reads only the annotations
// ---------------------------------------------------------------------------

fn project_db(target: &Path) -> PathBuf {
    let name = target.file_name().unwrap().to_str().unwrap();
    target.with_file_name(format!("{name}.damsel/project.db"))
}

/// Add a seed and a bound fact to the project of `target` whose payloads
/// cannot be read back: their bytes in `project.db` are rewritten to
/// invalid UTF-8, so any read of the seed or bound facts fails. The
/// navigation index is left as it is.
fn write_unreadable_seed_and_bound(target: &Path) {
    use damsel_project::{
        AnalysisFact, AnalysisProjectMeta, Confidence, Create, FactKind, FactProvenance, ObjectId,
        ProjectId, ProjectStore, TypedStore, open_store,
    };
    // Sorts after every other payload before and after the rewrite, so
    // the payload indexes stay ordered.
    const MARK: &[u8] = &[0x7f; 32];
    let name = target.file_name().unwrap().to_str().unwrap();
    let db = project_db(target);
    let probe = AnalysisProjectMeta {
        project_id: ProjectId::new("probe"),
        name: name.to_string(),
        analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    {
        let mut store = open_store(&db, Create::Existing, &probe).unwrap();
        let source_id = store.sources().unwrap()[0].source_id;
        for kind in ["seed", "function_bound"] {
            store
                .put_fact(AnalysisFact {
                    source_id,
                    object_id: Some(ObjectId::new("function", "0x201000")),
                    kind: FactKind::new(kind),
                    payload: String::from_utf8(MARK.to_vec()).unwrap(),
                    confidence: Confidence::Inferred,
                    provenance: FactProvenance::analyzer("test_v1", "test"),
                })
                .unwrap();
        }
    }
    // Closing the last connection checkpoints the WAL into `project.db`.
    let wal = db.with_file_name("project.db-wal");
    assert!(
        !std::fs::metadata(&wal).is_ok_and(|m| m.len() > 0),
        "the WAL is checkpointed"
    );
    let mut bytes = std::fs::read(&db).unwrap();
    let mut rewritten = 0;
    let mut at = 0;
    while let Some(offset) = bytes[at..].windows(MARK.len()).position(|w| w == MARK) {
        let start = at + offset;
        bytes[start..start + MARK.len()].fill(0xff);
        at = start + MARK.len();
        rewritten += 1;
    }
    assert!(rewritten >= 2, "both payloads are in project.db");
    std::fs::write(&db, bytes).unwrap();
}

/// [`write_unreadable_seed_and_bound`], and the navigation index removed.
fn with_unreadable_seed_and_bound(target: &Path) {
    write_unreadable_seed_and_bound(target);
    // Any read of the seeds or bounds now fails. The navigation index holds
    // its own copy of the functions and reads the facts of one function
    // only, so it would answer without touching these; the project is
    // read from its facts here.
    let db = project_db(target);
    for name in ["nav.db", "nav.db-wal", "nav.db-shm"] {
        let _ = std::fs::remove_file(db.with_file_name(name));
    }
    let out = decompile_text(target, &["--function", "sum_to"]);
    assert_eq!(error_code(&out), "store_error", "{out:?}");
}

#[test]
fn unknown_elf_name_reads_only_the_annotations() {
    // No symbol and no rename has the name: the error comes from the
    // annotations alone, without reading the seeds and bounds.
    let target = analyzed_fixture("elf-x86_64-sample", "unknown-name");
    annotate_rename(&target, "sum_to", "renamed_sum");
    with_unreadable_seed_and_bound(&target);
    let out = decompile_text(&target, &["--function", "no_such_function"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(error_code(&out), "function_not_found", "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no_such_function"), "{stderr}");
    assert!(out.stdout.is_empty());

    // Without an index a rename's name still needs the seeds (and so
    // fails here). With one it does not: see the next test.
    let out = decompile_text(&target, &["--function", "renamed_sum"]);
    assert_eq!(error_code(&out), "store_error", "{out:?}");
}

#[test]
fn an_index_reads_the_facts_of_the_function_asked_about_only() {
    // A fresh index, and then a seed and a bound written on one function
    // object without an event: the index stays fresh. What a selector
    // reads decides whether it sees the facts.
    let target = analyzed_fixture("elf-x86_64-sample", "indexed-unreadable");
    write_unreadable_seed_and_bound(&target);
    assert!(project_db(&target).with_file_name("nav.db").is_file());

    // The address of the object reads its facts.
    let out = decompile_text(&target, &["--function", "0x201000"]);
    assert_eq!(error_code(&out), "store_error", "{out:?}");
    // An unrelated function does not.
    let out = decompile_text(&target, &["--function", "sum_to"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(!out.stdout.is_empty());
}

// ---------------------------------------------------------------------------
// DEC-F08: the real prologue and epilogue fold into one line
// ---------------------------------------------------------------------------

#[test]
fn exported_sum_prologue_and_epilogue_fold_into_one_line() {
    // `_exported_sum` at 0x100000460: sub sp, sp, #0x20; stp x29, x30,
    // [sp, #0x10]; add x29, sp, #0x10; ... ldp x29, x30, [sp, #0x10];
    // add sp, sp, #0x20; ret.
    let target = analyzed_fixture("arm64-symbolized", "prologue-fold");
    let body = decompile_json(&target, &["--function", "_exported_sum"]);
    let texts: Vec<&str> = lines(&body)
        .iter()
        .map(|line| line["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts[0], "fn _exported_sum() {");
    // The body names the frame pointer (`[x29, #-4]`), so `add x29, sp,
    // #0x10` stays visible.
    assert_eq!(
        texts[1],
        "// elided: callee-saved register save/restore, stack frame setup/teardown \
         (4 instructions)"
    );
    assert!(texts.contains(&"fp = (sp + 0x10);"), "{texts:#?}");
    assert!(
        texts.iter().all(|t| !t.contains("sp = (sp")),
        "{texts:#?}"
    );
    // The spills and the call stay.
    assert!(texts.contains(&"_helper(0x1 /* inferred: 1 args */);"), "{texts:#?}");
    let elided: Vec<(u64, &str)> = body["pseudocode"]["elided"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["address"].as_u64().unwrap(), e["mnemonic"].as_str().unwrap()))
        .collect();
    assert_eq!(
        elided,
        [
            (0x100000460, "sub"),
            (0x100000464, "stp"),
            (0x100000494, "ldp"),
            (0x100000498, "add"),
        ]
    );
}

#[test]
fn addresses_column_of_the_fold_line_is_the_first_folded_instruction() {
    // The fold line names the prologue first; `--addresses` shows that
    // address, not the epilogue's.
    let target = analyzed_fixture("arm64-symbolized", "prologue-fold-address");
    let out = decompile_text(&target, &["--function", "_exported_sum", "--addresses"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    let fold = text
        .lines()
        .find(|line| line.contains("// elided:"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(fold.trim_start().starts_with("0x100000460"), "{fold}");
}
