//! The session state of the navigator: where the analyst is, the lists with
//! their loaded pages, the text input that is open, and which answers of the
//! background workers are still wanted.
//!
//! The fields can be read freely. They are changed only by
//! [`update`](super::reducer::update); a test may build a state by setting
//! fields, but no other code should.

use std::collections::{BTreeMap, BTreeSet};

use damsel_project::nav::{FunctionCursor, NavFunction, NavString, NavXref, XrefCursor};

use super::command::{ColorMode, MAX_LINE_BYTES, PaneName, SortKey};
use super::effect::RequestKind;
use super::keymap::Mode;
use super::location::{HISTORY_CAP, History, Location};

/// The window of a list keeps at least this many pages of rows: whole pages
/// are cut from the far side only while the rows that stay are at least
/// this many times the page size.
pub const WINDOW_PAGES: usize = 3;

/// The most rows a page request asks for.
pub const MAX_PAGE_SIZE: usize = 2_000;

/// The fewest rows a page request asks for.
pub const MIN_PAGE_SIZE: usize = 100;

/// Lines of the screen that are not list rows (header, status, input).
pub const CHROME_ROWS: usize = 3;

/// The lists the navigator keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ListKind {
    /// The functions.
    Functions,
    /// The strings.
    Strings,
    /// The cross-references to one address.
    Xrefs,
}

/// How many list rows a screen of this size shows.
pub fn visible_rows(size: (u16, u16)) -> usize {
    usize::from(size.1).saturating_sub(CHROME_ROWS)
}

/// How many rows a page request asks for: twice the visible rows, at least
/// [`MIN_PAGE_SIZE`] and at most [`MAX_PAGE_SIZE`].
pub fn page_size(size: (u16, u16)) -> usize {
    visible_rows(size)
        .saturating_mul(2)
        .clamp(MIN_PAGE_SIZE, MAX_PAGE_SIZE)
}

/// The key of a string row: its address and encoding.
pub type StringKey = (u64, String);

/// A row of a list. The key names the row whatever its position is.
pub trait ListRow: Clone + std::fmt::Debug + PartialEq + Eq {
    /// What names a row.
    type Key: Clone + std::fmt::Debug + Ord;

    /// The key of this row.
    fn key(&self) -> Self::Key;

    /// Whether the key of this row is `key`.
    fn has_key(&self, key: &Self::Key) -> bool {
        self.key() == *key
    }
}

impl ListRow for NavFunction {
    type Key = FunctionCursor;

    fn key(&self) -> FunctionCursor {
        self.cursor()
    }
}

impl ListRow for NavString {
    type Key = StringKey;

    fn key(&self) -> StringKey {
        (self.address, self.encoding.clone())
    }

    fn has_key(&self, key: &StringKey) -> bool {
        self.address == key.0 && self.encoding == key.1
    }
}

impl ListRow for NavXref {
    type Key = XrefCursor;

    fn key(&self) -> XrefCursor {
        self.cursor
    }
}

/// What a list shows: the filter, the order and the kind or class filter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListQuery {
    /// Keep rows that contain this text, or match it as a regular
    /// expression; empty keeps every row.
    pub filter: String,
    /// The filter is a regular expression.
    pub regex: bool,
    /// The column that orders the rows.
    pub sort: SortKey,
    /// Highest first.
    pub descending: bool,
    /// Keep rows of this kind (reference kind) or class (string class).
    pub kind: Option<String>,
}

impl Default for ListQuery {
    fn default() -> ListQuery {
        ListQuery {
            filter: String::new(),
            regex: false,
            sort: SortKey::Addr,
            descending: false,
            kind: None,
        }
    }
}

/// What is known about the length of a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Total {
    /// Nothing yet.
    Unknown,
    /// At least this many rows.
    AtLeast(u64),
    /// Exactly this many rows.
    Exact(u64),
}

/// Why a page of a list is on its way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fetch {
    /// The window starts anew; the selection stays when its row is in the
    /// page, else the first row is selected.
    Reset,
    /// The first rows, selecting the first row.
    Top,
    /// The last rows, selecting the last row.
    Bottom,
    /// The rows after the window.
    After,
    /// The rows before the window.
    Before,
}

