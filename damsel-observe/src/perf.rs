//! `perf script` text read into samples: the adapter's parser.
//!
//! The text is the output of `perf script -F comm,pid,tid,time,event,
//! period,ip,dsoff` ([`SCRIPT_FIELDS`]). That list is fixed, and it is
//! what the rest of this crate needs of a sample: the thread, the
//! time, and for every frame of the call chain the address, the path of
//! the file it is in, and the offset in that file. `dsoff` is the field
//! that gives the offset; `perf data convert --to-json` was tried
//! first and gives the base name of the file only, with no offset, so a
//! frame in it cannot be placed in a file's segments.
//!
//! A line is a header (`comm pid/tid time: period event:`, with the
//! first frame on the same line when the recording has no call graphs),
//! or a frame (a line that starts with a tab: `ip (path+0xoffset)`), or
//! empty. Anything else is counted and the first few are kept, never
//! guessed at. Every count the input controls has a limit
//! ([`PerfLimits`]); where a limit stops the reading, the profile says
//! which ([`Profile::stopped`]).

use std::collections::HashMap;
use std::io::BufRead;

/// The fields `perf script` is asked for. Fixed: a change of the list is
/// a change of this parser.
pub const SCRIPT_FIELDS: &str = "comm,pid,tid,time,event,period,ip,dsoff";

/// What the input may take of memory and time.
#[derive(Debug, Clone, Copy)]
pub struct PerfLimits {
    /// Samples of the first event kept.
    pub samples: usize,
    /// Bytes of text read.
    pub bytes: u64,
    /// Frames kept for one sample: the sampled place first, then its
    /// callers. The rest of a longer chain is counted.
    pub frames_per_sample: usize,
    /// Frames kept in all (24 bytes each).
    pub frames: usize,
    /// Different files the frames name.
    pub modules: usize,
    /// Bytes of one line. A longer line is skipped and counted.
    pub line_bytes: usize,
}

impl Default for PerfLimits {
    fn default() -> Self {
        Self {
            samples: 1_000_000,
            bytes: 512 << 20,
            frames_per_sample: 127,
            frames: 8_000_000,
            modules: 4096,
            line_bytes: 64 * 1024,
        }
    }
}

/// What a frame's address is in, as far as `perf script` says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    /// A file, and the offset in it.
    File,
    /// The kernel (`[kernel.kallsyms]`, or a module of it).
    Kernel,
    /// Memory with no file: `//anon`, `[vdso]`, `[heap]`, `/memfd:`.
    NoFile,
    /// perf could not place the address (`[unknown]`, or address 0).
    Unknown,
    /// A path without an offset: perf did not place the address in it.
    NoOffset,
    /// A file that was deleted.
    Deleted,
    /// A file named after the limit of files: not kept.
    ModulesPastLimit,
}

/// One address of a call chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameKind,
    /// Place in [`Profile::modules`]; `u32::MAX` for none.
    pub module: u32,
    /// Offset in the file; 0 when the kind has none.
    pub offset: u64,
    /// The address in the process.
    pub ip: u64,
}

/// One sample: where a thread was when the clock fired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub pid: u32,
    pub tid: u32,
    /// Microseconds on perf's clock.
    pub time_us: u64,
    pub(crate) first_frame: u32,
    /// Frames kept, in [`Profile::frames`] from the first one.
    pub frames: u16,
}

/// Different events kept apart; the samples of the rest are counted
/// together under [`OTHER_EVENTS`].
pub const EVENTS_KEPT: usize = 64;

/// Bytes of an event name kept. A name is cut at a character boundary.
pub const EVENT_NAME_BYTES: usize = 128;

/// The name of the entry that counts the samples of every event past
/// [`EVENTS_KEPT`].
pub const OTHER_EVENTS: &str = "(other events)";

/// How many samples an event has in the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventCount {
    pub name: String,
    pub samples: u64,
}

