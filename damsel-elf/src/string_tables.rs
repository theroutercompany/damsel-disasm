//! ELF files whose string tables run past the end of the file.
//!
//! Object 0.41 reads the section-name table, and the string tables of symbol
//! tables, while it parses an ELF file. It reads a dynamic section's string table
//! when that section is read. Object 0.39 read names lazily, so a table that ran
//! past the end of the file made only its names unreadable, and the rest of the
//! file loaded. damsel keeps that behaviour. The parser sees a copy in which those
//! names fail to read: the section-name table is read from a NOBITS section, which
//! object reads as empty, and each symbol or dynamic section gets link 0 instead.
//! A reserved e_shstrndx, other than SHN_XINDEX, names a section that object 0.39
//! read, but object 0.41 refuses it. The copy moves that index into section 0's
//! link, where object reads an index that does not fit in the header. An overflowing
//! index of 0 names no section, and object 0.39 refused that file. The copy holds a
//! direct 0 instead, which object 0.41 refuses with the same message.
//! The file on disk, and every section offset and size that damsel reports, stay
//! as they are.
//! A section table that starts inside the ELF header, or lies over the program
//! headers, is edited where it lies. Those edits can change header or program
//! header bytes that object reads too, so such a file can load with a changed
//! header or segment, or be refused where base loaded it. A valid file takes no
//! edit, so it is unaffected.

use std::borrow::Cow;

const ELF64_HEADER_LEN: usize = 0x40;
const SECTION_HEADER_LEN: usize = 0x40;
const E_SHOFF: usize = 0x28;
const E_SHENTSIZE: usize = 0x3a;
const E_SHNUM: usize = 0x3c;
const E_SHSTRNDX: usize = 0x3e;
const SH_TYPE: usize = 0x04;
const SH_OFFSET: usize = 0x18;
const SH_SIZE: usize = 0x20;
const SH_LINK: usize = 0x28;
const SHT_SYMTAB: u32 = 2;
const SHT_STRTAB: u32 = 3;
const SHT_DYNAMIC: u32 = 6;
const SHT_NOBITS: u32 = 8;
const SHT_DYNSYM: u32 = 11;
const SHN_XINDEX: u16 = 0xffff;
/// The first reserved section index. A section index below it fits in e_shstrndx.
const SHN_LORESERVE: u64 = 0xff00;

/// The section types whose link names the string table that object reads their
/// names from. A relocation section's link is a symbol table, so it is not one.
const NAME_READERS: [u32; 3] = [SHT_SYMTAB, SHT_DYNSYM, SHT_DYNAMIC];

/// Returns `bytes`, or a copy of them in which the names of each string table past
/// the end of the file fail to read. A copy is made only when a table needs one,
/// so a file whose tables are in range is borrowed.
pub fn tolerate_string_tables(bytes: &[u8]) -> Cow<'_, [u8]> {
    let edits = unreadable_string_tables(bytes);
    if edits.is_empty() {
        return Cow::Borrowed(bytes);
    }
    let mut copy = bytes.to_vec();
    for edit in &edits {
        copy[edit.at..edit.at + edit.bytes.len()].copy_from_slice(&edit.bytes);
    }
    Cow::Owned(copy)
}

/// One field of a copy of the file, already encoded in the file's byte order.
struct Edit {
    at: usize,
    bytes: Vec<u8>,
}

impl Edit {
    fn u16(at: usize, value: u16, big_endian: bool) -> Edit {
        let bytes = if big_endian {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        };
        Edit {
            at,
            bytes: bytes.to_vec(),
        }
    }

    fn u32(at: usize, value: u32, big_endian: bool) -> Edit {
        let bytes = if big_endian {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        };
        Edit {
            at,
            bytes: bytes.to_vec(),
        }
    }
}

/// The section header table of an ELF64 file, as its header describes it.
struct Table {
    offset: u64,
    count: u64,
    name_index: u64,
    big_endian: bool,
}