/// One list: a window of pages of a longer list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListState<R: ListRow> {
    /// What the list shows.
    pub query: ListQuery,
    /// The loaded pages, in list order.
    pub pages: Vec<Vec<R>>,
    /// The window starts at the first row of the list.
    pub at_start: bool,
    /// The window ends at the last row of the list.
    pub at_end: bool,
    /// The selected row, by its key. It is a row of the window, or nothing.
    pub selected: Option<R::Key>,
    /// The key to select again when the first page after a filter or sort
    /// holds it.
    pub reselect: Option<R::Key>,
    /// What is known about the length of the list.
    pub total: Total,
    /// The page that is on its way, if any.
    pub loading: Option<Fetch>,
    /// How many rows the page that is on its way was asked for.
    pub asked: usize,
    /// For the cross-references, the address they go to.
    pub anchor: Option<u64>,
}

impl<R: ListRow> ListState<R> {
    /// An empty list with the default query.
    pub fn new() -> ListState<R> {
        ListState {
            query: ListQuery::default(),
            pages: Vec::new(),
            at_start: false,
            at_end: false,
            selected: None,
            reselect: None,
            total: Total::Unknown,
            loading: None,
            asked: 0,
            anchor: None,
        }
    }

    /// The rows of the window, in list order.
    pub fn rows(&self) -> impl DoubleEndedIterator<Item = &R> {
        self.pages.iter().flatten()
    }

    /// The number of rows in the window.
    pub fn len(&self) -> usize {
        self.pages
            .iter()
            .map(Vec::len)
            .fold(0, usize::saturating_add)
    }

    /// The window holds no row.
    pub fn is_empty(&self) -> bool {
        self.pages.iter().all(Vec::is_empty)
    }

    /// The position of the row with this key in the window.
    pub fn index_of(&self, key: &R::Key) -> Option<usize> {
        self.rows().position(|row| row.has_key(key))
    }

    /// The position of the selected row in the window.
    pub fn selected_index(&self) -> Option<usize> {
        self.selected.as_ref().and_then(|key| self.index_of(key))
    }

    /// The selected row.
    pub fn selected_row(&self) -> Option<&R> {
        let key = self.selected.as_ref()?;
        self.rows().find(|row| row.has_key(key))
    }

    /// Select the row at this position of the window; a position past the
    /// end selects the last row. Nothing happens in an empty window.
    pub(crate) fn select_index(&mut self, index: usize) {
        let len = self.len();
        if len == 0 {
            return;
        }
        let key = self.rows().nth(index.min(len - 1)).map(R::key);
        if key.is_some() {
            self.selected = key;
        }
    }

    /// Empty the window for a new query, remembering the selected key.
    pub(crate) fn clear_for_query(&mut self) {
        self.reselect = self.selected.take().or(self.reselect.take());
        self.pages.clear();
        self.at_start = false;
        self.at_end = false;
        self.total = Total::Unknown;
        self.loading = None;
    }

    /// The rows of an arriving page that the window can take: at most the
    /// rows asked for, and none whose key the window (or the page itself)
    /// already holds.
    fn fresh(&self, mut rows: Vec<R>, fetch: Fetch) -> Vec<R> {
        if self.asked > 0 {
            rows.truncate(self.asked);
        }
        let replaces = matches!(fetch, Fetch::Reset | Fetch::Top | Fetch::Bottom);
        let mut known: BTreeSet<R::Key> = if replaces {
            BTreeSet::new()
        } else {
            self.rows().map(R::key).collect()
        };
        rows.into_iter()
            .filter(|row| known.insert(row.key()))
            .collect()
    }

    /// The position of the page that holds the selected row.
    fn selected_page(&self) -> Option<usize> {
        let key = self.selected.as_ref()?;
        self.pages
            .iter()
            .position(|page| page.iter().any(|row| row.has_key(key)))
    }

