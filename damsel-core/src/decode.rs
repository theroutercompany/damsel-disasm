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
        let cs = arm64_capstone()?;
        let instruction_cap = limit.instruction_cap().unwrap_or(usize::MAX);
        decode_arm64_words(
            &cs,
            bytes,
            start_address,
            instruction_cap,
            options,
            Some(WORD_MEMO.get_or_init(WordMemo::new)),
        )
    }
}

fn arm64_capstone() -> Result<Capstone, DecodeError> {
    Capstone::new()
        .arm64()
        .mode(arch::arm64::ArchMode::Arm)
        .detail(true)
        .build()
        .map_err(|err| DecodeError::InvalidInstruction(err.to_string()))
}

/// Slots of the memo. A word has two slots it may take; a word that
/// finds both taken by other words is not remembered. The slot count
/// bounds the remembered instructions for the whole process.
const WORD_MEMO_SLOTS: usize = 1 << 16;

static WORD_MEMO: std::sync::OnceLock<WordMemo> = std::sync::OnceLock::new();

/// Decoded instruction words whose decoding does not depend on their
/// address ([`is_pc_relative`] is false), so a later copy of the same
/// word takes the remembered instruction with its own address instead
/// of going through Capstone. `None` remembers a word that does not
/// decode. Entries carry their notes; a decode without notes drops them
/// from its copy, so one memo serves both settings.
///
/// One memo serves every thread: listings and analysis decode on many
/// short-lived threads, and a memo per thread would start empty on each.
/// A slot is written once and never changed, so readers take no lock.
/// What the memo holds changes only how often Capstone runs, never the
/// decoded output.
struct WordMemo {
    slots: Box<[std::sync::OnceLock<Box<WordEntry>>]>,
}

struct WordEntry {
    word: u32,
    instruction: Option<DecodedInstruction>,
}

impl WordMemo {
    fn new() -> Self {
        Self {
            slots: (0..WORD_MEMO_SLOTS)
                .map(|_| std::sync::OnceLock::new())
                .collect(),
        }
    }

    /// The two slots `word` may take.
    fn slots_of(&self, word: u32) -> [&std::sync::OnceLock<Box<WordEntry>>; 2] {
        // The top bits of the product, as many as the slot count has.
        const SHIFT: u32 = 64 - WORD_MEMO_SLOTS.trailing_zeros();
        const _: () = assert!(WORD_MEMO_SLOTS.is_power_of_two());
        let first = (u64::from(word).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> SHIFT) as usize;
        [
            &self.slots[first % WORD_MEMO_SLOTS],
            &self.slots[(first + 1) % WORD_MEMO_SLOTS],
        ]
    }

    fn get(&self, word: u32) -> Option<&Option<DecodedInstruction>> {
        self.slots_of(word)
            .into_iter()
            .filter_map(|slot| slot.get())
            .find(|entry| entry.word == word)
            .map(|entry| &entry.instruction)
    }

    fn remember(&self, word: u32, instruction: Option<&DecodedInstruction>) {
        for slot in self.slots_of(word) {
            match slot.get() {
                Some(entry) if entry.word == word => return,
                Some(_) => {}
                None => {
                    // Another thread may take the slot first; then this
                    // word is not remembered now, which is fine.
                    let _ = slot.set(Box::new(WordEntry {
                        word,
                        instruction: instruction.cloned(),
                    }));
                    return;
                }
            }
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| slot.get().is_some())
            .count()
    }
}

/// Words whose decoding names an address computed from their own:
/// `b`, `bl`, `b.cond`, `bc.cond` (and the unallocated 0x55 neighbour),
/// `cbz`, `cbnz`, `tbz`, `tbnz`, `adr`, `adrp`, and the literal forms of
/// `ldr`, `ldrsw` and `prfm`. Every other word is taken to decode the
/// same at any address except for the address itself. The test
/// `non_pc_relative_words_decode_the_same_at_any_address` holds every
/// 32-bit word to that at two addresses and is run by hand; run it
/// again after a decoder upgrade, which can add PC-relative encodings.
pub(crate) fn is_pc_relative(word: u32) -> bool {
    word & 0x7c00_0000 == 0x1400_0000
        || word & 0xfe00_0000 == 0x5400_0000
        || word & 0x7c00_0000 == 0x3400_0000
        || word & 0x1f00_0000 == 0x1000_0000
        || word & 0x3b00_0000 == 0x1800_0000
}

