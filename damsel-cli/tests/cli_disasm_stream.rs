//! `disasm --section` on a whole section, through the binary.
//!
//! The command decodes and writes such a listing in chunks. A request for
//! the same bytes as an address window (`--from`, `--to`) is decoded as one
//! window, so its rows are the reference for the rows of the section
//! listing. The comparison of the two paths inside one process, with chunk
//! sizes and thread counts the command line cannot choose, is in
//! `src/commands/disasm/stream_tests.rs`.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const SECTION: &str = "__text";

/// The largest text section among the fixtures (about 1,400 instructions):
/// more than one chunk.
const LARGE_FIXTURE: &str = "fixtures/bin/adversarial/swift-rich-arm64";

/// The flag sets a whole section is streamed for.
const STREAMED_VARIANTS: &[&[&str]] = &[
    &[],
    &["--no-annotations"],
    &["--show-references"],
    &["--no-annotations", "--show-references"],
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn damsel() -> Command {
    Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
}

fn run(args: &[String]) -> Output {
    damsel().args(args).output().expect("run damsel")
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(ToString::to_string).collect()
}

fn with_flags(base: &[String], flags: &[&str]) -> Vec<String> {
    let mut args = base.to_vec();
    args.extend(flags.iter().map(ToString::to_string));
    args
}

fn stdout_of(args: &[String]) -> String {
    let output = run(args);
    assert!(
        output.status.success(),
        "{args:?}: {:?}, stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty(), "{args:?}: stderr is not empty");
    String::from_utf8(output.stdout).expect("utf8 stdout")
}

fn json_data(args: &[String], pretty: bool) -> Value {
    let mut json_args = strings(&["--format", "json"]);
    if pretty {
        json_args.push("--pretty".to_string());
    }
    json_args.extend_from_slice(args);
    let mut value: Value = serde_json::from_str(&stdout_of(&json_args)).expect("json stdout");
    assert_eq!(value["command"], "disasm", "{args:?}");
    value["data"].take()
}

/// Every file under `fixtures/bin` whose text section disassembles.
fn disassemblable_fixtures() -> Vec<String> {
    fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read fixture directory") {
            let path = entry.expect("fixture entry").path();
            if path.is_dir() {
                walk(&path, files);
            } else {
                files.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(&repo_root().join("fixtures/bin"), &mut files);
    files.sort();
    let fixtures: Vec<String> = files
        .into_iter()
        .map(|path| path.to_str().expect("utf8 fixture path").to_string())
        .filter(|path| {
            // A file that loads with a diagnostic says so on stderr, which
            // this test holds empty; it is not one of the well-formed files.
            let output = run(&strings(&["disasm", path, "--section", SECTION]));
            output.status.success() && output.stderr.is_empty()
        })
        .collect();
    assert!(
        fixtures.len() >= 15,
        "only {} fixtures are accepted",
        fixtures.len()
    );
    fixtures
}

fn u64_field(value: &Value, key: &str) -> u64 {
    value[key]
        .as_u64()
        .unwrap_or_else(|| panic!("`{key}` is not a number in {value}"))
}

/// The instruction lines of a text listing: everything after the header.
fn instruction_lines(stdout: &str) -> &str {
    let (header, lines) = stdout.split_once('\n').expect("header line");
    assert!(header.starts_with("target: "), "{header}");
    lines
}

#[test]
fn streamed_disassembly_rows_are_the_rows_of_the_same_address_window() {
    let (mut listings, mut rows) = (0, 0);
    for fixture in disassemblable_fixtures() {
        let section = strings(&["disasm", &fixture, "--section", SECTION]);
        let header = json_data(&section, false);
        let start = u64_field(&header, "start_address");
        let end = u64_field(&header, "end_address");
        if end == start {
            continue;
        }
        let window = with_flags(
            &section,
            &[
                "--from",
                &format!("{start:#x}"),
                "--to",
                &format!("{end:#x}"),
            ],
        );
        for flags in STREAMED_VARIANTS {
            let streamed = with_flags(&section, flags);
            let windowed = with_flags(&window, flags);
            let context = format!("{streamed:?}");

            let text = stdout_of(&streamed);
            assert!(
                instruction_lines(&text) == instruction_lines(&stdout_of(&windowed)),
                "{context}: text lines differ from the lines of the window"
            );

            let json = json_data(&streamed, false);
            let count = usize::try_from(u64_field(&json, "instruction_count")).expect("count");
            let instructions = json["instructions"].as_array().expect("instructions");
            assert_eq!(instructions.len(), count, "{context}");
            assert_eq!(text.lines().count(), count + 1, "{context}");
            assert_eq!(u64_field(&json, "decoded_bytes"), end - start, "{context}");
            assert!(
                json["instructions"] == json_data(&windowed, false)["instructions"],
                "{context}: JSON rows differ from the rows of the window"
            );
            // The pretty form holds the same values.
            assert!(json == json_data(&streamed, true), "{context}: pretty");
            listings += 1;
            rows += count;
        }
    }
    assert!(listings >= 60, "{listings} listings");
    assert!(rows > 10_000, "{rows} rows");
}

/// The JSON listings of the large fixture, compact and pretty.
#[cfg(unix)]
fn json_disassembly_commands() -> Vec<Vec<String>> {
    let fixture = repo_root().join(LARGE_FIXTURE);
    let section = strings(&[
        "disasm",
        fixture.to_str().expect("utf8 path"),
        "--section",
        SECTION,
    ]);
    let mut json = strings(&["--format", "json"]);
    json.extend_from_slice(&section);
    let mut pretty = strings(&["--format", "json", "--pretty"]);
    pretty.extend_from_slice(&section);
    vec![
        json.clone(),
        pretty,
        // Decoded as one window; the rows are still written one by one.
        with_flags(&json, &["--show-values"]),
        with_flags(&json, &["--analysis"]),
    ]
}

/// The JSON listing leaves in blocks like the text listing, so a reader
/// that has gone away ends it the same way: killed by SIGPIPE, with nothing
/// on stderr.
#[cfg(unix)]
#[test]
fn closed_stdout_ends_streamed_disassembly_json_quietly() {
    use std::os::unix::process::ExitStatusExt;

    const SIGPIPE: i32 = 13;
    for command in json_disassembly_commands() {
        let (reader, writer) = std::io::pipe().expect("pipe");
        drop(reader);
        let output = damsel()
            .args(&command)
            .stdout(writer)
            .stderr(Stdio::piped())
            .output()
            .expect("run damsel");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.signal(),
            Some(SIGPIPE),
            "{command:?}: status {:?}, stderr: {stderr}",
            output.status
        );
        assert!(stderr.is_empty(), "{command:?}: stderr: {stderr}");
    }
}

/// A write error that is not a closed pipe ends the JSON listing with the
/// status of a failed `println!`, 101, and names the error on stderr.
#[cfg(target_os = "linux")]
#[test]
fn stdout_write_error_ends_streamed_disassembly_json_with_status_101() {
    for command in json_disassembly_commands() {
        let full = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .expect("open /dev/full");
        let output = damsel()
            .args(&command)
            .stdout(full)
            .stderr(Stdio::piped())
            .output()
            .expect("run damsel");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(101), "{command:?}: {stderr}");
        assert!(
            stderr.contains("failed printing to stdout: No space left on device"),
            "{command:?}: {stderr}"
        );
    }
}
