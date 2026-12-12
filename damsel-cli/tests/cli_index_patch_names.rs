//! An annotation change keeps the navigation index in step when the index
//! holds readable C++ names: renaming a C++ function, renaming one back to
//! a C++ name, and undoing a rename leave the index fresh, with the
//! readable form a build would store. Before, such a change left the index
//! stale, and every reader that does not build an index (the web UI, the
//! single-function lookups) answered from the whole facts until the next
//! building command.
//!
//! Through the real binary. The project comes from a small arm64 Mach-O
//! file made in code whose symbol table holds the chosen names.

use assert_cmd::Command;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const NAMES: &[&str] = &["_Z7GetpAppv", "_Z11utf16ToUtf8PKtPi", "_main"];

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
        "damsel-patch-names-{name}-{}-{nanos}-{}",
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

fn nav_read(project: &str) -> Connection {
    Connection::open_with_flags(
        PathBuf::from(format!("{project}.damsel")).join("nav.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open the index")
}

/// The function name and its stored readable form at `address`.
fn function_name(project: &str, address: u64) -> (Option<String>, Option<String>) {
    nav_read(project)
        .query_row(
            "SELECT f.name, n.display FROM nav_function f
             LEFT JOIN nav_name n ON n.id = f.name_id
             WHERE f.addr = ?1",
            [(address ^ (1 << 63)) as i64],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("a function row")
}

/// Rows of the name search for `text` in the stored readable forms.
fn display_hits(project: &str, text: &str) -> i64 {
    nav_read(project)
        .query_row(
            "SELECT COUNT(*) FROM name_fts WHERE display MATCH ?1",
            [format!("\"{text}\"")],
            |r| r.get(0),
        )
        .expect("search")
}

fn annotate(project: &str, args: &[&str]) {
    let out = damsel()
        .arg("annotate")
        .arg(project)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "annotate {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `damsel index` on the project: "fresh" when the index matched the
/// project, "rebuilt" when it had to build it again.
fn index_status(project: &str) -> String {
    let out = damsel()
        .args(["--format", "json", "index"])
        .arg(project)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: Value = serde_json::from_slice(&out.stdout).expect("json");
    value["status"].as_str().expect("status").to_string()
}

const SECOND: u64 = MACHO_TEXT + 8;
const SECOND_READABLE: &str = "utf16ToUtf8(unsigned short const*, int*)";

#[test]
fn undoing_a_rename_of_a_cpp_function_keeps_the_index_fresh() {
    let dir = scratch_dir("undo");
    let project = analyzed(&dir, NAMES);
    let address = format!("{SECOND:#x}");
    assert_eq!(
        function_name(&project, SECOND),
        (
            Some("_Z11utf16ToUtf8PKtPi".to_string()),
            Some(SECOND_READABLE.to_string())
        )
    );

    annotate(
        &project,
        &["--function", &address, "--rename", "plain_name"],
    );
    assert_eq!(
        function_name(&project, SECOND),
        (Some("plain_name".to_string()), None)
    );
    annotate(&project, &["--undo"]);

    // The C++ name is back with the readable form a build stores, and the
    // name search finds it by that form.
    assert_eq!(
        function_name(&project, SECOND),
        (
            Some("_Z11utf16ToUtf8PKtPi".to_string()),
            Some(SECOND_READABLE.to_string())
        )
    );
    assert_eq!(display_hits(&project, "utf16ToUtf8(unsigned"), 1);
    assert_eq!(index_status(&project), "fresh");
}

#[test]
fn renaming_a_function_to_a_cpp_name_keeps_the_index_fresh() {
    let dir = scratch_dir("rename");
    let project = analyzed(&dir, NAMES);
    let main = format!("{:#x}", MACHO_TEXT + 16);
    annotate(
        &project,
        &["--function", &main, "--rename", "_ZN4llvm5APIntmmEv"],
    );
    assert_eq!(
        function_name(&project, MACHO_TEXT + 16),
        (
            Some("_ZN4llvm5APIntmmEv".to_string()),
            Some("llvm::APInt::operator--()".to_string())
        )
    );
    assert_eq!(index_status(&project), "fresh");
}
