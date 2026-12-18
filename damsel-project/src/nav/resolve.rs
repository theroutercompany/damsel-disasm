//! The resolver: what a location expression means in a project.
//!
//! One definition for every surface that takes "where is X": an address,
//! a name, a name and an offset, the printed name of an unnamed function,
//! an import, or a section and an offset. [`evaluate`] is the grammar,
//! over any [`Lookup`]; [`Resolver`] is the lookup of a project store and
//! adds the context of the address: the function that holds it, the
//! section and the segment.
//!
//! Forms, in the order they are tried (the first that matches answers):
//!
//! 1. A number: `0x`/`0X` and hex digits, or decimal digits. Never a
//!    name. Hex digits without a prefix (`add`, `deadbeef`) are no number.
//! 2. The whole text as a name, before any split, because names hold `+`,
//!    `-`, `:` and spaces (`-[Foo bar:]`, `operator+`).
//! 3. `import:NAME`: an import. It has no address.
//! 4. `sub_HEX`: the address `0xHEX`, the spelling printed for a function
//!    without a name. A real name spelled so wins by rule 2.
//! 5. `SECTION:NUMBER`, split at the last `:`: section start plus number.
//! 6. `NUMBERh` with a leading decimal digit: `1f00h`, `0deadbeefh`. The
//!    digit is required, so a mistyped name (`each`) is never an address.
//! 7. A base (rules 1 to 6) and `+` or `-` one number.
//!
//! A [`Resolver`] reads the navigation index ([`Resolver::open`] brings it
//! up to date first and fails when it cannot) or, when asked explicitly,
//! the seed and annotation facts ([`Resolver::open_on_facts`]). Both give
//! the same answers. Everything else comes from the project
//! store by object key. The binary is never read: names and segments that
//! only the binary has are not known here.

use super::query::MAX_PROBES;
use super::{FunctionCursor, NameKind, Nav, NavString, NotReady, open_fresh};
use crate::functions::{FunctionSummary, SEED_SYMBOL_TABLE, function_summaries};
use crate::store::sqlite::SqliteStore;
use crate::store::{ProjectStore, StoreError};
use std::collections::BTreeMap;

/// The longest expression that is read, in bytes.
pub const MAX_EXPR_BYTES: usize = 1024;
/// How many candidates of an ambiguous name are listed.
pub const MAX_CANDIDATES: usize = 64;
/// How many names a not-found error suggests.
pub const MAX_SUGGESTIONS: usize = 5;
/// The most names a suggestion pass over the navigation index reads and
/// examines, over all the groups of names together. The index is asked
/// for the names that may be near the query ([`Nav::suggestion_names`]),
/// not for the first names it holds, and a query that cannot be answered
/// reads none.
const MAX_SUGGESTION_NAMES: usize = 10_000;
/// The bound of a pass over names that are in memory already (the facts
/// of a project, the function list of a command): large enough that every
/// name is examined, small enough to bound a pass over a pathological
/// project.
const MAX_LISTED_NAMES: usize = 1_000_000;
/// The most names one prefix probe of a suggestion pass reads. The
/// prefixes of a query name nested ranges of names, so a prefix that
/// names more than this is not read, nor is a shorter one.
const MAX_PREFIX_ROWS: usize = 1024;
/// The longest query, in bytes, a suggestion pass runs for; names longer
/// than this many characters are not compared either.
const MAX_SUGGESTION_TEXT: usize = 256;

/// Which rule of the grammar answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Hex,
    Decimal,
    HexSuffix,
    Name,
    Sub,
    Import,
    Section,
}

impl Form {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hex => "hex",
            Self::Decimal => "decimal",
            Self::HexSuffix => "hex_suffix",
            Self::Name => "name",
            Self::Sub => "sub",
            Self::Import => "import",
            Self::Section => "section",
        }
    }
}

/// What kind of place an expression landed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The start of a function.
    Function,
    /// Inside a function, after its start.
    InFunction,
    /// A named symbol that is no function.
    Symbol,
    /// Inside a section, at nothing more specific.
    Section,
    /// In no section the project knows.
    Unmapped,
    /// An import: a name without an address.
    Import,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::InFunction => "in_function",
            Self::Symbol => "symbol",
            Self::Section => "section",
            Self::Unmapped => "unmapped",
            Self::Import => "import",
        }
    }
}

/// The function that holds an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionAt {
    pub address: u64,
    pub source_id: i64,
    /// The symbol table's name.
    pub name: Option<String>,
    /// The project's rename, when it differs from `name`.
    pub rename: Option<String>,
    /// The address minus the function's start.
    pub offset: u64,
}

impl FunctionAt {
    /// The name the project shows: the rename, else the symbol's name.
    pub fn current_name(&self) -> Option<&str> {
        self.rename.as_deref().or(self.name.as_deref())
    }
}

/// A section of the project, and where in it an address lies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionAt {
    /// The object key: `__TEXT,__text`, or `.text` in an ELF project.
    pub key: String,
    /// The name as it is shown: `__TEXT:__text`, `.text`.
    pub name: String,
    /// The segment a Mach-O section names.
    pub segment: Option<String>,
    pub start: u64,
    pub end: u64,
    /// The address minus `start`.
    pub offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportAt {
    pub name: String,
    /// The library the import comes from, as the analysis recorded it.
    pub library: Option<String>,
}

/// The answer of [`Resolver::resolve`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub form: Form,
    pub kind: Kind,
    /// `None` for an import.
    pub address: Option<u64>,
    pub function: Option<FunctionAt>,
    pub section: Option<SectionAt>,
    pub import: Option<ImportAt>,
}

/// One address a name stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Candidate {
    pub address: u64,
    pub source_id: i64,
}

/// Why an expression has no answer.
#[derive(Debug)]
pub enum ResolveError {
    /// Not an expression.
    Invalid(String),
    /// A name the project does not have.
    UnknownName {
        name: String,
        suggestions: Vec<String>,
    },
    /// `import:NAME` for a name that is no import.
    UnknownImport {
        name: String,
        suggestions: Vec<String>,
    },
    /// A name at several addresses. `candidates` holds the first
    /// [`MAX_CANDIDATES`] of `total`, by address, then source.
    Ambiguous {
        name: String,
        total: usize,
        candidates: Vec<Candidate>,
    },
    UnknownSection {
        name: String,
        suggestions: Vec<String>,
    },
    /// A short section name that several segments have.
    AmbiguousSection {
        name: String,
        candidates: Vec<String>,
    },
    Store(StoreError),
}

impl From<StoreError> for ResolveError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<rusqlite::Error> for ResolveError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.into())
    }
}

/// The candidates of an ambiguous name as one line: `0xADDR source=N`,
/// comma-separated, then the number that `total` has beyond them.
pub fn candidates_text(candidates: &[Candidate], total: usize) -> String {
    let shown = candidates.len().min(MAX_CANDIDATES);
    let mut text = candidates[..shown]
        .iter()
        .map(|candidate| format!("{:#x} source={}", candidate.address, candidate.source_id))
        .collect::<Vec<_>>()
        .join(", ");
    if total > shown {
        text.push_str(&format!(" (+{} more)", total - shown));
    }
    text
}

/// The suggestions of a not-found error as one line, `None` without any.
/// Control characters in a name are escaped.
pub fn suggestions_text(suggestions: &[String]) -> Option<String> {
    if suggestions.is_empty() {
        return None;
    }
    let names: Vec<String> = suggestions
        .iter()
        .map(|name| {
            name.chars()
                .flat_map(|ch| {
                    if ch.is_control() {
                        ch.escape_default().collect::<Vec<char>>()
                    } else {
                        vec![ch]
                    }
                })
                .collect()
        })
        .collect();
    Some(format!("did you mean: {}", names.join(", ")))
}

// ---------------------------------------------------------------------
// The grammar.

