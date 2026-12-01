//! `damsel-observe`: the state of a running process, linked back to the
//! static addresses of the files it runs (ADR-0004).
//!
//! The model ([`ProcessSnapshot`], [`MemoryRegion`], [`ThreadSnapshot`])
//! and the address resolver ([`resolve`]) are platform-neutral. Only the
//! collectors are platform-specific: [`snapshot`] reads `/proc` on Linux
//! and returns [`ObserveError::UnsupportedPlatform`] elsewhere.
//!
//! No answer is better than a wrong one: a static address is returned
//! only when the process's mappings hold every segment of the file
//! where one load bias puts it, and the address holds a byte that a
//! segment loads from the file. Every "no answer" names its reason.

mod elf;
mod error;
#[cfg(target_os = "linux")]
mod linux;
mod model;
pub mod procfs;
mod report;
mod resolve;
mod tools;

pub use elf::{SymbolHit, SymbolIndex, module_layout};
pub use error::ObserveError;
pub use model::{
    Backing, BlockedSyscall, MemoryRegion, Permissions, ProcessSnapshot, ThreadActivity,
    ThreadSnapshot, ThreadState,
};
pub use report::{
    FUNCTION_NAME_BUDGET, FileState, FunctionName, MemorySummary, ModuleFile, ModuleImage,
    ModuleLoader, ModuleReport,
    NameSource, Place, ProcessReport, ProjectUse, RegionNote, ThreadReport, Unresolved,
    build_report, names_left_out_note,
};
pub use resolve::{
    LoadSegment, ModuleLayout, ResolveError, StaticLocation, load_biases, region_containing,
    resolve,
};
pub use tools::{
    Ability, Access, KernelSettings, Tier, ToolReport, ToolState, access, check_tools,
    parse_tool_version, tool_names,
};

/// Read the memory map and the threads of process `pid` once.
///
/// Needs no privilege for a process of the same user that the kernel
/// lets this process inspect. The two reads are not atomic: a thread
/// that exits in between is left out.
pub fn snapshot(pid: u32) -> Result<ProcessSnapshot, ObserveError> {
    #[cfg(target_os = "linux")]
    {
        linux::snapshot(pid)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        Err(ObserveError::UnsupportedPlatform)
    }
}

/// One snapshot of process `pid` in the terms of the files it runs:
/// its modules, its threads placed in a module and a function of the
/// module's symbol table, and a summary of its memory.
///
/// A module file is opened through the root directory of the process
/// first, then by its plain path, and is read only when it is the file
/// that is mapped (see [`FileState`]).
pub fn report(pid: u32) -> Result<ProcessReport, ObserveError> {
    #[cfg(target_os = "linux")]
    {
        linux::report(pid)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        Err(ObserveError::UnsupportedPlatform)
    }
}
