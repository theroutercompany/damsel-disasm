//! The shipped project store: SQLite via rusqlite (bundled), WAL mode,
//! `foreign_keys = ON`, single-writer discipline.
//!
//! Concurrency posture (sqlite.org/wal.html, line-cited in Research
//! Sources §0): WAL readers do not block the writer and the writer does
//! not block readers; there can only be one writer at a time. v1 enforces
//! the single writer at the type level: all mutations take
//! `&mut SqliteStore`. A reader pool arrives with the scheduler work.

use super::migrations;
use super::{Create, ProjectStore, SourceRecord, StoreError, TypedStore};
use crate::facts::AnalysisFact;
use crate::object::ObjectId;
use crate::project::AnalysisProjectMeta;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::path::Path;

/// The statements that find the events a rename retires. Public for the
/// tests that check their plans.
#[doc(hidden)]
pub const RETIRE_ADDED_SQL: &str = "SELECT seq, payload FROM events
     WHERE kind = 'annotation_added' AND subject = ?1 AND seq <> ?2
     ORDER BY seq";
#[doc(hidden)]
pub const RETIRE_ADDED_NULL_SQL: &str = "SELECT seq, payload FROM events
     WHERE kind = 'annotation_added' AND subject IS NULL AND seq <> ?1
     ORDER BY seq";
#[doc(hidden)]
pub const RETIRE_UNDONE_SQL: &str = "SELECT EXISTS (SELECT 1 FROM events
     WHERE kind = 'annotation_undone' AND subject = ?1)";
#[doc(hidden)]
pub const RETIRE_UNDONE_NULL_SQL: &str = "SELECT payload FROM events
     WHERE kind = 'annotation_undone' AND subject IS NULL";

/// The filter of the read of the annotation facts. A literal, not a bound
/// value, so that the partial index `facts_annotation` applies.
const ANNOTATION_FACTS_FILTER: &str = "WHERE f.kind = 'annotation'";

fn facts_sql(filter: &str) -> String {
    format!(
        "SELECT f.source_id, o.kind, o.key, f.kind, f.payload, f.confidence,
                f.provenance_pass, f.analyzer_version
         FROM facts f LEFT JOIN objects o ON o.object_id = f.object_id
         {filter}
         ORDER BY f.source_id, o.kind, o.key, f.kind, f.payload, f.analyzer_version"
    )
}

/// The statement that reads the annotation facts (for the plan test).
#[doc(hidden)]
pub fn annotation_facts_sql() -> String {
    facts_sql(ANNOTATION_FACTS_FILTER)
}

pub struct SqliteStore {
    conn: Connection,
    /// This handle created the store and has not begun a batch yet.
    created: bool,
    /// A batch of [`SqliteStore::begin_load`] runs without the
    /// write-ahead log.
    loading: bool,
}

/// Open (or create) the store at `path`.
pub fn open(
    path: &Path,
    create: Create,
    meta: &AnalysisProjectMeta,
) -> Result<SqliteStore, StoreError> {
    match create {
        Create::New => {
            if path.exists() {
                return Err(StoreError::AlreadyExists(path.to_path_buf()));
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            // Reserve the path: of several creators exactly one makes
            // the file, and only that one may remove it on failure.
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    return Err(StoreError::AlreadyExists(path.to_path_buf()));
                }
                Err(error) => return Err(error.into()),
            }
        }
        // Only a plain path to a regular file names a store here. SQLite
        // would take a `file:` URI for a database with options of its own,
        // and a trailing slash or a directory is no file; none of them
        // is opened or created.
        Create::Existing => {
            if !is_plain_file_path(path) {
                return Err(no_project_database(path));
            }
        }
    }
    if create == Create::Existing
        && matches!(
            read_schema(path, "immutable=1", OpenFlags::empty()),
            Some(Schema::Other)
        )
    {
        // Another program's database. A read-write connection would fold
        // its write-ahead log into the main file when it closes, so the
        // file is refused on a look at the main file alone.
        return Err(StoreError::ProjectNotFound(format!(
            "{} is not a damsel project",
            path.display()
        )));
    }
    let flags = match create {
        Create::New => OpenFlags::default(),
        // Without the create flag. With it, a store that is deleted while
        // it is opened (a refresh beside a reader) comes back as an empty
        // file, which the next `analyze` takes for an existing project.
        Create::Existing => OpenFlags::default().difference(OpenFlags::SQLITE_OPEN_CREATE),
    };
    let conn = match Connection::open_with_flags(path, flags) {
        Ok(conn) => conn,
        Err(error) => {
            if create == Create::New {
                let _ = std::fs::remove_file(path);
            } else if !path.exists() {
                return Err(no_project_database(path));
            }
            return Err(error.into());
        }
    };
    if create == Create::Existing {
        // Reads only: a file that is not a damsel project (empty, or a
        // database some other program owns) is refused before the WAL
        // switch or the migration can write to it.
        require_project(&conn, path)?;
    }
    let result = init(conn, path, create, meta);
    if result.is_err() && create == Create::New {
        // A half-created store would later open as an empty project.
        // The main file goes last: while it exists no other creator can
        // reserve the path, so the side files removed here are this
        // store's own.
        for suffix in ["-wal", "-shm", "-journal", ""] {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            let _ = std::fs::remove_file(name);
        }
    }
    result
}

fn no_project_database(path: &Path) -> StoreError {
    StoreError::ProjectNotFound(format!("no project database found at {}", path.display()))
}

/// True when `path` is spelled as a plain path and names an existing
/// regular file (a link to one counts). The spellings that SQLite reads
/// differently, a `file:` URI and a name with a trailing slash, are not.
fn is_plain_file_path(path: &Path) -> bool {
    let text = path.as_os_str().as_encoded_bytes();
    !text.starts_with(b"file:")
        && !text.ends_with(b"/")
        && std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

/// Fails with [`StoreError::ProjectNotFound`] unless `conn` holds a damsel
/// project: a schema version and a `project_meta` row for `project_id`.
///
/// A file another connection holds (an `analyze` filling it) fails with
/// that error instead: it may well be a project.
fn require_project(conn: &Connection, path: &Path) -> Result<(), StoreError> {
    let none =
        || StoreError::ProjectNotFound(format!("{} is not a damsel project", path.display()));
    let not_project = |error: rusqlite::Error| match error.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
            StoreError::Sqlite(error)
        }
        _ => none(),
    };
    let version: i32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(not_project)?;
    if version < 1 {
        return Err(none());
    }
    let has_id: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master
                            WHERE type = 'table' AND name = 'project_meta')",
            [],
            |r| r.get(0),
        )
        .map_err(not_project)?;
    let has_id = has_id
        && conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM project_meta WHERE key = 'project_id')",
                [],
                |r| r.get::<_, bool>(0),
            )
            .map_err(not_project)?;
    if !has_id {
        return Err(none());
    }
    Ok(())
}

