//! A traced run in the terms of the static analysis: the memory changes
//! replayed per address space, the alarms they raise, and every stack
//! frame placed at a static address of its file.
//!
//! The events come from [`crate::strace`]. This module does not run
//! anything and reads no file itself: module files come through a
//! [`TraceFileLoader`].

use crate::report::{ModuleImage, NameSource, ProjectUse};
use crate::strace::{
    Call, CallResult, EventKind, FrameAddresses, StraceLog, TraceEvent, split_top_level, unescape,
};
use serde::{Serialize, Serializer};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

fn hex<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&format_args!("{value:#x}"))
}

/// The page size protections are kept at. 4 KiB on x86_64 and on most
/// arm64 kernels; a 16 KiB or 64 KiB kernel rounds the same calls to
/// larger pages, which only widens ranges that are tracked here.
/// The size of a page where the traced kernel's is not known.
const PAGE: u64 = 4096;
/// The largest page a kernel of a supported architecture has (arm64).
const MAX_PAGE: u64 = 65_536;

/// Times at or past this many microseconds are dates (after September
/// 2001): `-ttt` times. Smaller ones are times of day (`-tt`) and
/// cannot be compared with when a file changed.
const EPOCH_TIMES: u64 = 1_000_000_000 * 1_000_000;

/// How many ranges the replay keeps at one time, all address spaces
/// together, before new ones are left out. A process may map at most
/// `vm.max_map_count` (65530 by default) areas at once; a `fork` copies
/// them, so a trace of many processes holds many times that.
const MAX_LIVE_RANGES: usize = 1 << 20;

/// The work the replay may do for one trace, in ranges visited: this
/// many for each byte of log, and [`MIN_REPLAY_WORK`] at least. A call
/// over many ranges costs the kernel time too, so a real program stays
/// far below it; a written log could otherwise make one short line cost
/// as much as everything before it.
const REPLAY_WORK_PER_BYTE: u64 = 2;
const MIN_REPLAY_WORK: u64 = 1 << 23;

/// The kernel stamps a file's change time from a clock it moves once a
/// tick (10 ms at the slowest), so a file put in place just after a
/// call can carry a time just before it. A file that changed within a
/// tick before a call counts as changed after it.
const TICK_US: u64 = 10_000;

/// Protection of a range of pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Protection {
    pub read: bool,
    pub write: bool,
    pub execute: bool,
}

impl Protection {
    /// `PROT_READ|PROT_WRITE`, `PROT_NONE`, a number, or names and
    /// numbers together: strace prints the bits it has no name for as
    /// a number (`PROT_READ|PROT_EXEC|0x100`), and the kernel ignores
    /// them.
    pub fn parse(text: &str) -> Option<Self> {
        let mut protection = Self::default();
        for flag in text.split('|') {
            let flag = flag.trim();
            match flag {
                "PROT_NONE" => {}
                "PROT_READ" => protection.read = true,
                "PROT_WRITE" => protection.write = true,
                "PROT_EXEC" => protection.execute = true,
                // PROT_SEM, PROT_BTI, PROT_MTE: not about reading,
                // writing or running. PROT_GROWSDOWN and PROT_GROWSUP
                // are about which pages: see `grows`.
                other if other.starts_with("PROT_") => {}
                other if other.starts_with(|character: char| character.is_ascii_digit()) => {
                    let bits = number(other)?;
                    protection.read |= bits & 1 != 0;
                    protection.write |= bits & 2 != 0;
                    protection.execute |= bits & 4 != 0;
                }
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
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Range {
    end: u64,
    protection: Protection,
    /// Index in the backings of the replay.
    backing: u32,
    /// The pages were writable at some time since they were mapped.
    were_writable: bool,
    /// A `mmap` with write, or a `mprotect` that returned 0 with write,
    /// made the pages writable: the kernel let the file be written
    /// through them. A refused call sets `were_writable` (it may have
    /// changed them) and not this.
    ever_written: bool,
    /// Event that mapped the range, when it was traced.
    mapped_by: Option<u32>,
    /// The memory the pages are of, for a mapping of a file or a shared
    /// anonymous mapping: an index in the shared memories of the replay.
    shared: Option<u32>,
    /// Where the first byte of the range is in that memory.
    offset: u64,
    /// A private mapping of a file: what is written through it stays
    /// in it, and what was written to the file shows in it until then.
    private: bool,
}

impl Range {
    /// Equal in everything but where it ends: two such ranges that
    /// touch are one range.
    fn same_kind(&self, other: &Range) -> bool {
        self.same_pages(other) && self.mapped_by == other.mapped_by
    }

    /// Equal in everything but where it ends and which call mapped it.
    /// Ranges of one memory must also follow each other in it.
    fn same_pages(&self, other: &Range) -> bool {
        self.protection == other.protection
            && self.backing == other.backing
            && self.were_writable == other.were_writable
            && self.ever_written == other.ever_written
            && self.shared == other.shared
            && self.private == other.private
    }

    /// The pages of the memory this range, which starts at `start`,
    /// holds from `at` on, up to its end.
    fn pages(&self, start: u64, at: u64) -> (u64, u64) {
        let from = self.offset.saturating_add(at - start);
        (from, from.saturating_add(self.end - at))
    }

    /// This range as it is from `at` on, where it starts at `start`.
    fn from(&self, start: u64, at: u64) -> Range {
        Range {
            offset: if self.shared.is_some() {
                self.offset.saturating_add(at - start)
            } else {
                0
            },
            ..*self
        }
    }
}

/// A set of runs of bytes of a memory, as `[start, end)`, apart and in
/// order. A memory that has more runs than the replay holds is all of
/// it from then on: that errs toward an alarm.
#[derive(Debug, Clone, Default)]
struct Pages {
    runs: BTreeMap<u64, u64>,
    all: bool,
}

impl Pages {
    fn touches(&self, from: u64, to: u64) -> bool {
        self.all
            || self
                .runs
                .range(..to)
                .next_back()
                .is_some_and(|(_, end)| *end > from)
    }

    /// Add `[from, to)`. A run costs one of the runs the replay may
    /// hold, and a visit of a run that it merges costs one unit of work.
    fn add(&mut self, from: u64, to: u64, meter: &mut Meter) {
        if self.all || from >= to {
            return;
        }
        let (mut start, mut end) = (from, to);
        if let Some((before, before_end)) = self
            .runs
            .range(..=from)
            .next_back()
            .map(|(start, end)| (*start, *end))
            && before_end >= from
        {
            start = before;
            end = end.max(before_end);
        }
        let merged: Vec<u64> = self.runs.range(start..=end).map(|(key, _)| *key).collect();
        if !meter.work(merged.len() as u64) {
            return;
        }
        for key in merged {
            if let Some(run_end) = self.runs.remove(&key) {
                end = end.max(run_end);
                meter.runs_left += 1;
            }
        }
        if meter.runs_left == 0 {
            self.all = true;
            meter.runs_given_up += 1;
            meter.runs_left += self.runs.len();
            self.runs.clear();
            return;
        }
        meter.runs_left -= 1;
        self.runs.insert(start, end);
    }

    /// Whether a page of `[from, to)` is in both this and `other`. A
    /// run of this that is visited costs one unit of work; when the work
    /// is out the answer is yes, which errs toward an alarm.
    fn meets(&self, other: &Pages, from: u64, to: u64, meter: &mut Meter) -> bool {
        if from >= to {
            return false;
        }
        if self.all {
            return other.touches(from, to);
        }
        if other.all {
            return self.touches(from, to);
        }
        let first = self
            .runs
            .range(..=from)
            .next_back()
            .map_or(from, |(start, _)| *start);
        for (start, end) in self.runs.range(first..to) {
            if *end <= from {
                continue;
            }
            if !meter.work(1) {
                return true;
            }
            if other.touches((*start).max(from), (*end).min(to)) {
                return true;
            }
        }
        false
    }

    /// Add what of `[from, to)` this holds to `other`.
    fn copy_into(&self, from: u64, to: u64, other: &mut Pages, meter: &mut Meter) {
        if self.all {
            other.add(from, to, meter);
            return;
        }
        let first = self
            .runs
            .range(..=from)
            .next_back()
            .map_or(from, |(start, _)| *start);
        let found: Vec<(u64, u64)> = self
            .runs
            .range(first..to)
            .filter(|(_, end)| **end > from)
            .map(|(start, end)| ((*start).max(from), (*end).min(to)))
            .collect();
        if !meter.work(found.len() as u64) {
            return;
        }
        for (start, end) in found {
            other.add(start, end, meter);
        }
    }
}

/// Memory that more than one mapping can show: the pages of a file
/// (mapped shared or private), or of one anonymous shared mapping. A
/// second `mmap` of the file, a `mremap` that makes a second mapping or
/// grows one, and a forked process all reach the same pages, and
/// which pages they reach is followed by their offset in the memory.
/// So each page has one history: it was writable once any shared
/// mapping of it was, and executable once any mapping was.
///
/// While the pages of a memory have had one mapping only, each range
/// of that mapping is all there is to know about them, and this
/// history is kept but not used for a change of protection.
#[derive(Debug, Clone, Default)]
struct SharedMemory {
    /// Pages a mapping that writes through to the memory was writable
    /// at.
    written: Pages,
    /// Pages a mapping was executable at.
    executable: Pages,
    /// Pages mapped at some time.
    mapped: Pages,
    /// Pages that more than one mapping was made of: by `mmap`, by
    /// `mremap`, or by a `fork` of a process that has one.
    several: Pages,
}

impl SharedMemory {
    /// Pages `[from, to)` are mapped, or set, to `protection`. What
    /// that makes true: (writable while a mapping of the memory is or
    /// was executable, executable after a mapping of it was writable).
    /// A write through a private mapping is not in the memory, and does
    /// not meet the code another mapping runs.
    fn takes(
        &mut self,
        from: u64,
        to: u64,
        protection: Protection,
        private: bool,
        meter: &mut Meter,
    ) -> (bool, bool) {
        let found = (
            protection.write && !private && self.executable.touches(from, to),
            protection.execute && self.written.touches(from, to),
        );
        if protection.write && !private {
            self.written.add(from, to, meter);
        }
        if protection.execute {
            self.executable.add(from, to, meter);
        }
        found
    }

    /// Pages `[from, to)` are mapped once more.
    fn mapped_again(&mut self, from: u64, to: u64, meter: &mut Meter) {
        self.mapped.copy_into(from, to, &mut self.several, meter);
        self.mapped.add(from, to, meter);
    }

    /// Pages `[from, to)` can be reached by more than one mapping.
    fn several_at(&mut self, from: u64, to: u64, meter: &mut Meter) {
        self.mapped.add(from, to, meter);
        self.several.add(from, to, meter);
    }
}

/// The work the replay may still do and the runs of pages it may
/// still hold: see [`REPLAY_WORK_PER_BYTE`].
#[derive(Debug)]
struct Meter {
    work_left: u64,
    /// The work ran out: nothing is replayed any more.
    exhausted: bool,
    /// Runs of pages the shared memories may still hold.
    runs_left: usize,
    /// Memories that went past it and count as all of their pages from
    /// then on.
    runs_given_up: u64,
}

impl Meter {
    /// Take `units` of work. False once the work has run out.
    fn work(&mut self, units: u64) -> bool {
        if self.exhausted {
            return false;
        }
        if self.work_left < units {
            self.work_left = 0;
            self.exhausted = true;
            return false;
        }
        self.work_left -= units;
        true
    }
}

/// What the replay may still do and hold: see [`MAX_LIVE_RANGES`] and
/// [`REPLAY_WORK_PER_BYTE`]. It also holds the shared memories, which
/// every address space names.
#[derive(Debug)]
struct Budget {
    meter: Meter,
    /// Ranges held now, all address spaces together. A set of ranges
    /// that more than one space holds counts once.
    live: usize,
    max_live: usize,
    /// Ranges left out at the limit.
    dropped: u64,
    /// Address spaces that started with nothing known at the limit of
    /// ranges, where the ranges of their parent should have been copied
    /// when one of them changed.
    copies_left_out: u64,
    /// The shared memories that ranges name, all address spaces
    /// together: a forked process has the memory of its parent.
    memories: Vec<SharedMemory>,
}

impl Budget {
    /// Take `units` of work. False once the work has run out.
    fn work(&mut self, units: u64) -> bool {
        self.meter.work(units)
    }

    fn exhausted(&self) -> bool {
        self.meter.exhausted
    }
}

/// The ranges of an address space. A forked process holds the same
/// ranges as its parent until one of them changes: only then the
/// ranges are copied, and the copy is charged.
#[derive(Debug, Clone, Default)]
struct Ranges(Arc<BTreeMap<u64, Range>>);

impl std::ops::Deref for Ranges {
    type Target = BTreeMap<u64, Range>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// The pages of one address space, as far as the traced calls tell.
#[derive(Debug, Clone, Default)]
struct Space {
    ranges: Ranges,
    /// Start of the heap, from the first `brk(NULL)`.
    heap_start: Option<u64>,
    heap_end: Option<u64>,
    /// Event of the first `brk` that grew the heap.
    heap_event: Option<u32>,
    /// Threads that run in this space.
    threads: u32,
}

impl Space {
    /// The ranges, to be changed. When another space holds them too,
    /// this one gets a copy first: it costs a unit of work for each
    /// range and as many ranges held, and the pages of shared memory
    /// that both spaces map are more than one mapping from here on.
    /// `None` when the work for it ran out. At the limit of ranges held
    /// the space starts with nothing known.
    fn own(&mut self, budget: &mut Budget) -> Option<&mut BTreeMap<u64, Range>> {
        if Arc::strong_count(&self.ranges.0) > 1 {
            let held = self.ranges.len();
            if !budget.work(held as u64 + 1) {
                return None;
            }
            for (start, range) in self.ranges.iter() {
                if let Some(memory) = range
                    .shared
                    .and_then(|memory| budget.memories.get_mut(memory as usize))
                {
                    let (from, to) = range.pages(*start, *start);
                    memory.several_at(from, to, &mut budget.meter);
                }
            }
            if budget.live.saturating_add(held) > budget.max_live {
                budget.copies_left_out += 1;
                self.ranges = Ranges::default();
            } else {
                budget.live += held;
            }
        }
        Some(Arc::make_mut(&mut self.ranges.0))
    }

    /// Cut the ranges so that none crosses `at`.
    fn split_at(&mut self, at: u64, budget: &mut Budget) {
        let Some((&start, range)) = self.ranges.range(..at).next_back() else {
            return;
        };
        if range.end > at {
            // The upper part keeps the end; the lower part ends at `at`.
            let upper = range.from(start, at);
            let Some(ranges) = self.own(budget) else {
                return;
            };
            if let Some(lower) = ranges.get_mut(&start) {
                lower.end = at;
            }
            ranges.insert(at, upper);
            budget.live += 1;
        }
    }

    /// The ranges inside `[start, end)`, cut at its edges. `None` when
    /// the work for them ran out.
    fn cut(&mut self, start: u64, end: u64, budget: &mut Budget) -> Option<Vec<u64>> {
        self.split_at(start, budget);
        self.split_at(end, budget);
        if budget.exhausted() {
            return None;
        }
        let keys: Vec<u64> = self
            .ranges
            .range(start..end)
            .map(|(start, _)| *start)
            .collect();
        budget.work(keys.len() as u64 + 1).then_some(keys)
    }

    fn unmap(&mut self, start: u64, end: u64, budget: &mut Budget) {
        let Some(keys) = self.cut(start, end, budget) else {
            return;
        };
        if keys.is_empty() {
            return;
        }
        let Some(ranges) = self.own(budget) else {
            return;
        };
        for key in keys {
            if ranges.remove(&key).is_some() {
                budget.live = budget.live.saturating_sub(1);
            }
        }
    }

    /// Change the range at `key` with `change`.
    fn change(&mut self, key: u64, budget: &mut Budget, change: impl FnOnce(&mut Range)) {
        if let Some(range) = self.own(budget).and_then(|ranges| ranges.get_mut(&key)) {
            change(range);
        }
    }

    fn map(&mut self, start: u64, end: u64, range: Range, budget: &mut Budget) {
        self.unmap(start, end, budget);
        if budget.exhausted() {
            return;
        }
        if budget.live >= budget.max_live {
            budget.dropped += 1;
            return;
        }
        let Some(ranges) = self.own(budget) else {
            return;
        };
        ranges.insert(start, Range { end, ..range });
        budget.live += 1;
        self.join(start, end, None, budget);
    }

    /// Make one range of the ranges from the one before `start` to the
    /// one at `end` that touch and are of the same kind, as the kernel
    /// does with its areas. A range cut in two and set back is then one
    /// range again, and the count of ranges follows what the program
    /// has, not how many calls it made.
    ///
    /// Ranges mapped by different calls stay apart, so that each says
    /// which call mapped it, but for those inside `across`: one call
    /// went over all of them, and going over them one by one at every
    /// later call would let a program spend the work of the replay with
    /// pages the kernel holds as one area. The range made of them names
    /// no call.
    fn join(&mut self, start: u64, end: u64, across: Option<(u64, u64)>, budget: &mut Budget) {
        let from = self
            .ranges
            .range(..start)
            .next_back()
            .map_or(start, |(key, _)| *key);
        let run: Vec<(u64, Range)> = self
            .ranges
            .range(from..=end)
            .map(|(key, range)| (*key, *range))
            .collect();
        let Some(ranges) = self.own(budget) else {
            return;
        };
        let mut kept: Option<(u64, Range)> = None;
        for (key, range) in run {
            match &mut kept {
                Some((kept_key, kept_range))
                    if kept_range.end == key
                        && (kept_range.same_kind(&range)
                            || (kept_range.same_pages(&range)
                                && across.is_some_and(|(first, last)| {
                                    *kept_key >= first && range.end <= last
                                })))
                        // Pages of a memory that follow each other in
                        // it.
                        && (kept_range.shared.is_none()
                            || kept_range.offset.saturating_add(key - *kept_key)
                                == range.offset) =>
                {
                    kept_range.end = range.end;
                    if kept_range.mapped_by != range.mapped_by {
                        kept_range.mapped_by = None;
                    }
                    ranges.remove(&key);
                    budget.live = budget.live.saturating_sub(1);
                    if let Some(first) = ranges.get_mut(kept_key) {
                        *first = *kept_range;
                    }
                }
                _ => kept = Some((key, range)),
            }
        }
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
    /// What stands behind the pages: an index in
    /// [`TraceReport::backings`].
    pub backing: usize,
    /// Event that mapped the pages, when it was traced and one call
    /// mapped all of them.
    pub mapped_by: Option<usize>,
    /// The error of the call, when it failed: `ENOMEM`, `EACCES`,
    /// `EPERM`. A `mprotect` that fails has changed the pages before the
    /// place it failed at, and the trace does not say where that is: the
    /// alarm is for the pages the call may have changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_failed: Option<&'static str>,
    /// The pages are shared memory (a file mapped shared, or an
    /// anonymous shared mapping), and what makes this an alarm was done
    /// to that memory, through this mapping or another one: it was
    /// writable at some time and pages of it are made executable, or it
    /// was executable at some time and pages of it are made writable.
    /// Which mapping of the memory was used for it is not followed.
    #[serde(skip_serializing_if = "is_false")]
    pub shared_history: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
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
    /// Index in [`TraceReport::backings`].
    pub backing: Option<usize>,
}

/// Why a frame has no static address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameUnresolved {
    /// `no_file`, `file_deleted`, `file_changed`, `file_over_limit`,
    /// `not_an_image`, `file_unreadable`, `file_mismatch`,
    /// `path_ambiguous`, `outside_segments`, `ambiguous_offset`,
    /// `too_many_segments`.
    pub reason: &'static str,
}

impl FrameUnresolved {
    /// The reason in a sentence. What is particular to the file is in
    /// the `detail` of its module.
    pub fn detail(self) -> &'static str {
        match self.reason {
            "no_file" => "the address is in memory with no file on disk behind it",
            "file_deleted" => "the file was deleted",
            "file_changed" => {
                "the file changed after this call was made, so it may not be the file that was traced"
            }
            "file_over_limit" => "the file is past the limits for reading module files",
            "not_an_image" => "the file is not an ELF image",
            "file_mismatch" => "the file at this path is not the file that was traced",
            "path_ambiguous" => {
                "the path holds `\\012`, which the kernel also writes for a newline, so the file cannot be told from another"
            }
            "path_relative" => {
                "the path does not start at the root, so it names no one file; strace prints whole paths"
            }
            "module_over_limit" => {
                "the trace names more files than are looked at for one trace; the path was not kept"
            }
            "outside_segments" => "the file offset is in no loadable segment",
            "too_many_segments" => {
                "the file has more loadable segments than are searched for a frame (1,024)"
            }
            "ambiguous_offset" => "the file offset is in more than one loadable segment",
            _ => "the file could not be read",
        }
    }
}

impl Serialize for FrameUnresolved {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut out = serializer.serialize_struct("FrameUnresolved", 2)?;
        out.serialize_field("reason", self.reason)?;
        out.serialize_field("detail", self.detail())?;
        out.end()
    }
}

/// One frame of the stack strace printed for a call (`-k`), and where
/// it lies.
///
/// A trace holds up to 64 of these for each of its calls, so there is
/// one type for the frame as it was read and as it is reported, filled
/// in where it stands, and it is kept small: the path is shared with
/// the other frames in the file, and what most frames lack is behind a
/// pointer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FramePlace {
    /// File the address is in, as strace printed it, `(deleted)` taken
    /// off. `None` when strace could not tell
    /// (`unexpected_backtracing_error`).
    pub module: Option<Arc<str>>,
    /// The symbol strace named, and the distance from it.
    pub symbol: Option<Box<str>>,
    pub symbol_offset: Option<u64>,
    /// The number in brackets: an offset in `module`'s file when there
    /// is a module, the address itself when there is none.
    pub value: u64,
    /// The file was deleted when strace looked it up.
    pub deleted: bool,
    pub static_address: Option<u64>,
    /// The function the static address is in: an index in
    /// [`TraceReport::functions`]. The distance into the function is
    /// `static_address` less the function's address.
    pub function: Option<u32>,
    /// strace named a symbol that none of the file's symbol tables
    /// holds: the file may not be the one that ran.
    pub tool_symbol_absent: bool,
    /// For a frame in memory with no file: the traced mapping that
    /// holds it.
    pub memory: Option<Box<FrameMemory>>,
    pub unresolved: Option<FrameUnresolved>,
}

impl FramePlace {
    /// A frame as strace printed it, not placed yet.
    pub fn printed(
        module: Option<Arc<str>>,
        deleted: bool,
        symbol: Option<Box<str>>,
        symbol_offset: Option<u64>,
        value: u64,
    ) -> Self {
        Self {
            module,
            symbol,
            symbol_offset,
            value,
            deleted,
            static_address: None,
            function: None,
            tool_symbol_absent: false,
            memory: None,
            unresolved: None,
        }
    }
}

/// What strace named: `symbol+0xoffset`.
struct ToolSymbol<'a>(&'a str, Option<u64>);

impl std::fmt::Display for ToolSymbol<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.1 {
            Some(offset) => write!(formatter, "{}+{offset:#x}", self.0),
            None => formatter.write_str(self.0),
        }
    }
}

