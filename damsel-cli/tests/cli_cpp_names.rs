//! Readable C++ names (issue #289) through the real binary: `functions`,
//! `search` and `symbols` show and match the readable form of an Itanium
//! name, `--raw-names` keeps the raw output byte for byte, and a name that
//! is unsupported, over a bound or over the length cap keeps its raw name
//! with the same exit status.
//!
//! No test compiles anything. Each project comes from a small arm64 Mach-O
//! file made in code whose symbol table holds the chosen names; `damsel
//! analyze` turns it into a project, and `symbols` reads the file itself.

use assert_cmd::Command;
use damsel_recon_catalog::itanium::{self, DEFAULT_LIMITS, Stop};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------------------
// The names
// ---------------------------------------------------------------------------

/// Ordinary C++ names and the text LLVM 20.1.2 prints for them: a function,
/// methods, constructors, destructors, operators, a template, a lambda, a
/// vtable, a guard variable, a type-info name, an ABI tag and a Mach-O
/// `__Z` name.
const CPP_NAMES: &[(&str, &str)] = &[
    ("_Z7GetpAppv", "GetpApp()"),
    (
        "_Z11utf16ToUtf8PKtPi",
        "utf16ToUtf8(unsigned short const*, int*)",
    ),
    ("_Z9SizeToStrB5cxx11d", "SizeToStr[abi:cxx11](double)"),
    (
        "_Z10copy_countILi4EEjPsPKsl",
        "unsigned int copy_count<4>(short*, short const*, long)",
    ),
    (
        "_ZN10SkiaHelper16isVCLSkiaEnabledEv",
        "SkiaHelper::isVCLSkiaEnabled()",
    ),
    ("_ZN4DictC1EPKS_", "Dict::Dict(Dict const*)"),
    ("_ZN3vcl4FontC1EOS0_", "vcl::Font::Font(vcl::Font&&)"),
    ("_ZN6JSInfoD1Ev", "JSInfo::~JSInfo()"),
    (
        "_ZN14EditTextObjectD2Ev",
        "EditTextObject::~EditTextObject()",
    ),
    ("_ZN4llvm5APIntmmEv", "llvm::APInt::operator--()"),
    (
        "_ZN4llvm4UsernwEm",
        "llvm::User::operator new(unsigned long)",
    ),
    ("_ZN4lldb7SBErrorptEv", "lldb::SBError::operator->()"),
    (
        "_ZN4llvm5APIntlSERKS0_",
        "llvm::APInt::operator<<=(llvm::APInt const&)",
    ),
    (
        "_ZN15FLAGS_nofromenvMUlvE_4_FUNEv",
        "FLAGS_nofromenv::'lambda'()::_FUN()",
    ),
    (
        "_ZTVN5clang4ento18SimpleFunctionCallE",
        "vtable for clang::ento::SimpleFunctionCall",
    ),
    ("_ZTI4Menu", "typeinfo for Menu"),
    (
        "_ZGVNSt7collateIcE2idE",
        "guard variable for std::collate<char>::id",
    ),
    ("_ZNSt3__13cinE", "std::__1::cin"),
    (
        "_ZSt4findIPKccET_S2_S2_RKT0_",
        "char const* std::find<char const*, char>(char const*, char const*, char const&)",
    ),
    (
        "_ZNSt3__18numpunctIwED0Ev",
        "std::__1::numpunct<wchar_t>::~numpunct()",
    ),
    ("__Z8openFilePKcS0_", "openFile(char const*, char const*)"),
];

/// A Swift name and a plain C name that never change, with their text.
const OTHER_NAMES: &[(&str, &str)] = &[
    (
        "_$s17DamselSwiftSample9publicAddyS2iF",
        "DamselSwiftSample.publicAdd",
    ),
    ("_main", "_main"),
    ("_helper", "_helper"),
];

/// A name whose construct the demangler does not read (the address of a
/// function as a template argument).
const UNSUPPORTED_NAME: &str = "_Z3fooIXadL_Z3barvEEEvv";

/// The longest name, in bytes, that is ever demangled.
const NAME_CAP: usize = 4096;

