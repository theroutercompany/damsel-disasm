//! ELF64 correctness on valid and corrupt input: AArch64 relocations and
//! decoding, the dynamic symbol index, non-alloc sections, the dynamic
//! symbol count, `.eh_frame` pointer encodings, and function seeding.
//! Every input goes through the public loader, ingest and analysis passes.

mod support;

use damsel_elf::{ElfImage, FdeEntry, load_bytes, parse_eh_frame};
use damsel_project::{AnalysisFact, Create, ProjectStore, open_store};
use support::synth;

const DT_SYMTAB: u64 = 6;
const DT_PLTREL: u64 = 20;
const DT_HASH: u64 = 4;
const SYM_SIZE: usize = 24;

fn u64_at(bytes: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap())
}

fn put_u32(bytes: &mut [u8], off: usize, value: u32) {
    bytes[off..off + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], off: usize, value: u64) {
    bytes[off..off + 8].copy_from_slice(&value.to_le_bytes());
}

/// File offset of the dynamic entry with `tag` in an x86_64 synthetic
/// fixture (its `.dynamic` sits where PT_DYNAMIC says; vaddr == offset).
fn dynamic_entry(bytes: &[u8], tag: u64) -> usize {
    let phoff = u64_at(bytes, 0x20) as usize;
    let phnum = u16::from_le_bytes([bytes[0x38], bytes[0x39]]) as usize;
    let dynamic = (0..phnum)
        .map(|index| phoff + index * 56)
        .find(|&phdr| bytes[phdr] == 2)
        .expect("PT_DYNAMIC");
    let start = u64_at(bytes, dynamic + 8) as usize;
    let end = start + u64_at(bytes, dynamic + 32) as usize;
    (start..end)
        .step_by(16)
        .find(|&entry| u64_at(bytes, entry) == tag)
        .unwrap_or_else(|| panic!("fixture has no dynamic tag {tag}"))
}

/// File offset of `.dynsym[index]` in an x86_64 synthetic fixture.
fn dynsym_entry(bytes: &[u8], index: usize) -> usize {
    u64_at(bytes, dynamic_entry(bytes, DT_SYMTAB) + 8) as usize + index * SYM_SIZE
}

fn meta() -> damsel_project::AnalysisProjectMeta {
    damsel_project::AnalysisProjectMeta {
        project_id: damsel_project::ProjectId::new("00000000-elf-correctness-000000001"),
        name: "elf-correctness".to_string(),
        analyzer_version: "0.1.0".to_string(),
    }
}

/// The `damsel analyze` pipeline for ELF: load, ingest, seed from the
/// stored function summaries, harvest xrefs and bounds, harvest strings.
fn analyze(bytes: Vec<u8>) -> (ElfImage, Vec<AnalysisFact>, Vec<damsel_project::FunctionSummary>) {
    let image = load_bytes(Some("sample".into()), bytes).expect("loads");
    let dir = tempfile::tempdir().unwrap();
    let mut store = open_store(&dir.path().join("project.db"), Create::New, &meta()).unwrap();
    let outcome = damsel_elf::ingest_elf_image(&mut store, &image, "0.1.0").unwrap();
    let seeds: Vec<u64> = damsel_project::function_summaries(&store)
        .unwrap()
        .iter()
        .map(|f| f.address)
        .collect();
    damsel_elf::harvest_elf_xrefs(&mut store, &image, outcome.source_id, &seeds, "0.1.0").unwrap();
    damsel_elf::harvest_elf_strings(&mut store, &image, outcome.source_id, "0.1.0").unwrap();
    let summaries = damsel_project::function_summaries(&store).unwrap();
    (image, store.facts().unwrap(), summaries)
}

/// `kind object payload` lines for the facts of `kind`.
fn fact_lines(facts: &[AnalysisFact], kind: &str) -> Vec<String> {
    let mut lines: Vec<String> = facts
        .iter()
        .filter(|f| f.kind.as_str() == kind)
        .map(|f| {
            let object = f.object_id.as_ref().map_or("-".to_string(), |o| o.as_str().to_string());
            format!("{object} {}", f.payload)
        })
        .collect();
    lines.sort();
    lines
}

// ---------------------------------------------------------------------
// ELF-D04: AArch64 relocation numbers.

#[test]
fn aarch64_jump_slot_named() {
    for (path, bytes) in [
        ("sections", synth::aarch64_shared_object()),
        ("segments", synth::aarch64_nosections()),
    ] {
        let image = load_bytes(Some(path.into()), bytes).expect("loads");
        let relocations: Vec<_> = image
            .relocations
            .iter()
            .map(|r| (r.offset, r.kind.as_str(), r.symbol.as_ref().map(|s| s.name.as_str())))
            .collect();
        assert_eq!(
            relocations,
            vec![(synth::AARCH64_PUTS_GOT, "jump_slot", Some("puts"))],
            "{path} path: R_AARCH64_JUMP_SLOT must resolve as jump_slot"
        );
    }
}

