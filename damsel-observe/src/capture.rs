//! Capture at the writable-to-executable flip: run a program under gdb
//! and save the memory that it makes executable after writing it.
//!
//! A packed or self-unpacking program writes its code into memory and
//! then makes the memory executable. `strace` records that call but
//! cannot read the program's memory at that instant, and a process has
//! one tracer, so this uses gdb, which can (ADR-0004, "Acting at the
//! moment of an event"). The adapter is one generated gdb script
//! (`capture/gdb_capture.py`, with a version) and the reading of what it
//! wrote, and nothing else: gdb stops the program at `mprotect`,
//! `pkey_mprotect`, `mmap` and `mremap`, reads the pages before the call
//! runs, and writes them to `capture-NNNN.bin` with one JSON line each in
//! `capture.jsonl`.
//!
//! What this crate adds is the image: a saved region is wrapped as an
//! ELF64 file with one segment at the address the region had, so that
//! `damsel analyze` reads it and the commands on its project follow. No loader for raw bytes exists,
//! and the ELF loader already reads any little-endian ELF64 for the
//! architectures in scope.
//!
//! Everything the program controls is bounded (see [`CaptureLimits`]).
//! The script bounds what it reads and writes; this module bounds what it
//! reads back, because the script runs next to the program and its files
//! are files of the same user.

use serde::{Deserialize, Serialize, Serializer};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The version of the generated script. The script says its own version
/// in its first line of output, and a different one is refused.
pub const SCRIPT_VERSION: u32 = 1;

/// The gdb versions this adapter was tested with. Another version runs,
/// with a note.
pub const TESTED_GDB_MAJOR_VERSIONS: &[u32] = &[15];

const SCRIPT: &str = include_str!("capture/gdb_capture.py");
const DRIVER: &str = include_str!("capture/driver.gdb");

/// The text of the gdb script, for the tests and for a reader.
pub fn script_text() -> &'static str {
    SCRIPT
}

/// Names of the files in the output directory that are not captures.
pub const SCRIPT_FILE: &str = "capture.py";
pub const DRIVER_FILE: &str = "driver.gdb";
pub const EVENTS_FILE: &str = "capture.jsonl";

/// Most that the script and this module will keep, whatever was asked.
pub const MAX_CAPTURES_CEILING: u32 = 4096;
pub const MAX_BYTES_CEILING: u64 = 1 << 30;
pub const MAX_TOTAL_BYTES_CEILING: u64 = 16 << 30;
pub const MAX_STOPS_CEILING: u64 = 100_000_000;
pub const MAX_TIMEOUT_SECONDS: u64 = 24 * 3600;

/// The smallest size of a capture: one page of the smallest size.
pub const MIN_BYTES: u64 = 4096;

/// What a run may take, for everything the program controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CaptureLimits {
    /// Regions saved.
    pub max_captures: u32,
    /// Bytes saved of one region (whole pages; the rest is left out).
    pub max_bytes: u64,
    /// Bytes saved in all.
    pub max_total_bytes: u64,
    /// Stops at the four system calls before catching ends. Most are
    /// `mmap` calls that are not of interest.
    pub max_stops: u64,
    /// Seconds the whole run may take, program included.
    pub timeout_seconds: u64,
}

impl Default for CaptureLimits {
    fn default() -> Self {
        Self {
            max_captures: 64,
            max_bytes: 16 << 20,
            max_total_bytes: 256 << 20,
            max_stops: 200_000,
            timeout_seconds: 120,
        }
    }
}

impl CaptureLimits {
    /// The first limit that is outside what is allowed.
    pub fn check(&self) -> Result<(), CaptureError> {
        let fail = |what: &str, low: u64, high: u64| {
            Err(CaptureError::BadLimit(format!(
                "{what} must be from {low} to {high}"
            )))
        };
        if !(1..=u64::from(MAX_CAPTURES_CEILING)).contains(&u64::from(self.max_captures)) {
            return fail("--max-captures", 1, MAX_CAPTURES_CEILING.into());
        }
        if !(MIN_BYTES..=MAX_BYTES_CEILING).contains(&self.max_bytes) {
            return fail("--max-bytes", MIN_BYTES, MAX_BYTES_CEILING);
        }
        if !(MIN_BYTES..=MAX_TOTAL_BYTES_CEILING).contains(&self.max_total_bytes) {
            return fail("--max-total-bytes", MIN_BYTES, MAX_TOTAL_BYTES_CEILING);
        }
        if !(1..=MAX_STOPS_CEILING).contains(&self.max_stops) {
            return fail("--max-stops", 1, MAX_STOPS_CEILING);
        }
        if !(1..=MAX_TIMEOUT_SECONDS).contains(&self.timeout_seconds) {
            return fail("--timeout", 1, MAX_TIMEOUT_SECONDS);
        }
        Ok(())
    }
}

/// Why a capture could not be made or read.
#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("capturing from a running program is not supported on this platform")]
    UnsupportedPlatform,
    #[error("{0}")]
    BadLimit(String),
    #[error("`gdb` was not found on PATH; {hint}")]
    ToolMissing { hint: &'static str },
    #[error("`gdb` cannot be used: {0}")]
    ToolUnusable(String),
    #[error("gdb did not start the program: {0}")]
    NotStarted(String),
    #[error(
        "the program is built for {0}, and capture reads the registers of x86-64 and arm64 programs only"
    )]
    UnsupportedArchitecture(String),
    #[error("the program {0} was not found")]
    ProgramNotFound(String),
    #[error("{0}")]
    ProgramNotElf64(String),
    #[error("the program {0} has no execute permission for this user")]
    ProgramNotExecutable(String),
    #[error("{0}")]
    Unwritable(String),
    #[error("{0}")]
    Events(String),
}

/// What the program does to its memory that is worth a copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureKind {
    /// Pages that are writable are made executable: code the program
    /// wrote is about to run.
    WritableToExecutable,
    /// Pages are made writable and executable at once.
    WritableAndExecutable,
    /// A mapping that is writable and executable is moved.
    WritableAndExecutableMoved,
}

fn hex<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&format_args!("{value:#x}"))
}

fn optional_hex<S: Serializer>(value: &Option<u64>, serializer: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(value) => hex(value, serializer),
        None => serializer.serialize_none(),
    }
}

/// One frame of the stack of the thread that made the call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureFrame {
    #[serde(serialize_with = "hex")]
    pub pc: u64,
    /// The function gdb names for the address.
    pub function: Option<String>,
    /// The file mapped at the address, when there is one.
    pub module: Option<String>,
    /// The offset in that file.
    #[serde(serialize_with = "optional_hex")]
    pub file_offset: Option<u64>,
}

/// One region saved at the moment its pages became executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CapturedRegion {
    /// 1-based, in the order of capture; the file names carry it.
    pub index: u32,
    pub syscall: String,
    pub kind: CaptureKind,
    /// Address of the first byte saved.
    #[serde(serialize_with = "hex")]
    pub address: u64,
    /// Bytes saved.
    pub size: u64,
    /// Bytes of the region the call named, when more were saved than
    /// the limits allow.
    pub region_size: u64,
    pub truncated: bool,
    /// Protection of the pages before the call.
    pub old_prot: String,
    /// Protection the call gives them.
    pub new_prot: String,
    pub pid: u32,
    pub tid: u32,
    /// gdb's number of the thread.
    pub thread: u32,
    pub thread_name: Option<String>,
    pub frames: Vec<CaptureFrame>,
    /// The saved bytes, by name inside the output directory.
    pub bytes_file: String,
    /// The same bytes as an image `damsel` opens; `None` when the bytes
    /// could not be read back.
    pub image_file: Option<String>,
    /// Why there is no image.
    pub problem: Option<String>,
    /// The call returned an error, so the pages did not become
    /// executable: this is not a flip.
    pub call_failed: bool,
    /// Another thread wrote to the pages between the start of the call
    /// and its end; the saved bytes are the later ones, which are the
    /// ones that can run.
    pub changed_after_capture: bool,
}

/// Something the run did not do, or did not save.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CaptureNote {
    pub kind: String,
    pub why: Option<String>,
    pub limit: Option<String>,
    pub syscall: Option<String>,
    #[serde(default, serialize_with = "optional_hex")]
    pub address: Option<u64>,
    pub size: Option<u64>,
    pub new_prot: Option<String>,
    pub pid: Option<u32>,
    pub tid: Option<u32>,
}

/// How the run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    /// The program exited while it was being caught.
    Exited,
    /// A limit ended the catching; the program ran on untraced and
    /// exited.
    Limit,
    /// The time limit ended gdb and the program.
    Timeout,
    /// gdb ended before the program did and before it said so.
    GdbStopped,
    /// `damsel` was asked to stop (SIGINT, SIGTERM or SIGHUP): gdb and
    /// the program were ended.
    Interrupted,
}

