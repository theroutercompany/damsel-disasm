//! Guard for moves of the CLI definition: the `--help` text of the top level
//! and of every subcommand, found by walking the `Commands:` sections, must
//! stay byte-identical.

use assert_cmd::Command;

fn help_text(path: &[String]) -> String {
    let output = Command::cargo_bin("damsel-cli")
        .expect("binary exists")
        .args(path)
        .arg("--help")
        .output()
        .expect("run --help");
    assert!(output.status.success(), "--help failed for {path:?}");
    String::from_utf8(output.stdout).expect("help is UTF-8")
}

/// Subcommand names listed under `Commands:`, without clap's own `help`.
fn subcommands(help: &str) -> Vec<String> {
    help.lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| line.starts_with("  "))
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| *name != "help")
        .map(str::to_string)
        .collect()
}

fn walk(path: &mut Vec<String>, out: &mut String, count: &mut usize) {
    let help = help_text(path);
    let words: Vec<&str> = std::iter::once("damsel-cli")
        .chain(path.iter().map(String::as_str))
        .collect();
    out.push_str(&format!("===== {} --help\n", words.join(" ")));
    out.push_str(&help);
    *count += 1;
    for name in subcommands(&help) {
        path.push(name);
        walk(path, out, count);
        path.pop();
    }
}

#[test]
fn help_output_unchanged() {
    let mut out = String::new();
    let mut count = 0;
    walk(&mut Vec::new(), &mut out, &mut count);
    // Top level, 42 commands, 2 `project`, 20 `cache` and 2 `observe`
    // subcommands.
    assert_eq!(count, 67, "help pages walked");
    insta::assert_snapshot!("help", out);
}
