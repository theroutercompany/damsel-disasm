//! Function listings read row by row: a caller's own test of each name,
//! in address order, stopping at the limit.

use super::{Nav, address_of, key_of};
use crate::store::StoreError;
use std::ops::RangeInclusive;

/// One function of a listing: what [`crate::function_summaries`] gives
/// for it, without the symbol-table name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionRow {
    pub address: u64,
    /// The source that owns the function.
    pub source_id: i64,
    /// The user's rename, else the smallest symbol-table name.
    pub name: Option<String>,
    /// Seed sources, sorted.
    pub seeds: Vec<String>,
}

impl Nav {
    /// The highest function start at or before `address`.
    pub fn function_start_at_or_before(&self, address: u64) -> Result<Option<u64>, StoreError> {
        let start: Option<i64> = self.conn.query_row(
            "SELECT max(addr) FROM nav_function WHERE addr <= ?1",
            [key_of(address)],
            |row| row.get(0),
        )?;
        Ok(start.map(address_of))
    }

    /// The lowest (`last` false) or highest address in `range` where a
    /// `function:` object of any source has a `function_bound` fact,
    /// whatever the fact says. Addresses are the keys read as `{:#x}`
    /// writes them: an address under another spelling is not found, so a
    /// caller asks only where [`Nav::other_spellings`] is false.
    pub fn bound_start_in(
        &self,
        range: RangeInclusive<u64>,
        last: bool,
    ) -> Result<Option<u64>, StoreError> {
        let (from, to) = (*range.start(), *range.end());
        if from > to {
            return Ok(None);
        }
        let start: Option<i64> = self.conn.query_row(
            if last {
                "SELECT max(addr) FROM nav_bound_start WHERE addr BETWEEN ?1 AND ?2"
            } else {
                "SELECT min(addr) FROM nav_bound_start WHERE addr BETWEEN ?1 AND ?2"
            },
            [key_of(from), key_of(to)],
            |row| row.get(0),
        )?;
        Ok(start.map(address_of))
    }

    /// The first `limit` functions that start in `starts` and whose name
    /// `keep` accepts, in address order, then source. `keep` is asked
    /// once per function, in that order, until the limit is reached; an
    /// unnamed function is asked about as `None`.
    pub fn scan_functions(
        &self,
        starts: RangeInclusive<u64>,
        limit: usize,
        mut keep: impl FnMut(Option<&str>) -> bool,
    ) -> Result<Vec<FunctionRow>, StoreError> {
        let mut kept = Vec::new();
        if limit == 0 {
            return Ok(kept);
        }
        let mut statement = self.conn.prepare_cached(
            "SELECT addr, source_id, name, seeds FROM nav_function
             WHERE addr BETWEEN ?1 AND ?2 ORDER BY addr, source_id",
        )?;
        let mut rows = statement.query([key_of(*starts.start()), key_of(*starts.end())])?;
        while let Some(row) = rows.next()? {
            let name = row
                .get_ref(2)?
                .as_str_or_null()
                .map_err(rusqlite::Error::from)?;
            if !keep(name) {
                continue;
            }
            let seeds = row.get_ref(3)?.as_str().map_err(rusqlite::Error::from)?;
            kept.push(FunctionRow {
                address: address_of(row.get(0)?),
                source_id: row.get(1)?,
                name: name.map(str::to_string),
                seeds: super::split_seeds(seeds),
            });
            if kept.len() == limit {
                break;
            }
        }
        Ok(kept)
    }
}
