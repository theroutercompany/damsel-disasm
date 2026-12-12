//! `GET /api/images/{id}/find-instructions?q=&section=&after=&limit=`
//! (WEB-F38): the instructions of the executable code of an image whose
//! text matches a query.
//!
//! A query is a mnemonic and optional operand text, as the listing shows
//! an instruction (`ret`, `bl 0x1000004*`, `mrs * tpidr_el0`):
//!
//! - case does not matter, and neither does whitespace in the operands
//!   (`ldp fp,lr,[sp,#0x10]` is `ldp fp, lr, [sp, #0x10]`);
//! - `*` stands for any text, also none, in the mnemonic and in the
//!   operands;
//! - the mnemonic matches whole (`b` is not `bl`; `b*` is both) and so do
//!   the operands (`bl 0x1000004` is not `bl 0x1000004a0`; end the query
//!   with `*` for a part). A query with no operand text matches any
//!   operands;
//! - operands may follow the mnemonic with no space where they begin with
//!   `[`, `#`, `{`, `(` or `,` (`nop[rax]` is `nop [rax]`).
//!
//! An x86 prefix is part of the decoder's mnemonic (`rep stosq`,
//! `lock cmpxchg`), with a space in it. A query finds such an instruction by
//! the whole mnemonic (`rep stosq`), by words of it in a row (`rep`, `lock`
//! and `stosq` each find it; so does `lock add` find `xacquire lock add`),
//! each word of the query whole against one word of the mnemonic (`rep *`
//! is not `repne scasb`), and by its last word with the operands as for any
//! other mnemonic (`stosq *`, `cmpxchg [rdi], rcx`).
//!
//! The text matched is the text of the listing: the mnemonic and
//! [`DecodedInstruction::render`], from the decoder that the listing routes
//! use, so what a result shows is what the listing shows at its address.
//!
//! The server answers one request at a time and decoding costs microseconds
//! an instruction, so a request decodes at most [`DECODE_BUDGET`]
//! instructions. An answer that stops early says so (`complete: false`,
//! `stopped`) and gives the address to continue after in `next`: the
//! address of the last instruction looked at, which the next request
//! decodes again and does not report.

use super::find_bytes::{SearchSection, disjoint_pieces, function_of};
use super::{ApiError, AppState, image::ServedImage, lookup_image};
use crate::{CliRunError, parse_address};
use axum::Json;
use axum::extract::{Path, Query, State};
use damsel_core::{
    Architecture, DecodedInstruction, DisassemblyLimit, DisassemblyOptions,
    decode_aarch64_with_limit, decode_x86_64_with_limit,
};
use serde_json::json;
use std::collections::HashMap;

/// The most characters of a query.
const MAX_QUERY_CHARS: usize = 128;
/// The most `*` in a query: matching a pattern with many of them takes
/// longer, and nobody needs more.
const MAX_WILDCARDS: usize = 8;
/// The most instructions one request decodes (the instruction a request
/// continues from is decoded again and counts). Measured in a release build
/// on a 64 MiB executable section of distinct valid instructions that no
/// query matches: a request that decodes this many takes 0.14 s to 0.19 s
/// for arm64 and x86_64 (up to 0.21 s on the first, cold request), about
/// 1.4 to 1.9 microseconds an instruction.
const DECODE_BUDGET: u64 = 100_000;
/// Instructions asked of the decoder at a time: the decoder builds them all
/// before it answers, and the request looks at them before it asks again.
pub(super) const DECODE_CHUNK: usize = 4096;
/// Matches in a page when the request names no `limit`, and the most it may
/// name.
const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 1000;

/// A pattern with `*` for any text, matched whole without regard to case.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Glob(Vec<u8>);

impl Glob {
    fn new(text: &str) -> Self {
        Self(text.to_ascii_lowercase().into_bytes())
    }

    fn is_match(&self, text: &str) -> bool {
        let pattern = &self.0;
        let text = text.as_bytes();
        let (mut p, mut t) = (0, 0);
        // Where the last `*` is, and the text it has taken up to.
        let mut star: Option<(usize, usize)> = None;
        while t < text.len() {
            if p < pattern.len() && pattern[p] == b'*' {
                star = Some((p, t));
                p += 1;
            } else if p < pattern.len() && pattern[p] == text[t].to_ascii_lowercase() {
                p += 1;
                t += 1;
            } else if let Some((star_at, taken)) = star {
                // The last `*` takes one more character.
                p = star_at + 1;
                t = taken + 1;
                star = Some((star_at, taken + 1));
            } else {
                return false;
            }
        }
        pattern[p..].iter().all(|byte| *byte == b'*')
    }
}