impl Serialize for ToolSymbol<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl FramePlace {
    /// What strace named, as it printed it: `symbol+0xoffset`.
    pub fn tool_symbol(&self) -> Option<String> {
        self.symbol
            .as_deref()
            .map(|symbol| ToolSymbol(symbol, self.symbol_offset).to_string())
    }
}

struct Hex(u64);

impl Serialize for Hex {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        hex(&self.0, serializer)
    }
}

impl Serialize for FramePlace {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut out = serializer.serialize_struct("FramePlace", 8)?;
        out.serialize_field("module", &self.module.as_deref())?;
        out.serialize_field(
            "tool_symbol",
            &self
                .symbol
                .as_deref()
                .map(|symbol| ToolSymbol(symbol, self.symbol_offset)),
        )?;
        out.serialize_field("value", &Hex(self.value))?;
        out.serialize_field("static_address", &self.static_address.map(Hex))?;
        out.serialize_field("function", &self.function)?;
        if self.tool_symbol_absent {
            out.serialize_field("tool_symbol_absent", &true)?;
        } else {
            out.skip_field("tool_symbol_absent")?;
        }
        out.serialize_field("memory", &self.memory)?;
        out.serialize_field("unresolved", &self.unresolved)?;
        out.end()
    }
}

/// Functions one trace holds from the symbols of its files, and as many
/// again from projects. A trace of a real program is in far fewer; a
/// file with a symbol for every frame of a log would cost an entry for
/// each. A frame in a function past the limit shows its static address
/// only.
pub const MAX_TRACE_FUNCTIONS: usize = 1 << 20;

/// A function that frames of the trace are in. Each is held once,
/// however many frames are in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TraceFunction {
    /// `None` for a function the source has no name for.
    pub name: Option<String>,
    /// Static address of the function.
    #[serde(serialize_with = "hex")]
    pub address: u64,
    pub source: NameSource,
    /// True when the source has a name for the function and the name
    /// was left out, because the names of one report are limited in
    /// all. `name` is then `None`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub name_left_out: bool,
}

/// The traced mapping a frame with no file runs in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FrameMemory {
    #[serde(serialize_with = "hex")]
    pub start: u64,
    pub protection: Protection,
    /// Index in [`TraceReport::backings`].
    pub backing: usize,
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
    /// `not_an_image`, `mismatch`, `path_ambiguous`.
    pub state: &'static str,
    /// `unverified` for a file that was read. The file is found by its
    /// path after the calls were made: nothing in a trace ties the path
    /// to the file that ran, so a file put at the path since then is
    /// read in its place. The time the file changed and the names
    /// strace printed are checked, and neither proves the file.
    pub identity: Option<&'static str>,
    pub detail: Option<String>,
    pub build_id: Option<String>,
    pub symbols: usize,
    /// Frames in this file.
    pub frames: u64,
    /// Frames for which strace named a symbol that none of this file's
    /// symbol tables holds.
    pub tool_symbols_absent: u64,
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
    /// `exited with N`, `killed by SIGNAL`, `went on as thread N by
    /// execve`, or `None` when the log does not say.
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
    /// The size of a page of memory the replay took the traced kernel
    /// to have, in bytes.
    pub page_size: u64,
    /// The event at which the replay of memory stopped for lack of
    /// work; `None` when it went to the end. After it the only alarms
    /// are those a call raises by itself (writable and executable at
    /// once, executable with no file mapped), and frames are not tied
    /// to mappings.
    pub replay_stopped_at: Option<usize>,
    /// Alarms may be missing: the replay stopped, ranges of memory or
    /// the memory of a forked process were left out at the limit of
    /// ranges, a call that changes memory was not followed, or part of
    /// the log was not read (events, lines or logs past a limit, lines
    /// that are not text). The notes say which.
    pub alarms_incomplete: bool,
    /// What stands behind the memory that events, alarms and frames
    /// refer to by index. Each is held once, however many refer to it.
    pub backings: Vec<MemoryBacking>,
    /// The functions that frames are in, which they name by index: from
    /// the symbols of the files, and from projects.
    pub functions: Vec<TraceFunction>,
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

impl TraceReport {
    /// What stands behind the memory an event, an alarm or a frame
    /// refers to by `index`.
    pub fn backing(&self, index: usize) -> &MemoryBacking {
        self.backings.get(index).unwrap_or(&MemoryBacking::Unknown)
    }

    /// Drop the functions no frame is in, and number the others anew.
    pub fn drop_unused_functions(&mut self) {
        drop_unused_functions(&mut self.events, &mut self.functions);
    }

    /// The function `frame` is in, and the distance of the frame from
    /// the function's start.
    pub fn function_of(&self, frame: &FramePlace) -> Option<(&TraceFunction, u64)> {
        let function = self.functions.get(frame.function? as usize)?;
        let offset = frame.static_address?.checked_sub(function.address)?;
        Some((function, offset))
    }
}

