//! An ELF relocatable object (ET_REL, the output of `cc -c`) read through
//! the public loader and the passes of `damsel analyze`. The fixtures are
//! real compiler output of `fixtures/src/elf-object.c` (commands in
//! `fixtures/README.md`): `h` calls `f`, defined in the file, and `ext`,
//! defined elsewhere; `f` reads the global `g`.
//!
//! The loader lays the allocated sections out one after another from
//! 0x1000, as a linker would, gives each undefined symbol that a
//! relocation names a slot after them, and applies the call, branch and
//! PC-relative relocations to the bytes that the analysis reads.

use damsel_core::Reference;
use damsel_elf::{ElfImage, elf_content_identity, load};
use damsel_project::{AnalysisFact, Create, FunctionSummary, ProjectStore, open_store};
use std::path::PathBuf;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(name)
}

fn meta() -> damsel_project::AnalysisProjectMeta {
    damsel_project::AnalysisProjectMeta {
        project_id: damsel_project::ProjectId::new("00000000-elf-object-file-0000000001"),
        name: "elf-object-file".to_string(),
        analyzer_version: "0.1.0".to_string(),
    }
}

/// The `damsel analyze` pipeline for ELF: load, ingest, seed from the
/// stored function summaries, harvest xrefs and bounds, harvest strings.
fn analyze(name: &str) -> (ElfImage, Vec<AnalysisFact>, Vec<FunctionSummary>) {
    let image = load(fixture(name)).expect("loads");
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

/// `object payload` of the facts of `kind`, sorted.
fn fact_lines(facts: &[AnalysisFact], kind: &str) -> Vec<String> {
    let mut lines: Vec<String> = facts
        .iter()
        .filter(|f| f.kind.as_str() == kind)
        .map(|f| {
            let object = f
                .object_id
                .as_ref()
                .map_or("-".to_string(), |o| o.as_str().to_string());
            format!("{object} {}", f.payload)
        })
        .collect();
    lines.sort();
    lines
}

fn section_address(image: &ElfImage, name: &str) -> u64 {
    image
        .sections
        .iter()
        .find(|section| section.name == name)
        .unwrap_or_else(|| panic!("section {name}"))
        .address
}

fn symbol_address(image: &ElfImage, name: &str) -> u64 {
    image
        .symbols
        .iter()
        .find(|symbol| symbol.name == name && symbol.defined)
        .unwrap_or_else(|| panic!("defined symbol {name}"))
        .address
}

/// The targets of the direct calls in `code` decoded at `address`.
fn call_targets(image: &ElfImage, code: &[u8], address: u64) -> Vec<u64> {
    image
        .decode(code, address)
        .expect("decodes")
        .iter()
        .flat_map(|instruction| instruction.references.iter())
        .filter_map(|reference| match reference {
            Reference::Call { target } => Some(*target),
            _ => None,
        })
        .collect()
}

/// `bytes` with `value` written little-endian at `at`.
fn patched(bytes: &[u8], at: usize, value: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    out[at..at + value.len()].copy_from_slice(value);
    out
}

// ---------------------------------------------------------------------
// x86_64: `gcc -O1 -fPIE -fcf-protection=full -c`.

/// The x86_64 fixture's `.text` as `objdump -d` shows it: `f` at 0x0
/// (13 bytes) and `h` at 0xd (36 bytes). Relocation fields are zero:
/// R_X86_64_PC32 `g-4` at 0x8, R_X86_64_PLT32 `f-4` at 0x1a and
/// R_X86_64_PLT32 `ext-4` at 0x23.
const X86_64_TEXT: [u8; 0x31] = [
    0xf3, 0x0f, 0x1e, 0xfa, // f: endbr64
    0x89, 0xf8, // mov eax, edi
    0x03, 0x05, 0x00, 0x00, 0x00, 0x00, // add eax, [rip + g]
    0xc3, // ret
    0xf3, 0x0f, 0x1e, 0xfa, // h: endbr64
    0x55, // push rbp
    0x53, // push rbx
    0x48, 0x83, 0xec, 0x08, // sub rsp, 8
    0x89, 0xfb, // mov ebx, edi
    0xe8, 0x00, 0x00, 0x00, 0x00, // call f
    0x89, 0xc5, // mov ebp, eax
    0x89, 0xdf, // mov edi, ebx
    0xe8, 0x00, 0x00, 0x00, 0x00, // call ext
    0x8d, 0x04, 0x68, // lea eax, [rax + rbp*2]
    0x48, 0x83, 0xc4, 0x08, // add rsp, 8
    0x5b, // pop rbx
    0x5d, // pop rbp
    0xc3, // ret
];

/// Where the x86_64 fixture's sections go: `.text` (align 1, 0x31
/// bytes) at 0x1000, `.data` (align 4) at 0x1034, `.note.gnu.property`
/// (align 8, 0x20 bytes) at 0x1038, `.eh_frame` (align 8, 0x58 bytes) at
/// 0x1058; the external slot of `ext` follows at 0x10b0.
const X86_64_F: u64 = 0x1000;
const X86_64_H: u64 = 0x100d;
const X86_64_G: u64 = 0x1034;
const X86_64_EXT: u64 = 0x10b0;

#[test]
fn x86_64_object_sections_and_symbols_are_laid_out_from_0x1000() {
    let image = load(fixture("elf-object-x86_64.o")).expect("loads");
    assert_eq!(section_address(&image, ".text"), 0x1000);
    assert_eq!(section_address(&image, ".data"), 0x1034);
    assert_eq!(section_address(&image, ".note.gnu.property"), 0x1038);
    assert_eq!(section_address(&image, ".eh_frame"), 0x1058);
    // A section that is not part of the image has no address.
    assert_eq!(section_address(&image, ".comment"), 0);
    assert_eq!(symbol_address(&image, "f"), X86_64_F);
    assert_eq!(symbol_address(&image, "h"), X86_64_H);
    assert_eq!(symbol_address(&image, "g"), X86_64_G);
}

#[test]
fn x86_64_object_functions_are_facts() {
    let (_, facts, summaries) = analyze("elf-object-x86_64.o");
    let functions: Vec<(u64, Option<&str>)> = summaries
        .iter()
        .map(|summary| (summary.address, summary.name.as_deref()))
        .collect();
    // `.eh_frame` (relocated) describes the same two functions: no
    // other function start is seeded.
    assert_eq!(
        functions,
        vec![(X86_64_F, Some("f")), (X86_64_H, Some("h"))],
        "{:#?}",
        fact_lines(&facts, "seed")
    );
    assert_eq!(
        fact_lines(&facts, "function_bound"),
        vec![
            "function:0x1000 0x1000-0x100d|stop=return".to_string(),
            "function:0x100d 0x100d-0x1031|stop=return".to_string(),
        ]
    );
    // `h` calls `f` and the external slot of `ext`, never the
    // instruction after a call.
    let calls: Vec<String> = fact_lines(&facts, "xref")
        .into_iter()
        .filter(|line| line.contains(" call|"))
        .collect();
    assert_eq!(
        calls,
        vec![
            "instruction:0x1019 call|to=function:0x1000".to_string(),
            "instruction:0x1022 call|to=function:0x10b0".to_string(),
        ]
    );
    // `ext` is an import of the object file, at its slot.
    assert_eq!(
        fact_lines(&facts, "import"),
        vec!["import:ext dylib=<external>|lazy=0|weak=0|address=0x10b0".to_string()]
    );
}

#[test]
fn x86_64_object_bytes_read_back_with_relocations_applied() {
    let file = std::fs::read(fixture("elf-object-x86_64.o")).expect("fixture");
    let image = load(fixture("elf-object-x86_64.o")).expect("loads");
    // The file's `.text` (at file offset 0x40) is what objdump shows.
    assert_eq!(&file[0x40..0x71], &X86_64_TEXT[..]);

    // `f`: the bytes objdump shows, except the R_X86_64_PC32 field of
    // `g - 4` at 0x8, which holds g - 4 - 0x1008 = 0x28.
    let f = image.read_at_vaddr(X86_64_F, 13).expect("bytes of f");
    let pc32 = (X86_64_G as i64 - 4 - 0x1008) as i32;
    assert_eq!(f, patched(&X86_64_TEXT[..13], 8, &pc32.to_le_bytes()));

    // `h`: the bytes objdump shows, except the two R_X86_64_PLT32
    // fields: `f - 4` at 0x1a and `ext - 4` at 0x23.
    let h = image.read_at_vaddr(X86_64_H, 36).expect("bytes of h");
    let to_f = (X86_64_F as i64 - 4 - 0x101a) as i32;
    let to_ext = (X86_64_EXT as i64 - 4 - 0x1023) as i32;
    let expected = patched(&X86_64_TEXT[13..], 0x1a - 13, &to_f.to_le_bytes());
    let expected = patched(&expected, 0x23 - 13, &to_ext.to_le_bytes());
    assert_eq!(h, expected);
    assert_eq!(
        call_targets(&image, h, X86_64_H),
        vec![X86_64_F, X86_64_EXT]
    );

    // The external slot holds no bytes and is in no section.
    assert_eq!(image.read_at_vaddr(X86_64_EXT, 1), None);
    assert!(
        !image
            .sections
            .iter()
            .any(|s| s.address <= X86_64_EXT && X86_64_EXT < s.address + s.size)
    );

    // The file itself is untouched: its identity is that of the file.
    assert_eq!(image.slice_bytes(), file.as_slice());
    assert_eq!(
        elf_content_identity(&image),
        damsel_project::content_identity(&file)
    );
}

/// A call whose relocation the loader does not apply keeps the placeholder
/// field, which points at the next instruction; the call then has no
/// target at all, so nothing names that instruction as its callee.
#[test]
fn x86_64_object_call_with_an_unapplied_relocation_has_no_target() {
    let mut bytes = std::fs::read(fixture("elf-object-x86_64.o")).expect("fixture");
    // `.rela.text` is at file offset 0x1e0; its third entry is the
    // R_X86_64_PLT32 of `ext - 4` at 0x23. Type 26 (R_X86_64_GOTPC32) is
    // one the loader does not apply.
    let r_type = 0x1e0 + 2 * 24 + 8;
    assert_eq!(bytes[r_type..r_type + 4], 4u32.to_le_bytes());
    bytes[r_type..r_type + 4].copy_from_slice(&26u32.to_le_bytes());
    let image = damsel_elf::load_bytes(Some("unapplied.o".into()), bytes).expect("loads");

    let h = image.read_at_vaddr(X86_64_H, 36).expect("bytes of h");
    assert_eq!(h[0x23 - 13..0x27 - 13], [0, 0, 0, 0]);
    assert_eq!(call_targets(&image, h, X86_64_H), vec![X86_64_F]);
    assert!(
        image
            .problems
            .contains(&"relocations_unapplied|count=1".to_string()),
        "{:?}",
        image.problems
    );
}

// ---------------------------------------------------------------------
// arm64: `clang --target=aarch64-linux-gnu -O1 -fPIE -c`.

/// Where the arm64 fixture's sections go: `.text` (align 4, 0x40 bytes)
/// at 0x1000, `.data` at 0x1040, `.eh_frame` (align 8, 0x58 bytes) at
/// 0x1048; the external slot of `ext` follows at 0x10a0.
const ARM64_F: u64 = 0x1000;
const ARM64_H: u64 = 0x1010;
const ARM64_EXT: u64 = 0x10a0;

#[test]
fn arm64_object_functions_and_calls() {
    let (image, facts, summaries) = analyze("elf-object-arm64.o");
    assert_eq!(section_address(&image, ".text"), 0x1000);
    assert_eq!(section_address(&image, ".data"), 0x1040);
    assert_eq!(section_address(&image, ".eh_frame"), 0x1048);
    let functions: Vec<(u64, Option<&str>)> = summaries
        .iter()
        .map(|summary| (summary.address, summary.name.as_deref()))
        .collect();
    assert_eq!(
        functions,
        vec![(ARM64_F, Some("f")), (ARM64_H, Some("h"))],
        "{:#?}",
        fact_lines(&facts, "seed")
    );

    // R_AARCH64_CALL26: `bl f` at 0x1020 and `bl ext` at 0x102c.
    let h = image.read_at_vaddr(ARM64_H, 0x30).expect("bytes of h");
    assert_eq!(call_targets(&image, h, ARM64_H), vec![ARM64_F, ARM64_EXT]);
    assert_eq!(
        fact_lines(&facts, "import"),
        vec!["import:ext dylib=<external>|lazy=0|weak=0|address=0x10a0".to_string()]
    );

    // `adrp x8, g` / `ldr w8, [x8, :lo12:g]` keep their page and offset
    // relocations unapplied: a reference read from those fields would
    // name `f`'s own page, so the instructions carry none.
    let f = image.read_at_vaddr(ARM64_F, 8).expect("bytes of f");
    let instructions = image.decode(f, ARM64_F).expect("decodes");
    let references: Vec<&Reference> = instructions
        .iter()
        .flat_map(|instruction| instruction.references.iter())
        .filter(|reference| matches!(reference, Reference::Page { .. } | Reference::Data { .. }))
        .collect();
    assert_eq!(instructions.len(), 2, "{instructions:?}");
    assert!(references.is_empty(), "{references:?}");
}

// ---------------------------------------------------------------------
// Crafted variants of the x86_64 fixture. Its `.symtab` is at file
// offset 0x120 (24-byte entries: name, info, other, shndx, value, size)
// and its `.rela.text` at 0x1e0 (24-byte entries: offset, info, addend).

const SYMTAB: usize = 0x120;
const RELA_TEXT: usize = 0x1e0;
const SHN_ABS: u16 = 0xfff1;

fn x86_64_fixture() -> Vec<u8> {
    std::fs::read(fixture("elf-object-x86_64.o")).expect("fixture")
}

fn load_crafted(bytes: Vec<u8>) -> ElfImage {
    damsel_elf::load_bytes(Some("crafted.o".into()), bytes).expect("loads")
}

/// The call targets of `h`.
fn h_call_targets(image: &ElfImage) -> Vec<u64> {
    let h = image.read_at_vaddr(X86_64_H, 36).expect("bytes of h");
    call_targets(image, h, X86_64_H)
}

/// An absolute symbol's value is not an address of the layout: it is no
/// function, it names no call target, and a relocation against it is not
/// applied.
#[test]
fn absolute_symbol_is_not_a_place_in_the_layout() {
    let mut bytes = x86_64_fixture();
    // Symbol 1 (`elf-object.c`, STT_FILE, SHN_ABS, before `f` in the
    // table) becomes an untyped absolute symbol whose value is the
    // address `f` is laid out at.
    let symbol = SYMTAB + 24;
    assert_eq!(bytes[symbol + 6..symbol + 8], SHN_ABS.to_le_bytes());
    bytes[symbol + 4] = 0; // STB_LOCAL, STT_NOTYPE
    bytes[symbol + 8..symbol + 16].copy_from_slice(&X86_64_F.to_le_bytes());
    // The call to `ext` is made a call to that symbol.
    let info = RELA_TEXT + 2 * 24 + 8;
    bytes[info + 4..info + 8].copy_from_slice(&1u32.to_le_bytes());
    let image = load_crafted(bytes);

    let absolute = image
        .symbols
        .iter()
        .find(|symbol| symbol.name == "elf-object.c")
        .expect("the symbol is listed");
    assert!(!absolute.is_text, "{absolute:?}");
    assert_eq!(image.target_names().name_at(X86_64_F), Some("f"));
    // Only the call to `f` has a target.
    assert_eq!(h_call_targets(&image), vec![X86_64_F]);
    assert!(
        image
            .problems
            .contains(&"relocations_unapplied|count=1".to_string()),
        "{:?}",
        image.problems
    );
}

/// A relocation field that runs past the end of its section is counted
/// as not applied for the part inside the section.
#[test]
fn field_that_crosses_the_section_end_is_unapplied() {
    let mut bytes = x86_64_fixture();
    // The third entry becomes an R_X86_64_64 (8 bytes) three bytes
    // before the end of `.text`.
    let entry = RELA_TEXT + 2 * 24;
    bytes[entry..entry + 8].copy_from_slice(&0x2eu64.to_le_bytes());
    bytes[entry + 8..entry + 12].copy_from_slice(&1u32.to_le_bytes());
    let image = load_crafted(bytes);
    assert!(
        image
            .problems
            .contains(&"relocations_unapplied|count=1".to_string()),
        "{:?}",
        image.problems
    );
}

/// The section header table of `bytes` moved to the end of the file,
/// followed by `extra` more headers.
fn with_more_sections(bytes: &[u8], extra: &[[u8; 64]]) -> Vec<u8> {
    let shoff = u64::from_le_bytes(bytes[0x28..0x30].try_into().unwrap()) as usize;
    let shnum = u16::from_le_bytes(bytes[0x3c..0x3e].try_into().unwrap()) as usize;
    let mut out = bytes.to_vec();
    let new_shoff = out.len();
    out.extend_from_slice(&bytes[shoff..shoff + shnum * 64]);
    for header in extra {
        out.extend_from_slice(header);
    }
    out[0x28..0x30].copy_from_slice(&(new_shoff as u64).to_le_bytes());
    out[0x3c..0x3e].copy_from_slice(&((shnum + extra.len()) as u16).to_le_bytes());
    out
}

/// Many relocation sections can name the same entries. The loader reads
/// a bounded number of entries; past that it applies nothing, says so,
/// and no instruction keeps a target read from a placeholder.
#[test]
fn relocation_sections_that_share_entries_are_bounded() {
    let bytes = x86_64_fixture();
    let shoff = u64::from_le_bytes(bytes[0x28..0x30].try_into().unwrap()) as usize;
    // Section 2 is `.rela.text`.
    // The copies also take in the two entries of `.rela.eh_frame`, which
    // follow in the file: five entries for each 64-byte header.
    let mut rela_text: [u8; 64] = bytes[shoff + 2 * 64..shoff + 3 * 64].try_into().unwrap();
    rela_text[0x20..0x28].copy_from_slice(&0x78u64.to_le_bytes());
    let crafted = with_more_sections(&bytes, &vec![rela_text; 4000]);
    assert!(crafted.len() < 300 * 1024);
    let image = load_crafted(crafted);
    assert!(
        image
            .problems
            .iter()
            .any(|problem| problem.starts_with("relocations_over_budget|")),
        "{:?}",
        image.problems
    );
    assert_eq!(h_call_targets(&image), Vec::<u64>::new());
    // The bytes are the file's: nothing was written.
    let h = image.read_at_vaddr(X86_64_H, 36).expect("bytes of h");
    assert_eq!(h, &X86_64_TEXT[13..]);
}

/// Two laid-out sections over the same file bytes: a relocation of one
/// would change the other, so none is applied.
#[test]
fn sections_that_share_file_bytes_are_not_relocated() {
    let mut bytes = x86_64_fixture();
    let shoff = u64::from_le_bytes(bytes[0x28..0x30].try_into().unwrap()) as usize;
    // `.data` (section 3) is moved onto the first bytes of `.text`.
    let data = shoff + 3 * 64;
    bytes[data + 0x18..data + 0x20].copy_from_slice(&0x48u64.to_le_bytes());
    let image = load_crafted(bytes);
    assert!(
        image
            .problems
            .contains(&"object_sections_share_bytes".to_string()),
        "{:?}",
        image.problems
    );
    assert_eq!(h_call_targets(&image), Vec::<u64>::new());
}
