//! The numbers behind the coverage route (`project_coverage` in `ui.rs`):
//! for a section of the image cut into buckets of equal width, what the
//! analysis found in each bucket.
//!
//! The rows come from the navigation index when one matches the project
//! and from the facts otherwise, and both give the same numbers
//! ([`Rows`]); the geometry of the buckets and the extent of the functions
//! are computed here, once, for both.

use damsel_project::StoreError;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;

/// Buckets a request that names no `buckets` gets.
pub(super) const DEFAULT_BUCKETS: u64 = 256;
/// The most buckets a request may ask for.
pub(super) const MAX_BUCKETS: u64 = 4096;

/// Stretches of addresses as `(start, end)` pairs.
type Spans = Vec<(u64, u64)>;

/// What the analysis found in a stretch of addresses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Counts {
    /// Functions that start in the stretch.
    pub functions: u64,
    /// Bytes of the stretch that functions cover; each byte once.
    pub function_bytes: u64,
    /// The part of `function_bytes` that is an estimate: bytes that the
    /// function is taken to run on to, which no stored bound and no
    /// symbol size says it covers.
    pub estimated_bytes: u64,
    /// Distinct addresses in the stretch that a reference points at.
    pub xref_targets: u64,
    /// Strings that start in the stretch.
    pub strings: u64,
}

impl Counts {
    /// The counts of `range` as an answer entry: its `0x` bounds, the
    /// counts, and the section's `name` where there is one.
    pub fn entry(&self, name: Option<&str>, range: &Range<u64>) -> serde_json::Value {
        let mut entry = serde_json::json!({
            "start": format!("{:#x}", range.start),
            "end": format!("{:#x}", range.end),
            "functions": self.functions,
            "function_bytes": self.function_bytes,
            "estimated_bytes": self.estimated_bytes,
            "xref_targets": self.xref_targets,
            "strings": self.strings,
        });
        if let (Some(name), Some(object)) = (name, entry.as_object_mut()) {
            object.insert("name".into(), name.into());
        }
        entry
    }

    fn add(&mut self, other: &Counts) {
        self.functions += other.functions;
        self.function_bytes += other.function_bytes;
        self.estimated_bytes += other.estimated_bytes;
        self.xref_targets += other.xref_targets;
        self.strings += other.strings;
    }
}

/// A section cut into buckets.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Tally {
    /// The width of every bucket but the last, which may be shorter. 0
    /// for a section with no bytes, which has no buckets.
    pub bucket_bytes: u64,
    /// The buckets in address order, each with its address range.
    pub buckets: Vec<(Range<u64>, Counts)>,
}

impl Tally {
    /// The counts of the whole section: the sum of its buckets.
    pub fn totals(&self) -> Counts {
        let mut totals = Counts::default();
        for (_, counts) in &self.buckets {
            totals.add(counts);
        }
        totals
    }
}

/// The rows of a project that the numbers are counted from. The index and
/// the facts implement it, and the answers must not differ.
pub(super) trait Rows {
    /// The functions that start in `range`, in address order, each with
    /// the end of its widest stored bound if it has one. A function is
    /// the address of a function seed or the start of a stored bound.
    fn starts(&self, range: &Range<u64>) -> Result<Vec<(u64, Option<u64>)>, StoreError>;
    /// The strings in `range` per bucket (`buckets` of `bucket_bytes`).
    fn strings(
        &self,
        range: &Range<u64>,
        bucket_bytes: u64,
        buckets: usize,
    ) -> Result<Vec<u64>, StoreError>;
    /// The distinct address targets of references in `range` per bucket.
    fn targets(
        &self,
        range: &Range<u64>,
        bucket_bytes: u64,
        buckets: usize,
    ) -> Result<Vec<u64>, StoreError>;
}

impl Rows for damsel_project::nav::Nav {
    fn starts(&self, range: &Range<u64>) -> Result<Vec<(u64, Option<u64>)>, StoreError> {
        self.function_starts_in(range.start, range.end)
    }

