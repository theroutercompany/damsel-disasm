//! Malformed ELF64 input must yield a typed error or a bounded result,
//! never a panic or an abort. Each input is a synthetic fixture with
//! file fields patched, fed to the public loader or parser.

mod support;

use damsel_elf::{ElfError, FdeEntry, load_bytes, parse_eh_frame};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use support::synth;

// ---------------------------------------------------------------------
// Allocation probe: records the largest single allocation per thread, so
// a test can show that no allocation is sized by an unbounded file count
// without making that allocation abort the test process.

struct LargestAllocation;

thread_local! {
    static LARGEST: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for LargestAllocation {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = LARGEST.try_with(|largest| largest.set(largest.get().max(layout.size())));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: LargestAllocation = LargestAllocation;

// ---------------------------------------------------------------------
// Byte patching helpers. Offsets follow the ELF64 little-endian layout.
// The synthetic fixtures map vaddr == file offset.

const E_PHOFF: usize = 0x20;
const E_PHNUM: usize = 0x38;
const PHDR_SIZE: usize = 56;
const P_OFFSET: usize = 8;
const P_VADDR: usize = 16;
const P_FILESZ: usize = 32;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_NOTE: u32 = 4;
const DT_STRTAB: u64 = 5;
const DT_SYMTAB: u64 = 6;
const DT_STRSZ: u64 = 10;
const DT_PLTREL: u64 = 20;
const DT_HASH: u64 = 4;
const SYM_SIZE: usize = 24;

fn u32_at(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap())
}

fn u64_at(bytes: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap())
}

fn put_u32(bytes: &mut [u8], off: usize, value: u32) {
    bytes[off..off + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], off: usize, value: u64) {
    bytes[off..off + 8].copy_from_slice(&value.to_le_bytes());
}

/// File offset of the first program header of type `p_type`.
fn phdr_of_type(bytes: &[u8], p_type: u32) -> usize {
    let phoff = u64_at(bytes, E_PHOFF) as usize;
    let phnum = u16::from_le_bytes([bytes[E_PHNUM], bytes[E_PHNUM + 1]]) as usize;
    (0..phnum)
        .map(|index| phoff + index * PHDR_SIZE)
        .find(|&phdr| u32_at(bytes, phdr) == p_type)
        .unwrap_or_else(|| panic!("fixture has no program header of type {p_type}"))
}

/// File offset of the first `PT_DYNAMIC` entry with `tag` (value at +8).
fn dynamic_entry(bytes: &[u8], tag: u64) -> usize {
    let dynamic = phdr_of_type(bytes, PT_DYNAMIC);
    let start = u64_at(bytes, dynamic + P_OFFSET) as usize;
    let end = start + u64_at(bytes, dynamic + P_FILESZ) as usize;
    (start..end)
        .step_by(16)
        .find(|&entry| u64_at(bytes, entry) == tag)
        .unwrap_or_else(|| panic!("fixture has no dynamic tag {tag}"))
}

fn dynamic_value(bytes: &[u8], tag: u64) -> u64 {
    u64_at(bytes, dynamic_entry(bytes, tag) + 8)
}

// ---------------------------------------------------------------------
// ELF-D01: program-header offset sum.
//
// Red on the unfixed code in both profiles: debug panics on the overflowing
// `base + 56`; release wraps it past the bounds check and then indexes out
// of bounds.

#[test]
fn huge_phoff_is_error() {
    let mut bytes = synth::elf_nosections();
    put_u64(&mut bytes, E_PHOFF, 0xffff_ffff_ffff_fff0);

    let error = load_bytes(Some("huge-phoff".into()), bytes)
        .expect_err("program headers outside the file must be rejected");
    assert!(
        matches!(error, ElfError::Malformed(_)),
        "expected Malformed, got {error:?}"
    );
}

// ---------------------------------------------------------------------
// ELF-D02: the dynamic symbol count is file data and must be bounded by
// the entries the file holds before anything is allocated from it.
//
// The real abort needs a count near u32::MAX (about 96 GiB requested). The
// nchain test uses 2^20 instead: still wrong for a file of a few hundred
// bytes, survivable on the unfixed code (24 MiB), and caught by the
// allocation probe in both profiles.

#[test]
fn huge_nchain_is_bounded() {
    let mut bytes = synth::elf_nosections();
    // Reuse eight rodata bytes inside PT_LOAD as a DT_HASH header and
    // retag DT_PLTREL (which the walker ignores) as DT_HASH.
    let hash = bytes
        .windows(5)
        .position(|w| w == b"hello")
        .expect("fixture rodata");
    put_u32(&mut bytes, hash, 0); // nbucket
    put_u32(&mut bytes, hash + 4, 1 << 20); // nchain
    let entry = dynamic_entry(&bytes, DT_PLTREL);
    put_u64(&mut bytes, entry, DT_HASH);
    put_u64(&mut bytes, entry + 8, hash as u64);
    let file_len = bytes.len();

    LARGEST.with(|largest| largest.set(0));
    let image = load_bytes(Some("huge-nchain".into()), bytes).expect("loads");
    let largest = LARGEST.with(Cell::get);

    assert!(
        largest <= 64 * file_len,
        "largest allocation {largest} bytes for a {file_len}-byte file"
    );
    assert!(image.symbols.iter().any(|s| s.name == "exported_func"));
}

