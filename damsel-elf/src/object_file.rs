//! ELF relocatable objects (`ET_REL`, the output of `cc -c`): where their
//! sections go, and what their relocations do to the bytes the analysis
//! reads.
//!
//! An object file is not linked. Every section starts at address 0, and
//! each reference to another place (a call, a global, the range of an
//! unwind record) is a relocation over a placeholder field: a call is
//! `e8 00 00 00 00` on x86_64 and a `bl` to itself on arm64. The loader
//! gives the file the addresses a linker would:
//!
//! - The allocated sections (`SHF_ALLOC`) with a nonzero size are laid out
//!   one after another in section header order, each at the next multiple
//!   of its `sh_addralign`, from [`LAYOUT_BASE`] (0x1000, not 0: passes
//!   read address 0 as "no address"). A section with no file bytes
//!   (`SHT_NOBITS`, `.bss`) gets addresses and no bytes. Every other
//!   section keeps address 0.
//! - A defined symbol is at its section's address plus `st_value`.
//! - The external area starts after the last laid-out section, at the
//!   next multiple of 16. In symbol table order, each undefined symbol that
//!   a relocation of a laid-out section names gets an 8-byte slot there,
//!   and each common symbol (`SHN_COMMON`) a slot of its size and
//!   alignment. A slot has no bytes. The undefined symbols with a slot are
//!   the file's imports (`ElfImage::externals`).
//!
//! The relocations of the laid-out sections are applied to a copy of the
//! file bytes, which is what `ElfImage::read_at_vaddr` reads; the file
//! bytes themselves (`ElfImage::slice_bytes`, the content hash) stay as
//! they are. Applied are the PC-relative and branch relocations, which
//! direct calls and branches, PC-relative data references and `.eh_frame`
//! use: `R_X86_64_PC32` and `R_X86_64_PLT32` on x86_64, and
//! `R_AARCH64_PREL32`, `R_AARCH64_CALL26`, `R_AARCH64_JUMP26`,
//! `R_AARCH64_CONDBR19` and `R_AARCH64_TSTBR14` on arm64, each where its
//! symbol has an address and the result fits the field. Every other
//! relocation (absolute data, GOT, page and low-12-bit pairs, TLS, one
//! with an implicit addend) leaves its field as the file has it. Such a
//! field does not hold the place it stands for, so an instruction that
//! holds one gets no call, branch or data reference (`ElfImage::decode`):
//! a call there names no callee rather than the instruction its
//! placeholder points at, and the instruction carries a `relocation`
//! annotation of kind `unapplied`, which the pseudocode shows as unknown.
//!
//! The value of an absolute symbol (`SHN_ABS`) is a number, not a place
//! in this layout. The symbol has address 0 in the symbol list, like one
//! in a section that is not laid out: it is no function, labels nothing
//! and names no target, and a relocation against it is not applied.
//!
//! Two things make the loader apply nothing and treat every instruction
//! as holding a placeholder: more relocation entries than a file of that
//! size holds (relocation sections that share entries), and two laid-out
//! sections over the same file bytes.

use crate::loader::Header;
use damsel_core::Architecture;
use object::read::elf::{ElfFile, ElfSymbol, SectionHeader, Sym};
use object::{
    Object, ObjectSection, ObjectSymbol, RelocationFlags, RelocationTarget, SectionIndex,
    SymbolIndex, SymbolSection,
};
use std::collections::{BTreeMap, BTreeSet};

/// Where the first laid-out section of an object file starts.
pub(crate) const LAYOUT_BASE: u64 = 0x1000;
/// Alignment of the start of the external area.
const EXTERNAL_ALIGN: u64 = 16;
/// Size and alignment of the slot of an undefined symbol; the least of
/// a common symbol's.
const SLOT_SIZE: u64 = 8;
/// Largest alignment a common symbol's slot keeps.
const MAX_COMMON_ALIGN: u64 = 0x1000;
/// The least bytes of a relocation entry (`Elf64_Rel`).
const RELOCATION_ENTRY_BYTES: usize = 16;

/// The addresses of an object file: each section's, and each slot's.
pub(crate) struct ObjectLayout {
    /// The address of each section, by section index; `None` for one that
    /// is not laid out.
    bases: Vec<Option<u64>>,
    /// The slot of each undefined or common symbol of `.symtab` that has
    /// one, by symbol index.
    slots: BTreeMap<usize, u64>,
    /// `(address, size, file offset)` of each laid-out section with file
    /// bytes, in address order.
    pub(crate) loads: Vec<(u64, u64, u64)>,
    /// The file's relocations cannot be applied as a whole: there are more
    /// entries than a file of its size holds, or two laid-out sections
    /// share file bytes.
    unrelocatable: bool,
}

