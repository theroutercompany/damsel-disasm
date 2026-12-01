//! A traced run in the terms of the static analysis: the memory changes
//! replayed per address space, the alarms they raise, and every stack
//! frame placed at a static address of its file.
//!
//! The events come from [`crate::strace`]. This module does not run
//! anything and reads no file itself: module files come through a
//! [`TraceFileLoader`].

use crate::report::{FunctionName, ModuleImage, ProjectUse, Unresolved};
use crate::strace::{EventKind, StraceLog};
use serde::{Serialize, Serializer};

fn hex<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&format_args!("{value:#x}"))
}

fn optional_hex<S: Serializer>(value: &Option<u64>, serializer: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(value) => serializer.collect_str(&format_args!("{value:#x}")),
        None => serializer.serialize_none(),
    }
}

/// Protection of a range of pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Protection {
    pub read: bool,
    pub write: bool,
    pub execute: bool,
}

impl Protection {
    /// As the kernel prints it in a memory map: `rwx`.
    pub fn text(self) -> String {
        format!(
            "{}{}{}",
            if self.read { 'r' } else { '-' },
            if self.write { 'w' } else { '-' },
            if self.execute { 'x' } else { '-' }
        )
    }
}

impl Serialize for Protection {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text())
    }
}

/// What stands behind a range of memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum MemoryBacking {
    Anonymous,
    /// The range `brk` grows.
    Heap,
    /// A file on disk, by the path `-yy` printed.
    File(String),
    /// A file that was deleted when it was mapped.
    DeletedFile(String),
    /// A `memfd_create` file: in memory only.
    Memfd(String),
    /// Mapped before the first traced call (the program, the loader,
    /// the stack) or by a call that was not traced.
    Unknown,
}

impl MemoryBacking {
    /// No file on disk stands behind it.
    pub fn without_file(&self) -> bool {
        matches!(self, Self::Anonymous | Self::Heap | Self::Memfd(_))
    }

    pub fn text(&self) -> String {
        match self {
            Self::Anonymous => "anonymous".to_string(),
            Self::Heap => "heap".to_string(),
            Self::File(path) => path.clone(),
            Self::DeletedFile(path) => format!("{path} (deleted)"),
            Self::Memfd(name) => format!("memfd:{name}"),
            Self::Unknown => "unknown".to_string(),
        }
    }
}

/// Why a change of memory deserves a look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AlarmKind {
    /// Pages that were writable since they were mapped are made
    /// executable: code written by the program itself is about to run.
    WritableToExecutable,
    /// Pages are mapped or set writable and executable at once.
    WritableAndExecutable,
    /// Memory with no file on disk behind it (anonymous, the heap, a
    /// memfd) is mapped or made executable.
    ExecutableWithoutFile,
}

/// A memory change that deserves a look.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Alarm {
    pub kinds: Vec<AlarmKind>,
    /// Index of the event in [`TraceReport::events`].
    pub event: usize,
    pub tid: u32,
    pub time_us: Option<u64>,
    #[serde(serialize_with = "hex")]
    pub start: u64,
    pub length: u64,
    pub protection: Protection,
    /// Protection of the pages before, where a traced call set it.
    pub before: Option<String>,
    pub backing: MemoryBacking,
    /// Event that mapped the pages, when it was traced.
    pub mapped_by: Option<usize>,
}

/// What a call did to memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryEffect {
    /// `map`, `protect`, `unmap`, `move`, `heap`.
    pub operation: &'static str,
    #[serde(serialize_with = "hex")]
    pub start: u64,
    pub length: u64,
    pub protection: Option<Protection>,
    pub backing: Option<MemoryBacking>,
}

/// Where a stack frame lies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FramePlace {
    /// File, as strace printed it.
    pub module: Option<String>,
    /// What strace named: `symbol+0xoffset`.
    pub tool_symbol: Option<String>,
    /// The number strace printed: a file offset, or the address itself
    /// for a frame with no file.
    #[serde(serialize_with = "hex")]
    pub value: u64,
    #[serde(serialize_with = "optional_hex")]
    pub static_address: Option<u64>,
    pub function: Option<FunctionName>,
    /// For a frame in memory with no file: the traced mapping that
    /// holds it.
    pub memory: Option<FrameMemory>,
    pub unresolved: Option<Unresolved>,
}

/// The traced mapping a frame with no file runs in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FrameMemory {
    #[serde(serialize_with = "hex")]
    pub start: u64,
    pub protection: Protection,
    pub backing: MemoryBacking,
    pub were_writable: bool,
    /// Event that mapped it.
    pub mapped_by: Option<usize>,
}

