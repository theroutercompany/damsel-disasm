use crate::{
    Annotation, DecodedInstruction, DisassemblyLimit, DisassemblyOptions, Operand, Reference,
};
use capstone::arch;
use capstone::arch::ArchDetail;
use capstone::arch::arm64::{Arm64CC, Arm64Extender, Arm64Operand, Arm64OperandType, Arm64Shift};
use capstone::prelude::*;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("unsupported architecture for decoder")]
    UnsupportedArchitecture,
    #[error("invalid instruction stream: {0}")]
    InvalidInstruction(String),
}

trait InstructionDecoder {
    fn decode(
        &self,
        bytes: &[u8],
        start_address: u64,
        limit: DisassemblyLimit,
        options: DisassemblyOptions,
    ) -> Result<Vec<DecodedInstruction>, DecodeError>;
}

pub(crate) fn decode_aarch64(
    bytes: &[u8],
    start_address: u64,
    max_instructions: Option<usize>,
) -> Result<Vec<DecodedInstruction>, DecodeError> {
    decode_aarch64_with_limit(
        bytes,
        start_address,
        max_instructions
            .map(DisassemblyLimit::Instructions)
            .unwrap_or(DisassemblyLimit::Unlimited),
        DisassemblyOptions::default(),
    )
}

pub fn decode_aarch64_with_limit(
    bytes: &[u8],
    start_address: u64,
    limit: DisassemblyLimit,
    options: DisassemblyOptions,
) -> Result<Vec<DecodedInstruction>, DecodeError> {
    Bad64Decoder.decode(bytes, start_address, limit, options)
}

pub fn decode_aarch64_v2(
    bytes: &[u8],
    start_address: u64,
    limit: DisassemblyLimit,
    options: DisassemblyOptions,
) -> Result<Vec<DecodedInstruction>, DecodeError> {
    decode_aarch64_with_limit(bytes, start_address, limit, options)
}

/// Instructions asked of Capstone per call. Capstone allocates its
/// result for a whole call at once, about 2 KB per instruction with
/// detail on, so one call over a large window costs gigabytes; the
/// decoded output does not depend on this number.
const INSTRUCTIONS_PER_CALL: usize = 1024;

struct Bad64Decoder;

impl InstructionDecoder for Bad64Decoder {
    fn decode(
        &self,
        bytes: &[u8],
        start_address: u64,
        limit: DisassemblyLimit,
        options: DisassemblyOptions,
    ) -> Result<Vec<DecodedInstruction>, DecodeError> {
        let cs = Capstone::new()
            .arm64()
            .mode(arch::arm64::ArchMode::Arm)
            .detail(true)
            .build()
            .map_err(|err| DecodeError::InvalidInstruction(err.to_string()))?;
        let instruction_cap = limit.instruction_cap().unwrap_or(usize::MAX);
        let mut instructions = Vec::new();
        let mut offset = 0;

        // Capstone stops at the first word it cannot decode. Record that
        // word as an `.inst` entry and resume after it, so a data word
        // inside code does not hide the instructions behind it.
        while offset < bytes.len() && instructions.len() < instruction_cap {
            let wanted = (instruction_cap - instructions.len()).min(INSTRUCTIONS_PER_CALL);
            let insns = cs
                .disasm_count(
                    &bytes[offset..],
                    start_address.wrapping_add(offset as u64),
                    wanted,
                )
                .map_err(|err| DecodeError::InvalidInstruction(err.to_string()))?;
            for insn in insns.iter() {
                instructions.push(decode_arm64_instruction(&cs, insn, start_address, options)?);
                offset += insn.bytes().len();
            }
            if insns.len() == wanted {
                // The call ended at its count, not at a word it could
                // not decode.
                continue;
            }
            if offset >= bytes.len() {
                break;
            }
            let Some(word) = bytes.get(offset..offset + 4) else {
                break;
            };
            instructions.push(undecodable_word(
                start_address.wrapping_add(offset as u64),
                word,
                start_address,
                options,
            ));
            offset += 4;
        }

        Ok(instructions)
    }
}