/// A number: `0x`/`0X` and hex digits, decimal digits, or, with
/// `suffix`, a decimal digit, hex digits and `h`.
fn number(text: &str, suffix: bool) -> Option<(u64, Form)> {
    let hex = |digits: &str| {
        (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| u64::from_str_radix(digits, 16).ok())
            .flatten()
    };
    if let Some(digits) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return hex(digits).map(|value| (value, Form::Hex));
    }
    if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) {
        return text.parse().ok().map(|value| (value, Form::Decimal));
    }
    if suffix && text.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        let digits = text.strip_suffix(['h', 'H'])?;
        return hex(digits).map(|value| (value, Form::HexSuffix));
    }
    None
}

/// True for a text that can only be a number: it starts with `0x` or is
/// all decimal digits.
fn number_led(text: &str) -> bool {
    text.starts_with("0x")
        || text.starts_with("0X")
        || (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Where the offset of `text` starts: the end of the base, whether the
/// operator is `-`, and the offset's text. The offset follows the last
/// `+` or `-` and starts with a digit.
fn split_offset(text: &str) -> Result<Option<(&str, bool, &str)>, ResolveError> {
    let operator = text
        .char_indices()
        .rev()
        .find(|(index, c)| *index > 0 && matches!(c, '+' | '-'));
    let Some((index, operator)) = operator else {
        return Ok(None);
    };
    let offset = text[index + 1..].trim();
    if offset.is_empty() {
        return Err(ResolveError::Invalid(
            "the expression ends with an operator".into(),
        ));
    }
    if !offset.starts_with(|c: char| c.is_ascii_digit()) {
        return Ok(None);
    }
    Ok(Some((text[..index].trim(), operator == '-', offset)))
}

/// The address a name stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Named {
    pub address: u64,
    /// True when the name is a symbol's and no function's.
    pub symbol: bool,
}

/// What [`evaluate`] asks about the names of a project.
pub trait Lookup {
    /// The address of a name; an error for a name at several.
    fn name(&self, name: &str) -> Result<Option<Named>, ResolveError>;
    fn import(&self, name: &str) -> Result<Option<ImportAt>, ResolveError>;
    /// The start and the size of the section a name stands for; an error
    /// for a short name that several sections have.
    fn section(&self, name: &str) -> Result<Option<(u64, u64)>, ResolveError>;
}

/// What an expression stands for, before its context is looked up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Address {
        address: u64,
        form: Form,
        /// The base named a symbol that is no function, and no offset
        /// moved the address off it.
        symbol: bool,
    },
    Import(ImportAt),
}

/// One base of an expression: rules 1 to 6.
fn base(text: &str, lookup: &dyn Lookup) -> Result<Option<Target>, ResolveError> {
    let address = |address, form| {
        Some(Target::Address {
            address,
            form,
            symbol: false,
        })
    };
    if number_led(text) {
        let (value, form) = number(text, false)
            .ok_or_else(|| ResolveError::Invalid(format!("`{text}` is not a number of 64 bits")))?;
        return Ok(address(value, form));
    }
    if let Some(named) = lookup.name(text)? {
        return Ok(Some(Target::Address {
            address: named.address,
            form: Form::Name,
            symbol: named.symbol,
        }));
    }
    if let Some(name) = text.strip_prefix("import:")
        && let Some(import) = lookup.import(name)?
    {
        return Ok(Some(Target::Import(import)));
    }
    if let Some(digits) = text.strip_prefix("sub_")
        && !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
        && let Ok(value) = u64::from_str_radix(digits, 16)
    {
        return Ok(address(value, Form::Sub));
    }
    if let Some((section, offset)) = text.rsplit_once(':')
        && !section.is_empty()
        && let Some((offset, _)) = number(offset, true)
    {
        let Some((start, size)) = lookup.section(section)? else {
            return Err(ResolveError::UnknownSection {
                name: section.to_string(),
                suggestions: Vec::new(),
            });
        };
        if offset >= size {
            return Err(ResolveError::Invalid(format!(
                "offset {offset:#x} is past the end of section `{section}` ({size:#x} bytes)"
            )));
        }
        let value = start.checked_add(offset).ok_or_else(|| {
            ResolveError::Invalid("the expression leaves the 64-bit address space".into())
        })?;
        return Ok(address(value, Form::Section));
    }
    if let Some((value, form)) = number(text, true) {
        return Ok(address(value, form));
    }
    Ok(None)
}

/// The error for a text that is no base.
fn unknown(text: &str) -> ResolveError {
    match text.strip_prefix("import:") {
        Some(name) if !name.is_empty() => ResolveError::UnknownImport {
            name: name.to_string(),
            suggestions: Vec::new(),
        },
        _ => ResolveError::UnknownName {
            name: text.to_string(),
            suggestions: Vec::new(),
        },
    }
}

/// What `expr` stands for. The errors carry no suggestions: the caller
/// knows which names the expression could have meant.
pub fn evaluate(expr: &str, lookup: &dyn Lookup) -> Result<Target, ResolveError> {
    let invalid = |message: &str| ResolveError::Invalid(message.to_string());
    if expr.len() > MAX_EXPR_BYTES {
        return Err(ResolveError::Invalid(format!(
            "the expression is longer than {MAX_EXPR_BYTES} bytes"
        )));
    }
    let expr = expr.trim();
    if expr.is_empty() {
        return Err(invalid("the expression is empty"));
    }
    // The whole text first: a name can hold an operator.
    let whole = match base(expr, lookup) {
        Ok(Some(target)) => return Ok(target),
        Ok(None) => None,
        // A number that does not parse, an unknown section or an offset
        // past a section may still be a base and an offset.
        Err(error @ (ResolveError::Invalid(_) | ResolveError::UnknownSection { .. })) => {
            Some(error)
        }
        Err(error) => return Err(error),
    };
    // A sign and a number is no address.
    if let Some(rest) = expr.strip_prefix(['+', '-'])
        && number_led(rest.trim())
    {
        return Err(invalid("the expression starts with an operator"));
    }
    let Some((left, minus, offset)) = split_offset(expr)? else {
        return Err(whole.unwrap_or_else(|| unknown(expr)));
    };
    let (offset, _) = number(offset, true)
        .ok_or_else(|| ResolveError::Invalid(format!("`{offset}` is not a number of 64 bits")))?;
    let (address, form) = match base(left, lookup)? {
        Some(Target::Address { address, form, .. }) => (address, form),
        Some(Target::Import(_)) => {
            return Err(invalid("an import has no address to add an offset to"));
        }
        // `_main+-4`, `_main++4`, `_main+4+4`: one operator, one offset.
        None if left.ends_with(['+', '-']) || split_offset(left)?.is_some() => {
            return Err(invalid("the expression takes one offset"));
        }
        None => return Err(unknown(left)),
    };
    let address = if minus {
        address.checked_sub(offset)
    } else {
        address.checked_add(offset)
    };
    Ok(Target::Address {
        address: address
            .ok_or_else(|| invalid("the expression leaves the 64-bit address space"))?,
        form,
        symbol: false,
    })
}

// ---------------------------------------------------------------------
// Suggestions.

