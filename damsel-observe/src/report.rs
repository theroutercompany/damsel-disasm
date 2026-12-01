//! One process at one instant, in the terms of the files it runs:
//! modules, threads placed in a module and a function, and a summary of
//! its memory.

use crate::elf::SymbolIndex;
use crate::model::{Backing, MemoryRegion, ProcessSnapshot, ThreadActivity, ThreadState};
use crate::resolve::{
    MAX_SEGMENTS, ModuleLayout, ResolveError, load_biases, region_containing, resolve,
};
use serde::{Serialize, Serializer};
use std::collections::HashMap;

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
    /// The path names the mapped file, and it was left unread: it is
    /// larger than one snapshot reads.
    OverLimit,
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
    /// The path the file was opened at, when it is the mapped one.
    pub opened_at: Option<String>,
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
    /// True when the source has a name for the function and the name
    /// was left out, because the names of one report are limited in
    /// all. `name` is then `None`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub name_left_out: bool,
}

/// Why an address has no static address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unresolved {
    /// Stable code: `not_mapped`, `no_file`, `file_deleted`,
    /// `file_replaced`, `file_unreadable`, `file_over_limit`, `not_an_image`,
    /// `layout_mismatch`, `outside_segments`, `ambiguous_layout`,
    /// `no_load_segments`, `too_many_segments`, `placing_limit`.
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
    /// The path the file was read at: the path as this process sees it,
    /// which goes through the root directory of the observed process
    /// when that is where the mapped file was found.
    pub opened_at: Option<String>,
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

/// A mapped file while the report is built.
struct Module<'a> {
    /// The file's first mapping.
    first: &'a MemoryRegion,
    path: &'a str,
    file: ModuleFile,
    /// Lowest start and highest end of its mappings.
    start: u64,
    end: u64,
    mapped_bytes: u64,
    mappings: usize,
    /// Its mappings, in the order of the memory map, when the file was
    /// read as an image: all that placing an address in it looks at.
    regions: Vec<MemoryRegion>,
}

/// What tells one mapped file from another: the fields two mappings of
/// one file agree in.
#[derive(PartialEq, Eq, Hash)]
struct FileKey<'a> {
    inode: u64,
    device: &'a str,
    path: &'a str,
    deleted: bool,
}

fn file_key(region: &MemoryRegion) -> Option<FileKey<'_>> {
    Some(FileKey {
        inode: region.inode,
        device: &region.device,
        path: region.file_path()?,
        deleted: region.deleted,
    })
}

/// The modules of a snapshot, and where each file's module is.
struct Modules<'a> {
    list: Vec<Module<'a>>,
    by_file: HashMap<FileKey<'a>, usize>,
}

/// The work one report spends on trying segment tables on mappings,
/// counted in pairs of segments: trying a table of n segments on one
/// mapping looks at up to n times n of them. The observed process
/// chooses its files, its mappings and its threads, so the work is
/// counted and stops at a limit. A process of thousands of threads in
/// hundreds of ordinary libraries uses less than a hundredth of it.
const PLACING_BUDGET: u64 = 1 << 24;

/// The bytes of function names one report holds: each thread placed in
/// a function holds a copy of its name, and a file can give a function
/// a name as long as the file.
pub const FUNCTION_NAME_BUDGET: u64 = 64 << 20;

/// The note of a report in which `count` threads are in a function
/// whose name was left out at that limit.
pub fn names_left_out_note(count: usize) -> String {
    format!(
        "{count} function {} left out: the names of one snapshot are limited to {} MiB in all; {} the function's address",
        if count == 1 { "name" } else { "names" },
        FUNCTION_NAME_BUDGET >> 20,
        if count == 1 {
            "that thread shows"
        } else {
            "those threads show"
        },
    )
}

struct Placing {
    left: u64,
    stopped: bool,
    /// Bytes of function names left for this report.
    names_left: u64,
    /// Threads placed in a function whose name was left out.
    names_dropped: usize,
}

