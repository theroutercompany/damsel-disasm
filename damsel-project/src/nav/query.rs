//! Read queries on an open navigation index. Every listing is paged by a
//! key (`after`), never by an offset, so a page costs the same wherever it
//! is in the list.

use super::{Nav, address_of, key_of};
use crate::annotations::AnnotationKind;
use crate::store::StoreError;
use rusqlite::{OptionalExtension, Row, ToSql, params};

/// The condition of a Swift name row: its name starts with `$s` or `_$s`.
/// The index `nav_name_swift` has this condition, word for word, so that
/// the planner takes it for a query with the same condition.
pub(super) const SWIFT_NAME: &str = "(substr(name, 1, 2) = '$s' OR substr(name, 1, 3) = '_$s')";

/// The statement of [`Nav::swift_names`].
pub(super) fn swift_names_sql() -> String {
    format!(
        "SELECT CASE WHEN name = '$s' THEN 0 WHEN substr(name, 1, 2) = '$s' THEN 1 ELSE 2 END
                AS rank, kind, name, addr, display
         FROM nav_name WHERE {SWIFT_NAME}
         ORDER BY rank, kind, name, addr"
    )
}

/// One function of the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavFunction {
    pub address: u64,
    /// The source that owns the function.
    pub source_id: i64,
    /// The user's rename, else the smallest symbol-table name.
    pub name: Option<String>,
    /// Seed sources, sorted.
    pub seeds: Vec<String>,
    /// The stored `function_bound` payload.
    pub bound: Option<String>,
    /// Bytes covered by the bound.
    pub size: Option<u64>,
    /// Distinct functions with a call to this one.
    pub callers: u64,
    /// Distinct call targets of this function.
    pub callees: u64,
}

/// Position in a function listing ordered by address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FunctionCursor {
    pub address: u64,
    pub source_id: i64,
}

impl NavFunction {
    /// The position of this row, to ask for the page after it.
    pub fn cursor(&self) -> FunctionCursor {
        FunctionCursor {
            address: self.address,
            source_id: self.source_id,
        }
    }
}

/// The order of a function listing. In name order the functions without a
/// name are not listed: the order is that of the name index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionOrder {
    /// By address, then source.
    Address,
    /// By name (bytes of the UTF-8 text), then address, then source.
    Name,
}

/// The place of one row of a function listing: what a page that follows
/// it is asked for by. `name` is the row's name; a name order lists
/// named functions only, so it is set there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionPosition {
    pub cursor: FunctionCursor,
    pub name: Option<String>,
}

/// The target of a cross reference: an address, or a key that is not one
/// (an import name, a register).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XrefTarget {
    Address(u64),
    Key(String),
}

/// One cross reference from an instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavXref {
    pub from: u64,
    /// Reference kind (`call`, `data`, `stub`, ...).
    pub kind: String,
    /// Target object, as the fact payload spells it (`function:0x1000`).
    pub target: String,
    /// Start of the recovered bound that contains `from`.
    pub function: Option<u64>,
    /// Position of this row for the next page.
    pub cursor: XrefCursor,
}

/// Position in a cross-reference listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct XrefCursor {
    pub from: u64,
    pub n: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavString {
    pub address: u64,
    pub encoding: String,
    pub len: u64,
    pub class: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavAnnotation {
    pub object: String,
    pub kind: String,
    pub value: String,
    pub actor: String,
    pub source_id: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NameKind {
    Function,
    Symbol,
    Import,
    Section,
}

impl NameKind {
    fn code(self) -> i64 {
        self as i64
    }

    fn from_code(code: i64) -> Self {
        match code {
            0 => Self::Function,
            1 => Self::Symbol,
            2 => Self::Import,
            _ => Self::Section,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Symbol => "symbol",
            Self::Import => "import",
            Self::Section => "section",
        }
    }
}

/// One name-search result. Results order by `rank`, kind, name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameHit {
    /// 0 the name equals the query, 1 it starts with it, 2 it contains it.
    pub rank: u8,
    pub kind: NameKind,
    pub name: String,
    /// Set for functions.
    pub address: Option<u64>,
    /// A readable form of the name, where the index holds one.
    pub display: Option<String>,
}

/// One row of the name table, as [`Nav::names`] lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameRow {
    /// Position in the list; pass the last one back as `after`.
    pub id: i64,
    pub kind: NameKind,
    pub name: String,
    /// Set for functions.
    pub address: Option<u64>,
    /// A readable form of the name, where the index holds one.
    pub display: Option<String>,
}

