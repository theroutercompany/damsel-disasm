//! The command language: one `Command` per line, the same text in the
//! palette, the line shell and scripts.
//!
//! # Lines
//!
//! A line holds one command. An empty line, and a line whose first
//! non-blank character is `#`, hold no command. A `#` anywhere else is
//! ordinary text. Command words are lower case. Blanks (any Unicode white
//! space) separate words. A line of more than [`MAX_LINE_BYTES`] bytes, or
//! one with a line break inside it, is an error.
//!
//! # Text arguments
//!
//! A text argument (`goto <expr>`, `rename <name>`, `comment <text>`, and
//! so on) is the rest of the line. It is written in one of two ways:
//!
//! * Plain: the text as it is, when it is not empty, has no blank at
//!   either end, does not start with `"` and holds no control character.
//! * Quoted: between double quotes, with `\"`, `\\`, `\n`, `\r`, `\t` and
//!   `\u{hex}` (one to six hex digits, no sign) as the only escapes.
//!   Nothing but blanks may follow the closing quote.
//!
//! `Display` writes plain text when it can and quoted text otherwise, so
//! `parse(command.to_string())` gives back the same command, including
//! empty text, text with `#`, quotes, backslashes, leading or trailing
//! blanks, and non-ASCII characters. A text longer than the line limit
//! cannot be read back.
//!
//! # Names
//!
//! `parse` reads a bare expression as an unknown command. `parse_palette`
//! reads it as `goto <expression>`.

use std::fmt;

use super::location::ViewKind;
use super::text::escape_cell;

/// The longest line, in bytes, that `parse` accepts.
pub const MAX_LINE_BYTES: usize = 4_096;

/// A mark slot: one letter from `a` to `z`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MarkSlot(char);

impl MarkSlot {
    /// The slot for `letter`, or `None` when it is not `a` to `z`.
    pub fn new(letter: char) -> Option<MarkSlot> {
        letter.is_ascii_lowercase().then_some(MarkSlot(letter))
    }

    /// The letter of the slot.
    pub fn letter(self) -> char {
        self.0
    }
}

/// The kind of reference a `xrefs` query keeps: one of the kinds the
/// project's reference facts have ([`XrefKind::ALL`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct XrefKind(&'static str);

impl XrefKind {
    /// Every reference kind: the kinds the analysis writes for references
    /// (`classify_reference` in the Mach-O analysis and the reference
    /// facts of the ELF analysis).
    pub const ALL: [&'static str; 10] = [
        "call",
        "branch",
        "indirect_call",
        "indirect_branch",
        "data",
        "import",
        "import_binding",
        "stub",
        "stub_helper",
        "relocation_evidence",
    ];

    /// The kind for `word`, or `None` when it is not one of [`Self::ALL`].
    pub fn new(word: &str) -> Option<XrefKind> {
        Self::ALL
            .iter()
            .find(|kind| **kind == word)
            .map(|kind| XrefKind(kind))
    }

    /// The word.
    pub fn as_str(&self) -> &str {
        self.0
    }
}

/// The name of a pane for `focus <pane>`: one of [`PaneName::ALL`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PaneName(&'static str);

impl Default for PaneName {
    /// The first pane, the one the focus starts in.
    fn default() -> PaneName {
        PaneName(PaneName::ALL[0])
    }
}

impl PaneName {
    /// Every pane, in the order `focus next` visits them.
    pub const ALL: [&'static str; 3] = ["navigator", "main", "side"];

    /// The pane for `word`, or `None` when it is not one of [`Self::ALL`].
    pub fn new(word: &str) -> Option<PaneName> {
        Self::ALL
            .iter()
            .find(|pane| **pane == word)
            .map(|pane| PaneName(pane))
    }

    /// The word.
    pub fn as_str(&self) -> &str {
        self.0
    }

    /// The pane `focus next` goes to.
    pub fn next(&self) -> PaneName {
        self.step(1)
    }

    /// The pane `focus prev` goes to.
    pub fn prev(&self) -> PaneName {
        self.step(Self::ALL.len() - 1)
    }

    fn step(&self, by: usize) -> PaneName {
        let at = Self::ALL.iter().position(|pane| *pane == self.0).unwrap_or(0);
        PaneName(Self::ALL[(at + by) % Self::ALL.len()])
    }
}

/// The target of `view`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ViewTarget {
    /// Show this view.
    Kind(ViewKind),
    /// Swap disassembly and pseudocode.
    Toggle,
}

