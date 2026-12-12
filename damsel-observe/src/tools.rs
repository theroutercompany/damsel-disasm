//! What a machine allows for observation: the tracing tools on `PATH`
//! and the kernel settings that limit an unprivileged user.
//!
//! Nothing here changes a setting. The only programs run are the tools
//! themselves, each with its version flag.

use serde::{Serialize, Serializer};
use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

/// Whether a tool can be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolState {
    /// On `PATH`, and it printed its version.
    Found,
    /// Not on `PATH`.
    Missing,
    /// On `PATH`, but it did not print a version: it failed to start,
    /// did not answer in time, or is a stand-in that asks for a package.
    Unusable,
}

/// One tracing tool on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolReport {
    pub name: &'static str,
    /// What the observation features use the tool for.
    pub purpose: &'static str,
    pub state: ToolState,
    /// The file that was run.
    pub path: Option<String>,
    pub version: Option<String>,
    /// For an unusable tool: the first line it printed, or why it did
    /// not run.
    pub detail: Option<String>,
    pub install_hint: &'static str,
}

/// Where the version stands in the text a tool prints.
#[derive(Clone, Copy)]
enum VersionLine {
    /// On the line that starts with this text: the word right after it.
    After(&'static str),
    /// On the line that starts with this text: its last word.
    LastWordAfter(&'static str),
    /// The first line is the version and nothing else.
    Alone,
}

struct Tool {
    name: &'static str,
    purpose: &'static str,
    version_flag: &'static str,
    version_line: VersionLine,
    install_hint: &'static str,
}

/// The tools of the survey behind ADR-0004, in the order the features
/// that use them are planned.
const TOOLS: &[Tool] = &[
    Tool {
        name: "strace",
        purpose: "system calls of a program, with decoded arguments",
        version_flag: "-V",
        version_line: VersionLine::After("strace -- version "),
        install_hint: "install the `strace` package (apt, dnf, pacman)",
    },
    Tool {
        name: "perf",
        purpose: "CPU samples, scheduler events and page faults",
        version_flag: "--version",
        version_line: VersionLine::After("perf version "),
        install_hint: "install `linux-perf` (Debian), `linux-tools-generic` or `linux-tools-$(uname -r)` (Ubuntu), `perf` (Fedora, Arch)",
    },
    Tool {
        name: "bpftrace",
        purpose: "kernel-side tracing of system calls and events at low overhead (root)",
        version_flag: "--version",
        version_line: VersionLine::After("bpftrace v"),
        install_hint: "install the `bpftrace` package (apt, dnf, pacman)",
    },
    Tool {
        name: "gdb",
        purpose: "stop a process at an event and read its memory and registers",
        version_flag: "--version",
        version_line: VersionLine::LastWordAfter("GNU gdb "),
        install_hint: "install the `gdb` package (apt, dnf, pacman)",
    },
    Tool {
        name: "lldb",
        purpose: "debugger, an alternative to gdb",
        version_flag: "--version",
        version_line: VersionLine::After("lldb version "),
        install_hint: "install the `lldb` package (apt, dnf, pacman)",
    },
    Tool {
        name: "frida",
        purpose: "hooks inside a running process",
        version_flag: "--version",
        version_line: VersionLine::Alone,
        install_hint: "install with `pip install frida-tools`",
    },
    Tool {
        name: "valgrind",
        purpose: "exact call graph and instruction counts of a program run under it",
        version_flag: "--version",
        version_line: VersionLine::After("valgrind-"),
        install_hint: "install the `valgrind` package (apt, dnf, pacman)",
    },
    Tool {
        name: "rr",
        purpose: "record a run and replay it, forwards and backwards",
        version_flag: "--version",
        version_line: VersionLine::After("rr version "),
        install_hint: "install the `rr` package (apt, dnf) or a release from rr-project.org; it needs hardware performance counters, which most virtual machines do not pass through",
    },
    Tool {
        name: "uftrace",
        purpose: "function calls of a program, with arguments and durations",
        version_flag: "--version",
        version_line: VersionLine::After("uftrace v"),
        install_hint: "install the `uftrace` package (apt, dnf, pacman)",
    },
];

/// Names of the tools `check_tools` looks for, in report order.
pub fn tool_names() -> impl Iterator<Item = &'static str> {
    TOOLS.iter().map(|tool| tool.name)
}

/// `word` when it looks like a version: it starts with a digit and
/// holds nothing but letters, digits and the marks versions are
/// written with.
fn version_word(word: &str) -> Option<String> {
    let word = word.trim_end_matches(['.', ',', ';', ')']);
    let plausible = word.starts_with(|first: char| first.is_ascii_digit())
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | '~' | '_'));
    plausible.then(|| word.to_string())
}

