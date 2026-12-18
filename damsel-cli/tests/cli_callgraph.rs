//! Caller and callee trees (`query --callers-of/--callees-of --depth`), the
//! `callgraph` export (text, JSON, Graphviz DOT) and the callers of
//! `summary`, through the real binary.
//!
//! Fixtures with a known call graph: the checked-in `swift-sample`
//! (`_main` calls `chooseValue` and `publicAdd`, and `chooseValue` calls
//! `publicAdd`) and `elf-x86_64-sample` (a chain `_start`, `sample_main`,
//! `sum_to`, `add_bias`), and two small arm64 Mach-O images made here: one
//! with recursion (a function that calls itself, two that call each other)
//! and a function with two callers, one whose function names hold a quote,
//! a backslash, a newline, an escape character and `->`.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_damsel-cli");
const NAV_INDEX: &str = "DAMSEL_NAV_INDEX";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

/// A scratch directory, removed when the value is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "damsel-cli-callgraph-{tag}-{}-{}",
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

/// Which source of the answers a run asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// `DAMSEL_NAV_INDEX` unset.
    Default,
    Off,
    Require,
    /// `DAMSEL_NAV_INDEX` set to a value that is not a mode.
    Bogus,
}

impl Mode {
    const ALL: [Mode; 3] = [Mode::Default, Mode::Off, Mode::Require];
}

/// What one run of the binary gave.
#[derive(Debug, PartialEq, Eq)]
struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Run {
    fn ok(&self) -> &str {
        assert_eq!(self.code, Some(0), "{self:?}");
        &self.stdout
    }

    fn json(&self) -> Value {
        serde_json::from_str(self.ok()).unwrap_or_else(|error| panic!("{error}: {self:?}"))
    }

    /// The `data` of the error envelope on stderr of a failed `--format
    /// json` run.
    fn error(&self) -> Value {
        assert_eq!(self.code, Some(1), "{self:?}");
        assert!(self.stdout.is_empty(), "{self:?}");
        let envelope: Value =
            serde_json::from_str(&self.stderr).unwrap_or_else(|error| panic!("{error}: {self:?}"));
        assert_eq!(envelope["command"], "error", "{self:?}");
        envelope["data"].clone()
    }
}

fn run(mode: Mode, args: &[&str]) -> Run {
    let mut command = Command::new(BIN);
    // A held index stands for a stuck build: give up on it quickly.
    command
        .args(args)
        .env_remove("DAMSEL_ACTOR")
        .env("DAMSEL_NAV_WAIT_MS", "250");
    match mode {
        Mode::Default => command.env_remove(NAV_INDEX),
        Mode::Off => command.env(NAV_INDEX, "off"),
        Mode::Require => command.env(NAV_INDEX, "require"),
        Mode::Bogus => command.env(NAV_INDEX, "bogus"),
    };
    let output = command.output().expect("run damsel-cli");
    Run {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(output.stderr).expect("stderr is UTF-8"),
    }
}

/// An analyzed binary in its own scratch directory.
struct Project {
    _scratch: Scratch,
    arg: String,
    dir: PathBuf,
}

impl Project {
    fn fixture(name: &str) -> Self {
        let bytes = std::fs::read(repo_root().join("fixtures/bin").join(name)).expect("fixture");
        Self::of_bytes(name, &bytes)
    }

    fn of_bytes(name: &str, bytes: &[u8]) -> Self {
        let scratch = Scratch::new(name);
        let target = scratch.0.join(name);
        std::fs::write(&target, bytes).expect("write target");
        let analyzed = run(Mode::Default, &["analyze", &target.display().to_string()]);
        assert_eq!(analyzed.code, Some(0), "{analyzed:?}");
        Self {
            dir: PathBuf::from(format!("{}.damsel", target.display())),
            arg: target.display().to_string(),
            _scratch: scratch,
        }
    }

    /// `damsel <command> <project> <rest>`, as text.
    fn text(&self, mode: Mode, command: &str, rest: &[&str]) -> Run {
        let mut args = vec![command, self.arg.as_str()];
        args.extend_from_slice(rest);
        run(mode, &args)
    }

    /// `damsel --format json <command> <project> <rest>`.
    fn json(&self, mode: Mode, command: &str, rest: &[&str]) -> Run {
        let mut args = vec!["--format", "json", command, self.arg.as_str()];
        args.extend_from_slice(rest);
        run(mode, &args)
    }

    fn remove_index(&self) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(self.dir.join(format!("nav.db{suffix}")));
        }
        assert!(!self.dir.join("nav.db").exists());
    }
}

// ---------------------------------------------------------------------
// Small Mach-O images
// ---------------------------------------------------------------------

/// Start of `__text` in an image of `macho_with_text`.
const MACHO_TEXT: u64 = 0x1_0000_1000;
const RET: u32 = 0xd65f_03c0;

/// `bl` at instruction `at` to instruction `to`.
fn bl(at: usize, to: usize) -> u32 {
    let offset = (to as i64 - at as i64) as u32 & 0x03ff_ffff;
    0x9400_0000 | offset
}

fn address_of(index: usize) -> u64 {
    MACHO_TEXT + index as u64 * 4
}

/// An arm64 Mach-O executable whose `__text` at `MACHO_TEXT` holds the
/// instructions `words`. The `symbols`, a name and an address each, are
/// in a `__LINKEDIT` symbol table and have no sizes.
fn macho_with_text(words: &[u32], symbols: &[(&str, u64)]) -> Vec<u8> {
    const TEXT_OFFSET: usize = 0x1000;
    const VM_BASE: u64 = 0x1_0000_0000;
    let text: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let text_size = text.len() as u64;
    let linkedit_offset = (TEXT_OFFSET + text.len()) as u64;

    let mut strings = vec![0_u8];
    let mut nlist = Vec::new();
    for &(name, address) in symbols {
        nlist.extend(u32::try_from(strings.len()).expect("strx").to_le_bytes());
        nlist.push(0x0f); // N_SECT | N_EXT
        nlist.push(1); // section 1
        nlist.extend(0_u16.to_le_bytes());
        nlist.extend(address.to_le_bytes());
        strings.extend(name.as_bytes());
        strings.push(0);
    }
    let symbol_offset = linkedit_offset;
    let string_offset = symbol_offset + nlist.len() as u64;
    let mut linkedit = nlist;
    linkedit.extend(&strings);
    linkedit.resize(linkedit.len().next_multiple_of(8), 0);
    let file_size = linkedit_offset + linkedit.len() as u64;

    let mut commands = Vec::new();
    // LC_SEGMENT_64 __TEXT with one section.
    commands.extend(0x19_u32.to_le_bytes());
    commands.extend((72_u32 + 80).to_le_bytes());
    commands.extend(*b"__TEXT\0\0\0\0\0\0\0\0\0\0");
    commands.extend(VM_BASE.to_le_bytes());
    commands.extend(linkedit_offset.to_le_bytes());
    commands.extend(0_u64.to_le_bytes());
    commands.extend(linkedit_offset.to_le_bytes());
    commands.extend(5_u32.to_le_bytes()); // maxprot r-x
    commands.extend(5_u32.to_le_bytes()); // initprot r-x
    commands.extend(1_u32.to_le_bytes()); // nsects
    commands.extend(0_u32.to_le_bytes()); // flags
    // section_64 __text.
    commands.extend(*b"__text\0\0\0\0\0\0\0\0\0\0");
    commands.extend(*b"__TEXT\0\0\0\0\0\0\0\0\0\0");
    commands.extend(MACHO_TEXT.to_le_bytes());
    commands.extend(text_size.to_le_bytes());
    commands.extend((TEXT_OFFSET as u32).to_le_bytes());
    commands.extend(2_u32.to_le_bytes()); // align 2^2
    commands.extend([0_u8; 8]); // reloff, nreloc
    commands.extend(0x8000_0400_u32.to_le_bytes()); // pure + some instructions
    commands.extend([0_u8; 12]); // reserved1..3
    // LC_SEGMENT_64 __LINKEDIT.
    commands.extend(0x19_u32.to_le_bytes());
    commands.extend(72_u32.to_le_bytes());
    commands.extend(*b"__LINKEDIT\0\0\0\0\0\0");
    commands.extend((VM_BASE + linkedit_offset).to_le_bytes());
    commands.extend((linkedit.len() as u64).to_le_bytes());
    commands.extend(linkedit_offset.to_le_bytes());
    commands.extend((linkedit.len() as u64).to_le_bytes());
    commands.extend(1_u32.to_le_bytes()); // maxprot r
    commands.extend(1_u32.to_le_bytes()); // initprot r
    commands.extend(0_u32.to_le_bytes()); // nsects
    commands.extend(0_u32.to_le_bytes()); // flags
    // LC_SYMTAB.
    commands.extend(2_u32.to_le_bytes());
    commands.extend(24_u32.to_le_bytes());
    commands.extend(u32::try_from(symbol_offset).expect("symoff").to_le_bytes());
    commands.extend(u32::try_from(symbols.len()).expect("nsyms").to_le_bytes());
    commands.extend(u32::try_from(string_offset).expect("stroff").to_le_bytes());
    commands.extend(u32::try_from(strings.len()).expect("strsize").to_le_bytes());

    let mut bytes = Vec::with_capacity(usize::try_from(file_size).expect("file size"));
    bytes.extend(0xfeed_facf_u32.to_le_bytes()); // MH_MAGIC_64
    bytes.extend(0x0100_000c_u32.to_le_bytes()); // CPU_TYPE_ARM64
    bytes.extend(0_u32.to_le_bytes()); // subtype
    bytes.extend(2_u32.to_le_bytes()); // MH_EXECUTE
    bytes.extend(3_u32.to_le_bytes()); // ncmds
    bytes.extend(
        u32::try_from(commands.len())
            .expect("sizeofcmds")
            .to_le_bytes(),
    );
    bytes.extend([0_u8; 8]); // flags, reserved
    bytes.extend(commands);
    bytes.resize(TEXT_OFFSET, 0);
    bytes.extend(text);
    bytes.extend(linkedit);
    bytes
}

