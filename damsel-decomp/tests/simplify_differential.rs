//! The block simplifier against the emulator.
//!
//! A simplified block must compute what the lifted block computes: the
//! same value in every register, the same flags, the same stores in the
//! same order. The emulator is the oracle. The blocks come from:
//!
//! - random straight-line blocks of real instructions: each instruction is
//!   made from random fields, encoded, and decoded and lifted by the real
//!   decoder and lift, on arm64 and on x86_64;
//! - every block of every function of the fixtures that `statement_sites`
//!   walks.
//!
//! Both programs run from the same random registers and memory. The
//! emulator cannot run a call, an unlifted instruction or a conditional
//! select; a block is cut at each of them and the pieces between are
//! compared (the simplifier forgets everything at a call or an unlifted
//! instruction, so a piece is simplified there as it would be inside the
//! block). A piece whose original run stops for another reason (a load
//! from memory the test did not map) is counted and skipped.
//!
//! `DAMSEL_SIMPLIFY_BLOCKS` sets the number of random blocks per
//! architecture (default 10000; the acceptance run uses 100000 or more), `DAMSEL_SIMPLIFY_SEED` the first seed.

use std::collections::{BTreeMap, BTreeSet};

use damsel_core::{
    DecodedInstruction, DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2,
    DisassemblyTarget,
};
use damsel_decomp::{
    EmulationOutcome, Emulator, IrBlock, IrExpr, IrFunction, IrStatement, IrTerminator, IrValue,
    Memory, lift_arm64, lift_x86_64, render_pseudocode, simplify,
};

mod support;

const DEFAULT_BLOCKS: u64 = 10_000;
const WINDOW: usize = 0x1_0000;

fn blocks_per_architecture() -> u64 {
    std::env::var("DAMSEL_SIMPLIFY_BLOCKS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_BLOCKS)
}

fn first_seed() -> u64 {
    std::env::var("DAMSEL_SIMPLIFY_SEED")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1)
}

#[derive(Clone, Copy, PartialEq)]
enum Arch {
    Arm64,
    X86_64,
}

// ---------------------------------------------------------------------------
// Random numbers
// ---------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        let mut rng = Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        for _ in 0..4 {
            rng.next();
        }
        rng
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u64) as usize]
    }

    /// A value that is often small, often a boundary, sometimes anything.
    fn value(&mut self) -> u64 {
        match self.below(10) {
            0 => 0,
            1 => u64::MAX,
            2 => 1,
            3 => 0x8000_0000,
            4 => 0xffff_ffff,
            5 | 6 => self.below(0x100),
            7 => self.below(0x8000),
            _ => self.next(),
        }
    }
}

// ---------------------------------------------------------------------------
// arm64 instructions
// ---------------------------------------------------------------------------

/// Registers the generated code writes and reads freely.
const ARM_FREE: [u32; 8] = [0, 1, 2, 3, 4, 5, 9, 10];
/// Registers that hold pointers into the mapped window.
const ARM_POINTERS: [u32; 3] = [20, 21, 22];

fn arm_register(rng: &mut Rng) -> u32 {
    match rng.below(40) {
        0 => 31,
        1 => 29,
        2 => 30,
        3 => rng.pick(&ARM_POINTERS),
        _ => rng.pick(&ARM_FREE),
    }
}

