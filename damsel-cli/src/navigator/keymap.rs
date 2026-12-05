//! Keys to commands: one default table read by `translate`, by
//! `default_bindings` and by `help_lines`.

use std::sync::LazyLock;

use super::command::{
    Command, FocusArg, MarkArg, MarkSlot, PageDirection, SearchArg, ViewTarget, XrefDirection,
};
use super::location::ViewKind;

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
    /// Delete.
    Delete,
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
    /// Shift. Ignored for characters, whose case already says it, and for
    /// `Key::BackTab`, which is Shift-Tab by definition. With any other
    /// named key (Tab, Enter, the arrows, Home, End, Page Up and Down, the
    /// function keys, Esc, Backspace) Shift makes a different key, which is
    /// unbound unless a row of the table names it.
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
        KeyInput {
            key,
            mods: Mods::default(),
        }
    }

    /// A character with no modifier.
    pub fn ch(c: char) -> KeyInput {
        KeyInput::plain(Key::Char(c))
    }

    /// A character with Control.
    pub fn ctrl(c: char) -> KeyInput {
        KeyInput {
            key: Key::Char(c),
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
        }
    }

    /// A key with Alt.
    pub fn alt(key: Key) -> KeyInput {
        KeyInput {
            key,
            mods: Mods {
                alt: true,
                ..Mods::default()
            },
        }
    }
}

/// The first key of a two-key sequence that has been pressed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct KeySeq {
    prefix: Option<char>,
}

impl KeySeq {
    /// Whether a first key is waiting for its second.
    pub fn is_pending(&self) -> bool {
        self.prefix.is_some()
    }

    /// The first key that is waiting for its second, for a status line.
    pub fn pending_prefix(&self) -> Option<Key> {
        self.prefix.map(Key::Char)
    }
}

/// What a key press did.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum KeyOutcome {
    /// The first key of a sequence; the next key completes or cancels it.
    Pending,
    /// The key is bound to this command.
    Command(Command),
    /// The key is an editing step of the input line of a text mode.
    Edit(EditAction),
    /// The key is not bound. In a text mode a character key is text.
    Unbound,
}

/// An editing step of the text modes, handled by the input line and not
/// by a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
    /// Delete the character before the text cursor.
    DeleteBefore,
    /// Delete the character at the text cursor.
    DeleteAt,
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
    TABLE.iter().map(Row::binding).collect()
}

/// Feed one key press. `seq` holds the first key of a two-key sequence
/// between calls.
///
/// In the Normal mode, `Esc`, or a second key that completes nothing,
/// clears the pending first key and gives `Unbound`; the key is used up.
/// Two keys are never used up this way: Control-c, which has its usual
/// outcome (the first key is dropped), and any key in another mode. When
/// `mode` is not Normal while a first key is pending, the first key is
/// dropped and the key is looked up as usual, so `Esc` cancels there.
pub fn translate(seq: &mut KeySeq, mode: Mode, key: KeyInput) -> KeyOutcome {
    let key = normalize(key);
    if let Some(first) = seq.prefix.take()
        && mode == Mode::Normal
        && key != KeyInput::ctrl('c')
    {
        // The second key of a sequence: anything that completes nothing
        // (Esc included) only clears the prefix.
        if let (Key::Char(second), false, false) = (key.key, key.mods.ctrl, key.mods.alt) {
            let found = TABLE.iter().find_map(|row| match row.input {
                Input::Seq(f, s) if row.mode == mode && f == first => row.complete(s, second),
                _ => None,
            });
            if let Some(command) = found {
                return KeyOutcome::Command(command);
            }
        }
        return KeyOutcome::Unbound;
    }
    for row in TABLE.iter().filter(|row| row.mode == mode) {
        match (row.input, &row.target) {
            (Input::Key(k, m), Target::Command(command)) if (k, m) == (key.key, key.mods) => {
                return KeyOutcome::Command(command.clone());
            }
            (Input::Key(k, m), Target::Edit(action)) if (k, m) == (key.key, key.mods) => {
                return KeyOutcome::Edit(*action);
            }
            (Input::Seq(first, _), _) if key == KeyInput::ch(first) => {
                seq.prefix = Some(first);
                return KeyOutcome::Pending;
            }
            _ => {}
        }
    }
    KeyOutcome::Unbound
}