impl Table {
    /// The table, when the header describes one that lies within `bytes`.
    fn read(bytes: &[u8]) -> Option<Table> {
        if bytes.len() < ELF64_HEADER_LEN || &bytes[0..4] != b"\x7fELF" || bytes[4] != 2 {
            return None;
        }
        let big_endian = match bytes[5] {
            1 => false,
            2 => true,
            _ => return None,
        };
        let offset = read_u64(bytes, E_SHOFF, big_endian);
        let mut count = u64::from(read_u16(bytes, E_SHNUM, big_endian));
        if count == 0 && offset != 0 {
            // e_shnum is 0 when the count does not fit in it. Object then takes the
            // count from the size of section 0, so the table is read the same way.
            let zero_end = offset.checked_add(SECTION_HEADER_LEN as u64)?;
            if zero_end > bytes.len() as u64 {
                return None;
            }
            count = read_u64(bytes, offset as usize + SH_SIZE, big_endian);
        }
        let entry_len = read_u16(bytes, E_SHENTSIZE, big_endian);
        let mut table = Table {
            offset,
            count,
            name_index: u64::from(read_u16(bytes, E_SHSTRNDX, big_endian)),
            big_endian,
        };
        let length = table.count.checked_mul(SECTION_HEADER_LEN as u64)?;
        let end = table.offset.checked_add(length)?;
        if usize::from(entry_len) != SECTION_HEADER_LEN
            || table.count == 0
            || end > bytes.len() as u64
        {
            return None;
        }
        // An e_shoff of 0 means there is no section table, and object reads no sections.
        // Its entries would be the ELF header itself, so the copy is left as the file has it.
        if table.offset == 0 {
            return None;
        }
        if table.name_index == u64::from(SHN_XINDEX) {
            // The index overflows e_shstrndx. Object reads it from section 0's link.
            table.name_index = u64::from(read_u32(bytes, table.entry(0) + SH_LINK, big_endian));
        }
        Some(table)
    }

    /// Where the header of section `index` starts. `read` checked that every
    /// header lies within the file.
    fn entry(&self, index: u64) -> usize {
        (self.offset + index * SECTION_HEADER_LEN as u64) as usize
    }
}

/// The edits that make the names of each string table past the end of the file
/// fail to read.
fn unreadable_string_tables(bytes: &[u8]) -> Vec<Edit> {
    let Some(table) = Table::read(bytes) else {
        return Vec::new();
    };
    let len = bytes.len() as u64;
    let big_endian = table.big_endian;
    let mut edits = Vec::new();
    let mut unreadable_strtabs = Vec::new();
    let mut name_table_past_end = false;
    for index in 0..table.count {
        let header = table.entry(index);
        // Object reads no data for a NOBITS section, so its offset and size never matter.
        if read_u32(bytes, header + SH_TYPE, big_endian) == SHT_NOBITS {
            continue;
        }
        let offset = read_u64(bytes, header + SH_OFFSET, big_endian);
        let size = read_u64(bytes, header + SH_SIZE, big_endian);
        // An offset and size that overflow fail in object 0.39 too, so they stay.
        let Some(end) = offset.checked_add(size) else {
            continue;
        };
        if end <= len {
            continue;
        }
        if index == table.name_index {
            name_table_past_end = true;
        }
        if read_u32(bytes, header + SH_TYPE, big_endian) == SHT_STRTAB {
            unreadable_strtabs.push(index);
        }
    }
    // Object reads a symbol or dynamic table's names through its link, and an error
    // in that link fails the whole table. Link 0 gives an empty string table instead,
    // so the names fail to read and the table still loads. Other sections keep their
    // links, because object reads a relocation section's link as a symbol table index.
    if !unreadable_strtabs.is_empty() {
        for index in 0..table.count {
            let header = table.entry(index);
            if !NAME_READERS.contains(&read_u32(bytes, header + SH_TYPE, big_endian)) {
                continue;
            }
            let link = u64::from(read_u32(bytes, header + SH_LINK, big_endian));
            if unreadable_strtabs.contains(&link) {
                edits.push(Edit::u32(header + SH_LINK, 0, big_endian));
            }
        }
    }
    // Object reads the section-name table at e_shstrndx, or at section 0's link when
    // e_shstrndx is SHN_XINDEX. A name table past the end is read from a NOBITS
    // section instead, which object reads as empty whatever its offset and size, so
    // no section's data is read as names. The name table keeps its offset and size,
    // so its section keeps the executable range that damsel reports. A file with no
    // name table, e_shstrndx 0, is left as it is.
    if name_table_past_end && table.name_index != 0 {
        match empty_section(bytes, &table) {
            Some(index) => edits.push(Edit::u16(E_SHSTRNDX, index as u16, big_endian)),
            None => {
                // With no NOBITS section, section 0 becomes one, and holds no data.
                edits.push(Edit::u16(E_SHSTRNDX, SHN_XINDEX, big_endian));
                edits.push(Edit::u32(table.entry(0) + SH_LINK, 0, big_endian));
                edits.push(Edit::u32(table.entry(0) + SH_TYPE, SHT_NOBITS, big_endian));
            }
        }
    } else if let Some(index) = reserved_name_index(bytes, &table) {
        // Object 0.41 refuses a reserved e_shstrndx other than SHN_XINDEX. Object 0.39
        // read the section at that index, so the index moves into section 0's link,
        // which object reads for SHN_XINDEX without the reserved-range check that a direct
        // index gets. A section lies at the index, so the lookup succeeds.
        edits.push(Edit::u16(E_SHSTRNDX, SHN_XINDEX, big_endian));
        edits.push(Edit::u32(
            table.entry(0) + SH_LINK,
            u32::from(index),
            big_endian,
        ));
    } else if table.name_index == 0 && read_u16(bytes, E_SHSTRNDX, big_endian) == SHN_XINDEX {
        // Section 0's link is 0, so the index names no section. Object 0.39 refused the
        // file with "Missing ELF e_shstrndx". Object 0.41 would read section 0 as the name
        // table, so the copy holds a direct 0, which object refuses with the same message.
        edits.push(Edit::u16(E_SHSTRNDX, 0, big_endian));
    }
    edits
}

