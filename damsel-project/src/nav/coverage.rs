//! Reads on the navigation index for an overview of an address range: the
//! function starts in it, and the strings and the reference targets of
//! it counted per bucket of equal width, in SQL, without reading the rows.

use super::{Nav, address_of, key_of};
use crate::store::StoreError;
use rusqlite::params;

/// The widest range a query below reads: addresses are stored as
/// `address xor 2^63` in an i64, and the offset of a row from the start
/// of the range must not overflow it.
const MAX_SPAN: u64 = i64::MAX as u64;

/// `start..end` as the index keys it, `end` cut so that the range is no
/// wider than [`MAX_SPAN`]; `None` for an empty range.
fn key_range(start: u64, end: u64) -> Option<(i64, i64)> {
    if end <= start {
        return None;
    }
    let end = end.min(start.saturating_add(MAX_SPAN));
    Some((key_of(start), key_of(end)))
}

impl Nav {
    /// The functions that start in `start..end`, in address order: each
    /// with the end of its recovered bound, `None` for a function that
    /// has none. A function is one that a source seeded or that has a
    /// bound; of several bounds for one start the widest counts. A range
    /// wider than 2^63 - 1 bytes is cut to that width.
    pub fn function_starts_in(
        &self,
        start: u64,
        end: u64,
    ) -> Result<Vec<(u64, Option<u64>)>, StoreError> {
        let Some((from, to)) = key_range(start, end) else {
            return Ok(Vec::new());
        };
        let mut statement = self.conn.prepare_cached(
            "SELECT s.a, b.stop
             FROM (SELECT addr AS a FROM nav_function WHERE addr >= ?1 AND addr < ?2
                   UNION
                   SELECT start FROM nav_bound WHERE start >= ?1 AND start < ?2) s
             LEFT JOIN nav_bound b ON b.start = s.a
             ORDER BY s.a",
        )?;
        let rows = statement.query_map(params![from, to], |row| {
            Ok((
                address_of(row.get(0)?),
                row.get::<_, Option<i64>>(1)?.map(address_of),
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The strings in `start..end` counted per bucket: `buckets` counts
    /// of the addresses that fall in `start + k * bucket_bytes` up to the
    /// next bucket, the last bucket reaching to `end` and no further.
    /// Rows past the last bucket are not counted. Empty without buckets or
    /// bucket width; a range wider than 2^63 - 1 bytes is cut to that
    /// width.
    pub fn string_buckets(
        &self,
        start: u64,
        end: u64,
        bucket_bytes: u64,
        buckets: usize,
    ) -> Result<Vec<u64>, StoreError> {
        self.bucket_counts(
            "SELECT (addr - ?1) / ?3, count(*) FROM nav_string
             WHERE addr >= ?1 AND addr < ?2 GROUP BY 1",
            start,
            end,
            bucket_bytes,
            buckets,
        )
    }

    /// The distinct addresses in `start..end` that a reference points at,
    /// counted per bucket as [`Nav::string_buckets`] counts strings. A
    /// target that is not an address (an import, a register) is in no
    /// bucket; an address that many instructions point at counts once.
    pub fn xref_target_buckets(
        &self,
        start: u64,
        end: u64,
        bucket_bytes: u64,
        buckets: usize,
    ) -> Result<Vec<u64>, StoreError> {
        self.bucket_counts(
            "SELECT (dst - ?1) / ?3, count(DISTINCT dst) FROM nav_xref
             WHERE dst >= ?1 AND dst < ?2 GROUP BY 1",
            start,
            end,
            bucket_bytes,
            buckets,
        )
    }

    /// Run a statement over the keys `?1..?2` that answers
    /// `(bucket, count)` rows with `?3` the bucket width, into a count
    /// per bucket.
    fn bucket_counts(
        &self,
        sql: &str,
        start: u64,
        end: u64,
        bucket_bytes: u64,
        buckets: usize,
    ) -> Result<Vec<u64>, StoreError> {
        let mut counts = vec![0u64; buckets];
        let Some((from, to)) = key_range(start, end).filter(|_| buckets > 0 && bucket_bytes > 0)
        else {
            return Ok(counts);
        };
        let width = i64::try_from(bucket_bytes).unwrap_or(i64::MAX);
        let mut statement = self.conn.prepare_cached(sql)?;
        let rows = statement.query_map(params![from, to, width], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (bucket, count) = row?;
            if let Some(slot) = usize::try_from(bucket)
                .ok()
                .and_then(|bucket| counts.get_mut(bucket))
            {
                *slot += count as u64;
            }
        }
        Ok(counts)
    }
}