fn decode_arm64_instruction(
    cs: &Capstone,
    insn: &capstone::Insn<'_>,
    start_address: u64,
    options: DisassemblyOptions,
) -> Result<DecodedInstruction, DecodeError> {
    let mnemonic = insn.mnemonic().unwrap_or("unknown").to_string();
    let detail = cs
        .insn_detail(insn)
        .map_err(|err| DecodeError::InvalidInstruction(err.to_string()))?;
    // Wave 5A.3: enabling capstone's x86 backend makes ArchDetail
    // multi-variant; the arm64 decoder rejects other architectures
    // explicitly instead of assuming exhaustiveness.
    let arm64_detail = match detail.arch_detail() {
        ArchDetail::Arm64Detail(arm64_detail) => arm64_detail,
        _ => {
            return Err(DecodeError::InvalidInstruction(
                "non-arm64 architecture detail in arm64 decoder".to_string(),
            ));
        }
    };
    // capstone 0.14 builds system-class operands (system registers, PSTATE
    // fields, SYS operations, barrier options) by reading values from the C
    // operand union as Rust enums that do not contain them. That is
    // undefined behaviour inside `operands()` itself, so the class is
    // decided from the instruction word first and those operands are built
    // from capstone's operand text instead.
    let word = opcode_from_bytes(insn.bytes());
    let system_operands = is_system_instruction(word)
        .then(|| system_instruction_operands(word, insn.op_str().unwrap_or("")));
    let arm64_operands = if system_operands.is_some() {
        Vec::new()
    } else {
        arm64_detail.operands().collect::<Vec<_>>()
    };
    let direct_control_target =
        direct_control_target_operand_index(cs, &detail, &mnemonic, &arm64_operands);
    let mut operands =
        system_operands.unwrap_or_else(|| Vec::with_capacity(arm64_operands.len() + 1));
    for (index, operand) in arm64_operands.iter().enumerate() {
        operands.push(map_operand(
            cs,
            &mnemonic,
            arm64_detail.writeback(),
            direct_control_target.map(|(target_index, _)| target_index),
            index,
            operand,
        ));
        operands.extend(trailing_immediate_shift(&mnemonic, operand));
    }
    operands.extend(condition_operand(&mnemonic, arm64_detail.cc()));
    let derivation = derive_references(cs, &detail, &mnemonic, &arm64_operands);
    let mut references = derivation.references;
    let mut annotations = Vec::new();

    if options.include_annotations && insn.address() == start_address {
        annotations.push(Annotation::Note("range start".to_string()));
    }
    if options.include_annotations {
        for note in derivation.notes {
            annotations.push(Annotation::Note(note));
        }
    }

    if references.is_empty() {
        references.shrink_to_fit();
    }

    Ok(DecodedInstruction {
        address: insn.address(),
        size: insn.bytes().len().try_into().unwrap_or(4),
        opcode: opcode_from_bytes(insn.bytes()),
        mnemonic,
        operands,
        recovered_values: Vec::new(),
        references,
        annotations,
    })
}

/// A 4-byte word that does not decode. `semantics::arm64` classifies the
/// `.inst` mnemonic as a trap: executing it raises an undefined-instruction
/// exception.
fn undecodable_word(
    address: u64,
    word: &[u8],
    start_address: u64,
    options: DisassemblyOptions,
) -> DecodedInstruction {
    let opcode = opcode_from_bytes(word);
    let mut annotations = Vec::new();
    if options.include_annotations && address == start_address {
        annotations.push(Annotation::Note("range start".to_string()));
    }
    DecodedInstruction {
        address,
        size: 4,
        opcode,
        mnemonic: ".inst".to_string(),
        operands: vec![Operand::ImmediateUnsigned(u64::from(opcode))],
        recovered_values: Vec::new(),
        references: Vec::new(),
        annotations,
    }
}

struct ReferenceDerivation {
    references: Vec<Reference>,
    notes: Vec<String>,
}

