//! Readable names for the listing commands.
//!
//! Swift names (`_$s…`, `$s…`) go through the in-tree demangler. Itanium C++
//! names (`_Z…`, and the Mach-O form `__Z…` with one more underscore) go
//! through `llvm-cxxfilt` or `c++filt` found on `PATH`: one process per call,
//! names on stdin (written from a separate thread so a large list cannot
//! deadlock on the pipes), one name per line. Without a tool, or when the
//! tool fails, exceeds the time limit, or answers with another number of
//! lines, the raw names are kept. A demangling failure is never an error and
//! prints nothing.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Tools tried in this order, each searched along `PATH`.
const TOOLS: [&str; 2] = ["llvm-cxxfilt", "c++filt"];

/// Time limit for one tool run. `DAMSEL_DEMANGLE_TIMEOUT_MS` overrides it
/// with a positive number of milliseconds; any other value is ignored.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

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

fn find_tool() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let dirs: Vec<PathBuf> = std::env::split_paths(&path)
        // An empty or relative entry would resolve against the working
        // directory; only absolute directories are searched.
        .filter(|dir| dir.is_absolute())
        .collect();
    TOOLS.iter().find_map(|tool| {
        dirs.iter()
            .map(|dir| dir.join(tool))
            .find(|candidate| is_executable(candidate))
    })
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

fn timeout() -> Duration {
    std::env::var("DAMSEL_DEMANGLE_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|&millis| millis > 0)
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_TIMEOUT)
}

/// One line of output per input line, or `None` on any failure.
fn run_cxx_tool(names: &[String]) -> Option<Vec<String>> {
    let tool = find_tool()?;
    let _sigpipe = SigpipeIgnored::new();
    let deadline = Instant::now() + timeout();
    let mut child = Command::new(&tool)
        // Keep the leading underscore: the extra Mach-O one is already gone.
        .arg("-n")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let (Some(mut stdin), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let mut input = names.join("\n");
    input.push('\n');
    let (written_tx, written_rx) = mpsc::channel();
    std::thread::spawn(move || {
        // A tool that exits early closes the pipe: the write fails with
        // EPIPE (SIGPIPE is ignored meanwhile) and the result is discarded.
        let _ = stdin.write_all(input.as_bytes());
        drop(stdin);
        let _ = written_tx.send(());
    });
    let (read_tx, read_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let result = stdout.read_to_end(&mut buffer).map(|_| buffer);
        let _ = read_tx.send(result);
    });

    let remaining = |deadline: Instant| deadline.saturating_duration_since(Instant::now());
    let output = match read_rx.recv_timeout(remaining(deadline)) {
        Ok(Ok(buffer)) => Some(buffer),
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
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    // The writer ends once the tool has read everything or is gone; wait for
    // it briefly so SIGPIPE is restored only after the last write.
    let _ = written_rx.recv_timeout(Duration::from_secs(1));

    let output = output?;
    if !status?.success() {
        return None;
    }
    let text = String::from_utf8(output).ok()?;
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    (lines.len() == names.len()).then_some(lines)
}

/// Ignores SIGPIPE while the tool runs and restores the previous action on
/// drop. The binary sets the default action (end the process) so that a
/// closed stdout ends it quietly; a tool that closes its stdin early must not.
struct SigpipeIgnored {
    #[cfg(unix)]
    previous: usize,
}

#[cfg(unix)]
mod sigpipe {
    pub(super) const SIGPIPE: std::ffi::c_int = 13; // Linux and macOS
    pub(super) const SIG_IGN: usize = 1;
    pub(super) const SIG_ERR: usize = usize::MAX;
    unsafe extern "C" {
        pub(super) fn signal(signum: std::ffi::c_int, handler: usize) -> usize;
    }
}

impl SigpipeIgnored {
    fn new() -> Self {
        #[cfg(unix)]
        {
            // SAFETY: SIG_IGN installs no handler code; the previous action
            // is restored on drop.
            let previous = unsafe { sigpipe::signal(sigpipe::SIGPIPE, sigpipe::SIG_IGN) };
            Self { previous }
        }
        #[cfg(not(unix))]
        {
            Self {}
        }
    }
}

impl Drop for SigpipeIgnored {
    fn drop(&mut self) {
        #[cfg(unix)]
        if self.previous != sigpipe::SIG_ERR {
            // SAFETY: restores the action that `new` replaced.
            unsafe {
                sigpipe::signal(sigpipe::SIGPIPE, self.previous);
            }
        }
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
