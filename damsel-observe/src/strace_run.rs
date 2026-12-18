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
use std::path::{Path, PathBuf};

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

fn class_names() -> String {
    SYSCALL_CLASSES
        .iter()
        .map(|(class, _)| *class)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The `-e trace=` set for `classes`: class names from
/// [`SYSCALL_CLASSES`], `all`, or names of single calls.
pub fn trace_set(classes: &[String]) -> Result<Option<String>, TraceError> {
    let mut parts: Vec<String> = Vec::new();
    for class in classes {
        for name in class
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            if name == "none" {
                // strace takes `none` and traces nothing; that is never
                // what a trace is for.
                return Err(TraceError::BadSyscalls(format!(
                    "`none` traces nothing; name a class ({}, all) or the name of a system call",
                    class_names()
                )));
            }
            if name == "all" {
                return Ok(None);
            }
            if let Some((_, set)) = SYSCALL_CLASSES.iter().find(|(class, _)| *class == name) {
                parts.push((*set).to_string());
            } else if name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
                && name.as_bytes()[0].is_ascii_lowercase()
            {
                // A single call. strace refuses a name it does not know.
                parts.push(name.to_string());
            } else {
                return Err(TraceError::BadSyscalls(format!(
                    "`{name}` is neither a class ({}, all) nor the name of a system call",
                    class_names()
                )));
            }
        }
    }
    if parts.is_empty() {
        return Err(TraceError::BadSyscalls("no system calls named".to_string()));
    }
    Ok(Some(parts.join(",")))
}

/// Whether this `strace` can print stacks: `strace -V` lists
/// `stack-trace=libunwind` or `stack-trace=libdw` among its features.
pub fn strace_has_stacks(version_text: &str) -> bool {
    version_text
        .lines()
        .any(|line| line.contains("Optional features enabled") && line.contains("stack-trace="))
}

/// The version line of `strace -V`: `6.8`.
pub fn strace_version(version_text: &str) -> Option<String> {
    let first = version_text.lines().next()?;
    Some(first.strip_prefix("strace -- version ")?.trim().to_string())
}

/// What `strace -V` printed, or the typed error for a missing strace.
pub fn strace_version_text() -> Result<String, TraceError> {
    let output = std::process::Command::new("strace")
        .arg("-V")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => TraceError::ToolMissing {
                tool: "strace",
                hint: "install the `strace` package (apt, dnf, pacman)",
            },
            _ => TraceError::ToolFailed {
                tool: "strace",
                message: error.to_string(),
            },
        })?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The arguments of the strace run that writes its logs to `prefix`.
pub fn strace_arguments(
    prefix: &Path,
    set: Option<&str>,
    stacks: bool,
    program: &[std::ffi::OsString],
) -> Vec<std::ffi::OsString> {
    let mut arguments: Vec<std::ffi::OsString> = ["-ff", "-ttt", "-T", "-yy"]
        .iter()
        .map(Into::into)
        .collect();
    if stacks {
        arguments.push("-k".into());
    }
    if let Some(set) = set {
        arguments.push("--seccomp-bpf".into());
        arguments.push("-e".into());
        arguments.push(format!("trace={set}").into());
    }
    arguments.push("-o".into());
    arguments.push(prefix.as_os_str().to_owned());
    arguments.push("--".into());
    arguments.extend(program.iter().cloned());
    arguments
}

/// The logs `strace -ff -o PREFIX` wrote: `PREFIX.TID`, by thread id.
pub fn thread_logs(prefix: &Path) -> Result<Vec<(u32, PathBuf)>, TraceError> {
    let no_logs = |detail: String| TraceError::NoLogs {
        path: prefix.display().to_string(),
        detail,
    };
    let directory = match prefix.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let stem = prefix
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| no_logs("the prefix has no file name".to_string()))?;
    let entries = std::fs::read_dir(&directory)
        .map_err(|error| no_logs(format!("cannot list {}: {error}", directory.display())))?;
    let mut logs = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(tid) = name
            .strip_prefix(stem)
            .and_then(|rest| rest.strip_prefix('.'))
            .filter(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|rest| rest.parse::<u32>().ok())
        else {
            continue;
        };
        logs.push((tid, entry.path()));
    }
    if logs.is_empty() {
        return Err(no_logs(format!(
            "no file named {stem}.<thread id> in {}",
            directory.display()
        )));
    }
    logs.sort();
    Ok(logs)
}

/// Open a log for reading only when it is a regular file. A path can
/// name a pipe or a device, which can block or have effects when
/// opened, and what a path names can change between a look and an
/// open: on Linux the path is resolved once and nothing else is opened.
pub(crate) fn open_log(path: &Path) -> Result<std::fs::File, String> {
    const NOT_A_FILE: &str = "not a regular file";
    #[cfg(target_os = "linux")]
    {
        let Some(text) = path.to_str() else {
            return Err("the path is not UTF-8".to_string());
        };
        match crate::linux::open_regular(text) {
            Ok(crate::linux::Opened::File(file, _)) => Ok(file),
            Ok(crate::linux::Opened::Other(_)) => Err(NOT_A_FILE.to_string()),
            Err(error) => Err(error.to_string()),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
        if !metadata.is_file() {
            return Err(NOT_A_FILE.to_string());
        }
        std::fs::File::open(path).map_err(|error| error.to_string())
    }
}

/// Read the logs of a trace: one file of one process, or the files of
/// `strace -ff -o PREFIX` when `path` is that prefix.
pub fn read_logs(path: &Path, limits: ParseLimits) -> Result<StraceLog, TraceError> {
    let mut reader = StraceReader::new(limits);
    let logs = if path.is_file() {
        let tid = path
            .extension()
            .and_then(|extension| extension.to_str())
            .filter(|text| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|text| text.parse().ok());
        vec![(tid, path.to_path_buf())]
    } else {
        thread_logs(path)?
            .into_iter()
            .map(|(tid, path)| (Some(tid), path))
            .collect()
    };
    // A directory can hold any number of files with the names of thread
    // logs: the first by thread id are read, the rest are counted.
    let mut logs = logs;
    if logs.len() > limits.logs {
        reader.logs_left_out((logs.len() - limits.logs) as u64);
        logs.truncate(limits.logs);
    }
    for (position, (tid, log)) in logs.iter().enumerate() {
        let file = open_log(log).map_err(|detail| TraceError::NoLogs {
            path: log.display().to_string(),
            detail,
        })?;
        // Only a number for the note; a sparse file is as large as it says.
        let size = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
        let before = reader.bytes_read();
        let stopped = reader
            .read_thread_log(*tid, std::io::BufReader::new(file))
            .map_err(|source| TraceError::Log {
                path: log.display().to_string(),
                source,
            })?;
        if stopped {
            // The limit on bytes read ends the trace here: the logs after
            // this one are not opened.
            let read_here = reader.bytes_read().saturating_sub(before);
            let mut unread_bytes = size.saturating_sub(read_here);
            let mut unread_logs = 1u64;
            for (_, later) in logs.iter().skip(position + 1) {
                unread_logs = unread_logs.saturating_add(1);
                let later_size = std::fs::symlink_metadata(later)
                    .map(|metadata| metadata.len())
                    .unwrap_or(0);
                unread_bytes = unread_bytes.saturating_add(later_size);
            }
            reader.reading_stopped(unread_logs, unread_bytes);
            break;
        }
    }
    Ok(reader.finish())
}
