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
//!   `\u{hex}` as the only escapes. Nothing but blanks may follow the
//!   closing quote.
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

/// The longest line, in bytes, that `parse` accepts.
pub const MAX_LINE_BYTES: usize = 4_096;

/// A mark slot: one letter from `a` to `z`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkSlot(char);

impl MarkSlot {
    /// The slot for `letter`, or `None` when it is not `a` to `z`.
    pub fn new(letter: char) -> Option<MarkSlot> {
        unimplemented!()
    }

    /// The letter of the slot.
    pub fn letter(self) -> char {
        unimplemented!()
    }
}

/// The kind of reference a `xrefs` query keeps: a non-empty word of ASCII
/// letters, digits, `_` and `-`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XrefKind(String);

impl XrefKind {
    /// The kind for `word`, or `None` when it is not such a word.
    pub fn new(word: &str) -> Option<XrefKind> {
        unimplemented!()
    }

    /// The word.
    pub fn as_str(&self) -> &str {
        unimplemented!()
    }
}

/// The name of a pane for `focus <pane>`: a word that is not `next` or
/// `prev`, made of ASCII letters, digits, `_` and `-`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneName(String);

impl PaneName {
    /// The pane for `word`, or `None` when it is not such a word.
    pub fn new(word: &str) -> Option<PaneName> {
        unimplemented!()
    }

    /// The word.
    pub fn as_str(&self) -> &str {
        unimplemented!()
    }
}

/// The target of `view`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewTarget {
    /// Show this view.
    Kind(ViewKind),
    /// Swap disassembly and pseudocode.
    Toggle,
}

/// The direction of `xrefs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XrefDirection {
    /// References to the target.
    To,
    /// References from the target.
    From,
}

/// The argument of `filter`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilterArg {
    /// Keep rows that contain the text.
    Text(String),
    /// Keep rows that match the regular expression.
    Regex(String),
    /// Remove the filter.
    Clear,
}

/// The column `sort` orders by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
#[derive(Clone, Debug, PartialEq, Eq)]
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageDirection {
    /// Towards higher rows.
    Down,
    /// Towards lower rows.
    Up,
}

/// The argument of `focus`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FocusArg {
    /// The next pane.
    Next,
    /// The previous pane.
    Prev,
    /// The named pane.
    Pane(PaneName),
}

/// The value of `set color`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorMode {
    /// Color when the output is a terminal.
    Auto,
    /// Always color.
    Always,
    /// Never color.
    Never,
}

/// The argument of `set`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Go to the place the expression names; the text is resolved later.
    Goto(String),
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

/// Why a line is not a command: the command, and what it expected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    command: String,
    expected: String,
}

impl ParseError {
    /// The command word the error is about.
    pub fn command(&self) -> &str {
        unimplemented!()
    }

    /// What the command expected, in plain words.
    pub fn expected(&self) -> &str {
        unimplemented!()
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        unimplemented!()
    }
}

impl std::error::Error for ParseError {}

impl Command {
    /// The namespaced id of the command (see the command ids of the
    /// implementation spec), or `None` for a command without one.
    ///
    /// `goto` is always `navigate.goto_route`: whether an expression
    /// names an address or a symbol is known only after it is resolved.
    pub fn id(&self) -> Option<&'static str> {
        unimplemented!()
    }
}

impl fmt::Display for Command {
    /// The canonical line of the command.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        unimplemented!()
    }
}

/// Read one line. An empty line and a comment line are `Ok(None)`.
pub fn parse(line: &str) -> Result<Option<Command>, ParseError> {
    unimplemented!()
}

/// Read one line typed in the palette: like [`parse`], but a line whose
/// first word is not a command is `goto <the whole line>`. A name that is
/// also a command word needs an explicit `goto`.
pub fn parse_palette(line: &str) -> Result<Option<Command>, ParseError> {
    unimplemented!()
}
