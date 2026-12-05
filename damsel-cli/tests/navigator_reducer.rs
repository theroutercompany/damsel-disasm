//! The session state of the terminal navigator and the function that
//! updates it: events in, effects out, no terminal, project or thread.

use std::collections::BTreeSet;
use std::ops::Range;

use damsel_cli::navigator::command::{ColorMode, Command, MAX_LINE_BYTES, parse};
use damsel_cli::navigator::effect::{
    Effect, Event, Page, PageAt, Place, Request, RequestKind, Response,
};
use damsel_cli::navigator::keymap::{EditAction, Mode};
use damsel_cli::navigator::location::{HISTORY_CAP, Location, ViewKind};
use damsel_cli::navigator::reducer::update;
use damsel_cli::navigator::state::{
    Fetch, ListKind, ListQuery, ListRow, ListState, MAX_PAGE_SIZE, PromptKind, Severity, State,
    Total, visible_rows,
};
use damsel_project::nav::{FunctionCursor, NavFunction, NavString, NavXref, XrefCursor};

// ---------------------------------------------------------------------
// Helpers

fn at(view: ViewKind, address: u64) -> Location {
    Location {
        source_id: 1,
        view,
        function: None,
        address,
    }
}

fn new_state(view: ViewKind) -> State {
    State::new(at(view, 0), (80, 24))
}

fn func(address: u64) -> NavFunction {
    NavFunction {
        address,
        source_id: 1,
        name: None,
        seeds: Vec::new(),
        bound: None,
        size: None,
        callers: 0,
        callees: 0,
    }
}

fn funcs(range: Range<u64>) -> Vec<NavFunction> {
    range.map(func).collect()
}

fn fkey(address: u64) -> FunctionCursor {
    FunctionCursor {
        address,
        source_id: 1,
    }
}

fn string(address: u64) -> NavString {
    NavString {
        address,
        encoding: "utf8".to_string(),
        len: 4,
        class: None,
    }
}

fn xref(from: u64, n: u32) -> NavXref {
    NavXref {
        from,
        kind: "call".to_string(),
        target: "function:0x1".to_string(),
        function: Some(0x10),
        cursor: XrefCursor { from, n },
    }
}

fn command(line: &str) -> Command {
    parse(line)
        .expect("a line that parses")
        .expect("a line that holds a command")
}

fn run(state: &mut State, line: &str) -> Vec<Effect> {
    update(state, Event::Command(command(line)))
}

fn text(state: &mut State, typed: &str) -> Vec<Effect> {
    update(state, Event::Text(typed.to_string()))
}

fn edit(state: &mut State, action: EditAction) -> Vec<Effect> {
    update(state, Event::Edit(action))
}

fn respond(state: &mut State, generation: u64, response: Response) -> Vec<Effect> {
    update(
        state,
        Event::Response {
            generation,
            response,
        },
    )
}

/// The one request an effect list holds.
fn only_request(effects: &[Effect]) -> (u64, Request) {
    match effects {
        [
            Effect::Request {
                generation,
                request,
            },
        ] => (*generation, request.clone()),
        other => panic!("expected one request, got {other:?}"),
    }
}

fn functions_at(request: &Request) -> (PageAt<FunctionCursor>, usize) {
    match request {
        Request::Functions { at, size, .. } => (at.clone(), *size),
        other => panic!("expected a functions request, got {other:?}"),
    }
}

fn selected(state: &State) -> Option<u64> {
    state.functions.selected.map(|key| key.address)
}

fn window(state: &State) -> Vec<u64> {
    state.functions.rows().map(|row| row.address).collect()
}

/// A state in the function list whose first page of `rows` has arrived.
fn open_functions(rows: Range<u64>, exhausted: bool) -> State {
    let mut state = new_state(ViewKind::Functions);
    let (generation, _) = only_request(&update(&mut state, Event::Resize(80, 24)));
    let effects = respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(rows),
            exhausted,
        }),
    );
    // A page that does not reach the end of the list asks for the count.
    if !exhausted {
        let (generation, request) = only_request(&effects);
        assert!(matches!(request, Request::Count { .. }));
        respond(
            &mut state,
            generation,
            Response::Count {
                list: ListKind::Functions,
                count: 100_000,
            },
        );
    } else {
        assert!(effects.is_empty(), "{effects:?}");
    }
    state
}

/// A state whose window holds three pages of 100 functions, 0 to 299, the
/// list continuing after them, with the function `selected` selected.
fn three_pages(selected: u64) -> State {
    let mut state = new_state(ViewKind::Functions);
    state.functions.pages = vec![funcs(0..100), funcs(100..200), funcs(200..300)];
    state.functions.at_start = true;
    state.functions.at_end = false;
    state.functions.selected = Some(fkey(selected));
    state.functions.total = Total::AtLeast(300);
    state
}

fn status(state: &State) -> Option<&str> {
    state.status_text()
}

// ---------------------------------------------------------------------
// 1. Events and effects

#[test]
fn every_request_belongs_to_a_kind() {
    let query = ListQuery::default();
    let kinds = [
        (
            Request::Resolve {
                expression: "main".to_string(),
            },
            RequestKind::Resolve,
        ),
        (
            Request::Functions {
                query: query.clone(),
                at: PageAt::First,
                size: 100,
            },
            RequestKind::Page(ListKind::Functions),
        ),
        (
            Request::Strings {
                query: query.clone(),
                at: PageAt::Last,
                size: 100,
            },
            RequestKind::Page(ListKind::Strings),
        ),
        (
            Request::Xrefs {
                query: query.clone(),
                target: 0x10,
                at: PageAt::First,
                size: 100,
            },
            RequestKind::Page(ListKind::Xrefs),
        ),
        (
            Request::Count {
                list: ListKind::Strings,
                query,
                target: None,
            },
            RequestKind::Count(ListKind::Strings),
        ),
    ];
    for (request, kind) in kinds {
        assert_eq!(request.kind(), kind);
    }
}

#[test]
fn a_response_has_the_kind_of_its_request() {
    fn page<T>(rows: Vec<T>) -> Page<T> {
        Page {
            rows,
            exhausted: true,
        }
    }
    assert_eq!(
        Response::Resolved(Place {
            source_id: 1,
            function: None,
            address: 0
        })
        .kind(),
        RequestKind::Resolve
    );
    assert_eq!(
        Response::Functions(page(Vec::new())).kind(),
        RequestKind::Page(ListKind::Functions)
    );
    assert_eq!(
        Response::Strings(page(Vec::new())).kind(),
        RequestKind::Page(ListKind::Strings)
    );
    assert_eq!(
        Response::Xrefs(page(Vec::new())).kind(),
        RequestKind::Page(ListKind::Xrefs)
    );
    assert_eq!(
        Response::Count {
            list: ListKind::Xrefs,
            count: 3
        }
        .kind(),
        RequestKind::Count(ListKind::Xrefs)
    );
}

// ---------------------------------------------------------------------
// 2. Determinism

#[test]
fn the_same_state_and_event_give_the_same_result() {
    let events = [
        Event::Command(command("down 3")),
        Event::Command(command("goto main")),
        Event::Command(command("filter abc")),
        Event::Resize(120, 40),
        Event::Text("x".to_string()),
        Event::Edit(EditAction::Clear),
    ];
    for event in events {
        let mut a = open_functions(0..100, false);
        let mut b = a.clone();
        let first = update(&mut a, event.clone());
        let second = update(&mut b, event);
        assert_eq!(first, second);
        assert_eq!(a, b);
    }
}

// ---------------------------------------------------------------------
// 3. Generations

#[test]
fn generations_count_up_from_one_across_kinds() {
    let mut state = new_state(ViewKind::Disasm);
    let (first, _) = only_request(&run(&mut state, "goto a"));
    assert_eq!(first, 1);
    assert_eq!(state.next_generation(), 2);
    let (page, _) = only_request(&run(&mut state, "view strings"));
    assert_eq!(page, 2);
    assert_eq!(state.pending.get(&RequestKind::Resolve), Some(&1));
    assert_eq!(
        state.pending.get(&RequestKind::Page(ListKind::Strings)),
        Some(&2)
    );
}

#[test]
fn a_new_request_of_a_pending_kind_cancels_the_old_one_first() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "goto a");
    let effects = run(&mut state, "goto b");
    assert_eq!(effects.len(), 2, "{effects:?}");
    assert_eq!(effects[0], Effect::Cancel(RequestKind::Resolve));
    match &effects[1] {
        Effect::Request {
            generation,
            request: Request::Resolve { expression },
        } => {
            assert_eq!(*generation, 2);
            assert_eq!(expression, "b");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(state.pending.get(&RequestKind::Resolve), Some(&2));
}

#[test]
fn a_response_that_is_not_the_newest_of_its_kind_changes_nothing() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "goto a");
    run(&mut state, "goto b");
    let before = state.clone();
    let effects = respond(
        &mut state,
        1,
        Response::Resolved(Place {
            source_id: 1,
            function: Some(0x40),
            address: 0x44,
        }),
    );
    assert!(effects.is_empty());
    assert_eq!(state, before);
    // The newest one counts.
    respond(
        &mut state,
        2,
        Response::Resolved(Place {
            source_id: 1,
            function: Some(0x40),
            address: 0x44,
        }),
    );
    assert_eq!(state.history.current().address, 0x44);
    assert!(state.pending.is_empty());
}

#[test]
fn a_response_with_an_unknown_generation_changes_nothing() {
    let mut state = new_state(ViewKind::Disasm);
    let before = state.clone();
    for generation in [0, 1, 7, u64::MAX] {
        let effects = respond(
            &mut state,
            generation,
            Response::Resolved(Place {
                source_id: 1,
                function: None,
                address: 9,
            }),
        );
        assert!(effects.is_empty());
        assert_eq!(state, before);
    }
}

#[test]
fn a_response_is_answered_once() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "goto a");
    let place = Place {
        source_id: 1,
        function: None,
        address: 0x44,
    };
    respond(&mut state, 1, Response::Resolved(place));
    let before = state.clone();
    let effects = respond(&mut state, 1, Response::Resolved(place));
    assert!(effects.is_empty());
    assert_eq!(state, before);
}

#[test]
fn a_response_of_another_kind_does_not_use_the_generation_of_this_one() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "goto a");
    let before = state.clone();
    let effects = respond(
        &mut state,
        1,
        Response::Functions(Page {
            rows: funcs(0..3),
            exhausted: true,
        }),
    );
    assert!(effects.is_empty());
    assert_eq!(state, before);
}

#[test]
fn a_failure_that_is_not_the_newest_changes_nothing() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "goto a");
    run(&mut state, "goto b");
    let before = state.clone();
    for (generation, kind) in [
        (1, RequestKind::Resolve),
        (9, RequestKind::Resolve),
        (2, RequestKind::Page(ListKind::Functions)),
    ] {
        let effects = update(
            &mut state,
            Event::Failed {
                generation,
                kind,
                error: "late".to_string(),
            },
        );
        assert!(effects.is_empty());
        assert_eq!(state, before);
    }
}

#[test]
fn the_newest_failure_sets_an_error_status_and_forgets_the_request() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "goto a");
    let effects = update(
        &mut state,
        Event::Failed {
            generation: 1,
            kind: RequestKind::Resolve,
            error: "no such name".to_string(),
        },
    );
    assert!(effects.is_empty());
    assert_eq!(status(&state), Some("no such name"));
    assert_eq!(
        state.status.as_ref().map(|s| s.severity),
        Some(Severity::Error)
    );
    assert!(state.pending.is_empty());
}

#[test]
fn a_failure_text_is_escaped_and_bounded_by_the_line_limit() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "goto a");
    update(
        &mut state,
        Event::Failed {
            generation: 1,
            kind: RequestKind::Resolve,
            error: format!("bad\u{1b}[2J{}", "x".repeat(10_000)),
        },
    );
    let shown = status(&state).expect("a status");
    assert!(shown.starts_with("bad\\x1b[2J"), "{shown}");
    assert!(shown.len() <= MAX_LINE_BYTES);
    assert!(!shown.chars().any(char::is_control));
}

#[test]
fn a_failed_page_leaves_the_list_ready_to_ask_again() {
    let mut state = new_state(ViewKind::Functions);
    let (generation, _) = only_request(&update(&mut state, Event::Resize(80, 24)));
    update(
        &mut state,
        Event::Failed {
            generation,
            kind: RequestKind::Page(ListKind::Functions),
            error: "disk".to_string(),
        },
    );
    assert_eq!(state.functions.loading, None);
    assert!(state.pending.is_empty());
    let (_, request) = only_request(&update(&mut state, Event::Resize(80, 24)));
    assert_eq!(functions_at(&request).0, PageAt::First);
}

