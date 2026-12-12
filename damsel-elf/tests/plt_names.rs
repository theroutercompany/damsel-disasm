//! PLT entries of linked ELF64 images named from their imports. The
//! fixtures are real linker output of `fixtures/src/elf-plt.c` (commands
//! in `fixtures/README.md`): `plt_main` calls `printf`, `puts`, `abort`
//! and `exit` through the PLT. Each entry is matched to its import by the
//! GOT slot that its code jumps through and the `JUMP_SLOT` relocation of
//! that slot, not by its position.

use damsel_core::{DecodedInstruction, Reference, StubKind};
use damsel_elf::{ElfImage, load, load_bytes};
use std::path::PathBuf;

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(name)
}

/// The decoded instructions of `plt_main`, annotated as the CLI does.
fn plt_main(image: &ElfImage) -> Vec<DecodedInstruction> {
    let symbol = image
        .symbols
        .iter()
        .find(|s| s.name == "plt_main" && s.defined)
        .expect("plt_main");
    let size = usize::try_from(symbol.size).unwrap();
    let bytes = image.bytes_from_vaddr(symbol.address, size);
    assert_eq!(bytes.len(), size);
    let mut instructions = image.decode(bytes, symbol.address).expect("decodes");
    image.target_names().annotate(&mut instructions);
    instructions
}

/// `(call target, import name)` of each call of `plt_main` that carries
/// a stub reference.
fn named_calls(instructions: &[DecodedInstruction]) -> Vec<(u64, String)> {
    instructions
        .iter()
        .filter_map(|i| {
            let target = i.references.iter().find_map(|r| match r {
                Reference::Call { target } => Some(*target),
                _ => None,
            })?;
            let name = i.references.iter().find_map(|r| match r {
                Reference::Stub {
                    stub_address,
                    name: Some(name),
                    ..
                } if *stub_address == target => Some(name.clone()),
                _ => None,
            })?;
            Some((target, name))
        })
        .collect()
}

fn expect_calls(instructions: &[DecodedInstruction], want: &[(u64, &str)]) {
    let got = named_calls(instructions);
    let want: Vec<(u64, String)> = want.iter().map(|(a, n)| (*a, n.to_string())).collect();
    assert_eq!(got, want);
}

#[test]
fn x86_64_lazy_plt_calls_carry_the_import_name() {
    let image = load(fixture_path("elf-plt-x86_64")).unwrap();
    expect_calls(
        &plt_main(&image),
        &[
            (0x1490, "printf"),
            (0x14a0, "puts"),
            (0x14b0, "abort"),
            (0x14c0, "exit"),
        ],
    );
    // PLT0 jumps through GOT[2], which no relocation names.
    assert_eq!(image.target_names().name_at(0x1480), None);
    assert_eq!(image.target_names().name_at(0x14b0), Some("abort"));
}

#[test]
fn x86_64_ibt_plt_sec_calls_carry_the_import_name() {
    let image = load(fixture_path("elf-plt-x86_64-ibt")).unwrap();
    expect_calls(
        &plt_main(&image),
        &[
            (0x1560, "printf"),
            (0x1570, "puts"),
            (0x1580, "abort"),
            (0x1590, "exit"),
        ],
    );
    // The `.plt` entries of an IBT image (push; jmp PLT0) are not named:
    // nothing calls them and they name no slot.
    for address in [0x1510u64, 0x1520, 0x1530, 0x1540, 0x1550] {
        assert_eq!(image.target_names().name_at(address), None, "{address:#x}");
    }
}

#[test]
fn aarch64_plt_calls_carry_the_import_name() {
    let image = load(fixture_path("elf-plt-aarch64")).unwrap();
    expect_calls(
        &plt_main(&image),
        &[
            (0x104d0, "printf"),
            (0x104e0, "puts"),
            (0x104f0, "abort"),
            (0x10500, "exit"),
        ],
    );
    // PLT0 (32 bytes) is not an import.
    assert_eq!(image.target_names().name_at(0x104b0), None);
}

