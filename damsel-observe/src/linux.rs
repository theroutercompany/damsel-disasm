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
    snapshot_in("/proc", pid)
}

/// The snapshot of process `pid` from the process file system mounted
/// at `root`.
fn snapshot_in(root: &str, pid: u32) -> Result<ProcessSnapshot, ObserveError> {
    let maps_path = format!("{root}/{pid}/maps");
    let maps = read(&maps_path).map_err(|error| process_error(pid, maps_path, error))?;
    let regions = parse_maps(&maps)?;

    let task_dir = format!("{root}/{pid}/task");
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
        match thread_snapshot(root, pid, tid) {
            Ok(thread) => threads.push(thread),
            // The thread exited after it was listed: leave it out.
            Err(ObserveError::ProcessNotFound { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    if threads.is_empty() {
        // A process has at least one thread: this one exited while it
        // was being read.
        return Err(ObserveError::ProcessNotFound { pid });
    }
    Ok(ProcessSnapshot {
        pid,
        regions,
        threads,
    })
}

fn thread_snapshot(root: &str, pid: u32, tid: u32) -> Result<ThreadSnapshot, ObserveError> {
    let base = format!("{root}/{pid}/task/{tid}");
    let stat_path = format!("{base}/stat");
    let stat = read(&stat_path).map_err(|error| process_error(pid, stat_path, error))?;
    let stat = parse_thread_stat(&stat)?;

    // Both files are optional detail: a kernel built without them, a
    // refused read, or a thread that exits right now must not hide a
    // thread whose `stat` was just read.
    let switches = read(&format!("{base}/status"))
        .map(|text| parse_context_switches(&text))
        .unwrap_or_default();
    let activity = match read(&format!("{base}/syscall")) {
        Ok(text) => parse_syscall(&text)?,
        Err(_) => ThreadActivity::Unknown,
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

#[cfg(test)]
mod tests {
    //! The collector on a directory tree shaped like `/proc`, for the
    //! cases a live kernel cannot be made to show on demand: a file that
    //! is missing, and threads that went away after they were listed.
    //! The file contents are text captured from a real kernel.

    use super::snapshot_in;
    use crate::error::ObserveError;
    use crate::model::ThreadActivity;
    use std::fs;
    use std::path::Path;

    const PID: u32 = 1127;
    const MAPS: &str = "\
560f5d6c9000-560f5d6ca000 r--p 00000000 fe:00 688186                     /work/probe
7ffd72db1000-7ffd72dd5000 rw-p 00000000 00:00 0                          [stack]
";
    const STAT: &str = "1127 (probe bin) S 1112 1127 1112 0 -1 4194304 143 0 0 0 0 0 0 0 20 0 1 0 97909 2764800 402 18446744073709551615 94623991899952 94623991900416 140726530539840 0 0 0 0 0 0 1 0 0 17 2 0 0 0 0 0 94623991909104 94623991909184 94624574898176 140726530546980 140726530547007 140726530547007 140726530559965 0\n";
    const STATUS: &str = "Name:\tprobe bin\nThreads:\t1\nvoluntary_ctxt_switches:\t5\nnonvoluntary_ctxt_switches:\t12\n";
    const SYSCALL: &str = "230 0x0 0x0 0x7ffd72dcffe0 0x7ffd72dcffe0 0x7f0311804b20 0x0 0x7ffd72dcff50 0x7f03116ecb3a\n";

    /// A process directory with its map and one directory per thread.
    /// Each thread gets the files named for it.
    fn tree(threads: &[(u32, &[&str])]) -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("temporary directory");
        let process = root.path().join(PID.to_string());
        fs::create_dir_all(process.join("task")).expect("task directory");
        fs::write(process.join("maps"), MAPS).expect("maps");
        for (tid, files) in threads {
            let thread = process.join("task").join(tid.to_string());
            fs::create_dir(&thread).expect("thread directory");
            for file in *files {
                let text = match *file {
                    "stat" => STAT.replacen("1127", &tid.to_string(), 1),
                    "status" => STATUS.to_string(),
                    "syscall" => SYSCALL.to_string(),
                    other => panic!("no text for {other}"),
                };
                fs::write(thread.join(file), text).expect("thread file");
            }
        }
        root
    }

    fn root_of(tree: &tempfile::TempDir) -> &str {
        Path::to_str(tree.path()).expect("utf-8 path")
    }

    #[test]
    fn a_complete_tree_reads_like_a_process() {
        let tree = tree(&[(PID, &["stat", "status", "syscall"])]);
        let taken = snapshot_in(root_of(&tree), PID).expect("reads");
        assert_eq!(taken.regions.len(), 2);
        assert_eq!(taken.threads.len(), 1);
        assert_eq!(taken.threads[0].tid, PID);
        assert_eq!(taken.threads[0].voluntary_switches, Some(5));
        assert_eq!(
            taken.threads[0].activity.program_counter(),
            Some(0x7f03_116e_cb3a)
        );
    }

    #[test]
    fn a_thread_without_a_syscall_file_is_still_listed() {
        // A kernel built without the file: the thread is there, what it
        // is doing is unknown.
        let tree = tree(&[(PID, &["stat", "status"])]);
        let taken = snapshot_in(root_of(&tree), PID).expect("reads");
        assert_eq!(taken.threads.len(), 1);
        assert_eq!(taken.threads[0].activity, ThreadActivity::Unknown);
        assert_eq!(taken.threads[0].voluntary_switches, Some(5));
    }

    #[test]
    fn a_thread_that_went_away_after_it_was_listed_is_left_out() {
        let tree = tree(&[(PID, &["stat", "status", "syscall"]), (1130, &[])]);
        let taken = snapshot_in(root_of(&tree), PID).expect("reads");
        assert_eq!(taken.threads.len(), 1);
        assert_eq!(taken.threads[0].tid, PID);
    }

    #[test]
    fn a_process_whose_threads_all_went_away_is_not_found() {
        // The process exited between the read of its map and the read
        // of its threads.
        let tree = tree(&[(PID, &[]), (1130, &[])]);
        assert_eq!(
            snapshot_in(root_of(&tree), PID),
            Err(ObserveError::ProcessNotFound { pid: PID })
        );
        let no_threads = self::tree(&[]);
        assert_eq!(
            snapshot_in(root_of(&no_threads), PID),
            Err(ObserveError::ProcessNotFound { pid: PID })
        );
    }
}