impl Placing {
    /// `name`, when its bytes fit in what is left for names.
    fn name(&mut self, name: &str) -> Option<String> {
        let bytes = name.len() as u64;
        if bytes > self.names_left {
            self.names_dropped += 1;
            return None;
        }
        self.names_left -= bytes;
        Some(name.to_string())
    }

    /// Take the work of trying `layout` on `mappings` mappings. False
    /// when that is more than is left: then nothing more is placed in
    /// this report.
    fn take(&mut self, layout: &ModuleLayout, mappings: usize) -> bool {
        if self.stopped {
            return false;
        }
        let segments = layout
            .segments
            .iter()
            .filter(|segment| segment.file_size > 0)
            .count();
        // A table the resolver refuses costs it nothing.
        let segments = if segments > MAX_SEGMENTS {
            0
        } else {
            segments as u64
        };
        let cost = segments
            .saturating_mul(segments)
            .max(1)
            .saturating_mul(mappings as u64);
        if cost > self.left {
            self.stopped = true;
            return false;
        }
        self.left -= cost;
        true
    }
}

fn unresolved(module: Option<&str>, reason: &'static str, detail: String) -> Place {
    Place {
        module: module.map(str::to_string),
        static_address: None,
        function: None,
        unresolved: Some(Unresolved { reason, detail }),
    }
}

fn reason_of(error: &ResolveError) -> &'static str {
    match error {
        ResolveError::NotMapped { .. } => "not_mapped",
        ResolveError::NoFile { .. } => "no_file",
        ResolveError::NoLoadSegments => "no_load_segments",
        ResolveError::LayoutMismatch { .. } => "layout_mismatch",
        ResolveError::FileDeleted { .. } => "file_deleted",
        ResolveError::OutsideSegments { .. } => "outside_segments",
        ResolveError::AmbiguousLayout { .. } => "ambiguous_layout",
        ResolveError::TooManySegments { .. } => "too_many_segments",
    }
}

/// What the kernel prints for the backing of a region.
fn backing_text(region: &MemoryRegion) -> String {
    match &region.backing {
        Backing::File(path) if region.deleted => format!("{path} (deleted)"),
        Backing::File(path) => path.clone(),
        Backing::Heap => "[heap]".to_string(),
        Backing::Stack => "[stack]".to_string(),
        Backing::Kernel(name) | Backing::Named(name) => name.clone(),
        Backing::Anonymous => "anonymous".to_string(),
    }
}

fn permissions_text(region: &MemoryRegion) -> String {
    let permissions = &region.permissions;
    [
        if permissions.read { 'r' } else { '-' },
        if permissions.write { 'w' } else { '-' },
        if permissions.execute { 'x' } else { '-' },
        if permissions.shared { 's' } else { 'p' },
    ]
    .iter()
    .collect()
}

