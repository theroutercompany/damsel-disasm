//! The update function: the only way the session state changes.
//!
//! [`update`] takes one event and returns the effects the front end has to
//! carry out. It is deterministic, does no I/O and does not panic on any
//! event in any state. The rules, by topic:
//!
//! * Generations. Every request takes the next generation number and the
//!   state keeps the newest one per kind of request. An answer or a failure
//!   that is not the newest of its kind is dropped without a trace. A new
//!   request of a kind that has one on its way first cancels it.
//! * Lists. A list holds a window of at most three pages. The selection is
//!   a key. The next page on a side is asked for, once, when the selection
//!   comes within half a page of the end of the window on that side.
//! * Places. `goto` asks to resolve; the answer is a history jump. `back`
//!   and `forward` move in the history. Opening a list row jumps to what the
//!   row names.
//! * Text modes. The palette, the prompts and the search input hold one line
//!   of at most the command language's line limit.
//! * Commands that need code that is not decoded here yet set the status
//!   `not available yet: <command>` and change nothing else.

use super::command::{
    Command, FilterArg, FocusArg, MAX_LINE_BYTES, Setting, SortKey, ViewTarget, XrefDirection,
    XrefKind, parse_palette,
};
use super::effect::{Effect, Event, PageAt, Place, Request, RequestKind, Response};
use super::keymap::{EditAction, Mode};
use super::location::{Location, ViewKind};
use super::state::{
    Fetch, ListKind, ListRow, ListState, Prompt, PromptKind, Severity, State, Status, TextLine,
    Total, page_size, visible_rows,
};
use super::text::escape_cell;

/// The width, in cells, from which the screen has a side pane (the
/// navigator) of [`SIDE_PANE_WIDTH`] cells beside the centre pane.
pub const NARROW_LAYOUT_BELOW: u16 = 100;
/// The width from which the screen also has a right pane of
/// [`RIGHT_PANE_WIDTH`] cells.
pub const WIDE_LAYOUT_FROM: u16 = 160;
/// The width of the navigator pane in the medium layout.
pub const SIDE_PANE_WIDTH: u16 = 32;
/// The width of the navigator and the right pane together in the wide layout.
pub const RIGHT_PANE_WIDTH: u16 = 76;
/// The default code view is the split view when the centre pane is this wide.
pub const SPLIT_MIN_CENTRE: u16 = 80;
/// The default code view is the split view when the body is this tall.
pub const SPLIT_MIN_BODY: usize = 36;

/// The code view that opens by default: the split view when the centre pane
/// has [`SPLIT_MIN_CENTRE`] columns or more or the body (the height less the
/// rows that are not list rows) has [`SPLIT_MIN_BODY`] rows or more, else the
/// disassembly.
///
/// The centre pane is the whole width below [`NARROW_LAYOUT_BELOW`], the
/// width less [`SIDE_PANE_WIDTH`] from there to [`WIDE_LAYOUT_FROM`], and the
/// width less [`RIGHT_PANE_WIDTH`] from there. The layout change that draws
/// the panes will own this function.
pub fn default_code_view(size: (u16, u16)) -> ViewKind {
    let width = size.0;
    let centre = if width < NARROW_LAYOUT_BELOW {
        width
    } else if width < WIDE_LAYOUT_FROM {
        width - SIDE_PANE_WIDTH
    } else {
        width - RIGHT_PANE_WIDTH
    };
    if centre >= SPLIT_MIN_CENTRE || visible_rows(size) >= SPLIT_MIN_BODY {
        ViewKind::Split
    } else {
        ViewKind::Disasm
    }
}

