//! The navigation index holds readable C++ names (issue #371), through the
//! real binary: an index the CLI builds finds a symbol by its readable name,
//! its id names the version and every bound, a building command rebuilds an
//! index of another id and a reading one leaves it, one build stays within a
//! stated budget for its number of names, and `search` answers from the
//! index without making a C++ name readable per row.
//!
//! No test compiles anything. Each project comes from a small arm64 Mach-O
//! file made in code whose symbol table holds the chosen names; `damsel
//! analyze` turns it into a project. Worst-case names are made by code from
//! a short rule.

use assert_cmd::Command;
use damsel_recon_catalog::itanium::{DEFAULT_LIMITS, VERSION};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Ordinary C++ names and their readable text.
const CPP_NAMES: &[(&str, &str)] = &[
    ("_Z7GetpAppv", "GetpApp()"),
    (
        "_Z11utf16ToUtf8PKtPi",
        "utf16ToUtf8(unsigned short const*, int*)",
    ),
    (
        "_ZN10SkiaHelper16isVCLSkiaEnabledEv",
        "SkiaHelper::isVCLSkiaEnabled()",
    ),
    ("_ZN4DictC1EPKS_", "Dict::Dict(Dict const*)"),
    ("_ZN3vcl4FontC1EOS0_", "vcl::Font::Font(vcl::Font&&)"),
    ("_ZN6JSInfoD1Ev", "JSInfo::~JSInfo()"),
    ("_ZN4llvm5APIntmmEv", "llvm::APInt::operator--()"),
    (
        "_ZTVN5clang4ento18SimpleFunctionCallE",
        "vtable for clang::ento::SimpleFunctionCall",
    ),
    ("_ZTI4Menu", "typeinfo for Menu"),
    ("_ZNSt3__13cinE", "std::__1::cin"),
    (
        "_ZSt4findIPKccET_S2_S2_RKT0_",
        "char const* std::find<char const*, char>(char const*, char const*, char const&)",
    ),
    ("__Z8openFilePKcS0_", "openFile(char const*, char const*)"),
];

/// A Swift name and two plain C names, and a C++ name no reader takes.
const OTHER_NAMES: &[&str] = &[
    "_$s17DamselSwiftSample9publicAddyS2iF",
    "_main",
    "_helper",
    "_Z3fooIXadL_Z3barvEEEvv",
];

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

// ---------------------------------------------------------------------------
// Reading the index
// ---------------------------------------------------------------------------

/// The index file of a project made by `analyzed`.
fn nav_file(project: &str) -> PathBuf {
    PathBuf::from(format!("{project}.damsel")).join("nav.db")
}

