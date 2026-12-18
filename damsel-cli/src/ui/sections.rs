//! `GET /api/images/{id}/sections` (#527): the sections of an image with
//! their permissions, sizes and entropy, for the sections panel of the page.
//!
//! The server answers one request at a time, so the entropy work of a
//! request is bounded as a whole: the file and every section share one byte
//! budget (`SAMPLE_CAP`). The smallest ranges are read whole and what they
//! leave is shared out evenly among the larger ones, which are read as evenly
//! spaced chunks (`sampled: true`). A range that is the same as one already
//! measured (loaders accept sections that overlap in the file) is not read
//! again. The answer is measured once per stored image and kept with it
//! (`StoredImageHandle::sections`).

use super::image::{ServedImage, elf_bytes, elf_regions};
use super::{ApiError, AppState, lookup_image};
use axum::Json;
use axum::extract::{Path, State};
use damsel_core::BinaryImage;
use damsel_elf::ElfImage;
use serde_json::json;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::ops::Range;

/// The most bytes read for the entropy of all the sections and the file of
/// one image together.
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
#[cfg(test)]
fn measure_with_cap(bytes: &[u8], cap: usize) -> Entropy {
    measure_counting(bytes, cap).0
}

/// The entropy of `bytes` from at most `cap` of them (see
/// `sample_ranges`), and how many bytes were read.
fn measure_counting(bytes: &[u8], cap: usize) -> (Entropy, u64) {
    if bytes.is_empty() {
        return (
            Entropy {
                bits: None,
                sampled: false,
            },
            0,
        );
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
    (
        Entropy {
            bits: Some(histogram_entropy(&histogram, total)),
            sampled: total < bytes.len() as u64,
        },
        total,
    )
}

/// The entropy of each of `ranges`, reading at most about `budget` bytes in
/// all (a range is read for at least one byte). Ranges are taken from the
/// smallest up; each gets the smaller of its length and an even share of
/// what is left for the ranges not yet measured, so a small section is
/// read whole and a large one still gets a fair sample. A range with the
/// same bytes (same place, same length) as one already measured costs
/// nothing. Answers in the order of `ranges`; also how many bytes were read.
fn measure_all(ranges: &[&[u8]], budget: u64) -> (Vec<Entropy>, u64) {
    let mut answers = vec![
        Entropy {
            bits: None,
            sampled: false
        };
        ranges.len()
    ];
    // The distinct non-empty ranges, each with the rows that have it: the
    // budget is shared among these, not among the rows.
    let mut distinct: Vec<(&[u8], Vec<usize>)> = Vec::new();
    let mut place: HashMap<(usize, usize), usize> = HashMap::new();
    for (index, bytes) in ranges.iter().enumerate() {
        if bytes.is_empty() {
            continue;
        }
        let at = *place
            .entry((bytes.as_ptr() as usize, bytes.len()))
            .or_insert_with(|| {
                distinct.push((bytes, Vec::new()));
                distinct.len() - 1
            });
        distinct[at].1.push(index);
    }
    distinct.sort_by_key(|(bytes, _)| bytes.len());
    let mut left = budget;
    let mut read = 0u64;
    let mut waiting = distinct.len() as u64;
    for (bytes, rows) in distinct {
        let share = usize::try_from(left / waiting.max(1)).unwrap_or(usize::MAX);
        let (entropy, used) = measure_counting(bytes, share.min(bytes.len()));
        left = left.saturating_sub(used);
        read += used;
        for row in rows {
            answers[row] = entropy;
        }
        waiting -= 1;
    }
    (answers, read)
}

/// How a section's bytes are held by the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backing {
    /// The file holds them (all or part).
    File,
    /// The image maps zeros: no bytes in the file by design (`.bss`).
    ZeroFill,
    /// The image says the section has bytes but they cannot be read from
    /// the file: outside it, or outside every segment that maps them.
    Unreadable,
}