fn derive_references(
    cs: &Capstone,
    detail: &InsnDetail<'_>,
    mnemonic: &str,
    operands: &[Arm64Operand],
) -> ReferenceDerivation {
    let mut references = Vec::new();
    let mut notes = Vec::new();
    let lower = mnemonic.to_ascii_lowercase();
    let is_call_group = has_group(cs, detail, "call");
    let is_jump_group = has_group(cs, detail, "jump");
    let is_page_materialization = lower == "adr" || lower == "adrp";
    let is_call_like = is_call_group || is_call_mnemonic(&lower);
    let is_branch_like = is_jump_group || is_relative_branch(&lower);
    let is_control_flow = is_call_like || is_branch_like;
    let direct_control_target =
        direct_control_target_operand(operands, is_call_like, is_branch_like)
            .map(|(_, target)| target);

    for operand in operands {
        if let Arm64OperandType::Imm(value) = operand.op_type
            && !is_control_flow
        {
            let target = address_from_arm64_immediate(value);
            if is_page_materialization {
                push_reference(&mut references, Reference::Page { target });
            } else if is_literal_data_reference_mnemonic(&lower) {
                push_reference(&mut references, Reference::Data { target });
            }
        }
    }

    if is_control_flow
        && is_indirect_control(&lower)
        && let Some((via, memory_indirect)) = indirect_control_target_operand(cs, operands)
    {
        let reference = if is_call_like {
            Reference::IndirectCall { via: via.clone() }
        } else {
            Reference::IndirectBranch { via: via.clone() }
        };
        push_reference(&mut references, reference);
        let kind = if is_call_like {
            "indirect call"
        } else {
            "indirect branch"
        };
        if memory_indirect {
            push_note(&mut notes, format!("{kind} via [{via}]"));
        } else {
            push_note(&mut notes, format!("{kind} via {via}"));
        }
    }

    if let Some(target) = direct_control_target {
        let reference = if is_call_like {
            Reference::Call { target }
        } else {
            Reference::Branch { target }
        };
        push_reference(&mut references, reference);
    }

    if references.is_empty() && is_control_flow && !is_targetless_terminal(&lower) {
        push_note(
            &mut notes,
            format!("control-flow target unresolved ({mnemonic})"),
        );
    }

    ReferenceDerivation { references, notes }
}

fn indirect_control_target_operand(
    cs: &Capstone,
    operands: &[Arm64Operand],
) -> Option<(String, bool)> {
    operands.iter().find_map(|operand| match operand.op_type {
        Arm64OperandType::Reg(register) => Some((
            cs.reg_name(register)
                .unwrap_or_else(|| format!("{register:?}")),
            false,
        )),
        Arm64OperandType::Mem(mem) => Some((
            cs.reg_name(mem.base())
                .unwrap_or_else(|| format!("{:?}", mem.base())),
            true,
        )),
        _ => None,
    })
}

fn direct_control_target_operand_index(
    cs: &Capstone,
    detail: &InsnDetail<'_>,
    mnemonic: &str,
    operands: &[Arm64Operand],
) -> Option<(usize, u64)> {
    let lower = mnemonic.to_ascii_lowercase();
    let is_call_like = has_group(cs, detail, "call") || is_call_mnemonic(&lower);
    let is_branch_like = has_group(cs, detail, "jump") || is_relative_branch(&lower);
    direct_control_target_operand(operands, is_call_like, is_branch_like)
}

fn direct_control_target_operand(
    operands: &[Arm64Operand],
    is_call_like: bool,
    is_branch_like: bool,
) -> Option<(usize, u64)> {
    if !is_call_like && !is_branch_like {
        return None;
    }

    operands
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(index, operand)| match operand.op_type {
            Arm64OperandType::Imm(value) => Some((index, address_from_arm64_immediate(value))),
            _ => None,
        })
        .next()
}

fn address_from_arm64_immediate(value: i64) -> u64 {
    value as u64
}

fn has_group(cs: &Capstone, detail: &InsnDetail<'_>, expected: &str) -> bool {
    detail.groups().iter().any(|group| {
        cs.group_name(*group)
            .as_deref()
            .map(|name| name.eq_ignore_ascii_case(expected))
            .unwrap_or(false)
    })
}

fn push_reference(target: &mut Vec<Reference>, reference: Reference) {
    if !target.contains(&reference) {
        target.push(reference);
    }
}