fn version_in(line: VersionLine, output: &str) -> Option<String> {
    let after = |prefix: &str| {
        output
            .lines()
            .find_map(|line| line.trim_start().strip_prefix(prefix))
    };
    match line {
        VersionLine::After(prefix) => version_word(after(prefix)?.split_whitespace().next()?),
        VersionLine::LastWordAfter(prefix) => {
            version_word(after(prefix)?.split_whitespace().next_back()?)
        }
        VersionLine::Alone => {
            let mut words = output.lines().next()?.split_whitespace();
            match (words.next(), words.next()) {
                (Some(word), None) if word.contains('.') => version_word(word),
                _ => None,
            }
        }
    }
}

/// The version in the text `tool` prints for its version flag, or
/// `None` when the text is not that tool's version line.
///
/// Each tool has one known form of that line. Any other text gives no
/// version, whatever numbers it holds: a stand-in that tells the user
/// to install a package must not pass for the tool.
pub fn parse_tool_version(tool: &str, output: &str) -> Option<String> {
    let tool = TOOLS.iter().find(|known| known.name == tool)?;
    version_in(tool.version_line, output)
}

/// How long all tools together get to print their versions.
const ANSWER_TIME: Duration = Duration::from_secs(5);

/// Most output kept of one tool. A version is a line.
const OUTPUT_LIMIT: u64 = 64 * 1024;

/// The file in a directory of `search_path` that running `name` would
/// start. An empty entry is skipped: it would mean the current
/// directory.
fn find_on_path(search_path: &OsStr, name: &str) -> Option<PathBuf> {
    std::env::split_paths(search_path)
        .filter(|directory| !directory.as_os_str().is_empty())
        .map(|directory| directory.join(name))
        .find(|candidate| is_program(candidate))
}

fn is_program(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

/// A tool that was started, and the two threads that collect what it
/// prints. The output comes over channels so that waiting for it can
/// end: a tool can leave a child behind that keeps the pipe open.
struct Started {
    child: Child,
    stdout: Receiver<Vec<u8>>,
    stderr: Receiver<Vec<u8>>,
}

/// Sends what `pipe` yields, piece by piece, up to the output limit.
fn collect(pipe: Option<impl Read + Send + 'static>) -> Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    if let Some(pipe) = pipe {
        std::thread::spawn(move || {
            let mut pipe = pipe.take(OUTPUT_LIMIT);
            let mut piece = [0u8; 4096];
            while let Ok(length @ 1..) = pipe.read(&mut piece) {
                if sender.send(piece[..length].to_vec()).is_err() {
                    break;
                }
            }
        });
    }
    receiver
}

fn start(path: &Path, flag: &str) -> std::io::Result<Started> {
    let mut child = Command::new(path)
        .arg(flag)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    Ok(Started {
        stdout: collect(child.stdout.take()),
        stderr: collect(child.stderr.take()),
        child,
    })
}

/// What the tool printed, or why there is nothing.
fn answer(mut started: Started, deadline: Instant) -> Result<(String, String), String> {
    loop {
        match started.child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            Ok(None) => {
                let _ = started.child.kill();
                let _ = started.child.wait();
                return Err("did not answer in time".to_string());
            }
            Err(error) => return Err(format!("could not be waited for: {error}")),
        }
    }
    // The tool has ended: what it printed is in the pipe already. A
    // child it left behind can hold the pipe open, so the wait for the
    // end of the output is short.
    let text = |receiver: Receiver<Vec<u8>>| {
        let until = Instant::now() + Duration::from_millis(200);
        let mut bytes = Vec::new();
        while let Ok(piece) = receiver.recv_timeout(until.saturating_duration_since(Instant::now()))
        {
            bytes.extend_from_slice(&piece);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    };
    Ok((text(started.stdout), text(started.stderr)))
}

fn first_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(line.chars().take(200).collect())
}

