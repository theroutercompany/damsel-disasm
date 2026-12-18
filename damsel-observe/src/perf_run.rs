//! Finding and running `perf`.
//!
//! One file for the tool: where it is, which version it is, the
//! arguments of the two runs the adapter makes (`perf record` and
//! `perf script`), and the runs themselves with their limits. The text
//! `perf script` prints is read by [`crate::perf`].
//!
//! The run is `perf record -q -N -e cpu-clock -F HZ [-g] -o DATA -- PROGRAM
//! ARGS`. The software clock (`cpu-clock`) is used because hardware
//! counters are absent in most virtual machines and in many containers;
//! it samples in user space and in the kernel for a program of this
//! user. `-g` walks frame pointers: a program built without them has
//! chains of one or two frames, which the heat per function does not
//! need but the inclusive counts do.

use crate::perf::{PerfLimits, Profile, SCRIPT_FIELDS, parse_script};
use crate::tools::{answer, find_on_path, start};
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The versions of `perf` whose output has a fixture in
/// `tests/fixtures`, as `major.minor`.
pub const TESTED_VERSIONS: &[&str] = &["6.8"];

/// Where the package of Ubuntu and Debian puts the binary for each
/// kernel version, apart from the wrapper in `/usr/bin` that refuses a
/// kernel it has no package for.
pub const PACKAGE_DIRECTORY: &str = "/usr/lib/linux-tools";

const INSTALL_HINT: &str = "install `linux-perf` (Debian), `linux-tools-generic` or `linux-tools-$(uname -r)` (Ubuntu), `perf` (Fedora, Arch)";

/// Why a profile could not be made or read.
#[derive(Debug, thiserror::Error)]
pub enum PerfError {
    #[error("profiling a program is not supported on this platform")]
    UnsupportedPlatform,
    #[error("`perf` was not found on PATH or in {PACKAGE_DIRECTORY}; {INSTALL_HINT}")]
    ToolMissing,
    #[error("{0}")]
    ToolFailed(String),
    #[error("no perf data at {path}: {detail}")]
    NoData { path: String, detail: String },
    #[error("{0}")]
    TimedOut(String),
    #[error("{path}: {detail}")]
    Unreadable { path: String, detail: String },
}

/// A `perf` that prints its version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerfTool {
    pub path: PathBuf,
    pub version: Option<String>,
    /// The version is one of [`TESTED_VERSIONS`].
    pub tested: bool,
}

/// Whether `version` (`6.8.12`) is in the tested range.
pub fn version_is_tested(version: &str) -> bool {
    let mut parts = version.split('.');
    match (parts.next(), parts.next()) {
        (Some(major), Some(minor)) => {
            let key = format!("{major}.{minor}");
            TESTED_VERSIONS.contains(&key.as_str())
        }
        _ => false,
    }
}

fn first_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(line.chars().take(200).collect())
}

/// Ask the program at `path` for its version. `Ok` when it prints the
/// version line of perf, `Err` with what it printed otherwise.
fn ask(path: &Path) -> Result<PerfTool, String> {
    let started = start(path, "--version").map_err(|error| error.to_string())?;
    let (stdout, stderr) = answer(started, Instant::now() + Duration::from_secs(5))?;
    let version = crate::tools::parse_tool_version("perf", &stdout)
        .or_else(|| crate::tools::parse_tool_version("perf", &stderr));
    match version {
        Some(version) => Ok(PerfTool {
            path: path.to_path_buf(),
            tested: version_is_tested(&version),
            version: Some(version),
        }),
        None => Err(first_line(&stdout)
            .or_else(|| first_line(&stderr))
            .unwrap_or_else(|| "printed nothing".to_string())),
    }
}

/// The numbers of a directory name, for putting versions in order:
/// `6.8.0-155-generic` is [6, 8, 0, 155].
fn version_key(name: &str) -> Vec<u64> {
    name.split(|c: char| !c.is_ascii_digit())
        .filter_map(|part| part.parse().ok())
        .collect()
}

