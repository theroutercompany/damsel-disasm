//! Bounds shared by the bounded name readers (`itanium`, `swift_reader`).
//!
//! A caller that keeps one work budget for many names uses one [`Limits`]
//! value for every reader and one [`Stop`] type for every refusal, and sums
//! the [`Usage`] each call reports. What a step is, what the output bound
//! counts and which depth is safe are defined by each reader; see its
//! module documentation.

/// Bounds for one call. Every field is a count, never a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Work units for one call.
    pub steps: u32,
    /// Nesting depth of the reader.
    pub depth: u32,
    /// Bytes of readable text. Whether a text of exactly this length is
    /// still read is defined by each reader.
    pub output_bytes: usize,
}

/// Why a name has no readable text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// Not a name the reader's scheme produces.
    Malformed,
    /// A construct outside the part of the grammar the reader carries.
    Unsupported,
    /// Over the step bound.
    Steps,
    /// Over the depth bound.
    Depth,
    /// Over the output bound.
    Output,
}

/// The work one call did.
///
/// Each reader defines exactly what its two counts are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    /// Steps charged.
    pub steps: u32,
    /// Output bytes written.
    pub output_bytes: usize,
}