fn place(
    regions: &[MemoryRegion],
    modules: &Modules<'_>,
    placing: &mut Placing,
    address: u64,
) -> Place {
    let Some(region) = region_containing(regions, address) else {
        return unresolved(
            None,
            "not_mapped",
            format!("nothing is mapped at {address:#x}"),
        );
    };
    let Some(path) = region.file_path() else {
        return unresolved(
            None,
            "no_file",
            format!("memory with no file behind it: {}", backing_text(region)),
        );
    };
    let Some(module) = file_key(region)
        .and_then(|key| modules.by_file.get(&key))
        .map(|index| &modules.list[*index])
    else {
        // Every file mapping has a module: not reached.
        return unresolved(
            Some(path),
            "file_unreadable",
            "the file was not looked at".to_string(),
        );
    };
    let detail = |fallback: &str| {
        module
            .file
            .detail
            .clone()
            .unwrap_or_else(|| fallback.to_string())
    };
    let image = match (module.file.state, &module.file.image) {
        (FileState::Deleted, _) => {
            return unresolved(
                Some(path),
                "file_deleted",
                detail("the mapped file has no path any more"),
            );
        }
        (FileState::Replaced, _) => {
            return unresolved(
                Some(path),
                "file_replaced",
                detail("the path names another file"),
            );
        }
        (FileState::Unreadable, _) => {
            return unresolved(
                Some(path),
                "file_unreadable",
                detail("the file could not be read"),
            );
        }
        (FileState::OverLimit, _) => {
            return unresolved(
                Some(path),
                "file_over_limit",
                detail("the file is larger than one snapshot reads"),
            );
        }
        (FileState::Same, None) => {
            return unresolved(
                Some(path),
                "not_an_image",
                detail("the file is not an image this build reads"),
            );
        }
        (FileState::Same, Some(image)) => image,
    };
    if !placing.take(&image.layout, 1) {
        return unresolved(
            Some(path),
            "placing_limit",
            "the limit of work for placing addresses in one snapshot was reached".to_string(),
        );
    }
    // The mappings of this file are all that placing looks at.
    match resolve(&module.regions, address, &image.layout) {
        Ok(location) => Place {
            module: Some(location.path),
            static_address: Some(location.static_address),
            function: image.symbols.lookup_name(location.static_address).map(
                |(name, address, offset)| {
                    let name = placing.name(name);
                    FunctionName {
                        name_left_out: name.is_none(),
                        name,
                        address,
                        offset,
                        source: NameSource::ElfSymbols,
                    }
                },
            ),
            unresolved: None,
        },
        Err(error) => unresolved(Some(path), reason_of(&error), error.to_string()),
    }
}

fn memory_summary(regions: &[MemoryRegion]) -> MemorySummary {
    let mut memory = MemorySummary::default();
    for region in regions {
        let bytes = region.len();
        memory.total_bytes += bytes;
        match &region.backing {
            Backing::File(_) => memory.file_bytes += bytes,
            Backing::Heap => memory.heap_bytes += bytes,
            Backing::Stack => memory.stack_bytes += bytes,
            Backing::Anonymous => memory.anonymous_bytes += bytes,
            Backing::Kernel(_) => memory.kernel_bytes += bytes,
            Backing::Named(_) => memory.other_bytes += bytes,
        }
        let note = || RegionNote {
            start: region.start,
            end: region.end,
            permissions: permissions_text(region),
            backing: backing_text(region),
        };
        if region.permissions.write && region.permissions.execute {
            memory.writable_executable.push(note());
        }
        let on_disk = matches!(region.backing, Backing::File(_)) && !region.deleted;
        let of_the_kernel = matches!(region.backing, Backing::Kernel(_));
        if region.permissions.execute && !on_disk && !of_the_kernel {
            memory.executable_without_file.push(note());
        }
    }
    memory
}