/// The optimal-string-alignment distance of two texts when it is at most
/// `limit` (insert, delete, replace, or swap two neighbours).
///
/// A common start and a common end do not change the distance and are
/// dropped, and only the cells within `limit` of the diagonal are
/// computed, so the work is `O(limit * length)` and, for names that share
/// a long prefix, about that of the part where they differ.
fn distance_within(left: &[char], right: &[char], limit: usize) -> Option<usize> {
    if left.len().abs_diff(right.len()) > limit {
        return None;
    }
    let head = left.iter().zip(right).take_while(|(a, b)| a == b).count();
    let (left, right) = (&left[head..], &right[head..]);
    let tail = left
        .iter()
        .rev()
        .zip(right.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (left, right) = (&left[..left.len() - tail], &right[..right.len() - tail]);
    let (n, m) = (left.len(), right.len());
    if n == 0 || m == 0 {
        return Some(n.max(m)).filter(|distance| *distance <= limit);
    }
    // Outside the band every cell is more than `limit`.
    let far = limit + 1;
    let width = m + 1;
    let mut before = vec![far; width];
    let mut last = vec![far; width];
    for (j, cell) in last.iter_mut().enumerate().take(limit.min(m) + 1) {
        *cell = j;
    }
    let mut row = vec![far; width];
    for i in 1..=n {
        let low = i.saturating_sub(limit).max(1);
        let high = (i + limit).min(m);
        if low > high {
            return None;
        }
        row[low - 1] = if low == 1 { i.min(far) } else { far };
        let mut least = row[low - 1];
        for j in low..=high {
            let replace = usize::from(left[i - 1] != right[j - 1]);
            let mut cost = (last[j] + 1).min(row[j - 1] + 1).min(last[j - 1] + replace);
            if i > 1 && j > 1 && left[i - 1] == right[j - 2] && left[i - 2] == right[j - 1] {
                cost = cost.min(before[j - 2] + 1);
            }
            let cost = cost.min(far);
            row[j] = cost;
            least = least.min(cost);
        }
        if high < m {
            row[high + 1] = far;
        }
        if least > limit {
            return None;
        }
        std::mem::swap(&mut before, &mut last);
        std::mem::swap(&mut last, &mut row);
    }
    Some(last[m]).filter(|distance| *distance <= limit)
}

/// Whether a suggestion pass runs for `query` at all.
fn suggestible(query: &str) -> bool {
    !query.is_empty() && query.len() <= MAX_SUGGESTION_TEXT
}

/// The names nearest to `query`, at most [`MAX_SUGGESTIONS`], best first.
///
/// A candidate is `(group, text, shown)`: `text` is compared and `shown`
/// is the answer. Kept are a text that equals the query ignoring ASCII
/// case, one within a small edit distance (1 for a query of up to 5
/// characters, 2 up to 12, 3 above), and one that contains a query of 4
/// characters or more. They rank in that order, then by distance or
/// length, group and name. The work is bounded: a query over 256 bytes is
/// answered before the first candidate is read, at most
/// `bound` candidates are pulled from `candidates` (the
/// pass stops pulling at the bound, or earlier once five texts equal the
/// query ignoring case, which nothing can outrank), and a text over 256
/// characters is skipped.
pub fn suggest<I>(query: &str, candidates: I, bound: usize) -> Vec<String>
where
    I: IntoIterator<Item = (u8, String, String)>,
{
    if !suggestible(query) {
        return Vec::new();
    }
    let wanted: Vec<char> = query.chars().collect();
    let limit = match wanted.len() {
        0..=5 => 1,
        6..=12 => 2,
        _ => 3,
    };
    // (class, distance or length, group, shown)
    let mut best: Vec<(u8, usize, u8, String)> = Vec::new();
    let mut text_chars: Vec<char> = Vec::new();
    for (group, text, shown) in candidates.into_iter().take(bound) {
        if text == query || text.len() > MAX_SUGGESTION_TEXT * 4 {
            continue;
        }
        let score = if text.eq_ignore_ascii_case(query) {
            Some((0, 0))
        } else {
            text_chars.clear();
            text_chars.extend(text.chars());
            if text_chars.len() > MAX_SUGGESTION_TEXT {
                None
            } else if let Some(distance) = distance_within(&wanted, &text_chars, limit) {
                Some((1, distance))
            } else if wanted.len() >= 4 && text.contains(query) {
                Some((2, text_chars.len()))
            } else {
                None
            }
        };
        let Some((class, value)) = score else {
            continue;
        };
        let entry = (class, value, group, shown);
        if best.len() == MAX_SUGGESTIONS && best.last().is_some_and(|worst| *worst <= entry) {
            continue;
        }
        if best.iter().any(|kept| kept.3 == entry.3) {
            if let Some(kept) = best.iter_mut().find(|kept| kept.3 == entry.3)
                && entry < *kept
            {
                *kept = entry;
            }
        } else {
            best.push(entry);
        }
        best.sort();
        best.truncate(MAX_SUGGESTIONS);
        // Five answers of the best class and distance: nothing improves
        // them.
        if best.len() == MAX_SUGGESTIONS && best.iter().all(|kept| (kept.0, kept.1) == (0, 0)) {
            break;
        }
    }
    best.into_iter().map(|entry| entry.3).collect()
}

/// [`suggest`] over plain names that are all in memory: every name is
/// examined (up to [`MAX_LISTED_NAMES`]).
pub fn suggest_names<'a>(query: &str, names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    suggest(
        query,
        names
            .into_iter()
            .map(|name| (0, name.to_string(), name.to_string())),
        MAX_LISTED_NAMES,
    )
}

// ---------------------------------------------------------------------
// The project.

/// Which names an expression could have meant, for the suggestions of a
/// not-found error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameSpace {
    /// Functions, symbols, imports and sections.
    All,
    /// Functions only: the expression selects a function.
    Functions,
}

/// A function as either source has it.
#[derive(Debug, Clone)]
struct Start {
    address: u64,
    source_id: i64,
    /// The current name.
    name: Option<String>,
}

enum Functions {
    Index(Nav),
    /// Sorted by address, then source.
    Facts(Vec<FunctionSummary>),
}

#[derive(Debug, Clone)]
struct Section {
    key: String,
    kind: String,
    start: u64,
    end: u64,
}

impl Section {
    fn short(&self) -> &str {
        self.key.split_once(',').map_or(&self.key, |(_, name)| name)
    }

    fn at(&self, address: u64) -> SectionAt {
        SectionAt {
            name: self.key.replacen(',', ":", 1),
            segment: self
                .key
                .split_once(',')
                .map(|(segment, _)| segment.to_string()),
            key: self.key.clone(),
            start: self.start,
            end: self.end,
            offset: address - self.start,
        }
    }
}

/// What the seeds of one function say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Seeds {
    /// The smallest symbol-table name.
    pub symbol_name: Option<String>,
    /// The largest symbol size; 0 for none.
    pub symbol_size: u64,
    /// The seed tags, sorted, once each.
    pub tags: Vec<String>,
}

/// A string the analysis recorded, and where in it an address lies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StringAt {
    pub string: NavString,
    pub offset: u64,
}

/// The resolver of one project. See the module text.
pub struct Resolver<'a> {
    store: &'a SqliteStore,
    functions: Functions,
    sections: Vec<Section>,
}

impl<'a> Resolver<'a> {
    /// Open the resolver of `store`'s project on its navigation index,
    /// brought up to date first ([`super::open_for_reader`]). An index
    /// that cannot be had or read is the error, never a reason to read the
    /// facts: for that, [`Resolver::open_on_facts`] is the explicit way.
    pub fn open(store: &'a SqliteStore) -> Result<Self, StoreError> {
        let mut nav = super::open_for_reader(store)?;
        // An index that opens but cannot be read is damaged: it is built
        // again once, and the read is made on that one.
        if let Err(error) = nav.function_count(None) {
            match nav.report(error) {
                StoreError::IndexDamaged(_) => {
                    drop(nav);
                    nav = super::open_for_reader(store)?;
                    nav.function_count(None)
                        .map_err(|error| nav.report(error))?;
                }
                other => return Err(other),
            }
        }
        Self::over(store, Some(nav))
    }

    /// `result`, which a read of this resolver made: damage of the index
    /// in it is [`StoreError::IndexDamaged`], and the index is invalidated
    /// so that the next open builds it again. A resolver that is open
    /// cannot take its index back and retry in place.
    fn reported<T>(&self, result: Result<T, StoreError>) -> Result<T, StoreError> {
        match (&self.functions, result) {
            (Functions::Index(nav), Err(error)) => Err(nav.report(error)),
            (_, result) => result,
        }
    }

    /// Open the resolver on the navigation index only: the reason when
    /// there is no fresh index that can be read. Never builds one.
    pub fn open_indexed(store: &'a SqliteStore) -> Result<Result<Self, NotReady>, StoreError> {
        Ok(match open_fresh(store)? {
            Ok(nav) if nav.function_count(None).is_ok() => Ok(Self::over(store, Some(nav))?),
            // An index that opens but cannot be read is damaged.
            Ok(_) => Err(NotReady::Stale),
            Err(reason) => Err(reason),
        })
    }