fn drop_unused_functions(events: &mut [EventReport], functions: &mut Vec<TraceFunction>) {
    let mut used = vec![false; functions.len()];
    for frame in events.iter().flat_map(|event| event.frames.iter()) {
        if let Some(used) = frame
            .function
            .and_then(|function| used.get_mut(function as usize))
        {
            *used = true;
        }
    }
    if used.iter().all(|used| *used) {
        return;
    }
    let mut renumbered = vec![None; used.len()];
    let (mut at, mut next) = (0usize, 0u32);
    functions.retain(|_| {
        let keep = used[at];
        if keep {
            renumbered[at] = Some(next);
            next += 1;
        }
        at += 1;
        keep
    });
    for frame in events.iter_mut().flat_map(|event| event.frames.iter_mut()) {
        frame.function = frame
            .function
            .and_then(|function| renumbered.get(function as usize).copied().flatten());
    }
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
            "the frames in that function show"
        } else {
            "the frames in those functions show"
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

fn round_up(value: u64, page: u64) -> Option<u64> {
    value.checked_add(page - 1).map(|value| value & !(page - 1))
}

/// `[start, end)` of `length` bytes at `start`, in whole pages.
fn pages(start: u64, length: u64, page: u64) -> Option<(u64, u64)> {
    let first = start & !(page - 1);
    let end = round_up(start.checked_add(length)?, page)?;
    (end > first).then_some((first, end))
}

/// The descriptor argument of `mmap` as `-yy` printed it:
/// `3</usr/lib/libc.so.6>`, `3</memfd:stage2>(deleted)` (before strace 5.19
/// `3</memfd:stage2 (deleted)>`), `-1`.
fn descriptor_backing(argument: &str) -> Option<MemoryBacking> {
    let open = argument.find('<')?;
    let close = argument.rfind('>')?;
    if close <= open {
        return None;
    }
    let mut path = unescape(&argument[open + 1..close]);
    let mut deleted = argument[close + 1..].trim_start().starts_with("(deleted)");
    // strace before 5.19 prints the mark inside the brackets:
    // `3</memfd:stage2 (deleted)>`.
    if !deleted
        && path.starts_with("/memfd:")
        && let Some(bare) = path.strip_suffix(" (deleted)")
    {
        path = bare.to_string();
        deleted = true;
    }
    // A memfd is always shown as deleted; a file that is not is a file, in a
    // directory that may be named `/memfd:...`.
    Some(
        if let (true, Some(name)) = (deleted, path.strip_prefix("/memfd:")) {
            MemoryBacking::Memfd(name.to_string())
        } else if deleted {
            MemoryBacking::DeletedFile(path)
        } else {
            MemoryBacking::File(path)
        },
    )
}

/// The size of the pages a `mmap` with `MAP_HUGETLB` maps, when its
/// flags say it is one: the size they name as strace prints it
/// (`21<<MAP_HUGE_SHIFT` for 2 MiB, `30<<MAP_HUGE_SHIFT` for 1 GiB, or
/// a flags number with the shift in its bits), else the
/// default size of huge pages for the base page of the kernel (2 MiB
/// for 4 KiB pages, 32 MiB for 16 KiB, 512 MiB for 64 KiB: the
/// sizes of x86_64 and arm64; other defaults are set by the kernel
/// command line and not in a log). `None` when the size is not one a
/// kernel returns from (an operand that is not 1 to 63, below a page,
/// above 16 GiB): the call is then not followed.
fn huge_page_size(flags: &str, page: u64) -> Option<Option<u64>> {
    const MAP_HUGETLB: u64 = 0x4_0000;
    const MAP_HUGE_SHIFT: u32 = 26;
    let mut huge = false;
    let mut size = None;
    let mut understood = true;
    for flag in flags.split('|') {
        let flag = flag.trim();
        if flag == "MAP_HUGETLB" {
            huge = true;
        } else if let Some(shift) = flag.strip_suffix("<<MAP_HUGE_SHIFT") {
            size = shift
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|shift| (1..=63).contains(shift))
                .and_then(|shift| 1u64.checked_shl(shift));
            understood &= size.is_some();
        } else if flag.starts_with(|character: char| character.is_ascii_digit())
            && let Some(bits) = number(flag)
        {
            huge |= bits & MAP_HUGETLB != 0;
            let shift = (bits >> MAP_HUGE_SHIFT) & 0x3f;
            if shift != 0 {
                size = 1u64.checked_shl(shift as u32);
            }
        }
    }
    if !huge {
        return Some(None);
    }
    // A size below a page or above the largest any kernel has (16 GiB)
    // is not one a kernel returns from: the call is not followed.
    if size.is_some_and(|size| !(page..=MAX_HUGE_PAGE).contains(&size)) || !understood {
        return None;
    }
    Some(Some(size.unwrap_or(if page <= 4096 {
        2 << 20
    } else if page <= 16384 {
        32 << 20
    } else {
        512 << 20
    })))
}

/// The largest huge page of any kernel (`34<<MAP_HUGE_SHIFT`, 16 GiB).
const MAX_HUGE_PAGE: u64 = 16 << 30;

/// What a `mmap` that returned maps: its pages, their protection and
/// what stands behind them.
fn mapping(
    call: &Call,
    arguments: &[&str],
    page: u64,
) -> Option<(u64, u64, Protection, MemoryBacking)> {
    mapping_sized(call, arguments, page, true)
}

/// `mapping`, with or without the rounding to the huge page the flags
/// name. Without it the length is the one the call gave: for a call the
/// replay does not follow, which still raises the alarm its own
/// arguments tell.
fn mapping_sized(
    call: &Call,
    arguments: &[&str],
    page: u64,
    huge_pages: bool,
) -> Option<(u64, u64, Protection, MemoryBacking)> {
    let start = returned(call)?;
    let mut length = number(arguments.get(1)?)?;
    let protection = Protection::parse(arguments.get(2)?)?;
    let flags = arguments.get(3)?;
    let backing = if anonymous(flags) {
        MemoryBacking::Anonymous
    } else {
        arguments
            .get(4)
            .and_then(|argument| descriptor_backing(argument))
            .unwrap_or(MemoryBacking::Unknown)
    };
    // Huge pages are mapped whole: a call for 4,096 bytes maps one.
    if huge_pages && let Some(huge) = huge_page_size(flags, page)? {
        length = round_up(length, huge)?;
    }
    let (first, end) = pages(start, length, page)?;
    Some((first, end, protection, backing))
}

/// Where in the file a `mmap` maps from, in bytes (the offset argument
/// is in units of 4,096 bytes for `mmap2`); 0 when it is not a number.
fn mapping_offset(call: &Call, arguments: &[&str]) -> u64 {
    let offset = arguments.get(5).and_then(|text| number(text)).unwrap_or(0);
    if call.name == "mmap2" {
        offset.saturating_mul(4096)
    } else {
        offset
    }
}

/// Whether a `mprotect` asks for the pages up to the end of a mapping
/// that grows: `PROT_GROWSDOWN` or `PROT_GROWSUP`, as names or as bits
/// of a number.
fn grows(protection: &str) -> bool {
    const GROWS: u64 = 0x0100_0000 | 0x0200_0000;
    protection.split('|').any(|flag| {
        let flag = flag.trim();
        flag == "PROT_GROWSDOWN"
            || flag == "PROT_GROWSUP"
            || (flag.starts_with(|character: char| character.is_ascii_digit())
                && number(flag).is_some_and(|bits| bits & GROWS != 0))
    })
}

/// The pages a `mprotect` names and the protection it asks for.
fn protecting(arguments: &[&str], page: u64) -> Option<(u64, u64, Protection)> {
    let start = number(arguments.first()?)?;
    let length = number(arguments.get(1)?)?;
    let protection = Protection::parse(arguments.get(2)?)?;
    let (first, end) = pages(start, length, page)?;
    Some((first, end, protection))
}

const MREMAP_FIXED: u64 = 2;
const MREMAP_DONTUNMAP: u64 = 4;