impl Backing {
    fn name(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::ZeroFill => "zero-fill",
            Self::Unreadable => "unreadable",
        }
    }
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
    backing: Backing,
    /// Something to say about the permissions.
    note: Option<&'static str>,
    read: Option<bool>,
    write: Option<bool>,
    execute: Option<bool>,
}

impl SectionRow {
    fn to_json(&self, entropy: Entropy) -> serde_json::Value {
        json!({
            "name": self.name,
            "segment": self.segment,
            "address": format!("{:#x}", self.address),
            // Hex text, like the address: a size can be past 2^53.
            "size": format!("{:#x}", self.size),
            "fileSize": format!("{:#x}", self.file_size),
            "fileBacked": self.backing.name(),
            "note": self.note,
            "read": self.read,
            "write": self.write,
            "execute": self.execute,
            "entropy": entropy.bits,
            "sampled": entropy.sampled,
        })
    }
}

/// What the segment commands of a Mach-O slice say about protections.
#[derive(Debug, Default, PartialEq, Eq)]
struct MachoProtections {
    /// `MH_OBJECT`: one unnamed segment holds all the sections, whatever
    /// their `segname`.
    object: bool,
    /// By segment name (the first of that name): the protections the
    /// segment is mapped with (`initprot`) and `SG_READ_ONLY`.
    segments: HashMap<String, Protection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Protection {
    read: bool,
    write: bool,
    execute: bool,
    /// `SG_READ_ONLY`: dyld makes the segment read-only once it has applied
    /// the fixups (`__DATA_CONST`), so it is mapped writable first.
    read_only_after_fixups: bool,
}

impl Protection {
    /// Read, write and execute as the section shows them: what is
    /// writable only until the fixups are applied is read-only.
    fn shown(self) -> (bool, bool, bool) {
        (
            self.read,
            self.write && !self.read_only_after_fixups,
            self.execute,
        )
    }

    fn note(self) -> Option<&'static str> {
        (self.write && self.read_only_after_fixups).then_some("read-only once dyld has bound it")
    }
}

/// The protections of the segments of a little-endian 64-bit Mach-O slice,
/// read from its load commands: `initprot` (the model keeps `maxprot`, the
/// most a segment can ever have) and the `SG_READ_ONLY` flag of
/// `segment_command_64`. Reads stay inside the slice and the load commands;
/// empty for what is not a little-endian 64-bit Mach-O.
fn macho_protections(slice: &[u8]) -> MachoProtections {
    const MH_MAGIC_64: u32 = 0xfeed_facf;
    const MH_OBJECT: u32 = 1;
    const LC_SEGMENT_64: u32 = 0x19;
    const SG_READ_ONLY: u32 = 0x10;
    const HEADER: usize = 32;
    // Offsets in `segment_command_64`.
    const INITPROT: usize = 60;
    const FLAGS: usize = 68;
    const COMMAND: usize = 72;
    let word = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(slice.get(at..at + 4)?.try_into().ok()?))
    };
    let mut found = MachoProtections::default();
    if word(0) != Some(MH_MAGIC_64) {
        return found;
    }
    found.object = word(12) == Some(MH_OBJECT);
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
        if command == LC_SEGMENT_64 && size >= COMMAND {
            let name = &slice[at + 8..at + 24];
            let name = name.split(|byte| *byte == 0).next().unwrap_or_default();
            if let (Ok(name), Some(init), Some(flags)) = (
                std::str::from_utf8(name),
                word(at + INITPROT),
                word(at + FLAGS),
            ) {
                found
                    .segments
                    .entry(name.to_string())
                    .or_insert(Protection {
                        read: init & 1 != 0,
                        write: init & 2 != 0,
                        execute: init & 4 != 0,
                        read_only_after_fixups: flags & SG_READ_ONLY != 0,
                    });
            }
        }
        at += size;
    }
    found
}

impl MachoProtections {
    /// The protections of the segment `name`; in an object file the one
    /// segment, whatever the name.
    fn of(&self, name: &str) -> Option<Protection> {
        if self.object {
            return match self.segments.len() {
                1 => self.segments.values().next().copied(),
                _ => None,
            };
        }
        self.segments.get(name).copied()
    }
}