    /// Open the resolver on the facts, whatever the state of the index.
    pub fn open_on_facts(store: &'a SqliteStore) -> Result<Self, StoreError> {
        Self::over(store, None)
    }

    fn over(store: &'a SqliteStore, index: Option<Nav>) -> Result<Self, StoreError> {
        let functions = match index {
            Some(nav) => Functions::Index(nav),
            None => Functions::Facts(function_summaries(store)?),
        };
        let mut sections: Vec<Section> = Vec::new();
        let mut statement = store.connection().prepare(
            "SELECT o.key, f.payload FROM objects o
             JOIN facts f ON f.source_id = o.source_id AND f.object_id = o.object_id
             WHERE o.kind = 'section' AND f.kind = 'byte_class'
             ORDER BY f.source_id, f.fact_id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (key, payload) = row?;
            // `kind|0xSTART-0xEND|exec=N`
            let mut parts = payload.split('|');
            let kind = parts.next().unwrap_or_default().to_string();
            let Some((start, end)) = parts
                .next()
                .and_then(|range| range.split_once('-'))
                .and_then(|(start, end)| {
                    Some((super::parse_address(start)?, super::parse_address(end)?))
                })
            else {
                continue;
            };
            if end > start && !sections.iter().any(|section| section.key == key) {
                sections.push(Section {
                    key,
                    kind,
                    start,
                    end,
                });
            }
        }
        drop(statement);
        Ok(Self {
            store,
            functions,
            sections,
        })
    }

    /// Run `read` on the navigation index of this resolver; `None` when it
    /// reads the facts. Damage of the index found by `read` invalidates the
    /// index, and `read` runs once more on the index built again
    /// ([`super::read_for_reader`]); damage the second time is
    /// [`StoreError::IndexDamaged`]. `read` may run up to three times (once
    /// on this resolver's index, then within [`super::read_for_reader`]),
    /// so it must have no effects that cannot be repeated.
    pub fn read_index<T>(
        &self,
        mut read: impl FnMut(&Nav) -> Result<T, StoreError>,
    ) -> Option<Result<T, StoreError>> {
        let Functions::Index(nav) = &self.functions else {
            return None;
        };
        Some(match read(nav).map_err(|error| nav.report(error)) {
            Err(StoreError::IndexDamaged(_)) => super::read_for_reader(self.store, read),
            other => other,
        })
    }

    /// The navigation index this resolver reads; `None` when it reads the
    /// facts. A reader of it that cannot retry reports an error through
    /// [`Nav::report`]; one that can uses [`Resolver::read_index`].
    pub fn index(&self) -> Option<&Nav> {
        match &self.functions {
            Functions::Index(nav) => Some(nav),
            Functions::Facts(_) => None,
        }
    }

