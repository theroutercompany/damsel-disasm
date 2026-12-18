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
//! from ([`store_key`]): the highest event seq, the project id, the
//! source hashes, the analyzer version and the schema versions. Fact ids
//! are not part of it: facts that no index table holds are written
//! without an event and must not cost a rebuild. Every annotation write
//! logs an event in the same transaction as its fact, so the key changes
//! with it. Code that replaces facts without an event (an analysis run)
//! must call [`rebuild`] when it is done, or [`rebuild_with`] where the
//! index holds readable names ([`NameDisplay`]): a plain build stores
//! none, and the next `_with` reader then builds again. One project
//! should be read through one of the two families.
//!
//! An annotation write reads the key twice inside its own transaction,
//! before and after its rows, and its patch moves the index from exactly
//! the first to the second. A patch that finds any other key leaves the
//! index alone: it is then stale and the next [`open`] rebuilds it. An
//! index is never built inside a caller's open batch, whose rows are not
//! committed: [`open`] succeeds there only while the index is still fresh.
//!
//! Addresses are stored as `address xor 2^63`, read as i64: SQLite orders
//! that value the way the u64 address orders.
//!
//! The index is rebuilt in place, in one transaction, in WAL mode: readers
//! keep the previous snapshot while a build runs, a crashed build leaves
//! the previous content, and the file is never renamed or unlinked under a
//! reader.

mod build;
mod coverage;
pub mod fuzzy;
mod listing;
mod query;
pub mod resolve;

pub use listing::FunctionRow;
#[cfg(debug_assertions)]
#[doc(hidden)]
pub use query::{take_phrase_runs, take_probe_steps};
pub use query::{
    FunctionCursor, FunctionOrder, FunctionPosition, NameHit, NameKind, NameRow, NavAnnotation,
    NavFunction, NavString, NavXref, XrefCursor, XrefTarget,
};

use crate::object::ObjectId;
use crate::store::StoreError;
use crate::store::sqlite::SqliteStore;
use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Layout version of `nav.db`. A change here rebuilds every index.
const NAV_SCHEMA: u32 = 5;
/// File name of the index, beside `project.db`.
pub const NAV_FILE: &str = "nav.db";

/// The longest name, in bytes, that a build gives to a display function.
/// A longer name is stored without a readable form and is found by its
/// raw text only.
pub const MAX_RENDER_NAME_BYTES: usize = 4096;

/// A function that gives a name its readable form (a demangler), for a
/// build to store beside each name so that searches match either text.
///
/// `render` is called at build time only, and only for names a compiler
/// may have mangled; `None`, or the name itself, stores nothing. `id`
/// names the function and its version: an index built with another `id`
/// (or none) is stale to the `_with` forms, so change it whenever
/// `render` would answer differently. With an empty `id` every `_with`
/// form is its plain form.
///
/// `render` must bound its own work for every input: a build calls it
/// once per name it asks about and cannot interrupt it, so one name it never finishes
/// stalls the build and every reader that waits for the index. The build
/// only keeps names longer than [`MAX_RENDER_NAME_BYTES`] away from it.
#[derive(Clone, Copy)]
pub struct NameDisplay<'a> {
    pub id: &'a str,
    pub render: &'a (dyn Fn(&str) -> Option<String> + Sync),
}

/// The display function this process uses when an annotation change
/// patches an index: [`set_patch_display`]. A patch has no caller's
/// [`NameDisplay`]; with this one it can keep an index that holds readable
/// names in step instead of leaving it stale.
#[derive(Clone, Copy)]
pub struct PatchDisplay {
    /// The [`NameDisplay::id`] of the builds this function agrees with.
    pub id: &'static str,
    /// The readable form of one name, as a build of `id` would store it
    /// for that name alone. It bounds its own work, as
    /// [`NameDisplay::render`] must.
    pub render: fn(&str) -> Option<String>,
}

static PATCH_DISPLAY: std::sync::OnceLock<PatchDisplay> = std::sync::OnceLock::new();

/// Set the display function of every later patch in this process. Only
/// the first call counts; false for a later one. A patch of an index that
/// holds readable names under another id, or without any call, still
/// leaves the index stale when the new name may need a readable form.
pub fn set_patch_display(display: PatchDisplay) -> bool {
    PATCH_DISPLAY.set(display).is_ok()
}

fn patch_display() -> Option<&'static PatchDisplay> {
    PATCH_DISPLAY.get()
}

/// How a reader opens the index: [`open_within_with`] of its caller's
/// readable-name display.
pub type ReaderOpen = fn(&SqliteStore, Duration) -> Result<Result<Nav, NotReady>, StoreError>;

static READER_OPEN: std::sync::OnceLock<ReaderOpen> = std::sync::OnceLock::new();

/// How long a reader waits for another process that builds the index: as
/// long as [`open`] waits. A reader that starts beside a build answers
/// from the index that build makes.
pub const READER_WAIT: Duration = BUSY_WAIT;

/// Set how [`open_for_reader`] opens the index in this process, so a
/// build by a library reader holds the same readable names as a build by
/// the caller's own commands. Only the first call counts; false for a
/// later one.
pub fn set_reader_open(open: ReaderOpen) -> bool {
    READER_OPEN.set(open).is_ok()
}

