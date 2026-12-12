//! Text output of the listing commands: the bytes they print, and how those
//! bytes reach stdout.
//!
//! The JSON output of a command comes from a separate printer, so it is the
//! reference for the text lines. For `disasm` it carries the header fields
//! and, for each instruction, the address, the opcode and the rendered text.
//! The words inside a comment (annotations, references, recovered values) and
//! the analysis block are pinned by the full-text snapshots in
//! `cli_snapshots.rs`; here they are checked for count, kind, order and the
//! separator.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const SECTION: &str = "__text";

/// The largest text section among the fixtures (about 1,400 instructions).
const LARGE_FIXTURE: &str = "fixtures/bin/adversarial/swift-rich-arm64";

/// Every flag combination that changes which comments a line carries or
/// whether the analysis block follows.
const RENDER_VARIANTS: &[&[&str]] = &[
    &[],
    &["--no-annotations"],
    &["--show-references"],
    &["--show-values"],
    &["--show-references", "--show-values"],
    &["--no-annotations", "--show-references", "--show-values"],
    &["--analysis"],
    &["--analysis", "--show-references", "--show-values"],
];

/// A smaller set for the targets that differ only in the header.
const HEADER_VARIANTS: &[&[&str]] = &[
    &[],
    &["--no-annotations"],
    &["--show-references", "--show-values"],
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

fn text_stdout(args: &[String]) -> String {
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

fn json_payload(args: &[String], payload: &[&str]) -> Value {
    let mut json_args = strings(&["--format", "json"]);
    json_args.extend_from_slice(args);
    let stdout = text_stdout(&json_args);
    let mut value: Value = serde_json::from_str(&stdout).expect("json stdout");
    for key in payload {
        value = value[key].take();
    }
    assert!(!value.is_null(), "{args:?}: nothing at {payload:?}");
    value
}

/// Every file under `fixtures/bin` for which `command` succeeds without a
/// word on stderr. The malformed fixtures and the files that are not
/// binaries fail to load and are left out; a fixture that loads with a load
/// diagnostic warns on stderr, which these tests hold empty, so it is left
/// out too.
fn fixtures_accepted_by(command: impl Fn(&str) -> Vec<String>) -> Vec<String> {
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
            let output = run(&command(path));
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

/// Every fixture whose text section disassembles.
fn disassemblable_fixtures() -> Vec<String> {
    fixtures_accepted_by(|path| strings(&["disasm", path, "--section", SECTION]))
}

fn u64_field(value: &Value, key: &str) -> u64 {
    value[key]
        .as_u64()
        .unwrap_or_else(|| panic!("`{key}` is not a number in {value}"))
}

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key]
        .as_str()
        .unwrap_or_else(|| panic!("`{key}` is not a string in {value}"))
}

fn array_len(value: &Value, key: &str) -> usize {
    value[key]
        .as_array()
        .unwrap_or_else(|| panic!("`{key}` is not an array in {value}"))
        .len()
}

/// The lines of `stdout`, which must end with exactly one line feed per line.
fn complete_lines(stdout: &str) -> Vec<&str> {
    let body = stdout
        .strip_suffix('\n')
        .expect("stdout ends with a line feed");
    body.split('\n').collect()
}

/// What the comparison of one text output with its JSON view covered.
#[derive(Default)]
struct Coverage {
    instruction_lines: usize,
    plain_lines: usize,
    commented_lines: usize,
    /// Headers whose end is a window end that differs from the decoded end.
    windowed_headers: usize,
    analysis_blocks: usize,
}

/// Checks the text output of one command against the JSON view of the same
/// command. `lines` is everything `print_disassembly` wrote.
fn assert_text_matches_json(context: &str, lines: &[&str], json: &Value, coverage: &mut Coverage) {
    let end = match json["window_end"].as_u64() {
        Some(window_end) => {
            if window_end != u64_field(json, "end_address") {
                coverage.windowed_headers += 1;
            }
            window_end
        }
        None => u64_field(json, "end_address"),
    };
    let header = format!(
        "target: {} start={:#x} end={:#x} bytes={:#x} decoded={:#x} instructions={} stop={}",
        str_field(json, "target"),
        u64_field(json, "start_address"),
        end,
        u64_field(json, "bytes_len"),
        u64_field(json, "decoded_bytes"),
        u64_field(json, "instruction_count"),
        str_field(json, "stop_reason"),
    );
    assert_eq!(lines[0], header, "{context}: header");

    let instructions = json["instructions"].as_array().expect("instructions");
    assert!(
        lines.len() > instructions.len(),
        "{context}: {} lines for {} instructions",
        lines.len(),
        instructions.len()
    );
    for (index, instruction) in instructions.iter().enumerate() {
        let line = lines[index + 1];
        let prefix = format!(
            "{:>#18x}  {:08x}  {}",
            u64_field(instruction, "address"),
            u64_field(instruction, "opcode"),
            str_field(instruction, "rendered"),
        );
        let annotations = array_len(instruction, "annotations");
        let references = array_len(instruction, "references");
        let values = array_len(instruction, "recovered_values");
        coverage.instruction_lines += 1;
        if annotations + references + values == 0 {
            assert_eq!(line, prefix, "{context}: line {}", index + 2);
            coverage.plain_lines += 1;
            continue;
        }
        coverage.commented_lines += 1;
        let comment = line
            .strip_prefix(prefix.as_str())
            .and_then(|rest| rest.strip_prefix(" ; "))
            .unwrap_or_else(|| panic!("{context}: line {} is {line:?}", index + 2));
        // A piece may itself contain the separator, so the counts are lower
        // bounds; the first piece shows that the three kinds keep their order.
        let pieces: Vec<&str> = comment.split(" | ").collect();
        let reference_pieces = pieces.iter().filter(|p| p.starts_with("ref ")).count();
        let value_pieces = pieces.iter().filter(|p| p.starts_with("value ")).count();
        assert!(
            pieces.len() >= annotations + references + values
                && reference_pieces >= references
                && value_pieces >= values,
            "{context}: line {} has comment {comment:?} for {annotations} annotations, \
             {references} references, {values} values",
            index + 2
        );
        assert!(pieces.iter().all(|piece| !piece.is_empty()), "{context}");
        if annotations == 0 {
            let first = if references > 0 { "ref " } else { "value " };
            assert!(pieces[0].starts_with(first), "{context}: {comment:?}");
        }
    }

    let tail = &lines[instructions.len() + 1..];
    if json.get("analysis").is_some() {
        assert_eq!(tail.first(), Some(&"analysis:"), "{context}: analysis");
        assert!(
            tail[1].starts_with("  summary: blocks="),
            "{context}: {:?}",
            tail[1]
        );
        assert!(
            tail[1..].iter().all(|line| line.starts_with("  ")),
            "{context}: analysis lines are indented"
        );
        coverage.analysis_blocks += 1;
    } else {
        assert!(tail.is_empty(), "{context}: extra lines {tail:?}");
    }
}

fn with_flags(base: &[String], flags: &[&str]) -> Vec<String> {
    let mut args = base.to_vec();
    args.extend(flags.iter().map(ToString::to_string));
    args
}

#[test]
fn text_disassembly_matches_the_json_view_on_every_fixture() {
    let mut coverage = Coverage::default();
    for fixture in disassemblable_fixtures() {
        let section = strings(&["disasm", &fixture, "--section", SECTION]);
        let whole = json_payload(&section, &["data"]);
        let instructions = whole["instructions"].as_array().expect("instructions");
        let mut targets = vec![strings(&["--limit", "5"]), strings(&["--bytes", "22"])];
        // Windows that end inside an instruction: the header then shows the
        // end of the window, which is not where the last line ends. A fixture
        // with a shorter section has no such window and keeps the other
        // targets; the coverage counts below still have to hold.
        if instructions.len() >= 8 {
            let from = format!("{:#x}", u64_field(&instructions[2], "address"));
            let to = format!("{:#x}", u64_field(&instructions[7], "address") + 2);
            targets.push(strings(&["--from", &from, "--to", &to]));
        }

        let mut commands = Vec::new();
        for flags in RENDER_VARIANTS {
            commands.push(with_flags(&section, flags));
        }
        for target in &targets {
            let target: Vec<&str> = target.iter().map(String::as_str).collect();
            for flags in HEADER_VARIANTS {
                commands.push(with_flags(&with_flags(&section, &target), flags));
            }
        }
        for command in commands {
            let stdout = text_stdout(&command);
            let json = json_payload(&command, &["data"]);
            let context = format!("{command:?}");
            assert_text_matches_json(&context, &complete_lines(&stdout), &json, &mut coverage);
        }
    }
    // The comparison is empty if no fixture reaches a branch of the printer.
    assert!(coverage.instruction_lines > 10_000);
    assert!(coverage.plain_lines > 1_000);
    assert!(coverage.commented_lines > 1_000);
    assert!(coverage.windowed_headers > 50);
    assert!(coverage.analysis_blocks > 20);
}

#[test]
fn text_cache_disassembly_matches_the_json_view() {
    let cache = repo_root().join("fixtures/shared-cache-corpus/valid-single-arm64.cache");
    let base = strings(&[
        "cache",
        "disasm",
        cache.to_str().expect("utf8 path"),
        "/usr/lib/libobjc.A.dylib",
        "--symbol",
        "_main",
    ]);
    let mut coverage = Coverage::default();
    for flags in RENDER_VARIANTS {
        let command = with_flags(&base, flags);
        let stdout = text_stdout(&command);
        let lines = complete_lines(&stdout);
        // The image block comes first and is printed line by line.
        let header = lines
            .iter()
            .position(|line| line.starts_with("target: "))
            .expect("disassembly header");
        assert_eq!(lines[0], "image:", "{command:?}");
        assert!(lines[1..header].iter().all(|line| line.starts_with("  ")));
        let json = json_payload(&command, &["data", "disassembly"]);
        let context = format!("{command:?}");
        assert_text_matches_json(&context, &lines[header..], &json, &mut coverage);
    }
    assert!(coverage.instruction_lines > 0);
    assert_eq!(coverage.analysis_blocks, 2);
}

/// The comment of each instruction line, and the lines after the last
/// instruction.
fn comments_and_tail(args: &[String]) -> (Vec<Option<String>>, Vec<String>) {
    let stdout = text_stdout(args);
    let lines = complete_lines(&stdout);
    let end = lines
        .iter()
        .position(|line| *line == "analysis:")
        .unwrap_or(lines.len());
    let comments = lines[1..end]
        .iter()
        .map(|line| {
            line.split_once(" ; ")
                .map(|(_, comment)| comment.to_string())
        })
        .collect();
    let tail = lines[end..].iter().map(ToString::to_string).collect();
    (comments, tail)
}

/// The flags choose which kinds of comment a line shows; they do not change
/// the text of a kind. So the output with all kinds must be the outputs with
/// fewer kinds joined in the fixed order: annotations, references, values.
/// The commands compared here all run the same analysis (annotations and
/// value flow on), which is why `--analysis` stands in for "no extra kind".
#[test]
fn comment_kinds_join_in_a_fixed_order_on_every_fixture() {
    let mut lines_with_three_kinds = 0;
    for fixture in disassemblable_fixtures() {
        let section = strings(&["disasm", &fixture, "--section", SECTION]);
        let (annotations, analysis) = comments_and_tail(&with_flags(&section, &["--analysis"]));
        let (with_references, analysis_again) =
            comments_and_tail(&with_flags(&section, &["--analysis", "--show-references"]));
        let (with_values, no_tail) = comments_and_tail(&with_flags(&section, &["--show-values"]));
        let (all, _) = comments_and_tail(&with_flags(
            &section,
            &["--show-references", "--show-values"],
        ));
        assert_eq!(analysis, analysis_again, "{fixture}: analysis block");
        assert!(analysis.len() > 4, "{fixture}: analysis block");
        assert!(no_tail.is_empty(), "{fixture}");
        assert_eq!(annotations.len(), all.len(), "{fixture}");

        // Removes the annotation part from a comment that starts with it.
        let rest_after = |index: usize, longer: &Option<String>| -> Option<String> {
            match (&annotations[index], longer) {
                (None, longer) => longer.clone(),
                (Some(_), None) => panic!("{fixture}: line {index} lost its annotations"),
                (Some(short), Some(long)) if short == long => None,
                (Some(short), Some(long)) => Some(
                    long.strip_prefix(short.as_str())
                        .and_then(|rest| rest.strip_prefix(" | "))
                        .unwrap_or_else(|| panic!("{fixture}: {long:?} does not extend {short:?}"))
                        .to_string(),
                ),
            }
        };
        for index in 0..all.len() {
            let references = rest_after(index, &with_references[index]);
            let values = rest_after(index, &with_values[index]);
            let kinds: Vec<&str> = [&annotations[index], &references, &values]
                .into_iter()
                .flatten()
                .map(String::as_str)
                .collect();
            if kinds.len() == 3 {
                lines_with_three_kinds += 1;
            }
            let expected = (!kinds.is_empty()).then(|| kinds.join(" | "));
            assert_eq!(all[index], expected, "{fixture}: line {index}");
        }
    }
    assert!(lines_with_three_kinds > 50, "{lines_with_three_kinds}");
}

/// The bytes do not depend on what stdout is. A file takes the output in
/// whatever pieces the printer hands over, so a piece that is never flushed
/// shows up here as a short file.
#[test]
fn text_disassembly_is_the_same_in_a_file_and_through_a_pipe() {
    let fixture = repo_root().join(LARGE_FIXTURE);
    let section = strings(&[
        "disasm",
        fixture.to_str().expect("utf8 path"),
        "--section",
        SECTION,
    ]);
    for (index, flags) in RENDER_VARIANTS.iter().enumerate() {
        let command = with_flags(&section, flags);
        let piped = text_stdout(&command);
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "disasm-text-output-{}-{index}.txt",
            std::process::id()
        ));
        let file = std::fs::File::create(&path).expect("create output file");
        let status = damsel()
            .args(&command)
            .stdout(file)
            .status()
            .expect("run damsel");
        assert!(status.success(), "{command:?}: {status:?}");
        let written = std::fs::read(&path).expect("read output file");
        std::fs::remove_file(&path).expect("remove output file");
        assert!(piped.len() > 50_000, "{command:?}: {} bytes", piped.len());
        assert!(written == piped.as_bytes(), "{command:?}: file differs");
    }
}

