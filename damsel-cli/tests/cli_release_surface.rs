//! What a user meets first: `--version`, the one-line description of the
//! tool and of every command, and the error a Mach-O-only command gives on
//! an ELF file.

use assert_cmd::Command;
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .join("fixtures/bin")
        .join(name)
}

fn stdout(args: &[&str]) -> String {
    let output = Command::cargo_bin("damsel-cli")
        .expect("binary exists")
        .args(args)
        .output()
        .expect("run");
    assert!(output.status.success(), "{args:?} failed: {output:?}");
    String::from_utf8(output.stdout).expect("UTF-8")
}

#[test]
fn version_flag_prints_the_workspace_version() {
    let expected = format!("damsel {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(stdout(&["--version"]), expected);
    assert_eq!(stdout(&["-V"]), expected);
}

#[test]
fn top_level_help_names_both_formats_and_every_command_has_a_description() {
    let help = stdout(&["--help"]);
    let first = help.lines().next().unwrap_or_default();
    assert!(first.contains("Mach-O") && first.contains("ELF"), "{first}");
    let commands = help
        .lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| line.starts_with("  "));
    for line in commands {
        let mut words = line.split_whitespace();
        let name = words.next().unwrap_or_default();
        assert!(
            words.next().is_some(),
            "command `{name}` has no description"
        );
        assert!(!line.contains("Wave"), "planning label in help: {line}");
        assert!(!line.ends_with(' '), "trailing space in help: {line:?}");
    }
    let cache = stdout(&["cache", "--help"]);
    for line in cache
        .lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| line.starts_with("  "))
    {
        let mut words = line.split_whitespace();
        let name = words.next().unwrap_or_default();
        assert!(words.next().is_some(), "`cache {name}` has no description");
    }
}

#[test]
fn mach_o_command_on_an_elf_file_points_to_analyze() {
    let output = Command::cargo_bin("damsel-cli")
        .expect("binary exists")
        .arg("info")
        .arg(fixture("elf-x86_64-sample"))
        .output()
        .expect("run");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unsupported input kind: Elf64"), "{stderr}");
    assert!(stderr.contains("damsel analyze"), "{stderr}");
}
