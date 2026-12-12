//! Project store: open/create, schema migration, single-writer mutation
//! surface, and read queries (Decision D-3).

pub mod migrations;
pub mod sqlite;

use crate::AddressSpaceId;
use crate::facts::AnalysisFact;
use crate::project::AnalysisProjectMeta;
use crate::source::AnalysisSourceKind;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("store io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("store io error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error(
        "project store at {path} has schema version {found}; this damsel supports {supported}; open with an explicit upgrade path"
    )]
    UnsupportedSchema {
        path: PathBuf,
        found: i32,
        supported: i32,
    },
    #[error("source id {0} not found")]
    SourceNotFound(i64),
    #[error("{0}")]
    ProjectNotFound(String),
    /// The navigation index could not be brought up to date for a
    /// reader, and the reader does not answer from the facts instead.
    #[error("{0}")]
    IndexNotReady(String),
    /// A read of the navigation index (`nav.db`, never `project.db`) hit
    /// damage: a corrupt page, a file that is not a database, or a nav
    /// table or column that is missing. The text names the index and the
    /// way to rebuild it.
    #[error("{0}")]
    IndexDamaged(String),
    #[error("store already exists: {0}")]
    AlreadyExists(PathBuf),
}

/// A registered source row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRecord {
    pub source_id: i64,
    pub kind: AnalysisSourceKind,
    /// Display label (file name or provided label). Paths are privacy-
    /// controlled: never required, never exported without opt-in.
    pub label: Option<String>,
    /// Content hash when available; used by diffing and staleness checks.
    pub content_hash: Option<String>,
    pub parent_source_id: Option<i64>,
    /// Address spaces owned by this source, in registration order.
    pub address_spaces: Vec<AddressSpaceId>,
}

/// Contract shared by every backend. The shipped backend is SQLite
/// ([`sqlite::SqliteStore`]); the trait exists for tests and future
/// in-process fakes, not as a second storage stage (D-3 supersession).
pub trait ProjectStore {
    fn meta(&self) -> Result<AnalysisProjectMeta, StoreError>;
    fn sources(&self) -> Result<Vec<SourceRecord>, StoreError>;
    fn facts(&self) -> Result<Vec<AnalysisFact>, StoreError>;

    /// The number of facts [`ProjectStore::facts`] returns, without
    /// reading them where the backend can count.
    fn fact_count(&self) -> Result<u64, StoreError> {
        Ok(self.facts()?.len() as u64)
    }

    /// The facts whose kind is one of `kinds`, in the order of
    /// [`ProjectStore::facts`]. A caller that needs two kinds out of a
    /// project's millions of facts reads only those.
    fn facts_of_kinds(&self, kinds: &[&str]) -> Result<Vec<AnalysisFact>, StoreError> {
        Ok(self
            .facts()?
            .into_iter()
            .filter(|fact| kinds.contains(&fact.kind.as_str()))
            .collect())
    }

    /// Canonical, byte-deterministic export (the determinism artifact).
    fn export_canonical(&self) -> Result<Vec<u8>, StoreError>;
}

/// Marker for the concrete handle type used by callers.
pub use sqlite::SqliteStore as StoreHandle;

/// Open (or create) a project store at `path`.
///
/// Creation is explicit: pass `Create::New` for a new project; opening an
/// existing file with `Create::New` fails with
/// [`StoreError::AlreadyExists`] (no silent overwrites), and opening a
/// missing file with `Create::Existing` fails cleanly.
pub fn open_store(
    path: &Path,
    create: Create,
    meta: &AnalysisProjectMeta,
) -> Result<StoreHandle, StoreError> {
    sqlite::open(path, create, meta)
}

/// True when `path` is a project store this crate created: its schema has
/// the first migration's `project_meta (key, value)`, `sources` and `facts`
/// tables, or it is empty (a crash after the header was written, before the
/// migration). A schema still in the `-wal`, as a killed `analyze` leaves
/// it, counts. Reads only: nothing is migrated, `path` and its `-wal` are
/// never changed, and only SQLite's rebuildable `-shm` index may be created
/// or rewritten. A file that is not regular (or a symlink to one), a
/// missing, unreadable or corrupt file, or a database with other tables, is
/// not a project store.
pub fn is_project_store(path: &Path) -> bool {
    sqlite::is_project_store(path)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Create {
    New,
    Existing,
}

/// Typed mutation surface (single-writer discipline: mutations take the
/// handle exclusively at the type level).
pub trait TypedStore {
    /// Register a source; returns its stable row id.
    fn add_source(&mut self, record: SourceRecord) -> Result<i64, StoreError>;
    /// Upsert a fact (idempotent on the canonical tuple).
    fn put_fact(&mut self, fact: AnalysisFact) -> Result<(), StoreError>;
    /// All facts for one source in canonical order.
    fn facts_for_source(&self, source_id: i64) -> Result<Vec<AnalysisFact>, StoreError>;

    /// The payloads of one source's facts of `kind` that start with
    /// `payload_prefix`, in no particular order and once per fact. A pass
    /// that needs one payload shape out of a source's facts reads only
    /// those, without their objects.
    fn fact_payloads(
        &self,
        source_id: i64,
        kind: &str,
        payload_prefix: &str,
    ) -> Result<Vec<String>, StoreError> {
        Ok(self
            .facts_for_source(source_id)?
            .into_iter()
            .filter(|fact| fact.kind.as_str() == kind && fact.payload.starts_with(payload_prefix))
            .map(|fact| fact.payload)
            .collect())
    }
}