/// Look for every tool in the directories of `search_path` (the value
/// of `PATH`) and ask each one found for its version.
///
/// A tool counts as found only when it prints its version line. All
/// tools are started at once and together get a few seconds.
pub fn check_tools(search_path: Option<&OsStr>) -> Vec<ToolReport> {
    check_tools_within(search_path, ANSWER_TIME)
}

/// The report of one tool of the list, found the way [`check_tools`]
/// finds it; `None` for a name that is not on the list.
pub fn check_tool(name: &str, search_path: Option<&OsStr>) -> Option<ToolReport> {
    let tool = TOOLS.iter().find(|tool| tool.name == name)?;
    check_within(std::slice::from_ref(tool), search_path, ANSWER_TIME)
        .into_iter()
        .next()
}

fn check_tools_within(search_path: Option<&OsStr>, answer_time: Duration) -> Vec<ToolReport> {
    check_within(TOOLS, search_path, answer_time)
}

fn check_within(
    tools: &[Tool],
    search_path: Option<&OsStr>,
    answer_time: Duration,
) -> Vec<ToolReport> {
    let started: Vec<_> = tools
        .iter()
        .map(|tool| {
            let path = search_path.and_then(|search_path| find_on_path(search_path, tool.name));
            let run = path
                .as_deref()
                .map(|path| start(path, tool.version_flag).map_err(|error| error.to_string()));
            (tool, path, run)
        })
        .collect();
    let deadline = Instant::now() + answer_time;
    started
        .into_iter()
        .map(|(tool, path, run)| {
            let (state, version, detail) = match run {
                None => (ToolState::Missing, None, None),
                Some(run) => match run.and_then(|started| answer(started, deadline)) {
                    Ok((stdout, stderr)) => {
                        match version_in(tool.version_line, &stdout)
                            .or_else(|| version_in(tool.version_line, &stderr))
                        {
                            Some(version) => (ToolState::Found, Some(version), None),
                            None => (
                                ToolState::Unusable,
                                None,
                                first_line(&stdout)
                                    .or_else(|| first_line(&stderr))
                                    .or_else(|| Some("printed nothing".to_string())),
                            ),
                        }
                    }
                    Err(reason) => (ToolState::Unusable, None, Some(reason)),
                },
            };
            ToolReport {
                name: tool.name,
                purpose: tool.purpose,
                state,
                path: path.map(|path| path.to_string_lossy().into_owned()),
                version,
                detail,
                install_hint: tool.install_hint,
            }
        })
        .collect()
}

fn optional_hex<S: Serializer>(value: &Option<u64>, serializer: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(value) => serializer.collect_str(&format_args!("{value:#x}")),
        None => serializer.serialize_none(),
    }
}

/// The kernel settings and the rights of this process that decide what
/// it may observe. `None` is a value that could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct KernelSettings {
    /// `kernel.perf_event_paranoid`.
    pub perf_event_paranoid: Option<i64>,
    /// `kernel.yama.ptrace_scope`; `None` on a kernel without Yama.
    pub ptrace_scope: Option<u32>,
    pub effective_uid: Option<u32>,
    /// Effective capability set as a bit mask.
    #[serde(serialize_with = "optional_hex")]
    pub capabilities: Option<u64>,
    /// Whether this process runs in the user namespace the system
    /// booted with. In any other user namespace (a rootless container,
    /// `unshare -r`) the capability set holds for the processes of that
    /// namespace only, and not for performance events.
    pub initial_user_namespace: Option<bool>,
}

/// The inode number the kernel gives the user namespace the system
/// booted with (`PROC_USER_INIT_INO`).
#[cfg(target_os = "linux")]
const INITIAL_USER_NAMESPACE_INODE: u64 = 0xEFFF_FFFD;

#[cfg(target_os = "linux")]
fn initial_user_namespace() -> Option<bool> {
    use std::os::unix::fs::MetadataExt;
    match std::fs::metadata("/proc/self/ns/user") {
        Ok(namespace) => Some(namespace.ino() == INITIAL_USER_NAMESPACE_INODE),
        // A kernel built without user namespaces has only the one.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::path::Path::new("/proc/self/status")
                .exists()
                .then_some(true)
        }
        Err(_) => None,
    }
}

#[cfg(not(target_os = "linux"))]
fn initial_user_namespace() -> Option<bool> {
    None
}