/// What a run left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaptureReport {
    pub script_version: u32,
    pub gdb_version: Option<String>,
    /// gdb's name of the architecture: `i386:x86-64` or `aarch64`.
    pub arch: String,
    /// The exit code of the program; `None` when a signal ended it or
    /// it did not end.
    pub exit_status: Option<i32>,
    /// The signal that ended the program, when one did.
    pub exit_signal: Option<i32>,
    /// The signal (SIGINT, SIGTERM or SIGHUP) that `damsel` got and that
    /// ended the run, when `ended` is `interrupted`.
    pub interrupted_by_signal: Option<i32>,
    pub ended: Ended,
    pub captures: Vec<CapturedRegion>,
    pub notes: Vec<CaptureNote>,
    /// Bytes saved in all.
    pub bytes: u64,
    /// Stops at the four calls.
    pub stops: u64,
    /// Lines of the script's log that were not understood or went past
    /// a limit.
    pub lines_left_out: u64,
}

// What the script writes, line by line.

#[derive(Debug, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Start {
        script_version: u32,
        gdb_version: Option<String>,
        arch: String,
    },
    Running {
        pid: u32,
    },
    Capture(Box<CaptureWire>),
    Note(CaptureNote),
    Outcome {
        index: u32,
        #[serde(default)]
        call_failed: bool,
        #[serde(default)]
        changed_after_capture: bool,
    },
    Fatal {
        kind: String,
        arch: Option<String>,
    },
    End {
        reason: String,
        started: bool,
        exit_code: Option<i32>,
        #[serde(default)]
        exit_signal: Option<i32>,
        stops: u64,
    },
}

#[derive(Debug, Deserialize)]
struct CaptureWire {
    index: u32,
    syscall: String,
    kind: CaptureKind,
    address: u64,
    size: u64,
    region_size: u64,
    truncated: bool,
    old_prot: String,
    new_prot: String,
    pid: u32,
    tid: u32,
    thread: u32,
    thread_name: Option<String>,
    frames: Vec<CaptureFrame>,
    /// Set by an `outcome` line that follows.
    #[serde(skip)]
    call_failed: bool,
    #[serde(skip)]
    changed_after_capture: bool,
}

/// Most frames and longest name kept of what the script wrote.
const MAX_FRAMES: usize = 64;
const MAX_NAME: usize = 256;
/// Most of the script's log that is read, and the longest line.
const MAX_EVENTS_BYTES: u64 = 64 << 20;
const MAX_LINE_BYTES: usize = 1 << 20;
/// Most notes kept.
const MAX_NOTES: usize = 1000;

fn clip(text: String) -> String {
    if text.chars().count() <= MAX_NAME {
        text
    } else {
        text.chars().take(MAX_NAME).collect()
    }
}

fn clip_option(text: Option<String>) -> Option<String> {
    text.map(clip)
}

/// The architecture of an image, for its machine field.
fn machine_of(arch: &str) -> Option<u16> {
    match arch {
        "i386:x86-64" => Some(62),
        "aarch64" => Some(183),
        _ => None,
    }
}

/// The file name of capture `index` with `extension`.
pub fn capture_file_name(index: u32, extension: &str) -> String {
    format!("capture-{index:04}.{extension}")
}

/// Offset of the bytes in an image: one page, so that the offset and the
/// address agree modulo the segment alignment.
const IMAGE_ALIGN: u64 = 0x1000;

/// `bytes` as an ELF64 file for `arch` (gdb's name for it) with one
/// segment, readable and executable, loaded at `address`, a `.text`
/// section over it, and the entry point at its start. `None` when the
/// architecture is not one this reads or the bytes would run past the
/// end of the address space.
pub fn region_image(arch: &str, address: u64, bytes: &[u8]) -> Option<Vec<u8>> {
    let machine = machine_of(arch)?;
    let length = bytes.len() as u64;
    address.checked_add(length)?;
    if length == 0 || !address.is_multiple_of(IMAGE_ALIGN) {
        return None;
    }
    const STRINGS: &[u8] = b"\0.text\0.shstrtab\0";
    let strings_at = IMAGE_ALIGN + length;
    let headers_at = (strings_at + STRINGS.len() as u64).next_multiple_of(8);
    let mut out = Vec::with_capacity((headers_at + 3 * 64) as usize);
    // ELF header.
    out.extend_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1, 0]);
    out.extend_from_slice(&[0; 8]);
    out.extend_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    out.extend_from_slice(&machine.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&address.to_le_bytes()); // entry
    out.extend_from_slice(&64u64.to_le_bytes()); // program headers
    out.extend_from_slice(&headers_at.to_le_bytes()); // section headers
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&64u16.to_le_bytes());
    out.extend_from_slice(&56u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&64u16.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    // The one program header: PT_LOAD, R+X.
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&5u32.to_le_bytes());
    out.extend_from_slice(&IMAGE_ALIGN.to_le_bytes());
    out.extend_from_slice(&address.to_le_bytes());
    out.extend_from_slice(&address.to_le_bytes());
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&IMAGE_ALIGN.to_le_bytes());
    out.resize(IMAGE_ALIGN as usize, 0);
    out.extend_from_slice(bytes);
    out.extend_from_slice(STRINGS);
    out.resize(headers_at as usize, 0);
    let section = |out: &mut Vec<u8>,
                   name: u32,
                   kind: u32,
                   flags: u64,
                   addr: u64,
                   offset: u64,
                   size: u64,
                   align: u64| {
        out.extend_from_slice(&name.to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&addr.to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&align.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
    };
    section(&mut out, 0, 0, 0, 0, 0, 0, 0);
    // SHT_PROGBITS, SHF_ALLOC | SHF_EXECINSTR.
    section(&mut out, 1, 1, 6, address, IMAGE_ALIGN, length, 16);
    // SHT_STRTAB.
    section(&mut out, 7, 3, 0, 0, strings_at, STRINGS.len() as u64, 1);
    Some(out)
}

/// The end of the log: reason, started, exit code, exit signal, stops.
type LogEnd = (String, bool, Option<i32>, Option<i32>, u64);

/// What the script's log says, before the files are looked at.
struct Log {
    start: Option<(u32, Option<String>, String)>,
    fatal: Option<(String, Option<String>)>,
    pid: Option<u32>,
    end: Option<LogEnd>,
    captures: Vec<CaptureWire>,
    notes: Vec<CaptureNote>,
    left_out: u64,
    /// The log was longer than is read; the end of it is missing.
    cut: bool,
}

fn read_log(bytes: &[u8], limits: &CaptureLimits) -> Log {
    let mut log = Log {
        start: None,
        fatal: None,
        pid: None,
        end: None,
        captures: Vec::new(),
        notes: Vec::new(),
        left_out: 0,
        cut: false,
    };
    for line in bytes.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        if line.len() > MAX_LINE_BYTES {
            log.left_out += 1;
            continue;
        }
        let Ok(event) = serde_json::from_slice::<Event>(line) else {
            log.left_out += 1;
            continue;
        };
        match event {
            Event::Start {
                script_version,
                gdb_version,
                arch,
            } => {
                if log.start.is_none() {
                    log.start = Some((script_version, gdb_version, arch));
                }
            }
            Event::Running { pid } => log.pid = Some(pid),
            Event::Capture(mut wire) => {
                // The script keeps to the limits; a log that does not
                // is not believed.
                if log.captures.len() >= limits.max_captures as usize
                    || wire.size > limits.max_bytes
                    || wire.index != log.captures.len() as u32 + 1
                {
                    log.left_out += 1;
                    continue;
                }
                wire.frames.truncate(MAX_FRAMES);
                for frame in &mut wire.frames {
                    frame.function = clip_option(frame.function.take());
                    frame.module = clip_option(frame.module.take());
                }
                wire.syscall = clip(wire.syscall);
                wire.old_prot = clip(wire.old_prot);
                wire.new_prot = clip(wire.new_prot);
                wire.thread_name = clip_option(wire.thread_name);
                log.captures.push(*wire);
            }
            Event::Note(mut note) => {
                if log.notes.len() >= MAX_NOTES {
                    log.left_out += 1;
                    continue;
                }
                note.kind = clip(note.kind);
                note.why = clip_option(note.why);
                note.limit = clip_option(note.limit);
                note.syscall = clip_option(note.syscall);
                note.new_prot = clip_option(note.new_prot);
                log.notes.push(note);
            }
            Event::Outcome {
                index,
                call_failed,
                changed_after_capture,
            } => {
                let wire = index
                    .checked_sub(1)
                    .and_then(|at| log.captures.get_mut(at as usize));
                match wire {
                    Some(wire) => {
                        wire.call_failed |= call_failed;
                        wire.changed_after_capture |= changed_after_capture;
                    }
                    None => log.left_out += 1,
                }
            }
            Event::Fatal { kind, arch } => log.fatal = Some((kind, arch)),
            Event::End {
                reason,
                started,
                exit_code,
                exit_signal,
                stops,
            } => log.end = Some((reason, started, exit_code, exit_signal, stops)),
        }
    }
    log
}