fn push_note(target: &mut Vec<String>, note: String) {
    if !target.iter().any(|existing| existing == &note) {
        target.push(note);
    }
}

fn is_relative_branch(mnemonic: &str) -> bool {
    mnemonic == "b"
        || mnemonic.starts_with("b.")
        || mnemonic.starts_with("bc.")
        || mnemonic == "cbz"
        || mnemonic == "cbnz"
        || mnemonic == "tbz"
        || mnemonic == "tbnz"
}

fn is_call_mnemonic(mnemonic: &str) -> bool {
    matches!(
        mnemonic,
        "bl" | "blr" | "blraa" | "blraaz" | "blrab" | "blrabz"
    )
}

fn is_literal_data_reference_mnemonic(mnemonic: &str) -> bool {
    matches!(mnemonic, "ldr" | "ldrsw" | "prfm")
}

fn is_indirect_control(mnemonic: &str) -> bool {
    matches!(
        mnemonic,
        "blr"
            | "br"
            | "blraa"
            | "blraaz"
            | "blrab"
            | "blrabz"
            | "braa"
            | "braaz"
            | "brab"
            | "brabz"
    )
}

fn is_targetless_terminal(mnemonic: &str) -> bool {
    matches!(
        mnemonic,
        "ret" | "eret" | "eretaa" | "eretab" | "drps" | "retaa" | "retab" | "brk" | "hlt" | "udf"
    )
}

fn map_operand(
    cs: &Capstone,
    mnemonic: &str,
    writeback: bool,
    direct_control_target_index: Option<usize>,
    operand_index: usize,
    operand: &Arm64Operand,
) -> Operand {
    let lower = mnemonic.to_ascii_lowercase();
    match operand.op_type {
        Arm64OperandType::Reg(register) => {
            let register = cs
                .reg_name(register)
                .unwrap_or_else(|| format!("{register:?}"));
            if let Some(shift) = arm64_register_modifier_text(operand.shift, operand.ext) {
                Operand::ShiftedRegister { register, shift }
            } else {
                Operand::Register(register)
            }
        }
        Arm64OperandType::Imm(value) => {
            let is_direct_control_target = direct_control_target_index == Some(operand_index);
            if ((is_call_mnemonic(&lower) || is_relative_branch(&lower))
                && is_direct_control_target)
                || lower == "adr"
                || lower == "adrp"
            {
                Operand::Label(address_from_arm64_immediate(value))
            } else {
                let value = match folded_immediate_shift(&lower, operand.shift) {
                    Some(amount) => value << amount,
                    None => value,
                };
                if value < 0 {
                    Operand::ImmediateSigned(value)
                } else {
                    Operand::ImmediateUnsigned(value as u64)
                }
            }
        }
        Arm64OperandType::Mem(mem) => Operand::Memory {
            base: cs
                .reg_name(mem.base())
                .unwrap_or_else(|| format!("{:?}", mem.base())),
            index: cs.reg_name(mem.index()),
            index_modifier: cs
                .reg_name(mem.index())
                .and_then(|_| arm64_register_modifier_text(operand.shift, operand.ext)),
            displacement: i64::from(mem.disp()),
            writeback: writeback.then(|| "!".to_string()),
        },
        Arm64OperandType::Fp(value) => Operand::Other(format!("#{value}")),
        Arm64OperandType::Cimm(value) => Operand::ImmediateSigned(value),
        Arm64OperandType::RegMrs(sysreg) | Arm64OperandType::RegMsr(sysreg) => {
            Operand::SystemRegister(format!("{sysreg:?}"))
        }
        Arm64OperandType::Pstate(value) => Operand::Other(format!("{value:?}")),
        Arm64OperandType::Sys(value) => Operand::Other(format!("{value:?}")),
        Arm64OperandType::Prefetch(value) => Operand::Other(format!("{value:?}")),
        Arm64OperandType::Barrier(value) => Operand::Other(format!("{value:?}")),
        Arm64OperandType::SVCR(value) => Operand::Other(format!("{value:?}")),
        Arm64OperandType::SMEIndex(value) => Operand::Other(format!("{value:?}")),
        Arm64OperandType::Invalid => Operand::Other("<invalid>".to_string()),
    }
}