    /// The payloads of the facts of `fact` kind on one object, with their
    /// sources, by source and then in the order they were written.
    fn object_facts(
        &self,
        kind: &str,
        key: &str,
        fact: &str,
    ) -> Result<Vec<(i64, String)>, StoreError> {
        let mut statement = self.store.connection().prepare_cached(
            "SELECT f.source_id, f.payload FROM objects o
             JOIN facts f ON f.source_id = o.source_id AND f.object_id = o.object_id
             WHERE o.kind = ?1 AND o.key = ?2 AND f.kind = ?3
             ORDER BY f.source_id, f.fact_id",
        )?;
        let rows = statement.query_map([kind, key, fact], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The keys of the objects of one kind, in order, once each.
    fn object_keys(&self, kind: &str, limit: usize) -> Result<Vec<String>, StoreError> {
        let mut statement = self.store.connection().prepare_cached(
            "SELECT DISTINCT key FROM objects WHERE kind = ?1 ORDER BY key LIMIT ?2",
        )?;
        let rows = statement.query_map(rusqlite::params![kind, limit as i64], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Up to `limit` keys of the objects of one kind that start with
    /// `prefix`.
    fn object_keys_with_prefix(
        &self,
        kind: &str,
        prefix: &str,
        limit: usize,
    ) -> Result<Vec<String>, StoreError> {
        let upper = format!("{prefix}\u{10FFFF}");
        let mut statement = self.store.connection().prepare_cached(
            "SELECT DISTINCT key FROM objects WHERE kind = ?1 AND key >= ?2 AND key < ?3
             ORDER BY key LIMIT ?4",
        )?;
        let rows = statement.query_map(
            rusqlite::params![kind, prefix, upper, limit as i64],
            |row| row.get(0),
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// What the seeds of the function at `address` in `source_id` say.
    pub fn seeds(&self, address: u64, source_id: i64) -> Result<Seeds, StoreError> {
        let mut seeds = Seeds::default();
        for (source, payload) in self.object_facts("function", &format!("{address:#x}"), "seed")? {
            if source != source_id {
                continue;
            }
            let mut parts = payload.split('|');
            let tag = parts.next().unwrap_or(&payload);
            if !seeds.tags.iter().any(|known| known == tag) {
                seeds.tags.push(tag.to_string());
            }
            if tag != SEED_SYMBOL_TABLE {
                continue;
            }
            for part in parts {
                if let Some(name) = part.strip_prefix("name=") {
                    if seeds.symbol_name.as_deref().is_none_or(|old| name < old) {
                        seeds.symbol_name = Some(name.to_string());
                    }
                } else if let Some(size) = part.strip_prefix("size=") {
                    seeds.symbol_size = seeds.symbol_size.max(size.parse().unwrap_or(0));
                }
            }
        }
        seeds.tags.sort();
        Ok(seeds)
    }

    /// The stored bound of the function at `address` in `source_id`: the
    /// widest, the first written among equals.
    pub fn bound(&self, address: u64, source_id: i64) -> Result<Option<String>, StoreError> {
        let mut best: Option<(u64, String)> = None;
        for (source, payload) in
            self.object_facts("function", &format!("{address:#x}"), "function_bound")?
        {
            if source != source_id {
                continue;
            }
            let width = bound_range(&payload).map_or(0, |(start, end)| end - start);
            if best.as_ref().is_none_or(|(old, _)| width > *old) {
                best = Some((width, payload));
            }
        }
        Ok(best.map(|(_, payload)| payload))
    }

    /// The functions whose current name is `name`.
    fn functions_named(&self, name: &str) -> Result<Vec<Candidate>, StoreError> {
        self.reported(self.functions_named_unreported(name))
    }

    fn functions_named_unreported(&self, name: &str) -> Result<Vec<Candidate>, StoreError> {
        match &self.functions {
            Functions::Facts(functions) => Ok(functions
                .iter()
                .filter(|function| function.name.as_deref() == Some(name))
                .map(|function| Candidate {
                    address: function.address,
                    source_id: function.source_id,
                })
                .collect()),
            Functions::Index(nav) => {
                if name.contains('\0') {
                    return Ok(Vec::new());
                }
                let mut found = Vec::new();
                let mut after = FunctionCursor {
                    address: 0,
                    source_id: i64::MIN,
                };
                loop {
                    let page = nav.functions_by_name(Some((name, after)), 256)?;
                    let full = page.len() == 256;
                    for function in page {
                        if function.name.as_deref() != Some(name) {
                            return Ok(found);
                        }
                        after = function.cursor();
                        found.push(Candidate {
                            address: function.address,
                            source_id: function.source_id,
                        });
                    }
                    if !full {
                        return Ok(found);
                    }
                }
            }
        }
    }

    /// The renamed functions whose symbol name is `name`.
    fn renamed_from(&self, name: &str) -> Result<Vec<Candidate>, StoreError> {
        self.reported(self.renamed_from_unreported(name))
    }

    fn renamed_from_unreported(&self, name: &str) -> Result<Vec<Candidate>, StoreError> {
        match &self.functions {
            Functions::Facts(functions) => Ok(functions
                .iter()
                .filter(|function| {
                    function.symbol_name.as_deref() == Some(name)
                        && function.name != function.symbol_name
                })
                .map(|function| Candidate {
                    address: function.address,
                    source_id: function.source_id,
                })
                .collect()),
            Functions::Index(nav) => {
                let mut found = Vec::new();
                for annotation in nav.annotations()? {
                    if annotation.kind != "rename" || annotation.value == name {
                        continue;
                    }
                    let Some(address) = annotation
                        .object
                        .strip_prefix("function:")
                        .and_then(super::parse_address)
                    else {
                        continue;
                    };
                    // The rename names the functions at the address; each
                    // source's symbol name is its own.
                    let mut after = None;
                    while let Some(function) = self.start_after(nav, address, after)? {
                        after = Some(function.source_id);
                        if self
                            .seeds(address, function.source_id)?
                            .symbol_name
                            .as_deref()
                            == Some(name)
                        {
                            found.push(Candidate {
                                address,
                                source_id: function.source_id,
                            });
                        }
                    }
                }
                found.sort();
                found.dedup();
                Ok(found)
            }
        }
    }

    /// The function at `address` of the lowest source after `after`.
    fn start_after(
        &self,
        nav: &Nav,
        address: u64,
        after: Option<i64>,
    ) -> Result<Option<Start>, StoreError> {
        let cursor = match (after, address.checked_sub(1)) {
            (Some(source_id), _) => Some(FunctionCursor { address, source_id }),
            (None, Some(before)) => Some(FunctionCursor {
                address: before,
                source_id: i64::MAX,
            }),
            (None, None) => None,
        };
        Ok(nav
            .functions(cursor, None, 1)?
            .into_iter()
            .next()
            .filter(|function| function.address == address)
            .map(|function| Start {
                address,
                source_id: function.source_id,
                name: function.name,
            }))
    }

    /// The symbols named `name` that are objects of the project.
    fn symbols_named(&self, name: &str) -> Result<Vec<Candidate>, StoreError> {
        // `kind|0xADDRESS|size=N`
        Ok(self
            .object_facts("symbol", name, "symbol")?
            .into_iter()
            .filter_map(|(source_id, payload)| {
                let address = super::parse_address(payload.split('|').nth(1)?)?;
                Some(Candidate { address, source_id })
            })
            .collect())
    }

    /// The function that starts last at or before `address`; of the
    /// lowest source when several sources have one there.
    fn start_at_or_before(&self, address: u64) -> Result<Option<Start>, StoreError> {
        self.reported(self.start_at_or_before_unreported(address))
    }

    fn start_at_or_before_unreported(&self, address: u64) -> Result<Option<Start>, StoreError> {
        match &self.functions {
            Functions::Index(nav) => {
                Ok(nav.function_at_or_before(address)?.map(|function| Start {
                    address: function.address,
                    source_id: function.source_id,
                    name: function.name,
                }))
            }
            Functions::Facts(functions) => {
                let Some(last) = functions
                    .partition_point(|function| function.address <= address)
                    .checked_sub(1)
                else {
                    return Ok(None);
                };
                let start = functions[last].address;
                let first = functions.partition_point(|function| function.address < start);
                let function = &functions[first];
                Ok(Some(Start {
                    address: function.address,
                    source_id: function.source_id,
                    name: function.name.clone(),
                }))
            }
        }
    }

    /// The current name of the function that starts at `address`.
    pub fn function_name(&self, address: u64) -> Result<Option<String>, StoreError> {
        Ok(self
            .start_at_or_before(address)?
            .filter(|start| start.address == address)
            .and_then(|start| start.name))
    }

    /// The section that holds `address`. Where two hold it (an ELF
    /// `.tbss` lies over the section after it), a thread-local section
    /// without bytes comes last and a section of a known kind first.
    fn section_at(&self, address: u64) -> Option<&Section> {
        self.sections
            .iter()
            .filter(|section| (section.start..section.end).contains(&address))
            .min_by_key(|section| {
                let name = section.key.as_str();
                (
                    name == ".tbss" || name.starts_with(".tbss."),
                    section.kind == "other",
                )
            })
    }

    /// The function that holds `address`: the one that starts last at or
    /// before it, when the address is inside the symbol's size, or, for a
    /// symbol without a size, when the address is the start or the start
    /// lies in the section that holds the address. The stored bound is
    /// not used: it can end at the first return.
    fn function_at(
        &self,
        address: u64,
        section: Option<&Section>,
    ) -> Result<Option<FunctionAt>, StoreError> {
        let Some(start) = self.start_at_or_before(address)? else {
            return Ok(None);
        };
        let seeds = self.seeds(start.address, start.source_id)?;
        let offset = address - start.address;
        let inside = match seeds.symbol_size {
            0 => {
                offset == 0
                    || section.is_some_and(|section| {
                        (section.start..section.end).contains(&start.address)
                    })
            }
            size => offset < size,
        };
        if !inside {
            return Ok(None);
        }
        let rename = start
            .name
            .filter(|name| seeds.symbol_name.as_ref() != Some(name));
        Ok(Some(FunctionAt {
            address: start.address,
            source_id: start.source_id,
            name: seeds.symbol_name,
            rename,
            offset,
        }))
    }

    /// The context of an address: its function and its section.
    pub fn locate(&self, address: u64) -> Result<Resolved, StoreError> {
        let section = self.section_at(address);
        let function = self.function_at(address, section)?;
        let kind = match (&function, section) {
            (Some(function), _) if function.offset == 0 => Kind::Function,
            (Some(_), _) => Kind::InFunction,
            (None, Some(_)) => Kind::Section,
            (None, None) => Kind::Unmapped,
        };
        Ok(Resolved {
            form: Form::Hex,
            kind,
            address: Some(address),
            function,
            section: section.map(|section| section.at(address)),
            import: None,
        })
    }

    /// What `expr` stands for in the project, and its context. `space`
    /// says which names a not-found error suggests.
    pub fn resolve(&self, expr: &str, space: NameSpace) -> Result<Resolved, ResolveError> {
        let target = evaluate(expr, self).map_err(|error| self.with_suggestions(error, space))?;
        match target {
            Target::Import(import) => Ok(Resolved {
                form: Form::Import,
                kind: Kind::Import,
                address: None,
                function: None,
                section: None,
                import: Some(import),
            }),
            Target::Address {
                address,
                form,
                symbol,
            } => {
                let mut resolved = self.locate(address)?;
                resolved.form = form;
                if symbol && resolved.function.is_none() {
                    resolved.kind = Kind::Symbol;
                }
                Ok(resolved)
            }
        }
    }

    /// The names of `kind` (a function, symbol or import) that a
    /// suggestion pass for `query` examines, within `share` of the
    /// index's budget.
    ///
    /// Without the index all the names of the facts are in memory, and
    /// every one is examined, up to [`MAX_LISTED_NAMES`]. With it the
    /// names are chosen, and a name can be missed:
    ///
    /// - a symbol or an import kind that has no more names than the
    ///   share is read whole, and nothing is missed;
    /// - otherwise, up to a half of the share is names that start with a
    ///   prefix of the query, longest prefix first (a range of the
    ///   function-name index, or of the `objects` index): a typo at
    ///   position `p` leaves the prefix of `p` characters intact, so it
    ///   is found when that prefix holds at most `MAX_PREFIX_ROWS`
    ///   names (and the half has room for them). The rest is names that contain a piece of the
    ///   query, from the trigram table ([`Nav::names_containing_pieces`],
    ///   which lists what it misses). Only the [`MAX_PROBES`] longest
    ///   prefixes are tried, and the probes stop at the first prefix that
    ///   fills its rows (a shorter one holds the same names and more). For
    ///   a query of 1 or 2 characters the prefix probes also try the query
    ///   in lower and in upper case, but not after a prefix that filled
    ///   its rows, so for a short query on a large project the case
    ///   variants are skipped and names that differ in case are missed;
    ///   the prefix of one character holds too many names to be read
    ///   whole. The pass is partial, and the "did you mean" it prints
    ///   does not say so.
    fn names_near(&self, query: &str, kind: NameKind, share: usize) -> Vec<String> {
        let nav = match &self.functions {
            Functions::Index(nav) => nav,
            Functions::Facts(functions) if kind == NameKind::Function => {
                return functions
                    .iter()
                    .filter_map(|function| function.name.clone())
                    .take(MAX_LISTED_NAMES)
                    .collect();
            }
            Functions::Facts(_) => {
                return self
                    .object_keys(kind.as_str(), MAX_LISTED_NAMES)
                    .unwrap_or_default();
            }
        };
        if share == 0 || query.is_empty() {
            return Vec::new();
        }
        if kind != NameKind::Function {
            // `LIMIT` one more than the share: more names than that is
            // not "all of them".
            if let Ok(keys) = self.object_keys(kind.as_str(), share + 1)
                && keys.len() <= share
            {
                return keys;
            }
        }
        let chars: Vec<char> = query.chars().collect();
        let mut prefixes: Vec<String> = (1..=chars.len())
            .rev()
            .take(MAX_PROBES)
            .map(|length| chars[..length].iter().collect())
            .collect();
        if chars.len() < 3 {
            for variant in [query.to_ascii_lowercase(), query.to_ascii_uppercase()] {
                if variant != query {
                    prefixes.push(variant);
                }
            }
        }
        let mut names: Vec<String> = Vec::new();
        let mut seen: std::collections::HashSet<String> = Default::default();
        let half = share - share / 2;
        let mut left = half;
        for prefix in prefixes {
            if left == 0 {
                break;
            }
            let want = left.min(MAX_PREFIX_ROWS);
            let rows = if kind == NameKind::Function {
                nav.function_names_with_prefix(&prefix, want)
            } else {
                self.object_keys_with_prefix(kind.as_str(), &prefix, want)
            }
            .unwrap_or_default();
            let full = rows.len() == want;
            left = left.saturating_sub(rows.len());
            names.extend(rows.into_iter().filter(|row| seen.insert(row.clone())));
            // A shorter prefix names the names of this one and more: it
            // is full as well.
            if full {
                break;
            }
        }
        // What the prefixes did not use goes to the pieces.
        let pieces = nav
            .names_containing_pieces(query, kind, share - (half - left))
            .unwrap_or_default();
        names.extend(pieces.into_iter().filter(|row| seen.insert(row.clone())));
        names
    }

    /// The first of `suggestions` that the resolver takes in the form it
    /// is printed in, or as an import, or as the start of a section.
    fn accepted(&self, suggestion: String) -> Option<String> {
        let takes = |expr: &str| match evaluate(expr, self) {
            Ok(_) | Err(ResolveError::Ambiguous { .. }) => true,
            Err(_) => false,
        };
        let import = format!("import:{suggestion}");
        let section = format!("{suggestion}:0x0");
        if takes(&suggestion) {
            Some(suggestion)
        } else if takes(&import) {
            Some(import)
        } else if takes(&section) {
            Some(section)
        } else {
            None
        }
    }

    fn with_suggestions(&self, error: ResolveError, space: NameSpace) -> ResolveError {
        // A failed read for a suggestion leaves the error without one.
        let plain = |group: u8, names: Vec<String>| {
            names
                .into_iter()
                .map(move |name| (group, name.clone(), name))
        };
        match error {
            ResolveError::UnknownName { name, .. } => {
                // The query is checked before any name is read. With the
                // index the groups share one budget of names: sections
                // (in memory) first, then imports, symbols and functions
                // each a share of what is left, functions the rest.
                let mut candidates: Vec<(u8, String, String)> = Vec::new();
                if suggestible(&name) {
                    let mut left = MAX_SUGGESTION_NAMES;
                    if space == NameSpace::All {
                        let sections = self.sections.iter().take(left);
                        candidates.extend(plain(3, sections.map(|s| s.key.clone()).collect()));
                        left -= candidates.len();
                        for (group, kind, parts) in
                            [(2, NameKind::Import, 3), (1, NameKind::Symbol, 2)]
                        {
                            let found = self.names_near(&name, kind, left / parts);
                            left = left.saturating_sub(found.len());
                            candidates.extend(plain(group, found));
                        }
                    }
                    candidates.extend(plain(0, self.names_near(&name, NameKind::Function, left)));
                }
                // Only a name the resolver takes is suggested.
                let bound = match &self.functions {
                    Functions::Index(_) => MAX_SUGGESTION_NAMES,
                    Functions::Facts(_) => MAX_LISTED_NAMES,
                };
                let suggestions = suggest(&name, candidates, bound)
                    .into_iter()
                    .filter_map(|suggestion| self.accepted(suggestion))
                    .collect();
                ResolveError::UnknownName { name, suggestions }
            }
            ResolveError::UnknownImport { name, .. } => {
                let suggestions = match space {
                    NameSpace::All if suggestible(&name) => {
                        let keys = self.names_near(&name, NameKind::Import, MAX_SUGGESTION_NAMES);
                        let bound = match &self.functions {
                            Functions::Index(_) => MAX_SUGGESTION_NAMES,
                            Functions::Facts(_) => MAX_LISTED_NAMES,
                        };
                        suggest(
                            &name,
                            keys.into_iter().map(|key| {
                                let shown = format!("import:{key}");
                                (0, key, shown)
                            }),
                            bound,
                        )
                    }
                    _ => Vec::new(),
                };
                ResolveError::UnknownImport { name, suggestions }
            }
            ResolveError::UnknownSection { name, .. } => {
                let suggestions = match space {
                    NameSpace::All => suggest(
                        &name,
                        self.sections.iter().flat_map(|section| {
                            [
                                (0, section.key.clone(), section.key.clone()),
                                (0, section.short().to_string(), section.key.clone()),
                            ]
                        }),
                        MAX_LISTED_NAMES,
                    ),
                    NameSpace::Functions => Vec::new(),
                };
                ResolveError::UnknownSection { name, suggestions }
            }
            other => other,
        }
    }

    /// The recorded string that holds `address`.
    pub fn string_at(&self, address: u64) -> Result<Option<StringAt>, StoreError> {
        self.reported(self.string_at_unreported(address))
    }

    fn string_at_unreported(&self, address: u64) -> Result<Option<StringAt>, StoreError> {
        let string = match &self.functions {
            Functions::Index(nav) => nav.string_at_or_before(address)?,
            Functions::Facts(_) => {
                let mut strings: BTreeMap<u64, (String, u64)> = BTreeMap::new();
                let mut classes: BTreeMap<u64, String> = BTreeMap::new();
                for fact in self.store.facts_of_kinds(&["string", "string_class"])? {
                    let Some(at) = fact
                        .object_id
                        .as_ref()
                        .and_then(|object| super::parse_address(object.key()))
                    else {
                        continue;
                    };
                    if at > address {
                        continue;
                    }
                    if fact.kind.as_str() == "string" {
                        let (encoding, len) =
                            fact.payload.split_once("|len=").unwrap_or(("utf8", "0"));
                        strings.insert(at, (encoding.to_string(), len.parse().unwrap_or(0)));
                    } else {
                        classes.insert(at, fact.payload);
                    }
                }
                strings.pop_last().map(|(at, (encoding, len))| NavString {
                    address: at,
                    encoding,
                    len,
                    class: classes.remove(&at),
                })
            }
        };
        Ok(string
            .filter(|string| address - string.address < string.len.max(1))
            .map(|string| StringAt {
                offset: address - string.address,
                string,
            }))
    }
}

/// One address of a group of candidates; none; or the refusal of a name
/// that several addresses share.
fn one_address(name: &str, mut candidates: Vec<Candidate>) -> Result<Option<u64>, ResolveError> {
    candidates.sort();
    candidates.dedup();
    let Some(first) = candidates.first() else {
        return Ok(None);
    };
    if candidates
        .iter()
        .all(|candidate| candidate.address == first.address)
    {
        return Ok(Some(first.address));
    }
    let total = candidates.len();
    candidates.truncate(MAX_CANDIDATES);
    Err(ResolveError::Ambiguous {
        name: name.to_string(),
        total,
        candidates,
    })
}

impl Lookup for Resolver<'_> {
    /// A current function name, else the symbol name of a renamed
    /// function, else a symbol of the project. The first group that has
    /// the name answers.
    fn name(&self, name: &str) -> Result<Option<Named>, ResolveError> {
        let function = |address| {
            Some(Named {
                address,
                symbol: false,
            })
        };
        if let Some(address) = one_address(name, self.functions_named(name)?)? {
            return Ok(function(address));
        }
        if let Some(address) = one_address(name, self.renamed_from(name)?)? {
            return Ok(function(address));
        }
        Ok(
            one_address(name, self.symbols_named(name)?)?.map(|address| Named {
                address,
                symbol: true,
            }),
        )
    }

    fn import(&self, name: &str) -> Result<Option<ImportAt>, ResolveError> {
        // `dylib=<library>|lazy=N|weak=N`
        Ok(self
            .object_facts("import", name, "import")?
            .into_iter()
            .next()
            .map(|(_, payload)| ImportAt {
                name: name.to_string(),
                library: payload
                    .split('|')
                    .find_map(|part| part.strip_prefix("dylib="))
                    .map(str::to_string),
            }))
    }

    /// A full name (`__TEXT,__text`, `__TEXT:__text`, `.text`), else the
    /// short name of one Mach-O section (`__text`).
    fn section(&self, name: &str) -> Result<Option<(u64, u64)>, ResolveError> {
        let range = |section: &Section| Some((section.start, section.end - section.start));
        let full = name.replacen(':', ",", 1);
        if let Some(section) = self
            .sections
            .iter()
            .find(|section| section.key == name || section.key == full)
        {
            return Ok(range(section));
        }
        let short: Vec<&Section> = self
            .sections
            .iter()
            .filter(|section| section.key.contains(',') && section.short() == name)
            .collect();
        match short.as_slice() {
            [] => Ok(None),
            [section] => Ok(range(section)),
            many => {
                let mut candidates: Vec<String> =
                    many.iter().map(|section| section.key.clone()).collect();
                candidates.sort();
                Err(ResolveError::AmbiguousSection {
                    name: name.to_string(),
                    candidates,
                })
            }
        }
    }
}

/// The range of a stored bound, `0xSTART-0xEND|…`, when it is ordered.
pub fn bound_range(payload: &str) -> Option<(u64, u64)> {
    let (start, end) = payload.split('|').next()?.split_once('-')?;
    let (start, end) = (super::parse_address(start)?, super::parse_address(end)?);
    (end > start).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `_main` 0x1000, `-[Foo bar:]` 0x2000, `operator+` 0x3000, the
    /// symbol `_table` 0x9000, `twice` at two addresses, `sub_10` 0x4000,
    /// `0deadh` 0x5000; the import `_malloc`; the sections `__TEXT,__text`
    /// (0x1000, 0x4000 bytes) and `__const` in two segments.
    struct Names;

    impl Lookup for Names {
        fn name(&self, name: &str) -> Result<Option<Named>, ResolveError> {
            let function = |address| {
                Ok(Some(Named {
                    address,
                    symbol: false,
                }))
            };
            match name {
                "_main" => function(0x1000),
                "-[Foo bar:]" => function(0x2000),
                "operator+" => function(0x3000),
                "sub_10" => function(0x4000),
                "0deadh" => function(0x5000),
                "_table" => Ok(Some(Named {
                    address: 0x9000,
                    symbol: true,
                })),
                "twice" => Err(ResolveError::Ambiguous {
                    name: name.to_string(),
                    total: 2,
                    candidates: Vec::new(),
                }),
                _ => Ok(None),
            }
        }

        fn import(&self, name: &str) -> Result<Option<ImportAt>, ResolveError> {
            Ok((name == "_malloc").then(|| ImportAt {
                name: name.to_string(),
                library: None,
            }))
        }

        fn section(&self, name: &str) -> Result<Option<(u64, u64)>, ResolveError> {
            match name {
                "__text" | "__TEXT:__text" => Ok(Some((0x1000, 0x4000))),
                "__const" => Err(ResolveError::AmbiguousSection {
                    name: name.to_string(),
                    candidates: Vec::new(),
                }),
                _ => Ok(None),
            }
        }
    }

    fn address(expr: &str) -> Option<(u64, Form)> {
        match evaluate(expr, &Names) {
            Ok(Target::Address { address, form, .. }) => Some((address, form)),
            _ => None,
        }
    }

    #[test]
    fn every_form_resolves() {
        for (expr, expected, form) in [
            ("0x1f00", 0x1f00, Form::Hex),
            ("0X1F00", 0x1f00, Form::Hex),
            ("7936", 0x1f00, Form::Decimal),
            ("1f00h", 0x1f00, Form::HexSuffix),
            ("0deadbeefH", 0xdead_beef, Form::HexSuffix),
            ("_main", 0x1000, Form::Name),
            ("_main+0x10", 0x1010, Form::Name),
            ("_main + 16", 0x1010, Form::Name),
            ("_main+10h", 0x1010, Form::Name),
            ("_main-4", 0xffc, Form::Name),
            ("  _main  ", 0x1000, Form::Name),
            ("-[Foo bar:]", 0x2000, Form::Name),
            ("-[Foo bar:]+8", 0x2008, Form::Name),
            ("operator+", 0x3000, Form::Name),
            ("operator++4", 0x3004, Form::Name),
            ("sub_1f00", 0x1f00, Form::Sub),
            ("sub_1f00+4", 0x1f04, Form::Sub),
            ("__text:0x40", 0x1040, Form::Section),
            ("__TEXT:__text:64", 0x1040, Form::Section),
            ("__text:40h", 0x1040, Form::Section),
            ("__text:0x40+4", 0x1044, Form::Section),
            ("0x1000+0x24", 0x1024, Form::Hex),
            ("0x1000-4", 0xffc, Form::Hex),
            ("1f00h+1", 0x1f01, Form::HexSuffix),
        ] {
            assert_eq!(address(expr), Some((expected, form)), "{expr}");
        }
    }

    #[test]
    fn a_real_name_wins_over_a_form() {
        // `sub_10` is a name, not 0x10; `0deadh` is a name, not 0xdead.
        assert_eq!(address("sub_10"), Some((0x4000, Form::Name)));
        assert_eq!(address("sub_10+4"), Some((0x4004, Form::Name)));
        assert_eq!(address("0deadh"), Some((0x5000, Form::Name)));
        // A number is never a name, and hex digits alone are no number.
        assert_eq!(address("4096"), Some((4096, Form::Decimal)));
        for name in [
            "add", "deadbeef", "face", "cafeh", "each", "h", "sub_", "sub_xyz",
        ] {
            assert!(
                matches!(
                    evaluate(name, &Names),
                    Err(ResolveError::UnknownName { name: unknown, .. }) if unknown == name
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn a_symbol_stays_a_symbol_until_an_offset_moves_it() {
        assert_eq!(
            evaluate("_table", &Names).ok(),
            Some(Target::Address {
                address: 0x9000,
                form: Form::Name,
                symbol: true
            })
        );
        assert_eq!(
            evaluate("_table+8", &Names).ok(),
            Some(Target::Address {
                address: 0x9008,
                form: Form::Name,
                symbol: false
            })
        );
    }

    #[test]
    fn imports_have_no_address() {
        assert!(matches!(
            evaluate("import:_malloc", &Names),
            Ok(Target::Import(import)) if import.name == "_malloc"
        ));
        assert!(matches!(
            evaluate("import:_malloc+4", &Names),
            Err(ResolveError::Invalid(_))
        ));
        assert!(matches!(
            evaluate("import:_free", &Names),
            Err(ResolveError::UnknownImport { name, .. }) if name == "_free"
        ));
    }

    #[test]
    fn malformed_expressions_are_invalid() {
        let long = format!("_main+0x{}", "0".repeat(MAX_EXPR_BYTES));
        for expr in [
            "",
            "   ",
            "_main+",
            "_main+0xzz",
            "0xzz",
            "0x",
            "-4",
            "+4",
            "+0x4",
            "_main+-4",
            "_main++4",
            "_main+4+4",
            "_main-4-4",
            "0xffffffffffffffff+1",
            "0x10-0x11",
            "_main+0xffffffffffffffff",
            "0x1ffffffffffffffff",
            "18446744073709551616",
            "__text:0x4000",
            "__text:0xffffffffffffffff",
            long.as_str(),
        ] {
            assert!(
                matches!(evaluate(expr, &Names), Err(ResolveError::Invalid(_))),
                "{expr}: {:?}",
                evaluate(expr, &Names)
            );
        }
        let longest = format!(
            "_main+0x{}4",
            "0".repeat(MAX_EXPR_BYTES - "_main+0x4".len())
        );
        assert_eq!(address(&longest), Some((0x1004, Form::Name)));
    }

    #[test]
    fn unknown_and_ambiguous_names() {
        assert!(matches!(
            evaluate("_nope", &Names),
            Err(ResolveError::UnknownName { name, .. }) if name == "_nope"
        ));
        // The base is what is unknown, not the whole text.
        assert!(matches!(
            evaluate("_nope+4", &Names),
            Err(ResolveError::UnknownName { name, .. }) if name == "_nope"
        ));
        for expr in ["twice", "twice+4"] {
            assert!(
                matches!(evaluate(expr, &Names), Err(ResolveError::Ambiguous { .. })),
                "{expr}"
            );
        }
        assert!(matches!(
            evaluate("__nowhere:4", &Names),
            Err(ResolveError::UnknownSection { name, .. }) if name == "__nowhere"
        ));
        assert!(matches!(
            evaluate("__const:4", &Names),
            Err(ResolveError::AmbiguousSection { .. })
        ));
    }

    fn near(query: &str, names: &[&str]) -> Vec<String> {
        suggest_names(query, names.iter().copied())
    }

    #[test]
    fn suggestions_are_the_nearest_names() {
        let names = [
            "_main",
            "_helper",
            "_exported_sum",
            "_puts",
            "-[Foo initWithFrame:]",
        ];
        // A swap, a missing character, another case.
        assert_eq!(near("_mian", &names), ["_main"]);
        assert_eq!(near("main", &names), ["_main"]);
        assert_eq!(near("_MAIN", &names), ["_main"]);
        assert_eq!(near("_exported_sun", &names), ["_exported_sum"]);
        // A part of a longer name.
        assert_eq!(near("initWithFrame", &names), ["-[Foo initWithFrame:]"]);
        // Nothing near, the name itself, an empty or a huge query.
        assert!(near("zzzzzzzz", &names).is_empty());
        assert!(near("_main", &names).is_empty());
        assert!(near("", &names).is_empty());
        assert!(near(&"a".repeat(MAX_SUGGESTION_TEXT + 1), &names).is_empty());
        // Short queries take one edit only.
        assert!(near("_mn", &names).is_empty());
    }

    #[test]
    fn suggestions_rank_and_stop_at_five() {
        let names = [
            "ab7", "ab6", "ab5", "ab4", "ab3", "ab2", "ab1", "AB", "xxabxx",
        ];
        // Equal but for case first, then distance 1 by name.
        assert_eq!(near("ab", &names), ["AB", "ab1", "ab2", "ab3", "ab4"]);
        // A name is suggested once.
        assert_eq!(near("_mian", &["_main", "_main", "_main"]), ["_main"]);
        // Distance before containment.
        assert_eq!(near("abcd", &["zzabcdzz", "abcx"]), ["abcx", "zzabcdzz"]);
    }

    #[test]
    fn distances() {
        let chars = |text: &str| text.chars().collect::<Vec<char>>();
        let distance = |a: &str, b: &str, limit| distance_within(&chars(a), &chars(b), limit);
        assert_eq!(distance("_mian", "_main", 1), Some(1));
        assert_eq!(distance("kitten", "sitting", 3), Some(3));
        assert_eq!(distance("kitten", "sitting", 2), None);
        assert_eq!(distance("", "ab", 2), Some(2));
        assert_eq!(distance("abc", "abc", 0), Some(0));
    }

    /// The banded distance agrees with the plain one on small alphabets,
    /// where swaps and shared starts and ends are common.
    #[test]
    fn banded_distance_matches_the_full_table() {
        fn full(left: &[char], right: &[char]) -> usize {
            let (n, m) = (left.len(), right.len());
            let mut d = vec![vec![0usize; m + 1]; n + 1];
            for (i, row) in d.iter_mut().enumerate() {
                row[0] = i;
            }
            for (j, cell) in d[0].iter_mut().enumerate() {
                *cell = j;
            }
            for i in 1..=n {
                for j in 1..=m {
                    let replace = usize::from(left[i - 1] != right[j - 1]);
                    d[i][j] = (d[i - 1][j] + 1)
                        .min(d[i][j - 1] + 1)
                        .min(d[i - 1][j - 1] + replace);
                    if i > 1 && j > 1 && left[i - 1] == right[j - 2] && left[i - 2] == right[j - 1]
                    {
                        d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
                    }
                }
            }
            d[n][m]
        }
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move |bound: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % bound
        };
        for _ in 0..20_000 {
            let (a, b) = (next(12), next(12));
            let mut make = |len: u64| -> Vec<char> {
                (0..len).map(|_| (b'a' + next(3) as u8) as char).collect()
            };
            let left = make(a);
            let mut right = make(b);
            if next(3) == 0 {
                right = left.clone();
                let at = next(right.len() as u64 + 1) as usize;
                right.insert(at, 'b');
                if next(2) == 0 && right.len() > 1 {
                    right.swap(0, 1);
                }
            }
            let expected = full(&left, &right);
            for limit in 0..=4 {
                assert_eq!(
                    distance_within(&left, &right, limit),
                    (expected <= limit).then_some(expected),
                    "{left:?} {right:?} within {limit}"
                );
            }
        }
    }

    /// A pass pulls at most `bound` candidates, and none
    /// for a query it does not answer.
    #[test]
    fn a_suggestion_pass_reads_a_bounded_number_of_candidates() {
        use std::cell::Cell;
        let pulled = Cell::new(0usize);
        let endless = || {
            std::iter::from_fn(|| {
                pulled.set(pulled.get() + 1);
                Some((0u8, "zzzzzz".to_string(), "zzzzzz".to_string()))
            })
        };
        assert!(suggest("abcdef", endless(), MAX_SUGGESTION_NAMES).is_empty());
        assert_eq!(pulled.get(), MAX_SUGGESTION_NAMES);
        pulled.set(0);
        assert!(
            suggest(
                &"a".repeat(MAX_SUGGESTION_TEXT + 1),
                endless(),
                MAX_SUGGESTION_NAMES
            )
            .is_empty()
        );
        assert!(suggest("", endless(), MAX_SUGGESTION_NAMES).is_empty());
        assert_eq!(pulled.get(), 0);
        // Five answers nothing outranks end the pass early.
        pulled.set(0);
        let same = std::iter::from_fn(|| {
            pulled.set(pulled.get() + 1);
            Some((0u8, "ABCDEF".to_string(), format!("X{}", pulled.get() % 10)))
        });
        assert_eq!(
            suggest("abcdef", same, MAX_SUGGESTION_NAMES).len(),
            MAX_SUGGESTIONS
        );
        assert!(pulled.get() < 100, "{}", pulled.get());
    }

    #[test]
    fn candidate_and_suggestion_lines() {
        let candidates: Vec<Candidate> = (0..70)
            .map(|i| Candidate {
                address: 0x1000 + i,
                source_id: 1,
            })
            .collect();
        assert_eq!(
            candidates_text(&candidates[..2], 2),
            "0x1000 source=1, 0x1001 source=1"
        );
        let text = candidates_text(&candidates, 70);
        assert!(text.ends_with("0x103f source=1 (+6 more)"), "{text}");
        assert_eq!(suggestions_text(&[]), None);
        assert_eq!(
            suggestions_text(&["a".to_string(), "b\n".to_string()]).as_deref(),
            Some("did you mean: a, b\\n")
        );
    }

    #[test]
    fn bound_ranges() {
        assert_eq!(
            bound_range("0x1000-0x1018|stop=return"),
            Some((0x1000, 0x1018))
        );
        assert_eq!(bound_range("0x1000-0x1000|stop=return"), None);
        assert_eq!(bound_range("garbage"), None);
    }
}
