//! The text that `strace` writes, read into events.
//!
//! strace has no structured output (6.8 has no JSON), so this is a text
//! parser, held to logs recorded from real runs (`tests/fixtures/strace`).
//! The shape it reads is the one `damsel observe trace` asks for:
//! `strace -ff -ttt -T -yy -k -o PREFIX`, one file per thread named
//! `PREFIX.TID`. A single log of one thread, with or without the
//! thread id column of `-f`, reads the same way.
//!
//! Nothing is guessed. A line this parser does not understand is
//! counted and an example kept; a stack line is given only to the call
//! it follows in the file of one thread; and every limit that drops
//! something counts what it dropped.

use crate::trace::{FramePlace, FrameUnresolved};
use serde::Serialize;
use std::io::BufRead;

/// What one log may hold before the rest is counted only.
#[derive(Debug, Clone, Copy)]
pub struct ParseLimits {
    /// Longest line read; a longer line is counted and skipped.
    pub line_bytes: usize,
    /// Events kept for one trace, all its threads together.
    pub events: usize,
    /// Stack frames kept for one call, innermost first.
    pub frames: usize,
    /// Bytes of log read, all the files of one trace together: reading
    /// stops once this many are read, and what is left is counted by size
    /// only. A line that crosses the limit is read whole.
    pub text_bytes: u64,
    /// Logs of threads read for one trace, lowest thread ids first.
    pub logs: usize,
    /// Different files the stack lines of one trace may name. A frame
    /// in a file past this many is kept without its path and is not
    /// placed: each file named costs an entry and an open.
    pub modules: usize,
}

impl Default for ParseLimits {
    fn default() -> Self {
        Self {
            line_bytes: 64 * 1024,
            events: 200_000,
            frames: 64,
            text_bytes: 256 << 20,
            logs: 1 << 16,
            modules: 1 << 16,
        }
    }
}

/// How many example lines of each kind of trouble are kept.
const EXAMPLES: usize = 8;
/// How much of an example line is kept.
const EXAMPLE_BYTES: usize = 200;

/// How a call ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CallResult {
    /// A return value. `value` is `None` when it is no number this
    /// parser reads.
    Value {
        value: Option<u64>,
        text: String,
        /// What `-yy` printed for a returned descriptor: a path, or
        /// `TCP:[...]` and the like.
        descriptor: Option<String>,
        deleted: bool,
    },
    Error {
        errno: String,
        message: Option<String>,
    },
    /// `= ?`: the call does not return (`exit`, `exit_group`, a
    /// successful `execve` of another thread).
    NoReturn,
    /// The log ended inside the call.
    Unfinished,
}

/// One system call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Call {
    pub name: String,
    /// The arguments as strace printed them, without the parentheses.
    pub arguments: String,
    pub result: CallResult,
    /// Time spent in the call (`-T`), in microseconds.
    pub duration_us: Option<u64>,
}

/// What happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum EventKind {
    Call(Call),
    /// `--- SIGNAL {...} ---`
    Signal {
        text: String,
    },
    /// `+++ exited with N +++`
    Exited {
        code: i32,
    },
    /// `+++ killed by SIGNAL +++`
    Killed {
        signal: String,
    },
    /// `+++ superseded by execve in pid N +++`
    Superseded {
        by: u32,
    },
}

/// One line of the trace, with the stack printed after it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TraceEvent {
    /// Thread id; 0 when the log does not say.
    pub tid: u32,
    /// Time at which the call started (`-ttt`, `-tt`), in microseconds.
    pub time_us: Option<u64>,
    /// `time_us` with the days a log of times of day has run through
    /// added: what the events are put in order by.
    #[serde(skip)]
    pub ordered_us: Option<u64>,
    #[serde(flatten)]
    pub kind: EventKind,
    /// Innermost first.
    pub frames: Vec<FramePlace>,
    /// Frames past the limit.
    pub frames_dropped: u32,
}

/// What the number in brackets after a stack frame is, which depends on
/// what strace unwound the stack with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameAddresses {
    /// An offset in the file of the module (libunwind).
    #[default]
    FileOffset,
    /// An address as the file states it, the one `nm` gives (libdw): it
    /// is the offset in the file only where the file is loaded at the
    /// address of its bytes.
    StaticAddress,
}

