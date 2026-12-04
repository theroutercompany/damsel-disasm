//! Keys to commands: one default table read by `translate`, by
//! `default_bindings` and by `help_lines`.

use super::command::Command;

/// Which input the keys go to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    /// The views.
    Normal,
    /// A one-line prompt (rename, comment, tag, filter text).
    Prompt,
    /// The command palette.
    Palette,
    /// The search input.
    Search,
}

/// A key without its modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// A character; its case is part of the character.
    Char(char),
    /// Enter.
    Enter,
    /// Escape.
    Esc,
    /// Backspace.
    Backspace,
    /// Tab.
    Tab,
    /// Shift-Tab.
    BackTab,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
    /// Home.
    Home,
    /// End.
    End,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// A function key, from 1.
    F(u8),
}

/// The modifier keys held with a key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Mods {
    /// Control.
    pub ctrl: bool,
    /// Alt (Option).
    pub alt: bool,
    /// Shift. Ignored for characters, whose case already says it.
    pub shift: bool,
}

/// One key press.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyInput {
    /// The key.
    pub key: Key,
    /// The modifiers held with it.
    pub mods: Mods,
}

impl KeyInput {
    /// A key with no modifier.
    pub fn plain(key: Key) -> KeyInput {
        unimplemented!()
    }

    /// A character with no modifier.
    pub fn ch(c: char) -> KeyInput {
        unimplemented!()
    }

    /// A character with Control.
    pub fn ctrl(c: char) -> KeyInput {
        unimplemented!()
    }

    /// A key with Alt.
    pub fn alt(key: Key) -> KeyInput {
        unimplemented!()
    }
}

/// The first key of a two-key sequence that has been pressed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeySeq {
    prefix: Option<char>,
}

impl KeySeq {
    /// Whether a first key is waiting for its second.
    pub fn is_pending(&self) -> bool {
        unimplemented!()
    }
}

/// What a key press did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyOutcome {
    /// The first key of a sequence; the next key completes or cancels it.
    Pending,
    /// The key is bound to this command.
    Command(Command),
    /// The key is not a command. In a text mode it may still be text or an
    /// editing key (see [`edit_action`]).
    Unbound,
}

/// An editing step of the text modes, handled by the input line and not
/// by a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditAction {
    /// Accept the text (prompt, search) or run the selection (palette).
    Submit,
    /// Clear the text.
    Clear,
    /// Move the text cursor left.
    CursorLeft,
    /// Move the text cursor right.
    CursorRight,
    /// Move the text cursor to the start.
    CursorHome,
    /// Move the text cursor to the end.
    CursorEnd,
    /// Select the previous palette entry.
    SelectPrev,
    /// Select the next palette entry.
    SelectNext,
    /// Select the first entry of the next palette category.
    NextCategory,
}

/// What a binding does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindingTarget {
    /// Run this command.
    Command(Command),
    /// Edit the input text.
    Edit(EditAction),
}

/// One row of the default table, with a sample key sequence. A row for a
/// mark slot (`m{a-z}`) is listed once, with the slot `a`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    /// The mode the row belongs to.
    pub mode: Mode,
    /// The keys, in order.
    pub keys: Vec<KeyInput>,
    /// The keys as the help text writes them.
    pub label: &'static str,
    /// What the keys do.
    pub target: BindingTarget,
}

/// The default table.
pub fn default_bindings() -> Vec<Binding> {
    unimplemented!()
}

/// Feed one key press. `seq` holds the first key of a two-key sequence
/// between calls. `Esc`, or a second key that completes nothing, clears it
/// and gives `Unbound`.
pub fn translate(seq: &mut KeySeq, mode: Mode, key: KeyInput) -> KeyOutcome {
    unimplemented!()
}

/// The editing step the table gives to `key` in a text mode, if any.
pub fn edit_action(mode: Mode, key: KeyInput) -> Option<EditAction> {
    unimplemented!()
}

/// The key help: a heading per mode, then one line per binding group.
/// A line that runs a command is `keys  ->  command`; a line that edits
/// the input is `keys  =  what it does`.
pub fn help_lines() -> Vec<String> {
    unimplemented!()
}