/// The bytes of an object file with its relocations applied.
pub(crate) struct Relocated {
    /// The file bytes, with each applied relocation written into its field.
    pub(crate) bytes: Vec<u8>,
    /// `[start, end)` of each relocation field of a laid-out section that
    /// was not applied, sorted.
    pub(crate) unapplied: Vec<(u64, u64)>,
    /// No relocation was applied and `unapplied` is empty: every field of
    /// the file is as the file has it.
    pub(crate) none_applied: bool,
}

impl ObjectLayout {
    pub(crate) fn new(file: &ElfFile<'_, Header>, problems: &mut Vec<String>) -> Self {
        let endian = file.endian();
        let table = file.elf_section_table();
        let mut bases = vec![None; table.len()];
        let mut loads = Vec::new();
        let mut cursor = LAYOUT_BASE;
        for (index, section) in table.iter().enumerate().skip(1) {
            let size = section.sh_size(endian);
            if section.sh_flags(endian).0 & object::elf::SHF_ALLOC.0 == 0 || size == 0 {
                continue;
            }
            let align = section.sh_addralign(endian).max(1);
            let Some((base, end)) = cursor
                .checked_next_multiple_of(align)
                .and_then(|base| Some((base, base.checked_add(size)?)))
            else {
                problems.push(format!("object_layout_overflow|section={index}"));
                break;
            };
            bases[index] = Some(base);
            cursor = end;
            if section.sh_type(endian) != object::elf::SHT_NOBITS {
                loads.push((base, size, section.sh_offset(endian)));
            }
        }
        // The relocated copy is one buffer by file offset: a relocation of
        // one section must not change what another reads.
        let mut by_offset: Vec<(u64, u64)> = loads
            .iter()
            .map(|(_, size, offset)| (*offset, *size))
            .collect();
        by_offset.sort_unstable();
        let mut unrelocatable = by_offset
            .windows(2)
            .any(|pair| pair[0].0.saturating_add(pair[0].1) > pair[1].0);
        if unrelocatable {
            problems.push("object_sections_share_bytes".to_string());
        }

        // The symbols that get a slot: every common symbol, and each
        // undefined symbol that a relocation of a laid-out section names.
        let symbols = file.elf_symbol_table();
        let mut wanted = BTreeSet::new();
        for (index, symbol) in symbols.enumerate() {
            if symbol.st_shndx(endian) == object::elf::SHN_COMMON {
                wanted.insert(index.0);
            }
        }
        // Several relocation sections can name the same entries, so the
        // entries are counted: a file holds at most one per 16 bytes.
        let budget = file.data().len() / RELOCATION_ENTRY_BYTES;
        let mut entries = 0usize;
        'sections: for index in laid_out_with_bytes(file, &bases) {
            let Ok(section) = file.section_by_index(SectionIndex(index)) else {
                continue;
            };
            for (_, relocation) in section.relocations() {
                entries += 1;
                if entries > budget {
                    problems.push(format!("relocations_over_budget|budget_entries={budget}"));
                    unrelocatable = true;
                    break 'sections;
                }
                if let RelocationTarget::Symbol(symbol_index) = relocation.target()
                    && symbols
                        .symbol(symbol_index)
                        .is_ok_and(|symbol| symbol.st_shndx(endian) == object::elf::SHN_UNDEF)
                {
                    wanted.insert(symbol_index.0);
                }
            }
        }
        let mut slots = BTreeMap::new();
        let mut cursor = cursor.checked_next_multiple_of(EXTERNAL_ALIGN);
        for index in wanted {
            let Ok(symbol) = symbols.symbol(SymbolIndex(index)) else {
                continue;
            };
            let (size, align) = if symbol.st_shndx(endian) == object::elf::SHN_COMMON {
                (
                    symbol.st_size(endian).max(SLOT_SIZE),
                    symbol.st_value(endian).clamp(SLOT_SIZE, MAX_COMMON_ALIGN),
                )
            } else {
                (SLOT_SIZE, SLOT_SIZE)
            };
            let Some((slot, end)) = cursor
                .and_then(|at| at.checked_next_multiple_of(align))
                .and_then(|slot| Some((slot, slot.checked_add(size)?)))
            else {
                problems.push("object_external_area_overflow".to_string());
                break;
            };
            slots.insert(index, slot);
            cursor = Some(end);
        }
        Self {
            bases,
            slots,
            loads,
            unrelocatable,
        }
    }

    /// The address of a section: 0 for one that is not laid out.
    pub(crate) fn section_address(&self, index: SectionIndex) -> u64 {
        self.bases.get(index.0).copied().flatten().unwrap_or(0)
    }

    /// The address of a symbol of `.symtab` (`from_symtab`) or of
    /// `.dynsym`: its slot, or its section's address plus its value. `None`
    /// for a symbol that has no place: undefined with no slot, in a
    /// section that is not laid out, or absolute (its value is a number,
    /// not an address of this layout).
    pub(crate) fn symbol_address(
        &self,
        symbol: &ElfSymbol<'_, '_, Header>,
        from_symtab: bool,
    ) -> Option<u64> {
        if from_symtab && let Some(slot) = self.slots.get(&symbol.index().0) {
            return Some(*slot);
        }
        match symbol.section() {
            SymbolSection::Section(index) => self
                .bases
                .get(index.0)
                .copied()
                .flatten()?
                .checked_add(symbol.address()),
            _ => None,
        }
    }

    /// The file bytes with the relocations of the laid-out sections
    /// applied (see the module documentation for which). None is applied
    /// when the file has more relocation entries than its size holds, or
    /// two laid-out sections share file bytes.
    pub(crate) fn relocate(
        &self,
        file: &ElfFile<'_, Header>,
        architecture: Architecture,
        data: &[u8],
    ) -> Relocated {
        let endian = file.endian();
        let table = file.elf_section_table();
        let mut bytes = data.to_vec();
        if self.unrelocatable {
            return Relocated {
                bytes,
                unapplied: Vec::new(),
                none_applied: true,
            };
        }
        let mut unapplied = Vec::new();
        for index in laid_out_with_bytes(file, &self.bases) {
            let (Some(base), Ok(header), Ok(section)) = (
                self.bases[index],
                table.section(SectionIndex(index)),
                file.section_by_index(SectionIndex(index)),
            ) else {
                continue;
            };
            let size = header.sh_size(endian);
            let file_offset = header.sh_offset(endian);
            for (offset, relocation) in section.relocations() {
                let RelocationFlags::Elf { r_type } = relocation.flags() else {
                    continue;
                };
                let Some((width, field)) = field_of(architecture, r_type) else {
                    continue;
                };
                // A field that starts outside its section is no part of
                // the image. One that runs past the end is not applied:
                // the part inside is a placeholder.
                if offset >= size {
                    continue;
                }
                let place = base + offset;
                if offset.checked_add(width).is_none_or(|end| end > size) {
                    unapplied.push((place, base + size));
                    continue;
                }
                let applied = field.and_then(|field| {
                    if relocation.has_implicit_addend() {
                        return None;
                    }
                    let RelocationTarget::Symbol(symbol_index) = relocation.target() else {
                        return None;
                    };
                    let symbol = file.symbol_by_index(symbol_index).ok()?;
                    let target = self.symbol_address(&symbol, true)?;
                    let value =
                        i128::from(target) + i128::from(relocation.addend()) - i128::from(place);
                    let at = usize::try_from(file_offset.checked_add(offset)?).ok()?;
                    field.write(bytes.get_mut(at..at.checked_add(4)?)?, value)
                });
                if applied.is_none() {
                    unapplied.push((place, place + width));
                }
            }
        }
        unapplied.sort_unstable();
        unapplied.dedup();
        Relocated {
            bytes,
            unapplied,
            none_applied: false,
        }
    }
}

