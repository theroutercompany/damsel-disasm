//! Readable text for Itanium C++ names (`_Z…`, on Mach-O `__Z…`), with a
//! hard bound on the work for one name.
//!
//! This is the interface only: every name is refused. The demangler
//! follows; `tests/itanium.rs` states what it has to do.

#![forbid(unsafe_code)]

/// Bounds for one name. Every field is a count, never a time.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Work units for parse and print together. One per parser call, per
    /// loop iteration, per printed node, and per 32 bytes written.
    pub steps: u32,
    /// Nesting depth of the parser and of the printer.
    pub depth: u32,
    /// Bytes of readable text.
    pub output_bytes: usize,
}

/// The bounds [`demangle`] works within.
pub const DEFAULT_LIMITS: Limits = Limits {
    steps: 16_384,
    depth: 256,
    output_bytes: 16_384,
};

/// Changes whenever the text for any name can change (a fix, a new
/// construct). A stored readable name is keyed by it.
pub const VERSION: u32 = 1;

/// Why a name has no readable text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// Not a name this scheme produces.
    Malformed,
    /// A construct outside the part of the grammar that is read.
    Unsupported,
    /// Over the step bound.
    Steps,
    /// Over the depth bound.
    Depth,
    /// Over the output bound.
    Output,
}

/// Counts of one call. For tests of the bound. Not for callers.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    /// Steps charged; never more than `Limits::steps`.
    pub steps: u32,
    /// Nodes made by the parser.
    pub nodes: u32,
    /// Deepest nesting reached; at most one more than `Limits::depth`.
    pub max_depth: u32,
    /// Bytes written by the printer, erased ones included.
    pub bytes_written: u64,
}

/// `_Z…` or `__Z…` to readable text within [`DEFAULT_LIMITS`]; `None` for
/// anything else.
pub fn demangle(mangled: &str) -> Option<String> {
    demangle_with(mangled, &DEFAULT_LIMITS).ok()
}

/// `_Z…` or `__Z…` to readable text within `limits`.
pub fn demangle_with(mangled: &str, limits: &Limits) -> Result<String, Stop> {
    demangle_with_stats(mangled, limits).0
}

/// [`demangle_with`], and what the call cost. For tests of the bound.
#[doc(hidden)]
pub fn demangle_with_stats(_mangled: &str, _limits: &Limits) -> (Result<String, Stop>, Stats) {
    (Err(Stop::Unsupported), Stats::default())
}