/// The events of a trace and what reading it left out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct StraceLog {
    /// Ordered by time, then by thread, then by position in the log.
    pub events: Vec<TraceEvent>,
    /// Lines this parser does not understand.
    pub unknown_lines: u64,
    pub unknown_examples: Vec<String>,
    /// Stack lines with no call before them in the same file.
    pub orphan_frames: u64,
    /// Lines longer than the limit.
    pub long_lines: u64,
    /// Events past the limit.
    pub dropped_events: u64,
    /// Frames past the limit, all events together.
    pub dropped_frames: u64,
    /// Lines that are not text in UTF-8.
    pub undecodable_lines: u64,
    /// Bytes of log read, kept or not, including the skipped rest of a
    /// line that is too long.
    pub bytes: u64,
    /// The limit on bytes of log, when reading stopped at it with part
    /// of the logs unread.
    pub text_limit_reached: Option<u64>,
    /// Logs of threads past the limit on logs for one trace; not read.
    pub dropped_logs: u64,
    /// Logs with times of day (`-tt`) rather than times since the epoch
    /// (`-ttt`): a time of day does not tell one day from the next.
    pub logs_of_day: u64,
    /// Lines whose time is before the time of the line before them in
    /// their log, by less than half a day: the clock went back, or a
    /// log was changed. A time of day that goes back by more is a
    /// midnight, and a day is added to the times after it.
    pub time_went_back: u64,
    /// The logs with times of day pass midnight once, and the events
    /// are in the order of the days: the times of every such log, also
    /// those that do not pass midnight themselves, are put on the day
    /// they were on.
    pub midnight_resolved: bool,
    /// The threads whose log ends in the first half of an `execve`
    /// that did not return (`<pid changed to ...>`): the call that
    /// takes the id of another thread.
    #[serde(skip)]
    pub exec_ended: std::collections::BTreeSet<u32>,
    /// Logs not opened, or not read to their end, because reading
    /// stopped at the limit on bytes of log; the log it stopped in counts.
    pub unread_logs: u64,
    /// Bytes of those logs that were not read (file sizes, so a sparse
    /// file counts as large as it says).
    pub unread_bytes: u64,
    /// Lines that were not understood and that name a call which
    /// changes memory or starts a program (`mmap`, `mprotect`,
    /// `execve`, `clone` and the like): the alarms may be incomplete.
    /// They are counted in `unknown_lines` too.
    pub unknown_memory_lines: u64,
    /// Stack frames in a file past the limit on files named by one
    /// trace: kept without the path, and not placed.
    pub frames_past_module_limit: u64,
    /// That limit.
    pub module_limit: u64,
    /// The size of a page of memory in the kernel that was traced, in
    /// bytes, when it is known; pages of 4 KiB are taken otherwise.
    pub page_size: Option<u64>,
    /// What the bracketed number of a stack frame is; the offset in the
    /// file unless the caller knows strace unwound with libdw.
    pub frame_addresses: FrameAddresses,
    /// Whether the unwinder of the strace that wrote the log is known
    /// (a run): a hint to read the log with another one is then not given.
    pub unwinder_known: bool,
}

/// Why a log was refused as a whole.
#[derive(Debug, thiserror::Error)]
pub enum StraceError {
    #[error("cannot read the log: {0}")]
    Io(#[from] std::io::Error),
    #[error(
        "the log holds the calls of more than one thread in one file (threads {first} and {second}), so a stack cannot be tied to its call; record with `strace -ff -o PREFIX`, which writes one file per thread"
    )]
    ThreadsMixed { first: u32, second: u32 },
}

fn example(line: &str) -> String {
    let mut end = line.len().min(EXAMPLE_BYTES);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line[..end].to_string()
}

