//! Opening a Mach-O with very many segments (#564).
//!
//! Each section is placed against the segments that hold its address, so a
//! scan of the segment list per section makes the open quadratic in the
//! segment count. The size is the one of the report; a linear open takes
//! well under a second in a debug build, a quadratic one over a minute.

use damsel_macho::load_bytes;
use std::time::Instant;

const SEGMENTS: u32 = 60_000;

/// A 64-bit arm64 MH_EXECUTE with one `LC_SEGMENT_64` per segment, each with
/// one section. The segments sit at ascending addresses, the first half
/// with file bytes and the second half (a zerofill section each) without.
fn many_segments(count: u32) -> Vec<u8> {
    let command_size = 72 + 80;
    let mut bytes = vec![0u8; 32];
    bytes[..4].copy_from_slice(&0xfeed_facf_u32.to_le_bytes());
    bytes[4..8].copy_from_slice(&0x0100_000cu32.to_le_bytes()); // CPU_TYPE_ARM64
    bytes[12..16].copy_from_slice(&2u32.to_le_bytes()); // MH_EXECUTE
    bytes[16..20].copy_from_slice(&count.to_le_bytes());
    bytes[20..24].copy_from_slice(&(command_size * count).to_le_bytes());
    for index in 0..count {
        let address = 0x1_0000_0000u64 + u64::from(index) * 0x1000;
        let mut command = vec![0u8; command_size as usize];
        command[..4].copy_from_slice(&0x19u32.to_le_bytes());
        command[4..8].copy_from_slice(&command_size.to_le_bytes());
        let segment_name = format!("__S{index}");
        command[8..8 + segment_name.len()].copy_from_slice(segment_name.as_bytes());
        command[24..32].copy_from_slice(&address.to_le_bytes());
        command[32..40].copy_from_slice(&0x1000u64.to_le_bytes());
        command[64..68].copy_from_slice(&1u32.to_le_bytes()); // nsects
        let section = &mut command[72..];
        section[..6].copy_from_slice(b"__data");
        section[16..16 + segment_name.len()].copy_from_slice(segment_name.as_bytes());
        section[32..40].copy_from_slice(&address.to_le_bytes());
        section[40..48].copy_from_slice(&0x10u64.to_le_bytes());
        bytes.extend_from_slice(&command);
    }
    bytes
}

#[test]
fn a_file_with_many_segments_opens_in_linear_time() {
    let bytes = many_segments(SEGMENTS);
    let started = Instant::now();
    let image = load_bytes(Some("many-segments".into()), bytes).expect("loads");
    let elapsed = started.elapsed();
    assert_eq!(image.segments().len(), SEGMENTS as usize);
    assert_eq!(image.sections().len(), SEGMENTS as usize);
    assert!(
        elapsed.as_secs_f64() < 5.0,
        "opening {SEGMENTS} segments took {elapsed:?}"
    );
}