// ---------------------------------------------------------------------
// 4. Lists

#[test]
fn the_first_page_is_asked_for_when_a_list_is_shown() {
    let mut state = new_state(ViewKind::Functions);
    let effects = update(&mut state, Event::Resize(80, 24));
    assert_eq!(
        effects,
        vec![Effect::Request {
            generation: 1,
            request: Request::Functions {
                query: ListQuery::default(),
                at: PageAt::First,
                size: 100,
            },
        }]
    );
    assert_eq!(state.functions.loading, Some(Fetch::Reset));
    // While it is on its way nothing more is asked.
    assert!(update(&mut state, Event::Resize(80, 24)).is_empty());
}

#[test]
fn the_page_size_is_twice_the_visible_rows_and_at_least_100() {
    let size_for = |width, height| {
        let mut state = State::new(at(ViewKind::Functions, 0), (80, 24));
        let (_, request) = only_request(&update(&mut state, Event::Resize(width, height)));
        functions_at(&request).1
    };
    assert_eq!(size_for(80, 24), 100);
    assert_eq!(size_for(80, 53), 100);
    assert_eq!(size_for(80, 54), 102);
    assert_eq!(size_for(200, 103), 200);
    assert_eq!(size_for(10, 0), 100);
    // A screen that reports a nonsense size does not make a huge query.
    assert_eq!(size_for(10, 1_000), 2 * 997);
    assert_eq!(size_for(10, 1_003), MAX_PAGE_SIZE);
    assert_eq!(size_for(10, u16::MAX), MAX_PAGE_SIZE);
    assert_eq!(MAX_PAGE_SIZE, 2_000);
}

#[test]
fn a_first_page_selects_the_first_row_and_gives_the_total() {
    let state = open_functions(0..10, true);
    assert_eq!(selected(&state), Some(0));
    assert_eq!(state.functions.total, Total::Exact(10));
    assert!(state.functions.at_start && state.functions.at_end);
    assert_eq!(state.functions.loading, None);
    assert!(state.pending.is_empty());
}

#[test]
fn a_page_that_does_not_reach_the_end_asks_for_the_count() {
    let mut state = new_state(ViewKind::Functions);
    let (generation, _) = only_request(&update(&mut state, Event::Resize(80, 24)));
    let effects = respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(0..100),
            exhausted: false,
        }),
    );
    let (count_generation, request) = only_request(&effects);
    assert_eq!(
        request,
        Request::Count {
            list: ListKind::Functions,
            query: ListQuery::default(),
            target: None
        }
    );
    assert_eq!(state.functions.total, Total::AtLeast(100));
    respond(
        &mut state,
        count_generation,
        Response::Count {
            list: ListKind::Functions,
            count: 4_321,
        },
    );
    assert_eq!(state.functions.total, Total::Exact(4_321));
}

#[test]
fn an_empty_first_page_is_an_empty_list() {
    let mut state = new_state(ViewKind::Functions);
    let (generation, _) = only_request(&update(&mut state, Event::Resize(80, 24)));
    let effects = respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: Vec::new(),
            exhausted: false,
        }),
    );
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(selected(&state), None);
    assert_eq!(state.functions.total, Total::Exact(0));
    // Nothing is asked again for an empty list.
    assert!(update(&mut state, Event::Resize(80, 24)).is_empty());
}

#[test]
fn moving_changes_the_selected_key_inside_the_window() {
    let mut state = open_functions(0..10, true);
    run(&mut state, "down");
    assert_eq!(selected(&state), Some(1));
    run(&mut state, "down 3");
    assert_eq!(selected(&state), Some(4));
    run(&mut state, "up");
    assert_eq!(selected(&state), Some(3));
    run(&mut state, "up 100");
    assert_eq!(selected(&state), Some(0));
    run(&mut state, "down 100");
    assert_eq!(selected(&state), Some(9));
    run(&mut state, "top");
    assert_eq!(selected(&state), Some(0));
    run(&mut state, "bottom");
    assert_eq!(selected(&state), Some(9));
}

#[test]
fn a_move_by_the_largest_count_does_not_overflow() {
    let mut state = open_functions(0..10, true);
    update(&mut state, Event::Command(Command::Down(Some(u32::MAX))));
    assert_eq!(selected(&state), Some(9));
    update(&mut state, Event::Command(Command::Up(Some(u32::MAX))));
    assert_eq!(selected(&state), Some(0));
}

#[test]
fn a_page_is_the_visible_rows_and_a_half_page_half_of_them() {
    // 24 rows on the screen leave 21 for the list.
    let mut state = open_functions(0..100, true);
    run(&mut state, "page down");
    assert_eq!(selected(&state), Some(21));
    run(&mut state, "page down half");
    assert_eq!(selected(&state), Some(31));
    run(&mut state, "page up half");
    assert_eq!(selected(&state), Some(21));
    run(&mut state, "page up");
    assert_eq!(selected(&state), Some(0));
}

#[test]
fn a_move_with_nothing_selected_selects_the_first_row() {
    let mut state = open_functions(0..10, true);
    state.functions.selected = None;
    run(&mut state, "down");
    assert_eq!(selected(&state), Some(0));
}

#[test]
fn moving_in_an_empty_list_does_nothing() {
    let mut state = open_functions(0..0, true);
    for line in ["down", "up", "top", "bottom", "page down", "page up half"] {
        let effects = run(&mut state, line);
        assert!(effects.is_empty(), "{line}: {effects:?}");
        assert_eq!(selected(&state), None);
    }
}

#[test]
fn the_next_page_is_asked_for_once_when_the_selection_is_within_half_a_page_of_the_end() {
    // Half a page is 50 rows; a window of 300 rows ends at index 299.
    let mut state = three_pages(248);
    assert!(run(&mut state, "down").is_empty()); // 249: 50 rows left
    let effects = run(&mut state, "down"); // 250: 49 rows left
    let (generation, request) = only_request(&effects);
    assert_eq!(
        request,
        Request::Functions {
            query: ListQuery::default(),
            at: PageAt::After(fkey(299)),
            size: 100,
        }
    );
    assert_eq!(state.functions.loading, Some(Fetch::After));
    assert_eq!(
        state.pending.get(&RequestKind::Page(ListKind::Functions)),
        Some(&generation)
    );
    // Once: moving on asks for nothing more while it is on its way.
    assert!(run(&mut state, "down").is_empty());
    assert!(run(&mut state, "down 10").is_empty());
}

#[test]
fn nothing_is_asked_for_at_the_end_of_the_list() {
    let mut state = three_pages(298);
    state.functions.at_end = true;
    assert!(run(&mut state, "down").is_empty());
    assert!(run(&mut state, "down").is_empty());
    assert_eq!(state.functions.loading, None);
}

#[test]
fn the_previous_page_is_asked_for_when_the_selection_nears_the_start() {
    let mut state = new_state(ViewKind::Functions);
    state.functions.pages = vec![funcs(100..200), funcs(200..300), funcs(300..400)];
    state.functions.at_start = false;
    state.functions.at_end = true;
    state.functions.selected = Some(fkey(151));
    assert!(run(&mut state, "up").is_empty()); // index 50
    let (_, request) = only_request(&run(&mut state, "up")); // index 49
    assert_eq!(
        request,
        Request::Functions {
            query: ListQuery::default(),
            at: PageAt::Before(fkey(100)),
            size: 100,
        }
    );
    assert_eq!(state.functions.loading, Some(Fetch::Before));
}

#[test]
fn a_page_that_arrives_is_added_on_its_side_and_the_far_side_is_cut() {
    let mut state = three_pages(249);
    let (generation, _) = only_request(&run(&mut state, "down"));
    let effects = respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(300..400),
            exhausted: false,
        }),
    );
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(state.functions.pages.len(), 3);
    assert_eq!(window(&state).first(), Some(&100));
    assert_eq!(window(&state).last(), Some(&399));
    // The selection keeps its key, not its index.
    assert_eq!(selected(&state), Some(250));
    // The window no longer starts at the start of the list.
    assert!(!state.functions.at_start);
    assert!(!state.functions.at_end);
    assert_eq!(state.functions.loading, None);
}

#[test]
fn the_last_page_of_the_list_marks_the_end_of_the_window() {
    let mut state = three_pages(249);
    let (generation, _) = only_request(&run(&mut state, "down"));
    respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(300..320),
            exhausted: true,
        }),
    );
    assert!(state.functions.at_end);
    assert_eq!(window(&state).last(), Some(&319));
}

#[test]
fn an_empty_page_that_is_not_marked_as_the_end_still_ends_the_list() {
    let mut state = three_pages(249);
    let (generation, _) = only_request(&run(&mut state, "down"));
    let effects = respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: Vec::new(),
            exhausted: false,
        }),
    );
    assert!(effects.is_empty());
    assert!(state.functions.at_end);
    assert_eq!(state.functions.pages.len(), 3);
}

#[test]
fn a_previous_page_is_added_in_front_and_the_selection_keeps_its_key() {
    let mut state = new_state(ViewKind::Functions);
    state.functions.pages = vec![funcs(100..200), funcs(200..300), funcs(300..400)];
    state.functions.at_start = false;
    state.functions.at_end = false;
    state.functions.selected = Some(fkey(121));
    let (generation, _) = only_request(&run(&mut state, "up"));
    assert_eq!(selected(&state), Some(120));
    let effects = respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(0..100),
            exhausted: true,
        }),
    );
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(selected(&state), Some(120));
    assert_eq!(window(&state).first(), Some(&0));
    assert_eq!(window(&state).last(), Some(&299));
    assert!(state.functions.at_start);
    assert!(!state.functions.at_end);
    assert_eq!(state.functions.pages.len(), 3);
}

#[test]
fn a_page_that_would_cut_the_selected_row_is_not_added() {
    let mut state = three_pages(249);
    let (generation, _) = only_request(&run(&mut state, "down")); // asks for the next page
    run(&mut state, "top"); // inside the window: selects row 0
    assert_eq!(selected(&state), Some(0));
    let before = window(&state);
    let effects = respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(300..400),
            exhausted: false,
        }),
    );
    // The selection keeps its key; the window and its end flags are as they
    // were; nothing is on its way and nothing is asked for.
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(window(&state), before);
    assert_eq!(selected(&state), Some(0));
    assert!(state.functions.at_start && !state.functions.at_end);
    assert_eq!(state.functions.loading, None);
    assert!(state.pending.is_empty());
    assert!(state.check_invariants().is_ok());
    // The page is asked for again when the selection nears that end.
    let effects = run(&mut state, "down 260");
    let (_, request) = only_request(&effects);
    assert_eq!(functions_at(&request).0, PageAt::After(fkey(299)));
}

#[test]
fn a_page_that_arrives_may_ask_for_the_next_one_when_the_selection_is_still_near() {
    // The selection sits 10 rows from the end; the new page brings 5 more
    // rows only, so it is still within half a page of the end.
    let mut state = three_pages(289);
    let (generation, _) = only_request(&run(&mut state, "down"));
    let effects = respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(300..305),
            exhausted: false,
        }),
    );
    let (_, request) = only_request(&effects);
    assert_eq!(functions_at(&request).0, PageAt::After(fkey(304)));
}

#[test]
fn a_filter_empties_the_window_and_asks_for_a_first_page() {
    let mut state = three_pages(42);
    let effects = run(&mut state, "filter alpha");
    let (_, request) = only_request(&effects);
    let query = ListQuery {
        filter: "alpha".to_string(),
        ..ListQuery::default()
    };
    assert_eq!(
        request,
        Request::Functions {
            query: query.clone(),
            at: PageAt::First,
            size: 100,
        }
    );
    assert!(state.functions.pages.is_empty());
    assert_eq!(selected(&state), None);
    assert_eq!(state.functions.total, Total::Unknown);
    assert_eq!(state.functions.query, query);
}

#[test]
fn the_selection_stays_when_the_new_first_page_holds_its_key() {
    let mut state = three_pages(42);
    let (generation, _) = only_request(&run(&mut state, "filter alpha"));
    respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(40..50),
            exhausted: true,
        }),
    );
    assert_eq!(selected(&state), Some(42));
}

#[test]
fn the_first_row_is_selected_when_the_new_first_page_lacks_the_key() {
    let mut state = three_pages(42);
    let (generation, _) = only_request(&run(&mut state, "sort size desc"));
    assert!(state.functions.query.descending);
    respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(500..510),
            exhausted: true,
        }),
    );
    assert_eq!(selected(&state), Some(500));
}