/// The index of `store`'s project, up to date, for a reader. A missing,
/// stale or damaged index is built first (as [`open_within`] does), and a
/// build by another process is waited for no longer than [`READER_WAIT`].
/// A reader never answers from the facts instead: when the index cannot be
/// had the answer is an error, [`StoreError::IndexNotReady`] for an index
/// that another process still holds, else the error of the build.
pub fn open_for_reader(store: &SqliteStore) -> Result<Nav, StoreError> {
    let opened = match READER_OPEN.get() {
        Some(open) => open(store, READER_WAIT)?,
        None => open_within(store, READER_WAIT)?,
    };
    opened.map_err(|reason| {
        StoreError::IndexNotReady(format!(
            "the navigation index is not ready ({reason:?}): another process holds it"
        ))
    })
}

/// Run `read` on the index of `store`, brought up to date first
/// ([`open_for_reader`]). When the read hits damage of the index (a
/// corrupt page, a file that is not a database, a missing nav table or
/// column; see [`Nav::report`]) the index is invalidated, built again by
/// the reopen, and `read` runs once more on the new index. Damage the
/// second time, or an error of another cause, is the error of the call:
/// [`StoreError::IndexDamaged`] for damage, which names the index and
/// `damsel index --force`. The facts are never read instead.
///
/// `read` runs twice at most, so it must not have effects that cannot
/// be repeated.
pub fn read_for_reader<T>(
    store: &SqliteStore,
    mut read: impl FnMut(&Nav) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    let nav = open_for_reader(store)?;
    match read(&nav).map_err(|error| nav.report(error)) {
        Err(StoreError::IndexDamaged(_)) => {
            // The index is stale now: the reopen builds it again.
            drop(nav);
            let nav = open_for_reader(store)?;
            read(&nav).map_err(|error| nav.report(error))
        }
        other => other,
    }
}

/// The text of [`StoreError::IndexDamaged`].
fn damaged_text(cause: &dyn std::fmt::Display) -> String {
    format!("the navigation index is damaged: {cause}; run `damsel index --force` to rebuild it")
}

/// True for an error that a missing or changed nav table or column causes:
/// the index opened and its key matched, but it is not what this build
/// wrote.
fn names_nav_table(error: &rusqlite::Error) -> bool {
    let text = error.to_string();
    (text.starts_with("no such table:") || text.starts_with("no such column:"))
        && (text.contains("nav_") || text.contains("name_fts"))
}

/// Whether the result of a quick check of the index says it is damaged.
fn check_found_damage(result: Result<String, rusqlite::Error>) -> bool {
    match result {
        Ok(result) => result != "ok",
        // A check that cannot run (busy, say) found nothing; one that
        // fails on damage found it.
        Err(error) => is_damaged(&error),
    }
}

/// An open, fresh navigation index.
pub struct Nav {
    conn: Connection,
    /// The key of the project state that the index held when this
    /// connection opened it, and the token of the build that wrote it:
    /// [`Nav::invalidate`] deletes that key only while both are unchanged,
    /// so that an index another process built since is kept, also one
    /// built again from the same project state.
    key: Option<String>,
    built: Option<String>,
}

impl Nav {
    fn over(conn: Connection) -> Self {
        let key = nav_key(&conn).ok().flatten();
        let built = key.as_ref().and_then(|_| {
            conn.query_row("SELECT value FROM nav_meta WHERE key = 'built'", [], |r| {
                r.get(0)
            })
            .optional()
            .ok()
            .flatten()
        });
        Nav { conn, key, built }
    }

    /// True when the project has a function under a spelling of its
    /// address other than `{:#x}`. A reader that looks one function up by
    /// the object key as every producer writes it does not see that
    /// spelling.
    pub fn other_spellings(&self) -> Result<bool, StoreError> {
        Ok(!patches(&self.conn)?)
    }

