//! The pieces of the terminal navigator that hold no project data: the
//! history, the command language, the key map and the text helpers.

use std::collections::HashSet;
use std::path::Path;

use damsel_cli::navigator::command::{
    ColorMode, Command, FilterArg, FocusArg, MAX_LINE_BYTES, MarkArg, MarkSlot, PageDirection,
    PaneName, SearchArg, Setting, SortKey, ViewTarget, XrefDirection, XrefKind, parse,
    parse_palette,
};
use damsel_cli::navigator::keymap::{
    BindingTarget, EditAction, Key, KeyInput, KeyOutcome, KeySeq, Mode, default_bindings,
    edit_action, help_lines, translate,
};
use damsel_cli::navigator::location::{HISTORY_CAP, History, HistoryEdge, Location, ViewKind};
use damsel_cli::navigator::text::{display_width, escape_cell, truncate_middle};

// ---------------------------------------------------------------------
// A small seeded generator, so that the generated cases are the same on
// every run.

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
        (self.next() % n as u64) as usize
    }

    fn pick<'a>(&mut self, items: &'a [&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

const PIECES: &[&str] = &[
    "main",
    "sub_1000",
    "0x1000",
    "+",
    "4",
    " ",
    "  ",
    "\t",
    "\"",
    "\\",
    "#",
    "# note",
    "'",
    "é",
    "日本語",
    "😀",
    "e\u{301}",
    "\u{7f}",
    "\u{1b}[2J",
    "\n",
    "\r",
    "\u{a0}",
    "\u{2028}",
    "\u{200b}",
    "kind=call",
    "clear",
    "regex",
    "next",
    "{",
    "}",
    "\\n",
    "\\u{41}",
    "::",
    "<",
    ">",
    "~",
    "-",
];

fn generated_text(rng: &mut Rng) -> String {
    let n = rng.below(7);
    (0..n).map(|_| rng.pick(PIECES)).collect()
}

/// Texts that have broken a reader before: empty, blanks at the ends,
/// quotes, backslashes, `#`, words the language reserves, non-ASCII.
const AWKWARD: &[&str] = &[
    "",
    " ",
    "  lead",
    "trail  ",
    "  both  ",
    "\"",
    "\"quoted\"",
    "say \"hi\" now",
    "back\\slash",
    "\\",
    "\\n",
    "#",
    "# comment",
    "a # b",
    "fix #12",
    "é日本😀",
    "tab\there",
    "line\nbreak",
    "cr\rhere",
    "kind=call",
    "x kind=call",
    "kind=",
    "clear",
    "regex a.*b",
    "next",
    "prev",
    "\u{a0}x",
    "x\u{2028}y",
    "bell\u{7}",
    "0x1000 + 4",
];

fn all_texts() -> Vec<String> {
    let mut rng = Rng(7);
    let mut texts: Vec<String> = AWKWARD.iter().map(|t| t.to_string()).collect();
    texts.extend((0..300).map(|_| generated_text(&mut rng)));
    texts
}

// ---------------------------------------------------------------------
// Commands

fn slot(c: char) -> MarkSlot {
    MarkSlot::new(c).expect("a slot letter")
}

fn kind(word: &str) -> XrefKind {
    XrefKind::new(word).expect("a kind word")
}

/// Every command that takes no free text, with every choice of every
/// argument.
fn plain_commands() -> Vec<Command> {
    let mut out = vec![
        Command::Back,
        Command::Forward,
        Command::Follow(None),
        Command::Follow(Some(0)),
        Command::Follow(Some(3)),
        Command::Follow(Some(u32::MAX)),
        Command::Filter(FilterArg::Clear),
        Command::Search(SearchArg::Prompt),
        Command::Search(SearchArg::Next),
        Command::Search(SearchArg::Prev),
        Command::Rename(None),
        Command::Comment(None),
        Command::Tag(None),
        Command::Mark(MarkArg::List),
        Command::Undo,
        Command::Redo,
        Command::Inspect(None),
        Command::Down(None),
        Command::Down(Some(10)),
        Command::Up(None),
        Command::Up(Some(u32::MAX)),
        Command::Top,
        Command::Bottom,
        Command::Print { lines: None },
        Command::Print { lines: Some(40) },
        Command::CopyAddress,
        Command::Palette,
        Command::Cancel,
        Command::CancelJobs,
        Command::Redraw,
        Command::Close,
        Command::Help,
        Command::Quit,
        Command::Focus(FocusArg::Next),
        Command::Focus(FocusArg::Prev),
        Command::Focus(FocusArg::Pane(PaneName::new("detail-2").expect("a pane"))),
        Command::View(ViewTarget::Toggle),
    ];
    out.extend(ViewKind::ALL.map(|v| Command::View(ViewTarget::Kind(v))));
    for key in [
        SortKey::Addr,
        SortKey::Name,
        SortKey::Size,
        SortKey::Callers,
    ] {
        for descending in [false, true] {
            out.push(Command::Sort { key, descending });
        }
    }
    for letter in ['a', 'm', 'z'] {
        out.push(Command::Mark(MarkArg::Set(slot(letter))));
        out.push(Command::Mark(MarkArg::Jump(slot(letter))));
        out.push(Command::Mark(MarkArg::Remove(slot(letter))));
    }
    for direction in [PageDirection::Down, PageDirection::Up] {
        for half in [false, true] {
            out.push(Command::Page { direction, half });
        }
    }
    for mode in [ColorMode::Auto, ColorMode::Always, ColorMode::Never] {
        out.push(Command::Set(Setting::Color(mode)));
    }
    for on in [false, true] {
        out.push(Command::Set(Setting::Mouse(on)));
        out.push(Command::Set(Setting::Bytes(on)));
        out.push(Command::Set(Setting::Sync(on)));
    }
    for direction in [XrefDirection::To, XrefDirection::From] {
        out.push(Command::Xrefs {
            direction,
            target: None,
            kind: None,
        });
        out.push(Command::Xrefs {
            direction,
            target: None,
            kind: Some(kind("call")),
        });
    }
    out
}

/// Every command that takes free text, with `text` as the text.
fn text_commands(text: &str) -> Vec<Command> {
    let t = || text.to_string();
    let mut out = vec![
        Command::Goto(t()),
        Command::Filter(FilterArg::Text(t())),
        Command::Filter(FilterArg::Regex(t())),
        Command::Search(SearchArg::Forward(t())),
        Command::Search(SearchArg::Backward(t())),
        Command::Rename(Some(t())),
        Command::Comment(Some(t())),
        Command::Tag(Some(t())),
        Command::Inspect(Some(t())),
    ];
    for direction in [XrefDirection::To, XrefDirection::From] {
        out.push(Command::Xrefs {
            direction,
            target: Some(t()),
            kind: None,
        });
        out.push(Command::Xrefs {
            direction,
            target: Some(t()),
            kind: Some(kind("data-ref_2")),
        });
    }
    out
}

fn variant_name(command: &Command) -> &'static str {
    match command {
        Command::Goto(_) => "goto",
        Command::Back => "back",
        Command::Forward => "forward",
        Command::View(_) => "view",
        Command::Follow(_) => "follow",
        Command::Xrefs { .. } => "xrefs",
        Command::Filter(_) => "filter",
        Command::Sort { .. } => "sort",
        Command::Search(_) => "search",
        Command::Rename(_) => "rename",
        Command::Comment(_) => "comment",
        Command::Tag(_) => "tag",
        Command::Mark(_) => "mark",
        Command::Undo => "undo",
        Command::Redo => "redo",
        Command::Inspect(_) => "inspect",
        Command::Down(_) => "down",
        Command::Up(_) => "up",
        Command::Top => "top",
        Command::Bottom => "bottom",
        Command::Page { .. } => "page",
        Command::Focus(_) => "focus",
        Command::Set(_) => "set",
        Command::Print { .. } => "print",
        Command::CopyAddress => "copy address",
        Command::Palette => "palette",
        Command::Cancel => "cancel",
        Command::CancelJobs => "cancel jobs",
        Command::Redraw => "redraw",
        Command::Close => "close",
        Command::Help => "help",
        Command::Quit => "quit",
    }
}