/// Read `path` as a regular file of at most `limit` bytes.
#[cfg(target_os = "linux")]
fn read_regular(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let Some(text) = path.to_str() else {
        return Err("the path is not UTF-8".to_string());
    };
    match crate::linux::open_regular(text) {
        Ok(crate::linux::Opened::File(file, _)) => {
            let mut bytes = Vec::new();
            file.take(limit + 1)
                .read_to_end(&mut bytes)
                .map_err(|error| error.to_string())?;
            if bytes.len() as u64 > limit {
                return Err(format!("more than {limit} bytes"));
            }
            Ok(bytes)
        }
        Ok(crate::linux::Opened::Other(_)) => Err("not a regular file".to_string()),
        Err(error) => Err(error.to_string()),
    }
}

/// Read the first `limit` bytes of `path`, a regular file, cut back to
/// the last whole line when the file is longer. The flag says it was.
#[cfg(target_os = "linux")]
fn read_prefix(path: &Path, limit: u64) -> Result<(Vec<u8>, bool), String> {
    use std::io::Read;
    let Some(text) = path.to_str() else {
        return Err("the path is not UTF-8".to_string());
    };
    match crate::linux::open_regular(text) {
        Ok(crate::linux::Opened::File(file, _)) => {
            let mut bytes = Vec::new();
            file.take(limit + 1)
                .read_to_end(&mut bytes)
                .map_err(|error| error.to_string())?;
            if bytes.len() as u64 <= limit {
                return Ok((bytes, false));
            }
            bytes.truncate(limit as usize);
            let whole = bytes
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(0, |at| at + 1);
            bytes.truncate(whole);
            Ok((bytes, true))
        }
        Ok(crate::linux::Opened::Other(_)) => Err("not a regular file".to_string()),
        Err(error) => Err(error.to_string()),
    }
}

/// What an ELF header says about a program, from its first 20 bytes.
/// `Ok(())` for a little-endian ELF64 of x86-64 or arm64.
#[cfg(target_os = "linux")]
fn check_header(name: &str, header: &[u8]) -> Result<(), CaptureError> {
    if header.starts_with(b"#!") {
        return Err(CaptureError::ProgramNotElf64(format!(
            "{name} is a script (it starts with `#!`); capture runs a compiled program: name the interpreter and give the script as its argument"
        )));
    }
    if header.len() < 20 || !header.starts_with(b"\x7fELF") {
        return Err(CaptureError::ProgramNotElf64(format!(
            "{name} is not an ELF file"
        )));
    }
    if header[4] == 1 {
        return Err(CaptureError::UnsupportedArchitecture(
            "a 32-bit ELF file".to_string(),
        ));
    }
    if header[4] != 2 {
        return Err(CaptureError::ProgramNotElf64(format!(
            "{name} is not an ELF64 file"
        )));
    }
    if header[5] != 1 {
        return Err(CaptureError::UnsupportedArchitecture(
            "a big-endian ELF file".to_string(),
        ));
    }
    let machine = u16::from_le_bytes([header[18], header[19]]);
    if !matches!(machine, 62 | 183) {
        return Err(CaptureError::UnsupportedArchitecture(format!(
            "an ELF file of machine {machine}"
        )));
    }
    Ok(())
}