#[test]
fn filters_and_sorts_set_the_query() {
    let mut state = open_functions(0..10, true);
    run(&mut state, "filter regex ^sub_");
    assert_eq!(state.functions.query.filter, "^sub_");
    assert!(state.functions.query.regex);
    run(&mut state, "filter plain");
    assert_eq!(state.functions.query.filter, "plain");
    assert!(!state.functions.query.regex);
    run(&mut state, "sort callers desc");
    assert!(state.functions.query.descending);
    run(&mut state, "sort name");
    assert!(!state.functions.query.descending);
    run(&mut state, "filter clear");
    assert_eq!(state.functions.query.filter, "");
    assert!(!state.functions.query.regex);
}

#[test]
fn a_filter_while_a_page_is_pending_cancels_it() {
    let mut state = new_state(ViewKind::Functions);
    update(&mut state, Event::Resize(80, 24));
    let effects = run(&mut state, "filter x");
    assert_eq!(
        effects[0],
        Effect::Cancel(RequestKind::Page(ListKind::Functions))
    );
    assert!(matches!(effects[1], Effect::Request { generation: 2, .. }));
    assert_eq!(effects.len(), 2);
}

#[test]
fn a_filter_forgets_a_pending_count() {
    let mut state = new_state(ViewKind::Functions);
    let (generation, _) = only_request(&update(&mut state, Event::Resize(80, 24)));
    let effects = respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(0..100),
            exhausted: false,
        }),
    );
    let (count_generation, _) = only_request(&effects);
    let effects = run(&mut state, "filter x");
    assert_eq!(
        effects[0],
        Effect::Cancel(RequestKind::Count(ListKind::Functions))
    );
    let before = state.clone();
    let late = respond(
        &mut state,
        count_generation,
        Response::Count {
            list: ListKind::Functions,
            count: 7,
        },
    );
    assert!(late.is_empty());
    assert_eq!(state, before);
}

#[test]
fn top_and_bottom_ask_for_the_first_and_last_page_when_not_loaded_to_that_end() {
    let mut state = new_state(ViewKind::Functions);
    state.functions.pages = vec![funcs(100..200)];
    state.functions.at_start = false;
    state.functions.at_end = false;
    state.functions.selected = Some(fkey(150));

    let (generation, request) = only_request(&run(&mut state, "top"));
    assert_eq!(functions_at(&request).0, PageAt::First);
    assert_eq!(state.functions.loading, Some(Fetch::Top));
    assert_eq!(selected(&state), Some(150));
    respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(0..100),
            exhausted: false,
        }),
    );
    assert_eq!(selected(&state), Some(0));
    assert_eq!(window(&state).len(), 100);
    assert!(state.functions.at_start);

    let (generation, request) = only_request(
        &run(&mut state, "bottom")
            .into_iter()
            .filter(|e| matches!(e, Effect::Request { .. }))
            .collect::<Vec<_>>(),
    );
    assert_eq!(functions_at(&request).0, PageAt::Last);
    assert_eq!(state.functions.loading, Some(Fetch::Bottom));
    respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(900..1000),
            exhausted: false,
        }),
    );
    assert_eq!(selected(&state), Some(999));
    assert!(state.functions.at_end);
    assert!(!state.functions.at_start);
}

#[test]
fn top_in_a_window_that_starts_the_list_asks_for_nothing() {
    let mut state = three_pages(200);
    assert!(run(&mut state, "top").is_empty());
    assert_eq!(selected(&state), Some(0));
}

#[test]
fn the_string_and_cross_reference_lists_work_the_same_way() {
    let mut state = new_state(ViewKind::Strings);
    let (generation, request) = only_request(&update(&mut state, Event::Resize(80, 24)));
    assert!(matches!(
        request,
        Request::Strings {
            at: PageAt::First,
            size: 100,
            ..
        }
    ));
    respond(
        &mut state,
        generation,
        Response::Strings(Page {
            rows: vec![string(0x500), string(0x510), string(0x520)],
            exhausted: true,
        }),
    );
    run(&mut state, "down 2");
    assert_eq!(
        state.strings.selected.as_ref().map(|key| key.0),
        Some(0x520)
    );

    let mut state = State::new(at(ViewKind::Xrefs, 0x77), (80, 24));
    let (generation, request) = only_request(&update(&mut state, Event::Resize(80, 24)));
    assert!(matches!(
        request,
        Request::Xrefs {
            target: 0x77,
            at: PageAt::First,
            ..
        }
    ));
    respond(
        &mut state,
        generation,
        Response::Xrefs(Page {
            rows: vec![xref(0x40, 0), xref(0x40, 1), xref(0x50, 0)],
            exhausted: true,
        }),
    );
    run(&mut state, "down 2");
    assert_eq!(state.xrefs.selected, Some(XrefCursor { from: 0x50, n: 0 }));
}

// ---------------------------------------------------------------------
// 5. Places

#[test]
fn goto_asks_to_resolve_and_changes_nothing_else() {
    let mut state = new_state(ViewKind::Disasm);
    let before = state.clone();
    let effects = run(&mut state, "goto main + 4");
    assert_eq!(
        effects,
        vec![Effect::Request {
            generation: 1,
            request: Request::Resolve {
                expression: "main + 4".to_string()
            },
        }]
    );
    assert_eq!(state.history, before.history);
}

#[test]
fn a_resolved_place_is_a_history_jump_in_a_code_view() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "goto main");
    let effects = respond(
        &mut state,
        1,
        Response::Resolved(Place {
            source_id: 1,
            function: Some(0x1000),
            address: 0x1004,
        }),
    );
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(
        *state.history.current(),
        Location {
            source_id: 1,
            view: ViewKind::Disasm,
            function: Some(0x1000),
            address: 0x1004
        }
    );
    assert_eq!(state.history.back_len(), 1);
}

#[test]
fn a_resolved_place_opens_the_default_code_view_from_a_list_and_asks_for_what_it_needs() {
    // The default code view is the split view on a wide screen and the
    // disassembly on a narrow one.
    // Split when the centre pane has 80 columns or more, or the body (the
    // height less 3) has 36 rows or more. The centre pane is the width below
    // 100 columns, the width less 32 from 100 to 159, the width less 76 from
    // 160.
    for (width, height, view) in [
        (79, 24, ViewKind::Disasm),
        (80, 24, ViewKind::Split),
        (99, 24, ViewKind::Split),
        (100, 24, ViewKind::Disasm),
        (111, 24, ViewKind::Disasm),
        (112, 24, ViewKind::Split),
        (159, 24, ViewKind::Split),
        (160, 24, ViewKind::Split),
        (79, 38, ViewKind::Disasm),
        (79, 39, ViewKind::Split),
        (100, 38, ViewKind::Disasm),
        (100, 39, ViewKind::Split),
    ] {
        let mut state = State::new(at(ViewKind::Functions, 0), (width, height));
        run(&mut state, "goto main");
        respond(
            &mut state,
            1,
            Response::Resolved(Place {
                source_id: 1,
                function: Some(0x1000),
                address: 0x1000,
            }),
        );
        assert_eq!(state.history.current().view, view, "{width}x{height}");
    }
}

#[test]
fn a_resolved_place_from_the_cross_reference_view_opens_a_code_view() {
    let mut state = State::new(at(ViewKind::Xrefs, 0x10), (80, 24));
    run(&mut state, "goto main");
    let effects = respond(
        &mut state,
        1,
        Response::Resolved(Place {
            source_id: 1,
            function: Some(0x1000),
            address: 0x1000,
        }),
    );
    // A jump from the xrefs view opens a code view; no list is needed.
    assert!(effects.is_empty(), "{effects:?}");
    assert_ne!(state.history.current().view, ViewKind::Xrefs);
}

#[test]
fn a_resolved_place_keeps_the_code_view_that_is_shown() {
    for view in [
        ViewKind::Hex,
        ViewKind::Pseudo,
        ViewKind::Split,
        ViewKind::Disasm,
    ] {
        // A narrow screen, whose default code view is the disassembly.
        let mut state = State::new(at(view, 0), (80, 24));
        run(&mut state, "goto main");
        respond(
            &mut state,
            1,
            Response::Resolved(Place {
                source_id: 1,
                function: Some(0x1000),
                address: 0x1000,
            }),
        );
        assert_eq!(state.history.current().view, view);
    }
}

#[test]
fn the_cross_reference_list_follows_the_address_of_the_place() {
    let mut state = State::new(at(ViewKind::Disasm, 0x10), (80, 24));
    let (generation, request) = only_request(&run(&mut state, "view xrefs"));
    assert!(matches!(request, Request::Xrefs { target: 0x10, .. }));
    respond(
        &mut state,
        generation,
        Response::Xrefs(Page {
            rows: vec![xref(0x40, 0)],
            exhausted: true,
        }),
    );
    assert_eq!(state.xrefs.anchor, Some(0x10));
    // The same place again asks for nothing.
    run(&mut state, "view disasm");
    assert!(run(&mut state, "view xrefs").is_empty());
    // Another address is another list.
    run(&mut state, "view disasm");
    run(&mut state, "goto main");
    respond(
        &mut state,
        2,
        Response::Resolved(Place {
            source_id: 1,
            function: Some(0x99),
            address: 0x99,
        }),
    );
    let (_, request) = only_request(&run(&mut state, "view xrefs"));
    assert!(matches!(request, Request::Xrefs { target: 0x99, .. }));
    assert_eq!(state.xrefs.anchor, Some(0x99));
    assert!(state.xrefs.is_empty());
    assert_eq!(state.xrefs.selected, None);
}

#[test]
fn a_failed_resolve_sets_an_error_and_leaves_the_history_alone() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "goto nowhere");
    let history = state.history.clone();
    let effects = update(
        &mut state,
        Event::Failed {
            generation: 1,
            kind: RequestKind::Resolve,
            error: "nowhere is not a name".to_string(),
        },
    );
    assert!(effects.is_empty());
    assert_eq!(state.history, history);
    assert_eq!(status(&state), Some("nowhere is not a name"));
}

fn jumped() -> State {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "goto main");
    respond(
        &mut state,
        1,
        Response::Resolved(Place {
            source_id: 1,
            function: Some(0x1000),
            address: 0x1004,
        }),
    );
    state
}

#[test]
fn back_and_forward_move_in_the_history() {
    let mut state = jumped();
    let target = *state.history.current();
    let effects = run(&mut state, "back");
    assert!(effects.is_empty());
    assert_eq!(*state.history.current(), at(ViewKind::Disasm, 0));
    assert_eq!(status(&state), None);
    let effects = run(&mut state, "forward");
    assert!(effects.is_empty());
    assert_eq!(*state.history.current(), target);
}

#[test]
fn back_and_forward_at_an_end_say_so_and_ask_for_nothing() {
    let mut state = new_state(ViewKind::Disasm);
    let history = state.history.clone();
    assert!(run(&mut state, "back").is_empty());
    assert_eq!(status(&state), Some("history start"));
    assert_eq!(state.history, history);
    assert!(run(&mut state, "forward").is_empty());
    assert_eq!(status(&state), Some("history end"));
    assert_eq!(state.history, history);
}

#[test]
fn back_to_a_list_view_asks_for_the_page_that_view_needs() {
    let mut state = new_state(ViewKind::Strings);
    run(&mut state, "goto main");
    respond(
        &mut state,
        1,
        Response::Resolved(Place {
            source_id: 1,
            function: Some(0x1000),
            address: 0x1000,
        }),
    );
    let (_, request) = only_request(&run(&mut state, "back"));
    assert!(matches!(
        request,
        Request::Strings {
            at: PageAt::First,
            ..
        }
    ));
}

#[test]
fn a_view_switch_keeps_the_address_and_asks_for_what_the_view_needs() {
    let mut state = State::new(at(ViewKind::Disasm, 0x10), (80, 24));
    let effects = run(&mut state, "view strings");
    let (_, request) = only_request(&effects);
    assert!(matches!(
        request,
        Request::Strings {
            at: PageAt::First,
            size: 100,
            ..
        }
    ));
    assert_eq!(*state.history.current(), at(ViewKind::Strings, 0x10));
    assert_eq!(state.history.back_len(), 0);
    // A code view needs nothing yet.
    assert!(run(&mut state, "view disasm").is_empty());
    assert_eq!(*state.history.current(), at(ViewKind::Disasm, 0x10));
    // The list that is loaded is not asked for again.
    let mut loaded = open_functions(0..10, true);
    run(&mut loaded, "view hex");
    assert!(run(&mut loaded, "view functions").is_empty());
}

#[test]
fn view_toggle_swaps_the_disassembly_and_the_pseudocode() {
    let mut state = State::new(at(ViewKind::Disasm, 0x10), (80, 24));
    run(&mut state, "view toggle");
    assert_eq!(state.history.current().view, ViewKind::Pseudo);
    run(&mut state, "view toggle");
    assert_eq!(state.history.current().view, ViewKind::Disasm);
    run(&mut state, "view hex");
    run(&mut state, "view toggle");
    assert_eq!(state.history.current().view, ViewKind::Hex);
}