    /// Add a page that arrived for `fetch`, see [`Fetch`]. `size` is the
    /// current page size. `false` when the page was not added, because
    /// cutting the far side would remove the selected row: the selection
    /// keeps its row and the window stays as it was.
    pub(crate) fn receive(
        &mut self,
        fetch: Fetch,
        rows: Vec<R>,
        exhausted: bool,
        size: usize,
    ) -> bool {
        let rows = self.fresh(rows, fetch);
        let exhausted = exhausted || rows.is_empty();
        let keep = WINDOW_PAGES.saturating_mul(size);
        match fetch {
            Fetch::Reset | Fetch::Top | Fetch::Bottom => {
                self.pages.clear();
                if !rows.is_empty() {
                    self.pages.push(rows);
                }
                if fetch == Fetch::Bottom {
                    self.at_end = true;
                    self.at_start = exhausted;
                } else {
                    self.at_start = true;
                    self.at_end = exhausted;
                }
                let first = self.rows().next().map(R::key);
                let last = self.rows().next_back().map(R::key);
                let reselect = self.reselect.take();
                self.selected = match fetch {
                    Fetch::Reset => reselect
                        .filter(|key| self.index_of(key).is_some())
                        .or(first),
                    Fetch::Top => first,
                    _ => last,
                };
            }
            Fetch::After => {
                let mut lens: Vec<usize> = self.pages.iter().map(Vec::len).collect();
                if !rows.is_empty() {
                    lens.push(rows.len());
                }
                let mut remaining: usize = lens.iter().sum();
                let mut cut = 0;
                while cut + 1 < lens.len() && remaining.saturating_sub(lens[cut]) >= keep {
                    remaining -= lens[cut];
                    cut += 1;
                }
                if self.selected_page().is_some_and(|page| page < cut) {
                    return false;
                }
                if !rows.is_empty() {
                    self.pages.push(rows);
                }
                self.at_end = exhausted;
                if cut > 0 {
                    self.pages.drain(..cut);
                    self.at_start = false;
                }
            }
            Fetch::Before => {
                let added = usize::from(!rows.is_empty());
                let mut lens: Vec<usize> = self.pages.iter().map(Vec::len).collect();
                if added == 1 {
                    lens.insert(0, rows.len());
                }
                let mut remaining: usize = lens.iter().sum();
                let mut cut = 0;
                while cut + 1 < lens.len()
                    && remaining.saturating_sub(lens[lens.len() - 1 - cut]) >= keep
                {
                    remaining -= lens[lens.len() - 1 - cut];
                    cut += 1;
                }
                let kept_pages = lens.len() - cut;
                if self
                    .selected_page()
                    .is_some_and(|page| page + added >= kept_pages)
                {
                    return false;
                }
                if added == 1 {
                    self.pages.insert(0, rows);
                }
                self.at_start = exhausted;
                if cut > 0 {
                    self.pages.truncate(kept_pages);
                    self.at_end = false;
                }
            }
        }
        if self.selected_index().is_none() && self.selected.is_some() {
            let first = self.rows().next().map(R::key);
            self.selected = first;
        }
        let len = self.len() as u64;
        self.total = if self.at_start && self.at_end {
            Total::Exact(len)
        } else {
            match self.total {
                Total::Exact(n) => Total::Exact(n),
                Total::AtLeast(n) => Total::AtLeast(n.max(len)),
                Total::Unknown => Total::AtLeast(len),
            }
        };
        true
    }
}

impl<R: ListRow> Default for ListState<R> {
    fn default() -> ListState<R> {
        ListState::new()
    }
}

/// The settings `set` changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// When to use color.
    pub color: ColorMode,
    /// Whether the mouse is used.
    pub mouse: bool,
    /// Whether instruction bytes are shown.
    pub bytes: bool,
    /// Whether views follow each other's cursor.
    pub sync: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            color: ColorMode::Auto,
            mouse: false,
            bytes: true,
            sync: true,
        }
    }
}

