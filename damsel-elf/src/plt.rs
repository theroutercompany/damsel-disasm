//! The PLT entries of a linked image, each matched to the import it calls.
//!
//! An entry is found by what it does, not by where it is: its code jumps
//! through one GOT slot (x86_64: `jmp [rip+disp]`; aarch64: `adrp x16`,
//! `ldr x17, [x16, #off]`, `br x17`), and the dynamic relocation of that
//! slot (`JUMP_SLOT`, or `GLOB_DAT` for the `.plt.got` of a `-z now`
//! link) names the symbol. The header entry (PLT0) jumps through a slot
//! that no relocation binds, and an IBT `.plt` entry (`endbr64; push;
//! jmp PLT0`) through none, so neither gets a name. An entry whose slot
//! has no relocation, or two relocations that name different symbols,
//! gets no name. At most `(relocations + 4) * 32` bytes of PLT code are
//! decoded (`relocations` counts every `JUMP_SLOT`, `GLOB_DAT` and
//! `IRELATIVE` record, named or not), and never more than
//! [`MAX_SCAN_BYTES`], whatever the section headers claim. When the
//! ceiling cuts the scan, the entries past it have no name; the image's
//! `problems` list is filled when the file is loaded and cannot take a
//! note from this lazy scan, so the cut is documented here only.

use crate::image::ElfImage;
use damsel_core::{Architecture, DecodedInstruction, Operand};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::Ordering;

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

/// The longest PLT entry of the supported targets (x86_64 16, aarch64
/// 16 or 32 with pointer authentication), and the size of PLT0.
const MAX_ENTRY_BYTES: u64 = 32;

/// PLT code is decoded in steps of this many bytes, at multiples of it.
/// Each step also reads [`MAX_ENTRY_BYTES`] past its end, so that an entry
/// that a boundary splits (24-byte aarch64 BTI/PAC entries) is whole in
/// one of the steps; an entry seen by two steps is kept once.
const STEP_BYTES: u64 = 4096;

/// The most PLT code decoded for one image: 8 MiB, over 250,000 entries.
pub(crate) const MAX_SCAN_BYTES: u64 = 8 << 20;

/// The bytes the scan may decode for an image with `relocations` PLT-type
/// relocation records.
pub(crate) fn scan_budget(relocations: u64) -> u64 {
    relocations
        .saturating_add(PLT_SECTIONS.len() as u64)
        .saturating_mul(MAX_ENTRY_BYTES)
        .min(MAX_SCAN_BYTES)
}

/// Add `[start, end)` to disjoint, sorted ranges (start -> end), merging
/// what touches or overlaps it.
fn add_range(ranges: &mut BTreeMap<u64, u64>, mut start: u64, mut end: u64) {
    if let Some((&before, &before_end)) = ranges.range(..=start).next_back()
        && before_end >= start
    {
        start = before;
        end = end.max(before_end);
    }
    while let Some((&next, &next_end)) = ranges.range(start..).next()
        && next <= end
    {
        ranges.remove(&next);
        end = end.max(next_end);
    }
    ranges.insert(start, end);
}

/// `[start, end)` lies in one range.
fn covered(ranges: &BTreeMap<u64, u64>, start: u64, end: u64) -> bool {
    ranges
        .range(..=start)
        .next_back()
        .is_some_and(|(_, &range_end)| end <= range_end)
}

impl ElfImage {
    /// The named PLT entries of a linked image, sorted by address. Found
    /// on the first call and kept.
    pub(crate) fn plt_entries(&self) -> &[PltEntry] {
        self.plt.get_or_init(|| self.scan_plt())
    }

