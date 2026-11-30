//! Navigation index: a derived sidecar `nav.db` beside `project.db`.
//!
//! The project store keeps facts as text payloads, so every listing has to
//! read all of them. The navigation index holds the same information in
//! typed, indexed tables: functions, bounds, cross references, strings,
//! annotations and a trigram name index. It is derived data. It can be
//! deleted at any time, it never enters the canonical export, and a
//! missing or stale index is rebuilt, never reported as an error.
//!
//! Freshness: the index stores the key of the project state it was built
//! from ([`store_key`]): the highest event seq, the project id, the source
//! hashes, the analyzer version and the schema versions. Every annotation
//! write logs an event in the same transaction as its fact, so the key
//! changes with it. Code that writes facts without an event (an analysis
//! run) must call [`rebuild`] when it is done.
//!
//! Addresses are stored as `address xor 2^63`, read as i64: SQLite orders
//! that value the way the u64 address orders.
//!
//! The index is rebuilt in place, in one transaction, in WAL mode: readers
//! keep the previous snapshot while a build runs, a crashed build leaves
//! the previous content, and the file is never renamed or unlinked under a
//! reader.

mod build;
mod query;

pub use query::{
    NameHit, NameKind, NavAnnotation, NavFunction, NavString, NavXref, XrefCursor, XrefTarget,
};

use crate::object::ObjectId;
use crate::store::StoreError;
use crate::store::sqlite::SqliteStore;
use rusqlite::{Connection, OptionalExtension};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Layout version of `nav.db`. A change here rebuilds every index.
const NAV_SCHEMA: u32 = 1;
/// File name of the index, beside `project.db`.
pub const NAV_FILE: &str = "nav.db";

/// An open, fresh navigation index.
pub struct Nav {
    conn: Connection,
}

/// What [`open`] had to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavStatus {
    /// The index matched the project.
    Fresh,
    /// The index was missing, stale or unreadable and was built again.
    Rebuilt,
}

/// `address xor 2^63` as i64: order-preserving for u64 addresses.
pub(crate) fn key_of(address: u64) -> i64 {
    (address ^ (1 << 63)) as i64
}

pub(crate) fn address_of(key: i64) -> u64 {
    (key as u64) ^ (1 << 63)
}

/// `0x` plus hex digits, as fact object keys spell an address.
pub(crate) fn parse_address(text: &str) -> Option<u64> {
    u64::from_str_radix(text.strip_prefix("0x").unwrap_or(text), 16).ok()
}

/// Path of the index for the project that `store` has open. `None` for a
/// store without a file (an in-memory database).
pub fn nav_path(store: &SqliteStore) -> Option<PathBuf> {
    let db = store.connection().path().filter(|path| !path.is_empty())?;
    Some(Path::new(db).parent()?.join(NAV_FILE))
}

/// The key of the project state an index must have been built from.
pub(crate) fn store_key(store: &SqliteStore) -> Result<String, StoreError> {
    let conn = store.connection();
    let seq: i64 = conn.query_row("SELECT ifnull(max(seq), 0) FROM events", [], |r| r.get(0))?;
    let user_version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let meta = |key: &str| -> Result<String, StoreError> {
        Ok(conn
            .query_row(
                "SELECT value FROM project_meta WHERE key = ?1",
                [key],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_default())
    };
    let sources: String = conn.query_row(
        "SELECT ifnull(group_concat(source_id || ':' || ifnull(content_hash, ''), ','), '')
         FROM (SELECT source_id, content_hash FROM sources ORDER BY source_id)",
        [],
        |r| r.get(0),
    )?;
    Ok(format!(
        "nav={NAV_SCHEMA}|build={}|store={user_version}|project={}|analyzer={}|sources={sources}|seq={seq}",
        env!("CARGO_PKG_VERSION"),
        meta("project_id")?,
        meta("analyzer_version")?,
    ))
}

/// Open the index of `store`'s project, building it first when it is
/// missing, stale or unreadable.
pub fn open(store: &SqliteStore) -> Result<(Nav, NavStatus), StoreError> {
    ensure(store, false)
}

/// Build the index again whatever its state. For writers that add facts
/// without logging an event (an analysis run).
pub fn rebuild(store: &SqliteStore) -> Result<Nav, StoreError> {
    ensure(store, true).map(|(nav, _)| nav)
}

fn ensure(store: &SqliteStore, force: bool) -> Result<(Nav, NavStatus), StoreError> {
    let path = nav_path(store)
        .ok_or_else(|| StoreError::ProjectNotFound("the project store has no file".to_string()))?;
    match ensure_at(store, &path, force) {
        Err(StoreError::Sqlite(error)) if is_damaged(&error) => {
            // Not a database, or a damaged one. It is derived data: start
            // from an empty file.
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let mut name = path.as_os_str().to_owned();
                name.push(suffix);
                let _ = std::fs::remove_file(name);
            }
            ensure_at(store, &path, true)
        }
        other => other,
    }
}

