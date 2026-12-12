//! `damsel observe trace`: a program run under `strace`, or a saved
//! strace log, in the terms of the static analysis.
//!
//! The adapter is `damsel_observe::strace_run` (running strace, finding
//! its logs), `damsel_observe::strace` (reading them) and
//! `damsel_observe::trace_report` (memory replayed, frames placed).
//! This module adds what belongs to the command line: projects, the
//! text output, and where the logs go.

use super::common::{CliRunError, resolve_project_dir};
use super::observe::{
    FunctionSource, IDENTITY_UNVERIFIED, NameBudget, OpenedProject, beside_project, open_project,
    owned_by, shown, trusted_dir,
};
use crate::output;
use damsel_observe::strace::{CallResult, EventKind, ParseLimits};
use damsel_observe::strace_run::{
    DEFAULT_CLASSES, TraceError, read_logs, strace_arguments, strace_has_stacks, strace_version,
    strace_version_text, thread_logs, trace_set,
};
use damsel_observe::{
    EventReport, FramePlace, KernelSettings, MAX_TRACE_FUNCTIONS, NameSource, ProjectUse,
    TraceFunction, TraceModule, TraceReport,
};
use serde::Serialize;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// What the text output shows of the timeline when not told otherwise.
pub(crate) const DEFAULT_TIMELINE: usize = 200;

fn map_trace_error(error: TraceError) -> CliRunError {
    let message = error.to_string();
    match error {
        TraceError::UnsupportedPlatform => CliRunError::command("unsupported_platform", message),
        TraceError::ToolMissing { .. } => CliRunError::command("tool_missing", message),
        TraceError::ToolFailed { .. } => CliRunError::command("tool_failed", message),
        TraceError::BadSyscalls(_) => CliRunError::invalid_args(message),
        TraceError::NoLogs { .. } => CliRunError::command("trace_not_found", message),
        TraceError::Log { .. } => CliRunError::command("trace_unreadable", message),
    }
}

/// How the run went, for the report.
#[derive(Debug, Serialize)]
struct RunInfo {
    /// `run` or `import`.
    mode: &'static str,
    tool: &'static str,
    tool_version: Option<String>,
    /// The program and its arguments, for a run.
    program: Vec<String>,
    /// `-e trace=` set; `None` for every call.
    syscalls: Option<String>,
    stacks: bool,
    /// What this strace unwinds stacks with, for a run: `libunwind` or
    /// `libdw`.
    unwinder: Option<&'static str>,
    /// Exit status strace returned: the program's.
    exit_status: Option<i32>,
    /// Where the logs are, when they were kept or imported: the real
    /// path of the directory, which can differ from the name given.
    logs: Option<String>,
    /// Whether a signal was passed on to the program during the run.
    #[serde(skip)]
    signalled: bool,
}

/// A directory for the logs of one run, readable by this user only,
/// removed when the value is dropped unless it was asked to be kept.
struct LogDir {
    path: PathBuf,
    keep: bool,
}

impl LogDir {
    fn remove(&self) {
        if !self.keep {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

impl Drop for LogDir {
    fn drop(&mut self) {
        self.remove();
    }
}

/// Signals to this command while a program runs under strace.
///
/// strace, when it runs a program, ignores SIGINT, SIGTERM and SIGHUP:
/// they are for the program, which ends and takes strace with it. A
/// signal that reaches this command alone (`kill`, not the terminal)
/// would end it at once with the default action and leave the directory
/// of the logs behind. So this command takes the signal, passes it to
/// every process strace traces, waits for strace to end, and removes the
/// directory.
///
/// The handler only counts; it never ends the command. A thread that
/// looks every 20 ms does what needs more than a handler may do: after
/// strace has ended, a second signal removes the directory and then
/// takes the default action. Before that, three signals end strace
/// itself (with `--seccomp-bpf`, strace sets `PTRACE_O_EXITKILL`, so its
/// program ends with it).
#[cfg(unix)]
mod interrupt {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, Ordering};

    const SIGNALS: [libc::c_int; 4] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT];
    /// With this many signals strace is killed.
    const ESCALATE_AT: i64 = 3;
    /// At most this many processes of the system are looked at to find
    /// the ones strace traces.
    const MAX_PROCESSES: usize = 1 << 16;

    /// Signals seen since `install`.
    static COUNT: AtomicI64 = AtomicI64::new(0);
    /// The last one.
    static LAST: AtomicI32 = AtomicI32::new(0);
    /// A signal sent by a process, to pass on; 0 for none.
    static PENDING: AtomicI32 = AtomicI32::new(0);
    /// How many signals there were when strace ended; -1 while it runs.
    static ENDED_AT: AtomicI64 = AtomicI64::new(-1);
    /// Whether strace was killed for the number of signals.
    static ESCALATED: AtomicBool = AtomicBool::new(false);
    /// Rounds in a row (20 ms each) that a signal found no traced process.
    static EMPTY_ROUNDS: AtomicU32 = AtomicU32::new(0);
    /// After this many rounds strace is ended.
    const EMPTY_ROUNDS_LIMIT: u32 = 10;
    /// Whether the scan of `/proc` stopped at its limit.
    static SCAN_CUT: AtomicBool = AtomicBool::new(false);
    /// Whether a signal that a process sent was seen (not one from the
    /// terminal, which the terminal sends to the program as well).
    static FROM_PROCESS: AtomicBool = AtomicBool::new(false);
    /// Whether the thread that watches is to stop.
    static STOP: AtomicBool = AtomicBool::new(false);

    extern "C" fn on_signal(signal: libc::c_int, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
        COUNT.fetch_add(1, Ordering::SeqCst);
        LAST.store(signal, Ordering::SeqCst);
        // SAFETY: the kernel gives a valid `info`.
        let from_a_process = !info.is_null() && unsafe { (*info).si_code } <= 0;
        // The terminal sends its signal to the program as well; only one
        // that a process sent is passed on.
        if from_a_process {
            FROM_PROCESS.store(true, Ordering::SeqCst);
            PENDING.store(signal, Ordering::SeqCst);
        }
    }

    /// Take the signals. `SA_RESTART`: a call that is waiting elsewhere
    /// in the command is not cut short by one.
    pub(super) fn install() {
        COUNT.store(0, Ordering::SeqCst);
        PENDING.store(0, Ordering::SeqCst);
        ENDED_AT.store(-1, Ordering::SeqCst);
        ESCALATED.store(false, Ordering::SeqCst);
        EMPTY_ROUNDS.store(0, Ordering::SeqCst);
        FROM_PROCESS.store(false, Ordering::SeqCst);
        SCAN_CUT.store(false, Ordering::SeqCst);
        STOP.store(false, Ordering::SeqCst);
        for signal in SIGNALS {
            // SAFETY: a zeroed `sigaction` with a handler, flags that
            // need no more, and a handler that uses atomics only.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = on_signal as *const () as usize;
                action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(signal, &action, std::ptr::null_mut());
            }
        }
    }