const EVERY_VARIANT: &[&str] = &[
    "goto",
    "back",
    "forward",
    "view",
    "follow",
    "xrefs",
    "filter",
    "sort",
    "search",
    "rename",
    "comment",
    "tag",
    "mark",
    "undo",
    "redo",
    "inspect",
    "down",
    "up",
    "top",
    "bottom",
    "page",
    "focus",
    "set",
    "print",
    "copy address",
    "palette",
    "cancel",
    "cancel jobs",
    "redraw",
    "close",
    "help",
    "quit",
];

#[test]
fn the_samples_cover_every_command() {
    let mut seen: HashSet<&str> = HashSet::new();
    for command in plain_commands().iter().chain(text_commands("x").iter()) {
        seen.insert(variant_name(command));
    }
    for name in EVERY_VARIANT {
        assert!(seen.contains(name), "no sample for `{name}`");
    }
    assert_eq!(seen.len(), EVERY_VARIANT.len());
}

fn assert_round_trip(command: &Command) {
    let line = command.to_string();
    assert!(
        !line.contains('\n') && !line.contains('\r'),
        "the line for {command:?} is not one line: {line:?}"
    );
    assert_eq!(parse(&line), Ok(Some(command.clone())), "line {line:?}");
    assert_eq!(
        parse_palette(&line),
        Ok(Some(command.clone())),
        "palette line {line:?}"
    );
    // The canonical line is stable.
    let again = parse(&line).unwrap().unwrap().to_string();
    assert_eq!(again, line);
}

#[test]
fn every_command_reads_back_from_its_line() {
    for command in plain_commands() {
        assert_round_trip(&command);
    }
}

#[test]
fn text_arguments_read_back_from_their_line() {
    for text in all_texts() {
        for command in text_commands(&text) {
            assert_round_trip(&command);
        }
    }
}

#[test]
fn canonical_lines_for_plain_commands() {
    let cases = [
        (Command::Back, "back"),
        (Command::CopyAddress, "copy address"),
        (Command::CancelJobs, "cancel jobs"),
        (Command::Down(None), "down"),
        (Command::Down(Some(10)), "down 10"),
        (
            Command::View(ViewTarget::Kind(ViewKind::Pseudo)),
            "view pseudo",
        ),
        (Command::View(ViewTarget::Toggle), "view toggle"),
        (
            Command::Page {
                direction: PageDirection::Down,
                half: true,
            },
            "page down half",
        ),
        (
            Command::Sort {
                key: SortKey::Callers,
                descending: true,
            },
            "sort callers desc",
        ),
        (Command::Mark(MarkArg::Set(slot('q'))), "mark set q"),
        (
            Command::Set(Setting::Color(ColorMode::Never)),
            "set color never",
        ),
        (Command::Set(Setting::Sync(true)), "set sync on"),
        (Command::Print { lines: Some(5) }, "print lines 5"),
        (Command::Focus(FocusArg::Next), "focus next"),
        (Command::Filter(FilterArg::Clear), "filter clear"),
        (Command::Search(SearchArg::Prompt), "search"),
        (Command::Search(SearchArg::Next), "search next"),
        (Command::Goto("main".into()), "goto main"),
        (Command::Goto("0x1000 + 4".into()), "goto 0x1000 + 4"),
        (Command::Goto(String::new()), "goto \"\""),
        (Command::Goto("  pad ".into()), "goto \"  pad \""),
        (Command::Comment(Some("fix #12".into())), "comment fix #12"),
        (Command::Rename(Some("a\"b".into())), "rename a\"b"),
        (Command::Rename(Some("\"b".into())), "rename \"\\\"b\""),
        (
            Command::Comment(Some("two\nlines".into())),
            "comment \"two\\nlines\"",
        ),
        (
            Command::Xrefs {
                direction: XrefDirection::From,
                target: Some("main".into()),
                kind: Some(kind("call")),
            },
            "xrefs from main kind=call",
        ),
    ];
    for (command, line) in cases {
        assert_eq!(command.to_string(), line);
        assert_eq!(parse(line), Ok(Some(command.clone())), "line {line:?}");
    }
}

#[test]
fn blank_and_comment_lines_are_no_command() {
    for line in [
        "",
        "   ",
        "\t",
        "\n",
        "# a comment",
        "   # indented",
        "#",
        "#back",
    ] {
        assert_eq!(parse(line), Ok(None), "line {line:?}");
        assert_eq!(parse_palette(line), Ok(None), "palette line {line:?}");
    }
}

#[test]
fn a_hash_after_the_command_word_is_text() {
    assert_eq!(
        parse("comment fix #12 now"),
        Ok(Some(Command::Comment(Some("fix #12 now".into()))))
    );
    assert_eq!(
        parse("goto #start"),
        Ok(Some(Command::Goto("#start".into())))
    );
}