fn init(
    conn: Connection,
    path: &Path,
    create: Create,
    meta: &AnalysisProjectMeta,
) -> Result<SqliteStore, StoreError> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    // In WAL mode NORMAL syncs at checkpoints, not at every commit. A
    // power loss can drop the last commits; it cannot corrupt the file.
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    migrations::migrate(&conn, path)?;

    match create {
        Create::New => {
            let insert = |key: &str, value: &str| -> Result<(), StoreError> {
                conn.execute(
                    "INSERT INTO project_meta (key, value) VALUES (?1, ?2)",
                    rusqlite::params![key, value],
                )?;
                Ok(())
            };
            insert("project_id", meta.project_id.as_str())?;
            insert("name", &meta.name)?;
            insert("analyzer_version", &meta.analyzer_version)?;
        }
        Create::Existing => {
            // Analyzer-version drift marks derived facts stale at the
            // analysis layer, not here; the store only records it.
            let stored: Option<String> = conn
                .query_row(
                    "SELECT value FROM project_meta WHERE key = 'analyzer_version'",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            if stored.as_deref() != Some(meta.analyzer_version.as_str()) {
                conn.execute(
                    "INSERT INTO project_meta (key, value) VALUES ('analyzer_version_observed', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    rusqlite::params![meta.analyzer_version],
                )?;
            }
        }
    }

    Ok(SqliteStore {
        conn,
        created: create == Create::New,
        loading: false,
    })
}

/// See [`super::is_project_store`].
pub fn is_project_store(path: &Path) -> bool {
    // Opening a FIFO would block, so only a regular file (or a symlink to
    // one) is opened.
    let Ok(db) = std::fs::metadata(path) else {
        return false;
    };
    if !db.is_file() {
        return false;
    }
    // `immutable=1` reads the main file alone: no locks, no side files. It
    // ignores frames still in a `-wal`.
    match read_schema(path, "immutable=1", OpenFlags::empty()) {
        Some(Schema::Damsel) => return true,
        Some(Schema::Empty) => {}
        Some(Schema::Other) | None => return false,
    }
    // `symlink_metadata` of `path` plus `suffix`; "" is `path` itself.
    let entry = |suffix: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        std::fs::symlink_metadata(name)
    };
    match entry("-wal") {
        Ok(wal) if wal.len() > 0 => {}
        Ok(wal) => return wal.is_file(),
        Err(error) => return error.kind() == std::io::ErrorKind::NotFound,
    }
    // A killed `analyze` leaves its schema in the `-wal` only: `analyze`
    // commits the schema there and writes every fact in one transaction.
    // A plain read-only open reads the `-wal`. It never writes `project.db`
    // or the `-wal`, but it may create or rewrite `-shm`, SQLite's rebuildable
    // index, so only regular files, not symlinks, are let near it. SQLite
    // also deletes a `-wal` beside a zero-byte database, and looks for the
    // `-wal` of a symlinked database beside the link's target.
    let plain = |suffix: &str| entry(suffix).is_ok_and(|meta| meta.is_file());
    let plain_or_absent = |suffix: &str| match entry(suffix) {
        Ok(meta) => meta.is_file(),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    };
    let readable_wal = db.len() > 0
        && plain("")
        && plain("-wal")
        && plain_or_absent("-shm")
        && plain_or_absent("-journal");
    readable_wal
        && matches!(
            read_schema(path, "mode=ro", OpenFlags::empty()),
            Some(Schema::Damsel | Schema::Empty)
        )
}

/// What a read-only look at a database's schema found.
enum Schema {
    /// No tables: a crash after the header, before the migration.
    Empty,
    /// The tables of migration v1 that only damsel creates together.
    Damsel,
    Other,
}

/// Opens `path` read-only with the URI query `query` and classifies its
/// schema. `None` when it cannot be opened or read.
fn read_schema(path: &Path, query: &str, flags: OpenFlags) -> Option<Schema> {
    let path_text = path.to_str()?;
    let uri = format!(
        "file:{}?{query}",
        path_text
            .replace('%', "%25")
            .replace('?', "%3f")
            .replace('#', "%23")
    );
    let flags = flags | OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    let conn = Connection::open_with_flags(uri, flags).ok()?;
    let (tables, damsel): (i64, bool) = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM sqlite_master),
                    (SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'
                        AND name IN ('project_meta', 'sources', 'facts')) = 3
                    AND (SELECT COUNT(*) FROM pragma_table_info('project_meta')
                        WHERE name IN ('key', 'value')) = 2",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok()?;
    Some(match (tables, damsel) {
        (0, _) => Schema::Empty,
        (_, true) => Schema::Damsel,
        _ => Schema::Other,
    })
}

impl SqliteStore {
    /// The store's connection, for read queries elsewhere in this crate
    /// (the navigation index build).
    pub(crate) fn connection(&self) -> &Connection {
        &self.conn
    }

    /// WAL mode + foreign keys + schema version assertions (test surface).
    pub fn pragmas(&self) -> Result<(String, bool, i32), StoreError> {
        let mode: String = self
            .conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
        let fk: bool = self
            .conn
            .query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
        let version: i32 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        Ok((mode, fk, version))
    }

    /// Begin one write transaction. Analysis passes batch their fact
    /// writes so a large image commits as one transaction instead of one
    /// per fact. Pair with [`Self::commit_batch`] or
    /// [`Self::rollback_batch`]; single-writer discipline means the caller
    /// already owns exclusivity.
    pub fn begin_batch(&mut self) -> Result<(), StoreError> {
        self.created = false;
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        Ok(())
    }

    /// [`Self::begin_batch`] for the first write to a store this handle
    /// created ([`Create::New`]), such as an analysis filling a new
    /// project. The batch runs in SQLite's rollback-journal mode: its pages
    /// go to the file once, where the write-ahead log would take every page
    /// and copy it into the file again at the next checkpoint.
    /// [`Self::commit_batch`] and [`Self::rollback_batch`] switch the store
    /// back to the write-ahead log.
    ///
    /// On any other store, or when SQLite refuses the switch (another
    /// connection has the file open), it is [`Self::begin_batch`].
    ///
    /// What differs while the batch runs: a reader that opens the file
    /// waits for the batch or is told the file is busy, where under the
    /// write-ahead log it would read the store as it was before the
    /// batch. A process killed during the batch leaves `project.db` with
    /// the schema and a `-journal`; the next connection to open it rolls
    /// the batch back, which leaves the same store a killed batch under
    /// the write-ahead log leaves. A reader that opens the store meanwhile
    /// gets SQLite's busy error. A power loss during the batch can damage
    /// the new store (rollback journal with `synchronous = NORMAL`), where
    /// the write-ahead log would only lose the batch; the store holds
    /// nothing else yet.
    pub fn begin_load(&mut self) -> Result<(), StoreError> {
        if self.created {
            // SQLite answers busy while another connection has the file
            // open; the batch then stays in the log.
            let mode = self
                .conn
                .query_row("PRAGMA journal_mode = DELETE", [], |r| {
                    r.get::<_, String>(0)
                });
            self.loading = mode.is_ok_and(|mode| mode.eq_ignore_ascii_case("delete"));
        }
        let begun = self.begin_batch();
        if begun.is_err() {
            self.end_load();
        }
        begun
    }

