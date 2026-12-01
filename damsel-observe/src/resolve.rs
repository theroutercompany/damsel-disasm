//! Runtime address to static address.

use crate::model::MemoryRegion;
use serde::Serialize;

/// One loadable segment of a file: where its bytes sit in the file and
/// at which static address they are meant to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadSegment {
    pub address: u64,
    pub file_offset: u64,
    pub file_size: u64,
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
}

/// The region that holds `address`. `regions` must be sorted by start.
pub fn region_containing(regions: &[MemoryRegion], address: u64) -> Option<&MemoryRegion> {
    let _ = (regions, address);
    unimplemented!("region_containing")
}

/// Static address of `address` in the file mapped there.
///
/// `layout` must be the segment table of that file. The load bias comes
/// from the lowest mapping of this loaded instance of the file and the
/// file's first segment. The result is returned only when the offset of
/// the mapping that holds `address` confirms it.
pub fn resolve(
    regions: &[MemoryRegion],
    address: u64,
    layout: &ModuleLayout,
) -> Result<StaticLocation, ResolveError> {
    let _ = (regions, address, layout);
    unimplemented!("resolve")
}