/// The direction of `xrefs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum XrefDirection {
    /// References to the target.
    To,
    /// References from the target.
    From,
}

/// The argument of `filter`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FilterArg {
    /// Keep rows that contain the text.
    Text(String),
    /// Keep rows that match the regular expression.
    Regex(String),
    /// Remove the filter.
    Clear,
}

/// The column `sort` orders by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SortKey {
    /// Address.
    Addr,
    /// Name.
    Name,
    /// Size.
    Size,
    /// Number of callers.
    Callers,
}

/// The argument of `search`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SearchArg {
    /// Open the search input; the text comes later.
    Prompt,
    /// Search forward for the text.
    Forward(String),
    /// Search backward for the text.
    Backward(String),
    /// Repeat the last search forward.
    Next,
    /// Repeat the last search backward.
    Prev,
}

/// The argument of `mark`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MarkArg {
    /// Save the current location in the slot.
    Set(MarkSlot),
    /// Go to the location in the slot.
    Jump(MarkSlot),
    /// List the marks.
    List,
    /// Remove the mark in the slot.
    Remove(MarkSlot),
}

/// The direction of `page`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PageDirection {
    /// Towards higher rows.
    Down,
    /// Towards lower rows.
    Up,
}

/// The argument of `focus`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FocusArg {
    /// The next pane.
    Next,
    /// The previous pane.
    Prev,
    /// The named pane.
    Pane(PaneName),
}

/// The value of `set color`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColorMode {
    /// Color when the output is a terminal.
    Auto,
    /// Always color.
    Always,
    /// Never color.
    Never,
}

/// The argument of `set`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Setting {
    /// When to use color.
    Color(ColorMode),
    /// Whether the mouse is used.
    Mouse(bool),
    /// Whether instruction bytes are shown.
    Bytes(bool),
    /// Whether views follow each other's cursor.
    Sync(bool),
}

/// One command of the navigator.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    /// Go to the place the expression names; the text is resolved later.
    /// Without an expression, ask for one.
    Goto(Option<String>),
    /// Return to the previous location.
    Back,
    /// Return to the location `back` came from.
    Forward,
    /// Show another view.
    View(ViewTarget),
    /// Follow the reference under the cursor; `Some(n)` the n-th.
    Follow(Option<u32>),
    /// Open the cross-references of the target, or of the cursor.
    Xrefs {
        /// To or from the target.
        direction: XrefDirection,
        /// The expression naming the target, if any.
        target: Option<String>,
        /// The reference kind to keep, if any.
        kind: Option<XrefKind>,
    },
    /// Filter the current list.
    Filter(FilterArg),
    /// Sort the current list.
    Sort {
        /// The column.
        key: SortKey,
        /// Highest first.
        descending: bool,
    },
    /// Search in the current view.
    Search(SearchArg),
    /// Rename; without a name, ask for one.
    Rename(Option<String>),
    /// Set a comment; without text, ask for it.
    Comment(Option<String>),
    /// Apply a tag; without a name, ask for it.
    Tag(Option<String>),
    /// Work with marks.
    Mark(MarkArg),
    /// Undo the last annotation.
    Undo,
    /// Redo the last undone annotation.
    Redo,
    /// Show the report for the cursor target, or for the expression.
    Inspect(Option<String>),
    /// Move the cursor down by `n` rows (one without a count).
    Down(Option<u32>),
    /// Move the cursor up by `n` rows (one without a count).
    Up(Option<u32>),
    /// Move to the first row.
    Top,
    /// Move to the last row.
    Bottom,
    /// Move by a page, or half of one.
    Page {
        /// Which way.
        direction: PageDirection,
        /// Half a page.
        half: bool,
    },
    /// Move the focus between panes.
    Focus(FocusArg),
    /// Change a session setting.
    Set(Setting),
    /// Print the current view as text; `lines` limits the rows.
    Print {
        /// The most rows to print.
        lines: Option<u32>,
    },
    /// Copy the cursor address.
    CopyAddress,
    /// Open the command palette.
    Palette,
    /// Close the popup or prompt and clear the search highlight.
    Cancel,
    /// Cancel the running background jobs.
    CancelJobs,
    /// Redraw the screen.
    Redraw,
    /// Close the popup; on the base view, quit.
    Close,
    /// Show the key map and the commands.
    Help,
    /// Leave the navigator.
    Quit,
}