/// The section indices of the laid-out sections that have file bytes.
fn laid_out_with_bytes(file: &ElfFile<'_, Header>, bases: &[Option<u64>]) -> Vec<usize> {
    let endian = file.endian();
    let table = file.elf_section_table();
    bases
        .iter()
        .enumerate()
        .filter(|(_, base)| base.is_some())
        .map(|(index, _)| index)
        .filter(|index| {
            table
                .section(SectionIndex(*index))
                .is_ok_and(|section| section.sh_type(endian) != object::elf::SHT_NOBITS)
        })
        .collect()
}

/// A relocation field the loader writes.
#[derive(Clone, Copy)]
enum Field {
    /// A 32-bit little-endian value (`S + A - P`).
    Word32,
    /// The `bits`-bit signed word offset of an arm64 branch, at bit `lsb`
    /// of the instruction (`(S + A - P) >> 2`).
    Branch { bits: u32, lsb: u32 },
}

impl Field {
    /// Write `value` into `field` (4 bytes). `None` when it does not fit.
    fn write(self, field: &mut [u8], value: i128) -> Option<()> {
        let word = match self {
            Self::Word32 => i32::try_from(value).ok()? as u32,
            Self::Branch { bits, lsb } => {
                if value % 4 != 0 {
                    return None;
                }
                let offset = value >> 2;
                let reach = 1i128 << (bits - 1);
                if offset < -reach || offset >= reach {
                    return None;
                }
                let mask = ((1u32 << bits) - 1) << lsb;
                let instruction = u32::from_le_bytes(field.try_into().ok()?);
                (instruction & !mask) | (((offset as u32) << lsb) & mask)
            }
        };
        field.copy_from_slice(&word.to_le_bytes());
        Some(())
    }
}

