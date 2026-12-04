//! Versioned schema migrations. `PRAGMA user_version` is the source of
//! truth; every bump ships with a migration and an N-1 fixture test
//! (evidence matrix row 4.4).

use crate::store::StoreError;
use rusqlite::Connection;
use std::path::Path;

/// Apply migrations up to [`crate::SCHEMA_VERSION`].
///
/// Answers the blueprint's five questions per bump:
/// - v1: from 0 (new database). Touches no user annotations (none exist
///   yet). Drops no derived facts. Reanalysis not required. Reversible
///   only by dropping the database (acceptable: v1 has no users).
pub fn migrate(conn: &Connection, path: &Path) -> Result<i32, StoreError> {
    let found: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if found > crate::SCHEMA_VERSION {
        return Err(StoreError::UnsupportedSchema {
            path: path.to_path_buf(),
            found,
            supported: crate::SCHEMA_VERSION,
        });
    }
    if found < 1 {
        v1(conn)?;
    }
    if found < 2 {
        v2(conn).map_err(older_project_hint)?;
    }
    if found < 3 {
        v3(conn).map_err(older_project_hint)?;
    }
    Ok(crate::SCHEMA_VERSION)
}

/// v2: fact identity and lookup indexes.
///
/// - From 1. Touches user annotations only to keep them: every row is
///   copied. Drops duplicate object-less facts (v1's UNIQUE constraint
///   never matched a NULL `object_id`, so each run stored them again);
///   the lowest `fact_id` of each duplicate group is kept. Reanalysis not
///   required. Not reversible in place (a v1 damsel refuses the file).
/// - The `facts` table is rebuilt without its inline UNIQUE constraint,
///   because SQLite cannot drop the automatic index behind it. The
///   `facts_identity` index replaces it, with the plain `object_id`
///   column second so a lookup by object stays an index search. A unique
///   index never matches two NULLs, so `facts_identity_objectless` covers
///   the facts without an object. Both are per actor for user annotations
///   (the actor is the provenance version of a `user_asserted` fact), so
///   two actors can hold the same tag or comment and undo one without the
///   other.
/// - `objects(kind, key, source_id)` serves lookups by object id without a
///   source, already in `source_id` order;
///   `events(kind, actor)` serves the annotation event scans.
fn v2(conn: &Connection) -> Result<(), StoreError> {
    // The caller read the version before this lock. Another process may
    // have migrated the store while this one waited for it.
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let step = || -> Result<(), StoreError> {
        let found: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if found < 2 {
            conn.execute_batch(V2_SQL)?;
        }
        conn.execute_batch("COMMIT")?;
        Ok(())
    };
    let result = step();
    if result.is_err() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    result
}

const V2_SQL: &str = r#"
        CREATE TABLE facts_v2 (
            fact_id           INTEGER PRIMARY KEY,
            source_id         INTEGER NOT NULL REFERENCES sources(source_id),
            object_id         INTEGER REFERENCES objects(object_id),
            kind              TEXT    NOT NULL,
            payload           TEXT    NOT NULL,
            confidence        TEXT    NOT NULL,
            provenance_pass   TEXT    NOT NULL,
            analyzer_version  TEXT    NOT NULL
        );
        INSERT INTO facts_v2
            SELECT fact_id, source_id, object_id, kind, payload, confidence,
                   provenance_pass, analyzer_version
            FROM facts
            WHERE object_id IS NOT NULL
               OR fact_id IN (SELECT min(fact_id) FROM facts
                              WHERE object_id IS NULL
                              GROUP BY source_id, kind, payload)
            ORDER BY fact_id;
        DROP TABLE facts;
        ALTER TABLE facts_v2 RENAME TO facts;
        CREATE UNIQUE INDEX facts_identity ON facts (
            source_id,
            object_id,
            kind,
            payload,
            (CASE WHEN confidence = 'user_asserted' THEN analyzer_version ELSE '' END)
        );
        CREATE UNIQUE INDEX facts_identity_objectless ON facts (
            source_id,
            kind,
            payload,
            (CASE WHEN confidence = 'user_asserted' THEN analyzer_version ELSE '' END)
        ) WHERE object_id IS NULL;
        CREATE INDEX objects_kind_key ON objects (kind, key, source_id);
        CREATE INDEX events_kind_actor ON events (kind, actor);
        PRAGMA user_version = 2;
        "#;