/// The system instruction class: bits 31..22 are `1101010100`. It holds
/// hints, barriers, PSTATE writes, SYS/SYSL with their DC/IC/AT/TLBI
/// aliases, and MRS/MSR, which are the only instructions capstone gives
/// system-register, PSTATE, SYS, barrier or SVCR operands.
fn is_system_instruction(word: u32) -> bool {
    word & 0xffc0_0000 == 0xd500_0000
}

/// Operands of a system-class instruction, from capstone's operand text
/// (`x0, tpidr_el0`, `daifset, #2`, `zva, x0`, `#3, c15, c2, #1, x0`).
/// The text names unknown system registers by their encoded fields
/// (`s3_0_c15_c2_1`), as other disassemblers do.
fn system_instruction_operands(word: u32, op_str: &str) -> Vec<Operand> {
    // MRS and the register form of MSR have op0 (bits 20..19) of 2 or 3.
    // L (bit 21) puts the system register second (MRS) or first (MSR).
    let system_register_index =
        (word & 0xffd0_0000 == 0xd510_0000).then_some(usize::from(word & (1 << 21) != 0));
    op_str
        .split(", ")
        .filter(|token| !token.is_empty())
        .enumerate()
        .map(|(index, token)| {
            if system_register_index == Some(index) {
                Operand::SystemRegister(token.to_string())
            } else if let Some(value) = token.strip_prefix('#').and_then(parse_unsigned) {
                Operand::ImmediateUnsigned(value)
            } else if is_general_register(token) {
                Operand::Register(token.to_string())
            } else {
                Operand::Other(token.to_string())
            }
        })
        .collect()
}