#[test]
fn following_a_function_row_opens_that_function_in_the_default_code_view() {
    let mut state = new_state(ViewKind::Functions);
    state.functions.pages = vec![vec![func(0x10), func(0x20)]];
    state.functions.at_start = true;
    state.functions.at_end = true;
    state.functions.selected = Some(fkey(0x20));
    let effects = run(&mut state, "follow");
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(
        *state.history.current(),
        Location {
            source_id: 1,
            view: ViewKind::Split,
            function: Some(0x20),
            address: 0x20
        }
    );
    assert_eq!(state.history.back_len(), 1);
}

#[test]
fn following_a_cross_reference_row_jumps_to_its_site() {
    let mut state = State::new(at(ViewKind::Xrefs, 0x500), (80, 24));
    state.xrefs.anchor = Some(0x500);
    state.xrefs.pages = vec![vec![xref(0x40, 0), xref(0x44, 0)]];
    state.xrefs.at_start = true;
    state.xrefs.at_end = true;
    state.xrefs.selected = Some(XrefCursor { from: 0x44, n: 0 });
    let effects = run(&mut state, "follow");
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(
        *state.history.current(),
        Location {
            source_id: 1,
            view: ViewKind::Split,
            function: Some(0x10),
            address: 0x44
        }
    );
}

#[test]
fn following_a_string_row_opens_the_cross_references_to_it() {
    let mut state = new_state(ViewKind::Strings);
    state.strings.pages = vec![vec![string(0x500), string(0x510)]];
    state.strings.at_start = true;
    state.strings.at_end = true;
    state.strings.selected = Some((0x510, "utf8".to_string()));
    let effects = run(&mut state, "follow");
    let (_, request) = only_request(&effects);
    assert_eq!(
        request,
        Request::Xrefs {
            query: ListQuery::default(),
            target: 0x510,
            at: PageAt::First,
            size: 100,
        }
    );
    assert_eq!(*state.history.current(), at(ViewKind::Xrefs, 0x510));
    assert_eq!(state.history.back_len(), 1);
}

#[test]
fn following_with_nothing_selected_says_so() {
    let mut state = open_functions(0..0, true);
    let history = state.history.clone();
    assert!(run(&mut state, "follow").is_empty());
    assert_eq!(status(&state), Some("nothing selected"));
    assert_eq!(state.history, history);
}

#[test]
fn moving_the_selection_in_a_list_moves_the_cursor_without_a_jump() {
    let mut state = open_functions(0..10, true);
    run(&mut state, "down 3");
    let current = state.history.current();
    assert_eq!(current.address, 3);
    assert_eq!(current.function, Some(3));
    assert_eq!(state.history.back_len(), 0);
}

#[test]
fn the_cross_references_command_opens_the_list_for_the_selected_row() {
    let mut state = open_functions(0..10, true);
    run(&mut state, "down 2");
    let effects = run(&mut state, "xrefs to kind=call");
    let (_, request) = only_request(&effects);
    let query = ListQuery {
        kind: Some("call".to_string()),
        ..ListQuery::default()
    };
    assert_eq!(
        request,
        Request::Xrefs {
            query: query.clone(),
            target: 2,
            at: PageAt::First,
            size: 100,
        }
    );
    assert_eq!(state.history.current().view, ViewKind::Xrefs);
    assert_eq!(state.history.current().address, 2);
    assert_eq!(state.xrefs.query, query);
}

// ---------------------------------------------------------------------
// 6. Text modes

#[test]
fn the_text_modes_open_with_an_empty_line() {
    let cases: [(&str, Mode, Option<PromptKind>); 6] = [
        ("palette", Mode::Palette, None),
        ("search", Mode::Search, None),
        ("rename", Mode::Prompt, Some(PromptKind::Rename)),
        ("comment", Mode::Prompt, Some(PromptKind::Comment)),
        ("tag", Mode::Prompt, Some(PromptKind::Tag)),
        ("goto", Mode::Prompt, Some(PromptKind::Goto)),
    ];
    for (line, mode, kind) in cases {
        let mut state = new_state(ViewKind::Disasm);
        let effects = run(&mut state, line);
        assert!(effects.is_empty(), "{line}: {effects:?}");
        assert_eq!(state.mode, mode, "{line}");
        assert_eq!(state.prompt.as_ref().map(|p| p.kind), kind, "{line}");
        let input = state.active_line().expect("an input line");
        assert_eq!(input.text(), "");
        assert_eq!(input.cursor(), 0);
        assert!(state.check_invariants().is_ok());
    }
}

#[test]
fn a_command_with_its_text_does_not_open_a_mode() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "goto main");
    assert_eq!(state.mode, Mode::Normal);
    run(&mut state, "search forward abc");
    assert_eq!(state.mode, Mode::Normal);
}

#[test]
fn typed_text_goes_in_at_the_cursor_and_the_cursor_moves_by_whole_characters() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "palette");
    text(&mut state, "héllo");
    let line = state.active_line().expect("line");
    assert_eq!((line.text(), line.cursor()), ("héllo", 6));
    edit(&mut state, EditAction::CursorLeft);
    edit(&mut state, EditAction::CursorLeft);
    assert_eq!(state.active_line().expect("line").cursor(), 4);
    text(&mut state, "X");
    let line = state.active_line().expect("line");
    assert_eq!((line.text(), line.cursor()), ("hélXlo", 5));
    edit(&mut state, EditAction::DeleteBefore);
    let line = state.active_line().expect("line");
    assert_eq!((line.text(), line.cursor()), ("héllo", 4));
    edit(&mut state, EditAction::DeleteAt);
    let line = state.active_line().expect("line");
    assert_eq!((line.text(), line.cursor()), ("hélo", 4));
    edit(&mut state, EditAction::CursorHome);
    assert_eq!(state.active_line().expect("line").cursor(), 0);
    edit(&mut state, EditAction::DeleteBefore);
    edit(&mut state, EditAction::CursorLeft);
    assert_eq!(state.active_line().expect("line").text(), "hélo");
    edit(&mut state, EditAction::CursorRight);
    edit(&mut state, EditAction::CursorRight);
    assert_eq!(state.active_line().expect("line").cursor(), 3);
    edit(&mut state, EditAction::CursorEnd);
    assert_eq!(state.active_line().expect("line").cursor(), 5);
    edit(&mut state, EditAction::DeleteAt);
    edit(&mut state, EditAction::CursorRight);
    assert_eq!(state.active_line().expect("line").text(), "hélo");
    edit(&mut state, EditAction::Clear);
    let line = state.active_line().expect("line");
    assert_eq!((line.text(), line.cursor()), ("", 0));
}

#[test]
fn a_wide_character_is_deleted_whole() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "search");
    text(&mut state, "a日b");
    edit(&mut state, EditAction::CursorLeft);
    edit(&mut state, EditAction::DeleteBefore);
    assert_eq!(state.active_line().expect("line").text(), "ab");
    edit(&mut state, EditAction::CursorLeft);
    text(&mut state, "日");
    edit(&mut state, EditAction::CursorLeft);
    edit(&mut state, EditAction::DeleteAt);
    assert_eq!(state.active_line().expect("line").text(), "ab");
}

#[test]
fn the_line_never_holds_more_than_the_line_limit() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "palette");
    text(&mut state, &"a".repeat(MAX_LINE_BYTES + 100));
    assert_eq!(
        state.active_line().expect("line").text().len(),
        MAX_LINE_BYTES
    );
    text(&mut state, "b");
    assert_eq!(
        state.active_line().expect("line").text().len(),
        MAX_LINE_BYTES
    );
    // A character that does not fit whole is left out.
    edit(&mut state, EditAction::Clear);
    text(&mut state, &"a".repeat(MAX_LINE_BYTES - 1));
    text(&mut state, "é");
    assert_eq!(
        state.active_line().expect("line").text().len(),
        MAX_LINE_BYTES - 1
    );
    text(&mut state, "c");
    assert_eq!(
        state.active_line().expect("line").text().len(),
        MAX_LINE_BYTES
    );
}

#[test]
fn typed_line_breaks_become_blanks_and_other_controls_are_left_out() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "palette");
    text(&mut state, "a\nb\r\tc\u{1b}d\u{2028}e\u{2029}f\u{7}g");
    // A tab, a line break and a line or paragraph separator each become one
    // blank; other controls are dropped.
    assert_eq!(state.active_line().expect("line").text(), "a b  cd e fg");
}

#[test]
fn text_and_editing_steps_do_nothing_outside_a_text_mode() {
    let mut state = open_functions(0..10, true);
    let before = state.clone();
    assert!(text(&mut state, "abc").is_empty());
    for action in [
        EditAction::Submit,
        EditAction::Clear,
        EditAction::CursorLeft,
        EditAction::DeleteAt,
        EditAction::NextCategory,
    ] {
        assert!(edit(&mut state, action).is_empty());
    }
    assert_eq!(state, before);
}

#[test]
fn the_palette_runs_the_command_of_its_line() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "palette");
    text(&mut state, "goto main");
    let effects = edit(&mut state, EditAction::Submit);
    assert_eq!(state.mode, Mode::Normal);
    assert!(state.palette.is_none());
    let (_, request) = only_request(&effects);
    assert_eq!(
        request,
        Request::Resolve {
            expression: "main".to_string()
        }
    );
}

#[test]
fn a_bare_name_in_the_palette_is_goto() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "palette");
    text(&mut state, "_main");
    let (_, request) = only_request(&edit(&mut state, EditAction::Submit));
    assert_eq!(
        request,
        Request::Resolve {
            expression: "_main".to_string()
        }
    );
}

#[test]
fn a_palette_line_that_does_not_parse_keeps_the_mode_and_the_text() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "palette");
    text(&mut state, "set nothing");
    let effects = edit(&mut state, EditAction::Submit);
    assert!(effects.is_empty());
    assert_eq!(state.mode, Mode::Palette);
    assert_eq!(state.active_line().expect("line").text(), "set nothing");
    assert_eq!(
        state.status.as_ref().map(|s| s.severity),
        Some(Severity::Error)
    );
    assert!(status(&state).expect("status").starts_with("set: expected"));
}

#[test]
fn an_empty_palette_line_closes_the_palette() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "palette");
    assert!(edit(&mut state, EditAction::Submit).is_empty());
    assert_eq!(state.mode, Mode::Normal);
    run(&mut state, "palette");
    text(&mut state, "# a comment");
    assert!(edit(&mut state, EditAction::Submit).is_empty());
    assert_eq!(state.mode, Mode::Normal);
}

#[test]
fn a_prompt_builds_its_command_with_the_text() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "rename");
    text(&mut state, "parse_header");
    let effects = edit(&mut state, EditAction::Submit);
    assert!(effects.is_empty());
    assert_eq!(state.mode, Mode::Normal);
    assert!(state.prompt.is_none());
    // The command runs through the same update: it is not available yet.
    assert_eq!(
        status(&state),
        Some("not available yet: rename parse_header")
    );

    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "goto");
    text(&mut state, "main");
    let (_, request) = only_request(&edit(&mut state, EditAction::Submit));
    assert_eq!(
        request,
        Request::Resolve {
            expression: "main".to_string()
        }
    );
    assert_eq!(state.mode, Mode::Normal);
}

#[test]
fn a_prompt_command_with_text_that_needs_quotes_is_shown_as_written() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "comment");
    text(&mut state, " padded ");
    edit(&mut state, EditAction::Submit);
    assert_eq!(
        status(&state),
        Some("not available yet: comment \" padded \"")
    );
}

#[test]
fn a_prompt_without_text_keeps_the_mode_and_says_so() {
    for line in ["rename", "tag", "goto"] {
        let mut state = new_state(ViewKind::Disasm);
        run(&mut state, line);
        let effects = edit(&mut state, EditAction::Submit);
        assert!(effects.is_empty());
        assert_eq!(state.mode, Mode::Prompt, "{line}");
        assert_eq!(
            state.status.as_ref().map(|s| s.severity),
            Some(Severity::Error)
        );
    }
}

#[test]
fn a_search_input_sets_the_highlight() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "search");
    text(&mut state, "needle");
    let effects = edit(&mut state, EditAction::Submit);
    assert!(effects.is_empty());
    assert_eq!(state.mode, Mode::Normal);
    assert_eq!(state.search.as_deref(), Some("needle"));
    run(&mut state, "search forward other");
    assert_eq!(state.search.as_deref(), Some("other"));
}