/// What was read.
#[derive(Debug, Clone, Default)]
pub struct Profile {
    /// Events in order of first appearance; only the first has samples
    /// in [`Profile::samples`].
    pub events: Vec<EventCount>,
    /// More than [`EVENTS_KEPT`] different events were named: the last
    /// entry of [`Profile::events`] counts the samples of the rest.
    pub events_limited: bool,
    /// Sample lines whose event name was cut to [`EVENT_NAME_BYTES`].
    pub event_names_cut: u64,
    /// Different event names that share their first
    /// [`EVENT_NAME_BYTES`] bytes were counted as one event.
    pub event_names_merged: bool,
    /// Paths of the files frames are in.
    pub modules: Vec<String>,
    pub samples: Vec<Sample>,
    pub frames: Vec<Frame>,
    /// Lines that are none of the three kinds.
    pub unknown_lines: u64,
    /// The first few of them, cut to 200 characters.
    pub unknown_examples: Vec<String>,
    /// Lines past the limit of a line.
    pub long_lines: u64,
    /// Samples whose chain had more frames than the limit allows.
    pub chains_cut: u64,
    pub samples_without_frames: u64,
    /// Why the reading ended before the end of the text: `samples`,
    /// `bytes` or `frames`.
    pub stopped: Option<&'static str>,
    /// Bytes read.
    pub bytes: u64,
}

impl Profile {
    /// The frames of `sample`, the sampled place first.
    pub fn frames_of(&self, sample: &Sample) -> &[Frame] {
        let first = sample.first_frame as usize;
        &self.frames[first..first + sample.frames as usize]
    }

    /// The path or name of the file `frame` is in.
    pub fn module_path(&self, frame: &Frame) -> Option<&str> {
        self.modules.get(frame.module as usize).map(String::as_str)
    }
}

const EXAMPLES: usize = 5;
const EXAMPLE_CHARS: usize = 200;

/// Read one line of at most `limit` bytes into `line` (without the
/// newline). A longer line is read to its end and dropped. Returns the
/// bytes consumed and whether the line was too long; `None` at the end.
fn next_line(
    reader: &mut impl BufRead,
    line: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<Option<(u64, bool)>> {
    line.clear();
    let mut consumed = 0u64;
    let mut long = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            break;
        }
        let (used, end) = match available.iter().position(|byte| *byte == b'\n') {
            Some(at) => (at + 1, true),
            None => (available.len(), false),
        };
        let content = if end { used - 1 } else { used };
        if !long {
            if line.len() + content > limit {
                long = true;
                line.clear();
            } else {
                line.extend_from_slice(&available[..content]);
            }
        }
        reader.consume(used);
        consumed += used as u64;
        if end {
            return Ok(Some((consumed, long)));
        }
    }
    Ok((consumed > 0).then_some((consumed, long)))
}

fn digits(text: &str) -> Option<u64> {
    (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// `15163.926745` as microseconds.
fn time_us(text: &str) -> Option<u64> {
    let (seconds, fraction) = text.split_once('.')?;
    let seconds = digits(seconds)?;
    if fraction.is_empty() || fraction.len() > 9 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut micro: String = fraction.chars().take(6).collect();
    while micro.len() < 6 {
        micro.push('0');
    }
    seconds
        .checked_mul(1_000_000)?
        .checked_add(micro.parse().ok()?)
}

struct Header<'a> {
    pid: u32,
    tid: u32,
    time_us: u64,
    event: &'a str,
    /// What follows the event: the frame of a recording without call
    /// graphs.
    rest: &'a str,
}

/// `comm pid/tid time: period event:` and what follows. The command
/// name can hold spaces, digits and anything that looks like the four
/// fields, so the place taken is the last one where they fit and what
/// follows is nothing or a frame: a name cannot come after the event.
/// A line where no place qualifies is not a header.
fn header(line: &str) -> Option<Header<'_>> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    for at in (0..tokens.len().saturating_sub(3)).rev() {
        let Some((pid, tid)) = tokens[at].split_once('/') else {
            continue;
        };
        let (Some(pid), Some(tid)) = (digits(pid), digits(tid)) else {
            continue;
        };
        let Some(time) = tokens[at + 1].strip_suffix(':').and_then(time_us) else {
            continue;
        };
        if digits(tokens[at + 2]).is_none() {
            continue;
        }
        let Some(event) = tokens[at + 3].strip_suffix(':').filter(|e| !e.is_empty()) else {
            continue;
        };
        let end = tokens[at + 3].as_ptr() as usize - line.as_ptr() as usize + tokens[at + 3].len();
        let rest = line[end..].trim();
        if !rest.is_empty() && parse_frame(rest).is_none() {
            continue;
        }
        let (Ok(pid), Ok(tid)) = (u32::try_from(pid), u32::try_from(tid)) else {
            continue;
        };
        return Some(Header {
            pid,
            tid,
            time_us: time,
            event,
            rest,
        });
    }
    None
}

