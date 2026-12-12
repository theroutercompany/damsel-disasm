//! The order of a race between a reader and a refresh, fixed by the
//! navigation index's write lock instead of left to timing.
//!
//! A second project directory whose `nav.db` is a link to the first one's
//! index is built in this process with a name display that blocks: that
//! build holds the index's write lock. A command started on the first
//! project opens its store and then waits for the index. The store is
//! taken away while it waits, and only then is the lock released, so the
//! command builds (or reads) the index of a project that no longer exists.

#![allow(dead_code)]

use damsel_project::nav;
use damsel_project::{AnalysisProjectMeta, Create, ProjectId, StoreHandle, open_store};
use std::path::Path;
use std::process::Child;
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub fn open_project(project: &Path) -> StoreHandle {
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("open"),
        name: String::new(),
        analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    open_store(&project.join("project.db"), Create::Existing, &meta).expect("open project")
}

/// Builds the index of `project` without readable names, so that a
/// command of the CLI, which wants them, finds it stale and builds it.
pub fn make_index_stale(project: &Path) {
    let store = open_project(project);
    drop(nav::rebuild(&store).expect("build an index without names"));
}

/// A build of the index in this process that holds its write lock.
pub struct IndexLock {
    release: mpsc::Sender<()>,
    thread: std::thread::JoinHandle<()>,
}

/// Starts a build of `project`'s index, through a link in `holder`, and
/// returns once it holds the write lock.
pub fn hold_index_lock(project: &Path, holder: &Path) -> IndexLock {
    std::fs::create_dir(holder).unwrap();
    std::fs::copy(project.join("project.db"), holder.join("project.db")).unwrap();
    std::os::unix::fs::symlink(project.join("nav.db"), holder.join("nav.db")).unwrap();
    let (locked_tx, locked_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let holder = holder.to_path_buf();
    let thread = std::thread::spawn(move || {
        let gate = Mutex::new(Some((locked_tx, release_rx)));
        let render = |_: &str| -> Option<String> {
            if let Some((locked, release)) = gate.lock().unwrap().take() {
                locked.send(()).unwrap();
                let _ = release.recv_timeout(Duration::from_secs(120));
            }
            None
        };
        let display = nav::NameDisplay {
            id: "hold",
            render: &render,
        };
        let store = open_project(&holder);
        drop(nav::rebuild_with(&store, &display).expect("build through the link"));
    });
    locked_rx
        .recv_timeout(Duration::from_secs(120))
        .expect("the build in this process asked for no name");
    IndexLock {
        release: release_tx,
        thread,
    }
}

impl IndexLock {
    pub fn release(self) {
        self.release.send(()).unwrap();
        self.thread.join().unwrap();
    }
}

/// Waits until `child` has the store of `project` open (SQLite's shared
/// memory file appears).
pub fn wait_until_store_is_open(project: &Path, child: &mut Child, state: &str) {
    let deadline = Instant::now() + Duration::from_secs(120);
    while !project.join("project.db-shm").exists() {
        assert!(
            child.try_wait().unwrap().is_none() && Instant::now() < deadline,
            "{state}: the command did not open the store"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Takes the project's store away, as a refresh does: deleted, or deleted
/// and left as an empty `project.db` by a failed analysis.
pub fn take_store_away(project: &Path, empty_store: bool) {
    for name in ["project.db", "project.db-wal", "project.db-shm"] {
        let _ = std::fs::remove_file(project.join(name));
    }
    if empty_store {
        std::fs::write(project.join("project.db"), b"").unwrap();
    }
}