/// Swapping two relocation records changes the order of `.rela.plt` but
/// not what each slot is bound to; the names follow the slots.
#[test]
fn names_follow_the_got_slot_not_the_relocation_order() {
    let mut bytes = std::fs::read(fixture_path("elf-plt-x86_64")).unwrap();
    // `.rela.plt` is at 0x348 (DT_JMPREL), four 24-byte records.
    let first = 0x348;
    let record = |bytes: &[u8], at: usize| bytes[at..at + 24].to_vec();
    let a = record(&bytes, first);
    let b = record(&bytes, first + 3 * 24);
    bytes[first..first + 24].copy_from_slice(&b);
    bytes[first + 3 * 24..first + 4 * 24].copy_from_slice(&a);
    let image = load_bytes(Some("swapped".to_string()), bytes).unwrap();
    assert_eq!(image.relocations[0].symbol.as_ref().unwrap().name, "exit");
    expect_calls(
        &plt_main(&image),
        &[
            (0x1490, "printf"),
            (0x14a0, "puts"),
            (0x14b0, "abort"),
            (0x14c0, "exit"),
        ],
    );
}

/// A relocation that binds a slot to a different symbol renames the
/// entry; an entry whose slot has no relocation stays unnamed rather
/// than taking a neighbour's name.
#[test]
fn an_entry_without_a_relocation_has_no_name() {
    let mut bytes = std::fs::read(fixture_path("elf-plt-x86_64")).unwrap();
    // Point the first record (printf) at a slot nothing jumps through.
    let first = 0x348;
    bytes[first..first + 8].copy_from_slice(&0x4000u64.to_le_bytes());
    let image = load_bytes(Some("orphan".to_string()), bytes).unwrap();
    let names = image.target_names();
    assert_eq!(names.name_at(0x1490), None);
    assert_eq!(names.name_at(0x14a0), Some("puts"));
}

/// `elf-plt-x86_64` with its text segment stretched over `len` bytes of
/// zeros and `headers` section headers (the `.plt` one and others renamed
/// to it) all claiming `[0x1480, 0x1480 + len - 0x60)`: the shape of a
/// crafted file that makes a naive scan decode the same range again and
/// again. Only the file's tables change; the PLT itself is as linked.
fn stretched_plt(len: usize, headers: usize) -> Vec<u8> {
    let mut bytes = std::fs::read(fixture_path("elf-plt-x86_64")).unwrap();
    let u16_at = |b: &[u8], at: usize| u16::from_le_bytes(b[at..at + 2].try_into().unwrap()) as usize;
    let u64_at = |b: &[u8], at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap()) as usize;
    // The text segment (R E, vaddr 0x1420, offset 0x420): extend it.
    let phoff = u64_at(&bytes, 0x20);
    let phnum = u16_at(&bytes, 0x38);
    let text = (0..phnum)
        .map(|i| phoff + i * 56)
        .find(|p| bytes[*p..*p + 4] == 1u32.to_le_bytes() && u64_at(&bytes, p + 16) == 0x1420)
        .expect("text segment");
    bytes[text + 32..text + 40].copy_from_slice(&(len as u64).to_le_bytes());
    bytes[text + 40..text + 48].copy_from_slice(&(len as u64).to_le_bytes());
    bytes.resize(0x420 + len, 0);
    // Section headers: `.plt` is index 10; point `headers - 1` more at
    // its name and give them the same stretched, executable range.
    let shoff = u64_at(&bytes, 0x28);
    let plt = shoff + 10 * 64;
    let name = bytes[plt..plt + 4].to_vec();
    let size = ((len - 0x60) as u64).to_le_bytes();
    bytes[plt + 32..plt + 40].copy_from_slice(&size);
    for index in [6usize, 7, 12, 13, 14, 9, 8]
        .into_iter()
        .take(headers - 1)
    {
        let at = shoff + index * 64;
        bytes[at..at + 4].copy_from_slice(&name);
        bytes[at + 4..at + 8].copy_from_slice(&1u32.to_le_bytes());
        bytes[at + 8..at + 16].copy_from_slice(&6u64.to_le_bytes()); // ALLOC|EXEC
        bytes[at + 16..at + 24].copy_from_slice(&0x1480u64.to_le_bytes());
        bytes[at + 24..at + 32].copy_from_slice(&0x480u64.to_le_bytes());
        bytes[at + 32..at + 40].copy_from_slice(&size);
    }
    bytes
}

