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
    /// Bytes of log from which events and frames are kept, all the
    /// files of one trace together; what comes after is counted only.
    pub text_bytes: u64,
    /// Logs of threads read for one trace, lowest thread ids first.
    pub logs: usize,
}

impl Default for ParseLimits {
    fn default() -> Self {
        Self {
            line_bytes: 64 * 1024,
            events: 200_000,
            frames: 64,
            text_bytes: 256 << 20,
            logs: 1 << 16,
        }
    }
}

/// How many example lines of each kind of trouble are kept.
const EXAMPLES: usize = 8;
/// How much of an example line is kept.
const EXAMPLE_BYTES: usize = 200;

/// One frame of the stack strace printed for a call (`-k`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RawFrame {
    /// File the address is in, as strace printed it, `(deleted)` taken
    /// off. `None` when strace could not tell (`unexpected_backtracing_error`).
    pub module: Option<String>,
    /// The file was deleted when strace looked it up.
    pub deleted: bool,
    /// Symbol strace named, and the distance from it.
    pub symbol: Option<String>,
    pub symbol_offset: Option<u64>,
    /// The number in brackets: an offset in `module`'s file when there
    /// is a module, the address itself when there is none.
    pub value: u64,
}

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
    #[serde(flatten)]
    pub kind: EventKind,
    /// Innermost first.
    pub frames: Vec<RawFrame>,
    /// Frames past the limit.
    pub frames_dropped: u32,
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
    /// Bytes of log read, kept or not.
    pub bytes: u64,
    /// The limit on bytes of log from which events are kept, when the
    /// log was longer than it.
    pub text_limit_reached: Option<u64>,
    /// Logs of threads past the limit on logs for one trace; not read.
    pub dropped_logs: u64,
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
        let hours: u64 = parts.next()?.parse().ok()?;
        let minutes: u64 = parts.next()?.parse().ok()?;
        let seconds: u64 = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        hours * 3600 + minutes * 60 + seconds
    } else {
        if !whole.bytes().all(|byte| byte.is_ascii_digit()) || whole.is_empty() {
            return None;
        }
        whole.parse().ok()?
    };
    seconds.checked_mul(1_000_000)?.checked_add(micros)
}

