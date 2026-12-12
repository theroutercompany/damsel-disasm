//! Opening a Mach-O with very many segments (#564).
//!
//! Each section is placed against the segments that hold its address, so a
//! scan of the segment list per section makes the open quadratic in the
//! segment count. The size is the one of the report; a linear open takes
//! well under a second in a debug build, a quadratic one over a minute.

use damsel_macho::{load_bytes, segment_index_probes};
use std::time::Instant;

const SEGMENTS: u32 = 60_000;
const S_ZEROFILL: u32 = 0x1;

/// A 64-bit arm64 MH_EXECUTE with one `LC_SEGMENT_64` per segment, each with
/// one 16-byte section. The segments sit at ascending addresses. Those of
/// the first half hold their section's bytes in the file; those of the
/// second half have no file bytes and a zerofill section each.
fn many_segments(count: u32) -> Vec<u8> {
    let command_size = 72 + 80;
    let data_start = 32 + command_size * count;
    let mut bytes = vec![0u8; 32];
    bytes[..4].copy_from_slice(&0xfeed_facf_u32.to_le_bytes());
    bytes[4..8].copy_from_slice(&0x0100_000cu32.to_le_bytes()); // CPU_TYPE_ARM64
    bytes[12..16].copy_from_slice(&2u32.to_le_bytes()); // MH_EXECUTE
    bytes[16..20].copy_from_slice(&count.to_le_bytes());
    bytes[20..24].copy_from_slice(&(command_size * count).to_le_bytes());
    for index in 0..count {
        let with_bytes = index < count / 2;
        let address = 0x1_0000_0000u64 + u64::from(index) * 0x1000;
        let file_offset = data_start + index * 16;
        let mut command = vec![0u8; command_size as usize];
        command[..4].copy_from_slice(&0x19u32.to_le_bytes());
        command[4..8].copy_from_slice(&command_size.to_le_bytes());
        let segment_name = format!("__S{index}");
        command[8..8 + segment_name.len()].copy_from_slice(segment_name.as_bytes());
        command[24..32].copy_from_slice(&address.to_le_bytes());
        command[32..40].copy_from_slice(&0x1000u64.to_le_bytes());
        if with_bytes {
            command[40..48].copy_from_slice(&u64::from(file_offset).to_le_bytes()); // fileoff
            command[48..56].copy_from_slice(&16u64.to_le_bytes()); // filesize
        }
        command[64..68].copy_from_slice(&1u32.to_le_bytes()); // nsects
        let section = &mut command[72..];
        section[..6].copy_from_slice(b"__data");
        section[16..16 + segment_name.len()].copy_from_slice(segment_name.as_bytes());
        section[32..40].copy_from_slice(&address.to_le_bytes());
        section[40..48].copy_from_slice(&0x10u64.to_le_bytes());
        if with_bytes {
            section[48..52].copy_from_slice(&file_offset.to_le_bytes());
        } else {
            section[64..68].copy_from_slice(&S_ZEROFILL.to_le_bytes()); // flags
        }
        bytes.extend_from_slice(&command);
    }
    bytes.resize(bytes.len() + count as usize * 16, 0xaa);
    bytes
}

#[test]
fn a_file_with_many_segments_opens_in_linear_time() {
    let bytes = many_segments(SEGMENTS);
    let probes_before = segment_index_probes();
    let started = Instant::now();
    let image = load_bytes(Some("many-segments".into()), bytes).expect("loads");
    let elapsed = started.elapsed();
    let probes = segment_index_probes() - probes_before;
    assert_eq!(image.segments().len(), SEGMENTS as usize);
    assert_eq!(image.sections().len(), SEGMENTS as usize);

    // Both halves were read as built: bytes for the first, a zerofill
    // section cut at its segment's end for the second.
    let (with_bytes, zerofill): (Vec<_>, Vec<_>) = image
        .sections()
        .iter()
        .enumerate()
        .partition(|(index, _)| (*index as u32) < SEGMENTS / 2);
    assert!(with_bytes.iter().all(|(_, s)| s.file_offset.is_some() && s.size == 0x10));
    assert!(zerofill.iter().all(|(_, s)| s.file_offset.is_none() && s.size == 0x10));

    // The questions were put to the segment index: one per section in a
    // segment with no file bytes ("is this segment empty"), one per zerofill
    // section ("how far does the segment reach"). This is the property that
    // matters, and it does not depend on the machine.
    assert_eq!(probes, u64::from(SEGMENTS), "searches of the segment index");

    // A backstop for an index that is one in name only. A quadratic open
    // takes about 80 s in a debug build; this one about 1 s.
    assert!(
        elapsed.as_secs_f64() < 30.0,
        "opening {SEGMENTS} segments took {elapsed:?}"
    );
}