/// Apply one event to the state and return what the front end has to do.
pub fn update(state: &mut State, event: Event) -> Vec<Effect> {
    let mut fx = Vec::new();
    match event {
        Event::Command(command) => {
            state.status = None;
            run_command(state, &mut fx, command);
        }
        // While the help page is open the input line is hidden: it gets
        // neither text nor editing steps.
        Event::Edit(_) | Event::Text(_) if state.help => {}
        Event::Edit(action) => edit(state, &mut fx, action),
        Event::Text(typed) => {
            if let Some(line) = state.active_line_mut() {
                line.insert(&typed);
            }
        }
        Event::Resize(width, height) => {
            state.size = (width, height);
            ensure(state, &mut fx);
        }
        Event::Response {
            generation,
            response,
        } => answer(state, &mut fx, generation, response),
        Event::Failed {
            generation,
            kind,
            error,
        } => fail(state, generation, kind, &error),
    }
    fx
}

// ---- small helpers

/// `text` cut at a character boundary to at most the line limit.
fn bound(text: &str) -> String {
    if text.len() <= MAX_LINE_BYTES {
        return text.to_string();
    }
    let mut end = MAX_LINE_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// `text` without a last escape (`\xNN`, `\u{N}`) that is cut short.
fn without_cut_escape(text: &str) -> &str {
    let start = text.len().saturating_sub(12);
    let start = (start..=text.len())
        .find(|i| text.is_char_boundary(*i))
        .unwrap_or(text.len());
    let Some(slash) = text[start..].rfind('\\').map(|i| start + i) else {
        return text;
    };
    let tail = &text[slash..];
    let cut = match tail.as_bytes().get(1) {
        None => true,
        Some(b'x') => tail.len() < 4,
        Some(b'u') => !tail.contains('}'),
        Some(_) => false,
    };
    if cut { &text[..slash] } else { text }
}

fn set_status(state: &mut State, severity: Severity, text: &str) {
    let escaped = bound(&escape_cell(&bound(text)));
    let text = without_cut_escape(&escaped).to_string();
    state.status = Some(Status { severity, text });
}

fn not_yet(state: &mut State, command: &Command) {
    set_status(
        state,
        Severity::Info,
        &format!("not available yet: {command}"),
    );
}

fn is_code_view(view: ViewKind) -> bool {
    matches!(
        view,
        ViewKind::Disasm | ViewKind::Pseudo | ViewKind::Split | ViewKind::Hex
    )
}

fn list_of(view: ViewKind) -> Option<ListKind> {
    match view {
        ViewKind::Functions => Some(ListKind::Functions),
        ViewKind::Strings => Some(ListKind::Strings),
        ViewKind::Xrefs => Some(ListKind::Xrefs),
        _ => None,
    }
}

/// Run `$body` with `$l` bound to the list of kind `$list`.
macro_rules! on_list {
    ($state:expr, $list:expr, $l:ident => $body:expr) => {
        match $list {
            ListKind::Functions => {
                let $l = &mut $state.functions;
                $body
            }
            ListKind::Strings => {
                let $l = &mut $state.strings;
                $body
            }
            ListKind::Xrefs => {
                let $l = &mut $state.xrefs;
                $body
            }
        }
    };
}

// ---- requests and generations

fn issue(state: &mut State, fx: &mut Vec<Effect>, request: Request) {
    let kind = request.kind();
    if state.pending.contains_key(&kind) {
        fx.push(Effect::Cancel(kind));
    }
    let generation = state.next_generation;
    state.next_generation = generation.saturating_add(1);
    state.pending.insert(kind, generation);
    fx.push(Effect::Request {
        generation,
        request,
    });
}

/// Forget and cancel the page and the count of a list.
fn drop_pending(state: &mut State, fx: &mut Vec<Effect>, list: ListKind) {
    for kind in [RequestKind::Page(list), RequestKind::Count(list)] {
        if state.pending.remove(&kind).is_some() {
            fx.push(Effect::Cancel(kind));
        }
    }
    on_list!(state, list, l => l.loading = None);
}

fn at_for<R: ListRow>(list: &ListState<R>, fetch: Fetch) -> Option<PageAt<R::Key>> {
    match fetch {
        Fetch::Reset | Fetch::Top => Some(PageAt::First),
        Fetch::Bottom => Some(PageAt::Last),
        Fetch::After => list.rows().next_back().map(|row| PageAt::After(row.key())),
        Fetch::Before => list.rows().next().map(|row| PageAt::Before(row.key())),
    }
}

/// Ask for a page of a list.
fn fetch_page(state: &mut State, fx: &mut Vec<Effect>, list: ListKind, fetch: Fetch) {
    let size = page_size(state.size);
    let request = match list {
        ListKind::Functions => at_for(&state.functions, fetch).map(|at| Request::Functions {
            query: state.functions.query.clone(),
            at,
            size,
        }),
        ListKind::Strings => at_for(&state.strings, fetch).map(|at| Request::Strings {
            query: state.strings.query.clone(),
            at,
            size,
        }),
        ListKind::Xrefs => state.xrefs.anchor.and_then(|target| {
            at_for(&state.xrefs, fetch).map(|at| Request::Xrefs {
                query: state.xrefs.query.clone(),
                target,
                at,
                size,
            })
        }),
    };
    if let Some(request) = request {
        on_list!(state, list, l => {
            l.loading = Some(fetch);
            l.asked = size;
        });
        issue(state, fx, request);
    }
}

/// The page, if any, a list wants now: the first one when it is empty, more
/// rows when the window is shorter than the screen, and the next page on a
/// side when the selection is within half a page of its end.
fn wanted<R: ListRow>(list: &ListState<R>, size: (u16, u16)) -> Option<Fetch> {
    if list.loading.is_some() {
        return None;
    }
    if list.is_empty() {
        return (!(list.at_start && list.at_end)).then_some(Fetch::Reset);
    }
    let len = list.len();
    if len < visible_rows(size) {
        if !list.at_end {
            return Some(Fetch::After);
        }
        if !list.at_start {
            return Some(Fetch::Before);
        }
    }
    let half = page_size(size) / 2;
    let index = list.selected_index()?;
    if !list.at_end && len.saturating_sub(index + 1) < half {
        return Some(Fetch::After);
    }
    if !list.at_start && index < half {
        return Some(Fetch::Before);
    }
    None
}

/// Ask for what the view of the current place needs.
fn ensure(state: &mut State, fx: &mut Vec<Effect>) {
    let current = *state.history.current();
    let Some(list) = list_of(current.view) else {
        return;
    };
    if list == ListKind::Xrefs && state.xrefs.anchor != Some(current.address) {
        restart_xrefs(state, fx, current.address, None);
    }
    let size = state.size;
    if let Some(fetch) = on_list!(state, list, l => wanted(l, size)) {
        fetch_page(state, fx, list, fetch);
    }
}

/// A fresh cross-reference list for `target`.
fn restart_xrefs(state: &mut State, fx: &mut Vec<Effect>, target: u64, kind: Option<&XrefKind>) {
    drop_pending(state, fx, ListKind::Xrefs);
    state.xrefs = ListState::new();
    state.xrefs.anchor = Some(target);
    state.xrefs.query.kind = kind.map(|kind| kind.as_str().to_string());
}

// ---- answers

fn answer(state: &mut State, fx: &mut Vec<Effect>, generation: u64, response: Response) {
    let kind = response.kind();
    if state.pending.get(&kind) != Some(&generation) {
        return;
    }
    state.pending.remove(&kind);
    let proceed = match response {
        Response::Resolved(place) => {
            jump_to_place(state, place);
            true
        }
        Response::Functions(page) => received(
            state,
            fx,
            ListKind::Functions,
            |s| &mut s.functions,
            page.rows,
            page.exhausted,
        ),
        Response::Strings(page) => received(
            state,
            fx,
            ListKind::Strings,
            |s| &mut s.strings,
            page.rows,
            page.exhausted,
        ),
        Response::Xrefs(page) => received(
            state,
            fx,
            ListKind::Xrefs,
            |s| &mut s.xrefs,
            page.rows,
            page.exhausted,
        ),
        Response::Count { list, count } => {
            // A count below the rows that are loaded cannot be right.
            on_list!(state, list, l => {
                if count >= l.len() as u64 {
                    l.total = Total::Exact(count);
                }
            });
            return;
        }
    };
    if proceed {
        ensure(state, fx);
    }
}

fn received<R: ListRow>(
    state: &mut State,
    fx: &mut Vec<Effect>,
    list: ListKind,
    pick: fn(&mut State) -> &mut ListState<R>,
    rows: Vec<R>,
    exhausted: bool,
) -> bool {
    let size = page_size(state.size);
    let l = pick(state);
    let Some(fetch) = l.loading.take() else {
        return false;
    };
    let had_reselect = l.reselect.is_some();
    if !l.receive(fetch, rows, exhausted, size) {
        // The page would have cut the selected row: it is asked for again
        // when the selection comes near that end.
        return false;
    }
    let total = l.total;
    let anchor = l.anchor;
    let query = l.query.clone();
    if matches!(fetch, Fetch::Reset | Fetch::Top | Fetch::Bottom)
        && !matches!(total, Total::Exact(_))
    {
        issue(
            state,
            fx,
            Request::Count {
                list,
                query,
                target: anchor,
            },
        );
    }
    if list_of(state.history.current().view) == Some(list) {
        if fetch == Fetch::Reset && !had_reselect {
            select_place_row(state, list);
        }
        sync_place(state, list);
    }
    true
}

/// Select the row the place is at, if the window holds it.
fn select_place_row(state: &mut State, list: ListKind) {
    let address = state.history.current().address;
    let source_id = state.history.current().source_id;
    match list {
        ListKind::Functions => {
            let key = state
                .functions
                .rows()
                .find(|row| row.address == address && row.source_id == source_id)
                .map(|row| row.key());
            if key.is_some() {
                state.functions.selected = key;
            }
        }
        ListKind::Strings => {
            let key = state
                .strings
                .rows()
                .find(|row| row.address == address)
                .map(|row| row.key());
            if key.is_some() {
                state.strings.selected = key;
            }
        }
        ListKind::Xrefs => {}
    }
}

/// The cursor of the place follows the selected row of a list view.
fn sync_place(state: &mut State, list: ListKind) {
    match list {
        ListKind::Functions => {
            if let Some((source_id, address)) = state
                .functions
                .selected_row()
                .map(|row| (row.source_id, row.address))
            {
                state.history.show_row(source_id, Some(address), address);
            }
        }
        ListKind::Strings => {
            if let Some(address) = state.strings.selected_row().map(|row| row.address) {
                state.history.replace_current(None, address);
            }
        }
        ListKind::Xrefs => {}
    }
}

fn fail(state: &mut State, generation: u64, kind: RequestKind, error: &str) {
    if state.pending.get(&kind) != Some(&generation) {
        return;
    }
    state.pending.remove(&kind);
    if let RequestKind::Page(list) = kind {
        on_list!(state, list, l => l.loading = None);
    }
    set_status(state, Severity::Error, error);
}

fn jump_to_place(state: &mut State, place: Place) {
    let view = state.history.current().view;
    let view = if is_code_view(view) {
        view
    } else {
        default_code_view(state.size)
    };
    state.history.jump(Location {
        source_id: place.source_id,
        view,
        function: place.function,
        address: place.address,
    });
}

// ---- text modes

fn close_text_modes(state: &mut State) {
    state.mode = Mode::Normal;
    state.palette = None;
    state.prompt = None;
    state.search_input = None;
}

fn open_palette(state: &mut State) {
    close_text_modes(state);
    state.mode = Mode::Palette;
    state.palette = Some(TextLine::default());
}

fn open_prompt(state: &mut State, kind: PromptKind) {
    close_text_modes(state);
    state.mode = Mode::Prompt;
    state.prompt = Some(Prompt {
        kind,
        line: TextLine::default(),
    });
}

fn open_search(state: &mut State) {
    close_text_modes(state);
    state.mode = Mode::Search;
    state.search_input = Some(TextLine::default());
}

fn edit(state: &mut State, fx: &mut Vec<Effect>, action: EditAction) {
    if action == EditAction::Submit {
        submit(state, fx);
        return;
    }
    let Some(line) = state.active_line_mut() else {
        return;
    };
    match action {
        EditAction::Clear => line.clear(),
        EditAction::CursorLeft => line.left(),
        EditAction::CursorRight => line.right(),
        EditAction::CursorHome => line.home(),
        EditAction::CursorEnd => line.end(),
        EditAction::DeleteBefore => line.delete_before(),
        EditAction::DeleteAt => line.delete_at(),
        // The palette has no entries to select from yet.
        EditAction::SelectPrev
        | EditAction::SelectNext
        | EditAction::NextCategory
        | EditAction::Submit => {}
    }
}

fn submit(state: &mut State, fx: &mut Vec<Effect>) {
    let Some(line) = state.active_line() else {
        return;
    };
    let text = line.text().to_string();
    let command = match state.mode {
        Mode::Normal => return,
        Mode::Palette => match parse_palette(&text) {
            Ok(command) => command,
            Err(error) => {
                set_status(state, Severity::Error, &error.to_string());
                return;
            }
        },
        Mode::Prompt => {
            let kind = state.prompt.as_ref().map(|prompt| prompt.kind);
            let text = (!text.is_empty() || kind == Some(PromptKind::Comment)).then_some(text);
            let Some(text) = text else {
                set_status(state, Severity::Error, "the text is empty");
                return;
            };
            Some(match kind {
                Some(PromptKind::Rename) => Command::Rename(Some(text)),
                Some(PromptKind::Comment) => Command::Comment(Some(text)),
                Some(PromptKind::Tag) => Command::Tag(Some(text)),
                _ => Command::Goto(Some(text)),
            })
        }
        Mode::Search => {
            if text.is_empty() {
                set_status(state, Severity::Error, "the text is empty");
                return;
            }
            Some(Command::Search(super::command::SearchArg::Forward(text)))
        }
    };
    close_text_modes(state);
    if let Some(command) = command {
        fx.extend(update(state, Event::Command(command)));
    }
}

/// Close one thing: the help page, a picker, a text mode, the search
/// highlight, in this order. `false` when there was nothing to close.
fn close_one(state: &mut State) -> bool {
    if state.help {
        state.help = false;
    } else if state.picker.take().is_some() {
    } else if state.mode != Mode::Normal {
        close_text_modes(state);
    } else if state.search.take().is_some() {
    } else {
        return false;
    }
    true
}

// ---- commands

fn run_command(state: &mut State, fx: &mut Vec<Effect>, command: Command) {
    match &command {
        Command::Goto(Some(expression)) => {
            let expression = bound(expression);
            issue(state, fx, Request::Resolve { expression });
        }
        Command::Goto(None) => open_prompt(state, PromptKind::Goto),
        Command::Back => step_history(state, fx, true),
        Command::Forward => step_history(state, fx, false),
        Command::View(target) => switch_view(state, fx, *target),
        Command::Follow(_) => follow(state, fx, &command),
        Command::Xrefs {
            direction: XrefDirection::To,
            target: None,
            kind,
        } => xrefs_of_selection(state, fx, &command, kind.as_ref()),
        Command::Xrefs { .. } => not_yet(state, &command),
        Command::Filter(arg) => {
            let arg = arg.clone();
            change_query(state, fx, move |query| match arg {
                FilterArg::Text(text) => {
                    query.filter = bound(&text);
                    query.regex = false;
                }
                FilterArg::Regex(text) => {
                    query.filter = bound(&text);
                    query.regex = true;
                }
                FilterArg::Clear => {
                    query.filter.clear();
                    query.regex = false;
                }
            });
        }
        Command::Sort { key, descending } => {
            let (key, descending): (SortKey, bool) = (*key, *descending);
            change_query(state, fx, move |query| {
                query.sort = key;
                query.descending = descending;
            });
        }
        Command::Search(super::command::SearchArg::Prompt) => open_search(state),
        Command::Search(
            super::command::SearchArg::Forward(text) | super::command::SearchArg::Backward(text),
        ) => state.search = Some(bound(text)),
        Command::Search(_) => not_yet(state, &command),
        Command::Rename(None) => open_prompt(state, PromptKind::Rename),
        Command::Comment(None) => open_prompt(state, PromptKind::Comment),
        Command::Tag(None) => open_prompt(state, PromptKind::Tag),
        Command::Rename(Some(_))
        | Command::Comment(Some(_))
        | Command::Tag(Some(_))
        | Command::Mark(_)
        | Command::Undo
        | Command::Redo
        | Command::Inspect(_)
        | Command::Print { .. } => not_yet(state, &command),
        Command::Down(count) => step(state, fx, Move::Down(count.map_or(1, |n| n as usize))),
        Command::Up(count) => step(state, fx, Move::Up(count.map_or(1, |n| n as usize))),
        Command::Top => step(state, fx, Move::Top),
        Command::Bottom => step(state, fx, Move::Bottom),
        Command::Page { direction, half } => {
            let rows = visible_rows(state.size);
            let rows = if *half { rows / 2 } else { rows }.max(1);
            let mv = match direction {
                super::command::PageDirection::Down => Move::Down(rows),
                super::command::PageDirection::Up => Move::Up(rows),
            };
            step(state, fx, mv);
        }
        Command::Focus(FocusArg::Next) => state.focus = state.focus.next(),
        Command::Focus(FocusArg::Prev) => state.focus = state.focus.prev(),
        Command::Focus(FocusArg::Pane(pane)) => state.focus = pane.clone(),
        Command::Set(setting) => match *setting {
            Setting::Color(mode) => state.settings.color = mode,
            Setting::Mouse(on) => state.settings.mouse = on,
            Setting::Bytes(on) => state.settings.bytes = on,
            Setting::Sync(on) => state.settings.sync = on,
        },
        Command::CopyAddress => {
            let address = state.history.current().address;
            fx.push(Effect::CopyToClipboard(format!("{address:#x}")));
        }
        Command::Palette => open_palette(state),
        Command::Cancel => {
            close_one(state);
        }
        Command::CancelJobs => cancel_jobs(state, fx),
        Command::Redraw => {}
        Command::Close => {
            if !close_one(state) {
                fx.push(Effect::Quit);
            }
        }
        Command::Help => state.help = true,
        Command::Quit => fx.push(Effect::Quit),
    }
}

fn cancel_jobs(state: &mut State, fx: &mut Vec<Effect>) {
    let kinds: Vec<RequestKind> = state.pending.keys().copied().collect();
    state.pending.clear();
    state.functions.loading = None;
    state.strings.loading = None;
    state.xrefs.loading = None;
    fx.extend(kinds.into_iter().map(Effect::Cancel));
}

fn step_history(state: &mut State, fx: &mut Vec<Effect>, back: bool) {
    let moved = if back {
        state.history.back().map(|_| ())
    } else {
        state.history.forward().map(|_| ())
    };
    match moved {
        Ok(()) => {
            // The place wins: the row it names is selected when it is loaded.
            if let Some(list) = list_of(state.history.current().view) {
                select_place_row(state, list);
            }
            ensure(state, fx);
        }
        Err(edge) => set_status(state, Severity::Info, &edge.to_string()),
    }
}

fn switch_view(state: &mut State, fx: &mut Vec<Effect>, target: ViewTarget) {
    let view = match target {
        ViewTarget::Kind(view) => view,
        ViewTarget::Toggle => match state.history.current().view {
            ViewKind::Disasm => ViewKind::Pseudo,
            ViewKind::Pseudo => ViewKind::Disasm,
            other => other,
        },
    };
    state.history.switch_view(view);
    // A list that is still loaded shows the row of the place, as a step back does.
    if let Some(list) = list_of(view) {
        select_place_row(state, list);
    }
    ensure(state, fx);
}

/// Change the query of the list of the current view and ask for its first
/// page again.
fn change_query(
    state: &mut State,
    fx: &mut Vec<Effect>,
    change: impl FnOnce(&mut super::state::ListQuery),
) {
    let Some(list) = list_of(state.history.current().view) else {
        set_status(state, Severity::Error, "no list in this view");
        return;
    };
    drop_pending(state, fx, list);
    on_list!(state, list, l => {
        change(&mut l.query);
        l.clear_for_query();
    });
    ensure(state, fx);
}

// ---- moving in a list

#[derive(Clone, Copy)]
enum Move {
    Down(usize),
    Up(usize),
    Top,
    Bottom,
}

/// Move the selection; `Some(fetch)` when the target row is not loaded.
fn move_selection<R: ListRow>(list: &mut ListState<R>, mv: Move) -> Option<Fetch> {
    let len = list.len();
    match mv {
        Move::Top if !list.at_start => return Some(Fetch::Top),
        Move::Bottom if !list.at_end => return Some(Fetch::Bottom),
        _ => {}
    }
    if len == 0 {
        return None;
    }
    let target = match (mv, list.selected_index()) {
        (Move::Top, _) | (_, None) => 0,
        (Move::Bottom, _) => len - 1,
        (Move::Down(n), Some(i)) => i.saturating_add(n),
        (Move::Up(n), Some(i)) => i.saturating_sub(n),
    };
    list.select_index(target);
    None
}

fn step(state: &mut State, fx: &mut Vec<Effect>, mv: Move) {
    let Some(list) = list_of(state.history.current().view) else {
        return;
    };
    let fetch = on_list!(state, list, l => move_selection(l, mv));
    if let Some(fetch) = fetch {
        // Pressed again while that page is on its way: nothing new to ask.
        let pending = on_list!(state, list, l => l.loading == Some(fetch));
        if !pending {
            fetch_page(state, fx, list, fetch);
        }
        return;
    }
    sync_place(state, list);
    ensure(state, fx);
}

// ---- opening rows

fn follow(state: &mut State, fx: &mut Vec<Effect>, command: &Command) {
    let current = *state.history.current();
    let code = default_code_view(state.size);
    let place = match current.view {
        ViewKind::Functions => state.functions.selected_row().map(|row| Location {
            source_id: row.source_id,
            view: code,
            function: Some(row.address),
            address: row.address,
        }),
        ViewKind::Xrefs => state.xrefs.selected_row().map(|row| Location {
            source_id: current.source_id,
            view: code,
            function: row.function,
            address: row.from,
        }),
        ViewKind::Strings => {
            let Some(address) = state.strings.selected_row().map(|row| row.address) else {
                set_status(state, Severity::Error, "nothing selected");
                return;
            };
            open_xrefs(state, fx, address, None);
            return;
        }
        _ => {
            not_yet(state, command);
            return;
        }
    };
    match place {
        Some(place) => {
            state.history.jump(place);
            ensure(state, fx);
        }
        None => set_status(state, Severity::Error, "nothing selected"),
    }
}

fn xrefs_of_selection(
    state: &mut State,
    fx: &mut Vec<Effect>,
    command: &Command,
    kind: Option<&XrefKind>,
) {
    let target = match state.history.current().view {
        ViewKind::Functions => state.functions.selected_row().map(|row| row.address),
        ViewKind::Strings => state.strings.selected_row().map(|row| row.address),
        ViewKind::Xrefs => Some(state.history.current().address),
        _ => {
            not_yet(state, command);
            return;
        }
    };
    match target {
        Some(address) => open_xrefs(state, fx, address, kind),
        None => set_status(state, Severity::Error, "nothing selected"),
    }
}

fn open_xrefs(state: &mut State, fx: &mut Vec<Effect>, target: u64, kind: Option<&XrefKind>) {
    restart_xrefs(state, fx, target, kind);
    let source_id = state.history.current().source_id;
    state.history.jump(Location {
        source_id,
        view: ViewKind::Xrefs,
        function: None,
        address: target,
    });
    ensure(state, fx);
}
