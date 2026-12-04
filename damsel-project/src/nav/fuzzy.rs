//! Fuzzy name matching: a query matches a name when its characters occur
//! in the name in order (a subsequence), compared without regard to case.
//!
//! A match is scored by its characters: each matched character scores,
//! a character that starts a word (after `_`, `:`, `.` and other
//! non-alphanumeric characters, at a lower-to-upper case change, at the
//! start of a digit run, or at the start of the name) earns a bonus, a
//! run of adjacent matched characters keeps the bonus of its first
//! character, and characters skipped between two matched ones cost a
//! penalty. The first query character's bonus counts twice. Of all the
//! ways to place the query in the name, the best-scoring one is kept.
//!
//! On top of that, a name equal to the query scores [`EXACT_BONUS`] and a
//! name that starts with it [`PREFIX_BONUS`], both also after the leading
//! underscores of the name (a Mach-O `_malloc` is an exact match of
//! `malloc`). So exact matches come first, then prefix matches, then the
//! rest.
//!
//! The work is bounded: a query has at most [`MAX_QUERY_CHARS`]
//! characters, a name is matched on its first [`MAX_NAME_CHARS`]
//! characters, and the best placement is searched (`O(query × name)`)
//! only while that is at most [`MAX_ALIGN_CELLS`] steps; past that a
//! linear greedy placement is scored instead. [`rank`] bounds a whole
//! list: it reads at most [`RankLimits::names`] names and spends at most
//! [`RankLimits::cells`] best-placement steps on all of them.
//!
//! Positions are counted in Unicode scalar values (Rust `char`s), from
//! the start of the name: not bytes and not UTF-16 code units. The three
//! agree on ASCII names; a client that holds the name in another form
//! converts (in JavaScript `Array.from(name)`, in Swift
//! `name.unicodeScalars`).
//!
//! Why this is written here: the workspace had no name matcher (`compare
//! --fuzzy` measures instruction sequences), and the only string metric
//! in the dependency tree, an edit-distance crate behind the argument
//! parser, neither matches subsequences nor reports positions. A matcher
//! crate would be a new dependency for some 300 lines, with its own
//! ranking rules where the ledger fixes these.

/// The longest query, in characters.
pub const MAX_QUERY_CHARS: usize = 128;
/// The characters of a name that are matched; the rest are ignored.
pub const MAX_NAME_CHARS: usize = 1024;
/// The most query-by-name steps of the best-placement search per name.
pub const MAX_ALIGN_CELLS: usize = 16 * 1024;

/// The most names one [`rank`] call reads by default.
pub const MAX_RANK_NAMES: usize = 1 << 20;
/// The most best-placement steps of one [`rank`] call by default, over
/// all its names.
pub const MAX_RANK_CELLS: usize = 16 << 20;

/// Added to the score of a name equal to the query.
pub const EXACT_BONUS: i64 = 20_000;
/// Added to the score of a name that starts with the query.
pub const PREFIX_BONUS: i64 = 10_000;

const SCORE_MATCH: i32 = 16;
const GAP_START: i32 = 3;
const GAP_EXTEND: i32 = 2;
const BONUS_BOUNDARY: i32 = 8;
const BONUS_CAMEL: i32 = 7;
const BONUS_CONSECUTIVE: i32 = 5;
const FIRST_CHAR_MULTIPLIER: i32 = 2;
const NONE: i32 = i32::MIN / 2;

/// One match: its score (higher is better) and the matched characters as
/// `[start, end)` indices into the name, merged into runs. The indices
/// count Unicode scalar values (see the module documentation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzyMatch {
    pub score: i64,
    pub ranges: Vec<[usize; 2]>,
}

/// A query longer than [`MAX_QUERY_CHARS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryTooLong;

impl std::fmt::Display for QueryTooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the query is longer than {MAX_QUERY_CHARS} characters")
    }
}

impl std::error::Error for QueryTooLong {}

/// A query, ready to match names. It keeps buffers between names, so one
/// matcher serves a whole list without allocating per name.
#[derive(Debug, Clone)]
pub struct FuzzyMatcher {
    query: Vec<char>,
    name: Vec<char>,
    folded: Vec<char>,
    bonus: Vec<i32>,
    positions: Vec<usize>,
    cells: Vec<Cell>,
    /// The steps the best-placement search may take for one name.
    align_cells: usize,
}

