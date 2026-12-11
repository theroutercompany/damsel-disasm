//! Parsers for the Linux `/proc` text formats. Pure functions over text,
//! so they build and test on every platform.

use crate::model::{
    Backing, BlockedSyscall, MemoryRegion, Permissions, ThreadActivity, ThreadState,
};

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

fn error(file: &'static str, line: usize, reason: impl Into<String>) -> ProcfsParseError {
    ProcfsParseError {
        file,
        line,
        reason: reason.into(),
    }
}

fn parse_hex(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(text, 16).ok()
}

/// A `0x`-prefixed hex number, as `/proc/<pid>/syscall` prints them.
fn parse_prefixed_hex(text: &str) -> Option<u64> {
    parse_hex(text.strip_prefix("0x")?)
}

fn parse_decimal(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Parse `/proc/<pid>/maps`.
///
/// One region per line, in the kernel's order (ascending addresses). A
/// line that does not have the documented shape is an error that names
/// the line: a partly understood map would give wrong addresses.
pub fn parse_maps(text: &str) -> Result<Vec<MemoryRegion>, ProcfsParseError> {
    text.lines()
        .enumerate()
        .map(|(index, line)| {
            parse_maps_line(line).map_err(|reason| error("maps", index + 1, reason))
        })
        .collect()
}

/// How much of a memory map is read. The observed process chooses how
/// many mappings it has and how long the paths of its files are: the
/// kernel prints a path of any length, and a process may map one file
/// up to `vm.max_map_count` times, so the map can be gigabytes.
#[derive(Debug, Clone, Copy)]
pub struct MapsLimits {
    /// Longest line kept whole. A longer one keeps its fields and gets
    /// a stand-in for its path.
    pub line_bytes: usize,
    /// Bytes of paths kept for one map, all lines together. Past it,
    /// paths are replaced by a stand-in.
    pub path_bytes: u64,
    /// Bytes of the map read; the rest is left unread.
    pub total_bytes: u64,
    /// Regions kept; the rest is left unread.
    pub regions: usize,
}

impl Default for MapsLimits {
    fn default() -> Self {
        Self {
            // A path of PATH_MAX (4096) bytes in which the kernel wrote
            // every newline as `\012`, and the fields before it.
            line_bytes: 4 * 4096 + 256,
            path_bytes: 64 << 20,
            total_bytes: 256 << 20,
            // Four times the default `vm.max_map_count`.
            regions: 1 << 18,
        }
    }
}

/// A memory map read within [`MapsLimits`], and what was left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapsRead {
    pub regions: Vec<MemoryRegion>,
    /// What was left out, in sentences for the user.
    pub notes: Vec<String>,
}

/// Why a memory map could not be read.
#[derive(Debug, thiserror::Error)]
pub enum MapsReadError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Parse(#[from] ProcfsParseError),
}

/// What one kept region took from the budget and the counts of a read.
struct Taken {
    path_bytes: u64,
    long: bool,
    over_budget: bool,
}

/// The stand-in for a path that was left out.
pub const PATH_LEFT_OUT: &str = "[path left out]";