#[test]
fn surrounding_blanks_and_a_line_end_are_not_part_of_the_command() {
    assert_eq!(parse("  back  \n"), Ok(Some(Command::Back)));
    assert_eq!(parse("back\r\n"), Ok(Some(Command::Back)));
    assert_eq!(
        parse("goto   spaced   out  "),
        Ok(Some(Command::Goto("spaced   out".into())))
    );
    assert_eq!(parse("down   10"), Ok(Some(Command::Down(Some(10)))));
}

#[test]
fn quoted_text_reads_its_escapes() {
    assert_eq!(
        parse(r#"goto "a\tb""#),
        Ok(Some(Command::Goto("a\tb".into())))
    );
    assert_eq!(
        parse(r#"goto "a \"b\" \\ c""#),
        Ok(Some(Command::Goto("a \"b\" \\ c".into())))
    );
    assert_eq!(
        parse(r#"goto "\u{41}\u{1b}""#),
        Ok(Some(Command::Goto("A\u{1b}".into())))
    );
    assert_eq!(parse("goto \"x\"   "), Ok(Some(Command::Goto("x".into()))));
}

#[test]
fn a_bare_expression_is_a_command_only_in_the_palette() {
    assert!(parse("main").is_err());
    assert!(parse("0x1000").is_err());
    assert_eq!(
        parse_palette("main"),
        Ok(Some(Command::Goto("main".into())))
    );
    assert_eq!(
        parse_palette("  0x1000 + 4 "),
        Ok(Some(Command::Goto("0x1000 + 4".into())))
    );
    assert_eq!(
        parse_palette("_ZN3foo3barEv"),
        Ok(Some(Command::Goto("_ZN3foo3barEv".into())))
    );
    assert_eq!(parse_palette("back"), Ok(Some(Command::Back)));
    assert_eq!(parse_palette("down 3"), Ok(Some(Command::Down(Some(3)))));
    // A known command with a bad argument stays an error.
    assert!(parse_palette("back now").is_err());
    assert!(parse_palette("view sideways").is_err());
}

#[test]
fn errors_name_the_command_and_what_was_expected() {
    let cases = [
        ("frobnicate", "frobnicate"),
        ("goto", "goto"),
        ("view", "view"),
        ("view sideways", "view"),
        ("back now", "back"),
        ("forward 1", "forward"),
        ("follow x", "follow"),
        ("follow 1 2", "follow"),
        ("xrefs", "xrefs"),
        ("xrefs sideways", "xrefs"),
        ("xrefs to main kind=", "xrefs"),
        ("xrefs to main kind=a/b", "xrefs"),
        ("filter", "filter"),
        ("filter regex", "filter"),
        ("filter clear now", "filter"),
        ("sort", "sort"),
        ("sort speed", "sort"),
        ("sort name up", "sort"),
        ("search sideways x", "search"),
        ("search forward", "search"),
        ("search next now", "search"),
        ("mark", "mark"),
        ("mark set", "mark"),
        ("mark set A", "mark"),
        ("mark set ab", "mark"),
        ("mark jump 1", "mark"),
        ("mark list now", "mark"),
        ("down x", "down"),
        ("up -1", "up"),
        ("top now", "top"),
        ("page", "page"),
        ("page left", "page"),
        ("page down quarter", "page"),
        ("focus", "focus"),
        ("focus Pane!", "focus"),
        ("set", "set"),
        ("set color red", "set"),
        ("set mouse maybe", "set"),
        ("set font big", "set"),
        ("print lines", "print"),
        ("print lines x", "print"),
        ("print all", "print"),
        ("copy", "copy"),
        ("copy name", "copy"),
        ("cancel now", "cancel"),
        ("help me", "help"),
        ("quit now", "quit"),
        ("goto \"open", "goto"),
        ("goto \"a\" b", "goto"),
        ("goto \"\\q\"", "goto"),
        ("goto \"\\u{110000}\"", "goto"),
        ("rename \"a\"b\"", "rename"),
        ("goto a\nb", "goto"),
    ];
    for (line, command) in cases {
        let err = parse(line).expect_err(line);
        assert_eq!(err.command(), command, "line {line:?}");
        assert!(!err.expected().is_empty(), "line {line:?}");
        let message = err.to_string();
        assert!(message.contains(command), "message {message:?}");
        assert!(message.contains(err.expected()), "message {message:?}");
        for internal in ["Some(", "None", "ParseError", "Err(", "{ "] {
            assert!(!message.contains(internal), "message {message:?}");
        }
    }
}

#[test]
fn a_line_over_the_limit_is_an_error_and_never_a_panic() {
    let pad = |n: usize| "a".repeat(n);
    let at_limit = format!("goto {}", pad(MAX_LINE_BYTES - 5));
    assert!(matches!(parse(&at_limit), Ok(Some(Command::Goto(_)))));
    let over = format!("goto {}", pad(MAX_LINE_BYTES - 4));
    assert!(parse(&over).is_err());
    assert!(parse_palette(&over).is_err());
    assert!(parse(&"#".repeat(MAX_LINE_BYTES + 1)).is_err());
    assert!(parse(&" ".repeat(MAX_LINE_BYTES + 1)).is_err());
    // A multi-byte character that straddles the limit.
    let straddle = format!("goto {}é", pad(MAX_LINE_BYTES - 6));
    assert!(parse(&straddle).is_err());
    assert!(parse(&"日".repeat(MAX_LINE_BYTES)).is_err());
}

#[test]
fn arbitrary_lines_never_panic() {
    let mut rng = Rng(99);
    let words = [
        "goto", "back", "view", "xrefs", "mark", "set", "page", "\"", "\\", "kind=", "x",
    ];
    for _ in 0..2_000 {
        let n = rng.below(6);
        let line: String = (0..n)
            .map(|_| match rng.below(3) {
                0 => rng.pick(&words).to_string(),
                1 => rng.pick(PIECES).to_string(),
                _ => " ".to_string(),
            })
            .collect();
        let _ = parse(&line);
        let _ = parse_palette(&line);
    }
}

#[test]
fn ids_follow_the_command_spec() {
    let cases = [
        (Command::Goto("main".into()), Some("navigate.goto_route")),
        (Command::Goto("0x1000".into()), Some("navigate.goto_route")),
        (Command::Back, Some("navigate.back")),
        (Command::Forward, Some("navigate.forward")),
        (
            Command::Xrefs {
                direction: XrefDirection::To,
                target: None,
                kind: None,
            },
            Some("navigate.show_xrefs"),
        ),
        (
            Command::Xrefs {
                direction: XrefDirection::From,
                target: None,
                kind: None,
            },
            Some("navigate.show_xrefs"),
        ),
        (Command::CopyAddress, Some("selection.copy_address")),
        (Command::Comment(None), Some("annotation.set_comment")),
        (
            Command::Comment(Some("x".into())),
            Some("annotation.set_comment"),
        ),
        (
            Command::Rename(Some("x".into())),
            Some("annotation.rename_symbol"),
        ),
        (Command::Tag(Some("x".into())), Some("annotation.apply_tag")),
        (
            Command::Mark(MarkArg::Set(slot('a'))),
            Some("annotation.set_mark"),
        ),
        (Command::Focus(FocusArg::Next), Some("tui.focus_next")),
        (Command::Focus(FocusArg::Prev), Some("tui.focus_prev")),
        (Command::Redraw, Some("tui.redraw")),
        (Command::Down(None), None),
        (Command::Quit, None),
    ];
    for (command, id) in cases {
        assert_eq!(command.id(), id, "{command}");
    }
    for command in plain_commands().iter().chain(text_commands("x").iter()) {
        if let Some(id) = command.id() {
            assert!(id.contains('.'), "{id}");
            assert!(
                id.bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'.' || b == b'_'),
                "{id}"
            );
        }
    }
}

#[test]
fn argument_words_are_checked() {
    assert!(MarkSlot::new('a').is_some() && MarkSlot::new('z').is_some());
    for bad in ['A', '0', '{', 'é', ' ', '`'] {
        assert!(MarkSlot::new(bad).is_none(), "{bad:?}");
    }
    assert_eq!(MarkSlot::new('k').map(MarkSlot::letter), Some('k'));
    assert!(XrefKind::new("call").is_some());
    for bad in ["", "a b", "a=b", "é", "\"x\""] {
        assert!(XrefKind::new(bad).is_none(), "{bad:?}");
    }
    assert!(PaneName::new("list").is_some());
    for bad in ["", "next", "prev", "a b", "é"] {
        assert!(PaneName::new(bad).is_none(), "{bad:?}");
    }
    assert_eq!(ViewKind::from_name("disasm"), Some(ViewKind::Disasm));
    assert_eq!(ViewKind::from_name("nope"), None);
    for view in ViewKind::ALL {
        assert_eq!(ViewKind::from_name(view.name()), Some(view));
    }
}

// ---------------------------------------------------------------------
// History

fn loc(function: u64, address: u64) -> Location {
    Location {
        source_id: 1,
        view: ViewKind::Disasm,
        function: Some(function),
        address,
    }
}

#[test]
fn rule_1_a_jump_keeps_the_place_and_clears_the_forward_stack() {
    let (a, b, c) = (loc(0x100, 0x100), loc(0x200, 0x200), loc(0x300, 0x300));
    let mut history = History::new(a);
    history.jump(b);
    assert_eq!(history.current(), &b);
    assert_eq!(history.back_len(), 1);
    assert_eq!(history.back(), Ok(&a));
    assert_eq!(history.forward_len(), 1);
    history.jump(c);
    assert_eq!(history.forward_len(), 0);
    assert_eq!(history.forward(), Err(HistoryEdge::End));
    assert_eq!(history.back(), Ok(&a));
    assert_eq!(history.back(), Err(HistoryEdge::Start));
}

#[test]
fn a_jump_to_the_current_place_changes_nothing() {
    let (a, b) = (loc(0x100, 0x100), loc(0x200, 0x200));
    let mut history = History::new(a);
    history.jump(a);
    assert_eq!((history.back_len(), history.forward_len()), (0, 0));
    history.jump(b);
    assert_eq!(history.back(), Ok(&a));
    history.jump(a);
    assert_eq!((history.back_len(), history.forward_len()), (0, 1));
    assert_eq!(history.forward(), Ok(&b));
}

#[test]
fn rule_2_a_cursor_move_replaces_the_address_and_back_returns_to_it() {
    let (a, b) = (loc(0x100, 0x100), loc(0x200, 0x200));
    let mut history = History::new(a);
    history.move_cursor(0x104);
    history.move_cursor(0x108);
    assert_eq!(history.back_len(), 0);
    assert_eq!(history.current(), &loc(0x100, 0x108));
    history.jump(b);
    history.move_cursor(0x210);
    assert_eq!(history.back_len(), 1);
    assert_eq!(history.back(), Ok(&loc(0x100, 0x108)));
}

#[test]
fn a_cursor_move_keeps_the_forward_stack() {
    let (a, b) = (loc(0x100, 0x100), loc(0x200, 0x200));
    let mut history = History::new(a);
    history.jump(b);
    assert!(history.back().is_ok());
    history.move_cursor(0x110);
    assert_eq!(history.forward_len(), 1);
    assert_eq!(history.forward(), Ok(&b));
}

#[test]
fn rule_3_a_view_switch_keeps_the_address_and_replaces_the_view() {
    let a = loc(0x100, 0x120);
    let mut history = History::new(a);
    history.switch_view(ViewKind::Hex);
    assert_eq!(
        history.current(),
        &Location {
            view: ViewKind::Hex,
            ..a
        }
    );
    assert_eq!(history.back_len(), 0);
    history.jump(loc(0x200, 0x200));
    history.switch_view(ViewKind::Pseudo);
    assert_eq!(history.back_len(), 1);
    assert_eq!(history.back().map(|l| l.view), Ok(ViewKind::Hex));
}

#[test]
fn rule_4_back_and_forward_at_the_ends_change_nothing_and_say_so() {
    let (a, b) = (loc(0x100, 0x100), loc(0x200, 0x200));
    let mut history = History::new(a);
    assert_eq!(history.back(), Err(HistoryEdge::Start));
    assert_eq!(history.forward(), Err(HistoryEdge::End));
    assert_eq!(history.current(), &a);
    history.jump(b);
    assert_eq!(history.forward(), Err(HistoryEdge::End));
    assert_eq!(history.current(), &b);
    assert_eq!(history.back(), Ok(&a));
    assert_eq!(history.back(), Err(HistoryEdge::Start));
    assert_eq!(history.current(), &a);
    assert_eq!((history.back_len(), history.forward_len()), (0, 1));
    assert_eq!(HistoryEdge::Start.to_string(), "history start");
    assert_eq!(HistoryEdge::End.to_string(), "history end");
}

#[test]
fn the_back_stack_keeps_at_most_1000_places_and_drops_the_oldest() {
    assert_eq!(HISTORY_CAP, 1_000);
    let at = |i: u64| loc(0x1000 + i * 0x10, 0x1000 + i * 0x10);
    let mut history = History::new(at(0));
    for i in 1..=1_200 {
        history.jump(at(i));
    }
    assert_eq!(history.back_len(), 1_000);
    assert_eq!(history.current(), &at(1_200));
    for i in (200..1_200).rev() {
        assert_eq!(history.back(), Ok(&at(i)), "step back to {i}");
    }
    assert_eq!(history.back(), Err(HistoryEdge::Start));
    assert_eq!(history.current(), &at(200));
    assert_eq!(history.forward_len(), 1_000);
    // Going forward again fills the back stack up to the cap, no further.
    for i in 201..=1_200 {
        assert_eq!(history.forward(), Ok(&at(i)));
    }
    assert_eq!(history.forward(), Err(HistoryEdge::End));
    assert_eq!(history.back_len(), 1_000);
}

// ---------------------------------------------------------------------
// Key map

fn press(seq: &mut KeySeq, mode: Mode, key: KeyInput) -> KeyOutcome {
    translate(seq, mode, key)
}

fn normal(key: KeyInput) -> KeyOutcome {
    translate(&mut KeySeq::default(), Mode::Normal, key)
}

#[test]
fn every_binding_of_the_table_does_what_it_says() {
    let bindings = default_bindings();
    assert!(bindings.len() >= 50, "{} bindings", bindings.len());
    for binding in &bindings {
        let (last, first) = binding.keys.split_last().expect("a key");
        let mut seq = KeySeq::default();
        for key in first {
            assert_eq!(
                press(&mut seq, binding.mode, *key),
                KeyOutcome::Pending,
                "{}",
                binding.label
            );
            assert!(seq.is_pending());
        }
        let outcome = press(&mut seq, binding.mode, *last);
        assert!(!seq.is_pending(), "{}", binding.label);
        match &binding.target {
            BindingTarget::Command(command) => {
                assert_eq!(
                    outcome,
                    KeyOutcome::Command(command.clone()),
                    "{}",
                    binding.label
                );
                // A command from a key is a command `parse` accepts.
                assert_eq!(
                    parse(&command.to_string()),
                    Ok(Some(command.clone())),
                    "{}",
                    binding.label
                );
            }
            BindingTarget::Edit(action) => {
                assert_eq!(outcome, KeyOutcome::Unbound, "{}", binding.label);
                assert_eq!(
                    edit_action(binding.mode, *last),
                    Some(*action),
                    "{}",
                    binding.label
                );
            }
        }
    }
}

#[test]
fn the_normal_mode_rows_of_the_design() {
    use Command::*;
    let c = KeyInput::ch;
    let plain = KeyInput::plain;
    let rows: Vec<(KeyInput, Command)> = vec![
        (c('j'), Down(None)),
        (plain(Key::Down), Down(None)),
        (c('k'), Up(None)),
        (plain(Key::Up), Up(None)),
        (
            KeyInput::ctrl('d'),
            Page {
                direction: PageDirection::Down,
                half: true,
            },
        ),
        (
            KeyInput::ctrl('u'),
            Page {
                direction: PageDirection::Up,
                half: true,
            },
        ),
        (
            KeyInput::ctrl('f'),
            Page {
                direction: PageDirection::Down,
                half: false,
            },
        ),
        (
            plain(Key::PageDown),
            Page {
                direction: PageDirection::Down,
                half: false,
            },
        ),
        (
            KeyInput::ctrl('b'),
            Page {
                direction: PageDirection::Up,
                half: false,
            },
        ),
        (
            plain(Key::PageUp),
            Page {
                direction: PageDirection::Up,
                half: false,
            },
        ),
        (c('G'), Bottom),
        (plain(Key::Enter), Follow(None)),
        (KeyInput::ctrl('o'), Back),
        (plain(Key::Backspace), Back),
        (KeyInput::alt(Key::Left), Back),
        (KeyInput::ctrl('i'), Forward),
        (KeyInput::alt(Key::Right), Forward),
        (plain(Key::Tab), Focus(FocusArg::Next)),
        (plain(Key::BackTab), Focus(FocusArg::Prev)),
        (c('/'), Search(SearchArg::Prompt)),
        (c(']'), Search(SearchArg::Next)),
        (c('['), Search(SearchArg::Prev)),
        (
            c('x'),
            Xrefs {
                direction: XrefDirection::To,
                target: None,
                kind: None,
            },
        ),
        (
            c('X'),
            Xrefs {
                direction: XrefDirection::From,
                target: None,
                kind: None,
            },
        ),
        (c('n'), Rename(None)),
        (c(';'), Comment(None)),
        (c('t'), Tag(None)),
        (c('u'), Undo),
        (KeyInput::ctrl('r'), Redo),
        (c('1'), View(ViewTarget::Kind(ViewKind::Functions))),
        (c('2'), View(ViewTarget::Kind(ViewKind::Disasm))),
        (c('3'), View(ViewTarget::Kind(ViewKind::Pseudo))),
        (c('4'), View(ViewTarget::Kind(ViewKind::Split))),
        (c('5'), View(ViewTarget::Kind(ViewKind::Hex))),
        (c('6'), View(ViewTarget::Kind(ViewKind::Strings))),
        (c('p'), View(ViewTarget::Toggle)),
        (c('K'), Inspect(None)),
        (c('y'), CopyAddress),
        (c(':'), Palette),
        (c('?'), Help),
        (plain(Key::F(1)), Help),
        (plain(Key::Esc), Cancel),
        (KeyInput::ctrl('c'), CancelJobs),
        (KeyInput::ctrl('l'), Redraw),
        (c('q'), Close),
    ];
    for (key, command) in rows {
        assert_eq!(normal(key), KeyOutcome::Command(command), "{key:?}");
    }
}

#[test]
fn replaced_and_unbound_keys() {
    // Rename is `n`; `r` and `N` are free.
    for key in [
        KeyInput::ch('r'),
        KeyInput::ch('N'),
        KeyInput::ch('z'),
        KeyInput::ch('0'),
    ] {
        assert_eq!(normal(key), KeyOutcome::Unbound, "{key:?}");
    }
    assert_eq!(normal(KeyInput::plain(Key::F(5))), KeyOutcome::Unbound);
    // Control and Alt are part of the key.
    assert_eq!(normal(KeyInput::ctrl('j')), KeyOutcome::Unbound);
    assert_eq!(normal(KeyInput::alt(Key::Char('j'))), KeyOutcome::Unbound);
    assert_eq!(normal(KeyInput::ctrl('n')), KeyOutcome::Unbound);
}

#[test]
fn the_keys_for_rename_and_search_are_in_the_help_text() {
    let help = help_lines();
    assert!(help.iter().any(|l| l == "n  ->  rename"), "{help:#?}");
    assert!(help.iter().any(|l| l == "]  ->  search next"));
    assert!(help.iter().any(|l| l == "[  ->  search prev"));
    assert!(help.iter().any(|l| l == "/  ->  search"));
    for line in &help {
        if let Some((keys, _)) = line.split_once("  ->  ") {
            for key in keys.split(", ") {
                assert!(key != "r" && key != "N", "{line}");
            }
        }
    }
}

#[test]
fn two_key_sequences() {
    let mut seq = KeySeq::default();
    assert!(!seq.is_pending());
    assert_eq!(
        press(&mut seq, Mode::Normal, KeyInput::ch('g')),
        KeyOutcome::Pending
    );
    assert!(seq.is_pending());
    assert_eq!(
        press(&mut seq, Mode::Normal, KeyInput::ch('g')),
        KeyOutcome::Command(Command::Top)
    );
    assert!(!seq.is_pending());

    for letter in 'a'..='z' {
        for (prefix, expect) in [
            ('m', Command::Mark(MarkArg::Set(slot(letter)))),
            ('\'', Command::Mark(MarkArg::Jump(slot(letter)))),
        ] {
            let mut seq = KeySeq::default();
            assert_eq!(
                press(&mut seq, Mode::Normal, KeyInput::ch(prefix)),
                KeyOutcome::Pending
            );
            assert_eq!(
                press(&mut seq, Mode::Normal, KeyInput::ch(letter)),
                KeyOutcome::Command(expect)
            );
        }
    }
}

#[test]
fn escape_cancels_a_pending_prefix() {
    for prefix in ['g', 'm', '\''] {
        let mut seq = KeySeq::default();
        assert_eq!(
            press(&mut seq, Mode::Normal, KeyInput::ch(prefix)),
            KeyOutcome::Pending
        );
        assert_eq!(
            press(&mut seq, Mode::Normal, KeyInput::plain(Key::Esc)),
            KeyOutcome::Unbound
        );
        assert!(!seq.is_pending());
        // The cancelled prefix does not join the next key.
        assert_eq!(
            press(&mut seq, Mode::Normal, KeyInput::ch('g')),
            KeyOutcome::Pending
        );
        assert_eq!(
            press(&mut seq, Mode::Normal, KeyInput::plain(Key::Esc)),
            KeyOutcome::Unbound
        );
        assert_eq!(
            press(&mut seq, Mode::Normal, KeyInput::ch('j')),
            KeyOutcome::Command(Command::Down(None))
        );
    }
}

#[test]
fn an_unbound_second_key_cancels_the_prefix_and_does_nothing() {
    let cases = [
        ('g', 'x'),
        ('g', 'G'),
        ('g', '1'),
        ('m', 'A'),
        ('m', '1'),
        ('\'', ' '),
        ('m', 'é'),
    ];
    for (prefix, second) in cases {
        let mut seq = KeySeq::default();
        assert_eq!(
            press(&mut seq, Mode::Normal, KeyInput::ch(prefix)),
            KeyOutcome::Pending
        );
        assert_eq!(
            press(&mut seq, Mode::Normal, KeyInput::ch(second)),
            KeyOutcome::Unbound
        );
        assert!(!seq.is_pending(), "{prefix}{second}");
        // The second key was used up: it is not also a command of its own.
        assert_eq!(
            press(&mut seq, Mode::Normal, KeyInput::ch('g')),
            KeyOutcome::Pending
        );
    }
    // A key that is no character cannot finish a sequence either.
    let mut seq = KeySeq::default();
    assert_eq!(
        press(&mut seq, Mode::Normal, KeyInput::ch('m')),
        KeyOutcome::Pending
    );
    assert_eq!(
        press(&mut seq, Mode::Normal, KeyInput::plain(Key::Enter)),
        KeyOutcome::Unbound
    );
    assert!(!seq.is_pending());
    let mut seq = KeySeq::default();
    assert_eq!(
        press(&mut seq, Mode::Normal, KeyInput::ch('m')),
        KeyOutcome::Pending
    );
    assert_eq!(
        press(&mut seq, Mode::Normal, KeyInput::ctrl('a')),
        KeyOutcome::Unbound
    );
}

#[test]
fn the_text_modes_have_their_own_keys() {
    let p = |mode, key| translate(&mut KeySeq::default(), mode, key);
    for mode in [Mode::Prompt, Mode::Palette, Mode::Search] {
        assert_eq!(
            p(mode, KeyInput::plain(Key::Esc)),
            KeyOutcome::Command(Command::Cancel)
        );
        assert_eq!(
            edit_action(mode, KeyInput::plain(Key::Enter)),
            Some(EditAction::Submit)
        );
        assert_eq!(p(mode, KeyInput::plain(Key::Enter)), KeyOutcome::Unbound);
        // Text itself is not a command, and a Normal key is not one here.
        for c in ['a', 'j', 'g', 'm', '/', ':', 'q'] {
            assert_eq!(
                p(mode, KeyInput::ch(c)),
                KeyOutcome::Unbound,
                "{mode:?} {c}"
            );
            assert_eq!(edit_action(mode, KeyInput::ch(c)), None);
        }
        // `g` starts no sequence outside the Normal mode.
        let mut seq = KeySeq::default();
        assert_eq!(
            translate(&mut seq, mode, KeyInput::ch('g')),
            KeyOutcome::Unbound
        );
        assert!(!seq.is_pending());
    }
    for mode in [Mode::Prompt, Mode::Search] {
        let e = |key| edit_action(mode, key);
        assert_eq!(e(KeyInput::ctrl('u')), Some(EditAction::Clear));
        assert_eq!(e(KeyInput::plain(Key::Left)), Some(EditAction::CursorLeft));
        assert_eq!(
            e(KeyInput::plain(Key::Right)),
            Some(EditAction::CursorRight)
        );
        assert_eq!(e(KeyInput::plain(Key::Home)), Some(EditAction::CursorHome));
        assert_eq!(e(KeyInput::plain(Key::End)), Some(EditAction::CursorEnd));
        assert_eq!(p(mode, KeyInput::ctrl('u')), KeyOutcome::Unbound);
    }
    assert_eq!(
        edit_action(Mode::Palette, KeyInput::plain(Key::Up)),
        Some(EditAction::SelectPrev)
    );
    assert_eq!(
        edit_action(Mode::Palette, KeyInput::plain(Key::Down)),
        Some(EditAction::SelectNext)
    );
    assert_eq!(
        edit_action(Mode::Palette, KeyInput::plain(Key::Tab)),
        Some(EditAction::NextCategory)
    );
    // The same keys in the Normal mode are commands, and not edit steps.
    assert_eq!(edit_action(Mode::Normal, KeyInput::plain(Key::Enter)), None);
    assert_eq!(
        normal(KeyInput::ctrl('u')),
        KeyOutcome::Command(Command::Page {
            direction: PageDirection::Up,
            half: true,
        })
    );
}

#[test]
fn every_command_in_the_help_text_exists() {
    let help = help_lines();
    for mode in ["Normal", "Prompt", "Palette", "Search"] {
        assert!(
            help.iter()
                .any(|l| l.contains(mode) && !l.contains("  ->  ")),
            "{mode}"
        );
    }
    let mut command_lines = 0;
    let mut edit_lines = 0;
    for line in &help {
        if let Some((keys, command)) = line.split_once("  ->  ") {
            command_lines += 1;
            assert!(!keys.is_empty());
            let command = command.replace("{a-z}", "a");
            assert!(
                matches!(parse(&command), Ok(Some(_))),
                "help names a command `parse` rejects: {line:?}"
            );
        } else if let Some((keys, what)) = line.split_once("  =  ") {
            edit_lines += 1;
            assert!(!keys.is_empty() && !what.is_empty(), "{line:?}");
        }
    }
    assert!(command_lines >= 30, "{command_lines} command lines");
    assert!(edit_lines >= 5, "{edit_lines} edit lines");
}

#[test]
fn the_help_text_and_the_bindings_come_from_one_table() {
    let help = help_lines();
    for binding in default_bindings() {
        let in_help = help.iter().any(|line| {
            let keys = line
                .split_once("  ->  ")
                .or_else(|| line.split_once("  =  "));
            keys.is_some_and(|(keys, _)| keys.split(", ").any(|k| k == binding.label))
        });
        assert!(in_help, "`{}` is not in the help text", binding.label);
    }
}

// ---------------------------------------------------------------------
// Text

#[test]
fn width_counts_terminal_columns() {
    assert_eq!(display_width(""), 0);
    assert_eq!(display_width("abc"), 3);
    assert_eq!(display_width("日本語"), 6);
    assert_eq!(display_width("a日b"), 4);
    assert_eq!(display_width("e\u{301}"), 1);
    assert_eq!(display_width("…"), 1);
}

#[test]
fn text_that_fits_is_unchanged_and_width_zero_is_empty() {
    assert_eq!(truncate_middle("abc", 3), "abc");
    assert_eq!(truncate_middle("abc", 10), "abc");
    assert_eq!(truncate_middle("", 0), "");
    assert_eq!(truncate_middle("日本", 4), "日本");
    assert_eq!(truncate_middle("abc", 0), "");
    assert_eq!(truncate_middle("日本語", 0), "");
}

#[test]
fn truncation_keeps_both_ends_around_an_ellipsis() {
    assert_eq!(truncate_middle("abcdefghij", 5), "ab…ij");
    assert_eq!(truncate_middle("abcdefghij", 6), "abc…ij");
    assert_eq!(truncate_middle("abcdefghij", 2), "a…");
    assert_eq!(truncate_middle("abcdefghij", 1), "…");
}

#[test]
fn a_name_longer_than_the_width_keeps_its_start_and_end() {
    let name = "_ZNSt3__112basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEE6appendEPKc";
    let cut = truncate_middle(name, 20);
    assert_eq!(display_width(&cut), 20);
    assert!(cut.starts_with(&name[..10]), "{cut}");
    assert!(cut.ends_with(&name[name.len() - 9..]), "{cut}");
    assert_eq!(cut.chars().nth(10), Some('…'));
}

#[test]
fn truncation_never_splits_a_wide_character() {
    let cjk = "日本語日本語";
    for width in 0..=14 {
        let cut = truncate_middle(cjk, width);
        assert!(display_width(&cut) <= width, "{width}: {cut}");
        assert!(cut.chars().all(|c| c == '…' || cjk.contains(c)));
    }
    let cut = truncate_middle(cjk, 7);
    assert!(
        cut.starts_with('日') && cut.ends_with('語') && cut.contains('…'),
        "{cut}"
    );
}

#[test]
fn truncation_never_splits_a_base_character_from_its_combining_marks() {
    let accented = "e\u{301}".repeat(6);
    assert_eq!(display_width(&accented), 6);
    assert_eq!(truncate_middle(&accented, 4), "e\u{301}e\u{301}…e\u{301}");
    let two_marks = "a\u{300}\u{301}".repeat(5);
    for width in 0..=6 {
        let cut = truncate_middle(&two_marks, width);
        assert!(display_width(&cut) <= width);
        let mut previous = None;
        for c in cut.chars() {
            if c == '\u{300}' {
                assert_eq!(previous, Some('a'), "{cut:?}");
            }
            if c == '\u{301}' {
                assert_eq!(previous, Some('\u{300}'), "{cut:?}");
            }
            previous = Some(c);
        }
    }
}

#[test]
fn truncation_holds_for_generated_text() {
    let mut rng = Rng(2024);
    let pieces = [
        "a",
        "bc",
        "日",
        "本語",
        "e\u{301}",
        "😀",
        "…",
        " ",
        "_",
        "::",
        "x\u{300}\u{301}",
    ];
    for _ in 0..500 {
        let n = rng.below(14);
        let text: String = (0..n).map(|_| rng.pick(&pieces)).collect();
        for width in 0..=20 {
            let cut = truncate_middle(&text, width);
            assert!(
                display_width(&cut) <= width,
                "{text:?} -> {cut:?} at {width}"
            );
            if display_width(&text) <= width {
                assert_eq!(cut, text);
            }
            // A combining mark is never first, nor right after the ellipsis.
            let chars: Vec<char> = cut.chars().collect();
            for (i, c) in chars.iter().enumerate() {
                if ('\u{300}'..='\u{36f}').contains(c) {
                    assert!(i > 0 && chars[i - 1] != '…', "{cut:?}");
                }
            }
        }
    }
}

#[test]
fn escaping_leaves_ordinary_text_alone() {
    for text in ["", "main", "日本語", "e\u{301}", "😀 ok", "a b"] {
        assert_eq!(escape_cell(text), text);
    }
}

#[test]
fn escaping_a_clear_screen_sequence() {
    let out = escape_cell("\u{1b}[2J\u{1b}[H");
    assert_eq!(out, "\\x1b[2J\\x1b[H");
    assert!(out.chars().all(|c| !c.is_control()));
}

#[test]
fn escaping_names_each_kind_of_control_character() {
    assert_eq!(escape_cell("a\nb\tc\rd"), "a\\nb\\tc\\rd");
    assert_eq!(escape_cell("back\\slash"), "back\\\\slash");
    assert_eq!(escape_cell("\u{0}"), "\\x00");
    assert_eq!(escape_cell("\u{1}"), "\\x01");
    assert_eq!(escape_cell("\u{7}"), "\\x07");
    assert_eq!(escape_cell("\u{1f}"), "\\x1f");
    assert_eq!(escape_cell("\u{7f}"), "\\x7f");
    assert_eq!(escape_cell("\u{80}"), "\\u{80}");
    assert_eq!(escape_cell("\u{85}"), "\\u{85}");
    assert_eq!(escape_cell("\u{9b}"), "\\u{9b}");
    assert_eq!(escape_cell("\u{9f}"), "\\u{9f}");
    // Characters that reorder or hide text are written as they are by the
    // shared rule for one line of text.
    assert_eq!(escape_cell("a\u{202e}b"), "a\\u{202e}b");
    assert_eq!(escape_cell("a\u{200b}b"), "a\\u{200b}b");
    // A written escape in the input cannot pass for a real one.
    assert_eq!(escape_cell("\\x1b"), "\\\\x1b");
}

#[test]
fn no_control_character_survives_escaping() {
    for code in 0u32..0x250 {
        let Some(c) = char::from_u32(code) else {
            continue;
        };
        let out = escape_cell(&format!("a{c}b"));
        assert!(
            out.chars().all(|c| !c.is_control()),
            "U+{code:04X}: {out:?}"
        );
    }
    let mut rng = Rng(5);
    for _ in 0..500 {
        let text: String = (0..rng.below(30))
            .filter_map(|_| char::from_u32(rng.below(0x3000) as u32))
            .collect();
        let out = escape_cell(&text);
        assert!(out.chars().all(|c| !c.is_control()), "{text:?} -> {out:?}");
    }
}

#[test]
fn escaped_text_fits_a_cell_by_truncation() {
    let out = truncate_middle(&escape_cell("\u{1b}[2Jabc\u{1b}[2Jdef"), 8);
    assert!(display_width(&out) <= 8);
    assert!(out.chars().all(|c| !c.is_control()));
}

// ---------------------------------------------------------------------
// The module does no I/O

const FORBIDDEN: &[&str] = &[
    "std::fs",
    "std::io",
    "std::net",
    "std::process",
    "std::time",
    "std::thread",
    "println!",
    "eprintln!",
    "print!",
    "eprint!",
    "dbg!",
];

const FORBIDDEN_MODULES: &[&str] = &["fs", "io", "net", "process", "time", "thread"];

/// `source` without its comments.
fn without_comments(source: &str) -> String {
    let mut code = String::new();
    let mut rest = source;
    while let Some(start) = rest.find("/*") {
        code.push_str(&rest[..start]);
        rest = match rest[start..].find("*/") {
            Some(end) => &rest[start + end + 2..],
            None => "",
        };
    }
    code.push_str(rest);
    code.lines()
        .map(|line| line.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The forbidden paths that `source` uses in code.
fn io_uses(source: &str) -> Vec<String> {
    let code: String = without_comments(source).split_whitespace().collect();
    let mut found: Vec<String> = FORBIDDEN
        .iter()
        .filter(|p| code.contains(**p))
        .map(|p| p.to_string())
        .collect();
    let mut rest = code.as_str();
    while let Some(start) = rest.find("std::{") {
        let group = &rest[start + 6..];
        let mut depth = 1;
        let mut end = group.len();
        for (i, c) in group.char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i;
                        break;
                    }
                }
                _ => {}
            }
        }
        for word in group[..end].split(|c: char| !(c.is_alphanumeric() || c == '_')) {
            if FORBIDDEN_MODULES.contains(&word) {
                found.push(format!("std::{{{word}}}"));
            }
        }
        rest = &group[end..];
    }
    found
}