// Instruction indexes of the functions of `loops`.
const LEAF: usize = 0;
const MID: usize = 1;
const REC: usize = 3;
const PING: usize = 5;
const PONG: usize = 7;
const TOP: usize = 9;
const OUTER: usize = 14;

/// Calls (callee names after the arrow):
///
/// ```text
/// _outer -> _top
/// _top   -> _mid, _leaf, _ping, _rec
/// _mid   -> _leaf
/// _rec   -> _rec
/// _ping  -> _pong
/// _pong  -> _ping
/// ```
///
/// so `_leaf` has two callers, `_rec` calls itself and `_ping` and
/// `_pong` call each other.
fn loops() -> Project {
    let mut words = vec![RET]; // _leaf
    words.extend([bl(MID, LEAF), RET]); // _mid
    words.extend([bl(REC, REC), RET]); // _rec
    words.extend([bl(PING, PONG), RET]); // _ping
    words.extend([bl(PONG, PING), RET]); // _pong
    words.extend([
        // _top
        bl(TOP, MID),
        bl(TOP + 1, LEAF),
        bl(TOP + 2, PING),
        bl(TOP + 3, REC),
        RET,
    ]);
    words.extend([bl(OUTER, TOP), RET]); // _outer
    assert_eq!(words.len(), OUTER + 2);
    let symbols = [
        ("_leaf", address_of(LEAF)),
        ("_mid", address_of(MID)),
        ("_rec", address_of(REC)),
        ("_ping", address_of(PING)),
        ("_pong", address_of(PONG)),
        ("_top", address_of(TOP)),
        ("_outer", address_of(OUTER)),
    ];
    Project::of_bytes("loops", &macho_with_text(&words, &symbols))
}

/// The name of the function at `HOSTILE`: everything that can end a DOT
/// string or a statement, or a line of text.
const HOSTILE_NAME: &str = "_h\"q\\b\nc->d\u{1b}[0m;}\r\t\u{2028}\u{202e}";
const HOSTILE: usize = 1;

/// `_victim` (at 0) is called by the function with the hostile name, and
/// that one is called by `_boss`.
fn hostile() -> Project {
    let words = [
        RET,            // _victim
        bl(HOSTILE, 0), // hostile
        RET,            //
        bl(3, HOSTILE), // _boss
        RET,            //
    ];
    let symbols = [
        ("_victim", address_of(0)),
        (HOSTILE_NAME, address_of(HOSTILE)),
        ("_boss", address_of(3)),
    ];
    Project::of_bytes("hostile", &macho_with_text(&words, &symbols))
}

// ---------------------------------------------------------------------
// Depth 1 is what it was
// ---------------------------------------------------------------------

/// `query --callers-of` without `--depth`: the exact text and JSON that
/// the command printed before the new flags, from the facts and from
/// the index.
#[test]
fn callers_without_depth_print_what_they_always_printed() {
    let cases: [(&str, &str, &str, &str); 7] = [
        (
            "swift-sample",
            "0x100000840",
            "callers of _$s17DamselSwiftSample9publicAddyS2iF (0x100000840): 2\n  \
             0x100000648  _main\n  0x100000908  _$s17DamselSwiftSample11chooseValueyS2iF\n",
            r#"{"action":"callers","address":"0x100000840","callers":[{"address":"0x100000648","name":"_main"},{"address":"0x100000908","name":"_$s17DamselSwiftSample11chooseValueyS2iF"}],"command":"query","function":"_$s17DamselSwiftSample9publicAddyS2iF"}"#,
        ),
        (
            "swift-sample",
            "_$s17DamselSwiftSample11chooseValueyS2iF",
            "callers of _$s17DamselSwiftSample11chooseValueyS2iF (0x100000908): 1\n  \
             0x100000648  _main\n",
            r#"{"action":"callers","address":"0x100000908","callers":[{"address":"0x100000648","name":"_main"}],"command":"query","function":"_$s17DamselSwiftSample11chooseValueyS2iF"}"#,
        ),
        (
            "arm64-symbolized",
            "_helper",
            "callers of _helper (0x1000004a0): 1\n  0x100000460  _exported_sum\n",
            r#"{"action":"callers","address":"0x1000004a0","callers":[{"address":"0x100000460","name":"_exported_sum"}],"command":"query","function":"_helper"}"#,
        ),
        (
            "arm64-symbolized",
            "_main",
            "callers of _main (0x1000004b8): 0\n",
            r#"{"action":"callers","address":"0x1000004b8","callers":[],"command":"query","function":"_main"}"#,
        ),
        (
            "elf-x86_64-sample",
            "sum_to",
            "callers of sum_to (0x2012d0): 1\n  0x00201310  sample_main\n",
            r#"{"action":"callers","address":"0x2012d0","callers":[{"address":"0x201310","name":"sample_main"}],"command":"query","function":"sum_to"}"#,
        ),
        (
            "elf-x86_64-sample",
            "0x2012c0",
            "callers of add_bias (0x2012c0): 1\n  0x002012d0  sum_to\n",
            r#"{"action":"callers","address":"0x2012c0","callers":[{"address":"0x2012d0","name":"sum_to"}],"command":"query","function":"add_bias"}"#,
        ),
        (
            "elf-x86_64-sample",
            "sample_main",
            "callers of sample_main (0x201310): 1\n  0x00201340  _start\n",
            r#"{"action":"callers","address":"0x201310","callers":[{"address":"0x201340","name":"_start"}],"command":"query","function":"sample_main"}"#,
        ),
    ];
    for (fixture, target, text, json) in cases {
        let project = Project::fixture(fixture);
        for mode in Mode::ALL {
            let label = format!("{fixture} {target} {mode:?}");
            let printed = project.text(mode, "query", &["--callers-of", target]);
            assert_eq!(printed.ok(), text, "{label}");
            let printed = project.json(mode, "query", &["--callers-of", target]);
            assert_eq!(printed.ok().trim_end(), json, "{label}");
        }
    }
}

/// Naming the depth one explicitly changes nothing.
#[test]
fn depth_one_is_the_default() {
    let project = Project::fixture("swift-sample");
    for mode in Mode::ALL {
        let plain = project.text(mode, "query", &["--callers-of", "0x100000840"]);
        let one = project.text(
            mode,
            "query",
            &["--callers-of", "0x100000840", "--depth", "1"],
        );
        assert_eq!(one, plain, "{mode:?}");
        let plain = project.json(mode, "query", &["--callers-of", "0x100000840"]);
        let one = project.json(
            mode,
            "query",
            &["--callers-of", "0x100000840", "--depth", "1"],
        );
        assert_eq!(one, plain, "{mode:?}");
    }
}