/// Read `/proc/<pid>/maps` line by line within `limits`.
///
/// A line over the line limit keeps its address range, permissions,
/// offset, device and inode, and its path becomes [`PATH_LEFT_OUT`]: no
/// file is looked up for it. Paths past the path budget are left out in
/// the same way. Past the byte or region limit the rest of the map is
/// not read. Each limit that was reached adds a note.
///
/// The regions come out sorted by start and apart from each other,
/// whatever the lines say. The kernel hands the map out in pieces of
/// about a page, and the process can map and unmap between two of them,
/// so a line can begin inside the mapping printed before it (a mapping
/// that grew is printed a second time, for one). Such a line is the
/// newer one: the earlier regions it begins before are dropped, the one
/// it begins inside is cut short at its start, and a note says that the
/// map changed while it was read. A dropped region takes back what it
/// took from the path budget and is no longer counted among the long
/// lines or the paths over the budget.
pub fn read_maps(
    mut reader: impl std::io::BufRead,
    limits: MapsLimits,
) -> Result<MapsRead, MapsReadError> {
    use std::io::BufRead as _;
    let mut regions: Vec<MemoryRegion> = Vec::new();
    // What each kept region took from the counts below, by position in
    // `regions`: a dropped region gives it back.
    let mut taken: Vec<Taken> = Vec::new();
    let mut long_lines = 0u64;
    let mut over_budget = 0u64;
    let mut path_bytes = 0u64;
    let mut total = 0u64;
    let mut cut = false;
    let mut changed = 0u64;
    let mut line = Vec::new();
    let mut number = 0usize;
    loop {
        line.clear();
        let read = std::io::Read::take(
            &mut reader as &mut dyn std::io::BufRead,
            limits.line_bytes as u64 + 1,
        )
        .read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        number += 1;
        total = total.saturating_add(read as u64);
        let mut long = false;
        if line.last() != Some(&b'\n') && line.len() > limits.line_bytes {
            long = true;
            // Skip the rest of the line.
            loop {
                let available = reader.fill_buf()?;
                if available.is_empty() {
                    break;
                }
                let (used, done) = match available.iter().position(|byte| *byte == b'\n') {
                    Some(at) => (at + 1, true),
                    None => (available.len(), false),
                };
                reader.consume(used);
                total = total.saturating_add(used as u64);
                if done {
                    break;
                }
            }
        }
        if total > limits.total_bytes || regions.len() >= limits.regions {
            cut = true;
            break;
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches('\n');
        let mut region = if long {
            long_lines += 1;
            // The fields come first and are short: keep them.
            let fields: Vec<&str> = text.splitn(6, ' ').take(5).collect();
            parse_maps_line(&format!("{} {PATH_LEFT_OUT}", fields.join(" ")))
                .map_err(|reason| error("maps", number, reason))?
        } else {
            parse_maps_line(text).map_err(|reason| error("maps", number, reason))?
        };
        // What the line replaces gives back what it took first, so that
        // the line is judged by the budget as it is then.
        if regions
            .last()
            .is_some_and(|last: &MemoryRegion| region.start < last.end)
        {
            changed += 1;
            // Every region is dropped at most once, so the whole map
            // costs one pass.
            while regions
                .last()
                .is_some_and(|last| last.start >= region.start)
            {
                regions.pop();
                if let Some(gone) = taken.pop() {
                    path_bytes = path_bytes.saturating_sub(gone.path_bytes);
                    long_lines -= u64::from(gone.long);
                    over_budget -= u64::from(gone.over_budget);
                }
            }
            if let Some(last) = regions.last_mut() {
                last.end = last.end.min(region.start);
            }
        }
        let mut took = Taken {
            path_bytes: 0,
            long,
            over_budget: false,
        };
        if let Backing::File(path) = &region.backing {
            took.path_bytes = path.len() as u64;
            path_bytes = path_bytes.saturating_add(took.path_bytes);
            if path_bytes > limits.path_bytes {
                took.over_budget = true;
                over_budget += 1;
                region.backing = Backing::Named(PATH_LEFT_OUT.to_string());
                region.deleted = false;
            }
        }
        regions.push(region);
        taken.push(took);
    }
    let mut notes = Vec::new();
    if changed > 0 {
        notes.push(format!(
            "the memory map changed while it was read: {changed} {} before the end of a mapping printed before; the later lines are kept, and the map may mix two moments",
            if changed == 1 { "line begins" } else { "lines begin" }
        ));
    }
    if long_lines > 0 {
        notes.push(format!(
            "{long_lines} lines of the memory map are longer than {} bytes; their paths are left out and no file is read for them",
            limits.line_bytes
        ));
    }
    if over_budget > 0 {
        notes.push(format!(
            "the paths of the memory map take more than {} MiB together; {over_budget} paths past that are left out and no file is read for them",
            limits.path_bytes >> 20
        ));
    }
    if cut {
        notes.push(format!(
            "the memory map is longer than {} MiB or {} regions; only the first {} lines were read",
            limits.total_bytes >> 20,
            limits.regions,
            number - 1
        ));
    }
    Ok(MapsRead { regions, notes })
}

fn parse_maps_line(line: &str) -> Result<MemoryRegion, String> {
    let mut rest = line;
    let mut field = |name: &str| -> Result<&str, String> {
        let (value, tail) = rest.split_once(' ').unwrap_or((rest, ""));
        if value.is_empty() {
            return Err(format!("missing {name}"));
        }
        rest = tail;
        Ok(value)
    };
    let range = field("address range")?;
    let permissions = field("permissions")?;
    let offset = field("offset")?;
    let device = field("device")?;
    let inode = field("inode")?;
    // The name is padded with spaces on the left and may hold spaces.
    let name = rest.trim_start_matches(' ');

    let (start, end) = range
        .split_once('-')
        .and_then(|(start, end)| Some((parse_hex(start)?, parse_hex(end)?)))
        .ok_or_else(|| format!("bad address range {range:?}"))?;
    if start >= end {
        return Err(format!("empty or reversed address range {range:?}"));
    }
    let permissions = parse_permissions(permissions)
        .ok_or_else(|| format!("bad permissions {permissions:?}"))?;
    let offset = parse_hex(offset).ok_or_else(|| format!("bad offset {offset:?}"))?;
    let inode = parse_decimal(inode).ok_or_else(|| format!("bad inode {inode:?}"))?;

    let (name, deleted) = match name.strip_suffix(" (deleted)") {
        Some(name) => (name, true),
        None => (name, false),
    };
    Ok(MemoryRegion {
        start,
        end,
        permissions,
        offset,
        device: device.to_string(),
        inode,
        backing: backing_of(name),
        deleted,
    })
}

fn parse_permissions(text: &str) -> Option<Permissions> {
    let &[read, write, execute, sharing] = text.as_bytes() else {
        return None;
    };
    let flag = |byte: u8, set: u8| match byte {
        b'-' => Some(false),
        byte if byte == set => Some(true),
        _ => None,
    };
    Some(Permissions {
        read: flag(read, b'r')?,
        write: flag(write, b'w')?,
        execute: flag(execute, b'x')?,
        shared: match sharing {
            b's' => true,
            b'p' => false,
            _ => return None,
        },
    })
}

fn backing_of(name: &str) -> Backing {
    match name {
        "" => Backing::Anonymous,
        "[heap]" => Backing::Heap,
        "[stack]" => Backing::Stack,
        "[vdso]" | "[vsyscall]" | "[vectors]" | "[sigpage]" => Backing::Kernel(name.to_string()),
        name if name.starts_with("[vvar") => Backing::Kernel(name.to_string()),
        // The kernel writes a newline in a path as `\012`.
        name if name.starts_with('/') => Backing::File(name.replace("\\012", "\n")),
        name => Backing::Named(name.to_string()),
    }
}

/// Parse `/proc/<pid>/task/<tid>/stat`.
///
/// The thread name sits in parentheses and may itself hold spaces and
/// parentheses, so the name ends at the last `)` of the text.
pub fn parse_thread_stat(text: &str) -> Result<ThreadStat, ProcfsParseError> {
    parse_thread_stat_line(text.trim_end_matches('\n')).map_err(|reason| error("stat", 1, reason))
}

fn parse_thread_stat_line(text: &str) -> Result<ThreadStat, String> {
    let open = text.find('(').ok_or("no '(' before the thread name")?;
    let close = text.rfind(')').ok_or("no ')' after the thread name")?;
    if close < open {
        return Err("no thread name in parentheses".to_string());
    }
    let tid = text[..open].trim_end_matches(' ');
    let tid = parse_decimal(tid)
        .and_then(|tid| u32::try_from(tid).ok())
        .ok_or_else(|| format!("bad thread id {tid:?}"))?;
    let name = text[open + 1..close].to_string();

    // Fields after the name, counted from the state (field 3 of the file).
    let fields: Vec<&str> = text[close + 1..].split_ascii_whitespace().collect();
    let number = |index: usize, what: &str| -> Result<u64, String> {
        let field = fields.get(index).ok_or_else(|| format!("missing {what}"))?;
        parse_decimal(field).ok_or_else(|| format!("bad {what} {field:?}"))
    };
    let state = match fields.first().map(|field| field.as_bytes()) {
        Some(&[letter]) => thread_state(letter as char),
        Some(_) => return Err(format!("bad state {:?}", fields[0])),
        None => return Err("missing state".to_string()),
    };
    Ok(ThreadStat {
        tid,
        name,
        state,
        minor_faults: number(7, "minor fault count")?,
        major_faults: number(9, "major fault count")?,
        user_ticks: number(11, "user time")?,
        system_ticks: number(12, "system time")?,
    })
}

fn thread_state(letter: char) -> ThreadState {
    match letter {
        'R' => ThreadState::Running,
        'S' => ThreadState::Sleeping,
        'D' => ThreadState::Uninterruptible,
        'T' => ThreadState::Stopped,
        't' => ThreadState::TracingStop,
        'Z' => ThreadState::Zombie,
        'X' | 'x' => ThreadState::Dead,
        'I' => ThreadState::Idle,
        other => ThreadState::Other(other),
    }
}

/// Read the context switch counts out of `/proc/<pid>/task/<tid>/status`.
/// A count the text does not hold stays `None`.
pub fn parse_context_switches(text: &str) -> ContextSwitches {
    let count = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))
            .and_then(|value| parse_decimal(value.trim()))
    };
    ContextSwitches {
        voluntary: count("voluntary_ctxt_switches"),
        involuntary: count("nonvoluntary_ctxt_switches"),
    }
}