/// A `.plt` header stretched over megabytes, repeated by several
/// headers, must not make a name lookup decode all of it: the scan
/// decodes at most `(relocations + 4) * 32` bytes, once. The names stay
/// right, and a second lookup decodes nothing.
#[test]
fn a_stretched_plt_header_costs_a_bounded_scan() {
    let image = load_bytes(
        Some("stretched".to_string()),
        stretched_plt(1 << 20, 4),
    )
    .unwrap();
    assert_eq!(image.plt_decoded_bytes(), 0);
    let names = image.target_names();
    assert_eq!(names.name_at(0x1490), Some("printf"));
    assert_eq!(names.name_at(0x14c0), Some("exit"));
    let decoded = image.plt_decoded_bytes();
    let budget = (4 + 4) * 32;
    assert!(decoded > 0 && decoded <= budget, "decoded {decoded} bytes");
    for _ in 0..2 {
        let names = image.target_names();
        assert_eq!(names.name_at(0x14c0), Some("exit"));
    }
    assert_eq!(image.plt_decoded_bytes(), decoded, "a later lookup decoded again");
}

/// The kind of the stub reference of each call of `plt_main`.
fn stub_kinds(instructions: &[DecodedInstruction]) -> Vec<StubKind> {
    instructions
        .iter()
        .flat_map(|i| i.references.iter())
        .filter_map(|r| match r {
            Reference::Stub { stub_kind, .. } => Some(stub_kind.clone()),
            _ => None,
        })
        .collect()
}

/// Overwrite the 24-byte relocation record `to` of `.rela.plt` of
/// `elf-plt-x86_64` with record `from`, then apply `edit` to it.
fn with_record(to: usize, from: usize, edit: impl Fn(&mut [u8])) -> Vec<u8> {
    let mut bytes = std::fs::read(fixture_path("elf-plt-x86_64")).unwrap();
    let record = bytes[0x348 + from * 24..0x348 + from * 24 + 24].to_vec();
    bytes[0x348 + to * 24..0x348 + to * 24 + 24].copy_from_slice(&record);
    edit(&mut bytes[0x348 + to * 24..0x348 + to * 24 + 24]);
    bytes
}

/// One slot bound by a `JUMP_SLOT` and a `GLOB_DAT` of the same symbol
/// is one import under one name, not a conflict.
#[test]
fn one_slot_bound_twice_to_the_same_name_keeps_the_name() {
    // Record 1 (puts) becomes a GLOB_DAT (type 6) of record 0 (printf).
    let bytes = with_record(1, 0, |record| {
        let info = u64::from_le_bytes(record[8..16].try_into().unwrap());
        record[8..16].copy_from_slice(&((info & !0xffff_ffff) | 6).to_le_bytes());
    });
    let image = load_bytes(Some("twice".to_string()), bytes).unwrap();
    let names = image.target_names();
    assert_eq!(names.name_at(0x1490), Some("printf"));
    // The slot of puts is now unbound.
    assert_eq!(names.name_at(0x14a0), None);
}

