//! Readable names for the listing commands.
//!
//! Swift names (`_$s…`, `$s…`) go through the in-tree demangler. Itanium C++
//! names (`_Z…`, and the Mach-O form `__Z…` with one more underscore) go
//! through `llvm-cxxfilt` or `c++filt` found on `PATH`: one process per call,
//! names on stdin (written from a separate thread so a large list cannot
//! deadlock on the pipes), one name per line. Without a tool, or when the
//! tool fails, exceeds the time limit, writes more than the output bound, or
//! answers with another number of lines, the raw names are kept. A
//! demangling failure is never an error and prints nothing.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Tools tried in this order, each searched along `PATH`. When one cannot be
/// started, the next is tried.
const TOOLS: [&str; 2] = ["llvm-cxxfilt", "c++filt"];

/// Time limit for one tool run. `DAMSEL_DEMANGLE_TIMEOUT_MS` overrides it
/// with a positive number of milliseconds; any other value is ignored.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// Bound on the size of the tool's output: a fixed base plus an allowance
/// per name sent, never above the ceiling. Readable names are far shorter
/// than the allowance; a tool that writes more is treated as failed (raw
/// names), and damsel stops reading at the bound.
const OUTPUT_BASE: usize = 1 << 20; // 1 MiB
const OUTPUT_PER_NAME: usize = 4 << 10; // 4 KiB
const OUTPUT_CEILING: usize = 64 << 20; // 64 MiB

fn output_bound(names: usize) -> usize {
    OUTPUT_PER_NAME
        .saturating_mul(names)
        .saturating_add(OUTPUT_BASE)
        .min(OUTPUT_CEILING)
}

/// The readable form of each name: the demangled text when a demangler
/// reads it, else the name itself; `None` for a row without a name. Runs the
/// C++ tool at most once.
pub(crate) fn display_names(names: &[Option<&str>]) -> Vec<Option<String>> {
    let mut out: Vec<Option<String>> = Vec::with_capacity(names.len());
    // Distinct C++ names to send (in the form sent) and, for each output
    // row, the index of its name in that list.
    let mut cxx: Vec<String> = Vec::new();
    let mut cxx_index: std::collections::HashMap<&str, usize> = Default::default();
    let mut pending: Vec<(usize, usize)> = Vec::new();
    for (row, name) in names.iter().enumerate() {
        let Some(name) = name else {
            out.push(None);
            continue;
        };
        if is_swift(name) {
            out.push(Some(
                damsel_recon_catalog::swift::demangle(name)
                    .map(|demangled| demangled.display)
                    .unwrap_or_else(|| name.to_string()),
            ));
            continue;
        }
        if let Some(sent) = cxx_form(name) {
            let index = *cxx_index.entry(sent).or_insert_with(|| {
                cxx.push(sent.to_string());
                cxx.len() - 1
            });
            pending.push((row, index));
        }
        out.push(Some(name.to_string()));
    }
    if pending.is_empty() {
        return out;
    }
    let Some(demangled) = run_cxx_tool(&cxx) else {
        return out;
    };
    for (row, index) in pending {
        let text = &demangled[index];
        if !text.is_empty() && *text != cxx[index] {
            out[row] = Some(text.clone());
        }
    }
    out
}

fn is_swift(name: &str) -> bool {
    name.starts_with("_$s") || name.starts_with("$s")
}

/// The text sent to the C++ tool, or `None` when the name is not an Itanium
/// name made of printable non-space characters. The Mach-O form loses its
/// extra underscore.
fn cxx_form(name: &str) -> Option<&str> {
    let sent = if name.starts_with("__Z") {
        &name[1..]
    } else if name.starts_with("_Z") {
        name
    } else {
        return None;
    };
    sent.bytes()
        .all(|byte| byte.is_ascii_graphic())
        .then_some(sent)
}