/// The `perf` to use: the first of `search_path` that prints its
/// version, else the newest binary of a package in
/// `package_directories` (`DIR/<kernel version>/perf`). Ubuntu's
/// `/usr/bin/perf` is a script that exits with an error when the
/// running kernel has no matching package, while the binary of an
/// installed package works.
pub fn find_perf_in(
    search_path: Option<&OsStr>,
    package_directories: &[&Path],
) -> Result<PerfTool, PerfError> {
    let mut refused = None;
    if let Some(path) = search_path.and_then(|search_path| find_on_path(search_path, "perf")) {
        match ask(&path) {
            Ok(tool) => return Ok(tool),
            Err(printed) => refused = Some(format!("{}: {printed}", path.display())),
        }
    }
    for directory in package_directories {
        let Ok(entries) = std::fs::read_dir(directory) else {
            continue;
        };
        let mut candidates: Vec<(Vec<u64>, PathBuf)> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let binary = entry.path().join("perf");
                binary.is_file().then(|| (version_key(&name), binary))
            })
            .collect();
        candidates.sort();
        for (_, binary) in candidates.into_iter().rev() {
            match ask(&binary) {
                Ok(tool) => return Ok(tool),
                Err(printed) => {
                    refused.get_or_insert(format!("{}: {printed}", binary.display()));
                }
            }
        }
    }
    match refused {
        Some(refused) => Err(PerfError::ToolFailed(format!(
            "`perf` did not print its version ({refused}); {INSTALL_HINT}"
        ))),
        None => Err(PerfError::ToolMissing),
    }
}

/// The `perf` of this machine: see [`find_perf_in`].
pub fn find_perf(search_path: Option<&OsStr>) -> Result<PerfTool, PerfError> {
    find_perf_in(search_path, &[Path::new(PACKAGE_DIRECTORY)])
}

/// How a recording walks the stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallGraph {
    /// Frame pointers (`-g`).
    FramePointer,
    /// No call graphs: the sampled place only.
    Off,
}

/// The arguments of `perf record` for `program`, writing `data`.
pub fn record_arguments(
    data: &Path,
    frequency: u32,
    call_graph: CallGraph,
    program: &[OsString],
) -> Vec<OsString> {
    // `-N`: perf copies every binary it profiles into `~/.debug` unless
    // told not to; a profile of a program must not fill that cache.
    let mut arguments: Vec<OsString> = ["record", "-q", "-N", "-e", "cpu-clock", "-F"]
        .iter()
        .map(Into::into)
        .collect();
    arguments.push(frequency.to_string().into());
    if call_graph == CallGraph::FramePointer {
        arguments.push("-g".into());
    }
    arguments.push("-o".into());
    arguments.push(data.as_os_str().to_owned());
    arguments.push("--".into());
    arguments.extend(program.iter().cloned());
    arguments
}

/// The arguments of `perf script` that print `data` as the text
/// [`crate::perf`] reads, with at most `max_stack` frames a sample.
pub fn script_arguments(data: &Path, max_stack: usize) -> Vec<OsString> {
    vec![
        "script".into(),
        "-i".into(),
        data.as_os_str().to_owned(),
        "-F".into(),
        SCRIPT_FIELDS.into(),
        "--max-stack".into(),
        max_stack.to_string().into(),
    ]
}

/// How a recording ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recorded {
    /// The exit status of `perf record`; `None` when a signal ended it.
    pub exit_status: Option<i32>,
    /// The program ran past the time given, and perf was asked to stop.
    pub stopped_by_time: bool,
}

/// How long the program has, after perf was interrupted, to end on the
/// signal perf sends it, and how long perf then has to write its file
/// once the program is gone.
const TERM_GRACE: Duration = Duration::from_secs(10);
const FINISH_GRACE: Duration = Duration::from_secs(5);

/// A process as it was when it was looked at: a process number is
/// reused, the start time is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Process {
    pid: u32,
    started: u64,
}

/// `(parent, start time)` of `pid` from `/proc/<pid>/stat`.
fn stat_of(pid: u32) -> Option<(u32, u64)> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name is in parentheses and can hold anything; what follows the
    // last `)` is state, parent, ... start time (the 20th of them).
    let fields: Vec<&str> = text.rsplit_once(')')?.1.split_whitespace().collect();
    Some((fields.get(1)?.parse().ok()?, fields.get(19)?.parse().ok()?))
}