// ---------------------------------------------------------------------
// Bounds
// ---------------------------------------------------------------------

#[test]
fn depth_and_node_bounds_are_checked() {
    let project = Project::fixture("swift-sample");
    let cases: [(&[&str], &str); 8] = [
        (
            &["query", "--callers-of", "_main", "--depth", "0"],
            "--depth",
        ),
        (
            &["query", "--callers-of", "_main", "--depth", "33"],
            "--depth",
        ),
        (
            &["query", "--callees-of", "_main", "--depth", "0"],
            "--depth",
        ),
        (
            &["query", "--callees-of", "_main", "--depth", "33"],
            "--depth",
        ),
        (
            &["query", "--callers-of", "_main", "--max-nodes", "0"],
            "--max-nodes",
        ),
        (
            &["query", "--callers-of", "_main", "--max-nodes", "1000001"],
            "--max-nodes",
        ),
        (&["callgraph", "--root", "_main", "--depth", "0"], "--depth"),
        (
            &["callgraph", "--root", "_main", "--depth", "33"],
            "--depth",
        ),
    ];
    for (command, flag) in cases {
        let (name, rest) = command.split_first().expect("command");
        let failed = project.json(Mode::Default, name, rest);
        let error = failed.error();
        assert_eq!(error["code"], "invalid_args", "{command:?}: {error}");
        assert!(
            error["message"].as_str().is_some_and(|m| m.contains(flag)),
            "{command:?}: {error}"
        );
        assert!(!project.text(Mode::Default, name, rest).stderr.is_empty());
    }
    // The limits themselves are allowed.
    for flags in [
        &["--depth", "1"][..],
        &["--depth", "32"],
        &["--max-nodes", "1"],
        &["--max-nodes", "1000000"],
    ] {
        let mut args = vec!["--callers-of", "_main"];
        args.extend_from_slice(flags);
        project.text(Mode::Default, "query", &args).ok();
    }
}

#[test]
fn callers_of_and_callees_of_exclude_each_other() {
    let project = Project::fixture("swift-sample");
    let both = project.json(
        Mode::Default,
        "query",
        &["--callers-of", "_main", "--callees-of", "_main"],
    );
    assert_eq!(both.error()["code"], "invalid_args", "{both:?}");
}

// ---------------------------------------------------------------------
// Trees
// ---------------------------------------------------------------------

const PUBLIC_ADD: &str = "_$s17DamselSwiftSample9publicAddyS2iF";
const CHOOSE_VALUE: &str = "_$s17DamselSwiftSample11chooseValueyS2iF";

/// A function with two callers, one of which is also the caller of the
/// other: the second sighting of `_main` is a leaf.
#[test]
fn caller_tree_marks_a_second_sighting_and_does_not_expand_it() {
    let project = Project::fixture("swift-sample");
    let expected_text = format!(
        "callers of {PUBLIC_ADD} (0x100000840) to depth 3: 3\n  \
         0x100000648  _main\n  \
         0x100000908  {CHOOSE_VALUE}\n    \
         0x100000648  _main (repeated)\n"
    );
    let expected_json = json!({
        "command": "query",
        "action": "callers",
        "function": PUBLIC_ADD,
        "address": "0x100000840",
        "depth": 3,
        "callers": [
            {"address": "0x100000648", "name": "_main"},
            {"address": "0x100000908", "name": CHOOSE_VALUE},
        ],
        "tree": {
            "address": "0x100000840",
            "name": PUBLIC_ADD,
            "depth": 0,
            "children": [
                {"address": "0x100000648", "name": "_main", "depth": 1, "children": []},
                {
                    "address": "0x100000908",
                    "name": CHOOSE_VALUE,
                    "depth": 1,
                    "children": [
                        {
                            "address": "0x100000648",
                            "name": "_main",
                            "depth": 2,
                            "children": [],
                            "repeated": true,
                        },
                    ],
                },
            ],
        },
    });
    for mode in Mode::ALL {
        let text = project.text(
            mode,
            "query",
            &["--callers-of", "0x100000840", "--depth", "3"],
        );
        assert_eq!(text.ok(), expected_text, "{mode:?}");
        let json = project.json(
            mode,
            "query",
            &["--callers-of", "0x100000840", "--depth", "3"],
        );
        assert_eq!(json.json(), expected_json, "{mode:?}");
    }
}

/// The depth cuts the walk: depth 2 lists the callers of the callers, no
/// more, and a name is accepted as the target.
#[test]
fn caller_tree_stops_at_the_depth() {
    let project = Project::fixture("elf-x86_64-sample");
    let at = |depth: &str| {
        project
            .text(
                Mode::Default,
                "query",
                &["--callers-of", "add_bias", "--depth", depth],
            )
            .ok()
            .to_string()
    };
    assert_eq!(
        at("2"),
        "callers of add_bias (0x2012c0) to depth 2: 2\n  \
         0x002012d0  sum_to\n    \
         0x00201310  sample_main\n"
    );
    assert_eq!(
        at("3"),
        "callers of add_bias (0x2012c0) to depth 3: 3\n  \
         0x002012d0  sum_to\n    \
         0x00201310  sample_main\n      \
         0x00201340  _start\n"
    );
    // Past the top of the chain nothing is added.
    assert_eq!(at("32"), at("3").replace("depth 3", "depth 32"));
}

#[test]
fn callee_tree_and_its_first_level() {
    let project = Project::fixture("elf-x86_64-sample");
    for mode in Mode::ALL {
        let flat = project.text(mode, "query", &["--callees-of", "sample_main"]);
        assert_eq!(
            flat.ok(),
            "callees of sample_main (0x201310): 2\n  \
             0x002012d0  sum_to\n  0x00201300  classify\n",
            "{mode:?}"
        );
        let flat = project.json(mode, "query", &["--callees-of", "sample_main"]);
        assert_eq!(
            flat.json(),
            json!({
                "command": "query",
                "action": "callees",
                "function": "sample_main",
                "address": "0x201310",
                "callees": [
                    {"address": "0x2012d0", "name": "sum_to"},
                    {"address": "0x201300", "name": "classify"},
                ],
            }),
            "{mode:?}"
        );
        let tree = project.text(
            mode,
            "query",
            &["--callees-of", "sample_main", "--depth", "3"],
        );
        assert_eq!(
            tree.ok(),
            "callees of sample_main (0x201310) to depth 3: 3\n  \
             0x002012d0  sum_to\n    \
             0x002012c0  add_bias\n  \
             0x00201300  classify\n",
            "{mode:?}"
        );
        let tree = project.json(
            mode,
            "query",
            &["--callees-of", "sample_main", "--depth", "3"],
        );
        let tree = tree.json();
        assert_eq!(tree["action"], "callees", "{mode:?}");
        assert_eq!(
            tree["callees"].as_array().map(Vec::len),
            Some(2),
            "{mode:?}"
        );
        assert_eq!(tree["tree"]["children"][0]["name"], "sum_to", "{mode:?}");
        assert_eq!(
            tree["tree"]["children"][0]["children"][0]["name"], "add_bias",
            "{mode:?}"
        );
        assert_eq!(
            tree["tree"]["children"][1]["children"],
            json!([]),
            "{mode:?}"
        );
    }
}

