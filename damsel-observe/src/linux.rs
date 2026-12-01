//! Linux collector: reads `/proc/<pid>`.
//!
//! Everything here is readable without privilege for a process the
//! kernel lets the caller inspect (same user, and the ptrace access
//! check for `maps` and `syscall`).

use crate::error::ObserveError;
use crate::model::{ProcessSnapshot, ThreadActivity, ThreadSnapshot};
use crate::procfs::{parse_context_switches, parse_maps, parse_syscall, parse_thread_stat};
use std::io::ErrorKind;

/// `ESRCH`: the task went away between opening and reading its file.
const NO_SUCH_PROCESS: i32 = 3;

enum ReadError {
    Gone,
    Denied,
    Other(String),
}

/// Read a `/proc` text file. Kernel text is ASCII apart from file and
/// thread names, which need not be UTF-8: those bytes are replaced.
fn read(path: &str) -> Result<String, ReadError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(error)
            if error.kind() == ErrorKind::NotFound
                || error.raw_os_error() == Some(NO_SUCH_PROCESS) =>
        {
            Err(ReadError::Gone)
        }
        Err(error) if error.kind() == ErrorKind::PermissionDenied => Err(ReadError::Denied),
        Err(error) => Err(ReadError::Other(error.to_string())),
    }
}

fn process_error(pid: u32, path: String, error: ReadError) -> ObserveError {
    match error {
        ReadError::Gone => ObserveError::ProcessNotFound { pid },
        ReadError::Denied => ObserveError::PermissionDenied { pid, path },
        ReadError::Other(message) => ObserveError::Io { path, message },
    }
}

pub(crate) fn snapshot(pid: u32) -> Result<ProcessSnapshot, ObserveError> {
    let maps_path = format!("/proc/{pid}/maps");
    let maps = read(&maps_path).map_err(|error| process_error(pid, maps_path, error))?;
    let regions = parse_maps(&maps)?;

    let task_dir = format!("/proc/{pid}/task");
    let entries = std::fs::read_dir(&task_dir).map_err(|error| {
        let error = match error.kind() {
            ErrorKind::NotFound => ReadError::Gone,
            ErrorKind::PermissionDenied => ReadError::Denied,
            _ => ReadError::Other(error.to_string()),
        };
        process_error(pid, task_dir.clone(), error)
    })?;
    let mut tids: Vec<u32> = entries
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .collect();
    tids.sort_unstable();

    let mut threads = Vec::with_capacity(tids.len());
    for tid in tids {
        match thread_snapshot(pid, tid) {
            Ok(thread) => threads.push(thread),
            // The thread exited after it was listed: leave it out.
            Err(ObserveError::ProcessNotFound { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(ProcessSnapshot {
        pid,
        regions,
        threads,
    })
}

fn thread_snapshot(pid: u32, tid: u32) -> Result<ThreadSnapshot, ObserveError> {
    let base = format!("/proc/{pid}/task/{tid}");
    let stat_path = format!("{base}/stat");
    let stat = read(&stat_path).map_err(|error| process_error(pid, stat_path, error))?;
    let stat = parse_thread_stat(&stat)?;

    // Both files are optional detail: a kernel built without them, or a
    // refused read, must not hide the thread.
    let switches = read(&format!("{base}/status"))
        .map(|text| parse_context_switches(&text))
        .unwrap_or_default();
    let activity = match read(&format!("{base}/syscall")) {
        Ok(text) => parse_syscall(&text)?,
        Err(ReadError::Gone) => return Err(ObserveError::ProcessNotFound { pid }),
        Err(ReadError::Denied | ReadError::Other(_)) => ThreadActivity::Unknown,
    };
    Ok(ThreadSnapshot {
        tid: stat.tid,
        name: stat.name,
        state: stat.state,
        user_ticks: stat.user_ticks,
        system_ticks: stat.system_ticks,
        minor_faults: stat.minor_faults,
        major_faults: stat.major_faults,
        voluntary_switches: switches.voluntary,
        involuntary_switches: switches.involuntary,
        activity,
    })
}