/// The children of `parent`, every thread's list in `/proc`.
fn children_of(parent: u32) -> Vec<Process> {
    let mut found = Vec::new();
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{parent}/task")) else {
        return found;
    };
    for task in tasks.flatten() {
        let Ok(list) = std::fs::read_to_string(task.path().join("children")) else {
            continue;
        };
        for pid in list.split_whitespace().filter_map(|pid| pid.parse().ok()) {
            if let Some((_, started)) = stat_of(pid) {
                let process = Process { pid, started };
                if !found.contains(&process) {
                    found.push(process);
                }
            }
        }
    }
    found
}

/// The parts that need the system calls of Linux: signals sent through
/// a pidfd, and the child subreaper setting.
#[cfg(target_os = "linux")]
mod os {
    use super::Process;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum Signal {
        Term,
        Kill,
    }

    impl Signal {
        fn number(self) -> libc::c_int {
            match self {
                Signal::Term => libc::SIGTERM,
                Signal::Kill => libc::SIGKILL,
            }
        }
    }

    /// Send SIGINT to `pid`, a child that is not reaped yet.
    pub(super) fn interrupt(pid: u32) -> bool {
        // SAFETY: `kill` takes numbers.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGINT) == 0 }
    }

    /// Reap `pid` if it is a zombie child of this process.
    pub(super) fn reap(pid: u32) -> bool {
        // SAFETY: `waitpid` with `WNOHANG` on a number; no memory is
        // written.
        unsafe {
            libc::waitpid(pid as libc::pid_t, std::ptr::null_mut(), libc::WNOHANG)
                == pid as libc::pid_t
        }
    }

    /// Send `signal` to `process`, only if it is still the process that was
    /// seen and a child of `parent`. A pidfd is opened first and the start
    /// time checked after: the number cannot be reused while the pidfd is
    /// open, so the signal goes to the process that was checked. Where the
    /// kernel has no pidfd (`ENOSYS`) the check and the signal are two
    /// steps, with the risk of a number reused in between; that is the only
    /// case `kill` is used.
    pub(super) fn signal_process(process: Process, parent: u32, signal: Signal) {
        // SAFETY: `pidfd_open` takes a number and flags and returns a
        // descriptor or -1.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, process.pid as libc::c_long, 0) };
        if fd < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOSYS)
                && super::stat_of(process.pid) == Some((parent, process.started))
            {
                // SAFETY: `kill` takes numbers.
                unsafe {
                    libc::kill(process.pid as libc::pid_t, signal.number());
                }
            }
            // Otherwise the process is gone already.
            return;
        }
        let fd = fd as libc::c_int;
        if super::stat_of(process.pid) == Some((parent, process.started)) {
            // SAFETY: the descriptor is open; a null `siginfo` is allowed.
            unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    fd,
                    signal.number(),
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                );
            }
        }
        // SAFETY: the descriptor was opened above and is not used again.
        unsafe {
            libc::close(fd);
        }
    }

    /// Makes this process the parent of the descendants that lose theirs
    /// (a child subreaper), and restores what it was when dropped.
    pub(super) struct Subreaper {
        was: libc::c_int,
    }

    impl Subreaper {
        pub(super) fn new() -> Self {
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
            Subreaper { was }
        }
    }

    impl Drop for Subreaper {
        fn drop(&mut self) {
            // SAFETY: a number is passed.
            unsafe {
                libc::prctl(libc::PR_SET_CHILD_SUBREAPER, self.was as libc::c_ulong);
            }
        }
    }
}

/// Where there is no `perf` to run, nothing is sent and nothing reaped.
#[cfg(not(target_os = "linux"))]
mod os {
    use super::Process;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum Signal {
        Term,
        Kill,
    }

    pub(super) fn interrupt(_pid: u32) -> bool {
        false
    }

    pub(super) fn reap(_pid: u32) -> bool {
        false
    }

    pub(super) fn signal_process(_process: Process, _parent: u32, _signal: Signal) {}

    pub(super) struct Subreaper;