/// Recursion ends: a function that calls itself and two that call each
/// other are each expanded once.
#[test]
fn recursion_terminates_and_repeats_are_leaves() {
    let project = loops();
    let top = format!("{:#x}", address_of(TOP));
    for mode in Mode::ALL {
        // Callees of `_top`, deep: every function once, then leaves.
        let deep = project.text(mode, "query", &["--callees-of", &top, "--depth", "32"]);
        assert_eq!(
            deep.ok(),
            "callees of _top (0x100001024) to depth 32: 8\n  \
             0x100001000  _leaf\n  \
             0x100001004  _mid\n    \
             0x100001000  _leaf (repeated)\n  \
             0x10000100c  _rec\n    \
             0x10000100c  _rec (repeated)\n  \
             0x100001014  _ping\n    \
             0x10000101c  _pong\n      \
             0x100001014  _ping (repeated)\n",
            "{mode:?}"
        );
        // Callers of `_ping`: `_top` and `_pong`, and `_pong`'s caller is `_ping`.
        let up = project.json(mode, "query", &["--callers-of", "_ping", "--depth", "32"]);
        let up = up.json();
        let tree = &up["tree"];
        let names: Vec<&str> = tree["children"]
            .as_array()
            .expect("children")
            .iter()
            .map(|child| child["name"].as_str().expect("name"))
            .collect();
        assert_eq!(names, ["_pong", "_top"], "{mode:?}");
        // `_pong` is called by `_ping`, the root: a leaf; `_top` by `_outer`.
        assert_eq!(
            tree["children"][1]["children"][0]["name"], "_outer",
            "{mode:?}"
        );
        let ping = &tree["children"][0]["children"][0];
        assert_eq!(ping["name"], "_ping", "{mode:?}");
        assert_eq!(ping["repeated"], true, "{mode:?}");
        assert_eq!(ping["children"], json!([]), "{mode:?}");
        // The direct callers are beside the tree.
        assert_eq!(up["callers"].as_array().map(Vec::len), Some(2), "{mode:?}");
    }
}

/// Two callers, in address order, and a function that calls itself is its
/// own caller at depth 1 (as before the flags) and a repeated leaf in a
/// tree.
#[test]
fn a_function_with_two_callers_and_a_self_call() {
    let project = loops();
    for mode in Mode::ALL {
        let leaf = project.text(mode, "query", &["--callers-of", "_leaf"]);
        assert_eq!(
            leaf.ok(),
            "callers of _leaf (0x100001000): 2\n  0x100001004  _mid\n  0x100001024  _top\n",
            "{mode:?}"
        );
        let rec = project.text(mode, "query", &["--callers-of", "_rec"]);
        assert_eq!(
            rec.ok(),
            "callers of _rec (0x10000100c): 2\n  0x10000100c  _rec\n  0x100001024  _top\n",
            "{mode:?}"
        );
        let rec = project.text(mode, "query", &["--callers-of", "_rec", "--depth", "2"]);
        assert_eq!(
            rec.ok(),
            "callers of _rec (0x10000100c) to depth 2: 3\n  \
             0x10000100c  _rec (repeated)\n  \
             0x100001024  _top\n    \
             0x100001038  _outer\n",
            "{mode:?}"
        );
    }
}

/// The answer is the same bytes from the index and from the facts, for
/// every command, also after a rename.
#[test]
fn index_and_facts_print_the_same_bytes() {
    let project = loops();
    let renamed = project.text(
        Mode::Default,
        "annotate",
        &["--function", "_mid", "--rename", "renamed_mid"],
    );
    assert_eq!(renamed.code, Some(0), "{renamed:?}");
    let commands: Vec<Vec<&str>> = vec![
        vec!["query", "--callers-of", "_leaf", "--depth", "4"],
        vec!["query", "--callers-of", "_ping", "--depth", "32"],
        vec!["query", "--callees-of", "_top", "--depth", "2"],
        vec!["query", "--callees-of", "_outer", "--depth", "32"],
        vec!["query", "--callees-of", "_outer"],
        vec![
            "query",
            "--callers-of",
            "_leaf",
            "--depth",
            "3",
            "--max-nodes",
            "3",
        ],
        vec!["callgraph", "--root", "_outer", "--depth", "32"],
        vec![
            "callgraph",
            "--root",
            "_leaf",
            "--direction",
            "callers",
            "--depth",
            "5",
        ],
        vec!["callgraph", "--root", "_top", "--depth", "3", "--dot"],
        vec![
            "callgraph",
            "--root",
            "_leaf",
            "--direction",
            "callers",
            "--dot",
        ],
        vec!["callgraph", "--root", "_top", "--max-nodes", "4", "--dot"],
    ];
    for command in commands {
        for json in [false, true] {
            if json && command.contains(&"--dot") {
                continue;
            }
            let mut answers = Vec::new();
            for mode in Mode::ALL {
                let (name, rest) = command.split_first().expect("command");
                let answer = if json {
                    project.json(mode, name, rest)
                } else {
                    project.text(mode, name, rest)
                };
                answer.ok();
                answers.push(answer);
            }
            assert_eq!(answers[0], answers[1], "{command:?} json={json}");
            assert_eq!(answers[2], answers[1], "{command:?} json={json}");
        }
    }
    let tree = project.text(
        Mode::Require,
        "query",
        &["--callers-of", "_leaf", "--depth", "2"],
    );
    assert!(tree.ok().contains("renamed_mid"), "{tree:?}");
}

/// `off` reads the facts and does not build an index; the default builds
/// one.
#[test]
fn the_facts_source_does_not_build_the_index() {
    let project = loops();
    for command in [
        &["query", "--callers-of", "_leaf", "--depth", "3"][..],
        &["query", "--callees-of", "_top"],
        &["callgraph", "--root", "_top"],
    ] {
        project.remove_index();
        let (name, rest) = command.split_first().expect("command");
        project.text(Mode::Off, name, rest).ok();
        assert!(!project.dir.join("nav.db").exists(), "{command:?}");
        project.text(Mode::Default, name, rest).ok();
        assert!(project.dir.join("nav.db").exists(), "{command:?}");
    }
}

// ---------------------------------------------------------------------
// The node bound
// ---------------------------------------------------------------------

#[test]
fn the_node_bound_cuts_the_tree_and_says_so() {
    let project = loops();
    for mode in Mode::ALL {
        let args = ["--callees-of", "_top", "--depth", "32", "--max-nodes", "3"];
        let cut = project.text(mode, "query", &args);
        let text = cut.ok();
        let lines: Vec<&str> = text.lines().collect();
        // The header, the root's two first children (the root is the
        // first of the three nodes), and the marker.
        assert_eq!(lines.len(), 4, "{text}");
        assert_eq!(
            lines[0], "callees of _top (0x100001024) to depth 32: 2",
            "{text}"
        );
        assert_eq!(lines[1], "  0x100001000  _leaf", "{text}");
        assert_eq!(lines[2], "  0x100001004  _mid", "{text}");
        assert!(lines[3].starts_with("truncated"), "{text}");
        let cut = project.json(mode, "query", &args).json();
        assert_eq!(cut["truncated"], true, "{mode:?}");
        assert_eq!(count_nodes(&cut["tree"]), 3, "{mode:?}");
        // A bound that is not reached leaves no marker.
        let whole = project.json(
            mode,
            "query",
            &["--callees-of", "_top", "--depth", "32", "--max-nodes", "9"],
        );
        let whole = whole.json();
        assert_eq!(count_nodes(&whole["tree"]), 9, "{mode:?}");
        assert!(whole.get("truncated").is_none(), "{whole}");
        let text = project.text(
            mode,
            "query",
            &["--callees-of", "_top", "--depth", "32", "--max-nodes", "9"],
        );
        assert!(!text.ok().contains("truncated"), "{text:?}");
    }
}

fn count_nodes(node: &Value) -> usize {
    1 + node["children"]
        .as_array()
        .expect("children")
        .iter()
        .map(count_nodes)
        .sum::<usize>()
}

/// No answer holds more nodes than its bound, whatever the bound, and the
/// flat list of depth 1 is held to it as well.
#[test]
fn no_answer_exceeds_its_bound() {
    let project = loops();
    for bound in 1..=10_usize {
        let bound_text = bound.to_string();
        let tree = project
            .json(
                Mode::Default,
                "query",
                &[
                    "--callees-of",
                    "_outer",
                    "--depth",
                    "32",
                    "--max-nodes",
                    &bound_text,
                ],
            )
            .json();
        assert!(count_nodes(&tree["tree"]) <= bound, "{bound}: {tree}");
        let graph = project
            .json(
                Mode::Default,
                "callgraph",
                &[
                    "--root",
                    "_outer",
                    "--depth",
                    "32",
                    "--max-nodes",
                    &bound_text,
                ],
            )
            .json();
        assert!(
            graph["nodes"].as_array().expect("nodes").len() <= bound,
            "{bound}: {graph}"
        );
        assert!(
            graph["edges"].as_array().expect("edges").len() < bound,
            "{bound}: {graph}"
        );
        let flat = project
            .json(
                Mode::Default,
                "query",
                &["--callers-of", "_leaf", "--max-nodes", &bound_text],
            )
            .json();
        assert!(
            flat["callers"].as_array().expect("callers").len() < bound.max(2),
            "{bound}"
        );
        assert_eq!(flat["truncated"] == true, bound < 3, "{bound}: {flat}");
    }
}

