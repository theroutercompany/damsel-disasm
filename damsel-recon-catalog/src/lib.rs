//! Anti-analysis detection catalog (Wave 8.4).
//!
//! Named detections with severity, confidence, evidence, and
//! remediation hints. Consumed by `recon` (triage) and `diff`
//! (version archaeology: `defense_added` findings).

pub mod bounds;
pub mod catalog;
pub mod objc_headers;

pub use catalog::{
    CatalogEntry, Confidence, Detection, InstructionWindow, Severity, catalog, lookup,
    render_markdown, scan_code_bytes_for_xor_loop, scan_imports, scan_instructions, scan_strings,
};
pub mod swift;
pub mod itanium;
pub mod swift_reader;
pub mod matching;
pub mod refine;
pub mod types;
pub mod reuse;