impl KernelSettings {
    /// The settings of the running system. Every field is `None` where
    /// there is no Linux process file system.
    pub fn read() -> Self {
        let text = |path: &str| std::fs::read_to_string(path).ok();
        Self {
            initial_user_namespace: initial_user_namespace(),
            ..Self::parse(
                text("/proc/sys/kernel/perf_event_paranoid").as_deref(),
                text("/proc/sys/kernel/yama/ptrace_scope").as_deref(),
                text("/proc/self/status").as_deref(),
            )
        }
    }

    /// The settings from the text of `/proc/sys/kernel/perf_event_paranoid`,
    /// `/proc/sys/kernel/yama/ptrace_scope` and `/proc/self/status`.
    /// `None` for a file that is not there. The user namespace is not
    /// in any of the three: [`KernelSettings::read`] fills it in.
    pub fn parse(
        perf_event_paranoid: Option<&str>,
        ptrace_scope: Option<&str>,
        status: Option<&str>,
    ) -> Self {
        let field = |name: &str| {
            status?
                .lines()
                .find_map(|line| line.strip_prefix(name))
                .map(str::trim)
        };
        Self {
            perf_event_paranoid: perf_event_paranoid.and_then(|text| text.trim().parse().ok()),
            ptrace_scope: ptrace_scope.and_then(|text| text.trim().parse().ok()),
            // Real, effective, saved and file system user id.
            effective_uid: field("Uid:")
                .and_then(|ids| ids.split_whitespace().nth(1)?.parse().ok()),
            capabilities: field("CapEff:").and_then(|set| u64::from_str_radix(set, 16).ok()),
            initial_user_namespace: None,
        }
    }
}

/// The two tiers of ADR-0004.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Unprivileged,
    /// Root, or the `CAP_SYS_PTRACE` and `CAP_PERFMON` capabilities.
    Privileged,
}

/// One thing the observation features do, and whether this process may.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ability {
    pub id: &'static str,
    pub what: &'static str,
    pub allowed: bool,
    /// The setting or right the answer rests on.
    pub reason: String,
    /// For a refused ability: the command that allows it, when there is
    /// one.
    pub unlock: Option<String>,
}

/// What this process may observe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Access {
    pub tier: Tier,
    pub abilities: Vec<Ability>,
    /// How to reach the privileged tier; `None` when already there.
    pub next_tier: Option<String>,
}

/// Bit numbers of `linux/capability.h`.
const CAP_SYS_PTRACE: u64 = 1 << 19;
const CAP_SYS_ADMIN: u64 = 1 << 21;
const CAP_PERFMON: u64 = 1 << 38;

const AS_ROOT: &str = "run the command as root (`sudo damsel observe ...`)";
const OUTSIDE_NAMESPACE: &str =
    "run the command as root outside this user namespace (on the host: `sudo damsel observe ...`)";
const LOWER_YAMA: &str = "`sudo sysctl kernel.yama.ptrace_scope=0`, or run the command as root";
const LOWER_PERF: &str = "`sudo sysctl kernel.perf_event_paranoid=2`, or run the command as root";
// A setting of the machine is changed from the initial user namespace.
const LOWER_YAMA_OUTSIDE: &str = "outside this user namespace (on the host): `sudo sysctl kernel.yama.ptrace_scope=0`, or run the command as root there";
const LOWER_PERF_OUTSIDE: &str = "outside this user namespace (on the host): `sudo sysctl kernel.perf_event_paranoid=2`, or run the command as root there";

fn ability(
    id: &'static str,
    what: &'static str,
    allowed: bool,
    reason: impl Into<String>,
    unlock: Option<&str>,
) -> Ability {
    Ability {
        id,
        what,
        allowed,
        reason: reason.into(),
        unlock: if allowed {
            None
        } else {
            unlock.map(str::to_string)
        },
    }
}