#[cfg(unix)]
fn text_disassembly_commands() -> Vec<Vec<String>> {
    let fixture = repo_root().join(LARGE_FIXTURE);
    let cache = repo_root().join("fixtures/shared-cache-corpus/valid-single-arm64.cache");
    let section = strings(&[
        "disasm",
        fixture.to_str().expect("utf8 path"),
        "--section",
        SECTION,
    ]);
    vec![
        section.clone(),
        with_flags(&section, &["--show-references", "--show-values"]),
        with_flags(&section, &["--analysis"]),
        // A few lines only: nothing reaches stdout before the final flush.
        with_flags(&section, &["--limit", "4"]),
        strings(&[
            "cache",
            "disasm",
            cache.to_str().expect("utf8 path"),
            "/usr/lib/libobjc.A.dylib",
            "--symbol",
            "_main",
        ]),
    ]
}

/// A reader that has gone away (`damsel disasm x --section __text | head -1`)
/// ends the process the way it ends `cat`: killed by SIGPIPE, with nothing on
/// stderr. This must hold however the lines are grouped into writes.
#[cfg(unix)]
#[test]
fn closed_stdout_ends_text_disassembly_quietly() {
    assert_killed_by_sigpipe(text_disassembly_commands());
}

#[cfg(unix)]
fn assert_killed_by_sigpipe(commands: Vec<Vec<String>>) {
    use std::os::unix::process::ExitStatusExt;

    const SIGPIPE: i32 = 13;
    for command in commands {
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

/// A write error on stdout that is not a closed pipe (here: a full device)
/// ends the command with the status of a failed `println!`, 101, and names the
/// error on stderr. A buffered printer must report the error it gets at flush
/// time the same way, not drop it.
#[cfg(target_os = "linux")]
#[test]
fn stdout_write_error_ends_text_disassembly_with_status_101() {
    assert_status_101_on_a_full_device(text_disassembly_commands());
}

#[cfg(target_os = "linux")]
fn assert_status_101_on_a_full_device(commands: Vec<Vec<String>>) {
    for command in commands {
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

/// Counts the write calls a child makes on stdout. A Linux pipe in packet
/// mode (`O_DIRECT`) keeps every write as its own packet and hands one packet
/// to each read; a write longer than a page arrives as one packet per page.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod stdout_packets {
    use std::io::{PipeReader, PipeWriter, Read, Write};
    use std::os::fd::AsRawFd;
    use std::process::{Command, Stdio};

    const F_GETFL: i32 = 3;
    const F_SETFL: i32 = 4;
    const O_NONBLOCK: i32 = 0o4000;
    #[cfg(target_arch = "x86_64")]
    const O_DIRECT: i32 = 0o40000;
    #[cfg(target_arch = "aarch64")]
    const O_DIRECT: i32 = 0o200000;

    unsafe extern "C" {
        fn fcntl(fd: i32, command: i32, ...) -> i32;
    }

    pub(super) struct Packets {
        pub(super) count: usize,
        pub(super) bytes: Vec<u8>,
    }

    fn packet_pipe() -> Option<(PipeReader, PipeWriter)> {
        let (reader, writer) = std::io::pipe().expect("pipe");
        // SAFETY: `fcntl` with F_GETFL and F_SETFL reads and sets the status
        // flags of a descriptor this function owns; no memory is passed.
        let set = unsafe {
            let flags = fcntl(writer.as_raw_fd(), F_GETFL);
            flags >= 0 && fcntl(writer.as_raw_fd(), F_SETFL, flags | O_DIRECT) == 0
        };
        set.then_some((reader, writer))
    }

    fn read_packets(mut reader: PipeReader) -> Packets {
        let mut packets = Packets {
            count: 0,
            bytes: Vec::new(),
        };
        // Larger than any packet, so no read cuts one short.
        let mut buffer = vec![0u8; 1 << 20];
        loop {
            let read = reader.read(&mut buffer).expect("read pipe");
            if read == 0 {
                return packets;
            }
            packets.count += 1;
            packets.bytes.extend_from_slice(&buffer[..read]);
        }
    }

    /// False where the kernel (or a sandbox in front of it) does not keep
    /// packet boundaries; the caller then has nothing to measure.
    fn supported() -> bool {
        let Some((reader, mut writer)) = packet_pipe() else {
            return false;
        };
        // Two packets, both written before the first read: a pipe without
        // packet mode then returns them in one read, every time. The writer
        // does not block, so a pipe too small for two packets ends the probe
        // (as "not supported") instead of hanging it.
        // SAFETY: as in `packet_pipe`; only the status flags of an owned
        // descriptor are read and set.
        let nonblocking = unsafe {
            let flags = fcntl(writer.as_raw_fd(), F_GETFL);
            flags >= 0 && fcntl(writer.as_raw_fd(), F_SETFL, flags | O_NONBLOCK) == 0
        };
        if !nonblocking {
            return false;
        }
        for line in ["one\n", "two\n"] {
            if writer.write_all(line.as_bytes()).is_err() {
                return false;
            }
        }
        drop(writer);
        read_packets(reader).count == 2
    }

    /// True where the write count can be measured. Where it cannot, a
    /// developer machine skips with a note; a CI host fails, so that the
    /// tests never pass there without having measured anything.
    pub(super) fn measurable() -> bool {
        if supported() {
            return true;
        }
        assert!(
            std::env::var_os("CI").is_none(),
            "pipes do not keep packet boundaries on this CI host: the write count cannot be measured"
        );
        eprintln!("skipped: pipes do not keep packet boundaries here");
        false
    }

    pub(super) fn of_stdout(command: &mut Command) -> Packets {
        let (reader, writer) = packet_pipe().expect("packet pipe");
        let mut child = command
            .stdout(writer)
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn damsel");
        // `command` still holds the write end; the reads below end only once
        // the child is the last writer and has exited.
        command.stdout(Stdio::null());
        let packets = read_packets(reader);
        let status = child.wait().expect("wait for damsel");
        assert!(status.success(), "{status:?}");
        packets
    }
}

/// Text disassembly prints one line per instruction. Writing each line with
/// its own `write` call made that call the largest single cost of
/// `damsel disasm --section` on a large binary. The lines must reach stdout in
/// blocks: on average at least eight lines per write (a line without comments
/// is about 45 bytes, and a packet holds at most a page). Measured on Linux
/// only: the count comes from a packet-mode pipe.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn text_disassembly_does_not_write_each_line_separately() {
    if !stdout_packets::measurable() {
        return;
    }
    let fixture = repo_root().join(LARGE_FIXTURE);
    let command = strings(&[
        "disasm",
        fixture.to_str().expect("utf8 path"),
        "--section",
        SECTION,
        "--no-annotations",
    ]);
    assert_lines_leave_in_blocks(&command, 1_000);
}

/// Fails unless `command` prints more than `least_lines` lines and needs, on
/// average, at most one write for eight of them.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn assert_lines_leave_in_blocks(command: &[String], least_lines: usize) {
    let packets = stdout_packets::of_stdout(damsel().args(command));
    let expected = text_stdout(command);
    assert!(packets.bytes == expected.as_bytes(), "packet pipe output");
    let lines = complete_lines(&expected).len();
    assert!(lines > least_lines, "{lines} lines");
    assert!(
        packets.count * 8 <= lines,
        "{} writes for {lines} lines",
        packets.count
    );
}

/// Filters and orders of `symbols`: they choose the lines and their order.
const SYMBOL_VARIANTS: &[&[&str]] = &[
    &[],
    &["--defined"],
    &["--global"],
    &["--defined", "--global"],
    &["--section", "text"],
    &["--name", "main"],
    &["--sort", "address"],
    &["--sort", "name"],
    &["--sort", "size"],
];

/// One text line of `symbols`, rebuilt from the JSON entry of the symbol. The
/// kind column has no padding in the text output.
fn symbol_line(symbol: &Value) -> String {
    let flag = |key: &str| {
        symbol[key]
            .as_bool()
            .unwrap_or_else(|| panic!("`{key}` is not a boolean in {symbol}"))
    };
    format!(
        "{:>#18x} {:>#8x} {} {:<6} {:<5} {}{}\n",
        u64_field(symbol, "address"),
        u64_field(symbol, "size"),
        str_field(symbol, "kind"),
        if flag("defined") { "def" } else { "undef" },
        if flag("global") { "glob" } else { "loc" },
        str_field(symbol, "name"),
        symbol["section"]
            .as_str()
            .map(|section| format!(" [{section}]"))
            .unwrap_or_default(),
    )
}

fn symbol_lines(symbols: &Value) -> String {
    symbols
        .as_array()
        .expect("symbol array")
        .iter()
        .map(symbol_line)
        .collect()
}

/// The JSON entry of a symbol holds every field of its text line, so the
/// whole text output is rebuilt from JSON and compared byte for byte.
#[test]
fn text_symbols_are_the_json_symbols_on_every_fixture() {
    let (mut lines, mut with_section, mut without_section, mut undefined) = (0, 0, 0, 0);
    for fixture in fixtures_accepted_by(|path| strings(&["symbols", path])) {
        for flags in SYMBOL_VARIANTS {
            let command = with_flags(&strings(&["symbols", &fixture]), flags);
            let json = json_payload(&command, &["data"]);
            assert!(
                text_stdout(&command) == symbol_lines(&json),
                "{command:?}: text differs from the lines rebuilt from JSON"
            );
            for symbol in json.as_array().expect("symbol array") {
                lines += 1;
                if symbol["section"].is_null() {
                    without_section += 1;
                } else {
                    with_section += 1;
                }
                if symbol["defined"] == Value::Bool(false) {
                    undefined += 1;
                }
            }
        }
    }
    assert!(lines > 2_000, "{lines} lines");
    assert!(with_section > 500, "{with_section} lines with a section");
    assert!(without_section > 500, "{without_section} lines without");
    assert!(undefined > 500, "{undefined} undefined symbols");
}

fn cache_symbols_command() -> Vec<String> {
    let cache = repo_root().join("fixtures/shared-cache-corpus/valid-single-arm64.cache");
    strings(&[
        "cache",
        "symbols",
        cache.to_str().expect("utf8 path"),
        "/usr/lib/libobjc.A.dylib",
    ])
}

#[test]
fn text_cache_symbols_are_the_json_symbols() {
    for flags in SYMBOL_VARIANTS {
        let command = with_flags(&cache_symbols_command(), flags);
        let stdout = text_stdout(&command);
        // The image block comes first and is printed line by line. Its
        // fields are indented by two spaces; a symbol line starts with an
        // address that is right-aligned in 18 columns.
        let block = "image:\n";
        assert!(stdout.starts_with(block), "{command:?}");
        let symbols_at = stdout[block.len()..]
            .split_inclusive('\n')
            .take_while(|line| line.starts_with("  ") && !line.starts_with("   "))
            .map(str::len)
            .sum::<usize>()
            + block.len();
        let json = json_payload(&command, &["data", "symbols"]);
        assert!(
            stdout[symbols_at..] == symbol_lines(&json),
            "{command:?}: text differs from the lines rebuilt from JSON"
        );
    }
    let all = json_payload(&cache_symbols_command(), &["data", "symbols"]);
    assert!(all.as_array().expect("symbol array").len() > 10);
}

#[cfg(unix)]
fn text_symbols_commands() -> Vec<Vec<String>> {
    let fixture = repo_root().join(LARGE_FIXTURE);
    vec![
        strings(&["symbols", fixture.to_str().expect("utf8 path")]),
        cache_symbols_command(),
    ]
}

#[cfg(unix)]
#[test]
fn closed_stdout_ends_text_symbols_quietly() {
    assert_killed_by_sigpipe(text_symbols_commands());
}

#[cfg(target_os = "linux")]
#[test]
fn stdout_write_error_ends_text_symbols_with_status_101() {
    assert_status_101_on_a_full_device(text_symbols_commands());
}

/// `symbols` prints one line per symbol; a large binary has tens of
/// thousands. They must leave in blocks, like the disassembly lines. Measured
/// on Linux only, as above.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn text_symbols_do_not_write_each_line_separately() {
    if !stdout_packets::measurable() {
        return;
    }
    let fixture = repo_root().join(LARGE_FIXTURE);
    let command = strings(&["symbols", fixture.to_str().expect("utf8 path")]);
    assert_lines_leave_in_blocks(&command, 200);
}