/// Parse `/proc/<pid>/task/<tid>/syscall`.
///
/// Three shapes: `running`; `-1 <sp> <pc>` for a thread that is off the
/// CPU outside a system call; and `<number> <six arguments> <sp> <pc>`
/// for a thread blocked in one.
pub fn parse_syscall(text: &str) -> Result<ThreadActivity, ProcfsParseError> {
    parse_syscall_line(text.trim_end_matches('\n')).map_err(|reason| error("syscall", 1, reason))
}

fn parse_syscall_line(text: &str) -> Result<ThreadActivity, String> {
    if text == "running" {
        return Ok(ThreadActivity::Running);
    }
    let fields: Vec<&str> = text.split(' ').collect();
    let hex = |index: usize| -> Result<u64, String> {
        parse_prefixed_hex(fields[index]).ok_or_else(|| format!("bad value {:?}", fields[index]))
    };
    match fields.as_slice() {
        ["-1", _, _] => Ok(ThreadActivity::OutsideSyscall {
            stack_pointer: hex(1)?,
            program_counter: hex(2)?,
        }),
        [number, _, _, _, _, _, _, _, _] => {
            let number = parse_decimal(number)
                .ok_or_else(|| format!("bad system call number {number:?}"))?;
            let mut arguments = [0u64; 6];
            for (index, argument) in arguments.iter_mut().enumerate() {
                *argument = hex(index + 1)?;
            }
            Ok(ThreadActivity::InSyscall(BlockedSyscall {
                number,
                arguments,
                stack_pointer: hex(7)?,
                program_counter: hex(8)?,
            }))
        }
        _ => Err(format!("expected 3 or 9 fields, found {}", fields.len())),
    }
}