/// The kind of a [`ParseError`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ParseErrorKind {
    /// The first word is not a command.
    UnknownCommand,
    /// The command is known and its argument is wrong.
    BadArgument,
    /// The line is longer than [`MAX_LINE_BYTES`].
    LineTooLong,
}

/// Why a line is not a command: the command, and what it expected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    kind: ParseErrorKind,
    command: String,
    expected: String,
}

impl ParseError {
    /// The first 32 characters of `command`, written with `escape_cell` so
    /// that the error never holds a control or invisible character, however
    /// the typed word looks.
    fn new(command: &str, expected: &str) -> ParseError {
        ParseError::of_kind(ParseErrorKind::BadArgument, command, expected)
    }

    fn of_kind(kind: ParseErrorKind, command: &str, expected: &str) -> ParseError {
        let word: String = command.chars().take(32).collect();
        ParseError {
            kind,
            command: escape_cell(&word),
            expected: expected.to_string(),
        }
    }

    /// Which kind of error it is.
    pub fn kind(&self) -> ParseErrorKind {
        self.kind
    }

    /// The command word the error is about.
    pub fn command(&self) -> &str {
        &self.command
    }

    /// What the command expected, in plain words.
    pub fn expected(&self) -> &str {
        &self.expected
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: expected {}", self.command, self.expected)
    }
}

impl std::error::Error for ParseError {}

impl Command {
    /// The namespaced id of the command (see the command ids of the
    /// implementation spec), or `None` for a command without one.
    ///
    /// `goto` is always `navigate.goto`, one id for every expression: the
    /// text is resolved later, so the parser cannot know whether it names
    /// an address or a symbol.
    pub fn id(&self) -> Option<&'static str> {
        Some(match self {
            Command::Goto(_) => "navigate.goto",
            Command::Back => "navigate.back",
            Command::Forward => "navigate.forward",
            Command::Xrefs { .. } => "navigate.show_xrefs",
            Command::CopyAddress => "selection.copy_address",
            Command::Comment(_) => "annotation.set_comment",
            Command::Rename(_) => "annotation.rename_symbol",
            Command::Tag(_) => "annotation.apply_tag",
            Command::Mark(MarkArg::Set(_)) => "annotation.set_mark",
            Command::Focus(FocusArg::Next) => "tui.focus_next",
            Command::Focus(FocusArg::Prev) => "tui.focus_prev",
            Command::Redraw => "tui.redraw",
            _ => return None,
        })
    }
}

// ---- writing

fn needs_escape(c: char) -> bool {
    c.is_control() || c == '\u{2028}' || c == '\u{2029}'
}

fn needs_quotes(text: &str) -> bool {
    text.is_empty()
        || text.trim() != text
        || text.starts_with('"')
        || text.chars().any(needs_escape)
}