    /// Start the thread that ends this command for a second signal after
    /// strace has ended, removing `remove` first.
    pub(super) fn watch(remove: Option<PathBuf>) {
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(std::time::Duration::from_millis(20));
                if STOP.load(Ordering::SeqCst) {
                    return;
                }
                let ended = ENDED_AT.load(Ordering::SeqCst);
                if ended >= 0 && COUNT.load(Ordering::SeqCst) - ended >= 2 {
                    if let Some(path) = &remove {
                        let _ = std::fs::remove_dir_all(path);
                    }
                    let signal = LAST.load(Ordering::SeqCst);
                    // SAFETY: the default action for the signal, sent to
                    // this process.
                    unsafe {
                        libc::signal(signal, libc::SIG_DFL);
                        libc::kill(libc::getpid(), signal);
                    }
                    // The signal ends the process; if it is only
                    // stopped or ignored, say no more.
                    return;
                }
            }
        });
    }

    /// Strace has ended: signals from now on are for this command.
    pub(super) fn strace_ended() {
        ENDED_AT.store(COUNT.load(Ordering::SeqCst), Ordering::SeqCst);
    }

    /// Restore the default actions and stop the thread that watches.
    pub(super) fn finish() {
        STOP.store(true, Ordering::SeqCst);
        for signal in SIGNALS {
            // SAFETY: the default action.
            unsafe {
                libc::signal(signal, libc::SIG_DFL);
            }
        }
    }

    /// Whether a signal was seen at all.
    pub(super) fn any() -> bool {
        COUNT.load(Ordering::SeqCst) > 0
    }

    /// Whether a signal was seen while strace ran, whatever the program
    /// did with it.
    pub(super) fn during_run() -> bool {
        ENDED_AT.load(Ordering::SeqCst) > 0
    }

    /// Whether strace was killed for the number of signals.
    pub(super) fn escalated() -> bool {
        ESCALATED.load(Ordering::SeqCst)
    }

    /// The last signal that came, for strace's own end by it.
    pub(super) fn last() -> i32 {
        LAST.load(Ordering::SeqCst)
    }

    /// Whether a signal came after strace had ended.
    pub(super) fn happened() -> bool {
        let ended = ENDED_AT.load(Ordering::SeqCst);
        ended >= 0 && COUNT.load(Ordering::SeqCst) > ended
    }

    /// The tracer named in the status text of a process.
    fn tracer_in(status: &str) -> Option<u32> {
        status
            .lines()
            .find_map(|line| line.strip_prefix("TracerPid:"))
            .and_then(|value| value.trim().parse::<u32>().ok())
    }

    /// The processes `strace` traces: those of the system that name it as
    /// their tracer. At most `MAX_PROCESSES` entries of `/proc` are
    /// looked at; if there are more, `scan_cut` says so.
    fn traced_by(strace: u32) -> Vec<i32> {
        let Ok(processes) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        let mut processes = processes.flatten();
        let mut found = Vec::new();
        for entry in processes.by_ref().take(MAX_PROCESSES) {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<i32>().ok())
            else {
                continue;
            };
            let Ok(status) = std::fs::read_to_string(entry.path().join("status")) else {
                continue;
            };
            if tracer_in(&status) == Some(strace) {
                found.push(pid);
            }
        }
        if processes.next().is_some() {
            SCAN_CUT.store(true, Ordering::SeqCst);
        }
        found
    }

    /// Whether a process sent a signal during the run.
    pub(super) fn from_process() -> bool {
        FROM_PROCESS.load(Ordering::SeqCst)
    }

    /// Whether the list of processes was cut at the limit, so that some
    /// that strace traces may not have got a signal.
    pub(super) fn scan_cut() -> bool {
        SCAN_CUT.load(Ordering::SeqCst)
    }

    /// Whether `pid` still names `strace` as its tracer, read from its
    /// status now.
    #[cfg(target_os = "linux")]
    fn still_traced_by(pid: i32, strace: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/status"))
            .ok()
            .and_then(|status| tracer_in(&status))
            == Some(strace)
    }

    /// Whether a failed `pidfd_open` leaves the signal by process number
    /// as the way: only where the call does not exist (`ENOSYS`, an old
    /// kernel) or a filter forbids it (`EPERM`). `ESRCH` is a process that
    /// ended since the scan, which is just what the descriptor is for,
    /// and `EMFILE` and `ENFILE` say nothing of the process: its number
    /// may be another process's by now.
    #[cfg(target_os = "linux")]
    fn pidfd_error_allows_the_number(errno: i32) -> bool {
        matches!(errno, libc::ENOSYS | libc::EPERM)
    }

    /// Send `signal` to `pid` if strace is still its tracer. The process
    /// is held by a descriptor first, so that its id cannot go to another
    /// process between the check and the signal.
    fn signal_traced(pid: i32, strace: u32, signal: i32) {
        #[cfg(target_os = "linux")]
        {
            // SAFETY: `pidfd_open` takes an id and flags and gives a
            // descriptor or -1.
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
            if fd >= 0 {
                let fd = fd as libc::c_int;
                if still_traced_by(pid, strace) {
                    // SAFETY: a signal to the process the descriptor
                    // holds; no `siginfo`, no flags.
                    unsafe {
                        libc::syscall(
                            libc::SYS_pidfd_send_signal,
                            fd,
                            signal,
                            std::ptr::null::<libc::siginfo_t>(),
                            0,
                        );
                    }
                }
                // SAFETY: the descriptor was opened above.
                unsafe {
                    libc::close(fd);
                }
                return;
            }
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if !pidfd_error_allows_the_number(errno) {
                return;
            }
            // No descriptor to be had: the number, as the scan read it,
            // once more checked to be a process strace still traces.
            if !still_traced_by(pid, strace) {
                return;
            }
        }
        // `observe trace` runs on Linux only: elsewhere there is no
        // tracer to check.
        #[cfg(not(target_os = "linux"))]
        let _ = strace;
        // SAFETY: a signal to a process that strace traces.
        unsafe {
            libc::kill(pid, signal);
        }
    }

    /// Pass a signal that a process sent to this command on to every
    /// process strace traces, and end strace itself at the third signal
    /// or when none is traced for a few rounds (a program that ends with
    /// it, as strace sets `PTRACE_O_EXITKILL` with `--seccomp-bpf`;
    /// without that option the program is left running). Call it only
    /// while `strace` has not been waited for: its id is then still its
    /// own.
    pub(super) fn pass_on(strace: u32) {
        if COUNT.load(Ordering::SeqCst) >= ESCALATE_AT {
            kill_strace(strace);
            return;
        }
        let signal = PENDING.swap(0, Ordering::SeqCst);
        if signal == 0 {
            return;
        }
        let traced = traced_by(strace);
        if traced.is_empty() {
            // Strace may not have attached yet, or is not the one that
            // names its tracees: look again for a few rounds, then end
            // it. A newer signal is not lost by putting this one back.
            let _ = PENDING.compare_exchange(0, signal, Ordering::SeqCst, Ordering::SeqCst);
            if EMPTY_ROUNDS.fetch_add(1, Ordering::SeqCst) + 1 >= EMPTY_ROUNDS_LIMIT {
                kill_strace(strace);
            }
            return;
        }
        EMPTY_ROUNDS.store(0, Ordering::SeqCst);
        for pid in traced {
            signal_traced(pid, strace, signal);
        }
    }

    /// End strace: the run is an interrupt, whatever its logs hold.
    fn kill_strace(strace: u32) {
        ESCALATED.store(true, Ordering::SeqCst);
        // SAFETY: a signal to the process this command started.
        unsafe {
            libc::kill(strace as i32, libc::SIGKILL);
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    mod tests {
        use super::{pidfd_error_allows_the_number, still_traced_by};

        #[test]
        fn only_a_missing_or_forbidden_pidfd_open_falls_back_to_the_number() {
            assert!(pidfd_error_allows_the_number(libc::ENOSYS));
            assert!(pidfd_error_allows_the_number(libc::EPERM));
            for errno in [libc::ESRCH, libc::EMFILE, libc::ENFILE, libc::EINVAL, 0] {
                assert!(!pidfd_error_allows_the_number(errno), "{errno}");
            }
        }

        #[test]
        fn a_process_that_strace_runs_is_traced_by_that_strace() {
            use std::process::{Command, Stdio};
            let spawned = Command::new("strace")
                .args(["-o", "/dev/null", "sleep", "30"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            let Ok(mut strace) = spawned else {
                assert!(
                    !std::env::var_os("CI").is_some_and(|value| {
                        !(value.is_empty() || value == "false" || value == "0")
                    }),
                    "strace is not on PATH; CI installs strace for these tests"
                );
                eprintln!("skipped: strace is not on PATH");
                return;
            };
            let tracer = strace.id();
            // The program strace runs is its child; wait for it.
            let children = format!("/proc/{tracer}/task/{tracer}/children");
            let mut child = None;
            for _ in 0..200 {
                let text = std::fs::read_to_string(&children).unwrap_or_default();
                if let Some(pid) = text
                    .split_whitespace()
                    .next()
                    .and_then(|pid| pid.parse::<i32>().ok())
                {
                    // Traced once its status names the tracer.
                    if still_traced_by(pid, tracer) {
                        child = Some(pid);
                        break;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            let child = child;
            if let Some(pid) = child {
                assert!(!still_traced_by(pid, tracer + 1));
                assert!(!still_traced_by(pid, 1));
            }
            if let Some(pid) = child {
                // SAFETY: ends the program started above, by its number.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
            let _ = strace.kill();
            let _ = strace.wait();
            assert!(
                child.is_some(),
                "the program strace ran was not seen as traced by it"
            );
        }

        #[test]
        fn a_process_is_traced_by_the_tracer_its_status_names() {
            let own = std::process::id();
            // This test process is traced by nobody (or by a debugger,
            // never by the numbers asked here).
            assert!(!still_traced_by(own as i32, own));
            assert!(!still_traced_by(own as i32, 0xffff_fff0));
            // No such process.
            assert!(!still_traced_by(i32::MAX, 1));
        }
    }
}

#[cfg(not(unix))]
mod interrupt {
    use std::path::PathBuf;
    pub(super) fn install() {}
    pub(super) fn watch(_: Option<PathBuf>) {}
    pub(super) fn strace_ended() {}
    pub(super) fn finish() {}
    pub(super) fn pass_on(_: u32) {}
    pub(super) fn scan_cut() -> bool {
        false
    }
    pub(super) fn from_process() -> bool {
        false
    }
    pub(super) fn any() -> bool {
        false
    }
    pub(super) fn during_run() -> bool {
        false
    }
    pub(super) fn escalated() -> bool {
        false
    }
    pub(super) fn last() -> i32 {
        0
    }
    pub(super) fn happened() -> bool {
        false
    }
}

/// The error of a run that a signal ended; the directory of the logs
/// goes with the value that holds it.
fn interrupted(dir: &LogDir) -> CliRunError {
    CliRunError::command(
        "interrupted",
        if dir.keep {
            format!(
                "interrupted; the logs written so far are in {}",
                dir.path.display()
            )
        } else {
            "interrupted; the logs of the run were removed".to_string()
        },
    )
}

/// Whether `name` begins with `|` or `!`, which strace takes for a
/// command to run (or, with `-ff`, refuses).
fn names_a_command(name: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        matches!(name.as_os_str().as_bytes().first(), Some(b'|' | b'!'))
    }
    #[cfg(not(unix))]
    {
        name.to_str()
            .is_some_and(|name| name.starts_with('|') || name.starts_with('!'))
    }
}

fn log_dir(keep: Option<&Path>) -> Result<LogDir, CliRunError> {
    #[cfg(unix)]
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    if let Some(keep) = keep {
        let unwritable = |detail: String| CliRunError::command("trace_unwritable", detail);
        // strace takes an `-o` name that begins with `|` or `!` for a
        // command (with `-ff` it refuses it instead); the name given to it
        // here begins with `/` after the lookup, but the name is refused
        // as it is typed, with a clearer error.
        if names_a_command(keep) {
            return Err(unwritable(format!(
                "{}: a name that begins with `|` or `!` is a command to strace; write ./ before it",
                keep.display()
            )));
        }
        // Nothing is made in a place that is refused: the nearest
        // directory that exists is looked at first, by its real path.
        if let Some(near) = keep
            .ancestors()
            .find(|near| near.as_os_str().is_empty() || near.exists())
        {
            // A `..` in the part still to be made could lead out of the
            // directories judged below, and what is made before it is
            // walked back is left behind: refused before anything is
            // made. A `..` in the part that exists makes nothing and is
            // judged by its real path.
            let to_make = keep.strip_prefix(near).unwrap_or(keep);
            if to_make
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
            {
                return Err(unwritable(format!(
                    "{}: a `..` after a directory that does not exist yet is not taken; name the directory without it",
                    keep.display()
                )));
            }
            let near = if near.as_os_str().is_empty() {
                Path::new(".")
            } else {
                near
            };
            let real = near.canonicalize().map_err(|error| {
                unwritable(format!("cannot look up {}: {error}", near.display()))
            })?;
            // The directory made under it is judged after it is made;
            // one that exists already is the one named, and is judged as
            // such. Above that, a sticky directory is on the way.
            let uid = KernelSettings::read().effective_uid;
            let trusted = if near == keep {
                super::observe::trusted_dir(&real, uid)
            } else {
                super::observe::trusted_dir_on_the_way(&real, uid)
            };
            if !trusted {
                return Err(unwritable(format!(
                    "{}: others can write in this directory or in one it is in, or it is not yours; name a directory only you can write",
                    real.display()
                )));
            }
        }
        builder
            .recursive(true)
            .create(keep)
            .map_err(|error| unwritable(format!("cannot create {}: {error}", keep.display())))?;
        // The logs are written where this path leads now, by its whole
        // name: no link or `..` in it is looked at again.
        let keep = keep
            .canonicalize()
            .map_err(|error| unwritable(format!("cannot look up {}: {error}", keep.display())))?;
        let keep = keep.as_path();
        // Others who can write in the directory can add logs, which are
        // read as threads of this run.
        if !super::observe::trusted_dir(keep, KernelSettings::read().effective_uid) {
            return Err(unwritable(format!(
                "{}: others can write in this directory or in one it is in, or it is not yours; name a directory only you can write",
                keep.display()
            )));
        }
        // Logs of an earlier run would be read as threads of this one.
        if thread_logs(&keep.join("trace")).is_ok() {
            return Err(CliRunError::command(
                "trace_unwritable",
                format!(
                    "{} already holds strace logs (trace.<thread id>); name an empty directory",
                    keep.display()
                ),
            ));
        }
        return Ok(LogDir {
            path: keep.to_path_buf(),
            keep: true,
        });
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let path = std::env::temp_dir().join(format!("damsel-trace-{}-{nanos}", std::process::id()));
    // `create`, not `create_all`: a directory that is already there is
    // someone else's.
    builder.create(&path).map_err(|error| {
        CliRunError::command(
            "trace_unwritable",
            format!("cannot create {}: {error}", path.display()),
        )
    })?;
    Ok(LogDir { path, keep: false })
}

fn run_strace(
    program: &[OsString],
    syscalls: &[String],
    keep: Option<&Path>,
    json: bool,
) -> Result<(damsel_observe::strace::StraceLog, RunInfo, LogDir), CliRunError> {
    if !cfg!(target_os = "linux") {
        return Err(map_trace_error(TraceError::UnsupportedPlatform));
    }
    let classes: Vec<String> = if syscalls.is_empty() {
        DEFAULT_CLASSES
            .iter()
            .map(|class| (*class).to_string())
            .collect()
    } else {
        syscalls.to_vec()
    };
    let set = trace_set(&classes).map_err(map_trace_error)?;
    let version_text = strace_version_text().map_err(map_trace_error)?;
    let stacks = strace_has_stacks(&version_text);
    // Before the directory is made, so that no signal finds it unwatched.
    interrupt::install();
    let dir = log_dir(keep)?;
    interrupt::watch((!dir.keep).then(|| dir.path.clone()));
    let prefix = dir.path.join("trace");
    let arguments = strace_arguments(&prefix, set.as_deref(), stacks, program);
    if interrupt::any() {
        return Err(interrupted(&dir));
    }

    let mut command = std::process::Command::new("strace");
    command.args(&arguments);
    // The program's own output goes where it would go without damsel,
    // except that JSON on standard output stays JSON.
    if json {
        #[cfg(unix)]
        {
            use std::os::fd::AsFd;
            if let Ok(stderr) = std::io::stderr().as_fd().try_clone_to_owned() {
                command.stdout(std::process::Stdio::from(stderr));
            }
        }
    }
    let mut child = command.spawn().map_err(|error| {
        map_trace_error(TraceError::ToolFailed {
            tool: "strace",
            message: error.to_string(),
        })
    })?;
    let strace_id = child.id();
    // Passing a signal on is done only while strace has not been waited
    // for: a process that has ended keeps its id until then.
    let waited = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {}
            Err(error) => break Err(error),
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        interrupt::pass_on(strace_id);
    };
    interrupt::strace_ended();
    let status = waited.map_err(|error| {
        map_trace_error(TraceError::ToolFailed {
            tool: "strace",
            message: error.to_string(),
        })
    })?;
    // Strace ended by the signal itself, or was killed for the number of
    // them: the run was ended, whatever the logs hold.
    let by_signal = {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            status
                .signal()
                .is_some_and(|ended| ended == interrupt::last())
        }
        #[cfg(not(unix))]
        {
            false
        }
    };
    if interrupt::escalated() || by_signal {
        return Err(interrupted(&dir));
    }
    // Logs that cannot be used after a signal are the signal's doing.
    let log = read_logs(&prefix, ParseLimits::default()).map_err(|error| match error {
        _ if interrupt::any() => interrupted(&dir),
        TraceError::NoLogs { .. } => CliRunError::command(
            "tool_failed",
            format!(
                "strace wrote no log (it exited with {}); its message is above",
                status
                    .code()
                    .map_or_else(|| "a signal".to_string(), |code| code.to_string())
            ),
        ),
        other => map_trace_error(other),
    })?;
    if interrupt::happened() {
        return Err(interrupted(&dir));
    }
    let info = RunInfo {
        mode: "run",
        tool: "strace",
        tool_version: strace_version(&version_text),
        program: program
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect(),
        syscalls: set,
        stacks,
        unwinder: ["libunwind", "libdw"]
            .into_iter()
            .find(|unwinder| version_text.contains(&format!("stack-trace={unwinder}"))),
        exit_status: status.code(),
        logs: dir.keep.then(|| dir.path.display().to_string()),
        signalled: interrupt::during_run(),
    };
    let mut log = log;
    if info.unwinder == Some("libdw") {
        log.frame_addresses = damsel_observe::strace::FrameAddresses::StaticAddress;
    }
    // The unwinder is the one strace names: no option can change it.
    log.unwinder_known = true;
    Ok((log, info, dir))
}

/// A project named with `--project`, by the file name it is for.
struct GivenProject {
    dir: PathBuf,
    file_name: Option<String>,
    used: bool,
}

/// The project to name the frames of `module` with: one named with
/// `--project` for its file name, else the one beside the file when it
/// belongs to this user and is not older than the file.
fn trace_project_of(
    module: &TraceModule,
    given: &mut [GivenProject],
    own_uid: Option<u32>,
) -> Option<ProjectUse> {
    if module.state != "read" {
        return None;
    }
    let path = Path::new(&module.path);
    let file_name = path.file_name()?.to_str()?;
    let project_use = |dir: &Path, used: bool, detail: &str| ProjectUse {
        path: dir.display().to_string(),
        used,
        identity: IDENTITY_UNVERIFIED,
        detail: Some(detail.to_string()),
    };
    if let Some(project) = given
        .iter_mut()
        .find(|project| project.file_name.as_deref() == Some(file_name))
    {
        project.used = true;
        return Some(project_use(
            &project.dir,
            true,
            "given on the command line, matched by file name",
        ));
    }
    let beside = beside_project(path)?;
    let store = beside.join("project.db");
    if !trusted_dir(&beside, own_uid) {
        return Some(project_use(
            &beside,
            false,
            "another user can change the directories the project is in; name it with `--project` to use it",
        ));
    }
    if !(owned_by(&beside, own_uid) && owned_by(&store, own_uid)) {
        return Some(project_use(
            &beside,
            false,
            "the project belongs to another user; name it with `--project` to use it",
        ));
    }
    let modified = |path: &Path| std::fs::metadata(path).and_then(|metadata| metadata.modified());
    if let (Ok(file), Ok(project)) = (modified(path), modified(&store))
        && file > project
    {
        return Some(project_use(
            &beside,
            false,
            "the project is older than the file: the file changed after the project was last written; `damsel analyze --refresh` makes a new one",
        ));
    }
    Some(project_use(&beside, true, "beside the file"))
}

/// The projects given with `--project`, found and checked. A run
/// checks them before the program starts: no program runs for a project
/// that is refused.
fn given_projects(projects: &[PathBuf]) -> Result<Vec<GivenProject>, CliRunError> {
    projects
        .iter()
        .map(|project| {
            let dir = resolve_project_dir(project)?;
            // The path is carried as text and opened from that text: a
            // path that is not UTF-8 would open another project than
            // the one named.
            if dir.to_str().is_none() {
                return Err(CliRunError::command(
                    "project_not_found",
                    format!(
                        "the project path `{}` is not valid UTF-8; name it with a path that is",
                        shown(&dir.to_string_lossy())
                    ),
                ));
            }
            let file_name = dir
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".damsel"))
                .map(str::to_string);
            Ok(GivenProject {
                dir,
                file_name,
                used: false,
            })
        })
        .collect()
}

fn add_trace_project_names(report: &mut TraceReport, mut given: Vec<GivenProject>) -> Vec<String> {
    let own_uid = KernelSettings::read().effective_uid;

    // The project of each module that has one to use, opened once.
    let mut opened: Vec<Result<OpenedProject<damsel_project::nav::Nav>, String>> = Vec::new();
    let mut opened_at: HashMap<String, usize> = HashMap::new();
    // module path -> (its place in `modules`, its project in `opened`)
    let mut project_of: HashMap<String, (usize, usize)> = HashMap::new();
    for (at, module) in report.modules.iter_mut().enumerate() {
        let Some(mut project) = trace_project_of(module, &mut given, own_uid) else {
            continue;
        };
        if project.used {
            let index = *opened_at.entry(project.path.clone()).or_insert_with(|| {
                opened.push(open_project(Path::new(&project.path)));
                opened.len() - 1
            });
            match &opened[index] {
                Ok(_) => {
                    project_of.insert(module.path.clone(), (at, index));
                }
                Err(error) => {
                    project.used = false;
                    project.detail = Some(format!("the project could not be read: {error}"));
                }
            }
        }
        module.project = Some(project);
    }

    if !project_of.is_empty() {
        name_frames(report, &mut opened, project_of, MAX_TRACE_FUNCTIONS);
    }
    given
        .iter()
        .filter(|project| !project.used)
        .map(|project| match &project.file_name {
            Some(file_name) => format!(
                "project {} was not used: no frame is in a file named `{file_name}` that was read",
                project.dir.display()
            ),
            None => format!(
                "project {} was not used: its directory name does not end in `.damsel`, so the file it is for is not known",
                project.dir.display()
            ),
        })
        .collect()
}

/// Name the frames with the functions of the projects of their
/// modules. `project_of` gives, for the path of a module, its place in
/// the modules of the report and its project in `opened`.
///
/// A project is asked once for an address and once for a function, and
/// a function is held once in the report, however many frames are in
/// it. The name a frame had from the symbols of its file is dropped
/// when no frame has it any more, before any name is read from a
/// project: the names of one report are limited in all, and a report
/// that came full has room for the names that take their place.
///
/// A frame that holds a name from the symbols of its file stays in that
/// function when the project knows the function and has no name for it,
/// as a thread does in `observe snapshot`.
///
/// What is kept of a project's answers is one entry for an address, and
/// a log chooses how many addresses it names and in how many files with
/// a project: the projects are asked about `addresses` different ones
/// at most, all together.
fn name_frames<S: FunctionSource>(
    report: &mut TraceReport,
    opened: &mut [Result<OpenedProject<S>, String>],
    mut project_of: HashMap<String, (usize, usize)>,
    addresses: usize,
) {
    let name_budget = report.name_budget;
    let held: u64 = report
        .functions
        .iter()
        .filter_map(|function| function.name.as_ref())
        .map(|name| name.len() as u64)
        .sum();
    let mut names = NameBudget::holding(name_budget, held, names_left_out(report));
    let TraceReport {
        modules,
        events,
        functions,
        ..
    } = &mut *report;

    // Frames that are in each function now.
    let mut frames_in = vec![0u32; functions.len()];
    for frame in events.iter().flat_map(|event| event.frames.iter()) {
        if let Some(count) = frame
            .function
            .and_then(|function| frames_in.get_mut(function as usize))
        {
            *count = count.saturating_add(1);
        }
    }

    // First where each frame is: the function of the project that holds
    // its address. (project, start of the function) -> its place in
    // `functions`.
    let mut placed: HashMap<(usize, u64), u32> = HashMap::new();
    // (project, module, place in `functions`) of each function to name.
    let mut to_name: Vec<(usize, usize, u32)> = Vec::new();
    let mut frames_named: HashMap<usize, u64> = HashMap::new();
    // Frames a project was not asked about, at the limit of addresses.
    let mut not_asked = 0u64;
    // Answers about addresses kept by all the projects together.
    let mut kept_in_all = 0usize;
    // (project, start of a function) -> the project has no name for it,
    // for the functions a frame with a name from symbols was asked about.
    let mut no_name: HashMap<(usize, u64), bool> = HashMap::new();
    let gave_up = |project: &mut ProjectUse, named: u64, error: &str| {
        project.used = named > 0;
        project.detail = Some(if named > 0 {
            format!(
                "the project could not be read to the end: {named} frames are in functions it gave, and the frames it was not asked about keep the names of the file's symbols: {error}"
            )
        } else {
            format!("the project could not be read: {error}")
        });
    };
    for frame in events.iter_mut().flat_map(|event| event.frames.iter_mut()) {
        let (Some(path), Some(address)) = (frame.module.as_deref(), frame.static_address) else {
            continue;
        };
        let Some((at, index)) = project_of.get(path).copied() else {
            continue;
        };
        let Ok(project) = &mut opened[index] else {
            continue;
        };
        // The limit is for the trace: what this project may still keep
        // is what all of them together have not used.
        let kept = project.addresses_kept();
        let asked = project.start_at_within(address, kept + addresses.saturating_sub(kept_in_all));
        kept_in_all += project.addresses_kept() - kept;
        let start = match asked {
            Ok(Some(Some(start))) => start,
            Ok(Some(None)) => continue,
            Ok(None) => {
                not_asked += 1;
                continue;
            }
            Err(error) => {
                // The project is given up for this module from here.
                project_of.remove(path);
                if let Some(project) = modules[at].project.as_mut() {
                    gave_up(project, frames_named.get(&at).copied().unwrap_or(0), &error);
                }
                continue;
            }
        };
        // The project knows the function and has no name for it: a frame
        // that holds a name from the symbols of its file keeps it, with
        // its source, as a thread does in `observe snapshot`.
        if frame
            .function
            .and_then(|old| functions.get(old as usize))
            .is_some_and(|old| old.name.is_some())
        {
            let unnamed = match no_name.get(&(index, start)) {
                Some(unnamed) => Ok(*unnamed),
                None => project.has_no_name(start),
            };
            match unnamed {
                Ok(true) => {
                    no_name.insert((index, start), true);
                    continue;
                }
                Ok(false) => {
                    no_name.insert((index, start), false);
                }
                Err(error) => {
                    project_of.remove(path);
                    if let Some(project) = modules[at].project.as_mut() {
                        gave_up(project, frames_named.get(&at).copied().unwrap_or(0), &error);
                    }
                    continue;
                }
            }
        }
        let function = match placed.get(&(index, start)) {
            Some(function) => *function,
            None => {
                let Ok(function) = u32::try_from(functions.len()) else {
                    continue;
                };
                functions.push(TraceFunction {
                    name: None,
                    address: start,
                    source: NameSource::Project,
                    name_left_out: false,
                });
                placed.insert((index, start), function);
                to_name.push((index, at, function));
                function
            }
        };
        if let Some(old) = frame.function.replace(function)
            && let Some(count) = frames_in.get_mut(old as usize)
        {
            *count = count.saturating_sub(1);
            if *count == 0
                && let Some(name) = functions[old as usize].name.take()
            {
                names.give_back(name.len() as u64);
            }
        }
        *frames_named.entry(at).or_default() += 1;
    }

    // Then the names, one for each function.
    let without_names = |error: &str| {
        format!(
            "the project could not be read to the end: its functions are used, and some are shown without the name it has for them: {error}"
        )
    };
    let mut failed: HashMap<usize, String> = HashMap::new();
    for (index, at, function) in to_name {
        if let Some(error) = failed.get(&index) {
            if let Some(project) = modules[at].project.as_mut() {
                project.detail = Some(without_names(error));
            }
            continue;
        }
        let Ok(project) = &mut opened[index] else {
            continue;
        };
        let start = functions[function as usize].address;
        match project.function_of(start, 0, &mut names) {
            Ok(Some(named)) => {
                let function = &mut functions[function as usize];
                function.name = named.name;
                function.name_left_out = named.name_left_out;
            }
            Ok(None) => {}
            Err(error) => {
                if let Some(project) = modules[at].project.as_mut() {
                    project.detail = Some(without_names(&error));
                }
                failed.insert(index, error);
            }
        }
    }

    report.drop_unused_functions();
    if not_asked > 0 {
        report.notes.push(format!(
            "{not_asked} stack frames were not looked up in a project: the projects of one trace are asked about {addresses} different addresses at most, all together; those frames keep the names of the file's symbols"
        ));
    }
    let left_out = names_left_out(report);
    names.finish_with(&mut report.notes, left_out, |count| {
        damsel_observe::frame_names_left_out_note(count, name_budget)
    });
}

/// Functions of the report whose name was left out.
fn names_left_out(report: &TraceReport) -> usize {
    report
        .functions
        .iter()
        .filter(|function| function.name_left_out)
        .count()
}

pub(crate) struct TraceRequest<'a> {
    pub(crate) program: &'a [OsString],
    pub(crate) import: Option<&'a Path>,
    pub(crate) syscalls: &'a [String],
    pub(crate) projects: &'a [PathBuf],
    pub(crate) keep: Option<&'a Path>,
    /// The size of a page where imported logs were recorded.
    pub(crate) page_size: Option<u64>,
    /// What the saved logs were unwound with: `libunwind` or `libdw`.
    pub(crate) unwinder: Option<&'a str>,
    pub(crate) timeline: usize,
}

pub(crate) fn handle_trace(
    request: TraceRequest<'_>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let json = output_settings.format == output::OutputFormat::Json;
    // Given before a run, so that no program runs for a bad project.
    let mut given = None;
    let (log, info, _dir) = match request.import {
        Some(path) => {
            if !cfg!(target_os = "linux") {
                return Err(map_trace_error(TraceError::UnsupportedPlatform));
            }
            let mut log = read_logs(path, ParseLimits::default()).map_err(map_trace_error)?;
            // A log does not say how large a page was where it was
            // recorded.
            log.page_size = request.page_size;
            let unwinder = match request.unwinder {
                Some("libdw") => Some("libdw"),
                Some(_) => Some("libunwind"),
                None => None,
            };
            if unwinder == Some("libdw") {
                log.frame_addresses = damsel_observe::strace::FrameAddresses::StaticAddress;
            }
            let info = RunInfo {
                mode: "import",
                tool: "strace",
                tool_version: None,
                program: Vec::new(),
                syscalls: None,
                stacks: log.events.iter().any(|event| !event.frames.is_empty()),
                unwinder,
                exit_status: None,
                logs: Some(path.display().to_string()),
                signalled: false,
            };
            (log, info, None)
        }
        None => {
            if request.program.is_empty() {
                return Err(CliRunError::invalid_args(
                    "name a program to run after `--`, or a saved log with `--import`",
                ));
            }
            given = Some(given_projects(request.projects)?);
            let (mut log, info, dir) =
                run_strace(request.program, request.syscalls, request.keep, json)?;
            // The program ran on this kernel.
            log.page_size = damsel_observe::kernel_page_size();
            (log, info, Some(dir))
        }
    };
    let mut report = damsel_observe::trace_report(log).map_err(map_trace_error)?;
    let given = match given {
        Some(given) => given,
        None => given_projects(request.projects)?,
    };
    if let Some(dir) = &_dir
        && interrupt::happened()
    {
        return Err(interrupted(dir));
    }
    let notes = add_trace_project_names(&mut report, given);
    if let Some(dir) = &_dir
        && interrupt::happened()
    {
        return Err(interrupted(dir));
    }
    report.notes.extend(notes);
    if info.signalled {
        report.notes.push(if interrupt::from_process() {
            "a signal was sent to this command during the run and passed on to the program; the trace is what the program did until it ended".to_string()
        } else {
            "a signal came from the terminal during the run; the terminal sends it to the foreground process group, which holds the program unless it left that group, and this command did not pass it on; the trace is what the program did until it ended".to_string()
        });
        if interrupt::scan_cut() {
            report.notes.push(
                "the list of processes of the system was cut at its limit while the signal was passed on, so a traced process may not have got it".to_string(),
            );
        }
    }
    if info.mode == "run" && !info.stacks {
        report.notes.push(
            "this strace was built without stack support, so calls have no callers".to_string(),
        );
    }
    // strace writes a line for the end of every thread it traced to its
    // end. Without it, what the thread did after the last line is not
    // in the logs.
    let open = report
        .threads
        .iter()
        .filter(|thread| thread.end.is_none())
        .count();
    if open > 0 {
        report.alarms_incomplete = true;
        report.notes.push(if info.mode == "run" {
            format!(
                "{open} threads have no end in the logs: strace stopped before the program did, so the trace ends early and the exit status is strace's own (strace 6.8 stops this way when a thread that is not the first runs `execve` with stacks on)"
            )
        } else {
            format!(
                "{open} threads have no end in the logs: the recording stopped before they did, or the logs were cut, so what they did after it is not in the trace"
            )
        });
    }
    if info.unwinder == Some("libdw") {
        report.notes.push(
            "this strace unwinds stacks with libdw: the number after a frame is taken as an address in its file, and libdw gives the address of the call, one byte before the place the call returns to, for every frame but the innermost; the placing was checked on strace 6.8".to_string(),
        );
    }

    // The report needs no log from here on. The directory is removed
    // first, with the handlers still on, so that no signal ends the
    // command with it half removed; then a signal takes the default
    // action, with nothing left behind, and one that came meanwhile is
    // looked at once more.
    if let Some(dir) = &_dir {
        // Removed while the handlers still hold: a signal now is looked
        // at below, and a second one is the watcher's.
        dir.remove();
        interrupt::finish();
        if interrupt::happened() {
            return Err(interrupted(dir));
        }
    }
    let written = if json {
        write_json(&report, &info, std::io::stdout().lock())
    } else {
        write_text(&report, &info, request.timeline, std::io::stdout().lock())
    };
    match written {
        // The reader went away: nothing more to say to it.
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => Err(CliRunError::command(
            "output_failed",
            format!("cannot write the report: {error}"),
        )),
        _ => Ok(()),
    }
}

/// The report as one JSON object, written as it is made: a trace at
/// its limits is far larger as JSON than in memory, and no copy of the
/// whole is ever held.
fn write_json(
    report: &TraceReport,
    info: &RunInfo,
    out: impl std::io::Write,
) -> std::io::Result<()> {
    #[derive(Serialize)]
    struct Whole<'a> {
        command: &'static str,
        run: &'a RunInfo,
        #[serde(flatten)]
        report: &'a TraceReport,
    }
    use std::io::Write;
    let mut out = std::io::BufWriter::new(out);
    serde_json::to_writer(
        &mut out,
        &Whole {
            command: "observe trace",
            run: info,
            report,
        },
    )
    .map_err(std::io::Error::from)?;
    out.write_all(b"\n")?;
    out.flush()
}

/// `+1.234567` seconds after the first event.
fn time_text(time: Option<u64>, started: Option<u64>) -> String {
    match (time, started) {
        (Some(time), Some(started)) => {
            let micros = time.saturating_sub(started);
            format!("+{}.{:06}", micros / 1_000_000, micros % 1_000_000)
        }
        _ => "        ".to_string(),
    }
}

/// What stands behind memory, in at most 200 characters: a path can be
/// as long as a line of the log, and the text shows it for every alarm
/// and frame in that memory.
fn backing_text(report: &TraceReport, backing: usize) -> String {
    shorten(&report.backing(backing).text(), 200)
}

fn frame_text(report: &TraceReport, frame: &FramePlace) -> String {
    if let Some(memory) = &frame.memory {
        let mapped = memory
            .mapped_by
            .map_or_else(String::new, |event| format!(", mapped by event {event}"));
        return format!(
            "{:#x} in {} memory at {:#x} ({}{}){mapped}",
            frame.value,
            backing_text(report, memory.backing),
            memory.start,
            memory.protection.text(),
            if memory.were_writable {
                ", was writable"
            } else {
                ""
            },
        );
    }
    // The name of the file, cut at the length a file name can have: a
    // log names a file as it likes, and this is on the line of every
    // frame shown. The whole path is in the list of files.
    let module = frame
        .module
        .as_deref()
        .and_then(|module| Path::new(module).file_name())
        .map_or_else(
            || "?".to_string(),
            |name| shorten(&name.to_string_lossy(), FILE_NAME_SHOWN),
        );
    // Where strace named a symbol the file does not have, both names
    // are shown: the file may not be the one that ran.
    let strace_named = match frame.tool_symbol() {
        Some(symbol) if frame.tool_symbol_absent => {
            format!("; strace named {symbol}, which this file does not have")
        }
        _ => String::new(),
    };
    match (report.function_of(frame), frame.static_address) {
        (Some((function, offset)), Some(address)) => format!(
            "{}+{offset:#x} in {module} ({address:#x}) [{}{strace_named}]",
            match &function.name {
                Some(name) => shown(name),
                None => format!("sub_{:x}", function.address).into(),
            },
            match function.source {
                NameSource::ElfSymbols => "elf symbols",
                NameSource::Project => "project",
            }
        ),
        (None, Some(address)) => format!("{address:#x} in {module} [no name{strace_named}]"),
        _ => match &frame.unresolved {
            Some(unresolved) => format!(
                "{module} offset {:#x} [not placed: {}]",
                frame.value, unresolved.reason
            ),
            None => format!("{module} offset {:#x}", frame.value),
        },
    }
}

fn caller_text(report: &TraceReport, event: &EventReport) -> Option<String> {
    event
        .caller
        .and_then(|index| event.frames.get(index))
        .map(|frame| frame_text(report, frame))
}

fn result_text(result: &CallResult) -> String {
    match result {
        CallResult::Value { text, .. } => text.clone(),
        CallResult::Error { errno, .. } => format!("-1 {errno}"),
        CallResult::NoReturn => "?".to_string(),
        CallResult::Unfinished => "(unfinished)".to_string(),
    }
}

/// Characters of a file name shown for a frame: `NAME_MAX`.
const FILE_NAME_SHOWN: usize = 255;

/// At most `limit` characters of `text`, with `...` when cut.
fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let cut: String = text.chars().take(limit).collect();
    format!("{cut}...")
}