fn macho_rows(image: &BinaryImage) -> Vec<(SectionRow, &[u8])> {
    let protections = macho_protections(image.slice_bytes());
    // The first segment of each name, found once.
    let mut by_name = HashMap::new();
    for segment in image.segments() {
        by_name.entry(segment.name.as_str()).or_insert(segment);
    }
    image
        .sections()
        .iter()
        .map(|section| {
            let wanted = section.file_size.min(section.size);
            let bytes = section
                .file_offset
                .filter(|_| wanted > 0)
                .and_then(|offset| image.bytes_for_file_range(offset, wanted));
            let backing = if bytes.is_some() || section.size == 0 {
                Backing::File
            } else if wanted == 0 {
                Backing::ZeroFill
            } else {
                Backing::Unreadable
            };
            let bytes = bytes.unwrap_or(&[]);
            let segment = by_name.get(section.segment_name.as_str()).copied();
            // The protections the segment is mapped with, else the most it can have.
            let protection = protections.of(&section.segment_name);
            let shown = protection.map(Protection::shown).or_else(|| {
                segment.map(|segment| (segment.readable, segment.writable, segment.executable))
            });
            (
                SectionRow {
                    name: section.name.clone(),
                    segment: Some(section.segment_name.clone()),
                    address: section.address,
                    size: section.size,
                    file_size: bytes.len() as u64,
                    backing,
                    note: protection.and_then(Protection::note),
                    read: shown.map(|(read, _, _)| read),
                    write: shown.map(|(_, write, _)| write),
                    execute: shown.map(|(_, _, execute)| execute),
                },
                bytes,
            )
        })
        .collect()
}

/// The first of some `[start, end)` ranges (by position) that holds an
/// address, answered by binary search: the ranges are cut at every boundary
/// into disjoint pieces, each labelled with the first range over it.
struct FirstCover {
    /// `(start, end, id)`, sorted and disjoint.
    pieces: Vec<(u64, u64, usize)>,
}

impl FirstCover {
    /// `ranges` are `(start, end, id)`; an empty range holds nothing.
    fn new(ranges: impl IntoIterator<Item = (u64, u64, usize)>) -> Self {
        let mut ranges: Vec<(u64, u64, usize)> = ranges
            .into_iter()
            .filter(|(start, end, _)| start < end)
            .collect();
        ranges.sort_by_key(|(start, _, id)| (*start, *id));
        let mut pieces: Vec<(u64, u64, usize)> = Vec::new();
        // Ranges that started and have not ended, first (smallest id) on top.
        let mut open: BinaryHeap<Reverse<(usize, u64)>> = BinaryHeap::new();
        let mut next = 0;
        let mut at = 0u64;
        while next < ranges.len() || !open.is_empty() {
            if open.is_empty() {
                at = ranges[next].0;
            }
            while next < ranges.len() && ranges[next].0 <= at {
                open.push(Reverse((ranges[next].2, ranges[next].1)));
                next += 1;
            }
            while open.peek().is_some_and(|Reverse((_, end))| *end <= at) {
                open.pop();
            }
            let Some(Reverse((id, end))) = open.peek().copied() else {
                continue;
            };
            // The piece lasts until the winner ends or another range starts.
            let stop = ranges.get(next).map_or(end, |range| range.0.min(end));
            match pieces.last_mut() {
                Some(last) if last.1 == at && last.2 == id => last.1 = stop,
                _ => pieces.push((at, stop, id)),
            }
            at = stop;
        }
        Self { pieces }
    }

    /// The id of the first range that holds `address`.
    fn find(&self, address: u64) -> Option<usize> {
        let after = self
            .pieces
            .partition_point(|(start, _, _)| *start <= address);
        let (_, end, id) = self.pieces[..after].last()?;
        (address < *end).then_some(*id)
    }
}

/// Whether some range holds all of `[start, end)`, by binary search.
struct Containing {
    /// `(start, greatest end of the ranges up to here)`, sorted.
    starts: Vec<(u64, u64)>,
}