/// The width in bytes of the field of relocation type `r_type`, and how
/// the loader writes it (`None`: it does not). `None` for a relocation
/// with no field (`R_*_NONE`).
fn field_of(
    architecture: Architecture,
    r_type: object::elf::RelocationType,
) -> Option<(u64, Option<Field>)> {
    use object::elf::*;
    let branch = |bits| Some(Field::Branch { bits, lsb: 5 });
    Some(match architecture {
        Architecture::X86_64 => match r_type {
            R_X86_64_NONE => return None,
            R_X86_64_PC32 | R_X86_64_PLT32 => (4, Some(Field::Word32)),
            R_X86_64_64 | R_X86_64_PC64 | R_X86_64_GOTOFF64 | R_X86_64_GOTPC64 | R_X86_64_GOT64
            | R_X86_64_GOTPCREL64 | R_X86_64_GOTPLT64 | R_X86_64_PLTOFF64 | R_X86_64_SIZE64
            | R_X86_64_DTPMOD64 | R_X86_64_DTPOFF64 | R_X86_64_TPOFF64 => (8, None),
            R_X86_64_16 | R_X86_64_PC16 => (2, None),
            R_X86_64_8 | R_X86_64_PC8 => (1, None),
            _ => (4, None),
        },
        Architecture::Arm64 | Architecture::Arm64e => match r_type {
            // R_AARCH64_NONE is 0, and 256 in the AArch64 ELF ABI too.
            R_AARCH64_NONE | object::elf::RelocationType(256) => return None,
            R_AARCH64_PREL32 => (4, Some(Field::Word32)),
            R_AARCH64_CALL26 | R_AARCH64_JUMP26 => (4, Some(Field::Branch { bits: 26, lsb: 0 })),
            R_AARCH64_CONDBR19 => (4, branch(19)),
            R_AARCH64_TSTBR14 => (4, branch(14)),
            R_AARCH64_ABS64 | R_AARCH64_PREL64 => (8, None),
            R_AARCH64_ABS16 | R_AARCH64_PREL16 => (2, None),
            _ => (4, None),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_fields_take_the_word_offset() {
        // `bl` (0x94000000) to 8 bytes back.
        let mut field = 0x9400_0000u32.to_le_bytes();
        Field::Branch { bits: 26, lsb: 0 }
            .write(&mut field, -8)
            .expect("fits");
        assert_eq!(u32::from_le_bytes(field), 0x97ff_fffe);
        // `cbz w0` (0x34000000) 16 bytes on: imm19 = 4 at bit 5.
        let mut field = 0x3400_0000u32.to_le_bytes();
        Field::Branch { bits: 19, lsb: 5 }
            .write(&mut field, 16)
            .expect("fits");
        assert_eq!(u32::from_le_bytes(field), 0x3400_0080);
        // Out of reach, or not a whole instruction away: left as it is.
        let mut field = 0x3600_0000u32.to_le_bytes();
        let tbz = Field::Branch { bits: 14, lsb: 5 };
        assert_eq!(tbz.write(&mut field, 1 << 15), None);
        assert_eq!(tbz.write(&mut field, 2), None);
        assert_eq!(u32::from_le_bytes(field), 0x3600_0000);
    }

    #[test]
    fn word_fields_are_signed_32_bit() {
        let mut field = [0u8; 4];
        Field::Word32.write(&mut field, -0x1e).expect("fits");
        assert_eq!(field, (-0x1ei32).to_le_bytes());
        assert_eq!(Field::Word32.write(&mut field, 1 << 31), None);
        assert_eq!(Field::Word32.write(&mut field, -(1 << 31) - 1), None);
    }
}