    /// Tell whether `error`, which a read of this index returned, is
    /// damage of the index itself, by what this connection finds:
    /// a missing nav table or column is; a corrupt page or a file that is
    /// not a database is only when a quick check of this index fails too,
    /// so that the same error of `project.db` is not taken for it.
    fn is_damaged_by(&self, error: &StoreError) -> bool {
        let StoreError::Sqlite(error) = error else {
            return false;
        };
        if names_nav_table(error) {
            return true;
        }
        if !is_damaged(error) {
            return false;
        }
        check_found_damage(
            self.conn
                .query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0)),
        )
    }

    /// Make the next open of the index build it again, without removing
    /// the file under another connection: the key of the project state is
    /// deleted, so that the index is stale for everyone, but only while it
    /// still is the key this connection read, written by the same build.
    /// Another process that built the index again meanwhile wrote a new
    /// build token (and maybe a new key), which stays.
    ///
    /// The wait for a busy file is short. A busy index is being written
    /// by a builder, which leaves a fresh index; nothing is unlinked then.
    /// A file that cannot be written at all (not a database, a damaged
    /// page of the key) is left to the next open, which removes and builds
    /// it as `ensure` does for any file that does not open.
    fn invalidate(&self) {
        let Some(key) = &self.key else {
            return;
        };
        let _ = self.conn.busy_timeout(INVALIDATE_WAIT);
        // An index from before build tokens has none: the key alone decides.
        let _ = self.conn.execute(
            "DELETE FROM nav_meta WHERE key = 'key' AND value = ?1
               AND (SELECT value FROM nav_meta WHERE key = 'built') IS ?2",
            rusqlite::params![key, self.built],
        );
        let _ = self.conn.busy_timeout(BUSY_WAIT);
    }

    /// Classify an error that a read of this index returned. For damage of
    /// the index the index is invalidated, so that the next open builds it
    /// again, and the result is the [`StoreError::IndexDamaged`] that names
    /// the index and `damsel index --force`. Any other error (also an error
    /// of `project.db`) is given back unchanged.
    ///
    /// A reader that cannot rebuild and retry in place (see
    /// [`read_for_reader`] for one that can) returns this as its error;
    /// its next call then finds the index built again.
    pub fn report(&self, error: StoreError) -> StoreError {
        if matches!(error, StoreError::IndexDamaged(_)) || !self.is_damaged_by(&error) {
            return error;
        }
        self.invalidate();
        StoreError::IndexDamaged(damaged_text(&error))
    }

    /// A key of what this index holds: the project state it was built
    /// from or last patched to, and which build it is. Two reads that see
    /// the same key saw the same rows under the same ids; a rebuild
    /// changes the key even when the project did not change.
    pub fn state_key(&self) -> Result<String, StoreError> {
        let key = nav_key(&self.conn)?.unwrap_or_default();
        let built: Option<String> = self
            .conn
            .query_row("SELECT value FROM nav_meta WHERE key = 'built'", [], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(format!("{key}|built={}", built.unwrap_or_default()))
    }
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

/// The seed tags of a function as one column value. A tag is the part
/// of a seed payload before its first `|`, so it never holds one, and a
/// function has at least one seed: the value splits back into the same
/// tags, an empty tag included.
pub(crate) fn join_seeds(seeds: &[String]) -> String {
    seeds.join("|")
}

/// The tags [`join_seeds`] wrote.
pub(crate) fn split_seeds(column: &str) -> Vec<String> {
    column.split('|').map(str::to_string).collect()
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

/// What [`file_kind`] found under the index's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavFileKind {
    /// A navigation index: its `nav_meta` table holds the key of the
    /// project state it was built from, as every build writes it.
    Index,
    /// Nothing: a file without a byte, or a database without a table. A
    /// build leaves the file like this until its first commit is folded
    /// into it.
    Empty,
    /// Anything else, a file that cannot be read, or no regular file.
    Other,
}

/// Says what the file at `path` is, for a caller that has no project
/// store to open the index with. It looks at what [`open`] looks at to
/// tell an index from another file: the `nav_meta` table and its key.
///
/// Reads only, and only the file itself: no lock is taken, no side file
/// is created or changed, and rows still in a `-wal` are not seen. A link
/// is not followed, and nothing but a regular file is opened.
pub fn file_kind(path: &Path) -> NavFileKind {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return NavFileKind::Other;
    };
    if !meta.is_file() {
        return NavFileKind::Other;
    }
    if meta.len() == 0 {
        return NavFileKind::Empty;
    }
    let Some(text) = path.to_str() else {
        return NavFileKind::Other;
    };
    let uri = format!(
        "file:{}?immutable=1",
        text.replace('%', "%25")
            .replace('?', "%3f")
            .replace('#', "%23")
    );
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let read = || -> Result<NavFileKind, StoreError> {
        let conn = Connection::open_with_flags(uri, flags)?;
        // The file is another program's until it is shown to be an index:
        // nothing in it may act on the connection.
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
        let entries: i64 =
            conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))?;
        if entries == 0 {
            return Ok(NavFileKind::Empty);
        }
        // The tables that every build creates and every layout of the
        // index has. A database of another program that has a table of
        // the name `nav_meta` is not taken for an index.
        let tables = INDEX_TABLES.map(|name| format!("'{name}'")).join(", ");
        let found: i64 = conn.query_row(
            &format!(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN ({tables})"
            ),
            [],
            |r| r.get(0),
        )?;
        if found != INDEX_TABLES.len() as i64 {
            return Ok(NavFileKind::Other);
        }
        Ok(match nav_key_start(&conn)? {
            Some(start) if start.starts_with("nav=") => NavFileKind::Index,
            _ => NavFileKind::Other,
        })
    };
    read().unwrap_or(NavFileKind::Other)
}

/// Tables that a build always creates: the look at a file takes it for an
/// index only when it has all of them.
const INDEX_TABLES: [&str; 4] = ["nav_meta", "nav_function", "nav_xref", "nav_string"];

/// The longest key value that the look at a file reads. A key holds an id
/// per source of the project, so it grows with the project; a value past
/// this is not read, and the file is not taken for an index. That makes
/// what the look reads independent of the content of the file.
const MAX_KEY_BYTES: i64 = 8 << 20;

/// The start of the key stored in the file, as much of it as tells an
/// index from another file; `None` when there is no key or it is longer
/// than [`MAX_KEY_BYTES`]. The length is asked first: the value of a row
/// is read only once it is known to be within the bound.
fn nav_key_start(conn: &Connection) -> Result<Option<String>, StoreError> {
    let length: Option<i64> = conn
        .query_row(
            "SELECT octet_length(value) FROM nav_meta WHERE key = 'key'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if length.is_none_or(|length| length > MAX_KEY_BYTES) {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            "SELECT substr(value, 1, 16) FROM nav_meta WHERE key = 'key'",
            [],
            |r| r.get(0),
        )
        .optional()?)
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
///
/// An index that holds readable names (see [`open_with`]) is taken as it
/// is; one built here holds none.
pub fn open(store: &SqliteStore) -> Result<(Nav, NavStatus), StoreError> {
    ensure(store, false, BUSY_WAIT, None)
}