/// `text` as it is written after a command word; `reserved` forces quotes.
fn write_text(f: &mut fmt::Formatter<'_>, text: &str, reserved: bool) -> fmt::Result {
    if !reserved && !needs_quotes(text) {
        return f.write_str(text);
    }
    f.write_str("\"")?;
    for c in text.chars() {
        match c {
            '"' => f.write_str("\\\"")?,
            '\\' => f.write_str("\\\\")?,
            '\n' => f.write_str("\\n")?,
            '\r' => f.write_str("\\r")?,
            '\t' => f.write_str("\\t")?,
            c if needs_escape(c) => write!(f, "\\u{{{:x}}}", c as u32)?,
            c => write!(f, "{c}")?,
        }
    }
    f.write_str("\"")
}

fn first_word(text: &str) -> &str {
    text.split(char::is_whitespace).next().unwrap_or("")
}

fn opt_text(f: &mut fmt::Formatter<'_>, word: &str, text: &Option<String>) -> fmt::Result {
    f.write_str(word)?;
    if let Some(text) = text {
        f.write_str(" ")?;
        write_text(f, text, false)?;
    }
    Ok(())
}

fn opt_count(f: &mut fmt::Formatter<'_>, word: &str, count: Option<u32>) -> fmt::Result {
    match count {
        Some(n) => write!(f, "{word} {n}"),
        None => f.write_str(word),
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

impl fmt::Display for Command {
    /// The canonical line of the command.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Command::Goto(text) => opt_text(f, "goto", text),
            Command::Back => f.write_str("back"),
            Command::Forward => f.write_str("forward"),
            Command::View(ViewTarget::Kind(view)) => write!(f, "view {}", view.name()),
            Command::View(ViewTarget::Toggle) => f.write_str("view toggle"),
            Command::Follow(n) => opt_count(f, "follow", *n),
            Command::Xrefs {
                direction,
                target,
                kind,
            } => {
                let word = if *direction == XrefDirection::To {
                    "to"
                } else {
                    "from"
                };
                write!(f, "xrefs {word}")?;
                if let Some(text) = target {
                    f.write_str(" ")?;
                    let last = text.split(char::is_whitespace).next_back().unwrap_or("");
                    write_text(f, text, last.starts_with("kind="))?;
                }
                match kind {
                    Some(kind) => write!(f, " kind={}", kind.0),
                    None => Ok(()),
                }
            }
            Command::Filter(FilterArg::Clear) => f.write_str("filter clear"),
            Command::Filter(FilterArg::Regex(text)) => {
                f.write_str("filter regex ")?;
                write_text(f, text, false)
            }
            Command::Filter(FilterArg::Text(text)) => {
                f.write_str("filter ")?;
                write_text(f, text, matches!(first_word(text), "clear" | "regex"))
            }
            Command::Sort { key, descending } => {
                let key = match key {
                    SortKey::Addr => "addr",
                    SortKey::Name => "name",
                    SortKey::Size => "size",
                    SortKey::Callers => "callers",
                };
                write!(f, "sort {key}{}", if *descending { " desc" } else { "" })
            }
            Command::Search(SearchArg::Prompt) => f.write_str("search"),
            Command::Search(SearchArg::Next) => f.write_str("search next"),
            Command::Search(SearchArg::Prev) => f.write_str("search prev"),
            Command::Search(SearchArg::Forward(text)) => {
                f.write_str("search forward ")?;
                write_text(f, text, false)
            }
            Command::Search(SearchArg::Backward(text)) => {
                f.write_str("search backward ")?;
                write_text(f, text, false)
            }
            Command::Rename(text) => opt_text(f, "rename", text),
            Command::Comment(text) => opt_text(f, "comment", text),
            Command::Tag(text) => opt_text(f, "tag", text),
            Command::Mark(MarkArg::Set(slot)) => write!(f, "mark set {}", slot.0),
            Command::Mark(MarkArg::Jump(slot)) => write!(f, "mark jump {}", slot.0),
            Command::Mark(MarkArg::Remove(slot)) => write!(f, "mark rm {}", slot.0),
            Command::Mark(MarkArg::List) => f.write_str("mark list"),
            Command::Undo => f.write_str("undo"),
            Command::Redo => f.write_str("redo"),
            Command::Inspect(text) => opt_text(f, "inspect", text),
            Command::Down(n) => opt_count(f, "down", *n),
            Command::Up(n) => opt_count(f, "up", *n),
            Command::Top => f.write_str("top"),
            Command::Bottom => f.write_str("bottom"),
            Command::Page { direction, half } => {
                let word = if *direction == PageDirection::Down {
                    "down"
                } else {
                    "up"
                };
                write!(f, "page {word}{}", if *half { " half" } else { "" })
            }
            Command::Focus(FocusArg::Next) => f.write_str("focus next"),
            Command::Focus(FocusArg::Prev) => f.write_str("focus prev"),
            Command::Focus(FocusArg::Pane(pane)) => write!(f, "focus {}", pane.0),
            Command::Set(Setting::Color(mode)) => {
                let mode = match mode {
                    ColorMode::Auto => "auto",
                    ColorMode::Always => "always",
                    ColorMode::Never => "never",
                };
                write!(f, "set color {mode}")
            }
            Command::Set(Setting::Mouse(on)) => write!(f, "set mouse {}", on_off(*on)),
            Command::Set(Setting::Bytes(on)) => write!(f, "set bytes {}", on_off(*on)),
            Command::Set(Setting::Sync(on)) => write!(f, "set sync {}", on_off(*on)),
            Command::Print { lines: None } => f.write_str("print"),
            Command::Print { lines: Some(n) } => write!(f, "print lines {n}"),
            Command::CopyAddress => f.write_str("copy address"),
            Command::Palette => f.write_str("palette"),
            Command::Cancel => f.write_str("cancel"),
            Command::CancelJobs => f.write_str("cancel jobs"),
            Command::Redraw => f.write_str("redraw"),
            Command::Close => f.write_str("close"),
            Command::Help => f.write_str("help"),
            Command::Quit => f.write_str("quit"),
        }
    }
}