/// The bound on the readable text of one name.
const TEXT_CAP: usize = 16_384;

/// `a::a::…::a()`: one flat nested name of at most `len` bytes, and its text.
fn flat_nested_name(len: usize) -> (String, String) {
    let count = (len - 5) / 2;
    (
        format!("_ZN{}Ev", "1a".repeat(count)),
        format!("{}()", vec!["a"; count].join("::")),
    )
}

/// `f(int****…)`.
fn pointer_chain(len: usize) -> (String, String) {
    let count = len - 5;
    (
        format!("_Z1f{}i", "P".repeat(count)),
        format!("f(int{})", "*".repeat(count)),
    )
}

/// `f(T<T<…<int>…>>)`.
fn template_nest(len: usize) -> (String, String) {
    let count = (len - 5) / 4;
    (
        format!("_Z1f{}i{}", "1TI".repeat(count), "E".repeat(count)),
        format!("f({}int{})", "T<".repeat(count), ">".repeat(count)),
    )
}

fn base36(mut value: usize) -> String {
    let mut digits = Vec::new();
    loop {
        digits.push(b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"[value % 36]);
        value /= 36;
        if value == 0 {
            break;
        }
    }
    digits.reverse();
    String::from_utf8(digits).unwrap()
}

/// `f(P<int, int>, P<P<int, int>, P<int, int>>, …)`: each parameter names
/// the one before it twice. Its text is not known without the bounds.
fn substitution_doubling(len: usize) -> (String, String) {
    let mut name = String::from("_Z1f1PIiiE");
    let mut count = 0;
    loop {
        let previous = base36(count);
        let next = format!("S_IS{previous}_S{previous}_E");
        if name.len() + next.len() > len {
            break;
        }
        name.push_str(&next);
        count += 1;
    }
    (name, String::new())
}

/// The synthetic names: each family at four lengths, with the text the
/// family has when no bound applies (empty when that is not known).
fn synthetic_names() -> Vec<(String, String)> {
    let families: [fn(usize) -> (String, String); 4] = [
        flat_nested_name,
        pointer_chain,
        template_nest,
        substitution_doubling,
    ];
    families
        .iter()
        .flat_map(|family| [64, 256, 1024, NAME_CAP].map(family))
        .collect()
}

/// A name over `NAME_CAP` bytes that the demangler would read.
fn over_long_name() -> String {
    // One long identifier: a name the demangler reads at any length.
    let len = NAME_CAP + 100;
    let name = format!("_Z{len}{}v", "a".repeat(len));
    assert!(name.len() > NAME_CAP);
    name
}

// ---------------------------------------------------------------------------
// Projects
// ---------------------------------------------------------------------------

struct ScratchDir(PathBuf);

impl std::ops::Deref for ScratchDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn scratch_dir(name: &str) -> ScratchDir {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damsel-cpp-names-{name}-{}-{nanos}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    ScratchDir(dir)
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

const NOP: u32 = 0xd503_201f;
const RET: u32 = 0xd65f_03c0;
const MACHO_TEXT: u64 = 0x1_0000_1000;

/// An arm64 Mach-O executable whose `__text` holds one function (a `nop`
/// and a `ret`) per name, 8 bytes apart, and whose symbol table names each
/// of them.
fn macho_with_names(names: &[&str]) -> Vec<u8> {
    const TEXT_OFFSET: usize = 0x1000;
    const VM_BASE: u64 = 0x1_0000_0000;
    let text: Vec<u8> = names
        .iter()
        .flat_map(|_| [NOP, RET])
        .flat_map(|word| word.to_le_bytes())
        .collect();
    let text_size = text.len() as u64;
    let linkedit_offset = (TEXT_OFFSET + text.len()) as u64;

    let mut strings = vec![0_u8];
    let mut nlist = Vec::new();
    for (index, name) in names.iter().enumerate() {
        nlist.extend(u32::try_from(strings.len()).expect("strx").to_le_bytes());
        nlist.push(0x0f); // N_SECT | N_EXT
        nlist.push(1); // section 1
        nlist.extend(0_u16.to_le_bytes());
        nlist.extend((MACHO_TEXT + index as u64 * 8).to_le_bytes());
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
    commands.extend(u32::try_from(names.len()).expect("nsyms").to_le_bytes());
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

/// Writes the file, runs `damsel analyze` on it and returns its path: the
/// listings take it as the project, `symbols` as the binary.
fn analyzed(dir: &Path, names: &[&str]) -> String {
    let target = dir.join("names");
    std::fs::write(&target, macho_with_names(names)).expect("write binary");
    let out = damsel().arg("analyze").arg(&target).output().unwrap();
    assert!(
        out.status.success(),
        "analyze: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    target.display().to_string()
}

/// Project 1: ordinary names, a Swift name and two C names.
fn ordinary_project(dir: &Path) -> String {
    let names: Vec<&str> = CPP_NAMES
        .iter()
        .chain(OTHER_NAMES)
        .map(|(raw, _)| *raw)
        .collect();
    analyzed(dir, &names)
}

/// Project 2: the synthetic families, an unsupported name, an over-long
/// name and one ordinary name.
fn worst_case_project(dir: &Path) -> (String, Vec<String>) {
    let mut names: Vec<String> = synthetic_names()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    names.push(UNSUPPORTED_NAME.to_string());
    names.push(over_long_name());
    names.push(CPP_NAMES[0].0.to_string());
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    (analyzed(dir, &refs), names)
}

// ---------------------------------------------------------------------------
// Running the commands
// ---------------------------------------------------------------------------

/// `damsel [--format json] <command> <path> <rest...>`.
fn run(json: bool, command: &str, path: &str, rest: &[&str]) -> Output {
    let mut cmd = damsel();
    if json {
        cmd.args(["--format", "json"]);
    }
    cmd.arg(command)
        .arg(path)
        .args(rest)
        .output()
        .expect("run damsel")
}

fn json_of(command: &str, path: &str, rest: &[&str]) -> Value {
    let out = run(true, command, path, rest);
    assert!(
        out.status.success(),
        "{command} {rest:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("stdout is JSON")
}

/// The rows a listing prints: where they are in its JSON.
fn rows<'a>(body: &'a Value, key: &str) -> &'a Vec<Value> {
    body[key].as_array().unwrap_or_else(|| panic!("{key} rows"))
}

fn display_of(rows: &[Value], raw: &str) -> Option<String> {
    rows.iter()
        .find(|row| row["name"] == raw)
        .and_then(|row| row["display_name"].as_str().map(str::to_string))
}

// ---------------------------------------------------------------------------
// 13: the listings show readable names
// ---------------------------------------------------------------------------

#[test]
fn listings_show_the_readable_form_of_cpp_names() {
    let dir = scratch_dir("show");
    let project = ordinary_project(&dir);

    let functions = json_of("functions", &project, &[]);
    let search = json_of("search", &project, &["_", "--kind", "function"]);
    let symbols = json_of("symbols", &project, &[]);
    let listings = [
        ("functions", rows(&functions, "functions")),
        ("search", rows(&search, "results")),
        ("symbols", rows(&symbols, "data")),
    ];
    for (command, listed) in listings {
        for (raw, text) in CPP_NAMES.iter().chain(OTHER_NAMES) {
            assert_eq!(
                display_of(listed, raw).as_deref(),
                Some(*text),
                "{command}: display_name of {raw}"
            );
        }
    }

    // `functions` prints the readable name in its table; `search` and
    // `symbols` print the raw name there, as they do for Swift names.
    let table = run(false, "functions", &project, &[]);
    let table = String::from_utf8_lossy(&table.stdout).into_owned();
    for (raw, text) in CPP_NAMES {
        assert!(table.contains(text), "functions table lacks {text}");
        assert!(!table.contains(raw), "functions table shows {raw}");
    }
    let table = run(false, "search", &project, &["_", "--kind", "function"]);
    let table = String::from_utf8_lossy(&table.stdout).into_owned();
    for (raw, _) in CPP_NAMES {
        assert!(table.contains(raw), "search table lacks {raw}");
    }
}

// ---------------------------------------------------------------------------
// 14: search matches the readable form and the raw form
// ---------------------------------------------------------------------------

#[test]
fn search_matches_the_readable_and_the_raw_form() {
    let dir = scratch_dir("match");
    let project = ordinary_project(&dir);
    let raw = "_ZN10SkiaHelper16isVCLSkiaEnabledEv";
    let function_rows = |query: &str, extra: &[&str]| -> Vec<Value> {
        let mut args = vec![query, "--kind", "function"];
        args.extend_from_slice(extra);
        rows(&json_of("search", &project, &args), "results").clone()
    };

    // A readable fragment finds the function.
    let found = function_rows("SkiaHelper::isVCLSkiaEnabled", &[]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["name"], raw);
    assert_eq!(found[0]["display_name"], "SkiaHelper::isVCLSkiaEnabled()");

    // So does the raw name, with and without `--raw-names`.
    for extra in [&[][..], &["--raw-names"][..]] {
        let found = function_rows("isVCLSkiaEnabledEv", extra);
        assert_eq!(found.len(), 1, "{extra:?}: {found:?}");
        assert_eq!(found[0]["name"], raw);
    }

    // With `--raw-names` the readable fragment finds nothing.
    let found = function_rows("SkiaHelper::isVCLSkiaEnabled", &["--raw-names"]);
    assert!(found.is_empty(), "{found:?}");
    let body = json_of(
        "search",
        &project,
        &["SkiaHelper::isVCLSkiaEnabled", "--raw-names"],
    );
    assert_eq!(body["count"], 0);

    // The same holds when the index is not used.
    let off = damsel()
        .env("DAMSEL_NAV_INDEX", "off")
        .args([
            "--format",
            "json",
            "search",
            &project,
            "SkiaHelper::isVCLSkiaEnabled",
        ])
        .output()
        .unwrap();
    assert!(off.status.success());
    let body: Value = serde_json::from_slice(&off.stdout).unwrap();
    let found = rows(&body, "results");
    assert_eq!(found.len(), 1, "{body}");
    assert_eq!(found[0]["name"], raw);
    assert_eq!(found[0]["display_name"], "SkiaHelper::isVCLSkiaEnabled()");
}

// ---------------------------------------------------------------------------
// 15: `--raw-names` output is what it was before the change
// ---------------------------------------------------------------------------

/// Compares `actual` with the golden file `name`.
fn assert_golden(name: &str, actual: &[u8]) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/cpp_names")
        .join(name);
    let golden = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(
        golden == actual,
        "{name} differs from its golden file:\n--- golden\n{}\n--- actual\n{}",
        String::from_utf8_lossy(&golden),
        String::from_utf8_lossy(actual)
    );
}

#[test]
fn raw_names_output_is_byte_identical_to_the_golden_files() {
    let dir = scratch_dir("golden");
    let project = ordinary_project(&dir);
    // The query matches every C++ name by its raw text.
    let commands: [(&str, &[&str]); 3] = [
        ("functions", &["--raw-names"]),
        ("search", &["_Z", "--raw-names"]),
        ("symbols", &["--raw-names"]),
    ];
    for (command, rest) in commands {
        for (json, extension) in [(false, "txt"), (true, "json")] {
            let out = run(json, command, &project, rest);
            assert!(out.status.success(), "{command}: {:?}", out.status);
            assert!(out.stderr.is_empty(), "{command}: stderr");
            let stdout = String::from_utf8(out.stdout).expect("utf-8");
            assert!(
                !stdout.contains(&project),
                "{command}: the output names the scratch path"
            );
            assert_golden(&format!("raw_{command}.{extension}"), stdout.as_bytes());
        }
    }
}

// ---------------------------------------------------------------------------
// 16: worst-case names
// ---------------------------------------------------------------------------

#[test]
fn worst_case_names_exit_zero_and_keep_their_raw_name_over_a_bound() {
    let dir = scratch_dir("worst");
    let (project, names) = worst_case_project(&dir);
    let texts: Vec<String> = synthetic_names()
        .into_iter()
        .map(|(_, text)| text)
        .collect();

    for json in [false, true] {
        for (command, rest) in [
            ("functions", &[][..]),
            ("search", &["_Z", "--kind", "function"][..]),
            ("symbols", &[][..]),
        ] {
            let out = run(json, command, &project, rest);
            assert!(
                out.status.success(),
                "{command} json={json}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    let functions = json_of("functions", &project, &[]);
    let search = json_of("search", &project, &["_Z", "--kind", "function"]);
    let symbols = json_of("symbols", &project, &[]);
    let listings = [
        ("functions", rows(&functions, "functions")),
        ("search", rows(&search, "results")),
        ("symbols", rows(&symbols, "data")),
    ];
    for (command, listed) in listings {
        let display = |raw: &str| {
            display_of(listed, raw)
                .unwrap_or_else(|| panic!("{command}: no row for {}", &raw[..24]))
        };
        // The unsupported name and the over-long name stay raw.
        assert_eq!(display(UNSUPPORTED_NAME), UNSUPPORTED_NAME, "{command}");
        let over = over_long_name();
        assert_eq!(display(&over), over, "{command}: over the length cap");
        assert!(
            itanium::demangle(&over).is_some(),
            "the over-long name is one the demangler reads: the cap is what keeps it raw"
        );

        let mut readable = 0;
        let mut stopped = 0;
        for (index, name) in names.iter().enumerate().take(texts.len()) {
            assert!(name.len() <= NAME_CAP);
            let shown = display(name);
            match itanium::demangle_with(name, &DEFAULT_LIMITS) {
                Ok(text) => {
                    readable += 1;
                    assert_eq!(shown, text, "{command}: name {index}");
                    assert!(shown.len() <= TEXT_CAP, "{command}: {} bytes", shown.len());
                    if !texts[index].is_empty() {
                        assert_eq!(shown, texts[index], "{command}: name {index}");
                    }
                }
                Err(Stop::Steps | Stop::Depth | Stop::Output) => {
                    stopped += 1;
                    assert_eq!(&shown, name, "{command}: name {index} stopped on a bound");
                }
                Err(stop) => panic!("{command}: name {index}: {stop:?}"),
            }
        }
        // The fixture holds names of both kinds.
        assert!(readable > 0, "{command}: no synthetic name reads");
        assert!(stopped > 0, "{command}: no synthetic name stops on a bound");
        assert_eq!(display(CPP_NAMES[0].0), CPP_NAMES[0].1, "{command}");
    }
}

// ---------------------------------------------------------------------------
// Many long readable names
// ---------------------------------------------------------------------------

/// Names that differ in a number, each with a readable form of about 16 KB:
/// `m<n>` taking `P<int, int>` and nine levels of the substitution doubling.
fn doubling_names(count: usize) -> Vec<String> {
    let levels: String = (0..9)
        .map(|level| format!("S_IS{level}_S{level}_E"))
        .collect();
    (0..count)
        .map(|n| format!("_Z7m{n:06}1PIiiE{levels}"))
        .collect()
}

/// The readable forms of the doubling names are long, and each one stays
/// within the output bound.
#[test]
fn doubling_names_have_long_readable_forms() {
    let names = doubling_names(3);
    for name in &names {
        let text = itanium::demangle_with(name, &DEFAULT_LIMITS).expect("readable");
        assert!(text.len() > 8_000, "{} bytes", text.len());
        assert!(text.len() <= TEXT_CAP);
    }
}

/// Runs `damsel` with `args` as a child under `RLIMIT_DATA` of `data_mib`
/// MiB, set between `fork` and `exec`: the child fails (its allocation is
/// refused) if it needs more. The limit is the child's own, so the size of
/// the test process, whose peak a child's reported peak would include, does
/// not enter into it. Returns the exit code, the start of the output, the
/// size of the output, its number of lines and what was written to stderr;
/// the output is read as it comes and not kept.
#[cfg(target_os = "linux")]
struct Limited {
    code: Option<i32>,
    head: Vec<u8>,
    len: u64,
    lines: u64,
    stderr: Vec<u8>,
}

#[cfg(target_os = "linux")]
fn run_limited(args: &[&str], data_mib: u64) -> Limited {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    let limit = data_mib * 1024 * 1024;
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_damsel-cli"));
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: the closure only calls `setrlimit`, which is async-signal-safe
    // and allocates nothing.
    unsafe {
        command.pre_exec(move || {
            let rlimit = libc::rlimit {
                rlim_cur: limit,
                rlim_max: limit,
            };
            if libc::setrlimit(libc::RLIMIT_DATA, &rlimit) == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }
    let mut child = command.spawn().expect("start damsel");
    let mut stderr = child.stderr.take().expect("stderr");
    let errors = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    let mut stdout = child.stdout.take().expect("stdout");
    let (mut head, mut len, mut lines) = (Vec::new(), 0_u64, 0_u64);
    let mut chunk = vec![0_u8; 1 << 16];
    loop {
        let read = stdout.read(&mut chunk).expect("read stdout");
        if read == 0 {
            break;
        }
        let room = 4096_usize.saturating_sub(head.len()).min(read);
        head.extend_from_slice(&chunk[..room]);
        len += read as u64;
        lines += chunk[..read].iter().filter(|byte| **byte == b'\n').count() as u64;
    }
    let stderr = errors.join().expect("stderr reader");
    let status = child.wait().expect("wait");
    Limited {
        code: status.code(),
        head,
        len,
        lines,
        stderr,
    }
}

/// Names for the memory tests: enough that all their readable forms
/// together would be 330 MB, in a file of 2.6 MB.
#[cfg(target_os = "linux")]
const MEMORY_TEST_NAMES: usize = 20_000;

/// The data segment, in MiB, that a default `search` and a text `functions`
/// may use on those names, as a limit on the child. A run needs under
/// 16 MiB in a debug build; the limit leaves room for a slower machine.
#[cfg(target_os = "linux")]
const SEARCH_DATA_MIB: u64 = 64;
#[cfg(target_os = "linux")]
const FUNCTIONS_DATA_MIB: u64 = 64;

/// A search that matches nothing does not keep the readable forms of the
/// names it looked at: it runs under a data limit of its own.
#[cfg(target_os = "linux")]
#[test]
fn a_default_search_does_not_hold_every_readable_form() {
    let dir = scratch_dir("memory-search");
    let names = doubling_names(MEMORY_TEST_NAMES);
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let project = analyzed(&dir, &refs);
    drop(names);

    let run = run_limited(&["search", &project, "zzzz"], SEARCH_DATA_MIB);
    assert_eq!(
        run.code,
        Some(0),
        "search under {SEARCH_DATA_MIB} MiB of data: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.head),
        "search `zzzz`: 0\n",
        "a search that matches nothing prints only its count"
    );
    assert!(
        run.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

/// The text listing makes the readable form of a row when it prints the
/// row, so its memory does not grow with the size of its output, and the
/// budget of the command keeps the output to a stated size: past it the
/// rows stay raw and one line on stderr says so.
#[cfg(target_os = "linux")]
#[test]
fn the_functions_listing_does_not_hold_every_readable_form() {
    let dir = scratch_dir("memory-functions");
    let names = doubling_names(MEMORY_TEST_NAMES);
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let project = analyzed(&dir, &refs);
    let raw_row = names[0].len() as u64 + 64;
    drop(names);

    let run = run_limited(&["functions", &project], FUNCTIONS_DATA_MIB);
    assert_eq!(
        run.code,
        Some(0),
        "functions under {FUNCTIONS_DATA_MIB} MiB of data: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stderr),
        "note: some names are shown raw because the name budget for this project was reached\n"
    );
    assert!(
        run.head.starts_with(b"functions: 20000\n"),
        "{}",
        String::from_utf8_lossy(&run.head[..64.min(run.head.len())])
    );
    assert_eq!(run.lines, MEMORY_TEST_NAMES as u64 + 1);
    // The first rows show their readable form, which is far longer than the
    // name; the budget (1 MiB and 1,536 bytes a name) ends that.
    let allowed = 1_048_576 + 1_536 * MEMORY_TEST_NAMES as u64 + 16_384;
    assert!(run.len > 1_000_000, "{} bytes", run.len);
    assert!(
        run.len < allowed + MEMORY_TEST_NAMES as u64 * raw_row,
        "{} bytes",
        run.len
    );
}

// ---------------------------------------------------------------------------
// `inspect` shows the readable form
// ---------------------------------------------------------------------------

#[test]
fn inspect_shows_the_readable_form_of_a_cpp_function() {
    let dir = scratch_dir("inspect");
    let project = ordinary_project(&dir);
    let raw = "_ZN10SkiaHelper16isVCLSkiaEnabledEv";
    let text = "SkiaHelper::isVCLSkiaEnabled()";

    let body = json_of("inspect", &project, &[raw]);
    assert_eq!(body["function"]["name"], raw, "{body}");
    assert_eq!(body["function"]["display_name"], text, "{body}");

    let out = run(false, "inspect", &project, &[raw]);
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).expect("utf-8");
    assert!(
        stdout
            .lines()
            .any(|line| line == format!("readable: {text}")),
        "{stdout}"
    );
}

// ---------------------------------------------------------------------------
// The step total over many names
// ---------------------------------------------------------------------------

/// A number inside a valid, length-prefixed component, in the shapes that
/// ordinary names have.
fn numbered_names(count: usize) -> Vec<String> {
    (0..count)
        .map(|n| {
            let id = format!("m{n}");
            let len = id.len();
            match n % 8 {
                0 => format!("_Z{len}{id}PKci"),
                1 => format!("_ZN4llvm{len}{id}C1Ev"),
                2 => format!("_ZN{len}{id}4nextEv"),
                3 => format!("_ZNK2ns{len}{id}3getEv"),
                4 => format!("_ZTV{len}{id}"),
                5 => format!("__Z{len}{id}ILi4EEvv"),
                6 => format!("_ZN2ns{len}{id}D2Ev"),
                _ => format!("_Z4swapI{len}{id}EvRT_S1_"),
            }
        })
        .collect()
}

/// Names of the doubling family that differ in a number and are as long as
/// a name may be: they stop on the step bound.
fn bound_stopping_names(count: usize) -> Vec<String> {
    let prefix_len = "_Z7m0000001PIiiE".len();
    let mut levels = String::new();
    let mut level = 0;
    loop {
        let previous = base36(level);
        let next = format!("S_IS{previous}_S{previous}_E");
        if prefix_len + levels.len() + next.len() > NAME_CAP {
            break;
        }
        levels.push_str(&next);
        level += 1;
    }
    (0..count)
        .map(|n| format!("_Z7m{n:06}1PIiiE{levels}"))
        .collect()
}

/// 300,000 ordinary names and 3,000 that stop on the step bound cost no more
/// than a stated number of steps in all.
#[test]
fn many_names_stay_within_a_step_total() {
    const ORDINARY: usize = 300_000;
    const AT_THE_BOUND: usize = 3_000;
    let ordinary = numbered_names(ORDINARY);
    let hostile = bound_stopping_names(AT_THE_BOUND);

    let mut ordinary_steps = 0_u64;
    for name in &ordinary {
        let (result, stats) = itanium::demangle_with_stats(name, &DEFAULT_LIMITS);
        assert!(result.is_ok(), "{name}: {result:?}");
        ordinary_steps += u64::from(stats.steps);
    }
    let mut hostile_steps = 0_u64;
    for name in &hostile {
        let (result, stats) = itanium::demangle_with_stats(name, &DEFAULT_LIMITS);
        assert_eq!(result, Err(Stop::Steps), "{name}");
        assert!(stats.steps <= DEFAULT_LIMITS.steps, "{}", stats.steps);
        hostile_steps += u64::from(stats.steps);
    }
    eprintln!("steps: ordinary {ordinary_steps}, at the bound {hostile_steps}");
    // Measured: 5,661,250 steps for the ordinary names (19 a name) and
    // 49,152,000 for the others (16,384 a name, the bound).
    assert!(ordinary_steps < 8_500_000, "ordinary {ordinary_steps}");
    assert!(hostile_steps <= 50_000_000, "at the bound {hostile_steps}");
}