// ---------------------------------------------------------------------
// callgraph
// ---------------------------------------------------------------------

#[test]
fn callgraph_prints_one_edge_per_line() {
    let project = Project::fixture("swift-sample");
    let expected = format!(
        "0x100000648  _main -> 0x100000840  {PUBLIC_ADD}\n\
         0x100000908  {CHOOSE_VALUE} -> 0x100000840  {PUBLIC_ADD}\n\
         0x100000648  _main -> 0x100000908  {CHOOSE_VALUE}\n"
    );
    for mode in Mode::ALL {
        let graph = project.text(
            mode,
            "callgraph",
            &[
                "--root",
                "0x100000840",
                "--direction",
                "callers",
                "--depth",
                "3",
            ],
        );
        assert_eq!(graph.ok(), expected, "{mode:?}");
        let graph = project.json(
            mode,
            "callgraph",
            &[
                "--root",
                "0x100000840",
                "--direction",
                "callers",
                "--depth",
                "3",
            ],
        );
        assert_eq!(
            graph.json(),
            json!({
                "command": "callgraph",
                "root": "0x100000840",
                "direction": "callers",
                "depth": 3,
                "nodes": [
                    {"address": "0x100000840", "name": PUBLIC_ADD, "depth": 0},
                    {"address": "0x100000648", "name": "_main", "depth": 1},
                    {"address": "0x100000908", "name": CHOOSE_VALUE, "depth": 1},
                ],
                "edges": [
                    {"from": "0x100000648", "to": "0x100000840"},
                    {"from": "0x100000908", "to": "0x100000840"},
                    {"from": "0x100000648", "to": "0x100000908"},
                ],
            }),
            "{mode:?}"
        );
    }
}

#[test]
fn callgraph_defaults_to_callees_and_follows_the_depth() {
    let project = Project::fixture("elf-x86_64-sample");
    for mode in Mode::ALL {
        let one = project.text(
            mode,
            "callgraph",
            &["--root", "sample_main", "--depth", "1"],
        );
        assert_eq!(
            one.ok(),
            "0x00201310  sample_main -> 0x002012d0  sum_to\n\
             0x00201310  sample_main -> 0x00201300  classify\n",
            "{mode:?}"
        );
        let two = project.text(
            mode,
            "callgraph",
            &["--root", "sample_main", "--depth", "2"],
        );
        assert_eq!(
            two.ok(),
            "0x00201310  sample_main -> 0x002012d0  sum_to\n\
             0x00201310  sample_main -> 0x00201300  classify\n\
             0x002012d0  sum_to -> 0x002012c0  add_bias\n",
            "{mode:?}"
        );
        // A function that calls nothing has no edges.
        let none = project.text(mode, "callgraph", &["--root", "add_bias"]);
        assert_eq!(none.ok(), "no callees of add_bias (0x2012c0)\n", "{mode:?}");
        let none = project
            .json(mode, "callgraph", &["--root", "add_bias"])
            .json();
        assert_eq!(none["edges"], json!([]), "{mode:?}");
        assert_eq!(none["nodes"].as_array().map(Vec::len), Some(1), "{mode:?}");
    }
}

#[test]
fn callgraph_cut_by_the_bound_says_so() {
    let project = loops();
    let text = project.text(
        Mode::Default,
        "callgraph",
        &["--root", "_top", "--depth", "32", "--max-nodes", "3"],
    );
    let text = text.ok();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "{text}");
    assert!(
        lines[0].contains(" -> ") && lines[1].contains(" -> "),
        "{text}"
    );
    assert!(lines[2].starts_with("truncated"), "{text}");
    let json = project
        .json(
            Mode::Default,
            "callgraph",
            &["--root", "_top", "--depth", "32", "--max-nodes", "3"],
        )
        .json();
    assert_eq!(json["truncated"], true, "{json}");
    assert_eq!(json["nodes"].as_array().map(Vec::len), Some(3), "{json}");
}

#[test]
fn callgraph_reports_an_unknown_root_and_bad_flags() {
    let project = Project::fixture("elf-x86_64-sample");
    let unknown = project.json(Mode::Default, "callgraph", &["--root", "no_such_function"]);
    assert_eq!(unknown.error()["code"], "function_not_found", "{unknown:?}");
    let bad = project.json(Mode::Default, "callgraph", &["--root", "0xzz"]);
    assert_eq!(bad.error()["code"], "invalid_args", "{bad:?}");
    // The root is required, and the direction is one of two.
    assert_eq!(project.text(Mode::Default, "callgraph", &[]).code, Some(2));
    let direction = project.text(
        Mode::Default,
        "callgraph",
        &["--root", "sum_to", "--direction", "sideways"],
    );
    assert_eq!(direction.code, Some(2), "{direction:?}");
}

// ---------------------------------------------------------------------
// DOT
// ---------------------------------------------------------------------

/// What `text` says if it is not a Graphviz digraph of one statement per
/// line: the statements are `node [shape=box];`, `"id" [label="…"];` and
/// `"id" -> "id";`, every string is closed on its line and holds only the
/// escapes `\"` and `\\` and no control character. Returns the labels,
/// decoded, by node id.
fn check_dot(text: &str) -> Vec<(String, String)> {
    for ch in [
        '\r', '\u{2028}', '\u{2029}', '\u{85}', '\u{202e}', '\u{feff}',
    ] {
        assert!(!text.contains(ch), "{ch:?} in {text:?}");
    }
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.first(), Some(&"digraph callgraph {"), "{text}");
    assert_eq!(lines.last(), Some(&"}"), "{text}");
    let mut labels = Vec::new();
    for line in &lines[1..lines.len() - 1] {
        let body = line
            .strip_prefix("  ")
            .unwrap_or_else(|| panic!("indent: {line:?}"));
        if body.starts_with("//") {
            continue;
        }
        let mut skeleton = String::new();
        let mut strings: Vec<String> = Vec::new();
        let mut chars = body.chars();
        while let Some(ch) = chars.next() {
            if ch != '"' {
                assert!(
                    !ch.is_control(),
                    "control character outside a string: {line:?}"
                );
                skeleton.push(ch);
                continue;
            }
            let mut decoded = String::new();
            loop {
                match chars.next() {
                    None => panic!("string not closed on its line: {line:?}"),
                    Some('"') => break,
                    Some('\\') => match chars.next() {
                        Some(escaped @ ('"' | '\\')) => decoded.push(escaped),
                        other => panic!("escape of {other:?} in {line:?}"),
                    },
                    Some(ch) => {
                        assert!(!ch.is_control(), "control character in a string: {line:?}");
                        decoded.push(ch);
                    }
                }
            }
            skeleton.push('S');
            strings.push(decoded);
        }
        match skeleton.as_str() {
            "node [shape=box];" => {}
            "S [label=S];" => labels.push((strings[0].clone(), strings[1].clone())),
            "S -> S;" => {}
            other => panic!("statement {other:?} in {line:?}"),
        }
    }
    labels
}

#[test]
fn dot_output_is_a_digraph_with_one_statement_per_line() {
    let project = Project::fixture("swift-sample");
    let expected = format!(
        "digraph callgraph {{\n  node [shape=box];\n  \
         \"0x100000840\" [label=\"{PUBLIC_ADD}\"];\n  \
         \"0x100000648\" [label=\"_main\"];\n  \
         \"0x100000908\" [label=\"{CHOOSE_VALUE}\"];\n  \
         \"0x100000648\" -> \"0x100000840\";\n  \
         \"0x100000908\" -> \"0x100000840\";\n  \
         \"0x100000648\" -> \"0x100000908\";\n}}\n"
    );
    for mode in Mode::ALL {
        let dot = project.text(
            mode,
            "callgraph",
            &[
                "--root",
                "0x100000840",
                "--direction",
                "callers",
                "--depth",
                "3",
                "--dot",
            ],
        );
        assert_eq!(dot.ok(), expected, "{mode:?}");
        let labels = check_dot(dot.ok());
        assert_eq!(labels.len(), 3);
    }
    let loops = loops();
    let dot = loops.text(
        Mode::Default,
        "callgraph",
        &["--root", "_outer", "--depth", "32", "--dot"],
    );
    assert_eq!(check_dot(dot.ok()).len(), 7);
}

