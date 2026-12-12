//! Mach-O slices whose symbol string table runs past the end of the slice.
//!
//! Object 0.41 reads the string table of an LC_SYMTAB command while it parses the
//! file, so a table past the end fails the whole parse. Object 0.39 read those
//! strings lazily, so only the names of the symbols were lost and the rest of the
//! file loaded. damsel keeps that behaviour. The parser sees a copy in which such a
//! table is empty, so each name fails to read, as it did under object 0.39. The
//! file on disk, and every offset and size that damsel reports, stay as they are.

use std::borrow::Cow;

const LC_SYMTAB: u32 = 0x2;
/// The offset of stroff, the string table's offset, within an LC_SYMTAB command.
const STROFF: usize = 16;
/// The length of an LC_SYMTAB command. Its last field is strsize.
const SYMTAB_LEN: usize = 24;

/// Returns `bytes`, or a copy of them in which each symbol string table past the end
/// of the slice is empty. A copy is made only when a table needs one, so a slice whose
/// tables are in range is borrowed.
pub(crate) fn tolerate_symbol_strings(bytes: &[u8]) -> Cow<'_, [u8]> {
    let commands = unreadable_symbol_strings(bytes);
    if commands.is_empty() {
        return Cow::Borrowed(bytes);
    }
    let mut copy = bytes.to_vec();
    for at in commands {
        // stroff and strsize are the eight bytes from STROFF to the end of the command.
        copy[at + STROFF..at + SYMTAB_LEN].fill(0);
    }
    Cow::Owned(copy)
}

/// The offsets of the LC_SYMTAB commands whose string table runs past the end of
/// `bytes`. A command that does not fit in the slice ends the walk, as object's own
/// walk of the commands does.
fn unreadable_symbol_strings(bytes: &[u8]) -> Vec<usize> {
    let Some((big_endian, header_len)) = header_layout(bytes) else {
        return Vec::new();
    };
    let Some(ncmds) = u32_at(bytes, 16, big_endian) else {
        return Vec::new();
    };
    let len = bytes.len() as u64;
    let mut found = Vec::new();
    let mut at = header_len;
    for _ in 0..ncmds {
        let (Some(command), Some(size)) = (
            u32_at(bytes, at, big_endian),
            u32_at(bytes, at + 4, big_endian),
        ) else {
            break;
        };
        let size = size as usize;
        if size < 8 || at + size > bytes.len() {
            break;
        }
        if command == LC_SYMTAB && size >= SYMTAB_LEN {
            let (Some(stroff), Some(strsize)) = (
                u32_at(bytes, at + STROFF, big_endian),
                u32_at(bytes, at + STROFF + 4, big_endian),
            ) else {
                break;
            };
            if u64::from(stroff) + u64::from(strsize) > len {
                found.push(at);
            }
        }
        at += size;
    }
    found
}

/// The byte order and the header length of a thin Mach-O slice, from its magic number.
fn header_layout(bytes: &[u8]) -> Option<(bool, usize)> {
    let (big_endian, header_len) = match bytes.get(0..4)? {
        [0xce, 0xfa, 0xed, 0xfe] => (false, 28),
        [0xcf, 0xfa, 0xed, 0xfe] => (false, 32),
        [0xfe, 0xed, 0xfa, 0xce] => (true, 28),
        [0xfe, 0xed, 0xfa, 0xcf] => (true, 32),
        _ => return None,
    };
    (bytes.len() >= header_len).then_some((big_endian, header_len))
}

fn u32_at(bytes: &[u8], at: usize, big_endian: bool) -> Option<u32> {
    let raw: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
    Some(if big_endian {
        u32::from_be_bytes(raw)
    } else {
        u32::from_le_bytes(raw)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A little-endian 64-bit slice of 56 bytes: a header and one LC_SYMTAB command.
    fn slice_with_symtab(stroff: u32, strsize: u32) -> Vec<u8> {
        let mut bytes = vec![0xcf, 0xfa, 0xed, 0xfe];
        bytes.extend_from_slice(&[0; 12]); // cputype, cpusubtype and filetype
        bytes.extend_from_slice(&1u32.to_le_bytes()); // ncmds
        bytes.extend_from_slice(&24u32.to_le_bytes()); // sizeofcmds
        bytes.extend_from_slice(&[0; 8]); // flags and reserved
        bytes.extend_from_slice(&LC_SYMTAB.to_le_bytes());
        bytes.extend_from_slice(&24u32.to_le_bytes()); // cmdsize
        bytes.extend_from_slice(&[0; 8]); // symoff and nsyms
        bytes.extend_from_slice(&stroff.to_le_bytes());
        bytes.extend_from_slice(&strsize.to_le_bytes());
        bytes
    }

    #[test]
    fn a_string_table_in_range_is_borrowed() {
        let bytes = slice_with_symtab(56, 0);

        assert!(matches!(tolerate_symbol_strings(&bytes), Cow::Borrowed(_)));
    }

    #[test]
    fn a_string_table_past_the_end_is_empty_in_the_copy() {
        let bytes = slice_with_symtab(0x100, 4);

        let copy = tolerate_symbol_strings(&bytes);

        assert!(matches!(copy, Cow::Owned(_)));
        assert_eq!(u32_at(&copy, 48, false), Some(0));
        assert_eq!(u32_at(&copy, 52, false), Some(0));
        // The file itself keeps its table.
        assert_eq!(u32_at(&bytes, 48, false), Some(0x100));
    }

    #[test]
    fn a_string_size_past_the_end_is_empty_in_the_copy() {
        let bytes = slice_with_symtab(0, 0x100);

        let copy = tolerate_symbol_strings(&bytes);

        assert_eq!(u32_at(&copy, 48, false), Some(0));
        assert_eq!(u32_at(&copy, 52, false), Some(0));
    }

    #[test]
    fn a_truncated_header_and_a_file_that_is_not_mach_o_are_borrowed() {
        let bytes = slice_with_symtab(0x100, 4);

        assert!(matches!(
            tolerate_symbol_strings(&bytes[..20]),
            Cow::Borrowed(_)
        ));
        assert!(matches!(
            tolerate_symbol_strings(b"not a Mach-O slice at all"),
            Cow::Borrowed(_)
        ));
    }
}