/// v3: a lookup column on the audit log.
///
/// - From 2. Touches no annotation and no fact; it adds one nullable
///   column to `events`, fills it for the annotation events already
///   written, and adds an index on it. Reanalysis not required. Not
///   reversible in place (a v2 damsel refuses the file).
/// - `events.subject` is the object of an `annotation_added` event and the
///   added seq (as text) of an `annotation_undone` event, so that
///   retiring a replaced rename is an index search on `(kind, subject)`
///   instead of a read of every annotation event. It is a plain column
///   with a plain index: an index on a JSON expression is not used by
///   the planner for every spelling of the query. Events of other kinds
///   and events whose payload is not the expected JSON keep NULL; the
///   JSON check is a `CASE`, which SQLite evaluates in order, not an `AND`.
/// - `facts_annotation` is a partial index on the user annotation facts,
///   so that listing the annotations of a project searches them instead
///   of visiting every fact. Only rows of kind `annotation` are indexed.
fn v3(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let step = || -> Result<(), StoreError> {
        let found: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if found < 3 {
            conn.execute_batch(V3_SQL)?;
        }
        conn.execute_batch("COMMIT")?;
        Ok(())
    };
    let result = step();
    if result.is_err() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    result
}

const V3_SQL: &str = r#"
        ALTER TABLE events ADD COLUMN subject TEXT;
        UPDATE events SET subject = CASE WHEN json_valid(payload) THEN
                CASE WHEN json_type(payload, '$.object') = 'text'
                     THEN json_extract(payload, '$.object') END
            END
            WHERE kind = 'annotation_added';
        UPDATE events SET subject = CASE WHEN json_valid(payload) THEN
                CASE WHEN json_type(payload, '$.added_seq') = 'integer'
                     THEN CAST(json_extract(payload, '$.added_seq') AS TEXT) END
            END
            WHERE kind = 'annotation_undone';
        CREATE INDEX events_kind_subject ON events (kind, subject);
        CREATE INDEX facts_annotation ON facts (kind) WHERE kind = 'annotation';
        PRAGMA user_version = 3;
        "#;

/// A project that cannot be migrated because its file is read-only was
/// written by an older version: say how to get it upgraded. The error
/// kind stays the store's SQLite error.
fn older_project_hint(error: StoreError) -> StoreError {
    match error {
        StoreError::Sqlite(rusqlite::Error::SqliteFailure(code, message))
            if code.code == rusqlite::ErrorCode::ReadOnly =>
        {
            let message = message.unwrap_or_else(|| "attempt to write a readonly database".into());
            StoreError::Sqlite(rusqlite::Error::SqliteFailure(
                code,
                Some(format!(
                    "{message}; this project was written by an older version and has to be \
                     opened once with write access to be upgraded"
                )),
            ))
        }
        other => other,
    }
}

fn v1(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(
        r#"
        BEGIN;
        CREATE TABLE project_meta (
            key   TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE sources (
            source_id        INTEGER PRIMARY KEY,
            kind             TEXT    NOT NULL,
            label            TEXT,
            content_hash     TEXT,
            parent_source_id INTEGER REFERENCES sources(source_id)
        );
        CREATE TABLE source_address_spaces (
            source_id  INTEGER NOT NULL REFERENCES sources(source_id),
            space_name TEXT    NOT NULL,
            ordinal    INTEGER NOT NULL,
            PRIMARY KEY (source_id, space_name)
        );
        CREATE TABLE objects (
            object_id INTEGER PRIMARY KEY,
            source_id INTEGER NOT NULL REFERENCES sources(source_id),
            kind      TEXT    NOT NULL,
            key       TEXT    NOT NULL,
            UNIQUE (source_id, kind, key)
        );
        CREATE TABLE facts (
            fact_id           INTEGER PRIMARY KEY,
            source_id         INTEGER NOT NULL REFERENCES sources(source_id),
            object_id         INTEGER REFERENCES objects(object_id),
            kind              TEXT    NOT NULL,
            payload           TEXT    NOT NULL,
            confidence        TEXT    NOT NULL,
            provenance_pass   TEXT    NOT NULL,
            analyzer_version  TEXT    NOT NULL,
            UNIQUE (source_id, object_id, kind, payload)
        );
        -- Mutation audit log. `ts` lives in the database only and is
        -- excluded from canonical exports by contract.
        CREATE TABLE events (
            seq           INTEGER PRIMARY KEY AUTOINCREMENT,
            actor         TEXT NOT NULL,
            origin        TEXT NOT NULL,
            transaction_id TEXT,
            kind          TEXT NOT NULL,
            payload       TEXT NOT NULL,
            ts            TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
        );
        PRAGMA user_version = 1;
        COMMIT;
        "#,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_only_failure_gets_the_upgrade_hint() {
        let failure = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_READONLY);
        let error = StoreError::Sqlite(rusqlite::Error::SqliteFailure(failure, None));
        let text = older_project_hint(error).to_string();
        assert!(text.contains("written by an older version"), "{text}");
        assert!(text.contains("opened once with write access"), "{text}");
        let busy = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY);
        let other = StoreError::Sqlite(rusqlite::Error::SqliteFailure(busy, None));
        assert!(!older_project_hint(other).to_string().contains("older version"));
    }
}