    fn strings(
        &self,
        range: &Range<u64>,
        bucket_bytes: u64,
        buckets: usize,
    ) -> Result<Vec<u64>, StoreError> {
        self.string_buckets(range.start, range.end, bucket_bytes, buckets)
    }

    fn targets(
        &self,
        range: &Range<u64>,
        bucket_bytes: u64,
        buckets: usize,
    ) -> Result<Vec<u64>, StoreError> {
        self.xref_target_buckets(range.start, range.end, bucket_bytes, buckets)
    }
}

/// An address as the index reads one from a fact's object key: `0x` and
/// hex digits, the prefix optional.
fn parse_address(text: &str) -> Option<u64> {
    u64::from_str_radix(text.strip_prefix("0x").unwrap_or(text), 16).ok()
}

/// The rows read from the facts, as the navigation index builds them.
pub(super) struct FactRows {
    /// Every function start, with the end of its widest bound.
    starts: BTreeMap<u64, Option<u64>>,
    strings: BTreeSet<u64>,
    targets: BTreeSet<u64>,
}

impl FactRows {
    /// One read of the seed, bound, reference and string facts.
    pub fn read(store: &damsel_project::StoreHandle) -> Result<Self, StoreError> {
        let facts = damsel_project::ProjectStore::facts_of_kinds(
            store,
            &["seed", "function_bound", "xref", "string"],
        )?;
        let mut starts: BTreeMap<u64, Option<u64>> = BTreeMap::new();
        for (start, end, _) in damsel_project::FunctionBounds::from_facts(&facts).iter() {
            starts.insert(start, Some(end));
        }
        let mut strings = BTreeSet::new();
        let mut targets = BTreeSet::new();
        for fact in &facts {
            let Some(object) = &fact.object_id else {
                continue;
            };
            match (fact.kind.as_str(), object.kind()) {
                ("seed", "function") => {
                    if let Some(address) = parse_address(object.key()) {
                        starts.entry(address).or_insert(None);
                    }
                }
                ("string", _) => {
                    strings.extend(parse_address(object.key()));
                }
                // The target of a reference is an address when its key
                // is `0x` and hex digits, whatever kind of object it is.
                ("xref", "instruction") => {
                    if parse_address(object.key()).is_none() {
                        continue;
                    }
                    let Some((_, target)) = fact.payload.split_once("|to=") else {
                        continue;
                    };
                    let key = target.split_once(':').map_or(target, |(_, key)| key);
                    targets.extend(key.strip_prefix("0x").and_then(parse_address));
                }
                _ => {}
            }
        }
        Ok(Self {
            starts,
            strings,
            targets,
        })
    }
}

/// `addresses` in `range` counted per bucket.
fn bucket_addresses(
    addresses: &BTreeSet<u64>,
    range: &Range<u64>,
    bucket_bytes: u64,
    buckets: usize,
) -> Vec<u64> {
    let mut counts = vec![0u64; buckets];
    if range.start < range.end && bucket_bytes > 0 {
        for address in addresses.range(range.clone()) {
            let bucket = (address - range.start) / bucket_bytes;
            if let Some(slot) = usize::try_from(bucket)
                .ok()
                .and_then(|at| counts.get_mut(at))
            {
                *slot += 1;
            }
        }
    }
    counts
}

impl Rows for FactRows {
    fn starts(&self, range: &Range<u64>) -> Result<Vec<(u64, Option<u64>)>, StoreError> {
        if range.start >= range.end {
            return Ok(Vec::new());
        }
        Ok(self
            .starts
            .range(range.clone())
            .map(|(start, end)| (*start, *end))
            .collect())
    }

    fn strings(
        &self,
        range: &Range<u64>,
        bucket_bytes: u64,
        buckets: usize,
    ) -> Result<Vec<u64>, StoreError> {
        Ok(bucket_addresses(
            &self.strings,
            range,
            bucket_bytes,
            buckets,
        ))
    }

    fn targets(
        &self,
        range: &Range<u64>,
        bucket_bytes: u64,
        buckets: usize,
    ) -> Result<Vec<u64>, StoreError> {
        Ok(bucket_addresses(
            &self.targets,
            range,
            bucket_bytes,
            buckets,
        ))
    }
}

