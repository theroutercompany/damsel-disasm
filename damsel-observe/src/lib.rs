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
pub mod heat;
#[cfg(target_os = "linux")]
mod linux;
mod model;
pub mod perf;
pub mod perf_run;
pub mod procfs;
mod report;
mod resolve;
pub mod strace;
pub mod strace_run;
mod tools;
mod trace;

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
pub use trace::{
    Alarm, AlarmKind, EndpointUse, EventReport, FileUse, FrameMemory, FramePlace, FrameUnresolved,
    MAX_TRACE_FUNCTIONS, MemoryBacking, MemoryEffect, Protection, ThreadSummary, TraceFile,
    TraceFileLoader, TraceFunction, TraceModule, TraceReport, build_trace_report,
    frame_names_left_out_note, static_address_of_offset, trace_name_budget,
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

/// The size of a page of memory in the kernel this process runs on, in
/// bytes; `None` where it cannot be read.
pub fn kernel_page_size() -> Option<u64> {
    // The kernel hands the size to every process in its auxiliary
    // vector: pairs of words, the size under the key `AT_PAGESZ`.
    const AT_PAGESZ: u64 = 6;
    let vector = std::fs::read("/proc/self/auxv").ok()?;
    vector.chunks_exact(16).find_map(|pair| {
        let key = u64::from_ne_bytes(pair[..8].try_into().ok()?);
        let value = u64::from_ne_bytes(pair[8..].try_into().ok()?);
        (key == AT_PAGESZ).then_some(value)
    })
}

/// Place a parsed trace: memory replayed, alarms raised, every stack
/// frame placed in its file and named from its symbol table. The files
/// are opened by their plain path, and a frame is not placed in a file
/// that changed after the call was made.
pub fn trace_report(log: strace::StraceLog) -> Result<TraceReport, strace_run::TraceError> {
    #[cfg(target_os = "linux")]
    {
        Ok(build_trace_report(log, &mut linux::TraceFiles::new()))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = log;
        Err(strace_run::TraceError::UnsupportedPlatform)
    }
}

/// Place the samples of a profile in the files they are in, as they are
/// on this machine now, and in their functions: heat and coverage.
/// `project` may give the functions of the projects of those files.
pub fn heat_report(
    profile: &perf::Profile,
    project: Option<&mut dyn heat::FunctionSource>,
    limits: heat::HeatLimits,
) -> Result<heat::HeatReport, perf_run::PerfError> {
    #[cfg(target_os = "linux")]
    {
        let mut files = linux::TraceFiles::new();
        Ok(heat::build_heat(profile, &mut files, project, limits))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (profile, project, limits);
        Err(perf_run::PerfError::UnsupportedPlatform)
    }
}