fn arm_instruction(rng: &mut Rng) -> u32 {
    let sf = (rng.below(2) as u32) << 31;
    let wide = sf != 0;
    let rd = arm_register(rng);
    let mut rn = arm_register(rng);
    let rm = arm_register(rng);
    let imm12 = match rng.below(3) {
        0 => rng.below(8) as u32,
        1 => rng.below(0x100) as u32,
        _ => rng.below(0x1000) as u32,
    };
    let pointer = rng.pick(&ARM_POINTERS);
    match rng.below(100) {
        // add/sub immediate, with and without flags
        0..=12 => {
            let op = rng.pick(&[0x1100_0000u32, 0x5100_0000, 0x3100_0000, 0x7100_0000]);
            sf | op | imm12 << 10 | rn << 5 | rd
        }
        // logical and add/sub, shifted register with no shift
        13..=27 => {
            let op = rng.pick(&[
                0x0a00_0000u32,
                0x2a00_0000,
                0x4a00_0000,
                0x6a00_0000,
                0x0b00_0000,
                0x4b00_0000,
                0x2b00_0000,
                0x6b00_0000,
            ]);
            if rng.chance(25) {
                rn = 31;
            }
            sf | op | rm << 16 | rn << 5 | rd
        }
        // movz, movn, movk
        28..=44 => {
            let op = rng.pick(&[0x5280_0000u32, 0x1280_0000, 0x7280_0000]);
            let hw = if wide { rng.below(4) } else { rng.below(2) } as u32;
            sf | op | hw << 21 | (rng.below(0x1_0000) as u32) << 5 | rd
        }
        // adrp and adr
        45..=49 => {
            let op = rng.pick(&[0x9000_0000u32, 0x1000_0000]);
            let page = rng.below(8) as u32;
            let low = if op == 0x9000_0000 {
                page
            } else {
                rng.below(0x40) as u32
            };
            (op & 0x9f00_0000) | (low & 3) << 29 | (low >> 2) << 5 | rd
        }
        // madd, msub
        50..=54 => {
            let ra = if rng.chance(50) {
                31
            } else {
                arm_register(rng)
            };
            sf | 0x1b00_0000 | rm << 16 | (rng.below(2) as u32) << 15 | ra << 10 | rn << 5 | rd
        }
        // shifts and divides by a register
        55..=62 => {
            let op = rng.pick(&[
                0x1ac0_2000u32,
                0x1ac0_2400,
                0x1ac0_2800,
                0x1ac0_0800,
                0x1ac0_0c00,
            ]);
            sf | op | rm << 16 | rn << 5 | rd
        }
        // lsl, lsr, asr by an immediate (ubfm, sbfm)
        63..=67 => {
            let bits = if wide { 64 } else { 32 };
            let n = rng.below(bits - 1) as u32 + 1;
            let n_bit = if wide { 1u32 << 22 } else { 0 };
            let (op, immr, imms) = match rng.below(3) {
                0 => (
                    0x5300_0000u32,
                    (bits as u32 - n) % bits as u32,
                    bits as u32 - 1 - n,
                ),
                1 => (0x5300_0000, n, bits as u32 - 1),
                _ => (0x1300_0000, n, bits as u32 - 1),
            };
            sf | op | n_bit | immr << 16 | imms << 10 | rn << 5 | rd
        }
        // loads and stores, unsigned offset
        68..=82 => {
            let base = if rng.chance(90) { pointer } else { rn };
            let op = rng.pick(&[
                0xf940_0000u32, // ldr x
                0xb940_0000,    // ldr w
                0x3940_0000,    // ldrb
                0x7940_0000,    // ldrh
                0xb980_0000,    // ldrsw
                0x3980_0000,    // ldrsb
                0x7980_0000,    // ldrsh
                0xf900_0000,    // str x
                0xb900_0000,    // str w
                0x3900_0000,    // strb
                0x7900_0000,    // strh
            ]);
            let offset = rng.below(0x40) as u32;
            op | offset << 10 | base << 5 | rd
        }
        // stp and ldp, signed offset, pre and post index
        83..=88 => {
            let op = rng.pick(&[
                0xa900_0000u32,
                0xa940_0000,
                0xa980_0000,
                0xa8c0_0000,
                0x2900_0000,
                0x2940_0000,
            ]);
            let base = if rng.chance(50) { 31 } else { pointer };
            let offset = (rng.below(8) as u32) & 0x7f;
            let rt2 = arm_register(rng);
            op | offset << 15 | rt2 << 10 | base << 5 | rd
        }
        // fmov between a general and a floating-point register
        89..=91 => {
            if rng.chance(50) {
                0x9e66_0000 | (rng.below(4) as u32) << 5 | rd
            } else {
                0x9e67_0000 | rn << 5 | rng.below(4) as u32
            }
        }
        // csel and csinc: no value without the flags
        92..=94 => {
            let op = rng.pick(&[0x1a80_0000u32, 0x1a80_0400]);
            sf | op | rm << 16 | (rng.below(14) as u32) << 12 | rn << 5 | rd
        }
        // nop and a call
        95..=96 => 0xd503_201f,
        97 => 0x9400_0002,
        // a write the lift does not model
        _ => rng.pick(&[
            0x9ac0_0000u32 | rm << 16 | rn << 5 | rd,
            0xdac0_1000 | rn << 5 | rd,
        ]),
    }
}

// ---------------------------------------------------------------------------
// x86_64 instructions
// ---------------------------------------------------------------------------

const X86_FREE: [u32; 6] = [0, 1, 2, 6, 7, 8];
const X86_POINTERS: [u32; 3] = [3, 12, 13];