    impl Subreaper {
        pub(super) fn new() -> Self {
            Subreaper
        }
    }
}

use os::{Signal, Subreaper, interrupt, reap, signal_process};

/// Kill the children of `parent` seen so far or now, each one only if it
/// is still the process that was seen and still a child of `parent`.
fn kill_children(parent: u32, seen: &mut Vec<Process>) {
    for process in children_of(parent) {
        if !seen.contains(&process) {
            seen.push(process);
        }
    }
    for process in seen.iter() {
        signal_process(*process, parent, Signal::Kill);
    }
}

/// How long the descendants of a stopped program have to end on a
/// termination signal before they are killed, and to be gone after.
const DESCENDANT_GRACE: Duration = Duration::from_secs(2);
const DESCENDANT_KILL: Duration = Duration::from_secs(3);

/// After a run that was stopped: every child of this process that was
/// not there before the run (and is not `perf`) is a descendant of the
/// program that lost its parent. Send each SIGTERM, then SIGKILL after a
/// grace (at once to one first seen after the grace), and reap them. A
/// run that ended by itself does not come here.
fn end_descendants(before: &[Process], perf: u32) {
    let me = std::process::id();
    sweep_descendants(
        || {
            children_of(me)
                .into_iter()
                .filter(|process| process.pid != perf && !before.contains(process))
                .collect()
        },
        reap,
        |process, signal| signal_process(process, me, signal),
        DESCENDANT_GRACE,
        DESCENDANT_KILL,
        Duration::from_millis(20),
    );
}

/// The loop of [`end_descendants`]: `list` gives the descendants seen
/// now, `reap` reaps one that has ended, `signal` sends it a signal.
fn sweep_descendants(
    mut list: impl FnMut() -> Vec<Process>,
    mut reap: impl FnMut(u32) -> bool,
    mut signal: impl FnMut(Process, Signal),
    grace: Duration,
    kill: Duration,
    poll: Duration,
) {
    let started = Instant::now();
    let mut told: Vec<Process> = Vec::new();
    loop {
        let mut alive = Vec::new();
        let mut reaped = false;
        for process in list() {
            if reap(process.pid) {
                reaped = true;
                continue;
            }
            alive.push(process);
        }
        // A child that ended after the list was read is reaped in this
        // pass, and its own children became children of this process after
        // the read, so they are not in the list. Only a pass that reaped
        // nothing and found nothing alive shows that none is left.
        if (alive.is_empty() && !reaped) || started.elapsed() > grace + kill {
            return;
        }
        let late = started.elapsed() > grace;
        for process in alive {
            if late {
                // Also one first seen now: one that starts a successor on
                // each termination signal is otherwise never killed.
                signal(process, Signal::Kill);
            } else if !told.contains(&process) {
                told.push(process);
                signal(process, Signal::Term);
            }
        }
        std::thread::sleep(poll);
    }
}

