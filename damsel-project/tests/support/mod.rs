//! Shared helpers for the annotation tests: a small project and a counter
//! of the work SQLite does, so cost is checked without a clock.

#![allow(dead_code)]

use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, Confidence, Create,
    FactKind, FactProvenance, ObjectId, ProjectId, SourceRecord, StoreHandle, TypedStore,
    open_store,
};
use rusqlite::ffi;
use std::cell::Cell;
use std::os::raw::{c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::Once;

thread_local! {
    static STEPS: Cell<u64> = const { Cell::new(0) };
}

unsafe extern "C" fn tick(_: *mut c_void) -> c_int {
    STEPS.with(|steps| steps.set(steps.get() + 1));
    0
}

unsafe extern "C" fn on_open(
    db: *mut ffi::sqlite3,
    _error: *mut *mut c_char,
    _api: *const ffi::sqlite3_api_routines,
) -> c_int {
    // Called for every connection opened after `install`: SQLite calls
    // `tick` once per virtual machine instruction on the running thread.
    // SAFETY: SQLite passes the connection it is opening, which is valid
    // for this call; `tick` is a plain function without captured state
    // that only touches a thread-local counter, and the user data pointer
    // is null and never read.
    unsafe { ffi::sqlite3_progress_handler(db, 1, Some(tick), std::ptr::null_mut()) };
    ffi::SQLITE_OK
}

/// Count SQLite virtual machine instructions of every connection opened
/// after this call, per thread. Call before opening the store.
pub fn install_step_counter() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: `on_open` has the signature SQLite expects of an
        // automatic extension, takes no state, and stays valid for the
        // life of the process; registration happens once, before any
        // store of the test is opened.
        let status = unsafe { ffi::sqlite3_auto_extension(Some(on_open)) };
        assert_eq!(status, ffi::SQLITE_OK);
    });
}

/// The virtual machine instructions SQLite ran on this thread while `work`
/// ran.
pub fn steps_of<T>(work: impl FnOnce() -> T) -> (T, u64) {
    STEPS.with(|steps| steps.set(0));
    let out = work();
    (out, STEPS.with(|steps| steps.get()))
}

pub fn meta() -> AnalysisProjectMeta {
    AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc8"),
        name: "annotation-fixture".to_string(),
        analyzer_version: "0.1.0".to_string(),
    }
}

pub fn function(index: u64) -> ObjectId {
    ObjectId::parse(&format!("function:{:#x}", 0x1000 + index * 0x100)).unwrap()
}

/// A project with one source and `functions` functions, each with a
/// symbol-table seed and a bound. Returns the database path and the store.
pub fn project(dir: &Path, functions: u64) -> (PathBuf, StoreHandle) {
    let db = dir.join("p.damsel").join("project.db");
    let mut store = open_store(&db, Create::New, &meta()).unwrap();
    let source = store
        .add_source(SourceRecord {
            source_id: 0,
            kind: AnalysisSourceKind::MachOImage,
            label: Some("bin".to_string()),
            content_hash: Some("abc".to_string()),
            parent_source_id: None,
            address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
        })
        .unwrap();
    store.begin_batch().unwrap();
    for i in 0..functions {
        let object = function(i);
        let start = 0x1000 + i * 0x100;
        for (kind, payload) in [
            ("seed", "function_starts".to_string()),
            ("seed", format!("symbol_table|name=_fn_{i:05}|size=0")),
            ("function_bound", format!("{start:#x}-{:#x}|stop=return", start + 0x80)),
        ] {
            store
                .put_fact(AnalysisFact {
                    source_id: source,
                    object_id: Some(object.clone()),
                    kind: FactKind::new(kind),
                    payload,
                    confidence: Confidence::Exact,
                    provenance: FactProvenance::analyzer("ingest_v1", "0.1.0"),
                })
                .unwrap();
        }
    }
    store.commit_batch().unwrap();
    (db, store)
}