impl Containing {
    fn new(ranges: impl IntoIterator<Item = Range<u64>>) -> Self {
        let mut ranges: Vec<Range<u64>> = ranges.into_iter().collect();
        ranges.sort_by_key(|range| range.start);
        let mut greatest = 0;
        let starts = ranges
            .iter()
            .map(|range| {
                greatest = greatest.max(range.end);
                (range.start, greatest)
            })
            .collect();
        Self { starts }
    }

    fn contains(&self, start: u64, end: u64) -> bool {
        let after = self.starts.partition_point(|(first, _)| *first <= start);
        after > 0 && end <= self.starts[after - 1].1
    }
}

/// The program headers of a linked ELF as ranges, built once so that each
/// section is placed by binary search and not by a scan of the headers.
struct ElfMap {
    /// Any `PT_LOAD` at all.
    has_load: bool,
    /// The `PT_LOAD` that gives the bytes of an address, as the loader
    /// reads them: the first whose file size holds it.
    by_file: FirstCover,
    /// `(address, file size, offset)` of each `PT_LOAD`, by position.
    loads: Vec<(u64, u64, u64)>,
    /// Where any `PT_LOAD` maps memory (`p_memsz`).
    mapped: FirstCover,
    /// Where a writable `PT_LOAD` maps memory.
    writable: FirstCover,
    relro: Containing,
}

impl ElfMap {
    fn new(image: &ElfImage) -> Self {
        let loads: Vec<_> = image
            .segments
            .iter()
            .filter(|segment| segment.kind == "load")
            .collect();
        let memory = |segment: &damsel_elf::ElfSegment| {
            (
                segment.address,
                segment.address.saturating_add(segment.size),
            )
        };
        Self {
            has_load: !loads.is_empty(),
            by_file: FirstCover::new(loads.iter().enumerate().filter_map(|(id, segment)| {
                Some((
                    segment.address,
                    segment.address.checked_add(segment.file_size)?,
                    id,
                ))
            })),
            loads: loads
                .iter()
                .map(|segment| (segment.address, segment.file_size, segment.file_offset))
                .collect(),
            mapped: FirstCover::new(loads.iter().enumerate().map(|(id, segment)| {
                let (start, end) = memory(segment);
                (start, end, id)
            })),
            writable: FirstCover::new(
                loads
                    .iter()
                    .enumerate()
                    .filter(|(_, segment)| segment.writable)
                    .map(|(id, segment)| {
                        let (start, end) = memory(segment);
                        (start, end, id)
                    }),
            ),
            relro: Containing::new(
                image
                    .segments
                    .iter()
                    .filter(|segment| segment.kind == "gnu_relro")
                    .map(|segment| segment.address..segment.address.saturating_add(segment.size)),
            ),
        }
    }

    /// What `ElfImage::bytes_from_vaddr` answers for a linked image whose
    /// mapped bytes are `file`, without a scan of the headers.
    fn bytes<'a>(&self, file: &'a [u8], address: u64, length: usize) -> &'a [u8] {
        let Some(id) = self.by_file.find(address) else {
            return &[];
        };
        let (base, size, offset) = self.loads[id];
        let into = address - base;
        let Some(offset) = offset
            .checked_add(into)
            .and_then(|offset| usize::try_from(offset).ok())
        else {
            return &[];
        };
        let available = file
            .len()
            .saturating_sub(offset)
            .min(usize::try_from(size - into).unwrap_or(usize::MAX));
        file.get(offset..offset + length.min(available))
            .unwrap_or(&[])
    }
}