/// The reserved index in e_shstrndx, when it is not SHN_XINDEX and a section lies at it.
fn reserved_name_index(bytes: &[u8], table: &Table) -> Option<u16> {
    let index = read_u16(bytes, E_SHSTRNDX, table.big_endian);
    let reserved = u64::from(index) >= SHN_LORESERVE && index != SHN_XINDEX;
    (reserved && u64::from(index) < table.count).then_some(index)
}

/// The first NOBITS section, whose data object reads as empty.
fn empty_section(bytes: &[u8], table: &Table) -> Option<u64> {
    let end = table.count.min(SHN_LORESERVE);
    (1..end).find(|&index| {
        read_u32(bytes, table.entry(index) + SH_TYPE, table.big_endian) == SHT_NOBITS
    })
}

fn read_u16(bytes: &[u8], at: usize, big_endian: bool) -> u16 {
    let mut raw = [0u8; 2];
    raw.copy_from_slice(&bytes[at..at + 2]);
    if big_endian {
        u16::from_be_bytes(raw)
    } else {
        u16::from_le_bytes(raw)
    }
}

fn read_u32(bytes: &[u8], at: usize, big_endian: bool) -> u32 {
    let mut raw = [0u8; 4];
    raw.copy_from_slice(&bytes[at..at + 4]);
    if big_endian {
        u32::from_be_bytes(raw)
    } else {
        u32::from_le_bytes(raw)
    }
}

