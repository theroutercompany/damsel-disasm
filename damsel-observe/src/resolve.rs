//! Runtime address to static address.

use crate::model::MemoryRegion;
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
    #[error("the file has no loadable segment with bytes in the file")]
    NoLoadSegments,
    #[error("the mappings of {path} around {address:#x} do not hold its segments")]
    LayoutMismatch { address: u64, path: String },
    #[error("{path} was deleted after it was mapped")]
    FileDeleted { path: String },
    #[error("address {address:#x} is in a mapping of {path}, outside the bytes its segments load")]
    OutsideSegments { address: u64, path: String },
    #[error("the mappings of {path} around {address:#x} fit its segments in more than one way")]
    AmbiguousLayout { address: u64, path: String },
    #[error("the file has {count} loadable segments, more than the resolver places")]
    TooManySegments { count: usize },
}

/// The region that holds `address`. `regions` must be sorted by start.
pub fn region_containing(regions: &[MemoryRegion], address: u64) -> Option<&MemoryRegion> {
    let index = regions
        .partition_point(|region| region.start <= address)
        .checked_sub(1)?;
    regions[index].contains(address).then(|| &regions[index])
}

fn same_file(a: &MemoryRegion, b: &MemoryRegion) -> bool {
    a.inode == b.inode && a.device == b.device && a.backing == b.backing && a.deleted == b.deleted
}

/// The mapping of the same file as `like` that holds `address`, and the
/// file offset of the byte it has there.
fn file_byte_at<'a>(
    regions: &'a [MemoryRegion],
    like: &MemoryRegion,
    address: u64,
) -> Option<(&'a MemoryRegion, u64)> {
    let region = region_containing(regions, address).filter(|region| same_file(region, like))?;
    let file_offset = region.offset.checked_add(address - region.start)?;
    Some((region, file_offset))
}

/// Whether `bias` puts every segment on mappings of the file of `like`
/// that hold the segment's bytes: `None` when a segment's first or last
/// byte is not mapped there from the right file offset. `Some(true)`
/// when, in addition, executable segments and only those sit on
/// executable mappings.
fn fit(
    regions: &[MemoryRegion],
    like: &MemoryRegion,
    segments: &[&LoadSegment],
    bias: u64,
) -> Option<bool> {
    let mut permissions_agree = true;
    for segment in segments {
        let first = bias.wrapping_add(segment.address);
        let span = segment.file_size - 1;
        let last = first.checked_add(span)?;
        let (region, offset) = file_byte_at(regions, like, first)?;
        if offset != segment.file_offset {
            return None;
        }
        let (_, offset) = file_byte_at(regions, like, last)?;
        if Some(offset) != segment.file_offset.checked_add(span) {
            return None;
        }
        permissions_agree &= region.permissions.execute == segment.executable;
    }
    Some(permissions_agree)
}

/// Static address of `address` in the file mapped there.
///
/// `layout` must be the segment table of that file.
///
/// The answer rests on the load bias of one loaded instance of the
/// file: runtime address minus static address, the same for every byte
/// of the instance. The mapping that holds `address` allows one bias
/// per segment it could be the mapping of. A bias is accepted only when
/// it puts every segment that has bytes in the file on a mapping of the
/// same file, at the file offset of those bytes. This holds for an
/// image the kernel or the dynamic loader mapped, whatever gaps lie
/// between its mappings, and fails for a mapping of the file made for
/// another purpose and for a layout that is not this file's.
///
/// More than one bias can pass when instances of one file touch and
/// their segments share a file page. Then the one that puts executable
/// segments, and only those, on executable mappings is taken, and if
/// that does not single one out the answer is `AmbiguousLayout`.
///
/// With the bias fixed, `address` must hold a byte that a segment loads
/// from the file. Page padding and zero-filled memory are
/// `OutsideSegments`.
///
/// One limit remains. When every segment of a file lies at the same
/// distance from its file offset, a mapping of the whole file as data
/// cannot be told from a loaded image by the map alone. The static
/// address returned is then still the one the file's bytes at that
/// place have.
pub fn resolve(
    regions: &[MemoryRegion],
    address: u64,
    layout: &ModuleLayout,
) -> Result<StaticLocation, ResolveError> {
    let region = region_containing(regions, address).ok_or(ResolveError::NotMapped { address })?;
    let path = region
        .file_path()
        .ok_or(ResolveError::NoFile { address })?;
    if region.deleted {
        // The path may name another file by now.
        return Err(ResolveError::FileDeleted {
            path: path.to_string(),
        });
    }
    let segments: Vec<&LoadSegment> = layout
        .segments
        .iter()
        .filter(|segment| segment.file_size > 0)
        .collect();
    if segments.is_empty() {
        return Err(ResolveError::NoLoadSegments);
    }

    // Runtime address the start of the file would have if this mapping
    // went on down to file offset 0. Modular arithmetic: a bias may
    // wrap for unusual link addresses.
    let file_start = region.start.wrapping_sub(region.offset);
    let mut candidates: Vec<u64> = segments
        .iter()
        .map(|segment| {
            file_start
                .wrapping_add(segment.file_offset)
                .wrapping_sub(segment.address)
        })
        .collect();
    candidates.sort_unstable();
    candidates.dedup();
    let fits: Vec<(u64, bool)> = candidates
        .into_iter()
        .filter_map(|bias| Some((bias, fit(regions, region, &segments, bias)?)))
        .collect();
    let load_bias = match fits.as_slice() {
        [] => {
            return Err(ResolveError::LayoutMismatch {
                address,
                path: path.to_string(),
            });
        }
        [(bias, _)] => *bias,
        several => {
            let mut agreeing = several.iter().filter(|(_, permissions_agree)| *permissions_agree);
            match (agreeing.next(), agreeing.next()) {
                (Some((bias, _)), None) => *bias,
                _ => {
                    return Err(ResolveError::AmbiguousLayout {
                        address,
                        path: path.to_string(),
                    });
                }
            }
        }
    };

    let static_address = address.wrapping_sub(load_bias);
    let file_offset = region.offset.checked_add(address - region.start);
    let loaded = segments.iter().any(|segment| {
        static_address
            .checked_sub(segment.address)
            .filter(|delta| *delta < segment.file_size)
            .is_some_and(|delta| segment.file_offset.checked_add(delta) == file_offset)
    });
    match file_offset {
        Some(file_offset) if loaded => Ok(StaticLocation {
            path: path.to_string(),
            static_address,
            load_bias,
            file_offset,
        }),
        _ => Err(ResolveError::OutsideSegments {
            address,
            path: path.to_string(),
        }),
    }
}