/// The tools to try, in order: for each name in `TOOLS`, the first usable
/// executable along the absolute entries of `PATH`.
fn find_tools() -> Vec<PathBuf> {
    let Some(path) = std::env::var_os("PATH") else {
        return Vec::new();
    };
    let dirs: Vec<PathBuf> = std::env::split_paths(&path)
        // An empty or relative entry would resolve against the working
        // directory; only absolute directories are searched.
        .filter(|dir| dir.is_absolute())
        .collect();
    TOOLS
        .iter()
        .filter_map(|tool| {
            dirs.iter()
                .map(|dir| dir.join(tool))
                .find(|candidate| is_executable(candidate) && is_usable(candidate))
        })
        .collect()
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// On macOS a developer tool in `/usr/bin` can be the system stub that asks
/// to install the developer tools. Such a path is used only when a
/// developer directory is present: the Command Line Tools have the tool, or
/// `xcode-select` points somewhere. Any other path is used as found.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn macos_tool_allowed(
    resolved: &Path,
    command_line_tools_have_it: bool,
    xcode_select_link_exists: bool,
) -> bool {
    resolved.parent() != Some(Path::new("/usr/bin"))
        || command_line_tools_have_it
        || xcode_select_link_exists
}

#[cfg(target_os = "macos")]
fn is_usable(candidate: &Path) -> bool {
    let resolved = std::fs::canonicalize(candidate).unwrap_or_else(|_| candidate.to_path_buf());
    let command_line_tools_have_it = resolved.file_name().is_some_and(|name| {
        Path::new("/Library/Developer/CommandLineTools/usr/bin")
            .join(name)
            .exists()
    });
    let xcode_select_link_exists = Path::new("/var/db/xcode_select_link").exists();
    macos_tool_allowed(
        &resolved,
        command_line_tools_have_it,
        xcode_select_link_exists,
    )
}

#[cfg(not(target_os = "macos"))]
fn is_usable(_candidate: &Path) -> bool {
    true
}

fn timeout() -> Duration {
    std::env::var("DAMSEL_DEMANGLE_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|&millis| millis > 0)
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_TIMEOUT)
}

fn spawn_tool(tool: &Path) -> Option<Child> {
    let mut command = Command::new(tool);
    command
        // Keep the leading underscore: the extra Mach-O one is already gone.
        .arg("-n")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // Its own process group, so that the tool and anything it starts can be
    // ended together.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    command.spawn().ok()
}

/// One line of output per input line, or `None` on any failure.
fn run_cxx_tool(names: &[String]) -> Option<Vec<String>> {
    let deadline = Instant::now() + timeout();
    let mut child = find_tools().iter().find_map(|tool| spawn_tool(tool))?;
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        end_tool(&mut child, false);
        return None;
    };
    // A tool that stops reading closes the pipe: the write fails with EPIPE
    // and the result is discarded. That failure must never end the process
    // with SIGPIPE (see `no_sigpipe_on_tool_stdin`).
    if !no_sigpipe_on_tool_stdin(&stdin) {
        end_tool(&mut child, false);
        return None;
    }
    let mut input = names.join("\n");
    input.push('\n');
    std::thread::spawn(move || {
        block_sigpipe_in_this_thread();
        let _ = stdin.write_all(input.as_bytes());
    });
    let bound = output_bound(names.len());
    let (read_tx, read_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        // One byte past the bound tells an over-long answer apart.
        let result = stdout
            .take(bound as u64 + 1)
            .read_to_end(&mut buffer)
            .map(|_| buffer);
        let _ = read_tx.send(result);
    });

    let remaining = deadline.saturating_duration_since(Instant::now());
    let output = match read_rx.recv_timeout(remaining) {
        Ok(Ok(buffer)) if buffer.len() <= bound => Some(buffer),
        _ => None,
    };
    let status = output.as_ref().and_then(|_| {
        loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                _ => break None,
            }
        }
    });
    end_tool(&mut child, status.is_some());

    let output = output?;
    if !status?.success() {
        return None;
    }
    let text = String::from_utf8(output).ok()?;
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    (lines.len() == names.len()).then_some(lines)
}

