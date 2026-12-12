//! `GET /api/images/{id}/find-bytes?pattern=&section=&after=&limit=` (#494):
//! the virtual addresses where a byte pattern occurs in the mapped section
//! bytes of an image.
//!
//! A pattern is hex bytes with optional spaces between them and `??` for
//! any byte (`48 8b ?? 24 ?? c3`), 1 to 256 bytes with at least one fixed
//! byte. The server answers one request at a time, so the work of a request
//! is bounded: at most about [`MAX_SCAN_WORK`] units, where a start position
//! tried costs one unit and a candidate costs the bytes compared on top. An
//! answer that stops early says so (`truncated`, `stopped`) and gives the
//! `next` address to continue after.

use super::{ApiError, AppState, image::ServedImage, lookup_image};
use crate::{CliRunError, parse_address};
use axum::Json;
use axum::extract::{Path, Query, State};
use serde_json::json;
use std::collections::HashMap;

/// The most bytes of a pattern.
const MAX_PATTERN_BYTES: usize = 256;
/// The most work one request does, in units of one byte looked at or
/// compared. A request may pass it by the compares of one candidate (at most
/// [`MAX_PATTERN_BYTES`]).
const MAX_SCAN_WORK: u64 = 256 << 20;
/// Matches in a page when the request names no `limit`, and the most it may
/// name.
const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 1000;

/// A byte pattern: a byte, or `None` for any byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Pattern {
    bytes: Vec<Option<u8>>,
    /// Where the longest run of fixed bytes starts and how long it is: the
    /// matcher looks for that run first.
    anchor: (usize, usize),
}

impl Pattern {
    /// Read `text`: groups of hex digit pairs and `??`, with whitespace
    /// between groups. A byte is never split by whitespace, so `4 8b` is an
    /// odd group, not `48 8b`. The error says what is wrong.
    pub(super) fn parse(text: &str) -> Result<Self, String> {
        let mut bytes = Vec::new();
        for group in text.split_ascii_whitespace() {
            if !group.is_ascii() {
                return Err(format!("`{group}` holds a character that is no hex digit"));
            }
            if group.len() % 2 != 0 {
                return Err(format!(
                    "`{group}` has an odd number of digits; write each byte as two hex digits or `??`"
                ));
            }
            for pair in group.as_bytes().chunks(2) {
                bytes.push(match pair {
                    b"??" => None,
                    [high, low] => match (digit(*high), digit(*low)) {
                        (Some(high), Some(low)) => Some(high << 4 | low),
                        _ => {
                            return Err(format!(
                                "`{}` is no byte; write two hex digits or `??`",
                                String::from_utf8_lossy(pair)
                            ));
                        }
                    },
                    _ => unreachable!("chunks of two"),
                });
            }
        }
        if bytes.is_empty() {
            return Err("the pattern is empty; give hex bytes, with `??` for any byte".into());
        }
        if bytes.len() > MAX_PATTERN_BYTES {
            return Err(format!(
                "the pattern has {} bytes; at most {MAX_PATTERN_BYTES} are allowed",
                bytes.len()
            ));
        }
        let Some(anchor) = longest_fixed_run(&bytes) else {
            return Err("the pattern has no fixed byte; every byte is `??`".into());
        };
        Ok(Self { bytes, anchor })
    }

    pub(super) fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Does the pattern match `hay` from its start, and how many bytes were
    /// compared to tell. `hay` is at least as long as the pattern.
    fn matches_at(&self, hay: &[u8]) -> (bool, u64) {
        for (index, (want, have)) in self.bytes.iter().zip(hay).enumerate() {
            if want.is_some_and(|want| want != *have) {
                return (false, index as u64 + 1);
            }
        }
        (true, self.bytes.len() as u64)
    }