// ---- reading

type Parsed<T> = Result<T, ParseError>;

/// The text of a quoted string at the start of `s` (which starts with `"`)
/// and what follows the closing quote.
fn read_quoted<'a>(command: &str, s: &'a str) -> Parsed<(String, &'a str)> {
    let bad = |what: &str| ParseError::new(command, what);
    let mut out = String::new();
    let mut chars = s[1..].char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Ok((out, &s[i + 2..])),
            '\\' => match chars.next().map(|(_, c)| c) {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('u') => {
                    let mut hex = String::new();
                    let opened = chars.next().map(|(_, c)| c) == Some('{');
                    let closed = opened
                        && chars.by_ref().map(|(_, c)| c).take(7).any(|c| {
                            if c != '}' {
                                hex.push(c);
                            }
                            c == '}'
                        });
                    let ch = hex
                        .chars()
                        .all(|c| c.is_ascii_hexdigit())
                        .then(|| u32::from_str_radix(&hex, 16).ok())
                        .flatten()
                        .and_then(char::from_u32);
                    match (closed, ch) {
                        (true, Some(ch)) => out.push(ch),
                        _ => return Err(bad("a character code like \\u{41} in the quoted text")),
                    }
                }
                _ => {
                    return Err(bad(
                        "one of \\\" \\\\ \\n \\r \\t \\u{..} after a backslash",
                    ));
                }
            },
            c => out.push(c),
        }
    }
    Err(bad("a closing quote"))
}

/// A text argument: the rest of the line, plain or quoted. Quoted text
/// with nothing in it is an error, as no command takes it (a comment,
/// whose empty text removes the comment, uses [`text_arg_or_empty`]).
fn text_arg(command: &str, rest: &str, what: &str) -> Parsed<String> {
    match text_arg_or_empty(command, rest, what)? {
        text if text.is_empty() => Err(ParseError::new(command, what)),
        text => Ok(text),
    }
}