/// The editing step the table gives to `key` in a text mode, if any.
pub fn edit_action(mode: Mode, key: KeyInput) -> Option<EditAction> {
    let key = normalize(key);
    TABLE.iter().find_map(|row| match (row.input, &row.target) {
        (Input::Key(k, m), Target::Edit(action))
            if row.mode == mode && (k, m) == (key.key, key.mods) =>
        {
            Some(*action)
        }
        _ => None,
    })
}

/// The key help: a heading per mode, then one line per binding group.
/// A line that runs a command is `keys  ->  command`; a line that edits
/// the input is `keys  =  what it does`.
pub fn help_lines() -> Vec<String> {
    let mut lines = Vec::new();
    let mut group: Vec<&str> = Vec::new();
    let mut previous: Option<(Mode, String, &str)> = None;
    let flush =
        |lines: &mut Vec<String>, group: &mut Vec<&str>, entry: &Option<(Mode, String, &str)>| {
            if let Some((_, text, arrow)) = entry {
                lines.push(format!("{}  {arrow}  {text}", group.join(", ")));
            }
            group.clear();
        };
    for row in TABLE.iter() {
        let (text, arrow) = row.help();
        let same = previous
            .as_ref()
            .is_some_and(|(mode, t, _)| *mode == row.mode && *t == text);
        if !same {
            flush(&mut lines, &mut group, &previous);
            if previous
                .as_ref()
                .is_none_or(|(mode, _, _)| *mode != row.mode)
            {
                lines.push(format!("{} mode", row.mode.name()));
            }
        }
        group.push(row.label);
        previous = Some((row.mode, text, arrow));
    }
    flush(&mut lines, &mut group, &previous);
    lines
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Normal => "Normal",
            Mode::Prompt => "Prompt",
            Mode::Palette => "Palette",
            Mode::Search => "Search",
        }
    }
}

impl EditAction {
    fn describe(self) -> &'static str {
        match self {
            EditAction::Submit => "accept the text, or run the selected entry",
            EditAction::Clear => "clear the text",
            EditAction::CursorLeft => "move the text cursor left",
            EditAction::CursorRight => "move the text cursor right",
            EditAction::CursorHome => "move the text cursor to the start",
            EditAction::CursorEnd => "move the text cursor to the end",
            EditAction::DeleteBefore => "delete the character before the text cursor",
            EditAction::DeleteAt => "delete the character at the text cursor",
            EditAction::SelectPrev => "select the previous entry",
            EditAction::SelectNext => "select the next entry",
            EditAction::NextCategory => "select the next category",
        }
    }
}

/// A character key ignores Shift: its case already says it. So does
/// `BackTab`, which is Shift-Tab already.
fn normalize(mut key: KeyInput) -> KeyInput {
    if matches!(key.key, Key::Char(_) | Key::BackTab) {
        key.mods.shift = false;
    }
    key
}

// ---- the default table

/// What a row waits for.
#[derive(Clone, Copy)]
enum Input {
    Key(Key, Mods),
    /// A first character and the second key that completes it.
    Seq(char, Second),
}

#[derive(Clone, Copy)]
enum Second {
    Char(char),
    /// Any mark slot, `a` to `z`.
    Slot,
}

enum Target {
    Command(Command),
    /// A command built from the slot letter.
    Slot(fn(MarkSlot) -> Command),
    Edit(EditAction),
}

struct Row {
    mode: Mode,
    input: Input,
    label: &'static str,
    target: Target,
}

impl Row {
    fn complete(&self, second: Second, typed: char) -> Option<Command> {
        match (second, &self.target) {
            (Second::Char(c), Target::Command(command)) if c == typed => Some(command.clone()),
            (Second::Slot, Target::Slot(make)) => MarkSlot::new(typed).map(make),
            _ => None,
        }
    }