fn is_damaged(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt)
    )
}

fn connect(path: &Path) -> Result<Connection, StoreError> {
    let conn = Connection::open(path)?;
    // A second process waits for a running build instead of failing.
    conn.busy_timeout(Duration::from_secs(600))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    Ok(conn)
}

/// The key stored in the index; `None` when it has none (a new file, or
/// tables from another layout).
fn nav_key(conn: &Connection) -> Result<Option<String>, StoreError> {
    let has_meta: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'nav_meta')",
        [],
        |r| r.get(0),
    )?;
    if !has_meta {
        return Ok(None);
    }
    Ok(conn
        .query_row("SELECT value FROM nav_meta WHERE key = 'key'", [], |r| {
            r.get(0)
        })
        .optional()?)
}

fn ensure_at(
    store: &SqliteStore,
    path: &Path,
    force: bool,
) -> Result<(Nav, NavStatus), StoreError> {
    let conn = connect(path)?;
    if !force && nav_key(&conn)?.as_deref() == Some(store_key(store)?.as_str()) {
        return Ok((Nav { conn }, NavStatus::Fresh));
    }
    // One read snapshot of the project for the key and every fact.
    let snapshot = store.connection().is_autocommit();
    if snapshot {
        store.connection().execute_batch("BEGIN")?;
    }
    let result = (|| -> Result<NavStatus, StoreError> {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let key = store_key(store)?;
        // Another process may have built it while this one waited.
        if !force && nav_key(&conn)?.as_deref() == Some(key.as_str()) {
            conn.execute_batch("COMMIT")?;
            return Ok(NavStatus::Fresh);
        }
        build::build(store.connection(), &conn, &key)?;
        conn.execute_batch("COMMIT")?;
        Ok(NavStatus::Rebuilt)
    })();
    if snapshot {
        let _ = store.connection().execute_batch("COMMIT");
    }
    match result {
        Ok(status) => {
            if status == NavStatus::Rebuilt {
                // Fold the build into the main file; a busy reader only
                // delays this.
                let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
            }
            Ok((Nav { conn }, status))
        }
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

/// The store key, when an index file exists to keep in step.
pub(crate) fn key_before_write(store: &SqliteStore) -> Option<String> {
    // Inside a caller's batch the annotation is not committed yet, and a
    // rollback would leave the index ahead of the project: the index is
    // left stale then and rebuilt on its next use.
    if !store.connection().is_autocommit() {
        return None;
    }
    nav_path(store).filter(|path| path.exists())?;
    store_key(store).ok()
}

/// Bring the index in step with a committed annotation change on `object`.
/// Only an index that matched the project before the change (`before`) is
/// patched. Every failure is ignored: the index then stays stale and is
/// rebuilt on its next use.
pub(crate) fn patch_annotation(store: &SqliteStore, before: Option<String>, object: &ObjectId) {
    let Some(before) = before else { return };
    let _ = (|| -> Result<(), StoreError> {
        let Some(path) = nav_path(store).filter(|path| path.exists()) else {
            return Ok(());
        };
        let conn = connect(&path)?;
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let done = (|| -> Result<(), StoreError> {
            if nav_key(&conn)?.as_deref() != Some(before.as_str()) {
                return Ok(());
            }
            build::patch_object(store.connection(), &conn, object)?;
            conn.execute(
                "UPDATE nav_meta SET value = ?1 WHERE key = 'key'",
                [store_key(store)?],
            )?;
            Ok(())
        })();
        match done {
            Ok(()) => Ok(conn.execute_batch("COMMIT")?),
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(error)
            }
        }
    })();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_key_keeps_u64_order() {
        let addresses = [
            0u64,
            1,
            0x1000,
            0x7fff_ffff_ffff_ffff,
            0x8000_0000_0000_0000,
            0x8010_0000_0000_0008,
            0xffff_fe00_0700_4000,
            u64::MAX,
        ];
        let keys: Vec<i64> = addresses.iter().map(|a| key_of(*a)).collect();
        assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
        for address in addresses {
            assert_eq!(address_of(key_of(address)), address);
        }
    }

    #[test]
    fn parses_object_key_addresses() {
        assert_eq!(parse_address("0x1000"), Some(0x1000));
        assert_eq!(parse_address("ffff"), Some(0xffff));
        assert_eq!(parse_address("x8"), None);
        assert_eq!(parse_address("_free"), None);
    }
}