/// A frame as the text gives it, before its file is interned.
struct ParsedFrame<'a> {
    kind: FrameKind,
    module: Option<&'a str>,
    offset: u64,
    ip: u64,
}

/// `ip (path+0xoffset)`.
fn parse_frame(text: &str) -> Option<ParsedFrame<'_>> {
    let text = text.trim();
    let (ip, rest) = text.split_once(char::is_whitespace)?;
    let ip = u64::from_str_radix(ip, 16).ok()?;
    let inner = rest.trim().strip_prefix('(')?.strip_suffix(')')?;
    if inner == "[unknown]" {
        return Some(ParsedFrame {
            kind: FrameKind::Unknown,
            module: None,
            offset: 0,
            ip,
        });
    }
    let (module, offset) = match inner.rfind("+0x") {
        Some(at) => match u64::from_str_radix(&inner[at + 3..], 16) {
            Ok(offset) => (&inner[..at], Some(offset)),
            Err(_) => (inner, None),
        },
        None => (inner, None),
    };
    if module.is_empty() {
        return None;
    }
    let (module, deleted) = match module.strip_suffix(" (deleted)") {
        Some(module) => (module, true),
        None => (module, false),
    };
    let kind = if module.starts_with("[kernel") {
        FrameKind::Kernel
    } else if module == "//anon" || module.starts_with('[') || module.starts_with("/memfd:") {
        FrameKind::NoFile
    } else if deleted {
        FrameKind::Deleted
    } else if offset.is_none() {
        FrameKind::NoOffset
    } else {
        FrameKind::File
    };
    Some(ParsedFrame {
        kind,
        module: Some(module),
        offset: offset.unwrap_or(0),
        ip,
    })
}

struct Reader {
    limits: PerfLimits,
    profile: Profile,
    module_at: HashMap<String, u32>,
    /// The sample the next frame lines belong to; `None` between
    /// samples, and for samples of another event.
    open: bool,
    /// Frame lines that follow the header of a sample of another event.
    skipping_other_event: bool,
    chain_cut: bool,
    /// Per kept event: a hash of the whole name.
    event_whole: Vec<u64>,
}

impl Reader {
    fn unknown(&mut self, line: &str) {
        self.profile.unknown_lines += 1;
        if self.profile.unknown_examples.len() < EXAMPLES {
            self.profile
                .unknown_examples
                .push(line.chars().take(EXAMPLE_CHARS).collect());
        }
    }

    /// The place of `name` in [`Profile::events`]: its own entry, or the
    /// last one when [`EVENTS_KEPT`] others are there already.
    fn event_place(&mut self, name: &str) -> usize {
        let mut end = name.len().min(EVENT_NAME_BYTES);
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        let name_cut = end < name.len();
        // A hash of the whole name tells another name that shares its
        // start.
        let whole = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            name.hash(&mut hasher);
            hasher.finish()
        };
        self.profile.event_names_cut += u64::from(name_cut);
        let name = &name[..end];
        let events = &mut self.profile.events;
        if let Some(at) = events
            .iter()
            .take(EVENTS_KEPT)
            .position(|event| event.name == name)
        {
            if let Some(first) = self.event_whole.get(at) {
                self.profile.event_names_merged |= whole != *first;
            }
            return at;
        }
        if events.len() < EVENTS_KEPT {
            self.event_whole.push(whole);
            events.push(EventCount {
                name: name.to_string(),
                samples: 0,
            });
            return events.len() - 1;
        }
        // Past the limit: one entry for all the rest.
        self.profile.events_limited = true;
        if events.len() == EVENTS_KEPT {
            events.push(EventCount {
                name: OTHER_EVENTS.to_string(),
                samples: 0,
            });
        }
        events.len() - 1
    }

    fn add_frame(&mut self, text: &str) -> bool {
        let Some(parsed) = parse_frame(text) else {
            return false;
        };
        if self.profile.frames.len() >= self.limits.frames {
            self.profile.stopped = Some("frames");
            return true;
        }
        let Some(sample) = self.profile.samples.last_mut() else {
            return false;
        };
        if sample.frames as usize >= self.limits.frames_per_sample || sample.frames == u16::MAX {
            if !self.chain_cut {
                self.chain_cut = true;
                self.profile.chains_cut += 1;
            }
            return true;
        }
        sample.frames += 1;
        let mut kind = parsed.kind;
        let mut module = u32::MAX;
        if let Some(name) = parsed.module {
            match self.module_at.get(name) {
                Some(at) => module = *at,
                None if self.profile.modules.len() < self.limits.modules => {
                    module = self.profile.modules.len() as u32;
                    self.profile.modules.push(name.to_string());
                    self.module_at.insert(name.to_string(), module);
                }
                None => kind = FrameKind::ModulesPastLimit,
            }
        }
        self.profile.frames.push(Frame {
            kind,
            module,
            offset: parsed.offset,
            ip: parsed.ip,
        });
        true
    }
}