fn event_line(index: usize, event: &EventReport, started: Option<u64>) -> String {
    let head = format!(
        "  {index:>6} {} {:>7} ",
        time_text(event.time_us, started),
        event.tid
    );
    match &event.kind {
        EventKind::Call(call) => format!(
            "{head}{}({}) = {}",
            call.name,
            shorten(&call.arguments, 120),
            result_text(&call.result)
        ),
        EventKind::Signal { text } => format!("{head}--- {} ---", shorten(text, 120)),
        EventKind::Exited { code } => format!("{head}+++ exited with {code} +++"),
        EventKind::Killed { signal } => format!("{head}+++ killed by {signal} +++"),
        EventKind::Superseded { by } => {
            format!("{head}+++ superseded by execve in thread {by} +++")
        }
    }
}

/// The lines of the text report, written as they are made. Each line
/// is made safe for a terminal as a whole when it is added (`shown`):
/// names, paths, arguments and signal texts come from the traced
/// program and its logs, and a newline inside one of them must not
/// start a line of the report.
struct Lines<W: std::io::Write>(std::io::BufWriter<W>);

impl<W: std::io::Write> Lines<W> {
    fn add(&mut self, line: std::fmt::Arguments<'_>) -> std::io::Result<()> {
        use std::io::Write;
        self.0.write_all(shown(&line.to_string()).as_bytes())?;
        self.0.write_all(b"\n")
    }
}