/// Run `perf record` with `arguments`. The program it starts keeps the
/// standard input and error of this process, and `stdout` for its
/// output. After `seconds`, or when `stop` says so, perf is sent an
/// interrupt, which makes it send the program a termination signal and
/// write what it has. A program that does not end on that signal is
/// killed ten seconds later, perf's other children with it, and perf
/// is given five seconds to finish its file before it is killed too.
///
/// While it runs this process is a child subreaper. When the run was
/// stopped, what the program left behind is ended too: every process
/// that became a child of this one and was not there before gets a
/// termination signal, and a kill two seconds later. A program that
/// ends by itself leaves its descendants alone.
pub fn run_record(
    tool: &PerfTool,
    arguments: &[OsString],
    stdout: Option<Stdio>,
    seconds: u64,
    stop: &dyn Fn() -> bool,
) -> Result<Recorded, PerfError> {
    let _subreaper = Subreaper::new();
    let before = children_of(std::process::id());
    let mut command = Command::new(&tool.path);
    command.args(arguments);
    if let Some(stdout) = stdout {
        command.stdout(stdout);
    }
    let mut child = command
        .spawn()
        .map_err(|error| PerfError::ToolFailed(format!("`perf` could not run: {error}")))?;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut interrupted_at: Option<Instant> = None;
    let mut children_killed_at: Option<Instant> = None;
    let mut seen: Vec<Process> = Vec::new();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stopped = interrupted_at.is_some();
                if stopped {
                    end_descendants(&before, child.id());
                }
                return Ok(Recorded {
                    exit_status: status.code(),
                    stopped_by_time: stopped,
                });
            }
            Ok(None) => {}
            Err(error) => {
                return Err(PerfError::ToolFailed(format!(
                    "`perf` could not be waited for: {error}"
                )));
            }
        }
        let now = Instant::now();
        match (interrupted_at, children_killed_at) {
            (None, _) if now >= deadline || stop() => {
                seen = children_of(child.id());
                if !interrupt(child.id()) {
                    let _ = child.kill();
                }
                interrupted_at = Some(now);
            }
            (Some(at), None) if now.duration_since(at) > TERM_GRACE => {
                kill_children(child.id(), &mut seen);
                children_killed_at = Some(now);
            }
            (Some(_), Some(at)) if now.duration_since(at) > FINISH_GRACE => {
                let _ = child.kill();
                let _ = child.wait();
                end_descendants(&before, child.id());
                return Ok(Recorded {
                    exit_status: None,
                    stopped_by_time: true,
                });
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What `perf script` printed besides the samples: the first lines of
/// its error output.
const STDERR_BYTES: u64 = 16 * 1024;

/// A profile, and what `perf script` said on its error output.
#[derive(Debug)]
pub struct ScriptRun {
    pub profile: Profile,
    /// The first lines of the error output; empty when it said nothing.
    pub messages: Vec<String>,
}

/// Run `perf script` on `data` and read what it prints. The reading
/// stops at the limits of `limits`, and after `seconds`; perf is killed
/// in either case.
pub fn read_profile(
    tool: &PerfTool,
    data: &Path,
    limits: PerfLimits,
    seconds: u64,
) -> Result<ScriptRun, PerfError> {
    read_profile_from(tool, data, data, Stdio::null(), limits, seconds)
}

/// How a file given as standard input is named to `perf script -i`.
const STDIN_PATH: &str = "/proc/self/fd/0";

/// Like [`read_profile`] for a file that is already open: perf is given
/// the file as its standard input and reads it through
/// `/proc/self/fd/0`, so that the file perf reads is the one that was
/// checked and not whatever the path names a moment later. `shown` is
/// the path in messages.
pub fn read_profile_file(
    tool: &PerfTool,
    file: std::fs::File,
    shown: &Path,
    limits: PerfLimits,
    seconds: u64,
) -> Result<ScriptRun, PerfError> {
    read_profile_from(
        tool,
        Path::new(STDIN_PATH),
        shown,
        Stdio::from(file),
        limits,
        seconds,
    )
}

/// `data` is what perf is told to read, `shown` what messages call it.
fn read_profile_from(
    tool: &PerfTool,
    data: &Path,
    shown: &Path,
    stdin: Stdio,
    limits: PerfLimits,
    seconds: u64,
) -> Result<ScriptRun, PerfError> {
    let mut child = Command::new(&tool.path)
        .args(script_arguments(data, limits.frames_per_sample))
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| PerfError::ToolFailed(format!("`perf script` could not run: {error}")))?;
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(parse_script(std::io::BufReader::new(stdout), limits));
    });
    let (messages_sender, messages) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.take(STDERR_BYTES).read_to_string(&mut text);
        let _ = messages_sender.send(text);
    });
    let parsed = receiver.recv_timeout(Duration::from_secs(seconds));
    // A reading that stopped at a limit, or at the time, leaves perf
    // with more to say: it is killed. At the end of the text perf is
    // ending by itself, and its exit status is the answer.
    let finished = matches!(&parsed, Ok(Ok(profile)) if profile.stopped.is_none());
    let status = if finished {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(None) => {
                    let _ = child.kill();
                    break child.wait();
                }
                Err(error) => break Err(error),
            }
        }
    } else {
        let _ = child.kill();
        child.wait()
    };
    let profile = match parsed {
        Ok(Ok(profile)) => profile,
        Ok(Err(error)) => {
            return Err(PerfError::Unreadable {
                path: shown.display().to_string(),
                detail: format!("`perf script` output could not be read: {error}"),
            });
        }
        Err(_) => {
            return Err(PerfError::TimedOut(format!(
                "`perf script` did not finish in {seconds} s; raise `--max-seconds`, or record less"
            )));
        }
    };
    let text = messages
        .recv_timeout(Duration::from_millis(500))
        .unwrap_or_default();
    let messages: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(5)
        .map(|line| {
            line.replace(STDIN_PATH, &shown.display().to_string())
                .chars()
                .take(300)
                .collect()
        })
        .collect();
    // A reading that stopped at a limit killed perf on purpose.
    let failed = profile.stopped.is_none() && status.is_ok_and(|status| !status.success());
    if failed && profile.samples.is_empty() {
        return Err(PerfError::NoData {
            path: shown.display().to_string(),
            detail: messages
                .first()
                .cloned()
                .unwrap_or_else(|| "`perf script` failed".to_string()),
        });
    }
    Ok(ScriptRun { profile, messages })
}