    fn scan_plt(&self) -> Vec<PltEntry> {
        if self.is_relocatable {
            return Vec::new();
        }
        // slot -> (name, lazy); a slot bound to different names is dropped.
        let mut slots: HashMap<u64, Option<(&str, bool)>> = HashMap::new();
        // Every relocation that can have a PLT entry, named or not: an
        // ifunc's entry (`IRELATIVE`) takes room in the PLT too.
        let mut plt_relocations = 0u64;
        for relocation in &self.relocations {
            let lazy = match relocation.kind.as_str() {
                "jump_slot" => true,
                "glob_dat" => false,
                "irelative" => {
                    plt_relocations += 1;
                    continue;
                }
                _ => continue,
            };
            plt_relocations += 1;
            let Some(symbol) = &relocation.symbol else {
                continue;
            };
            if symbol.name.is_empty() {
                continue;
            }
            let name = symbol.name.as_str();
            slots
                .entry(relocation.offset)
                .and_modify(|known| {
                    *known = match *known {
                        Some((known_name, known_lazy)) if known_name == name => {
                            Some((name, known_lazy && lazy))
                        }
                        _ => None,
                    }
                })
                .or_insert(Some((name, lazy)));
        }
        if slots.is_empty() {
            return Vec::new();
        }
        // Each relocation has at most one entry, plus a header per
        // section: the sections' sizes are the file's claim and say
        // nothing more.
        let mut budget = scan_budget(plt_relocations);
        let mut scanned: BTreeMap<u64, u64> = BTreeMap::new();
        let mut entries = Vec::new();
        for section in &self.sections {
            if !section.executable
                || section.size == 0
                || !PLT_SECTIONS.contains(&section.name.as_str())
            {
                continue;
            }
            let end = section.address.saturating_add(section.size);
            let mut start = section.address;
            while start < end && budget > 0 {
                let step_end = (start - start % STEP_BYTES)
                    .saturating_add(STEP_BYTES)
                    .min(end);
                if covered(&scanned, start, step_end) {
                    start = step_end;
                    continue;
                }
                // The step, and the bytes of an entry that it may split.
                // The last step may be cut short by the budget.
                let read = (step_end - start)
                    .saturating_add(MAX_ENTRY_BYTES)
                    .min(end - start)
                    .min(budget);
                budget -= read;
                let step_end = step_end.min(start + read);
                add_range(&mut scanned, start, step_end);
                let Some(bytes) = usize::try_from(read)
                    .ok()
                    .and_then(|len| self.read_at_vaddr(start, len))
                else {
                    break;
                };
                self.plt_decoded.fetch_add(read, Ordering::Relaxed);
                if let Ok(instructions) = self.decode(bytes, start) {
                    let found = match self.architecture {
                        Architecture::X86_64 => x86_64_entries(&instructions),
                        Architecture::Arm64 | Architecture::Arm64e => {
                            aarch64_entries(&instructions)
                        }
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
                start = step_end;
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
        // The entry ends in `br` of the loaded register, at most two
        // instructions (the `add` that leaves the slot in x16, and the
        // `autia1716` of a pointer-authenticated PLT) later.
        let jumps = instructions[index + 2..]
            .iter()
            .take(3)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_follows_the_relocations_up_to_the_ceiling() {
        assert_eq!(scan_budget(0), 4 * 32);
        assert_eq!(scan_budget(4), 8 * 32);
        assert_eq!(scan_budget(MAX_SCAN_BYTES / 32), MAX_SCAN_BYTES);
        assert_eq!(scan_budget(u64::MAX), MAX_SCAN_BYTES);
    }

    #[test]
    fn scanned_ranges_merge_and_answer_by_search() {
        let mut ranges = BTreeMap::new();
        add_range(&mut ranges, 100, 200);
        add_range(&mut ranges, 300, 400);
        add_range(&mut ranges, 200, 250);
        assert_eq!(ranges.len(), 2);
        assert!(covered(&ranges, 100, 250));
        assert!(covered(&ranges, 120, 130));
        assert!(!covered(&ranges, 100, 251));
        assert!(!covered(&ranges, 250, 300));
        add_range(&mut ranges, 240, 310);
        assert_eq!(ranges.len(), 1);
        assert!(covered(&ranges, 100, 400));
        assert!(!covered(&ranges, 99, 120));
    }
}