/// Like [`open`], for an index that holds the readable names of
/// `display`: an index built without them, or with another
/// [`NameDisplay::id`], is built again.
pub fn open_with(
    store: &SqliteStore,
    display: &NameDisplay<'_>,
) -> Result<(Nav, NavStatus), StoreError> {
    ensure(store, false, BUSY_WAIT, Some(display))
}

/// Why [`open_fresh`] or [`open_within`] has no index to give.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotReady {
    /// There is no index file (or the store has no file).
    Missing,
    /// The file is not an index of the project's current state: built
    /// from an older state, of another layout, or not a database.
    /// [`open`] would build it again.
    Stale,
    /// Another connection holds the file. From [`open_fresh`] this is
    /// rare: only a file held exclusively, as while a new file is
    /// switched to its journal mode; during an ordinary build the old
    /// index stays readable and the answer is the index or
    /// [`NotReady::Stale`]. From [`open_within`] it is the answer whenever
    /// another build outlasts the budget.
    Busy,
}

impl std::fmt::Debug for Nav {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Nav").finish_non_exhaustive()
    }
}

/// The index of `store`'s project if it exists and matches the project,
/// the reason otherwise. Never builds or repairs an index, never creates
/// the index file, and never waits for a busy one: for a reader that has
/// another way to answer. While its connection is open SQLite keeps its
/// two side files next to the index, as for every index connection.
pub fn open_fresh(store: &SqliteStore) -> Result<Result<Nav, NotReady>, StoreError> {
    probe(store, None)
}

/// Like [`open_fresh`], for an index that holds the readable names of
/// `display`: any other index is [`NotReady::Stale`].
pub fn open_fresh_with(
    store: &SqliteStore,
    display: &NameDisplay<'_>,
) -> Result<Result<Nav, NotReady>, StoreError> {
    probe(store, Some(display.id).filter(|id| !id.is_empty()))
}

fn probe(store: &SqliteStore, display: Option<&str>) -> Result<Result<Nav, NotReady>, StoreError> {
    let Some(path) = nav_path(store).filter(|path| path.exists()) else {
        return Ok(Err(NotReady::Missing));
    };
    let wanted = store_key(store)?;
    // Without the create flag a missing file stays missing.
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut log = path.as_os_str().to_owned();
    log.push("-wal");
    let pending_log = std::fs::metadata(&log).is_ok_and(|log| log.len() > 0);
    let fresh = (|| -> Result<Option<Connection>, rusqlite::Error> {
        let conn = Connection::open_with_flags(&path, flags)?;
        // rusqlite opens with a wait of its own.
        conn.busy_timeout(Duration::ZERO)?;
        // The last connection to close folds the write-ahead log into
        // the file and removes it. A probe that refuses must leave a log
        // it found alone; without one, the usual close removes the empty
        // log this connection made.
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, pending_log)?;
        let has_meta: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'nav_meta')",
            [],
            |r| r.get(0),
        )?;
        if !has_meta {
            return Ok(None);
        }
        Ok(is_fresh(&conn, &wanted, display)?.then_some(conn))
    })();
    match fresh {
        Ok(Some(conn)) => {
            // From here on it is an index connection like any other.
            conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)?;
            conn.busy_timeout(BUSY_WAIT)?;
            Ok(Ok(Nav::over(conn)))
        }
        Ok(None) => Ok(Err(NotReady::Stale)),
        Err(error) => Ok(Err(match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
                NotReady::Busy
            }
            // Removed between the check and the open.
            Some(rusqlite::ErrorCode::CannotOpen) => NotReady::Missing,
            _ => NotReady::Stale,
        })),
    }
}

/// Like [`open`], with a budget for waiting: when another connection
/// holds the index file for longer than `budget`, the answer is
/// [`NotReady::Busy`]. A build that another connection finishes within
/// the budget is used, not repeated. The budget bounds waiting only:
/// when nothing holds the file and the index is missing or stale, this
/// call builds it, however long that takes. A budget above the wait of
/// [`open`] (600 s) counts as that wait. A project store that stays
/// locked past its own timeout is also answered with
/// [`NotReady::Busy`].
pub fn open_within(
    store: &SqliteStore,
    budget: Duration,
) -> Result<Result<Nav, NotReady>, StoreError> {
    within(store, budget, None)
}

/// Like [`open_within`], for an index that holds the readable names of
/// `display`, as [`open_with`] is to [`open`].
pub fn open_within_with(
    store: &SqliteStore,
    budget: Duration,
    display: &NameDisplay<'_>,
) -> Result<Result<Nav, NotReady>, StoreError> {
    within(store, budget, Some(display))
}

fn within(
    store: &SqliteStore,
    budget: Duration,
    display: Option<&NameDisplay<'_>>,
) -> Result<Result<Nav, NotReady>, StoreError> {
    // No budget is longer than the wait of `open`.
    match ensure(store, false, budget.min(BUSY_WAIT), display) {
        Ok((nav, _)) => Ok(Ok(nav)),
        Err(StoreError::Sqlite(error))
            if matches!(
                error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
            ) =>
        {
            Ok(Err(NotReady::Busy))
        }
        Err(error) => Err(error),
    }
}