/// One line of text with a cursor, as the text modes edit it. It never
/// holds more than [`MAX_LINE_BYTES`] bytes, a line break or a control
/// character.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextLine {
    text: String,
    cursor: usize,
}

impl TextLine {
    /// The text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The cursor, as a byte offset at a character boundary.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub(crate) fn is_consistent(&self) -> bool {
        self.text.len() <= MAX_LINE_BYTES && self.text.is_char_boundary(self.cursor)
    }

    /// Insert text at the cursor. A tab, a line break and a line or
    /// paragraph separator each become one blank, other control characters
    /// are left out, and so is every character from the first one that does
    /// not fit under the line limit.
    pub(crate) fn insert(&mut self, typed: &str) {
        let blank = |c: char| matches!(c, '\t' | '\n' | '\r' | '\u{2028}' | '\u{2029}');
        for c in typed.chars().filter_map(|c| match c {
            c if blank(c) => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        }) {
            if self.text.len().saturating_add(c.len_utf8()) > MAX_LINE_BYTES {
                break;
            }
            self.text.insert(self.cursor, c);
            self.cursor += c.len_utf8();
        }
    }

    pub(crate) fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub(crate) fn left(&mut self) {
        if let Some(c) = self.text[..self.cursor].chars().next_back() {
            self.cursor -= c.len_utf8();
        }
    }

    pub(crate) fn right(&mut self) {
        if let Some(c) = self.text[self.cursor..].chars().next() {
            self.cursor += c.len_utf8();
        }
    }

    pub(crate) fn home(&mut self) {
        self.cursor = 0;
    }

    pub(crate) fn end(&mut self) {
        self.cursor = self.text.len();
    }

    pub(crate) fn delete_before(&mut self) {
        if let Some(c) = self.text[..self.cursor].chars().next_back() {
            self.cursor -= c.len_utf8();
            self.text.remove(self.cursor);
        }
    }

    pub(crate) fn delete_at(&mut self) {
        if self.cursor < self.text.len() {
            self.text.remove(self.cursor);
        }
    }
}

/// What a prompt asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PromptKind {
    /// A new name.
    Rename,
    /// The text of a comment.
    Comment,
    /// A tag.
    Tag,
    /// An address or a name to go to.
    Goto,
}

/// An open prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    /// What it asks for.
    pub kind: PromptKind,
    /// The input line.
    pub line: TextLine,
}

/// How serious a status message is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    /// Information.
    Info,
    /// Something failed or was refused.
    Error,
}

/// The message of the status line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// How serious it is.
    pub severity: Severity,
    /// The text, free of control characters and at most
    /// [`MAX_LINE_BYTES`] bytes.
    pub text: String,
}

/// The session state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    /// Where the analyst is, and the places before and after it.
    pub history: History,
    /// The screen size in cells, wide then high.
    pub size: (u16, u16),
    /// The pane that has the focus.
    pub focus: PaneName,
    /// Which input the keys go to; it agrees with which input line is open.
    pub mode: Mode,
    /// The function list.
    pub functions: ListState<NavFunction>,
    /// The string list.
    pub strings: ListState<NavString>,
    /// The cross-references to the address of the current place, in the
    /// cross-reference view.
    pub xrefs: ListState<NavXref>,
    /// The text the search highlight is for.
    pub search: Option<String>,
    /// The command palette, when it is open.
    pub palette: Option<TextLine>,
    /// The prompt, when it is open.
    pub prompt: Option<Prompt>,
    /// The search input, when it is open.
    pub search_input: Option<TextLine>,
    /// The places a reference can lead to, when the analyst has to pick.
    pub picker: Option<Vec<Location>>,
    /// The help page is open.
    pub help: bool,
    /// The message of the status line.
    pub status: Option<Status>,
    /// The session settings.
    pub settings: Settings,
    /// The newest generation of each kind of request that is on its way.
    pub pending: BTreeMap<RequestKind, u64>,
    pub(crate) next_generation: u64,
}