    /// Back to the write-ahead log after a batch of [`Self::begin_load`].
    /// A failure is left alone: the batch has ended, and every later open
    /// of the store sets the write-ahead log again.
    fn end_load(&mut self) {
        if std::mem::take(&mut self.loading) {
            let _ = self
                .conn
                .query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0));
        }
    }

    /// Commit the batch opened by [`Self::begin_batch`] or
    /// [`Self::begin_load`].
    pub fn commit_batch(&mut self) -> Result<(), StoreError> {
        self.conn.execute_batch("COMMIT")?;
        self.end_load();
        Ok(())
    }

    /// Roll back the batch opened by [`Self::begin_batch`] or
    /// [`Self::begin_load`].
    pub fn rollback_batch(&mut self) -> Result<(), StoreError> {
        let rolled_back = self.conn.execute_batch("ROLLBACK");
        self.end_load();
        rolled_back?;
        Ok(())
    }

    /// Source that owns an interned object, if any.
    pub fn source_for_object(&self, object_id: &ObjectId) -> Result<Option<i64>, StoreError> {
        let existing: Option<i64> = self
            .conn
            .query_row(
                "SELECT source_id FROM objects WHERE kind = ?1 AND key = ?2
                 ORDER BY source_id LIMIT 1",
                rusqlite::params![object_id.kind(), object_id.key()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(existing)
    }

    /// Every source that owns an interned object, lowest first.
    pub(crate) fn sources_for_object(&self, object_id: &ObjectId) -> Result<Vec<i64>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT source_id FROM objects WHERE kind = ?1 AND key = ?2 ORDER BY source_id",
        )?;
        let rows = stmt.query_map(rusqlite::params![object_id.kind(), object_id.key()], |r| {
            r.get(0)
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Delete all annotation facts of one kind for an object (rename
    /// replace-semantics). Only ever touches `user_asserted` facts.
    pub(crate) fn delete_annotation_facts(
        &mut self,
        source_id: i64,
        object_id: &ObjectId,
        kind: crate::annotations::AnnotationKind,
    ) -> Result<(), StoreError> {
        let prefix = format!("{}|", kind.as_str());
        self.conn.execute(
            "DELETE FROM facts
             WHERE source_id = ?1
               AND object_id = (SELECT object_id FROM objects
                                WHERE source_id = ?1 AND kind = ?2 AND key = ?3)
               AND kind = ?4
               AND confidence = 'user_asserted'
               AND payload LIKE ?5 || '%'",
            rusqlite::params![
                source_id,
                object_id.kind(),
                object_id.key(),
                crate::annotations::ANNOTATION_FACT_KIND,
                prefix
            ],
        )?;
        Ok(())
    }

    /// Delete the exact annotation fact for `(object, kind, value)` written
    /// by `actor`; returns the number of facts removed (0 or 1).
    pub(crate) fn delete_annotation_fact_exact(
        &mut self,
        source_id: i64,
        object_id: &ObjectId,
        kind: crate::annotations::AnnotationKind,
        value: &str,
        actor: &str,
    ) -> Result<usize, StoreError> {
        let removed = self.conn.execute(
            "DELETE FROM facts
             WHERE source_id = ?1
               AND object_id = (SELECT object_id FROM objects
                                WHERE source_id = ?1 AND kind = ?2 AND key = ?3)
               AND kind = ?4
               AND confidence = 'user_asserted'
               AND payload = ?5
               AND provenance_pass = ?6
               AND analyzer_version = ?7",
            rusqlite::params![
                source_id,
                object_id.kind(),
                object_id.key(),
                crate::annotations::ANNOTATION_FACT_KIND,
                crate::annotations::payload_for(kind, value),
                crate::annotations::ANNOTATION_PASS,
                actor,
            ],
        )?;
        Ok(removed)
    }

    /// Run `body` as one atomic unit: `BEGIN IMMEDIATE` when no transaction
    /// is open, a savepoint inside a caller's batch. On error every write of
    /// `body` is rolled back and the caller's batch stays open.
    pub(crate) fn atomically<T>(
        &mut self,
        body: impl FnOnce(&mut Self) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let outer = self.conn.is_autocommit();
        if outer {
            self.conn.execute_batch("BEGIN IMMEDIATE")?;
        } else {
            self.conn.execute_batch("SAVEPOINT damsel_atomic")?;
        }
        match body(self) {
            Ok(value) => {
                if outer {
                    if let Err(error) = self.conn.execute_batch("COMMIT") {
                        // A failed commit can leave the transaction open.
                        let _ = self.conn.execute_batch("ROLLBACK");
                        return Err(error.into());
                    }
                } else {
                    self.conn.execute_batch("RELEASE damsel_atomic")?;
                }
                Ok(value)
            }
            Err(error) => {
                let undo = if outer {
                    "ROLLBACK"
                } else {
                    "ROLLBACK TO damsel_atomic; RELEASE damsel_atomic"
                };
                // The body's error is the one to report; a failed rollback
                // leaves SQLite to roll back when the connection closes.
                let _ = self.conn.execute_batch(undo);
                Err(error)
            }
        }
    }

    /// Append an annotation audit event; returns its seq.
    pub(crate) fn log_annotation_event(
        &self,
        actor: &str,
        kind: &str,
        payload: &str,
    ) -> Result<i64, StoreError> {
        self.conn.execute(
            "INSERT INTO events (actor, origin, kind, payload, subject)
             VALUES (?1, 'annotation', ?2, ?3, ?4)",
            rusqlite::params![actor, kind, payload, event_subject(kind, payload)],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Newest `annotation_added` event for `actor` whose seq is not
    /// already retired by an `annotation_undone` event (retire rows can be
    /// written by any actor — replace-semantics — so undones are global).
    pub(crate) fn latest_active_annotation_event(
        &self,
        actor: &str,
    ) -> Result<Option<(i64, String)>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT seq, kind, payload FROM events
             WHERE (kind = 'annotation_added' AND actor = ?1)
                OR kind = 'annotation_undone'
             ORDER BY seq",
        )?;
        let rows = stmt
            .query_map(rusqlite::params![actor], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut added: Vec<(i64, String)> = Vec::new();
        let mut undone = std::collections::BTreeSet::new();
        for (seq, kind, payload) in rows {
            if kind == "annotation_added" {
                added.push((seq, payload));
            } else if let Ok(value) = serde_json::from_str::<serde_json::Value>(&payload) {
                if let Some(seq) = value.get("added_seq").and_then(|v| v.as_i64()) {
                    undone.insert(seq);
                }
            }
        }
        Ok(added
            .into_iter()
            .rev()
            .find(|(seq, _)| !undone.contains(seq)))
    }

    /// Retire every active `rename` annotation event for an object except
    /// `except_seq` (replace-semantics on the audit log). Reads the
    /// `annotation_added` events of that object through the
    /// `events(kind, subject)` index and checks each for an
    /// `annotation_undone` event the same way, so the cost follows the
    /// object's own history, not the project's. Rows without a subject
    /// (written by a build that did not know the column, or whose payload
    /// is not the expected JSON) are read too, through the same index:
    /// there are few of them.
    pub(crate) fn retire_rename_events_for(
        &self,
        object_id: &ObjectId,
        except_seq: i64,
    ) -> Result<(), StoreError> {
        let read = |stmt: &mut rusqlite::CachedStatement<'_>,
                    params: &[&dyn rusqlite::ToSql]|
         -> Result<Vec<(i64, String)>, StoreError> {
            Ok(stmt
                .query_map(params, |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
                .collect::<Result<Vec<_>, _>>()?)
        };
        let mut candidates = read(
            &mut self.conn.prepare_cached(RETIRE_ADDED_SQL)?,
            &[&object_id.as_str(), &except_seq],
        )?;
        candidates.extend(read(
            &mut self.conn.prepare_cached(RETIRE_ADDED_NULL_SQL)?,
            &[&except_seq],
        )?);
        candidates.sort_by_key(|(seq, _)| *seq);
        let mut undone = self.conn.prepare_cached(RETIRE_UNDONE_SQL)?;
        // Undone events without a subject, read when first needed.
        let mut undone_unkeyed: Option<std::collections::BTreeSet<i64>> = None;
        for (seq, payload) in candidates {
            let is_rename = serde_json::from_str::<serde_json::Value>(&payload)
                .ok()
                .is_some_and(|value| {
                    value.get("object").and_then(|v| v.as_str()) == Some(object_id.as_str())
                        && value.get("kind").and_then(|v| v.as_str()) == Some("rename")
                });
            if !is_rename {
                continue;
            }
            if undone.query_row([seq.to_string()], |r| r.get::<_, bool>(0))? {
                continue;
            }
            if undone_unkeyed.is_none() {
                let mut stmt = self.conn.prepare_cached(RETIRE_UNDONE_NULL_SQL)?;
                let rows = stmt
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?;
                undone_unkeyed = Some(
                    rows.iter()
                        .filter_map(|payload| serde_json::from_str::<serde_json::Value>(payload).ok())
                        .filter_map(|value| value.get("added_seq").and_then(|v| v.as_i64()))
                        .collect(),
                );
            }
            if undone_unkeyed.as_ref().is_some_and(|set| set.contains(&seq)) {
                continue;
            }
            let retired = serde_json::json!({ "added_seq": seq }).to_string();
            self.conn.execute(
                "INSERT INTO events (actor, origin, kind, payload, subject)
                 VALUES ('damsel', 'annotation', 'annotation_undone', ?1, ?2)",
                rusqlite::params![retired, seq.to_string()],
            )?;
        }
        Ok(())
    }

    /// Retire `actor`'s active `annotation_added` events for one
    /// `(object, kind, value)`, so undo never returns a removed annotation.
    pub(crate) fn retire_annotation_events_for(
        &self,
        actor: &str,
        object_id: &ObjectId,
        kind: crate::annotations::AnnotationKind,
        value: &str,
    ) -> Result<usize, StoreError> {
        let mut retired = 0;
        let mut stmt = self.conn.prepare(
            "SELECT seq, kind, payload FROM events
             WHERE (kind = 'annotation_added' AND actor = ?1)
                OR kind = 'annotation_undone'
             ORDER BY seq",
        )?;
        let rows = stmt
            .query_map(rusqlite::params![actor], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut added: Vec<(i64, serde_json::Value)> = Vec::new();
        let mut undone = std::collections::BTreeSet::new();
        for (seq, event_kind, payload) in rows {
            let Ok(json) = serde_json::from_str::<serde_json::Value>(&payload) else {
                continue;
            };
            if event_kind == "annotation_added" {
                added.push((seq, json));
            } else if let Some(seq) = json.get("added_seq").and_then(|v| v.as_i64()) {
                undone.insert(seq);
            }
        }
        for (seq, json) in added {
            let same = json.get("object").and_then(|v| v.as_str()) == Some(object_id.as_str())
                && json.get("kind").and_then(|v| v.as_str()) == Some(kind.as_str())
                && json.get("value").and_then(|v| v.as_str()) == Some(value);
            if !same || undone.contains(&seq) {
                continue;
            }
            self.log_annotation_event(
                actor,
                "annotation_undone",
                &serde_json::json!({
                    "added_seq": seq,
                    "object": object_id.as_str(),
                    "kind": kind.as_str(),
                    "value": value,
                })
                .to_string(),
            )?;
            retired += 1;
        }
        Ok(retired)
    }

    fn intern_object(&mut self, source_id: i64, object_id: &ObjectId) -> Result<i64, StoreError> {
        // Insert first: an analysis interns millions of objects and nearly
        // all are new. A row that exists is left as it is and looked up.
        let added = self
            .conn
            .prepare_cached(
                "INSERT INTO objects (source_id, kind, key) VALUES (?1, ?2, ?3)
                 ON CONFLICT DO NOTHING",
            )?
            .execute(rusqlite::params![
                source_id,
                object_id.kind(),
                object_id.key()
            ])?;
        if added == 1 {
            return Ok(self.conn.last_insert_rowid());
        }
        Ok(self
            .conn
            .prepare_cached(
                "SELECT object_id FROM objects WHERE source_id = ?1 AND kind = ?2 AND key = ?3",
            )?
            .query_row(
                rusqlite::params![source_id, object_id.kind(), object_id.key()],
                |r| r.get(0),
            )?)
    }

    fn record_event(&self, kind: &str, payload: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO events (actor, origin, kind, payload) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params!["damsel", "api", kind, payload],
        )?;
        Ok(())
    }
}

/// The lookup key of an annotation event (`events.subject`): the object
/// of an `annotation_added` event, the added seq of an `annotation_undone`
/// event. `None` for anything else.
fn event_subject(kind: &str, payload: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(payload).ok()?;
    match kind {
        "annotation_added" => value.get("object")?.as_str().map(str::to_string),
        "annotation_undone" => value.get("added_seq")?.as_i64().map(|seq| seq.to_string()),
        _ => None,
    }
}

impl ProjectStore for SqliteStore {
    fn meta(&self) -> Result<AnalysisProjectMeta, StoreError> {
        let rows: Vec<(String, String)> = {
            let mut stmt = self.conn.prepare("SELECT key, value FROM project_meta")?;
            let it = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let mut out = Vec::new();
            for row in it {
                out.push(row?);
            }
            out
        };
        let get = |key: &str| -> Result<String, StoreError> {
            rows.iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
                .ok_or_else(|| StoreError::ProjectNotFound(format!("project metadata `{key}` not found")))
        };
        Ok(AnalysisProjectMeta {
            project_id: crate::ProjectId::new(get("project_id")?),
            name: get("name")?,
            analyzer_version: get("analyzer_version")?,
        })
    }

    fn sources(&self) -> Result<Vec<SourceRecord>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT source_id, kind, label, content_hash, parent_source_id
             FROM sources ORDER BY source_id",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = Vec::new();
        let mut spaces_stmt = self.conn.prepare(
            "SELECT space_name FROM source_address_spaces
             WHERE source_id = ?1 ORDER BY ordinal",
        )?;
        for (id, kind, label, hash, parent) in rows {
            let kind =
                crate::AnalysisSourceKind::from_str(&kind).ok_or(StoreError::SourceNotFound(id))?;
            let spaces = spaces_stmt
                .query_map(rusqlite::params![id], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            out.push(SourceRecord {
                source_id: id,
                kind,
                label,
                content_hash: hash,
                parent_source_id: parent,
                address_spaces: spaces.into_iter().map(crate::AddressSpaceId::new).collect(),
            });
        }
        Ok(out)
    }

    fn facts(&self) -> Result<Vec<AnalysisFact>, StoreError> {
        self.read_facts("", [])
    }

    fn fact_count(&self) -> Result<u64, StoreError> {
        // `facts` joins each fact to at most one object, so it returns
        // one fact per row.
        let count: i64 = self
            .conn
            .query_row("SELECT count(*) FROM facts", [], |row| row.get(0))?;
        Ok(count as u64)
    }

    fn facts_of_kinds(&self, kinds: &[&str]) -> Result<Vec<AnalysisFact>, StoreError> {
        if kinds.is_empty() {
            return Ok(Vec::new());
        }
        if kinds == [crate::annotations::ANNOTATION_FACT_KIND] {
            return self.read_facts(ANNOTATION_FACTS_FILTER, rusqlite::params![]);
        }
        let marks = vec!["?"; kinds.len()].join(", ");
        self.read_facts(
            &format!("WHERE f.kind IN ({marks})"),
            rusqlite::params_from_iter(kinds),
        )
    }

    fn export_canonical(&self) -> Result<Vec<u8>, StoreError> {
        Ok(crate::snapshot::canonical_export(
            &self.meta()?,
            &self.sources()?,
            &self.facts()?,
        ))
    }
}

impl TypedStore for SqliteStore {
    fn add_source(&mut self, record: SourceRecord) -> Result<i64, StoreError> {
        self.atomically(|store| store.add_source_rows(&record))
    }

    fn put_fact(&mut self, fact: AnalysisFact) -> Result<(), StoreError> {
        self.put_fact_row(fact)
    }

    fn facts_for_source(&self, source_id: i64) -> Result<Vec<AnalysisFact>, StoreError> {
        self.facts_for_source_rows(source_id)
    }

    fn fact_payloads(
        &self,
        source_id: i64,
        kind: &str,
        payload_prefix: &str,
    ) -> Result<Vec<String>, StoreError> {
        // Bytes against bytes: no pattern syntax to escape, and a NUL in
        // the text is a byte like any other.
        let mut stmt = self.conn.prepare_cached(
            "SELECT payload FROM facts
             WHERE source_id = ?1 AND kind = ?2
               AND (?3 = 0 OR substr(CAST(payload AS BLOB), 1, ?3) = ?4)",
        )?;
        let rows = stmt.query_map(
            rusqlite::params![
                source_id,
                kind,
                payload_prefix.len() as i64,
                payload_prefix.as_bytes()
            ],
            |r| r.get::<_, String>(0),
        )?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }
}

impl SqliteStore {
    /// The facts of `kind` on one object of one source, in canonical
    /// order. An index seek: the cost does not grow with the project.
    pub fn facts_of_object(
        &self,
        source_id: i64,
        object: &ObjectId,
        kind: &str,
    ) -> Result<Vec<AnalysisFact>, StoreError> {
        self.read_facts(
            "WHERE f.source_id = ?1 AND f.kind = ?4 AND f.object_id =
                 (SELECT object_id FROM objects
                  WHERE source_id = ?1 AND kind = ?2 AND key = ?3)",
            rusqlite::params![source_id, object.kind(), object.key(), kind],
        )
    }

    fn add_source_rows(&mut self, record: &SourceRecord) -> Result<i64, StoreError> {
        self.conn.execute(
            "INSERT INTO sources (kind, label, content_hash, parent_source_id)
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![
                record.kind.as_str(),
                record.label,
                record.content_hash,
                record.parent_source_id
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        for (ordinal, space) in record.address_spaces.iter().enumerate() {
            self.conn.execute(
                "INSERT INTO source_address_spaces (source_id, space_name, ordinal)
                 VALUES (?1, ?2, ?3)",
                rusqlite::params![id, space.as_str(), ordinal as i64],
            )?;
        }
        self.record_event("source_added", record.kind.as_str())?;
        Ok(id)
    }

    fn put_fact_row(&mut self, fact: AnalysisFact) -> Result<(), StoreError> {
        let source_id = fact.source_id;
        match self.insert_fact(fact) {
            // The schema refuses a row of a source that does not exist.
            // That check costs nothing on the way in; which rule refused
            // is asked only now.
            Err(StoreError::Sqlite(error))
                if error.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation)
                    && !self.has_source(source_id)? =>
            {
                Err(StoreError::SourceNotFound(source_id))
            }
            other => other,
        }
    }

    fn has_source(&self, source_id: i64) -> Result<bool, StoreError> {
        Ok(self
            .conn
            .prepare_cached("SELECT COUNT(1) FROM sources WHERE source_id = ?1")?
            .query_row(rusqlite::params![source_id], |r| r.get::<_, i64>(0))
            .map(|n| n > 0)?)
    }

    fn insert_fact(&mut self, fact: AnalysisFact) -> Result<(), StoreError> {
        // Insert-only: a fact that matches an identity index is kept as it
        // is (no update, so the event seq stays the only change marker).
        let object_row = match &fact.object_id {
            Some(oid) => Some(self.intern_object(fact.source_id, oid)?),
            None => None,
        };
        // One fact is two statements, and an analysis writes millions:
        // each is compiled once per connection.
        self.conn
            .prepare_cached(
                "INSERT INTO facts (source_id, object_id, kind, payload, confidence,
                                    provenance_pass, analyzer_version)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT DO NOTHING",
            )?
            .execute(rusqlite::params![
                fact.source_id,
                object_row,
                fact.kind.as_str(),
                fact.payload,
                fact.confidence.as_str(),
                fact.provenance.pass,
                fact.provenance.analyzer_version
            ])?;
        Ok(())
    }

    fn facts_for_source_rows(&self, source_id: i64) -> Result<Vec<AnalysisFact>, StoreError> {
        self.read_facts("WHERE f.source_id = ?1", [source_id])
    }

    /// Facts in canonical order, restricted by `filter` (a WHERE clause
    /// on `f`, or empty).
    fn read_facts(
        &self,
        filter: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<AnalysisFact>, StoreError> {
        let mut stmt = self.conn.prepare_cached(&facts_sql(filter))?;
        let mut rows = stmt.query(params)?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let object_id = match (
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
            ) {
                (Some(k), Some(key)) => Some(ObjectId::new(k, key)),
                _ => None,
            };
            let confidence: String = r.get(5)?;
            out.push(AnalysisFact {
                source_id: r.get(0)?,
                object_id,
                kind: crate::FactKind::new(r.get::<_, String>(3)?),
                payload: r.get(4)?,
                confidence: crate::Confidence::from_str(&confidence)
                    .unwrap_or(crate::Confidence::Inferred),
                provenance: crate::FactProvenance::analyzer(
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                ),
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, Confidence, Create,
        FactKind, FactProvenance, ObjectId, ProjectId, ProjectStore, SourceRecord, TypedStore,
        is_project_store, names, open_store,
    };
    use rusqlite::{Connection, OpenFlags};
    use std::collections::BTreeMap;
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    const INTERRUPT_DB: &str = "DAMSEL_TEST_INTERRUPT_DB";
    const INTERRUPT_LOAD_DB: &str = "DAMSEL_TEST_INTERRUPT_LOAD_DB";
    const LOCK_DB: &str = "DAMSEL_TEST_LOCK_DB";
    const LOCK_JOURNAL_MODE: &str = "DAMSEL_TEST_LOCK_JOURNAL_MODE";
    const LOCK_READY: &str = "DAMSEL_TEST_LOCK_READY";

    /// The bytes of every file in `dir` except `project.db-shm`, SQLite's
    /// shared-memory index, which holds no user data and may be rebuilt.
    fn contents(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_name() != "project.db-shm")
            .map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                (name, std::fs::read(entry.path()).unwrap())
            })
            .collect()
    }

    /// Runs the check and asserts that it added, removed or changed no file
    /// in the directory other than `project.db-shm`.
    fn check(path: &Path) -> bool {
        let dir = path.parent().unwrap();
        let before = contents(dir);
        let result = is_project_store(path);
        let after = contents(dir);
        assert!(after == before, "the check changed {}", dir.display());
        result
    }

    fn meta() -> AnalysisProjectMeta {
        AnalysisProjectMeta {
            project_id: ProjectId::new("p"),
            name: "p".to_string(),
            analyzer_version: "test".to_string(),
        }
    }

    fn sibling(db: &Path, suffix: &str) -> PathBuf {
        let mut path = db.as_os_str().to_owned();
        path.push(suffix);
        PathBuf::from(path)
    }

    fn new_dir(root: &Path, name: &str) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn copy_files(from: &Path, to: &Path, names: &[&str]) {
        for name in names {
            std::fs::copy(from.join(name), to.join(name)).unwrap();
        }
    }

    /// Tables in the main database file alone, ignoring any `-wal`.
    fn main_file_tables(db: &Path) -> i64 {
        let uri = format!("file:{}?immutable=1", db.display());
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
        let conn = Connection::open_with_flags(uri, flags).unwrap();
        conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |row| row.get(0))
            .unwrap()
    }

    /// Runs one test of this binary in a child process. The child tests below
    /// do nothing unless their environment variables are set.
    fn spawn_child(test: &str, env: &[(&str, &OsStr)]) -> Child {
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture", "--test-threads=1"])
            .envs(env.iter().copied())
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    }

    /// Child of `spawn_child`: creates the store at `$DAMSEL_TEST_INTERRUPT_DB`,
    /// writes facts in a batch and exits with neither commit nor close, as
    /// an `analyze` that is killed does.
    #[test]
    fn child_interrupts_a_batch() {
        let Some(path) = std::env::var_os(INTERRUPT_DB) else {
            return;
        };
        let mut store = open_store(Path::new(&path), Create::New, &meta()).unwrap();
        let source_id = store
            .add_source(SourceRecord {
                source_id: 0,
                kind: AnalysisSourceKind::MachOImage,
                label: Some("tool".to_string()),
                content_hash: None,
                parent_source_id: None,
                address_spaces: vec![AddressSpaceId::new(names::IMAGE_VMADDR)],
            })
            .unwrap();
        store.begin_batch().unwrap();
        for address in 0..20_000u64 {
            let fact = AnalysisFact {
                source_id,
                object_id: Some(ObjectId::new("function", format!("{address:#x}"))),
                kind: FactKind::new("seed"),
                payload: "symbol_table".to_string(),
                confidence: Confidence::Exact,
                provenance: FactProvenance::analyzer("test", "0"),
            };
            store.put_fact(fact).unwrap();
        }
        std::process::exit(0);
    }

    /// One source and `count` seed facts, as an analysis writes them.
    fn write_facts(store: &mut super::SqliteStore, count: u64) {
        let source_id = store
            .add_source(SourceRecord {
                source_id: 0,
                kind: AnalysisSourceKind::MachOImage,
                label: Some("tool".to_string()),
                content_hash: None,
                parent_source_id: None,
                address_spaces: vec![AddressSpaceId::new(names::IMAGE_VMADDR)],
            })
            .unwrap();
        for address in 0..count {
            store
                .put_fact(AnalysisFact {
                    source_id,
                    object_id: Some(ObjectId::new("function", format!("{address:#x}"))),
                    kind: FactKind::new("seed"),
                    payload: "symbol_table".to_string(),
                    confidence: Confidence::Exact,
                    provenance: FactProvenance::analyzer("test", "0"),
                })
                .unwrap();
        }
    }

    fn journal_mode(store: &super::SqliteStore) -> String {
        store.pragmas().unwrap().0.to_ascii_lowercase()
    }

    /// Child of `spawn_child`: creates the store at
    /// `$DAMSEL_TEST_INTERRUPT_LOAD_DB`, writes a source and facts in a
    /// load and exits with neither commit nor close, as an `analyze` that
    /// is killed does.
    #[test]
    fn child_interrupts_a_load() {
        let Some(path) = std::env::var_os(INTERRUPT_LOAD_DB) else {
            return;
        };
        let mut store = open_store(Path::new(&path), Create::New, &meta()).unwrap();
        store.begin_load().unwrap();
        // Enough rows to spill SQLite's page cache, so the killed load
        // leaves its pages in `project.db` and the originals in the
        // `-journal`.
        write_facts(&mut store, 200_000);
        std::process::exit(0);
    }

    #[test]
    fn a_load_on_a_new_store_bypasses_the_wal_and_ends_in_it() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("project.db");
        let mut store = open_store(&db, Create::New, &meta()).unwrap();
        store.begin_load().unwrap();
        assert_eq!(journal_mode(&store), "delete");
        write_facts(&mut store, 5_000);
        // The rows went to the file, not to a log.
        assert!(!sibling(&db, "-wal").exists());
        store.commit_batch().unwrap();
        assert_eq!(journal_mode(&store), "wal");
        assert_eq!(store.fact_count().unwrap(), 5_000);
        assert!(!sibling(&db, "-journal").exists());

        // A later batch of the same handle uses the log.
        store.begin_load().unwrap();
        assert_eq!(journal_mode(&store), "wal");
        store.rollback_batch().unwrap();
        drop(store);

        let store = open_store(&db, Create::Existing, &meta()).unwrap();
        assert_eq!(journal_mode(&store), "wal");
        assert_eq!(store.fact_count().unwrap(), 5_000);
    }

    #[test]
    fn a_rolled_back_load_leaves_an_empty_store_in_the_wal() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("project.db");
        let mut store = open_store(&db, Create::New, &meta()).unwrap();
        store.begin_load().unwrap();
        write_facts(&mut store, 1_000);
        store.rollback_batch().unwrap();
        assert_eq!(journal_mode(&store), "wal");
        assert_eq!(store.fact_count().unwrap(), 0);
        assert!(store.sources().unwrap().is_empty());
    }

    #[test]
    fn a_load_on_an_existing_store_is_a_batch() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("project.db");
        drop(open_store(&db, Create::New, &meta()).unwrap());
        let mut store = open_store(&db, Create::Existing, &meta()).unwrap();
        store.begin_load().unwrap();
        assert_eq!(journal_mode(&store), "wal");
        write_facts(&mut store, 10);
        store.commit_batch().unwrap();
        assert_eq!(store.fact_count().unwrap(), 10);
    }

    #[test]
    fn a_load_beside_another_connection_is_a_batch() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("project.db");
        let mut store = open_store(&db, Create::New, &meta()).unwrap();
        // A reader holds the file open: SQLite refuses to leave the log.
        let reader = Connection::open(&db).unwrap();
        reader
            .query_row("SELECT COUNT(*) FROM facts", [], |r| r.get::<_, i64>(0))
            .unwrap();
        store.begin_load().unwrap();
        assert_eq!(journal_mode(&store), "wal");
        write_facts(&mut store, 10);
        store.commit_batch().unwrap();
        assert_eq!(store.fact_count().unwrap(), 10);
        drop(reader);
    }

    /// A reader that opens a store while a load holds it is told the file
    /// is busy, not that it is no damsel project.
    #[test]
    fn a_store_held_by_a_load_opens_as_busy() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("project.db");
        let mut store = open_store(&db, Create::New, &meta()).unwrap();
        store.begin_load().unwrap();
        // Enough rows to spill SQLite's page cache: the load then holds
        // the file exclusively until its commit.
        write_facts(&mut store, 200_000);
        let Err(error) = open_store(&db, Create::Existing, &meta()) else {
            panic!("a store held by a load opened");
        };
        assert!(
            matches!(
                &error,
                crate::StoreError::Sqlite(error)
                    if error.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
            ),
            "{error:?}"
        );
        store.commit_batch().unwrap();
        let reader = open_store(&db, Create::Existing, &meta()).unwrap();
        assert_eq!(reader.fact_count().unwrap(), 200_000);
    }

    /// A load killed before its commit leaves the schema in `project.db`
    /// and a `-journal`. The store still reads as a project, and the next
    /// open rolls the load back to an empty project in the log.
    #[test]
    fn a_killed_load_leaves_an_empty_project() {
        let root = tempfile::tempdir().unwrap();
        let dir = new_dir(root.path(), "killed");
        let db = dir.join("project.db");
        let status = spawn_child(
            "store::sqlite::tests::child_interrupts_a_load",
            &[(INTERRUPT_LOAD_DB, db.as_os_str())],
        )
        .wait()
        .unwrap();
        assert!(status.success());
        assert!(std::fs::metadata(sibling(&db, "-journal")).unwrap().len() > 0);
        assert!(!sibling(&db, "-wal").exists());
        assert!(main_file_tables(&db) > 0);
        assert!(check(&db));

        let store = open_store(&db, Create::Existing, &meta()).unwrap();
        assert_eq!(journal_mode(&store), "wal");
        assert_eq!(store.fact_count().unwrap(), 0);
        assert!(store.sources().unwrap().is_empty());
        drop(store);
        assert!(!sibling(&db, "-journal").exists());
    }

    /// Child of `spawn_child`: another application's database, mid-write,
    /// that holds its write lock until the test kills it.
    #[test]
    fn child_holds_a_write_lock() {
        let (Some(path), Some(mode), Some(ready)) = (
            std::env::var_os(LOCK_DB),
            std::env::var(LOCK_JOURNAL_MODE).ok(),
            std::env::var_os(LOCK_READY),
        ) else {
            return;
        };
        let conn = Connection::open(path).unwrap();
        conn.pragma_update(None, "journal_mode", mode).unwrap();
        conn.execute_batch(
            "PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE notes(body);
             BEGIN EXCLUSIVE;
             INSERT INTO notes VALUES ('user data');",
        )
        .unwrap();
        std::fs::write(ready, "").unwrap();
        std::thread::sleep(Duration::from_secs(60));
        std::process::exit(0);
    }

    #[test]
    fn project_store_check_accepts_damsel_and_empty_schemas_only() {
        let root = tempfile::tempdir().unwrap();

        let damsel = new_dir(root.path(), "damsel").join("project.db");
        drop(open_store(&damsel, Create::New, &meta()).unwrap());
        assert!(check(&damsel));

        // A crash right after the journal-mode pragma: header, no tables.
        let empty = new_dir(root.path(), "empty").join("project.db");
        let conn = Connection::open(&empty).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        drop(conn);
        assert!(check(&empty));

        // Another application's tables, including one named like damsel's.
        for (name, schema) in [
            ("foreign", "CREATE TABLE notes(body)"),
            ("lookalike", "CREATE TABLE project_meta(a, b, c)"),
            (
                "meta-only",
                "CREATE TABLE project_meta(key TEXT PRIMARY KEY, value TEXT NOT NULL)",
            ),
        ] {
            let db = new_dir(root.path(), name).join("project.db");
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(schema).unwrap();
            drop(conn);
            assert!(!check(&db), "{name}");
        }

        let garbage = new_dir(root.path(), "garbage").join("project.db");
        std::fs::write(&garbage, vec![0xa5; 8192]).unwrap();
        assert!(!check(&garbage));

        assert!(!check(&root.path().join("garbage/missing.db")));
    }

    /// `analyze` commits the schema to the WAL, then writes every fact in one
    /// transaction, so a killed `analyze` leaves the schema in the `-wal`
    /// only. The check must read it there and change neither `project.db`
    /// nor `project.db-wal`.
    #[test]
    fn project_store_check_reads_a_schema_left_in_the_wal() {
        let root = tempfile::tempdir().unwrap();

        let interrupted_dir = new_dir(root.path(), "interrupted");
        let interrupted = interrupted_dir.join("project.db");
        let status = spawn_child(
            "store::sqlite::tests::child_interrupts_a_batch",
            &[(INTERRUPT_DB, interrupted.as_os_str())],
        )
        .wait()
        .unwrap();
        assert!(status.success());
        assert_eq!(main_file_tables(&interrupted), 0);
        let wal = std::fs::metadata(sibling(&interrupted, "-wal")).unwrap();
        assert!(wal.len() > 0);
        assert!(check(&interrupted));

        let without_shm = new_dir(root.path(), "without-shm").join("project.db");
        copy_files(
            &interrupted_dir,
            without_shm.parent().unwrap(),
            &["project.db", "project.db-wal"],
        );
        assert!(check(&without_shm));

        // SQLite changes or deletes a `-wal` beside a zero-byte database.
        let zero_byte_dir = new_dir(root.path(), "zero-byte");
        std::fs::write(zero_byte_dir.join("project.db"), b"").unwrap();
        copy_files(&interrupted_dir, &zero_byte_dir, &["project.db-wal"]);
        assert!(!check(&zero_byte_dir.join("project.db")));

        // A zero-length `-wal` holds nothing: the empty schema counts.
        let empty_wal_dir = new_dir(root.path(), "empty-wal");
        copy_files(&interrupted_dir, &empty_wal_dir, &["project.db"]);
        std::fs::write(empty_wal_dir.join("project.db-wal"), b"").unwrap();
        assert!(check(&empty_wal_dir.join("project.db")));

        #[cfg(unix)]
        {
            let linked_dir = new_dir(root.path(), "linked");
            let linked = linked_dir.join("project.db");
            std::os::unix::fs::symlink(&interrupted, &linked).unwrap();
            let target_before = contents(&interrupted_dir);
            // With no `-wal` beside the link, only the main file is read; a
            // refresh removes the link alone.
            assert!(check(&linked));
            // With a `-wal` beside the link, SQLite would read the `-wal`
            // beside the link's target instead, so the WAL is not read.
            copy_files(&interrupted_dir, &linked_dir, &["project.db-wal"]);
            assert!(!check(&linked));
            assert!(contents(&interrupted_dir) == target_before);
        }

        // An empty schema seen through the `-wal`: a table created and
        // dropped, both committed to the WAL only, copied while open.
        let dropped_live = new_dir(root.path(), "dropped-live");
        let conn = Connection::open(dropped_live.join("project.db")).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch(
            "PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE scratch(x);
             DROP TABLE scratch;",
        )
        .unwrap();
        let dropped = new_dir(root.path(), "dropped").join("project.db");
        copy_files(
            &dropped_live,
            dropped.parent().unwrap(),
            &["project.db", "project.db-wal"],
        );
        drop(conn);
        let wal = std::fs::metadata(sibling(&dropped, "-wal")).unwrap();
        assert!(wal.len() > 0);
        assert!(check(&dropped));

        // Another application's tables, committed to its WAL only, copied
        // while its connection is open.
        let live_dir = new_dir(root.path(), "live");
        let conn = Connection::open(live_dir.join("project.db")).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch(
            "PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE notes(body);
             INSERT INTO notes VALUES ('user data');",
        )
        .unwrap();
        let foreign = new_dir(root.path(), "foreign").join("project.db");
        copy_files(
            &live_dir,
            foreign.parent().unwrap(),
            &["project.db", "project.db-wal"],
        );
        let foreign_shm = new_dir(root.path(), "foreign-shm").join("project.db");
        copy_files(
            &live_dir,
            foreign_shm.parent().unwrap(),
            &["project.db", "project.db-wal", "project.db-shm"],
        );
        drop(conn);
        assert_eq!(main_file_tables(&foreign), 0);
        assert!(!check(&foreign));
        assert!(!check(&foreign_shm));
    }

    /// Another application that holds its database open mid-write: the check
    /// neither waits for the lock nor changes a byte, and still refuses.
    #[test]
    fn project_store_check_refuses_a_locked_foreign_store() {
        let root = tempfile::tempdir().unwrap();
        for mode in ["DELETE", "WAL"] {
            let db = new_dir(root.path(), mode).join("project.db");
            let ready = root.path().join(format!("{mode}.ready"));
            let mut child = spawn_child(
                "store::sqlite::tests::child_holds_a_write_lock",
                &[
                    (LOCK_DB, db.as_os_str()),
                    (LOCK_JOURNAL_MODE, OsStr::new(mode)),
                    (LOCK_READY, ready.as_os_str()),
                ],
            );
            let deadline = Instant::now() + Duration::from_secs(30);
            while !ready.exists() {
                assert!(Instant::now() < deadline, "{mode}: the child took no lock");
                std::thread::sleep(Duration::from_millis(20));
            }
            let refused = !check(&db);
            child.kill().unwrap();
            child.wait().unwrap();
            assert!(refused, "{mode}");
        }
    }

    /// Opening a store that does not exist fails and leaves the directory
    /// as it was.
    #[test]
    fn opening_a_missing_store_creates_nothing() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("project.db");
        assert!(matches!(
            open_store(&db, Create::Existing, &meta()),
            Err(crate::StoreError::ProjectNotFound(_))
        ));
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    /// `Create::Existing` takes a plain path to a regular file: a `file:`
    /// URI, or a spelling with a trailing slash, is refused and nothing is
    /// opened or created.
    #[test]
    fn opening_an_existing_store_refuses_spellings_that_are_not_plain_paths() {
        let root = tempfile::tempdir().unwrap();
        let db = new_dir(root.path(), "p.damsel").join("project.db");
        drop(open_store(&db, Create::New, &meta()).unwrap());
        let dir = db.parent().unwrap().to_path_buf();
        let before: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        let spellings = [
            std::path::PathBuf::from(format!("file:{}", db.display())),
            std::path::PathBuf::from(format!("file:{}?mode=ro", db.display())),
            std::path::PathBuf::from(format!("{}/", db.display())),
            dir.clone(),
        ];
        for spelling in spellings {
            let result = open_store(&spelling, Create::Existing, &meta());
            assert!(
                matches!(result, Err(crate::StoreError::ProjectNotFound(_))),
                "{}: {:?}",
                spelling.display(),
                result.map(|_| ())
            );
        }
        let after: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(
            {
                let mut names = before;
                names.sort();
                names
            },
            {
                let mut names = after;
                names.sort();
                names
            }
        );
        // The plain path still opens.
        drop(open_store(&db, Create::Existing, &meta()).unwrap());
    }

    /// The error for a missing store says what is missing, with the path.
    #[test]
    fn a_missing_store_is_reported_as_no_project_database() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("project.db");
        let Err(crate::StoreError::ProjectNotFound(message)) =
            open_store(&db, Create::Existing, &meta())
        else {
            panic!("expected ProjectNotFound");
        };
        assert!(message.contains("no project database found"), "{message}");
        assert!(message.contains(&db.display().to_string()), "{message}");
    }

    /// The error reads as a sentence on its own, without a wrapper around
    /// the message.
    #[test]
    fn a_missing_store_displays_as_a_plain_sentence() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("project.db");
        let Err(error) = open_store(&db, Create::Existing, &meta()) else {
            panic!("expected an error");
        };
        assert_eq!(
            error.to_string(),
            format!("no project database found at {}", db.display())
        );
    }

    /// A store that is deleted while another thread opens it is never
    /// created again: an open that finds the file gone must not leave an
    /// empty `project.db` behind. Each round puts a store in place, starts
    /// an open, and deletes the file after a delay that sweeps the time an
    /// open takes.
    #[test]
    fn opening_a_store_that_is_deleted_never_creates_it() {
        const ROUNDS: u32 = 600;
        let root = tempfile::tempdir().unwrap();
        let db = new_dir(root.path(), "p.damsel").join("project.db");
        drop(open_store(&db, Create::New, &meta()).unwrap());
        let saved = root.path().join("saved.db");
        std::fs::rename(&db, &saved).unwrap();
        let staged = root.path().join("staged.db");

        let (start, started) = std::sync::mpsc::channel::<()>();
        let (finish, finished) = std::sync::mpsc::channel::<()>();
        let opener = std::thread::spawn({
            let db = db.clone();
            move || {
                while started.recv().is_ok() {
                    drop(open_store(&db, Create::Existing, &meta()));
                    finish.send(()).unwrap();
                }
            }
        });
        let mut created = 0;
        for round in 0..ROUNDS {
            // The store appears under its name in one step.
            std::fs::copy(&saved, &staged).unwrap();
            std::fs::rename(&staged, &db).unwrap();
            start.send(()).unwrap();
            let delay = Duration::from_micros(u64::from(round % 40) * 20);
            let begun = Instant::now();
            while begun.elapsed() < delay {
                std::hint::spin_loop();
            }
            std::fs::remove_file(&db).unwrap();
            finished.recv().unwrap();
            if db.exists() {
                created += 1;
                std::fs::remove_file(&db).unwrap();
            }
            for suffix in ["-wal", "-shm", "-journal"] {
                let _ = std::fs::remove_file(sibling(&db, suffix));
            }
        }
        drop(start);
        opener.join().unwrap();
        assert_eq!(
            created, 0,
            "an open created project.db again in {created} of {ROUNDS} rounds"
        );
    }
}
