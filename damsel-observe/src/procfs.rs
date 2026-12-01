//! Parsers for the Linux `/proc` text formats. Pure functions over text,
//! so they build and test on every platform.

use crate::model::{MemoryRegion, ThreadActivity, ThreadState};

/// A line of kernel text that does not have the documented shape.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{file} line {line}: {reason}")]
pub struct ProcfsParseError {
    /// Which format: `maps`, `stat` or `syscall`.
    pub file: &'static str,
    /// 1-based line number.
    pub line: usize,
    pub reason: String,
}

/// The fields of `/proc/<pid>/task/<tid>/stat` this crate uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadStat {
    pub tid: u32,
    pub name: String,
    pub state: ThreadState,
    pub user_ticks: u64,
    pub system_ticks: u64,
    pub minor_faults: u64,
    pub major_faults: u64,
}

/// Context switch counts from `/proc/<pid>/task/<tid>/status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ContextSwitches {
    pub voluntary: Option<u64>,
    pub involuntary: Option<u64>,
}

/// Parse `/proc/<pid>/maps`.
pub fn parse_maps(text: &str) -> Result<Vec<MemoryRegion>, ProcfsParseError> {
    let _ = text;
    unimplemented!("parse_maps")
}

/// Parse `/proc/<pid>/task/<tid>/stat`.
pub fn parse_thread_stat(text: &str) -> Result<ThreadStat, ProcfsParseError> {
    let _ = text;
    unimplemented!("parse_thread_stat")
}

/// Read the context switch counts out of `/proc/<pid>/task/<tid>/status`.
/// A count the text does not hold stays `None`.
pub fn parse_context_switches(text: &str) -> ContextSwitches {
    let _ = text;
    unimplemented!("parse_context_switches")
}

/// Parse `/proc/<pid>/task/<tid>/syscall`.
pub fn parse_syscall(text: &str) -> Result<ThreadActivity, ProcfsParseError> {
    let _ = text;
    unimplemented!("parse_syscall")
}