#[derive(Debug, Clone, Copy)]
struct Cell {
    score: i32,
    /// The bonus of the first character of the run this one ends.
    run_bonus: i32,
    /// The column of the previous query character.
    from: u16,
}

impl FuzzyMatcher {
    /// A matcher for `query`. An empty query matches nothing.
    pub fn new(query: &str) -> Result<Self, QueryTooLong> {
        let query: Vec<char> = query.chars().take(MAX_QUERY_CHARS + 1).map(fold).collect();
        if query.len() > MAX_QUERY_CHARS {
            return Err(QueryTooLong);
        }
        Ok(Self {
            query,
            name: Vec::new(),
            folded: Vec::new(),
            bonus: Vec::new(),
            positions: Vec::new(),
            cells: Vec::new(),
            align_cells: MAX_ALIGN_CELLS,
        })
    }

    /// True for an empty query.
    pub fn is_empty(&self) -> bool {
        self.query.is_empty()
    }

    /// True when the query is a subsequence of the first
    /// [`MAX_NAME_CHARS`] characters of `name`: when [`Self::score`]
    /// answers a score. One pass over the name, no placement.
    pub fn is_subsequence_of(&self, name: &str) -> bool {
        let mut wanted = self.query.iter();
        let Some(mut next) = wanted.next() else {
            return false;
        };
        // Most names are ASCII, where a byte is a character: no decoding.
        if name.is_ascii() {
            for byte in name.bytes().take(MAX_NAME_CHARS) {
                if char::from(byte.to_ascii_lowercase()) == *next {
                    match wanted.next() {
                        Some(following) => next = following,
                        None => return true,
                    }
                }
            }
            return false;
        }
        for c in name.chars().take(MAX_NAME_CHARS) {
            if fold(c) == *next {
                match wanted.next() {
                    Some(following) => next = following,
                    None => return true,
                }
            }
        }
        false
    }

    /// The score of `name`, or `None` when the query does not match it.
    pub fn score(&mut self, name: &str) -> Option<i64> {
        self.place(name)
    }

    /// The score and the matched ranges of `name`, or `None` when the
    /// query does not match it.
    pub fn matched(&mut self, name: &str) -> Option<FuzzyMatch> {
        let score = self.place(name)?;
        let mut ranges: Vec<[usize; 2]> = Vec::new();
        for &position in &self.positions {
            match ranges.last_mut() {
                Some(last) if last[1] == position => last[1] = position + 1,
                _ => ranges.push([position, position + 1]),
            }
        }
        Some(FuzzyMatch { score, ranges })
    }

    /// Score `name` and leave its matched positions in `self.positions`.
    fn place(&mut self, name: &str) -> Option<i64> {
        let m = self.query.len();
        if m == 0 {
            return None;
        }
        self.name.clear();
        self.folded.clear();
        let mut chars = name.chars();
        let mut cut = false;
        // Collect the name while checking, greedily, that the query is a
        // subsequence of it: most names fail here.
        let mut next = 0;
        let mut first = None;
        for c in chars.by_ref() {
            if self.name.len() == MAX_NAME_CHARS {
                cut = true;
                break;
            }
            let folded = fold(c);
            if next < m && folded == self.query[next] {
                if next == 0 {
                    first = Some(self.name.len());
                }
                next += 1;
            }
            self.name.push(c);
            self.folded.push(folded);
        }
        if next < m {
            return None;
        }
        let first = first?;
        let last = (first..self.folded.len())
            .rev()
            .find(|&index| self.folded[index] == self.query[m - 1])?;

        self.bonus.clear();
        let mut previous = None;
        for &c in &self.name {
            let class = class_of(c);
            self.bonus.push(bonus(previous, class));
            previous = Some(class);
        }

        let width = last - first + 1;
        if m.saturating_mul(width) <= self.align_cells {
            self.align(first, width);
        } else {
            self.greedy(first);
        }
        let score = i64::from(score_positions(&self.positions, &self.bonus));
        let tier = if self.is_exact(cut) {
            EXACT_BONUS
        } else if self.is_prefix() {
            PREFIX_BONUS
        } else {
            0
        };
        Some(score + tier)
    }