fn read_u64(bytes: &[u8], at: usize, big_endian: bool) -> u64 {
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&bytes[at..at + 8]);
    if big_endian {
        u64::from_be_bytes(raw)
    } else {
        u64::from_le_bytes(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &[u8] = include_bytes!("../../fixtures/bin/elf-x86_64-sample");
    // Section indices in the sample. .symtab (6) links to .strtab (8).
    const SYMTAB: usize = 6;
    const SHSTRTAB: usize = 7;
    const STRTAB: usize = 8;
    const SHT_RELA: u32 = 4;
    const SHT_PROGBITS: u32 = 1;
    // .bss, a NOBITS section in the sample. Object reads it as empty.
    const BSS: usize = 4;

    fn header_of(bytes: &[u8], index: usize) -> usize {
        read_u64(bytes, E_SHOFF, false) as usize + index * SECTION_HEADER_LEN
    }

    fn set_u16(bytes: &mut [u8], at: usize, value: u16) {
        bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn set_u32(bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn set_u64(bytes: &mut [u8], at: usize, value: u64) {
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }

    /// The sample with the section at `index` moved so that its data runs past the end.
    fn with_section_past_the_end(index: usize) -> Vec<u8> {
        let mut bytes = SAMPLE.to_vec();
        let past_end = bytes.len() as u64 + 0x1000;
        let header = header_of(&bytes, index);
        set_u64(&mut bytes, header + SH_OFFSET, past_end);
        bytes
    }

    #[test]
    fn a_file_whose_tables_are_in_range_is_borrowed() {
        assert!(matches!(tolerate_string_tables(SAMPLE), Cow::Borrowed(_)));
    }

    #[test]
    fn a_symbol_string_table_past_the_end_keeps_its_header_and_cuts_its_link() {
        let bytes = with_section_past_the_end(STRTAB);
        let symtab = header_of(&bytes, SYMTAB);
        let strtab = header_of(&bytes, STRTAB);
        let past_end = read_u64(&bytes, strtab + SH_OFFSET, false);

        let tolerant = tolerate_string_tables(&bytes);

        assert!(matches!(&tolerant, Cow::Owned(_)));
        assert_eq!(read_u32(&tolerant, symtab + SH_LINK, false), 0);
        assert_eq!(read_u32(&tolerant, strtab + SH_TYPE, false), SHT_STRTAB);
        assert_eq!(read_u64(&tolerant, strtab + SH_OFFSET, false), past_end);
    }

    #[test]
    fn every_table_that_reads_names_through_its_link_loses_the_link() {
        for section_type in [SHT_SYMTAB, SHT_DYNAMIC, SHT_DYNSYM] {
            let mut bytes = with_section_past_the_end(STRTAB);
            let symtab = header_of(&bytes, SYMTAB);
            set_u32(&mut bytes, symtab + SH_TYPE, section_type);

            let tolerant = tolerate_string_tables(&bytes);

            assert_eq!(
                read_u32(&tolerant, symtab + SH_LINK, false),
                0,
                "section type {section_type}"
            );
        }
    }

    #[test]
    fn a_relocation_section_keeps_its_link_to_a_string_table_past_the_end() {
        let mut bytes = with_section_past_the_end(STRTAB);
        let symtab = header_of(&bytes, SYMTAB);
        set_u32(&mut bytes, symtab + SH_TYPE, SHT_RELA);

        let tolerant = tolerate_string_tables(&bytes);

        // Object reads a relocation section's link as a symbol table index, not as names.
        assert_eq!(read_u32(&tolerant, symtab + SH_LINK, false), STRTAB as u32);
    }

    #[test]
    fn a_symbol_table_linked_to_a_name_table_past_the_end_loses_the_link() {
        let mut bytes = with_section_past_the_end(SHSTRTAB);
        let symtab = header_of(&bytes, SYMTAB);
        set_u32(&mut bytes, symtab + SH_LINK, SHSTRTAB as u32);

        let tolerant = tolerate_string_tables(&bytes);

        assert_eq!(read_u32(&tolerant, symtab + SH_LINK, false), 0);
    }

    #[test]
    fn a_section_name_table_past_the_end_keeps_its_header_and_is_read_from_a_nobits_section() {
        let bytes = with_section_past_the_end(SHSTRTAB);
        let shstrtab = header_of(&bytes, SHSTRTAB);
        let zero = header_of(&bytes, 0);
        let past_end = read_u64(&bytes, shstrtab + SH_OFFSET, false);
        let size = read_u64(&bytes, shstrtab + SH_SIZE, false);
        assert_eq!(
            read_u32(&bytes, header_of(&bytes, BSS) + SH_TYPE, false),
            SHT_NOBITS
        );

        let tolerant = tolerate_string_tables(&bytes);

        // The section keeps the offset and size that damsel reports.
        assert_eq!(read_u64(&tolerant, shstrtab + SH_OFFSET, false), past_end);
        assert_eq!(read_u64(&tolerant, shstrtab + SH_SIZE, false), size);
        // Object reads the names from .bss, which has no data in the file.
        assert_eq!(read_u16(&tolerant, E_SHSTRNDX, false), BSS as u16);
        // Section 0 is left as it was.
        assert_eq!(read_u32(&tolerant, zero + SH_LINK, false), 0);
    }

    #[test]
    fn an_overflowing_name_table_index_is_replaced_by_a_nobits_section() {
        // e_shstrndx is SHN_XINDEX, and section 0's link holds the index, 7.
        let mut bytes = with_section_past_the_end(SHSTRTAB);
        let zero = header_of(&bytes, 0);
        let shstrtab = header_of(&bytes, SHSTRTAB);
        set_u32(&mut bytes, zero + SH_LINK, SHSTRTAB as u32);
        set_u16(&mut bytes, E_SHSTRNDX, SHN_XINDEX);
        let past_end = read_u64(&bytes, shstrtab + SH_OFFSET, false);
        let size = read_u64(&bytes, shstrtab + SH_SIZE, false);

        let tolerant = tolerate_string_tables(&bytes);

        assert_eq!(read_u64(&tolerant, shstrtab + SH_OFFSET, false), past_end);
        assert_eq!(read_u64(&tolerant, shstrtab + SH_SIZE, false), size);
        assert_eq!(read_u16(&tolerant, E_SHSTRNDX, false), BSS as u16);
        assert_eq!(read_u32(&tolerant, zero + SH_LINK, false), SHSTRTAB as u32);
    }

    #[test]
    fn a_section_count_held_in_section_zero_still_cuts_the_symbol_link() {
        // e_shnum is 0, and section 0's size holds the count, as object reads it.
        let mut bytes = with_section_past_the_end(STRTAB);
        let zero = header_of(&bytes, 0);
        let count = u64::from(read_u16(&bytes, E_SHNUM, false));
        set_u64(&mut bytes, zero + SH_SIZE, count);
        set_u16(&mut bytes, E_SHNUM, 0);
        let symtab = header_of(&bytes, SYMTAB);

        let tolerant = tolerate_string_tables(&bytes);

        assert!(matches!(&tolerant, Cow::Owned(_)));
        assert_eq!(read_u32(&tolerant, symtab + SH_LINK, false), 0);
    }

    #[test]
    fn section_zero_with_data_does_not_supply_the_names() {
        // Section 0 has data in the file, and object would read the names from it.
        let mut bytes = with_section_past_the_end(SHSTRTAB);
        let zero = header_of(&bytes, 0);
        set_u64(&mut bytes, zero + SH_OFFSET, 0x40);
        set_u64(&mut bytes, zero + SH_SIZE, 0x20);

        let tolerant = tolerate_string_tables(&bytes);

        assert_eq!(read_u16(&tolerant, E_SHSTRNDX, false), BSS as u16);
        assert_eq!(read_u64(&tolerant, zero + SH_OFFSET, false), 0x40);
        assert_eq!(read_u64(&tolerant, zero + SH_SIZE, false), 0x20);
    }

    #[test]
    fn section_zero_past_the_end_does_not_supply_the_names() {
        let mut bytes = with_section_past_the_end(SHSTRTAB);
        let zero = header_of(&bytes, 0);
        let past_end = bytes.len() as u64 + 0x2000;
        set_u64(&mut bytes, zero + SH_OFFSET, past_end);
        set_u64(&mut bytes, zero + SH_SIZE, 0x20);

        let tolerant = tolerate_string_tables(&bytes);

        assert_eq!(read_u16(&tolerant, E_SHSTRNDX, false), BSS as u16);
    }

    #[test]
    fn without_a_nobits_section_section_zero_becomes_one_with_no_data() {
        let mut bytes = with_section_past_the_end(SHSTRTAB);
        let count = read_u16(&bytes, E_SHNUM, false) as usize;
        for index in 0..count {
            let header = header_of(&bytes, index);
            if read_u32(&bytes, header + SH_TYPE, false) == SHT_NOBITS {
                set_u32(&mut bytes, header + SH_TYPE, SHT_PROGBITS);
            }
        }
        let zero = header_of(&bytes, 0);

        let tolerant = tolerate_string_tables(&bytes);

        assert_eq!(read_u16(&tolerant, E_SHSTRNDX, false), SHN_XINDEX);
        assert_eq!(read_u32(&tolerant, zero + SH_LINK, false), 0);
        assert_eq!(read_u32(&tolerant, zero + SH_TYPE, false), SHT_NOBITS);
    }

    #[test]
    fn a_name_table_that_is_nobits_past_the_end_is_borrowed() {
        let mut bytes = with_section_past_the_end(SHSTRTAB);
        let shstrtab = header_of(&bytes, SHSTRTAB);
        set_u32(&mut bytes, shstrtab + SH_TYPE, SHT_NOBITS);

        assert!(matches!(tolerate_string_tables(&bytes), Cow::Borrowed(_)));
    }

    #[test]
    fn a_zero_name_table_index_is_left_alone() {
        // With e_shstrndx 0 there is no name table, and object refuses the file as it is.
        let mut bytes = with_section_past_the_end(0);
        set_u16(&mut bytes, E_SHSTRNDX, 0);

        assert!(matches!(tolerate_string_tables(&bytes), Cow::Borrowed(_)));
    }

    #[test]
    fn a_reserved_name_table_index_moves_into_section_zeros_link() {
        // 0xff10 headers, so that 0xff05 names a section, empty as it is.
        let mut bytes = SAMPLE.to_vec();
        let shoff = read_u64(&bytes, E_SHOFF, false) as usize;
        bytes.resize(shoff + 0xff10 * SECTION_HEADER_LEN, 0);
        set_u16(&mut bytes, E_SHNUM, 0xff10);
        set_u16(&mut bytes, E_SHSTRNDX, 0xff05);
        let zero = header_of(&bytes, 0);

        let tolerant = tolerate_string_tables(&bytes);

        assert!(matches!(&tolerant, Cow::Owned(_)));
        assert_eq!(read_u16(&tolerant, E_SHSTRNDX, false), SHN_XINDEX);
        assert_eq!(read_u32(&tolerant, zero + SH_LINK, false), 0xff05);
    }

    #[test]
    fn a_reserved_name_table_index_past_the_last_section_is_left_alone() {
        // Object refuses this index, as object 0.39 did, because no section lies at it.
        let mut bytes = SAMPLE.to_vec();
        set_u16(&mut bytes, E_SHSTRNDX, 0xff05);

        assert!(matches!(tolerate_string_tables(&bytes), Cow::Borrowed(_)));
    }

    /// The sample with `count` section headers, the added ones empty, and e_shstrndx `index`.
    fn with_section_count(count: u16, index: u16) -> Vec<u8> {
        let mut bytes = SAMPLE.to_vec();
        let shoff = read_u64(&bytes, E_SHOFF, false) as usize;
        bytes.resize(shoff + usize::from(count) * SECTION_HEADER_LEN, 0);
        set_u16(&mut bytes, E_SHNUM, count);
        set_u16(&mut bytes, E_SHSTRNDX, index);
        bytes
    }

    #[test]
    fn the_first_reserved_index_is_moved_into_section_zero_when_a_section_lies_there() {
        // With 0xff01 sections, 0xff00 names the last one.
        let bytes = with_section_count(0xff01, 0xff00);
        let zero = header_of(&bytes, 0);

        let tolerant = tolerate_string_tables(&bytes);

        assert_eq!(read_u16(&tolerant, E_SHSTRNDX, false), SHN_XINDEX);
        assert_eq!(read_u32(&tolerant, zero + SH_LINK, false), 0xff00);
    }

    #[test]
    fn a_reserved_index_equal_to_the_section_count_is_left_alone() {
        // With 0xff00 sections, index 0xff00 names no section.
        let bytes = with_section_count(0xff00, 0xff00);

        assert!(matches!(tolerate_string_tables(&bytes), Cow::Borrowed(_)));
    }

    #[test]
    fn the_highest_reserved_index_is_moved_into_section_zero_when_a_section_lies_there() {
        let bytes = with_section_count(0xffff, 0xfffe);
        let zero = header_of(&bytes, 0);

        let tolerant = tolerate_string_tables(&bytes);

        assert_eq!(read_u16(&tolerant, E_SHSTRNDX, false), SHN_XINDEX);
        assert_eq!(read_u32(&tolerant, zero + SH_LINK, false), 0xfffe);
    }

    #[test]
    fn a_shn_xindex_whose_link_names_a_section_is_left_alone() {
        // Object reads SHN_XINDEX's link without the reserved-range check, so a link that
        // names a section needs no edit.
        let mut bytes = SAMPLE.to_vec();
        let zero = header_of(&bytes, 0);
        set_u16(&mut bytes, E_SHSTRNDX, SHN_XINDEX);
        set_u32(&mut bytes, zero + SH_LINK, SHSTRTAB as u32);

        assert!(matches!(tolerate_string_tables(&bytes), Cow::Borrowed(_)));
    }

    #[test]
    fn an_overflowing_name_table_index_of_zero_is_written_as_zero() {
        // Section 0's link is 0, so SHN_XINDEX names no section. Object 0.39 refused it.
        let mut bytes = SAMPLE.to_vec();
        let zero = header_of(&bytes, 0);
        set_u16(&mut bytes, E_SHSTRNDX, SHN_XINDEX);
        set_u32(&mut bytes, zero + SH_LINK, 0);

        let tolerant = tolerate_string_tables(&bytes);

        assert!(matches!(&tolerant, Cow::Owned(_)));
        assert_eq!(read_u16(&tolerant, E_SHSTRNDX, false), 0);
    }
}