/// Kills the tool's process group, which ends anything the tool started
/// that is still running (and the tool itself unless `reaped`), then reaps
/// the tool. After the tool was reaped, its group id cannot name another
/// group while any of its members lives; with none left the kill finds
/// nothing.
fn end_tool(child: &mut Child, reaped: bool) {
    #[cfg(unix)]
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        // SAFETY: plain kill(2) on the group this function's caller created.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    if !reaped {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Keeps a failed write to the tool's stdin from raising SIGPIPE, without
/// changing the process-wide action: the binary keeps the default action
/// (end the process) so that a closed stdout ends it quietly.
///
/// On Apple platforms the kernel posts that SIGPIPE to the process, so any
/// thread with it unblocked would take it; the pipe itself is marked instead
/// (`F_SETNOSIGPIPE`), and a write to it returns EPIPE and raises nothing.
/// `false` when the mark cannot be set (the tool run then counts as failed).
/// Elsewhere SIGPIPE goes to the writing thread, which blocks it
/// (`block_sigpipe_in_this_thread`).
#[cfg(target_vendor = "apple")]
fn no_sigpipe_on_tool_stdin(stdin: &std::process::ChildStdin) -> bool {
    use std::os::fd::AsRawFd;
    /// `F_SETNOSIGPIPE` from `<sys/fcntl.h>`; not in the `libc` crate for
    /// Apple targets.
    const F_SETNOSIGPIPE: libc::c_int = 73;
    // SAFETY: fcntl on a descriptor owned by `stdin`, which outlives the call.
    unsafe { libc::fcntl(stdin.as_raw_fd(), F_SETNOSIGPIPE, 1) != -1 }
}

#[cfg(not(target_vendor = "apple"))]
fn no_sigpipe_on_tool_stdin(_stdin: &std::process::ChildStdin) -> bool {
    true
}

/// Blocks SIGPIPE for the calling thread, where a failed write raises it on
/// Linux. Not needed on Apple platforms (see `no_sigpipe_on_tool_stdin`).
fn block_sigpipe_in_this_thread() {
    #[cfg(all(unix, not(target_vendor = "apple")))]
    // SAFETY: the set is initialised by sigemptyset before use, and
    // pthread_sigmask changes only this thread's mask.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGPIPE);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cxx_form_strips_the_macho_underscore_and_rejects_unprintable_names() {
        assert_eq!(cxx_form("__Z3fooi"), Some("_Z3fooi"));
        assert_eq!(cxx_form("_Z3fooi"), Some("_Z3fooi"));
        assert_eq!(cxx_form("_main"), None);
        assert_eq!(cxx_form("_Z3foo i"), None);
        assert_eq!(cxx_form("_Z3foo\ti"), None);
        assert_eq!(cxx_form("_Z1x\n_Z3barv"), None);
        assert_eq!(cxx_form("_Z3fooé"), None);
    }

    #[test]
    fn output_bound_grows_per_name_up_to_the_ceiling() {
        assert_eq!(output_bound(0), OUTPUT_BASE);
        assert_eq!(output_bound(1), OUTPUT_BASE + OUTPUT_PER_NAME);
        assert_eq!(output_bound(1_000), OUTPUT_BASE + 1_000 * OUTPUT_PER_NAME);
        assert_eq!(output_bound(1_000_000), OUTPUT_CEILING);
        assert_eq!(output_bound(usize::MAX), OUTPUT_CEILING);
    }

    #[test]
    fn macos_stub_paths_need_a_developer_directory() {
        let stub = Path::new("/usr/bin/c++filt");
        assert!(!macos_tool_allowed(stub, false, false));
        assert!(macos_tool_allowed(stub, true, false));
        assert!(macos_tool_allowed(stub, false, true));
        for path in [
            "/Library/Developer/CommandLineTools/usr/bin/c++filt",
            "/opt/homebrew/opt/llvm/bin/llvm-cxxfilt",
            "/usr/local/bin/c++filt",
            "/usr/bin/x/c++filt",
        ] {
            assert!(macos_tool_allowed(Path::new(path), false, false), "{path}");
        }
    }

    #[test]
    fn names_without_a_demangler_stay_as_they_are() {
        let names = [
            Some("_main"),
            None,
            Some("_$s17DamselSwiftSample9publicAddyS2iF"),
        ];
        let shown = display_names(&names);
        assert_eq!(shown[0].as_deref(), Some("_main"));
        assert_eq!(shown[1], None);
        assert_eq!(shown[2].as_deref(), Some("DamselSwiftSample.publicAdd"));
    }
}