/// What `settings` allow.
///
/// The rules are the kernel's:
///
/// - The memory map and the thread list of a process are readable by
///   its user, and by anyone with `CAP_SYS_PTRACE`.
/// - The position of a thread (`/proc/<pid>/task/<tid>/syscall`) and
///   attaching a tracer both need the permission to attach. Yama's
///   `ptrace_scope` narrows it: at 0 the user of a process may; at 1
///   only an ancestor, a process the target named with
///   `PR_SET_PTRACER`, or a holder of `CAP_SYS_PTRACE`; at 2 only a
///   holder of `CAP_SYS_PTRACE`; at 3 nobody. A program that asks to be
///   traced by its parent is refused at 2 without the capability and
///   at 3 always.
/// - Performance events: `CAP_PERFMON` (or `CAP_SYS_ADMIN`) lifts every
///   limit. Without it a user may sample their own processes in user
///   space while `perf_event_paranoid` is at most 2; Debian and Ubuntu
///   add higher values that refuse every use.
///
/// - A capability set holds in the user namespace of the process. In
///   the namespace the system booted with, that is the whole machine.
///   In any other (`unshare -r`, a rootless container) `CAP_SYS_PTRACE`
///   holds for the processes of that namespace only, and the kernel
///   does not take `CAP_PERFMON` or `CAP_SYS_ADMIN` from it for
///   performance events at all.
///
/// The privileged tier is `CAP_SYS_PTRACE` together with `CAP_PERFMON`
/// or `CAP_SYS_ADMIN`, in the initial user namespace. Where the
/// capability set could not be read, user id 0 stands for both there.
/// Where the namespace could not be told, it is taken for the initial
/// one.
pub fn access(settings: &KernelSettings) -> Access {
    let in_namespace = settings.initial_user_namespace == Some(false);
    let (may_trace, has_perf) = match settings.capabilities {
        Some(set) => (
            set & CAP_SYS_PTRACE != 0,
            set & (CAP_PERFMON | CAP_SYS_ADMIN) != 0,
        ),
        None => {
            // User id 0 of a namespace is any user of the machine.
            let root = settings.effective_uid == Some(0) && !in_namespace;
            (root, root)
        }
    };
    let may_sample = has_perf && !in_namespace;
    let privileged = may_trace && may_sample;
    let (lower_yama, lower_perf, way_up) = if in_namespace {
        (LOWER_YAMA_OUTSIDE, LOWER_PERF_OUTSIDE, OUTSIDE_NAMESPACE)
    } else {
        (LOWER_YAMA, LOWER_PERF, AS_ROOT)
    };
    let has_ptrace = if in_namespace {
        "this process has CAP_SYS_PTRACE in this user namespace: it holds for the processes of this user namespace, not for the rest of the machine"
    } else {
        "this process has CAP_SYS_PTRACE"
    };
    let scope = settings.ptrace_scope;
    let scope_text = match scope {
        Some(scope) => format!("kernel.yama.ptrace_scope is {scope}"),
        None => "this kernel has no Yama restriction".to_string(),
    };

    // Attach permission for a process that is already running.
    let (attach, attach_reason, attach_unlock) = match scope {
        None | Some(0) => (
            true,
            format!("{scope_text}: a user may inspect their own processes"),
            None,
        ),
        Some(1 | 2) if may_trace => (true, has_ptrace.to_string(), None),
        Some(1) => (
            false,
            format!(
                "{scope_text}: only an ancestor of a process, or a process it names, may inspect it"
            ),
            Some(lower_yama),
        ),
        Some(2) => (
            false,
            format!("{scope_text}: only a process with CAP_SYS_PTRACE may inspect another"),
            Some(lower_yama),
        ),
        Some(_) => (
            false,
            format!("{scope_text}: no process may inspect another until the next boot"),
            None,
        ),
    };
    let (start, start_reason, start_unlock) = match scope {
        None | Some(0 | 1) => (
            true,
            format!("{scope_text}: a program may be traced by the process that starts it"),
            None,
        ),
        Some(2) if may_trace => (true, has_ptrace.to_string(), None),
        Some(2) => (
            false,
            format!(
                "{scope_text}: only a process with CAP_SYS_PTRACE may trace, its own children included"
            ),
            Some(lower_yama),
        ),
        Some(_) => (
            false,
            format!("{scope_text}: no process may be traced until the next boot"),
            None,
        ),
    };
    let (samples, samples_reason, samples_unlock) = match settings.perf_event_paranoid {
        _ if may_sample => (
            true,
            "this process has CAP_PERFMON or CAP_SYS_ADMIN".to_string(),
            None,
        ),
        Some(level) if level <= 2 => (
            true,
            format!(
                "kernel.perf_event_paranoid is {level}: a user may sample their own processes in user space"
            ),
            None,
        ),
        Some(level) => (
            false,
            format!(
                "kernel.perf_event_paranoid is {level}: performance events are refused to users"
            ),
            Some(lower_perf),
        ),
        None => (
            false,
            "kernel.perf_event_paranoid cannot be read: the kernel may have no performance events"
                .to_string(),
            None,
        ),
    };

    Access {
        tier: if privileged {
            Tier::Privileged
        } else {
            Tier::Unprivileged
        },
        abilities: vec![
            ability(
                "process_state",
                "memory map and thread list of a running process",
                true,
                match (may_trace, in_namespace) {
                    (true, false) => "any process: this process has CAP_SYS_PTRACE",
                    (true, true) => {
                        "processes of this user namespace: the capabilities of this process hold inside it, not for the rest of the machine"
                    }
                    (false, _) => "processes of the same user",
                },
                None,
            ),
            ability(
                "thread_positions",
                "where each waiting thread is: system call and program counter",
                attach,
                attach_reason.clone(),
                attach_unlock,
            ),
            ability(
                "trace_started_program",
                "trace the system calls of a program that damsel starts",
                start,
                start_reason,
                start_unlock,
            ),
            ability(
                "attach_running",
                "attach a tracer or a debugger to a process that is already running",
                attach,
                attach_reason,
                attach_unlock,
            ),
            ability(
                "cpu_samples",
                "sample where a process spends its CPU time",
                samples,
                samples_reason,
                samples_unlock,
            ),
            ability(
                "kernel_events",
                "full system call stream at low overhead, scheduler events and page faults",
                privileged,
                if privileged {
                    "this process has CAP_SYS_PTRACE and one of CAP_PERFMON, CAP_SYS_ADMIN"
                } else if in_namespace {
                    "needs root, or the CAP_SYS_PTRACE and CAP_PERFMON capabilities, in the initial user namespace: the kernel does not take them from this user namespace"
                } else {
                    "needs root, or the CAP_SYS_PTRACE and CAP_PERFMON capabilities"
                },
                Some(way_up),
            ),
        ],
        next_tier: (!privileged).then(|| way_up.to_string()),
    }
}

