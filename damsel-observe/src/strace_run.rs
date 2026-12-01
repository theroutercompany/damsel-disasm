//! Running `strace`, and finding the logs it wrote.
//!
//! The run is `strace -ff -ttt -T -yy -k --seccomp-bpf -e trace=SET -o
//! PREFIX -- PROGRAM ARGS`:
//!
//! - `-ff -o PREFIX`: one file per thread (`PREFIX.TID`), so that every
//!   stack line belongs to the last call of its file. With one file for
//!   all threads strace writes stack lines without a thread id, and the
//!   stack of `exit_group` after the line that says the thread ended.
//! - `-ttt -T`: the time a call started, in microseconds since the
//!   epoch, and the time it took.
//! - `-yy`: descriptors with the path or endpoint behind them.
//! - `-k`: the stack of every traced call, when this strace was built
//!   with stack support (`strace -V` says `stack-trace=`).
//! - `--seccomp-bpf -e trace=SET`: the kernel stops the program only at
//!   the calls in SET, about 70 µs each with `-k` 0.4 ms; every other
//!   call runs at full speed (measured on strace 6.8, ADR-0004).

use crate::strace::{ParseLimits, StraceError, StraceLog, StraceReader};
use std::path::Path;

/// The classes of calls `--syscalls` takes, and the calls each one
/// stands for in strace's `-e trace=` syntax.
pub const SYSCALL_CLASSES: &[(&str, &str)] = &[
    ("memory", "%memory"),
    ("process", "%process,memfd_create"),
    ("files", "open,openat,openat2,creat,memfd_create"),
    (
        "network",
        "socket,connect,bind,listen,accept,accept4,sendto,sendmsg",
    ),
];

/// The classes traced when none are named.
pub const DEFAULT_CLASSES: &[&str] = &["memory", "process", "files", "network"];

/// Why a trace could not be made or read.
#[derive(Debug, thiserror::Error)]
pub enum TraceError {
    #[error("tracing a program is not supported on this platform")]
    UnsupportedPlatform,
    #[error("`{tool}` was not found on PATH; {hint}")]
    ToolMissing {
        tool: &'static str,
        hint: &'static str,
    },
    #[error("`{tool}` could not run: {message}")]
    ToolFailed { tool: &'static str, message: String },
    #[error("{0}")]
    BadSyscalls(String),
    #[error("no strace log at {path}: {detail}")]
    NoLogs { path: String, detail: String },
    #[error("{path}: {source}")]
    Log {
        path: String,
        #[source]
        source: StraceError,
    },
}

/// The `-e trace=` set for `classes`; `None` traces every call.
pub fn trace_set(classes: &[String]) -> Result<Option<String>, TraceError> {
    // Not written yet.
    let _ = classes;
    Ok(None)
}

/// Whether this strace prints stacks (`-k`), from `strace -V`.
pub fn strace_has_stacks(version_text: &str) -> bool {
    // Not written yet.
    let _ = version_text;
    false
}

/// Read the logs of a trace: one file of one process, or the files of
/// `strace -ff -o PREFIX` when `path` is that prefix.
pub fn read_logs(path: &Path, limits: ParseLimits) -> Result<StraceLog, TraceError> {
    // Not written yet: no file is opened.
    let _ = path;
    Ok(StraceReader::new(limits).finish())
}