/// Two relocations that bind one slot to different symbols name nothing:
/// neither is more likely than the other.
#[test]
fn one_slot_bound_to_two_names_has_no_name() {
    let mut bytes = std::fs::read(fixture_path("elf-plt-x86_64")).unwrap();
    // Record 1 (puts) now relocates the slot of record 0 (printf).
    let slot = bytes[0x348..0x348 + 8].to_vec();
    bytes[0x348 + 24..0x348 + 32].copy_from_slice(&slot);
    let image = load_bytes(Some("clash".to_string()), bytes).unwrap();
    let names = image.target_names();
    assert_eq!(names.name_at(0x1490), None);
    assert_eq!(names.name_at(0x14a0), None);
    assert_eq!(names.name_at(0x14b0), Some("abort"));
    assert_eq!(names.name_at(0x14c0), Some("exit"));
}

/// `JUMP_SLOT` slots are bound at the first call only when the image is
/// not linked `-z now`.
#[test]
fn stub_kind_follows_the_bind_now_flags() {
    let kinds = |bytes: Vec<u8>| {
        stub_kinds(&plt_main(
            &load_bytes(Some("flags".to_string()), bytes).unwrap(),
        ))
    };
    let original = std::fs::read(fixture_path("elf-plt-x86_64")).unwrap();
    assert_eq!(kinds(original.clone()), vec![StubKind::Lazy; 4]);
    // `.dynamic` is at 0x4d0: NEEDED, FLAGS_1, DEBUG, ...
    let flags_1 = 0x4d0 + 16;
    let debug = 0x4d0 + 32;
    let mut now = original.clone();
    now[flags_1 + 8..flags_1 + 16].copy_from_slice(&0x0800_0001u64.to_le_bytes()); // DF_1_NOW|DF_1_PIE
    assert_eq!(kinds(now), vec![StubKind::NonLazy; 4]);
    let mut bind_now = original.clone();
    bind_now[debug..debug + 8].copy_from_slice(&24u64.to_le_bytes()); // DT_BIND_NOW
    assert_eq!(kinds(bind_now), vec![StubKind::NonLazy; 4]);
    let mut flags = original;
    flags[debug..debug + 8].copy_from_slice(&30u64.to_le_bytes()); // DT_FLAGS
    flags[debug + 8..debug + 16].copy_from_slice(&8u64.to_le_bytes()); // DF_BIND_NOW
    assert_eq!(kinds(flags), vec![StubKind::NonLazy; 4]);
}

/// An aarch64 PAC PLT entry (`adrp; ldr; add; autia1716; br x17`, the
/// encodings of `llvm-mc -mattr=+pauth`) is named like a plain one.
#[test]
fn aarch64_pac_plt_entry_carries_the_import_name() {
    let mut bytes = std::fs::read(fixture_path("elf-plt-aarch64")).unwrap();
    // The printf entry (0x104d0, file offset 0x4d0): its `br x17` becomes
    // `autia1716` and the `br x17` moves to the next word.
    bytes[0x4dc..0x4e0].copy_from_slice(&[0x9f, 0x21, 0x03, 0xd5]);
    bytes[0x4e0..0x4e4].copy_from_slice(&[0x20, 0x02, 0x1f, 0xd6]);
    let image = load_bytes(Some("pac".to_string()), bytes).unwrap();
    assert_eq!(image.target_names().name_at(0x104d0), Some("printf"));
}

/// `elf-plt-x86_64` with its first three relocations turned into
/// `IRELATIVE` records (an ifunc called inside its own image has a PLT
/// entry bound by one, and no symbol name), and the `.text` header
/// renamed `.plt` over 128 bytes so that it is scanned first: the
/// entries of ifuncs and other code that comes first in the section
/// order use up budget. `exit` keeps its name.
fn ifunc_heavy_plt() -> Vec<u8> {
    let mut bytes = std::fs::read(fixture_path("elf-plt-x86_64")).unwrap();
    for record in 0..3 {
        let at = 0x348 + record * 24;
        bytes[at + 8..at + 16].copy_from_slice(&37u64.to_le_bytes()); // R_X86_64_IRELATIVE, no symbol
    }
    let shoff = u64::from_le_bytes(bytes[0x28..0x30].try_into().unwrap()) as usize;
    let plt = shoff + 10 * 64;
    let text = shoff + 9 * 64;
    let name = bytes[plt..plt + 4].to_vec();
    bytes[text..text + 4].copy_from_slice(&name);
    bytes[text + 32..text + 40].copy_from_slice(&0x80u64.to_le_bytes());
    bytes
}