    /// The starts in `from..to` where the pattern matches `hay`, in order,
    /// given to `found`; the scan ends when `found` answers false or when
    /// `budget` units of work are done. `to` is cut to the last start that
    /// leaves room for the whole pattern. The answer is the first start not
    /// tried and the work done: one unit for each start passed over and the
    /// bytes compared at each candidate. The last candidate may take the work
    /// past `budget`, by at most the length of the pattern.
    ///
    /// The scan runs over the first byte of the longest fixed run, then
    /// checks the rest of the run and of the pattern at each hit.
    fn scan(
        &self,
        hay: &[u8],
        from: usize,
        to: usize,
        budget: u64,
        mut found: impl FnMut(usize) -> bool,
    ) -> (usize, u64) {
        let Some(room) = hay.len().checked_sub(self.len() - 1) else {
            return (to.max(from), 0);
        };
        let to = to.min(room);
        let (offset, run) = self.anchor;
        let first = self.bytes[offset].expect("the anchor is fixed");
        let run_bytes: Vec<u8> = self.bytes[offset..offset + run]
            .iter()
            .map(|byte| byte.expect("the anchor is fixed"))
            .collect();
        let mut start = from;
        let mut work = 0u64;
        while start < to && work < budget {
            // The anchor of a match that starts in `start..end` lies in
            // `start + offset..end + offset`.
            let end =
                to.min(start.saturating_add(usize::try_from(budget - work).unwrap_or(usize::MAX)));
            let window = &hay[start + offset..end + offset];
            let Some(hit) = window.iter().position(|byte| *byte == first) else {
                work += (end - start) as u64;
                start = end;
                continue;
            };
            let at = start + hit;
            work += hit as u64 + 1;
            let anchor_end = at + offset + run;
            let ran = hay[at + offset..anchor_end]
                .iter()
                .zip(&run_bytes)
                .take_while(|(have, want)| have == want)
                .count();
            let matched = if ran == run {
                let (matched, compared) = self.matches_at(&hay[at..at + self.len()]);
                work += compared;
                matched
            } else {
                work += ran as u64 + 1;
                false
            };
            if matched && !found(at) {
                return (at + 1, work);
            }
            start = at + 1;
        }
        (start.max(from), work)
    }
}

fn digit(byte: u8) -> Option<u8> {
    char::from(byte).to_digit(16).map(|value| value as u8)
}

/// `(start, length)` of the longest run of fixed bytes; the first one of
/// equal runs. `None` where no byte is fixed.
fn longest_fixed_run(bytes: &[Option<u8>]) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    let mut start = 0;
    while start < bytes.len() {
        if bytes[start].is_none() {
            start += 1;
            continue;
        }
        let run = bytes[start..]
            .iter()
            .take_while(|byte| byte.is_some())
            .count();
        if best.is_none_or(|(_, longest)| run > longest) {
            best = Some((start, run));
        }
        start += run;
    }
    best
}

/// A section as the matcher sees it: the file bytes it holds, which are
/// fewer than its size where the end has no file bytes (`.bss`).
pub(super) struct SearchSection<'a> {
    pub(super) name: &'a str,
    /// Where the part searched starts: a section that an earlier one
    /// overlaps is searched in the parts the earlier one does not hold.
    pub(super) address: u64,
    /// Where the whole section the part is cut from starts, which is where
    /// the functions of the section may start.
    pub(super) section_address: u64,
    pub(super) bytes: &'a [u8],
}

/// Why a search ended before the end of the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stop {
    /// The page holds `limit` matches and the next one is still to come.
    Limit,
    /// The bytes tried reached the bound of one request.
    ScanLimit,
}