/// The text report, written as it is made, as the JSON is: the text of
/// a trace at its limits is larger than the trace in memory, and no
/// copy of the whole is ever held. It stops at the first line that
/// cannot be written.
fn write_text(
    report: &TraceReport,
    info: &RunInfo,
    timeline: usize,
    out: impl std::io::Write,
) -> std::io::Result<()> {
    let started = report.started_us;
    let mut out = Lines(std::io::BufWriter::new(out));
    match info.mode {
        "run" => out.add(format_args!(
            "trace of {} (strace {}; {})",
            info.program.join(" "),
            info.tool_version.as_deref().unwrap_or("?"),
            info.exit_status.map_or_else(
                || "ended by a signal".to_string(),
                |code| format!("exit status {code}")
            )
        ))?,
        _ => out.add(format_args!(
            "trace from {}",
            info.logs.as_deref().unwrap_or("?")
        ))?,
    }
    if let Some(logs) = info.logs.as_deref().filter(|_| info.mode == "run") {
        out.add(format_args!("  logs kept in {logs}"))?;
    }
    out.add(format_args!(
        "  {} events in {} threads",
        report.events.len(),
        report.threads.len()
    ))?;
    if report
        .modules
        .iter()
        .any(|module| module.identity.is_some())
    {
        out.add(format_args!(
            "  frames are placed by path, in the files as they are now: nothing in a trace proves they are the files that ran"
        ))?;
    }

    match report.replay_stopped_at {
        // Said here, where the count is read, and again in a note.
        Some(event) => out.add(format_args!(
            "alarms: {} (incomplete: memory was followed up to event {event} only; see the note)",
            report.alarms.len()
        ))?,
        // Something else was left out or not followed: the notes say
        // what.
        None if report.alarms_incomplete => out.add(format_args!(
            "alarms: {} (may be incomplete: see the notes)",
            report.alarms.len()
        ))?,
        None => out.add(format_args!("alarms: {}", report.alarms.len()))?,
    }
    for alarm in &report.alarms {
        let kinds: Vec<&str> = alarm
            .kinds
            .iter()
            .map(|kind| match kind {
                damsel_observe::AlarmKind::WritableToExecutable => "writable_to_executable",
                damsel_observe::AlarmKind::WritableAndExecutable => "writable_and_executable",
                damsel_observe::AlarmKind::ExecutableWithoutFile => "executable_without_file",
            })
            .collect();
        out.add(format_args!(
            "  {}  event {}  {}  thread {}",
            kinds.join(", "),
            alarm.event,
            time_text(alarm.time_us, started),
            alarm.tid
        ))?;
        out.add(format_args!(
            "    {:#x}-{:#x}  {}{}  {}",
            alarm.start,
            alarm.start.saturating_add(alarm.length),
            alarm.protection.text(),
            alarm
                .before
                .as_deref()
                .map_or_else(String::new, |before| format!(" (was {before})")),
            backing_text(report, alarm.backing)
        ))?;
        if let Some(error) = alarm.call_failed {
            out.add(format_args!(
                "    the call failed ({error}): the kernel changes pages up to the place it fails at, and these are the pages it may have changed"
            ))?;
        }
        if alarm.shared_history {
            out.add(format_args!(
                "    shared memory: it was writable, or executable, through a mapping of it at some time, this one or another"
            ))?;
        }
        if let Some(mapped_by) = alarm.mapped_by.filter(|mapped| *mapped != alarm.event) {
            out.add(format_args!("    mapped by event {mapped_by}"))?;
        }
        if let Some(caller) = report
            .events
            .get(alarm.event)
            .and_then(|event| caller_text(report, event))
        {
            out.add(format_args!("    by {caller}"))?;
        }
    }

    if !report.files.is_empty() {
        out.add(format_args!("files opened: {}", report.files.len()))?;
        for file in &report.files {
            let failed = if file.failed > 0 {
                format!(", {} failed", file.failed)
            } else {
                String::new()
            };
            out.add(format_args!(
                "  {}  ({} opened{failed}; first at event {})",
                file.path, file.opened, file.first_event
            ))?;
        }
    }
    if !report.endpoints.is_empty() {
        out.add(format_args!("network: {}", report.endpoints.len()))?;
        for endpoint in &report.endpoints {
            let failed = if endpoint.failed > 0 {
                format!(", {} failed", endpoint.failed)
            } else {
                String::new()
            };
            out.add(format_args!(
                "  {} {}  ({} times{failed}; first at event {})",
                endpoint.call, endpoint.endpoint, endpoint.count, endpoint.first_event
            ))?;
        }
    }

    let listed = if timeline == 0 {
        report.events.len()
    } else {
        timeline.min(report.events.len())
    };
    out.add(format_args!("timeline: {} events", report.events.len()))?;
    for (index, event) in report.events.iter().enumerate().take(listed) {
        out.add(format_args!("{}", event_line(index, event, started)))?;
        if let Some(caller) = caller_text(report, event) {
            out.add(format_args!("           from {caller}"))?;
        }
    }
    if listed < report.events.len() {
        out.add(format_args!(
            "  ... {} more events; `--timeline 0` shows all, `--format json` gives every event and frame",
            report.events.len() - listed
        ))?;
    }

    let unplaced: Vec<&TraceModule> = report
        .modules
        .iter()
        .filter(|module| module.state != "read" || module.tool_symbols_absent > 0)
        .collect();
    let with_project: Vec<&TraceModule> = report
        .modules
        .iter()
        .filter(|module| module.project.is_some())
        .collect();
    if !unplaced.is_empty() || !with_project.is_empty() {
        out.add(format_args!("modules:"))?;
        for module in &with_project {
            let Some(project) = module.project.as_ref() else {
                continue;
            };
            out.add(format_args!(
                "  {}  project {} ({})",
                module.path,
                project.path,
                if project.used {
                    project.detail.as_deref().unwrap_or("used")
                } else {
                    project.detail.as_deref().unwrap_or("not used")
                }
            ))?;
        }
        for module in unplaced {
            out.add(format_args!(
                "  {}  {}: {}",
                module.path,
                module.state,
                module.detail.as_deref().unwrap_or("")
            ))?;
        }
    }
    for note in &report.notes {
        out.add(format_args!("note: {note}"))?;
    }
    std::io::Write::flush(&mut out.0)
}

