//! `.eh_frame` FDE parsing: recovers function start addresses and
//! extents from unwind info — the primary function-discovery seed for
//! stripped static binaries (each FDE describes one function's frame).



/// A function extent recovered from an FDE record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FdeEntry {
    /// Function start address (pc_begin).
    pub start: u64,
    /// Function end address (start + pc_range).
    pub end: u64,
}

/// Pointer encoding assumed when an FDE's CIE cannot be read or has no `z`
/// augmentation: `DW_EH_PE_pcrel | DW_EH_PE_sdata4`, which GCC and Clang
/// emit on x86_64 and aarch64 (the parser's historical result for such
/// records). A `z` CIE without `R` uses the DWARF default,
/// `DW_EH_PE_absptr`.
const DEFAULT_POINTER_ENCODING: u8 = 0x1b;
const DW_EH_PE_ABSPTR: u8 = 0x00;

/// Parse `.eh_frame` section bytes into function extents.
///
/// Walks CIE/FDE records. Each FDE's `pc_begin` and `pc_range` are read
/// with the pointer encoding of its CIE's `R` augmentation. An FDE with an
/// unsupported encoding, or whose extent leaves the u64 address space, is
/// skipped; [`parse_eh_frame_counted`] also returns how many.
pub fn parse_eh_frame(data: &[u8], section_vaddr: u64) -> Vec<FdeEntry> {
    parse_eh_frame_counted(data, section_vaddr).0
}

/// [`parse_eh_frame`] plus the number of FDEs skipped as unreadable. An FDE
/// with a zero extent or start describes no function and is not counted.
pub(crate) fn parse_eh_frame_counted(data: &[u8], section_vaddr: u64) -> (Vec<FdeEntry>, usize) {
    let mut entries = Vec::new();
    let mut skipped = 0usize;
    let mut offset = 0usize;

    while offset + 8 <= data.len() {
        // Record length (4 bytes; 0 = end).
        let length = u32::from_le_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]) as usize;

        if length == 0 {
            break; // end-of-list marker
        }
        if length == 0xFFFF_FFFF {
            break; // 64-bit length — not handled in v1
        }

        let record_start = offset;
        let Some(record_end) = (offset + 4).checked_add(length) else {
            break;
        };
        if record_end > data.len() {
            break;
        }

        // CIE_pointer: 0 = CIE, non-zero = FDE.
        let cie_pointer = u32::from_le_bytes([
            data[offset + 4],
            data[offset + 5],
            data[offset + 6],
            data[offset + 7],
        ]);

        if cie_pointer != 0 {
            // CIE_pointer counts back from its own field to the CIE.
            let encoding = (record_start + 4)
                .checked_sub(cie_pointer as usize)
                .and_then(|cie| cie_pointer_encoding(data, cie))
                .unwrap_or(DEFAULT_POINTER_ENCODING);
            let field = record_start + 8;
            let field_vaddr = i128::from(section_vaddr) + field as i128;
            match data
                .get(field..record_end)
                .and_then(|fields| fde_extent(fields, encoding, field_vaddr))
            {
                Some(entry) if entry.end > entry.start && entry.start > 0 => entries.push(entry),
                Some(_) => {}
                None => skipped += 1,
            }
        }
        // else: CIE — read on demand through the FDEs that point at it.

        offset = record_end;
    }

    (entries, skipped)
}

/// Decode `pc_begin` and `pc_range` at the start of an FDE's fields. The
/// sums run in i128, so no file value can overflow them; an extent outside
/// the u64 address space is rejected. An empty extent is returned as is.
fn fde_extent(fields: &[u8], encoding: u8, field_vaddr: i128) -> Option<FdeEntry> {
    let base = match encoding & 0xf0 {
        0x00 => 0,           // absolute
        0x10 => field_vaddr, // DW_EH_PE_pcrel
        _ => return None,    // datarel, textrel, funcrel, aligned, indirect, omit
    };
    let format = encoding & 0x0f;
    let (pc_begin, size) = read_encoded(fields, format)?;
    let (pc_range, _) = read_encoded(fields.get(size..)?, format)?;
    let start = u64::try_from(base + pc_begin).ok()?;
    let end = u64::try_from(base + pc_begin + pc_range).ok()?;
    Some(FdeEntry { start, end })
}