/// Read the text of `perf script` ([`SCRIPT_FIELDS`]).
///
/// Only the samples of the first event are kept; those of another are
/// counted in [`Profile::events`]. Errors are those of the reader.
pub fn parse_script(mut input: impl BufRead, limits: PerfLimits) -> std::io::Result<Profile> {
    let mut reader = Reader {
        limits,
        profile: Profile::default(),
        module_at: HashMap::new(),
        open: false,
        skipping_other_event: false,
        chain_cut: false,
        event_whole: Vec::new(),
    };
    let mut raw = Vec::new();
    loop {
        if reader.profile.bytes >= limits.bytes {
            reader.profile.stopped = Some("bytes");
            break;
        }
        let Some((consumed, long)) = next_line(&mut input, &mut raw, limits.line_bytes)? else {
            break;
        };
        reader.profile.bytes += consumed;
        if long {
            reader.profile.long_lines += 1;
            // What follows is not the rest of the sample before it.
            reader.open = false;
            reader.skipping_other_event = false;
            continue;
        }
        let line = String::from_utf8_lossy(&raw);
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            reader.open = false;
            reader.skipping_other_event = false;
            continue;
        }
        if let Some(frame) = line.strip_prefix('\t') {
            if reader.open {
                if !reader.add_frame(frame) {
                    reader.unknown(line);
                }
                if reader.profile.stopped.is_some() {
                    break;
                }
            } else if !reader.skipping_other_event {
                // Frames of a sample of another event are not unknown;
                // frames of no sample at all are.
                reader.unknown(line);
            }
            continue;
        }
        match header(line) {
            Some(header) => {
                reader.chain_cut = false;
                let at = reader.event_place(header.event);
                reader.profile.events[at].samples += 1;
                if at != 0 {
                    reader.open = false;
                    reader.skipping_other_event = true;
                    continue;
                }
                reader.skipping_other_event = false;
                if reader.profile.samples.len() >= limits.samples {
                    reader.profile.events[at].samples -= 1;
                    reader.profile.stopped = Some("samples");
                    break;
                }
                reader.profile.samples.push(Sample {
                    pid: header.pid,
                    tid: header.tid,
                    time_us: header.time_us,
                    first_frame: reader.profile.frames.len() as u32,
                    frames: 0,
                });
                reader.open = true;
                if !header.rest.is_empty() {
                    if !reader.add_frame(header.rest) {
                        reader.unknown(line);
                    }
                    if reader.profile.stopped.is_some() {
                        break;
                    }
                }
            }
            None => {
                // Whatever follows a line that is not a frame is not the
                // rest of the sample before it.
                reader.open = false;
                reader.skipping_other_event = false;
                reader.unknown(line);
            }
        }
    }
    let profile = &mut reader.profile;
    profile.samples_without_frames = profile
        .samples
        .iter()
        .filter(|sample| sample.frames == 0)
        .count() as u64;
    Ok(reader.profile)
}
