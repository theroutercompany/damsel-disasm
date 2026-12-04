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
    /// Every view, in the order the number keys select them.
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
        unimplemented!()
    }

    /// The view a command word names, or `None`.
    pub fn from_name(name: &str) -> Option<ViewKind> {
        unimplemented!()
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryEdge {
    /// There is nothing further back.
    Start,
    /// There is nothing further forward.
    End,
}

impl fmt::Display for HistoryEdge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        unimplemented!()
    }
}

/// The current location with the places before and after it.
#[derive(Clone, Debug)]
pub struct History {
    back: Vec<Location>,
    current: Location,
    forward: Vec<Location>,
}

impl History {
    /// A history that starts at `start`, with nothing before or after.
    pub fn new(start: Location) -> History {
        unimplemented!()
    }

    /// Where the analyst is now.
    pub fn current(&self) -> &Location {
        unimplemented!()
    }

    /// How many places `back` can still return to.
    pub fn back_len(&self) -> usize {
        unimplemented!()
    }

    /// How many places `forward` can still return to.
    pub fn forward_len(&self) -> usize {
        unimplemented!()
    }

    /// Go to another place: another function, a search result, a mark or
    /// `goto`. The current place is kept for `back` and the forward stack
    /// is cleared. A jump to the place already current changes nothing.
    pub fn jump(&mut self, to: Location) {
        unimplemented!()
    }

    /// Move the cursor inside the current function: the address replaces
    /// the current one and nothing is kept for `back`.
    pub fn move_cursor(&mut self, address: u64) {
        unimplemented!()
    }

    /// Show the current address in another view; nothing is kept for
    /// `back`.
    pub fn switch_view(&mut self, view: ViewKind) {
        unimplemented!()
    }

    /// Return to the previous place, or say that there is none.
    #[must_use = "at the start of the history the caller has to say so"]
    pub fn back(&mut self) -> Result<&Location, HistoryEdge> {
        unimplemented!()
    }

    /// Return to the place `back` came from, or say that there is none.
    #[must_use = "at the end of the history the caller has to say so"]
    pub fn forward(&mut self) -> Result<&Location, HistoryEdge> {
        unimplemented!()
    }
}