#[cfg(test)]
mod tests {
    use super::{RunInfo, name_frames, write_text};
    use crate::commands::observe::{FunctionSource, OpenedProject};
    use damsel_observe::strace::{ParseLimits, StraceReader};
    use damsel_observe::{
        FUNCTION_NAME_BUDGET, LoadSegment, ModuleImage, ModuleLayout, NameSource, ProjectUse,
        SymbolIndex, TraceFile, TraceFileLoader, TraceReport, build_trace_report,
        frame_names_left_out_note,
    };
    use std::cell::Cell;
    use std::collections::HashMap;
    use std::rc::Rc;

    const MIB: usize = 1 << 20;

    /// A project whose functions are 16 bytes each, all with the same
    /// name; it counts what it is asked, and fails where told to.
    struct Functions {
        name: String,
        starts_asked: Rc<Cell<usize>>,
        names_asked: Rc<Cell<usize>>,
        /// Asking for a start fails from this many asked on.
        starts_fail_after: usize,
        /// Asking for a name fails from this many asked on.
        names_fail_after: usize,
        /// The project knows the functions and has no name for them.
        unnamed: bool,
    }

    impl Functions {
        fn named(name: String) -> Self {
            Self {
                name,
                starts_asked: Rc::new(Cell::new(0)),
                names_asked: Rc::new(Cell::new(0)),
                starts_fail_after: usize::MAX,
                names_fail_after: usize::MAX,
                unnamed: false,
            }
        }