#[test]
fn dot_cut_by_the_bound_stays_a_digraph() {
    let project = loops();
    let dot = project.text(
        Mode::Default,
        "callgraph",
        &[
            "--root",
            "_outer",
            "--depth",
            "32",
            "--max-nodes",
            "3",
            "--dot",
        ],
    );
    assert_eq!(check_dot(dot.ok()).len(), 3);
    assert!(dot.ok().contains("// truncated"), "{dot:?}");
}

#[test]
fn dot_cannot_be_asked_in_json() {
    let project = Project::fixture("swift-sample");
    let failed = project.json(Mode::Default, "callgraph", &["--root", "_main", "--dot"]);
    let error = failed.error();
    assert_eq!(error["code"], "invalid_args", "{failed:?}");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|m| m.contains("--dot")),
        "{error}"
    );
}

/// A function name holds a quote, a backslash, a newline, an escape
/// character, `->`, a semicolon and a closing brace. The DOT string
/// stays on one line and closed, and reads back as the name with the
/// control characters spelled out.
#[test]
fn dot_survives_a_hostile_function_name() {
    let project = hostile();
    // The name reached the project as it is.
    let functions = project.json(Mode::Default, "functions", &[]).json();
    let names: Vec<&str> = functions["functions"]
        .as_array()
        .expect("functions")
        .iter()
        .filter_map(|function| function["name"].as_str())
        .collect();
    assert!(names.contains(&HOSTILE_NAME), "{names:?}");
    let hostile_address = format!("{:#x}", address_of(HOSTILE));
    let spelled = HOSTILE_NAME
        .replace('\n', "\\n")
        .replace('\u{1b}', "\\x1b")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
        .replace('\u{2028}', "\\u{2028}")
        .replace('\u{202e}', "\\u{202e}");
    for mode in Mode::ALL {
        for direction in ["callers", "callees"] {
            let root = if direction == "callers" {
                "_victim"
            } else {
                "_boss"
            };
            let dot = project.text(
                mode,
                "callgraph",
                &[
                    "--root",
                    root,
                    "--direction",
                    direction,
                    "--depth",
                    "3",
                    "--dot",
                ],
            );
            let labels = check_dot(dot.ok());
            assert!(
                labels.contains(&(hostile_address.clone(), spelled.clone())),
                "{direction} {mode:?}: {labels:?}\n{}",
                dot.stdout
            );
            assert_eq!(
                dot.stdout.lines().count(),
                3 + labels.len() + 3 - 1,
                "{}",
                dot.stdout
            );
        }
    }
    // The exact spelling of the label in the source of the graph.
    let dot = project.text(
        Mode::Default,
        "callgraph",
        &[
            "--root",
            "_victim",
            "--direction",
            "callers",
            "--depth",
            "1",
            "--dot",
        ],
    );
    assert!(
        dot.ok().contains(
            "[label=\"_h\\\"q\\\\b\\\\nc->d\\\\x1b[0m;}\\\\r\\\\t\\\\u{2028}\\\\u{202e}\"];"
        ),
        "{}",
        dot.stdout
    );
}

/// The text rows of names from a binary go through the escaping of the
/// other listings: one line each, no control character.
#[test]
fn text_rows_escape_a_hostile_function_name() {
    let project = hostile();
    let rows = [
        project.text(
            Mode::Default,
            "callgraph",
            &["--root", "_victim", "--direction", "callers"],
        ),
        project.text(
            Mode::Default,
            "query",
            &["--callers-of", "_victim", "--depth", "2"],
        ),
        project.text(Mode::Default, "query", &["--callees-of", "_boss"]),
    ];
    for row in rows {
        let text = row.ok();
        assert!(!text.contains('\u{1b}'), "{text:?}");
        assert!(
            text.contains("_h\"q\\\\b\\nc->d\\u{1b}[0m;}\\r\\t\\u{2028}\\u{202e}"),
            "{text:?}"
        );
        assert!(text.lines().all(|line| !line.is_empty()), "{text:?}");
    }
    // JSON carries the name itself.
    let json = project
        .json(
            Mode::Default,
            "query",
            &["--callers-of", "_victim", "--depth", "2"],
        )
        .json();
    assert_eq!(json["tree"]["children"][0]["name"], HOSTILE_NAME, "{json}");
}

// ---------------------------------------------------------------------
// summary
// ---------------------------------------------------------------------

#[test]
fn summary_lists_the_callers() {
    let swift = Project::fixture("swift-sample");
    let elf = Project::fixture("elf-x86_64-sample");
    for mode in Mode::ALL {
        let text = swift.text(mode, "summary", &["--function", "0x100000840"]);
        assert_eq!(
            text.ok(),
            format!(
                "function:0x100000840 ({PUBLIC_ADD})\n  \
                 bound   0x100000840-0x100000870|stop=trap\n  \
                 seeds   [function_starts,symbol_table]\n  \
                 0x100000858  branch -> function:0x10000086c\n  \
                 0x10000085c  branch -> function:0x100000860\n  \
                 caller  0x100000648  _main\n  \
                 caller  0x100000908  {CHOOSE_VALUE}\n"
            ),
            "{mode:?}"
        );
        let json = swift
            .json(mode, "summary", &["--function", "0x100000840"])
            .json();
        assert_eq!(
            json["summary"]["callers"],
            json!([
                {"address": "0x100000648", "name": "_main"},
                {"address": "0x100000908", "name": CHOOSE_VALUE},
            ]),
            "{mode:?}"
        );
        // What was there stays.
        assert_eq!(json["summary"]["name"], PUBLIC_ADD, "{mode:?}");
        assert_eq!(
            json["summary"]["function"], "function:0x100000840",
            "{mode:?}"
        );
        assert_eq!(
            json["summary"]["calls"].as_array().map(Vec::len),
            Some(2),
            "{mode:?}"
        );

        let json = elf.json(mode, "summary", &["--function", "sum_to"]).json();
        assert_eq!(
            json["summary"]["callers"],
            json!([{"address": "0x201310", "name": "sample_main"}]),
            "{mode:?}"
        );
        let text = elf.text(mode, "summary", &["--function", "sum_to"]);
        assert!(
            text.ok().contains("  caller  0x201310  sample_main\n"),
            "{text:?}"
        );
        // A function nobody calls has an empty list and no row.
        let json = elf.json(mode, "summary", &["--function", "_start"]).json();
        assert_eq!(json["summary"]["callers"], json!([]), "{mode:?}");
        let text = elf.text(mode, "summary", &["--function", "_start"]);
        assert!(!text.ok().contains("caller"), "{text:?}");
    }
}

// ---------------------------------------------------------------------
// More direct callers than the default node bound
// ---------------------------------------------------------------------

/// Callers of `_leaf`: more than the default bound of 10,000 nodes.
const CROWD: usize = 10_001;

/// `_leaf` and `CROWD` functions `_c<n>` that each call it.
fn crowd() -> Project {
    let mut words = vec![RET];
    let mut names = vec![("_leaf".to_string(), address_of(0))];
    for n in 0..CROWD {
        let at = words.len();
        words.extend([bl(at, 0), RET]);
        names.push((format!("_c{n}"), address_of(at)));
    }
    let symbols: Vec<(&str, u64)> = names
        .iter()
        .map(|(name, address)| (name.as_str(), *address))
        .collect();
    Project::of_bytes("crowd", &macho_with_text(&words, &symbols))
}

