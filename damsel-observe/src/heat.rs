//! Heat and coverage per function: samples placed in the files they
//! are in, and in the functions of those files.
//!
//! A frame of the profile is a file offset ([`crate::perf`]). The file
//! is opened by its path as it is now, the offset is placed at a static
//! address of one of its segments ([`crate::static_address_of_offset`]),
//! and the address is placed in a function: of the project of the file
//! when the caller has one, else of the symbol table of the file.
//!
//! Heat is counted in samples, not in time. A sample counts once for
//! the function it is in (`self`), and once for every function on its
//! call chain, a function counted once however often it is on the chain
//! (`total`). Percent is of all samples read, so the kernel, the files
//! that could not be read and the memory with no file stand for what
//! they are.
//!
//! Coverage here means sampled: a function that the profile has a
//! sample in or below, against the functions the file is known to have.
//! A function that ran for less than one sampling interval can be
//! missing from a profile although it ran.

use crate::perf::{FrameKind, Profile};
use crate::report::{NameSource, ProjectUse};
use crate::trace::{TraceFile, TraceFileLoader, static_address_of_offset};
use serde::{Serialize, Serializer};
use std::collections::{BTreeMap, HashMap, HashSet};

fn hex<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&format_args!("{value:#x}"))
}

/// What a report may hold of what the profile chooses.
#[derive(Debug, Clone, Copy)]
pub struct HeatLimits {
    /// Different functions listed.
    pub functions: usize,
    /// Different files opened.
    pub files: usize,
    /// Bytes of one function name kept.
    pub name_bytes: usize,
    /// Threads listed (the busiest).
    pub threads: usize,
}

impl Default for HeatLimits {
    fn default() -> Self {
        Self {
            functions: 100_000,
            files: 1024,
            name_bytes: 1024,
            threads: 64,
        }
    }
}

/// A function a project holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectFunction {
    /// Static address of its first instruction.
    pub start: u64,
    /// `None` when the project has no name for it.
    pub name: Option<String>,
}

/// Functions from the projects of files. The caller owns the projects:
/// which belongs to which file, whether it may be used, and how it is
/// read.
pub trait FunctionSource {
    /// The project of the file at `module`, used or not, when there is
    /// one. Asked once for a file that was read.
    fn project_of(&mut self, module: &str) -> Option<ProjectUse>;
    /// The function of the project of `module` that holds the static
    /// address. Asked for a file whose project is used.
    fn function_at(
        &mut self,
        module: &str,
        address: u64,
    ) -> Result<Option<ProjectFunction>, String>;
    /// How many functions the project of `module` has.
    fn function_count(&mut self, module: &str) -> Result<Option<u64>, String>;
}

/// A function with samples in it or below it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HeatFunction {
    /// Place in [`HeatReport::modules`].
    pub module: usize,
    /// `None` for a function the source has no name for.
    pub name: Option<String>,
    /// Static address of the function.
    #[serde(serialize_with = "hex")]
    pub address: u64,
    pub source: NameSource,
    /// Samples at an address of the function.
    pub self_samples: u64,
    pub self_percent: f64,
    /// Samples at an address of the function or of one it calls.
    pub total_samples: u64,
    pub total_percent: f64,
}

/// A file with frames of the profile in it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HeatModule {
    pub path: String,
    /// `read`, or why the file was not: `deleted`, `unreadable`,
    /// `over_limit`, `not_an_image`, `file_limit`, `path_relative`.
    pub state: &'static str,
    /// `unverified` for a file that was read: the file is found by its
    /// path as it is now, and nothing in a profile ties the path to the
    /// file that ran.
    pub identity: Option<&'static str>,
    pub detail: Option<String>,
    /// Functions the file or its project has.
    pub functions_known: Option<u64>,
    /// `symbols` or `project`.
    pub known_from: Option<&'static str>,
    /// Functions with samples in them or below them.
    pub functions_sampled: u64,
    pub coverage_percent: Option<f64>,
    /// Samples whose sampled place is in this file.
    pub self_samples: u64,
    /// Of those, the samples at an address that is in no function.
    pub samples_without_function: u64,
    pub project: Option<ProjectUse>,
}

/// Samples whose sampled place could not be placed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unplaced {
    /// `kernel`, `unknown`, `no_file`, `no_offset`, `file_deleted`,
    /// `deleted`, `unreadable`, `over_limit`, `not_an_image`,
    /// `file_limit`, `module_limit`, `path_relative`,
    /// `outside_segments`, `function_limit`, ...
    pub reason: String,
    pub samples: u64,
}

