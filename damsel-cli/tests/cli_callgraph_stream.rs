//! The JSON of `query` trees and of `callgraph` is written as it is
//! produced, through the real binary.
//!
//! * The bytes. The JSON of an answer under the bound is the compact
//!   serialization of its parsed value (members in key order), which is what
//!   the answers were before they were streamed.
//! * The memory. An answer of many nodes is written in pieces, so it runs in
//!   a small address space, and a reader that has gone away ends it quietly.
//!   The projects are static x86_64 ELF files built with the C compiler; the
//!   tests skip, and say so, elsewhere.

use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_damsel-cli");

/// A scratch directory, removed when the value is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "damsel-callgraph-stream-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An analyzed static x86_64 ELF of `functions` functions `f0`, `f1`, ...
/// where each calls `calls` others, built with the C compiler. `None` where
/// there is no compiler or the host is not x86_64.
fn build_elf(scratch: &Scratch, functions: usize, calls: usize) -> Option<String> {
    if !cfg!(target_arch = "x86_64") {
        return None;
    }
    let mut source = String::from(".text\n");
    for at in 0..functions {
        source.push_str(&format!(".globl f{at}\n.type f{at},@function\nf{at}:\n"));
        for call in 0..calls {
            let to = (at * (2 * call + 3) + call * 7919 + 1) % functions;
            source.push_str(&format!("\tcall f{to}\n"));
        }
        source.push_str(&format!("\tret\n.size f{at}, .-f{at}\n"));
    }
    source.push_str(".globl _start\n.type _start,@function\n_start:\n\tcall f0\n\tret\n");
    source.push_str(".size _start, .-_start\n");
    let path = scratch.0.join("graph.s");
    std::fs::write(&path, source).expect("write source");
    let target = scratch.0.join("graph");
    let built = Command::new("cc")
        .args([
            "-nostdlib",
            "-static",
            "-no-pie",
            "-Wl,-Ttext=0x401000",
            "-o",
        ])
        .arg(&target)
        .arg(&path)
        .status()
        .is_ok_and(|status| status.success());
    if !built {
        return None;
    }
    let target = target.display().to_string();
    let analyzed = Command::new(BIN)
        .args(["analyze", &target])
        .env_remove("DAMSEL_ACTOR")
        .output()
        .expect("run damsel-cli");
    assert!(
        analyzed.status.success(),
        "{}",
        String::from_utf8_lossy(&analyzed.stderr)
    );
    Some(target)
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(BIN)
        .args(args)
        .env_remove("DAMSEL_ACTOR")
        .output()
        .expect("run damsel-cli")
}

/// The JSON answers that come in pieces.
fn json_commands(project: &str) -> Vec<Vec<String>> {
    let with = |rest: &[&str]| {
        let mut args: Vec<String> = ["--format", "json", rest[0], project]
            .map(String::from)
            .to_vec();
        args.extend(rest[1..].iter().map(|part| part.to_string()));
        args
    };
    vec![
        with(&["query", "--callers-of", "f1"]),
        with(&["query", "--callees-of", "f0"]),
        with(&["query", "--callees-of", "f0", "--depth", "3"]),
        with(&["query", "--callers-of", "f5", "--depth", "4"]),
        with(&[
            "query",
            "--callees-of",
            "f0",
            "--depth",
            "6",
            "--max-nodes",
            "50",
        ]),
        with(&["callgraph", "--root", "f0", "--depth", "3"]),
        with(&[
            "callgraph",
            "--root",
            "f7",
            "--direction",
            "callers",
            "--depth",
            "5",
        ]),
        with(&[
            "callgraph",
            "--root",
            "f0",
            "--depth",
            "9",
            "--max-nodes",
            "40",
        ]),
    ]
}