/// Decodes `bytes` from `start_address`, at most `instruction_cap`
/// instructions. With a memo, a word it holds is not decoded again.
/// The first word of the range is always decoded: it carries the
/// range-start note.
fn decode_arm64_words(
    cs: &Capstone,
    bytes: &[u8],
    start_address: u64,
    instruction_cap: usize,
    options: DisassemblyOptions,
    memo: Option<&WordMemo>,
) -> Result<Vec<DecodedInstruction>, DecodeError> {
    // With a memo, instructions are built with their notes, which is
    // the form the memo keeps.
    let build_options = DisassemblyOptions {
        include_annotations: options.include_annotations || memo.is_some(),
        ..options
    };
    let word_at = |offset: usize| -> Option<u32> {
        bytes
            .get(offset..offset + 4)
            .map(|word| u32::from_le_bytes([word[0], word[1], word[2], word[3]]))
    };
    // The remembered decoding of the word at `offset`, if it may be used.
    let remembered = |memo: &WordMemo, offset: usize| -> Option<Option<DecodedInstruction>> {
        if offset == 0 {
            return None;
        }
        let word = word_at(offset)?;
        if is_pc_relative(word) {
            return None;
        }
        memo.get(word).cloned()
    };
    let is_remembered = |memo: &WordMemo, offset: usize| -> bool {
        offset != 0
            && word_at(offset).is_some_and(|word| !is_pc_relative(word) && memo.get(word).is_some())
    };
    let mut instructions = Vec::new();
    let mut offset = 0;
    // Words before this offset were found not remembered when a run was
    // measured.
    let mut looked_up_to = 0;

    // Capstone stops at the first word it cannot decode. Record that
    // word as an `.inst` entry and resume after it, so a data word
    // inside code does not hide the instructions behind it.
    while offset < bytes.len() && instructions.len() < instruction_cap {
        let address = start_address.wrapping_add(offset as u64);
        if let Some(entry) = memo.and_then(|memo| remembered(memo, offset)) {
            instructions.push(match entry {
                Some(mut instruction) => {
                    instruction.address = address;
                    if !options.include_annotations {
                        instruction.annotations.clear();
                    }
                    instruction
                }
                None => {
                    undecodable_word(address, &bytes[offset..offset + 4], start_address, options)
                }
            });
            offset += 4;
            continue;
        }

        // The words up to the next remembered one go to Capstone together.
        // Capstone can stop long before that, at a word it cannot decode,
        // and the words behind it were already looked up: they are not
        // looked up again, or data that does not decode would cost a
        // lookup of the whole run per word.
        let wanted = (instruction_cap - instructions.len()).min(INSTRUCTIONS_PER_CALL);
        let mut end = offset;
        let mut count = 0;
        while count < wanted
            && end + 4 <= bytes.len()
            && (count == 0
                || end < looked_up_to
                || memo.is_none_or(|memo| !is_remembered(memo, end)))
        {
            end += 4;
            count += 1;
        }
        looked_up_to = looked_up_to.max(end);
        if count == 0 {
            // Fewer than four bytes are left: no instruction.
            break;
        }
        let insns = cs
            .disasm_count(&bytes[offset..end], address, count)
            .map_err(|err| DecodeError::InvalidInstruction(err.to_string()))?;
        for insn in insns.iter() {
            let mut instruction = decode_arm64_instruction(cs, insn, start_address, build_options)?;
            if let Some(memo) = memo
                && offset != 0
                && let Some(word) = word_at(offset)
                && !is_pc_relative(word)
            {
                memo.remember(word, Some(&instruction));
            }
            if !options.include_annotations {
                instruction.annotations.clear();
            }
            instructions.push(instruction);
            offset += insn.bytes().len();
        }
        if insns.len() == count {
            continue;
        }
        let word = &bytes[offset..offset + 4];
        let address = start_address.wrapping_add(offset as u64);
        if let Some(memo) = memo
            && offset != 0
            && let Some(value) = word_at(offset)
            && !is_pc_relative(value)
        {
            memo.remember(value, None);
        }
        instructions.push(undecodable_word(address, word, start_address, options));
        offset += 4;
    }

    Ok(instructions)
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
                // Capstone gives the target address as an i64: an address
                // in the upper half of the address space is negative there.
                direct_target = Some(value as u64);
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
                    && direct_target == Some(value as u64);
                if is_control_target {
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

#[cfg(test)]
mod word_memo_tests {
    use super::*;

    const BASE: u64 = 0x1_0000_0000;
    /// Differs from `BASE` in high and low address bits.
    const OTHER: u64 = 0x7f_5a3c_9e40;

    fn options(include_annotations: bool) -> DisassemblyOptions {
        DisassemblyOptions {
            include_annotations,
            include_value_flow: false,
        }
    }

    fn bytes_of(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    fn decode_plain(
        words: &[u32],
        base: u64,
        options: DisassemblyOptions,
    ) -> Vec<DecodedInstruction> {
        let cs = arm64_capstone().expect("capstone");
        decode_arm64_words(&cs, &bytes_of(words), base, usize::MAX, options, None).expect("decode")
    }

    /// Words, not PC-relative, whose decoding at `BASE` and at `OTHER`
    /// differs in more than the address.
    fn address_dependent(words: &[u32]) -> Vec<u32> {
        let at_base = decode_plain(words, BASE, options(true));
        let at_other = decode_plain(words, OTHER, options(true));
        assert_eq!(at_base.len(), words.len());
        assert_eq!(at_other.len(), words.len());
        words
            .iter()
            .zip(at_base.into_iter().zip(at_other))
            .filter(|(word, _)| !is_pc_relative(**word))
            .filter_map(|(word, (mut base, other))| {
                base.address = other.address;
                (base != other).then_some(*word)
            })
            .collect()
    }

    /// A small fixed generator, so the sample is the same on every run.
    fn sample(seed: u64, count: usize) -> Vec<u32> {
        let mut state = seed;
        (0..count)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 16) as u32
            })
            .collect()
    }

    fn assert_none(found: Vec<u32>) {
        assert!(
            found.is_empty(),
            "{} words decode differently at another address, first ones: {:#010x?}",
            found.len(),
            &found[..found.len().min(40)]
        );
    }

    #[test]
    fn non_pc_relative_words_decode_the_same_at_two_addresses_on_every_top_half() {
        let words: Vec<u32> = (0..=0xffff_u32)
            .flat_map(|high| [0x0000_u32, 0xffff, 0x03e0, 0x7c1f].map(|low| (high << 16) | low))
            .collect();
        assert_none(words.chunks(4096).flat_map(address_dependent).collect());
    }

    #[test]
    fn non_pc_relative_words_decode_the_same_at_two_addresses_on_a_fixed_sample() {
        let words = sample(0x2545_f491_4f6c_dd1d, 1 << 17);
        assert_none(words.chunks(4096).flat_map(address_dependent).collect());
    }

    /// Every 32-bit word. It took 36 minutes on four cores in a release
    /// build. Run by hand after a decoder upgrade or a change to
    /// `is_pc_relative`:
    /// `cargo test --release -p damsel-core non_pc_relative_words_decode_the_same_at_any_address -- --ignored`
    #[test]
    #[ignore = "exhaustive; run by hand"]
    fn non_pc_relative_words_decode_the_same_at_any_address() {
        let next = std::sync::atomic::AtomicU32::new(0);
        let found = std::sync::Mutex::new(Vec::new());
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    loop {
                        let high = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if high > 0xffff {
                            break;
                        }
                        let words: Vec<u32> =
                            (0..=0xffff_u32).map(|low| (high << 16) | low).collect();
                        let mut local: Vec<u32> =
                            words.chunks(4096).flat_map(address_dependent).collect();
                        if !local.is_empty() {
                            found.lock().unwrap().append(&mut local);
                        }
                    }
                });
            }
        });
        let mut found = found.into_inner().unwrap();
        found.sort_unstable();
        assert_none(found);
    }

    /// Words with many repeats, PC-relative ones and words that do not
    /// decode among them.
    fn repeating_code() -> Vec<u32> {
        let pool = sample(0x9e37_79b9_7f4a_7c15, 3000);
        let common = [
            0xa9bf_7bfd_u32, // stp x29, x30, [sp, #-16]!
            0x9100_03fd,     // mov x29, sp
            0xaa13_03e0,     // mov x0, x19
            0xd65f_03c0,     // ret
            0x9400_0010,     // bl
            0x1400_0004,     // b
            0x9000_0008,     // adrp x8
            0x5800_0040,     // ldr x0, literal
            0x0000_0000,     // udf #0
            0xffff_ffff,     // does not decode
            0xd503_201f,     // nop
            0xd63f_0100,     // blr x8, carries a note
            0xd61f_0200,     // br x16, carries a note
        ];
        sample(0x0123_4567_89ab_cdef, 40_000)
            .into_iter()
            .map(|r| {
                if r % 3 == 0 {
                    common[(r >> 8) as usize % common.len()]
                } else {
                    pool[(r >> 8) as usize % pool.len()]
                }
            })
            .collect()
    }

    #[test]
    fn a_decode_with_the_memo_equals_one_without() {
        let words = repeating_code();
        let bytes = bytes_of(&words);
        let cs = arm64_capstone().expect("capstone");
        // One memo across both note settings.
        let memo = WordMemo::new();
        for include_annotations in [false, true, false] {
            let options = options(include_annotations);
            for (start, base, cap) in [
                (0, BASE, usize::MAX),
                (4, BASE + 4, usize::MAX),
                (0, OTHER, 12_345),
                (8, OTHER + 8, usize::MAX),
            ] {
                let slice = &bytes[start..];
                let plain =
                    decode_arm64_words(&cs, slice, base, cap, options, None).expect("decode");
                let memoized = decode_arm64_words(&cs, slice, base, cap, options, Some(&memo))
                    .expect("decode");
                assert_eq!(plain.len(), memoized.len());
                assert!(plain == memoized, "memoized decode differs at {base:#x}");
            }
        }
        assert!(memo.len() > 100);
    }

    #[test]
    fn threads_that_share_a_memo_decode_as_without_one() {
        let words = repeating_code();
        let bytes = bytes_of(&words);
        let cs = arm64_capstone().expect("capstone");
        let plain =
            decode_arm64_words(&cs, &bytes, BASE, usize::MAX, options(true), None).expect("decode");
        let memo = WordMemo::new();
        std::thread::scope(|scope| {
            for thread in 0..8_usize {
                let (bytes, plain, memo) = (&bytes, &plain, &memo);
                scope.spawn(move || {
                    let cs = arm64_capstone().expect("capstone");
                    // Each thread starts at its own word, so the threads
                    // race to remember the same words.
                    let skip = thread * 5;
                    let decoded = decode_arm64_words(
                        &cs,
                        &bytes[skip * 4..],
                        BASE + 4 * skip as u64,
                        usize::MAX,
                        options(true),
                        Some(memo),
                    )
                    .expect("decode");
                    assert_eq!(decoded.len(), plain.len() - skip);
                    // The first word of a range carries the range-start
                    // note, so compare from the second.
                    assert!(decoded[1..] == plain[skip + 1..], "thread {thread} differs");
                });
            }
        });
        assert!(memo.len() > 100);
    }

    #[test]
    fn a_word_whose_slots_are_taken_is_decoded_every_time() {
        let memo = WordMemo::new();
        let nop = decode_plain(&[0xd503_201f, 0xd503_201f], BASE, options(true)).remove(1);
        let slots = memo.slots_of(0xaa13_03e0);
        for (index, slot) in slots.into_iter().enumerate() {
            let _ = slot.set(Box::new(WordEntry {
                word: index as u32,
                instruction: Some(nop.clone()),
            }));
        }
        memo.remember(0xaa13_03e0, Some(&nop));
        assert!(memo.get(0xaa13_03e0).is_none());
        assert_eq!(memo.len(), 2);
        let cs = arm64_capstone().expect("capstone");
        let bytes = bytes_of(&[0xd503_201f, 0xaa13_03e0, 0xaa13_03e0]);
        let decoded = decode_arm64_words(&cs, &bytes, BASE, usize::MAX, options(true), Some(&memo))
            .expect("decode");
        assert_eq!(decoded[1].mnemonic, "mov");
        assert_eq!(decoded[2].mnemonic, "mov");
    }

    #[test]
    fn a_trailing_part_of_a_word_is_dropped_with_the_memo() {
        let mut bytes = bytes_of(&[0xd503_201f, 0xd503_201f, 0xd503_201f]);
        bytes.extend([0x1f, 0x20]);
        let cs = arm64_capstone().expect("capstone");
        let memo = WordMemo::new();
        let decoded =
            decode_arm64_words(&cs, &bytes, BASE, usize::MAX, options(false), Some(&memo))
                .expect("decode");
        assert_eq!(decoded.len(), 3);
        assert_eq!(decoded[2].address, BASE + 8);
        // Again, now that the memo holds the word.
        assert!(memo.get(0xd503_201f).is_some());
        let again = decode_arm64_words(&cs, &bytes, BASE, usize::MAX, options(false), Some(&memo))
            .expect("decode");
        assert!(again == decoded);
    }

    #[test]
    fn an_instruction_cap_that_ends_on_a_remembered_word_is_kept() {
        let bytes = bytes_of(&[0xd503_201f; 8]);
        let cs = arm64_capstone().expect("capstone");
        let memo = WordMemo::new();
        for cap in [0, 1, 2, 5, 8, 9] {
            let plain =
                decode_arm64_words(&cs, &bytes, BASE, cap, options(true), None).expect("decode");
            let memoized = decode_arm64_words(&cs, &bytes, BASE, cap, options(true), Some(&memo))
                .expect("decode");
            assert_eq!(plain.len(), cap.min(8));
            assert!(plain == memoized, "cap {cap}");
        }
    }

    #[test]
    fn the_public_decode_equals_a_decode_without_the_memo() {
        let words = repeating_code();
        let bytes = bytes_of(&words);
        for include_annotations in [true, false] {
            let options = options(include_annotations);
            let plain = decode_plain(&words, OTHER, options);
            // Twice: the second call reads what the first remembered.
            for _ in 0..2 {
                let public =
                    decode_aarch64_with_limit(&bytes, OTHER, DisassemblyLimit::Unlimited, options)
                        .expect("decode");
                assert!(public == plain);
            }
        }
    }
}