/// A query as the matcher uses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct InstructionQuery {
    mnemonic: Glob,
    /// The operands with no whitespace; `None` for any operands.
    operands: Option<Glob>,
    /// The words of the query (the mnemonic and the whitespace-separated
    /// pieces of the rest), for a mnemonic that has a space in it
    /// (`rep stosb`): each is matched against one word of the mnemonic.
    words: Vec<Glob>,
    /// `tails[k]`: the words from `k` on with no whitespace, `None` where
    /// there are none.
    tails: Vec<Option<Glob>>,
}

fn without_whitespace(text: &str) -> String {
    text.split_whitespace().collect()
}

impl InstructionQuery {
    /// Read `text`. The error says what is wrong.
    pub(super) fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("the query is empty; give a mnemonic and optional operands".into());
        }
        if text.chars().count() > MAX_QUERY_CHARS {
            return Err(format!(
                "the query has more than {MAX_QUERY_CHARS} characters"
            ));
        }
        if text.chars().any(char::is_control) {
            return Err("the query holds a control character".into());
        }
        let wildcards = text.matches('*').count();
        if wildcards > MAX_WILDCARDS {
            return Err(format!(
                "the query has {wildcards} wildcards (*); at most {MAX_WILDCARDS} are allowed"
            ));
        }
        // The mnemonic ends at the first whitespace or where operands begin
        // that need no space before them; text that starts with such a
        // character has no mnemonic to split off.
        let split = text
            .char_indices()
            .find(|(at, char)| {
                char.is_whitespace() || (*at > 0 && matches!(char, '[' | '#' | '{' | '(' | ','))
            })
            .map(|(at, _)| at);
        let (mnemonic, rest) = match split {
            Some(at) => (&text[..at], without_whitespace(&text[at..])),
            None => (text, String::new()),
        };
        let mut pieces: Vec<&str> = vec![mnemonic];
        if let Some(at) = split {
            pieces.extend(text[at..].split_whitespace());
        }
        let tails = (0..=pieces.len())
            .map(|from| {
                let tail: String = pieces[from.min(pieces.len())..].concat();
                (!tail.is_empty()).then(|| Glob::new(&tail))
            })
            .collect();
        Ok(Self {
            mnemonic: Glob::new(mnemonic),
            operands: (!rest.is_empty()).then(|| Glob::new(&rest)),
            words: pieces.iter().map(|piece| Glob::new(piece)).collect(),
            tails,
        })
    }

    /// Does `instruction` match: its mnemonic and then its operands as
    /// the listing shows them.
    pub(super) fn matches(&self, instruction: &DecodedInstruction) -> bool {
        let shown = || -> String {
            instruction
                .operands
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        };
        let operands_match = |operands: &Option<Glob>| match operands {
            None => true,
            Some(operands) => operands.is_match(&without_whitespace(&shown())),
        };
        if instruction.mnemonic.contains(char::is_whitespace) {
            // A prefix is part of the mnemonic (`rep stosq`). The first `k`
            // words of the query match `k` words in a row of the mnemonic,
            // each one whole (`rep` is not `repne`); what the query has
            // after them, with no whitespace, matches what the instruction
            // has after them: the rest of the mnemonic and the operands.
            // With nothing after them the query takes any rest.
            let words: Vec<&str> = instruction.mnemonic.split_whitespace().collect();
            // The operands are built only when a run of words matched.
            let mut rest: Option<String> = None;
            for start in 0..words.len() {
                for run in 1..=self.words.len().min(words.len() - start) {
                    if !self.words[..run]
                        .iter()
                        .zip(&words[start..])
                        .all(|(glob, word)| glob.is_match(word))
                    {
                        break;
                    }
                    let Some(tail) = &self.tails[run] else {
                        return true;
                    };
                    let shown = rest.get_or_insert_with(|| without_whitespace(&shown()));
                    let after: String = words[start + run..].concat() + shown;
                    if tail.is_match(&after) {
                        return true;
                    }
                }
            }
            return false;
        }
        self.mnemonic.is_match(&instruction.mnemonic) && operands_match(&self.operands)
    }
}

/// Why a search ended before the end of the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stop {
    /// The page holds `limit` matches and another one is there.
    Limit,
    /// The request decoded as much as one request may.
    Budget,
}

impl Stop {
    fn as_str(self) -> &'static str {
        match self {
            Self::Limit => "limit",
            Self::Budget => "budget",
        }
    }
}

