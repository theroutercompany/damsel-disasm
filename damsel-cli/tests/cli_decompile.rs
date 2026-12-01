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

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn scratch_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damsel-cli-decompile-{name}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

/// Copy a fixture into a fresh directory and analyze it there.
fn analyzed_fixture(fixture: &str, scratch: &str) -> PathBuf {
    let dir = scratch_dir(scratch);
    let target = dir.join(fixture);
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

const ELF_FUNCTIONS: [&str; 5] = ["add_bias", "sum_to", "classify", "sample_main", "_start"];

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
    assert_eq!(statement_count(&body), 6, "{body:#}");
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
    assert_eq!(statement_count(&body), 2, "{body:#}");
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
    // last function (`_start`, which runs to the section end) cannot be
    // read, so analysis seeds `_start` but records no bound for it.
    let dir = scratch_dir("no-bound");
    let target = dir.join("elf-x86_64-sample");
    let mut bytes = std::fs::read(repo_root().join("fixtures/bin/elf-x86_64-sample")).unwrap();
    grow_text_section(&mut bytes, 0x1000);
    std::fs::write(&target, bytes).unwrap();
    damsel().arg("analyze").arg(&target).assert().success();

    let out = damsel().arg("functions").arg(&target).output().unwrap();
    let listing = String::from_utf8(out.stdout).unwrap();
    let start_row = listing
        .lines()
        .find(|line| line.contains(" _start "))
        .unwrap_or_else(|| panic!("_start is seeded: {listing}"));
    assert!(
        start_row.trim_end().ends_with('-'),
        "no bound for _start: {start_row}"
    );

    for selector in ["_start", "0x2012f0"] {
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
    assert!(text.starts_with("0x201280  fn "), "{text}");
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
    assert!(!text.contains(','), "first address only: {text}");
    assert_address_column(&text);
}

// ---------------------------------------------------------------------------
// CLI-D46: the window extends from the bound to the next function start
// ---------------------------------------------------------------------------

/// `swift-sample`: the recovered bounds end at the last `ret`; the
/// overflow traps that branches reach sit after it, before the next
/// function. (name, start, trap addresses, next function start)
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