#[test]
fn cancel_closes_one_thing_in_order() {
    let mut state = new_state(ViewKind::Disasm);
    state.search = Some("needle".to_string());
    run(&mut state, "palette");
    state.picker = Some(vec![at(ViewKind::Disasm, 4)]);
    state.help = true;

    run(&mut state, "cancel");
    assert!(!state.help);
    assert!(state.picker.is_some() && state.palette.is_some());
    run(&mut state, "cancel");
    assert!(state.picker.is_none());
    assert!(state.palette.is_some());
    run(&mut state, "cancel");
    assert!(state.palette.is_none());
    assert_eq!(state.mode, Mode::Normal);
    assert_eq!(state.search.as_deref(), Some("needle"));
    run(&mut state, "cancel");
    assert_eq!(state.search, None);
    let before = state.clone();
    assert!(run(&mut state, "cancel").is_empty());
    assert_eq!(state, before);
}

#[test]
fn cancel_closes_a_prompt_and_the_search_input() {
    for line in ["rename", "search"] {
        let mut state = new_state(ViewKind::Disasm);
        run(&mut state, line);
        text(&mut state, "abc");
        run(&mut state, "cancel");
        assert_eq!(state.mode, Mode::Normal, "{line}");
        assert!(state.active_line().is_none());
        assert!(state.check_invariants().is_ok());
    }
}

// ---------------------------------------------------------------------
// 7. The rest of the command set

#[test]
fn set_changes_the_settings() {
    let mut state = new_state(ViewKind::Disasm);
    let before = state.settings;
    run(&mut state, "set color never");
    assert_eq!(state.settings.color, ColorMode::Never);
    run(&mut state, "set mouse on");
    assert!(state.settings.mouse);
    run(&mut state, "set bytes off");
    assert!(!state.settings.bytes);
    run(&mut state, "set sync off");
    assert!(!state.settings.sync);
    run(&mut state, "set sync on");
    assert!(state.settings.sync);
    assert_ne!(state.settings, before);
}

#[test]
fn quit_returns_the_quit_effect() {
    let mut state = new_state(ViewKind::Disasm);
    assert_eq!(run(&mut state, "quit"), vec![Effect::Quit]);
}

#[test]
fn close_closes_a_popup_and_on_the_base_view_quits() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "help");
    assert!(state.help);
    assert!(run(&mut state, "close").is_empty());
    assert!(!state.help);
    run(&mut state, "palette");
    assert!(run(&mut state, "close").is_empty());
    assert_eq!(state.mode, Mode::Normal);
    assert_eq!(run(&mut state, "close"), vec![Effect::Quit]);
}

#[test]
fn copy_address_gives_the_address_in_hex() {
    let mut state = State::new(at(ViewKind::Disasm, 0x1000), (80, 24));
    assert_eq!(
        run(&mut state, "copy address"),
        vec![Effect::CopyToClipboard("0x1000".to_string())]
    );
    let mut state = State::new(at(ViewKind::Disasm, u64::MAX), (80, 24));
    assert_eq!(
        run(&mut state, "copy address"),
        vec![Effect::CopyToClipboard("0xffffffffffffffff".to_string())]
    );
}

#[test]
fn cancel_jobs_cancels_every_pending_kind_and_forgets_them() {
    let mut state = new_state(ViewKind::Functions);
    update(&mut state, Event::Resize(80, 24)); // a page
    run(&mut state, "goto main"); // a resolve
    let effects = run(&mut state, "cancel jobs");
    let cancelled: BTreeSet<RequestKind> = effects
        .iter()
        .map(|effect| match effect {
            Effect::Cancel(kind) => *kind,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(effects.len(), 2);
    assert_eq!(
        cancelled,
        BTreeSet::from([RequestKind::Resolve, RequestKind::Page(ListKind::Functions)])
    );
    assert!(state.pending.is_empty());
    assert_eq!(state.functions.loading, None);
    // What was forgotten does not count any more.
    let before = state.clone();
    let late = respond(
        &mut state,
        1,
        Response::Functions(Page {
            rows: funcs(0..3),
            exhausted: true,
        }),
    );
    assert!(late.is_empty());
    assert_eq!(state, before);
    // With nothing pending there is nothing to cancel.
    assert!(run(&mut state, "cancel jobs").is_empty());
}

#[test]
fn a_resize_stores_the_size() {
    let mut state = open_functions(0..10, true);
    assert!(update(&mut state, Event::Resize(132, 43)).is_empty());
    assert_eq!(state.size, (132, 43));
}

#[test]
fn a_resize_asks_for_a_page_when_the_window_is_shorter_than_the_screen() {
    let mut state = new_state(ViewKind::Functions);
    state.functions.pages = vec![funcs(0..10)];
    state.functions.at_start = true;
    state.functions.at_end = false;
    state.functions.selected = Some(fkey(0));
    // 10 rows fill 40 lines only if the list ends: it does not.
    let (_, request) = only_request(&update(&mut state, Event::Resize(80, 40)));
    assert_eq!(functions_at(&request).0, PageAt::After(fkey(9)));
    // The selection keeps its key.
    assert_eq!(selected(&state), Some(0));

    // At the end of the list nothing is asked for.
    let mut state = open_functions(0..10, true);
    assert!(update(&mut state, Event::Resize(80, 40)).is_empty());
    // A window that fills the screen needs nothing.
    let mut state = open_functions(0..100, false);
    assert!(update(&mut state, Event::Resize(80, 40)).is_empty());
}

#[test]
fn a_status_is_cleared_by_the_next_command_event_only() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "back");
    assert_eq!(status(&state), Some("history start"));
    update(&mut state, Event::Resize(90, 30));
    text(&mut state, "x");
    assert_eq!(status(&state), Some("history start"));
    run(&mut state, "redraw");
    assert_eq!(status(&state), None);
}

#[test]
fn commands_that_belong_to_the_next_change_say_so_and_change_nothing_else() {
    let lines = [
        "rename new_name",
        "comment a note",
        "tag hot",
        "mark set a",
        "mark jump a",
        "mark list",
        "mark rm a",
        "undo",
        "redo",
        "inspect",
        "inspect main",
        "print",
        "print lines 5",
        "xrefs to",
        "xrefs from main",
        "search next",
        "search prev",
        "follow",
        "follow 2",
    ];
    for line in lines {
        let mut state = new_state(ViewKind::Disasm);
        let mut expected = state.clone();
        let effects = run(&mut state, line);
        assert!(effects.is_empty(), "{line}: {effects:?}");
        let shown = command(line).to_string();
        assert_eq!(
            status(&state),
            Some(format!("not available yet: {shown}").as_str()),
            "{line}"
        );
        // Everything else is as it was.
        state.status = None;
        expected.status = None;
        assert_eq!(state, expected, "{line}");
    }
}

#[test]
fn the_focus_moves_between_the_panes() {
    use damsel_cli::navigator::command::PaneName;
    let mut state = new_state(ViewKind::Disasm);
    let pane = |name: &str| PaneName::new(name).expect("a pane");
    assert_eq!(state.focus, pane("navigator"));
    run(&mut state, "focus next");
    assert_eq!(state.focus, pane("main"));
    run(&mut state, "focus next");
    assert_eq!(state.focus, pane("side"));
    run(&mut state, "focus next");
    assert_eq!(state.focus, pane("navigator"));
    run(&mut state, "focus prev");
    assert_eq!(state.focus, pane("side"));
    run(&mut state, "focus main");
    assert_eq!(state.focus, pane("main"));
}

#[test]
fn moving_in_a_code_view_changes_nothing_yet() {
    let mut state = new_state(ViewKind::Disasm);
    let before = state.clone();
    for line in ["down", "up 3", "top", "bottom", "page down"] {
        assert!(run(&mut state, line).is_empty());
    }
    assert_eq!(state, before);
}

#[test]
fn a_filter_in_a_view_without_a_list_says_so() {
    let mut state = new_state(ViewKind::Disasm);
    assert!(run(&mut state, "filter x").is_empty());
    assert_eq!(status(&state), Some("no list in this view"));
    assert_eq!(state.functions.query, ListQuery::default());
}

// ---------------------------------------------------------------------
// Windows measured in rows, and a worker that answers exactly

/// The most answers a single input may cause in the tests below.
const SETTLE_BOUND: usize = 12;

fn requests_of(effects: &[Effect]) -> Vec<(u64, Request)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Request {
                generation,
                request,
            } => Some((*generation, request.clone())),
            _ => None,
        })
        .collect()
}

/// The rows `at` asks for in a list of `n` rows, and whether the end of the
/// list was reached in the direction asked.
fn slice(n: u64, at: &PageAt<u64>, size: u64) -> (Range<u64>, bool) {
    match at {
        PageAt::First => (0..size.min(n), size >= n),
        PageAt::Last => (n.saturating_sub(size)..n, size >= n),
        PageAt::After(i) => ((i + 1).min(n)..(i + 1 + size).min(n), i + 1 + size >= n),
        PageAt::Before(i) => (i.saturating_sub(size)..*i, size >= *i),
    }
}

/// A worker that answers function requests from the list of `n` functions
/// at addresses 0 to n - 1. With `limit`, a page holds at most that many
/// rows and is not marked as the end unless the end is reached.
fn function_worker(n: u64, limit: Option<u64>, request: &Request) -> Response {
    match request {
        Request::Functions { at, size, .. } => {
            let size = limit.map_or(*size as u64, |l| l.min(*size as u64));
            let at = match at {
                PageAt::First => PageAt::First,
                PageAt::Last => PageAt::Last,
                PageAt::After(k) => PageAt::After(k.address),
                PageAt::Before(k) => PageAt::Before(k.address),
            };
            let (range, exhausted) = slice(n, &at, size);
            Response::Functions(Page {
                rows: range.map(func).collect(),
                exhausted,
            })
        }
        Request::Count { list, .. } => Response::Count {
            list: *list,
            count: n,
        },
        other => panic!("unexpected request {other:?}"),
    }
}

/// Answer every request until none is left; the number of answers that
/// counted.
fn settle(state: &mut State, effects: Vec<Effect>, n: u64, limit: Option<u64>) -> usize {
    let mut queue = requests_of(&effects);
    let mut answers = 0;
    while let Some((generation, request)) = queue.pop() {
        assert!(answers <= 400, "the answers do not end");
        let response = function_worker(n, limit, &request);
        let live = state.pending.get(&request.kind()) == Some(&generation);
        let effects = respond(state, generation, response);
        answers += usize::from(live);
        queue.extend(requests_of(&effects));
    }
    answers
}

fn assert_window_is_a_run(state: &State, n: u64) {
    let rows = window(state);
    for pair in rows.windows(2) {
        assert_eq!(
            pair[1],
            pair[0] + 1,
            "a gap in {:?}",
            &rows[..rows.len().min(8)]
        );
    }
    if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
        assert!(*last < n);
        assert!(!state.functions.at_start || *first == 0);
        assert!(!state.functions.at_end || *last == n - 1);
    }
}

fn open_exact(n: u64, size: (u16, u16), limit: Option<u64>) -> State {
    let mut state = State::new(at(ViewKind::Functions, 0), size);
    let effects = update(&mut state, Event::Resize(size.0, size.1));
    settle(&mut state, effects, n, limit);
    state
}

fn move_and_settle(state: &mut State, n: u64, limit: Option<u64>, line: &str) -> usize {
    let effects = run(state, line);
    settle(state, effects, n, limit)
}

#[test]
fn a_taller_screen_ends_the_exchange_with_the_worker() {
    let n = 350;
    let mut state = open_exact(n, (80, 24), None);
    move_and_settle(&mut state, n, None, "down 60");
    move_and_settle(&mut state, n, None, "down 100");
    assert_eq!(state.functions.len(), 300);
    let effects = update(&mut state, Event::Resize(80, 404));
    let answers = settle(&mut state, effects, n, None);
    assert!(answers <= SETTLE_BOUND, "{answers} answers");
    assert_window_is_a_run(&state, n);
    assert_eq!(selected(&state), Some(160));
    assert!(state.check_invariants().is_ok());
}

#[test]
fn a_taller_screen_does_not_slide_the_window_back_and_forth() {
    let n = 5_000;
    for height in [104u16, 106, 107, 110, 150, 203, 404, 1_000] {
        let mut state = open_exact(n, (80, 24), None);
        move_and_settle(&mut state, n, None, "down 60");
        move_and_settle(&mut state, n, None, "down 90");
        let effects = update(&mut state, Event::Resize(80, height));
        let answers = settle(&mut state, effects, n, None);
        assert!(
            answers <= SETTLE_BOUND,
            "height {height}: {answers} answers"
        );
        assert_window_is_a_run(&state, n);
        assert_eq!(selected(&state), Some(150), "height {height}");
        assert!(state.check_invariants().is_ok());
    }
}