/// A row limit as SQLite takes it. A count above `i64::MAX` would wrap
/// to a negative number, which SQLite reads as "no limit" only by
/// accident of the cast.
fn sql_limit(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

const FUNCTION_COLUMNS: &str =
    "f.addr, f.name, f.seeds, f.bound, f.size, f.callers, f.callees, f.source_id";

fn function_row(row: &Row<'_>) -> rusqlite::Result<NavFunction> {
    let seeds: String = row.get(2)?;
    Ok(NavFunction {
        address: address_of(row.get(0)?),
        source_id: row.get(7)?,
        name: row.get(1)?,
        seeds: super::split_seeds(&seeds),
        bound: row.get(3)?,
        size: row.get::<_, Option<i64>>(4)?.map(|size| size as u64),
        callers: row.get::<_, i64>(5)? as u64,
        callees: row.get::<_, i64>(6)? as u64,
    })
}

/// No stored name holds a NUL, and SQLite's text functions stop at one:
/// a query with a NUL matches nothing and is never handed to SQLite.
fn has_nul(text: &str) -> bool {
    text.contains('\0')
}

/// SQL that keeps names containing `?N` (case-sensitive), where `column`
/// is the name and `id` the `nav_name` row. Uses the trigram index when
/// the text has three characters or more; `?M` is then the index query.
fn contains_clause(
    text: &str,
    column: &str,
    id: &str,
    n: usize,
    m: usize,
) -> (String, Option<String>) {
    if text.chars().count() >= 3 {
        (
            format!(
                "{id} IN (SELECT rowid FROM name_fts WHERE name_fts MATCH ?{m}) \
                 AND instr({column}, ?{n}) > 0"
            ),
            Some(format!("\"{}\"", text.replace('"', "\"\""))),
        )
    } else {
        (format!("instr({column}, ?{n}) > 0"), None)
    }
}

/// The page-position term of a cross-reference listing; ?3 and ?4 are
/// always bound.
fn xref_seek(after: bool) -> &'static str {
    if after {
        "(x.src, x.n) > (?3, ?4)"
    } else {
        "?3 IS NULL AND ?4 IS NULL"
    }
}