/// The flags of a `mremap`, as names or as a number. `None` for a flag
/// this replay does not know: what the call did is then not known.
fn remap_flags(text: &str) -> Option<u64> {
    let mut bits = 0;
    for flag in text.split('|') {
        bits |= match flag.trim() {
            "MREMAP_MAYMOVE" => 1,
            "MREMAP_FIXED" => MREMAP_FIXED,
            "MREMAP_DONTUNMAP" => MREMAP_DONTUNMAP,
            other if other.starts_with(|character: char| character.is_ascii_digit()) => {
                number(other)?
            }
            _ => return None,
        };
    }
    (bits & !(1 | MREMAP_FIXED | MREMAP_DONTUNMAP) == 0).then_some(bits)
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

/// The calls that change what is mapped, or who shares it.
fn changes_memory(name: &str) -> bool {
    matches!(
        name,
        "mmap"
            | "mmap2"
            | "mprotect"
            | "pkey_mprotect"
            | "munmap"
            | "mremap"
            | "brk"
            | "shmat"
            | "remap_file_pages"
            | "execve"
            | "execveat"
            | "clone"
            | "clone3"
            | "fork"
            | "vfork"
    )
}

/// Whether the flags of an `mmap` say there is no file: by name, or by
/// the bit (0x20 on x86_64 and arm64) when strace printed a number.
fn anonymous(flags: &str) -> bool {
    flags.split('|').any(|flag| {
        let flag = flag.trim();
        flag == "MAP_ANONYMOUS"
            || (flag.starts_with(|character: char| character.is_ascii_digit())
                && number(flag).is_some_and(|bits| bits & 0x20 != 0))
    })
}

/// The mapping grows downward when the page below it is touched
/// (`MAP_GROWSDOWN`, 0x100 on x86_64 and arm64): pages the trace has no
/// call for.
fn grows_down(flags: &str) -> bool {
    flags.split('|').any(|flag| {
        let flag = flag.trim();
        flag == "MAP_GROWSDOWN"
            || (flag.starts_with(|character: char| character.is_ascii_digit())
                && number(flag).is_some_and(|bits| bits & 0x100 != 0))
    })
}

/// The mapping is shared (`MAP_SHARED`, `MAP_SHARED_VALIDATE`): what is
/// written through it is in the file, and in every other mapping of it.
fn shared(flags: &str) -> bool {
    flags.split('|').any(|flag| {
        let flag = flag.trim();
        flag == "MAP_SHARED"
            || flag == "MAP_SHARED_VALIDATE"
            || (flag.starts_with(|character: char| character.is_ascii_digit())
                && number(flag).is_some_and(|bits| bits & 0x1 != 0))
    })
}

/// The replay of the memory changes over all threads.
struct Replay {
    spaces: Vec<Space>,
    /// Places in `spaces` that no thread runs in any more.
    free: Vec<usize>,
    space_of: HashMap<u32, usize>,
    backings: Vec<MemoryBacking>,
    backing_index: HashMap<MemoryBacking, u32>,
    budget: Budget,
    /// Event at which the work ran out.
    stopped_at: Option<usize>,
    /// Calls that change memory and were not understood, and the first.
    not_followed: u64,
    first_not_followed: Option<usize>,
    /// Calls that worked at an address that is no multiple of `page`:
    /// the memory was traced with smaller pages than the replay uses.
    off_page: u64,
    first_off_page: Option<usize>,
    /// The shared memory of a file, by a hash of its path. Two paths
    /// with one hash are taken for one file: that errs toward an alarm.
    shared_of_file: HashMap<u64, u32>,
    /// The size of a page in the traced kernel: every call changes
    /// whole pages of it.
    page: u64,
}

impl Replay {
    fn new(log_bytes: u64) -> Self {
        Self {
            page: PAGE,
            spaces: Vec::new(),
            free: Vec::new(),
            space_of: HashMap::new(),
            backings: Vec::new(),
            backing_index: HashMap::new(),
            budget: Budget {
                meter: Meter {
                    work_left: log_bytes
                        .saturating_mul(REPLAY_WORK_PER_BYTE)
                        .max(MIN_REPLAY_WORK),
                    exhausted: false,
                    runs_left: MAX_LIVE_RANGES,
                    runs_given_up: 0,
                },
                live: 0,
                max_live: MAX_LIVE_RANGES,
                dropped: 0,
                copies_left_out: 0,
                memories: Vec::new(),
            },
            stopped_at: None,
            not_followed: 0,
            first_not_followed: None,
            off_page: 0,
            first_off_page: None,
            shared_of_file: HashMap::new(),
        }
    }

    /// The index of `backing`, held once.
    fn backing(&mut self, backing: MemoryBacking) -> u32 {
        if let Some(index) = self.backing_index.get(&backing) {
            return *index;
        }
        let index = u32::try_from(self.backings.len()).unwrap_or(u32::MAX);
        self.backings.push(backing.clone());
        self.backing_index.insert(backing, index);
        index
    }

    /// The memory behind a new mapping of a file or a shared mapping:
    /// that of the file, by its path, whether or not it is deleted by
    /// now; a new one for anonymous memory, and for a descriptor with
    /// no path.
    fn shared_memory(&mut self, backing: &MemoryBacking) -> u32 {
        use std::hash::{Hash, Hasher};
        let path = match backing {
            MemoryBacking::File(path) | MemoryBacking::DeletedFile(path) => Some((0u8, path)),
            MemoryBacking::Memfd(name) => Some((1u8, name)),
            MemoryBacking::Anonymous | MemoryBacking::Heap | MemoryBacking::Unknown => None,
        };
        let key = path.map(|path| {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            path.hash(&mut hasher);
            hasher.finish()
        });
        if let Some(memory) = key.and_then(|key| self.shared_of_file.get(&key)).copied() {
            // Another mapping of the file.
            return memory;
        }
        let memory = self.new_shared_memory(SharedMemory::default());
        if let Some(key) = key {
            self.shared_of_file.insert(key, memory);
        }
        memory
    }

    fn new_shared_memory(&mut self, memory: SharedMemory) -> u32 {
        self.budget.memories.push(memory);
        u32::try_from(self.budget.memories.len() - 1).unwrap_or(u32::MAX)
    }

    fn without_file(&self, backing: u32) -> bool {
        self.backings
            .get(backing as usize)
            .is_some_and(MemoryBacking::without_file)
    }

    /// A place for a new address space.
    fn new_space(&mut self, space: Space) -> usize {
        match self.free.pop() {
            Some(index) => {
                self.spaces[index] = space;
                index
            }
            None => {
                self.spaces.push(space);
                self.spaces.len() - 1
            }
        }
    }

    /// Thread `tid` runs in `space` from now on.
    fn enter(&mut self, tid: u32, space: usize) {
        self.spaces[space].threads = self.spaces[space].threads.saturating_add(1);
        if let Some(old) = self.space_of.insert(tid, space) {
            self.left(old);
        }
    }

    /// One thread fewer runs in `space`. A space no thread runs in is
    /// forgotten: nothing can change it or ask about it again.
    fn left(&mut self, space: usize) {
        let threads = &mut self.spaces[space].threads;
        *threads = threads.saturating_sub(1);
        if *threads == 0 {
            // Ranges that another space holds too stay counted, and
            // are gone with the last space that holds them.
            if Arc::strong_count(&self.spaces[space].ranges.0) == 1 {
                let ranges = self.spaces[space].ranges.len();
                self.budget.live = self.budget.live.saturating_sub(ranges);
            }
            self.spaces[space] = Space::default();
            self.free.push(space);
        }
    }

    /// Thread `tid` ended.
    fn ended(&mut self, tid: u32) {
        if let Some(space) = self.space_of.remove(&tid) {
            self.left(space);
        }
    }

    /// Thread `by` ran `execve` and took over the id `tid` of its
    /// process: a new program runs under `tid`, in a new address space
    /// with nothing known, and the id `by` is gone. The line that says
    /// so is enough: the `execve` itself is in two halves in two logs
    /// and may not be read.
    fn superseded(&mut self, tid: u32, by: u32, ended: bool) {
        let space = self.new_space(Space::default());
        self.enter(tid, space);
        if by != tid && ended {
            self.ended(by);
        }
    }

    fn space(&mut self, tid: u32) -> usize {
        if let Some(space) = self.space_of.get(&tid) {
            return *space;
        }
        let space = self.new_space(Space::default());
        self.enter(tid, space);
        space
    }

    /// A new thread or process: `clone`, `clone3`, `fork`, `vfork`.
    fn created(&mut self, parent: u32, call: &Call) -> Option<()> {
        let child = returned(call).filter(|child| *child > 0 && *child <= u32::MAX as u64)?;
        let child = child as u32;
        let shares = match call.name.as_str() {
            "vfork" => true,
            "fork" => false,
            _ => clone_flags(&call.arguments)?
                .split('|')
                .any(|flag| flag.trim() == "CLONE_VM"),
        };
        let parent_space = self.space(parent);
        let space = if shares {
            parent_space
        } else {
            // The new process holds the ranges of its parent until one
            // of them changes them: a fork costs nothing before. Each
            // then has its own mapping of each shared memory its parent
            // has, which `Space::own` sees when it copies.
            let copy = Space {
                threads: 0,
                ..self.spaces[parent_space].clone()
            };
            self.new_space(copy)
        };
        self.enter(child, space);
        Some(())
    }

    /// Whether a call that changed memory names or returns an address
    /// that is no multiple of the page size. The kernel refuses such a
    /// `mprotect`, `munmap` or `mremap` for its arguments (`EINVAL`,
    /// which is not followed) and returns no such address from `mmap`
    /// or `mremap`: the size the replay uses is larger than the one
    /// that was traced, and a call it rounds to its own pages can cover
    /// a page the real call left alone.
    fn off_page(&self, call: &Call) -> bool {
        let off = |address: Option<u64>| address.is_some_and(|address| address % self.page != 0);
        let named = || {
            split_top_level(&call.arguments)
                .first()
                .and_then(|address| number(address))
        };
        match call.name.as_str() {
            "mmap" | "mmap2" => off(returned(call)),
            "mprotect" | "pkey_mprotect" | "munmap" => off(named()),
            "mremap" => off(named()) || off(returned(call)),
            _ => false,
        }
    }

    /// The memory effect of `call` and the alarms it raises.
    fn apply(
        &mut self,
        index: usize,
        tid: u32,
        time_us: Option<u64>,
        call: &Call,
        alarms: &mut Vec<Alarm>,
    ) -> Option<MemoryEffect> {
        if !changes_memory(&call.name) {
            return None;
        }
        let failed = match &call.result {
            CallResult::Value { .. } => None,
            // A `mprotect` goes through the areas it names one after
            // the other, and one that fails at a hole, or at an area
            // that may not have the protection, has changed the areas
            // before it. One refused for its arguments (`EINVAL`) has
            // changed nothing.
            CallResult::Error { errno, .. }
                if matches!(call.name.as_str(), "mprotect" | "pkey_mprotect") =>
            {
                match errno.as_str() {
                    "ENOMEM" => Some("ENOMEM"),
                    "EACCES" => Some("EACCES"),
                    "EPERM" => Some("EPERM"),
                    _ => return None,
                }
            }
            // The call failed, or did not return: nothing changed.
            _ => return None,
        };
        if self.off_page(call) {
            self.off_page += 1;
            self.first_off_page.get_or_insert(index);
        }
        if self.budget.exhausted() {
            self.alarms_without_history(index, tid, time_us, call, failed, alarms);
            return None;
        }
        let before = alarms.len();
        let effect = self.apply_call(index, tid, time_us, call, failed, alarms);
        if self.budget.exhausted() {
            // The call was not followed to its end: what it found is
            // not the whole of it.
            alarms.truncate(before);
            self.stopped_at = Some(index);
            self.alarms_without_history(index, tid, time_us, call, failed, alarms);
            return None;
        }
        match effect {
            Some(effect) => effect,
            None => {
                self.not_followed += 1;
                self.first_not_followed.get_or_insert(index);
                // A `mmap` that returned and was not followed (a huge
                // page size no kernel has) still tells by its own
                // arguments that it maps write and execute at once.
                if failed.is_none() && matches!(call.name.as_str(), "mmap" | "mmap2") {
                    self.alarms_without_history(index, tid, time_us, call, failed, alarms);
                }
                None
            }
        }
    }

    /// The alarms of a call that the call alone tells, once the replay
    /// has stopped: pages mapped or set writable and executable at
    /// once, and executable pages mapped with no file behind them.
    /// Whether pages made executable were written before is not known
    /// any more.
    fn alarms_without_history(
        &mut self,
        index: usize,
        tid: u32,
        time_us: Option<u64>,
        call: &Call,
        failed: Option<&'static str>,
        alarms: &mut Vec<Alarm>,
    ) {
        let arguments = split_top_level(&call.arguments);
        let mut kinds = Vec::new();
        let (first, end, protection, backing, mapped_by) = match call.name.as_str() {
            "mmap" | "mmap2" => {
                // A call that was followed keeps the length of the huge
                // page its flags name; one that was not (a size no
                // kernel has) has the length the call gave.
                let Some((first, end, protection, backing)) =
                    mapping(call, &arguments, self.page)
                        .or_else(|| mapping_sized(call, &arguments, self.page, false))
                else {
                    return;
                };
                if protection.execute && protection.write {
                    kinds.push(AlarmKind::WritableAndExecutable);
                }
                if protection.execute && backing.without_file() {
                    kinds.push(AlarmKind::ExecutableWithoutFile);
                }
                (first, end, protection, backing, Some(index))
            }
            "mprotect" | "pkey_mprotect" => {
                let Some((first, end, protection)) = protecting(&arguments, self.page) else {
                    return;
                };
                if protection.execute && protection.write {
                    kinds.push(AlarmKind::WritableAndExecutable);
                }
                (first, end, protection, MemoryBacking::Unknown, None)
            }
            _ => return,
        };
        if kinds.is_empty() {
            return;
        }
        let backing = self.backing(backing) as usize;
        alarms.push(Alarm {
            kinds,
            event: index,
            tid,
            time_us,
            start: first,
            length: end - first,
            protection,
            before: None,
            backing,
            mapped_by,
            call_failed: failed,
            shared_history: false,
        });
    }

    /// `None` when the call was not understood; `Some(None)` when it
    /// was and has no effect on the pages to show.
    fn apply_call(
        &mut self,
        index: usize,
        tid: u32,
        time_us: Option<u64>,
        call: &Call,
        failed: Option<&'static str>,
        alarms: &mut Vec<Alarm>,
    ) -> Option<Option<MemoryEffect>> {
        let arguments = split_top_level(&call.arguments);
        let by = u32::try_from(index).ok();
        match call.name.as_str() {
            "execve" | "execveat" => {
                // A new program: a new address space with nothing known.
                let space = self.new_space(Space::default());
                self.enter(tid, space);
                Some(None)
            }
            "clone" | "clone3" | "fork" | "vfork" => self.created(tid, call).map(|()| None),
            "mmap" | "mmap2" => {
                let (first, end, protection, backing) = mapping(call, &arguments, self.page)?;
                // The mapping grows downward when the page below it is
                // touched, with no call. Those pages are not followed:
                // the pages named are mapped as for any call, and the
                // call is counted.
                if arguments.get(3).is_some_and(|flags| grows_down(flags)) {
                    self.not_followed += 1;
                    self.first_not_followed.get_or_insert(index);
                }
                let without_file = backing.without_file();
                let flags_shared = arguments.get(3).is_some_and(|flags| shared(flags));
                // The pages of a file are one memory whether they are
                // mapped shared or private: what a shared mapping
                // writes is what a private one shows until it writes
                // the page itself. A shared anonymous mapping is a
                // memory of its own.
                let memory = (flags_shared
                    || matches!(
                        backing,
                        MemoryBacking::File(_)
                            | MemoryBacking::DeletedFile(_)
                            | MemoryBacking::Memfd(_)
                    ))
                .then(|| self.shared_memory(&backing));
                let private = memory.is_some() && !flags_shared;
                let offset = if memory.is_some() {
                    mapping_offset(call, &arguments)
                } else {
                    0
                };
                let backing = self.backing(backing);
                let space = self.space(tid);
                let mut kinds = Vec::new();
                if protection.execute && protection.write {
                    kinds.push(AlarmKind::WritableAndExecutable);
                }
                // Memory that another mapping made writable, or
                // executable, before this one, at these pages.
                let mut shared_history = false;
                if let Some(history) =
                    memory.and_then(|memory| self.budget.memories.get_mut(memory as usize))
                {
                    let to = offset.saturating_add(end - first);
                    history.mapped_again(offset, to, &mut self.budget.meter);
                    let (writable_and_executable, writable_to_executable) =
                        history.takes(offset, to, protection, private, &mut self.budget.meter);
                    if writable_and_executable && kinds.is_empty() {
                        kinds.push(AlarmKind::WritableAndExecutable);
                        shared_history = true;
                    }
                    if writable_to_executable {
                        kinds.push(AlarmKind::WritableToExecutable);
                        shared_history = true;
                    }
                }
                if protection.execute && without_file {
                    kinds.push(AlarmKind::ExecutableWithoutFile);
                }
                if !kinds.is_empty() {
                    alarms.push(Alarm {
                        kinds,
                        event: index,
                        tid,
                        time_us,
                        start: first,
                        length: end - first,
                        protection,
                        before: None,
                        backing: backing as usize,
                        mapped_by: Some(index),
                        call_failed: None,
                        shared_history,
                    });
                }
                self.spaces[space].map(
                    first,
                    end,
                    Range {
                        end,
                        protection,
                        backing,
                        were_writable: protection.write,
                        ever_written: protection.write,
                        mapped_by: by,
                        shared: memory,
                        offset,
                        private,
                    },
                    &mut self.budget,
                );
                Some(Some(MemoryEffect {
                    operation: "map",
                    start: first,
                    length: end - first,
                    protection: Some(protection),
                    backing: Some(backing as usize),
                }))
            }
            "mprotect" | "pkey_mprotect" => {
                let (first, end, protection) = protecting(&arguments, self.page)?;
                // The call also changes pages it does not name, to the
                // end of a mapping that grows (a stack). Which those
                // are is not followed: the pages named change as for
                // any call, and the call is counted.
                if arguments.get(2).is_some_and(|flags| grows(flags)) {
                    self.not_followed += 1;
                    self.first_not_followed.get_or_insert(index);
                }
                let unknown = self.backing(MemoryBacking::Unknown);
                let heap = self.backing(MemoryBacking::Heap);
                let space_index = self.space(tid);
                let Some(keys) = self.spaces[space_index].cut(first, end, &mut self.budget) else {
                    return Some(None);
                };
                // A space that another holds too gets its copy before
                // the ranges are read: the copy marks the pages both
                // map as mapped more than once, which the alarm below
                // asks about.
                if !keys.is_empty() && self.spaces[space_index].own(&mut self.budget).is_none() {
                    return Some(None);
                }

                let mut kinds = Vec::new();
                if protection.execute && protection.write {
                    kinds.push(AlarmKind::WritableAndExecutable);
                }
                // A call refused with `EACCES` for a write (without
                // execute) was refused at a shared mapping of a file
                // that was not opened for writing, and the call goes
                // over the areas in order: the areas before that one
                // are changed, that one and those after it are as they
                // were. The last range that can have been the one
                // refused at (of a file or a memory file, never made
                // writable by a call that succeeded) is the place from
                // where nothing is known to have changed. Shared or
                // private does not matter: a driver can take the right
                // to write away from a private mapping too (the BTF
                // file of the kernel), and a private mapping of an
                // ordinary file can always be written, so taking it
                // for the place can only pick one later than the real
                // one. Pages no traced call mapped, or a range with
                // something behind it the replay does not know, can be
                // the place too: then every range may have changed.
                // With execute in the request the kernel also refuses
                // at mappings of a file on a `noexec` mount, or for a
                // security module: the same. A security module can
                // also refuse at a mapping a successful call made
                // writable; no log shows that.
                let refused_from =
                    (failed == Some("EACCES") && protection.write && !protection.execute)
                        .then(|| {
                            let ranges = &self.spaces[space_index].ranges;
                            let mut cursor = first;
                            let mut hole = false;
                            for key in &keys {
                                if let Some(range) = ranges.get(key) {
                                    hole |= *key > cursor
                                        || matches!(
                                            self.backings.get(range.backing as usize),
                                            Some(MemoryBacking::Unknown) | None
                                        );
                                    cursor = range.end;
                                }
                            }
                            if hole || cursor < end {
                                return None;
                            }
                            keys.iter().copied().rev().find(|key| {
                                ranges.get(key).is_some_and(|range| {
                                    !range.ever_written
                                        && matches!(
                                            self.backings.get(range.backing as usize),
                                            Some(
                                                MemoryBacking::File(_)
                                                    | MemoryBacking::DeletedFile(_)
                                                    | MemoryBacking::Memfd(_)
                                            )
                                        )
                                })
                            })
                        })
                        .flatten();
                // One pass over the ranges the call covers: what they
                // were, and the pages between them that no traced call
                // mapped.
                let mut before: Vec<Protection> = Vec::new();
                let mut first_range: Option<Range> = None;
                let mut were_writable = false;
                // For ranges of shared memory: what the memory was
                // through any mapping of it at these pages.
                let mut shared_written = false;
                let mut shared_executable = false;
                // The pages of memories that the call changed.
                let mut memories: Vec<(u32, u64, u64, bool)> = Vec::new();
                let mut no_file = false;
                let mut gaps = Vec::new();
                let mut cursor = first;
                for key in &keys {
                    let Some(range) = self.spaces[space_index].ranges.get(key).copied() else {
                        continue;
                    };
                    if !before.contains(&range.protection) {
                        before.push(range.protection);
                    }
                    were_writable |= !range.protection.execute && range.were_writable;
                    let unchanged = refused_from.is_some_and(|from| *key >= from);
                    if let Some(memory) = range.shared {
                        let (from, to) = range.pages(*key, *key);
                        if let Some(history) = self.budget.memories.get(memory as usize) {
                            shared_written |= !range.protection.execute
                                && !range.were_writable
                                && history.written.touches(from, to);
                            shared_executable |= !range.private
                                && history.several.touches(from, to)
                                && history.several.meets(
                                    &history.executable,
                                    from,
                                    to,
                                    &mut self.budget.meter,
                                );
                        }
                        if !unchanged {
                            memories.push((memory, from, to, range.private));
                        }
                    }
                    first_range.get_or_insert(range);
                    if *key > cursor {
                        gaps.push((cursor, *key));
                    }
                    cursor = range.end;
                    // A call that failed changed the pages up to the
                    // place it failed at. `ENOMEM` is a hole, and the
                    // ranges before the first pages this replay does
                    // not know are before any hole. Any other range of
                    // a failed call may have changed or not: it keeps a
                    // protection without execute where it has one, so
                    // that making it executable later raises its alarm
                    // either way.
                    let changed = match failed {
                        None => true,
                        Some(error) => error == "ENOMEM" && gaps.is_empty(),
                    };
                    if !unchanged {
                        let set_protection =
                            changed || range.protection.execute || !protection.execute;
                        self.spaces[space_index].change(*key, &mut self.budget, |range| {
                            if set_protection {
                                range.protection = protection;
                            }
                            range.were_writable |= protection.write;
                            range.ever_written |= protection.write && failed.is_none();
                        });
                    }
                    no_file |= self.without_file(range.backing);
                }
                // The pages of the alarm: those the call named, or for
                // a call that failed those it may have changed.
                let known_end = cursor;
                if cursor < end {
                    gaps.push((cursor, end));
                }
                // Shared memory: writable while a mapping of it is or
                // was executable, or executable after a mapping of it
                // was writable.
                let mut shared_history = false;
                if protection.write && !protection.execute && shared_executable {
                    kinds.push(AlarmKind::WritableAndExecutable);
                    shared_history = true;
                }
                if protection.execute && (were_writable || shared_written) {
                    kinds.push(AlarmKind::WritableToExecutable);
                    shared_history |= shared_written;
                }
                for (memory, from, to, private) in memories {
                    if let Some(history) = self.budget.memories.get_mut(memory as usize) {
                        history.takes(from, to, protection, private, &mut self.budget.meter);
                    }
                }
                // Pages no traced call mapped: known from now on, with
                // what they held before unknown. A call that failed
                // leaves them unknown: the hole may be in them.
                let space = &mut self.spaces[space_index];
                if failed.is_none() {
                    for (gap_start, gap_end) in gaps {
                        let backing = match (space.heap_start, space.heap_end) {
                            (Some(heap_start), Some(heap_end))
                                if gap_start >= heap_start && gap_end <= heap_end =>
                            {
                                no_file = true;
                                heap
                            }
                            _ => unknown,
                        };
                        space.map(
                            gap_start,
                            gap_end,
                            Range {
                                end: gap_end,
                                protection,
                                backing,
                                were_writable: protection.write,
                                ever_written: protection.write,
                                mapped_by: None,
                                shared: None,
                                offset: 0,
                                private: false,
                            },
                            &mut self.budget,
                        );
                    }
                }
                space.join(first, end, Some((first, end)), &mut self.budget);
                if protection.execute && no_file {
                    kinds.push(AlarmKind::ExecutableWithoutFile);
                }
                let alarm_end = match failed {
                    Some(_) if first_range.is_some() => known_end,
                    _ => end,
                };
                let backing = first_range.map(|range| range.backing as usize);
                if !kinds.is_empty() {
                    alarms.push(Alarm {
                        kinds,
                        event: index,
                        tid,
                        time_us,
                        start: first,
                        length: alarm_end - first,
                        protection,
                        before: (!before.is_empty()).then(|| {
                            before
                                .iter()
                                .map(|protection| protection.text())
                                .collect::<Vec<_>>()
                                .join(",")
                        }),
                        backing: backing.unwrap_or(unknown as usize),
                        mapped_by: first_range
                            .and_then(|range| range.mapped_by)
                            .map(|event| event as usize),
                        call_failed: failed,
                        shared_history,
                    });
                }
                if failed.is_some() {
                    return Some(None);
                }
                Some(Some(MemoryEffect {
                    operation: "protect",
                    start: first,
                    length: end - first,
                    protection: Some(protection),
                    backing,
                }))
            }
            "munmap" => {
                let start = number(arguments.first()?)?;
                let length = number(arguments.get(1)?)?;
                let (first, end) = pages(start, length, self.page)?;
                let space = self.space(tid);
                self.spaces[space].unmap(first, end, &mut self.budget);
                Some(Some(MemoryEffect {
                    operation: "unmap",
                    start: first,
                    length: end - first,
                    protection: None,
                    backing: None,
                }))
            }
            "mremap" => {
                let old = number(arguments.first()?)?;
                let page = self.page;
                let old_length = round_up(number(arguments.get(1)?)?, page)?;
                let new_length = round_up(number(arguments.get(2)?)?, page)?;
                let flags = remap_flags(arguments.get(3)?)?;
                let new = returned(call)?;
                if old % page != 0 || new % page != 0 || new_length == 0 {
                    return None;
                }
                let old_end = old.checked_add(old_length)?;
                let new_end = new.checked_add(new_length)?;
                let space_index = self.space(tid);
                let space = &mut self.spaces[space_index];
                let budget = &mut self.budget;
                let mut effect = MemoryEffect {
                    operation: "move",
                    start: new,
                    length: new_length,
                    protection: None,
                    backing: None,
                };
                // The pages the call maps that were not mapped by it
                // before: a second mapping, or what a mapping grew by.
                let mut more: Option<(u64, Range)> = None;
                if old_length == 0 {
                    // A second mapping of the same shared pages. The
                    // old one stays. The kernel makes it one area with
                    // the protection of the area at `old`, as long as
                    // the call asks. Where the old pages are not known,
                    // the new ones are not either.
                    effect.operation = "map";
                    let Some((first_start, first)) =
                        space.find(old).map(|(start, range)| (start, *range))
                    else {
                        space.unmap(new, new_end, budget);
                        return Some(Some(effect));
                    };
                    let (memory, offset) = match first.shared {
                        Some(memory) => (memory, first.offset.saturating_add(old - first_start)),
                        None => {
                            // The kernel does this for shared memory
                            // only, and the replay did not know these
                            // pages as shared (mapped before the trace,
                            // or by a call whose flags were not read).
                            // They are shared memory from here on, with
                            // a history that is not known: it counts as
                            // written. Their place in it is their
                            // address.
                            let source_end = old.saturating_add(new_length);
                            let keys: Vec<u64> = space
                                .ranges
                                .range(first_start..source_end)
                                .map(|(start, _)| *start)
                                .collect();
                            if !budget.work(keys.len() as u64 + 1) {
                                return Some(None);
                            }
                            let memory = u32::try_from(budget.memories.len()).unwrap_or(u32::MAX);
                            let mut history = SharedMemory::default();
                            for key in keys {
                                let Some(range) = space.ranges.get(&key).copied() else {
                                    continue;
                                };
                                if range.shared.is_some() {
                                    continue;
                                }
                                let (from, to) = (key, range.end);
                                history.written.add(from, to, &mut budget.meter);
                                if range.protection.execute {
                                    history.executable.add(from, to, &mut budget.meter);
                                }
                                space.change(key, budget, |range| {
                                    range.shared = Some(memory);
                                    range.offset = key;
                                });
                            }
                            budget.memories.push(history);
                            (memory, old)
                        }
                    };
                    let second = Range {
                        end: new_end,
                        mapped_by: by,
                        shared: Some(memory),
                        offset,
                        ..first
                    };
                    space.map(new, new_end, second, budget);
                    effect.protection = Some(second.protection);
                    effect.backing = Some(second.backing as usize);
                    more = Some((new, second));
                } else if new == old {
                    // In place: the end moves. What the mapping grows
                    // by is of the kind of its end.
                    if new_length < old_length {
                        space.unmap(new_end, old_end, budget);
                    } else if new_length > old_length {
                        match space
                            .find(old_end - 1)
                            .map(|(start, range)| (start, *range))
                        {
                            Some((start, range)) => {
                                let grown = Range {
                                    end: new_end,
                                    ..range.from(start, old_end)
                                };
                                space.map(old_end, new_end, grown, budget);
                                more = Some((old_end, grown));
                            }
                            None => space.unmap(old_end, new_end, budget),
                        }
                    }
                } else {
                    // To another place: each range goes with its own
                    // history. The old pages stay mapped, and empty,
                    // with `MREMAP_DONTUNMAP`.
                    let moved_end = old + old_length.min(new_length);
                    let Some(keys) = space.cut(old, moved_end, budget) else {
                        return Some(None);
                    };
                    let moved: Vec<(u64, Range)> = keys
                        .iter()
                        .filter_map(|key| space.ranges.get(key).map(|range| (*key, *range)))
                        .collect();
                    if flags & MREMAP_DONTUNMAP == 0 {
                        space.unmap(old, old_end, budget);
                    } else {
                        // The old pages stay mapped: for shared memory
                        // they are a second mapping of it.
                        for (start, range) in &moved {
                            if let Some(history) = range
                                .shared
                                .and_then(|memory| budget.memories.get_mut(memory as usize))
                            {
                                let (from, to) = range.pages(*start, *start);
                                history.several_at(from, to, &mut budget.meter);
                            }
                        }
                    }
                    space.unmap(new, new_end, budget);
                    let mut last = None;
                    for (start, range) in moved {
                        let (to, to_end) = (start - old + new, range.end - old + new);
                        space.map(
                            to,
                            to_end,
                            Range {
                                end: to_end,
                                ..range
                            },
                            budget,
                        );
                        last = (range.end == moved_end).then_some((start, range));
                    }
                    // What the mapping grew by is of the kind of its
                    // end.
                    if let (true, Some((start, range))) = (new_length > old_length, last) {
                        let grown = Range {
                            end: new_end,
                            ..range.from(start, moved_end)
                        };
                        space.map(new + old_length, new_end, grown, budget);
                        more = Some((new + old_length, grown));
                    }
                }
                // More pages of shared memory are mapped: the next
                // pages of the file, or the same pages a second time.
                // They can be mapped elsewhere too, so they are what
                // the memory is: writable while a mapping of it is or
                // was executable, or executable after one was writable.
                if let Some((start, range)) = more
                    && let Some(history) = range
                        .shared
                        .and_then(|memory| budget.memories.get_mut(memory as usize))
                {
                    let (from, to) = range.pages(start, start);
                    history.several_at(from, to, &mut budget.meter);
                    let (writable_and_executable, writable_to_executable) =
                        history.takes(from, to, range.protection, range.private, &mut budget.meter);
                    let mut kinds = Vec::new();
                    if writable_and_executable {
                        kinds.push(AlarmKind::WritableAndExecutable);
                    }
                    if writable_to_executable {
                        kinds.push(AlarmKind::WritableToExecutable);
                    }
                    if !kinds.is_empty() {
                        alarms.push(Alarm {
                            kinds,
                            event: index,
                            tid,
                            time_us,
                            start,
                            length: range.end - start,
                            protection: range.protection,
                            before: None,
                            backing: range.backing as usize,
                            mapped_by: range.mapped_by.map(|event| event as usize),
                            call_failed: None,
                            shared_history: true,
                        });
                    }
                }
                Some(Some(effect))
            }
            "brk" => {
                let page = self.page;
                let now = returned(call)?;
                let heap = self.backing(MemoryBacking::Heap);
                let space_index = self.space(tid);
                let space = &mut self.spaces[space_index];
                let heap_start = *space.heap_start.get_or_insert(now);
                let old_end = space.heap_end.unwrap_or(heap_start);
                space.heap_end = Some(now);
                // The kernel maps from the end of the last page of the
                // old heap to the end of the last page of the new one:
                // a break that moves within a page maps nothing.
                let (first, end) = (round_up(old_end, page)?, round_up(now, page)?);
                if end > first {
                    let protection = Protection {
                        read: true,
                        write: true,
                        execute: false,
                    };
                    // The heap is one mapping that grows: its pages are
                    // tied to the first call that grew it.
                    let mapped_by = space.heap_event.or(by);
                    space.heap_event = mapped_by;
                    space.map(
                        first,
                        end,
                        Range {
                            end,
                            protection,
                            backing: heap,
                            were_writable: true,
                            ever_written: true,
                            mapped_by,
                            shared: None,
                            offset: 0,
                            private: false,
                        },
                        &mut self.budget,
                    );
                    return Some(Some(MemoryEffect {
                        operation: "heap",
                        start: first,
                        length: end - first,
                        protection: Some(protection),
                        backing: Some(heap as usize),
                    }));
                }
                if end < first {
                    space.unmap(end, first, &mut self.budget);
                }
                Some(None)
            }
            // `shmat` and anything else that maps memory in a way this
            // replay does not follow.
            _ => None,
        }
    }

    /// The traced mapping that holds `address` in the space of `tid`.
    fn memory_at(&self, tid: u32, address: u64) -> Option<FrameMemory> {
        if self.budget.exhausted() {
            return None;
        }
        let space = self.space_of.get(&tid)?;
        let (start, range) = self.spaces[*space].find(address)?;
        Some(FrameMemory {
            start,
            protection: range.protection,
            backing: range.backing as usize,
            // Shared memory was writable once any mapping of it was.
            were_writable: range.were_writable
                || range
                    .shared
                    .and_then(|memory| self.budget.memories.get(memory as usize))
                    .is_some_and(|history| {
                        // The page the address is in.
                        let at = range
                            .pages(start, (address & !(self.page - 1)).max(start))
                            .0;
                        let (from, to) = (at, at.saturating_add(self.page));
                        history.several.touches(from, to) && history.written.touches(from, to)
                    }),
            mapped_by: range.mapped_by.map(|event| event as usize),
        })
    }
}

/// A file offset to the static address of the byte there, through the
/// `PT_LOAD` table. An error when no segment, or more than one, holds
/// the offset in the file.
///
/// The offset just after the last byte of an executable segment counts
/// as in it when no segment holds it: it is where a call made by the
/// last instruction of the segment returns to, and a frame can be
/// there (a program whose last instruction is `syscall`).
pub fn static_address_of_offset(image: &ModuleImage, offset: u64) -> Result<u64, &'static str> {
    let segments = &image.layout.segments;
    // Every frame of a log is looked for in every segment: a file is
    // taken with as many as the loader of a process takes.
    if segments.len() > crate::resolve::MAX_SEGMENTS {
        return Err("too_many_segments");
    }
    let mut holders = segments.iter().filter(|segment| {
        offset >= segment.file_offset && offset - segment.file_offset < segment.file_size
    });
    let first = match holders.next() {
        Some(first) => first,
        None => {
            let mut ends = segments.iter().filter(|segment| {
                segment.executable
                    && segment.file_size > 0
                    && segment.file_offset.checked_add(segment.file_size) == Some(offset)
            });
            let end = ends.next().ok_or("outside_segments")?;
            if ends.next().is_some() {
                return Err("ambiguous_offset");
            }
            end
        }
    };
    if holders.next().is_some() {
        return Err("ambiguous_offset");
    }
    first
        .address
        .checked_add(offset - first.file_offset)
        .ok_or("outside_segments")
}

