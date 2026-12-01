//! Whole-image analysis passes (RE Power Wave 4): the bridge between the
//! existing `BinaryImage` model and the durable project store.

pub mod ingest;
pub mod recovery;
pub mod strings;
pub mod xrefs;

#[cfg(test)]
mod pipeline_tests;

pub use ingest::{
    IngestError, IngestOptions, IngestOutcome, ingest_binary_image,
    ingest_binary_image_with_options, ingest_projected_cache_image,
    ingest_projected_cache_image_with_options, macho_content_identity,
};
pub use recovery::{
    CodePassError, FunctionBound, RecoveryError, RecoveryOutcome, harvest_xrefs_and_recover,
    recover_functions,
};
pub use strings::{StringsError, StringsOutcome, harvest_strings};
pub use xrefs::{XrefError, XrefOutcome, harvest_xrefs};