/// Run `count` on the navigation index when one matches the project, and
/// on the facts when there is none, when it is stale or busy, or when it
/// cannot answer. Never builds or repairs an index.
pub(super) fn with_rows<T>(
    store: &damsel_project::StoreHandle,
    count: impl Fn(&dyn Rows) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    if let Ok(Ok(nav)) = damsel_project::nav::open_fresh(store)
        && let Ok(found) = count(&nav)
    {
        return Ok(found);
    }
    count(&FactRows::read(store)?)
}

/// The width of the buckets of a section of `size` bytes asked to be cut
/// into `requested`, and how many there are: the width is the smallest
/// that gives no more than `requested` buckets, and the last bucket takes
/// what is left. A section smaller than `requested` has one bucket per
/// byte; one with no bytes has none.
pub(super) fn geometry(size: u64, requested: u64) -> (u64, usize) {
    if size == 0 {
        return (0, 0);
    }
    let width = size.div_ceil(requested.max(1)).max(1);
    let buckets = size.div_ceil(width);
    (width, usize::try_from(buckets).unwrap_or(usize::MAX))
}

/// Where each function ends: `(exact, whole)`, the stretches of the
/// bytes that are part of a function, as `(start, end)` pairs.
///
/// `starts` are the functions of the section in address order with their
/// stored bounds, `end` is where the section ends, and `sizes` the sizes
/// the image's symbols give. The rule is that of the other routes
/// (`image::elf_function`, the pseudocode route and `decompile --all`):
///
/// 1. Where the image has a size for the symbol at the start, the
///    function is that long. That is exact.
/// 2. Else it ends at the next function start or the end of the section,
///    or at the end of its stored bound if that is further: a bound of an
///    older analysis ends at the first return, so it is a lower bound and
///    not the end. The bound is exact; the bytes from its end to the next
///    function are an estimate.
/// 3. Else, with no bound, it runs to the next function start or the end
///    of the section, all of it an estimate.
///
/// Every end is cut to the section. `exact` is the part of each function
/// that a size or a bound says, `whole` the function; `exact` is inside
/// `whole`.
fn extents(starts: &[(u64, Option<u64>)], sizes: &HashMap<u64, u64>, end: u64) -> (Spans, Spans) {
    let mut exact = Vec::with_capacity(starts.len());
    let mut whole = Vec::with_capacity(starts.len());
    for (at, &(start, bound)) in starts.iter().enumerate() {
        let (exact_end, whole_end) = match sizes.get(&start).filter(|size| **size > 0) {
            Some(size) => {
                let stop = start.saturating_add(*size);
                (stop, stop)
            }
            None => {
                let next = starts.get(at + 1).map_or(end, |(next, _)| *next);
                let limit = next.min(end);
                match bound {
                    Some(stop) => (stop, stop.max(limit)),
                    None => (start, limit),
                }
            }
        };
        let (exact_end, whole_end) = (exact_end.min(end), whole_end.min(end));
        if exact_end > start {
            exact.push((start, exact_end));
        }
        if whole_end > start {
            whole.push((start, whole_end));
        }
    }
    (exact, whole)
}