/// What a streamed answer must be: the parsed value, serialized compact, and
/// a newline.
#[test]
fn streamed_json_is_the_compact_serialization_of_its_value() {
    let scratch = Scratch::new("bytes");
    let Some(project) = build_elf(&scratch, 300, 4) else {
        eprintln!("skipped: needs an x86_64 host with a C compiler");
        return;
    };
    for args in json_commands(&project) {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = run(&args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8(output.stdout).expect("UTF-8");
        let value: Value = serde_json::from_str(&text).expect("JSON");
        assert_eq!(
            text,
            format!("{}\n", serde_json::to_string(&value).expect("serialize")),
            "{args:?}"
        );
    }
}

/// The address space the big answers may use. The same answer held as one
/// value takes several times this.
const ADDRESS_SPACE_KB: u32 = 300_000;

/// Functions and calls of the big project: a walk from `f0` reaches all of
/// them in a few levels.
const FUNCTIONS: usize = 20_000;
const CALLS: usize = 8;
const NODES: &str = "1000000";

fn big_args(project: &str) -> Vec<String> {
    [
        "--format",
        "json",
        "query",
        project,
        "--callees-of",
        "f0",
        "--depth",
        "7",
        "--max-nodes",
        NODES,
    ]
    .map(String::from)
    .to_vec()
}

#[cfg(unix)]
fn limited(project: &str, rest: &[&str]) -> Command {
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(format!("ulimit -v {ADDRESS_SPACE_KB}; exec \"$0\" \"$@\""))
        .arg(BIN)
        .args(big_args(project))
        .args(rest)
        .env_remove("DAMSEL_ACTOR");
    command
}

/// A reader that has gone away ends the answer the way it ends `cat`: killed
/// by SIGPIPE with nothing on stderr. An answer that is built whole before
/// it is written is killed by the allocator instead.
#[cfg(unix)]
#[test]
fn closed_stdout_ends_a_big_json_answer_quietly() {
    use std::os::unix::process::ExitStatusExt;

    const SIGPIPE: i32 = 13;
    let scratch = Scratch::new("closed");
    let Some(project) = build_elf(&scratch, FUNCTIONS, CALLS) else {
        eprintln!("skipped: needs an x86_64 host with a C compiler");
        return;
    };
    let (reader, writer) = std::io::pipe().expect("pipe");
    drop(reader);
    let output = limited(&project, &[])
        .stdout(writer)
        .stderr(Stdio::piped())
        .output()
        .expect("run damsel");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.signal(),
        Some(SIGPIPE),
        "status {:?}, stderr: {stderr}",
        output.status
    );
    assert!(stderr.is_empty(), "stderr: {stderr}");
}

/// The same answer read to its end in the same address space: complete.
#[cfg(unix)]
#[test]
fn a_big_json_answer_runs_in_a_small_address_space() {
    let scratch = Scratch::new("read");
    let Some(project) = build_elf(&scratch, FUNCTIONS, CALLS) else {
        eprintln!("skipped: needs an x86_64 host with a C compiler");
        return;
    };
    let output = limited(&project, &[]).output().expect("run damsel");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{:?}: {stderr}", output.status);
    let text = String::from_utf8(output.stdout).expect("UTF-8");
    assert!(
        text.starts_with("{\"action\":\"callees\""),
        "head: {:?}",
        &text[..60]
    );
    assert!(
        text.ends_with("}}\n"),
        "tail: {:?}",
        &text[text.len() - 60..]
    );
    // Every function is expanded once into `CALLS` children, repeated
    // ones included, so the tree holds the root and `FUNCTIONS * CALLS`
    // nodes, and the answer repeats `"depth":` once more for the depth
    // asked. That is 12 MB, far more than a small address space holds as
    // one value, and it is not cut.
    let nodes = text.matches("\"depth\":").count();
    assert_eq!(nodes, 1 + 1 + FUNCTIONS * CALLS, "{nodes} nodes");
    assert!(!text.contains("\"truncated\""), "answer was cut");
    assert!(text.len() > 10_000_000, "{} bytes", text.len());
}