impl State {
    /// A session at `start` on a screen of `size` cells. Nothing is loaded;
    /// the first resize event asks for what the first view needs.
    pub fn new(start: Location, size: (u16, u16)) -> State {
        State {
            history: History::new(start),
            size,
            focus: PaneName::default(),
            mode: Mode::Normal,
            functions: ListState::new(),
            strings: ListState::new(),
            xrefs: ListState::new(),
            search: None,
            palette: None,
            prompt: None,
            search_input: None,
            picker: None,
            help: false,
            status: None,
            settings: Settings::default(),
            pending: BTreeMap::new(),
            next_generation: 1,
        }
    }

    /// The generation the next request gets.
    pub fn next_generation(&self) -> u64 {
        self.next_generation
    }

    /// The text of the status line.
    pub fn status_text(&self) -> Option<&str> {
        self.status.as_ref().map(|status| status.text.as_str())
    }

    /// The input line of the open text mode.
    pub fn active_line(&self) -> Option<&TextLine> {
        match self.mode {
            Mode::Normal => None,
            Mode::Palette => self.palette.as_ref(),
            Mode::Prompt => self.prompt.as_ref().map(|prompt| &prompt.line),
            Mode::Search => self.search_input.as_ref(),
        }
    }

    pub(crate) fn active_line_mut(&mut self) -> Option<&mut TextLine> {
        match self.mode {
            Mode::Normal => None,
            Mode::Palette => self.palette.as_mut(),
            Mode::Prompt => self.prompt.as_mut().map(|prompt| &mut prompt.line),
            Mode::Search => self.search_input.as_mut(),
        }
    }

    /// Check what must hold after every event; the reason when it does not.
    pub fn check_invariants(&self) -> Result<(), String> {
        check_list("functions", ListKind::Functions, &self.functions, self)?;
        check_list("strings", ListKind::Strings, &self.strings, self)?;
        check_list("xrefs", ListKind::Xrefs, &self.xrefs, self)?;
        let open = (
            self.palette.is_some(),
            self.prompt.is_some(),
            self.search_input.is_some(),
        );
        let expected = match self.mode {
            Mode::Normal => (false, false, false),
            Mode::Palette => (true, false, false),
            Mode::Prompt => (false, true, false),
            Mode::Search => (false, false, true),
        };
        if open != expected {
            return Err(format!("mode {:?} with input lines {open:?}", self.mode));
        }
        let lines = [
            self.palette.as_ref(),
            self.prompt.as_ref().map(|prompt| &prompt.line),
            self.search_input.as_ref(),
        ];
        if lines
            .into_iter()
            .flatten()
            .any(|line| !line.is_consistent())
        {
            return Err("an input line is too long or its cursor is inside a character".into());
        }
        for (kind, generation) in &self.pending {
            if *generation >= self.next_generation {
                return Err(format!(
                    "pending {kind:?} at {generation}, next is {}",
                    self.next_generation
                ));
            }
        }
        if self.history.back_len() > HISTORY_CAP || self.history.forward_len() > HISTORY_CAP {
            return Err("a history stack is over its cap".into());
        }
        if let Some(status) = &self.status
            && (status.text.len() > MAX_LINE_BYTES || status.text.chars().any(char::is_control))
        {
            return Err("the status text is too long or holds a control character".into());
        }
        Ok(())
    }
}

fn check_list<R: ListRow>(
    name: &str,
    kind: ListKind,
    list: &ListState<R>,
    state: &State,
) -> Result<(), String> {
    if list.len() > (WINDOW_PAGES + 1) * MAX_PAGE_SIZE {
        return Err(format!("{name}: {} rows in the window", list.len()));
    }
    if list.pages.iter().any(Vec::is_empty) {
        return Err(format!("{name}: an empty page"));
    }
    if let Some(key) = &list.selected
        && list.index_of(key).is_none()
    {
        return Err(format!(
            "{name}: the selected key {key:?} is not in the window"
        ));
    }
    let pending = state.pending.contains_key(&RequestKind::Page(kind));
    if list.loading.is_some() != pending {
        return Err(format!(
            "{name}: loading {:?} with a pending page of {pending}",
            list.loading
        ));
    }
    Ok(())
}