/// One thread's samples.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThreadHeat {
    pub tid: u32,
    pub samples: u64,
}

/// The report: heat and coverage of one profile.
#[derive(Debug, Clone, Serialize)]
pub struct HeatReport {
    /// The event the samples are of; the first in the text.
    pub event: Option<String>,
    /// Samples of that event read.
    pub samples: u64,
    /// Microseconds from the first sample to the last.
    pub duration_us: Option<u64>,
    pub thread_count: u64,
    pub threads: Vec<ThreadHeat>,
    pub modules: Vec<HeatModule>,
    /// By self samples, then total samples.
    pub functions: Vec<HeatFunction>,
    pub unplaced: Vec<Unplaced>,
    /// Lines of the input that were none of the kinds of line.
    pub unknown_lines: u64,
    pub unknown_examples: Vec<String>,
    /// Why the reading ended before the end of the text.
    pub stopped: Option<&'static str>,
    pub notes: Vec<String>,
}

struct Module {
    state: &'static str,
    detail: Option<String>,
    image: Option<crate::ModuleImage>,
    project: Option<ProjectUse>,
    project_used: bool,
    known: Option<(u64, &'static str)>,
    touched: bool,
    self_samples: u64,
    without_function: u64,
    sampled: HashSet<usize>,
}

struct Function {
    module: usize,
    start: u64,
    name: Option<String>,
    source: NameSource,
    self_samples: u64,
    total_samples: u64,
}

fn percent(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        return 0.0;
    }
    ((part as f64) * 10_000.0 / (whole as f64)).round() / 100.0
}

fn cut(name: &str, limit: usize) -> (String, bool) {
    if name.len() <= limit {
        return (name.to_string(), false);
    }
    let mut end = limit;
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    (name[..end].to_string(), true)
}

struct Builder<'p, 'l, 's> {
    profile: &'p Profile,
    loader: &'l mut dyn TraceFileLoader,
    project: Option<&'s mut dyn FunctionSource>,
    limits: HeatLimits,
    modules: Vec<Option<Module>>,
    files_opened: usize,
    functions: Vec<Function>,
    function_at: HashMap<(usize, u64), usize>,
    /// (module, offset) -> where it is. Kept to a limit: a profile
    /// chooses how many different offsets it has.
    cache: HashMap<(u32, u64), PlacedKey>,
    names_cut: u64,
    function_limit_hit: bool,
    /// How many times the project failed, and the first message.
    project_failures: (u64, Option<String>),
}

#[derive(Clone, Copy)]
enum PlacedKey {
    Function(usize),
    NoFunction,
    Unplaced(&'static str),
}

const CACHE_ENTRIES: usize = 1 << 20;

impl Builder<'_, '_, '_> {
    fn load(&mut self, at: usize) {
        if self.modules[at].is_some() {
            return;
        }
        let path = self.profile.modules[at].clone();
        let mut module = Module {
            state: "read",
            detail: None,
            image: None,
            project: None,
            project_used: false,
            known: None,
            touched: true,
            self_samples: 0,
            without_function: 0,
            sampled: HashSet::new(),
        };
        if !path.starts_with('/') {
            module.state = "path_relative";
            module.detail = Some(
                "a relative path would be opened from the directory this command runs in, which is not where the program was"
                    .to_string(),
            );
        } else if self.files_opened >= self.limits.files {
            module.state = "file_limit";
            module.detail = Some(format!(
                "frames are placed in {} different files at most",
                self.limits.files
            ));
        } else {
            self.files_opened += 1;
            let TraceFile {
                state,
                detail,
                image,
                ..
            } = self.loader.load(&path);
            module.state = state;
            module.detail = detail;
            module.image = image;
        }
        if module.state == "read" && module.image.is_some() {
            if let Some(source) = self.project.as_deref_mut() {
                if let Some(project) = source.project_of(&path) {
                    module.project_used = project.used;
                    module.project = Some(project);
                }
                if module.project_used {
                    match source.function_count(&path) {
                        Ok(Some(count)) => module.known = Some((count, "project")),
                        Ok(None) => {}
                        Err(error) => {
                            module.project_used = false;
                            if let Some(project) = module.project.as_mut() {
                                project.used = false;
                                project.detail =
                                    Some(format!("the project could not be read: {error}"));
                            }
                        }
                    }
                }
            }
            if module.known.is_none()
                && let Some(image) = module.image.as_ref()
            {
                module.known = Some((image.symbols.len() as u64, "symbols"));
            }
        }
        self.modules[at] = Some(module);
    }

