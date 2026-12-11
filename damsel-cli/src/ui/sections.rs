//! `GET /api/images/{id}/sections` (#527): the sections of an image with
//! their permissions, sizes and entropy, for the sections panel of the page.
//!
//! The server answers one request at a time, so the entropy of a section is
//! one pass over its file bytes with a 256-bucket histogram, and a section
//! over `SAMPLE_CAP` bytes is read as evenly spaced chunks that add up to
//! the cap (`sampled: true`). The answer is measured once per stored image
//! and kept with it (`StoredImageHandle::sections`).

use super::image::{ServedImage, elf_bytes, elf_regions};
use super::{ApiError, AppState, lookup_image};
use axum::Json;
use axum::extract::{Path, State};
use damsel_core::BinaryImage;
use damsel_elf::ElfImage;
use serde_json::json;
use std::collections::HashMap;
use std::ops::Range;

/// The most bytes of one section (or of the whole file) that are read for
/// its entropy.
const SAMPLE_CAP: usize = 64 << 20;
/// The chunks a sampled section is read in.
const SAMPLE_CHUNKS: usize = 256;

/// The entropy of a measured byte range.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Entropy {
    /// Shannon entropy in bits per byte, 0 to 8; `None` for no bytes.
    bits: Option<f64>,
    /// Only some of the bytes were read.
    sampled: bool,
}

/// The ranges of a `len`-byte input that are read when at most `cap` bytes
/// are: the whole input when it fits, else `SAMPLE_CHUNKS` equal chunks
/// that start evenly spaced over the input (the first at its start, the
/// last ending at its end).
fn sample_ranges(len: usize, cap: usize) -> Vec<Range<usize>> {
    if len <= cap {
        return std::iter::once(0..len).collect();
    }
    let chunks = SAMPLE_CHUNKS.min(cap.max(1));
    let size = (cap / chunks).max(1);
    let span = len - size;
    (0..chunks)
        .map(|index| {
            let start = if chunks == 1 {
                0
            } else {
                // `index * span` cannot overflow: both are below 2^48 for
                // any file this process can hold in memory.
                index * span / (chunks - 1)
            };
            start..start + size
        })
        .collect()
}

/// Shannon entropy, in bits per byte, of a histogram of `total` bytes.
fn histogram_entropy(histogram: &[u64; 256], total: u64) -> f64 {
    let total = total as f64;
    let bits: f64 = histogram
        .iter()
        .filter(|count| **count > 0)
        .map(|count| {
            let p = *count as f64 / total;
            -p * p.log2()
        })
        .sum();
    // -0.0 for a single value, and rounding past 8 for a flat one.
    bits.clamp(0.0, 8.0) + 0.0
}

/// The entropy of `bytes`, one pass over them, or over `cap` bytes of them
/// in evenly spaced chunks when there are more.
fn measure_with_cap(bytes: &[u8], cap: usize) -> Entropy {
    if bytes.is_empty() {
        return Entropy {
            bits: None,
            sampled: false,
        };
    }
    let mut histogram = [0u64; 256];
    let mut total = 0u64;
    for range in sample_ranges(bytes.len(), cap) {
        let chunk = &bytes[range];
        total += chunk.len() as u64;
        for byte in chunk {
            histogram[usize::from(*byte)] += 1;
        }
    }
    Entropy {
        bits: Some(histogram_entropy(&histogram, total)),
        sampled: total < bytes.len() as u64,
    }
}

fn measure(bytes: &[u8]) -> Entropy {
    measure_with_cap(bytes, SAMPLE_CAP)
}

/// One section as the page lists it.
struct SectionRow {
    name: String,
    /// The Mach-O segment; an ELF section has none.
    segment: Option<String>,
    address: u64,
    /// The size in memory.
    size: u64,
    /// The bytes the file holds for it: 0 for zero-fill.
    file_size: u64,
    read: Option<bool>,
    write: Option<bool>,
    execute: Option<bool>,
    entropy: Entropy,
}

impl SectionRow {
    fn to_json(&self) -> serde_json::Value {
        json!({
            "name": self.name,
            "segment": self.segment,
            "address": format!("{:#x}", self.address),
            "size": self.size,
            "fileSize": self.file_size,
            "read": self.read,
            "write": self.write,
            "execute": self.execute,
            "entropy": self.entropy.bits,
            "sampled": self.entropy.sampled,
        })
    }
}

