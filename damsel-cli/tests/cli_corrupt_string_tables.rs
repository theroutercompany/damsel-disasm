//! `analyze` on an ELF whose string table or section-name table runs past the
//! end of the file. It must succeed and report what object 0.39 reported for
//! the same file: the names are lost, and the rest of the file is analysed.

use assert_cmd::Command;
use std::path::{Path, PathBuf};

const SAMPLE: &str = "fixtures/bin/elf-x86_64-sample";

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

/// A fresh, empty scratch directory per test.
fn scratch(name: &str) -> PathBuf {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cli-corrupt-string-tables-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

/// The sample with the named section's `sh_offset` moved past the end of the file.
fn sample_with_section_past_end(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(SAMPLE);
    let mut bytes = std::fs::read(path).expect("read the ELF sample fixture");
    let shoff = u64_at(&bytes, 0x28) as usize;
    let shnum = u16_at(&bytes, 0x3c) as usize;
    let shstrndx = u16_at(&bytes, 0x3e) as usize;
    let header = |index: usize| shoff + index * 64;
    let names = u64_at(&bytes, header(shstrndx) + 0x18) as usize;
    let target = (0..shnum)
        .find(|&index| {
            let start = names + u32_at(&bytes, header(index)) as usize;
            let end = start + bytes[start..].iter().position(|&b| b == 0).unwrap();
            &bytes[start..end] == name.as_bytes()
        })
        .expect("the sample has the named section");
    let field = header(target) + 0x18;
    let past_end = bytes.len() as u64 + 0x1000;
    bytes[field..field + 8].copy_from_slice(&past_end.to_le_bytes());
    bytes
}

/// Runs `analyze` on a copy of the sample with `section` past the end, and
/// returns its standard output.
fn analyze_past_end(section: &str, scratch_name: &str) -> String {
    let dir = scratch(scratch_name);
    let target = dir.join("sample");
    std::fs::write(&target, sample_with_section_past_end(section)).expect("write the sample copy");
    let output = damsel()
        .arg("analyze")
        .arg(&target)
        .output()
        .expect("run analyze");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "analyze failed: {stderr}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn assert_summary(stdout: &str, expected: &[&str]) {
    for line in expected {
        assert!(
            stdout.lines().any(|found| found == *line),
            "missing {line:?} in:\n{stdout}"
        );
    }
}

#[test]
fn symbol_string_table_past_the_end_analyses_as_before() {
    let stdout = analyze_past_end(".strtab", "strtab");
    assert_summary(
        &stdout,
        &[
            "  objects     = 12",
            "  facts       = 13",
            "  xrefs       = 22 (8 function bounds)",
            "  strings     = 0",
        ],
    );
}

#[test]
fn section_name_table_past_the_end_analyses_as_before() {
    let stdout = analyze_past_end(".shstrtab", "shstrtab");
    assert_summary(
        &stdout,
        &[
            "  objects     = 8",
            "  facts       = 9",
            "  xrefs       = 22 (8 function bounds)",
            "  strings     = 0",
        ],
    );
}