/// Layout heuristic `(DT_STRTAB - DT_SYMTAB) / 24` with DT_STRTAB mapped
/// above 2^63: the count overflows the allocation size computation. Red on
/// the unfixed code in both profiles (`capacity overflow` panic).
#[test]
fn huge_layout_symbol_count_is_bounded() {
    let mut bytes = synth::elf_nosections();
    let symtab = dynamic_value(&bytes, DT_SYMTAB);
    let dynstr = dynamic_value(&bytes, DT_STRTAB);
    let strsz = dynamic_value(&bytes, DT_STRSZ);
    // A second PT_LOAD (was PT_NOTE) maps .dynstr at a high address whose
    // distance from DT_SYMTAB is a multiple of the symbol size.
    let high = symtab + SYM_SIZE as u64 * (1u64 << 63).div_ceil(SYM_SIZE as u64);
    let note = phdr_of_type(&bytes, PT_NOTE);
    put_u32(&mut bytes, note, PT_LOAD);
    put_u64(&mut bytes, note + P_OFFSET, dynstr);
    put_u64(&mut bytes, note + P_VADDR, high);
    put_u64(&mut bytes, note + P_FILESZ, strsz);
    let entry = dynamic_entry(&bytes, DT_STRTAB);
    put_u64(&mut bytes, entry + 8, high);

    let image = load_bytes(Some("huge-layout".into()), bytes).expect("loads");
    assert!(image.symbols.iter().any(|s| s.name == "exported_func"));
}

// ---------------------------------------------------------------------
// ELF-D03: a sectionless data symbol must not become a function seed.

#[test]
fn sectionless_data_symbol_not_seeded() {
    use damsel_project::{Create, ProjectStore, open_store};

    // Control: the fixture's STT_FUNC export stays text on this path.
    let control = load_bytes(Some("func".into()), synth::elf_nosections()).unwrap();
    let func = control
        .symbols
        .iter()
        .find(|s| s.name == "exported_func")
        .unwrap();
    assert!(func.is_text, "STT_FUNC symbol must stay text");

    let mut bytes = synth::elf_nosections();
    let symtab = dynamic_value(&bytes, DT_SYMTAB) as usize;
    let st_info = symtab + SYM_SIZE + 4; // dynsym[1] = exported_func
    bytes[st_info] = 0x11; // STB_GLOBAL | STT_OBJECT

    let image = load_bytes(Some("data".into()), bytes).unwrap();
    let data = image
        .symbols
        .iter()
        .find(|s| s.name == "exported_func")
        .unwrap();
    assert!(data.defined);

    let dir = tempfile::tempdir().unwrap();
    let mut store = open_store(&dir.path().join("project.db"), Create::New, &meta()).unwrap();
    damsel_elf::ingest_elf_image(&mut store, &image, "0.1.0").unwrap();
    let data_key = format!("{:#x}", data.address);
    let seeded: Vec<_> = store
        .facts()
        .unwrap()
        .into_iter()
        .filter(|f| f.kind.as_str() == "seed")
        .filter(|f| f.object_id.as_ref().is_some_and(|o| o.key() == data_key))
        .map(|f| f.payload)
        .collect();
    assert!(
        seeded.is_empty(),
        "data object seeded as a function: {seeded:?}"
    );
}

fn meta() -> damsel_project::AnalysisProjectMeta {
    damsel_project::AnalysisProjectMeta {
        project_id: damsel_project::ProjectId::new("00000000-elf-malformed-00000000001"),
        name: "elf-malformed".to_string(),
        analyzer_version: "0.1.0".to_string(),
    }
}

// ---------------------------------------------------------------------
// ELF-D08: FDE address arithmetic and the CIE pointer encoding.

/// A zero-filled CIE (no augmentation) followed by one FDE whose fields
/// are pc-relative sdata4 `pc_begin` and udata4 `pc_range`.
fn frame_with_fde(pc_begin: i32, pc_range: u32) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend(12u32.to_le_bytes()); // CIE length
    data.extend(0u32.to_le_bytes()); // CIE id
    data.extend([0u8; 8]);
    data.extend(12u32.to_le_bytes()); // FDE length
    data.extend(20u32.to_le_bytes()); // CIE pointer: back to offset 0
    data.extend(pc_begin.to_le_bytes());
    data.extend(pc_range.to_le_bytes());
    data.extend(0u32.to_le_bytes()); // terminator
    data
}

/// Red on the unfixed code in both profiles: debug panics on the
/// overflowing sums; release wraps them and returns an FDE whose end
/// lies below its start, or whose start wrapped to a low address.
#[test]
fn fde_overflow_is_skipped() {
    // pc_begin + pc_range runs past the top of the address space.
    let data = frame_with_fde(0x100, 0x1_0000);
    assert_eq!(
        parse_eh_frame(&data, 0xffff_ffff_ffff_f000),
        Vec::<FdeEntry>::new()
    );

    // Section address + field offset runs past the top of the address space.
    let data = frame_with_fde(0x100, 0x10);
    assert_eq!(parse_eh_frame(&data, u64::MAX - 4), Vec::<FdeEntry>::new());
}

