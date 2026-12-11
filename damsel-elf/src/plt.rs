//! The PLT entries of a linked image, each matched to the import it calls.
//!
//! An entry is found by what it does, not by where it is: its code jumps
//! through one GOT slot (x86_64: `jmp [rip+disp]`; aarch64: `adrp x16`,
//! `ldr x17, [x16, #off]`, `br x17`), and the dynamic relocation of that
//! slot (`JUMP_SLOT`, or `GLOB_DAT` for the `.plt.got` of a `-z now`
//! link) names the symbol. The header entry (PLT0) jumps through a slot
//! that no relocation binds, and an IBT `.plt` entry (`endbr64; push;
//! jmp PLT0`) through none, so neither gets a name. An entry whose slot
//! has no relocation, or two relocations that disagree, gets no name.

use crate::image::ElfImage;
use damsel_core::{Architecture, DecodedInstruction, Operand};
use std::collections::HashMap;

/// Sections that hold PLT entries.
const PLT_SECTIONS: [&str; 4] = [".plt", ".plt.sec", ".plt.got", ".plt.bnd"];

/// A PLT entry and its import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PltEntry {
    /// Where a call to the entry goes.
    pub address: u64,
    /// The GOT slot the entry jumps through.
    pub slot: u64,
    /// The section that holds the entry.
    pub section: String,
    /// The import's name, without its version.
    pub name: String,
    /// The slot is bound at the first call (`JUMP_SLOT`) rather than at load.
    pub lazy: bool,
}

impl ElfImage {
    /// The named PLT entries of a linked image, sorted by address.
    pub(crate) fn plt_entries(&self) -> Vec<PltEntry> {
        if self.is_relocatable {
            return Vec::new();
        }
        // slot -> (name, lazy); a slot with conflicting names is dropped.
        let mut slots: HashMap<u64, Option<(&str, bool)>> = HashMap::new();
        for relocation in &self.relocations {
            let lazy = match relocation.kind.as_str() {
                "jump_slot" => true,
                "glob_dat" => false,
                _ => continue,
            };
            let Some(symbol) = &relocation.symbol else {
                continue;
            };
            if symbol.name.is_empty() {
                continue;
            }
            slots
                .entry(relocation.offset)
                .and_modify(|known| {
                    if *known != Some((symbol.name.as_str(), lazy)) {
                        *known = None;
                    }
                })
                .or_insert(Some((symbol.name.as_str(), lazy)));
        }
        if slots.is_empty() {
            return Vec::new();
        }
        let mut entries = Vec::new();
        for section in &self.sections {
            if !section.executable
                || section.size == 0
                || !PLT_SECTIONS.contains(&section.name.as_str())
            {
                continue;
            }
            let Ok(len) = usize::try_from(section.size) else {
                continue;
            };
            let Some(bytes) = self.read_at_vaddr(section.address, len) else {
                continue;
            };
            let Ok(instructions) = self.decode(bytes, section.address) else {
                continue;
            };
            let found = match self.architecture {
                Architecture::X86_64 => x86_64_entries(&instructions),
                Architecture::Arm64 | Architecture::Arm64e => aarch64_entries(&instructions),
            };
            for (address, slot) in found {
                if let Some(Some((name, lazy))) = slots.get(&slot) {
                    entries.push(PltEntry {
                        address,
                        slot,
                        section: section.name.clone(),
                        name: (*name).to_string(),
                        lazy: *lazy,
                    });
                }
            }
        }
        entries.sort_by_key(|entry| entry.address);
        entries.dedup_by_key(|entry| entry.address);
        entries
    }
}

/// `(entry address, GOT slot)` of each `jmp [rip+disp]`. An `endbr64`
/// right before it belongs to the entry (the target of the calls).
fn x86_64_entries(instructions: &[DecodedInstruction]) -> Vec<(u64, u64)> {
    let mut found = Vec::new();
    for (index, instruction) in instructions.iter().enumerate() {
        if !instruction.mnemonic.ends_with("jmp") {
            continue;
        }
        let [
            Operand::Memory {
                base,
                index: None,
                displacement,
                writeback: None,
                ..
            },
        ] = instruction.operands.as_slice()
        else {
            continue;
        };
        if base != "rip" {
            continue;
        }
        let next = instruction
            .address
            .wrapping_add(u64::from(instruction.size));
        let slot = next.wrapping_add_signed(*displacement);
        let start = match index.checked_sub(1).map(|i| &instructions[i]) {
            Some(previous)
                if previous.mnemonic == "endbr64"
                    && previous.address.wrapping_add(u64::from(previous.size))
                        == instruction.address =>
            {
                previous.address
            }
            _ => instruction.address,
        };
        found.push((start, slot));
    }
    found
}

/// `(entry address, GOT slot)` of each `adrp Xa, page; ldr Xb, [Xa,
/// #off]; ...; br Xb`. A `bti` right before it belongs to the entry.
fn aarch64_entries(instructions: &[DecodedInstruction]) -> Vec<(u64, u64)> {
    let mut found = Vec::new();
    for (index, instruction) in instructions.iter().enumerate() {
        if instruction.mnemonic != "adrp" {
            continue;
        }
        let [Operand::Register(page_register), Operand::Label(page)] =
            instruction.operands.as_slice()
        else {
            continue;
        };
        let Some(load) = instructions.get(index + 1) else {
            continue;
        };
        let [
            Operand::Register(target),
            Operand::Memory {
                base,
                index: None,
                displacement,
                writeback: None,
                ..
            },
        ] = load.operands.as_slice()
        else {
            continue;
        };
        if load.mnemonic != "ldr" || base != page_register {
            continue;
        }
        // The entry ends in `br` of the loaded register, at most one
        // instruction (the `add` that leaves the slot in x16) later.
        let jumps = instructions[index + 2..]
            .iter()
            .take(2)
            .any(|next| matches!(next.operands.as_slice(), [Operand::Register(r)] if next.mnemonic == "br" && r == target));
        if !jumps {
            continue;
        }
        let slot = page.wrapping_add_signed(*displacement);
        let start = match index.checked_sub(1).map(|i| &instructions[i]) {
            Some(previous)
                if previous.mnemonic == "bti"
                    && previous.address.wrapping_add(u64::from(previous.size))
                        == instruction.address =>
            {
                previous.address
            }
            _ => instruction.address,
        };
        found.push((start, slot));
    }
    found
}