/// The protections a segment is mapped with (`initprot`), by segment name,
/// read from the 64-bit load commands of the slice. The model keeps `maxprot`
/// (the most the segment can ever have), which says `rw-` for `__DATA_CONST`,
/// mapped read-only once dyld has bound it. Empty for what is not a
/// little-endian 64-bit Mach-O.
fn initial_protections(slice: &[u8]) -> HashMap<String, (bool, bool, bool)> {
    const MH_MAGIC_64: u32 = 0xfeed_facf;
    const LC_SEGMENT_64: u32 = 0x19;
    const HEADER: usize = 32;
    const INITPROT: usize = 60;
    let word = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(slice.get(at..at + 4)?.try_into().ok()?))
    };
    let mut found = HashMap::new();
    if word(0) != Some(MH_MAGIC_64) {
        return found;
    }
    let (Some(count), Some(total)) = (word(16), word(20)) else {
        return found;
    };
    let end = HEADER.saturating_add(total as usize).min(slice.len());
    let mut at = HEADER;
    for _ in 0..count {
        let (Some(command), Some(size)) = (word(at), word(at + 4)) else {
            break;
        };
        let size = size as usize;
        if size < 8 || at.saturating_add(size) > end {
            break;
        }
        if command == LC_SEGMENT_64 && size >= INITPROT + 4 {
            let name = &slice[at + 8..at + 24];
            let name = name.split(|byte| *byte == 0).next().unwrap_or_default();
            if let (Ok(name), Some(protection)) = (std::str::from_utf8(name), word(at + INITPROT)) {
                found.entry(name.to_string()).or_insert((
                    protection & 1 != 0,
                    protection & 2 != 0,
                    protection & 4 != 0,
                ));
            }
        }
        at += size;
    }
    found
}

fn macho_rows(image: &BinaryImage) -> Vec<SectionRow> {
    let initial = initial_protections(image.slice_bytes());
    image
        .sections()
        .iter()
        .map(|section| {
            let bytes = if section.file_size == 0 {
                None
            } else {
                section.file_offset.and_then(|offset| {
                    image.bytes_for_file_range(offset, section.file_size.min(section.size))
                })
            }
            .unwrap_or(&[]);
            let segment = image
                .segments()
                .iter()
                .find(|segment| segment.name == section.segment_name);
            // The protections the segment is mapped with, else the most it can have.
            let protection = initial.get(&section.segment_name).copied().or_else(|| {
                segment.map(|segment| (segment.readable, segment.writable, segment.executable))
            });
            SectionRow {
                name: section.name.clone(),
                segment: Some(section.segment_name.clone()),
                address: section.address,
                size: section.size,
                file_size: bytes.len() as u64,
                read: protection.map(|(read, _, _)| read),
                write: protection.map(|(_, write, _)| write),
                execute: protection.map(|(_, _, execute)| execute),
                entropy: measure(bytes),
            }
        })
        .collect()
}

fn elf_rows(image: &ElfImage) -> Vec<SectionRow> {
    elf_regions(image)
        .into_iter()
        .map(|region| {
            let wanted = usize::try_from(region.size).unwrap_or(usize::MAX);
            let bytes = elf_bytes(image, region.address, wanted);
            // The segment that maps the section says whether it is writable;
            // an image with no program headers does not say.
            let write = (!image.segments.is_empty()).then(|| {
                image.segments.iter().any(|segment| {
                    segment.kind == "load"
                        && segment.writable
                        && (segment.address..segment.address.saturating_add(segment.size))
                            .contains(&region.address)
                })
            });
            SectionRow {
                name: region.name.to_string(),
                segment: None,
                address: region.address,
                size: region.size,
                file_size: bytes.len() as u64,
                // Every part of the loaded image can be read.
                read: Some(true),
                write,
                execute: Some(region.executable),
                entropy: measure(bytes),
            }
        })
        .collect()
}

/// The answer of the route for `image`.
fn sections_answer(image: &ServedImage) -> serde_json::Value {
    let rows = match image {
        ServedImage::MachO(image) => macho_rows(image),
        ServedImage::Elf(image) => elf_rows(image),
    };
    let file = image.file_bytes();
    let entropy = measure(file);
    json!({
        "sections": rows.iter().map(SectionRow::to_json).collect::<Vec<_>>(),
        "file": {
            "size": file.len(),
            "entropy": entropy.bits,
            "sampled": entropy.sampled,
        },
    })
}