fn parse_unsigned(text: &str) -> Option<u64> {
    match text.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

fn is_general_register(token: &str) -> bool {
    matches!(token, "xzr" | "wzr" | "sp" | "wsp")
        || token
            .strip_prefix(['x', 'w'])
            .and_then(|number| number.parse::<u8>().ok())
            .is_some_and(|number| number <= 30)
}

/// Capstone attaches an immediate's shift to the operand. The mov-wide
/// family keeps its 16-bit payload and carries the lane shift as a
/// trailing `lsl #n` operand, the shape the mov-wide value flow reads.
/// Every other `lsl` (add/sub immediates) is applied to the value. Other
/// shift kinds (`msl`) are not a plain shift and stay a trailing operand.
fn folded_immediate_shift(lower: &str, shift: Arm64Shift) -> Option<u32> {
    match shift {
        Arm64Shift::Lsl(amount) if !matches!(lower, "movz" | "movk" | "movn") => Some(amount),
        _ => None,
    }
}

fn trailing_immediate_shift(mnemonic: &str, operand: &Arm64Operand) -> Option<Operand> {
    if !matches!(operand.op_type, Arm64OperandType::Imm(_))
        || folded_immediate_shift(&mnemonic.to_ascii_lowercase(), operand.shift).is_some()
    {
        return None;
    }
    arm64_shift_text(operand.shift).map(Operand::Other)
}

/// Capstone keeps the condition code in the instruction detail, not in an
/// operand. Relative branches (`b.eq`, `bc.ne`) already spell it in the
/// mnemonic; every other conditional instruction gets it as its last operand.
fn condition_operand(mnemonic: &str, cc: Arm64CC) -> Option<Operand> {
    if is_relative_branch(&mnemonic.to_ascii_lowercase()) {
        return None;
    }
    let name = match cc {
        Arm64CC::ARM64_CC_INVALID => return None,
        Arm64CC::ARM64_CC_EQ => "eq",
        Arm64CC::ARM64_CC_NE => "ne",
        Arm64CC::ARM64_CC_HS => "hs",
        Arm64CC::ARM64_CC_LO => "lo",
        Arm64CC::ARM64_CC_MI => "mi",
        Arm64CC::ARM64_CC_PL => "pl",
        Arm64CC::ARM64_CC_VS => "vs",
        Arm64CC::ARM64_CC_VC => "vc",
        Arm64CC::ARM64_CC_HI => "hi",
        Arm64CC::ARM64_CC_LS => "ls",
        Arm64CC::ARM64_CC_GE => "ge",
        Arm64CC::ARM64_CC_LT => "lt",
        Arm64CC::ARM64_CC_GT => "gt",
        Arm64CC::ARM64_CC_LE => "le",
        Arm64CC::ARM64_CC_AL => "al",
        Arm64CC::ARM64_CC_NV => "nv",
    };
    Some(Operand::Condition(name.to_string()))
}

fn arm64_register_modifier_text(shift: Arm64Shift, extender: Arm64Extender) -> Option<String> {
    if let Some(kind) = arm64_extender_text(extender) {
        return Some(match arm64_shift_amount(shift) {
            Some(amount) => format!("{kind} #{amount}"),
            None => kind.to_string(),
        });
    }
    arm64_shift_text(shift)
}

fn arm64_shift_text(shift: Arm64Shift) -> Option<String> {
    let (kind, amount) = match shift {
        Arm64Shift::Invalid => return None,
        Arm64Shift::Lsl(amount) => ("lsl", amount),
        Arm64Shift::Msl(amount) => ("msl", amount),
        Arm64Shift::Lsr(amount) => ("lsr", amount),
        Arm64Shift::Asr(amount) => ("asr", amount),
        Arm64Shift::Ror(amount) => ("ror", amount),
    };
    Some(format!("{kind} #{amount}"))
}

fn arm64_shift_amount(shift: Arm64Shift) -> Option<u32> {
    match shift {
        Arm64Shift::Invalid => None,
        Arm64Shift::Lsl(amount)
        | Arm64Shift::Msl(amount)
        | Arm64Shift::Lsr(amount)
        | Arm64Shift::Asr(amount)
        | Arm64Shift::Ror(amount) => Some(amount),
    }
}

fn arm64_extender_text(extender: Arm64Extender) -> Option<&'static str> {
    match extender {
        Arm64Extender::ARM64_EXT_INVALID => None,
        Arm64Extender::ARM64_EXT_UXTB => Some("uxtb"),
        Arm64Extender::ARM64_EXT_UXTH => Some("uxth"),
        Arm64Extender::ARM64_EXT_UXTW => Some("uxtw"),
        Arm64Extender::ARM64_EXT_UXTX => Some("uxtx"),
        Arm64Extender::ARM64_EXT_SXTB => Some("sxtb"),
        Arm64Extender::ARM64_EXT_SXTH => Some("sxth"),
        Arm64Extender::ARM64_EXT_SXTW => Some("sxtw"),
        Arm64Extender::ARM64_EXT_SXTX => Some("sxtx"),
    }
}

fn opcode_from_bytes(bytes: &[u8]) -> u32 {
    let mut opcode = [0u8; 4];
    for (index, byte) in bytes.iter().copied().enumerate().take(4) {
        opcode[index] = byte;
    }
    u32::from_le_bytes(opcode)
}

// ---------------------------------------------------------------------------
// x86-64 decoder (RE Power Wave 5A.5): maps Capstone x86 detail onto the
// shared DecodedInstruction model. Operand and reference vocabularies are
// the same ones the arm64 mapper emits, so downstream analysis consumes
// both ISAs unchanged.
// ---------------------------------------------------------------------------

pub fn decode_x86_64(
    bytes: &[u8],
    start_address: u64,
    max_instructions: Option<usize>,
) -> Result<Vec<DecodedInstruction>, DecodeError> {
    decode_x86_64_with_limit(
        bytes,
        start_address,
        max_instructions
            .map(DisassemblyLimit::Instructions)
            .unwrap_or(DisassemblyLimit::Unlimited),
        DisassemblyOptions::default(),
    )
}