#[derive(Debug)]
pub(super) struct Found {
    /// `(index into the sections, instruction text, address)` in address
    /// order.
    pub(super) matches: Vec<(usize, String, u64)>,
    pub(super) stopped: Option<Stop>,
    /// Continue after this address; set when `stopped` is.
    pub(super) next: Option<u64>,
    /// The instructions decoded.
    pub(super) scanned: u64,
}

/// Decode up to `count` instructions of `bytes` from `address` the way the
/// listing routes do: the decoder of the architecture, with the text of an
/// instruction the same with or without notes.
pub(super) fn decode(
    architecture: Architecture,
    bytes: &[u8],
    address: u64,
    count: usize,
) -> Result<Vec<DecodedInstruction>, CliRunError> {
    let options = DisassemblyOptions {
        include_annotations: false,
        include_value_flow: false,
    };
    let limit = DisassemblyLimit::Instructions(count);
    match architecture {
        Architecture::Arm64 | Architecture::Arm64e => {
            decode_aarch64_with_limit(bytes, address, limit, options)
        }
        Architecture::X86_64 => decode_x86_64_with_limit(bytes, address, limit, options),
    }
    .map_err(|error| CliRunError::command("decode_error", format!("decode error: {error}")))
}

/// Find the instructions that `query` matches in `sections`, which are in
/// address order and do not overlap, after the instruction at `after`: at
/// most `limit` matches and `budget` instructions decoded.
pub(super) fn find(
    architecture: Architecture,
    sections: &[SearchSection<'_>],
    query: &InstructionQuery,
    after: Option<u64>,
    limit: usize,
    budget: u64,
) -> Result<Found, CliRunError> {
    let mut found = Found {
        matches: Vec::new(),
        stopped: None,
        next: None,
        scanned: 0,
    };
    // The address of the last instruction looked at.
    let mut last_looked_at = after;
    for (index, section) in sections.iter().enumerate() {
        let end = section.address.saturating_add(section.bytes.len() as u64);
        let (mut offset, mut skip) = match after {
            Some(after) if after >= end => continue,
            Some(after) if after >= section.address => ((after - section.address) as usize, true),
            _ => (0, false),
        };
        while offset < section.bytes.len() {
            if found.scanned >= budget {
                found.stopped = Some(Stop::Budget);
                found.next = last_looked_at;
                return Ok(found);
            }
            let want =
                DECODE_CHUNK.min(usize::try_from(budget - found.scanned).unwrap_or(usize::MAX));
            let instructions = decode(
                architecture,
                &section.bytes[offset..],
                section.address + offset as u64,
                want,
            )?;
            let Some(last) = instructions.last() else {
                // Less than one instruction is left.
                break;
            };
            offset = (last.address + u64::from(last.size) - section.address) as usize;
            found.scanned += instructions.len() as u64;
            for instruction in &instructions {
                last_looked_at = Some(instruction.address);
                // The instruction the request continues from was reported
                // by the one before.
                if std::mem::take(&mut skip) {
                    continue;
                }
                if !query.matches(instruction) {
                    continue;
                }
                if found.matches.len() == limit {
                    // This one is only the proof that more follow.
                    found.stopped = Some(Stop::Limit);
                    found.next = found.matches.last().map(|(_, _, address)| *address);
                    return Ok(found);
                }
                found
                    .matches
                    .push((index, instruction.render(), instruction.address));
            }
        }
    }
    Ok(found)
}

/// The sections of the image in the order the image resolves an address,
/// as `(name, address, size, executable)`.
pub(super) fn code_sections(image: &ServedImage) -> Vec<(String, u64, usize, bool)> {
    match image {
        ServedImage::MachO(image) => image
            .sections()
            .iter()
            .map(|section| {
                (
                    section.full_name(),
                    section.address,
                    section.size as usize,
                    section.executable,
                )
            })
            .collect(),
        ServedImage::Elf(image) => super::image::elf_regions(image)
            .into_iter()
            .map(|region| {
                (
                    region.name.to_string(),
                    region.address,
                    region.size as usize,
                    region.executable,
                )
            })
            .collect(),
    }
}

pub(super) fn architecture_of(image: &ServedImage) -> Architecture {
    match image {
        ServedImage::MachO(image) => image.architecture(),
        ServedImage::Elf(image) => image.architecture,
    }
}

/// GET /api/images/{id}/find-instructions?q=..&section=..&after=0x..&limit=N
///
/// `q` is required (see the module). `section` names one executable
/// section of the image (`__TEXT:__text`, `.text`): a 404 `section_not_found`
/// when the image has none of that name and a 400 when it is not code;
/// without it all the executable sections are searched. `after` is the
/// `next` of an answer; `limit` (default 100, cut to 1000) ends the page.
/// The answer:
///
/// ```json
/// { "query": "bl 0x1000004*",
///   "matches": [{ "address": "0x..", "section": "..", "text": "bl 0x..",
///                 "function": { "name": "..", "address": "0x.." } | null }],
///   "complete": true, "next": null, "stopped": null, "scanned": 1234 }
/// ```
///
/// `complete` is false when the search ended before the end of the code:
/// `stopped` is `limit` (the page is full) or `budget` (the request
/// decoded as much as one request may, so a page with few matches, or none,
/// is not the whole answer), and `next` is the address to give as `after`
/// for the rest. Matches are in address order.
pub(super) async fn image_find_instructions(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let invalid = |message: String| ApiError::from(CliRunError::invalid_args(message));
    let text = query
        .get("q")
        .ok_or_else(|| invalid("`q` is required".into()))?;
    let parsed =
        InstructionQuery::parse(text).map_err(|why| invalid(format!("invalid query: {why}")))?;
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
    // An empty `section` names none: all executable sections are searched.
    let only = query
        .get("section")
        .map(String::as_str)
        .filter(|name| !name.is_empty());
    let listed = code_sections(image);
    if let Some(name) = only {
        let named: Vec<_> = listed
            .iter()
            .filter(|(listed, ..)| listed == name)
            .collect();
        if named.is_empty() {
            return Err(ApiError::not_found(
                "section_not_found",
                format!("the image has no section named `{name}`"),
            ));
        }
        if named.iter().all(|(_, _, _, executable)| !executable) {
            return Err(invalid(format!("the section `{name}` holds no code")));
        }
    }
    // The parts of the sections that no earlier one holds, so that an
    // address is decoded once; the code among them.
    let ranges: Vec<(String, u64, usize)> = listed
        .iter()
        .map(|(name, address, size, _)| (name.clone(), *address, *size))
        .collect();
    let sections: Vec<SearchSection<'_>> = disjoint_pieces(&ranges)
        .into_iter()
        .filter(|(index, _, _)| {
            listed[*index].3 && only.is_none_or(|only| only == listed[*index].0)
        })
        .map(|(index, address, size)| SearchSection {
            name: &listed[index].0,
            address,
            section_address: listed[index].1,
            bytes: image.bytes_at(address, size),
        })
        .collect();
    let found = find(
        architecture_of(image),
        &sections,
        &parsed,
        after,
        limit,
        DECODE_BUDGET,
    )?;
    let starts = if found.matches.is_empty() {
        Vec::new()
    } else {
        image.function_starts()
    };
    let matches: Vec<_> = found
        .matches
        .iter()
        .map(|(index, text, address)| {
            let section = &sections[*index];
            let function = function_of(&starts, *address, section)
                .map(|(start, _, name)| json!({ "name": name, "address": format!("{start:#x}") }));
            json!({
                "address": format!("{address:#x}"),
                "section": section.name,
                "text": text,
                "function": function,
            })
        })
        .collect();
    Ok(Json(json!({
        "query": text.trim(),
        "matches": matches,
        "complete": found.stopped.is_none(),
        "next": found.next.map(|next| format!("{next:#x}")),
        "stopped": found.stopped.map(Stop::as_str),
        "scanned": found.scanned,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glob(pattern: &str, text: &str) -> bool {
        Glob::new(pattern).is_match(text)
    }

    #[test]
    fn a_glob_matches_whole_with_star_for_any_text() {
        assert!(glob("ret", "ret"));
        assert!(glob("RET", "ret"));
        assert!(glob("ret", "RET"));
        assert!(!glob("ret", "retab"));
        assert!(!glob("re", "ret"));
        assert!(glob("*", ""));
        assert!(glob("*", "anything"));
        assert!(glob("b*", "b"));
        assert!(glob("b*", "bl"));
        assert!(glob("b*", "b.ne"));
        assert!(!glob("b*", "cbz"));
        assert!(glob("*tpidr_el0", "x0,tpidr_el0"));
        assert!(!glob("*tpidr_el0", "x0,tpidr_el0,"));
        assert!(glob("a*b*c", "abc"));
        assert!(glob("a*b*c", "axxbxxc"));
        assert!(glob("a*b*c", "abcbc"));
        assert!(!glob("a*b*c", "axxcxxb"));
        assert!(glob("**", "x"));
        assert!(glob("[rip*]", "[rip,#0x10]"));
        // A star in the text is a character like another.
        assert!(glob("lea eax,[,rax,*2,*]", "lea eax,[,rax,*2,#0x1]"));
    }

    #[test]
    fn a_glob_with_many_stars_does_not_blow_up() {
        let pattern = format!("{}b", "a*".repeat(MAX_WILDCARDS));
        let text = "a".repeat(10_000);
        assert!(!glob(&pattern, &text));
    }

    #[test]
    fn a_query_splits_into_mnemonic_and_operands() {
        let query = InstructionQuery::parse("  MRS  * tpidr_el0 ").expect("a query");
        assert_eq!(query.mnemonic, Glob::new("mrs"));
        assert_eq!(query.operands, Some(Glob::new("*tpidr_el0")));
        let bare = InstructionQuery::parse("svc").expect("a query");
        assert_eq!(bare.operands, None);
    }

    #[test]
    fn operands_that_start_with_a_bracket_need_no_space_before_them() {
        for (text, mnemonic, operands) in [
            ("nop[rax]", "nop", Some("[rax]")),
            ("nop [rax]", "nop", Some("[rax]")),
            ("ldr x0,[x1]", "ldr", Some("x0,[x1]")),
            ("mov#1", "mov", Some("#1")),
            ("nop*[rax]", "nop*", Some("[rax]")),
            ("rep stosq", "rep", Some("stosq")),
            ("ret", "ret", None),
        ] {
            let query = InstructionQuery::parse(text).expect(text);
            assert_eq!(query.mnemonic, Glob::new(mnemonic), "{text}");
            assert_eq!(query.operands, operands.map(Glob::new), "{text}");
        }
        // Text that starts with such a character has no mnemonic to split off.
        let bare = InstructionQuery::parse("[rax]").expect("a query");
        assert_eq!(bare.mnemonic, Glob::new("[rax]"));
    }

    #[test]
    fn a_query_that_is_none_says_what_is_wrong() {
        for (text, word) in [
            ("", "empty"),
            ("  \t", "empty"),
            (&"a".repeat(MAX_QUERY_CHARS + 1), "128"),
            ("mov *,*,*,*,*,*,*,*,*", "wildcards"),
            ("mov\u{7}", "control"),
        ] {
            let error = InstructionQuery::parse(text).expect_err(text);
            assert!(error.contains(word), "{text:?}: {error}");
        }
        assert!(InstructionQuery::parse(&"a".repeat(MAX_QUERY_CHARS)).is_ok());
    }

    fn decoded(mnemonic: &str, operands: &[&str]) -> DecodedInstruction {
        DecodedInstruction {
            address: 0x1000,
            size: 3,
            opcode: 0,
            mnemonic: mnemonic.to_string(),
            operands: operands
                .iter()
                .map(|register| damsel_core::Operand::Register((*register).to_string()))
                .collect(),
            recovered_values: Vec::new(),
            references: Vec::new(),
            annotations: Vec::new(),
        }
    }

    fn found(query: &str, mnemonic: &str, operands: &[&str]) -> bool {
        InstructionQuery::parse(query)
            .expect(query)
            .matches(&decoded(mnemonic, operands))
    }

    #[test]
    fn a_prefix_word_matches_whole_and_not_as_the_start_of_another() {
        assert!(found("rep", "rep stosq", &["qword ptr [rdi]", "rax"]));
        assert!(!found("rep", "repne scasb", &["al"]));
        assert!(found("repne", "repne scasb", &["al"]));
        assert!(!found("repne", "rep stosq", &[]));
        assert!(found("rep *", "rep stosq", &[]));
        assert!(!found("rep *", "repne scasb", &[]));
        assert!(found("rep stosq", "rep stosq", &["rax"]));
        assert!(!found("rep stos", "rep stosq", &["rax"]));
        assert!(found("rep stos*", "rep stosq", &["rax"]));
    }

    #[test]
    fn a_word_run_of_the_query_finds_a_run_of_the_mnemonic() {
        assert!(found("lock add", "lock add", &["eax", "ebx"]));
        assert!(found("lock add", "xacquire lock add", &["eax", "ebx"]));
        assert!(!found("lock add", "lock sub", &["eax", "ebx"]));
        // `lock *`: the word after `lock`, whole, then anything.
        assert!(found("lock *", "lock add", &["eax", "ebx"]));
        assert!(found("lock *", "xacquire lock add", &["eax", "ebx"]));
        assert!(!found("lock *", "xacquire add", &["eax", "ebx"]));
        // What follows the words matches the rest of the mnemonic and the operands.
        assert!(found("lock add eax,ebx", "lock add", &["eax", "ebx"]));
        assert!(found("lock add eax, ebx", "xacquire lock add", &["eax", "ebx"]));
        assert!(!found("lock add eax,ecx", "lock add", &["eax", "ebx"]));
        assert!(found("lock *eax,ebx", "lock add", &["eax", "ebx"]));
    }
}
