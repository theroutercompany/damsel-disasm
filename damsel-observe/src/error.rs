//! Typed errors of the collectors.

use crate::procfs::ProcfsParseError;

/// Why a process could not be observed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ObserveError {
    /// This build has no collector for the running operating system.
    #[error("observing a running process is not supported on this platform")]
    UnsupportedPlatform,
    /// No such process, or it exited while it was read.
    #[error("process {pid} does not exist or has exited")]
    ProcessNotFound { pid: u32 },
    /// The kernel refused the read (another user's process, or a
    /// restricted ptrace policy).
    #[error("no permission to read {path}")]
    PermissionDenied { pid: u32, path: String },
    /// Any other read failure.
    #[error("cannot read {path}: {message}")]
    Io { path: String, message: String },
    /// The kernel text did not have the documented shape.
    #[error(transparent)]
    Parse(#[from] ProcfsParseError),
}
