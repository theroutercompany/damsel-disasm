#![allow(dead_code)] // each test binary uses a different subset of the builders

// Single source of truth: the builders live in `damsel_elf::synth`
// (inlined module shared with the CLI contract tests).
pub use damsel_elf::synth::*;

// ---------------------------------------------------------------------
// AArch64 ET_DYN builder.
//
// The code bytes are real compiler output: `exported_func` and
// `_start_like` from a small C file built with
// `clang --target=aarch64-unknown-linux-gnu -O1 -fPIC -ffreestanding -nostdlib`
// and linked by `ld.lld -shared`, plus lld's PLT. The builder places them at
// the addresses lld chose, so every PC-relative target (`b.lt`, `adr`, `bl`)
// keeps its meaning:
//
//   0x10304 exported_func  b.lt 0x10330 @0x10320, adr 0x2f8 @0x10328, bl 0x10380 @0x1032c, ret @0x1033c
//   0x10340 _start_like    adr 0x2f8 @0x10348, bl 0x10380 @0x10350, ret @0x1035c
//   0x10360 .plt           puts@plt at 0x10380
//   0x2f8   .rodata        "big value"
//
// Unlike the x86_64 builders, file offset and address differ for the code
// segment, and the non-alloc sections (`.symtab`, `.strtab`, `.shstrtab`)
// have address 0, as in a linked PIE.

pub const EM_AARCH64: u16 = 183;
pub const R_AARCH64_JUMP_SLOT: u32 = 1026;

pub const AARCH64_TEXT_VADDR: u64 = 0x10304;
pub const AARCH64_EXPORTED_FUNC: u64 = 0x10304;
pub const AARCH64_START_LIKE: u64 = 0x10340;
pub const AARCH64_PLT_VADDR: u64 = 0x10360;
pub const AARCH64_PUTS_PLT: u64 = 0x10380;
pub const AARCH64_RODATA_VADDR: u64 = 0x2f8;
/// GOT slot of the `puts` jump-slot relocation.
pub const AARCH64_PUTS_GOT: u64 = 0x30468;

/// `exported_func` (15 words) then `_start_like` (8 words).
const AARCH64_TEXT: [u32; 23] = [
    0xa9be7bfd, // stp  x29, x30, [sp, #-0x20]!
    0x0b000408, // add  w8, w0, w0, lsl #1
    0xf9000bf3, // str  x19, [sp, #0x10]
    0x910003fd, // mov  x29, sp
    0x0b010108, // add  w8, w8, w1
    0x11000513, // add  w19, w8, #0x1
    0x71002e7f, // cmp  w19, #0xb
    0x5400008b, // b.lt 0x10330
    0xd503201f, // nop
    0x10f7fe80, // adr  x0, 0x2f8
    0x94000015, // bl   0x10380
    0x2a1303e0, // mov  w0, w19
    0xf9400bf3, // ldr  x19, [sp, #0x10]
    0xa8c27bfd, // ldp  x29, x30, [sp], #0x20
    0xd65f03c0, // ret
    0xa9bf7bfd, // stp  x29, x30, [sp, #-0x10]!
    0xd503201f, // nop
    0x10f7fd80, // adr  x0, 0x2f8
    0x910003fd, // mov  x29, sp
    0x9400000c, // bl   0x10380
    0x52800180, // mov  w0, #0xc
    0xa8c17bfd, // ldp  x29, x30, [sp], #0x10
    0xd65f03c0, // ret
];

/// lld's PLT header and the `puts@plt` stub.
const AARCH64_PLT: [u32; 12] = [
    0xa9bf7bf0, 0x90000110, 0xf9423211, 0x91118210, 0xd61f0220, 0xd503201f, 0xd503201f,
    0xd503201f, 0x90000110, 0xf9423611, 0x9111a210, 0xd61f0220,
];

/// The CIE clang emits for aarch64: version 1, "zR", code alignment 1,
/// data alignment -4, return address register 30, pointer encoding
/// `DW_EH_PE_pcrel | DW_EH_PE_sdata4`, `DW_CFA_def_cfa sp, 0`.
const AARCH64_CIE: [u8; 20] = [
    0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, b'z', b'R', 0x00, 0x01, 0x7c, 0x1e,
    0x01, 0x1b, 0x0c, 0x1f, 0x00,
];