fn text_arg_or_empty(command: &str, rest: &str, what: &str) -> Parsed<String> {
    if rest.is_empty() {
        return Err(ParseError::new(command, what));
    }
    if !rest.starts_with('"') {
        return Ok(rest.to_string());
    }
    let (text, tail) = read_quoted(command, rest)?;
    match tail.trim().is_empty() {
        true => Ok(text),
        false => Err(ParseError::new(command, "nothing after the closing quote")),
    }
}

fn opt_text_arg(command: &str, rest: &str, what: &str, empty_ok: bool) -> Parsed<Option<String>> {
    if rest.is_empty() {
        return Ok(None);
    }
    match empty_ok {
        true => text_arg_or_empty(command, rest, what),
        false => text_arg(command, rest, what),
    }
    .map(Some)
}

fn no_args(command: &str, rest: &str, value: Command) -> Parsed<Command> {
    match rest.is_empty() {
        true => Ok(value),
        false => Err(ParseError::new(command, "no arguments")),
    }
}

const COUNT_EXPECTED: &str = "a whole number from 1 to 4294967295";

/// A count: ASCII digits only, so that no sign is read as part of it. A
/// count of zero means nothing and is refused.
fn count(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|n| *n > 0)
}

fn count_arg(command: &str, rest: &str) -> Parsed<Option<u32>> {
    match rest.is_empty() {
        true => Ok(None),
        false => count(rest)
            .map(Some)
            .ok_or_else(|| ParseError::new(command, COUNT_EXPECTED)),
    }
}

/// The first word of `s` and the rest, without the blanks between.
fn split_word(s: &str) -> (&str, &str) {
    match s.find(char::is_whitespace) {
        Some(i) => (&s[..i], s[i..].trim_start()),
        None => (s, ""),
    }
}

fn choice<T: Copy>(command: &str, word: &str, table: &[(&str, T)], expected: &str) -> Parsed<T> {
    table
        .iter()
        .find(|(name, _)| *name == word)
        .map(|(_, value)| *value)
        .ok_or_else(|| ParseError::new(command, expected))
}

fn parse_kind(tail: &str) -> Parsed<XrefKind> {
    let word = tail.strip_prefix("kind=");
    word.and_then(XrefKind::new)
        .ok_or_else(|| {
            ParseError::new(
                "xrefs",
                "kind= and one of call, branch, indirect_call, indirect_branch, data, \
                 import, import_binding, stub, stub_helper or relocation_evidence",
            )
        })
}

fn parse_xrefs(rest: &str) -> Parsed<Command> {
    let (word, rest) = split_word(rest);
    let direction = choice(
        "xrefs",
        word,
        &[("to", XrefDirection::To), ("from", XrefDirection::From)],
        "to or from",
    )?;
    let (target, kind) = if rest.is_empty() {
        (None, None)
    } else if rest.starts_with('"') {
        let (text, tail) = read_quoted("xrefs", rest)?;
        if text.is_empty() {
            return Err(ParseError::new("xrefs", "a target that is not empty"));
        }
        let tail = tail.trim();
        (
            Some(text),
            if tail.is_empty() {
                None
            } else {
                Some(parse_kind(tail)?)
            },
        )
    } else {
        match rest.rsplit_once(char::is_whitespace) {
            Some((head, last)) if last.starts_with("kind=") => {
                (Some(head.trim_end().to_string()), Some(parse_kind(last)?))
            }
            None if rest.starts_with("kind=") => (None, Some(parse_kind(rest)?)),
            _ => (Some(rest.to_string()), None),
        }
    };
    Ok(Command::Xrefs {
        direction,
        target,
        kind,
    })
}

fn parse_filter(rest: &str) -> Parsed<Command> {
    let (word, tail) = split_word(rest);
    Ok(Command::Filter(match word {
        "" => return Err(ParseError::new("filter", "text, regex <pattern> or clear")),
        "clear" if tail.is_empty() => FilterArg::Clear,
        "clear" => return Err(ParseError::new("filter", "nothing after clear")),
        "regex" => FilterArg::Regex(text_arg(
            "filter",
            tail,
            "a regular expression after regex",
        )?),
        _ => FilterArg::Text(text_arg("filter", rest, "text to filter by")?),
    }))
}