/// At depth 1 the default bound does not apply: every direct caller is
/// listed and nothing is marked. `--max-nodes` applies at any depth, and
/// the default applies above depth 1.
#[test]
fn depth_one_lists_every_caller_and_the_default_bound_applies_above_it() {
    let project = crowd();
    for mode in [Mode::Default, Mode::Off] {
        let json = project
            .json(mode, "query", &["--callers-of", "_leaf"])
            .json();
        assert_eq!(
            json["callers"].as_array().map(Vec::len),
            Some(CROWD),
            "{mode:?}"
        );
        assert!(json.get("truncated").is_none(), "{mode:?}");
        let text = project.text(mode, "query", &["--callers-of", "_leaf"]);
        let text = text.ok();
        assert!(
            text.starts_with(&format!("callers of _leaf (0x100001000): {CROWD}\n")),
            "{mode:?}"
        );
        assert_eq!(text.lines().count(), CROWD + 1, "{mode:?}");
        assert!(!text.contains("truncated"), "{mode:?}");
        let callees = project.json(mode, "query", &["--callers-of", "_leaf", "--depth", "1"]);
        assert_eq!(
            callees.json()["callers"].as_array().map(Vec::len),
            Some(CROWD)
        );

        // With the flag the bound holds at depth 1: 50 nodes, the root and 49 callers.
        let cut = project
            .json(
                mode,
                "query",
                &["--callers-of", "_leaf", "--max-nodes", "50"],
            )
            .json();
        assert_eq!(
            cut["callers"].as_array().map(Vec::len),
            Some(49),
            "{mode:?}"
        );
        assert_eq!(cut["truncated"], true, "{mode:?}");
        let cut = project.text(
            mode,
            "query",
            &["--callers-of", "_leaf", "--max-nodes", "50"],
        );
        let cut = cut.ok();
        assert_eq!(cut.lines().count(), 1 + 49 + 1, "{mode:?}");
        assert!(
            cut.lines()
                .last()
                .is_some_and(|l| l.starts_with("truncated")),
            "{mode:?}"
        );

        // Above depth 1 the default bound of 10,000 nodes holds.
        let deep = project
            .json(mode, "query", &["--callers-of", "_leaf", "--depth", "2"])
            .json();
        assert_eq!(count_nodes(&deep["tree"]), 10_000, "{mode:?}");
        assert_eq!(deep["truncated"], true, "{mode:?}");
    }
    // `callgraph` is bounded by default.
    let graph = project.json(
        Mode::Default,
        "callgraph",
        &["--root", "_leaf", "--direction", "callers"],
    );
    let graph = graph.json();
    assert_eq!(graph["nodes"].as_array().map(Vec::len), Some(10_000));
    assert_eq!(graph["truncated"], true);
}

// ---------------------------------------------------------------------
// Names for a terminal, unnamed functions, summary caps, held index
// ---------------------------------------------------------------------

/// A character a terminal acts on or that reorders or splits a line.
fn is_terminal_hazard(ch: char) -> bool {
    ch.is_control() && !matches!(ch, '\n') || matches!(ch, '\u{2028}' | '\u{2029}' | '\u{202e}')
}

/// The text of depth 1 holds no raw control or reordering character,
/// whatever the function is called; JSON carries the name as it is.
#[test]
fn depth_one_text_escapes_names_and_json_keeps_them() {
    let project = hostile();
    let hostile_address = format!("{:#x}", address_of(HOSTILE));
    for mode in [Mode::Default, Mode::Off] {
        for (target, flag) in [
            ("_victim", "--callers-of"),
            (hostile_address.as_str(), "--callers-of"),
            ("_boss", "--callees-of"),
        ] {
            let text = project.text(mode, "query", &[flag, target]);
            let text = text.ok();
            assert!(!text.chars().any(is_terminal_hazard), "{text:?}");
            assert!(text.contains("_h\"q\\\\b\\nc->d"), "{text:?}");
            assert!(text.contains("\\u{1b}[0m;}\\r\\t"), "{text:?}");
        }
        let json = project
            .json(mode, "query", &["--callers-of", "_victim"])
            .json();
        assert_eq!(json["callers"][0]["name"], HOSTILE_NAME, "{mode:?}");
        let json = project
            .json(mode, "query", &["--callers-of", &hostile_address])
            .json();
        assert_eq!(json["function"], HOSTILE_NAME, "{mode:?}");
    }
    // The cut line and the empty case stay plain lines as well.
    let cut = project.text(
        Mode::Default,
        "query",
        &["--callers-of", &hostile_address, "--max-nodes", "1"],
    );
    assert!(!cut.ok().chars().any(is_terminal_hazard), "{cut:?}");
}

/// `_caller` calls a function that has no symbol: it prints as
/// `sub_<hex>` in lower case, in every output.
#[test]
fn an_unnamed_function_prints_as_sub_and_lower_case_hex() {
    // Instruction 3 is at 0x10000100c: its hex holds a letter.
    let words = [bl(0, 3), RET, RET, RET];
    let project = Project::of_bytes(
        "unnamed",
        &macho_with_text(&words, &[("_caller", address_of(0))]),
    );
    for mode in Mode::ALL {
        let flat = project.text(mode, "query", &["--callees-of", "_caller"]);
        assert_eq!(
            flat.ok(),
            "callees of _caller (0x100001000): 1\n  0x10000100c  sub_10000100c\n",
            "{mode:?}"
        );
        let graph = project.text(mode, "callgraph", &["--root", "_caller"]);
        assert_eq!(
            graph.ok(),
            "0x100001000  _caller -> 0x10000100c  sub_10000100c\n",
            "{mode:?}"
        );
        let json = project
            .json(mode, "query", &["--callees-of", "_caller", "--depth", "2"])
            .json();
        assert_eq!(
            json["tree"]["children"][0]["name"], "sub_10000100c",
            "{mode:?}"
        );
        let up = project.text(mode, "query", &["--callers-of", "0x10000100c"]);
        assert_eq!(
            up.ok(),
            "callers of sub_10000100c (0x10000100c): 1\n  0x100001000  _caller\n",
            "{mode:?}"
        );
    }
}

/// A function with more callers than the cap: nine thousand nine hundred
/// ninety-nine rows (the root counts as a node), a marker row and the
/// JSON member.
#[test]
fn summary_of_a_function_with_more_callers_than_the_cap() {
    let project = crowd();
    for mode in [Mode::Default, Mode::Off] {
        let json = project
            .json(mode, "summary", &["--function", "_leaf"])
            .json();
        assert_eq!(
            json["summary"]["callers"].as_array().map(Vec::len),
            Some(9_999),
            "{mode:?}"
        );
        assert_eq!(json["summary"]["callers_truncated"], true, "{mode:?}");
        let text = project.text(mode, "summary", &["--function", "_leaf"]);
        let text = text.ok();
        let rows = text
            .lines()
            .filter(|line| line.starts_with("  caller  0x"))
            .count();
        assert_eq!(rows, 9_999, "{mode:?}");
        assert_eq!(
            text.lines().last(),
            Some("  caller  ... more callers than the list holds"),
            "{mode:?}"
        );
    }
    // A function below the cap has no member and no marker.
    let few = loops();
    let json = few
        .json(Mode::Default, "summary", &["--function", "_leaf"])
        .json();
    assert!(json["summary"].get("callers_truncated").is_none());
}

/// The index of `project_dir` held by another connection, as a process
/// that is stopped in the middle of a build holds it.
fn hold_index(project_dir: &Path) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open(project_dir.join("nav.db")).expect("open index");
    conn.execute_batch(
        "PRAGMA locking_mode = EXCLUSIVE;
         BEGIN EXCLUSIVE;
         SELECT count(*) FROM sqlite_master;",
    )
    .expect("hold index");
    conn
}

/// With an index that another process holds, the commands that read it
/// fail with `store_error` in `auto` and `require` alike; `off` reads the
/// facts.
#[test]
fn a_held_index_is_a_store_error_unless_off() {
    let project = loops();
    let commands: [&[&str]; 2] = [
        &["query", "--callers-of", "_leaf", "--depth", "2"],
        &["callgraph", "--root", "_top"],
    ];
    let expected: Vec<Run> = commands
        .iter()
        .map(|command| {
            let (name, rest) = command.split_first().expect("command");
            project.json(Mode::Off, name, rest)
        })
        .collect();
    let _held = hold_index(&project.dir);
    for (command, facts) in commands.iter().zip(&expected) {
        let (name, rest) = command.split_first().expect("command");
        let failed = project.json(Mode::Require, name, rest);
        assert_eq!(failed.error()["code"], "store_error", "{command:?}");
        // `auto` fails likewise and names the explicit way to read the facts.
        let auto = project.json(Mode::Default, name, rest);
        let error = auto.error();
        assert_eq!(error["code"], "store_error", "{command:?}");
        assert!(
            error["message"]
                .as_str()
                .is_some_and(|text| text.contains("DAMSEL_NAV_INDEX=off")),
            "{command:?}: {error}"
        );
        assert_eq!(&project.json(Mode::Off, name, rest), facts, "{command:?}");
    }
    // `summary` reads the index for the report itself.
    let failed = project.json(Mode::Default, "summary", &["--function", "_leaf"]);
    assert_eq!(failed.error()["code"], "store_error", "{failed:?}");
}