/// The file the program names, searched in PATH when it has no slash.
#[cfg(target_os = "linux")]
fn resolve_program(name: &OsString) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    if name.as_bytes().contains(&b'/') {
        return Some(PathBuf::from(name));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// Whether this user may execute `path` (the answer of the kernel's
/// `access`; only used to give a specific message, since gdb's own error
/// for it is hidden).
#[cfg(target_os = "linux")]
fn can_execute(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(text) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `text` is a NUL-terminated path that lives through the call.
    unsafe { libc::access(text.as_ptr(), libc::X_OK) == 0 }
}

/// Check, before gdb starts, that the program exists and is an ELF64 of
/// a kind this reads. A failure here is a typed error, and nothing is
/// created.
#[cfg(target_os = "linux")]
fn check_program(program: &[OsString]) -> Result<(), CaptureError> {
    use std::io::Read;
    let Some(name) = program.first() else {
        return Err(CaptureError::ProgramNotFound(String::new()));
    };
    let shown_name = name.to_string_lossy().into_owned();
    let Some(path) = resolve_program(name) else {
        return Err(CaptureError::ProgramNotFound(shown_name));
    };
    let Some(text) = path.to_str() else {
        return Err(CaptureError::ProgramNotElf64(format!(
            "{shown_name}: the path is not UTF-8"
        )));
    };
    match crate::linux::open_regular(text) {
        Ok(crate::linux::Opened::File(file, _)) => {
            let mut header = Vec::new();
            file.take(20)
                .read_to_end(&mut header)
                .map_err(|error| CaptureError::ProgramNotElf64(format!("{shown_name}: {error}")))?;
            check_header(&shown_name, &header)?;
            if can_execute(&path) {
                Ok(())
            } else {
                Err(CaptureError::ProgramNotExecutable(shown_name))
            }
        }
        Ok(crate::linux::Opened::Other(_)) => Err(CaptureError::ProgramNotElf64(format!(
            "{shown_name} is not a regular file"
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(CaptureError::ProgramNotFound(shown_name))
        }
        Err(error) => Err(CaptureError::ProgramNotElf64(format!(
            "{shown_name}: {error}"
        ))),
    }
}

/// The arguments of the gdb run. The script and the driver come first,
/// then the program after `--args`.
pub fn gdb_arguments(script: &Path, driver: &Path, program: &[OsString]) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = ["-nx", "-batch", "-q", "-iex", "set auto-load off", "-x"]
        .iter()
        .map(Into::into)
        .collect();
    arguments.push(script.as_os_str().to_owned());
    arguments.push("-x".into());
    arguments.push(driver.as_os_str().to_owned());
    arguments.push("--args".into());
    arguments.extend(program.iter().cloned());
    arguments
}

/// The settings the script reads, by the names of the variables.
pub fn script_environment(out: &Path, limits: &CaptureLimits) -> Vec<(&'static str, OsString)> {
    vec![
        ("DAMSEL_CAPTURE_DIR", out.as_os_str().to_owned()),
        (
            "DAMSEL_CAPTURE_MAX_CAPTURES",
            limits.max_captures.to_string().into(),
        ),
        (
            "DAMSEL_CAPTURE_MAX_BYTES",
            limits.max_bytes.to_string().into(),
        ),
        (
            "DAMSEL_CAPTURE_MAX_TOTAL",
            limits.max_total_bytes.to_string().into(),
        ),
        (
            "DAMSEL_CAPTURE_MAX_STOPS",
            limits.max_stops.to_string().into(),
        ),
    ]
}

/// The major version in a gdb version such as `15.1` or `12.1.90`.
fn major_version(version: &str) -> Option<u32> {
    version.split('.').next()?.parse().ok()
}

/// A note for a gdb that this adapter was not tested with.
pub fn untested_version_note(version: &str) -> Option<String> {
    let tested =
        major_version(version).is_some_and(|major| TESTED_GDB_MAJOR_VERSIONS.contains(&major));
    (!tested).then(|| {
        format!(
            "gdb {version} was not tested with this adapter (tested: {}); it ran, and a different output is a reason to say so",
            TESTED_GDB_MAJOR_VERSIONS
                .iter()
                .map(|major| format!("{major}.x"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

/// Create the output directory, which must not exist yet, readable by
/// this user only, and write the script and the driver into it.
#[cfg(unix)]
fn prepare_dir(out: &Path) -> Result<(PathBuf, PathBuf), CaptureError> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let unwritable = |what: String| CaptureError::Unwritable(what);
    if let Some(parent) = out.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|error| unwritable(format!("cannot create {}: {error}", parent.display())))?;
    }
    // `create` and not `create_all`: a directory that is already there
    // is someone else's, or holds the files of an earlier run.
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(out)
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::AlreadyExists => unwritable(format!(
                "{} already exists; name a directory that does not",
                out.display()
            )),
            _ => unwritable(format!("cannot create {}: {error}", out.display())),
        })?;
    let write = |name: &str, text: &str| -> Result<PathBuf, CaptureError> {
        let path = out.join(name);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|error| unwritable(format!("cannot create {}: {error}", path.display())))?;
        file.write_all(text.as_bytes())
            .map_err(|error| unwritable(format!("cannot write {}: {error}", path.display())))?;
        Ok(path)
    };
    Ok((write(SCRIPT_FILE, SCRIPT)?, write(DRIVER_FILE, DRIVER)?))
}

/// Run `program` under gdb and read what the script saved into `out`.
///
/// `out` must not exist; it is created. `stdout_to_stderr` sends the
/// output of gdb and of the program to standard error, for a caller
/// whose standard output is a report.
///
/// The run ends when the program does, or at `limits.timeout_seconds`,
/// when gdb is asked to end (it kills the program) and, if it does not,
/// is killed together with the program.
///
/// With `own_children`, this process is a child subreaper for the time of
/// the run, so that what the program leaves when something kills gdb (a
/// process of the program can) is handed to this process and not to init,
/// and every child of this process that did not exist before the run is
/// ended when gdb has ended. Every process that is below this process
/// before the run (its children and what is below them) is left alone,
/// also when its parent ends during the run and it is handed to this
/// process. Set it only when nothing else in this process starts
/// processes during the run: it ends them too. A host that is a
/// subreaper already has every orphan it adopts during the run ended
/// (the setting of the host is restored when the run ends, and stays on
/// if it was on).
pub fn run_capture(
    program: &[OsString],
    out: &Path,
    limits: &CaptureLimits,
    stdout_to_stderr: bool,
    own_children: bool,
) -> Result<CaptureReport, CaptureError> {
    #[cfg(not(all(unix, target_os = "linux")))]
    {
        let _ = (program, out, limits, stdout_to_stderr, own_children);
        Err(CaptureError::UnsupportedPlatform)
    }
    #[cfg(all(unix, target_os = "linux"))]
    {
        linux_run::run(program, out, limits, stdout_to_stderr, own_children)
    }
}

/// Write the image of every region that was read back, and finish the
/// report.
#[cfg(target_os = "linux")]
fn finish(
    log: Log,
    out: &Path,
    limits: &CaptureLimits,
    forced: Option<Ended>,
    gdb_end: (Option<i32>, Option<i32>),
    interrupted_by: Option<i32>,
    run_notes: Vec<CaptureNote>,
) -> Result<CaptureReport, CaptureError> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    // How gdb ended: its exit status, or the signal that ended it.
    let (gdb_exit, gdb_signal) = gdb_end;
    let Some((script_version, gdb_version, arch)) = log.start else {
        let why = match &log.fatal {
            Some((kind, arch)) if kind == "unsupported_architecture" => {
                return Err(CaptureError::UnsupportedArchitecture(
                    arch.clone()
                        .unwrap_or_else(|| "an unknown architecture".into()),
                ));
            }
            Some((kind, _)) => format!("the script stopped: {kind}"),
            None => format!(
                "the script did not start (gdb exited with {}); gdb's own message is above",
                gdb_exit.map_or_else(
                    || format!("signal {}", gdb_signal.unwrap_or(0)),
                    |code| code.to_string()
                )
            ),
        };
        return Err(CaptureError::NotStarted(why));
    };
    if script_version != SCRIPT_VERSION {
        return Err(CaptureError::Events(format!(
            "the script is version {script_version}, this adapter reads version {SCRIPT_VERSION}"
        )));
    }
    // No process and no end, or an end the script wrote because a gdb
    // command failed before the program started: it never ran under gdb.
    let never_ran = log.pid.is_none()
        && forced.is_none()
        && match &log.end {
            None => true,
            Some((reason, started, ..)) => reason == "gdb_error" && !started,
        };
    if never_ran {
        let said = log
            .notes
            .iter()
            .find(|note| note.kind == "gdb_command_failed" || note.kind == "script_failed")
            .and_then(|note| note.why.as_deref())
            .map(|why| format!("; gdb said: {why}"))
            .unwrap_or_default();
        return Err(CaptureError::NotStarted(format!(
            "the program did not run under gdb (its messages are hidden while it runs: try `gdb --args PROGRAM`; a container or the kernel's ptrace_scope setting can forbid ptrace){said}"
        )));
    }
    let timeout_stops = log.end.as_ref().map_or(0, |end| end.4);
    let mut notes = log.notes;
    notes.extend(run_notes);
    if log.cut {
        notes.push(CaptureNote {
            kind: "log_cut".to_string(),
            why: Some(format!(
                "the script's log is longer than {} MiB and only the first part was read: later captures, notes and the end of the run are missing from this report (the files of later captures may still be in the output directory)",
                MAX_EVENTS_BYTES >> 20
            )),
            ..CaptureNote::default()
        });
    }
    let mut captures = Vec::new();
    let mut bytes_total = 0u64;
    for wire in log.captures {
        let bytes_file = capture_file_name(wire.index, "bin");
        let mut region = CapturedRegion {
            index: wire.index,
            syscall: wire.syscall,
            kind: wire.kind,
            address: wire.address,
            size: wire.size,
            region_size: wire.region_size,
            truncated: wire.truncated,
            old_prot: wire.old_prot,
            new_prot: wire.new_prot,
            pid: wire.pid,
            tid: wire.tid,
            thread: wire.thread,
            thread_name: wire.thread_name,
            frames: wire.frames,
            bytes_file: bytes_file.clone(),
            image_file: None,
            problem: None,
            call_failed: wire.call_failed,
            changed_after_capture: wire.changed_after_capture,
        };
        bytes_total = bytes_total.saturating_add(region.size);
        if bytes_total > limits.max_total_bytes {
            region.problem = Some("over the limit for bytes in all".to_string());
            captures.push(region);
            continue;
        }
        match read_regular(&out.join(&bytes_file), limits.max_bytes) {
            Err(why) => region.problem = Some(format!("{bytes_file}: {why}")),
            Ok(bytes) if bytes.len() as u64 != region.size => {
                region.problem = Some(format!(
                    "{bytes_file} holds {} bytes and the log says {}",
                    bytes.len(),
                    region.size
                ));
            }
            Ok(bytes) => match region_image(&arch, region.address, &bytes) {
                None => {
                    region.problem = Some("the address or size cannot be an image".to_string());
                }
                Some(image) => {
                    let name = capture_file_name(wire.index, "elf");
                    let path = out.join(&name);
                    let written = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&path)
                        .and_then(|mut file| file.write_all(&image));
                    match written {
                        Ok(()) => region.image_file = Some(name),
                        Err(error) => region.problem = Some(format!("{}: {error}", path.display())),
                    }
                }
            },
        }
        captures.push(region);
    }
    if let Some(note) = gdb_version.as_deref().and_then(untested_version_note) {
        notes.push(CaptureNote {
            kind: "untested_gdb_version".to_string(),
            why: Some(note),
            ..CaptureNote::default()
        });
    }
    let log_cut = log.cut;
    let gdb_error_end = log.end.as_ref().map(|end| end.0.clone());
    let (ended, exit_status, exit_signal, stops) = match log.end {
        _ if forced.is_some() => (forced.unwrap_or(Ended::Timeout), None, None, timeout_stops),
        // The script's own command failed (its note says how): gdb ended
        // the run, the program did not.
        Some((reason, _, _, _, _)) if reason == "gdb_error" => (Ended::GdbStopped, None, None, 0),
        Some((reason, true, exit_code, exit_signal, stops)) => (
            if reason == "limit" {
                Ended::Limit
            } else {
                Ended::Exited
            },
            exit_code,
            exit_signal,
            stops,
        ),
        _ => (Ended::GdbStopped, None, None, 0),
    };
    if ended == Ended::GdbStopped && !log_cut {
        let script_ended = matches!(&gdb_error_end, Some(reason) if reason == "gdb_error");
        let why = if script_ended {
            // gdb itself is fine: the script stopped the run, and the note
            // before this one says which command or step failed.
            "the script ended the run because a gdb command or a step of the script failed (see the note before this one): the run is not complete, and the program's own processes were ended by damsel afterwards".to_string()
        } else {
            let how = match (gdb_exit, gdb_signal) {
                (_, Some(signal)) => format!("gdb was ended by signal {signal}"),
                (Some(code), None) => format!("gdb exited with status {code}"),
                (None, None) => "how gdb ended is not known".to_string(),
            };
            format!(
                "gdb ended before the program did (it was killed or it failed; the program or a process of it can kill it): the run is not complete, and the program's own processes were ended by damsel afterwards; {how}"
            )
        };
        notes.push(CaptureNote {
            kind: "gdb_stopped".to_string(),
            why: Some(why),
            ..CaptureNote::default()
        });
    }
    Ok(CaptureReport {
        script_version,
        gdb_version,
        arch,
        exit_status,
        exit_signal,
        interrupted_by_signal: interrupted_by,
        ended,
        captures,
        notes,
        bytes: bytes_total.min(limits.max_total_bytes),
        stops,
        lines_left_out: log.left_out,
    })
}