#[test]
fn short_pages_that_are_not_the_end_grow_the_window_and_end_the_exchange() {
    // Pages of 10 rows for a request of 100, and no end until it is reached.
    let n = 400;
    let mut state = State::new(at(ViewKind::Functions, 0), (80, 24));
    let effects = update(&mut state, Event::Resize(80, 24));
    let answers = settle(&mut state, effects, n, Some(10));
    assert!(answers <= SETTLE_BOUND, "{answers} answers");
    assert_window_is_a_run(&state, n);
    assert_eq!(selected(&state), Some(0));
    for line in ["down 30", "down 100", "up 150", "bottom", "top"] {
        let answers = move_and_settle(&mut state, n, Some(10), line);
        assert!(answers <= SETTLE_BOUND, "{line}: {answers} answers");
        assert_window_is_a_run(&state, n);
        assert!(state.check_invariants().is_ok());
    }
}

#[test]
fn the_window_keeps_at_least_three_pages_of_rows_and_cuts_whole_pages() {
    let mut state = three_pages(249);
    // Three pages of 100 are the window; the fourth page cuts the first.
    let (generation, _) = only_request(&run(&mut state, "down"));
    respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(300..400),
            exhausted: false,
        }),
    );
    assert_eq!(window(&state).len(), 300);
    // A short page does not cut: 250 rows would be left of 300 wanted.
    let (generation, _) = only_request(&run(&mut state, "down 100"));
    respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(400..450),
            exhausted: false,
        }),
    );
    assert_eq!(window(&state).first(), Some(&100));
    assert_eq!(window(&state).len(), 350);
}

#[test]
fn an_arriving_page_is_cut_to_the_rows_asked_for_and_known_keys_are_dropped() {
    let mut state = three_pages(249);
    let (generation, request) = only_request(&run(&mut state, "down"));
    assert_eq!(functions_at(&request).1, 100);
    // 150 rows for a request of 100, the first 5 already in the window.
    respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(295..445),
            exhausted: false,
        }),
    );
    let rows = window(&state);
    assert_eq!(rows.last(), Some(&394));
    let mut sorted = rows.clone();
    sorted.dedup();
    assert_eq!(sorted, rows);
    for pair in rows.windows(2) {
        assert_eq!(pair[1], pair[0] + 1);
    }
}

#[test]
fn repeated_keys_in_one_page_are_kept_once() {
    let mut state = new_state(ViewKind::Functions);
    let (generation, _) = only_request(&update(&mut state, Event::Resize(80, 24)));
    let mut rows = funcs(0..5);
    rows.extend(funcs(0..5));
    respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows,
            exhausted: true,
        }),
    );
    assert_eq!(window(&state), vec![0, 1, 2, 3, 4]);
    run(&mut state, "down 10");
    assert_eq!(selected(&state), Some(4));
}

// ---------------------------------------------------------------------
// The place and the selection

#[test]
fn the_place_follows_the_selection_after_a_page_answer() {
    let n = 5_000;
    let mut state = open_exact(n, (80, 24), None);
    run(&mut state, "down 5");
    assert_eq!(state.history.current().address, 5);
    let effects = run(&mut state, "bottom");
    settle(&mut state, effects, n, None);
    assert_eq!(selected(&state), Some(4_999));
    assert_eq!(
        run(&mut state, "copy address"),
        vec![Effect::CopyToClipboard("0x1387".to_string())]
    );
    assert_eq!(state.history.current().function, Some(4_999));
    let effects = run(&mut state, "top");
    settle(&mut state, effects, n, None);
    assert_eq!(state.history.current().address, 0);
}

#[test]
fn the_place_follows_the_selection_after_a_filter_and_a_sort() {
    let mut state = open_functions(0..10, true);
    run(&mut state, "down 5");
    let (generation, _) = only_request(&run(&mut state, "filter x"));
    respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(40..45),
            exhausted: true,
        }),
    );
    assert_eq!(selected(&state), Some(40));
    assert_eq!(state.history.current().address, 40);
    let (generation, _) = only_request(&run(&mut state, "sort name desc"));
    respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(70..72),
            exhausted: true,
        }),
    );
    assert_eq!(state.history.current().address, 70);
}

#[test]
fn the_first_page_selects_the_row_of_the_place_when_it_is_there() {
    let mut state = State::new(at(ViewKind::Disasm, 7), (80, 24));
    let (generation, _) = only_request(&run(&mut state, "view functions"));
    respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(0..20),
            exhausted: true,
        }),
    );
    assert_eq!(selected(&state), Some(7));
    assert_eq!(state.history.current().address, 7);
}

#[test]
fn a_move_in_the_string_list_moves_the_place_to_the_string() {
    let mut state = new_state(ViewKind::Strings);
    let (generation, _) = only_request(&update(&mut state, Event::Resize(80, 24)));
    respond(
        &mut state,
        generation,
        Response::Strings(Page {
            rows: vec![string(0x500), string(0x510), string(0x520)],
            exhausted: true,
        }),
    );
    run(&mut state, "down");
    let current = state.history.current();
    assert_eq!(current.address, 0x510);
    assert_eq!(current.function, None);
}

fn history_with_a_list_place(selected_row: u64) -> State {
    let mut state = open_functions(0..100, true);
    run(&mut state, "down 5");
    run(&mut state, "goto main");
    let generation = state.next_generation() - 1;
    respond(
        &mut state,
        generation,
        Response::Resolved(Place {
            source_id: 1,
            function: Some(0x1000),
            address: 0x1000,
        }),
    );
    run(&mut state, "view functions");
    run(&mut state, &format!("down {selected_row}"));
    state
}

#[test]
fn back_to_a_list_place_selects_its_row_when_it_is_loaded() {
    let mut state = history_with_a_list_place(20);
    assert_eq!(selected(&state), Some(25));
    run(&mut state, "back");
    assert_eq!(state.history.current().address, 5);
    assert_eq!(selected(&state), Some(5));
}

#[test]
fn back_to_a_list_place_whose_row_is_not_loaded_leaves_the_selection() {
    let mut state = history_with_a_list_place(20);
    state.functions.pages = vec![funcs(200..300), funcs(300..400)];
    state.functions.at_start = false;
    state.functions.at_end = false;
    state.functions.selected = Some(fkey(300));
    let effects = run(&mut state, "back");
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(state.history.current().address, 5);
    assert_eq!(selected(&state), Some(300));
}

// ---------------------------------------------------------------------
// Smaller rules

#[test]
fn a_count_below_the_rows_that_are_loaded_is_ignored() {
    let mut state = new_state(ViewKind::Functions);
    let (generation, _) = only_request(&update(&mut state, Event::Resize(80, 24)));
    let effects = respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(0..100),
            exhausted: false,
        }),
    );
    let (count_generation, _) = only_request(&effects);
    let effects = respond(
        &mut state,
        count_generation,
        Response::Count {
            list: ListKind::Functions,
            count: 5,
        },
    );
    assert!(effects.is_empty());
    assert_eq!(state.functions.total, Total::AtLeast(100));
    assert!(state.pending.is_empty());
}

#[test]
fn top_and_bottom_again_while_their_page_is_pending_ask_for_nothing() {
    for line in ["top", "bottom"] {
        let mut state = new_state(ViewKind::Functions);
        state.functions.pages = vec![funcs(100..200)];
        state.functions.at_start = false;
        state.functions.at_end = false;
        state.functions.selected = Some(fkey(150));
        let first = run(&mut state, line);
        assert_eq!(first.len(), 1, "{line}");
        let before = state.clone();
        assert!(run(&mut state, line).is_empty(), "{line}");
        assert_eq!(state, before, "{line}");
    }
}

#[test]
fn the_default_code_view_has_one_rule() {
    use damsel_cli::navigator::reducer::default_code_view;
    assert_eq!(default_code_view((79, 24)), ViewKind::Disasm);
    assert_eq!(default_code_view((80, 24)), ViewKind::Split);
    assert_eq!(default_code_view((100, 24)), ViewKind::Disasm);
    assert_eq!(default_code_view((100, 39)), ViewKind::Split);
}

#[test]
fn while_the_help_page_is_open_text_and_editing_steps_change_nothing() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "palette");
    text(&mut state, "abc");
    run(&mut state, "help");
    let before = state.clone();
    assert!(text(&mut state, "more").is_empty());
    for action in [
        EditAction::Clear,
        EditAction::CursorLeft,
        EditAction::DeleteBefore,
        EditAction::Submit,
    ] {
        assert!(edit(&mut state, action).is_empty());
    }
    assert_eq!(state, before);
    assert_eq!(state.active_line().expect("line").text(), "abc");
}

#[test]
fn a_status_is_never_cut_inside_a_written_escape() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "goto a");
    update(
        &mut state,
        Event::Failed {
            generation: 1,
            kind: RequestKind::Resolve,
            error: format!("a{}", "\u{1b}".repeat(3_000)),
        },
    );
    let shown = status(&state).expect("a status");
    assert!(shown.len() <= MAX_LINE_BYTES);
    assert!(shown.ends_with("\\x1b"), "{:?}", &shown[shown.len() - 6..]);
    assert_eq!(shown.len(), 1 + 4 * 1_023);
}

#[test]
fn an_empty_comment_prompt_is_accepted_and_runs_the_comment() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "comment");
    edit(&mut state, EditAction::Submit);
    assert_eq!(state.mode, Mode::Normal);
    assert_eq!(status(&state), Some("not available yet: comment \"\""));
}

#[test]
fn history_and_not_available_statuses_are_information() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "back");
    assert_eq!(
        state.status.as_ref().map(|s| s.severity),
        Some(Severity::Info)
    );
    run(&mut state, "undo");
    assert_eq!(
        state.status.as_ref().map(|s| s.severity),
        Some(Severity::Info)
    );
}

#[test]
fn help_is_shown_once_however_often_it_is_asked_for() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "help");
    run(&mut state, "help");
    assert!(state.help);
}

#[test]
fn a_resolved_place_takes_the_source_of_the_answer() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "goto main");
    respond(
        &mut state,
        1,
        Response::Resolved(Place {
            source_id: 2,
            function: None,
            address: 0x40,
        }),
    );
    assert_eq!(state.history.current().source_id, 2);
}

#[test]
fn a_search_backward_sets_the_highlight_too() {
    let mut state = new_state(ViewKind::Disasm);
    run(&mut state, "search backward y");
    assert_eq!(state.search.as_deref(), Some("y"));
}

#[test]
fn filter_clear_also_clears_the_regex_flag() {
    let mut state = open_functions(0..10, true);
    run(&mut state, "filter regex x");
    assert!(state.functions.query.regex);
    run(&mut state, "filter clear");
    assert!(!state.functions.query.regex);
    assert_eq!(state.functions.query.filter, "");
}

#[test]
fn a_page_move_on_a_screen_without_rows_moves_one_row() {
    let mut state = open_functions(0..10, true);
    update(&mut state, Event::Resize(80, 3));
    assert_eq!(visible_rows(state.size), 0);
    run(&mut state, "page down");
    assert_eq!(selected(&state), Some(1));
    run(&mut state, "page down half");
    assert_eq!(selected(&state), Some(2));
}

#[test]
fn a_goto_expression_is_cut_to_the_line_limit() {
    let mut state = new_state(ViewKind::Disasm);
    let long = "a".repeat(5_000);
    let effects = update(&mut state, Event::Command(Command::Goto(Some(long))));
    match only_request(&effects).1 {
        Request::Resolve { expression } => assert_eq!(expression.len(), MAX_LINE_BYTES),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_at_least_total_never_goes_down_when_pages_are_cut() {
    let mut state = three_pages(249);
    state.functions.total = Total::AtLeast(500);
    let (generation, _) = only_request(&run(&mut state, "down"));
    respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(300..400),
            exhausted: false,
        }),
    );
    assert_eq!(window(&state).len(), 300);
    assert_eq!(state.functions.total, Total::AtLeast(500));
}

#[test]
fn a_function_row_opens_the_split_view_on_a_wide_screen_and_the_disassembly_on_a_narrow_one() {
    for (width, view) in [(120, ViewKind::Split), (79, ViewKind::Disasm)] {
        let mut state = State::new(at(ViewKind::Functions, 0), (width, 24));
        state.functions.pages = vec![vec![func(0x10)]];
        state.functions.at_start = true;
        state.functions.at_end = true;
        state.functions.selected = Some(fkey(0x10));
        run(&mut state, "follow");
        assert_eq!(state.history.current().view, view, "{width}");
    }
}