    /// Where the frame at `offset` of module `at` is.
    fn place(&mut self, at: usize, offset: u64) -> PlacedKey {
        if let Some(placed) = self.cache.get(&(at as u32, offset)) {
            return *placed;
        }
        let placed = self.place_uncached(at, offset);
        if self.cache.len() < CACHE_ENTRIES {
            self.cache.insert((at as u32, offset), placed);
        }
        placed
    }

    fn place_uncached(&mut self, at: usize, offset: u64) -> PlacedKey {
        self.load(at);
        let module = self.modules[at].as_ref().expect("loaded");
        let Some(image) = module.image.as_ref().filter(|_| module.state == "read") else {
            return PlacedKey::Unplaced(module.state);
        };
        let address = match static_address_of_offset(image, offset) {
            Ok(address) => address,
            Err(reason) => return PlacedKey::Unplaced(reason),
        };
        let path = self.profile.modules[at].as_str();
        // (start, name, where the name is from)
        let mut found: Option<(u64, Option<String>, NameSource)> = None;
        if module.project_used {
            if let Some(source) = self.project.as_deref_mut() {
                match source.function_at(path, address) {
                    Ok(Some(function)) => {
                        // A function the project has no name for keeps the
                        // name of a symbol that starts where it does.
                        let (name, from) = match function.name {
                            Some(name) => (Some(name), NameSource::Project),
                            None => match image.symbols.lookup_name(function.start) {
                                Some((name, start, 0)) if start == function.start => {
                                    (Some(name.to_string()), NameSource::ElfSymbols)
                                }
                                _ => (None, NameSource::Project),
                            },
                        };
                        found = Some((function.start, name, from));
                    }
                    Ok(None) => return PlacedKey::NoFunction,
                    Err(error) => {
                        self.project_failures.0 += 1;
                        self.project_failures
                            .1
                            .get_or_insert_with(|| cut(&error, 300).0);
                        return PlacedKey::NoFunction;
                    }
                }
            }
        } else if let Some((name, start, _)) = image.symbols.lookup_name(address) {
            found = Some((start, Some(name.to_string()), NameSource::ElfSymbols));
        }
        let Some((start, name, source)) = found else {
            return PlacedKey::NoFunction;
        };
        if let Some(function) = self.function_at.get(&(at, start)) {
            return PlacedKey::Function(*function);
        }
        if self.functions.len() >= self.limits.functions {
            self.function_limit_hit = true;
            return PlacedKey::Unplaced("function_limit");
        }
        let name = name.map(|name| {
            let (name, was_cut) = cut(&name, self.limits.name_bytes);
            self.names_cut += u64::from(was_cut);
            name
        });
        self.functions.push(Function {
            module: at,
            start,
            name,
            source,
            self_samples: 0,
            total_samples: 0,
        });
        let function = self.functions.len() - 1;
        self.function_at.insert((at, start), function);
        PlacedKey::Function(function)
    }
}

fn kind_reason(kind: FrameKind) -> Option<&'static str> {
    match kind {
        FrameKind::File => None,
        FrameKind::Kernel => Some("kernel"),
        FrameKind::Unknown => Some("unknown"),
        FrameKind::NoFile => Some("no_file"),
        FrameKind::NoOffset => Some("no_offset"),
        FrameKind::Deleted => Some("file_deleted"),
        FrameKind::ModulesPastLimit => Some("module_limit"),
    }
}