impl Stop {
    fn as_str(self) -> &'static str {
        match self {
            Self::Limit => "limit",
            Self::ScanLimit => "scan_limit",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Found {
    /// `(index into the sections, address)` in address order.
    pub(super) matches: Vec<(usize, u64)>,
    pub(super) stopped: Option<Stop>,
    /// Continue after this address; set when `stopped` is.
    pub(super) next: Option<u64>,
    /// The work done, in units of one start position passed or byte
    /// compared.
    pub(super) scanned: u64,
}

/// Find `pattern` in `sections`, which are in address order and do not
/// overlap, from the first address after `after`: at most `limit` matches and
/// about `budget` units of work (see [`Pattern::scan`]). A match lies in one
/// section: a match across the end of one is no match.
pub(super) fn find(
    sections: &[SearchSection<'_>],
    pattern: &Pattern,
    after: Option<u64>,
    limit: usize,
    budget: u64,
) -> Found {
    let mut matches: Vec<(usize, u64)> = Vec::new();
    let mut work = 0u64;
    // The address of the last start position tried.
    let mut last_tried: Option<u64> = None;
    for (index, section) in sections.iter().enumerate() {
        let first = match after {
            None => 0,
            Some(after) if after < section.address => 0,
            // Nothing follows the last address.
            Some(after) => match (after - section.address)
                .checked_add(1)
                .and_then(|first| usize::try_from(first).ok())
            {
                Some(first) => first,
                None => continue,
            },
        };
        let starts = (section.bytes.len() + 1).saturating_sub(pattern.len());
        if first >= starts {
            continue;
        }
        if work >= budget {
            return Found {
                matches,
                stopped: Some(Stop::ScanLimit),
                next: last_tried.or(after),
                scanned: work,
            };
        }
        let mut full = false;
        let (reached, spent) = pattern.scan(section.bytes, first, starts, budget - work, |start| {
            matches.push((index, section.address + start as u64));
            full = matches.len() > limit;
            !full
        });
        work += spent;
        if full {
            // The match past the page is only the proof that more follow.
            matches.pop();
            let (_, last) = *matches.last().expect("a page holds a match");
            return Found {
                matches,
                stopped: Some(Stop::Limit),
                next: Some(last),
                scanned: work,
            };
        }
        if reached > first {
            last_tried = Some(section.address + reached as u64 - 1);
        }
        if reached < starts {
            return Found {
                matches,
                stopped: Some(Stop::ScanLimit),
                next: last_tried.or(after),
                scanned: work,
            };
        }
    }
    Found {
        matches,
        stopped: None,
        next: None,
        scanned: work,
    }
}

/// A part of a section that no section before it holds: `(index of the
/// section, address, size)`.
type Piece = (usize, u64, usize);

/// The parts of `sections` (`(name, address, size)`, in the order the image
/// resolves an address: the first one that holds it answers) in address
/// order, so that each address is in one part. A section that overlaps an
/// earlier one keeps only what the earlier ones do not hold, which may be
/// several parts.
pub(super) fn disjoint_pieces(sections: &[(String, u64, usize)]) -> Vec<Piece> {
    // The ranges taken so far, by start; they do not overlap.
    let mut taken: std::collections::BTreeMap<u64, u64> = std::collections::BTreeMap::new();
    let mut pieces = Vec::new();
    for (index, (_, address, size)) in sections.iter().enumerate() {
        let end = address.saturating_add(*size as u64);
        let mut at = *address;
        // A range that starts before `at` may reach into the section.
        if let Some((_, taken_end)) = taken.range(..=at).next_back() {
            at = at.max(*taken_end);
        }
        if at >= end {
            continue;
        }
        let mut free = Vec::new();
        for (start, stop) in taken.range(at..end) {
            if *start > at {
                free.push((at, *start));
            }
            at = at.max(*stop);
        }
        if at < end {
            free.push((at, end));
        }
        for (from, to) in free {
            if from < to {
                pieces.push((index, from, (to - from) as usize));
                taken.insert(from, to);
            }
        }
    }
    pieces.sort_by_key(|(_, address, _)| *address);
    pieces
}

/// The function that holds `address` where `starts` (see
/// `ServedImage::function_starts`) knows one: the last start at or before
/// it, that is in the same section (the whole section, not the part of it
/// searched) and, where it has a size, covers it.
pub(super) fn function_of<'a>(
    starts: &'a [(u64, u64, String)],
    address: u64,
    section: &SearchSection<'_>,
) -> Option<&'a (u64, u64, String)> {
    let below = starts.partition_point(|(start, _, _)| *start <= address);
    let (start, size, _) = starts.get(below.checked_sub(1)?)?;
    let covers =
        *start >= section.section_address && (*size == 0 || address < start.saturating_add(*size));
    covers.then(|| &starts[below - 1])
}

/// The sections of the image in the order the image resolves an address.
fn image_sections(image: &ServedImage) -> Vec<(String, u64, usize)> {
    image
        .section_ranges()
        .into_iter()
        .map(|(name, range)| (name, range.start, (range.end - range.start) as usize))
        .collect()
}

/// GET /api/images/{id}/find-bytes?pattern=..&section=..&after=0x..&limit=N
///
/// `pattern` is required (see the module). `section` names one section of
/// the image (`__TEXT:__text`, `.text`) and is a 404 `section_not_found`
/// when it is none; without it all sections are searched. `after` is an
/// address and the page starts after it; `limit` (default 100, cut to
/// 1000) ends the page. The answer:
///
/// ```json
/// { "pattern_bytes": 4,
///   "matches": [{ "address": "0x..", "section": "..",
///                 "function": { "name": "..", "address": "0x.." } | null }],
///   "truncated": false, "next": null, "stopped": null, "scanned": 1234 }
/// ```
///
/// `truncated` says that the search ended before the end of the image:
/// `stopped` is `limit` (the page is full) or `scan_limit` (the request
/// did as much work as one request may, so a page with few
/// matches, or none, is not the whole answer), and `next` is the address to
/// give as `after` for the rest. Matches are in address order and a match
/// lies in one section.
pub(super) async fn image_find_bytes(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let invalid = |message: String| ApiError::from(CliRunError::invalid_args(message));
    let pattern = match query.get("pattern") {
        None => return Err(invalid("`pattern` is required".into())),
        Some(text) => {
            Pattern::parse(text).map_err(|why| invalid(format!("invalid pattern: {why}")))?
        }
    };
    let limit = match query.get("limit") {
        None => DEFAULT_LIMIT,
        Some(text) => Some(text)
            .filter(|text| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|text| text.parse::<usize>().ok().or(Some(usize::MAX)))
            .filter(|limit| *limit >= 1)
            .map(|limit| limit.min(MAX_LIMIT))
            .ok_or_else(|| invalid("`limit` must be a whole number of at least 1".into()))?,
    };
    let after = match query.get("after") {
        None => None,
        Some(text) => Some(
            parse_address(text)
                .map_err(|error| invalid(format!("invalid `after` address `{text}`: {error}")))?,
        ),
    };
    let stored = lookup_image(&state, &image_id)?;
    let image = &*stored.image;
    // An empty `section` names none: all sections are searched.
    let only = query
        .get("section")
        .map(String::as_str)
        .filter(|name| !name.is_empty());
    let listed = image_sections(image);
    if let Some(name) = only
        && !listed.iter().any(|(listed, _, _)| listed == name)
    {
        return Err(ApiError::not_found(
            "section_not_found",
            format!("the image has no section named `{name}`"),
        ));
    }
    let sections: Vec<SearchSection<'_>> = disjoint_pieces(&listed)
        .into_iter()
        .filter(|(index, _, _)| only.is_none_or(|only| only == listed[*index].0))
        .map(|(index, address, size)| SearchSection {
            name: &listed[index].0,
            address,
            section_address: listed[index].1,
            bytes: image.bytes_at(address, size),
        })
        .collect();
    let found = find(&sections, &pattern, after, limit, MAX_SCAN_WORK);
    let starts = if found.matches.is_empty() {
        Vec::new()
    } else {
        image.function_starts()
    };
    let matches: Vec<_> = found
        .matches
        .iter()
        .map(|(index, address)| {
            let section = &sections[*index];
            let function = function_of(&starts, *address, section)
                .map(|(start, _, name)| json!({ "name": name, "address": format!("{start:#x}") }));
            json!({
                "address": format!("{address:#x}"),
                "section": section.name,
                "function": function,
            })
        })
        .collect();
    Ok(Json(json!({
        "pattern_bytes": pattern.len(),
        "matches": matches,
        "truncated": found.stopped.is_some(),
        "next": found.next.map(|next| format!("{next:#x}")),
        "stopped": found.stopped.map(Stop::as_str),
        "scanned": found.scanned,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(text: &str) -> Pattern {
        Pattern::parse(text).expect("a pattern")
    }

    fn section<'a>(name: &'a str, address: u64, bytes: &'a [u8]) -> SearchSection<'a> {
        SearchSection {
            name,
            address,
            section_address: address,
            bytes,
        }
    }

    fn addresses(found: &Found) -> Vec<u64> {
        found.matches.iter().map(|(_, address)| *address).collect()
    }

    #[test]
    fn a_pattern_reads_bytes_wildcards_and_spacing() {
        assert_eq!(
            pattern("48 8b ?? 24").bytes,
            [Some(0x48), Some(0x8b), None, Some(0x24)]
        );
        assert_eq!(pattern("488B??24"), pattern("48 8b ?? 24"));
        assert_eq!(pattern(" 48\t8b\n??  24 "), pattern("48 8b ?? 24"));
        assert_eq!(pattern("48 8b??24"), pattern("48 8b ?? 24"));
        assert_eq!(pattern("00").len(), 1);
        assert_eq!(pattern(&"ff ".repeat(256)).len(), 256);
    }

    #[test]
    fn a_pattern_that_is_none_says_what_is_wrong() {
        for (text, word) in [
            ("", "empty"),
            ("   ", "empty"),
            ("abc", "odd"),
            ("4 8b", "odd"),
            ("?", "odd"),
            ("zz", "no byte"),
            ("0g", "no byte"),
            ("?0", "no byte"),
            ("??  ??", "no fixed byte"),
            ("é0", "no hex digit"),
            (&"00 ".repeat(257), "257 bytes"),
        ] {
            let why = Pattern::parse(text).expect_err(text);
            assert!(why.contains(word), "`{text}`: {why}");
        }
    }

    #[test]
    fn the_anchor_is_the_longest_run_of_fixed_bytes() {
        assert_eq!(pattern("48 8b ?? 24 ?? c3").anchor, (0, 2));
        assert_eq!(pattern("?? 01 ?? 02 03 04 ?? 05").anchor, (3, 3));
        assert_eq!(pattern("?? ?? 05").anchor, (2, 1));
        // The first of equal runs.
        assert_eq!(pattern("01 02 ?? 03 04").anchor, (0, 2));
    }

    #[test]
    fn the_matcher_finds_every_match_with_wildcards_in_order() {
        let bytes = [
            0x48, 0x8b, 0x00, 0x24, 0x01, 0xc3, 0x48, 0x8b, 0xff, 0x24, 0x02, 0xc3,
        ];
        let sections = [section(".text", 0x1000, &bytes)];
        let found = find(&sections, &pattern("48 8b ?? 24 ?? c3"), None, 10, 1 << 20);
        assert_eq!(addresses(&found), [0x1000, 0x1006]);
        assert_eq!(found.stopped, None);
        assert_eq!(found.next, None);
        // Overlapping matches are all found.
        let zeros = [0u8; 6];
        let sections = [section(".data", 0x2000, &zeros)];
        let found = find(&sections, &pattern("00 00 00"), None, 10, 1 << 20);
        assert_eq!(addresses(&found), [0x2000, 0x2001, 0x2002, 0x2003]);
        // An anchor that is not at the start of the pattern.
        let bytes = [0x90, 0x12, 0x34, 0x56, 0x90];
        let sections = [section(".text", 0x10, &bytes)];
        let found = find(&sections, &pattern("?? 12 34 ??"), None, 10, 1 << 20);
        assert_eq!(addresses(&found), [0x10]);
    }

    #[test]
    fn a_match_ends_at_the_last_byte_of_a_section() {
        let bytes = [0x01, 0x02, 0xaa, 0xbb];
        let sections = [section(".text", 0x1000, &bytes)];
        let found = find(&sections, &pattern("aa bb"), None, 10, 1 << 20);
        assert_eq!(addresses(&found), [0x1002]);
        let found = find(&sections, &pattern("02 ?? bb"), None, 10, 1 << 20);
        assert_eq!(addresses(&found), [0x1001]);
        // The whole section is a match, and one byte more is none.
        assert_eq!(
            addresses(&find(&sections, &pattern("01 02 aa bb"), None, 10, 1 << 20)),
            [0x1000]
        );
        assert!(
            find(&sections, &pattern("01 02 aa bb cc"), None, 10, 1 << 20)
                .matches
                .is_empty()
        );
    }

    #[test]
    fn no_match_runs_across_two_sections() {
        // The sections are next to each other in the address space, and
        // their bytes would match if joined.
        let first = [0x11, 0xaa];
        let second = [0xbb, 0x22];
        let sections = [
            section(".a", 0x1000, &first),
            section(".b", 0x1002, &second),
        ];
        assert!(
            find(&sections, &pattern("aa bb"), None, 10, 1 << 20)
                .matches
                .is_empty()
        );
        assert!(
            find(&sections, &pattern("aa ?? 22"), None, 10, 1 << 20)
                .matches
                .is_empty()
        );
        // Each one alone is searched, and a match says which one it is in.
        let found = find(&sections, &pattern("bb 22"), None, 10, 1 << 20);
        assert_eq!(found.matches, [(1, 0x1002)]);
    }

    #[test]
    fn a_section_with_fewer_bytes_than_its_size_is_searched_where_it_has_bytes() {
        let bytes = [0xaa, 0xbb];
        let sections = [
            section(".data", 0x1000, &bytes),
            section(".bss", 0x1100, &[]),
        ];
        let found = find(&sections, &pattern("aa bb"), None, 10, 1 << 20);
        assert_eq!(addresses(&found), [0x1000]);
    }

    #[test]
    fn pages_by_after_cover_every_match_once() {
        let bytes: Vec<u8> = (0..64)
            .map(|index| if index % 3 == 0 { 0xcc } else { 0x00 })
            .collect();
        let other = [0xcc, 0xcc, 0xcc];
        let sections = [section(".a", 0x1000, &bytes), section(".b", 0x4000, &other)];
        let all = find(&sections, &pattern("cc"), None, 1000, 1 << 20);
        assert_eq!(all.matches.len(), 22 + 3);
        for limit in [1, 2, 7, 24, 25, 26] {
            let mut paged = Vec::new();
            let mut after = None;
            loop {
                let page = find(&sections, &pattern("cc"), after, limit, 1 << 20);
                assert!(page.matches.len() <= limit);
                paged.extend(addresses(&page));
                match (page.stopped, page.next) {
                    (None, None) => break,
                    (Some(Stop::Limit), Some(next)) => after = Some(next),
                    other => panic!("unexpected end {other:?}"),
                }
            }
            assert_eq!(paged, addresses(&all), "limit {limit}");
        }
    }

    #[test]
    fn a_page_that_is_exactly_full_is_not_truncated() {
        let bytes = [0xcc, 0xcc];
        let sections = [section(".a", 0x1000, &bytes)];
        let found = find(&sections, &pattern("cc"), None, 2, 1 << 20);
        assert_eq!(addresses(&found), [0x1000, 0x1001]);
        assert_eq!(found.stopped, None);
        let found = find(&sections, &pattern("cc"), None, 1, 1 << 20);
        assert_eq!(
            (found.stopped, found.next),
            (Some(Stop::Limit), Some(0x1000))
        );
    }

    #[test]
    fn after_in_a_gap_or_past_the_end_starts_at_the_next_section() {
        let first = [0xcc];
        let second = [0xcc];
        let sections = [
            section(".a", 0x1000, &first),
            section(".b", 0x2000, &second),
        ];
        let found = find(&sections, &pattern("cc"), Some(0x1500), 10, 1 << 20);
        assert_eq!(addresses(&found), [0x2000]);
        let found = find(&sections, &pattern("cc"), Some(0x2000), 10, 1 << 20);
        assert!(found.matches.is_empty() && found.stopped.is_none());
        let found = find(&sections, &pattern("cc"), Some(u64::MAX), 10, 1 << 20);
        assert!(found.matches.is_empty());
        let found = find(&sections, &pattern("cc"), Some(0x0fff), 10, 1 << 20);
        assert_eq!(addresses(&found), [0x1000, 0x2000]);
    }

    /// The last address as `after`, with a section at address 0: nothing
    /// follows it, and the offset past it does not overflow.
    #[test]
    fn after_the_last_address_over_a_section_at_zero_finds_nothing() {
        let bytes = [0xcc; 4];
        let sections = [section(".a", 0, &bytes)];
        let found = find(&sections, &pattern("cc"), Some(u64::MAX), 10, 1 << 20);
        assert!(found.matches.is_empty() && found.stopped.is_none());
    }

    #[test]
    fn the_scan_is_bounded_and_continues_where_it_stopped() {
        let mut bytes = vec![0u8; 100];
        bytes[90] = 0xee;
        let tail = [0xee];
        let sections = [section(".a", 0x1000, &bytes), section(".b", 0x2000, &tail)];
        let wanted = pattern("ee");
        // 50 positions of 101 tried: nothing found, and the answer says
        // where to go on.
        let found = find(&sections, &wanted, None, 10, 50);
        assert!(found.matches.is_empty());
        assert_eq!(found.stopped, Some(Stop::ScanLimit));
        assert_eq!(found.scanned, 50);
        assert_eq!(found.next, Some(0x1000 + 49));
        // Walking on with the same bound reaches every match once.
        let mut paged = Vec::new();
        let mut after = None;
        let mut requests = 0;
        loop {
            requests += 1;
            let page = find(&sections, &wanted, after, 10, 50);
            assert!(page.scanned <= 50);
            paged.extend(addresses(&page));
            match page.next {
                Some(next) => after = Some(next),
                None => break,
            }
            assert!(requests < 10, "the walk ends");
        }
        assert_eq!(paged, [0x1000 + 90, 0x2000]);
        assert_eq!(requests, 3);
    }

    #[test]
    fn the_scan_bound_at_the_end_of_the_image_is_no_truncation() {
        let bytes = [0u8; 10];
        let sections = [section(".a", 0x1000, &bytes)];
        // Each start costs one unit to pass and one to compare.
        let found = find(&sections, &pattern("00"), None, 100, 20);
        assert_eq!(found.scanned, 20);
        assert_eq!(found.stopped, None);
        assert_eq!(found.matches.len(), 10);
    }

    #[test]
    fn a_function_is_the_symbol_before_the_address_in_the_same_section() {
        let text = [0u8; 0x100];
        let sections = [section(".text", 0x1000, &text)];
        let starts = vec![
            (0x0f00, 0, "other_section".to_string()),
            (0x1000, 0x20, "sized".to_string()),
            (0x1040, 0, "unsized".to_string()),
        ];
        let name =
            |address| function_of(&starts, address, &sections[0]).map(|found| found.2.as_str());
        assert_eq!(name(0x1000), Some("sized"));
        assert_eq!(name(0x101f), Some("sized"));
        // Past the size of a sized symbol there is none.
        assert_eq!(name(0x1020), None);
        assert_eq!(name(0x1040), Some("unsized"));
        assert_eq!(name(0x10ff), Some("unsized"));
        // A symbol of another section does not hold the address.
        assert_eq!(name(0x0fff), None);
        assert_eq!(function_of(&[], 0x1000, &sections[0]), None);
    }

    #[test]
    fn a_function_of_the_section_holds_an_address_in_a_later_part_of_it() {
        // A section cut by an overlap: the part from 0x1040 on is searched,
        // the function that starts at 0x1000 is in the same section.
        let text = [0u8; 0x40];
        let part = SearchSection {
            name: ".text",
            address: 0x1040,
            section_address: 0x1000,
            bytes: &text,
        };
        let starts = vec![
            (0x0f00, 0, "other_section".to_string()),
            (0x1000, 0, "first".to_string()),
        ];
        assert_eq!(
            function_of(&starts, 0x1050, &part).map(|found| found.2.as_str()),
            Some("first")
        );
        // The symbol of another section still does not hold it.
        assert_eq!(function_of(&starts[..1], 0x1050, &part), None);
    }

    #[test]
    fn the_scan_bound_counts_the_work_not_the_start_positions() {
        // 128 x `00 ??` ending `?? 01`, over zero bytes: every start is a
        // candidate that compares about the whole pattern and fails at the
        // last byte.
        let mut text = "00 ?? ".repeat(126);
        text.push_str("00 ?? ?? 01");
        let worst = pattern(&text);
        assert_eq!(worst.len(), 256);
        let bytes = vec![0u8; 4 << 20];
        let sections = [section(".a", 0x1000, &bytes)];
        let budget = 1 << 20;
        let found = find(&sections, &worst, None, 10, budget);
        assert_eq!(found.stopped, Some(Stop::ScanLimit));
        // The work stops at the budget, give or take one candidate.
        assert!(found.scanned >= budget, "{}", found.scanned);
        assert!(found.scanned <= budget + 256, "{}", found.scanned);
        // That is a few thousand starts, not a million.
        let next = found.next.expect("a resume point");
        assert!(next - 0x1000 < (budget / 200), "next {next:#x}");
    }

    #[test]
    fn a_bounded_walk_over_the_worst_pattern_reaches_the_end_and_finds_the_match() {
        let mut text = "00 ?? ".repeat(63);
        text.push_str("00 ?? ?? 01");
        let worst = pattern(&text);
        let mut bytes = vec![0u8; 5000];
        let at = 4000;
        bytes[at + worst.len() - 1] = 1;
        let sections = [section(".a", 0x1000, &bytes)];
        let mut paged = Vec::new();
        let mut after = None;
        let mut requests = 0;
        loop {
            requests += 1;
            let page = find(&sections, &worst, after, 10, 20_000);
            paged.extend(addresses(&page));
            match page.next {
                Some(next) => after = Some(next),
                None => break,
            }
            assert!(requests < 1000, "the walk ends");
        }
        assert_eq!(paged, [0x1000 + at as u64]);
        assert!(requests > 3);
    }

    #[test]
    fn overlapping_sections_are_cut_into_disjoint_pieces_in_address_order() {
        let list = |ranges: &[(u64, usize)]| -> Vec<(String, u64, usize)> {
            ranges
                .iter()
                .enumerate()
                .map(|(index, (address, size))| (format!("s{index}"), *address, *size))
                .collect()
        };
        // The first section answers for the overlap.
        assert_eq!(
            disjoint_pieces(&list(&[(0x1000, 0x40), (0x1020, 0x40)])),
            [(0, 0x1000, 0x40), (1, 0x1040, 0x20)]
        );
        // The later one in the list is lower: it keeps what lies below.
        assert_eq!(
            disjoint_pieces(&list(&[(0x1020, 0x40), (0x1000, 0x40)])),
            [(1, 0x1000, 0x20), (0, 0x1020, 0x40)]
        );
        // One that encloses an earlier one keeps both sides.
        assert_eq!(
            disjoint_pieces(&list(&[(0x1010, 0x10), (0x1000, 0x40)])),
            [(1, 0x1000, 0x10), (0, 0x1010, 0x10), (1, 0x1020, 0x20)]
        );
        // The same address twice and a section inside another are no part.
        assert_eq!(
            disjoint_pieces(&list(&[(0x1000, 0x40), (0x1000, 0x40), (0x1010, 8)])),
            [(0, 0x1000, 0x40)]
        );
        // Sections that only touch stay whole.
        assert_eq!(
            disjoint_pieces(&list(&[(0x1000, 0x10), (0x1010, 0x10)])),
            [(0, 0x1000, 0x10), (1, 0x1010, 0x10)]
        );
    }
}