fn words(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn pad_to(file: &mut Vec<u8>, offset: usize) {
    assert!(file.len() <= offset, "layout overlap at {offset:#x}");
    file.resize(offset, 0);
}

fn align8(value: usize) -> usize {
    value.next_multiple_of(8)
}

fn put_phdr(file: &mut Vec<u8>, p_type: u32, flags: u32, offset: u64, vaddr: u64, size: u64) {
    file.extend(p_type.to_le_bytes());
    file.extend(flags.to_le_bytes());
    file.extend(offset.to_le_bytes());
    file.extend(vaddr.to_le_bytes());
    file.extend(vaddr.to_le_bytes()); // paddr
    file.extend(size.to_le_bytes()); // filesz
    file.extend(size.to_le_bytes()); // memsz
    file.extend(0x10000u64.to_le_bytes());
}

#[allow(clippy::too_many_arguments)]
fn put_shdr(
    file: &mut Vec<u8>,
    name: u32,
    sh_type: u32,
    flags: u64,
    addr: u64,
    offset: usize,
    size: usize,
    link: u32,
    info: u32,
    entsize: u64,
) {
    file.extend(name.to_le_bytes());
    file.extend(sh_type.to_le_bytes());
    file.extend(flags.to_le_bytes());
    file.extend(addr.to_le_bytes());
    file.extend((offset as u64).to_le_bytes());
    file.extend((size as u64).to_le_bytes());
    file.extend(link.to_le_bytes());
    file.extend(info.to_le_bytes());
    file.extend(8u64.to_le_bytes());
    file.extend(entsize.to_le_bytes());
}

fn sym(name: u32, st_info: u8, shndx: u16, value: u64, size: u64) -> [u8; 24] {
    let mut out = [0u8; 24];
    out[0..4].copy_from_slice(&name.to_le_bytes());
    out[4] = st_info;
    out[6..8].copy_from_slice(&shndx.to_le_bytes());
    out[8..16].copy_from_slice(&value.to_le_bytes());
    out[16..24].copy_from_slice(&size.to_le_bytes());
    out
}

/// One FDE record at `.eh_frame` offset `offset` (address `vaddr`) for the
/// CIE at offset 0: pcrel sdata4 `pc_begin`, udata4 `pc_range`, no call
/// frame instructions.
fn fde(vaddr: u64, offset: usize, start: u64, size: u32) -> Vec<u8> {
    let pc_begin_field = vaddr + 8;
    let mut out = Vec::new();
    out.extend(16u32.to_le_bytes()); // length
    out.extend(((offset + 4) as u32).to_le_bytes()); // CIE pointer: back to offset 0
    out.extend(((start as i64 - pc_begin_field as i64) as i32).to_le_bytes());
    out.extend(size.to_le_bytes());
    out.extend([0u8; 4]); // augmentation length 0, DW_CFA_nop padding
    out
}

/// AArch64 ET_DYN shared object (`libsample.so`): PT_LOAD R (headers,
/// dynamic tables, `.rodata`, `.eh_frame`; address == offset), PT_LOAD R|X
/// (`.text`, `.plt` at 0x10304), PT_DYNAMIC. `.dynsym`: `puts` (import),
/// `exported_func`, `_start_like` (STT_FUNC). `.rela.plt`: one
/// `R_AARCH64_JUMP_SLOT` for `puts`. `.eh_frame`: one FDE per function.
/// `.symtab` adds the mapping symbols `$x` (code at 0x10304) and `$d`
/// (data at 0x2f8), as lld writes them.
pub fn aarch64_shared_object() -> Vec<u8> {
    const STT_NOTYPE_LOCAL: u8 = 0x00;
    const STT_NOTYPE_GLOBAL: u8 = 0x10;
    const STT_FUNC_GLOBAL: u8 = 0x12;
    const SHN_RODATA: u16 = 5;
    const SHN_TEXT: u16 = 7;

    let (dynstr, d) = strtab_of(&["puts", "exported_func", "_start_like", "libsample.so"]);
    let (strtab, s) = strtab_of(&["$x", "$d", "exported_func", "puts", "_start_like"]);
    let (shstrtab, n) = strtab_of(&[
        ".dynsym", ".dynstr", ".rela.plt", ".dynamic", ".rodata", ".eh_frame", ".text", ".plt",
        ".symtab", ".strtab", ".shstrtab",
    ]);
    let text = words(&AARCH64_TEXT);
    let plt = words(&AARCH64_PLT);
    let rodata = b"big value\0";

    // Segment A: address == offset.
    let phoff = 0x40;
    let phnum = 3;
    let dynsym_off = phoff + phnum * 56;
    let dynsym_len = 4 * 24;
    let dynstr_off = dynsym_off + dynsym_len;
    let rela_off = align8(dynstr_off + dynstr.len());
    let dynamic_off = rela_off + 24;
    let dynamic_len = 9 * 16;
    let rodata_off = AARCH64_RODATA_VADDR as usize;
    let eh_off = align8(rodata_off + rodata.len());
    let eh_len = AARCH64_CIE.len() + 2 * 20 + 4;
    let segment_a_len = eh_off + eh_len;
    // Segment B: `.text` then `.plt`, mapped at 0x10304.
    let text_off = segment_a_len;
    let plt_off = text_off + text.len();
    let segment_b_len = text.len() + plt.len();
    // Non-alloc sections.
    let symtab_off = align8(plt_off + plt.len());
    let symtab_len = 6 * 24;
    let strtab_off = symtab_off + symtab_len;
    let shstrtab_off = strtab_off + strtab.len();
    let shoff = align8(shstrtab_off + shstrtab.len());
    let shnum = 12u16;

    let mut file = Vec::new();
    file.extend_from_slice(b"\x7fELF");
    file.extend([2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    file.extend(3u16.to_le_bytes()); // ET_DYN
    file.extend(EM_AARCH64.to_le_bytes());
    file.extend(1u32.to_le_bytes());
    file.extend(0u64.to_le_bytes()); // entry
    file.extend((phoff as u64).to_le_bytes());
    file.extend((shoff as u64).to_le_bytes());
    file.extend(0u32.to_le_bytes());
    file.extend(64u16.to_le_bytes());
    file.extend(56u16.to_le_bytes());
    file.extend((phnum as u16).to_le_bytes());
    file.extend(64u16.to_le_bytes());
    file.extend(shnum.to_le_bytes());
    file.extend((shnum - 1).to_le_bytes()); // .shstrtab

    put_phdr(&mut file, 1, 4, 0, 0, segment_a_len as u64); // PT_LOAD R
    put_phdr(&mut file, 1, 5, text_off as u64, AARCH64_TEXT_VADDR, segment_b_len as u64); // PT_LOAD R|X
    put_phdr(&mut file, 2, 4, dynamic_off as u64, dynamic_off as u64, dynamic_len as u64); // PT_DYNAMIC

    pad_to(&mut file, dynsym_off);
    file.extend([0u8; 24]);
    file.extend(sym(d[0], STT_NOTYPE_GLOBAL, 0, 0, 0)); // puts (undefined)
    file.extend(sym(d[1], STT_FUNC_GLOBAL, SHN_TEXT, AARCH64_EXPORTED_FUNC, 60));
    file.extend(sym(d[2], STT_FUNC_GLOBAL, SHN_TEXT, AARCH64_START_LIKE, 32));
    file.extend(&dynstr);

    pad_to(&mut file, rela_off);
    file.extend(AARCH64_PUTS_GOT.to_le_bytes());
    file.extend(((1u64 << 32) | u64::from(R_AARCH64_JUMP_SLOT)).to_le_bytes()); // dynsym[1] = puts
    file.extend(0u64.to_le_bytes());

    for (tag, value) in [
        (14u64, u64::from(d[3])), // DT_SONAME
        (5, dynstr_off as u64),   // DT_STRTAB
        (10, dynstr.len() as u64), // DT_STRSZ
        (6, dynsym_off as u64),   // DT_SYMTAB
        (11, 24),                 // DT_SYMENT
        (23, rela_off as u64),    // DT_JMPREL
        (2, 24),                  // DT_PLTRELSZ
        (20, 7),                  // DT_PLTREL = DT_RELA
        (0, 0),                   // DT_NULL
    ] {
        file.extend(tag.to_le_bytes());
        file.extend(value.to_le_bytes());
    }

    pad_to(&mut file, rodata_off);
    file.extend_from_slice(rodata);

    pad_to(&mut file, eh_off);
    file.extend(AARCH64_CIE);
    for (index, (start, size)) in [(AARCH64_EXPORTED_FUNC, 60), (AARCH64_START_LIKE, 32)]
        .into_iter()
        .enumerate()
    {
        let offset = AARCH64_CIE.len() + index * 20;
        file.extend(fde((eh_off + offset) as u64, offset, start, size));
    }
    file.extend(0u32.to_le_bytes()); // terminator

    assert_eq!(file.len(), text_off);
    file.extend(&text);
    file.extend(&plt);

    pad_to(&mut file, symtab_off);
    file.extend([0u8; 24]);
    file.extend(sym(s[0], STT_NOTYPE_LOCAL, SHN_TEXT, AARCH64_EXPORTED_FUNC, 0)); // $x
    file.extend(sym(s[1], STT_NOTYPE_LOCAL, SHN_RODATA, AARCH64_RODATA_VADDR, 0)); // $d
    file.extend(sym(s[2], STT_FUNC_GLOBAL, SHN_TEXT, AARCH64_EXPORTED_FUNC, 60));
    file.extend(sym(s[3], STT_NOTYPE_GLOBAL, 0, 0, 0)); // puts
    file.extend(sym(s[4], STT_FUNC_GLOBAL, SHN_TEXT, AARCH64_START_LIKE, 32));
    file.extend(&strtab);
    file.extend(&shstrtab);

    pad_to(&mut file, shoff);
    file.extend([0u8; 64]);
    let a = |off: usize| off as u64; // segment A: address == offset
    put_shdr(&mut file, n[0], 11, 0x2, a(dynsym_off), dynsym_off, dynsym_len, 2, 1, 24); // .dynsym
    put_shdr(&mut file, n[1], 3, 0x2, a(dynstr_off), dynstr_off, dynstr.len(), 0, 0, 0); // .dynstr
    put_shdr(&mut file, n[2], 4, 0x2, a(rela_off), rela_off, 24, 1, 0, 24); // .rela.plt
    put_shdr(&mut file, n[3], 6, 0x3, a(dynamic_off), dynamic_off, dynamic_len, 2, 0, 16); // .dynamic
    put_shdr(&mut file, n[4], 1, 0x32, a(rodata_off), rodata_off, rodata.len(), 0, 0, 1); // .rodata
    put_shdr(&mut file, n[5], 1, 0x2, a(eh_off), eh_off, eh_len, 0, 0, 0); // .eh_frame
    put_shdr(&mut file, n[6], 1, 0x6, AARCH64_TEXT_VADDR, text_off, text.len(), 0, 0, 0); // .text
    put_shdr(&mut file, n[7], 1, 0x6, AARCH64_PLT_VADDR, plt_off, plt.len(), 0, 0, 16); // .plt
    put_shdr(&mut file, n[8], 2, 0, 0, symtab_off, symtab_len, 10, 3, 24); // .symtab
    put_shdr(&mut file, n[9], 3, 0, 0, strtab_off, strtab.len(), 0, 0, 0); // .strtab
    put_shdr(&mut file, n[10], 3, 0, 0, shstrtab_off, shstrtab.len(), 0, 0, 0); // .shstrtab
    file
}

/// `aarch64_shared_object` with the section headers removed (e_shoff,
/// e_shnum and e_shstrndx zeroed): only the segment-only walker can read it.
pub fn aarch64_nosections() -> Vec<u8> {
    let mut bytes = aarch64_shared_object();
    bytes[0x28..0x30].fill(0);
    bytes[0x3C..0x40].fill(0);
    bytes
}