#[test]
fn the_first_page_of_an_end_of_the_list_marks_both_ends() {
    // `bottom` on a list shorter than a page.
    let mut state = new_state(ViewKind::Functions);
    state.functions.pages = vec![funcs(100..110)];
    state.functions.at_start = false;
    state.functions.at_end = false;
    state.functions.selected = Some(fkey(100));
    let (generation, _) = only_request(&run(&mut state, "bottom"));
    let effects = respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(0..10),
            exhausted: true,
        }),
    );
    assert!(effects.is_empty(), "{effects:?}");
    assert!(state.functions.at_start && state.functions.at_end);
    assert_eq!(state.functions.total, Total::Exact(10));
}

#[test]
fn a_top_or_bottom_page_that_is_not_the_whole_list_asks_for_the_count() {
    for line in ["top", "bottom"] {
        let mut state = new_state(ViewKind::Functions);
        state.functions.pages = vec![funcs(100..200)];
        state.functions.at_start = false;
        state.functions.at_end = false;
        state.functions.selected = Some(fkey(150));
        let (generation, _) = only_request(&run(&mut state, line));
        let effects = respond(
            &mut state,
            generation,
            Response::Functions(Page {
                rows: funcs(500..600),
                exhausted: false,
            }),
        );
        let (_, request) = only_request(&effects);
        assert!(matches!(request, Request::Count { .. }), "{line}");
    }
}

#[test]
fn a_previous_page_cuts_the_back_and_the_window_no_longer_ends_the_list() {
    let mut state = new_state(ViewKind::Functions);
    state.functions.pages = vec![funcs(100..200), funcs(200..300), funcs(300..400)];
    state.functions.at_start = false;
    state.functions.at_end = true;
    state.functions.selected = Some(fkey(121));
    let (generation, _) = only_request(&run(&mut state, "up"));
    respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: funcs(0..100),
            exhausted: false,
        }),
    );
    assert!(!state.functions.at_end);
    assert_eq!(window(&state).last(), Some(&299));
}

#[test]
fn a_short_window_that_ends_the_list_asks_for_the_rows_before_it() {
    let mut state = new_state(ViewKind::Functions);
    state.functions.pages = vec![funcs(100..110)];
    state.functions.at_start = false;
    state.functions.at_end = true;
    state.functions.selected = None;
    let (_, request) = only_request(&update(&mut state, Event::Resize(80, 40)));
    assert_eq!(functions_at(&request).0, PageAt::Before(fkey(100)));
}

#[test]
fn the_not_available_commands_also_say_so_in_a_list_view_with_a_selected_row() {
    let lines = [
        "rename new_name",
        "comment a note",
        "tag hot",
        "mark set a",
        "undo",
        "redo",
        "inspect",
        "inspect main",
        "print",
        "print lines 5",
        "xrefs to main",
        "xrefs from",
        "xrefs from main kind=call",
        "search next",
        "search prev",
    ];
    for line in lines {
        let mut state = open_functions(0..10, true);
        run(&mut state, "down 2");
        let mut expected = state.clone();
        let effects = run(&mut state, line);
        assert!(effects.is_empty(), "{line}: {effects:?}");
        let shown = command(line).to_string();
        assert_eq!(
            status(&state),
            Some(format!("not available yet: {shown}").as_str()),
            "{line}"
        );
        state.status = None;
        expected.status = None;
        assert_eq!(state, expected, "{line}");
    }
}

#[test]
fn the_not_available_commands_say_so_in_every_code_view() {
    for view in [
        ViewKind::Disasm,
        ViewKind::Pseudo,
        ViewKind::Split,
        ViewKind::Hex,
    ] {
        for line in ["follow", "follow 3", "xrefs to kind=call", "xrefs to"] {
            let mut state = new_state(view);
            let mut expected = state.clone();
            let effects = run(&mut state, line);
            assert!(effects.is_empty(), "{view:?} {line}: {effects:?}");
            let shown = command(line).to_string();
            assert_eq!(
                status(&state),
                Some(format!("not available yet: {shown}").as_str()),
                "{view:?} {line}"
            );
            state.status = None;
            expected.status = None;
            assert_eq!(state, expected, "{view:?} {line}");
        }
    }
}

// ---------------------------------------------------------------------
// 9. Random sequences

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn command_samples() -> Vec<Command> {
    let mut commands: Vec<Command> = [
        "down",
        "down 7",
        "down 100000",
        "up",
        "up 3",
        "up 4294967295",
        "top",
        "bottom",
        "page down",
        "page up",
        "page down half",
        "page up half",
        "back",
        "forward",
        "view functions",
        "view disasm",
        "view pseudo",
        "view split",
        "view hex",
        "view strings",
        "view xrefs",
        "view toggle",
        "follow",
        "follow 2",
        "goto main",
        "goto",
        "goto 0x10",
        "filter abc",
        "filter regex ^a",
        "filter clear",
        "sort addr",
        "sort name desc",
        "sort size",
        "sort callers desc",
        "search",
        "search forward x",
        "search backward y",
        "search next",
        "search prev",
        "rename",
        "rename x",
        "comment",
        "comment hi",
        "tag",
        "tag t",
        "mark set a",
        "mark jump a",
        "mark list",
        "undo",
        "redo",
        "xrefs to",
        "xrefs to kind=call",
        "xrefs from",
        "xrefs to main",
        "inspect",
        "print",
        "print lines 3",
        "focus next",
        "focus prev",
        "focus main",
        "set color always",
        "set mouse on",
        "set bytes off",
        "set sync off",
        "copy address",
        "palette",
        "cancel",
        "cancel jobs",
        "redraw",
        "close",
        "help",
    ]
    .iter()
    .map(|line| command(line))
    .collect();
    // Counts of zero are refused by the parser, but an event may carry them.
    commands.push(Command::Down(Some(0)));
    commands.push(Command::Up(Some(0)));
    commands.push(Command::Follow(Some(0)));
    commands.push(Command::Print { lines: Some(0) });
    commands
}

const EDITS: [EditAction; 11] = [
    EditAction::Submit,
    EditAction::Clear,
    EditAction::CursorLeft,
    EditAction::CursorRight,
    EditAction::CursorHome,
    EditAction::CursorEnd,
    EditAction::SelectPrev,
    EditAction::SelectNext,
    EditAction::NextCategory,
    EditAction::DeleteBefore,
    EditAction::DeleteAt,
];

const TEXTS: [&str; 10] = [
    "a",
    "goto main",
    "set color never",
    "é日",
    "rename x",
    "\n",
    "xrefs to main kind=call",
    "palette",
    "quit",
    "filter x",
];

fn random_page<T>(rng: &mut Rng, make: impl Fn(u64, u32) -> T) -> Page<T> {
    let base = rng.below(2_000) as u64;
    let count = match rng.below(4) {
        0 => 0,
        1 => rng.below(5),
        2 => 100,
        _ => rng.below(260),
    };
    Page {
        rows: (0..count as u64).map(|i| make(base + i, 0)).collect(),
        exhausted: rng.below(2) == 0,
    }
}

fn random_response(rng: &mut Rng, kind: RequestKind) -> Response {
    match kind {
        RequestKind::Resolve => Response::Resolved(Place {
            source_id: 1,
            function: [None, Some(0x1000), Some(u64::MAX)][rng.below(3)],
            address: [0, 0x1004, u64::MAX][rng.below(3)],
        }),
        RequestKind::Page(ListKind::Functions) => {
            Response::Functions(random_page(rng, |a, _| func(a)))
        }
        RequestKind::Page(ListKind::Strings) => {
            Response::Strings(random_page(rng, |a, _| string(a)))
        }
        RequestKind::Page(ListKind::Xrefs) => Response::Xrefs(random_page(rng, xref)),
        RequestKind::Count(list) => Response::Count {
            list,
            count: [0, 5, 100_000, u64::MAX][rng.below(4)],
        },
    }
}

fn any_kind(rng: &mut Rng) -> RequestKind {
    [
        RequestKind::Resolve,
        RequestKind::Page(ListKind::Functions),
        RequestKind::Page(ListKind::Strings),
        RequestKind::Page(ListKind::Xrefs),
        RequestKind::Count(ListKind::Functions),
        RequestKind::Count(ListKind::Strings),
        RequestKind::Count(ListKind::Xrefs),
    ][rng.below(7)]
}

fn random_event(rng: &mut Rng, state: &State, commands: &[Command]) -> Event {
    let roll = rng.below(100);
    // A kind with a pending request, if any, with its generation.
    let pending: Vec<(RequestKind, u64)> = state.pending.iter().map(|(k, g)| (*k, *g)).collect();
    let generation_for = |rng: &mut Rng, kind: RequestKind, how: usize| -> u64 {
        let newest = state.pending.get(&kind).copied();
        match (how, newest) {
            (0, Some(newest)) => newest,
            (1, Some(newest)) => (rng.below(newest as usize + 1)) as u64,
            _ => state.next_generation().saturating_add(rng.below(4) as u64),
        }
    };
    match roll {
        0..=44 => Event::Command(commands[rng.below(commands.len())].clone()),
        45..=57 => Event::Edit(EDITS[rng.below(EDITS.len())]),
        58..=67 => Event::Text(TEXTS[rng.below(TEXTS.len())].to_string()),
        68..=70 => Event::Text("x".repeat(rng.below(5_000))),
        71..=74 => Event::Resize(
            [0, 1, 10, 80, 120, 300, u16::MAX][rng.below(7)],
            [0, 1, 4, 24, 60, 100, 150][rng.below(7)],
        ),
        75..=90 => {
            // A current answer when there is one pending.
            let (kind, generation) = if pending.is_empty() {
                let kind = any_kind(rng);
                (kind, generation_for(rng, kind, 2))
            } else {
                pending[rng.below(pending.len())]
            };
            Event::Response {
                generation,
                response: random_response(rng, kind),
            }
        }
        91..=94 => {
            let kind = any_kind(rng);
            let how = 1 + rng.below(2);
            Event::Response {
                generation: generation_for(rng, kind, how),
                response: random_response(rng, kind),
            }
        }
        _ => {
            let kind = if pending.is_empty() || rng.below(3) == 0 {
                any_kind(rng)
            } else {
                pending[rng.below(pending.len())].0
            };
            let how = rng.below(3);
            Event::Failed {
                generation: generation_for(rng, kind, how),
                kind,
                error: ["boom", "cancelled", "a\u{1b}[2J"][rng.below(3)].to_string(),
            }
        }
    }
}

fn is_stale(state: &State, event: &Event) -> bool {
    match event {
        Event::Response {
            generation,
            response,
        } => state.pending.get(&response.kind()) != Some(generation),
        Event::Failed {
            generation, kind, ..
        } => state.pending.get(kind) != Some(generation),
        _ => false,
    }
}

fn run_case(case: u64, events: usize, commands: &[Command]) {
    let mut rng = Rng(0x5EED_0000 + case);
    let view = ViewKind::ALL[rng.below(ViewKind::ALL.len())];
    let mut state = State::new(
        Location {
            source_id: 1,
            view,
            function: None,
            address: rng.below(1000) as u64,
        },
        (80, 24),
    );
    // The same events go to a copy; it must stay equal to the state.
    let mut twin = state.clone();
    for step in 0..events {
        let event = random_event(&mut rng, &state, commands);
        let stale = is_stale(&state, &event);
        let before = stale.then(|| state.clone());
        let twin_effects = update(&mut twin, event.clone());
        let effects = update(&mut state, event);
        assert_eq!(
            state, twin,
            "case {case} step {step}: the same event on a copy"
        );
        assert_eq!(
            effects, twin_effects,
            "case {case} step {step}: effects of a copy"
        );
        if let Some(before) = before {
            assert_eq!(
                state, before,
                "case {case} step {step}: a stale event changed the state"
            );
            assert!(effects.is_empty(), "case {case} step {step}: {effects:?}");
        }
        if let Err(why) = state.check_invariants() {
            panic!("case {case} step {step}: {why}");
        }
        assert!(state.history.back_len() <= HISTORY_CAP);
        assert!(state.history.forward_len() <= HISTORY_CAP);
    }
}

#[test]
fn random_events_never_panic_and_keep_every_invariant() {
    const CASES: u64 = 200;
    const EVENTS: usize = 20_000;
    let commands = command_samples();
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, 4) as u64;
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|worker| {
                let commands = &commands;
                scope.spawn(move || {
                    let mut case = worker;
                    while case < CASES {
                        run_case(case, EVENTS, commands);
                        case += workers;
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().expect("a case");
        }
    });
}