    /// The name, or the name after its leading underscores, equals the
    /// query. A name cut at [`MAX_NAME_CHARS`] equals nothing.
    fn is_exact(&self, cut: bool) -> bool {
        !cut && (self.folded == self.query || self.unprefixed() == self.query.as_slice())
    }

    /// The name, or the name after its leading underscores, starts with
    /// the query.
    fn is_prefix(&self) -> bool {
        self.folded.starts_with(&self.query) || self.unprefixed().starts_with(&self.query)
    }

    fn unprefixed(&self) -> &[char] {
        let skip = self.folded.iter().take_while(|&&c| c == '_').count();
        &self.folded[skip..]
    }

    /// The best placement of the query in columns `first..first + width`
    /// of the name, into `self.positions`.
    fn align(&mut self, first: usize, width: usize) {
        let m = self.query.len();
        let empty = Cell {
            score: NONE,
            run_bonus: 0,
            from: 0,
        };
        self.cells.clear();
        self.cells.resize(m * width, empty);
        let text = &self.folded[first..first + width];
        let bonus = &self.bonus[first..first + width];
        for (column, &c) in text.iter().enumerate() {
            if c == self.query[0] {
                self.cells[column] = Cell {
                    score: SCORE_MATCH + bonus[column] * FIRST_CHAR_MULTIPLIER,
                    run_bonus: bonus[column],
                    from: 0,
                };
            }
        }
        for row in 1..m {
            let (above, here) = self.cells.split_at_mut(row * width);
            let above = &above[(row - 1) * width..];
            let here = &mut here[..width];
            // The best cell of the row above that leaves a gap before the
            // current column, with the gap's penalty taken.
            let mut gap = NONE;
            let mut gap_from = 0usize;
            for column in 0..width {
                if text[column] == self.query[row] {
                    let chain = if column > 0 && above[column - 1].score > NONE {
                        let start = above[column - 1].run_bonus;
                        above[column - 1].score
                            + SCORE_MATCH
                            + bonus[column].max(start).max(BONUS_CONSECUTIVE)
                    } else {
                        NONE
                    };
                    let jump = if gap > NONE {
                        gap + SCORE_MATCH + bonus[column]
                    } else {
                        NONE
                    };
                    if chain > NONE && chain >= jump {
                        here[column] = Cell {
                            score: chain,
                            run_bonus: above[column - 1].run_bonus,
                            from: (column - 1) as u16,
                        };
                    } else if jump > NONE {
                        here[column] = Cell {
                            score: jump,
                            run_bonus: bonus[column],
                            from: gap_from as u16,
                        };
                    }
                }
                // Move on to the next column: every gap grows by one, and
                // the cell before this column starts a gap of one.
                if gap > NONE {
                    gap -= GAP_EXTEND;
                }
                if column > 0 && above[column - 1].score > NONE {
                    let start = above[column - 1].score - GAP_START;
                    if start > gap {
                        gap = start;
                        gap_from = column - 1;
                    }
                }
            }
        }
        let last_row = &self.cells[(m - 1) * width..];
        let mut best = 0;
        for column in 1..width {
            if last_row[column].score > last_row[best].score {
                best = column;
            }
        }
        self.positions.clear();
        self.positions.resize(m, 0);
        let mut column = best;
        for row in (0..m).rev() {
            self.positions[row] = first + column;
            column = usize::from(self.cells[row * width + column].from);
        }
    }

    /// A linear placement from column `first` on: the first full match
    /// found going forward, moved as far right as it can start, each
    /// character placed at its first occurrence from there.
    fn greedy(&mut self, first: usize) {
        let m = self.query.len();
        let mut end = first;
        let mut next = 0;
        for (column, &c) in self.folded.iter().enumerate().skip(first) {
            if c == self.query[next] {
                next += 1;
                if next == m {
                    end = column;
                    break;
                }
            }
        }
        let mut start = end;
        let mut back = m;
        for column in (first..=end).rev() {
            if self.folded[column] == self.query[back - 1] {
                back -= 1;
                if back == 0 {
                    start = column;
                    break;
                }
            }
        }
        self.positions.clear();
        let mut next = 0;
        for (column, &c) in self.folded.iter().enumerate().skip(start) {
            if next < m && c == self.query[next] {
                self.positions.push(column);
                next += 1;
            }
        }
    }
}