impl Nav {
    /// Functions in address order (then source): up to `limit` after the
    /// position `after`, optionally only those whose name contains
    /// `name_contains`.
    pub fn functions(
        &self,
        after: Option<FunctionCursor>,
        name_contains: Option<&str>,
        limit: usize,
    ) -> Result<Vec<NavFunction>, StoreError> {
        if name_contains.is_some_and(has_nul) {
            return Ok(Vec::new());
        }
        let addr = after.map(|cursor| key_of(cursor.address));
        let source = after.map(|cursor| cursor.source_id);
        let limit = sql_limit(limit);
        // ?1 and ?2 are always bound; the seek term is left out without a
        // position so the first page is an index seek too.
        let seek = if after.is_some() {
            "(f.addr, f.source_id) > (?1, ?2)"
        } else {
            "?1 IS NULL AND ?2 IS NULL"
        };
        let mut sql = format!("SELECT {FUNCTION_COLUMNS} FROM nav_function f WHERE {seek}");
        let mut values: Vec<&dyn ToSql> = vec![&addr, &source, &limit];
        let fts;
        if let Some(text) = &name_contains {
            let (clause, query) = contains_clause(text, "f.name", "f.name_id", 4, 5);
            sql.push_str(" AND ");
            sql.push_str(&clause);
            values.push(text);
            fts = query;
            if let Some(query) = &fts {
                values.push(query);
            }
        }
        sql.push_str(" ORDER BY f.addr, f.source_id LIMIT ?3");
        let mut statement = self.conn.prepare_cached(&sql)?;
        let rows = statement.query_map(values.as_slice(), function_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Functions in name order (unnamed ones are left out): up to `limit`
    /// after the `(name, position)` of the last row of the page before.
    pub fn functions_by_name(
        &self,
        after: Option<(&str, FunctionCursor)>,
        limit: usize,
    ) -> Result<Vec<NavFunction>, StoreError> {
        let (name, addr, source) = match after {
            Some((name, cursor)) => (
                Some(name),
                Some(key_of(cursor.address)),
                Some(cursor.source_id),
            ),
            None => (None, None, None),
        };
        let seek = if after.is_some() {
            "(f.name, f.addr, f.source_id) > (?1, ?2, ?3)"
        } else {
            "?1 IS NULL AND ?2 IS NULL AND ?3 IS NULL"
        };
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT {FUNCTION_COLUMNS} FROM nav_function f
             WHERE f.name IS NOT NULL AND {seek}
             ORDER BY f.name, f.addr, f.source_id LIMIT ?4"
        ))?;
        let rows =
            statement.query_map(params![name, addr, source, sql_limit(limit)], function_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Functions in name order whose name contains `name_contains` (every
    /// named function when `None`): up to `limit` after the `(name,
    /// position)` of the last row of the page before. The filter is the
    /// one of [`Nav::functions`]: case-sensitive, and an unnamed function
    /// never matches.
    pub fn functions_by_name_containing(
        &self,
        after: Option<(&str, FunctionCursor)>,
        name_contains: Option<&str>,
        limit: usize,
    ) -> Result<Vec<NavFunction>, StoreError> {
        let Some(text) = name_contains else {
            return self.functions_by_name(after, limit);
        };
        if has_nul(text) {
            return Ok(Vec::new());
        }
        let (name, addr, source) = match after {
            Some((name, cursor)) => (
                Some(name),
                Some(key_of(cursor.address)),
                Some(cursor.source_id),
            ),
            None => (None, None, None),
        };
        let seek = if after.is_some() {
            "(f.name, f.addr, f.source_id) > (?1, ?2, ?3)"
        } else {
            "?1 IS NULL AND ?2 IS NULL AND ?3 IS NULL"
        };
        let limit = sql_limit(limit);
        let (clause, query) = contains_clause(text, "f.name", "f.name_id", 5, 6);
        let sql = format!(
            "SELECT {FUNCTION_COLUMNS} FROM nav_function f
             WHERE {seek} AND {clause}
             ORDER BY f.name, f.addr, f.source_id LIMIT ?4"
        );
        let mut values: Vec<&dyn ToSql> = vec![&name, &addr, &source, &limit, &text];
        if let Some(query) = &query {
            values.push(query);
        }
        let mut statement = self.conn.prepare_cached(&sql)?;
        let rows = statement.query_map(values.as_slice(), function_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Number of functions that have a name, optionally only those whose
    /// name contains `name_contains`: the length of a name-order listing.
    pub fn named_function_count(&self, name_contains: Option<&str>) -> Result<u64, StoreError> {
        match name_contains {
            Some(text) => self.function_count(Some(text)),
            None => {
                let count: i64 = self.conn.query_row(
                    "SELECT count(*) FROM nav_function WHERE name IS NOT NULL",
                    [],
                    |r| r.get(0),
                )?;
                Ok(count as u64)
            }
        }
    }

    /// The place of the row at `index` (from 0) of the listing of `order`
    /// and `name_contains`, or `None` when the listing is shorter. The
    /// page that starts after it is the one at `index + 1`, read by key:
    /// a jump to a position without a walk over the pages before. Costs
    /// a scan of the index up to the row, and reads no more than the
    /// columns of the key.
    pub fn function_position(
        &self,
        order: FunctionOrder,
        name_contains: Option<&str>,
        index: u64,
    ) -> Result<Option<FunctionPosition>, StoreError> {
        if name_contains.is_some_and(has_nul) {
            return Ok(None);
        }
        // A position past what SQLite counts is past the end.
        let Ok(skip) = i64::try_from(index) else {
            return Ok(None);
        };
        let mut conditions = Vec::new();
        let mut values: Vec<&dyn ToSql> = vec![&skip];
        let fts;
        if let Some(text) = &name_contains {
            let (clause, query) = contains_clause(text, "f.name", "f.name_id", 2, 3);
            conditions.push(clause);
            values.push(text);
            fts = query;
            if let Some(query) = &fts {
                values.push(query);
            }
        }
        if order == FunctionOrder::Name && name_contains.is_none() {
            conditions.push("f.name IS NOT NULL".to_string());
        }
        let filter = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };
        let order_by = match order {
            FunctionOrder::Address => "f.addr, f.source_id",
            FunctionOrder::Name => "f.name, f.addr, f.source_id",
        };
        let sql = format!(
            "SELECT f.addr, f.source_id, f.name FROM nav_function f
             {filter} ORDER BY {order_by} LIMIT 1 OFFSET ?1"
        );
        let mut statement = self.conn.prepare_cached(&sql)?;
        Ok(statement
            .query_row(values.as_slice(), |row| {
                Ok(FunctionPosition {
                    cursor: FunctionCursor {
                        address: address_of(row.get(0)?),
                        source_id: row.get(1)?,
                    },
                    name: row.get(2)?,
                })
            })
            .optional()?)
    }

    /// Number of functions, optionally only those whose name contains
    /// `name_contains`.
    pub fn function_count(&self, name_contains: Option<&str>) -> Result<u64, StoreError> {
        let count: i64 = match name_contains {
            None => self
                .conn
                .query_row("SELECT count(*) FROM nav_function", [], |r| r.get(0))?,
            Some(text) if has_nul(text) => 0,
            Some(text) => {
                let (clause, query) = contains_clause(text, "f.name", "f.name_id", 1, 2);
                let sql = format!("SELECT count(*) FROM nav_function f WHERE {clause}");
                match query {
                    Some(query) => self
                        .conn
                        .query_row(&sql, params![text, query], |r| r.get(0))?,
                    None => self.conn.query_row(&sql, params![text], |r| r.get(0))?,
                }
            }
        };
        Ok(count as u64)
    }

    /// The function that starts at `address`; of the lowest source when
    /// several sources have one there.
    pub fn function_at(&self, address: u64) -> Result<Option<NavFunction>, StoreError> {
        Ok(self
            .conn
            .prepare_cached(&format!(
                "SELECT {FUNCTION_COLUMNS} FROM nav_function f
                 WHERE f.addr = ?1 ORDER BY f.source_id LIMIT 1"
            ))?
            .query_row([key_of(address)], function_row)
            .optional()?)
    }

    /// The length in bytes of the name of the function that starts at
    /// `address` (the one `function_at` gives), without copying the
    /// name out of the store: `None` when no function starts there or it
    /// has no name. A caller with a budget for names can leave one out
    /// before it is copied.
    ///
    /// This is not a promise that the store does not read the name:
    /// `nav_function` is `WITHOUT ROWID`, so a row is one index record,
    /// and SQLite reads a record that overflows its page whole into a
    /// buffer of its own when it seeks the row (measured with the real
    /// schema: the same with `length(CAST(f.name AS BLOB))`,
    /// `octet_length(f.name)` and a query for the address alone). The
    /// buffer is one name at a time and is freed after the query (issue
    /// #562 is about avoiding it).
    pub fn function_name_len(&self, address: u64) -> Result<Option<u64>, StoreError> {
        let length: Option<Option<i64>> = self
            .conn
            .prepare_cached(
                "SELECT length(CAST(f.name AS BLOB)) FROM nav_function f
                 WHERE f.addr = ?1 ORDER BY f.source_id LIMIT 1",
            )?
            .query_row([key_of(address)], |row| row.get(0))
            .optional()?;
        Ok(length.flatten().map(|length| length as u64))
    }

    /// Start of the innermost recovered bound that contains `address`.
    pub fn function_containing(&self, address: u64) -> Result<Option<u64>, StoreError> {
        let key = key_of(address);
        let mut statement = self.conn.prepare_cached(
            "SELECT start, stop, reach FROM nav_bound WHERE start <= ?1 ORDER BY start DESC",
        )?;
        let mut rows = statement.query([key])?;
        // Walk back over nested bounds until none before can cover it.
        while let Some(row) = rows.next()? {
            if row.get::<_, i64>(2)? <= key {
                break;
            }
            if key < row.get::<_, i64>(1)? {
                return Ok(Some(address_of(row.get(0)?)));
            }
        }
        Ok(None)
    }

    fn kind_id(&self, name: &str) -> Result<Option<i64>, StoreError> {
        Ok(self
            .conn
            .prepare_cached("SELECT id FROM nav_kind WHERE name = ?1")?
            .query_row([name], |r| r.get(0))
            .optional()?)
    }

    fn xref_rows(&self, filter: &str, values: &[&dyn ToSql]) -> Result<Vec<NavXref>, StoreError> {
        let sql = format!(
            "SELECT x.src, x.n, k.name, t.name, x.dst, x.dst_obj, x.func
             FROM nav_xref x JOIN nav_kind k ON k.id = x.kind JOIN nav_kind t ON t.id = x.tkind
             WHERE {filter}"
        );
        let mut statement = self.conn.prepare_cached(&sql)?;
        let rows = statement.query_map(values, |row| {
            let from = address_of(row.get(0)?);
            let n: i64 = row.get(1)?;
            let tkind: String = row.get(3)?;
            let key = match (
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<i64>>(4)?,
            ) {
                (Some(key), _) => key,
                (None, Some(dst)) => format!("{:#x}", address_of(dst)),
                (None, None) => String::new(),
            };
            Ok(NavXref {
                from,
                kind: row.get(2)?,
                target: if tkind.is_empty() {
                    key
                } else {
                    format!("{tkind}:{key}")
                },
                function: row.get::<_, Option<i64>>(6)?.map(address_of),
                cursor: XrefCursor { from, n: n as u32 },
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// References to `target`, ordered by instruction: up to `limit`
    /// after `after`, optionally of one `kind`. An address matches every
    /// target object at that address (function, data, stub).
    pub fn xrefs_to(
        &self,
        target: &XrefTarget,
        kind: Option<&str>,
        after: Option<XrefCursor>,
        limit: usize,
    ) -> Result<Vec<NavXref>, StoreError> {
        let kind = match kind {
            Some(name) => match self.kind_id(name)? {
                Some(id) => Some(id),
                None => return Ok(Vec::new()),
            },
            None => None,
        };
        let (src, n) = after.map_or((None, None), |c| {
            (Some(key_of(c.from)), Some(i64::from(c.n)))
        });
        let limit = sql_limit(limit);
        let tail = format!(
            "AND (?2 IS NULL OR x.kind = ?2) AND {} ORDER BY x.src, x.n LIMIT ?5",
            xref_seek(after.is_some())
        );
        match target {
            XrefTarget::Address(address) => self.xref_rows(
                &format!("x.dst = ?1 {tail}"),
                &[&key_of(*address), &kind, &src, &n, &limit],
            ),
            XrefTarget::Key(key) => self.xref_rows(
                &format!("x.dst_obj = ?1 {tail}"),
                &[key, &kind, &src, &n, &limit],
            ),
        }
    }

    /// Number of references to `target`, optionally of one `kind`.
    pub fn xrefs_to_count(
        &self,
        target: &XrefTarget,
        kind: Option<&str>,
    ) -> Result<u64, StoreError> {
        let kind = match kind {
            Some(name) => match self.kind_id(name)? {
                Some(id) => Some(id),
                None => return Ok(0),
            },
            None => None,
        };
        let count: i64 = match target {
            XrefTarget::Address(address) => self.conn.query_row(
                "SELECT count(*) FROM nav_xref x WHERE x.dst = ?1 AND (?2 IS NULL OR x.kind = ?2)",
                params![key_of(*address), kind],
                |r| r.get(0),
            )?,
            XrefTarget::Key(key) => self.conn.query_row(
                "SELECT count(*) FROM nav_xref x
                 WHERE x.dst_obj = ?1 AND (?2 IS NULL OR x.kind = ?2)",
                params![key, kind],
                |r| r.get(0),
            )?,
        };
        Ok(count as u64)
    }

    /// References from the instructions in `start..=end`, ordered by
    /// instruction: up to `limit` after `after`.
    pub fn xrefs_from(
        &self,
        start: u64,
        end: u64,
        after: Option<XrefCursor>,
        limit: usize,
    ) -> Result<Vec<NavXref>, StoreError> {
        let (src, n) = after.map_or((None, None), |c| {
            (Some(key_of(c.from)), Some(i64::from(c.n)))
        });
        self.xref_rows(
            &format!(
                "x.src >= ?1 AND x.src <= ?2 AND {} ORDER BY x.src, x.n LIMIT ?5",
                xref_seek(after.is_some())
            ),
            &[&key_of(start), &key_of(end), &src, &n, &sql_limit(limit)],
        )
    }

    /// Starts of the functions with a call to `function`, in address order.
    pub fn callers(&self, function: u64) -> Result<Vec<u64>, StoreError> {
        let (Some(call), Some(target)) = (self.kind_id("call")?, self.kind_id("function")?) else {
            return Ok(Vec::new());
        };
        let mut statement = self.conn.prepare_cached(
            "SELECT DISTINCT func FROM nav_xref
             WHERE dst = ?1 AND kind = ?2 AND tkind = ?3 AND func IS NOT NULL ORDER BY func",
        )?;
        let rows = statement.query_map(params![key_of(function), call, target], |r| {
            r.get::<_, i64>(0).map(address_of)
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Call targets of the function whose bound starts at `function`, in
    /// address order.
    pub fn callees(&self, function: u64) -> Result<Vec<u64>, StoreError> {
        let (Some(call), Some(target)) = (self.kind_id("call")?, self.kind_id("function")?) else {
            return Ok(Vec::new());
        };
        let start = key_of(function);
        let stop: Option<i64> = self
            .conn
            .query_row(
                "SELECT stop FROM nav_bound WHERE start = ?1",
                [start],
                |r| r.get(0),
            )
            .optional()?;
        let Some(stop) = stop else {
            return Ok(Vec::new());
        };
        let mut statement = self.conn.prepare_cached(
            "SELECT DISTINCT dst FROM nav_xref
             WHERE src >= ?1 AND src < ?2 AND func = ?1 AND kind = ?3 AND tkind = ?4
               AND dst IS NOT NULL ORDER BY dst",
        )?;
        let rows = statement.query_map(params![start, stop, call, target], |r| {
            r.get::<_, i64>(0).map(address_of)
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Strings in address order: up to `limit` after address `after`,
    /// optionally of one class.
    pub fn strings(
        &self,
        after: Option<u64>,
        class: Option<&str>,
        limit: usize,
    ) -> Result<Vec<NavString>, StoreError> {
        // Two statements: with `?1 IS NULL OR addr > ?1` the planner
        // walks from the first row on every page.
        let mut statement = self.conn.prepare_cached(match after {
            None => {
                "SELECT addr, encoding, len, class FROM nav_string
                 WHERE ?1 IS NULL AND (?2 IS NULL OR class = ?2)
                 ORDER BY addr LIMIT ?3"
            }
            Some(_) => {
                "SELECT addr, encoding, len, class FROM nav_string
                 WHERE addr > ?1 AND (?2 IS NULL OR class = ?2)
                 ORDER BY addr LIMIT ?3"
            }
        })?;
        let rows =
            statement.query_map(params![after.map(key_of), class, sql_limit(limit)], |r| {
                Ok(NavString {
                    address: address_of(r.get(0)?),
                    encoding: r.get(1)?,
                    len: r.get::<_, i64>(2)? as u64,
                    class: r.get(3)?,
                })
            })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Number of strings, optionally of one class.
    pub fn string_count(&self, class: Option<&str>) -> Result<u64, StoreError> {
        let count: i64 = self.conn.query_row(
            "SELECT count(*) FROM nav_string WHERE (?1 IS NULL OR class = ?1)",
            params![class],
            |r| r.get(0),
        )?;
        Ok(count as u64)
    }

    /// The addresses, ascending and each once, of the functions that a
    /// rename annotation names by an object key of the usual spelling.
    /// Reads the rename rows of function objects only, by a range of the
    /// primary key of the annotation table.
    pub fn renamed_function_addresses(&self) -> Result<Vec<u64>, StoreError> {
        let mut statement = self.conn.prepare_cached(
            "SELECT DISTINCT object FROM nav_annotation
             WHERE object >= 'function:' AND object < 'function;' AND kind = ?1",
        )?;
        let rows =
            statement.query_map([AnnotationKind::Rename.as_str()], |r| r.get::<_, String>(0))?;
        let mut addresses = std::collections::BTreeSet::new();
        for object in rows {
            if let Some(address) = object?
                .strip_prefix("function:")
                .and_then(super::parse_address)
            {
                addresses.insert(address);
            }
        }
        Ok(addresses.into_iter().collect())
    }

    /// True when the index holds a user annotation of `kind`.
    pub fn has_annotation_of_kind(&self, kind: AnnotationKind) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM nav_annotation WHERE kind = ?1)",
            [kind.as_str()],
            |row| row.get(0),
        )?)
    }

    /// Every user annotation, ordered by object, kind, value.
    pub fn annotations(&self) -> Result<Vec<NavAnnotation>, StoreError> {
        let mut statement = self.conn.prepare_cached(
            "SELECT object, kind, value, actor, source_id FROM nav_annotation
             ORDER BY object, kind, value, actor, source_id",
        )?;
        let rows = statement.query_map([], |r| {
            Ok(NavAnnotation {
                object: r.get(0)?,
                kind: r.get(1)?,
                value: r.get(2)?,
                actor: r.get(3)?,
                source_id: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Every searchable name in id order: up to `limit` after id `after`,
    /// optionally of one kind. Ids are positions under one
    /// [`Nav::state_key`] only: a rename changes a function's row in
    /// place, names a row for a function that had none, or removes one,
    /// and a rebuild numbers every row again. Each of those changes the
    /// state key.
    pub fn names(
        &self,
        kind: Option<NameKind>,
        after: Option<i64>,
        limit: usize,
    ) -> Result<Vec<NameRow>, StoreError> {
        let mut statement = self.conn.prepare_cached(
            "SELECT id, kind, name, addr, display FROM nav_name
             WHERE id > ?1 AND (?2 IS NULL OR kind = ?2)
             ORDER BY id LIMIT ?3",
        )?;
        let rows = statement.query_map(
            params![
                after.unwrap_or(i64::MIN),
                kind.map(NameKind::code),
                sql_limit(limit)
            ],
            |r| {
                Ok(NameRow {
                    id: r.get(0)?,
                    kind: NameKind::from_code(r.get(1)?),
                    name: r.get(2)?,
                    address: r.get::<_, Option<i64>>(3)?.map(address_of),
                    display: r.get(4)?,
                })
            },
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Names whose raw text or readable form contains `query`
    /// (case-sensitive), best first: equal, then prefix, then substring,
    /// by the better of the two texts; then by kind and name. Up to
    /// `limit`, optionally of one kind. In an index without readable
    /// names this is [`Nav::search_names_raw`].
    pub fn search_names(
        &self,
        query: &str,
        kind: Option<NameKind>,
        limit: usize,
    ) -> Result<Vec<NameHit>, StoreError> {
        self.search(query, kind, limit, true)
    }

    /// Names whose raw text contains `query` (case-sensitive), ranked
    /// and ordered as [`Nav::search_names`] does, by the raw text alone.
    pub fn search_names_raw(
        &self,
        query: &str,
        kind: Option<NameKind>,
        limit: usize,
    ) -> Result<Vec<NameHit>, StoreError> {
        self.search(query, kind, limit, false)
    }

    /// Every name that starts with `$s` or `_$s` (a Swift name), of every
    /// kind, ranked against `$s` and ordered as
    /// [`Nav::search_names_raw`]`("$s", None, ..)` orders them. Reads these
    /// rows only, by their own index, so the cost follows the number of
    /// Swift names and not of all names. An index built before that index
    /// gives the same rows from a scan of the table.
    pub fn swift_names(&self) -> Result<Vec<NameHit>, StoreError> {
        let mut statement = self.conn.prepare_cached(&swift_names_sql())?;
        let rows = statement.query_map([], |r| {
            Ok(NameHit {
                rank: r.get::<_, i64>(0)? as u8,
                kind: NameKind::from_code(r.get(1)?),
                name: r.get(2)?,
                address: r.get::<_, Option<i64>>(3)?.map(address_of),
                display: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn search(
        &self,
        query: &str,
        kind: Option<NameKind>,
        limit: usize,
        display: bool,
    ) -> Result<Vec<NameHit>, StoreError> {
        if query.is_empty() || has_nul(query) {
            return Ok(Vec::new());
        }
        // The trigram index covers both texts; the `instr` terms decide.
        let fts =
            (query.chars().count() >= 3).then(|| format!("\"{}\"", query.replace('"', "\"\"")));
        let candidates = if fts.is_some() {
            "n.id IN (SELECT rowid FROM name_fts WHERE name_fts MATCH ?4) AND "
        } else {
            ""
        };
        let (equal, prefix, contains) = if display {
            (
                "n.name = ?1 OR n.display = ?1",
                "substr(n.name, 1, length(?1)) = ?1 OR substr(n.display, 1, length(?1)) = ?1",
                "(instr(n.name, ?1) > 0 OR instr(n.display, ?1) > 0)",
            )
        } else {
            (
                "n.name = ?1",
                "substr(n.name, 1, length(?1)) = ?1",
                "instr(n.name, ?1) > 0",
            )
        };
        let sql = format!(
            "SELECT CASE WHEN {equal} THEN 0 WHEN {prefix} THEN 1 ELSE 2 END AS rank,
                    n.kind, n.name, n.addr, n.display
             FROM nav_name n
             WHERE {candidates}{contains} AND (?2 IS NULL OR n.kind = ?2)
             ORDER BY rank, n.kind, n.name, n.addr LIMIT ?3"
        );
        let kind = kind.map(NameKind::code);
        let limit = sql_limit(limit);
        let mut values: Vec<&dyn ToSql> = vec![&query, &kind, &limit];
        if let Some(fts) = &fts {
            values.push(fts);
        }
        let mut statement = self.conn.prepare_cached(&sql)?;
        let rows = statement.query_map(values.as_slice(), |r| {
            Ok(NameHit {
                rank: r.get::<_, i64>(0)? as u8,
                kind: NameKind::from_code(r.get(1)?),
                name: r.get(2)?,
                address: r.get::<_, Option<i64>>(3)?.map(address_of),
                display: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

impl Nav {
    /// The function that starts last at or before `address`; of the
    /// lowest source when several sources have one there.
    pub fn function_at_or_before(&self, address: u64) -> Result<Option<NavFunction>, StoreError> {
        // One seek on the primary key; the row comes from `function_at`.
        let start: Option<i64> = self
            .conn
            .prepare_cached("SELECT max(addr) FROM nav_function WHERE addr <= ?1")?
            .query_row([key_of(address)], |r| r.get(0))?;
        match start {
            Some(start) => self.function_at(address_of(start)),
            None => Ok(None),
        }
    }

    /// The string that starts last at or before `address`. The caller
    /// decides whether its length reaches `address`.
    pub fn string_at_or_before(&self, address: u64) -> Result<Option<NavString>, StoreError> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT addr, encoding, len, class FROM nav_string
                 WHERE addr <= ?1 ORDER BY addr DESC LIMIT 1",
            )?
            .query_row([key_of(address)], |r| {
                Ok(NavString {
                    address: address_of(r.get(0)?),
                    encoding: r.get(1)?,
                    len: r.get::<_, i64>(2)? as u64,
                    class: r.get(3)?,
                })
            })
            .optional()?)
    }
}

/// The most pieces one suggestion probe looks up.
pub const MAX_PROBES: usize = 24;
/// The longest piece of a query that is looked up in the trigram table, in
/// characters. A phrase costs a lookup per trigram in it, and in a project
/// whose names share a long start every one of them names every row, so
/// the cost of a long phrase is large where its answer is not.
const MAX_PIECE: usize = 12;
/// The most rows one piece is asked for. A piece that names more rows is
/// common in the project: its rows are not the near names, and reading
/// them is the cost of a miss.
pub const MAX_PIECE_ROWS: usize = 512;
/// The most matches of the trigram table one piece is asked for, of any
/// kind, in row order (the rows of functions come first). A piece that names
/// more is common in the project; names of the kind asked for that come
/// after that many matches of other kinds are not seen. A piece is also
/// run only if one of its trigrams names at most this many rows. The rows
/// of a trigram are counted in the whole table (the `name` and the
/// `display` column), so the limit of the count bounds the rows the table
/// visits, whatever column they match in. A count over both columns is at
/// least the count in `name`, so "at most this many" still bounds the
/// phrase probe in `name`. What stays in step with the project is the
/// rows of a rare trigram, and the work of a probe is then the matches it
/// is asked for and the rows of its rarest trigram.
pub const MAX_PIECE_MATCHES: usize = 2048;
/// The longest query that is looked up whole.
const MAX_WHOLE: usize = 8;

impl Nav {
    /// Names of `kind` that contain a piece of `query`, for a "did you
    /// mean" pass: at most `budget` rows are read, through the trigram
    /// table (which folds case), not in row order. The caller compares
    /// each name with the query; this only decides which names it sees.
    ///
    /// A piece is at most [`MAX_PIECE`] characters. For a query of up to
    /// that many characters the pieces are the whole query (up to 8
    /// characters), then its suffixes, of every other length, longest
    /// first, and for kinds other than functions (which the caller
    /// probes by prefix) its prefixes; for a longer query they are
    /// windows of that length from the end of the query towards its
    /// start, then the first window. A probe reads at most
    /// [`MAX_PIECE_ROWS`] rows, so that a piece that is common in the
    /// project (it names every row) cannot use the budget.
    ///
    /// A typo leaves the pieces on both sides of it intact, so names with
    /// a typo are found when an intact piece is rare enough. What can be
    /// missed, and is: a name whose differences from the query are
    /// spread so that no piece of the query is intact in it (two typos in
    /// the middle of a short query; many in a long one); a name whose
    /// intact pieces are all common (name more rows than that, which are
    /// read in row order); a name of the kind that follows
    /// [`MAX_PIECE_MATCHES`] matches of a piece, of any kind; a name
    /// reached only by pieces whose trigrams all name more rows than that
    /// (such a piece is not looked up); a query of 1
    /// or 2 characters, which the trigram table cannot answer and which
    /// finds nothing here (the caller probes by prefix, so names that
    /// start with it are seen, and names that merely are short or
    /// contain it are not). A piece of fewer than 3 characters is never
    /// looked up.
    pub fn names_containing_pieces(
        &self,
        query: &str,
        kind: NameKind,
        budget: usize,
    ) -> Result<Vec<String>, StoreError> {
        if budget == 0 || query.is_empty() || has_nul(query) {
            return Ok(Vec::new());
        }
        let chars: Vec<char> = query.chars().collect();
        let n = chars.len();
        let piece = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
        let mut left = budget;
        let mut names: Vec<String> = Vec::new();
        let mut seen: std::collections::HashSet<String> = Default::default();
        let mut take = |rows: Vec<String>, left: &mut usize| {
            *left = left.saturating_sub(rows.len());
            for row in rows {
                if seen.insert(row.clone()) {
                    names.push(row);
                }
            }
        };
        let mut pieces: Vec<String> = Vec::new();
        if n < 3 {
            // Nothing to look up: see above.
        } else if n <= MAX_PIECE {
            // The whole query is the dearest probe, and what it finds
            // that the suffixes do not is a name that contains it.
            if n <= MAX_WHOLE {
                pieces.push(piece(0, n));
            }
            pieces.extend((1..=n - 3).step_by(2).map(|from| piece(from, n)));
            if kind != NameKind::Function {
                pieces.extend((3..n).rev().step_by(2).map(|to| piece(0, to)));
            }
        } else {
            let mut end = n;
            while end >= MAX_PIECE && pieces.len() < MAX_PROBES {
                pieces.push(piece(end - MAX_PIECE, end));
                end -= 4;
            }
            pieces.push(piece(0, MAX_PIECE));
        }
        let mut tried: std::collections::HashSet<String> = Default::default();
        // Rows each trigram names, up to the limit, for this pass.
        let mut named: std::collections::HashMap<String, usize> = Default::default();
        for text in pieces {
            if left == 0 {
                break;
            }
            if !tried.insert(text.clone()) {
                continue;
            }
            if !self.piece_is_selective(&text, &mut named)? {
                continue;
            }
            let cap = left.min(MAX_PIECE_ROWS);
            let rows = self.name_phrase(&text, kind, cap)?;
            take(rows, &mut left);
        }
        Ok(names)
    }

    /// Whether a piece can be looked up for a cost that is bounded: at
    /// least one of its trigrams names at most [`MAX_PIECE_MATCHES`] rows
    /// (in either column of the table), and none names no row (then no
    /// name contains the piece, as a name that does has every trigram of
    /// it, and the count is at least the count in `name`). The
    /// trigram table finds the matches of a phrase from its rarest
    /// trigram only when it has one; when every trigram of the piece is
    /// common and the piece itself is not, it examines every row that has
    /// them all, and the limit on matches does not bound that. `named`
    /// keeps what each trigram was asked, by its lower-case form.
    fn piece_is_selective(
        &self,
        text: &str,
        named: &mut std::collections::HashMap<String, usize>,
    ) -> Result<bool, StoreError> {
        let chars: Vec<char> = text.chars().collect();
        let mut selective = false;
        for window in chars.windows(3) {
            let trigram: String = window.iter().collect();
            let rows = match named.get(&trigram.to_lowercase()) {
                Some(rows) => *rows,
                None => {
                    let rows = self.rows_named_up_to(&trigram, MAX_PIECE_MATCHES + 1)?;
                    named.insert(trigram.to_lowercase(), rows);
                    rows
                }
            };
            if rows == 0 {
                return Ok(false);
            }
            selective |= rows <= MAX_PIECE_MATCHES;
        }
        Ok(selective)
    }

    /// How many rows contain `trigram` in `name` or in `display`, counted
    /// up to `limit`. The column is not named in the match, on purpose: a
    /// trigram that is only in `display` (a readable form of a mangled
    /// name) would else be visited in every row that has it and dropped by
    /// column, and the limit would never be reached. The result is at
    /// least the count in `name`: 0 means no name has the trigram, and a
    /// count below `limit` means no more names than that have it. A
    /// trigram that few names but many readable forms have counts as common
    /// and a piece made of such trigrams is not run: a miss, as for the
    /// other common pieces.
    fn rows_named_up_to(&self, trigram: &str, limit: usize) -> Result<usize, StoreError> {
        let query = format!("\"{}\"", trigram.replace('"', "\"\""));
        let mut statement = self.conn.prepare_cached(
            "SELECT count(*) FROM
               (SELECT rowid FROM name_fts WHERE name_fts MATCH ?1 LIMIT ?2)",
        )?;
        let rows: i64 = statement.query_row(params![query, sql_limit(limit)], |r| r.get(0))?;
        Ok(usize::try_from(rows).unwrap_or(0))
    }

    /// Up to `limit` function names that start with `prefix`.
    pub fn function_names_with_prefix(
        &self,
        prefix: &str,
        limit: usize,
    ) -> Result<Vec<String>, StoreError> {
        let mut upper = prefix.to_string();
        upper.push('\u{10FFFF}');
        let mut statement = self.conn.prepare_cached(
            "SELECT name FROM nav_function
             WHERE name IS NOT NULL AND name >= ?1 AND name < ?2 LIMIT ?3",
        )?;
        let rows = statement.query_map(params![prefix, upper, sql_limit(limit)], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
    /// Up to `limit` names of `kind` that contain `text` (3 characters or
    /// more), in the trigram table.
    fn name_phrase(
        &self,
        text: &str,
        kind: NameKind,
        limit: usize,
    ) -> Result<Vec<String>, StoreError> {
        let query = format!("name : \"{}\"", text.replace('"', "\"\""));
        // The inner `LIMIT` bounds the matches the table is asked for,
        // whatever their kind; the outer one the names of `kind` among
        // them. Without it a piece that names every function and no
        // import would be walked to its end for the imports.
        let mut statement = self.conn.prepare_cached(
            "SELECT n.name FROM
               (SELECT rowid AS id FROM name_fts WHERE name_fts MATCH ?1 LIMIT ?4) m
             JOIN nav_name n ON n.id = m.id
             WHERE n.kind = ?2 LIMIT ?3",
        )?;
        let rows = statement.query_map(
            params![
                query,
                kind.code(),
                sql_limit(limit),
                sql_limit(MAX_PIECE_MATCHES)
            ],
            |r| r.get(0),
        )?;
        let names = rows.collect::<Result<_, _>>()?;
        count_probe_steps(&statement);
        Ok(names)
    }
}

#[cfg(debug_assertions)]
thread_local! {
    static PROBE_STEPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PHRASE_RUNS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Adds the virtual machine steps `statement` took to this thread's count.
/// Debug builds only, for the tests that bound the work of a suggestion
/// pass; the count is not part of any output.
#[cfg(debug_assertions)]
fn count_probe_steps(statement: &rusqlite::Statement<'_>) {
    let steps = statement.reset_status(rusqlite::StatementStatus::VmStep);
    PROBE_STEPS.with(|total| total.set(total.get() + u64::try_from(steps).unwrap_or(0)));
    PHRASE_RUNS.with(|total| total.set(total.get() + 1));
}

#[cfg(not(debug_assertions))]
fn count_probe_steps(_statement: &rusqlite::Statement<'_>) {}

/// The steps the name probes of this thread took since the last call, and
/// the count back to zero. Debug builds only.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn take_probe_steps() -> u64 {
    PROBE_STEPS.with(|total| total.replace(0))
}

/// The trigram-table phrase statements the name probes of this thread ran
/// since the last call, and the count back to zero. Debug builds only. The
/// steps do not see the rows the trigram table examines inside one
/// statement, so a test that a piece is not run at all counts statements.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn take_phrase_runs() -> u64 {
    PHRASE_RUNS.with(|total| total.replace(0))
}