#[cfg(all(unix, target_os = "linux"))]
mod linux_run {
    use super::*;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::time::Instant;

    fn signal(pid: u32, signal: i32) {
        // SAFETY: `kill` with a process id and a signal number has no
        // memory effects.
        unsafe {
            libc::kill(pid as i32, signal);
        }
    }

    /// This process as a child subreaper for the time of a run; the
    /// setting it had comes back when this is dropped.
    struct Subreaper {
        was: libc::c_int,
    }

    impl Subreaper {
        fn set() -> Self {
            let mut was: libc::c_int = 0;
            // SAFETY: `PR_GET_CHILD_SUBREAPER` writes an int through the
            // pointer; `PR_SET_CHILD_SUBREAPER` takes a number.
            unsafe {
                libc::prctl(
                    libc::PR_GET_CHILD_SUBREAPER,
                    &mut was as *mut libc::c_int as libc::c_ulong,
                );
                libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1 as libc::c_ulong);
            }
            Self { was }
        }
    }

    impl Drop for Subreaper {
        fn drop(&mut self) {
            // SAFETY: restores the setting that was read.
            unsafe {
                libc::prctl(libc::PR_SET_CHILD_SUBREAPER, self.was as libc::c_ulong);
            }
        }
    }

    /// Set by the handler of SIGINT, SIGTERM and SIGHUP to the number of
    /// the signal: the run is to end. 0 while none came.
    static INTERRUPTED: AtomicI32 = AtomicI32::new(0);

    extern "C" fn on_signal(number: libc::c_int) {
        INTERRUPTED.store(number, Ordering::Relaxed);
    }

    /// The handlers of the three signals while a run is going, and the
    /// ones they replaced, which come back when this is dropped.
    struct Handlers {
        old: Vec<(libc::c_int, libc::sigaction)>,
    }

    impl Handlers {
        fn install() -> Self {
            INTERRUPTED.store(0, Ordering::Relaxed);
            let mut old = Vec::new();
            for number in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                // SAFETY: the action is zeroed and then given a handler that
                // only stores to an atomic; `previous` is written by the call.
                unsafe {
                    // A signal the caller ignores (as `nohup` does) stays
                    // ignored.
                    let mut current: libc::sigaction = std::mem::zeroed();
                    if libc::sigaction(number, std::ptr::null(), &mut current) == 0
                        && current.sa_sigaction == libc::SIG_IGN
                    {
                        continue;
                    }
                    let mut action: libc::sigaction = std::mem::zeroed();
                    action.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as usize;
                    libc::sigemptyset(&mut action.sa_mask);
                    let mut previous: libc::sigaction = std::mem::zeroed();
                    if libc::sigaction(number, &action, &mut previous) == 0 {
                        old.push((number, previous));
                    }
                }
            }
            Self { old }
        }
    }

    impl Drop for Handlers {
        fn drop(&mut self) {
            for (number, previous) in &self.old {
                // SAFETY: restores an action that `sigaction` returned.
                unsafe {
                    libc::sigaction(*number, previous, std::ptr::null_mut());
                }
            }
        }
    }

    /// `(state, parent, start time)` of process `pid`, from its stat
    /// line. The start time tells a process from a later one with the
    /// same number.
    fn stat_full(pid: u32) -> Option<(u8, u32, u64)> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // The name can hold anything, up to the last closing bracket.
        let after = stat.get(stat.rfind(')')? + 1..)?;
        let mut fields = after.split_whitespace();
        let state = *fields.next()?.as_bytes().first()?;
        let parent = fields.next()?.parse().ok()?;
        let start = fields.nth(17)?.parse().ok()?;
        Some((state, parent, start))
    }

    /// `(parent, start time)` of process `pid`.
    fn stat_of(pid: u32) -> Option<(u32, u64)> {
        stat_full(pid).map(|(_, parent, start)| (parent, start))
    }

    /// Whether `pid` is still the process that started at `start` and has
    /// not ended (a zombie has).
    fn running_since(pid: u32, start: u64) -> bool {
        stat_full(pid).is_some_and(|(state, _, now)| now == start && !matches!(state, b'Z' | b'X'))
    }

    /// Most processes that are looked at when ending a run.
    pub(super) const MAX_PROCESSES: usize = 4096;
    /// Most rounds of looking for processes that were made meanwhile.
    const MAX_ROUNDS: usize = 50;
    /// Most seconds the walk over processes may take in all (after the 3 s
    /// that gdb is given to end), whatever the rounds and the bounds of one
    /// look add up to.
    pub(super) const WALK_SECONDS: u64 = 10;

    /// The parents of the processes that have not ended, as
    /// `parent -> [(pid, start time)]`, from one look at `/proc`, and
    /// whether the look stopped at its bound.
    fn family() -> (std::collections::HashMap<u32, Vec<(u32, u64)>>, bool) {
        let mut family = std::collections::HashMap::<u32, Vec<(u32, u64)>>::new();
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return (family, false);
        };
        let mut cut = false;
        for (at, entry) in entries.flatten().enumerate() {
            if at >= 10 * MAX_PROCESSES {
                cut = true;
                break;
            }
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok())
            else {
                continue;
            };
            if let Some((state, parent, start)) = stat_full(pid)
                && !matches!(state, b'Z' | b'X')
            {
                family.entry(parent).or_default().push((pid, start));
            }
        }
        (family, cut)
    }

    /// The children of `me` in any state, zombies included (one look at
    /// `/proc`, bounded as `family` is): a child that has ended and has not
    /// been waited for yet is still its parent's to wait for. At most
    /// `limit` children are returned, and whether the bound or the bound on
    /// the entries of `/proc` cut the look.
    pub(super) fn children_of(me: u32, limit: usize, scan: usize) -> (Vec<(u32, u64)>, bool) {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return (Vec::new(), false);
        };
        let mut children = Vec::new();
        let mut cut = false;
        for (seen, entry) in entries.flatten().enumerate() {
            if seen >= scan {
                cut = true;
                break;
            }
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            if let Some((_, parent, start)) = stat_full(pid)
                && parent == me
            {
                if children.len() >= limit {
                    cut = true;
                    break;
                }
                children.push((pid, start));
            }
        }
        (children, cut)
    }

    /// The processes below `roots` in `family` (at most `MAX_PROCESSES`),
    /// and whether the bound cut the walk.
    pub(super) fn below(
        family: &std::collections::HashMap<u32, Vec<(u32, u64)>>,
        roots: &[u32],
    ) -> (Vec<(u32, u64)>, bool) {
        let mut found: Vec<(u32, u64)> = Vec::new();
        let mut seen = std::collections::HashSet::<(u32, u64)>::new();
        let mut queue = roots.to_vec();
        let mut cut = false;
        while let Some(parent) = queue.pop() {
            for entry in family.get(&parent).into_iter().flatten() {
                if found.len() >= MAX_PROCESSES {
                    cut = true;
                } else if seen.insert(*entry) {
                    found.push(*entry);
                    queue.push(entry.0);
                }
            }
        }
        (found, cut)
    }

    /// The processes below `root`, with their start times, and whether
    /// the bounds cut the look.
    #[cfg(test)]
    pub(super) fn descendants(root: u32) -> (Vec<(u32, u64)>, bool) {
        let (family, cut_look) = family();
        let (found, cut_walk) = below(&family, &[root]);
        (found, cut_look || cut_walk)
    }
    /// Stop every process below gdb (and below the ones already known),
    /// again and again until a look finds none that is new: a process
    /// that is stopped cannot fork, so what it forked before is found by
    /// the next look. The processes are added to `known`.
    fn stop_family(gdb: Option<u32>, known: &mut Vec<(u32, u64)>, cut: &mut bool, until: Instant) {
        for _ in 0..MAX_ROUNDS {
            if Instant::now() >= until {
                *cut = true;
                return;
            }
            let (family, cut_look) = family();
            let mut roots: Vec<u32> = gdb.into_iter().collect();
            roots.extend(
                known
                    .iter()
                    .filter(|(pid, start)| running_since(*pid, *start))
                    .map(|(pid, _)| *pid),
            );
            let (found, cut_walk) = below(&family, &roots);
            *cut |= cut_look || cut_walk;
            let have: std::collections::HashSet<(u32, u64)> = known.iter().copied().collect();
            let fresh: Vec<(u32, u64)> = found
                .into_iter()
                .filter(|entry| !have.contains(entry))
                .collect();
            if fresh.is_empty() {
                return;
            }
            for entry in fresh {
                signal(entry.0, libc::SIGSTOP);
                if known.len() < MAX_PROCESSES {
                    known.push(entry);
                } else {
                    *cut = true;
                }
            }
        }
        *cut = true;
    }

    #[cfg(test)]
    pub(super) fn stop_family_for_test(
        known: &mut Vec<(u32, u64)>,
        cut: &mut bool,
        until: Instant,
    ) {
        stop_family(None, known, cut, until);
    }

    #[cfg(test)]
    pub(super) fn kill_family_for_test(
        known: &mut Vec<(u32, u64)>,
        cut: &mut bool,
        until: Instant,
    ) {
        kill_family(None, known, cut, until);
    }

    /// Whether this gdb can run Python scripts.
    fn python_works(gdb: &Path) -> Result<(), CaptureError> {
        let output = Command::new(gdb)
            .args(["-nx", "-batch", "-q", "-ex", "python print(6 * 7)"])
            .stdin(Stdio::null())
            .output()
            .map_err(|error| CaptureError::ToolUnusable(error.to_string()))?;
        if String::from_utf8_lossy(&output.stdout).trim() == "42" {
            Ok(())
        } else {
            Err(CaptureError::ToolUnusable(
                "this gdb was built without Python support, which the capture script needs"
                    .to_string(),
            ))
        }
    }

    pub(super) fn run(
        program: &[OsString],
        out: &Path,
        limits: &CaptureLimits,
        stdout_to_stderr: bool,
        own_children: bool,
    ) -> Result<CaptureReport, CaptureError> {
        limits.check()?;
        check_program(program)?;
        let tool = crate::check_tool("gdb", std::env::var_os("PATH").as_deref());
        let tool = match tool {
            Some(tool) if tool.state == crate::ToolState::Found => tool,
            Some(tool) if tool.state == crate::ToolState::Unusable => {
                return Err(CaptureError::ToolUnusable(
                    tool.detail
                        .unwrap_or_else(|| "it printed no version".into()),
                ));
            }
            Some(tool) => {
                return Err(CaptureError::ToolMissing {
                    hint: tool.install_hint,
                });
            }
            None => {
                return Err(CaptureError::ToolMissing {
                    hint: "install the `gdb` package (apt, dnf, pacman)",
                });
            }
        };
        let gdb = PathBuf::from(tool.path.unwrap_or_else(|| "gdb".to_string()));
        python_works(&gdb)?;
        let (script, driver) = prepare_dir(out)?;
        let mut command = Command::new(&gdb);
        // gdb ends with `damsel`, even when `damsel` is killed: it gets
        // SIGTERM, which makes it kill the program it started and what is
        // below it.
        {
            use std::os::unix::process::CommandExt;
            let parent = std::process::id() as libc::pid_t;
            // SAFETY: the closure runs between fork and exec and calls
            // only `prctl` and `getppid`, which are async-signal-safe.
            unsafe {
                command.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM as libc::c_ulong) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    // A process whose parent exits is handed to gdb and not
                    // to init, so that it stays below gdb and is ended with
                    // it. The setting survives `execve` and is not passed to
                    // the children.
                    if libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1 as libc::c_ulong) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() != parent {
                        return Err(std::io::Error::other("damsel ended while gdb started"));
                    }
                    Ok(())
                });
            }
        }
        command
            .args(gdb_arguments(&script, &driver, program))
            .env("LC_ALL", "C")
            .env("LANGUAGE", "C");
        for (name, value) in script_environment(out, limits) {
            command.env(name, value);
        }
        if stdout_to_stderr {
            use std::os::fd::AsFd;
            if let Ok(stderr) = std::io::stderr().as_fd().try_clone_to_owned() {
                command.stdout(Stdio::from(stderr));
            }
        }
        let handlers = Handlers::install();
        let me = std::process::id();
        let mut run_notes_before: Vec<CaptureNote> = Vec::new();
        // The processes below this process before the run are not touched:
        // the children, and what is below them, because a grandchild whose
        // parent ends during the run is handed to this process and would
        // look new.
        let mut before: Vec<(u32, u64)> = Vec::new();
        // The children of this process among them: the host waits for
        // those itself, and the others are not its to wait for.
        let mut direct: Vec<(u32, u64)> = Vec::new();
        if own_children {
            let (look, cut_look) = family();
            let (below_me, cut_walk) = below(&look, &[me]);
            before = below_me;
            let (children, cut_children) = children_of(me, MAX_PROCESSES, 10 * MAX_PROCESSES);
            direct = children;
            if cut_look || cut_walk || cut_children {
                run_notes_before.push(CaptureNote {
                    kind: "process_walk_bounded".to_string(),
                    why: Some(format!(
                        "the look at what is below this process before the run was cut ({MAX_PROCESSES} processes or {} entries of /proc): a process from before the run that is handed to this process during the run can be ended with the run",
                        10 * MAX_PROCESSES
                    )),
                    ..CaptureNote::default()
                });
            }
        }
        let _subreaper = own_children.then(Subreaper::set);
        let mut child = command
            .spawn()
            .map_err(|error| CaptureError::ToolUnusable(error.to_string()))?;
        if let Some((_, start)) = stat_of(child.id()) {
            before.push((child.id(), start));
            direct.push((child.id(), start));
        }
        let owned = own_children.then_some(Owned {
            me,
            before: before.as_slice(),
            direct: direct.as_slice(),
        });
        let deadline = Instant::now() + Duration::from_secs(limits.timeout_seconds);
        let events = out.join(EVENTS_FILE);
        let mut forced = None;
        let mut run_notes = run_notes_before;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if INTERRUPTED.load(Ordering::Relaxed) != 0 => {
                    forced = Some(Ended::Interrupted);
                    break None;
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Ok(None) => {
                    forced = Some(Ended::Timeout);
                    break None;
                }
                Err(error) => {
                    end_run(&mut child, &events, &mut run_notes, owned);
                    return Err(CaptureError::ToolUnusable(error.to_string()));
                }
            }
        };
        if forced.is_some() {
            end_run(&mut child, &events, &mut run_notes, owned);
        } else if owned.is_some() {
            // gdb ended by itself, or something killed it: what it left is
            // below this process now.
            let mut known = Vec::new();
            let mut cut = false;
            let until = Instant::now() + Duration::from_secs(WALK_SECONDS);
            kill_family(owned, &mut known, &mut cut, until);
            note_bound(cut, &mut run_notes);
        }
        let interrupted_by = match (forced, INTERRUPTED.load(Ordering::Relaxed)) {
            (Some(Ended::Interrupted), number) if number != 0 => Some(number),
            _ => None,
        };
        drop(handlers);
        let (bytes, cut) = read_prefix(&events, MAX_EVENTS_BYTES).unwrap_or_default();
        let mut log = read_log(&bytes, limits);
        log.cut = cut;
        let gdb_exit = status.and_then(|status| status.code());
        let gdb_signal =
            status.and_then(|status| std::os::unix::process::ExitStatusExt::signal(&status));
        finish(
            log,
            out,
            limits,
            forced,
            (gdb_exit, gdb_signal),
            interrupted_by,
            run_notes,
        )
    }

    /// End gdb, and with it the program and what it started: every
    /// process below gdb is stopped first (again until a look finds no new
    /// one, so that nothing forks meanwhile), gdb is asked to end (it kills
    /// what it started when it is asked to end), and after a few seconds
    /// it is killed. Then everything that was found is killed, and the
    /// look is repeated until none is left. A process whose parent
    /// exited is below gdb, which is its subreaper.
    fn end_run(
        child: &mut std::process::Child,
        events: &Path,
        notes: &mut Vec<CaptureNote>,
        owned: Option<Owned<'_>>,
    ) {
        let gdb = child.id();
        let mut known = Vec::new();
        let mut cut = false;
        let walk_until = Instant::now() + Duration::from_secs(3 + WALK_SECONDS);
        stop_family(Some(gdb), &mut known, &mut cut, walk_until);
        signal(gdb, libc::SIGTERM);
        let until = Instant::now() + Duration::from_secs(3);
        let mut ended = false;
        while Instant::now() < until {
            if matches!(child.try_wait(), Ok(Some(_))) {
                ended = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if !ended {
            let log = read_prefix(events, MAX_EVENTS_BYTES)
                .map(|(bytes, _)| bytes)
                .unwrap_or_default();
            if let Some(pid) = read_log(&log, &CaptureLimits::default()).pid
                && stat_of(pid).is_some_and(|(parent, _)| parent == gdb)
            {
                signal(pid, libc::SIGKILL);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        // gdb ends what it follows when it quits; this is for what it
        // did not reach. The pid of gdb is not looked at once it is
        // reaped: the number can be used again.
        kill_family(owned, &mut known, &mut cut, walk_until);
        note_bound(cut, notes);
    }

    /// The note for a walk that a bound cut.
    fn note_bound(cut: bool, notes: &mut Vec<CaptureNote>) {
        if cut {
            notes.push(CaptureNote {
                kind: "process_walk_bounded".to_string(),
                why: Some(format!(
                    "more than {MAX_PROCESSES} processes below gdb, or a look at /proc that took more than {MAX_ROUNDS} rounds, {} entries or {WALK_SECONDS} s: a process may have been left running",
                    10 * MAX_PROCESSES
                )),
                ..CaptureNote::default()
            });
        }
    }

    /// What a run with `own_children` knows of this process: its number,
    /// the processes below it before the run, and its children among them.
    #[derive(Clone, Copy)]
    struct Owned<'a> {
        me: u32,
        before: &'a [(u32, u64)],
        direct: &'a [(u32, u64)],
    }

    /// Children of this process that it did not have before the run (what
    /// gdb left when it ended, handed to this process as the subreaper),
    /// stopped and added to `known`. Returns how many were new.
    fn adopt(me: u32, before: &[(u32, u64)], known: &mut Vec<(u32, u64)>, cut: &mut bool) -> usize {
        let (family, cut_look) = family();
        *cut |= cut_look;
        let have: std::collections::HashSet<(u32, u64)> = known.iter().copied().collect();
        let mut fresh = 0;
        for entry in family.get(&me).into_iter().flatten() {
            if before.contains(entry) || have.contains(entry) {
                continue;
            }
            signal(entry.0, libc::SIGSTOP);
            if known.len() < MAX_PROCESSES {
                known.push(*entry);
                fresh += 1;
            } else {
                *cut = true;
            }
        }
        fresh
    }

    /// Wait for a child of this process that has ended and is not one it
    /// had before the run (a subreaper must), so that it is not left as a
    /// zombie: a process of `known`, and also an adopted process that
    /// ended before a look saw it alive. The children it had before the
    /// run (`direct`) are its own to wait for. One look at `/proc`, bounded as
    /// `family` is.
    fn reap(me: u32, direct: &[(u32, u64)]) {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return;
        };
        for entry in entries.flatten().take(10 * MAX_PROCESSES) {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            if let Some((b'Z', parent, start)) = stat_full(pid)
                && parent == me
                && !direct.contains(&(pid, start))
            {
                // SAFETY: `waitpid` on the pid of a zombie child with
                // WNOHANG; the status is not wanted.
                unsafe {
                    libc::waitpid(pid as i32, std::ptr::null_mut(), libc::WNOHANG);
                }
            }
        }
    }

    /// Stop, kill and look again until nothing that was found is running:
    /// every process below `known`, and with `owned` (this process and the
    /// children it had before) every child of this process that is new.
    /// Looks until two rounds in a row find nothing, because a killed
    /// process hands its own children over after it ends.
    fn kill_family(
        owned: Option<Owned<'_>>,
        known: &mut Vec<(u32, u64)>,
        cut: &mut bool,
        until: Instant,
    ) {
        let mut quiet = 0;
        for _ in 0..MAX_ROUNDS {
            if Instant::now() >= until {
                // The cap is passed: what was found, and what was handed to
                // this process since the last look, is killed once, so that
                // it is not left stopped or running.
                *cut = true;
                if let Some(owned) = owned {
                    adopt(owned.me, owned.before, known, cut);
                }
                kill_running(known);
                if let Some(owned) = owned {
                    reap(owned.me, owned.direct);
                }
                return;
            }
            let fresh = owned.map_or(0, |owned| adopt(owned.me, owned.before, known, cut));
            stop_family(None, known, cut, until);
            kill_running(known);
            if let Some(owned) = owned {
                reap(owned.me, owned.direct);
            }
            if fresh == 0 && !known.iter().any(|(pid, start)| running_since(*pid, *start)) {
                quiet += 1;
                if quiet >= if owned.is_some() { 2 } else { 1 } {
                    return;
                }
            } else {
                quiet = 0;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // The rounds are used up: as at the time cap, what was handed to
        // this process since the last look is found, killed and reaped too.
        *cut = true;
        if let Some(owned) = owned {
            adopt(owned.me, owned.before, known, cut);
        }
        kill_running(known);
        if let Some(owned) = owned {
            reap(owned.me, owned.direct);
        }
    }

    /// SIGKILL to every process of `known` that is still the one that was
    /// found and has not ended (at most `MAX_PROCESSES` signals).
    fn kill_running(known: &[(u32, u64)]) {
        for (pid, start) in known {
            if running_since(*pid, *start) {
                signal(*pid, libc::SIGKILL);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `finish` over a hand-written events log, with no gdb involved.
    #[cfg(target_os = "linux")]
    fn finish_of(events: &[&str]) -> Result<CaptureReport, CaptureError> {
        let out = std::env::temp_dir().join(format!(
            "damsel-observe-finish-test-{}-{}",
            std::process::id(),
            events.len()
        ));
        std::fs::create_dir_all(&out).expect("dir");
        let limits = CaptureLimits::default();
        let log = read_log(events.join("\n").as_bytes(), &limits);
        let result = finish(log, &out, &limits, None, (Some(0), None), None, Vec::new());
        let _ = std::fs::remove_dir_all(&out);
        result
    }

    #[cfg(target_os = "linux")]
    fn start_line() -> String {
        format!(
            r#"{{"event":"start","script_version":{SCRIPT_VERSION},"gdb_version":"15.1","arch":"i386:x86-64"}}"#
        )
    }

    #[cfg(target_os = "linux")]
    const GDB_ERROR_END: &str =
        r#"{"event":"end","reason":"gdb_error","started":false,"exit_code":null,"stops":0}"#;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_that_never_ran_under_gdb_is_not_started_even_when_the_script_wrote_an_end() {
        let start = start_line();
        let note = r#"{"event":"note","kind":"gdb_command_failed","why":"run: During startup program exited with code 127."}"#;
        let result = finish_of(&[&start, note, GDB_ERROR_END]);
        let Err(CaptureError::NotStarted(why)) = result else {
            panic!("expected NotStarted, got {result:?}");
        };
        assert!(why.contains("ptrace"), "{why}");
        assert!(why.contains("During startup program exited"), "{why}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_script_that_ended_a_run_that_had_started_says_so_and_not_that_gdb_was_killed() {
        let start = start_line();
        let running = r#"{"event":"running","pid":4242}"#;
        let note = r#"{"event":"note","kind":"gdb_command_failed","why":"continue: Cannot access memory"}"#;
        let end = GDB_ERROR_END.replace(r#""started":false"#, r#""started":true"#);
        let report = finish_of(&[&start, running, note, &end]).expect("report");
        assert_eq!(report.ended, Ended::GdbStopped);
        let stopped = report
            .notes
            .iter()
            .find(|note| note.kind == "gdb_stopped")
            .expect("gdb_stopped note");
        let why = stopped.why.as_deref().unwrap_or_default();
        assert!(why.contains("the script ended the run"), "{why}");
        assert!(!why.contains("killed"), "{why}");
        assert!(!why.contains("status 0"), "{why}");
    }

    #[test]
    fn the_script_says_the_version_this_adapter_reads() {
        assert!(
            script_text().contains(&format!("SCRIPT_VERSION = {SCRIPT_VERSION}\n")),
            "the script and SCRIPT_VERSION disagree"
        );
        assert!(DRIVER.contains(&format!("version {SCRIPT_VERSION}")));
    }

    #[test]
    fn the_script_turns_debuginfod_off_and_catches_by_number() {
        assert!(script_text().contains("set debuginfod enabled off"));
        assert!(script_text().contains("set startup-with-shell off"));
        assert!(
            !script_text().contains("\"catch syscall \" + _name"),
            "the script catches calls by name"
        );
    }

    #[test]
    fn a_region_image_loads_as_one_executable_segment_at_the_captured_address() {
        let code = [0xb8, 0x2a, 0, 0, 0, 0xc3];
        let mut page = code.to_vec();
        page.resize(4096, 0);
        let address = 0x7fff_f7ff_a000u64;
        let image = region_image("i386:x86-64", address, &page).expect("an image");
        let loaded = damsel_elf::load_bytes(Some("region".into()), image).expect("loads");
        assert_eq!(loaded.entry_address, address);
        let text = loaded
            .sections
            .iter()
            .find(|section| section.name == ".text")
            .expect(".text");
        assert_eq!(
            (text.address, text.size, text.executable),
            (address, 4096, true)
        );
        let segment = loaded.segments.first().expect("a segment");
        assert_eq!(segment.address, address);
    }

    #[test]
    fn an_image_is_made_only_for_a_page_aligned_address_that_does_not_wrap() {
        assert!(region_image("i386:x86-64", 0x1000, &[0; 4096]).is_some());
        assert!(region_image("aarch64", 0x1000, &[0; 4096]).is_some());
        assert!(region_image("i386:x86-64", 0x1001, &[0; 4096]).is_none());
        assert!(region_image("i386:x86-64", u64::MAX - 0xfff, &[0; 4096]).is_none());
        assert!(region_image("i386:x86-64", 0x1000, &[]).is_none());
        assert!(region_image("sparc", 0x1000, &[0; 4096]).is_none());
    }

    #[test]
    fn the_limits_of_a_run_have_floors_and_ceilings() {
        assert!(CaptureLimits::default().check().is_ok());
        let low = |change: fn(&mut CaptureLimits)| {
            let mut limits = CaptureLimits::default();
            change(&mut limits);
            limits.check().is_err()
        };
        assert!(low(|limits| limits.max_captures = 0));
        assert!(low(|limits| limits.max_captures = MAX_CAPTURES_CEILING + 1));
        assert!(low(|limits| limits.max_bytes = 1));
        assert!(low(|limits| limits.max_bytes = MAX_BYTES_CEILING + 1));
        assert!(low(
            |limits| limits.max_total_bytes = MAX_TOTAL_BYTES_CEILING + 1
        ));
        assert!(low(|limits| limits.max_stops = 0));
        assert!(low(|limits| limits.timeout_seconds = 0));
        assert!(low(
            |limits| limits.timeout_seconds = MAX_TIMEOUT_SECONDS + 1
        ));
    }

    fn capture_line(index: u32, size: u64) -> String {
        format!(
            r#"{{"event":"capture","index":{index},"syscall":"mprotect","kind":"writable_to_executable","address":4096,"size":{size},"region_size":{size},"truncated":false,"old_prot":"rw-","new_prot":"r-x","pid":1,"tid":1,"thread":1,"thread_name":"t","frames":[]}}"#
        )
    }

    #[test]
    fn a_log_that_goes_past_the_limits_is_not_believed() {
        let limits = CaptureLimits {
            max_captures: 2,
            max_bytes: 8192,
            ..CaptureLimits::default()
        };
        let text = [
            capture_line(1, 4096),
            capture_line(2, 8192),
            // over the count, over the size, out of order, not JSON
            capture_line(3, 4096),
            capture_line(3, 1 << 30),
            capture_line(7, 4096),
            "not json".to_string(),
        ]
        .join("\n");
        let log = read_log(text.as_bytes(), &limits);
        assert_eq!(log.captures.len(), 2);
        assert_eq!(log.left_out, 4);
    }

    #[test]
    fn names_from_the_program_are_cut_and_stacks_are_bounded() {
        let long = "x".repeat(2_000);
        let frames: Vec<String> = (0..200)
            .map(|pc| {
                format!(r#"{{"pc":{pc},"function":"{long}","module":null,"file_offset":null}}"#)
            })
            .collect();
        let line = capture_line(1, 4096).replace(
            r#""frames":[]"#,
            &format!(r#""frames":[{}]"#, frames.join(",")),
        );
        let log = read_log(line.as_bytes(), &CaptureLimits::default());
        let wire = &log.captures[0];
        assert_eq!(wire.frames.len(), MAX_FRAMES);
        assert_eq!(
            wire.frames[0].function.as_deref().map(str::len),
            Some(MAX_NAME)
        );
    }

    #[test]
    fn a_line_over_the_limit_is_counted_and_not_read() {
        let line = capture_line(1, 4096).replace(
            r#""thread_name":"t""#,
            &format!(r#""thread_name":"{}""#, "y".repeat(MAX_LINE_BYTES)),
        );
        let log = read_log(line.as_bytes(), &CaptureLimits::default());
        assert!(log.captures.is_empty());
        assert_eq!(log.left_out, 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_walk_below_gdb_follows_orphans_and_stops_at_its_bound() {
        use super::linux_run::{MAX_PROCESSES, below, descendants};
        // A chain longer than the bound: the walk stops, and says so.
        let mut family = std::collections::HashMap::new();
        for pid in 1..=(MAX_PROCESSES as u32 + 10) {
            family.insert(pid, vec![(pid + 1, u64::from(pid))]);
        }
        let (found, cut) = below(&family, &[1]);
        assert_eq!(found.len(), MAX_PROCESSES);
        assert!(cut);
        let (found, cut) = below(&family, &[MAX_PROCESSES as u32 + 5]);
        assert_eq!(found.len(), 6);
        assert!(!cut);
        // The real /proc: a child of this process is found, below it.
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .expect("sleep");
        let (found, _) = descendants(std::process::id());
        let _ = child.kill();
        let _ = child.wait();
        assert!(found.iter().any(|(pid, _)| *pid == child.id()), "{found:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_look_at_the_children_of_this_process_says_when_its_bound_cut_it() {
        use super::linux_run::children_of;
        let mut children: Vec<std::process::Child> = (0..3)
            .map(|_| {
                std::process::Command::new("sleep")
                    .arg("5")
                    .spawn()
                    .expect("sleep")
            })
            .collect();
        let me = std::process::id();
        let (all, cut_all) = children_of(me, 1000, usize::MAX);
        let (some, cut_some) = children_of(me, 2, usize::MAX);
        // A scan of one /proc entry is cut, whatever the host has.
        let (_, cut_scan) = children_of(me, 1000, 1);
        for child in &mut children {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert!(all.len() >= 3 && !cut_all, "{all:?}");
        assert_eq!(some.len(), 2);
        assert!(cut_some);
        assert!(cut_scan);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_walk_over_processes_has_a_total_time_cap() {
        use super::linux_run::stop_family_for_test;
        // A deadline that has passed cuts the walk at once and says so.
        let mut known = Vec::new();
        let mut cut = false;
        stop_family_for_test(&mut known, &mut cut, std::time::Instant::now());
        assert!(cut);
        assert!(known.is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_walk_that_the_time_cap_cuts_still_kills_what_it_found() {
        use super::linux_run::kill_family_for_test;
        let mut children: Vec<std::process::Child> = (0..2)
            .map(|_| {
                std::process::Command::new("sleep")
                    .arg("30")
                    .spawn()
                    .expect("sleep")
            })
            .collect();
        let mut known: Vec<(u32, u64)> = children
            .iter()
            .map(|child| {
                let stat =
                    std::fs::read_to_string(format!("/proc/{}/stat", child.id())).expect("stat");
                let start = stat[stat.rfind(')').unwrap() + 1..]
                    .split_whitespace()
                    .nth(19)
                    .expect("start time")
                    .parse()
                    .expect("number");
                (child.id(), start)
            })
            .collect();
        let mut cut = false;
        // A deadline that has passed: the walk is cut at once.
        kill_family_for_test(&mut known, &mut cut, std::time::Instant::now());
        assert!(cut);
        let ended: Vec<bool> = children
            .iter_mut()
            .map(|child| {
                let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
                loop {
                    if matches!(child.try_wait(), Ok(Some(_))) {
                        break true;
                    }
                    if std::time::Instant::now() >= until {
                        let _ = child.kill();
                        let _ = child.wait();
                        break false;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            })
            .collect();
        assert_eq!(
            ended,
            [true, true],
            "a process found before the cap was left running"
        );
    }

    #[test]
    fn a_gdb_of_another_major_version_gets_a_note_and_the_tested_one_does_not() {
        assert!(untested_version_note("15.1").is_none());
        assert!(untested_version_note("15.2.90").is_none());
        assert!(
            untested_version_note("12.1")
                .unwrap()
                .contains("not tested")
        );
        assert!(untested_version_note("nonsense").is_some());
    }

    #[test]
    fn the_gdb_run_skips_the_users_init_files_and_auto_loaded_scripts() {
        let arguments = gdb_arguments(
            Path::new("/o/capture.py"),
            Path::new("/o/driver.gdb"),
            &["/bin/prog".into(), "--flag".into()],
        );
        let text: Vec<String> = arguments
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        assert_eq!(text[0], "-nx");
        assert!(
            text.windows(2)
                .any(|pair| pair == ["-iex", "set auto-load off"])
        );
        let split = text
            .iter()
            .position(|argument| argument == "--args")
            .unwrap();
        assert_eq!(&text[split + 1..], ["/bin/prog", "--flag"]);
    }
}
