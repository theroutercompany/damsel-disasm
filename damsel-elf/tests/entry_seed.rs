//! A program with no symbol table and no `.eh_frame` still says where
//! its code starts: the entry point in the header. Analysis seeds a
//! function there and follows its direct calls to further functions.

mod support;

use damsel_elf::load_bytes;
use damsel_project::{Create, ProjectStore, open_store};
use std::collections::BTreeMap;
use support::synth::{EM_AARCH64, stripped_program};

const EM_X86_64: u16 = 62;
const TEXT: u64 = 0x401000;

/// `_start` calls a second function and traps; the second function
/// loops on a system call. Padding between them is `int3`.
#[rustfmt::skip]
const X86_64_TEXT: [u8; 25] = [
    0xe8, 0x0b, 0x00, 0x00, 0x00, // 401000: call 0x401010
    0x0f, 0x0b,                   // 401005: ud2
    0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc,
    0xb8, 0x22, 0x00, 0x00, 0x00, // 401010: mov eax, 0x22
    0x0f, 0x05,                   // 401015: syscall
    0xeb, 0xf7,                   // 401017: jmp 0x401010
];

/// The same program for arm64.
#[rustfmt::skip]
const AARCH64_TEXT: [u32; 5] = [
    0x94000002, // 401000: bl  0x401008
    0xd4200020, // 401004: brk #0x1
    0xd2800448, // 401008: mov x8, #0x22
    0xd4000001, // 40100c: svc #0
    0x17fffffe, // 401010: b   0x401008
];

/// The entry function is last in the file. It calls a function before
/// it, and that one calls the first function.
#[rustfmt::skip]
const X86_64_CALLEES_BEFORE_ENTRY: [u8; 23] = [
    0xc3,                         // 401000: ret
    0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc,
    0xe8, 0xf3, 0xff, 0xff, 0xff, // 401008: call 0x401000
    0xc3,                         // 40100d: ret
    0xcc, 0xcc,
    0xe8, 0xf3, 0xff, 0xff, 0xff, // 401010: call 0x401008
    0x0f, 0x0b,                   // 401015: ud2
];

struct Analysis {
    /// start → (end, stop reason) for every stored function bound.
    bounds: BTreeMap<u64, (u64, String)>,
    /// function address → seed kinds.
    seeds: BTreeMap<u64, Vec<String>>,
    /// `xref` payloads by instruction address.
    xrefs: Vec<(String, String)>,
}

fn analyze(bytes: Vec<u8>) -> Analysis {
    let image = load_bytes(Some("sample".into()), bytes).expect("loads");
    let dir = tempfile::tempdir().unwrap();
    let meta = damsel_project::AnalysisProjectMeta {
        project_id: damsel_project::ProjectId::new("00000000-elf-entry-seed-000000001"),
        name: "elf-entry-seed".to_string(),
        analyzer_version: "0.1.0".to_string(),
    };
    let mut store = open_store(&dir.path().join("project.db"), Create::New, &meta).unwrap();
    let outcome = damsel_elf::ingest_elf_image(&mut store, &image, "0.1.0").unwrap();
    let seeds: Vec<u64> = damsel_project::function_summaries(&store)
        .unwrap()
        .iter()
        .map(|f| f.address)
        .collect();
    damsel_elf::harvest_elf_xrefs(&mut store, &image, outcome.source_id, &seeds, "0.1.0").unwrap();
    let hex = |text: &str| u64::from_str_radix(text.trim_start_matches("0x"), 16).unwrap();
    let facts = store.facts().unwrap();
    Analysis {
        bounds: facts
            .iter()
            .filter(|fact| fact.kind.as_str() == "function_bound")
            .map(|fact| {
                let (range, stop) = fact.payload.split_once("|stop=").expect("bound payload");
                let (start, end) = range.split_once('-').expect("bound range");
                (hex(start), (hex(end), stop.to_string()))
            })
            .collect(),
        seeds: damsel_project::function_summaries(&store)
            .unwrap()
            .into_iter()
            .map(|function| (function.address, function.seeds))
            .collect(),
        xrefs: facts
            .iter()
            .filter(|fact| fact.kind.as_str() == "xref")
            .map(|fact| {
                let object = fact.object_id.as_ref().expect("xref object");
                (object.key().to_string(), fact.payload.clone())
            })
            .collect(),
    }
}

fn aarch64_text() -> Vec<u8> {
    AARCH64_TEXT
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect()
}

fn bound(start: u64, end: u64, stop: &str) -> (u64, (u64, String)) {
    (start, (end, stop.to_string()))
}

fn kinds(entries: &[(u64, &str)]) -> BTreeMap<u64, Vec<String>> {
    entries
        .iter()
        .map(|(address, kind)| (*address, vec![kind.to_string()]))
        .collect()
}

fn check_x86_64(with_sections: bool) {
    let analysis = analyze(stripped_program(
        EM_X86_64,
        TEXT,
        &X86_64_TEXT,
        TEXT,
        with_sections,
    ));
    assert_eq!(
        analysis.seeds,
        kinds(&[(0x401000, "entry_point"), (0x401010, "call_target")])
    );
    assert_eq!(
        analysis.bounds,
        BTreeMap::from([
            bound(0x401000, 0x401007, "trap"),
            bound(0x401010, 0x401019, "section_end"),
        ])
    );
    // Each reference is stored once, also for the code that was first
    // read as part of the entry function's window.
    assert_eq!(
        analysis.xrefs,
        vec![
            (
                "0x401000".to_string(),
                "call|to=function:0x401010".to_string()
            ),
            (
                "0x401017".to_string(),
                "branch|to=function:0x401010".to_string()
            ),
        ]
    );
}