/// The bounds of one [`rank`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RankLimits {
    /// The most names read. Names after these are not matched, and the
    /// ranking says so ([`Ranking::truncated`]).
    pub names: usize,
    /// The most best-placement steps over all names. Each matching name
    /// gets an equal share, at most [`MAX_ALIGN_CELLS`]; a name whose
    /// search would take more gets the linear greedy placement.
    pub cells: usize,
    /// The most hits answered.
    pub results: usize,
}

impl RankLimits {
    /// The default bounds, for `results` hits.
    pub fn new(results: usize) -> Self {
        Self {
            names: MAX_RANK_NAMES,
            cells: MAX_RANK_CELLS,
            results,
        }
    }
}

/// One ranked name with what the caller attached to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankedName<'a, T> {
    pub name: &'a str,
    pub tag: T,
    pub score: i64,
    /// As [`FuzzyMatch::ranges`].
    pub ranges: Vec<[usize; 2]>,
}

/// The answer of [`rank`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ranking<'a, T> {
    /// The best hits, best first, at most [`RankLimits::results`].
    pub hits: Vec<RankedName<'a, T>>,
    /// The distinct matches among the names read.
    pub total: usize,
    /// True when there were more names than [`RankLimits::names`]: the
    /// rest were not read.
    pub truncated: bool,
}

/// Rank `names` (each with a tag, such as a kind and an address) against
/// the query of `matcher`.
///
/// The order: higher score first, then the name with fewer characters,
/// then by name, then by tag. It depends on the names alone, not on the
/// order they come in, while no more than [`RankLimits::names`] come; a
/// name and tag that come twice count once.
///
/// The work is bounded by `limits`: one pass over the first
/// [`MAX_NAME_CHARS`] characters of at most [`RankLimits::names`] names
/// to find the matches, a sort of the matches, and at most
/// [`RankLimits::cells`] best-placement steps (plus a linear pass per
/// match) to score them.
pub fn rank<'a, T: Ord + Copy>(
    matcher: &mut FuzzyMatcher,
    names: impl IntoIterator<Item = (&'a str, T)>,
    limits: RankLimits,
) -> Ranking<'a, T> {
    let mut ranking = Ranking {
        hits: Vec::new(),
        total: 0,
        truncated: false,
    };
    if matcher.is_empty() {
        return ranking;
    }
    let mut matches: Vec<(&'a str, T)> = Vec::new();
    for (read, entry) in names.into_iter().enumerate() {
        if read == limits.names {
            ranking.truncated = true;
            break;
        }
        if matcher.is_subsequence_of(entry.0) {
            matches.push(entry);
        }
    }
    matches.sort_unstable();
    matches.dedup();
    ranking.total = matches.len();
    // An equal share of the steps for every match: the share, and so
    // every score, is the same in whatever order the names came.
    matcher.align_cells = (limits.cells / matches.len().max(1)).min(MAX_ALIGN_CELLS);
    let mut scored: Vec<(std::cmp::Reverse<i64>, usize, &'a str, T)> = matches
        .into_iter()
        .filter_map(|(name, tag)| {
            let score = matcher.score(name)?;
            Some((std::cmp::Reverse(score), name.chars().count(), name, tag))
        })
        .collect();
    scored.sort_unstable();
    scored.truncate(limits.results);
    ranking.hits = scored
        .into_iter()
        .map(|(score, _, name, tag)| RankedName {
            name,
            tag,
            score: score.0,
            ranges: matcher
                .matched(name)
                .map(|found| found.ranges)
                .unwrap_or_default(),
        })
        .collect();
    matcher.align_cells = MAX_ALIGN_CELLS;
    ranking
}

/// The score of the query placed at `positions` (ascending), by the
/// rules of the module documentation.
fn score_positions(positions: &[usize], bonus: &[i32]) -> i32 {
    let mut score = 0;
    let mut run_bonus = 0;
    let mut previous: Option<usize> = None;
    for &position in positions {
        let here = bonus[position];
        score += SCORE_MATCH;
        match previous {
            None => {
                score += here * FIRST_CHAR_MULTIPLIER;
                run_bonus = here;
            }
            Some(previous) if position == previous + 1 => {
                score += here.max(run_bonus).max(BONUS_CONSECUTIVE);
            }
            Some(previous) => {
                let skipped = (position - previous - 1) as i32;
                score += here - GAP_START - (skipped - 1) * GAP_EXTEND;
                run_bonus = here;
            }
        }
        previous = Some(position);
    }
    score
}

/// A character compared without regard to case: its lower-case form when
/// that is one character, else the character itself.
fn fold(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(single), None) => single,
        _ => c,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Lower,
    Upper,
    Digit,
    Delimiter,
}