        fn unnamed() -> Self {
            Self {
                unnamed: true,
                ..Self::named(String::new())
            }
        }
    }

    impl FunctionSource for Functions {
        fn start_of(&self, address: u64) -> Result<Option<u64>, String> {
            if self.starts_asked.get() >= self.starts_fail_after {
                return Err("the database is gone".to_string());
            }
            self.starts_asked.set(self.starts_asked.get() + 1);
            Ok(Some(address & !0xf))
        }

        fn name_of(&self, _start: u64) -> Result<Option<String>, String> {
            if self.names_asked.get() >= self.names_fail_after {
                return Err("the database is gone".to_string());
            }
            self.names_asked.set(self.names_asked.get() + 1);
            Ok((!self.unnamed).then(|| self.name.clone()))
        }

        fn name_len_of(&self, _start: u64) -> Result<Option<u64>, String> {
            if self.names_asked.get() >= self.names_fail_after {
                return Err("the database is gone".to_string());
            }
            Ok((!self.unnamed).then_some(self.name.len() as u64))
        }
    }

    /// `/opt/app` with `functions` functions of 16 bytes from 0x1000,
    /// each named `symbol` in its symbol table.
    struct App {
        functions: u64,
        symbol: String,
    }

    impl TraceFileLoader for App {
        fn load(&mut self, _path: &str) -> TraceFile {
            TraceFile {
                state: "read",
                detail: None,
                image: Some(ModuleImage {
                    layout: ModuleLayout {
                        segments: vec![LoadSegment {
                            address: 0x1000,
                            file_offset: 0x1000,
                            file_size: 0x1000,
                            executable: true,
                        }],
                    },
                    symbols: SymbolIndex::from_entries(
                        (0..self.functions)
                            .map(|index| (0x1000 + index * 0x10, 0x10, self.symbol.clone())),
                        [(0x1000, 0x2000)],
                    ),
                    build_id: None,
                }),
                changed_us: None,
            }
        }
    }