    fn binding(&self) -> Binding {
        let sample = || MarkSlot::new('a').unwrap_or_else(|| unreachable!("a is a slot"));
        let keys = match self.input {
            Input::Key(key, mods) => vec![KeyInput { key, mods }],
            Input::Seq(first, Second::Char(c)) => vec![KeyInput::ch(first), KeyInput::ch(c)],
            Input::Seq(first, Second::Slot) => vec![KeyInput::ch(first), KeyInput::ch('a')],
        };
        let target = match &self.target {
            Target::Command(command) => BindingTarget::Command(command.clone()),
            Target::Slot(make) => BindingTarget::Command(make(sample())),
            Target::Edit(action) => BindingTarget::Edit(*action),
        };
        Binding {
            mode: self.mode,
            keys,
            label: self.label,
            target,
        }
    }

    /// The help text of the row and the arrow that tells its kind.
    fn help(&self) -> (String, &'static str) {
        match &self.target {
            Target::Command(command) => (command.to_string(), "->"),
            Target::Slot(make) => {
                let sample =
                    make(MarkSlot::new('a').unwrap_or_else(|| unreachable!("a is a slot")));
                let text = sample.to_string();
                (format!("{}{{a-z}}", text.trim_end_matches('a')), "->")
            }
            Target::Edit(action) => (action.describe().to_string(), "="),
        }
    }
}

const NONE: Mods = Mods {
    ctrl: false,
    alt: false,
    shift: false,
};

fn row(mode: Mode, input: Input, label: &'static str, target: Target) -> Row {
    Row {
        mode,
        input,
        label,
        target,
    }
}

fn ch(c: char, label: &'static str, command: Command) -> Row {
    row(
        Mode::Normal,
        Input::Key(Key::Char(c), NONE),
        label,
        Target::Command(command),
    )
}

fn ctrl_in(mode: Mode, c: char, label: &'static str, command: Command) -> Row {
    let mods = Mods {
        ctrl: true,
        alt: false,
        shift: false,
    };
    row(
        mode,
        Input::Key(Key::Char(c), mods),
        label,
        Target::Command(command),
    )
}

fn ctrl(c: char, label: &'static str, command: Command) -> Row {
    ctrl_in(Mode::Normal, c, label, command)
}

fn key(k: Key, label: &'static str, command: Command) -> Row {
    row(
        Mode::Normal,
        Input::Key(k, NONE),
        label,
        Target::Command(command),
    )
}

fn alt(k: Key, label: &'static str, command: Command) -> Row {
    let mods = Mods {
        ctrl: false,
        alt: true,
        shift: false,
    };
    row(
        Mode::Normal,
        Input::Key(k, mods),
        label,
        Target::Command(command),
    )
}

fn edit(mode: Mode, k: Key, label: &'static str, action: EditAction) -> Row {
    row(mode, Input::Key(k, NONE), label, Target::Edit(action))
}

fn text_mode_keys(mode: Mode) -> Vec<Row> {
    let clear = Mods {
        ctrl: true,
        alt: false,
        shift: false,
    };
    vec![
        row(
            mode,
            Input::Key(Key::Esc, NONE),
            "Esc",
            Target::Command(Command::Cancel),
        ),
        ctrl_in(mode, 'c', "Ctrl-c", Command::Cancel),
        ctrl_in(mode, 'l', "Ctrl-l", Command::Redraw),
        edit(mode, Key::Enter, "Enter", EditAction::Submit),
        row(
            mode,
            Input::Key(Key::Char('u'), clear),
            "Ctrl-u",
            Target::Edit(EditAction::Clear),
        ),
        edit(mode, Key::Left, "Left", EditAction::CursorLeft),
        edit(mode, Key::Right, "Right", EditAction::CursorRight),
        edit(mode, Key::Home, "Home", EditAction::CursorHome),
        edit(mode, Key::End, "End", EditAction::CursorEnd),
        edit(mode, Key::Backspace, "Backspace", EditAction::DeleteBefore),
        edit(mode, Key::Delete, "Delete", EditAction::DeleteAt),
    ]
}

static TABLE: LazyLock<Vec<Row>> = LazyLock::new(build_table);

fn page(direction: PageDirection, half: bool) -> Command {
    Command::Page { direction, half }
}

