//! ELF files whose string tables run past the end of the file.
//!
//! Object 0.41 reads two kinds of string table while it parses an ELF file: the
//! section-name table, and the string table that a symbol table or a dynamic
//! section links to. Object 0.39 read them lazily, so a table that ran past the
//! end of the file made only its names unreadable, and the rest of the file
//! loaded. damsel keeps that behaviour. The parser sees a copy in which those
//! names fail to read. The file on disk, and every section offset and size that
//! damsel reports, stay as they are.

use std::borrow::Cow;

const ELF64_HEADER_LEN: usize = 0x40;
const SECTION_HEADER_LEN: usize = 0x40;
const SHT_STRTAB: u32 = 3;
const SH_TYPE: usize = 0x04;
const SH_OFFSET: usize = 0x18;
const SH_SIZE: usize = 0x20;
const SH_LINK: usize = 0x28;
const SHN_XINDEX: u64 = 0xffff;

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

    fn u64(at: usize, value: u64, big_endian: bool) -> Edit {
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
        let entry_len = read_u16(bytes, 0x3a, big_endian);
        let mut table = Table {
            offset: read_u64(bytes, 0x28, big_endian),
            count: u64::from(read_u16(bytes, 0x3c, big_endian)),
            name_index: u64::from(read_u16(bytes, 0x3e, big_endian)),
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
        if table.name_index == SHN_XINDEX {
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
    let mut symbol_strtabs = Vec::new();
    for index in 0..table.count {
        let header = table.entry(index);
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
            // Object reads the section-name table through its offset and size, so
            // the table moves to an empty range at the end of the file. Every name
            // then fails to read, as it did under object 0.39.
            edits.push(Edit::u64(header + SH_OFFSET, len, big_endian));
            edits.push(Edit::u64(header + SH_SIZE, 0, big_endian));
        } else if read_u32(bytes, header + SH_TYPE, big_endian) == SHT_STRTAB {
            symbol_strtabs.push(index);
        }
    }
    // Object reads a symbol table's names through the table's link, and an error
    // in that link fails the whole symbol table. Link 0 gives an empty string table
    // instead, so the names fail to read and the symbols still load. The section
    // keeps the offset and size that damsel reports.
    if !symbol_strtabs.is_empty() {
        for index in 0..table.count {
            let header = table.entry(index);
            let link = u64::from(read_u32(bytes, header + SH_LINK, big_endian));
            if symbol_strtabs.contains(&link) {
                edits.push(Edit::u32(header + SH_LINK, 0, big_endian));
            }
        }
    }
    edits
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

    fn header_of(bytes: &[u8], index: usize) -> usize {
        read_u64(bytes, 0x28, false) as usize + index * SECTION_HEADER_LEN
    }

    #[test]
    fn a_file_whose_tables_are_in_range_is_borrowed() {
        assert!(matches!(tolerate_string_tables(SAMPLE), Cow::Borrowed(_)));
    }

    #[test]
    fn a_symbol_string_table_past_the_end_keeps_its_header_and_cuts_its_link() {
        let mut bytes = SAMPLE.to_vec();
        let past_end = bytes.len() as u64 + 0x1000;
        let strtab = header_of(&bytes, STRTAB);
        bytes[strtab + SH_OFFSET..strtab + SH_OFFSET + 8].copy_from_slice(&past_end.to_le_bytes());

        let tolerant = tolerate_string_tables(&bytes);

        let symtab = header_of(&bytes, SYMTAB);
        assert!(matches!(&tolerant, Cow::Owned(_)));
        assert_eq!(read_u32(&tolerant, symtab + SH_LINK, false), 0);
        assert_eq!(read_u32(&tolerant, strtab + SH_TYPE, false), SHT_STRTAB);
        assert_eq!(read_u64(&tolerant, strtab + SH_OFFSET, false), past_end);
    }

    #[test]
    fn a_section_name_table_past_the_end_moves_to_an_empty_range_at_the_end() {
        let mut bytes = SAMPLE.to_vec();
        let past_end = bytes.len() as u64 + 0x1000;
        let shstrtab = header_of(&bytes, SHSTRTAB);
        bytes[shstrtab + SH_OFFSET..shstrtab + SH_OFFSET + 8]
            .copy_from_slice(&past_end.to_le_bytes());

        let tolerant = tolerate_string_tables(&bytes);

        assert_eq!(
            read_u64(&tolerant, shstrtab + SH_OFFSET, false),
            bytes.len() as u64
        );
        assert_eq!(read_u64(&tolerant, shstrtab + SH_SIZE, false), 0);
    }

    #[test]
    fn a_section_name_table_whose_index_overflows_moves_to_an_empty_range() {
        // e_shstrndx is SHN_XINDEX, and section 0 holds the index, 7.
        let mut bytes = SAMPLE.to_vec();
        let past_end = bytes.len() as u64 + 0x1000;
        let shstrtab = header_of(&bytes, SHSTRTAB);
        bytes[shstrtab + SH_OFFSET..shstrtab + SH_OFFSET + 8]
            .copy_from_slice(&past_end.to_le_bytes());
        let zero = header_of(&bytes, 0);
        bytes[zero + SH_LINK..zero + SH_LINK + 4].copy_from_slice(&7u32.to_le_bytes());
        bytes[0x3e..0x40].copy_from_slice(&0xffffu16.to_le_bytes());

        let tolerant = tolerate_string_tables(&bytes);

        assert_eq!(
            read_u64(&tolerant, shstrtab + SH_OFFSET, false),
            bytes.len() as u64
        );
        assert_eq!(read_u64(&tolerant, shstrtab + SH_SIZE, false), 0);
        assert_eq!(read_u32(&tolerant, zero + SH_LINK, false), 7);
    }
}