    /// The report of a trace of `/opt/app`: for each of its functions
    /// two calls from each of two addresses in it, one frame a call.
    fn report(functions: u64, symbol: &str) -> TraceReport {
        let mut text = String::new();
        for call in 0..functions * 4 {
            let address = 0x1000 + (call % functions) * 0x10 + 4 + (call / functions) % 2;
            text.push_str(&format!(
                "{call}.000000 getpid() = 1\n > /opt/app() [{address:#x}]\n"
            ));
        }
        let mut reader = StraceReader::new(ParseLimits::default());
        reader
            .read_thread_log(Some(1), text.as_bytes())
            .expect("log");
        let mut report = build_trace_report(
            reader.finish(),
            &mut App {
                functions,
                symbol: symbol.to_string(),
            },
        );
        report.modules[0].project = Some(ProjectUse {
            path: "/opt/app.damsel".to_string(),
            used: true,
            identity: "unverified",
            detail: None,
        });
        report
    }

    fn name(report: &mut TraceReport, project: Functions) {
        let mut opened = vec![Ok(OpenedProject::new(project))];
        let project_of = HashMap::from([("/opt/app".to_string(), (0, 0))]);
        name_frames(report, &mut opened, project_of, usize::MAX);
    }

    fn held(report: &TraceReport) -> usize {
        report
            .functions
            .iter()
            .filter_map(|function| function.name.as_ref())
            .map(String::len)
            .sum()
    }

    fn left_out(report: &TraceReport) -> usize {
        report
            .functions
            .iter()
            .filter(|function| function.name_left_out)
            .count()
    }

    /// A writer with room for `room` bytes. It keeps the size of the
    /// largest piece handed to it and how often it had to refuse.
    struct Narrow {
        room: usize,
        taken: usize,
        largest: usize,
        refused: usize,
    }

    impl Narrow {
        fn with_room(room: usize) -> Self {
            Self {
                room,
                taken: 0,
                largest: 0,
                refused: 0,
            }
        }
    }