fn xrefs(direction: XrefDirection) -> Command {
    Command::Xrefs {
        direction,
        target: None,
        kind: None,
    }
}

fn view(kind: ViewKind) -> Command {
    Command::View(ViewTarget::Kind(kind))
}

fn build_table() -> Vec<Row> {
    use PageDirection::{Down, Up};
    let seq = |first, second, label, command| {
        row(
            Mode::Normal,
            Input::Seq(first, second),
            label,
            Target::Command(command),
        )
    };
    let slot = |first, label, make: fn(MarkSlot) -> Command| {
        row(
            Mode::Normal,
            Input::Seq(first, Second::Slot),
            label,
            Target::Slot(make),
        )
    };
    let mut rows = vec![
        ch('j', "j", Command::Down(None)),
        key(Key::Down, "Down", Command::Down(None)),
        ch('k', "k", Command::Up(None)),
        key(Key::Up, "Up", Command::Up(None)),
        ctrl('d', "Ctrl-d", page(Down, true)),
        ctrl('u', "Ctrl-u", page(Up, true)),
        ctrl('f', "Ctrl-f", page(Down, false)),
        key(Key::PageDown, "PgDn", page(Down, false)),
        ctrl('b', "Ctrl-b", page(Up, false)),
        key(Key::PageUp, "PgUp", page(Up, false)),
        seq('g', Second::Char('g'), "gg", Command::Top),
        ch('G', "G", Command::Bottom),
        key(Key::Enter, "Enter", Command::Follow(None)),
        ctrl('o', "Ctrl-o", Command::Back),
        key(Key::Backspace, "Backspace", Command::Back),
        alt(Key::Left, "Alt-Left", Command::Back),
        ctrl('i', "Ctrl-i", Command::Forward),
        alt(Key::Right, "Alt-Right", Command::Forward),
        key(Key::Tab, "Tab", Command::Focus(FocusArg::Next)),
        key(Key::BackTab, "Shift-Tab", Command::Focus(FocusArg::Prev)),
        ch('/', "/", Command::Search(SearchArg::Prompt)),
        ch(']', "]", Command::Search(SearchArg::Next)),
        ch('[', "[", Command::Search(SearchArg::Prev)),
        ch('x', "x", xrefs(XrefDirection::To)),
        ch('X', "X", xrefs(XrefDirection::From)),
        ch('n', "n", Command::Rename(None)),
        ch(';', ";", Command::Comment(None)),
        ch('t', "t", Command::Tag(None)),
        slot('m', "m{a-z}", |s| Command::Mark(MarkArg::Set(s))),
        slot('\'', "'{a-z}", |s| Command::Mark(MarkArg::Jump(s))),
        ch('u', "u", Command::Undo),
        ctrl('r', "Ctrl-r", Command::Redo),
        ch('1', "1", view(ViewKind::Functions)),
        ch('2', "2", view(ViewKind::Disasm)),
        ch('3', "3", view(ViewKind::Pseudo)),
        ch('4', "4", view(ViewKind::Split)),
        ch('5', "5", view(ViewKind::Hex)),
        ch('6', "6", view(ViewKind::Strings)),
        ch('p', "p", Command::View(ViewTarget::Toggle)),
        ch('K', "K", Command::Inspect(None)),
        ch('y', "y", Command::CopyAddress),
        ch(':', ":", Command::Palette),
        ch('?', "?", Command::Help),
        key(Key::F(1), "F1", Command::Help),
        key(Key::Esc, "Esc", Command::Cancel),
        ctrl('c', "Ctrl-c", Command::CancelJobs),
        ctrl('l', "Ctrl-l", Command::Redraw),
        ch('q', "q", Command::Close),
    ];
    rows.extend(text_mode_keys(Mode::Prompt));
    rows.extend(text_mode_keys(Mode::Palette));
    rows.extend([
        edit(Mode::Palette, Key::Up, "Up", EditAction::SelectPrev),
        edit(Mode::Palette, Key::Down, "Down", EditAction::SelectNext),
        edit(Mode::Palette, Key::Tab, "Tab", EditAction::NextCategory),
    ]);
    rows.extend(text_mode_keys(Mode::Search));
    rows
}
