//! Shared by the CLI tests of `observe`.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A new directory, by its real path (the kernel reports mapped files,
/// and strace files, by real path). It is removed with everything in it
/// when the value is dropped, so a test leaves nothing in the temporary
/// directory (a failed test keeps its directory, to be looked at, with
/// `DAMSEL_KEEP_TEST_DIRS` set).
pub struct WorkDir(PathBuf);

impl std::ops::Deref for WorkDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for WorkDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<std::ffi::OsStr> for WorkDir {
    fn as_ref(&self) -> &std::ffi::OsStr {
        self.0.as_os_str()
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        if std::env::var_os("DAMSEL_KEEP_TEST_DIRS").is_some() || std::thread::panicking() {
            return;
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A new directory named `prefix`, `name`, the process and a counter.
pub fn work_dir(prefix: &str, name: &str) -> WorkDir {
    use std::os::unix::fs::PermissionsExt;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "{prefix}-{name}-{}-{nanos}-{}",
        std::process::id(),
        DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create work dir");
    // Whatever the umask: a project is taken only from a directory no
    // one else can write.
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    WorkDir(dir.canonicalize().expect("real path of the work dir"))
}

/// Whether `value` of the variable `CI` says this is a CI run: only a
/// value that is not empty and not `false` or `0` does.
pub fn ci_value_is_ci(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| !(value.is_empty() || value == "false" || value == "0"))
}

/// This run is a CI run.
pub fn in_ci() -> bool {
    ci_value_is_ci(std::env::var_os("CI").as_deref())
}