    impl std::io::Write for Narrow {
        fn write(&mut self, piece: &[u8]) -> std::io::Result<usize> {
            self.largest = self.largest.max(piece.len());
            if self.taken + piece.len() > self.room {
                self.refused += 1;
                return Err(std::io::Error::other("no room"));
            }
            self.taken += piece.len();
            Ok(piece.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_frame_in_a_project_function_without_a_name_keeps_its_symbol_name() {
        // The file's symbols name the functions; the project knows them
        // and has no name for any: the frames keep the names they had,
        // with their source, and nothing is left out.
        let mut report = report(4, "from_symbols");
        name(&mut report, Functions::unnamed());
        let mut frames = 0;
        for frame in report
            .events
            .iter()
            .flat_map(|event| event.frames.iter())
            .filter(|frame| frame.function.is_some())
        {
            let function = &report.functions[frame.function.expect("a function") as usize];
            assert_eq!(function.name.as_deref(), Some("from_symbols"));
            assert_ne!(function.source, NameSource::Project);
            frames += 1;
        }
        assert_eq!(frames, 16);
        assert_eq!(left_out(&report), 0);
    }

    #[test]
    fn the_text_of_a_trace_is_written_as_it_is_made_and_stops_when_it_cannot_be() {
        let report = report(1_000, "f");
        let info = RunInfo {
            mode: "import",
            tool: "strace",
            tool_version: None,
            program: Vec::new(),
            syscalls: None,
            stacks: true,
            unwinder: None,
            exit_status: None,
            logs: Some("/tmp/t".to_string()),
            signalled: false,
        };
        let mut whole = Narrow::with_room(usize::MAX);
        write_text(&report, &info, 0, &mut whole).expect("text");
        assert!(whole.taken > 200_000, "{} bytes", whole.taken);
        // The lines go out in pieces: the whole is never one piece.
        assert!(whole.largest <= 16 * 1024, "{} bytes", whole.largest);

        // With room for a part: the error comes back, and no line is
        // made after it (the one more try is the buffer's own, when it
        // is dropped).
        let mut part = Narrow::with_room(50_000);
        let error = write_text(&report, &info, 0, &mut part).expect_err("no room");
        assert_eq!(error.to_string(), "no room");
        assert!(part.refused <= 2, "{} writes refused", part.refused);
    }

    #[test]
    fn the_frames_of_a_trace_ask_a_project_once_for_each_address_and_function() {
        // 400 calls from 200 addresses in 100 functions. The report came
        // with 64 names of 1 MiB kept and 36 left out; the project has
        // every function under a name as long.
        let symbol = "s".repeat(MIB);
        let mut report = report(100, &symbol);
        assert_eq!((held(&report), left_out(&report)), (64 * MIB, 36));
        let note = frame_names_left_out_note(36, FUNCTION_NAME_BUDGET);
        assert!(report.notes.contains(&note), "{:?}", report.notes);

        let project = Functions::named("p".repeat(MIB));
        let (starts_asked, names_asked) =
            (project.starts_asked.clone(), project.names_asked.clone());
        name(&mut report, project);
        // A name that does not fit is not read: 64 of the 100 are.
        assert_eq!((starts_asked.get(), names_asked.get()), (200, 64));
        // The names of the symbols went before the project's came: the
        // report holds as many names as before, each once, and every
        // frame is in a function of the project.
        assert_eq!(report.functions.len(), 100);
        assert_eq!((held(&report), left_out(&report)), (64 * MIB, 36));
        assert!(
            report
                .functions
                .iter()
                .all(|function| function.source == NameSource::Project)
        );
        let frames: Vec<_> = report
            .events
            .iter()
            .flat_map(|event| event.frames.iter())
            .collect();
        assert_eq!(frames.len(), 400);
        assert!(frames.iter().all(|frame| {
            report.function_of(frame).is_some_and(|(function, offset)| {
                function.address % 0x10 == 0 && (offset == 4 || offset == 5)
            })
        }));
        assert_eq!(
            report.notes.iter().filter(|kept| **kept == note).count(),
            1,
            "{:?}",
            report.notes
        );

        // With a short name every function is named and the note goes.
        let mut report = self::report(100, &symbol);
        name(&mut report, Functions::named("parse".to_string()));
        assert_eq!((held(&report), left_out(&report)), (500, 0));
        assert!(
            !report.notes.iter().any(|note| note.contains("left out")),
            "{:?}",
            report.notes
        );
    }

    #[test]
    fn the_projects_of_a_trace_are_asked_about_a_limited_number_of_addresses_together() {
        // Two files with a project each, and calls from one and the
        // other in turn, each from an address of its own. The limit is
        // for the trace, not for each project: with 6 answers kept (an
        // address and the start of its function are one each), three
        // addresses are asked about in all.
        let mut text = String::new();
        for call in 0..16u64 {
            let (file, address) = (
                ["/opt/app", "/opt/lib"][(call % 2) as usize],
                0x1004 + (call / 2) * 0x10,
            );
            text.push_str(&format!(
                "{call}.000000 getpid() = 1\n > {file}() [{address:#x}]\n"
            ));
        }
        let mut reader = StraceReader::new(ParseLimits::default());
        reader
            .read_thread_log(Some(1), text.as_bytes())
            .expect("log");
        let mut report = build_trace_report(
            reader.finish(),
            &mut App {
                functions: 8,
                symbol: "from_the_file".to_string(),
            },
        );
        let mut opened = Vec::new();
        let mut project_of = HashMap::new();
        let mut asked = Vec::new();
        for (at, module) in report.modules.iter_mut().enumerate() {
            module.project = Some(ProjectUse {
                path: format!("{}.damsel", module.path),
                used: true,
                identity: "unverified",
                detail: None,
            });
            let project = Functions::named("from_the_project".to_string());
            asked.push(project.starts_asked.clone());
            opened.push(Ok(OpenedProject::new(project)));
            project_of.insert(module.path.clone(), (at, at));
        }
        assert_eq!(opened.len(), 2);
        name_frames(&mut report, &mut opened, project_of, 6);
        assert_eq!(asked.iter().map(|asked| asked.get()).sum::<usize>(), 3);
        assert_eq!(
            report
                .functions
                .iter()
                .filter(|function| function.source == NameSource::Project)
                .count(),
            3
        );
        assert!(
            report.notes.iter().any(|note| note.starts_with(
                "13 stack frames were not looked up in a project: the projects of one trace are asked about 6 different addresses at most, all together"
            )),
            "{:?}",
            report.notes
        );
    }

    #[test]
    fn a_project_is_asked_about_a_limited_number_of_addresses() {
        // 8 addresses in 4 functions, and a project that may be asked
        // until it has 6 answers kept (an address and the start of its
        // function are one each): the frames at the addresses after
        // that keep the symbols of the file, and a note counts them.
        let mut report = report(4, "from_the_file");
        let project = Functions::named("from_the_project".to_string());
        let starts_asked = project.starts_asked.clone();
        let mut opened = vec![Ok(OpenedProject::new(project))];
        let project_of = HashMap::from([("/opt/app".to_string(), (0, 0))]);
        name_frames(&mut report, &mut opened, project_of, 6);
        assert_eq!(starts_asked.get(), 3);
        let sources: Vec<NameSource> = report
            .events
            .iter()
            .flat_map(|event| event.frames.iter())
            .map(|frame| report.function_of(frame).expect("a function").0.source)
            .collect();
        // Three addresses, each in two calls.
        assert_eq!(
            sources
                .iter()
                .filter(|source| **source == NameSource::Project)
                .count(),
            6
        );
        assert!(
            report.notes.iter().any(|note| note.starts_with(
                "10 stack frames were not looked up in a project: the projects of one trace are asked about 6 different addresses at most, all together"
            )),
            "{:?}",
            report.notes
        );
        assert!(
            report.modules[0]
                .project
                .as_ref()
                .is_some_and(|project| project.used)
        );
    }

    #[test]
    fn a_project_that_fails_part_way_says_what_it_named_and_what_it_did_not() {
        // The project answers for 3 addresses and then fails: the frames
        // at those addresses are in its functions, the others keep the
        // symbols of the file, and the module says both.
        let mut report = report(4, "from_the_file");
        let project = Functions {
            starts_fail_after: 3,
            ..Functions::named("from_the_project".to_string())
        };
        name(&mut report, project);
        let sources: Vec<NameSource> = report
            .events
            .iter()
            .flat_map(|event| event.frames.iter())
            .map(|frame| report.function_of(frame).expect("a function").0.source)
            .collect();
        assert_eq!(sources.len(), 16);
        assert_eq!(
            sources
                .iter()
                .filter(|source| **source == NameSource::Project)
                .count(),
            3
        );
        assert_eq!(
            sources
                .iter()
                .filter(|source| **source == NameSource::ElfSymbols)
                .count(),
            13
        );
        let project = report.modules[0].project.as_ref().expect("project");
        assert!(project.used);
        let detail = project.detail.as_deref().expect("detail");
        assert!(
            detail.starts_with(
                "the project could not be read to the end: 3 frames are in functions it gave"
            ),
            "{detail}"
        );
        assert!(detail.ends_with("the database is gone"), "{detail}");

        // A project that fails at the first question named nothing.
        let mut report = self::report(4, "from_the_file");
        let project = Functions {
            starts_fail_after: 0,
            ..Functions::named("from_the_project".to_string())
        };
        name(&mut report, project);
        let project = report.modules[0].project.as_ref().expect("project");
        assert!(!project.used);
        assert_eq!(
            project.detail.as_deref(),
            Some("the project could not be read: the database is gone")
        );
        assert!(
            report
                .functions
                .iter()
                .all(|function| function.source == NameSource::ElfSymbols)
        );

        // A project that gives the functions and fails at a name: its
        // functions stand, without the names it did not give.
        let mut report = self::report(4, "from_the_file");
        let project = Functions {
            names_fail_after: 1,
            ..Functions::named("from_the_project".to_string())
        };
        name(&mut report, project);
        assert_eq!(report.functions.len(), 4);
        assert_eq!(
            report
                .functions
                .iter()
                .filter(|function| function.name.as_deref() == Some("from_the_project"))
                .count(),
            1
        );
        assert!(
            report
                .functions
                .iter()
                .all(|function| function.source == NameSource::Project
                    && function.name.as_deref() != Some("from_the_file"))
        );
        let project = report.modules[0].project.as_ref().expect("project");
        assert!(project.used);
        assert!(
            project.detail.as_deref().is_some_and(|detail| detail
                .starts_with("the project could not be read to the end: its functions are used")),
            "{:?}",
            project.detail
        );
    }
}