/// Whether the file starts like a perf data file (`PERFILE2`).
pub fn is_perf_data(head: &[u8]) -> bool {
    head.starts_with(b"PERFILE2")
}

/// The `perf` at `path`, when the caller names one.
pub fn tool_at(path: &Path) -> Result<PerfTool, PerfError> {
    if !path.is_file() {
        return Err(PerfError::ToolMissing);
    }
    ask(path).map_err(|printed| {
        PerfError::ToolFailed(format!(
            "`{}` did not print its version ({printed}); {INSTALL_HINT}",
            path.display()
        ))
    })
}

/// Open a file of saved profile data or text for reading, only when it
/// is a regular file: a path can name a pipe or a device, which can
/// block or have effects when opened.
pub fn open_input(path: &Path) -> Result<std::fs::File, String> {
    crate::strace_run::open_log(path)
}

#[cfg(test)]
mod tests {
    use super::{Process, Signal, sweep_descendants};
    use std::cell::{Cell, RefCell};
    use std::time::Duration;

    fn process(pid: u32) -> Process {
        Process {
            pid,
            started: u64::from(pid) * 10,
        }
    }

    /// A child that ends between the read of the list and its reap is
    /// reaped in that pass; its own child became a child of this process
    /// after the list was read. That pass must not be the last one.
    #[test]
    fn a_child_of_a_descendant_that_ended_during_a_pass_is_still_ended() {
        let wrapper = process(100);
        let worker = process(200);
        let pass = Cell::new(0);
        let worker_ended = Cell::new(false);
        let sent = RefCell::new(Vec::new());
        sweep_descendants(
            || {
                pass.set(pass.get() + 1);
                if pass.get() == 1 {
                    vec![wrapper]
                } else {
                    vec![worker]
                }
            },
            // The wrapper ended after the list was read.
            |pid| pid == wrapper.pid || (pid == worker.pid && worker_ended.get()),
            |process, signal| {
                sent.borrow_mut().push((process.pid, signal));
                if process == worker {
                    worker_ended.set(true);
                }
            },
            Duration::from_secs(2),
            Duration::from_secs(3),
            Duration::from_millis(1),
        );
        assert_eq!(sent.into_inner(), vec![(worker.pid, Signal::Term)]);
    }

    /// A descendant first seen after the grace is killed at once: one that
    /// starts a successor on each termination signal would otherwise never
    /// be sent a kill.
    #[test]
    fn a_descendant_first_seen_after_the_grace_is_killed_at_once() {
        let current = Cell::new(process(1000));
        let killed = Cell::new(false);
        sweep_descendants(
            || {
                if killed.get() {
                    vec![]
                } else {
                    vec![current.get()]
                }
            },
            |_| false,
            |seen, signal| match signal {
                // It starts a successor and ends.
                Signal::Term => current.set(process(seen.pid + 1)),
                Signal::Kill => killed.set(true),
            },
            Duration::from_millis(30),
            Duration::from_secs(5),
            Duration::from_millis(5),
        );
        assert!(killed.get(), "never killed");
    }
}
