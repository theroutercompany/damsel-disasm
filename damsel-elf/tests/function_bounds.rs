//! ELF function bounds cover the whole function, not only the part up
//! to its first return or trap.

mod support;

use damsel_elf::load_bytes;
use damsel_project::{Create, ProjectStore, open_store};
use std::collections::BTreeMap;
use support::synth::{
    BOUNDS_AARCH64_FUNCTIONS, BOUNDS_AARCH64_TEXT, BOUNDS_AARCH64_VADDR, BOUNDS_X86_64_FUNCTIONS,
    BOUNDS_X86_64_TEXT, BOUNDS_X86_64_VADDR, EM_AARCH64, Extent, code_image,
};

const EM_X86_64: u16 = 62;

/// start → (end, stop reason) for every stored function bound.
fn bounds(bytes: Vec<u8>) -> BTreeMap<u64, (u64, String)> {
    let image = load_bytes(Some("sample".into()), bytes).expect("loads");
    let dir = tempfile::tempdir().unwrap();
    let meta = damsel_project::AnalysisProjectMeta {
        project_id: damsel_project::ProjectId::new("00000000-elf-function-bounds-00001"),
        name: "elf-function-bounds".to_string(),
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
    store
        .facts()
        .unwrap()
        .iter()
        .filter(|fact| fact.kind.as_str() == "function_bound")
        .map(|fact| {
            let (range, stop) = fact.payload.split_once("|stop=").expect("bound payload");
            let (start, end) = range.split_once('-').expect("bound range");
            (hex(start), (hex(end), stop.to_string()))
        })
        .collect()
}

fn x86_64(extent: Extent) -> BTreeMap<u64, (u64, String)> {
    bounds(code_image(
        EM_X86_64,
        BOUNDS_X86_64_VADDR,
        &BOUNDS_X86_64_TEXT,
        &BOUNDS_X86_64_FUNCTIONS,
        extent,
    ))
}

fn aarch64(extent: Extent) -> BTreeMap<u64, (u64, String)> {
    bounds(code_image(
        EM_AARCH64,
        BOUNDS_AARCH64_VADDR,
        &BOUNDS_AARCH64_TEXT,
        &BOUNDS_AARCH64_FUNCTIONS,
        extent,
    ))
}

fn bound(start: u64, end: u64, stop: &str) -> (u64, (u64, String)) {
    (start, (end, stop.to_string()))
}

/// The bounds a reader of the disassembly would draw: every function
/// ends at start + symbol size.
fn x86_64_expected() -> BTreeMap<u64, (u64, String)> {
    BTreeMap::from([
        bound(0x2011b0, 0x2011e0, "return"), // early_return: both returns
        bound(0x2011e0, 0x2011ec, "trap"),   // checked_div: the ud2 after the ret
        bound(0x2011f0, 0x201229, "return"), // four_returns: all four
        bound(0x201230, 0x201272, "extent"), // _start ends in `jmp` to itself
    ])
}

fn aarch64_expected() -> BTreeMap<u64, (u64, String)> {
    BTreeMap::from([
        bound(0x2101a8, 0x2101e4, "return"),
        bound(0x2101e4, 0x2101f4, "trap"),
        bound(0x2101f4, 0x210244, "return"),
        bound(0x210244, 0x210288, "extent"),
    ])
}

#[test]
fn bound_ends_at_the_symbol_size() {
    assert_eq!(x86_64(Extent::SymbolSize), x86_64_expected());
    assert_eq!(aarch64(Extent::SymbolSize), aarch64_expected());
}

#[test]
fn bound_ends_at_the_fde_range() {
    assert_eq!(x86_64(Extent::Fde), x86_64_expected());
    assert_eq!(aarch64(Extent::Fde), aarch64_expected());
}

/// No size and no FDE: the direct branches past the first return carry
/// the bound to the last block. `_start` has no return at all and keeps
/// running to the section end, as before.
#[test]
fn bound_follows_branches_past_the_first_return() {
    let mut expected = x86_64_expected();
    expected.insert(0x201230, (0x201272, "section_end".to_string()));
    assert_eq!(x86_64(Extent::Unknown), expected);

    let mut expected = aarch64_expected();
    expected.insert(0x210244, (0x210288, "section_end".to_string()));
    assert_eq!(aarch64(Extent::Unknown), expected);
}

/// A symbol size that ends inside an instruction is wrong; the bound
/// then comes from the code, as it does without a size.
#[test]
fn a_size_that_ends_inside_an_instruction_is_not_used() {
    let mut functions = BOUNDS_X86_64_FUNCTIONS;
    functions[0].2 = 3; // early_return: `test` is 2 bytes, `js` the next 2
    let bounds = bounds(code_image(
        EM_X86_64,
        BOUNDS_X86_64_VADDR,
        &BOUNDS_X86_64_TEXT,
        &functions,
        Extent::SymbolSize,
    ));
    assert_eq!(bounds, x86_64_expected());
}