// ---------------------------------------------------------------------
// ELF-D05: a nameless dynamic symbol must not shift the index map.

#[test]
fn dynsym_index_stable_with_empty_names() {
    for (path, fixture) in [
        ("sections", synth::shared_object as fn() -> Vec<u8>),
        ("segments", synth::elf_nosections),
    ] {
        let mut bytes = fixture();
        // dynsym[1] (exported_func) becomes a nameless STT_SECTION symbol, as
        // linkers emit for section symbols in .dynsym. The jump-slot
        // relocation still names dynsym[2] = malloc.
        let entry = dynsym_entry(&bytes, 1);
        put_u32(&mut bytes, entry, 0);
        bytes[entry + 4] = 0x03; // STB_LOCAL | STT_SECTION

        let image = load_bytes(Some(path.into()), bytes).expect("loads");
        let named: Vec<_> = image
            .relocations
            .iter()
            .map(|r| (r.kind.as_str(), r.symbol.as_ref().map(|s| s.name.as_str())))
            .collect();
        assert_eq!(
            named,
            vec![("jump_slot", Some("malloc"))],
            "{path} path: relocation for dynsym[2] must name dynsym[2]"
        );
    }
}

// ---------------------------------------------------------------------
// ELF-D06: non-alloc sections (address 0 in a PIE) are not image content.

#[test]
fn non_alloc_sections_skipped() {
    let (_image, facts, _) = analyze(synth::aarch64_shared_object());

    let non_alloc: Vec<_> = fact_lines(&facts, "byte_class")
        .into_iter()
        .filter(|line| {
            [".symtab ", ".strtab ", ".shstrtab "]
                .iter()
                .any(|name| line.starts_with(&format!("section:{name}")))
        })
        .collect();
    assert!(
        non_alloc.is_empty(),
        "non-alloc sections classified as image bytes: {non_alloc:?}"
    );

    // Strings come only from alloc sections: .dynstr (0x148..) and .rodata.
    let strings = fact_lines(&facts, "string");
    let below_first_alloc: Vec<_> = facts
        .iter()
        .filter(|f| f.kind.as_str() == "string")
        .filter_map(|f| f.object_id.as_ref())
        .filter(|o| u64::from_str_radix(o.key().trim_start_matches("0x"), 16).unwrap() < 0x148)
        .collect();
    assert!(below_first_alloc.is_empty(), "strings read at fake addresses: {strings:?}");
    assert!(strings.iter().any(|line| line.starts_with("string:0x2f8 ")), "{strings:?}");

    // The x86_64 fixture's non-alloc `.shstrtab` lies inside its PT_LOAD
    // with address == offset: section names are not image strings.
    let (image, facts, _) = analyze(synth::shared_object());
    let shstrtab = image
        .sections
        .iter()
        .find(|s| s.name == ".shstrtab")
        .expect("fixture .shstrtab");
    let range = shstrtab.address..shstrtab.address + shstrtab.size;
    let from_shstrtab: Vec<_> = facts
        .iter()
        .filter(|f| f.kind.as_str() == "string")
        .filter_map(|f| f.object_id.as_ref())
        .filter(|o| range.contains(&u64::from_str_radix(o.key().trim_start_matches("0x"), 16).unwrap()))
        .map(|o| o.as_str().to_string())
        .collect();
    assert!(from_shstrtab.is_empty(), "section names harvested as strings: {from_shstrtab:?}");
}

// ---------------------------------------------------------------------
// ELF-D07: the decoder follows e_machine through ingest and analysis.

#[test]
fn aarch64_harvest_uses_arm64_decoder() {
    // Control: the x86_64 fixture still decodes as x86_64 (call to the
    // helper at 0xf7; the bound is the symbol's 15 bytes, which take in
    // the padding after the `ret`).
    let (_image, facts, _) = analyze(synth::shared_object());
    let xrefs = fact_lines(&facts, "xref");
    assert!(
        xrefs.contains(&"instruction:0xec call|to=function:0xf7".to_string()),
        "x86_64 call xref: {xrefs:?}"
    );
    assert!(
        fact_lines(&facts, "function_bound")
            .iter()
            .any(|line| line == "function:0xe8 0xe8-0xf7|stop=extent"),
        "x86_64 bound"
    );

    // Real aarch64 compiler output: the references and bounds objdump
    // shows, all on 4-byte instructions.
    let (image, facts, _) = analyze(synth::aarch64_shared_object());
    assert_eq!(image.architecture, damsel_core::Architecture::Arm64);
    let xrefs = fact_lines(&facts, "xref");
    // (`adr` yields a page reference, which this pass does not store.)
    assert_eq!(
        xrefs,
        vec![
            "instruction:0x10320 branch|to=function:0x10330".to_string(), // b.lt
            "instruction:0x1032c call|to=function:0x10380".to_string(),   // bl puts@plt
            "instruction:0x10350 call|to=function:0x10380".to_string(),   // bl puts@plt
        ]
    );
    assert_eq!(
        fact_lines(&facts, "function_bound"),
        vec![
            "function:0x10304 0x10304-0x10340|stop=return".to_string(),
            "function:0x10340 0x10340-0x10360|stop=return".to_string(),
        ]
    );
}