fn elf_rows(image: &ElfImage) -> Vec<(SectionRow, &[u8])> {
    // A linked image is placed by the index; an object file maps its laid-out
    // sections (not in the program headers) and keeps the image's own reads.
    let map = (!image.is_relocatable).then(|| ElfMap::new(image));
    let no_headers = image.segments.is_empty();
    elf_regions(image)
        .into_iter()
        .map(|region| {
            let wanted = usize::try_from(region.size).unwrap_or(usize::MAX);
            let bytes = match &map {
                Some(map) => map.bytes(image.slice_bytes(), region.address, wanted),
                None => elf_bytes(image, region.address, wanted),
            };
            let end = region.address.saturating_add(region.size);
            let Some(map) = &map else {
                // An object file: no program headers say anything.
                return (
                    SectionRow {
                        name: region.name.to_string(),
                        segment: None,
                        address: region.address,
                        size: region.size,
                        file_size: bytes.len() as u64,
                        // A PROGBITS section the file does not hold (its
                        // offset is past the end) is not zero-fill.
                        backing: if !bytes.is_empty() {
                            Backing::File
                        } else if region.nobits {
                            Backing::ZeroFill
                        } else {
                            Backing::Unreadable
                        },
                        note: None,
                        read: Some(true),
                        write: None,
                        execute: Some(region.executable),
                    },
                    bytes,
                );
            };
            let mapped = map.mapped.find(region.address).is_some();
            // Part of the section the file does not hold: zeros only where
            // a segment maps it past its file size; bytes that its file size
            // promises and the file lacks are not there. An image with no
            // loads says nothing, and its section is taken as zeros.
            let backing = if !bytes.is_empty() {
                Backing::File
            } else if !map.has_load {
                Backing::ZeroFill
            } else if map.by_file.find(region.address).is_some() || !mapped {
                Backing::Unreadable
            } else {
                Backing::ZeroFill
            };
            // The segment that maps the section says whether it is writable;
            // an image with no program headers does not say.
            let write = (!no_headers).then(|| map.writable.find(region.address).is_some());
            // Mapped writable for the dynamic linker, read-only after it
            // has relocated (`PT_GNU_RELRO`).
            let relro_only = write == Some(true) && map.relro.contains(region.address, end);
            // A section outside every `PT_LOAD` is not in the loaded image.
            let unmapped = map.has_load && !mapped;
            (
                SectionRow {
                    name: region.name.to_string(),
                    segment: None,
                    address: region.address,
                    size: region.size,
                    file_size: bytes.len() as u64,
                    backing,
                    note: if unmapped {
                        Some("not mapped by any PT_LOAD")
                    } else {
                        relro_only.then_some("read-only after relocation")
                    },
                    read: (!unmapped).then_some(true),
                    write: if unmapped {
                        None
                    } else if relro_only {
                        Some(false)
                    } else {
                        write
                    },
                    execute: (!unmapped).then_some(region.executable),
                },
                bytes,
            )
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
    let mut ranges: Vec<&[u8]> = rows.iter().map(|(_, bytes)| *bytes).collect();
    ranges.push(file);
    let (entropies, _) = measure_all(&ranges, SAMPLE_CAP as u64);
    let file_entropy = entropies[rows.len()];
    json!({
        "sections": rows
            .iter()
            .zip(&entropies)
            .map(|((row, _), entropy)| row.to_json(*entropy))
            .collect::<Vec<_>>(),
        "file": {
            "size": format!("{:#x}", file.len()),
            "entropy": file_entropy.bits,
            "sampled": file_entropy.sampled,
        },
    })
}

/// GET /api/images/{id}/sections — the sections of the image.
///
/// ```json
/// { "sections": [{ "name": "__text", "segment": "__TEXT",
///                  "address": "0x1000005b8", "size": "0x128",
///                  "fileSize": "0x128", "fileBacked": "file", "note": null,
///                  "read": true, "write": false, "execute": true,
///                  "entropy": 5.2, "sampled": false }],
///   "file": { "size": "0xc4b8", "entropy": 3.1, "sampled": false } }
/// ```
///
/// `size` is the size in memory and `fileSize` the bytes the file holds for
/// the section, both as hex text (a size can be past 2^53). `fileBacked` is
/// `"file"`, `"zero-fill"` (no bytes in the file by design: `.bss`,
/// `__bss`) or `"unreadable"` (the image says the section has bytes the
/// file cannot give: outside the file (a `PROGBITS` section of an object file
/// whose offset is past the end too), or an ELF section outside every
/// `PT_LOAD`). `entropy` is Shannon entropy in bits per byte over the file
/// bytes, `null` when there are none; `sampled` says that only evenly
/// spaced chunks were read. All the entropy of one request is read within
/// one byte budget (`SAMPLE_CAP`), and sections over the same bytes are
/// read once. `segment` is null for an ELF; a permission is null where the
/// image does not say. `note` explains a permission: a Mach-O segment with
/// `SG_READ_ONLY` (`__DATA_CONST`) and an ELF section inside `PT_GNU_RELRO`
/// are shown read-only, as they are once the loader has done its work. The
/// sections are those of the image summary. The answer is measured by the
/// first request and kept with the image.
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

    fn measure(bytes: &[u8]) -> Entropy {
        measure_with_cap(bytes, SAMPLE_CAP)
    }

    fn bits(bytes: &[u8]) -> f64 {
        measure(bytes).bits.expect("some bytes")
    }

    /// A 64-bit Mach-O of the given file type with one segment command per
    /// `(name, maxprot, initprot, flags)`.
    fn macho(file_type: u32, segments: &[(&str, u32, u32, u32)]) -> Vec<u8> {
        let mut slice = vec![0u8; 32];
        slice[..4].copy_from_slice(&0xfeed_facf_u32.to_le_bytes());
        slice[12..16].copy_from_slice(&file_type.to_le_bytes());
        slice[16..20].copy_from_slice(&(segments.len() as u32).to_le_bytes());
        slice[20..24].copy_from_slice(&(72 * segments.len() as u32).to_le_bytes());
        for (name, max, init, flags) in segments {
            let mut command = vec![0u8; 72];
            command[..4].copy_from_slice(&0x19u32.to_le_bytes());
            command[4..8].copy_from_slice(&72u32.to_le_bytes());
            command[8..8 + name.len()].copy_from_slice(name.as_bytes());
            command[56..60].copy_from_slice(&max.to_le_bytes());
            command[60..64].copy_from_slice(&init.to_le_bytes());
            command[68..72].copy_from_slice(&flags.to_le_bytes());
            slice.extend_from_slice(&command);
        }
        slice
    }

    #[test]
    fn initprot_is_read_where_it_differs_from_maxprot() {
        // maxprot rwx, initprot r-- : the segment is mapped read-only.
        let slice = macho(2, &[("__DATA", 7, 1, 0)]);
        let found = macho_protections(&slice);
        assert_eq!(
            found.of("__DATA").map(Protection::shown),
            Some((true, false, false))
        );
        assert_eq!(found.of("__DATA").and_then(Protection::note), None);
        assert!(found.of("__OTHER").is_none());
        // The same segment with initprot rw- is writable.
        let slice = macho(2, &[("__DATA", 7, 3, 0)]);
        assert_eq!(
            macho_protections(&slice)
                .of("__DATA")
                .map(Protection::shown),
            Some((true, true, false))
        );
    }

    #[test]
    fn a_segment_read_only_after_fixups_shows_read_only_with_a_note() {
        // __DATA_CONST: rw- while dyld binds, SG_READ_ONLY (0x10) after.
        let slice = macho(2, &[("__DATA_CONST", 3, 3, 0x10), ("__DATA", 3, 3, 0)]);
        let found = macho_protections(&slice);
        let constant = found.of("__DATA_CONST").expect("segment");
        assert_eq!(constant.shown(), (true, false, false));
        assert!(constant.note().expect("a note").contains("dyld"));
        let data = found.of("__DATA").expect("segment");
        assert_eq!(data.shown(), (true, true, false));
        assert_eq!(data.note(), None);
    }

    #[test]
    fn an_object_file_uses_its_one_unnamed_segment() {
        let slice = macho(1, &[("", 7, 7, 0)]);
        let found = macho_protections(&slice);
        assert_eq!(
            found.of("__TEXT").map(Protection::shown),
            Some((true, true, true))
        );
        assert_eq!(
            found.of("__DATA").map(Protection::shown),
            Some((true, true, true))
        );
        // More than one segment in an object file says nothing certain.
        let slice = macho(1, &[("", 7, 7, 0), ("x", 7, 5, 0)]);
        assert!(macho_protections(&slice).of("__TEXT").is_none());
    }

    #[test]
    fn the_protection_parser_stays_inside_its_input() {
        let slice = macho(2, &[("__DATA", 7, 1, 0)]);
        // A truncated command list is not read past its end.
        assert!(macho_protections(&slice[..80]).segments.is_empty());
        assert!(macho_protections(&[]).segments.is_empty());
        // A command that claims more than the load commands hold is not read.
        let mut long = slice.clone();
        long[36..40].copy_from_slice(&0xffff_ff00u32.to_le_bytes());
        assert!(macho_protections(&long).segments.is_empty());
        // A command too short to hold the flags is skipped.
        let mut short = slice;
        short[36..40].copy_from_slice(&68u32.to_le_bytes());
        short[20..24].copy_from_slice(&68u32.to_le_bytes());
        assert!(macho_protections(&short).segments.is_empty());
    }

    #[test]
    fn the_budget_is_shared_by_all_ranges_and_equal_ranges_cost_once() {
        // 1,000 equal ranges over one buffer: read once.
        let data: Vec<u8> = (0..100_000).map(|at| (at * 7 % 253) as u8).collect();
        let same: Vec<&[u8]> = (0..1000).map(|_| &data[..]).collect();
        let (answers, read) = measure_all(&same, 1 << 30);
        assert_eq!(read, data.len() as u64);
        assert!(
            answers
                .iter()
                .all(|entropy| *entropy == answers[0] && !entropy.sampled)
        );

        // Many different large ranges: the total stays near the budget and
        // every one gets some sample.
        let big = vec![3u8; 1 << 20];
        let distinct: Vec<&[u8]> = (0..200).map(|at| &big[at..]).collect();
        let budget = 1 << 18;
        let (answers, read) = measure_all(&distinct, budget);
        assert!(read <= budget + 200 * 256, "read {read}");
        assert!(
            answers
                .iter()
                .all(|entropy| entropy.bits.is_some() && entropy.sampled)
        );

        // Small ranges are read whole and leave their share to the large one.
        let small = [1u8; 100];
        let large = vec![9u8; 100_000];
        let (answers, _) = measure_all(&[&large, &small, &[]], 10_000);
        assert!(!answers[1].sampled);
        assert!(answers[0].sampled && answers[0].bits.is_some());
        assert_eq!(answers[2].bits, None);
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

    #[test]
    fn first_cover_agrees_with_a_scan_of_overlapping_ranges() {
        let mut state = 12345u64;
        let mut next = move |limit: u64| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) % limit
        };
        for _ in 0..200 {
            let ranges: Vec<(u64, u64, usize)> = (0..next(12) as usize)
                .map(|id| {
                    let start = next(60);
                    (start, start + next(25), id)
                })
                .collect();
            let cover = FirstCover::new(ranges.iter().copied());
            for address in 0..100 {
                let scan = ranges
                    .iter()
                    .find(|(start, end, _)| (*start..*end).contains(&address))
                    .map(|(_, _, id)| *id);
                assert_eq!(cover.find(address), scan, "{ranges:?} at {address}");
            }
        }
    }

    #[test]
    fn identical_ranges_do_not_take_budget_shares() {
        // 100 rows over one 1000-byte range and one 10-byte range, with a
        // budget that reads the large one whole only if it is not split 100
        // ways.
        let large = vec![3u8; 1000];
        let small = [1u8; 10];
        let mut ranges: Vec<&[u8]> = vec![&large; 100];
        ranges.push(&small);
        let (answers, read) = measure_all(&ranges, 1010);
        assert_eq!(read, 1010);
        assert!(answers.iter().all(|entropy| !entropy.sampled));
    }
}