#[test]
fn the_source_check_sees_what_it_should() {
    assert!(io_uses("use std::fs;").contains(&"std::fs".to_string()));
    assert!(io_uses("let _ = std :: io :: stdin();").contains(&"std::io".to_string()));
    assert!(!io_uses("println!(\"x\");").is_empty());
    assert!(!io_uses("use std::{fmt, collections::HashMap, thread};").is_empty());
    assert!(!io_uses("use std::{fmt, sync::{Arc, mpsc}, time::Duration};").is_empty());
    assert!(io_uses("// std::fs is not used\nfn f() {}").is_empty());
    assert!(io_uses("//! see std::process\n/// std::net\nfn f() {} // std::io").is_empty());
    assert!(io_uses("/* std::fs\n std::io */ fn f() {}").is_empty());
    assert!(io_uses("use std::{fmt, collections::HashMap};").is_empty());
}

#[test]
fn the_navigator_module_does_no_io() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/navigator");
    let mut checked = Vec::new();
    for entry in std::fs::read_dir(&dir).expect("the module directory") {
        let path = entry.expect("an entry").path();
        if path.extension().is_some_and(|e| e == "rs") {
            let source = std::fs::read_to_string(&path).expect("a source file");
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let used = io_uses(&source);
            assert!(used.is_empty(), "{name} uses {used:?}");
            checked.push(name);
        }
    }
    checked.sort();
    for expected in [
        "command.rs",
        "keymap.rs",
        "location.rs",
        "mod.rs",
        "text.rs",
    ] {
        assert!(
            checked.iter().any(|n| n == expected),
            "{expected} is missing: {checked:?}"
        );
    }
}