/// Place the samples of `profile` in files and functions.
///
/// `loader` opens the files frames are in, once each. `project` may
/// give the functions of a project for the files that have one.
pub fn build_heat(
    profile: &Profile,
    loader: &mut dyn TraceFileLoader,
    project: Option<&mut dyn FunctionSource>,
    limits: HeatLimits,
) -> HeatReport {
    let mut builder = Builder {
        profile,
        loader,
        project,
        limits,
        modules: (0..profile.modules.len()).map(|_| None).collect(),
        files_opened: 0,
        functions: Vec::new(),
        function_at: HashMap::new(),
        cache: HashMap::new(),
        names_cut: 0,
        function_limit_hit: false,
        project_failures: (0, None),
    };
    let mut unplaced: BTreeMap<&'static str, u64> = BTreeMap::new();
    let mut threads: HashMap<u32, u64> = HashMap::new();
    let mut chain: Vec<usize> = Vec::new();
    let (mut first_time, mut last_time) = (u64::MAX, 0u64);

    for sample in &profile.samples {
        *threads.entry(sample.tid).or_default() += 1;
        first_time = first_time.min(sample.time_us);
        last_time = last_time.max(sample.time_us);
        chain.clear();
        // The first frame of user space is where the thread was; the
        // ones after it are return addresses (kernel frames before it are
        // not a call chain of the program).
        let mut in_user_space = false;
        for (position, frame) in profile.frames_of(sample).iter().enumerate() {
            // A return address is the byte after the call, which is the
            // first byte of the next function when the call is the last
            // instruction of its function (a call that does not return).
            // The call is in the byte before, as perf, gdb and libunwind
            // look it up. The function is reported at its own start.
            // The first user frame after kernel frames is exact, not a
            // return address of a call: for a sample taken in a system
            // call it is the address after the `syscall` instruction,
            // and a sample taken in a page fault on an instruction fetch
            // is at the first byte of a function. Taking one byte off
            // would place the second in the function before it; the
            // only case it gets wrong is a `syscall` that is the last
            // instruction of its function, which is rare.
            let lookup = if in_user_space && frame.kind == FrameKind::File && frame.offset > 0 {
                frame.offset - 1
            } else {
                frame.offset
            };
            in_user_space |= frame.kind != FrameKind::Kernel;
            let placed = match kind_reason(frame.kind) {
                Some(reason) => PlacedKey::Unplaced(reason),
                None => builder.place(frame.module as usize, lookup),
            };
            if position == 0 {
                match placed {
                    PlacedKey::Function(function) => {
                        let at = builder.functions[function].module;
                        let module = builder.modules[at].as_mut().expect("loaded");
                        module.self_samples += 1;
                        builder.functions[function].self_samples += 1;
                    }
                    PlacedKey::NoFunction => {
                        let module = builder.modules[frame.module as usize]
                            .as_mut()
                            .expect("loaded");
                        module.self_samples += 1;
                        module.without_function += 1;
                    }
                    PlacedKey::Unplaced(reason) => {
                        *unplaced.entry(reason).or_default() += 1;
                    }
                }
            }
            if let PlacedKey::Function(function) = placed
                && !chain.contains(&function)
            {
                chain.push(function);
            }
        }
        // A sample without frames has no sampled place.
        if sample.frames == 0 {
            *unplaced.entry("no_frames").or_default() += 1;
        }
        for id in &chain {
            let function = &mut builder.functions[*id];
            function.total_samples += 1;
            let at = function.module;
            builder.modules[at]
                .as_mut()
                .expect("loaded")
                .sampled
                .insert(*id);
        }
    }

    let samples = profile.samples.len() as u64;
    let Builder {
        modules,
        functions,
        names_cut,
        function_limit_hit,
        project_failures,
        ..
    } = builder;

    // Modules in order of samples, then path; functions point at the
    // new places.
    let mut order: Vec<usize> = modules
        .iter()
        .enumerate()
        .filter(|(_, module)| module.as_ref().is_some_and(|module| module.touched))
        .map(|(at, _)| at)
        .collect();
    order.sort_by(|a, b| {
        let (ma, mb) = (modules[*a].as_ref().unwrap(), modules[*b].as_ref().unwrap());
        mb.self_samples
            .cmp(&ma.self_samples)
            .then_with(|| profile.modules[*a].cmp(&profile.modules[*b]))
    });
    let new_place: HashMap<usize, usize> = order
        .iter()
        .enumerate()
        .map(|(new, old)| (*old, new))
        .collect();
    let mut modules = modules;
    let report_modules: Vec<HeatModule> = order
        .iter()
        .map(|old| {
            let module = modules[*old].take().expect("module");
            let sampled = module.sampled.len() as u64;
            HeatModule {
                path: profile.modules[*old].clone(),
                state: module.state,
                identity: (module.state == "read").then_some("unverified"),
                detail: module.detail,
                functions_known: module.known.map(|(count, _)| count),
                known_from: module.known.map(|(_, from)| from),
                functions_sampled: sampled,
                coverage_percent: module
                    .known
                    .filter(|(count, _)| *count > 0)
                    .map(|(count, _)| percent(sampled, count)),
                self_samples: module.self_samples,
                samples_without_function: module.without_function,
                project: module.project,
            }
        })
        .collect();

    let mut report_functions: Vec<HeatFunction> = functions
        .into_iter()
        .map(|function| HeatFunction {
            module: new_place[&function.module],
            name: function.name,
            address: function.start,
            source: function.source,
            self_samples: function.self_samples,
            self_percent: percent(function.self_samples, samples),
            total_samples: function.total_samples,
            total_percent: percent(function.total_samples, samples),
        })
        .collect();
    report_functions.sort_by(|a, b| {
        b.self_samples
            .cmp(&a.self_samples)
            .then(b.total_samples.cmp(&a.total_samples))
            .then(a.module.cmp(&b.module))
            .then(a.address.cmp(&b.address))
    });

    let thread_count = threads.len() as u64;
    let mut thread_list: Vec<ThreadHeat> = threads
        .into_iter()
        .map(|(tid, samples)| ThreadHeat { tid, samples })
        .collect();
    thread_list.sort_by(|a, b| b.samples.cmp(&a.samples).then(a.tid.cmp(&b.tid)));
    thread_list.truncate(limits.threads);

    let mut notes = Vec::new();
    if samples == 0 {
        notes.push(
            "no samples: the program ran for less than one sampling interval, or the text has none of the lines `perf script` prints for a sample (see the lines that were not understood)"
                .to_string(),
        );
    }
    if report_modules.iter().any(|module| module.state == "read") {
        notes.push(
            "files are read at their paths as they are now; nothing in a profile proves that a file is the one that ran (identity: unverified)"
                .to_string(),
        );
    }
    if profile.unknown_lines > 0 {
        notes.push(format!(
            "{} lines of the input were not understood and are not in the report",
            profile.unknown_lines
        ));
    }
    if let Some(stopped) = profile.stopped {
        let limit = match stopped {
            "samples" => "the limit of samples",
            "bytes" => "the limit of bytes",
            _ => "the limit of frames",
        };
        notes.push(format!(
            "reading stopped at {limit}: the profile is the first part of the input"
        ));
    }
    if profile.long_lines > 0 {
        notes.push(format!(
            "{} lines were longer than the limit of a line and were skipped",
            profile.long_lines
        ));
    }
    if profile.chains_cut > 0 {
        notes.push(format!(
            "{} call chains were longer than the limit of frames of a sample: their outer callers are not counted",
            profile.chains_cut
        ));
    }
    let other: u64 = profile
        .events
        .iter()
        .skip(1)
        .map(|event| event.samples)
        .sum();
    if other > 0 {
        notes.push(format!(
            "{other} samples of other events were not counted: only the first event, {}, is",
            profile.events[0].name
        ));
    }
    if function_limit_hit {
        notes.push(format!(
            "functions are listed up to {}: samples in functions past that are counted as `function_limit`",
            limits.functions
        ));
    }
    if names_cut > 0 {
        notes.push(format!(
            "{names_cut} function names were cut to {} bytes",
            limits.name_bytes
        ));
    }
    if let (count, Some(first)) = &project_failures {
        notes.push(format!(
            "a project failed {count} times when asked for a function; the samples are counted without one (first: {first})"
        ));
    }
    if profile.events_limited {
        notes.push(format!(
            "more than {} different events were named: the samples of the others are counted together as `{}`",
            crate::perf::EVENTS_KEPT,
            crate::perf::OTHER_EVENTS
        ));
    }
    if profile.event_names_cut > 0 {
        notes.push(format!(
            "the event name was cut to {} bytes on {} sample lines",
            crate::perf::EVENT_NAME_BYTES,
            profile.event_names_cut
        ));
    }
    if profile.event_names_merged {
        notes.push(format!(
            "different event names that share their first {} bytes were counted as one event",
            crate::perf::EVENT_NAME_BYTES
        ));
    }

    HeatReport {
        event: profile.events.first().map(|event| event.name.clone()),
        samples,
        duration_us: (samples > 1).then(|| last_time.saturating_sub(first_time)),
        thread_count,
        threads: thread_list,
        modules: report_modules,
        functions: report_functions,
        unplaced: unplaced
            .into_iter()
            .map(|(reason, samples)| Unplaced {
                reason: reason.to_string(),
                samples,
            })
            .collect(),
        unknown_lines: profile.unknown_lines,
        unknown_examples: profile.unknown_examples.clone(),
        stopped: profile.stopped,
        notes,
    }
}