fn check_aarch64(with_sections: bool) {
    let analysis = analyze(stripped_program(
        EM_AARCH64,
        TEXT,
        &aarch64_text(),
        TEXT,
        with_sections,
    ));
    assert_eq!(
        analysis.seeds,
        kinds(&[(0x401000, "entry_point"), (0x401008, "call_target")])
    );
    assert_eq!(
        analysis.bounds,
        BTreeMap::from([
            bound(0x401000, 0x401008, "trap"),
            bound(0x401008, 0x401014, "section_end"),
        ])
    );
    assert_eq!(
        analysis.xrefs,
        vec![
            (
                "0x401000".to_string(),
                "call|to=function:0x401008".to_string()
            ),
            (
                "0x401010".to_string(),
                "branch|to=function:0x401008".to_string()
            ),
        ]
    );
}

#[test]
fn x86_64_stripped_program_gets_its_entry_and_the_function_it_calls() {
    check_x86_64(true);
}

#[test]
fn x86_64_program_with_no_section_headers_gets_the_same_functions() {
    check_x86_64(false);
}

#[test]
fn aarch64_stripped_program_gets_its_entry_and_the_function_it_calls() {
    check_aarch64(true);
}

#[test]
fn aarch64_program_with_no_section_headers_gets_the_same_functions() {
    check_aarch64(false);
}

#[test]
fn x86_64_calls_are_followed_through_functions_before_the_entry() {
    let analysis = analyze(stripped_program(
        EM_X86_64,
        TEXT,
        &X86_64_CALLEES_BEFORE_ENTRY,
        0x401010,
        true,
    ));
    assert_eq!(
        analysis.seeds,
        kinds(&[
            (0x401000, "call_target"),
            (0x401008, "call_target"),
            (0x401010, "entry_point"),
        ])
    );
    assert_eq!(
        analysis.bounds,
        BTreeMap::from([
            bound(0x401000, 0x401001, "return"),
            bound(0x401008, 0x40100e, "return"),
            bound(0x401010, 0x401017, "trap"),
        ])
    );
    let mut xrefs = analysis.xrefs;
    xrefs.sort();
    assert_eq!(
        xrefs,
        vec![
            (
                "0x401008".to_string(),
                "call|to=function:0x401000".to_string()
            ),
            (
                "0x401010".to_string(),
                "call|to=function:0x401008".to_string()
            ),
        ]
    );
}

/// A file with a symbol table keeps its seeds: the entry point is a
/// named function already, and nothing new is found.
#[test]
fn a_file_with_symbols_gets_no_new_seed() {
    use support::synth::{
        BOUNDS_X86_64_FUNCTIONS, BOUNDS_X86_64_TEXT, BOUNDS_X86_64_VADDR, Extent, code_image,
    };
    let analysis = analyze(code_image(
        EM_X86_64,
        BOUNDS_X86_64_VADDR,
        &BOUNDS_X86_64_TEXT,
        &BOUNDS_X86_64_FUNCTIONS,
        Extent::Unknown,
    ));
    let expected: BTreeMap<u64, Vec<String>> = BOUNDS_X86_64_FUNCTIONS
        .iter()
        .map(|(_, start, _)| (*start, vec!["symbol_table".to_string()]))
        .collect();
    assert_eq!(analysis.seeds, expected);
}

/// A function longer than one read of the discovery pass, with a call
/// near its end: the call is still followed.
#[test]
fn x86_64_long_callee_is_read_to_its_end() {
    // 401000: call 0x401010; ud2; padding.
    let mut text = vec![0xe8, 0x0b, 0x00, 0x00, 0x00, 0x0f, 0x0b];
    text.resize(0x10, 0xcc);
    // 401010: 600 nops, call 0x401280, ret; padding.
    text.extend(std::iter::repeat_n(0x90, 600));
    let call_at = 0x401010 + 600;
    let target: u64 = 0x401280;
    let rel = (target as i64 - (call_at as i64 + 5)) as i32;
    text.push(0xe8);
    text.extend(rel.to_le_bytes());
    text.push(0xc3);
    text.resize(0x280, 0xcc);
    // 401280: ret.
    text.push(0xc3);
    let analysis = analyze(stripped_program(EM_X86_64, TEXT, &text, TEXT, true));
    assert_eq!(
        analysis.bounds,
        BTreeMap::from([
            bound(0x401000, 0x401007, "trap"),
            bound(0x401010, call_at + 6, "return"),
            bound(0x401280, 0x401281, "return"),
        ])
    );
}

/// A call into the middle of the caller's own first instruction: the
/// two bounds do not overlap.
#[test]
fn x86_64_bounds_do_not_overlap_when_a_call_lands_inside_an_instruction() {
    // 401000: call 0x401001; ret.
    let text = [0xe8, 0xfc, 0xff, 0xff, 0xff, 0xc3];
    let analysis = analyze(stripped_program(EM_X86_64, TEXT, &text, TEXT, true));
    let bounds: Vec<(u64, u64)> = analysis
        .bounds
        .iter()
        .map(|(start, (end, _))| (*start, *end))
        .collect();
    for pair in bounds.windows(2) {
        assert!(pair[0].1 <= pair[1].0, "{bounds:x?}");
    }
    assert_eq!(bounds.first().map(|b| b.0), Some(0x401000), "{bounds:x?}");
}