fn parse_search(rest: &str) -> Parsed<Command> {
    let (word, tail) = split_word(rest);
    let what = "text to search for";
    Ok(Command::Search(match word {
        "" => SearchArg::Prompt,
        "forward" => SearchArg::Forward(text_arg("search", tail, what)?),
        "backward" => SearchArg::Backward(text_arg("search", tail, what)?),
        "next" | "prev" if !tail.is_empty() => {
            return Err(ParseError::new("search", "no arguments after next or prev"));
        }
        "next" => SearchArg::Next,
        "prev" => SearchArg::Prev,
        _ => return Err(ParseError::new("search", "forward, backward, next or prev")),
    }))
}

fn parse_mark(rest: &str) -> Parsed<Command> {
    let (word, tail) = split_word(rest);
    let slot = || {
        let mut letters = tail.chars();
        match (letters.next().and_then(MarkSlot::new), letters.next()) {
            (Some(slot), None) => Ok(slot),
            _ => Err(ParseError::new("mark", "one letter from a to z")),
        }
    };
    Ok(Command::Mark(match word {
        "set" => MarkArg::Set(slot()?),
        "jump" => MarkArg::Jump(slot()?),
        "rm" => MarkArg::Remove(slot()?),
        "list" if tail.is_empty() => MarkArg::List,
        "list" => return Err(ParseError::new("mark", "nothing after list")),
        _ => return Err(ParseError::new("mark", "set, jump, rm or list")),
    }))
}

fn parse_set(rest: &str) -> Parsed<Command> {
    let (word, value) = split_word(rest);
    let flag = |name: &str| {
        let table = [("on", true), ("off", false)];
        choice("set", value, &table, &format!("on or off after {name}"))
    };
    Ok(Command::Set(match word {
        "color" => {
            let table = [
                ("auto", ColorMode::Auto),
                ("always", ColorMode::Always),
                ("never", ColorMode::Never),
            ];
            Setting::Color(choice(
                "set",
                value,
                &table,
                "auto, always or never after color",
            )?)
        }
        "mouse" => Setting::Mouse(flag("mouse")?),
        "bytes" => Setting::Bytes(flag("bytes")?),
        "sync" => Setting::Sync(flag("sync")?),
        _ => return Err(ParseError::new("set", "color, mouse, bytes or sync")),
    }))
}

fn parse_view(rest: &str) -> Parsed<Command> {
    let target = match rest {
        "toggle" => ViewTarget::Toggle,
        _ => ViewTarget::Kind(ViewKind::from_name(rest).ok_or_else(|| {
            ParseError::new(
                "view",
                "functions, disasm, pseudo, split, hex, strings, xrefs or toggle",
            )
        })?),
    };
    Ok(Command::View(target))
}

fn parse_sort(rest: &str) -> Parsed<Command> {
    let (word, tail) = split_word(rest);
    let table = [
        ("addr", SortKey::Addr),
        ("name", SortKey::Name),
        ("size", SortKey::Size),
        ("callers", SortKey::Callers),
    ];
    let key = choice("sort", word, &table, "addr, name, size or callers")?;
    let descending = match tail {
        "" => false,
        "desc" => true,
        _ => return Err(ParseError::new("sort", "desc or nothing after the column")),
    };
    Ok(Command::Sort { key, descending })
}

fn parse_page(rest: &str) -> Parsed<Command> {
    let (word, tail) = split_word(rest);
    let table = [("down", PageDirection::Down), ("up", PageDirection::Up)];
    let direction = choice("page", word, &table, "down or up")?;
    match tail {
        "" | "half" => Ok(Command::Page {
            direction,
            half: tail == "half",
        }),
        _ => Err(ParseError::new(
            "page",
            "half or nothing after the direction",
        )),
    }
}