#[test]
fn the_random_events_reach_the_rules_they_are_meant_for() {
    // A coverage check of the generator: over a run, requests of every
    // kind are issued and answered, text modes open and history moves.
    let commands = command_samples();
    let mut rng = Rng(7);
    let mut state = State::new(at(ViewKind::Functions, 0), (80, 24));
    let mut issued: BTreeSet<RequestKind> = BTreeSet::new();
    let mut modes: BTreeSet<String> = BTreeSet::new();
    let mut answered = 0usize;
    let mut jumped = false;
    for _ in 0..20_000 {
        let event = random_event(&mut rng, &state, &commands);
        let current = !is_stale(&state, &event) && matches!(event, Event::Response { .. });
        let effects = update(&mut state, event);
        answered += usize::from(current);
        jumped |= state.history.back_len() > 0;
        modes.insert(format!("{:?}", state.mode));
        for effect in effects {
            if let Effect::Request { request, .. } = effect {
                issued.insert(request.kind());
            }
        }
    }
    assert_eq!(issued.len(), 7, "{issued:?}");
    assert_eq!(modes.len(), 4, "{modes:?}");
    assert!(answered > 500, "{answered}");
    assert!(jumped);
}

// ---------------------------------------------------------------------
// A worker that answers exactly

impl Rng {
    fn chance(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

/// The length of a list of the model: it depends on the list, the query and
/// the target only.
fn model_len(list: ListKind, query: &ListQuery, target: Option<u64>) -> u64 {
    const LENS: [u64; 19] = [
        0, 1, 2, 49, 50, 51, 99, 100, 101, 150, 199, 200, 201, 299, 300, 301, 350, 1_000, 3_000,
    ];
    if query.filter.is_empty() && query.kind.is_none() && list != ListKind::Xrefs {
        return 3_000;
    }
    let mut h: u64 = match list {
        ListKind::Functions => 7,
        ListKind::Strings => 11,
        ListKind::Xrefs => 13,
    };
    for b in query.filter.bytes() {
        h = h.wrapping_mul(31).wrapping_add(u64::from(b));
    }
    h = h.wrapping_mul(31).wrapping_add(u64::from(query.regex));
    h = h
        .wrapping_mul(31)
        .wrapping_add(query.kind.as_ref().map_or(0, |k| k.len() as u64));
    h = h.wrapping_mul(31).wrapping_add(target.unwrap_or(0) % 5);
    LENS[(h % 19) as usize]
}

fn model_function(i: u64) -> NavFunction {
    func(0x1000 + i * 4)
}

fn model_string(i: u64) -> NavString {
    string(0x80_0000 + i * 8)
}

fn model_xref_key(i: u64) -> XrefCursor {
    XrefCursor {
        from: 0x100 + i / 3,
        n: (i % 3) as u32,
    }
}

fn model_xref(i: u64) -> NavXref {
    let key = model_xref_key(i);
    xref(key.from, key.n)
}

fn map_at<K>(at: &PageAt<K>, index: impl Fn(&K) -> u64) -> PageAt<u64> {
    match at {
        PageAt::First => PageAt::First,
        PageAt::Last => PageAt::Last,
        PageAt::After(k) => PageAt::After(index(k)),
        PageAt::Before(k) => PageAt::Before(index(k)),
    }
}

/// What the worker of the model answers. With `short`, a page holds half of
/// the rows asked for and is not marked as the end until the end is reached.
fn model_answer(request: &Request, short: bool, rng: &mut Rng) -> Response {
    let take = |size: usize| -> u64 {
        assert!(size <= MAX_PAGE_SIZE, "a request of {size} rows");
        let size = size as u64;
        if short { (size / 2).max(1) } else { size }
    };
    match request {
        Request::Resolve { .. } => Response::Resolved(Place {
            source_id: 1,
            function: rng.pick(&[None, Some(0x1000)]),
            address: rng.pick(&[0x1000, 0x1004, 0x80_0000, 0x40, 0x41]),
        }),
        Request::Functions { query, at, size } => {
            let n = model_len(ListKind::Functions, query, None);
            let at = map_at(at, |k| (k.address - 0x1000) / 4);
            let (range, exhausted) = slice(n, &at, take(*size));
            Response::Functions(Page {
                rows: range.map(model_function).collect(),
                exhausted,
            })
        }
        Request::Strings { query, at, size } => {
            let n = model_len(ListKind::Strings, query, None);
            let at = map_at(at, |k| (k.0 - 0x80_0000) / 8);
            let (range, exhausted) = slice(n, &at, take(*size));
            Response::Strings(Page {
                rows: range.map(model_string).collect(),
                exhausted,
            })
        }
        Request::Xrefs {
            query,
            target,
            at,
            size,
        } => {
            let n = model_len(ListKind::Xrefs, query, Some(*target));
            let at = map_at(at, |k| (k.from - 0x100) * 3 + u64::from(k.n));
            let (range, exhausted) = slice(n, &at, take(*size));
            Response::Xrefs(Page {
                rows: range.map(model_xref).collect(),
                exhausted,
            })
        }
        Request::Count {
            list,
            query,
            target,
        } => Response::Count {
            list: *list,
            count: model_len(*list, query, *target),
        },
    }
}

fn model_input(rng: &mut Rng) -> Event {
    const LINES: [&str; 43] = [
        "down",
        "down",
        "down",
        "down 7",
        "down 30",
        "down 60",
        "down 120",
        "down 999999999",
        "up",
        "up",
        "up 7",
        "up 60",
        "up 130",
        "top",
        "bottom",
        "page down",
        "page down",
        "page up",
        "page down half",
        "page up half",
        "view functions",
        "view functions",
        "view strings",
        "view xrefs",
        "view disasm",
        "view split",
        "follow",
        "back",
        "forward",
        "goto x",
        "filter a",
        "filter b",
        "filter ccc",
        "filter regex d",
        "filter clear",
        "sort name",
        "sort addr desc",
        "xrefs to",
        "xrefs to kind=call",
        "cancel jobs",
        "copy address",
        "cancel",
        "search forward q",
    ];
    if rng.chance(6) {
        let heights = [
            10, 24, 24, 40, 53, 54, 60, 80, 104, 110, 150, 207, 300, 404, 1_000,
        ];
        return Event::Resize(rng.pick(&[80, 120, 200]), rng.pick(&heights));
    }
    Event::Command(command(LINES[rng.below(LINES.len())]))
}

fn assert_model_window<R: ListRow>(
    name: &str,
    list: &ListState<R>,
    n: u64,
    index: impl Fn(&R) -> u64,
    context: &str,
) {
    let rows: Vec<u64> = list.rows().map(index).collect();
    for pair in rows.windows(2) {
        assert_eq!(
            pair[1],
            pair[0] + 1,
            "{context}: {name} has a gap or a repeat"
        );
    }
    if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
        assert!(*last < n, "{context}: {name} has a row past the list");
        assert!(!list.at_start || *first == 0, "{context}: {name} at_start");
        assert!(!list.at_end || *last == n - 1, "{context}: {name} at_end");
    } else if list.at_start && list.at_end {
        assert_eq!(n, 0, "{context}: {name} is empty with both ends");
    }
    match list.total {
        Total::Exact(t) => assert_eq!(t, n, "{context}: {name} total"),
        Total::AtLeast(t) => assert!(t <= n, "{context}: {name} at least {t} of {n}"),
        Total::Unknown => {}
    }
}

/// One case: returns the longest exchange one input caused.
fn run_model_case(case: u64, inputs: usize, short: bool) -> usize {
    let mut rng = Rng(0xA11C_E000 + case);
    let mut state = State::new(at(ViewKind::Functions, 0), (80, 24));
    let mut longest = 0;
    let mut pending: Vec<(u64, Request)> = requests_of(&update(&mut state, Event::Resize(80, 24)));
    for step in 0..inputs {
        let event = model_input(&mut rng);
        let label = format!("{event:?}");
        let moves = matches!(&event, Event::Command(c) if matches!(c,
                Command::Down(_) | Command::Up(_) | Command::Top | Command::Bottom
                | Command::Page { .. } | Command::Filter(_) | Command::Sort { .. }));
        let effects = update(&mut state, event);
        pending.extend(requests_of(&effects));
        // Answer what is on its way, newest first, until nothing is left.
        let mut chain = 0;
        while let Some((generation, request)) = pending.pop() {
            let live = state.pending.get(&request.kind()) == Some(&generation);
            let response = model_answer(&request, short, &mut rng);
            let effects = update(
                &mut state,
                Event::Response {
                    generation,
                    response,
                },
            );
            if live {
                chain += 1;
            } else {
                assert!(
                    effects.is_empty(),
                    "case {case} step {step}: a late answer had effects"
                );
            }
            assert!(
                chain <= 40,
                "case {case} step {step} after {label}: the answers do not end"
            );
            pending.extend(requests_of(&effects));
        }
        longest = longest.max(chain);
        let context = format!("case {case} step {step} after {label}");
        assert!(
            chain <= SETTLE_BOUND,
            "{context}: {chain} answers for one input"
        );
        if let Err(why) = state.check_invariants() {
            panic!("{context}: {why}");
        }
        let nf = model_len(ListKind::Functions, &state.functions.query, None);
        assert_model_window(
            "functions",
            &state.functions,
            nf,
            |r| (r.address - 0x1000) / 4,
            &context,
        );
        let ns = model_len(ListKind::Strings, &state.strings.query, None);
        assert_model_window(
            "strings",
            &state.strings,
            ns,
            |r| (r.address - 0x80_0000) / 8,
            &context,
        );
        match state.xrefs.anchor {
            Some(anchor) => {
                let nx = model_len(ListKind::Xrefs, &state.xrefs.query, Some(anchor));
                assert_model_window(
                    "xrefs",
                    &state.xrefs,
                    nx,
                    |r| (r.cursor.from - 0x100) * 3 + u64::from(r.cursor.n),
                    &context,
                );
            }
            None => assert!(state.xrefs.is_empty(), "{context}: rows without an anchor"),
        }
        // After a move, a filter or a sort the address of the place is the
        // address of the selected row.
        if moves {
            let place = *state.history.current();
            let row = match place.view {
                ViewKind::Functions => state.functions.selected_row().map(|r| r.address),
                ViewKind::Strings => state.strings.selected_row().map(|r| r.address),
                _ => None,
            };
            if let Some(address) = row {
                assert_eq!(
                    place.address, address,
                    "{context}: the place and the selection"
                );
            }
        }
    }
    longest
}

#[test]
fn an_exact_worker_keeps_every_window_a_run_of_the_list_and_every_input_settles() {
    const CASES: u64 = 24;
    const INPUTS: usize = 1_500;
    let longest = std::thread::scope(|scope| {
        let cases: Vec<u64> = (0..CASES).collect();
        let handles: Vec<_> = cases
            .chunks(6)
            .map(|chunk| {
                let chunk = chunk.to_vec();
                scope.spawn(move || {
                    chunk
                        .into_iter()
                        .map(|case| run_model_case(case, INPUTS, case % 2 == 1))
                        .max()
                        .unwrap_or(0)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("a case"))
            .max()
            .unwrap_or(0)
    });
    println!("the longest exchange caused by one input: {longest} answers");
    assert!(longest <= SETTLE_BOUND);
}

#[test]
fn switching_into_a_loaded_list_selects_the_row_of_the_place() {
    let mut state = open_functions(0..10, true);
    assert_eq!(selected(&state), Some(0));
    run(&mut state, "view disasm");
    let (generation, _) = only_request(&run(&mut state, "goto b"));
    respond(
        &mut state,
        generation,
        Response::Resolved(Place {
            source_id: 1,
            function: Some(5),
            address: 5,
        }),
    );
    // The list is still loaded: showing it again selects the row of the place.
    run(&mut state, "view functions");
    assert_eq!(state.history.current().address, 5);
    assert_eq!(selected(&state), Some(5));
}

#[test]
fn selecting_a_function_of_another_source_moves_the_place_to_its_source() {
    let mut state = new_state(ViewKind::Functions);
    let (generation, _) = only_request(&update(&mut state, Event::Resize(80, 24)));
    let mut rows = funcs(0..2);
    rows.push(NavFunction {
        source_id: 2,
        ..func(0x10)
    });
    respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows,
            exhausted: true,
        }),
    );
    assert_eq!(state.history.current().source_id, 1);
    run(&mut state, "down 2");
    assert_eq!(selected(&state), Some(0x10));
    assert_eq!(state.history.current().address, 0x10);
    assert_eq!(state.history.current().source_id, 2);
}

#[test]
fn a_place_selects_the_row_of_its_own_source() {
    let mut state = State::new(
        Location {
            source_id: 2,
            view: ViewKind::Functions,
            function: None,
            address: 0x10,
        },
        (80, 24),
    );
    let (generation, _) = only_request(&update(&mut state, Event::Resize(80, 24)));
    let mut second = func(0x10);
    second.source_id = 2;
    respond(
        &mut state,
        generation,
        Response::Functions(Page {
            rows: vec![func(0x10), second],
            exhausted: true,
        }),
    );
    assert_eq!(
        state.functions.selected,
        Some(FunctionCursor {
            address: 0x10,
            source_id: 2,
        })
    );
}