fn x86_register(rng: &mut Rng) -> u32 {
    match rng.below(40) {
        0 => 4,
        1 => 5,
        2 => rng.pick(&X86_POINTERS),
        3 => rng.pick(&[9, 10, 11, 14, 15]),
        _ => rng.pick(&X86_FREE),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Width {
    W8,
    W16,
    W32,
    W64,
}

fn width(rng: &mut Rng) -> Width {
    match rng.below(10) {
        0 | 1 => Width::W8,
        2 => Width::W16,
        3..=6 => Width::W32,
        _ => Width::W64,
    }
}

/// Prefixes and REX byte for an instruction with registers `reg`, `index`
/// and `rm`/`base`.
fn prefixes(width: Width, reg: u32, index: u32, rm: u32, force_rex: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    if width == Width::W16 {
        bytes.push(0x66);
    }
    let rex = 0x40
        | u8::from(width == Width::W64) << 3
        | u8::from(reg >= 8) << 2
        | u8::from(index >= 8) << 1
        | u8::from(rm >= 8);
    if rex != 0x40 || force_rex {
        bytes.push(rex);
    }
    bytes
}

fn modrm(mode: u8, reg: u32, rm: u32) -> u8 {
    mode << 6 | ((reg & 7) as u8) << 3 | (rm & 7) as u8
}

/// A register-register instruction.
fn reg_reg(rng: &mut Rng, width: Width, opcode: &[u8], reg: u32, rm: u32) -> Vec<u8> {
    let force = width == Width::W8 && rng.chance(30);
    let mut bytes = prefixes(width, reg, 0, rm, force);
    bytes.extend_from_slice(opcode);
    bytes.push(modrm(3, reg, rm));
    bytes
}

/// A memory operand: `[base + index * scale + disp]`. The bytes after the
/// opcode, and the index register the REX byte needs.
fn memory(rng: &mut Rng, reg: u32, base: u32) -> (Vec<u8>, u32) {
    let disp = rng.below(0x40) as u8;
    let mut bytes = Vec::new();
    let mut index_register = 0;
    if rng.chance(30) {
        let index = rng.pick(&[0u32, 1, 2, 6, 7, 8]);
        index_register = index;
        let scale = rng.below(4) as u8;
        bytes.push(modrm(1, reg, 4));
        bytes.push(scale << 6 | ((index & 7) as u8) << 3 | (base & 7) as u8);
    } else if base & 7 == 4 {
        bytes.push(modrm(1, reg, 4));
        bytes.push(0x24);
    } else {
        bytes.push(modrm(1, reg, base));
    }
    bytes.push(disp);
    (bytes, index_register)
}

fn x86_instruction(rng: &mut Rng) -> Vec<u8> {
    let w = width(rng);
    let reg = x86_register(rng);
    let rm = x86_register(rng);
    let base = rng.pick(&X86_POINTERS);
    let pair = |byte8: u8, byte: u8| if w == Width::W8 { byte8 } else { byte };
    let immediate = |rng: &mut Rng, w: Width| -> Vec<u8> {
        let value = rng.value();
        match w {
            Width::W8 => vec![value as u8],
            Width::W16 => (value as u16).to_le_bytes().to_vec(),
            _ => (value as u32).to_le_bytes().to_vec(),
        }
    };
    match rng.below(100) {
        // mov r, imm
        0..=17 => match rng.below(3) {
            0 if w != Width::W8 && w != Width::W64 => {
                let mut bytes = prefixes(w, 0, 0, reg, false);
                bytes.push(0xb8 + (reg & 7) as u8);
                bytes.extend(immediate(rng, w));
                bytes
            }
            1 if w == Width::W8 => {
                let mut bytes = prefixes(w, 0, 0, reg, false);
                bytes.push(0xb0 + (reg & 7) as u8);
                bytes.push(rng.next() as u8);
                bytes
            }
            _ => {
                // mov r/m, imm32 (sign extended at 64 bits)
                let mut bytes = prefixes(w, 0, 0, reg, false);
                bytes.push(pair(0xc6, 0xc7));
                bytes.push(modrm(3, 0, reg));
                bytes.extend(immediate(rng, w));
                bytes
            }
        },
        // mov r, r
        18..=27 => {
            let opcode = if rng.chance(50) {
                pair(0x88, 0x89)
            } else {
                pair(0x8a, 0x8b)
            };
            reg_reg(rng, w, &[opcode], reg, rm)
        }
        // add, or, and, sub, xor, cmp: register and register, or immediate
        28..=52 => {
            let (rr, ext) = rng.pick(&[
                (0x01u8, 0u32),
                (0x09, 1),
                (0x21, 4),
                (0x29, 5),
                (0x31, 6),
                (0x39, 7),
            ]);
            if rng.chance(50) {
                reg_reg(rng, w, &[rr - u8::from(w == Width::W8)], reg, rm)
            } else {
                let short = w != Width::W8 && rng.chance(60);
                let mut bytes = prefixes(w, 0, 0, rm, false);
                bytes.push(if w == Width::W8 {
                    0x80
                } else if short {
                    0x83
                } else {
                    0x81
                });
                bytes.push(modrm(3, ext, rm));
                if short || w == Width::W8 {
                    bytes.push(rng.below(0x100) as u8);
                } else {
                    bytes.extend(immediate(rng, w));
                }
                bytes
            }
        }
        // inc, dec, neg, not
        53..=58 => {
            let (opcode, ext) = rng.pick(&[(0xfeu8, 0u32), (0xfe, 1), (0xf6, 3), (0xf6, 2)]);
            let mut bytes = prefixes(w, 0, 0, rm, false);
            bytes.push(if w == Width::W8 { opcode } else { opcode + 1 });
            bytes.push(modrm(3, ext, rm));
            bytes
        }
        // shl, shr by an immediate or by cl
        59..=63 => {
            let w = if w == Width::W8 || w == Width::W16 {
                Width::W32
            } else {
                w
            };
            let ext = if rng.chance(50) { 4 } else { 5 };
            let mut bytes = prefixes(w, 0, 0, rm, false);
            if rng.chance(80) {
                bytes.push(0xc1);
                bytes.push(modrm(3, ext, rm));
                bytes.push(rng.below(40) as u8);
            } else {
                bytes.push(0xd3);
                bytes.push(modrm(3, ext, rm));
            }
            bytes
        }
        // imul r, r/m and r, r, imm8
        64..=66 => {
            let w = if w == Width::W8 { Width::W32 } else { w };
            if rng.chance(50) {
                reg_reg(rng, w, &[0x0f, 0xaf], reg, rm)
            } else {
                let mut bytes = reg_reg(rng, w, &[0x6b], reg, rm);
                bytes.push(rng.below(0x100) as u8);
                bytes
            }
        }
        // lea
        67..=71 => {
            let w = if w == Width::W8 || w == Width::W16 {
                Width::W64
            } else {
                w
            };
            let source = if rng.chance(70) { base } else { rm };
            let (tail, index) = memory(rng, reg, source);
            let mut bytes = prefixes(w, reg, index, source, false);
            bytes.push(0x8d);
            bytes.extend(tail);
            bytes
        }
        // movzx
        72..=75 => {
            let w = if w == Width::W8 { Width::W32 } else { w };
            let opcode = if rng.chance(50) { 0xb6 } else { 0xb7 };
            reg_reg(rng, w, &[0x0f, opcode], reg, rm)
        }
        // xchg
        76..=77 => {
            let w = if w == Width::W8 || w == Width::W16 {
                Width::W32
            } else {
                w
            };
            reg_reg(rng, w, &[0x87], reg, rm)
        }
        // loads and stores
        78..=89 => {
            let (tail, index) = memory(rng, reg, base);
            let mut bytes = prefixes(w, reg, index, base, false);
            bytes.push(match (w == Width::W8, rng.chance(50)) {
                (true, true) => 0x88,
                (true, false) => 0x8a,
                (false, true) => 0x89,
                (false, false) => 0x8b,
            });
            bytes.extend(tail);
            bytes
        }
        // add [mem], imm8 and add [mem], r
        90..=91 => {
            let (tail, index) = memory(rng, reg, base);
            let mut bytes = prefixes(w, reg, index, base, false);
            bytes.push(pair(0x00, 0x01));
            bytes.extend(tail);
            bytes
        }
        // push and pop
        92..=94 => {
            let mut bytes = Vec::new();
            if reg >= 8 {
                bytes.push(0x41);
            }
            bytes.push(if rng.chance(50) { 0x50 } else { 0x58 } + (reg & 7) as u8);
            bytes
        }
        // movd, movq, pxor, movdqa with a vector register
        95..=96 => match rng.below(3) {
            0 => {
                let mut bytes = vec![0x66, 0x48 | u8::from(reg >= 8)];
                bytes.extend([0x0f, 0x7e, modrm(3, rng.below(4) as u32, reg)]);
                bytes
            }
            1 => vec![
                0x66,
                0x0f,
                0xef,
                modrm(3, rng.below(4) as u32, rng.below(4) as u32),
            ],
            _ => vec![
                0x66,
                0x0f,
                0x6f,
                modrm(3, rng.below(4) as u32, rng.below(4) as u32),
            ],
        },
        // nop, endbr64
        97 if rng.chance(50) => vec![0x90],
        97 => vec![0xf3, 0x0f, 0x1e, 0xfa],
        // cdq, a call
        98 => vec![0x99],
        _ => vec![0xe8, 0, 0, 0, 0],
    }
}

// ---------------------------------------------------------------------------
// Running a block
// ---------------------------------------------------------------------------

/// The registers a block can change, by their 64-bit names.
fn general_registers(arch: Arch) -> Vec<String> {
    match arch {
        Arch::Arm64 => (0..=30)
            .map(|n| format!("x{n}"))
            .chain(["sp".to_string()])
            .collect(),
        Arch::X86_64 => ["rax", "rbx", "rcx", "rdx", "rsi", "rdi", "rbp", "sp"]
            .iter()
            .map(|name| name.to_string())
            .chain((8..=15).map(|n| format!("r{n}")))
            .collect(),
    }
}

/// Names that stand alone: flags and the vector registers.
const OTHER_NAMES: [&str; 16] = [
    "xmm0", "xmm1", "xmm2", "xmm3", "d0", "d1", "d2", "d3", "v0", "v1", "q0", "q1", "flags",
    "_mem", "_tmp", "xmm4",
];

/// What a run leaves behind.
#[derive(Debug, PartialEq, Eq)]
struct State {
    registers: BTreeMap<String, u64>,
    others: BTreeMap<String, u64>,
    stores: Vec<(u64, Vec<u8>)>,
}

enum Run {
    Done(State),
    Stopped(String),
}

fn run(arch: Arch, statements: &[IrStatement], seed: u64) -> Run {
    let function = IrFunction {
        entry_address: 0x1000,
        blocks: vec![IrBlock {
            id: 1,
            start_address: 0x1000,
            statements: statements.to_vec(),
            terminator: IrTerminator::Return,
            terminator_site: None,
        }],
        instruction_count: statements.len(),
        unknown_count: 0,
        mnemonics: Default::default(),
        architecture: Default::default(),
    };
    let mut rng = Rng::new(seed ^ 0x5eed);
    let mut window = vec![0u8; WINDOW];
    for chunk in window.chunks_mut(8) {
        chunk.copy_from_slice(&rng.next().to_le_bytes()[..chunk.len()]);
    }
    let mut emulator = Emulator::new(10_000);
    emulator.memory = Memory::with_bytes(0, window);
    let pointers: &[&str] = match arch {
        Arch::Arm64 => &["x20", "x21", "x22"],
        Arch::X86_64 => &["rbx", "r12", "r13"],
    };
    for name in general_registers(arch) {
        let value = match &name[..] {
            "sp" => 0x8000 + rng.below(0x800) * 8,
            name if pointers.contains(&name) => 0x100 + rng.below(0x7000),
            _ => rng.value(),
        };
        emulator.set_register(&name, value);
    }
    for name in OTHER_NAMES {
        emulator.set_register(name, rng.value());
    }
    let outcome = emulator.run(&function);
    match outcome {
        EmulationOutcome::Returned { .. } => {}
        other => return Run::Stopped(format!("{other:?}")),
    }
    let registers = general_registers(arch)
        .into_iter()
        .map(|name| {
            let value = emulator.register(&name);
            (name, value.expect("a register has a value after a run"))
        })
        .collect();
    let others = OTHER_NAMES
        .iter()
        .map(|name| (name.to_string(), emulator.register(name).unwrap_or(0)))
        .collect();
    Run::Done(State {
        registers,
        others,
        stores: emulator.memory.write_log().to_vec(),
    })
}

/// Whether the statement is one the pass forgets everything at and the
/// emulator cannot run: a call or an unlifted instruction. A block is cut
/// there.
fn is_barrier(statement: &IrStatement) -> bool {
    matches!(
        statement,
        IrStatement::Call { .. } | IrStatement::Unknown { .. }
    )
}

fn opaque(expression: &IrExpr) -> bool {
    match expression {
        IrExpr::Value(IrValue::Unknown(_)) | IrExpr::Select { .. } | IrExpr::SegmentAddr { .. } => {
            true
        }
        IrExpr::BinOp { lhs, rhs, .. } => opaque(lhs) || opaque(rhs),
        _ => false,
    }
}

/// A statement whose value the emulator cannot compute (a conditional
/// select, an operand without semantics, a segment address) as one of the
/// values it may have: the same constant on both sides of the comparison.
/// A store to such an address is left out of both.
fn neutralize(statement: &IrStatement) -> Option<IrStatement> {
    let constant = |destination: &str, site: u64| {
        let mut hash = site ^ 0xcbf2_9ce4_8422_2325;
        for byte in destination.bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
        }
        IrExpr::Value(IrValue::Const(hash))
    };
    match statement {
        IrStatement::Assign {
            destination,
            expression,
            site,
        } if opaque(expression) => Some(IrStatement::Assign {
            destination: destination.clone(),
            expression: constant(destination, *site),
            site: *site,
        }),
        IrStatement::Load {
            destination,
            address,
            site,
            ..
        } if opaque(address) => Some(IrStatement::Assign {
            destination: destination.clone(),
            expression: constant(destination, *site),
            site: *site,
        }),
        IrStatement::Store { address, value, .. } if opaque(address) || opaque(value) => None,
        other => Some(other.clone()),
    }
}

/// The pieces of a block between the statements the emulator cannot run.
fn pieces(statements: &[IrStatement]) -> Vec<Vec<IrStatement>> {
    let mut pieces = vec![Vec::new()];
    for statement in statements {
        if is_barrier(statement) {
            pieces.push(Vec::new());
        } else if let Some(statement) = neutralize(statement) {
            pieces.last_mut().unwrap().push(statement);
        }
    }
    pieces.retain(|piece| !piece.is_empty());
    pieces
}

#[derive(Default, Debug)]
struct Tally {
    blocks: u64,
    blocks_without_barrier: u64,
    pieces_compared: u64,
    pieces_stopped: u64,
    statements_before: u64,
    statements_after: u64,
    removed_blocks: u64,
    /// Runs that started at an interior entry (not the first statement of
    /// the block), and those of them compared (the rest stopped).
    entry_runs: u64,
    entry_runs_compared: u64,
}

impl Tally {
    fn add(&mut self, other: &Tally) {
        self.blocks += other.blocks;
        self.blocks_without_barrier += other.blocks_without_barrier;
        self.pieces_compared += other.pieces_compared;
        self.pieces_stopped += other.pieces_stopped;
        self.statements_before += other.statements_before;
        self.statements_after += other.statements_after;
        self.removed_blocks += other.removed_blocks;
        self.entry_runs += other.entry_runs;
        self.entry_runs_compared += other.entry_runs_compared;
    }
}

/// Compare original against simplified on a few random inputs, piece by
/// piece. With `first_only` only the first piece is compared (a run that
/// started at an entry: the pieces after a call or an unlifted
/// instruction are those of the whole-block run).
#[allow(clippy::too_many_arguments)]
fn compare_pieces(
    arch: Arch,
    label: &str,
    original: &[IrStatement],
    simplified: &[IrStatement],
    seed: u64,
    first_only: bool,
    compared: &mut u64,
    stopped: &mut u64,
) {
    let before_pieces = pieces(original);
    let after_pieces = pieces(simplified);
    assert_eq!(
        before_pieces.len(),
        after_pieces.len(),
        "{label}: a statement the pass must keep went away\n{}",
        describe_statements(original, simplified)
    );
    let count = if first_only { 1 } else { usize::MAX };
    for (original_piece, simple) in before_pieces.iter().zip(&after_pieces).take(count) {
        for input in 0..3 {
            let seed = seed.wrapping_mul(31).wrapping_add(input);
            let before = run(arch, original_piece, seed);
            let after = run(arch, simple, seed);
            match (before, after) {
                (Run::Done(before), Run::Done(after)) => {
                    *compared += 1;
                    assert_eq!(
                        before,
                        after,
                        "{label}: seed {seed}: the simplified piece computes something else\n{}",
                        describe_statements(original, simplified)
                    );
                }
                (Run::Done(_), Run::Stopped(why)) => panic!(
                    "{label}: the simplified piece stops where the original runs: {why}\n{}",
                    describe_statements(original, simplified)
                ),
                (Run::Stopped(_), _) => *stopped += 1,
            }
        }
    }
}

/// Compare every block of one function, original against simplified: a run
/// from the start of the block, and a run from each interior entry (the
/// first statement of each segment after the first), each with random
/// registers and memory, comparing the registers and the stores at the end.
fn check_function(arch: Arch, label: &str, function: &IrFunction, seed: u64, tally: &mut Tally) {
    let simplified = simplify(function, &BTreeSet::new());
    for (position, block) in function.blocks.iter().enumerate() {
        let after = &simplified.function.blocks[position].statements;
        let label = format!("{label} block {position}");
        assert!(
            after.len() <= block.statements.len(),
            "{label}: the block grew"
        );
        tally.blocks += 1;
        tally.statements_before += block.statements.len() as u64;
        tally.statements_after += after.len() as u64;
        tally.removed_blocks += u64::from(after.len() < block.statements.len());
        if !block.statements.iter().any(is_barrier) {
            tally.blocks_without_barrier += 1;
        }
        compare_pieces(
            arch,
            &label,
            &block.statements,
            after,
            seed,
            false,
            &mut tally.pieces_compared,
            &mut tally.pieces_stopped,
        );
        // Every target of a branch of the function that is an instruction
        // of this block starts a segment of it (and, with an indirect
        // branch, every instruction does).
        let starts: BTreeSet<u64> = simplified
            .segment_starts
            .iter()
            .filter(|(at, _, _)| *at == position)
            .map(|(_, address, _)| *address)
            .collect();
        for statement in &block.statements {
            let site = site_of(statement);
            let entered = function
                .branch_entries()
                .is_none_or(|entries| entries.contains(&site));
            assert!(
                !entered || starts.contains(&site),
                "{label}: {site:#x} is entered by a branch and starts no segment"
            );
        }
        for (_, address, out_index) in simplified
            .segment_starts
            .iter()
            .filter(|(at, _, _)| *at == position)
            .skip(1)
        {
            let Some(in_index) = block
                .statements
                .iter()
                .position(|statement| site_of(statement) == *address)
            else {
                continue;
            };
            let (mut compared, mut stopped) = (0, 0);
            compare_pieces(
                arch,
                &format!("{label} entered at {address:#x}"),
                &block.statements[in_index..],
                &after[*out_index..],
                seed.wrapping_add(*address),
                true,
                &mut compared,
                &mut stopped,
            );
            tally.entry_runs += compared + stopped;
            tally.entry_runs_compared += compared;
        }
    }
}

fn site_of(statement: &IrStatement) -> u64 {
    match statement {
        IrStatement::Assign { site, .. }
        | IrStatement::Load { site, .. }
        | IrStatement::Store { site, .. }
        | IrStatement::Call { site, .. }
        | IrStatement::Unknown { site, .. } => *site,
    }
}

fn describe_statements(before: &[IrStatement], after: &[IrStatement]) -> String {
    let mut text = String::from("--- lifted\n");
    for statement in before {
        text.push_str(&format!("{statement:?}\n"));
    }
    text.push_str("--- simplified\n");
    for statement in after {
        text.push_str(&format!("{statement:?}\n"));
    }
    text
}

// ---------------------------------------------------------------------------
// The random blocks
// ---------------------------------------------------------------------------

fn random_block(arch: Arch, seed: u64) -> Option<(IrFunction, Vec<DecodedInstruction>)> {
    let mut rng = Rng::new(seed);
    let count = 2 + rng.below(8);
    let mut bytes = Vec::new();
    for _ in 0..count {
        match arch {
            Arch::Arm64 => bytes.extend(arm_instruction(&mut rng).to_le_bytes()),
            Arch::X86_64 => bytes.extend(x86_instruction(&mut rng)),
        }
    }
    bytes.extend(match arch {
        Arch::Arm64 => 0xd65f_03c0u32.to_le_bytes().to_vec(),
        Arch::X86_64 => vec![0xc3],
    });
    let instructions = match arch {
        Arch::Arm64 => damsel_core::decode_aarch64(&bytes, 0x1000, None),
        Arch::X86_64 => damsel_core::decode_x86_64(&bytes, 0x1000, None),
    }
    .ok()?;
    let function = match arch {
        Arch::Arm64 => lift_arm64(&instructions),
        Arch::X86_64 => lift_x86_64(&instructions),
    };
    // One straight-line block that ends in the `ret`.
    let [block] = &function.blocks[..] else {
        return None;
    };
    if block.terminator != IrTerminator::Return {
        return None;
    }
    Some((function, instructions))
}

/// The function with branches into the block: each instruction after the
/// first is an entry with chance one in three, named by the branch of a
/// block of its own; one function in six also has an indirect branch, so
/// that every instruction is an entry.
fn with_entries(function: &IrFunction, seed: u64) -> IrFunction {
    let mut rng = Rng::new(seed ^ 0xe47e_e47e);
    let mut result = function.clone();
    let sites: BTreeSet<u64> = function.blocks[0].statements.iter().map(site_of).collect();
    let mut chosen = Vec::new();
    for site in sites.iter().skip(1) {
        if rng.below(3) == 0 {
            chosen.push(*site);
        }
    }
    let mut next = 0x8000u64;
    for target in chosen {
        result.blocks.push(IrBlock {
            id: result.blocks.len() + 1,
            start_address: next,
            statements: Vec::new(),
            terminator: IrTerminator::Branch(target),
            terminator_site: None,
        });
        next += 4;
    }
    if rng.below(6) == 0 {
        result.blocks.push(IrBlock {
            id: result.blocks.len() + 1,
            start_address: next,
            statements: Vec::new(),
            terminator: IrTerminator::Unknown {
                mnemonic: "br".to_string(),
            },
            terminator_site: None,
        });
    }
    result
}

/// Every instruction of the window is on a line of the pseudocode, or
/// listed as elided.
fn assert_covered(label: &str, function: &IrFunction, instructions: &[DecodedInstruction]) {
    let pseudocode = render_pseudocode(function, Some("f"));
    let named: BTreeSet<u64> = pseudocode
        .lines
        .iter()
        .flat_map(|line| line.source_addresses.iter().copied())
        .chain(pseudocode.elided.iter().map(|entry| entry.address))
        .collect();
    for instruction in instructions {
        assert!(
            named.contains(&instruction.address),
            "{label}: {:#x} {} is on no line:\n{pseudocode:#?}",
            instruction.address,
            instruction.render()
        );
    }
}

fn random_blocks(arch: Arch) -> Tally {
    let first = first_seed();
    let mut total = Tally::default();
    let mut tried = 0u64;
    let mut seed = first;
    while total.blocks < blocks_per_architecture() {
        let this = seed;
        seed += 1;
        tried += 1;
        let Some((function, instructions)) = random_block(arch, this) else {
            continue;
        };
        let label = format!("seed {this}");
        let mut tally = Tally::default();
        let with_entries = with_entries(&function, this);
        check_function(arch, &label, &with_entries, this, &mut tally);
        assert_covered(&label, &function, &instructions);
        total.add(&tally);
    }
    eprintln!(
        "{}: {} blocks ({} tried), {} without a call or unlifted instruction, \
         {} pieces compared, {} stopped in the original; statements {} -> {}, \
         {} blocks got shorter; {} runs started at an interior entry, {} compared",
        if arch == Arch::Arm64 {
            "arm64"
        } else {
            "x86_64"
        },
        total.blocks,
        tried,
        total.blocks_without_barrier,
        total.pieces_compared,
        total.pieces_stopped,
        total.statements_before,
        total.statements_after,
        total.removed_blocks,
        total.entry_runs,
        total.entry_runs_compared,
    );
    let runs = total.pieces_compared + total.pieces_stopped;
    assert!(
        total.pieces_stopped * 2 < runs,
        "most runs stopped: {total:?}"
    );
    total
}

#[test]
fn random_arm64_blocks_compute_the_same() {
    let tally = random_blocks(Arch::Arm64);
    assert!(tally.removed_blocks > 0, "the pass did nothing: {tally:?}");
}

#[test]
fn random_x86_64_blocks_compute_the_same() {
    let tally = random_blocks(Arch::X86_64);
    assert!(tally.removed_blocks > 0, "the pass did nothing: {tally:?}");
}

// ---------------------------------------------------------------------------
// The fixtures
// ---------------------------------------------------------------------------

struct Function {
    label: String,
    arch: Arch,
    instructions: Vec<DecodedInstruction>,
}

fn macho_functions(fixture: &str) -> Vec<Function> {
    let image = damsel_macho::load(support::fixture(fixture)).unwrap();
    let request = |target| DisassemblyRequestV2 {
        target,
        range: None,
        limit: DisassemblyLimit::Unlimited,
        options: DisassemblyOptions {
            include_annotations: true,
            include_value_flow: false,
        },
    };
    let mut functions = Vec::new();
    let mut names: Vec<&str> = image
        .symbols()
        .iter()
        .filter(|symbol| {
            symbol.defined
                && symbol.kind == damsel_core::SymbolKind::Text
                && symbol
                    .section
                    .as_deref()
                    .is_some_and(|section| section.ends_with("__text"))
        })
        .map(|symbol| symbol.name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    for name in names {
        let target = DisassemblyTarget::Symbol(name.to_string());
        if let Ok(result) = damsel_macho::disassemble_v2(&image, &request(target)) {
            functions.push(Function {
                label: format!("{fixture}:{name}"),
                arch: Arch::Arm64,
                instructions: result.instructions,
            });
        }
    }
    let result = damsel_macho::disassemble_v2(
        &image,
        &request(DisassemblyTarget::Section("__text".to_string())),
    )
    .unwrap();
    functions.push(Function {
        label: format!("{fixture}:__text"),
        arch: Arch::Arm64,
        instructions: result.instructions,
    });
    functions
}

fn elf_functions(fixture: &str) -> Vec<Function> {
    let image = damsel_elf::load(support::fixture(fixture)).unwrap();
    let arch = if fixture.contains("aarch64") || fixture.contains("arm64") {
        Arch::Arm64
    } else {
        Arch::X86_64
    };
    let mut symbols = image.text_symbols();
    symbols.sort_by_key(|symbol| (symbol.address, symbol.name.clone()));
    symbols.dedup_by_key(|symbol| symbol.address);
    symbols
        .into_iter()
        .filter(|symbol| symbol.size > 0)
        .filter_map(|symbol| {
            let bytes = image.read_at_vaddr(symbol.address, symbol.size as usize)?;
            let instructions = match arch {
                Arch::Arm64 => damsel_core::decode_aarch64(bytes, symbol.address, None),
                Arch::X86_64 => damsel_core::decode_x86_64(bytes, symbol.address, None),
            }
            .ok()?;
            Some(Function {
                label: format!("{fixture}:{}", symbol.name),
                arch,
                instructions,
            })
        })
        .collect()
}

fn fixture_functions() -> Vec<Function> {
    let mut functions = Vec::new();
    for fixture in [
        "arm64-symbolized",
        "arm64-stripped",
        "semantic-switch",
        "objc-sample",
        "swift-sample",
        "adversarial/swift-rich-arm64",
    ] {
        functions.extend(macho_functions(fixture));
    }
    for fixture in ["elf-aarch64-sample", "elf-x86_64-sample"] {
        functions.extend(elf_functions(fixture));
    }
    functions
}

#[test]
fn every_fixture_block_computes_the_same() {
    let mut total = Tally::default();
    let mut functions = 0;
    for function in fixture_functions() {
        let lifted = match function.arch {
            Arch::Arm64 => lift_arm64(&function.instructions),
            Arch::X86_64 => lift_x86_64(&function.instructions),
        };
        functions += 1;
        let mut tally = Tally::default();
        check_function(function.arch, &function.label, &lifted, 7, &mut tally);
        total.add(&tally);
        assert_covered(&function.label, &lifted, &function.instructions);
    }
    eprintln!("fixtures: {functions} functions; {total:?}");
    assert!(functions > 30);
    assert!(total.pieces_compared > 100, "{total:?}");
}