/// One fixed-size `DW_EH_PE` value of `format` and its size in bytes.
/// The LEB128 formats are not supported.
fn read_encoded(bytes: &[u8], format: u8) -> Option<(i128, usize)> {
    fn le<const N: usize>(bytes: &[u8]) -> Option<[u8; N]> {
        bytes.get(..N)?.try_into().ok()
    }
    Some(match format {
        0x00 | 0x04 => (u64::from_le_bytes(le(bytes)?).into(), 8), // absptr (ELF64), udata8
        0x02 => (u16::from_le_bytes(le(bytes)?).into(), 2),
        0x03 => (u32::from_le_bytes(le(bytes)?).into(), 4),
        0x0a => (i16::from_le_bytes(le(bytes)?).into(), 2),
        0x0b => (i32::from_le_bytes(le(bytes)?).into(), 4),
        0x0c => (i64::from_le_bytes(le(bytes)?).into(), 8),
        _ => return None,
    })
}

/// The pointer encoding of the CIE at `cie`: its `R` augmentation, or
/// `DW_EH_PE_absptr` for a `z` augmentation without `R`. `None` when that
/// record is not a readable CIE with a `z` augmentation.
fn cie_pointer_encoding(data: &[u8], cie: usize) -> Option<u8> {
    let length = u32::from_le_bytes(data.get(cie..cie.checked_add(4)?)?.try_into().ok()?);
    let body = data.get(cie + 4..(cie + 4).checked_add(length as usize)?)?;
    if body.get(..4)? != [0u8; 4].as_slice() {
        return None; // CIE id
    }
    let version = *body.get(4)?;
    let augmentation_len = body.get(5..)?.iter().position(|b| *b == 0)?;
    let letters = body[5..5 + augmentation_len].strip_prefix(b"z")?;
    let mut cursor = 5 + augmentation_len + 1;
    skip_leb128(body, &mut cursor)?; // code alignment factor
    skip_leb128(body, &mut cursor)?; // data alignment factor
    if version == 1 {
        cursor += 1; // return address register (u8)
    } else {
        skip_leb128(body, &mut cursor)?; // return address register
    }
    skip_leb128(body, &mut cursor)?; // augmentation data length
    for letter in letters {
        match letter {
            b'R' => return body.get(cursor).copied(),
            b'L' => cursor += 1, // LSDA encoding
            b'P' => {
                let encoding = *body.get(cursor)?;
                let (_, size) = read_encoded(body.get(cursor + 1..)?, encoding & 0x0f)?;
                cursor += 1 + size;
            }
            b'S' | b'B' => {}
            _ => return None,
        }
    }
    Some(DW_EH_PE_ABSPTR)
}