fn class_of(c: char) -> Class {
    if c.is_uppercase() {
        Class::Upper
    } else if c.is_numeric() {
        Class::Digit
    } else if c.is_alphabetic() {
        Class::Lower
    } else {
        Class::Delimiter
    }
}

/// The bonus of a character of class `class` after one of class
/// `previous` (`None` at the start of the name).
fn bonus(previous: Option<Class>, class: Class) -> i32 {
    match (previous, class) {
        (_, Class::Delimiter) | (None, _) | (Some(Class::Delimiter), _) => BONUS_BOUNDARY,
        (Some(Class::Lower), Class::Upper) => BONUS_CAMEL,
        (Some(Class::Lower | Class::Upper), Class::Digit) => BONUS_CAMEL,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranked<'a>(query: &str, names: &[&'a str]) -> Vec<(&'a str, i64)> {
        let mut matcher = FuzzyMatcher::new(query).expect("query");
        let mut hits: Vec<(&str, i64)> = names
            .iter()
            .filter_map(|name| matcher.score(name).map(|score| (*name, score)))
            .collect();
        hits.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| a.0.chars().count().cmp(&b.0.chars().count()))
                .then_with(|| a.0.cmp(b.0))
        });
        hits
    }

    fn names(hits: &[(&str, i64)]) -> Vec<String> {
        hits.iter().map(|hit| hit.0.to_string()).collect()
    }

    fn ranges(query: &str, name: &str) -> Vec<[usize; 2]> {
        FuzzyMatcher::new(query)
            .expect("query")
            .matched(name)
            .expect("a match")
            .ranges
    }

    #[test]
    fn subsequence_only() {
        let mut matcher = FuzzyMatcher::new("mlc").unwrap();
        assert!(matcher.score("calloc").is_none());
        assert!(matcher.score("ml").is_none());
        assert!(matcher.score("").is_none());
        assert!(matcher.score("MaLLoC").is_some());
        assert!(FuzzyMatcher::new("").unwrap().score("anything").is_none());
    }

    #[test]
    fn exact_then_prefix_then_the_rest() {
        let hits = ranked(
            "mlc",
            &["memlocate_cache", "malloc", "mlc_init", "café_mlc", "mlc"],
        );
        assert_eq!(
            names(&hits),
            ["mlc", "mlc_init", "café_mlc", "malloc", "memlocate_cache"]
        );
        // The scattered pair ties; the shorter name wins.
        assert_eq!(hits[3].1, hits[4].1);
        // Leading underscores do not hide an exact or prefix match.
        let hits = ranked("malloc", &["_malloc_zone", "__malloc", "xmalloc"]);
        assert_eq!(names(&hits), ["__malloc", "_malloc_zone", "xmalloc"]);
        assert!(hits[0].1 >= EXACT_BONUS);
        assert!((PREFIX_BONUS..EXACT_BONUS).contains(&hits[1].1));
        assert!(hits[2].1 < PREFIX_BONUS);
    }

    #[test]
    fn boundaries_earn_bonuses() {
        // After `::`.
        let hits = ranked("vp", &["vxxxxp", "Vec::push"]);
        assert_eq!(names(&hits), ["Vec::push", "vxxxxp"]);
        // A camel-case change.
        let hits = ranked("gn", &["gainsn", "getName"]);
        assert_eq!(names(&hits), ["getName", "gainsn"]);
        // After `_`.
        let hits = ranked("sc", &["strcpy_x", "str_cmp"]);
        assert_eq!(names(&hits), ["str_cmp", "strcpy_x"]);
        // A contiguous run beats a scattered match.
        let hits = ranked("abc", &["xaxbxc", "xxabc"]);
        assert_eq!(names(&hits), ["xxabc", "xaxbxc"]);
    }

    #[test]
    fn ranges_are_character_runs() {
        assert_eq!(ranges("mlc", "malloc"), [[0, 1], [2, 3], [5, 6]]);
        assert_eq!(ranges("mlc", "memlocate_cache"), [[0, 1], [3, 4], [5, 6]]);
        assert_eq!(ranges("mlc", "café_mlc"), [[5, 8]]);
        assert_eq!(ranges("ÉM", "café_mlc"), [[3, 4], [5, 6]]);
        assert_eq!(ranges("push", "Vec::push"), [[5, 9]]);
        // A four-byte character counts as one.
        assert_eq!(ranges("ab", "𝔵_ab"), [[2, 4]]);
    }

    #[test]
    fn the_reported_score_is_the_score_of_the_ranges() {
        for (query, name) in [
            ("mlc", "malloc"),
            ("mlc", "memlocate_cache"),
            ("aaa", "a_aa_aaa_a"),
            ("ac", "abcabcac"),
        ] {
            let found = FuzzyMatcher::new(query).unwrap().matched(name).unwrap();
            let chars: Vec<char> = name.chars().collect();
            let mut bonuses = Vec::new();
            let mut previous = None;
            for &c in &chars {
                bonuses.push(bonus(previous, class_of(c)));
                previous = Some(class_of(c));
            }
            let positions: Vec<usize> = found.ranges.iter().flat_map(|r| r[0]..r[1]).collect();
            let tier = found.score - i64::from(score_positions(&positions, &bonuses));
            assert!(
                [0, PREFIX_BONUS, EXACT_BONUS].contains(&tier),
                "{query} {name}"
            );
        }
    }

    #[test]
    fn rank_orders_and_counts_whatever_the_input_order() {
        let names = [
            ("memlocate_cache", 4),
            ("malloc", 3),
            ("calloc", 9),
            ("malloc", 3),
            ("malloc", 1),
            ("mlc", 0),
        ];
        let mut matcher = FuzzyMatcher::new("mlc").unwrap();
        let forward = rank(&mut matcher, names, RankLimits::new(3));
        let listed: Vec<(&str, i32)> = forward.hits.iter().map(|hit| (hit.name, hit.tag)).collect();
        // Equal names order by tag; the repeated pair counts once.
        assert_eq!(listed, [("mlc", 0), ("malloc", 1), ("malloc", 3)]);
        assert_eq!((forward.total, forward.truncated), (4, false));
        assert_eq!(forward.hits[1].ranges, [[0, 1], [2, 3], [5, 6]]);
        assert_eq!(forward.hits[1].score, matcher.score("malloc").unwrap());
        let backward = rank(&mut matcher, names.into_iter().rev(), RankLimits::new(3));
        assert_eq!(backward, forward);
        let none = rank(
            &mut FuzzyMatcher::new("").unwrap(),
            names,
            RankLimits::new(3),
        );
        assert_eq!((none.hits.len(), none.total, none.truncated), (0, 0, false));
    }

    #[test]
    fn rank_reads_a_bounded_number_of_names() {
        let names = ["mlc_a", "zzz", "mlc_b", "mlc_c"].map(|name| (name, ()));
        let mut matcher = FuzzyMatcher::new("mlc").unwrap();
        let limits = |names| RankLimits {
            names,
            ..RankLimits::new(10)
        };
        let all = rank(&mut matcher, names, limits(4));
        assert_eq!((all.total, all.truncated), (3, false));
        let cut = rank(&mut matcher, names, limits(3));
        assert_eq!((cut.total, cut.truncated), (2, true));
        let listed: Vec<&str> = cut.hits.iter().map(|hit| hit.name).collect();
        assert_eq!(listed, ["mlc_a", "mlc_b"]);
        // The iterator is not read past the bound (one name to see that
        // there are more).
        let mut read = 0;
        let endless = std::iter::repeat(("mlc", ())).inspect(|_| read += 1);
        let cut = rank(&mut matcher, endless, limits(100));
        assert_eq!((cut.total, cut.truncated), (1, true));
        assert_eq!(read, 101);
    }

    #[test]
    fn rank_shares_a_bounded_number_of_steps() {
        // `ab` in `a_xb_b`: the best placement ends at the `b` after the
        // second `_`; the greedy one takes the first `b`.
        let names = ["a_xb_b", "a_xb_bb"].map(|name| (name, ()));
        let mut matcher = FuzzyMatcher::new("ab").unwrap();
        let limits = |cells| RankLimits {
            cells,
            ..RankLimits::new(10)
        };
        // 2 × 6 and 2 × 7 steps: 14 each is enough.
        let best = rank(&mut matcher, names, limits(28));
        assert_eq!(best.hits[0].ranges, [[0, 1], [5, 6]]);
        assert_eq!(best.hits[1].ranges, [[0, 1], [5, 6]]);
        // 13 each: the longer search is over its share.
        let mixed = rank(&mut matcher, names, limits(27));
        assert_eq!(mixed.hits[0].ranges, [[0, 1], [5, 6]]);
        assert_eq!(mixed.hits[1].name, "a_xb_bb");
        assert_eq!(mixed.hits[1].ranges, [[0, 1], [3, 4]]);
        assert!(mixed.hits[1].score < best.hits[1].score);
        let greedy = rank(&mut matcher, names, limits(0));
        assert_eq!(greedy.hits[0].ranges, [[0, 1], [3, 4]]);
        assert_eq!(greedy.total, 2);
        // The share does not outlive the call.
        assert_eq!(matcher.matched("a_xb_b").unwrap().ranges, [[0, 1], [5, 6]]);
    }

    #[test]
    fn subsequence_check_agrees_with_the_score() {
        for query in ["mlc", "ÉM", "z", "aa", "k", "\u{212a}"] {
            let mut matcher = FuzzyMatcher::new(query).unwrap();
            // `K` (U+212A, the kelvin sign) folds to an ASCII `k`.
            for name in [
                "malloc",
                "café_mlc",
                "",
                "a",
                "MaLLoC",
                "aXa",
                "a\u{212a}a",
                "AzA",
            ] {
                assert_eq!(
                    matcher.is_subsequence_of(name),
                    matcher.score(name).is_some(),
                    "{query} {name}"
                );
            }
            let long = format!("{}{query}", "x".repeat(MAX_NAME_CHARS));
            assert!(!matcher.is_subsequence_of(&long));
            assert!(matcher.score(&long).is_none());
        }
    }

    #[test]
    fn bounded_inputs() {
        assert_eq!(
            FuzzyMatcher::new(&"a".repeat(MAX_QUERY_CHARS + 1)).unwrap_err(),
            QueryTooLong
        );
        let mut longest = FuzzyMatcher::new(&"a".repeat(MAX_QUERY_CHARS)).unwrap();
        // A long name past the search budget gets the greedy placement.
        let name = format!("{}{}", "a".repeat(MAX_QUERY_CHARS), "b".repeat(900));
        let found = longest.matched(&name).unwrap();
        assert_eq!(found.ranges, [[0, MAX_QUERY_CHARS]]);
        // Characters past the cap are not matched; a cut name is no
        // exact match.
        let mut z = FuzzyMatcher::new("z").unwrap();
        assert!(
            z.score(&format!("{}z", "a".repeat(MAX_NAME_CHARS)))
                .is_none()
        );
        assert!(
            z.score(&format!("z{}", "a".repeat(MAX_NAME_CHARS)))
                .unwrap()
                < EXACT_BONUS
        );
        // The greedy placement starts as late as it can.
        let mut ab = FuzzyMatcher::new(&"ab".repeat(64)).unwrap();
        let name = format!("a{}{}", "x".repeat(200), "ab".repeat(64));
        assert_eq!(ab.matched(&name).unwrap().ranges, [[201, 329]]);
    }
}
