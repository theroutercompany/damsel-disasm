//! A traced run in the terms of the static analysis: the memory changes
//! replayed per address space, the alarms they raise, and every stack
//! frame placed at a static address of its file.
//!
//! The events come from [`crate::strace`]. This module does not run
//! anything and reads no file itself: module files come through a
//! [`TraceFileLoader`].

use crate::report::{FunctionName, ModuleImage, NameSource, ProjectUse, Unresolved};
use crate::strace::{
    Call, CallResult, EventKind, StraceLog, TraceEvent, split_top_level, unescape,
};
use serde::{Serialize, Serializer};
use std::collections::{BTreeMap, HashMap};

fn hex<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&format_args!("{value:#x}"))
}

fn optional_hex<S: Serializer>(value: &Option<u64>, serializer: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(value) => serializer.collect_str(&format_args!("{value:#x}")),
        None => serializer.serialize_none(),
    }
}

/// The page size protections are kept at. 4 KiB on x86_64 and on most
/// arm64 kernels; a 16 KiB or 64 KiB kernel rounds the same calls to
/// larger pages, which only widens ranges that are tracked here.
const PAGE: u64 = 4096;

/// Times at or past this many microseconds are dates (after September
/// 2001): `-ttt` times. Smaller ones are times of day (`-tt`) and
/// cannot be compared with when a file changed.
const EPOCH_TIMES: u64 = 1_000_000_000 * 1_000_000;

/// How many separate ranges one address space keeps before new ones are
/// left out. A process may map at most `vm.max_map_count` (65530 by
/// default) areas at once.
const MAX_RANGES: usize = 1 << 17;

/// Protection of a range of pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Protection {
    pub read: bool,
    pub write: bool,
    pub execute: bool,
}

impl Protection {
    /// `PROT_READ|PROT_WRITE`, `PROT_NONE`, or a number.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.starts_with(|character: char| character.is_ascii_digit())
            && let Some(bits) = number(text)
        {
            return Some(Self {
                read: bits & 1 != 0,
                write: bits & 2 != 0,
                execute: bits & 4 != 0,
            });
        }
        let mut protection = Self::default();
        for flag in text.split('|') {
            match flag.trim() {
                "PROT_NONE" => {}
                "PROT_READ" => protection.read = true,
                "PROT_WRITE" => protection.write = true,
                "PROT_EXEC" => protection.execute = true,
                // PROT_GROWSDOWN, PROT_SEM, PROT_BTI, PROT_MTE: not about
                // reading, writing or running.
                other if other.starts_with("PROT_") => {}
                _ => return None,
            }
        }
        Some(protection)
    }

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

/// A range of pages whose protection a traced call set.
#[derive(Debug, Clone)]
struct Range {
    end: u64,
    protection: Protection,
    backing: MemoryBacking,
    /// The pages were writable at some time since they were mapped.
    were_writable: bool,
    /// Event that mapped the range, when it was traced.
    mapped_by: Option<usize>,
}

/// The pages of one address space, as far as the traced calls tell.
#[derive(Debug, Clone, Default)]
struct Space {
    ranges: BTreeMap<u64, Range>,
    /// Start of the heap, from the first `brk(NULL)`.
    heap_start: Option<u64>,
    heap_end: Option<u64>,
    /// Ranges left out at the limit.
    dropped: u64,
}

impl Space {
    /// Cut the ranges so that none crosses `at`.
    fn split_at(&mut self, at: u64) {
        let Some((&start, range)) = self.ranges.range(..at).next_back() else {
            return;
        };
        if range.end > at {
            // The upper part keeps the end; the lower part ends at `at`.
            let upper = range.clone();
            self.ranges.get_mut(&start).expect("range").end = at;
            self.ranges.insert(at, upper);
        }
    }

    /// The ranges inside `[start, end)`, cut at its edges.
    fn cut(&mut self, start: u64, end: u64) -> Vec<u64> {
        self.split_at(start);
        self.split_at(end);
        self.ranges
            .range(start..end)
            .map(|(start, _)| *start)
            .collect()
    }

    fn unmap(&mut self, start: u64, end: u64) {
        for key in self.cut(start, end) {
            self.ranges.remove(&key);
        }
    }