/// An address as the file states it, to itself when a segment of the
/// file holds it in its bytes. An error when none does, or more than one.
///
/// This is how a strace built with libdw prints a frame. Where a file is
/// loaded at the address of its bytes it is the offset as well.
pub fn static_address_of_address(image: &ModuleImage, address: u64) -> Result<u64, &'static str> {
    let segments = &image.layout.segments;
    if segments.len() > crate::resolve::MAX_SEGMENTS {
        return Err("too_many_segments");
    }
    let mut holders = segments.iter().filter(|segment| {
        address >= segment.address && address - segment.address < segment.file_size
    });
    if holders.next().is_none() {
        // As for an offset: the address just after the last byte of an
        // executable segment is where a call made by its last instruction
        // returns to, and the innermost frame can be there.
        let mut ends = segments.iter().filter(|segment| {
            segment.executable
                && segment.file_size > 0
                && segment.address.checked_add(segment.file_size) == Some(address)
        });
        ends.next().ok_or("outside_segments")?;
        return if ends.next().is_some() {
            Err("ambiguous_offset")
        } else {
            Ok(address)
        };
    }
    if holders.next().is_some() {
        return Err("ambiguous_offset");
    }
    Ok(address)
}

/// The most segments searched, with a comma for thousands as the help
/// writes it.
fn segment_limit_text() -> String {
    let digits = crate::resolve::MAX_SEGMENTS.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// A module's file while frames are placed in it.
struct Loaded {
    file: TraceFile,
    frames: u64,
    /// Frames of calls made before the file last changed.
    changed_frames: u64,
    /// Frames not placed because the file has more loadable segments
    /// than are searched.
    too_many_segments: u64,
    /// Frames whose strace name disagrees with the file.
    disagreements: u64,
    agreements: u64,
    first_disagreement: Option<String>,
    /// Of the disagreements, frames at an offset in no segment.
    outside: u64,
    /// Frames whose strace name the file does not have.
    absent: u64,
    first_absent: Option<String>,
    /// The functions of this file that frames are in, by their start:
    /// places in the report's list of functions.
    functions: HashMap<u64, u32>,
}

/// A name as a C compiler leaves it in a symbol table: one that strace
/// prints as it is, and that this file would hold as it is.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with("_Z")
        && !name.starts_with("_R")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'$' | b'@'))
}