/// Build the report of `snapshot`, opening module files through
/// `loader`.
///
/// Every mapped file is a module, in the order of its lowest mapping.
/// A file whose mapping the kernel marks as deleted is never opened.
/// A thread is placed only in a file that is the mapped one and was
/// read as an image: for every other file the place says why not, and
/// carries no static address and no name.
pub fn build_report(snapshot: &ProcessSnapshot, loader: &mut dyn ModuleLoader) -> ProcessReport {
    let regions = &snapshot.regions;
    // One pass over the mappings: a process can have tens of thousands
    // of them, of as many files.
    let mut modules = Modules {
        list: Vec::new(),
        by_file: HashMap::new(),
    };
    for region in regions {
        let Some(key) = file_key(region) else {
            continue;
        };
        if let Some(index) = modules.by_file.get(&key) {
            let module = &mut modules.list[*index];
            module.start = module.start.min(region.start);
            module.end = module.end.max(region.end);
            module.mapped_bytes += region.len();
            module.mappings += 1;
            if module.file.image.is_some() {
                module.regions.push(region.clone());
            }
            continue;
        }
        let path = key.path;
        let file = if region.deleted {
            ModuleFile {
                state: FileState::Deleted,
                opened_at: None,
                detail: Some(
                    "the mapped file has no path any more: it was deleted, or replaced on disk"
                        .to_string(),
                ),
                image: None,
            }
        } else {
            loader.load(path, region)
        };
        modules.by_file.insert(key, modules.list.len());
        modules.list.push(Module {
            first: region,
            path,
            regions: if file.image.is_some() {
                vec![region.clone()]
            } else {
                Vec::new()
            },
            file,
            start: region.start,
            end: region.end,
            mapped_bytes: region.len(),
            mappings: 1,
        });
    }
    let mut placing = Placing {
        left: PLACING_BUDGET,
        stopped: false,
        names_left: FUNCTION_NAME_BUDGET,
        names_dropped: 0,
    };

    let threads: Vec<ThreadReport> = snapshot
        .threads
        .iter()
        .map(|thread| {
            let (activity, syscall) = match &thread.activity {
                ThreadActivity::Running => ("running", None),
                ThreadActivity::InSyscall(call) => ("in_syscall", Some(call.number)),
                ThreadActivity::OutsideSyscall { .. } => ("outside_syscall", None),
                ThreadActivity::Unknown => ("unknown", None),
            };
            let program_counter = thread.activity.program_counter();
            ThreadReport {
                tid: thread.tid,
                name: thread.name.clone(),
                state: thread.state,
                user_ticks: thread.user_ticks,
                system_ticks: thread.system_ticks,
                activity,
                syscall,
                program_counter,
                place: program_counter
                    .map(|address| place(regions, &modules, &mut placing, address)),
            }
        })
        .collect();

    let mut notes = snapshot.notes.clone();
    let hidden = threads
        .iter()
        .filter(|thread| thread.activity == "unknown")
        .count();
    if hidden > 0 {
        notes.push(format!(
            "the kernel did not show where {hidden} of {} threads are; `damsel observe check` reports what this user may read",
            threads.len()
        ));
    }

    let mut module_reports = Vec::with_capacity(modules.list.len());
    let mut without_bias = 0_usize;
    for module in &modules.list {
        let image = module.file.image.as_ref();
        let mut detail = module.file.detail.clone();
        let load_biases = match image {
            Some(image) if placing.take(&image.layout, module.mappings) => {
                load_biases(&module.regions, module.first, &image.layout)
            }
            Some(_) => {
                without_bias += 1;
                let skipped =
                    "no load bias: the limit of work for placing addresses in one snapshot was reached";
                detail = Some(match detail {
                    Some(detail) => format!("{detail}; {skipped}"),
                    None => skipped.to_string(),
                });
                Vec::new()
            }
            None => Vec::new(),
        };
        module_reports.push(ModuleReport {
            path: module.path.to_string(),
            start: module.start,
            end: module.end,
            mapped_bytes: module.mapped_bytes,
            mappings: module.mappings,
            file: module.file.state,
            opened_at: module.file.opened_at.clone(),
            image: image.is_some(),
            load_biases,
            build_id: image.and_then(|image| image.build_id.clone()),
            symbols: image.map_or(0, |image| image.symbols.len()),
            detail,
            project: None,
        });
    }
    if placing.stopped {
        let unplaced = threads
            .iter()
            .filter_map(|thread| thread.place.as_ref()?.unresolved.as_ref())
            .filter(|unresolved| unresolved.reason == "placing_limit")
            .count();
        notes.push(format!(
            "placing stopped at the limit of work for one snapshot: {unplaced} threads have no static address and {without_bias} modules have no load bias for that reason"
        ));
    }

    if placing.names_dropped > 0 {
        notes.push(names_left_out_note(placing.names_dropped));
    }

    ProcessReport {
        pid: snapshot.pid,
        name: snapshot
            .threads
            .iter()
            .find(|thread| thread.tid == snapshot.pid)
            .or(snapshot.threads.first())
            .map(|thread| thread.name.clone())
            .unwrap_or_default(),
        executable: None,
        threads,
        modules: module_reports,
        memory: memory_summary(regions),
        notes,
    }
}