#[cfg(all(test, unix))]
mod tests {
    //! Stand-in tools: shell scripts in a temporary directory.

    use super::{ToolState, check_tools_within};
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    fn stand_in(directory: &std::path::Path, name: &str, script: &str) {
        let path = directory.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("mode");
    }

    #[test]
    fn a_tool_that_does_not_answer_is_unusable_and_does_not_hold_up_the_rest() {
        let directory = tempfile::tempdir().expect("temporary directory");
        // Does not end in time, and never prints.
        stand_in(directory.path(), "gdb", "exec sleep 30");
        // Ends at once, and leaves a child behind that holds its output
        // open for longer than the check waits.
        stand_in(directory.path(), "rr", "echo 'rr version 5.7.0'\nsleep 5 &");
        stand_in(directory.path(), "strace", "echo 'strace -- version 6.8'");
        // Prints its version where errors go.
        stand_in(directory.path(), "valgrind", "echo 'valgrind-3.22.0' >&2");
        stand_in(directory.path(), "uftrace", "exit 3");

        let before = Instant::now();
        let tools = check_tools_within(
            Some(directory.path().as_os_str()),
            Duration::from_millis(1500),
        );
        let tool = |name: &str| tools.iter().find(|tool| tool.name == name).expect("listed");

        assert_eq!(tool("gdb").state, ToolState::Unusable);
        assert_eq!(
            tool("gdb").detail.as_deref(),
            Some("did not answer in time")
        );
        assert_eq!(tool("strace").state, ToolState::Found);
        assert_eq!(tool("strace").version.as_deref(), Some("6.8"));
        assert_eq!(tool("valgrind").version.as_deref(), Some("3.22.0"));
        assert_eq!(tool("uftrace").state, ToolState::Unusable);
        assert_eq!(tool("uftrace").detail.as_deref(), Some("printed nothing"));
        // What a tool printed counts although its pipe never closed.
        assert_eq!(tool("rr").state, ToolState::Found);
        assert_eq!(tool("rr").version.as_deref(), Some("5.7.0"));
        assert_eq!(tool("lldb").state, ToolState::Missing);
        assert!(
            before.elapsed() < Duration::from_secs(4),
            "{:?}",
            before.elapsed()
        );
    }
}