/// One event of the report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventReport {
    pub tid: u32,
    pub time_us: Option<u64>,
    #[serde(flatten)]
    pub kind: EventKind,
    pub frames: Vec<FramePlace>,
    pub frames_dropped: u32,
    /// Index in `frames` of the frame that stands for the caller: the
    /// first one outside the file of the innermost frame (the system
    /// call wrapper), else the innermost; the innermost too when it is
    /// in memory with no file.
    pub caller: Option<usize>,
    pub memory: Option<MemoryEffect>,
}

/// A file a frame is in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TraceModule {
    pub path: String,
    /// `read`, `changed`, `deleted`, `unreadable`, `over_limit`,
    /// `not_an_image`, `mismatch`, `no_file`.
    pub state: &'static str,
    pub detail: Option<String>,
    pub build_id: Option<String>,
    pub symbols: usize,
    /// Frames in this file.
    pub frames: u64,
    pub project: Option<ProjectUse>,
}

/// A file a call opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileUse {
    pub path: String,
    pub opened: u64,
    pub failed: u64,
    /// First event that opened it.
    pub first_event: usize,
}

/// A network endpoint a call named.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EndpointUse {
    /// `connect`, `bind`, `sendto`, ...
    pub call: String,
    /// `127.0.0.1:9`, `[::1]:443`, `unix:/run/x.sock`.
    pub endpoint: String,
    pub count: u64,
    pub failed: u64,
    pub first_event: usize,
}

/// One thread of the trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThreadSummary {
    pub tid: u32,
    pub events: u64,
    /// `exited with N`, `killed by SIGNAL`, or `None` when the log does
    /// not say.
    pub end: Option<String>,
}

/// A traced run, placed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TraceReport {
    /// Time of the first event, in microseconds.
    pub started_us: Option<u64>,
    pub threads: Vec<ThreadSummary>,
    pub events: Vec<EventReport>,
    pub alarms: Vec<Alarm>,
    pub files: Vec<FileUse>,
    pub endpoints: Vec<EndpointUse>,
    pub modules: Vec<TraceModule>,
    pub unknown_lines: u64,
    pub unknown_examples: Vec<String>,
    /// What limits this report, in sentences for the user.
    pub notes: Vec<String>,
    /// The bytes of function names this report may hold: see
    /// `trace_name_budget`.
    #[serde(skip)]
    pub name_budget: u64,
}

/// What a loader found at the path of a module.
#[derive(Debug, Clone)]
pub struct TraceFile {
    /// `read`, `changed`, `deleted`, `unreadable`, `over_limit`,
    /// `not_an_image`.
    pub state: &'static str,
    pub detail: Option<String>,
    pub image: Option<ModuleImage>,
    /// When the file last changed, in microseconds since the epoch. A
    /// frame of a call made before then is not placed in it.
    pub changed_us: Option<u64>,
}

/// Opens the files that frames are in.
pub trait TraceFileLoader {
    /// The file at `path`, read when it is the file that was traced as
    /// far as can be told.
    fn load(&mut self, path: &str) -> TraceFile;
}

/// The bytes of function names the report of a log of `log_bytes` bytes
/// may hold.
pub fn trace_name_budget(log_bytes: u64) -> u64 {
    // Not written yet.
    let _ = log_bytes;
    0
}

/// The note of a report in which `count` frames are in a function whose
/// name was left out at the limit of `budget` bytes.
pub fn frame_names_left_out_note(count: usize, budget: u64) -> String {
    // Not written yet.
    let _ = (count, budget);
    String::new()
}

/// The static address of the byte at `offset` of the file of `image`.
pub fn static_address_of_offset(image: &ModuleImage, offset: u64) -> Result<u64, &'static str> {
    // Not written yet.
    let _ = (image, offset);
    Err("not_written")
}

/// Turn a parsed log into a report: memory replayed, alarms raised,
/// frames placed in their files, files and endpoints listed.
pub fn build_trace_report(log: StraceLog, loader: &mut dyn TraceFileLoader) -> TraceReport {
    // Not written yet: an empty report.
    let _ = (log, loader);
    TraceReport {
        started_us: None,
        threads: Vec::new(),
        events: Vec::new(),
        alarms: Vec::new(),
        files: Vec::new(),
        endpoints: Vec::new(),
        modules: Vec::new(),
        unknown_lines: 0,
        unknown_examples: Vec::new(),
        notes: Vec::new(),
        name_budget: 0,
    }
}