/// Whether the byte at `index` ends a descriptor decoration of `-yy`
/// (`3</etc/hostname>`, `3<TCP:[1.2.3.4:5->6.7.8.9:10]>`). strace
/// writes a `>` of a path as `\76`, so the decoration ends at the first
/// `>` that is not the head of an arrow.
fn closes_decoration(bytes: &[u8], index: usize) -> bool {
    bytes[index] == b'>' && (index == 0 || bytes[index - 1] != b'-')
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
    let mut in_decoration = false;
    let mut escaped = false;
    let bytes = text.as_bytes();
    for (index, &byte) in bytes.iter().enumerate() {
        if in_decoration {
            in_decoration = !closes_decoration(bytes, index);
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
            b'<' => in_decoration = true,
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
fn parse_frame(line: &str) -> Option<RawFrame> {
    let body = line.strip_prefix(" > ")?;
    let open = body.rfind(" [")?;
    let value = number(body[open + 2..].strip_suffix(']')?)?;
    let head = &body[..open];
    if head == "unexpected_backtracing_error" {
        return Some(RawFrame {
            module: None,
            deleted: false,
            symbol: None,
            symbol_offset: None,
            value,
        });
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
                Some(offset) => (Some(part[..plus].to_string()), Some(offset)),
                None => (Some(part.to_string()), None),
            },
            None => (Some(part.to_string()), None),
        },
        None => (None, None),
    };
    Some(RawFrame {
        module: Some(path.to_string()),
        deleted,
        symbol,
        symbol_offset,
        value,
    })
}

/// A line that is not a stack frame, before the threads are known.
enum Body {
    Event(EventKind),
    Unfinished { name: String, arguments: String },
    Resumed { name: String, rest: String },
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

/// A line split into the thread id of `-f`, the time, and the rest.
fn split_line(line: &str) -> (Option<u32>, Option<u64>, &str) {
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
        time = Some(micros);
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
    tid: u32,
}

/// Reads the logs of one trace.
pub struct StraceReader {
    limits: ParseLimits,
    log: StraceLog,
    /// Events read so far, kept or not, for the order of equal times.
    sequence: Vec<u64>,
    next_sequence: u64,
}

impl StraceReader {
    pub fn new(limits: ParseLimits) -> Self {
        Self {
            limits,
            log: StraceLog::default(),
            sequence: Vec::new(),
            next_sequence: 0,
        }
    }

    fn unknown(&mut self, line: &str) {
        self.log.unknown_lines += 1;
        if self.log.unknown_examples.len() < EXAMPLES {
            self.log.unknown_examples.push(example(line));
        }
    }

    /// True once more log was read than events are kept from.
    fn past_text_limit(&mut self) -> bool {
        let past = self.log.bytes > self.limits.text_bytes;
        if past {
            self.log.text_limit_reached = Some(self.limits.text_bytes);
        }
        past
    }

    /// Count `logs` logs of threads that were not read.
    pub fn logs_left_out(&mut self, logs: u64) {
        self.log.dropped_logs = self.log.dropped_logs.saturating_add(logs);
    }

    fn push(&mut self, event: TraceEvent) -> bool {
        if self.log.events.len() >= self.limits.events || self.past_text_limit() {
            self.log.dropped_events += 1;
            return false;
        }
        self.log.events.push(event);
        self.sequence.push(self.next_sequence);
        self.next_sequence += 1;
        true
    }

    /// Read the log of one thread, or of one process traced without
    /// `-f`. `tid` is the thread the file is for (from `PREFIX.TID`);
    /// lines that carry a thread id of their own must all carry the
    /// same one.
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
        let mut buffer = Vec::new();
        loop {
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
                // Too long: skip to the end of the line.
                self.log.long_lines += 1;
                loop {
                    let available = reader.fill_buf()?;
                    if available.is_empty() {
                        break;
                    }
                    match available.iter().position(|byte| *byte == b'\n') {
                        Some(at) => {
                            reader.consume(at + 1);
                            break;
                        }
                        None => {
                            let all = available.len();
                            reader.consume(all);
                        }
                    }
                }
                last_call = Attach::Nothing;
                continue;
            }
            let Ok(line) = std::str::from_utf8(&buffer) else {
                self.log.undecodable_lines += 1;
                continue;
            };
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                continue;
            }
            if line.starts_with(" > ") {
                match (parse_frame(line), last_call) {
                    (Some(frame), Attach::Event(index)) => {
                        let past = self.past_text_limit();
                        let event = &mut self.log.events[index];
                        if event.frames.len() < self.limits.frames && !past {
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

            let (line_tid, time, text) = split_line(line);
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
            let this_tid = file_tid.unwrap_or(0);
            let Some(body) = parse_body(text) else {
                self.unknown(line);
                last_call = Attach::Nothing;
                continue;
            };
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
                        tid: this_tid,
                    });
                    last_call = Attach::Nothing;
                    continue;
                }
                Body::Resumed { name, rest } => {
                    let Some(started) = pending.take().filter(|started| started.name == name)
                    else {
                        self.unknown(line);
                        last_call = Attach::Nothing;
                        continue;
                    };
                    let whole = format!("{name}({}{rest}", started.arguments);
                    match parse_call(&whole) {
                        Some(Body::Event(kind)) => {
                            // The call is placed at the time it started.
                            let event = TraceEvent {
                                tid: started.tid,
                                time_us: started.time_us,
                                kind,
                                frames: Vec::new(),
                                frames_dropped: 0,
                            };
                            last_call = self.attach(event);
                        }
                        _ => {
                            self.unknown(line);
                            last_call = Attach::Nothing;
                        }
                    }
                    continue;
                }
            };
            let is_call = matches!(kind, EventKind::Call(_));
            let attach = self.attach(TraceEvent {
                tid: this_tid,
                time_us: time,
                kind,
                frames: Vec::new(),
                frames_dropped: 0,
            });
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
        Ok(false)
    }

    fn attach(&mut self, event: TraceEvent) -> Attach {
        if self.push(event) {
            Attach::Event(self.log.events.len() - 1)
        } else {
            Attach::Dropped
        }
    }

    fn unfinished(&mut self, pending: Pending) {
        self.push(TraceEvent {
            tid: pending.tid,
            time_us: pending.time_us,
            kind: EventKind::Call(Call {
                name: pending.name,
                arguments: pending.arguments,
                result: CallResult::Unfinished,
                duration_us: None,
            }),
            frames: Vec::new(),
            frames_dropped: 0,
        });
    }

    /// The events of every log read, in order of time. Events without a
    /// time keep the order they were read in, after the timed ones of
    /// the same thread that came before them.
    pub fn finish(mut self) -> StraceLog {
        let mut order: Vec<usize> = (0..self.log.events.len()).collect();
        let events = &self.log.events;
        let sequence = &self.sequence;
        order.sort_by_key(|index| {
            (
                events[*index].time_us.unwrap_or(0),
                events[*index].tid,
                sequence[*index],
            )
        });
        let mut slots: Vec<Option<TraceEvent>> = std::mem::take(&mut self.log.events)
            .into_iter()
            .map(Some)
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
    let mut in_decoration = false;
    let mut escaped = false;
    let mut start = 0;
    let bytes = arguments.as_bytes();
    for (index, &byte) in bytes.iter().enumerate() {
        if in_decoration {
            in_decoration = !closes_decoration(bytes, index);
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
            b'<' => in_decoration = true,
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