/// The union of `spans` as sorted spans that neither overlap nor touch.
fn merge(mut spans: Spans) -> Spans {
    spans.sort_unstable();
    let mut merged = Spans::with_capacity(spans.len());
    for (start, end) in spans {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// Add the bytes of `spans` (inside `from..`) to the buckets they fall in.
fn spread(counts: &mut [u64], from: u64, bucket_bytes: u64, spans: &[(u64, u64)]) {
    for &(start, end) in spans {
        if end <= start {
            continue;
        }
        let first = (start - from) / bucket_bytes;
        let last = (end - 1 - from) / bucket_bytes;
        for bucket in first..=last {
            let bucket_start = from + bucket * bucket_bytes;
            let bucket_end = bucket_start.saturating_add(bucket_bytes);
            if let Some(slot) = usize::try_from(bucket)
                .ok()
                .and_then(|at| counts.get_mut(at))
            {
                *slot += end.min(bucket_end) - start.max(bucket_start);
            }
        }
    }
}

/// What the analysis found in the section `range`, cut into at most
/// `requested` buckets. One pass over the section's rows: the functions
/// are read once, and the strings and the reference targets are counted
/// by the rows' source per bucket.
///
/// A function counts in the bucket its start is in, and its bytes in
/// every bucket they overlap. Functions that overlap count a byte once.
pub(super) fn tally(
    rows: &dyn Rows,
    sizes: &HashMap<u64, u64>,
    range: &Range<u64>,
    requested: u64,
) -> Result<Tally, StoreError> {
    let (bucket_bytes, count) = geometry(range.end.saturating_sub(range.start), requested);
    if count == 0 {
        return Ok(Tally {
            bucket_bytes,
            buckets: Vec::new(),
        });
    }
    let starts = rows.starts(range)?;
    let strings = rows.strings(range, bucket_bytes, count)?;
    let targets = rows.targets(range, bucket_bytes, count)?;

    let (exact, whole) = extents(&starts, sizes, range.end);
    let mut covered = vec![0u64; count];
    let mut certain = vec![0u64; count];
    spread(&mut covered, range.start, bucket_bytes, &merge(whole));
    spread(&mut certain, range.start, bucket_bytes, &merge(exact));
    let mut functions = vec![0u64; count];
    for (start, _) in &starts {
        let bucket = (start - range.start) / bucket_bytes;
        if let Some(slot) = usize::try_from(bucket)
            .ok()
            .and_then(|at| functions.get_mut(at))
        {
            *slot += 1;
        }
    }

    let buckets = (0..count)
        .map(|at| {
            let start = range.start + at as u64 * bucket_bytes;
            let end = start.saturating_add(bucket_bytes).min(range.end);
            let counts = Counts {
                functions: functions[at],
                function_bytes: covered[at],
                estimated_bytes: covered[at] - certain[at].min(covered[at]),
                xref_targets: targets[at],
                strings: strings[at],
            };
            (start..end, counts)
        })
        .collect();
    Ok(Tally {
        bucket_bytes,
        buckets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows held in memory, for the tests of the arithmetic.
    struct Fixed {
        starts: Vec<(u64, Option<u64>)>,
        strings: BTreeSet<u64>,
        targets: BTreeSet<u64>,
    }

    impl Rows for Fixed {
        fn starts(&self, range: &Range<u64>) -> Result<Vec<(u64, Option<u64>)>, StoreError> {
            Ok(self
                .starts
                .iter()
                .filter(|(start, _)| range.contains(start))
                .copied()
                .collect())
        }

        fn strings(
            &self,
            range: &Range<u64>,
            bucket_bytes: u64,
            buckets: usize,
        ) -> Result<Vec<u64>, StoreError> {
            Ok(bucket_addresses(
                &self.strings,
                range,
                bucket_bytes,
                buckets,
            ))
        }

        fn targets(
            &self,
            range: &Range<u64>,
            bucket_bytes: u64,
            buckets: usize,
        ) -> Result<Vec<u64>, StoreError> {
            Ok(bucket_addresses(
                &self.targets,
                range,
                bucket_bytes,
                buckets,
            ))
        }
    }

    fn rows(starts: &[(u64, Option<u64>)]) -> Fixed {
        Fixed {
            starts: starts.to_vec(),
            strings: BTreeSet::new(),
            targets: BTreeSet::new(),
        }
    }

    fn counts(tally: &Tally) -> Vec<(u64, u64, u64)> {
        tally
            .buckets
            .iter()
            .map(|(_, c)| (c.functions, c.function_bytes, c.estimated_bytes))
            .collect()
    }

    #[test]
    fn geometry_gives_equal_buckets_and_a_shorter_last_one() {
        assert_eq!(geometry(0, 256), (0, 0));
        assert_eq!(geometry(1, 256), (1, 1));
        assert_eq!(geometry(12, 256), (1, 12));
        assert_eq!(geometry(256, 256), (1, 256));
        assert_eq!(geometry(257, 256), (2, 129));
        assert_eq!(geometry(12, 5), (3, 4));
        assert_eq!(geometry(12, 7), (2, 6));
        assert_eq!(geometry(148, 4), (37, 4));
        assert_eq!(geometry(1000, 1), (1000, 1));
        // A very large section and the largest request.
        assert_eq!(geometry(u64::MAX, 4096), (u64::MAX / 4096 + 1, 4096));
        // Never more buckets than asked for, never an empty one.
        for size in 1..300u64 {
            for requested in [1u64, 2, 3, 7, 16, 100, 256, 4096] {
                let (width, count) = geometry(size, requested);
                assert!(count as u64 <= requested.max(1), "{size} in {requested}");
                assert!(width * (count as u64 - 1) < size, "{size} in {requested}");
                assert!(width * count as u64 >= size, "{size} in {requested}");
                if size <= requested {
                    assert_eq!((width, count as u64), (1, size));
                }
            }
        }
    }

    #[test]
    fn a_stored_bound_is_exact_and_the_gap_to_the_next_function_an_estimate() {
        // Bounds that end at the first return: the functions run on to the
        // next function and, for the last, to the end of the section.
        let found = tally(
            &rows(&[
                (0x100, Some(0x110)),
                (0x140, Some(0x150)),
                (0x180, Some(0x190)),
            ]),
            &HashMap::new(),
            &(0x100..0x1c0),
            1,
        )
        .unwrap();
        assert_eq!(found.bucket_bytes, 0xc0);
        assert_eq!(counts(&found), vec![(3, 0xc0, 0xc0 - 0x30)]);
    }

    #[test]
    fn a_symbol_size_is_exact_and_wins_over_the_bound() {
        let sizes = HashMap::from([(0x100, 0x20), (0x140, 4)]);
        let found = tally(
            &rows(&[(0x100, Some(0x108)), (0x140, None), (0x180, None)]),
            &sizes,
            &(0x100..0x1c0),
            1,
        )
        .unwrap();
        // 0x20 + 4 exact; the function at 0x180 has no size and no bound
        // and runs to the end of the section, 0x40 bytes, estimated.
        assert_eq!(counts(&found), vec![(3, 0x20 + 4 + 0x40, 0x40)]);
    }

    #[test]
    fn a_function_with_no_bound_and_no_size_runs_to_the_next_function() {
        let found = tally(
            &rows(&[(0x100, None), (0x110, None)]),
            &HashMap::new(),
            &(0x100..0x120),
            1,
        )
        .unwrap();
        assert_eq!(counts(&found), vec![(2, 0x20, 0x20)]);
    }

    #[test]
    fn overlapping_functions_count_a_byte_once() {
        // The second starts inside the first and ends inside the third;
        // all three are exact.
        let sizes = HashMap::from([(0x100, 0x40), (0x120, 0x40), (0x150, 0x40)]);
        let found = tally(
            &rows(&[(0x100, None), (0x120, None), (0x150, None)]),
            &sizes,
            &(0x100..0x200),
            4,
        )
        .unwrap();
        // Bytes 0x100..0x190 are covered once: 0x90 in four buckets of 0x40.
        assert_eq!(found.bucket_bytes, 0x40);
        assert_eq!(
            counts(&found),
            vec![(2, 0x40, 0), (1, 0x40, 0), (0, 0x10, 0), (0, 0, 0)]
        );
        // A function inside another one adds none.
        let found = tally(
            &rows(&[(0x100, Some(0x180)), (0x110, Some(0x120))]),
            &HashMap::new(),
            &(0x100..0x180),
            1,
        )
        .unwrap();
        assert_eq!(counts(&found), vec![(2, 0x80, 0)]);
    }

    #[test]
    fn extents_are_cut_to_the_section() {
        // A symbol size, a bound and a next-start extension past the end.
        let sizes = HashMap::from([(0x1f0, 0x100)]);
        let found = tally(
            &rows(&[(0x1c0, Some(0x300)), (0x1f0, None)]),
            &sizes,
            &(0x100..0x200),
            2,
        )
        .unwrap();
        assert_eq!(found.bucket_bytes, 0x80);
        // 0x1c0..0x200 and 0x1f0..0x200 are one stretch of 0x40 bytes, in
        // the second bucket.
        assert_eq!(counts(&found), vec![(0, 0, 0), (2, 0x40, 0)]);
        // A start the rows put outside the range is not counted.
        let found = tally(
            &rows(&[(0x80, Some(0x180))]),
            &HashMap::new(),
            &(0x100..0x200),
            1,
        )
        .unwrap();
        assert_eq!(counts(&found), vec![(0, 0, 0)]);
    }

    #[test]
    fn bytes_are_shared_out_over_the_buckets_they_overlap() {
        // 0x105..0x10d in buckets of 4 from 0x100: 3, 4 and 1 bytes.
        let sizes = HashMap::from([(0x105, 8)]);
        let found = tally(&rows(&[(0x105, None)]), &sizes, &(0x100..0x110), 4).unwrap();
        assert_eq!(found.bucket_bytes, 4);
        assert_eq!(
            counts(&found),
            vec![(0, 0, 0), (1, 3, 0), (0, 4, 0), (0, 1, 0)]
        );
        let ranges: Vec<_> = found
            .buckets
            .iter()
            .map(|(range, _)| range.clone())
            .collect();
        assert_eq!(
            ranges,
            vec![0x100..0x104, 0x104..0x108, 0x108..0x10c, 0x10c..0x110]
        );
    }

    #[test]
    fn the_last_bucket_is_shorter_and_buckets_add_up() {
        let mut fixed = rows(&[(0x100, Some(0x10a))]);
        fixed.strings.extend([0x100, 0x104, 0x10a]);
        fixed.targets.extend([0x101, 0x10a]);
        let found = tally(&fixed, &HashMap::new(), &(0x100..0x10b), 4).unwrap();
        // 11 bytes in 4: buckets of 3, the last has 2.
        assert_eq!(found.bucket_bytes, 3);
        let ranges: Vec<_> = found
            .buckets
            .iter()
            .map(|(range, _)| range.clone())
            .collect();
        assert_eq!(
            ranges,
            vec![0x100..0x103, 0x103..0x106, 0x106..0x109, 0x109..0x10b]
        );
        let totals = found.totals();
        assert_eq!(
            totals,
            Counts {
                functions: 1,
                // The bound is 10 bytes; the function then runs to the end.
                function_bytes: 11,
                estimated_bytes: 1,
                xref_targets: 2,
                strings: 3,
            }
        );
        // One bucket gives the same totals.
        let one = tally(&fixed, &HashMap::new(), &(0x100..0x10b), 1).unwrap();
        assert_eq!(one.totals(), totals);
    }

    #[test]
    fn a_section_with_no_bytes_has_no_buckets() {
        let found = tally(&rows(&[]), &HashMap::new(), &(0x100..0x100), 256).unwrap();
        assert_eq!(
            found,
            Tally {
                bucket_bytes: 0,
                buckets: Vec::new()
            }
        );
        assert_eq!(found.totals(), Counts::default());
    }

    #[test]
    fn a_section_at_the_top_of_the_address_space() {
        let top = u64::MAX - 0x10;
        let sizes = HashMap::from([(top + 4, 0x100)]);
        let found = tally(&rows(&[(top + 4, None)]), &sizes, &(top..u64::MAX), 4).unwrap();
        assert_eq!(found.bucket_bytes, 4);
        assert_eq!(found.totals().function_bytes, 0xc);
        assert_eq!(
            found.buckets.last().map(|(range, _)| range.end),
            Some(u64::MAX)
        );
    }

    #[test]
    fn merge_joins_overlapping_and_touching_spans() {
        assert_eq!(
            merge(vec![(5, 9), (0, 3), (3, 4), (8, 12), (20, 21)]),
            vec![(0, 4), (5, 12), (20, 21)]
        );
        assert_eq!(merge(vec![]), vec![]);
    }
}
