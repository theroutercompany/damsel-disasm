//! Locations and the back and forward history.

use std::fmt;

/// The most entries the back stack keeps; the oldest is dropped first.
pub const HISTORY_CAP: usize = 1_000;

/// The kind of view that shows a location.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ViewKind {
    /// The function list.
    Functions,
    /// Disassembly.
    Disasm,
    /// Decompiled pseudocode.
    Pseudo,
    /// Disassembly and pseudocode side by side.
    Split,
    /// Raw bytes.
    Hex,
    /// The string list.
    Strings,
    /// The cross-reference panel.
    Xrefs,
}

impl ViewKind {
    /// Every view. The first six are the views the number keys 1 to 6
    /// select, in that order; `Xrefs`, which has no number key, is last.
    pub const ALL: [ViewKind; 7] = [
        ViewKind::Functions,
        ViewKind::Disasm,
        ViewKind::Pseudo,
        ViewKind::Split,
        ViewKind::Hex,
        ViewKind::Strings,
        ViewKind::Xrefs,
    ];

    /// The word the command language uses for this view.
    pub fn name(self) -> &'static str {
        match self {
            ViewKind::Functions => "functions",
            ViewKind::Disasm => "disasm",
            ViewKind::Pseudo => "pseudo",
            ViewKind::Split => "split",
            ViewKind::Hex => "hex",
            ViewKind::Strings => "strings",
            ViewKind::Xrefs => "xrefs",
        }
    }

    /// The view a command word names, or `None`.
    pub fn from_name(name: &str) -> Option<ViewKind> {
        ViewKind::ALL.into_iter().find(|view| view.name() == name)
    }
}

/// One place the analyst can be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Location {
    /// The source (image) of the project the place is in.
    pub source_id: i64,
    /// The view that shows the place.
    pub view: ViewKind,
    /// The start of the containing function, if there is one.
    pub function: Option<u64>,
    /// The cursor address.
    pub address: u64,
}

/// Why `back` or `forward` did not move: the end of a stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HistoryEdge {
    /// There is nothing further back.
    Start,
    /// There is nothing further forward.
    End,
}

impl fmt::Display for HistoryEdge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            HistoryEdge::Start => "history start",
            HistoryEdge::End => "history end",
        })
    }
}

/// The current location with the places before and after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct History {
    back: Vec<Location>,
    current: Location,
    forward: Vec<Location>,
}

impl History {
    fn push_back(&mut self, location: Location) {
        if self.back.len() == HISTORY_CAP {
            self.back.remove(0);
        }
        self.back.push(location);
    }

    /// A history that starts at `start`, with nothing before or after.
    pub fn new(start: Location) -> History {
        History {
            back: Vec::new(),
            current: start,
            forward: Vec::new(),
        }
    }

    /// Where the analyst is now.
    pub fn current(&self) -> &Location {
        &self.current
    }

    /// How many places `back` can still return to.
    pub fn back_len(&self) -> usize {
        self.back.len()
    }

    /// How many places `forward` can still return to.
    pub fn forward_len(&self) -> usize {
        self.forward.len()
    }

    /// The places `back` can return to, oldest first: the last entry is the
    /// one the next `back` goes to.
    pub fn entries_back(&self) -> &[Location] {
        &self.back
    }

    /// The places `forward` can return to: the last entry is the one the
    /// next `forward` goes to.
    pub fn entries_forward(&self) -> &[Location] {
        &self.forward
    }

    /// Go to another place: another function, a search result, a mark or
    /// `goto`. The current place is kept for `back` and the forward stack
    /// is cleared. A jump to the place already current changes nothing.
    pub fn jump(&mut self, to: Location) {
        if to == self.current {
            return;
        }
        let from = std::mem::replace(&mut self.current, to);
        self.push_back(from);
        self.forward.clear();
    }

    /// Move the cursor inside the current function: the address replaces
    /// the current one and nothing is kept for `back`.
    pub fn move_cursor(&mut self, address: u64) {
        self.current.address = address;
    }

    /// The cursor leaves its function (or enters one): the function and
    /// the address of the current place are replaced and nothing is kept
    /// for `back`.
    pub fn replace_current(&mut self, function: Option<u64>, address: u64) {
        self.current.function = function;
        self.current.address = address;
    }

    /// Show a row of a list view: its source, the start of its function and
    /// its address. Nothing is kept for `back`.
    pub fn show_row(&mut self, source_id: i64, function: Option<u64>, address: u64) {
        self.current.source_id = source_id;
        self.current.function = function;
        self.current.address = address;
    }

    /// Show the current address in another view; nothing is kept for
    /// `back`.
    pub fn switch_view(&mut self, view: ViewKind) {
        self.current.view = view;
    }

    /// Return to the previous place, or say that there is none.
    #[must_use = "at the start of the history the caller has to say so"]
    pub fn back(&mut self) -> Result<&Location, HistoryEdge> {
        let previous = self.back.pop().ok_or(HistoryEdge::Start)?;
        let from = std::mem::replace(&mut self.current, previous);
        self.forward.push(from);
        Ok(&self.current)
    }

    /// Return to the place `back` came from, or say that there is none.
    #[must_use = "at the end of the history the caller has to say so"]
    pub fn forward(&mut self) -> Result<&Location, HistoryEdge> {
        let next = self.forward.pop().ok_or(HistoryEdge::End)?;
        let from = std::mem::replace(&mut self.current, next);
        self.push_back(from);
        Ok(&self.current)
    }
}