/// `summary --markdown` prints no callers, so it does not read the call
/// edges and does not look at a bad mode. The report itself is read from
/// the index like every reader's: a missing index is built, and a held one
/// is a `store_error`.
#[test]
fn summary_builds_the_index_and_reads_the_facts_only_when_off() {
    let project = loops();
    project.remove_index();
    let markdown = project.text(
        Mode::Default,
        "summary",
        &["--function", "_leaf", "--markdown"],
    );
    assert!(!markdown.ok().is_empty(), "{markdown:?}");
    assert!(project.dir.join("nav.db").exists(), "the index was built");

    // An unknown mode is an error for every form of the summary.
    for args in [&["--function", "_leaf", "--markdown"][..], &["--function", "_leaf"][..]] {
        let bogus = project.json(Mode::Bogus, "summary", args);
        assert_eq!(bogus.error()["code"], "invalid_args", "{bogus:?}");
    }

    // A held index is an error, not a read of the facts.
    let _held = hold_index(&project.dir);
    let held = project.json(
        Mode::Require,
        "summary",
        &["--function", "_leaf", "--markdown"],
    );
    assert_eq!(held.error()["code"], "store_error", "{held:?}");

    // `off` is the explicit way to read the facts: the held index is not
    // touched and the answer is the same.
    let off = project.text(Mode::Off, "summary", &["--function", "_leaf", "--markdown"]);
    assert_eq!(off, markdown);
}

// ---------------------------------------------------------------------
// A name target is its address
// ---------------------------------------------------------------------

/// A function given by name prints the bytes of the same function given by
/// address, in every command that takes a target, in text and in JSON, with
/// the index (default and `require`) and without it, after a rename.
#[test]
fn a_name_target_prints_the_bytes_of_its_address() {
    let project = loops();
    let renamed = project.text(
        Mode::Default,
        "annotate",
        &["--function", "_mid", "--rename", "renamed_mid"],
    );
    assert_eq!(renamed.code, Some(0), "{renamed:?}");
    let targets = [
        ("_leaf", LEAF),
        ("renamed_mid", MID),
        ("_rec", REC),
        ("_ping", PING),
        ("_top", TOP),
        ("_outer", OUTER),
    ];
    for (name, at) in targets {
        let address = format!("{:#x}", address_of(at));
        let commands: Vec<(Vec<&str>, Vec<&str>)> = vec![
            (
                vec!["query", "--callers-of", name],
                vec!["query", "--callers-of", &address],
            ),
            (
                vec!["query", "--callees-of", name, "--depth", "4"],
                vec!["query", "--callees-of", &address, "--depth", "4"],
            ),
            (
                vec!["query", "--callers-of", name, "--depth", "3"],
                vec!["query", "--callers-of", &address, "--depth", "3"],
            ),
            (
                vec!["callgraph", "--root", name, "--depth", "5"],
                vec!["callgraph", "--root", &address, "--depth", "5"],
            ),
            (
                vec!["callgraph", "--root", name, "--direction", "callers"],
                vec!["callgraph", "--root", &address, "--direction", "callers"],
            ),
            (
                vec!["summary", "--function", name],
                vec!["summary", "--function", &address],
            ),
        ];
        for (by_name, by_address) in commands {
            for json in [false, true] {
                for mode in Mode::ALL {
                    let run = |args: &[&str]| {
                        let (command, rest) = args.split_first().expect("command");
                        if json {
                            project.json(mode, command, rest)
                        } else {
                            project.text(mode, command, rest)
                        }
                    };
                    let named = run(&by_name);
                    let addressed = run(&by_address);
                    named.ok();
                    assert_eq!(named, addressed, "{by_name:?} json={json} {mode:?}");
                }
            }
        }
    }
}

/// An unknown name and an ambiguous one are the same errors, with the same
/// suggestions and candidates, from the index and from the facts.
#[test]
fn a_name_target_fails_the_same_way_with_and_without_the_index() {
    let project = loops();
    for function in ["_pong", "_rec"] {
        let renamed = project.text(
            Mode::Default,
            "annotate",
            &["--function", function, "--rename", "twin"],
        );
        assert_eq!(renamed.code, Some(0), "{renamed:?}");
    }
    let commands: [&[&str]; 3] = [
        &["query", "--callers-of"],
        &["query", "--callees-of"],
        &["callgraph", "--root"],
    ];
    for command in commands {
        for (target, code) in [
            ("_pin", "function_not_found"),
            ("twin", "ambiguous_function"),
            ("zzzzzz", "function_not_found"),
        ] {
            let mut args = command.to_vec();
            args.push(target);
            let (name, rest) = args.split_first().expect("command");
            let mut answers = Vec::new();
            for mode in Mode::ALL {
                answers.push(project.json(mode, name, rest));
            }
            assert_eq!(answers[0].error()["code"], code, "{args:?}: {:?}", answers[0]);
            assert_eq!(answers[0], answers[1], "{args:?}");
            assert_eq!(answers[2], answers[1], "{args:?}");
        }
    }
    let near = project.json(Mode::Default, "query", &["--callers-of", "_pin"]);
    assert!(
        near.error()["details"]
            .as_str()
            .is_some_and(|details| details.contains("_ping")),
        "{near:?}"
    );
    let summary: Vec<Run> = Mode::ALL
        .iter()
        .map(|mode| project.json(*mode, "summary", &["--function", "twin"]))
        .collect();
    assert_ne!(summary[0].code, Some(0), "{:?}", summary[0]);
    assert_eq!(summary[0], summary[1]);
    assert_eq!(summary[2], summary[1]);
}

/// A damaged name index is rebuilt for a name target, as it is for every
/// other reader of the index, and is not read around through the function
/// summaries. The page of `nav_function_name` is overwritten, so only the
/// lookup by name can see the damage.
#[test]
fn a_damaged_name_index_is_rebuilt_for_a_name_target() {
    let project = loops();
    let built = project.text(Mode::Default, "index", &[]);
    assert_eq!(built.code, Some(0), "{built:?}");
    let runs = [
        ("query", ["--callers-of", "_leaf"]),
        ("callgraph", ["--root", "_leaf"]),
    ];
    let before: Vec<_> = runs
        .iter()
        .map(|(command, rest)| project.text(Mode::Default, command, rest))
        .collect();
    // Each command meets the damage itself, rebuilds the index and answers
    // as it did before the damage.
    for ((command, rest), before) in runs.iter().zip(&before) {
        damage_name_index(&project.dir.join("nav.db"));
        let after = project.text(Mode::Default, command, rest);
        assert_eq!(after.code, Some(0), "{command}: {after:?}");
        assert!(!after.stdout.is_empty(), "{command}: {after:?}");
        assert_eq!(after.stdout, before.stdout, "{command}");
    }
}

/// Overwrite the root page of `nav_function_name` in the index at `index`,
/// so that only a lookup by name sees the damage.
fn damage_name_index(index: &std::path::Path) {
    let dir = index.parent().unwrap();
    for side in ["nav.db-wal", "nav.db-shm"] {
        let _ = std::fs::remove_file(dir.join(side));
    }
    let (page, page_size): (i64, i64) = {
        let conn = rusqlite::Connection::open(index).unwrap();
        let page = conn
            .query_row(
                "SELECT rootpage FROM sqlite_master WHERE name = 'nav_function_name'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let size = conn
            .query_row("PRAGMA page_size", [], |row| row.get(0))
            .unwrap();
        (page, size)
    };
    use std::io::{Seek, SeekFrom, Write};
    let mut file = std::fs::OpenOptions::new().write(true).open(index).unwrap();
    file.seek(SeekFrom::Start(((page - 1) * page_size) as u64))
        .unwrap();
    file.write_all(&vec![0xAA; page_size as usize]).unwrap();
}