/// Whether the kernel's spelling of a newline, `\012`, is in `path`. A
/// memory map writes a newline in a path that way, and a file can be
/// named with those four characters: the two cannot be told apart.
fn ambiguous_path(path: &str) -> bool {
    path.contains("\\012")
}

/// How the name strace printed for an address compares with the file.
enum NameCheck {
    Agrees,
    Disagrees(String),
    /// None of the file's symbol tables holds the name.
    Absent(String),
    /// Nothing to compare.
    Unchecked,
}

fn check_name(
    image: &ModuleImage,
    symbol: &str,
    offset: u64,
    value: u64,
    address: u64,
) -> NameCheck {
    // strace named the place with the file it found on the traced
    // machine. Where its name is a symbol of this file, the symbol must
    // start where strace says.
    let start = address.checked_sub(offset);
    match start.map(|start| image.symbols.name_starts_at(symbol, start)) {
        Some(Some(true)) => NameCheck::Agrees,
        Some(Some(false)) | None => NameCheck::Disagrees(format!(
            "strace placed file offset {value:#x} at {symbol}+{offset:#x}, and this file has no {symbol} that starts {offset:#x} before {address:#x}"
        )),
        // The file does not have the name at all. strace can know
        // names this reader does not (separate debug files), so this
        // alone does not prove another file: it is counted and shown,
        // whether the file has another symbol at the place or none. A
        // C++ or Rust name is printed demangled and cannot be compared.
        Some(None) if plain_name(symbol) => {
            NameCheck::Absent(match image.symbols.lookup_name(address) {
                Some((here, _, here_offset)) => format!(
                    "strace named {symbol}+{offset:#x} where this file has {here}+{here_offset:#x}"
                ),
                None => format!("strace named {symbol}+{offset:#x} where this file has no symbol"),
            })
        }
        Some(None) => NameCheck::Unchecked,
    }
}

/// Turn a parsed log into a report: memory replayed, alarms raised,
/// frames placed in their files, files and endpoints listed.
pub fn build_trace_report(log: StraceLog, loader: &mut dyn TraceFileLoader) -> TraceReport {
    build_report(log, loader, MAX_LIVE_RANGES)
}