pub fn decode_x86_64_with_limit(
    bytes: &[u8],
    start_address: u64,
    limit: DisassemblyLimit,
    options: DisassemblyOptions,
) -> Result<Vec<DecodedInstruction>, DecodeError> {
    let cs = Capstone::new()
        .x86()
        .mode(arch::x86::ArchMode::Mode64)
        .detail(true)
        .build()
        .map_err(|err| DecodeError::InvalidInstruction(err.to_string()))?;
    // A byte budget counts bytes from the start address: x86 instructions
    // are 1 to 15 bytes, so it cannot become a count of 4-byte words.
    let (instruction_cap, byte_budget) = match limit {
        DisassemblyLimit::Instructions(count) => (count, u64::MAX),
        DisassemblyLimit::Bytes(bytes) => (usize::MAX, bytes as u64),
        DisassemblyLimit::Unlimited => (usize::MAX, u64::MAX),
    };
    let mut instructions = Vec::new();
    let mut offset = 0usize;

    // Capstone stops at the first byte it cannot decode. Record that byte
    // as a one-byte `.byte` entry and resume at the next byte, so data
    // inside code does not hide the instructions behind it. Data entries
    // count against the instruction cap and the byte budget.
    loop {
        if instructions.len() >= instruction_cap || offset as u64 >= byte_budget {
            return Ok(instructions);
        }
        let wanted = (instruction_cap - instructions.len()).min(INSTRUCTIONS_PER_CALL);
        let insns = cs
            .disasm_count(
                &bytes[offset..],
                start_address.wrapping_add(offset as u64),
                wanted,
            )
            .map_err(|err| DecodeError::InvalidInstruction(err.to_string()))?;
        for insn in insns.iter() {
            if offset as u64 >= byte_budget {
                return Ok(instructions);
            }
            instructions.push(decode_x86_instruction(&cs, insn, start_address, options)?);
            offset += insn.bytes().len();
        }
        if insns.len() == wanted {
            // The call ended at its count, not at a byte it could not
            // decode.
            continue;
        }
        if offset >= bytes.len()
            || instructions.len() >= instruction_cap
            || offset as u64 >= byte_budget
        {
            return Ok(instructions);
        }
        instructions.push(undecodable_byte(
            start_address.wrapping_add(offset as u64),
            bytes[offset],
            start_address,
            options,
        ));
        offset += 1;
    }
}