/// A pc-relative start that crosses 2^63 is a valid u64 address. Red on
/// the unfixed code in debug only (signed overflow panic); release wraps
/// to the same value.
#[test]
fn fde_pcrel_above_sign_bit_is_exact() {
    let data = frame_with_fde(0x7fff_ffff, 0x10);
    let section = 0x7fff_ffff_ffff_ff00u64;
    let start = section + 24 + 0x7fff_ffff; // FDE pc_begin field at offset 24
    assert_eq!(
        parse_eh_frame(&data, section),
        vec![FdeEntry {
            start,
            end: start + 0x10
        }]
    );
}

/// A version-1 CIE with augmentation "zR" and the given pointer encoding,
/// followed by one FDE with the given encoded `pc_begin`/`pc_range` bytes.
fn frame_with_encoding(encoding: u8, fields: &[u8]) -> Vec<u8> {
    let mut cie = Vec::new();
    cie.extend(0u32.to_le_bytes()); // CIE id
    cie.push(1); // version
    cie.extend(b"zR\0");
    cie.push(1); // code alignment (ULEB128)
    cie.push(0x78); // data alignment -8 (SLEB128)
    cie.push(16); // return address register
    cie.push(1); // augmentation data length
    cie.push(encoding);
    cie.resize(16, 0); // DW_CFA_nop padding

    let mut data = Vec::new();
    data.extend((cie.len() as u32).to_le_bytes());
    data.extend(&cie);
    let cie_pointer_field = data.len() + 4;
    let mut fde = Vec::new();
    fde.extend((cie_pointer_field as u32).to_le_bytes()); // back to offset 0
    fde.extend(fields);
    fde.push(0); // augmentation data length
    fde.resize(fde.len().next_multiple_of(4), 0);
    data.extend((fde.len() as u32).to_le_bytes());
    data.extend(&fde);
    data.extend(0u32.to_le_bytes()); // terminator
    data
}

/// Red on the unfixed code in both profiles: it reads the udata8 fields
/// as sdata4 pc-relative and returns no FDE.
#[test]
fn fde_uses_cie_pointer_encoding() {
    // DW_EH_PE_udata8, absolute.
    let mut fields = Vec::new();
    fields.extend(0x40_1000u64.to_le_bytes());
    fields.extend(0x40u64.to_le_bytes());
    let data = frame_with_encoding(0x04, &fields);
    assert_eq!(
        parse_eh_frame(&data, 0x60_0000),
        vec![FdeEntry {
            start: 0x40_1000,
            end: 0x40_1040
        }]
    );

    // DW_EH_PE_pcrel | DW_EH_PE_sdata4: what toolchains emit.
    let mut fields = Vec::new();
    fields.extend((-0x100i32).to_le_bytes());
    fields.extend(0x20u32.to_le_bytes());
    let data = frame_with_encoding(0x1b, &fields);
    let pc_begin_field = 0x60_0000 + 20 + 8; // CIE is 20 bytes; FDE header 8
    assert_eq!(
        parse_eh_frame(&data, 0x60_0000),
        vec![FdeEntry {
            start: pc_begin_field - 0x100,
            end: pc_begin_field - 0x100 + 0x20
        }]
    );
}

// ---------------------------------------------------------------------
// ELF-D09: PT_LOAD range sums and segment-bounded reads.

/// Red on the unfixed code in debug only: `p_vaddr + p_filesz` overflow
/// panics; release wraps and already returns `None`.
#[test]
fn pt_load_overflow_is_none() {
    let mut bytes = synth::elf_nosections();
    let load = phdr_of_type(&bytes, PT_LOAD);
    put_u64(&mut bytes, load + P_VADDR, u64::MAX - 0xff);

    let image = load_bytes(Some("pt-load-overflow".into()), bytes).expect("loads");
    assert_eq!(image.vaddr_to_offset(u64::MAX - 0x10), None);
    assert_eq!(image.read_at_vaddr(u64::MAX - 0x10, 4), None);
}

/// Red on the unfixed code in both profiles: the read runs past the
/// PT_LOAD's file size into the section header bytes that follow it.
#[test]
fn read_at_vaddr_stops_at_segment_end() {
    let bytes = synth::elf_nosections();
    let load = phdr_of_type(&bytes, PT_LOAD);
    let segment_end = u64_at(&bytes, load + P_FILESZ);
    assert!(
        (segment_end as usize) < bytes.len(),
        "fixture has bytes after PT_LOAD"
    );

    let image = load_bytes(Some("segment-end".into()), bytes).expect("loads");
    assert!(image.read_at_vaddr(segment_end - 8, 8).is_some());
    assert_eq!(image.read_at_vaddr(segment_end - 8, 16), None);
}