/// [`build_trace_report`] with the runs of pages of shared memory the
/// replay may hold set (a test gives a small one).
fn build_report(
    log: StraceLog,
    loader: &mut dyn TraceFileLoader,
    runs_limit: usize,
) -> TraceReport {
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
        logs_of_day,
        time_went_back,
        midnight_resolved,
        exec_ended,
        unread_logs,
        unread_bytes,
        unknown_memory_lines,
        frames_past_module_limit,
        module_limit,
        page_size,
        frame_addresses,
        unwinder_known,
    } = log;
    // A size no supported kernel has is not taken.
    let page_size = page_size
        .filter(|size| size.is_power_of_two() && (PAGE..=MAX_PAGE).contains(size))
        .unwrap_or(PAGE);
    let name_budget = trace_name_budget(bytes);
    let mut names_left = name_budget;
    let mut names_left_out = 0usize;

    let mut replay = Replay::new(bytes);
    replay.budget.meter.runs_left = runs_limit;
    replay.page = page_size;
    let mut alarms = Vec::new();
    let mut loaded: HashMap<Arc<str>, Loaded> = HashMap::new();
    let mut functions: Vec<TraceFunction> = Vec::new();
    let mut frames_past_function_limit = 0u64;
    let mut module_order: Vec<Arc<str>> = Vec::new();
    let mut ambiguous: HashMap<Arc<str>, u64> = HashMap::new();
    let mut ambiguous_order: Vec<Arc<str>> = Vec::new();
    let mut files: Vec<FileUse> = Vec::new();
    let mut file_index: HashMap<String, usize> = HashMap::new();
    let mut endpoints: Vec<EndpointUse> = Vec::new();
    let mut endpoint_index: HashMap<(String, String), usize> = HashMap::new();
    let mut threads: BTreeMap<u32, ThreadSummary> = BTreeMap::new();
    // (a thread that ran `execve`, the thread it went on as)
    let mut became: Vec<(u32, u32)> = Vec::new();
    // Lines that say a thread went on as another by `execve`, where the
    // log of that thread does not end in the call.
    let mut exec_unverified = 0u64;
    let started_us = events.iter().find_map(|event| event.time_us);
    let untimed_events = events
        .iter()
        .filter(|event| event.time_us.is_none())
        .count();

    // The earliest timed line of each thread. A thread whose earliest line is before the call
    // that made it means the times of the logs disagree: the clock went back, the recording ran
    // past midnight, or a log was changed.
    let mut first_time: HashMap<u32, u64> = HashMap::new();
    for event in &events {
        if let Some(time) = event.ordered_us.or(event.time_us) {
            let first = first_time.entry(event.tid).or_insert(time);
            *first = (*first).min(time);
        }
    }
    let mut started_before_creator = 0u64;
    let mut reports = Vec::with_capacity(events.len());
    for (index, event) in events.into_iter().enumerate() {
        let TraceEvent {
            tid,
            time_us,
            ordered_us,
            kind,
            mut frames,
            frames_dropped,
        } = event;
        let summary = threads.entry(tid).or_insert(ThreadSummary {
            tid,
            events: 0,
            end: None,
        });
        summary.events += 1;
        match &kind {
            // Another thread ran `execve` and goes on under this id:
            // that is the end of that thread, which has no line for it
            // in its own log.
            // The line is taken when the log of that thread ends in the
            // call: a log cut before it, or none, leaves calls of the
            // thread missing.
            EventKind::Superseded { by } if *by != tid => {
                if exec_ended.contains(by) {
                    became.push((*by, tid));
                } else {
                    exec_unverified += 1;
                }
            }
            EventKind::Exited { code } => summary.end = Some(format!("exited with {code}")),
            EventKind::Killed { signal } => summary.end = Some(format!("killed by {signal}")),
            _ => {}
        }

        // Frames are placed against the memory as it was when the call
        // was made, where they stand: no second copy of them is made.
        for place in &mut frames {
            let unresolved = |reason: &'static str| Some(FrameUnresolved { reason });
            match &place.module {
                // The reader left the frame out of the files looked at.
                _ if place.unresolved.is_some() => {}
                None => {
                    place.memory = replay.memory_at(tid, place.value).map(Box::new);
                    place.unresolved = unresolved("no_file");
                }
                // A memfd is shown as deleted; a real directory can be named
                // `/memfd:...`.
                Some(path) if place.deleted && path.starts_with("/memfd:") => {
                    place.unresolved = unresolved("no_file");
                }
                Some(_) if place.deleted => {
                    place.unresolved = unresolved("file_deleted");
                }
                // strace prints whole paths. Another one would be
                // opened from the directory this command runs in, which
                // is not where the traced program was.
                Some(path) if !path.starts_with('/') => {
                    place.unresolved = unresolved("path_relative");
                }
                Some(path) if ambiguous_path(path) => {
                    *ambiguous.entry(Arc::clone(path)).or_insert_with(|| {
                        ambiguous_order.push(Arc::clone(path));
                        0
                    }) += 1;
                    place.unresolved = unresolved("path_ambiguous");
                }
                Some(path) => {
                    let module = loaded.entry(Arc::clone(path)).or_insert_with(|| {
                        module_order.push(Arc::clone(path));
                        Loaded {
                            file: loader.load(path),
                            frames: 0,
                            changed_frames: 0,
                            too_many_segments: 0,
                            disagreements: 0,
                            agreements: 0,
                            first_disagreement: None,
                            outside: 0,
                            absent: 0,
                            first_absent: None,
                            functions: HashMap::new(),
                        }
                    });
                    module.frames += 1;
                    match &module.file.image {
                        None => {
                            place.unresolved = unresolved(match module.file.state {
                                "changed" => "file_changed",
                                "deleted" => "file_deleted",
                                "over_limit" => "file_over_limit",
                                "not_an_image" => "not_an_image",
                                _ => "file_unreadable",
                            });
                        }
                        Some(_)
                            if time_us.is_some_and(|time| {
                                time >= EPOCH_TIMES
                                    && module.file.changed_us.is_some_and(|changed| {
                                        changed.saturating_add(TICK_US) > time
                                    })
                            }) =>
                        {
                            module.changed_frames += 1;
                            place.unresolved = unresolved("file_changed");
                        }
                        Some(image) => match match frame_addresses {
                            FrameAddresses::FileOffset => {
                                static_address_of_offset(image, place.value)
                            }
                            FrameAddresses::StaticAddress => {
                                static_address_of_address(image, place.value)
                            }
                        } {
                            Err(reason) => {
                                // Code of a file runs from a segment the
                                // file loads: this file is not laid out
                                // as the traced one was.
                                if reason == "outside_segments" {
                                    module.disagreements += 1;
                                    module.outside += 1;
                                    module.first_disagreement.get_or_insert_with(|| {
                                        format!(
                                            "strace has a frame at file offset {:#x}, which is in no loadable segment of this file",
                                            place.value
                                        )
                                    });
                                }
                                if reason == "too_many_segments" {
                                    module.too_many_segments += 1;
                                }
                                place.unresolved = unresolved(reason);
                            }
                            Ok(address) => {
                                if let (Some(symbol), Some(offset)) =
                                    (&place.symbol, place.symbol_offset)
                                {
                                    match check_name(image, symbol, offset, place.value, address) {
                                        NameCheck::Agrees => module.agreements += 1,
                                        NameCheck::Disagrees(how) => {
                                            module.disagreements += 1;
                                            module.first_disagreement.get_or_insert(how);
                                        }
                                        NameCheck::Absent(how) => {
                                            module.absent += 1;
                                            module.first_absent.get_or_insert(how);
                                            place.tool_symbol_absent = true;
                                        }
                                        NameCheck::Unchecked => {}
                                    }
                                }
                                place.static_address = Some(address);
                                place.function = image.symbols.lookup_name(address).and_then(
                                    |(name, start, _)| {
                                        if let Some(held) = module.functions.get(&start) {
                                            return Some(*held);
                                        }
                                        if functions.len() >= MAX_TRACE_FUNCTIONS {
                                            frames_past_function_limit += 1;
                                            return None;
                                        }
                                        // The name is held once, and
                                        // counted once.
                                        let index = u32::try_from(functions.len()).ok()?;
                                        let bytes = name.len() as u64;
                                        let fits = bytes <= names_left;
                                        if fits {
                                            names_left -= bytes;
                                        } else {
                                            names_left_out += 1;
                                        }
                                        functions.push(TraceFunction {
                                            name: fits.then(|| name.to_string()),
                                            address: start,
                                            source: NameSource::ElfSymbols,
                                            name_left_out: !fits,
                                        });
                                        module.functions.insert(start, index);
                                        Some(index)
                                    },
                                );
                            }
                        },
                    }
                }
            }
        }

        let mut memory = None;
        match &kind {
            // Another thread of this process ran `execve`; it goes on
            // under this thread's id.
            EventKind::Superseded { by } => replay.superseded(tid, *by, exec_ended.contains(by)),
            EventKind::Exited { .. } | EventKind::Killed { .. } => replay.ended(tid),
            EventKind::Call(call) => {
                if matches!(call.name.as_str(), "clone" | "clone3" | "fork" | "vfork")
                    && let (Some(made_at), Some(child)) = (ordered_us.or(time_us), returned(call))
                    && let Ok(child) = u32::try_from(child)
                    && first_time.get(&child).is_some_and(|first| *first < made_at)
                {
                    started_before_creator += 1;
                }
                memory = replay.apply(index, tid, time_us, call, &mut alarms);
                record_uses(
                    index,
                    call,
                    &mut files,
                    &mut file_index,
                    &mut endpoints,
                    &mut endpoint_index,
                );
            }
            EventKind::Signal { .. } => {}
        }

        // The innermost frame is the system call wrapper of a library,
        // unless it is code with no file behind it: such code makes its
        // calls itself.
        let caller = frames.first().map(|innermost| {
            if innermost
                .unresolved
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
            tid,
            time_us,
            kind,
            frames,
            frames_dropped,
            caller,
            memory,
        });
    }

    // A file whose names disagree with strace's is not the traced file:
    // take back everything placed in it.
    if loaded.values().any(|module| module.disagreements > 0) {
        for report in &mut reports {
            for frame in &mut report.frames {
                if let Some(module) = &frame.module
                    && (frame.static_address.is_some()
                        || frame
                            .unresolved
                            .is_some_and(|why| why.reason == "outside_segments"))
                    && loaded
                        .get(module)
                        .is_some_and(|entry| entry.disagreements > 0)
                {
                    frame.static_address = None;
                    frame.function = None;
                    frame.tool_symbol_absent = false;
                    frame.unresolved = Some(FrameUnresolved {
                        reason: "file_mismatch",
                    });
                }
            }
        }
        // The functions of such a file go with its frames.
        drop_unused_functions(&mut reports, &mut functions);
        names_left_out = functions
            .iter()
            .filter(|function| function.name_left_out)
            .count();
    }

    let mut tool_symbols_absent = 0u64;
    let mut first_absent = None;
    let mut frames_too_many_segments = 0u64;
    let mut files_too_many_segments = 0u64;
    let mut modules: Vec<TraceModule> = Vec::with_capacity(module_order.len());
    for path in module_order {
        let Some(module) = loaded.remove(&path) else {
            continue;
        };
        let image = module.file.image.as_ref();
        let mismatch = module.disagreements > 0;
        let (state, detail) = if mismatch {
            (
                "mismatch",
                Some(if module.outside == 0 {
                    format!(
                        "this file is not the one that was traced: {} of {} frames named by strace disagree with its symbol table; {}",
                        module.disagreements,
                        module.disagreements + module.agreements,
                        module.first_disagreement.unwrap_or_default()
                    )
                } else {
                    format!(
                        "this file is not the one that was traced: of {} frames in it, {} are at an offset in no loadable segment of it and {} disagree with its symbol table; the first: {}",
                        module.frames,
                        module.outside,
                        module.disagreements - module.outside,
                        module.first_disagreement.unwrap_or_default()
                    ) + if frame_addresses == FrameAddresses::FileOffset && !unwinder_known {
                        "; if the log was written by a strace built with libdw, whose numbers are addresses, read it with `--unwinder libdw`"
                    } else {
                        ""
                    }
                }),
            )
        } else if module.too_many_segments > 0 {
            frames_too_many_segments += module.too_many_segments;
            files_too_many_segments += 1;
            (
                module.file.state,
                Some(format!(
                    "{} of the {} frames in this file are not placed: it has more loadable segments than are searched for a frame ({})",
                    module.too_many_segments,
                    module.frames,
                    segment_limit_text()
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
                    "the file changed after {} of the {} calls with a frame in it were made, or within {} ms before them; those frames are not placed",
                    module.changed_frames,
                    module.frames,
                    TICK_US / 1000
                )),
            )
        } else if module.absent > 0 {
            (
                module.file.state,
                Some(format!(
                    "strace named {} of the frames in this file with symbols it does not have, so it may not be the file that ran; the first: {}",
                    module.absent,
                    module.first_absent.clone().unwrap_or_default()
                )),
            )
        } else {
            (module.file.state, module.file.detail)
        };
        let absent = if mismatch { 0 } else { module.absent };
        if absent > 0 {
            tool_symbols_absent += absent;
            if first_absent.is_none() {
                first_absent = module.first_absent.map(|how| format!("in {path}, {how}"));
            }
        }
        modules.push(TraceModule {
            identity: (state == "read").then_some("unverified"),
            path: path.to_string(),
            state,
            detail,
            build_id: image.and_then(|image| image.build_id.clone()),
            symbols: image.map_or(0, |image| image.symbols.len()),
            frames: module.frames,
            tool_symbols_absent: absent,
            project: None,
        });
    }
    for path in ambiguous_order {
        modules.push(TraceModule {
            identity: None,
            frames: ambiguous.get(&path).copied().unwrap_or(0),
            path: path.to_string(),
            state: "path_ambiguous",
            detail: Some(
                FrameUnresolved {
                    reason: "path_ambiguous",
                }
                .detail()
                .to_string(),
            ),
            build_id: None,
            symbols: 0,
            tool_symbols_absent: 0,
            project: None,
        });
    }

    // Events with no time, in more than one thread: their order across the threads is not known.
    let untimed_in_threads = untimed_events > 0 && threads.len() > 1;
    let mut notes = Vec::new();
    if started_us.is_some_and(|time| time < EPOCH_TIMES) || started_us.is_none() {
        notes.push(
            "the log has no dates (record with `-ttt`), so a file that changed after the trace cannot be told from the traced one; only the names strace printed are checked against it".to_string(),
        );
    }
    if page_size != PAGE {
        notes.push(format!("memory is followed in pages of {page_size} bytes"));
    }
    if logs_of_day > 0 {
        let logs = if logs_of_day == 1 { "log" } else { "logs" };
        if midnight_resolved {
            notes.push(format!(
                "{logs_of_day} {logs} with times of day (-tt): the events are put in order on the assumption that the recording ran for less than a day, since a time of day does not tell one day from the next; if it ran longer they may be out of order in the replay. Record with -ttt for their order. The count of alarms may be incomplete"
            ));
        } else {
            notes.push(format!(
                "{logs_of_day} {logs} with times of day (-tt): a time of day does not tell one day from the next, so events that ran past midnight, or past a day, may be out of order in the replay; record with -ttt for their order. The count of alarms may be incomplete"
            ));
        }
    }
    if time_went_back > 0 {
        let lines = if time_went_back == 1 { "line" } else { "lines" };
        notes.push(format!(
            "{time_went_back} {lines} with a time before the line before them in their log: the recording ran past midnight, the clock went back, or the log was changed, so the order of the events after them is not known. The count of alarms may be incomplete"
        ));
    }
    if exec_unverified > 0 {
        let lines = if exec_unverified == 1 {
            "line says"
        } else {
            "lines say"
        };
        notes.push(format!(
            "{exec_unverified} {lines} that a thread went on as another by `execve`, but the log of that thread is not there or does not end in an execve that did not return: the log may be cut, and calls of that thread are missing. The count of alarms may be incomplete"
        ));
    }
    if started_before_creator > 0 {
        let threads = if started_before_creator == 1 {
            "thread starts before the call that created it"
        } else {
            "threads start before the calls that created them"
        };
        notes.push(format!(
            "{started_before_creator} {threads}: the clock went back, the recording ran past midnight, or the log was changed, so the order of their events is not known. The count of alarms may be incomplete"
        ));
    }
    if untimed_in_threads {
        notes.push(format!(
            "events have no time in a trace of {} threads: the order of events across the threads is not known (record with -ttt). The count of alarms may be incomplete",
            threads.len()
        ));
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
            "reading stopped at the limit of {} MiB of log: {unread_logs} logs were not read, or not to their end, about {unread_bytes} bytes by the sizes of the files; the trace is of what was read, lowest thread ids first",
            limit >> 20
        ));
    }
    if frames_too_many_segments > 0 {
        let files = if files_too_many_segments == 1 {
            "a file".to_string()
        } else {
            format!("{files_too_many_segments} files")
        };
        notes.push(format!(
            "{frames_too_many_segments} stack frames are in {files} with more loadable segments than are searched for a frame ({}): they are not placed and show the number strace printed only",
            segment_limit_text()
        ));
    }
    if frames_past_module_limit > 0 {
        notes.push(format!(
            "{frames_past_module_limit} stack frames are in files past the limit of {module_limit} files for one trace: their paths were not kept and they are not placed"
        ));
    }
    if frames_past_function_limit > 0 {
        notes.push(format!(
            "{frames_past_function_limit} stack frames are in functions past the limit of {MAX_TRACE_FUNCTIONS} functions for one trace: they show the static address only"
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
    if unknown_memory_lines > 0 {
        notes.push(format!(
            "{unknown_memory_lines} of the lines not understood name a call that changes memory or starts a program; the alarms may be incomplete"
        ));
    }
    if names_left_out > 0 {
        notes.push(frame_names_left_out_note(names_left_out, name_budget));
    }
    if let Some(event) = replay.stopped_at {
        notes.push(format!(
            "the memory changes are followed up to event {event} only: the calls of this trace cover more ranges of memory than are followed for a log of its size; after that event a call that maps or sets memory writable and executable at once, or maps executable memory with no file, still raises its alarm, an alarm for written memory made executable is missing, and frames are not tied to a mapping"
        ));
    }
    if replay.budget.dropped > 0 {
        notes.push(format!(
            "{} memory changes were not tracked: more than {MAX_LIVE_RANGES} ranges of memory were mapped at one time, all processes together",
            replay.budget.dropped
        ));
    }
    if replay.budget.meter.runs_given_up > 0 {
        notes.push(format!(
            "{} sets of pages of shared memory went past {MAX_LIVE_RANGES} runs of pages held for all of them: each counts as all of its pages from then on, so an alarm marked `shared_history` can name pages that were never written, executable or mapped twice",
            replay.budget.meter.runs_given_up
        ));
    }
    if replay.budget.copies_left_out > 0 {
        notes.push(format!(
            "{} forked processes start with no memory known (the child, or the parent when it changes its memory before the child does): more than {MAX_LIVE_RANGES} ranges of memory were mapped at one time, all processes together; what such a process does to memory it had from the process it forked from raises no alarm",
            replay.budget.copies_left_out
        ));
    }
    if replay.not_followed > 0 {
        notes.push(format!(
            "{} calls that change memory were not followed (the first is event {}): `shmat`, `remap_file_pages`, a `mmap` with `MAP_GROWSDOWN` below the pages it maps, a `mmap` with a huge page size no kernel has, a `mprotect` with `PROT_GROWSDOWN` or `PROT_GROWSUP` beyond the pages it names, or arguments that were not understood; the alarms may be incomplete",
            replay.not_followed,
            replay.first_not_followed.unwrap_or(0)
        ));
    }
    if replay.off_page > 0 {
        notes.push(format!(
            "{} calls that change memory name an address that is not a multiple of {} bytes (the first is event {}): the memory was traced with smaller pages than the size given, so calls are followed over pages they did not change; the alarms may be incomplete",
            replay.off_page,
            replay.page,
            replay.first_off_page.unwrap_or(0)
        ));
    }
    if tool_symbols_absent > 0 {
        notes.push(format!(
            "strace named {tool_symbols_absent} frames with symbols their files do not have: {}; those files may not be the ones that ran",
            first_absent.unwrap_or_default()
        ));
    }

    for (thread, first) in became {
        if let Some(summary) = threads.get_mut(&thread)
            && summary.end.is_none()
        {
            summary.end = Some(format!("went on as thread {first} by execve"));
        }
    }

    TraceReport {
        started_us,
        threads: threads.into_values().collect(),
        events: reports,
        alarms,
        page_size,
        replay_stopped_at: replay.stopped_at,
        alarms_incomplete: replay.stopped_at.is_some()
            || replay.budget.dropped > 0
            || replay.budget.copies_left_out > 0
            || replay.not_followed > 0
            || replay.off_page > 0
            || unknown_memory_lines > 0
            || dropped_events > 0
            || long_lines > 0
            || undecodable_lines > 0
            || text_limit_reached.is_some()
            || dropped_logs > 0
            || logs_of_day > 0
            || exec_unverified > 0
            || time_went_back > 0
            || started_before_creator > 0
            || untimed_in_threads,
        backings: replay.backings,
        functions,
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

#[cfg(test)]
mod replay_pins {
    use super::*;

    const A: u64 = 0x7f00_0000_0000;
    const PAGE_BYTES: u64 = 4096;

    fn call(name: &str, arguments: &str, result: u64) -> Call {
        Call {
            name: name.to_string(),
            arguments: arguments.to_string(),
            result: CallResult::Value {
                value: Some(result),
                text: format!("{result:#x}"),
                descriptor: None,
                deleted: false,
            },
            duration_us: None,
        }
    }

    fn map_pages(pages: u64, protection: &str, address: u64) -> Call {
        call(
            "mmap",
            &format!(
                "NULL, {}, {protection}, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0",
                pages * PAGE_BYTES
            ),
            address,
        )
    }

    fn protect(address: u64, pages: u64, protection: &str) -> Call {
        call(
            "mprotect",
            &format!("{address:#x}, {}, {protection}", pages * PAGE_BYTES),
            0,
        )
    }

    fn held(replay: &Replay) -> usize {
        replay.spaces.iter().map(|space| space.ranges.len()).sum()
    }

    #[test]
    fn the_live_count_follows_the_ranges_held_through_splits_and_joins() {
        let mut replay = Replay::new(0);
        let mut alarms = Vec::new();
        let rw = "PROT_READ|PROT_WRITE";
        let steps = [
            map_pages(3, rw, A),
            // The middle page is cut out: three ranges.
            protect(A + PAGE_BYTES, 1, "PROT_READ"),
            // Set back, the three are one range again.
            protect(A + PAGE_BYTES, 1, rw),
        ];
        let held_after = [1, 3, 1];
        for (index, step) in steps.iter().enumerate() {
            replay.apply(index, 100, None, step, &mut alarms);
            assert_eq!(
                held(&replay),
                held_after[index],
                "ranges after step {index}"
            );
            assert_eq!(
                replay.budget.live, held_after[index],
                "live count after step {index}"
            );
        }
    }

    #[test]
    fn a_call_cut_short_by_the_work_budget_keeps_none_of_its_alarms() {
        // One page is written and mapped, then a call makes it and the
        // page after it executable. The work runs out on the page after
        // it, after the alarm of the first page was found.
        let mut replay = Replay::new(0);
        let mut alarms = Vec::new();
        // The mapping costs 1, the cut of the second call 2.
        replay.budget.meter.work_left = 3;
        let map = map_pages(1, "PROT_READ|PROT_WRITE", A);
        replay.apply(0, 100, None, &map, &mut alarms);
        let flip = protect(A, 2, "PROT_READ|PROT_EXEC");
        let effect = replay.apply(1, 100, None, &flip, &mut alarms);
        assert!(effect.is_none());
        assert!(replay.budget.exhausted());
        assert_eq!(replay.stopped_at, Some(1));
        assert!(alarms.is_empty(), "{alarms:?}");
    }

    #[test]
    fn a_second_mapping_leaves_the_ranges_of_the_first_as_they_were() {
        // The second mapping is of the middle page of three writable
        // pages: the range they are is cut for it and set back.
        let mut replay = Replay::new(0);
        let mut alarms = Vec::new();
        let map = call(
            "mmap",
            "NULL, 12288, PROT_READ|PROT_WRITE, MAP_SHARED|MAP_ANONYMOUS, -1, 0",
            A,
        );
        replay.apply(0, 100, None, &map, &mut alarms);
        let second = call(
            "mremap",
            &format!("{:#x}, 0, 4096, MREMAP_MAYMOVE", A + PAGE_BYTES),
            A + 64 * PAGE_BYTES,
        );
        replay.apply(1, 100, None, &second, &mut alarms);
        assert_eq!(held(&replay), 2);
        assert_eq!(replay.budget.live, 2);
    }

    #[test]
    fn a_second_mapping_of_pages_not_known_as_shared_costs_the_ranges_it_goes_over() {
        // Four private ranges that stay apart; a second mapping over
        // all of them makes them shared memory, one unit a range and
        // one for the call, one more to map the new range, and one for
        // each run of pages of their history that the next range joins.
        let mut replay = Replay::new(0);
        let mut alarms = Vec::new();
        for (index, protection) in ["PROT_READ", "PROT_NONE", "PROT_READ", "PROT_NONE"]
            .iter()
            .enumerate()
        {
            let map = map_pages(1, protection, A + index as u64 * PAGE_BYTES);
            replay.apply(index, 100, None, &map, &mut alarms);
        }
        let left = replay.budget.meter.work_left;
        let second = call(
            "mremap",
            &format!("{A:#x}, 0, {}, MREMAP_MAYMOVE", 4 * PAGE_BYTES),
            A + 64 * PAGE_BYTES,
        );
        replay.apply(4, 100, None, &second, &mut alarms);
        assert_eq!(left - replay.budget.meter.work_left, 9);
        assert_eq!(held(&replay), 5);
        let shared: Vec<bool> = replay.spaces[0]
            .ranges
            .values()
            .map(|range| range.shared.is_some())
            .collect();
        assert_eq!(shared, [true; 5]);
    }

    fn meter(runs: usize) -> Meter {
        Meter {
            work_left: u64::MAX,
            exhausted: false,
            runs_left: runs,
            runs_given_up: 0,
        }
    }

    fn work_meter(work: u64) -> Meter {
        Meter {
            work_left: work,
            ..meter(10)
        }
    }

    fn pages_of(runs: &[(u64, u64)]) -> Pages {
        let mut meter = meter(100);
        let mut pages = Pages::default();
        for (from, to) in runs {
            pages.add(*from, *to, &mut meter);
        }
        pages
    }

    #[test]
    fn meets_asks_for_a_page_in_both_sets_within_the_range() {
        let mut meter = meter(10);
        let held = pages_of(&[(0, 10), (20, 30)]);
        // Neither is all.
        assert!(held.meets(&pages_of(&[(5, 6)]), 0, 40, &mut meter));
        assert!(!held.meets(&pages_of(&[(10, 20)]), 0, 40, &mut meter));
        assert!(held.meets(&pages_of(&[(25, 26)]), 0, 40, &mut meter));
        // A run that starts before the range is cut at its start.
        assert!(held.meets(&pages_of(&[(6, 7)]), 5, 8, &mut meter));
        assert!(!held.meets(&pages_of(&[(0, 4)]), 5, 8, &mut meter));
        // A run that ends where the range starts is not in it.
        assert!(!held.meets(&pages_of(&[(0, 10)]), 10, 20, &mut meter));
        // A run that starts at the end of the range is not in it.
        assert!(!held.meets(&pages_of(&[(20, 30)]), 10, 20, &mut meter));
        // Nothing in an empty range.
        assert!(!held.meets(&pages_of(&[(0, 10)]), 5, 5, &mut meter));
    }

    #[test]
    fn meets_with_all_of_one_side_asks_the_other_side_alone() {
        let mut meter = meter(10);
        let all = Pages {
            all: true,
            ..Pages::default()
        };
        let some = pages_of(&[(5, 6)]);
        assert!(all.meets(&some, 0, 10, &mut meter));
        assert!(!all.meets(&some, 6, 10, &mut meter));
        assert!(some.meets(&all, 0, 10, &mut meter));
        assert!(!some.meets(&all, 6, 10, &mut meter));
        assert!(!all.meets(&Pages::default(), 0, 10, &mut meter));
        assert!(!Pages::default().meets(&all, 0, 10, &mut meter));
    }

    #[test]
    fn meets_says_yes_when_the_work_is_out() {
        // The pages do not meet, and a visited run costs one unit.
        let held = pages_of(&[(0, 10)]);
        let other = pages_of(&[(20, 30)]);
        let mut meter = work_meter(0);
        assert!(held.meets(&other, 0, 40, &mut meter));
        assert!(meter.exhausted);
        let mut meter = work_meter(1);
        assert!(!held.meets(&other, 0, 40, &mut meter));
        assert_eq!(meter.work_left, 0);
    }

    #[test]
    fn a_report_says_when_sets_of_pages_of_shared_memory_went_past_the_runs_held() {
        struct NoFiles;
        impl TraceFileLoader for NoFiles {
            fn load(&mut self, path: &str) -> TraceFile {
                TraceFile {
                    state: "deleted",
                    detail: Some(format!("{path} is not there any more")),
                    image: None,
                    changed_us: None,
                }
            }
        }
        // One file mapped shared and writable at every other page: each
        // is a run of pages written. Two runs may be held.
        let mut text = String::new();
        for page in 0..6u64 {
            text.push_str(&format!(
                "1.0000{page:02} mmap({:#x}, 4096, PROT_READ|PROT_WRITE, MAP_SHARED|MAP_FIXED, 3</work/f.bin>, {:#x}) = {:#x}\n",
                A + page * 0x10_0000,
                page * 2 * PAGE_BYTES,
                A + page * 0x10_0000,
            ));
        }
        let log = |text: &str| {
            let mut reader =
                crate::strace::StraceReader::new(crate::strace::ParseLimits::default());
            reader
                .read_thread_log(Some(100), text.as_bytes())
                .expect("log");
            reader.finish()
        };
        let note = |report: &TraceReport| {
            report
                .notes
                .iter()
                .find(|note| note.contains("sets of pages of shared memory went past"))
                .cloned()
        };
        let report = build_report(log(&text), &mut NoFiles, 2);
        let text_of_note = note(&report).expect("a note");
        assert!(
            text_of_note.starts_with("3 sets of pages"),
            "{text_of_note}"
        );
        assert!(text_of_note.contains("`shared_history`"), "{text_of_note}");
        // With room for the runs there is no note.
        let report = build_report(log(&text), &mut NoFiles, 100);
        assert_eq!(note(&report), None);
    }

    #[test]
    fn runs_of_pages_that_touch_or_overlap_are_one_run() {
        let mut meter = meter(10);
        let mut pages = Pages::default();
        pages.add(0, 10, &mut meter);
        pages.add(20, 30, &mut meter);
        pages.add(10, 20, &mut meter);
        pages.add(5, 25, &mut meter);
        assert_eq!(pages.runs.len(), 1);
        assert_eq!(pages.runs.get(&0), Some(&30));
        assert_eq!(meter.runs_left, 9);
        assert!(pages.touches(29, 100));
        assert!(!pages.touches(30, 100));
        assert!(!pages.touches(0, 0));
    }

    #[test]
    fn pages_past_the_runs_held_are_all_of_the_memory() {
        // A hostile log that writes every other page of a file: at the
        // limit the memory counts as written everywhere, and the runs
        // are given back.
        let mut meter = meter(4);
        let mut pages = Pages::default();
        for page in 0..10u64 {
            pages.add(
                page * 2 * PAGE_BYTES,
                (page * 2 + 1) * PAGE_BYTES,
                &mut meter,
            );
        }
        assert!(pages.all);
        assert!(pages.runs.is_empty());
        assert_eq!(meter.runs_left, 4);
        assert!(meter.runs_given_up > 0);
        assert!(pages.touches(1 << 40, (1 << 40) + 1));
    }

    #[test]
    fn a_range_cut_in_two_keeps_the_place_of_each_part_in_its_memory() {
        let mut replay = Replay::new(0);
        let mut alarms = Vec::new();
        let map = call(
            "mmap",
            "NULL, 12288, PROT_READ, MAP_SHARED, 3</tmp/f>, 0x4000",
            A,
        );
        replay.apply(0, 100, None, &map, &mut alarms);
        replay.apply(
            1,
            100,
            None,
            &protect(A + PAGE_BYTES, 1, "PROT_READ|PROT_WRITE"),
            &mut alarms,
        );
        let offsets: Vec<(u64, u64)> = replay.spaces[0]
            .ranges
            .iter()
            .map(|(start, range)| (*start, range.offset))
            .collect();
        assert_eq!(
            offsets,
            [
                (A, 0x4000),
                (A + PAGE_BYTES, 0x5000),
                (A + 2 * PAGE_BYTES, 0x6000)
            ]
        );
        // Only the middle page was written.
        assert!(replay.budget.memories[0].written.touches(0x5000, 0x6000));
        assert!(!replay.budget.memories[0].written.touches(0x4000, 0x5000));
        assert!(!replay.budget.memories[0].written.touches(0x6000, 0x7000));
    }

    #[test]
    fn a_fork_costs_nothing_until_one_of_them_changes_and_then_the_ranges_it_copies() {
        let mut replay = Replay::new(0);
        let mut alarms = Vec::new();
        // Four ranges that stay apart: different protections.
        for (index, protection) in ["PROT_READ", "PROT_NONE", "PROT_READ", "PROT_NONE"]
            .iter()
            .enumerate()
        {
            let map = map_pages(1, protection, A + index as u64 * PAGE_BYTES);
            replay.apply(index, 100, None, &map, &mut alarms);
        }
        assert_eq!(held(&replay), 4);
        let left = replay.budget.meter.work_left;
        replay.apply(4, 100, None, &call("fork", "", 101), &mut alarms);
        assert_eq!(left - replay.budget.meter.work_left, 0);
        assert_eq!(replay.budget.live, 4);
        // The child unmaps one page: it copies four ranges (one unit
        // each and one for the call), then goes over the one it
        // unmaps (two units: the range and the call). The parent holds
        // its four, the child three.
        let unmap = call("munmap", &format!("{A:#x}, 4096"), 0);
        replay.apply(5, 101, None, &unmap, &mut alarms);
        assert_eq!(left - replay.budget.meter.work_left, 5 + 2);
        assert_eq!(replay.budget.live, 4 + 3);
        // The parent changes nothing that the child shares any more:
        // its ranges are its own and cost nothing to hold again.
        let before = replay.budget.meter.work_left;
        replay.apply(
            6,
            100,
            None,
            &map_pages(1, "PROT_READ", A + 8 * PAGE_BYTES),
            &mut alarms,
        );
        assert_eq!(before - replay.budget.meter.work_left, 1);
    }

    #[test]
    fn a_child_that_ends_without_changing_its_ranges_leaves_them_counted_once() {
        let mut replay = Replay::new(0);
        let mut alarms = Vec::new();
        replay.apply(0, 100, None, &map_pages(1, "PROT_READ", A), &mut alarms);
        for child in 101..201u32 {
            replay.apply(
                1,
                100,
                None,
                &call("fork", "", u64::from(child)),
                &mut alarms,
            );
            replay.ended(child);
        }
        assert_eq!(replay.budget.live, 1);
        replay.ended(100);
        assert_eq!(replay.budget.live, 0);
    }

    #[test]
    fn frames_are_not_tied_to_a_mapping_once_the_replay_has_stopped() {
        let mut replay = Replay::new(0);
        let mut alarms = Vec::new();
        let map = map_pages(1, "PROT_READ|PROT_WRITE", A);
        replay.apply(0, 100, None, &map, &mut alarms);
        assert!(replay.memory_at(100, A + 0x10).is_some());
        replay.budget.work(u64::MAX);
        assert!(replay.budget.exhausted());
        assert!(replay.memory_at(100, A + 0x10).is_none());
    }

    #[test]
    fn the_place_of_an_address_space_that_ended_is_used_again() {
        // A thousand short-lived processes, one after the other, need
        // one place between them.
        let mut replay = Replay::new(0);
        let mut alarms = Vec::new();
        for tid in 1..=1_000u32 {
            replay.apply(0, tid, None, &map_pages(1, "PROT_READ", A), &mut alarms);
            replay.ended(tid);
        }
        assert_eq!(replay.spaces.len(), 1);
        assert_eq!(replay.budget.live, 0);
    }
}