fn decode_x86_instruction(
    cs: &Capstone,
    insn: &capstone::Insn<'_>,
    start_address: u64,
    options: DisassemblyOptions,
) -> Result<DecodedInstruction, DecodeError> {
    use capstone::arch::x86::{X86Operand, X86OperandType};

    let mnemonic = insn.mnemonic().unwrap_or("unknown").to_string();
    let lower = mnemonic.to_ascii_lowercase();
    let transfer = crate::semantics_x86_64::strip_prefixes(&lower);
    let detail = cs
        .insn_detail(insn)
        .map_err(|err| DecodeError::InvalidInstruction(err.to_string()))?;
    let ArchDetail::X86Detail(x86_detail) = detail.arch_detail() else {
        return Err(DecodeError::InvalidInstruction(
            "non-x86 architecture detail in x86_64 decoder".to_string(),
        ));
    };
    let x86_operands: Vec<X86Operand> = x86_detail.operands().collect();

    let reg_name =
        |register: capstone::RegId| -> String { cs.reg_name(register).unwrap_or_default() };

    // Control-flow classification with operand-derived directness.
    let is_call = matches!(transfer, "call" | "lcall");
    let is_jump = matches!(transfer, "jmp" | "ljmp");
    let is_conditional = crate::semantics_x86_64::is_conditional_branch(&lower);
    let mut direct_target: Option<u64> = None;
    let mut indirect_via: Option<String> = None;
    for operand in &x86_operands {
        match operand.op_type {
            X86OperandType::Imm(value) if is_call || is_jump || is_conditional => {
                if value >= 0 {
                    direct_target = Some(value as u64);
                }
            }
            X86OperandType::Reg(register)
                if (is_call || is_jump) && direct_target.is_none() =>
            {
                indirect_via = Some(reg_name(register));
            }
            X86OperandType::Mem(ref mem)
                if (is_call || is_jump) && direct_target.is_none() =>
            {
                indirect_via = Some(format_memory_operand(&reg_name, mem));
            }
            _ => {}
        }
    }

    let mut references = Vec::new();
    if is_call {
        match (direct_target, &indirect_via) {
            (Some(target), _) => references.push(Reference::Call { target }),
            (None, Some(via)) => references.push(Reference::IndirectCall { via: via.clone() }),
            _ => {}
        }
    } else if is_jump || is_conditional {
        match (direct_target, &indirect_via) {
            (Some(target), _) => references.push(Reference::Branch { target }),
            (None, Some(via)) => references.push(Reference::IndirectBranch { via: via.clone() }),
            _ => {}
        }
    }

    // RIP-relative memory references resolve to absolute data targets.
    for operand in &x86_operands {
        if let X86OperandType::Mem(ref mem) = operand.op_type {
            let base = reg_name(mem.base());
            if base == "rip" {
                let next_ip = insn.address() + insn.bytes().len() as u64;
                let target = next_ip.wrapping_add_signed(i64::from(mem.disp()));
                references.push(Reference::Data { target });
            }
        }
    }

    let mut operands = Vec::with_capacity(x86_operands.len());
    for operand in &x86_operands {
        operands.push(match operand.op_type {
            X86OperandType::Reg(register) => Operand::Register(reg_name(register)),
            X86OperandType::Imm(value) => {
                let is_control_target = (is_call || is_jump || is_conditional)
                    && direct_target == Some(value.max(0) as u64);
                if is_control_target && value >= 0 {
                    Operand::Label(value as u64)
                } else if value < 0 {
                    Operand::ImmediateSigned(value)
                } else {
                    Operand::ImmediateUnsigned(value as u64)
                }
            }
            X86OperandType::Mem(ref mem) => Operand::Memory {
                base: segmented_base(
                    reg_name(mem.segment()),
                    reg_name(mem.base()),
                    cs.reg_name(mem.index()).is_some(),
                ),
                index: cs.reg_name(mem.index()),
                index_modifier: (mem.scale() > 1)
                    .then(|| format!("*{}", mem.scale()))
                    .or_else(|| None),
                displacement: i64::from(mem.disp()),
                writeback: None,
            },
            _ => Operand::Other(format!("{}", operand.size)),
        });
    }

    let mut annotations = Vec::new();
    if options.include_annotations && insn.address() == start_address {
        annotations.push(Annotation::Note("range start".to_string()));
    }

    Ok(DecodedInstruction {
        address: insn.address(),
        size: insn.bytes().len().try_into().unwrap_or(1),
        opcode: 0, // x86 has no fixed 32-bit opcode word; bytes carry it
        mnemonic,
        operands,
        recovered_values: Vec::new(),
        references,
        annotations,
    })
}

/// A byte that does not decode. Decoding resumes at the next byte: x86
/// instructions have no fixed length, so the byte is data or the start of
/// an instruction capstone does not know.
fn undecodable_byte(
    address: u64,
    byte: u8,
    start_address: u64,
    options: DisassemblyOptions,
) -> DecodedInstruction {
    let mut annotations = Vec::new();
    if options.include_annotations && address == start_address {
        annotations.push(Annotation::Note("range start".to_string()));
    }
    DecodedInstruction {
        address,
        size: 1,
        opcode: 0,
        mnemonic: ".byte".to_string(),
        operands: vec![Operand::ImmediateUnsigned(u64::from(byte))],
        recovered_values: Vec::new(),
        references: Vec::new(),
        annotations,
    }
}

/// In 64-bit mode only an `fs` or `gs` override changes the address: it adds
/// the thread-local segment base. `fs:[0x28]` gets base `fs`, which the IR
/// reads as a segment-relative address. With a base or index register the
/// base is spelled `fs:rax` (or `fs:`), which no consumer reads as a plain
/// register.
fn segmented_base(segment: String, base: String, has_index: bool) -> String {
    match segment.as_str() {
        "fs" | "gs" if base.is_empty() && !has_index => segment,
        "fs" | "gs" => format!("{segment}:{base}"),
        _ => base,
    }
}

fn format_memory_operand(
    reg_name: &impl Fn(capstone::RegId) -> String,
    mem: &capstone::arch::x86::X86OpMem,
) -> String {
    let base = reg_name(mem.base());
    let index = reg_name(mem.index());
    if index.is_empty() {
        format!("[{base}+{}]", mem.disp())
    } else {
        format!("[{base}+{index}*{}]", mem.scale())
    }
}
