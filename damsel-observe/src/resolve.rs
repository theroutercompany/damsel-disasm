//! Runtime address to static address.

use crate::model::{Backing, MemoryRegion};
use serde::Serialize;

/// One loadable segment of a file: where its bytes sit in the file and
/// at which static address they are meant to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadSegment {
    pub address: u64,
    pub file_offset: u64,
    /// Bytes the file holds for this segment (`p_filesz`), not the
    /// larger size it takes in memory.
    pub file_size: u64,
    /// The segment is meant to be executed.
    pub executable: bool,
}

/// The loadable segments of one file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModuleLayout {
    pub segments: Vec<LoadSegment>,
}

/// A runtime address, placed in the file it was mapped from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StaticLocation {
    /// Path of the mapped file as the kernel reports it.
    pub path: String,
    /// The address the static listing of that file uses.
    pub static_address: u64,
    /// Runtime address minus static address, for this loaded instance.
    pub load_bias: u64,
    /// Offset in the file of the byte at this address.
    pub file_offset: u64,
}

/// Why a runtime address has no static address.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    #[error("address {address:#x} is not mapped")]
    NotMapped { address: u64 },
    #[error("address {address:#x} is in memory with no file behind it")]
    NoFile { address: u64 },
    #[error("the file has no loadable segment")]
    NoLoadSegments,
    #[error("the lowest mapping of {path} does not hold the file's first segment")]
    FirstSegmentNotMapped { path: String },
    #[error("the mapping at {address:#x} does not agree with the segments of {path}")]
    LayoutMismatch { address: u64, path: String },
    #[error("{path} was deleted after it was mapped")]
    FileDeleted { path: String },
    #[error("address {address:#x} is in a mapping of {path}, outside the bytes its segments load")]
    OutsideSegments { address: u64, path: String },
    #[error("the mappings of {path} around {address:#x} fit its segments in more than one way")]
    AmbiguousLayout { address: u64, path: String },
}

/// Largest page size of the supported architectures (64 KiB on some
/// arm64 kernels). A mapping covers its segment rounded out to pages,
/// so an address may lie this far outside the segment's file bytes.
const MAX_PAGE_SIZE: u64 = 0x1_0000;

/// The region that holds `address`. `regions` must be sorted by start.
pub fn region_containing(regions: &[MemoryRegion], address: u64) -> Option<&MemoryRegion> {
    region_index(regions, address).map(|index| &regions[index])
}

fn region_index(regions: &[MemoryRegion], address: u64) -> Option<usize> {
    let index = regions
        .partition_point(|region| region.start <= address)
        .checked_sub(1)?;
    regions[index].contains(address).then_some(index)
}

fn same_file(a: &MemoryRegion, b: &MemoryRegion) -> bool {
    a.inode == b.inode && a.device == b.device && a.backing == b.backing
}

/// Lowest mapping of the loaded instance of the file that region `index`
/// belongs to: walk down through touching regions of the same file.
/// Anonymous regions in between (zero-filled tails of segments) are
/// walked through.
fn instance_start(regions: &[MemoryRegion], index: usize) -> usize {
    let target = &regions[index];
    let mut lowest = index;
    let mut cursor = index;
    while cursor > 0 && regions[cursor - 1].end == regions[cursor].start {
        let below = &regions[cursor - 1];
        if same_file(below, target) {
            lowest = cursor - 1;
        } else if below.backing != Backing::Anonymous {
            break;
        }
        cursor -= 1;
    }
    lowest
}

/// Static address of `address` in the file mapped there.
///
/// `layout` must be the segment table of that file. The load bias comes
/// from the lowest mapping of this loaded instance of the file and the
/// file's first segment. The result is returned only when the offset of
/// the mapping that holds `address` confirms it.
///
/// A lookup by file offset alone would be ambiguous: linkers let
/// adjacent segments share a file page, and the loader maps that page
/// once per segment. The load bias is the same for every mapping of one
/// instance, so it is not.
pub fn resolve(
    regions: &[MemoryRegion],
    address: u64,
    layout: &ModuleLayout,
) -> Result<StaticLocation, ResolveError> {
    let index = region_index(regions, address).ok_or(ResolveError::NotMapped { address })?;
    let region = &regions[index];
    let path = region
        .file_path()
        .ok_or(ResolveError::NoFile { address })?;
    let first = layout
        .segments
        .iter()
        .min_by_key(|segment| segment.address)
        .ok_or(ResolveError::NoLoadSegments)?;

    // The lowest mapping must hold the file offset of the first segment.
    let lowest = &regions[instance_start(regions, index)];
    let into_lowest = first
        .file_offset
        .checked_sub(lowest.offset)
        .filter(|delta| *delta < lowest.len())
        .ok_or_else(|| ResolveError::FirstSegmentNotMapped {
            path: path.to_string(),
        })?;
    // Runtime address of the first segment's first byte, minus its
    // static address. Modular: a bias may wrap for unusual link bases.
    let load_bias = lowest
        .start
        .wrapping_add(into_lowest)
        .wrapping_sub(first.address);
    let static_address = address.wrapping_sub(load_bias);
    let mismatch = || ResolveError::LayoutMismatch {
        address,
        path: path.to_string(),
    };
    let file_offset = region
        .offset
        .checked_add(address - region.start)
        .ok_or_else(mismatch)?;

    // Confirmation: some segment places this static address at exactly
    // the file offset the mapping gives it.
    let confirmed = layout.segments.iter().any(|segment| {
        let delta = i128::from(static_address) - i128::from(segment.address);
        delta == i128::from(file_offset) - i128::from(segment.file_offset)
            && delta >= -i128::from(MAX_PAGE_SIZE)
            && delta < i128::from(segment.file_size) + i128::from(MAX_PAGE_SIZE)
    });
    if !confirmed {
        return Err(mismatch());
    }
    Ok(StaticLocation {
        path: path.to_string(),
        static_address,
        load_bias,
        file_offset,
    })
}
