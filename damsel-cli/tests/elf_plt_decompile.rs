//! Calls into the PLT of a linked ELF64 image through the real binary: the
//! disassembly carries the import name as a stub reference and the
//! pseudocode names the callee (`abort()`, `printf(...)`) instead of
//! `sub_<addr>()`. Fixtures: `fixtures/bin/elf-plt-*`, built from
//! `fixtures/src/elf-plt.c` (commands in `fixtures/README.md`).

use assert_cmd::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Tells apart scratch directories made in the same clock tick: the
/// clock of some hosts counts only microseconds, and tests run in parallel.
static SCRATCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A fresh directory under the system temp directory, removed when the
/// value drops.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn analyzed(fixture: &str) -> (Scratch, PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let seq = SCRATCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "damsel-cli-elf-plt-{fixture}-{}-{nanos}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let dir = Scratch(dir);
    let target = dir.0.join(fixture);
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(fixture);
    std::fs::copy(source, &target).expect("copy fixture");
    Command::cargo_bin("damsel-cli")
        .unwrap()
        .arg("analyze")
        .arg(&target)
        .assert()
        .success();
    (dir, target)
}

fn decompile(target: &Path) -> String {
    let out = Command::cargo_bin("damsel-cli")
        .unwrap()
        .arg("decompile")
        .arg(target)
        .args(["--function", "plt_main"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn check_decompile(fixture: &str) {
    let (_dir, target) = analyzed(fixture);
    let text = decompile(&target);
    for call in ["abort();", "puts(", "exit("] {
        assert!(text.contains(call), "{fixture}: no `{call}` in\n{text}");
    }
    assert!(text.contains("printf("), "{fixture}: no printf( in\n{text}");
    // `abort` and `exit` end their blocks (the noreturn imports of #495).
    for call in ["abort();", "exit("] {
        let line = text
            .lines()
            .position(|l| l.contains(call))
            .unwrap_or_else(|| panic!("{fixture}: no `{call}` in\n{text}"));
        let after = text.lines().nth(line + 1).map(str::trim);
        assert_eq!(
            after,
            Some("// does not return"),
            "{fixture}: `{call}` is not followed by `// does not return` in\n{text}"
        );
    }
    // No call of plt_main goes by address.
    for line in text.lines().filter(|l| l.trim_start().starts_with("sub_")) {
        assert!(
            line.contains("goto") || !line.trim_end().ends_with("();"),
            "{fixture}: unnamed call `{line}` in\n{text}"
        );
    }
}

#[test]
fn x86_64_lazy_plt_calls_decompile_to_import_names() {
    check_decompile("elf-plt-x86_64");
}

#[test]
fn x86_64_ibt_plt_calls_decompile_to_import_names() {
    check_decompile("elf-plt-x86_64-ibt");
}

#[test]
fn aarch64_plt_calls_decompile_to_import_names() {
    check_decompile("elf-plt-aarch64");
}

/// The disassembly of a call site names the import in the stub
/// reference, as Mach-O stub calls do.
#[test]
fn disassembly_of_a_plt_call_carries_a_stub_reference() {
    let (_dir, target) = analyzed("elf-plt-x86_64-ibt");
    let out = Command::cargo_bin("damsel-cli")
        .unwrap()
        .args([
            "--format",
            "json",
            "disasm",
            "--show-references",
            "--at",
            "0x14e1",
            "--count",
            "1",
        ])
        .arg(&target)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    let instruction = &body["data"]["instructions"][0];
    assert_eq!(instruction["mnemonic"], "call");
    let references = serde_json::to_string(&instruction["references"]).unwrap();
    assert!(
        references.contains("abort") && references.to_lowercase().contains("stub"),
        "{references}"
    );
}