/// Parse a number as strace prints it: `0x...` hexadecimal or decimal.
fn number(text: &str) -> Option<u64> {
    match text.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

/// `1796134001.701140` (`-ttt`) or `13:05:01.701140` (`-tt`), in
/// microseconds.
fn time_us(text: &str) -> Option<u64> {
    let (whole, fraction) = text.split_once('.')?;
    if fraction.len() != 6 || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let micros: u64 = fraction.parse().ok()?;
    let seconds = if whole.contains(':') {
        let mut parts = whole.split(':');
        let hours = decimal(parts.next()?)?;
        let minutes = decimal(parts.next()?)?;
        let seconds = decimal(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        // The text is the log's: a number too large is no time.
        hours
            .checked_mul(3600)?
            .checked_add(minutes.checked_mul(60)?)?
            .checked_add(seconds)?
    } else {
        decimal(whole)?
    };
    seconds.checked_mul(1_000_000)?.checked_add(micros)
}

/// A run of ASCII digits as a number; no sign, no space.
fn decimal(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// What a `<` in the arguments of a call is.
enum Decoration {
    /// A comparison or a shift (`21<<MAP_HUGE_SHIFT`), or anything else
    /// that does not follow a descriptor.
    NotOne,
    /// A `-yy` decoration (`3</etc/hostname>`) that ends at this index.
    Ends(usize),
    /// A decoration with no end in the text.
    Unclosed,
}

/// Read the `<` at `open` in the arguments of a call. `-yy` prints a
/// decoration only right after a descriptor, which is a number or
/// `AT_FDCWD`, and never as `<<`. A decoration that starts with `/` is a
/// path: strace writes a `<` and a `>` in it as `\74` and `\76`, so it ends
/// at the first `>`, also after a `-` (a file named `lib-`). Any other
/// (`TCP:[1.2.3.4:5->6.7.8.9:10]`, `UNIX:[1->2]`) holds arrows, and ends at
/// the first `>` that is not the head of one.
fn decoration_at(bytes: &[u8], open: usize) -> Decoration {
    let before = bytes.get(..open).unwrap_or_default();
    let after = bytes.get(open + 1).copied();
    let follows_descriptor =
        before.last().is_some_and(u8::is_ascii_digit) || before.ends_with(b"AT_FDCWD");
    if !follows_descriptor || before.last() == Some(&b'<') || after == Some(b'<') {
        return Decoration::NotOne;
    }
    let is_path = after == Some(b'/');
    for (index, &byte) in bytes.iter().enumerate().skip(open + 1) {
        let after_dash = index
            .checked_sub(1)
            .and_then(|previous| bytes.get(previous))
            == Some(&b'-');
        if byte == b'>' && (is_path || !after_dash) {
            return Decoration::Ends(index);
        }
    }
    Decoration::Unclosed
}

/// Undo the escapes strace writes in a path: `\NNN` (octal), `\n`,
/// `\t`, `\\`, `\"`. Anything else is kept as written.
pub fn unescape(text: &str) -> String {
    if !text.contains('\\') {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'\\' || index + 1 == bytes.len() {
            out.push(bytes[index]);
            index += 1;
            continue;
        }
        let next = bytes[index + 1];
        let octal = bytes[index + 1..]
            .iter()
            .take(3)
            .take_while(|byte| (b'0'..=b'7').contains(*byte))
            .count();
        if octal > 0 {
            let digits = std::str::from_utf8(&bytes[index + 1..index + 1 + octal]).unwrap_or("0");
            if let Ok(value) = u8::from_str_radix(digits, 8) {
                out.push(value);
                index += 1 + octal;
                continue;
            }
        }
        let replaced = match next {
            b'n' => Some(b'\n'),
            b't' => Some(b'\t'),
            b'\\' => Some(b'\\'),
            b'"' => Some(b'"'),
            _ => None,
        };
        match replaced {
            Some(value) => {
                out.push(value);
                index += 2;
            }
            None => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Split `text` at the `)` that closes the call's argument list: the
/// first one at depth zero outside a string. Returns the arguments and
/// what follows the `)`.
fn split_arguments(text: &str) -> Option<(&str, &str)> {
    let mut depth = 0usize;
    let mut in_string = false;
    // Bytes before this index are inside a decoration.
    let mut inside_until = 0;
    let mut escaped = false;
    let bytes = text.as_bytes();
    for (index, &byte) in bytes.iter().enumerate() {
        if index < inside_until {
            continue;
        }
        if in_string {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'<' => match decoration_at(bytes, index) {
                Decoration::NotOne => {}
                Decoration::Ends(end) => inside_until = end + 1,
                Decoration::Unclosed => return None,
            },
            b'(' | b'[' | b'{' => depth += 1,
            b']' | b'}' => depth = depth.saturating_sub(1),
            b')' if depth == 0 => return Some((&text[..index], &text[index + 1..])),
            b')' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// The text after `= `, its duration taken off.
fn parse_result(text: &str) -> (CallResult, Option<u64>) {
    let mut text = text.trim();
    let mut duration_us = None;
    if let Some(open) = text.rfind(" <")
        && text.ends_with('>')
        && let Some(duration) = time_us(&text[open + 2..text.len() - 1])
    {
        duration_us = Some(duration);
        text = text[..open].trim_end();
    }
    if text == "?" {
        return (CallResult::NoReturn, duration_us);
    }
    let error = text
        .strip_prefix("-1 ")
        .or_else(|| text.strip_prefix("? "))
        .filter(|rest| rest.starts_with('E'));
    if let Some(rest) = error {
        let (errno, message) = match rest.split_once(' ') {
            Some((errno, message)) => (
                errno,
                message
                    .strip_prefix('(')
                    .and_then(|message| message.strip_suffix(')'))
                    .map(str::to_string),
            ),
            None => (rest, None),
        };
        return (
            CallResult::Error {
                errno: errno.to_string(),
                message,
            },
            duration_us,
        );
    }
    let token_end = text.find(['<', ' ']).unwrap_or(text.len());
    let value = number(&text[..token_end]);
    let mut descriptor = None;
    let mut deleted = false;
    let rest = &text[token_end..];
    if rest.starts_with('<')
        && let Some(close) = rest.rfind('>')
    {
        descriptor = Some(unescape(&rest[1..close]));
        deleted = rest[close + 1..].trim_start().starts_with("(deleted)");
    }
    (
        CallResult::Value {
            value,
            text: text.to_string(),
            descriptor,
            deleted,
        },
        duration_us,
    )
}

/// ` > PATH(SYMBOL+0xOFF) [0xVALUE]`, ` > PATH() [0xVALUE]`,
/// ` > unexpected_backtracing_error [0xADDRESS]`.
fn parse_frame(line: &str) -> Option<FramePlace> {
    let body = line.strip_prefix(" > ")?;
    let open = body.rfind(" [")?;
    let value = number(body[open + 2..].strip_suffix(']')?)?;
    let head = &body[..open];
    if head == "unexpected_backtracing_error" {
        return Some(FramePlace::printed(None, false, None, None, value));
    }
    let (path, symbol_part) = match head.strip_suffix(')') {
        // The symbol is demangled and may hold parentheses, and so may
        // the path: the `(` that opens the symbol is the one that
        // balances the last `)`.
        Some(inner) => {
            let mut depth = 0usize;
            let mut open = None;
            for (index, byte) in inner.bytes().enumerate().rev() {
                match byte {
                    b')' => depth += 1,
                    b'(' if depth == 0 => {
                        open = Some(index);
                        break;
                    }
                    b'(' => depth -= 1,
                    _ => {}
                }
            }
            let open = open?;
            (&inner[..open], Some(&inner[open + 1..]))
        }
        None => (head, None),
    };
    if path.is_empty() {
        return None;
    }
    let (path, deleted) = match path.strip_suffix(" (deleted)") {
        Some(path) => (path, true),
        None => (path, false),
    };
    let (symbol, symbol_offset) = match symbol_part.filter(|part| !part.is_empty()) {
        Some(part) => match part.rfind("+0x") {
            Some(plus) => match number(&part[plus + 1..]) {
                Some(offset) => (Some(part[..plus].into()), Some(offset)),
                None => (Some(part.into()), None),
            },
            None => (Some(part.into()), None),
        },
        None => (None, None),
    };
    Some(FramePlace::printed(
        Some(path.into()),
        deleted,
        symbol,
        symbol_offset,
        value,
    ))
}

/// A line that is not a stack frame, before the threads are known.
enum Body {
    Event(EventKind),
    Unfinished {
        name: String,
        arguments: String,
    },
    Resumed {
        name: String,
        rest: String,
    },
    /// `NAME(ARGUMENTS <pid changed to LEADER ...>`: the first half of an
    /// `execve` of a thread that is not the leader. The second half is in
    /// the file of the leader.
    PidChanged {
        name: String,
        arguments: String,
        leader: u32,
    },
}

/// `NAME(ARGUMENTS) = RESULT <DURATION>` and its unfinished half.
fn parse_call(text: &str) -> Option<Body> {
    let name_end = text.find('(')?;
    let name = &text[..name_end];
    if name.is_empty()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return None;
    }
    let after_name = &text[name_end + 1..];
    if let Some(arguments) = after_name.strip_suffix(" <unfinished ...>") {
        return Some(Body::Unfinished {
            name: name.to_string(),
            arguments: arguments.to_string(),
        });
    }
    if let Some(head) = after_name.strip_suffix(" ...>")
        && let Some((arguments, leader)) = head.rsplit_once(" <pid changed to ")
        && let Some(leader) = decimal(leader).and_then(|leader| u32::try_from(leader).ok())
    {
        return Some(Body::PidChanged {
            name: name.to_string(),
            arguments: arguments.to_string(),
            leader,
        });
    }
    let (arguments, after) = split_arguments(after_name)?;
    let result_text = after.trim_start().strip_prefix('=')?;
    let (result, duration_us) = parse_result(result_text);
    Some(Body::Event(EventKind::Call(Call {
        name: name.to_string(),
        arguments: arguments.to_string(),
        result,
        duration_us,
    })))
}

fn parse_body(text: &str) -> Option<Body> {
    if let Some(inner) = text
        .strip_prefix("+++ ")
        .and_then(|text| text.strip_suffix(" +++"))
    {
        if let Some(code) = inner.strip_prefix("exited with ") {
            return Some(Body::Event(EventKind::Exited {
                code: code.parse().ok()?,
            }));
        }
        if let Some(signal) = inner.strip_prefix("killed by ") {
            return Some(Body::Event(EventKind::Killed {
                signal: signal.to_string(),
            }));
        }
        if let Some(pid) = inner.strip_prefix("superseded by execve in pid ") {
            return Some(Body::Event(EventKind::Superseded {
                by: pid.parse().ok()?,
            }));
        }
        return None;
    }
    if let Some(inner) = text
        .strip_prefix("--- ")
        .and_then(|text| text.strip_suffix(" ---"))
    {
        return Some(Body::Event(EventKind::Signal {
            text: inner.to_string(),
        }));
    }
    if let Some(rest) = text.strip_prefix("<... ") {
        let (name, rest) = rest.split_once(" resumed>")?;
        return Some(Body::Resumed {
            name: name.to_string(),
            rest: rest.to_string(),
        });
    }
    parse_call(text)
}

/// A line split into the thread id of `-f`, the time with whether it is
/// a time of day (`-tt`), and the rest.
fn split_line(line: &str) -> (Option<u32>, Option<(u64, bool)>, &str) {
    let mut rest = line;
    let mut tid = None;
    if let Some((first, after)) = rest.split_once(' ')
        && !first.is_empty()
        && first.bytes().all(|byte| byte.is_ascii_digit())
        && let Ok(id) = first.parse()
    {
        tid = Some(id);
        rest = after.trim_start();
    }
    let mut time = None;
    if let Some((first, after)) = rest.split_once(' ')
        && let Some(micros) = time_us(first)
    {
        time = Some((micros, first.contains(':')));
        rest = after;
    }
    (tid, time, rest)
}

/// Where the stack lines that follow go.
#[derive(Clone, Copy)]
enum Attach {
    /// To the event at this index.
    Event(usize),
    /// To an event left out at the limit: they are left out with it.
    Dropped,
    /// Nowhere: no call came before them.
    Nothing,
}

/// The calls of one thread that are waiting for their second half.
struct Pending {
    name: String,
    arguments: String,
    time_us: Option<u64>,
    /// Where it stands in the order: the time of the last timed line
    /// before it in its file, when the call has no time of its own.
    order_at: OrderAt,
    tid: u32,
}

/// What an event is ordered by besides its own time: the time of the
/// last timed line before it in its log, the log it is in, and how many
/// times of day went back across midnight in that log before it.
#[derive(Debug, Clone, Copy)]
struct OrderAt {
    time: u64,
    log: u32,
    days: u32,
}

/// What the order of events needs to know of one log.
#[derive(Debug, Clone, Copy, Default)]
struct LogDays {
    /// The times of the log are times of day.
    of_day: bool,
    /// Times of day that went back across midnight in it.
    wraps: u32,
}

/// What an event is ordered by: see [`OrderAt`], and the place in the
/// order of reading for equal times.
#[derive(Debug, Clone, Copy)]
struct OrderKey {
    at: OrderAt,
    /// The event's own time, when it has one.
    own: Option<u64>,
    sequence: u64,
}

/// A day in microseconds.
const DAY_US: u64 = 86_400 * 1_000_000;

/// The first half of an `execve` of a thread that is not the leader
/// (`<pid changed to LEADER ...>`), kept until the second half in the
/// file of the leader has been read.
struct ExecHalf {
    arguments: String,
    time_us: Option<u64>,
    order_at: OrderAt,
    /// Place in the order of reading, for the halves left at the end.
    read_at: u64,
    thread: u32,
    name: String,
}

/// A second half that was read, waiting for the arguments of its first
/// half: the event that holds it, and the leader, thread and call it is
/// the half of.
struct ExecClaim {
    event: usize,
    key: (u32, u32, String),
}

/// Reads the logs of one trace.
pub struct StraceReader {
    limits: ParseLimits,
    log: StraceLog,
    /// For every event read and kept, what it is ordered by.
    order: Vec<OrderKey>,
    /// Every log read, in order of reading.
    logs: Vec<LogDays>,
    next_sequence: u64,
    /// Time of the last timed line read in the log being read.
    file_time: u64,
    /// Times of day that went back across midnight so far in the log
    /// being read.
    file_days: u32,
    /// First halves of `execve` by (leader, thread, name), oldest first.
    exec_halves:
        std::collections::HashMap<(u32, u32, String), std::collections::VecDeque<ExecHalf>>,
    exec_halves_held: usize,
    next_half: u64,
    exec_claims: Vec<ExecClaim>,
    /// The paths of modules in stack lines, each held once: a path can
    /// be as long as a line, and every frame of a module names it.
    modules: std::collections::HashSet<std::sync::Arc<str>>,
}

/// Calls that change memory or start a program. A line that names one
/// and is not understood leaves the replay, and so the alarms, incomplete.
const MEMORY_CALLS: &[&str] = &[
    "mmap(",
    "mmap2(",
    "mprotect(",
    "pkey_mprotect(",
    "munmap(",
    "mremap(",
    "brk(",
    "execve(",
    "execveat(",
    "clone(",
    "clone3(",
    "fork(",
    "vfork(",
    "shmat(",
    "remap_file_pages(",
];

impl StraceReader {
    pub fn new(limits: ParseLimits) -> Self {
        Self {
            limits,
            log: StraceLog {
                module_limit: limits.modules as u64,
                ..StraceLog::default()
            },
            order: Vec::new(),
            logs: Vec::new(),
            next_sequence: 0,
            file_time: 0,
            file_days: 0,
            exec_halves: std::collections::HashMap::new(),
            exec_halves_held: 0,
            next_half: 0,
            exec_claims: Vec::new(),
            modules: std::collections::HashSet::new(),
        }
    }

    fn unknown(&mut self, line: &str) {
        self.log.unknown_lines += 1;
        let text = split_line(line).2;
        if MEMORY_CALLS.iter().any(|name| text.starts_with(name)) {
            self.log.unknown_memory_lines += 1;
        }
        if self.log.unknown_examples.len() < EXAMPLES {
            self.log.unknown_examples.push(example(line));
        }
    }

    /// Count `logs` logs of threads that were not read.
    pub fn logs_left_out(&mut self, logs: u64) {
        self.log.dropped_logs = self.log.dropped_logs.saturating_add(logs);
    }

    /// Bytes of log read so far, in all the logs.
    pub fn bytes_read(&self) -> u64 {
        self.log.bytes
    }

    /// Say that reading stopped at the limit on bytes of log, and how
    /// many logs and bytes of them were not read.
    pub fn reading_stopped(&mut self, unread_logs: u64, unread_bytes: u64) {
        self.log.unread_logs = self.log.unread_logs.saturating_add(unread_logs);
        self.log.unread_bytes = self.log.unread_bytes.saturating_add(unread_bytes);
    }

    /// Where a line read now stands in the order.
    fn order_at(&self) -> OrderAt {
        OrderAt {
            time: self.file_time,
            log: u32::try_from(self.logs.len().saturating_sub(1)).unwrap_or(u32::MAX),
            days: self.file_days,
        }
    }

    /// Keep an event, unless the limit on events is reached. `at` stands
    /// for its time when it has none.
    fn push(&mut self, event: TraceEvent, at: OrderAt) -> bool {
        if self.log.events.len() >= self.limits.events {
            self.log.dropped_events += 1;
            return false;
        }
        let own = event.time_us;
        self.log.events.push(event);
        self.order.push(OrderKey {
            at,
            own,
            sequence: self.next_sequence,
        });
        self.next_sequence += 1;
        true
    }

    /// Read the log of one thread, or of one process traced without
    /// `-f`. `tid` is the thread the file is for (from `PREFIX.TID`);
    /// lines that carry a thread id of their own must all carry the
    /// same one.
    ///
    /// Reading stops once `limits.text_bytes` bytes have been read in
    /// all (what the stop leaves is not read, and not counted as
    /// dropped); the answer is true when the stop left part of this log
    /// unread, and the logs after it should not be opened.
    pub fn read_thread_log(
        &mut self,
        tid: Option<u32>,
        mut reader: impl BufRead,
    ) -> Result<bool, StraceError> {
        let mut file_tid = tid;
        let mut pending: Option<Pending> = None;
        // The event the next stack lines belong to: the last call of
        // this file.
        let mut last_call = Attach::Nothing;
        // The thread whose `execve` took over this one, after the line
        // that says so and until the line that ends the call.
        let mut superseded_by: Option<u32> = None;
        let mut stopped = false;
        // Whether this file has times of day, counted once in the log.
        let mut file_of_day = false;
        let mut buffer = Vec::new();
        self.file_time = 0;
        self.file_days = 0;
        self.logs.push(LogDays::default());
        // Whether the last line that told something was the first half
        // of an `execve` that took over the id of another thread.
        let mut ends_in_exec = false;
        loop {
            if self.log.bytes >= self.limits.text_bytes {
                // A log that ends here was read whole.
                if !reader.fill_buf()?.is_empty() {
                    self.log.text_limit_reached = Some(self.limits.text_bytes);
                    stopped = true;
                }
                break;
            }
            buffer.clear();
            let read = std::io::Read::take(
                &mut reader as &mut dyn BufRead,
                self.limits.line_bytes as u64 + 1,
            )
            .read_until(b'\n', &mut buffer)?;
            if read == 0 {
                break;
            }
            self.log.bytes = self.log.bytes.saturating_add(read as u64);
            if buffer.last() != Some(&b'\n') && buffer.len() > self.limits.line_bytes {
                // Too long: skip to the end of the line, or to the limit
                // on bytes read, whichever comes first.
                self.log.long_lines += 1;
                loop {
                    let room = self.limits.text_bytes.saturating_sub(self.log.bytes);
                    if room == 0 {
                        break;
                    }
                    let available = reader.fill_buf()?;
                    if available.is_empty() {
                        break;
                    }
                    let window = available
                        .get(..usize::try_from(room).unwrap_or(usize::MAX))
                        .unwrap_or(available);
                    let (used, line_ended) = match window.iter().position(|byte| *byte == b'\n') {
                        Some(at) => (at + 1, true),
                        None => (window.len(), false),
                    };
                    reader.consume(used);
                    self.log.bytes = self.log.bytes.saturating_add(used as u64);
                    if line_ended {
                        break;
                    }
                }
                last_call = Attach::Nothing;
                continue;
            }
            let Ok(line) = std::str::from_utf8(&buffer) else {
                self.log.undecodable_lines += 1;
                last_call = Attach::Nothing;
                continue;
            };
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                continue;
            }
            // A strace built with libdw ends the stack of a call with this
            // line when the next frame is in no module (the loader is
            // started by the kernel). It is no frame and no surprise.
            if line == " > no matching address range" {
                continue;
            }
            if line.starts_with(" > ") {
                match (parse_frame(line), last_call) {
                    (Some(mut frame), Attach::Event(index)) => {
                        let event = &mut self.log.events[index];
                        if event.frames.len() < self.limits.frames {
                            if let Some(module) = frame.module.take() {
                                match self.modules.get(&module) {
                                    Some(held) => frame.module = Some(held.clone()),
                                    None if self.modules.len() < self.limits.modules => {
                                        self.modules.insert(module.clone());
                                        frame.module = Some(module);
                                    }
                                    None => {
                                        // One file too many: the frame
                                        // stays, the path does not.
                                        self.log.frames_past_module_limit += 1;
                                        frame.unresolved = Some(FrameUnresolved {
                                            reason: "module_over_limit",
                                        });
                                    }
                                }
                            }
                            event.frames.push(frame);
                        } else {
                            event.frames_dropped += 1;
                            self.log.dropped_frames += 1;
                        }
                    }
                    // Counted with its event.
                    (Some(_), Attach::Dropped) => {}
                    (Some(_), Attach::Nothing) => self.log.orphan_frames += 1,
                    (None, _) => self.unknown(line),
                }
                continue;
            }

            let (line_tid, stamp, text) = split_line(line);
            let time = stamp.map(|(micros, _)| micros);
            if let Some(line_tid) = line_tid {
                match file_tid {
                    Some(known) if known != line_tid => {
                        return Err(StraceError::ThreadsMixed {
                            first: known,
                            second: line_tid,
                        });
                    }
                    _ => file_tid = Some(line_tid),
                }
            }
            if let Some((micros, of_day)) = stamp {
                if micros < self.file_time {
                    if of_day && self.file_time - micros > DAY_US / 2 {
                        // Midnight: the next day begins.
                        self.file_days = self.file_days.saturating_add(1);
                        if let Some(log) = self.logs.last_mut() {
                            log.wraps = self.file_days;
                        }
                    } else {
                        self.log.time_went_back += 1;
                    }
                }
                if of_day && !file_of_day {
                    file_of_day = true;
                    self.log.logs_of_day += 1;
                    if let Some(log) = self.logs.last_mut() {
                        log.of_day = true;
                    }
                }
                self.file_time = micros;
            }
            let order_at = self.order_at();
            let this_tid = file_tid.unwrap_or(0);
            let Some(body) = parse_body(text) else {
                self.unknown(line);
                last_call = Attach::Nothing;
                ends_in_exec = false;
                continue;
            };
            ends_in_exec = matches!(body, Body::PidChanged { .. });
            let kind = match body {
                Body::Event(kind) => kind,
                Body::Unfinished { name, arguments } => {
                    if let Some(previous) = pending.take() {
                        self.unfinished(previous);
                    }
                    pending = Some(Pending {
                        name,
                        arguments,
                        time_us: time,
                        order_at,
                        tid: this_tid,
                    });
                    last_call = Attach::Nothing;
                    continue;
                }
                Body::PidChanged {
                    name,
                    arguments,
                    leader,
                } => {
                    self.hold_exec_half(
                        leader,
                        ExecHalf {
                            arguments,
                            time_us: time,
                            order_at,
                            read_at: 0,
                            thread: this_tid,
                            name,
                        },
                    );
                    last_call = Attach::Nothing;
                    continue;
                }
                Body::Resumed { name, rest } => {
                    if let Some(started) = pending.take_if(|started| started.name == name) {
                        let whole = format!("{name}({}{rest}", started.arguments);
                        match parse_call(&whole) {
                            Some(Body::Event(kind)) => {
                                // The call is placed at the time it started.
                                let event = TraceEvent {
                                    tid: started.tid,
                                    time_us: started.time_us,
                                    ordered_us: None,
                                    kind,
                                    frames: Vec::new(),
                                    frames_dropped: 0,
                                };
                                last_call = self.attach(event, started.order_at);
                            }
                            _ => {
                                self.unknown(line);
                                last_call = Attach::Nothing;
                            }
                        }
                        continue;
                    }
                    // The second half of an `execve` of another thread: this
                    // file is the leader's, the call began in the file of
                    // the thread (`<pid changed to ...>`).
                    if (name == "execve" || name == "execveat")
                        && let Some(by) = superseded_by.take()
                        && let Some(Body::Event(kind)) = parse_call(&format!("{name}({rest}"))
                    {
                        let attach = self.attach(
                            TraceEvent {
                                tid: this_tid,
                                time_us: time,
                                ordered_us: None,
                                kind,
                                frames: Vec::new(),
                                frames_dropped: 0,
                            },
                            order_at,
                        );
                        if let Attach::Event(event) = attach {
                            self.exec_claims.push(ExecClaim {
                                event,
                                key: (this_tid, by, name),
                            });
                        }
                        last_call = attach;
                        continue;
                    }
                    self.unknown(line);
                    last_call = Attach::Nothing;
                    continue;
                }
            };
            if let EventKind::Superseded { by } = &kind {
                superseded_by = Some(*by);
            }
            let is_call = matches!(kind, EventKind::Call(_));
            let attach = self.attach(
                TraceEvent {
                    tid: this_tid,
                    time_us: time,
                    ordered_us: None,
                    kind,
                    frames: Vec::new(),
                    frames_dropped: 0,
                },
                order_at,
            );
            // strace prints the stack of `exit` and `exit_group` after
            // the line that says the thread ended: the stack stays with
            // the last call.
            if is_call {
                last_call = attach;
            }
        }
        if let Some(previous) = pending.take() {
            self.unfinished(previous);
        }
        if ends_in_exec && let Some(tid) = file_tid {
            self.log.exec_ended.insert(tid);
        }
        Ok(stopped)
    }

    fn attach(&mut self, event: TraceEvent, order_at: OrderAt) -> Attach {
        if self.push(event, order_at) {
            Attach::Event(self.log.events.len() - 1)
        } else {
            Attach::Dropped
        }
    }

    fn unfinished(&mut self, pending: Pending) {
        self.push(
            TraceEvent {
                tid: pending.tid,
                time_us: pending.time_us,
                ordered_us: None,
                kind: EventKind::Call(Call {
                    name: pending.name,
                    arguments: pending.arguments,
                    result: CallResult::Unfinished,
                    duration_us: None,
                }),
                frames: Vec::new(),
                frames_dropped: 0,
            },
            pending.order_at,
        );
    }

    /// Keep the first half of an `execve` that is the leader's second
    /// half's to claim, as many as events may be kept.
    fn hold_exec_half(&mut self, leader: u32, mut half: ExecHalf) {
        if self.exec_halves_held >= self.limits.events {
            self.log.dropped_events += 1;
            return;
        }
        half.read_at = self.next_half;
        self.next_half += 1;
        self.exec_halves_held += 1;
        self.exec_halves
            .entry((leader, half.thread, half.name.clone()))
            .or_default()
            .push_back(half);
    }

    /// The time each event is ordered by, in the order of reading. For
    /// a log with times of day that went back across midnight, a day
    /// is added to the times after each step back. A log of times of
    /// day that has no such step is on a day of the logs that do: when
    /// they all pass midnight once, its times before the gap in which
    /// no event is (the middle of the day, after midnight and before
    /// the start) are of the next day. That is known when the trace
    /// shows such a gap; where it does not the log keeps its day.
    fn ordered_times(&mut self) -> Vec<u64> {
        let passes = self.logs.iter().filter(|log| log.of_day && log.wraps > 0);
        let once = passes.clone().count() > 0 && passes.clone().all(|log| log.wraps == 1);
        // The last time of the day that is before the empty part of it.
        let early_end = if once {
            let mut times: Vec<u64> = self
                .order
                .iter()
                .filter(|key| {
                    self.logs
                        .get(key.at.log as usize)
                        .is_some_and(|log| log.of_day)
                })
                .map(|key| key.own.unwrap_or(key.at.time))
                .collect();
            times.sort_unstable();
            times.dedup();
            // The largest empty part between two times, and the one
            // across midnight, where the day ends and the next begins.
            let across = times
                .first()
                .zip(times.last())
                .map_or(0, |(first, last)| first + DAY_US - last);
            times
                .windows(2)
                .map(|pair| (pair[1] - pair[0], pair[0]))
                .max()
                .filter(|(gap, _)| *gap > across)
                .map(|(_, before)| before)
        } else {
            None
        };
        let times: Vec<u64> = self
            .order
            .iter()
            .map(|key| {
                let time = key.own.unwrap_or(key.at.time);
                let Some(log) = self.logs.get(key.at.log as usize).filter(|log| log.of_day) else {
                    return time;
                };
                let days = if log.wraps > 0 {
                    u64::from(key.at.days)
                } else {
                    u64::from(early_end.is_some_and(|end| time <= end))
                };
                time.saturating_add(days.saturating_mul(DAY_US))
            })
            .collect();
        // A log whose times go back once they are put on their days has
        // an order that the days did not give (a log with a line just
        // after midnight and a later one just before it, in a trace that
        // passes midnight in another log): not resolved.
        let mut last = vec![0u64; self.logs.len()];
        let mut back = false;
        for (key, time) in self.order.iter().zip(&times) {
            if self
                .logs
                .get(key.at.log as usize)
                .is_some_and(|log| log.of_day)
                && let Some(last) = last.get_mut(key.at.log as usize)
            {
                back |= *time < *last;
                *last = (*last).max(*time);
            }
        }
        self.log.midnight_resolved = early_end.is_some() && !back;
        times
    }

    /// The events of every log read, in order of time. Events without a
    /// time take the time of the last timed line before them in their
    /// log, and keep the order they were read in.
    pub fn finish(mut self) -> StraceLog {
        // The second halves of `execve` take the arguments of their
        // first halves.
        for claim in std::mem::take(&mut self.exec_claims) {
            let Some(half) = self
                .exec_halves
                .get_mut(&claim.key)
                .and_then(|halves| halves.pop_front())
            else {
                continue;
            };
            if let Some(event) = self.log.events.get_mut(claim.event)
                && let EventKind::Call(call) = &mut event.kind
                && call.arguments.is_empty()
            {
                call.arguments = half.arguments;
            }
        }
        // A first half that no second half claimed is a call of its
        // thread that did not finish.
        let mut left: Vec<ExecHalf> = std::mem::take(&mut self.exec_halves)
            .into_values()
            .flatten()
            .collect();
        left.sort_by_key(|half| half.read_at);
        for half in left {
            self.push(
                TraceEvent {
                    tid: half.thread,
                    time_us: half.time_us,
                    ordered_us: None,
                    kind: EventKind::Call(Call {
                        name: half.name,
                        arguments: half.arguments,
                        result: CallResult::Unfinished,
                        duration_us: None,
                    }),
                    frames: Vec::new(),
                    frames_dropped: 0,
                },
                half.order_at,
            );
        }
        let times = self.ordered_times();
        let mut order: Vec<usize> = (0..self.log.events.len()).collect();
        let events = &self.log.events;
        let keys = &self.order;
        order.sort_by_key(|index| (times[*index], events[*index].tid, keys[*index].sequence));
        let mut slots: Vec<Option<TraceEvent>> = std::mem::take(&mut self.log.events)
            .into_iter()
            .zip(&times)
            .map(|(mut event, time)| {
                event.ordered_us = event.time_us.map(|_| *time);
                Some(event)
            })
            .collect();
        self.log.events = order
            .into_iter()
            .filter_map(|index| slots[index].take())
            .collect();
        self.log
    }
}

/// Split the top-level arguments of a call: commas inside strings,
/// brackets and braces do not split.
pub fn split_top_level(arguments: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut in_string = false;
    // Bytes before this index are inside a decoration.
    let mut inside_until = 0;
    let mut escaped = false;
    let mut start = 0;
    let bytes = arguments.as_bytes();
    for (index, &byte) in bytes.iter().enumerate() {
        if index < inside_until {
            continue;
        }
        if in_string {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'<' => match decoration_at(bytes, index) {
                Decoration::NotOne => {}
                Decoration::Ends(end) => inside_until = end + 1,
                // As far as the text goes, as before.
                Decoration::Unclosed => inside_until = bytes.len(),
            },
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                parts.push(arguments[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
    }
    let last = arguments[start..].trim();
    if !last.is_empty() || !parts.is_empty() {
        parts.push(last);
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_with_a_demangled_symbol_and_parentheses_in_the_path() {
        let frame =
            parse_frame(" > /tmp/cx(1)(ns::Box<int>::open_it(int)+0x14) [0x11c2]").expect("frame");
        assert_eq!(frame.module.as_deref(), Some("/tmp/cx(1)"));
        assert_eq!(frame.symbol.as_deref(), Some("ns::Box<int>::open_it(int)"));
        assert_eq!(frame.symbol_offset, Some(0x14));
        assert_eq!(frame.value, 0x11c2);
    }

    #[test]
    fn frames_without_a_symbol_and_without_a_file() {
        let frame = parse_frame(" > /tmp/flip64k() [0x971]").expect("frame");
        assert_eq!(frame.module.as_deref(), Some("/tmp/flip64k"));
        assert_eq!(frame.symbol, None);
        assert_eq!(frame.value, 0x971);

        let frame = parse_frame(" > unexpected_backtracing_error [0x7f83c42f2007]").expect("frame");
        assert_eq!(frame.module, None);
        assert_eq!(frame.value, 0x7f83_c42f_2007);

        let frame = parse_frame(" > /memfd:stage2 (deleted)() [0x7]").expect("frame");
        assert_eq!(frame.module.as_deref(), Some("/memfd:stage2"));
        assert!(frame.deleted);
    }

    #[test]
    fn results_and_descriptors() {
        let (result, duration) = parse_result(" 3</memfd:stage2>(deleted) <0.000040>");
        assert_eq!(duration, Some(40));
        assert_eq!(
            result,
            CallResult::Value {
                value: Some(3),
                text: "3</memfd:stage2>(deleted)".to_string(),
                descriptor: Some("/memfd:stage2".to_string()),
                deleted: true,
            }
        );
        let (result, _) = parse_result(" -1 ECONNREFUSED (Connection refused) <0.000053>");
        assert_eq!(
            result,
            CallResult::Error {
                errno: "ECONNREFUSED".to_string(),
                message: Some("Connection refused".to_string())
            }
        );
        assert_eq!(parse_result(" ?").0, CallResult::NoReturn);
    }

    #[test]
    fn arguments_split_outside_strings_and_brackets() {
        assert_eq!(
            split_top_level(r#"AT_FDCWD</tmp>, "/a, \"b\")", O_RDONLY"#),
            vec!["AT_FDCWD</tmp>", r#""/a, \"b\")""#, "O_RDONLY"]
        );
        assert_eq!(
            split_top_level("{flags=A|B, x=[1, 2]}, 88"),
            vec!["{flags=A|B, x=[1, 2]}", "88"]
        );
        assert!(split_top_level("").is_empty());
    }
}