fn parse_print(rest: &str) -> Parsed<Command> {
    let (word, tail) = split_word(rest);
    match word {
        "" => Ok(Command::Print { lines: None }),
        "lines" => match count(tail) {
            Some(n) => Ok(Command::Print { lines: Some(n) }),
            None => Err(ParseError::new(
                "print",
                &format!("{COUNT_EXPECTED} after lines"),
            )),
        },
        _ => Err(ParseError::new("print", "lines <n> or nothing")),
    }
}

fn parse_line(line: &str, palette: bool) -> Result<Option<Command>, ParseError> {
    if line.len() > MAX_LINE_BYTES {
        return Err(ParseError::of_kind(
            ParseErrorKind::LineTooLong,
            "line",
            "at most 4096 bytes",
        ));
    }
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return Ok(None);
    }
    let (word, rest) = split_word(line);
    if line.contains(['\n', '\r']) {
        return Err(ParseError::new(word, "one command on one line"));
    }
    let none = |command| no_args(word, rest, command);
    let command = match word {
        "goto" => Command::Goto(opt_text_arg(word, rest, "an address or a name", false)?),
        "back" => none(Command::Back)?,
        "forward" => none(Command::Forward)?,
        "view" => parse_view(rest)?,
        "follow" => Command::Follow(count_arg(word, rest)?),
        "xrefs" => parse_xrefs(rest)?,
        "filter" => parse_filter(rest)?,
        "sort" => parse_sort(rest)?,
        "search" => parse_search(rest)?,
        "rename" => Command::Rename(opt_text_arg(word, rest, "a name", false)?),
        // An empty comment removes the comment.
        "comment" => Command::Comment(opt_text_arg(word, rest, "text", true)?),
        "tag" => Command::Tag(opt_text_arg(word, rest, "a tag", false)?),
        "mark" => parse_mark(rest)?,
        "undo" => none(Command::Undo)?,
        "redo" => none(Command::Redo)?,
        "inspect" => Command::Inspect(opt_text_arg(word, rest, "an address or a name", false)?),
        "down" => Command::Down(count_arg(word, rest)?),
        "up" => Command::Up(count_arg(word, rest)?),
        "top" => none(Command::Top)?,
        "bottom" => none(Command::Bottom)?,
        "page" => parse_page(rest)?,
        "focus" => match rest {
            "next" => Command::Focus(FocusArg::Next),
            "prev" => Command::Focus(FocusArg::Prev),
            _ => match PaneName::new(rest) {
                Some(pane) => Command::Focus(FocusArg::Pane(pane)),
                None => {
                    return Err(ParseError::new(
                        word,
                        "next, prev, navigator, main or side",
                    ));
                }
            },
        },
        "set" => parse_set(rest)?,
        "print" => parse_print(rest)?,
        "copy" if rest == "address" => Command::CopyAddress,
        "copy" => {
            return Err(ParseError::new(word, "address and nothing after it"));
        }
        "palette" => none(Command::Palette)?,
        "cancel" if rest == "jobs" => Command::CancelJobs,
        "cancel" if rest.is_empty() => Command::Cancel,
        "cancel" => return Err(ParseError::new(word, "jobs or nothing")),
        "redraw" => none(Command::Redraw)?,
        "close" => none(Command::Close)?,
        "help" => none(Command::Help)?,
        "quit" => none(Command::Quit)?,
        _ if palette => Command::Goto(Some(line.to_string())),
        _ => {
            return Err(ParseError::of_kind(
                ParseErrorKind::UnknownCommand,
                word,
                "a command; help lists them",
            ));
        }
    };
    Ok(Some(command))
}

/// Read one line. An empty line and a comment line are `Ok(None)`.
pub fn parse(line: &str) -> Result<Option<Command>, ParseError> {
    parse_line(line, false)
}

/// Read one line typed in the palette: like [`parse`], but a line whose
/// first word is not a command is `goto <the whole line>`. A name that is
/// also a command word needs an explicit `goto`.
pub fn parse_palette(line: &str) -> Result<Option<Command>, ParseError> {
    parse_line(line, true)
}
