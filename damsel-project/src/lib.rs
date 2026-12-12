//! `damsel-project` — the analysis project kernel for the RE Power program
//! (Wave 4 of `docs/roadmaps/re-power-roadmap.md`).
//!
//! This crate owns the durable analysis model: projects, sources, object
//! ids, facts with provenance/confidence, and the SQLite-backed project
//! store (Decision D-3: the real embedded store ships from the first
//! implementation PR; WAL mode, versioned migrations, single-writer).
//! Canonical exports — not the database file — are the determinism
//! artifact (two `analyze` runs over identical bytes must produce
//! byte-identical exports).
//!
//! Cross-format readiness rules (Wave 4 spec §3): no type in this crate may
//! reference Mach-O/ELF specifics; platform detail enters only as fact
//! payloads and source kinds.

mod address;
mod annotations;
mod callgraph;
mod facts;
mod functions;
mod identity;
pub mod nav;
mod object;
mod project;
mod snapshot;
mod source;
mod store;
mod target;

pub use address::AddressSpaceId;
pub use address::names;
pub use annotations::{
    ANNOTATION_FACT_KIND, ANNOTATION_PASS, AnnotationKind, AnnotationRecord, NewAnnotation, StoredAnnotation,
    list_annotations, put_annotation, put_annotations, put_annotations_of_actors, remove_annotation, undo_last_annotation,
};
pub use callgraph::{CallGraph, FunctionBounds};
pub use facts::{AnalysisFact, Confidence, FactKind, FactProvenance};
pub use functions::{
    FunctionAt, FunctionEntry, FunctionLookup, FunctionSummary, function_summaries, list_functions,
    seed_extent_end,
};
pub use identity::{SHA256_PREFIX, content_identity};
pub use object::ObjectId;
pub use project::{AnalysisProjectMeta, ProjectId, SCHEMA_VERSION};
pub use snapshot::canonical_export;
pub use source::AnalysisSourceKind;
#[doc(hidden)]
pub use store::sqlite::{
    RETIRE_ADDED_NULL_SQL, RETIRE_ADDED_SQL, RETIRE_UNDONE_NULL_SQL, RETIRE_UNDONE_SQL,
    annotation_facts_sql,
};
pub use store::{
    Create, ProjectStore, SourceRecord, StoreError, StoreHandle, TypedStore, is_project_store,
    open_store,
};
pub use target::{
    ProjectTarget, ProjectTargetError, TARGET_FILE, read as read_project_target,
    write as write_project_target,
};