fn nav_read(project: &str) -> Connection {
    Connection::open_with_flags(nav_file(project), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open the index")
}

fn nav_write(project: &str) -> Connection {
    Connection::open(nav_file(project)).expect("open the index")
}

fn meta(project: &str, key: &str) -> String {
    nav_read(project)
        .query_row("SELECT value FROM nav_meta WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .expect("meta value")
}

fn stored_display(project: &str, raw: &str) -> Option<String> {
    nav_read(project)
        .query_row(
            "SELECT display FROM nav_name WHERE name = ?1 ORDER BY id LIMIT 1",
            [raw],
            |r| r.get(0),
        )
        .expect("a row for the name")
}

fn stored_bytes(project: &str) -> u64 {
    nav_read(project)
        .query_row(
            "SELECT COALESCE(SUM(LENGTH(display)), 0) FROM nav_name",
            [],
            |r| r.get::<_, i64>(0),
        )
        .expect("sum") as u64
}

fn project_with_all_names(dir: &Path) -> String {
    let mut names: Vec<&str> = CPP_NAMES.iter().map(|(raw, _)| *raw).collect();
    names.extend(OTHER_NAMES);
    analyzed(dir, &names)
}

fn text_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

// ---------------------------------------------------------------------------
// The index holds readable names
// ---------------------------------------------------------------------------

#[test]
fn an_index_built_by_analyze_holds_the_readable_cpp_names() {
    let dir = scratch_dir("stored");
    let project = project_with_all_names(&dir);
    for (raw, text) in CPP_NAMES {
        assert_eq!(
            stored_display(&project, raw).as_deref(),
            Some(*text),
            "{raw}"
        );
    }
    // Neither a Swift name, a plain name nor an unsupported name has one.
    for raw in OTHER_NAMES {
        assert_eq!(stored_display(&project, raw), None, "{raw}");
    }
}

#[test]
fn the_index_id_names_the_version_and_every_bound() {
    let dir = scratch_dir("id");
    let project = project_with_all_names(&dir);
    let id = meta(&project, "display");
    for part in [
        format!("version={VERSION}"),
        format!("steps={}", DEFAULT_LIMITS.steps),
        format!("depth={}", DEFAULT_LIMITS.depth),
        format!("output={}", DEFAULT_LIMITS.output_bytes),
        format!("input={}", damsel_project::nav::MAX_RENDER_NAME_BYTES),
        "budget-base-steps=".to_string(),
        "budget-steps-per-name=".to_string(),
        "budget-base-bytes=".to_string(),
        "budget-bytes-per-name=".to_string(),
    ] {
        assert!(id.contains(&part), "the id `{id}` lacks `{part}`");
    }
}

/// Makes the index look as if another renderer had built it.
fn give_another_id(project: &str) {
    nav_write(project)
        .execute(
            "UPDATE nav_meta SET value = 'another-renderer' WHERE key = 'display'",
            [],
        )
        .expect("set the id");
    assert_eq!(meta(project, "display"), "another-renderer");
}

#[test]
fn a_building_command_rebuilds_an_index_of_another_id() {
    let rest_for = |command: &str| -> Vec<String> {
        match command {
            "callgraph" => vec!["--root".into(), "0x100001000".into()],
            "xrefs" => vec!["--to".into(), "0x100001000".into()],
            _ => vec![],
        }
    };
    for command in [
        "functions",
        "search",
        "strings",
        "xrefs",
        "callgraph",
        "index",
    ] {
        let dir = scratch_dir("rebuild");
        let project = project_with_all_names(&dir);
        let id = meta(&project, "display");
        give_another_id(&project);
        let mut args = vec![command.to_string(), project.clone()];
        if command == "search" {
            args.push("GetpApp".into());
        }
        args.extend(rest_for(command));
        let out = damsel().args(&args).output().unwrap();
        assert!(
            out.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(meta(&project, "display"), id, "{command} did not rebuild");
        assert_eq!(
            stored_display(&project, CPP_NAMES[0].0).as_deref(),
            Some(CPP_NAMES[0].1),
            "{command}"
        );
    }
}

#[test]
fn a_reading_command_leaves_an_index_of_another_id_alone() {
    let dir = scratch_dir("reading");
    let project = project_with_all_names(&dir);
    give_another_id(&project);
    let built = meta(&project, "built");
    for args in [
        vec!["resolve", &project, "0x100001000"],
        vec!["at", &project, "0x100001000"],
        vec!["inspect", &project, "0x100001000"],
        vec!["hexdump", &project, "0x100001000", "--len", "8"],
    ] {
        let out = damsel().args(&args).output().unwrap();
        // The answer itself is not the point; an error would be.
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(meta(&project, "display"), "another-renderer", "{args:?}");
        assert_eq!(meta(&project, "built"), built, "{args:?} rebuilt it");
    }
}

// ---------------------------------------------------------------------------
// `search` reads the stored readable names
// ---------------------------------------------------------------------------

/// Sets the stored readable form of one name to a marker the demangler
/// cannot make: a search that shows or matches it read the index.
fn mark_stored(project: &str, raw: &str, marker: &str) {
    let changed = nav_write(project)
        .execute(
            "UPDATE nav_name SET display = ?1 WHERE name = ?2",
            [marker, raw],
        )
        .expect("mark");
    assert!(changed > 0);
}

#[test]
fn search_shows_the_readable_form_the_index_stores() {
    let dir = scratch_dir("marker");
    let project = project_with_all_names(&dir);
    let raw = "_Z7GetpAppv";
    mark_stored(&project, raw, "stored::marker()");
    let out = damsel()
        .args(["--format", "json", "search", &project, "GetpApp"])
        .output()
        .unwrap();
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    let rows = body["results"].as_array().unwrap();
    let shown: Vec<_> = rows
        .iter()
        .filter(|row| row["name"] == raw)
        .map(|row| row["display_name"].clone())
        .collect();
    assert!(!shown.is_empty(), "{body}");
    assert!(
        shown.iter().all(|display| display == "stored::marker()"),
        "search made the name readable again instead of reading the index: {shown:?}"
    );
    // The same search without the index makes it readable per row.
    let off = damsel()
        .env("DAMSEL_NAV_INDEX", "off")
        .args(["--format", "json", "search", &project, "GetpApp"])
        .output()
        .unwrap();
    let body: Value = serde_json::from_slice(&off.stdout).unwrap();
    assert_eq!(body["results"][0]["display_name"], "GetpApp()");
}

/// A debug build prints the number of C++ names a command made readable
/// when `DAMSEL_DEBUG_COUNT_RENDERS` is set.
fn renders_of(out: &Output) -> u64 {
    let err = String::from_utf8_lossy(&out.stderr);
    let line = err
        .lines()
        .find(|line| line.starts_with("cpp-renders: "))
        .unwrap_or_else(|| panic!("no render count in stderr: {err}"));
    line["cpp-renders: ".len()..]
        .trim()
        .parse()
        .expect("a count")
}

#[test]
fn a_search_makes_no_cpp_name_readable_where_the_index_answers() {
    let dir = scratch_dir("count");
    let project = project_with_all_names(&dir);
    let count = |args: &[&str], index: &str| -> u64 {
        let out = damsel()
            .env("DAMSEL_DEBUG_COUNT_RENDERS", "1")
            .env("DAMSEL_NAV_INDEX", index)
            .arg("search")
            .arg(&project)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        renders_of(&out)
    };
    // No match, a match, a regular expression and a smart-case query.
    for args in [
        &["zzzz"][..],
        &["GetpApp"][..],
        &["--regex", "Skia.*Enabled"][..],
        &["-i", "getpapp"][..],
        &["zzzz", "--kind", "function"][..],
    ] {
        assert_eq!(count(args, "auto"), 0, "{args:?} with the index");
    }
    // Without the index every candidate is made readable.
    assert!(count(&["zzzz"], "off") >= CPP_NAMES.len() as u64);
}

// ---------------------------------------------------------------------------
// The build budget
// ---------------------------------------------------------------------------

/// The stated budget of one index build: a base plus an allowance for every
/// C++ name offered, for the bytes stored and for the steps spent. The
/// largest real total measured is 6.3 MB and 3.6 million steps for 49,626
/// names (a system LLVM library): the allowance is more than 8 times that.
const BUDGET_BASE_BYTES: u64 = 1_048_576;
const BUDGET_BYTES_PER_NAME: u64 = 1_536;
/// The most one name may add to the stored bytes.
const OUTPUT_BOUND: u64 = DEFAULT_LIMITS.output_bytes as u64;

/// The line a command prints once when a build reached the budget.
const BUDGET_LINE: &str =
    "note: some names are shown raw because the name budget for this project was reached";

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

fn cpp_rows(project: &str) -> u64 {
    nav_read(project)
        .query_row(
            "SELECT COUNT(*) FROM nav_name WHERE substr(name, 1, 2) = '_Z' OR substr(name, 1, 3) = '__Z'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .expect("count") as u64
}

fn stderr_lines(out: &Output, line: &str) -> usize {
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .filter(|l| *l == line)
        .count()
}

const LONG_NAMES: usize = 3_000;

#[test]
fn many_long_names_stay_within_the_build_budget() {
    let dir = scratch_dir("budget");
    let names = doubling_names(LONG_NAMES);
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let target = dir.join("names");
    std::fs::write(&target, macho_with_names(&refs)).unwrap();
    let started = std::time::Instant::now();
    let out = damsel().arg("analyze").arg(&target).output().unwrap();
    let elapsed = started.elapsed();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let project = target.display().to_string();
    assert_eq!(
        stderr_lines(&out, BUDGET_LINE),
        1,
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let seen = cpp_rows(&project);
    let allowed = BUDGET_BASE_BYTES + BUDGET_BYTES_PER_NAME * seen + OUTPUT_BOUND;
    let stored = stored_bytes(&project);
    assert!(
        stored <= allowed,
        "stored {stored} bytes for {seen} names, over {allowed}"
    );
    // Without a budget they would hold about 16 KB each.
    assert!(stored * 4 < seen * OUTPUT_BOUND, "stored {stored}");
    assert!(stored > 0, "the first names still get a readable form");
    // Names past the budget are found raw and carry the stop marker: an
    // empty stored form, which is not the same as no form.
    let stopped: i64 = nav_read(&project)
        .query_row(
            "SELECT COUNT(*) FROM nav_name WHERE display = ''",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(stopped > 0);
    assert!(elapsed < std::time::Duration::from_secs(120), "{elapsed:?}");

    // Reading commands that build nothing print no such line.
    for args in [
        vec!["search", &project, "zzzz"],
        vec!["functions", &project, "--limit", "3"],
    ] {
        let out = damsel().args(&args).output().unwrap();
        assert!(out.status.success());
        assert_eq!(stderr_lines(&out, BUDGET_LINE), 0, "{args:?}");
    }
    // A command that builds it again says so once.
    let out = damsel()
        .args(["index", &project, "--force"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(stderr_lines(&out, BUDGET_LINE), 1);
    // A command that builds the index and then lists says it once, not
    // once for the build and once for the listing.
    give_another_id(&project);
    let out = damsel().args(["functions", &project]).output().unwrap();
    assert!(out.status.success());
    assert_eq!(stderr_lines(&out, BUDGET_LINE), 1);
    // Exit codes and the listing are the ones of any project.
    let out = damsel()
        .args(["functions", &project, "--limit", "3"])
        .output()
        .unwrap();
    assert!(out.status.success());
}

#[test]
fn a_later_read_says_when_the_budget_left_a_name_raw() {
    let dir = scratch_dir("stopped-later-read");
    let names = doubling_names(LONG_NAMES);
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let target = dir.join("names");
    std::fs::write(&target, macho_with_names(&refs)).unwrap();
    let out = damsel().arg("analyze").arg(&target).output().unwrap();
    assert!(out.status.success(), "{}", text_of(&out));
    let project = target.display().to_string();
    // The last name comes after the budget: its stored form is the marker.
    assert_eq!(
        stored_display(&project, names.last().unwrap()),
        Some(String::new())
    );
    // A later read, by a command that builds nothing, says so once.
    let out = damsel()
        .args(["search", &project, "m002999"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text_of(&out));
    assert_eq!(stderr_lines(&out, BUDGET_LINE), 1, "{}", text_of(&out));
}

/// An index that the renderer before the stop marker built: a name past the
/// budget stored as NULL, under the id of that renderer. The id of this
/// renderer is the same text with the stop-marker token.
#[test]
fn an_index_from_before_the_stop_marker_is_built_again() {
    let dir = scratch_dir("before-marker");
    let names = doubling_names(LONG_NAMES);
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let target = dir.join("names");
    std::fs::write(&target, macho_with_names(&refs)).unwrap();
    let out = damsel().arg("analyze").arg(&target).output().unwrap();
    assert!(out.status.success(), "{}", text_of(&out));
    let project = target.display().to_string();
    let id = meta(&project, "display");
    let last = names.last().unwrap();
    assert_eq!(stored_display(&project, last), Some(String::new()));
    // The earlier renderer stored such a name as NULL and wrote its own id.
    let earlier = id.replace(";stop-marker=empty-text", "");
    nav_write(&project)
        .execute("UPDATE nav_name SET display = NULL WHERE display = ''", [])
        .expect("clear the markers");
    nav_write(&project)
        .execute(
            "UPDATE nav_meta SET value = ?1 WHERE key = 'display'",
            [&earlier],
        )
        .expect("set the earlier id");
    assert_eq!(stored_display(&project, last), None);
    // The next command that reads the index builds it again, and says so.
    let out = damsel()
        .args(["search", &project, "m002999"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text_of(&out));
    assert_eq!(
        meta(&project, "display"),
        id,
        "the index was not built again"
    );
    assert_eq!(stored_display(&project, last), Some(String::new()));
    // The line comes from this rebuild, which hit the budget; the display
    // path is checked by `a_later_read_says_when_the_budget_left_a_name_raw`.
    assert_eq!(stderr_lines(&out, BUDGET_LINE), 1, "{}", text_of(&out));
}

/// The indexes of the name table, by name.
fn name_table_indexes(project: &str) -> Vec<String> {
    let conn = nav_read(project);
    let mut statement = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'nav_name'
             ORDER BY name",
        )
        .unwrap();
    statement
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// The token of the id that names the lookup of Swift names.
const SWIFT_LOOKUP_TOKEN: &str = ";layout=swift-name-lookup";

/// A search finds Swift names by a lookup of those names in the index. An
/// index built before that lookup, under the earlier id, is built again by
/// the next search, which then finds a Swift name by its readable form.
#[test]
fn an_index_from_before_the_swift_lookup_is_built_again() {
    let dir = scratch_dir("swift-lookup");
    let project = project_with_all_names(&dir);
    assert_eq!(
        name_table_indexes(&project),
        ["nav_name_swift"],
        "the index has no lookup of the Swift names"
    );
    let id = meta(&project, "display");
    assert!(id.ends_with(SWIFT_LOOKUP_TOKEN), "{id}");
    let earlier = id.replace(SWIFT_LOOKUP_TOKEN, "");
    nav_write(&project)
        .execute_batch("DROP INDEX nav_name_swift")
        .expect("drop the lookup");
    nav_write(&project)
        .execute(
            "UPDATE nav_meta SET value = ?1 WHERE key = 'display'",
            [&earlier],
        )
        .expect("set the earlier id");
    let out = damsel()
        .args(["search", &project, "Sample.public"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text_of(&out));
    assert!(
        text_of(&out).contains("_$s17DamselSwiftSample9publicAddyS2iF"),
        "{}",
        text_of(&out)
    );
    assert_eq!(
        meta(&project, "display"),
        id,
        "the index was not built again"
    );
    assert_eq!(name_table_indexes(&project), ["nav_name_swift"]);
}

#[test]
fn an_index_built_twice_holds_the_same_readable_column() {
    let dir = scratch_dir("twice");
    // Past the budget too, where the point at which it ends must not vary.
    let mut names = doubling_names(400);
    names.extend(CPP_NAMES.iter().map(|(raw, _)| raw.to_string()));
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let project = analyzed(&dir, &refs);
    let column = |project: &str| -> Vec<(i64, String, Option<String>)> {
        let conn = nav_read(project);
        let mut statement = conn
            .prepare("SELECT id, name, display FROM nav_name ORDER BY id")
            .unwrap();
        statement
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let first = column(&project);
    assert!(first.iter().any(|row| row.2.is_some()));
    for _ in 0..2 {
        let out = damsel()
            .args(["index", &project, "--force"])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(column(&project), first);
    }
}

#[test]
fn the_listings_without_the_index_keep_to_the_same_budget() {
    // Without the index the listing makes each name readable per row. It
    // keeps to the budget as a build does: past it the rows stay raw, the
    // command prints the line once, and every row is still printed.
    let dir = scratch_dir("off");
    let names = doubling_names(LONG_NAMES);
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let project = analyzed(&dir, &refs);
    let out = damsel()
        .env("DAMSEL_NAV_INDEX", "off")
        .args(["functions", &project])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        stderr_lines(&out, BUDGET_LINE),
        1,
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let shown = text_of(&out);
    let raw_row = names[0].len() as u64 + 80;
    let allowed = BUDGET_BASE_BYTES + BUDGET_BYTES_PER_NAME * LONG_NAMES as u64 + OUTPUT_BOUND;
    assert!(
        (shown.len() as u64) < allowed + LONG_NAMES as u64 * raw_row,
        "{} bytes",
        shown.len()
    );
    // `functions` makes names readable per row with the index too, within
    // the same budget, and says so once.
    let with_index = damsel().args(["functions", &project]).output().unwrap();
    assert!(with_index.status.success());
    assert_eq!(stderr_lines(&with_index, BUDGET_LINE), 1);
    assert_eq!(text_of(&with_index), shown);
}

// ---------------------------------------------------------------------------
// Memory: a child under a data-segment limit
// ---------------------------------------------------------------------------

/// Runs `damsel` with `args` under `RLIMIT_DATA` of `data_mib` MiB, set in
/// the child between `fork` and `exec` so that the child fails if it needs
/// more. The limit is the child's own: the test process, however large,
/// does not enter into it.
#[cfg(target_os = "linux")]
fn run_limited(args: &[&str], data_mib: u64) -> Output {
    use std::os::unix::process::CommandExt;
    let limit = data_mib * 1024 * 1024;
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_damsel-cli"));
    command.args(args);
    // SAFETY: `setrlimit` is async-signal-safe and allocates nothing.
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
    command.output().expect("run damsel")
}

/// A default `search` on a project of many long names stays within a stated
/// time and under a data limit.
#[cfg(target_os = "linux")]
#[test]
fn a_default_search_on_many_long_names_stays_within_time_and_memory() {
    let dir = scratch_dir("search-limit");
    let names = doubling_names(LONG_NAMES);
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let project = analyzed(&dir, &refs);
    let started = std::time::Instant::now();
    let out = run_limited(&["search", &project, "zzzz"], 160);
    let elapsed = started.elapsed();
    assert!(
        out.status.success(),
        "{:?} {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(text_of(&out), "search `zzzz`: 0\n");
    assert!(elapsed < std::time::Duration::from_secs(20), "{elapsed:?}");
}

// ---------------------------------------------------------------------------
// Output does not change
// ---------------------------------------------------------------------------

/// Every `search` and `functions` run whose output the golden file holds:
/// the output of the binary before this change, run on the same project.
fn golden_runs() -> Vec<Vec<&'static str>> {
    let queries = [
        "GetpApp",
        "_Z",
        "Skia",
        "::",
        "(int",
        "std::",
        "zzzz",
        "llvm::APInt::operator",
        "main",
        "publicAdd",
        "DamselSwift",
        "Sample.public",
        "vtable for",
        "Font",
        "__Z",
        "foo",
        "e",
    ];
    let options: [&[&str]; 4] = [
        &[],
        &["--raw-names"],
        &["--kind", "function"],
        &["--limit", "3"],
    ];
    let mut runs: Vec<Vec<&'static str>> = Vec::new();
    for query in queries {
        for extra in options {
            let mut args = vec!["search", query];
            args.extend_from_slice(extra);
            runs.push(args);
        }
    }
    for extra in [
        &["--regex", "^Skia"][..],
        &["--regex", "Enabled.*v$"][..],
        &["-i", "apint"][..],
        &["-S", "dict"][..],
        &["-S", "Dict"][..],
        &["-i", "PUBLICADD", "--raw-names"][..],
    ] {
        let mut args = vec!["search"];
        args.extend_from_slice(extra);
        runs.push(args);
    }
    runs.push(vec!["functions"]);
    runs.push(vec!["functions", "--raw-names"]);
    runs.push(vec!["functions", "--name", "Dict"]);
    runs.push(vec!["symbols"]);
    runs
}

fn golden_outputs(project: &str, index: &str) -> String {
    let mut all = String::new();
    for args in golden_runs() {
        for json in [false, true] {
            let mut cmd = damsel();
            cmd.env("DAMSEL_NAV_INDEX", index);
            if json {
                cmd.args(["--format", "json"]);
            }
            cmd.arg(args[0]).arg(project).args(&args[1..]);
            // `search QUERY` takes the query after the project.
            let out = cmd.output().unwrap();
            assert!(out.status.success(), "{args:?}: {:?}", out.status);
            all.push_str(&format!("### {args:?} json={json}\n"));
            all.push_str(&text_of(&out));
        }
    }
    all
}

#[test]
fn listing_output_is_the_output_from_before_with_and_without_the_index() {
    let dir = scratch_dir("golden");
    let project = project_with_all_names(&dir);
    let golden_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/index_names/listing_outputs.txt");
    let golden = std::fs::read_to_string(&golden_path).expect("golden file");
    let scrub = |text: String| text.replace(&project, "PROJECT");
    for index in ["auto", "off"] {
        let actual = scrub(golden_outputs(&project, index));
        assert!(
            golden == actual,
            "DAMSEL_NAV_INDEX={index}: output differs from the golden file; first difference: {:?}",
            golden.lines().zip(actual.lines()).find(|(a, b)| a != b)
        );
    }
    assert_eq!(golden.matches("### ").count(), golden_runs().len() * 2);
}

// ---------------------------------------------------------------------------
// `observe` builds the index with the renderer too
// ---------------------------------------------------------------------------

/// Kills the child when dropped.
#[cfg(target_os = "linux")]
struct KillOnDrop(std::process::Child);

#[cfg(target_os = "linux")]
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A snapshot that finds a project without an index builds it, and builds
/// it with the readable names of the CLI.
#[cfg(target_os = "linux")]
#[test]
fn observe_builds_a_missing_index_with_the_renderer() {
    let sleep = Path::new("/bin/sleep");
    if !sleep.exists() {
        return;
    }
    let dir = scratch_dir("observe");
    let target = dir.join("sleeper");
    std::fs::copy(sleep, &target).expect("copy an executable");
    let out = damsel().arg("analyze").arg(&target).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let project = target.display().to_string();
    let id = meta(&project, "display");
    assert!(id.contains("version="), "{id}");
    let child = KillOnDrop(
        std::process::Command::new(&target)
            .arg("60")
            .spawn()
            .expect("start the copy"),
    );
    // Wait until the process has its executable mapped as a module.
    std::thread::sleep(std::time::Duration::from_millis(300));
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}.damsel/nav.db{suffix}", project));
    }
    let out = damsel()
        .args(["observe", "snapshot", &child.0.id().to_string()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text_of(&out).contains("(used"),
        "the snapshot did not use the project: {}",
        text_of(&out)
    );
    assert_eq!(meta(&project, "display"), id);
}
