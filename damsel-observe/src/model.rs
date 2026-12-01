//! Platform-neutral model of a running process at one instant.
//!
//! Addresses serialize as `0x` hex strings: a JSON number cannot hold a
//! full 64-bit address in every consumer.

use serde::{Serialize, Serializer};

fn hex<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&format_args!("{value:#x}"))
}

fn hex_array<S: Serializer>(values: &[u64; 6], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(values.iter().map(|value| format!("{value:#x}")))
}

/// Access rights of a memory region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Permissions {
    pub read: bool,
    pub write: bool,
    pub execute: bool,
    /// Shared with other processes (`s`) instead of private (`p`).
    pub shared: bool,
}

/// What stands behind a memory region.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum Backing {
    /// A file, by the path the kernel reports.
    File(String),
    Heap,
    Stack,
    /// Provided by the kernel: `[vdso]`, `[vvar]`, `[vsyscall]`.
    Kernel(String),
    /// No file and no name.
    Anonymous,
    /// Any other name the kernel prints, kept as it is.
    Named(String),
}

/// One contiguous mapping of the address space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryRegion {
    #[serde(serialize_with = "hex")]
    pub start: u64,
    /// First address after the region.
    #[serde(serialize_with = "hex")]
    pub end: u64,
    pub permissions: Permissions,
    /// Offset in the backing file of the region's first byte.
    #[serde(serialize_with = "hex")]
    pub offset: u64,
    /// Device of the backing file as the kernel prints it (`major:minor`).
    pub device: String,
    pub inode: u64,
    pub backing: Backing,
    /// The backing file was unlinked after it was mapped.
    pub deleted: bool,
}

impl MemoryRegion {
    /// Size in bytes; 0 for a region whose end is not above its start.
    pub fn len(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }

    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }

    pub fn contains(&self, address: u64) -> bool {
        address >= self.start && address < self.end
    }

    /// Path of the backing file, when the region has one.
    pub fn file_path(&self) -> Option<&str> {
        match &self.backing {
            Backing::File(path) => Some(path),
            _ => None,
        }
    }
}

/// Scheduler state of a thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadState {
    Running,
    Sleeping,
    /// Uninterruptible wait, usually for I/O.
    Uninterruptible,
    Stopped,
    TracingStop,
    Zombie,
    Dead,
    Idle,
    /// A state letter this model has no name for.
    Other(char),
}

/// A system call a thread is blocked in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BlockedSyscall {
    /// System call number of the thread's architecture.
    pub number: u64,
    #[serde(serialize_with = "hex_array")]
    pub arguments: [u64; 6],
    #[serde(serialize_with = "hex")]
    pub stack_pointer: u64,
    /// User-space address the call returns to.
    #[serde(serialize_with = "hex")]
    pub program_counter: u64,
}

/// What a thread was doing when it was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ThreadActivity {
    /// On a CPU: the kernel reports no position for a running thread.
    Running,
    /// Blocked inside a system call.
    InSyscall(BlockedSyscall),
    /// Off the CPU but not in a system call (stopped, or in a fault).
    OutsideSyscall {
        #[serde(serialize_with = "hex")]
        stack_pointer: u64,
        #[serde(serialize_with = "hex")]
        program_counter: u64,
    },
    /// The kernel did not let this process read the position.
    Unknown,
}

impl ThreadActivity {
    /// User-space program counter, when the kernel reported one.
    pub fn program_counter(&self) -> Option<u64> {
        match self {
            Self::InSyscall(call) => Some(call.program_counter),
            Self::OutsideSyscall {
                program_counter, ..
            } => Some(*program_counter),
            Self::Running | Self::Unknown => None,
        }
    }
}

/// One thread at one instant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThreadSnapshot {
    pub tid: u32,
    pub name: String,
    pub state: ThreadState,
    /// CPU time in user mode, in kernel clock ticks.
    pub user_ticks: u64,
    /// CPU time in kernel mode, in kernel clock ticks.
    pub system_ticks: u64,
    pub minor_faults: u64,
    pub major_faults: u64,
    pub voluntary_switches: Option<u64>,
    pub involuntary_switches: Option<u64>,
    pub activity: ThreadActivity,
}

/// Memory map and threads of one process at one instant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProcessSnapshot {
    pub pid: u32,
    /// Sorted by start address, not overlapping.
    pub regions: Vec<MemoryRegion>,
    /// Sorted by thread id.
    pub threads: Vec<ThreadSnapshot>,
    /// What was left out while reading, in sentences for the user.
    pub notes: Vec<String>,
}