    fn map(&mut self, start: u64, end: u64, range: Range) {
        self.unmap(start, end);
        if self.ranges.len() >= MAX_RANGES {
            self.dropped += 1;
            return;
        }
        self.ranges.insert(start, Range { end, ..range });
    }

    fn find(&self, address: u64) -> Option<(u64, &Range)> {
        let (start, range) = self.ranges.range(..=address).next_back()?;
        (address < range.end).then_some((*start, range))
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

/// The bytes of function names the report of a log of `log_bytes` bytes
/// may hold. Each frame placed in a function holds a copy of its name,
/// and a file can give a function a name as long as the file, while the
/// line of the frame in the log is short. So the names are held to the
/// size of the log, or to what one snapshot may hold where that is
/// more: a report then stays within a small multiple of what was read.
pub fn trace_name_budget(log_bytes: u64) -> u64 {
    log_bytes.max(crate::FUNCTION_NAME_BUDGET)
}

/// The note of a report in which `count` frames are in a function whose
/// name was left out at the limit of `budget` bytes.
pub fn frame_names_left_out_note(count: usize, budget: u64) -> String {
    format!(
        "{count} function {} left out: the names of one trace are limited to {} MiB in all (the size of the log, and 64 MiB at least); {} the function's address",
        if count == 1 { "name" } else { "names" },
        budget >> 20,
        if count == 1 {
            "that frame shows"
        } else {
            "those frames show"
        },
    )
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

/// A number as strace prints an address or a length.
fn number(text: &str) -> Option<u64> {
    let text = text.trim();
    if text == "NULL" {
        return Some(0);
    }
    match text.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

fn round_up(value: u64) -> Option<u64> {
    value.checked_add(PAGE - 1).map(|value| value & !(PAGE - 1))
}

/// `[start, end)` of `length` bytes at `start`, in whole pages.
fn pages(start: u64, length: u64) -> Option<(u64, u64)> {
    let first = start & !(PAGE - 1);
    let end = round_up(start.checked_add(length)?)?;
    (end > first).then_some((first, end))
}

/// The descriptor argument of `mmap` as `-yy` printed it:
/// `3</usr/lib/libc.so.6>`, `3</memfd:stage2>(deleted)`, `-1`.
fn descriptor_backing(argument: &str) -> Option<MemoryBacking> {
    let open = argument.find('<')?;
    let close = argument.rfind('>')?;
    if close <= open {
        return None;
    }
    let path = unescape(&argument[open + 1..close]);
    let deleted = argument[close + 1..].trim_start().starts_with("(deleted)");
    Some(if let Some(name) = path.strip_prefix("/memfd:") {
        MemoryBacking::Memfd(name.to_string())
    } else if deleted {
        MemoryBacking::DeletedFile(path)
    } else {
        MemoryBacking::File(path)
    })
}

fn returned(call: &Call) -> Option<u64> {
    match &call.result {
        CallResult::Value { value, .. } => *value,
        _ => None,
    }
}

/// The flags of a `clone` or `clone3`: `flags=CLONE_VM|...`.
fn clone_flags(arguments: &str) -> Option<String> {
    let at = arguments.find("flags=")?;
    let rest = &arguments[at + "flags=".len()..];
    let end = rest.find([',', '}', ')']).unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

/// The replay of the memory changes over all threads.
struct Replay {
    spaces: Vec<Space>,
    space_of: HashMap<u32, usize>,
}

impl Replay {
    fn space(&mut self, tid: u32) -> usize {
        if let Some(space) = self.space_of.get(&tid) {
            return *space;
        }
        self.spaces.push(Space::default());
        let space = self.spaces.len() - 1;
        self.space_of.insert(tid, space);
        space
    }

    /// A new thread or process: `clone`, `clone3`, `fork`, `vfork`.
    fn created(&mut self, parent: u32, call: &Call) {
        let Some(child) = returned(call).filter(|child| *child > 0 && *child <= u32::MAX as u64)
        else {
            return;
        };
        let child = child as u32;
        let shares = match call.name.as_str() {
            "vfork" => true,
            "fork" => false,
            _ => clone_flags(&call.arguments)
                .is_some_and(|flags| flags.split('|').any(|flag| flag.trim() == "CLONE_VM")),
        };
        let parent_space = self.space(parent);
        let space = if shares {
            parent_space
        } else {
            let copy = self.spaces[parent_space].clone();
            self.spaces.push(copy);
            self.spaces.len() - 1
        };
        self.space_of.insert(child, space);
    }

    /// The memory effect of `call` and the alarms it raises.
    fn apply(
        &mut self,
        index: usize,
        event: &TraceEvent,
        call: &Call,
        alarms: &mut Vec<Alarm>,
    ) -> Option<MemoryEffect> {
        let arguments = split_top_level(&call.arguments);
        let succeeded = matches!(call.result, CallResult::Value { .. });
        match call.name.as_str() {
            "execve" | "execveat" if succeeded => {
                // A new program: a new address space with nothing known.
                self.spaces.push(Space::default());
                let space = self.spaces.len() - 1;
                self.space_of.insert(event.tid, space);
                None
            }
            "clone" | "clone3" | "fork" | "vfork" => {
                if succeeded {
                    self.created(event.tid, call);
                }
                None
            }
            "mmap" | "mmap2" if succeeded => {
                let start = returned(call)?;
                let length = number(arguments.get(1)?)?;
                let protection = Protection::parse(arguments.get(2)?)?;
                let flags = arguments.get(3)?;
                let backing = if flags.contains("MAP_ANONYMOUS") {
                    MemoryBacking::Anonymous
                } else {
                    arguments
                        .get(4)
                        .and_then(|argument| descriptor_backing(argument))
                        .unwrap_or(MemoryBacking::Unknown)
                };
                let (first, end) = pages(start, length)?;
                let space = self.space(event.tid);
                let mut kinds = Vec::new();
                if protection.execute && protection.write {
                    kinds.push(AlarmKind::WritableAndExecutable);
                }
                if protection.execute && backing.without_file() {
                    kinds.push(AlarmKind::ExecutableWithoutFile);
                }
                if !kinds.is_empty() {
                    alarms.push(Alarm {
                        kinds,
                        event: index,
                        tid: event.tid,
                        time_us: event.time_us,
                        start: first,
                        length: end - first,
                        protection,
                        before: None,
                        backing: backing.clone(),
                        mapped_by: Some(index),
                    });
                }
                self.spaces[space].map(
                    first,
                    end,
                    Range {
                        end,
                        protection,
                        backing: backing.clone(),
                        were_writable: protection.write,
                        mapped_by: Some(index),
                    },
                );
                Some(MemoryEffect {
                    operation: "map",
                    start: first,
                    length: end - first,
                    protection: Some(protection),
                    backing: Some(backing),
                })
            }
            "mprotect" | "pkey_mprotect" if succeeded => {
                let start = number(arguments.first()?)?;
                let length = number(arguments.get(1)?)?;
                let protection = Protection::parse(arguments.get(2)?)?;
                let (first, end) = pages(start, length)?;
                let space_index = self.space(event.tid);
                let space = &mut self.spaces[space_index];
                let keys = space.cut(first, end);

                let mut kinds = Vec::new();
                let mut before = Vec::new();
                let mut backing = None;
                let mut mapped_by = None;
                if protection.execute && protection.write {
                    kinds.push(AlarmKind::WritableAndExecutable);
                }
                for key in &keys {
                    let range = &space.ranges[key];
                    let text = range.protection.text();
                    if !before.contains(&text) {
                        before.push(text);
                    }
                    if protection.execute
                        && !range.protection.execute
                        && range.were_writable
                        && !kinds.contains(&AlarmKind::WritableToExecutable)
                    {
                        kinds.push(AlarmKind::WritableToExecutable);
                    }
                    if protection.execute
                        && range.backing.without_file()
                        && !kinds.contains(&AlarmKind::ExecutableWithoutFile)
                    {
                        kinds.push(AlarmKind::ExecutableWithoutFile);
                    }
                    backing.get_or_insert_with(|| range.backing.clone());
                    if mapped_by.is_none() {
                        mapped_by = range.mapped_by;
                    }
                }
                // Pages no traced call mapped: known from now on, with
                // what they held before unknown.
                let mut cursor = first;
                let mut gaps = Vec::new();
                for key in &keys {
                    if *key > cursor {
                        gaps.push((cursor, *key));
                    }
                    cursor = space.ranges[key].end;
                }
                if cursor < end {
                    gaps.push((cursor, end));
                }
                for key in &keys {
                    let range = space.ranges.get_mut(key).expect("range");
                    range.protection = protection;
                    range.were_writable |= protection.write;
                }
                for (gap_start, gap_end) in gaps {
                    let backing = match (space.heap_start, space.heap_end) {
                        (Some(heap_start), Some(heap_end))
                            if gap_start >= heap_start && gap_end <= heap_end =>
                        {
                            MemoryBacking::Heap
                        }
                        _ => MemoryBacking::Unknown,
                    };
                    if protection.execute
                        && backing.without_file()
                        && !kinds.contains(&AlarmKind::ExecutableWithoutFile)
                    {
                        kinds.push(AlarmKind::ExecutableWithoutFile);
                    }
                    space.map(
                        gap_start,
                        gap_end,
                        Range {
                            end: gap_end,
                            protection,
                            backing,
                            were_writable: protection.write,
                            mapped_by: None,
                        },
                    );
                }
                if !kinds.is_empty() {
                    alarms.push(Alarm {
                        kinds,
                        event: index,
                        tid: event.tid,
                        time_us: event.time_us,
                        start: first,
                        length: end - first,
                        protection,
                        before: (!before.is_empty()).then(|| before.join(",")),
                        backing: backing.clone().unwrap_or(MemoryBacking::Unknown),
                        mapped_by,
                    });
                }
                Some(MemoryEffect {
                    operation: "protect",
                    start: first,
                    length: end - first,
                    protection: Some(protection),
                    backing,
                })
            }
            "munmap" if succeeded => {
                let start = number(arguments.first()?)?;
                let length = number(arguments.get(1)?)?;
                let (first, end) = pages(start, length)?;
                let space = self.space(event.tid);
                self.spaces[space].unmap(first, end);
                Some(MemoryEffect {
                    operation: "unmap",
                    start: first,
                    length: end - first,
                    protection: None,
                    backing: None,
                })
            }
            "mremap" if succeeded => {
                let old = number(arguments.first()?)?;
                let old_length = number(arguments.get(1)?)?;
                let new_length = number(arguments.get(2)?)?;
                let new = returned(call)?;
                let (old_first, old_end) = pages(old, old_length.max(1))?;
                let (new_first, new_end) = pages(new, new_length)?;
                let space_index = self.space(event.tid);
                let space = &mut self.spaces[space_index];
                let moved = space.find(old_first).map(|(_, range)| range.clone());
                space.unmap(old_first, old_end);
                if let Some(range) = moved {
                    space.map(
                        new_first,
                        new_end,
                        Range {
                            end: new_end,
                            ..range
                        },
                    );
                } else {
                    space.unmap(new_first, new_end);
                }
                Some(MemoryEffect {
                    operation: "move",
                    start: new_first,
                    length: new_end - new_first,
                    protection: None,
                    backing: None,
                })
            }
            "brk" if succeeded => {
                let now = returned(call)?;
                let space_index = self.space(event.tid);
                let space = &mut self.spaces[space_index];
                let heap_start = *space.heap_start.get_or_insert(now);
                let old_end = space.heap_end.unwrap_or(heap_start);
                space.heap_end = Some(now);
                if now > old_end {
                    let (first, end) = pages(old_end, now - old_end)?;
                    let protection = Protection {
                        read: true,
                        write: true,
                        execute: false,
                    };
                    space.map(
                        first,
                        end,
                        Range {
                            end,
                            protection,
                            backing: MemoryBacking::Heap,
                            were_writable: true,
                            mapped_by: Some(index),
                        },
                    );
                    return Some(MemoryEffect {
                        operation: "heap",
                        start: first,
                        length: end - first,
                        protection: Some(protection),
                        backing: Some(MemoryBacking::Heap),
                    });
                }
                let (kept_end, old_page_end) = (round_up(now)?, round_up(old_end)?);
                if kept_end < old_page_end {
                    space.unmap(kept_end, old_page_end);
                }
                None
            }
            _ => None,
        }
    }

    /// The traced mapping that holds `address` in the space of `tid`.
    fn memory_at(&self, tid: u32, address: u64) -> Option<FrameMemory> {
        let space = self.space_of.get(&tid)?;
        let (start, range) = self.spaces[*space].find(address)?;
        Some(FrameMemory {
            start,
            protection: range.protection,
            backing: range.backing.clone(),
            were_writable: range.were_writable,
            mapped_by: range.mapped_by,
        })
    }
}

/// A file offset to the static address of the byte there, through the
/// `PT_LOAD` table. `None` when no segment, or more than one, holds the
/// offset in the file.
pub fn static_address_of_offset(image: &ModuleImage, offset: u64) -> Result<u64, &'static str> {
    let mut holders = image.layout.segments.iter().filter(|segment| {
        offset >= segment.file_offset && offset - segment.file_offset < segment.file_size
    });
    let first = holders.next().ok_or("outside_segments")?;
    if holders.next().is_some() {
        return Err("ambiguous_offset");
    }
    first
        .address
        .checked_add(offset - first.file_offset)
        .ok_or("outside_segments")
}

/// A module's file while frames are placed in it.
struct Loaded {
    file: TraceFile,
    frames: u64,
    /// Frames of calls made before the file last changed.
    changed_frames: u64,
    /// Frames whose strace name disagrees with the file.
    disagreements: u64,
    agreements: u64,
    first_disagreement: Option<String>,
}

fn unresolved(reason: &'static str, detail: String) -> Unresolved {
    Unresolved { reason, detail }
}

/// Turn a parsed log into a report: memory replayed, alarms raised,
/// frames placed in their files, files and endpoints listed.
pub fn build_trace_report(log: StraceLog, loader: &mut dyn TraceFileLoader) -> TraceReport {
    let StraceLog {
        events,
        unknown_lines,
        unknown_examples,
        orphan_frames,
        long_lines,
        dropped_events,
        dropped_frames,
        undecodable_lines,
        bytes,
        text_limit_reached,
        dropped_logs,
        unread_logs: _unread_logs,
        unread_bytes: _unread_bytes,
        unknown_memory_lines: _unknown_memory_lines,
    } = log;
    let name_budget = trace_name_budget(bytes);
    let mut names_left = name_budget;
    let mut names_left_out = 0usize;

    let mut replay = Replay {
        spaces: Vec::new(),
        space_of: HashMap::new(),
    };
    let mut alarms = Vec::new();
    let mut loaded: HashMap<String, Loaded> = HashMap::new();
    let mut module_order: Vec<String> = Vec::new();
    let mut files: Vec<FileUse> = Vec::new();
    let mut file_index: HashMap<String, usize> = HashMap::new();
    let mut endpoints: Vec<EndpointUse> = Vec::new();
    let mut endpoint_index: HashMap<(String, String), usize> = HashMap::new();
    let mut threads: BTreeMap<u32, ThreadSummary> = BTreeMap::new();
    let started_us = events.iter().find_map(|event| event.time_us);

    let mut reports = Vec::with_capacity(events.len());
    for (index, event) in events.into_iter().enumerate() {
        let summary = threads.entry(event.tid).or_insert(ThreadSummary {
            tid: event.tid,
            events: 0,
            end: None,
        });
        summary.events += 1;
        match &event.kind {
            EventKind::Exited { code } => summary.end = Some(format!("exited with {code}")),
            EventKind::Killed { signal } => summary.end = Some(format!("killed by {signal}")),
            _ => {}
        }

        // Frames are placed against the memory as it was when the call
        // was made.
        let mut frames = Vec::with_capacity(event.frames.len());
        for raw in &event.frames {
            let tool_symbol = raw.symbol.as_ref().map(|symbol| match raw.symbol_offset {
                Some(offset) => format!("{symbol}+{offset:#x}"),
                None => symbol.clone(),
            });
            let mut place = FramePlace {
                module: raw.module.clone(),
                tool_symbol,
                value: raw.value,
                static_address: None,
                function: None,
                memory: None,
                unresolved: None,
            };
            match &raw.module {
                None => {
                    place.memory = replay.memory_at(event.tid, raw.value);
                    place.unresolved = Some(unresolved(
                        "no_file",
                        format!("{:#x} is in memory with no file behind it", raw.value),
                    ));
                }
                Some(path) if path.starts_with("/memfd:") => {
                    place.unresolved = Some(unresolved(
                        "no_file",
                        format!("{path} is a file in memory only"),
                    ));
                }
                Some(path) if raw.deleted => {
                    place.unresolved = Some(unresolved(
                        "file_deleted",
                        format!("{path} was deleted when the call was traced"),
                    ));
                }
                Some(path) => {
                    let module = loaded.entry(path.clone()).or_insert_with(|| {
                        module_order.push(path.clone());
                        let file = loader.load(path);
                        Loaded {
                            file,
                            frames: 0,
                            changed_frames: 0,
                            disagreements: 0,
                            agreements: 0,
                            first_disagreement: None,
                        }
                    });
                    module.frames += 1;
                    match &module.file.image {
                        None => {
                            place.unresolved = Some(unresolved(
                                match module.file.state {
                                    "changed" => "file_changed",
                                    "deleted" => "file_deleted",
                                    "over_limit" => "file_over_limit",
                                    "not_an_image" => "not_an_image",
                                    _ => "file_unreadable",
                                },
                                module
                                    .file
                                    .detail
                                    .clone()
                                    .unwrap_or_else(|| format!("{path} was not read")),
                            ))
                        }
                        Some(_)
                            if event.time_us.is_some_and(|time| {
                                time >= EPOCH_TIMES
                                    && module.file.changed_us.is_some_and(|changed| changed > time)
                            }) =>
                        {
                            module.changed_frames += 1;
                            place.unresolved = Some(unresolved(
                                "file_changed",
                                format!(
                                    "{path} changed after this call was made, so it may not be the file that was traced"
                                ),
                            ));
                        }
                        Some(image) => match static_address_of_offset(image, raw.value) {
                            Err(reason) => {
                                place.unresolved = Some(unresolved(
                                    reason,
                                    format!(
                                        "file offset {:#x} of {path} is {}",
                                        raw.value,
                                        if reason == "ambiguous_offset" {
                                            "in more than one loadable segment"
                                        } else {
                                            "in no loadable segment"
                                        }
                                    ),
                                ));
                            }
                            Ok(address) => {
                                // strace named the place with the file it
                                // found on the traced machine. Where its
                                // name is a unique symbol of this file, the
                                // two must agree.
                                if let (Some(symbol), Some(offset)) =
                                    (&raw.symbol, raw.symbol_offset)
                                    && let Some(symbol_address) =
                                        image.symbols.address_of_unique_name(symbol)
                                {
                                    if symbol_address.checked_add(offset) == Some(address) {
                                        module.agreements += 1;
                                    } else {
                                        module.disagreements += 1;
                                        module.first_disagreement.get_or_insert_with(|| {
                                            format!(
                                                "strace placed file offset {:#x} at {symbol}+{offset:#x}, this file has {symbol} at {symbol_address:#x}, which puts it at {:#x}, not {address:#x}",
                                                raw.value,
                                                symbol_address + offset
                                            )
                                        });
                                    }
                                }
                                place.static_address = Some(address);
                                place.function = image.symbols.lookup_name(address).map(
                                    |(name, address, offset)| {
                                        let bytes = name.len() as u64;
                                        let fits = bytes <= names_left;
                                        if fits {
                                            names_left -= bytes;
                                        } else {
                                            names_left_out += 1;
                                        }
                                        FunctionName {
                                            name: fits.then(|| name.to_string()),
                                            address,
                                            offset,
                                            source: NameSource::ElfSymbols,
                                            name_left_out: !fits,
                                        }
                                    },
                                );
                            }
                        },
                    }
                }
            }
            frames.push(place);
        }

        let mut memory = None;
        if let EventKind::Superseded { by } = &event.kind {
            // Another thread of this process ran `execve`; it goes on
            // under this thread's id, in the new address space.
            if let Some(space) = replay.space_of.get(by).copied() {
                replay.space_of.insert(event.tid, space);
            }
        }
        if let EventKind::Call(call) = &event.kind {
            memory = replay.apply(index, &event, call, &mut alarms);
            record_uses(
                index,
                call,
                &mut files,
                &mut file_index,
                &mut endpoints,
                &mut endpoint_index,
            );
        }

        // The innermost frame is the system call wrapper of a library,
        // unless it is code with no file behind it: such code makes its
        // calls itself.
        let caller = frames.first().map(|innermost| {
            if innermost
                .unresolved
                .as_ref()
                .is_some_and(|why| why.reason == "no_file")
            {
                return 0;
            }
            frames
                .iter()
                .position(|frame| frame.module != innermost.module)
                .unwrap_or(0)
        });
        reports.push(EventReport {
            tid: event.tid,
            time_us: event.time_us,
            kind: event.kind,
            frames,
            frames_dropped: event.frames_dropped,
            caller,
            memory,
        });
    }

    // A file whose names disagree with strace's is not the traced file:
    // take back everything placed in it.
    let mut mismatched = Vec::new();
    for (path, module) in &loaded {
        if module.disagreements > 0 {
            mismatched.push(path.clone());
        }
    }
    if !mismatched.is_empty() {
        for report in &mut reports {
            for frame in &mut report.frames {
                if let Some(module) = &frame.module
                    && let Some(entry) = loaded.get(module)
                    && entry.disagreements > 0
                {
                    frame.static_address = None;
                    frame.function = None;
                    frame.unresolved = Some(unresolved(
                        "file_mismatch",
                        format!("{module} is not the file that was traced"),
                    ));
                }
            }
        }
    }

    let modules = module_order
        .into_iter()
        .map(|path| {
            let module = loaded.remove(&path).expect("loaded module");
            let image = module.file.image.as_ref();
            let (state, detail) = if module.disagreements > 0 {
                (
                    "mismatch",
                    Some(format!(
                        "this file is not the one that was traced: {} of {} frames named by strace disagree with its symbol table; {}",
                        module.disagreements,
                        module.disagreements + module.agreements,
                        module.first_disagreement.unwrap_or_default()
                    )),
                )
            } else if module.changed_frames > 0 {
                (
                    if module.changed_frames == module.frames {
                        "changed"
                    } else {
                        module.file.state
                    },
                    Some(format!(
                        "the file changed after {} of the {} calls with a frame in it were made; those frames are not placed",
                        module.changed_frames, module.frames
                    )),
                )
            } else {
                (module.file.state, module.file.detail)
            };
            TraceModule {
                path,
                state,
                detail,
                build_id: image.and_then(|image| image.build_id.clone()),
                symbols: image.map_or(0, |image| image.symbols.len()),
                frames: module.frames,
                project: None,
            }
        })
        .collect();

    let mut notes = Vec::new();
    if started_us.is_some_and(|time| time < EPOCH_TIMES) || started_us.is_none() {
        notes.push(
            "the log has no dates (record with `-ttt`), so a file that changed after the trace cannot be told from the traced one; only the names strace printed are checked against it".to_string(),
        );
    }
    if dropped_events > 0 {
        notes.push(format!(
            "{dropped_events} events past the limit were left out; the timeline, the alarms and the files are of the events kept"
        ));
    }
    if dropped_frames > 0 {
        notes.push(format!(
            "{dropped_frames} stack frames past the limit per call were left out"
        ));
    }
    if let Some(limit) = text_limit_reached {
        notes.push(format!(
            "events and stack frames are kept from the first {} MiB of the log; what came after is counted with the events and frames left out",
            limit >> 20
        ));
    }
    if dropped_logs > 0 {
        notes.push(format!(
            "the logs of {dropped_logs} threads past the limit of logs for one trace were not read"
        ));
    }
    if long_lines > 0 {
        notes.push(format!(
            "{long_lines} lines over the line limit were skipped"
        ));
    }
    if undecodable_lines > 0 {
        notes.push(format!(
            "{undecodable_lines} lines that are not UTF-8 were skipped"
        ));
    }
    if orphan_frames > 0 {
        notes.push(format!(
            "{orphan_frames} stack lines did not follow a call of their thread and were left out"
        ));
    }
    if unknown_lines > 0 {
        notes.push(format!(
            "{unknown_lines} lines were not understood and were left out (examples in `unknown_examples`)"
        ));
    }
    if names_left_out > 0 {
        notes.push(frame_names_left_out_note(names_left_out, name_budget));
    }
    let dropped_ranges: u64 = replay.spaces.iter().map(|space| space.dropped).sum();
    if dropped_ranges > 0 {
        notes.push(format!(
            "{dropped_ranges} memory changes past {MAX_RANGES} ranges in one address space were not tracked"
        ));
    }

    TraceReport {
        started_us,
        threads: threads.into_values().collect(),
        events: reports,
        alarms,
        files,
        endpoints,
        modules,
        unknown_lines,
        unknown_examples,
        notes,
        name_budget,
    }
}

/// The path a call opened: the descriptor `-yy` printed for the result,
/// else the path argument.
fn opened_path(call: &Call) -> Option<String> {
    let arguments = split_top_level(&call.arguments);
    let path_argument = match call.name.as_str() {
        "open" | "creat" => arguments.first(),
        "openat" | "openat2" => arguments.get(1),
        _ => return None,
    }?;
    if let CallResult::Value {
        descriptor: Some(descriptor),
        ..
    } = &call.result
    {
        return Some(descriptor.clone());
    }
    let quoted = path_argument.strip_prefix('"')?;
    let end = quoted.rfind('"')?;
    Some(unescape(&quoted[..end]))
}

/// The endpoint in a socket address as strace prints it.
fn endpoint_of(address: &str) -> Option<String> {
    let field = |name: &str| -> Option<&str> {
        let at = address.find(name)?;
        let rest = &address[at + name.len()..];
        let end = rest.find([',', '}']).unwrap_or(rest.len());
        Some(rest[..end].trim())
    };
    let family = field("sa_family=")?;
    match family {
        "AF_INET" => {
            let port = field("sin_port=htons(")?.trim_end_matches(')');
            let host = field("sin_addr=inet_addr(\"")?.trim_end_matches("\")");
            Some(format!("{host}:{port}"))
        }
        "AF_INET6" => {
            let port = field("sin6_port=htons(")?.trim_end_matches(')');
            let at = address.find("inet_pton(AF_INET6, \"")?;
            let rest = &address[at + "inet_pton(AF_INET6, \"".len()..];
            let host = &rest[..rest.find('"')?];
            Some(format!("[{host}]:{port}"))
        }
        "AF_UNIX" => {
            let at = address.find("sun_path=")?;
            let rest = &address[at + "sun_path=".len()..];
            let rest = rest
                .strip_prefix('@')
                .map_or(rest, |abstract_name| abstract_name);
            let quoted = rest.strip_prefix('"')?;
            let end = quoted.find('"')?;
            Some(format!("unix:{}", unescape(&quoted[..end])))
        }
        other => Some(other.to_string()),
    }
}

fn record_uses(
    index: usize,
    call: &Call,
    files: &mut Vec<FileUse>,
    file_index: &mut HashMap<String, usize>,
    endpoints: &mut Vec<EndpointUse>,
    endpoint_index: &mut HashMap<(String, String), usize>,
) {
    let failed = matches!(call.result, CallResult::Error { .. });
    if let Some(path) = opened_path(call) {
        let at = *file_index.entry(path.clone()).or_insert_with(|| {
            files.push(FileUse {
                path,
                opened: 0,
                failed: 0,
                first_event: index,
            });
            files.len() - 1
        });
        if failed {
            files[at].failed += 1;
        } else {
            files[at].opened += 1;
        }
        return;
    }
    let address_argument = match call.name.as_str() {
        "connect" | "bind" => 1,
        "sendto" => 4,
        _ => return,
    };
    let arguments = split_top_level(&call.arguments);
    let Some(endpoint) = arguments
        .get(address_argument)
        .and_then(|argument| endpoint_of(argument))
    else {
        return;
    };
    let key = (call.name.clone(), endpoint.clone());
    let at = *endpoint_index.entry(key).or_insert_with(|| {
        endpoints.push(EndpointUse {
            call: call.name.clone(),
            endpoint,
            count: 0,
            failed: 0,
            first_event: index,
        });
        endpoints.len() - 1
    });
    endpoints[at].count += 1;
    if failed {
        endpoints[at].failed += 1;
    }
}
