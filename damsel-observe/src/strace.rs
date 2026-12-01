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

/// Reads the logs of one trace.
pub struct StraceReader {
    log: StraceLog,
}

impl StraceReader {
    pub fn new(limits: ParseLimits) -> Self {
        let _ = limits;
        Self {
            log: StraceLog::default(),
        }
    }

    /// Count `logs` logs of threads that were not read.
    pub fn logs_left_out(&mut self, logs: u64) {
        let _ = logs;
    }

    /// Read the log of one thread, or of one process traced without
    /// `-f`. `tid` is the thread the file is for (from `PREFIX.TID`);
    /// lines that carry a thread id of their own must all carry the
    /// same one.
    pub fn read_thread_log(
        &mut self,
        tid: Option<u32>,
        reader: impl BufRead,
    ) -> Result<(), StraceError> {
        // Not written yet: nothing is read.
        let _ = (tid, reader);
        Ok(())
    }

    /// The events of every log read, in order of time.
    pub fn finish(self) -> StraceLog {
        self.log
    }
}