/// GET /api/images/{id}/sections — the sections of the image.
///
/// ```json
/// { "sections": [{ "name": "__text", "segment": "__TEXT",
///                  "address": "0x1000005b8", "size": 296, "fileSize": 296,
///                  "read": true, "write": false, "execute": true,
///                  "entropy": 5.2, "sampled": false }],
///   "file": { "size": 50360, "entropy": 3.1, "sampled": false } }
/// ```
///
/// `size` is the size in memory and `fileSize` the bytes the file holds for
/// the section, 0 for zero-fill (`.bss`, `__bss`). `entropy` is Shannon
/// entropy in bits per byte over those bytes, `null` when there are none;
/// `sampled` says that only evenly spaced chunks of a large section were
/// read. `segment` is null for an ELF; a permission is null where the image
/// does not say. The sections are those of the image summary. The answer is
/// measured by the first request and kept with the image.
pub(super) async fn image_sections(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let stored = lookup_image(&state, &image_id)?;
    let answer = stored
        .sections
        .get_or_init(|| sections_answer(&stored.image));
    Ok(Json(answer.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(bytes: &[u8]) -> f64 {
        measure(bytes).bits.expect("some bytes")
    }

    #[test]
    fn initial_protections_are_read_from_the_segment_commands() {
        let mut slice = vec![0u8; 32];
        slice[..4].copy_from_slice(&0xfeed_facf_u32.to_le_bytes());
        let mut command = vec![0u8; 72];
        command[..4].copy_from_slice(&0x19u32.to_le_bytes());
        command[4..8].copy_from_slice(&72u32.to_le_bytes());
        command[8..14].copy_from_slice(b"__DATA");
        command[56..60].copy_from_slice(&7u32.to_le_bytes());
        command[60..64].copy_from_slice(&1u32.to_le_bytes());
        slice.extend_from_slice(&command);
        slice[16..20].copy_from_slice(&1u32.to_le_bytes());
        slice[20..24].copy_from_slice(&72u32.to_le_bytes());
        assert_eq!(
            initial_protections(&slice).get("__DATA"),
            Some(&(true, false, false))
        );
        // A truncated command list is not read past its end.
        assert!(initial_protections(&slice[..80]).is_empty());
        assert!(initial_protections(&[]).is_empty());
    }

    #[test]
    fn no_bytes_have_no_entropy() {
        assert_eq!(
            measure(&[]),
            Entropy {
                bits: None,
                sampled: false
            }
        );
    }

    #[test]
    fn all_zero_bytes_have_zero_entropy() {
        let entropy = bits(&[0; 4096]);
        assert_eq!(entropy, 0.0);
        assert!(entropy.is_sign_positive());
    }

    #[test]
    fn every_byte_value_equally_often_has_eight_bits() {
        let bytes: Vec<u8> = (0..256 * 16).map(|at| at as u8).collect();
        assert!((bits(&bytes) - 8.0).abs() < 1e-12);
    }

    #[test]
    fn two_values_equally_often_have_one_bit() {
        let bytes: Vec<u8> = (0..1000).map(|at| (at % 2) as u8).collect();
        assert!((bits(&bytes) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn a_small_input_is_read_whole() {
        let entropy = measure_with_cap(&[1, 2, 3], 3);
        assert!(!entropy.sampled);
    }

    #[test]
    fn a_large_input_is_sampled_within_the_cap() {
        let len = 10_000_000;
        let cap = 1 << 16;
        for (ranges, cap) in [
            (sample_ranges(len, cap), cap),
            (sample_ranges(len, 100), 100),
        ] {
            let read: usize = ranges.iter().map(|range| range.len()).sum();
            assert!(read <= cap);
            assert!(read > 0);
            // Ascending, inside the input, and reaching both ends.
            assert!(ranges.iter().all(|range| range.end <= len));
            assert!(ranges.windows(2).all(|pair| pair[0].start < pair[1].start));
            assert_eq!(ranges[0].start, 0);
            assert_eq!(ranges.last().expect("a chunk").end, len);
        }

        let bytes: Vec<u8> = (0..cap * 4).map(|at| (at % 251) as u8).collect();
        let sampled = measure_with_cap(&bytes, cap);
        assert!(sampled.sampled);
        let exact = measure_with_cap(&bytes, bytes.len()).bits.expect("bytes");
        assert!((sampled.bits.expect("bytes") - exact).abs() < 0.05);
    }

    #[test]
    fn a_cap_below_the_chunk_count_still_samples_within_it() {
        let ranges = sample_ranges(1000, 3);
        assert_eq!(ranges.len(), 3);
        assert!(ranges.iter().map(|range| range.len()).sum::<usize>() <= 3);
        assert_eq!(ranges.last().expect("a chunk").end, 1000);
        // A cap of 0 reads one byte, not nothing and not a panic.
        let one = measure_with_cap(&[7; 50], 0);
        assert!(one.sampled);
        assert_eq!(one.bits, Some(0.0));
    }
}