// ---------------------------------------------------------------------
// ELF-D10: a corrupt dynamic symbol count is bounded by the symbol table
// and reported, not turned into junk symbols.

#[test]
fn symbol_count_bounded_by_table() {
    let mut bytes = synth::elf_nosections();
    // Eight rodata bytes inside PT_LOAD become a DT_HASH header with a
    // corrupt nchain; DT_PLTREL (ignored by the walker) becomes DT_HASH.
    let hash = bytes
        .windows(5)
        .position(|w| w == b"hello")
        .expect("fixture rodata");
    put_u32(&mut bytes, hash, 0); // nbucket
    put_u32(&mut bytes, hash + 4, u32::MAX); // nchain
    let entry = dynamic_entry(&bytes, DT_PLTREL);
    put_u64(&mut bytes, entry, DT_HASH);
    put_u64(&mut bytes, entry + 8, hash as u64);

    let image = load_bytes(Some("corrupt-count".into()), bytes.clone()).expect("loads");
    let mut names: Vec<_> = image
        .symbols
        .iter()
        .filter(|s| s.dynamic)
        .map(|s| s.name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(names, vec!["exported_func", "malloc"], "only the real dynamic symbols");

    let (_image, facts, _) = analyze(bytes);
    let notes = fact_lines(&facts, "project_note");
    assert!(
        notes
            .iter()
            .any(|line| line.starts_with("- load_problem|dynsym_count|declared=4294967295|")),
        "the clamped count must be recorded: {notes:?}"
    );
}

// ---------------------------------------------------------------------
// ELF-D11: skipped FDEs are counted; a `z` CIE without `R` is absptr.

#[test]
fn fde_skips_are_counted() {
    // Control: both FDEs of the builder become seeds.
    let (_image, facts, _) = analyze(synth::aarch64_shared_object());
    let eh_seeds: Vec<_> = fact_lines(&facts, "seed")
        .into_iter()
        .filter(|line| line.contains(" eh_frame|"))
        .collect();
    assert_eq!(
        eh_seeds,
        vec![
            "function:0x10304 eh_frame|0x10304-0x10340".to_string(),
            "function:0x10340 eh_frame|0x10340-0x10360".to_string(),
        ]
    );

    // The CIE now declares DW_EH_PE_datarel | DW_EH_PE_sdata4, which the
    // parser does not decode: both FDEs are skipped, and the caller sees it.
    let mut bytes = synth::aarch64_shared_object();
    let augmentation = bytes
        .windows(3)
        .position(|w| w == b"zR\0")
        .expect("CIE augmentation");
    // "zR\0", code alignment, data alignment, return register, data length.
    bytes[augmentation + 7] = 0x3b;
    let (_image, facts, _) = analyze(bytes);
    assert!(
        !fact_lines(&facts, "seed").iter().any(|line| line.contains(" eh_frame|")),
        "no FDE is decodable"
    );
    let notes = fact_lines(&facts, "project_note");
    assert!(
        notes.contains(&"- load_problem|eh_frame_fdes_skipped|count=2".to_string()),
        "skipped FDEs must be recorded: {notes:?}"
    );
}

#[test]
fn cie_without_r_uses_absptr() {
    // Version-1 CIE, augmentation "z" with no `R`: FDE pointers are
    // DW_EH_PE_absptr (8 bytes on ELF64), the DWARF default.
    let mut cie = Vec::new();
    cie.extend(0u32.to_le_bytes()); // CIE id
    cie.push(1); // version
    cie.extend(b"z\0");
    cie.push(4); // code alignment
    cie.push(0x78); // data alignment -8
    cie.push(30); // return address register
    cie.push(0); // augmentation data length
    cie.resize(16, 0); // DW_CFA_nop padding

    let mut data = Vec::new();
    data.extend((cie.len() as u32).to_le_bytes());
    data.extend(&cie);
    let cie_pointer = (data.len() + 4) as u32;
    let mut fde = Vec::new();
    fde.extend(cie_pointer.to_le_bytes());
    fde.extend(0x40_1000u64.to_le_bytes()); // pc_begin
    fde.extend(0x40u64.to_le_bytes()); // pc_range
    fde.push(0); // augmentation data length
    fde.resize(fde.len().next_multiple_of(4), 0);
    data.extend((fde.len() as u32).to_le_bytes());
    data.extend(&fde);
    data.extend(0u32.to_le_bytes());

    assert_eq!(
        parse_eh_frame(&data, 0x60_0000),
        vec![FdeEntry {
            start: 0x40_1000,
            end: 0x40_1040
        }]
    );
}

// ---------------------------------------------------------------------
// ELF-D12: function seeding rule for STT_NOTYPE symbols.
//
// Segment-only path: no section tells code from data, and an executable
// PT_LOAD often also maps headers and read-only data, so a NOTYPE dynamic
// symbol is not a seed. Section path: a NOTYPE symbol inside an executable
// section is a seed (hand-written assembly exports in stripped binaries),
// except toolchain marker symbols such as the AArch64 mapping symbols `$x`
// and `$d`, which label positions, not functions.

#[test]
fn notype_seeding_rule_per_path() {
    let seeds_at = |facts: &[AnalysisFact], address: u64| -> Vec<String> {
        let key = format!("{address:#x}");
        facts
            .iter()
            .filter(|f| f.kind.as_str() == "seed")
            .filter(|f| f.object_id.as_ref().is_some_and(|o| o.key() == key))
            .map(|f| f.payload.clone())
            .collect()
    };
    let notype_export = |fixture: fn() -> Vec<u8>| {
        let mut bytes = fixture();
        let entry = dynsym_entry(&bytes, 1); // exported_func
        bytes[entry + 4] = 0x10; // STB_GLOBAL | STT_NOTYPE
        let address = u64_at(&bytes, entry + 8);
        (bytes, address)
    };

    let (bytes, address) = notype_export(synth::elf_nosections);
    let (_, facts, _) = analyze(bytes);
    assert_eq!(seeds_at(&facts, address), Vec::<String>::new(), "segment path");

    let (bytes, address) = notype_export(synth::shared_object);
    let (_, facts, _) = analyze(bytes);
    assert_eq!(
        seeds_at(&facts, address),
        vec!["symbol_table|name=exported_func|size=15".to_string()],
        "section path"
    );

    let (_, facts, summaries) = analyze(synth::aarch64_shared_object());
    let symbol_seeds: Vec<_> = seeds_at(&facts, synth::AARCH64_EXPORTED_FUNC)
        .into_iter()
        .filter(|payload| payload.starts_with("symbol_table|"))
        .collect();
    assert_eq!(
        symbol_seeds,
        vec!["symbol_table|name=exported_func|size=60".to_string()],
        "mapping symbol `$x` must not seed"
    );
    let name = summaries
        .iter()
        .find(|f| f.address == synth::AARCH64_EXPORTED_FUNC)
        .and_then(|f| f.name.clone());
    assert_eq!(name.as_deref(), Some("exported_func"));
}

// ---------------------------------------------------------------------
// ELF-D07 (with the fix): the decoder entry point every ELF consumer
// shares. Not red on main: `ElfImage::decode` is new.

#[test]
fn elf_image_decode_follows_e_machine() {
    let mnemonics = |bytes: Vec<u8>, address: u64, len: usize| -> Vec<String> {
        let image = load_bytes(None, bytes).expect("loads");
        let code = image.read_at_vaddr(address, len).expect("code bytes");
        image
            .decode(code, address)
            .expect("decodes")
            .iter()
            .map(|i| i.mnemonic.to_string())
            .collect()
    };
    assert_eq!(
        mnemonics(synth::aarch64_shared_object(), synth::AARCH64_EXPORTED_FUNC, 60),
        [
            "stp", "add", "str", "mov", "add", "add", "cmp", "b.lt", "nop", "adr", "bl", "mov",
            "ldr", "ldp", "ret"
        ]
    );
    assert_eq!(
        mnemonics(synth::shared_object(), 0xe8, 11),
        ["push", "mov", "call", "pop", "ret"]
    );
}

/// Pin (passes on main): a machine other than x86_64 and aarch64 is a
/// typed load error, never a silent default.
#[test]
fn unsupported_machine_is_typed_error() {
    let mut bytes = synth::shared_object();
    bytes[0x12..0x14].copy_from_slice(&243u16.to_le_bytes()); // EM_RISCV
    let error = load_bytes(None, bytes).expect_err("EM_RISCV must be refused");
    assert!(
        matches!(&error, damsel_elf::ElfError::UnsupportedLayout(m) if m.contains("243")),
        "got {error:?}"
    );
}