fn skip_leb128(bytes: &[u8], cursor: &mut usize) -> Option<()> {
    let len = bytes.get(*cursor..)?.iter().position(|b| b & 0x80 == 0)?;
    *cursor += len + 1;
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32b(v: u32) -> [u8; 4] {
        v.to_le_bytes()
    }

    /// Build a minimal .eh_frame with one CIE and one FDE.
    fn build_frame(cie_len: usize, fde_pc_offset: i32, fde_range: u32) -> Vec<u8> {
        let mut data = Vec::new();

        // CIE: length + CIE_id(0) + minimal body
        let cie_body = 4 + cie_len; // CIE_id + filler
        data.extend_from_slice(&u32b(cie_body as u32));
        data.extend_from_slice(&u32b(0)); // CIE_id = 0
        data.extend(std::iter::repeat(0u8).take(cie_len));

        // FDE: length + CIE_pointer(non-zero) + pc_begin(pcrel) + pc_range
        let fde_body = 4 + 4 + 4; // CIE_ptr + pc_begin + pc_range
        data.extend_from_slice(&u32b(fde_body as u32));
        data.extend_from_slice(&u32b(4)); // CIE_pointer = 4 (points back)
        data.extend_from_slice(&u32b(fde_pc_offset as u32));
        data.extend_from_slice(&u32b(fde_range));

        // End marker
        data.extend_from_slice(&u32b(0));
        data
    }

    #[test]
    fn parses_simple_fde() {
        // CIE total = 4(len) + 4(id) + 8(body) = 16 bytes.
        // FDE pc_begin field at absolute offset 16 + 8 = 24.
        // start = section + 24 + 0x100, range = 0x50.
        let data = build_frame(8, 0x100, 0x50);
        let entries = parse_eh_frame(&data, 0x1000);
        assert_eq!(entries.len(), 1);
        let expected_start = 0x1000 + 24 + 0x100;
        assert_eq!(entries[0].start, expected_start);
        assert_eq!(entries[0].end, expected_start + 0x50);
    }

    #[test]
    fn skips_cies() {
        // A frame with only a CIE and no FDE.
        let data = build_frame(8, 0, 0);
        // The FDE with range=0 is skipped (zero-extent)
        let entries = parse_eh_frame(&data, 0x1000);
        assert!(entries.is_empty());
    }

    #[test]
    fn handles_empty_input() {
        assert!(parse_eh_frame(&[], 0x1000).is_empty());
    }

    #[test]
    fn handles_truncated() {
        // Truncated record (claims more bytes than available).
        let mut data = Vec::new();
        data.extend_from_slice(&u32b(1000)); // claims 1000 bytes
        data.extend_from_slice(&u32b(4)); // FDE
        data.extend_from_slice(&[0u8; 8]); // truncated body
        assert!(parse_eh_frame(&data, 0x1000).is_empty());
    }

    #[test]
    fn multiple_fdes() {
        let mut data = Vec::new();
        // CIE: length = CIE_id(4) + body(8) = 12
        data.extend_from_slice(&u32b(12));
        data.extend_from_slice(&u32b(0)); // CIE_id
        data.extend_from_slice(&[0u8; 8]);

        // FDE 1: start=0x100, range=0x20
        let fde1_field_addr = 0x1000 + data.len() + 8;
        data.extend_from_slice(&u32b(12));
        data.extend_from_slice(&u32b(4));
        data.extend_from_slice(&u32b((0x1000 + 0x100 - fde1_field_addr) as u32));
        data.extend_from_slice(&u32b(0x20));

        // FDE 2: start=0x200, range=0x40
        let fde2_field_addr = 0x1000 + data.len() + 8;
        data.extend_from_slice(&u32b(12));
        data.extend_from_slice(&u32b(4));
        data.extend_from_slice(&u32b((0x1000 + 0x200 - fde2_field_addr) as u32));
        data.extend_from_slice(&u32b(0x40));

        data.extend_from_slice(&u32b(0)); // end

        let entries = parse_eh_frame(&data, 0x1000);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].start, 0x1100);
        assert_eq!(entries[1].start, 0x1200);
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;

    #[test]
    fn static_binary_fde_recovery() {
        // If a local static test binary exists, verify FDE parsing works
        // on real compiler output. Skipped when the fixture is absent.
        let path = "/tmp/lab/test_static";
        if !std::path::Path::new(path).exists() {
            return; // skip on machines without the lab fixture
        }
        let image = crate::load(path).expect("load");
        let eh = image.sections.iter().find(|s| s.name == ".eh_frame");
        let Some(section) = eh else {
            panic!("no .eh_frame section in sections list ({})", image.sections.len());
        };
        let bytes = image
            .read_at_vaddr(section.address, section.size as usize)
            .unwrap_or_else(|| panic!("read_at_vaddr failed for {:#x}", section.address));
        let fdes = parse_eh_frame(bytes, section.address);
        assert!(!fdes.is_empty(), "0 FDEs from {} bytes", bytes.len());
        assert!(fdes.len() > 100, "expected >100 FDEs, got {}", fdes.len());
    }
}