/// The scan budget counts every relocation that can have a PLT entry,
/// `IRELATIVE` ones too: their entries come first in a GNU ld `.plt` and
/// must not cut the named entries that follow.
#[test]
fn ifunc_entries_do_not_use_up_the_budget_of_named_ones() {
    let image = load_bytes(Some("ifunc".to_string()), ifunc_heavy_plt()).unwrap();
    assert_eq!(image.relocations.iter().filter(|r| r.kind == "irelative").count(), 3);
    let names = image.target_names();
    assert_eq!(names.name_at(0x1490), None);
    assert_eq!(names.name_at(0x14c0), Some("exit"));
}

/// An aarch64 PLT entry (`adrp x16; ldr x17; add x16; br x17`) whose
/// `adrp` and `ldr` fall on either side of a 4 KiB boundary (as 24-byte
/// BTI/PAC entries do at every few hundredth entry) is named.
#[test]
fn an_aarch64_entry_across_a_step_boundary_carries_the_name() {
    let mut bytes = std::fs::read(fixture_path("elf-plt-aarch64")).unwrap();
    // Map file offset 0x1000 at vaddr 0x11000: extend the text segment
    // (vaddr 0x10434, offset 0x434) over zeros up to 0x1100.
    let phoff = u64::from_le_bytes(bytes[0x20..0x28].try_into().unwrap()) as usize;
    let phnum = u16::from_le_bytes(bytes[0x38..0x3a].try_into().unwrap()) as usize;
    let text = (0..phnum)
        .map(|i| phoff + i * 56)
        .find(|p| {
            bytes[*p..*p + 4] == 1u32.to_le_bytes()
                && u64::from_le_bytes(bytes[p + 16..p + 24].try_into().unwrap()) == 0x10434
        })
        .expect("text segment");
    let span = (0x1100u64 - 0x434).to_le_bytes();
    bytes[text + 32..text + 40].copy_from_slice(&span);
    bytes[text + 40..text + 48].copy_from_slice(&span);
    bytes.resize(0x1100, 0);
    // The entry of printf (GOT slot 0x305f8) at 0x10ffc.
    let (page, offset) = (0x30000u64, 0x5f8u64);
    let entry = 0x10ffcu64;
    let pages = ((page - (entry & !0xfff)) >> 12) as u32;
    let adrp = 0x9000_0010 | ((pages & 3) << 29) | ((pages >> 2) << 5);
    let ldr = 0xf940_0211 | (((offset / 8) as u32) << 10);
    let add = 0x9100_0210 | ((offset as u32) << 10);
    let br = 0xd61f_0220u32;
    for (i, word) in [adrp, ldr, add, br].into_iter().enumerate() {
        let at = 0xffc + i * 4;
        bytes[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
    // A second `.plt` header over those 16 bytes: `.text` renamed.
    let shoff = u64::from_le_bytes(bytes[0x28..0x30].try_into().unwrap()) as usize;
    let plt = shoff + 10 * 64;
    let text_header = shoff + 9 * 64;
    let name = bytes[plt..plt + 4].to_vec();
    bytes[text_header..text_header + 4].copy_from_slice(&name);
    bytes[text_header + 16..text_header + 24].copy_from_slice(&entry.to_le_bytes());
    bytes[text_header + 24..text_header + 32].copy_from_slice(&0xffcu64.to_le_bytes());
    bytes[text_header + 32..text_header + 40].copy_from_slice(&16u64.to_le_bytes());
    let image = load_bytes(Some("boundary".to_string()), bytes).unwrap();
    assert_eq!(image.target_names().name_at(0x10ffc), Some("printf"));
    // The linked entry still has its name.
    assert_eq!(image.target_names().name_at(0x104d0), Some("printf"));
}

/// `elf-plt-x86_64-ibt` reduced to one import (`exit`, relocation count 1,
/// so the scan budget is (1 + 4) * 32 = 160 bytes) whose `.plt.sec` entry
/// (`endbr64; jmp [rip+disp]`) sits in the last 16 bytes of a 160-byte
/// `.plt.sec` that crosses the 4 KiB boundary at 0x2000. The section has
/// no spare bytes: its own bytes (160) are the whole budget, so the 32
/// bytes that the first step reads past its end must not be charged.
fn ibt_plt_sec_across_a_step() -> Vec<u8> {
    let mut bytes = std::fs::read(fixture_path("elf-plt-x86_64-ibt")).unwrap();
    // Text segment (vaddr 0x14b0, offset 0x4b0): extend to vaddr 0x2080.
    let phoff = u64::from_le_bytes(bytes[0x20..0x28].try_into().unwrap()) as usize;
    let phnum = u16::from_le_bytes(bytes[0x38..0x3a].try_into().unwrap()) as usize;
    let text = (0..phnum)
        .map(|i| phoff + i * 56)
        .find(|p| {
            bytes[*p..*p + 4] == 1u32.to_le_bytes()
                && u64::from_le_bytes(bytes[p + 16..p + 24].try_into().unwrap()) == 0x14b0
        })
        .expect("text segment");
    let span = (0x2080u64 - 0x14b0).to_le_bytes();
    bytes[text + 32..text + 40].copy_from_slice(&span);
    bytes[text + 40..text + 48].copy_from_slice(&span);
    bytes.resize(0x4b0 + 0xbd0, 0);
    // The exit entry at 0x2070 (file offset 0x1070), GOT slot 0x36a0.
    let entry = 0x1070;
    bytes[entry..entry + 4].copy_from_slice(&[0xf3, 0x0f, 0x1e, 0xfa]);
    bytes[entry + 4..entry + 6].copy_from_slice(&[0xff, 0x25]);
    let disp = (0x36a0u64 - 0x207a) as u32;
    bytes[entry + 6..entry + 10].copy_from_slice(&disp.to_le_bytes());
    // Relocations of printf, puts and abort become R_X86_64_NONE.
    for record in 0..3 {
        let at = 0x3d8 + record * 24;
        bytes[at + 8..at + 16].copy_from_slice(&0u64.to_le_bytes());
    }
    // `.plt` (header 11) is empty; `.plt.sec` (header 12) is [0x1fe0, 0x2080).
    let shoff = u64::from_le_bytes(bytes[0x28..0x30].try_into().unwrap()) as usize;
    bytes[shoff + 11 * 64 + 32..shoff + 11 * 64 + 40].copy_from_slice(&0u64.to_le_bytes());
    let sec = shoff + 12 * 64;
    bytes[sec + 16..sec + 24].copy_from_slice(&0x1fe0u64.to_le_bytes());
    bytes[sec + 24..sec + 32].copy_from_slice(&0x9e0u64.to_le_bytes());
    bytes[sec + 32..sec + 40].copy_from_slice(&0xa0u64.to_le_bytes());
    bytes
}

/// The step overlap (bytes read past a 4 KiB boundary so that a split
/// entry is whole) is not charged to the budget: an image whose sections
/// use up the budget with their own bytes keeps the names of its last
/// entries.
#[test]
fn the_step_overlap_does_not_use_up_the_budget() {
    let image = load_bytes(Some("ibt-tight".to_string()), ibt_plt_sec_across_a_step()).unwrap();
    assert_eq!(image.relocations.iter().filter(|r| r.kind == "jump_slot").count(), 1);
    assert_eq!(image.target_names().name_at(0x2070), Some("exit"));
}