/// Build the index again whatever its state. For writers that add facts
/// without logging an event (an analysis run). The index holds no
/// readable names afterwards; see [`rebuild_with`].
pub fn rebuild(store: &SqliteStore) -> Result<Nav, StoreError> {
    ensure(store, true, BUSY_WAIT, None).map(|(nav, _)| nav)
}

/// Like [`rebuild`], storing the readable names of `display`.
pub fn rebuild_with(store: &SqliteStore, display: &NameDisplay<'_>) -> Result<Nav, StoreError> {
    ensure(store, true, BUSY_WAIT, Some(display)).map(|(nav, _)| nav)
}

fn ensure(
    store: &SqliteStore,
    force: bool,
    wait: Duration,
    display: Option<&NameDisplay<'_>>,
) -> Result<(Nav, NavStatus), StoreError> {
    // An empty id is how the index says it holds no readable names.
    let display = display.filter(|display| !display.id.is_empty());
    let path = nav_path(store)
        .ok_or_else(|| StoreError::ProjectNotFound("the project store has no file".to_string()))?;
    let deadline = Instant::now() + wait;
    match ensure_at(store, &path, force, deadline, display) {
        Err(StoreError::Sqlite(error)) if is_damaged(&error) => {
            // Not a database, or a damaged one. It is derived data: start
            // from an empty file.
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let mut name = path.as_os_str().to_owned();
                name.push(suffix);
                let _ = std::fs::remove_file(name);
            }
            ensure_at(store, &path, true, deadline, display)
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

/// How long a connection to the index waits for a busy file.
const BUSY_WAIT: Duration = Duration::from_secs(600);

/// How long an invalidation waits for a busy index.
const INVALIDATE_WAIT: Duration = Duration::from_millis(500);

/// Time left until `deadline`.
fn left(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

fn connect(path: &Path, deadline: Instant) -> Result<Connection, StoreError> {
    let conn = Connection::open(path)?;
    // A second process waits for a running build instead of failing.
    conn.busy_timeout(left(deadline))?;
    // Switching a new file to WAL needs the file to itself. While another
    // connection has it open SQLite answers "busy" at once, without the
    // busy timeout, so the wait is done here.
    loop {
        match conn.pragma_update(None, "journal_mode", "WAL") {
            Err(rusqlite::Error::SqliteFailure(error, _))
                if error.code == rusqlite::ErrorCode::DatabaseBusy && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(1));
            }
            other => break other?,
        }
    }
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.busy_timeout(left(deadline))?;
    Ok(conn)
}

/// False when the last build found a function under another spelling of
/// its address: patches would not see that object.
fn patches(conn: &Connection) -> Result<bool, StoreError> {
    let value: Option<String> = conn
        .query_row("SELECT value FROM nav_meta WHERE key = 'patch'", [], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(value.as_deref() == Some("on"))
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

/// True when the index holds `key` and, where `display` names a display
/// function, the readable names of that function. False for a new file
/// and for tables from another layout.
fn is_fresh(conn: &Connection, key: &str, display: Option<&str>) -> Result<bool, rusqlite::Error> {
    let has_meta: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'nav_meta')",
        [],
        |r| r.get(0),
    )?;
    if !has_meta {
        return Ok(false);
    }
    let meta = |name: &str| -> Result<Option<String>, rusqlite::Error> {
        conn.query_row("SELECT value FROM nav_meta WHERE key = ?1", [name], |r| {
            r.get(0)
        })
        .optional()
    };
    if meta("key")?.as_deref() != Some(key) {
        return Ok(false);
    }
    match display {
        None => Ok(true),
        Some(id) => Ok(meta("display")?.as_deref() == Some(id)),
    }
}

fn ensure_at(
    store: &SqliteStore,
    path: &Path,
    force: bool,
    deadline: Instant,
    display: Option<&NameDisplay<'_>>,
) -> Result<(Nav, NavStatus), StoreError> {
    let shows = display.map(|display| display.id);
    // The caller's open batch holds rows that are not committed and may
    // be rolled back, and the index file is shared with every reader: no
    // build there. An index that is still fresh opens as usual.
    let in_batch = !store.connection().is_autocommit();
    if in_batch && (force || !path.exists()) {
        return Err(StoreError::Io(std::io::Error::other(
            "the navigation index cannot be built inside an open batch",
        )));
    }
    let conn = connect(path, deadline)?;
    if !force && is_fresh(&conn, &store_key(store)?, shows)? {
        conn.busy_timeout(BUSY_WAIT)?;
        return Ok((Nav::over(conn), NavStatus::Fresh));
    }
    if in_batch {
        return Err(StoreError::Io(std::io::Error::other(
            "the navigation index cannot be built inside an open batch",
        )));
    }
    // One read snapshot of the project for the key and every fact.
    store.connection().execute_batch("BEGIN")?;
    let result = (|| -> Result<NavStatus, StoreError> {
        // The wait for another writer, such as a running build.
        conn.busy_timeout(left(deadline))?;
        conn.execute_batch("BEGIN IMMEDIATE")?;
        // What follows is this connection's own work and reads.
        conn.busy_timeout(BUSY_WAIT)?;
        let key = store_key(store)?;
        // Another process may have built it while this one waited.
        if !force && is_fresh(&conn, &key, shows)? {
            conn.execute_batch("COMMIT")?;
            return Ok(NavStatus::Fresh);
        }
        build::build(store.connection(), &conn, &key, display)?;
        conn.execute_batch("COMMIT")?;
        Ok(NavStatus::Rebuilt)
    })();
    let _ = store.connection().execute_batch("COMMIT");
    match result {
        Ok(status) => {
            if status == NavStatus::Rebuilt {
                // Fold the build into the main file. This is housekeeping:
                // with a reader on an older snapshot it is skipped, not
                // waited for, and a later close or build does it.
                conn.busy_timeout(Duration::ZERO)?;
                let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
                conn.busy_timeout(BUSY_WAIT)?;
            }
            Ok((Nav::over(conn), status))
        }
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

/// True when an annotation write on `store` should keep an index in
/// step: an index file exists and the write is its own transaction.
/// Inside a caller's batch the write is not committed when it returns and
/// may be rolled back; the index is left stale then and rebuilt on its
/// next use.
pub(crate) fn tracks(store: &SqliteStore) -> bool {
    store.connection().is_autocommit() && nav_path(store).is_some_and(|path| path.exists())
}

/// The store key at the start of a tracked write. Call inside the write's
/// transaction, before its first row: the transaction holds the write
/// lock, so no other writer's commit falls between this key and the one
/// [`keys_of_write`] reads.
pub(crate) fn key_in_write(store: &SqliteStore, tracked: bool) -> Option<String> {
    tracked.then(|| store_key(store).ok()).flatten()
}

/// The keys before and after a tracked write. Call inside the write's
/// transaction, after its last row.
pub(crate) fn keys_of_write(
    store: &SqliteStore,
    before: Option<String>,
) -> Option<(String, String)> {
    Some((before?, store_key(store).ok()?))
}

/// Bring the index in step with a committed annotation change on `object`.
/// `keys` are the store keys before and after that change, read inside
/// its transaction. Only an index at the first key is patched, and it is
/// moved to the second, never to a key read later: a change committed in
/// between has its own patch, which finds its own first key here. Every
/// failure is ignored: the index then stays stale and is rebuilt on its
/// next use.
pub(crate) fn patch_annotation(
    store: &SqliteStore,
    keys: Option<(String, String)>,
    object: &ObjectId,
) {
    patch_annotations(store, keys, std::slice::from_ref(object));
}

/// [`patch_annotation`] for one committed change that touched several
/// objects: one index transaction and one key move for all of them. Call
/// it after the store's transaction has committed. An object the patch
/// cannot find by its spelling leaves the whole index to a rebuild, as a
/// single such change does.
pub(crate) fn patch_annotations(
    store: &SqliteStore,
    keys: Option<(String, String)>,
    objects: &[ObjectId],
) {
    let Some((before, after)) = keys else { return };
    // The index keys a function by its address. A patch finds the object
    // by its spelling, so another spelling of the same address is left to
    // a rebuild.
    if objects
        .iter()
        .any(|object| object.kind() == "function" && !build::is_usual_spelling(object.key()))
    {
        return;
    }
    let _ = (|| -> Result<(), StoreError> {
        let Some(path) = nav_path(store).filter(|path| path.exists()) else {
            return Ok(());
        };
        let conn = connect(&path, Instant::now() + BUSY_WAIT)?;
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let done = (|| -> Result<(), StoreError> {
            if nav_key(&conn)?.as_deref() != Some(before.as_str()) || !patches(&conn)? {
                return Ok(());
            }
            let mut seen = std::collections::BTreeSet::new();
            for object in objects {
                if seen.insert(object.as_str()) {
                    build::patch_object(store.connection(), &conn, object)?;
                }
            }
            conn.execute(
                "UPDATE nav_meta SET value = ?1 WHERE key = 'key'",
                [after.as_str()],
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

    /// Names and bytes of the files in `dir`.
    fn contents(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let name = entry.file_name().to_string_lossy().into_owned();
                (name, std::fs::read(entry.path()).unwrap_or_default())
            })
            .collect();
        files.sort();
        files
    }

    /// A built index of an empty project, and the connection of a second
    /// process to it.
    fn index_and_other_connection(root: &Path) -> (Nav, Connection) {
        use crate::{AnalysisProjectMeta, Create, ProjectId, open_store};

        let dir = root.join("p.damsel");
        std::fs::create_dir(&dir).unwrap();
        let meta = AnalysisProjectMeta {
            project_id: ProjectId::new("p"),
            name: "p".to_string(),
            analyzer_version: "test".to_string(),
        };
        let store = open_store(&dir.join("project.db"), Create::New, &meta).unwrap();
        let nav = rebuild(&store).unwrap();
        let other = Connection::open(nav.conn.path().unwrap()).unwrap();
        (nav, other)
    }

    fn key_of_index(conn: &Connection) -> Option<String> {
        conn.query_row("SELECT value FROM nav_meta WHERE key = 'key'", [], |r| {
            r.get(0)
        })
        .optional()
        .unwrap()
    }

    #[test]
    fn invalidating_deletes_the_key_this_connection_read() {
        let root = tempfile::tempdir().unwrap();
        let (nav, other) = index_and_other_connection(root.path());
        assert!(key_of_index(&other).is_some());
        nav.invalidate();
        assert_eq!(key_of_index(&other), None);
    }

    #[test]
    fn invalidating_keeps_a_key_that_another_connection_wrote() {
        let root = tempfile::tempdir().unwrap();
        let (nav, other) = index_and_other_connection(root.path());
        // Another process built the index again meanwhile.
        other
            .execute("UPDATE nav_meta SET value = 'fresh' WHERE key = 'key'", [])
            .unwrap();
        nav.invalidate();
        assert_eq!(key_of_index(&other).as_deref(), Some("fresh"));
        assert!(Path::new(nav.conn.path().unwrap()).exists());
    }

    #[test]
    fn invalidating_keeps_a_rebuild_of_the_same_state() {
        let root = tempfile::tempdir().unwrap();
        let (nav, other) = index_and_other_connection(root.path());
        let key = key_of_index(&other);
        // Another process built the index again from the same project
        // state: the same key, another build.
        other
            .execute(
                "UPDATE nav_meta SET value = 'another build' WHERE key = 'built'",
                [],
            )
            .unwrap();
        nav.invalidate();
        assert_eq!(key_of_index(&other), key, "the fresh build is kept");
    }

    #[test]
    fn invalidating_behind_a_writer_neither_waits_nor_unlinks() {
        let root = tempfile::tempdir().unwrap();
        let (nav, other) = index_and_other_connection(root.path());
        // Another process is rebuilding: it holds the write lock.
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let started = Instant::now();
        nav.invalidate();
        assert!(started.elapsed() < Duration::from_secs(30));
        assert!(Path::new(nav.conn.path().unwrap()).exists());
        other.execute_batch("ROLLBACK").unwrap();
        assert!(key_of_index(&other).is_some(), "the key is not deleted");
    }

    #[test]
    fn only_a_quick_check_that_says_not_ok_is_damage() {
        assert!(!check_found_damage(Ok("ok".to_string())));
        assert!(check_found_damage(Ok("*** in database main ***".to_string())));
        let busy = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            None,
        );
        assert!(!check_found_damage(Err(busy)));
    }

    #[test]
    fn a_build_leaves_name_merging_on() {
        use crate::{AnalysisProjectMeta, Create, ProjectId, open_store};

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("p.damsel");
        std::fs::create_dir(&dir).unwrap();
        let meta = AnalysisProjectMeta {
            project_id: ProjectId::new("p"),
            name: "p".to_string(),
            analyzer_version: "test".to_string(),
        };
        let store = open_store(&dir.join("project.db"), Create::New, &meta).unwrap();
        // The name index merges its segments on later writes (patches) as
        // FTS5 does by default, after a first build and after a rebuild.
        for _ in 0..2 {
            let nav = rebuild(&store).unwrap();
            let automerge: Option<i64> = nav
                .conn
                .query_row(
                    "SELECT v FROM name_fts_config WHERE k = 'automerge'",
                    [],
                    |r| r.get(0),
                )
                .optional()
                .unwrap();
            assert!(matches!(automerge, None | Some(4)), "{automerge:?}");
        }
    }

    #[test]
    fn file_kind_tells_an_index_from_other_files() {
        use crate::{AnalysisProjectMeta, Create, ProjectId, open_store};

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("p.damsel");
        std::fs::create_dir(&dir).unwrap();
        let meta = AnalysisProjectMeta {
            project_id: ProjectId::new("p"),
            name: "p".to_string(),
            analyzer_version: "test".to_string(),
        };
        let store = open_store(&dir.join("project.db"), Create::New, &meta).unwrap();
        drop(rebuild(&store).unwrap());
        drop(store);
        let index = dir.join(NAV_FILE);

        // A real index, and the look leaves the directory as it was.
        let before = contents(&dir);
        assert_eq!(
            before.iter().map(|(name, _)| name).collect::<Vec<_>>(),
            ["nav.db", "project.db"]
        );
        assert_eq!(file_kind(&index), NavFileKind::Index);
        assert!(contents(&dir) == before, "the look changed the directory");

        // The project store is a database, and not an index.
        assert_eq!(file_kind(&dir.join("project.db")), NavFileKind::Other);

        // No bytes; a database without a table.
        let empty = root.path().join("empty.db");
        std::fs::write(&empty, b"").unwrap();
        assert_eq!(file_kind(&empty), NavFileKind::Empty);
        let no_table = root.path().join("no-table.db");
        let conn = Connection::open(&no_table).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        drop(conn);
        assert!(std::fs::metadata(&no_table).unwrap().len() > 0);
        assert_eq!(file_kind(&no_table), NavFileKind::Empty);

        // Other bytes, short and long.
        for bytes in [&b"index"[..], &[0xAA; 8192]] {
            let other = root.path().join("other.db");
            std::fs::write(&other, bytes).unwrap();
            assert_eq!(file_kind(&other), NavFileKind::Other);
        }

        // A `nav_meta` table without the key of a build, or with another.
        for (name, rows) in [
            ("no-key.db", ""),
            (
                "other-key.db",
                "INSERT INTO nav_meta VALUES ('key', 'mine');",
            ),
        ] {
            let path = root.path().join(name);
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!(
                "CREATE TABLE nav_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL); {rows}"
            ))
            .unwrap();
            drop(conn);
            assert_eq!(file_kind(&path), NavFileKind::Other, "{name}");
        }

        // No file, a directory, and a link to a real index.
        assert_eq!(file_kind(&root.path().join("gone.db")), NavFileKind::Other);
        assert_eq!(file_kind(&dir), NavFileKind::Other);
        #[cfg(unix)]
        {
            let link = root.path().join("link.db");
            std::os::unix::fs::symlink(&index, &link).unwrap();
            assert_eq!(file_kind(&link), NavFileKind::Other);
        }
    }

    /// The look at a file reads a bounded amount of it: a key that is far
    /// longer than any key of a build is not one, and the look says so
    /// without reading it.
    #[test]
    fn file_kind_does_not_read_a_huge_key() {
        use crate::{AnalysisProjectMeta, Create, ProjectId, open_store};

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("p.damsel");
        std::fs::create_dir(&dir).unwrap();
        let meta = AnalysisProjectMeta {
            project_id: ProjectId::new("p"),
            name: "p".to_string(),
            analyzer_version: "test".to_string(),
        };
        let store = open_store(&dir.join("project.db"), Create::New, &meta).unwrap();
        drop(rebuild(&store).unwrap());
        drop(store);
        let index = dir.join(NAV_FILE);
        assert_eq!(file_kind(&index), NavFileKind::Index);

        let huge = root.path().join("huge-key.db");
        std::fs::copy(&index, &huge).unwrap();
        let conn = Connection::open(&huge).unwrap();
        conn.execute_batch(
            "UPDATE nav_meta
             SET value = 'nav=' || replace(hex(zeroblob(4500000)), '0', 'a')
             WHERE key = 'key';
             PRAGMA journal_mode = DELETE;",
        )
        .unwrap();
        drop(conn);
        assert!(std::fs::metadata(&huge).unwrap().len() > MAX_KEY_BYTES as u64);
        assert_eq!(file_kind(&huge), NavFileKind::Other);
    }

    /// A database of another program with a `nav_meta` table and a key
    /// that starts with `nav=` is not an index: an index has the tables
    /// of a build too.
    #[test]
    fn file_kind_asks_for_the_tables_of_an_index() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("lookalike.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE nav_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO nav_meta VALUES ('key', 'nav=mine');
             CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT);",
        )
        .unwrap();
        drop(conn);
        assert_eq!(file_kind(&path), NavFileKind::Other);
    }

    /// `swift_names` gives the rows the scan for `$s` gave, kept to those
    /// that start with `$s` or `_$s`, in its order, and reads them by the
    /// index of Swift names, not by a scan of the name table.
    #[test]
    fn swift_names_are_the_scan_rows_read_by_their_own_index() {
        use crate::{AnalysisProjectMeta, Create, ProjectId, open_store};

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("p.damsel");
        std::fs::create_dir(&dir).unwrap();
        let meta = AnalysisProjectMeta {
            project_id: ProjectId::new("p"),
            name: "p".to_string(),
            analyzer_version: "test".to_string(),
        };
        let store = open_store(&dir.join("project.db"), Create::New, &meta).unwrap();
        let nav = rebuild(&store).unwrap();
        let rows: [(i64, &str, Option<i64>, Option<&str>); 12] = [
            (0, "_Z3fooi", Some(1), Some("foo(int)")),
            (0, "$s4main3fooyyF", Some(2), None),
            (1, "$s4main3fooyyF", None, None),
            (0, "_$s4main3baryyF", Some(3), None),
            (2, "_$s4main3bazyyF", None, None),
            (3, "$s4main3sectyyF", None, None),
            (0, "$s", Some(4), None),
            (0, "_$s", Some(5), None),
            (0, "x$s4main3fooyyF", Some(6), None),
            (0, "_Z1a$s", Some(7), None),
            (0, "$S4main3fooyyF", Some(8), None),
            (0, "$s4main3fooyyF", Some(1), None),
        ];
        for (kind, name, addr, display) in rows {
            nav.conn
                .execute(
                    "INSERT INTO nav_name (kind, name, addr, display) VALUES (?1, ?2, ?3, ?4)",
                    rusqlite::params![kind, name, addr, display],
                )
                .unwrap();
        }
        let scan: Vec<NameHit> = nav
            .search_names_raw("$s", None, usize::MAX)
            .unwrap()
            .into_iter()
            .filter(|hit| hit.name.starts_with("$s") || hit.name.starts_with("_$s"))
            .collect();
        assert_eq!(scan.len(), 8);
        assert_eq!(nav.swift_names().unwrap(), scan);

        let plan: Vec<String> = nav
            .conn
            .prepare(&format!("EXPLAIN QUERY PLAN {}", query::swift_names_sql()))
            .unwrap()
            .query_map([], |r| r.get(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            plan.iter()
                .any(|step| step.contains("USING COVERING INDEX nav_name_swift")),
            "{plan:?}"
        );
    }

    #[test]
    fn parses_object_key_addresses() {
        assert_eq!(parse_address("0x1000"), Some(0x1000));
        assert_eq!(parse_address("ffff"), Some(0xffff));
        assert_eq!(parse_address("x8"), None);
        assert_eq!(parse_address("_free"), None);
    }
}
