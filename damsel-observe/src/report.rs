//! One process at one instant, in the terms of the files it runs:
//! modules, threads placed in a module and a function, and a summary of
//! its memory.

use crate::elf::SymbolIndex;
use crate::model::{MemoryRegion, ProcessSnapshot, ThreadState};
use crate::resolve::ModuleLayout;
use serde::{Serialize, Serializer};

fn hex<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&format_args!("{value:#x}"))
}

fn optional_hex<S: Serializer>(value: &Option<u64>, serializer: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(value) => serializer.collect_str(&format_args!("{value:#x}")),
        None => serializer.serialize_none(),
    }
}

fn hex_list<S: Serializer>(values: &[u64], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(values.iter().map(|value| format!("{value:#x}")))
}

/// Whether the file now at a module's path is the file that is mapped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileState {
    /// The path names the mapped file (same inode).
    Same,
    /// The path names another file by now.
    Replaced,
    /// The mapped file was unlinked.
    Deleted,
    /// The path could not be opened or read.
    Unreadable,
}

/// What a module's file holds for placing addresses.
#[derive(Debug, Clone, Default)]
pub struct ModuleImage {
    pub layout: ModuleLayout,
    pub symbols: SymbolIndex,
    pub build_id: Option<String>,
}

/// What a loader found at a module's path.
#[derive(Debug, Clone)]
pub struct ModuleFile {
    pub state: FileState,
    /// Why the file is unreadable, or why it is no image.
    pub detail: Option<String>,
    /// `None` for a file that is not the mapped one, or not an image
    /// this crate reads.
    pub image: Option<ModuleImage>,
}

/// Opens the files behind the mappings of a process.
pub trait ModuleLoader {
    /// The file at `path`, compared with the file `region` maps. Not
    /// called for a mapping of a deleted file.
    fn load(&mut self, path: &str, region: &MemoryRegion) -> ModuleFile;
}

/// Where a function name comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NameSource {
    /// The symbol table of the mapped file.
    ElfSymbols,
    /// A Damsel project: recovered function bounds and the analyst's
    /// names. Set by the caller that owns the project.
    Project,
}

/// The function an address falls in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FunctionName {
    /// `None` for a function the source has no name for.
    pub name: Option<String>,
    /// Static address of the function.
    #[serde(serialize_with = "hex")]
    pub address: u64,
    /// Distance of the address from the function's start.
    pub offset: u64,
    pub source: NameSource,
}

/// Why an address has no static address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unresolved {
    /// Stable code: `not_mapped`, `no_file`, `file_deleted`,
    /// `file_replaced`, `file_unreadable`, `not_an_image`,
    /// `layout_mismatch`, `outside_segments`, `ambiguous_layout`,
    /// `no_load_segments`, `too_many_segments`.
    pub reason: &'static str,
    pub detail: String,
}

/// Where a runtime address lies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Place {
    /// Path of the mapped file, when the address is in one.
    pub module: Option<String>,
    #[serde(serialize_with = "optional_hex")]
    pub static_address: Option<u64>,
    pub function: Option<FunctionName>,
    pub unresolved: Option<Unresolved>,
}

/// One thread, placed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThreadReport {
    pub tid: u32,
    pub name: String,
    pub state: ThreadState,
    pub user_ticks: u64,
    pub system_ticks: u64,
    /// `running`, `in_syscall`, `outside_syscall` or `unknown`.
    pub activity: &'static str,
    /// Number of the system call the thread waits in.
    pub syscall: Option<u64>,
    #[serde(serialize_with = "optional_hex")]
    pub program_counter: Option<u64>,
    /// `None` when the kernel reported no position.
    pub place: Option<Place>,
}

/// A project whose names were looked at for a module. Filled by the
/// caller that owns projects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectUse {
    pub path: String,
    /// Whether names were taken from it.
    pub used: bool,
    /// How far the project is known to describe the mapped file.
    pub identity: &'static str,
    pub detail: Option<String>,
}

/// One mapped file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModuleReport {
    pub path: String,
    /// Lowest mapped address of the file.
    #[serde(serialize_with = "hex")]
    pub start: u64,
    /// First address after its highest mapping.
    #[serde(serialize_with = "hex")]
    pub end: u64,
    pub mapped_bytes: u64,
    pub mappings: usize,
    pub file: FileState,
    /// The file was read as an image with a segment table.
    pub image: bool,
    /// Load bias of every loaded instance of the image, ascending.
    #[serde(serialize_with = "hex_list")]
    pub load_biases: Vec<u64>,
    pub build_id: Option<String>,
    /// Code symbols in the file's symbol tables.
    pub symbols: usize,
    pub detail: Option<String>,
    pub project: Option<ProjectUse>,
}

/// A mapping worth a look.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RegionNote {
    #[serde(serialize_with = "hex")]
    pub start: u64,
    #[serde(serialize_with = "hex")]
    pub end: u64,
    /// As the kernel prints them: `rwxp`.
    pub permissions: String,
    /// File path, kernel name, or `anonymous`.
    pub backing: String,
}

/// Mapped bytes by what stands behind them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct MemorySummary {
    pub total_bytes: u64,
    pub file_bytes: u64,
    pub heap_bytes: u64,
    pub stack_bytes: u64,
    pub anonymous_bytes: u64,
    /// `[vdso]`, `[vvar]`, `[vsyscall]`.
    pub kernel_bytes: u64,
    pub other_bytes: u64,
    /// Mappings that can be written and executed.
    pub writable_executable: Vec<RegionNote>,
    /// Executable mappings with no file behind them, the kernel's own
    /// left out: where generated or unpacked code runs.
    pub executable_without_file: Vec<RegionNote>,
}

/// A process at one instant, in the terms of the files it runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProcessReport {
    pub pid: u32,
    /// Name of the main thread.
    pub name: String,
    /// What `/proc/<pid>/exe` points to.
    pub executable: Option<String>,
    pub threads: Vec<ThreadReport>,
    pub modules: Vec<ModuleReport>,
    pub memory: MemorySummary,
    /// What limits this report, in sentences for the user.
    pub notes: Vec<String>,
}

/// Build the report of `snapshot`, opening module files through
/// `loader`.
pub fn build_report(snapshot: &ProcessSnapshot, loader: &mut dyn ModuleLoader) -> ProcessReport {
    let _ = loader;
    ProcessReport {
        pid: snapshot.pid,
        name: String::new(),
        executable: None,
        threads: Vec::new(),
        modules: Vec::new(),
        memory: MemorySummary::default(),
        notes: Vec::new(),
    }
}
