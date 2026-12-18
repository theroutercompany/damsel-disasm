//! `damsel observe perf`: a program recorded with `perf`, or saved
//! samples, as heat and coverage per function.
//!
//! The adapter is `damsel_observe::perf_run` (finding perf, running it),
//! `damsel_observe::perf` (reading the text of `perf script`) and
//! `damsel_observe::heat` (samples placed in files and functions). This
//! module adds what belongs to the command line: projects, the text
//! output, and where the data goes.

use super::common::{CliRunError, resolve_project_dir};
use super::observe::{open_nav, shown};
use super::observe_trace::{GivenProject, given_projects, project_of_file};
use crate::output;
use damsel_observe::heat::{
    FunctionSource, HeatFunction, HeatLimits, HeatModule, HeatReport, ProjectFunction,
};
use damsel_observe::perf::{PerfLimits, Profile};
use damsel_observe::perf_run::{
    CallGraph, PerfError, PerfTool, TESTED_VERSIONS, find_perf, is_perf_data, open_input,
    read_profile, read_profile_file, record_arguments, run_record, tool_at,
};
use damsel_observe::{KernelSettings, ProjectUse};
use serde::Serialize;
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Functions the text output lists when not told otherwise.
pub(crate) const DEFAULT_TOP: usize = 30;

fn map_perf_error(error: PerfError) -> CliRunError {
    let message = error.to_string();
    match error {
        PerfError::UnsupportedPlatform => CliRunError::command("unsupported_platform", message),
        PerfError::ToolMissing => CliRunError::command("tool_missing", message),
        PerfError::ToolFailed(_) => CliRunError::command("tool_failed", message),
        PerfError::NoData { .. } | PerfError::Unreadable { .. } => {
            CliRunError::command("perf_data_unreadable", message)
        }
        PerfError::TimedOut(_) => CliRunError::command("timed_out", message),
    }
}

/// How the profile was made, for the report.
#[derive(Debug, Serialize)]
struct RunInfo {
    /// `run` or `import`.
    mode: &'static str,
    tool: &'static str,
    tool_path: Option<String>,
    tool_version: Option<String>,
    /// The version is one the parser has a recorded fixture for.
    tool_tested: Option<bool>,
    tested_versions: &'static [&'static str],
    /// The program and its arguments, for a run.
    program: Vec<String>,
    /// For a run: the event and its rate.
    event: Option<&'static str>,
    frequency_hz: Option<u32>,
    call_graph: Option<&'static str>,
    /// For a run: the exit status of `perf record`.
    exit_status: Option<i32>,
    /// The program was stopped because the time ran out, or a signal.
    stopped_early: Option<&'static str>,
    /// Where the data is: kept (`--keep`) or imported.
    data: Option<String>,
    /// For an import: `perf_data` or `script_text`.
    input: Option<&'static str>,
}

/// A directory for the data of one run, readable by this user only,
/// removed when the value is dropped unless it was asked to be kept.
struct DataDir {
    path: PathBuf,
    keep: bool,
}

impl Drop for DataDir {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

fn unwritable(path: &Path, error: impl std::fmt::Display) -> CliRunError {
    CliRunError::command(
        "perf_unwritable",
        format!("cannot create {}: {error}", path.display()),
    )
}

fn data_dir(keep: Option<&Path>) -> Result<DataDir, CliRunError> {
    #[cfg(unix)]
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    if let Some(keep) = keep {
        builder
            .recursive(true)
            .create(keep)
            .map_err(|error| unwritable(keep, error))?;
        // Data of an earlier run would be read as this one's.
        // `symlink_metadata`: a dangling link is not "not there", perf
        // would write through it.
        if std::fs::symlink_metadata(keep.join("perf.data")).is_ok() {
            return Err(CliRunError::command(
                "perf_unwritable",
                format!(
                    "{} already holds perf.data; name an empty directory",
                    keep.display()
                ),
            ));
        }
        return Ok(DataDir {
            path: keep.to_path_buf(),
            keep: true,
        });
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let path = std::env::temp_dir().join(format!("damsel-perf-{}-{nanos}", std::process::id()));
    // `create`, not `create_all`: a directory that is already there is
    // someone else's.
    builder
        .create(&path)
        .map_err(|error| unwritable(&path, error))?;
    Ok(DataDir { path, keep: false })
}

/// Set by a signal that reaches this command while the program runs.
static SIGNALLED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
mod signals {
    use super::SIGNALLED;
    use std::sync::Mutex;
    use std::sync::atomic::Ordering;

    const SIGNALS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

    /// The actions that were in place before `take`, for the signals it
    /// changed.
    struct Earlier(Vec<(libc::c_int, libc::sigaction)>);

    // SAFETY: a `sigaction` is plain data (a handler address, a mask and
    // flags); it is only passed back to `sigaction`.
    unsafe impl Send for Earlier {}

    static EARLIER: Mutex<Earlier> = Mutex::new(Earlier(Vec::new()));

    extern "C" fn on_signal(_: libc::c_int) {
        SIGNALLED.store(true, Ordering::SeqCst);
    }

    /// Take the signals that end a run: the program is stopped and the
    /// profile of what ran is shown. Handlers, not `SIG_IGN`: an ignored
    /// signal stays ignored in the programs started from here. A signal
    /// that was ignored when the command started (`nohup`, a shell's
    /// background job) is left ignored, and the others get their earlier
    /// action back in `release`.
    pub(super) fn take() {
        SIGNALLED.store(false, Ordering::SeqCst);
        let mut earlier = EARLIER
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        earlier.0.clear();
        for signal in SIGNALS {
            // SAFETY: `sigaction` with a null new action reads the action
            // in place; the zeroed one has a handler that stores into an
            // atomic, and no flags.
            unsafe {
                let mut old: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(signal, std::ptr::null(), &mut old) != 0
                    || old.sa_sigaction == libc::SIG_IGN
                {
                    continue;
                }
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = on_signal as *const () as usize;
                libc::sigemptyset(&mut action.sa_mask);
                if libc::sigaction(signal, &action, std::ptr::null_mut()) == 0 {
                    earlier.0.push((signal, old));
                }
            }
        }
    }

    /// Give the signals taken their earlier action back.
    pub(super) fn release() {
        let mut earlier = EARLIER
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (signal, old) in earlier.0.drain(..) {
            // SAFETY: restores an action that `sigaction` returned.
            unsafe {
                libc::sigaction(signal, &old, std::ptr::null_mut());
            }
        }
    }
}

#[cfg(not(unix))]
mod signals {
    pub(super) fn take() {}
    pub(super) fn release() {}
}

/// Why `program` cannot have been started, when it cannot: a path that
/// is not there or is not an executable file, or a name that no
/// directory of `PATH` has. Used only to say so after perf failed; it
/// decides nothing.
#[cfg(not(unix))]
fn why_not_started(_program: &std::ffi::OsStr) -> Option<String> {
    None
}

#[cfg(unix)]
fn why_not_started(program: &std::ffi::OsStr) -> Option<String> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let executable = |path: &Path| {
        std::fs::metadata(path)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    };
    if program.as_bytes().contains(&b'/') {
        let path = Path::new(program);
        return match std::fs::metadata(path) {
            Err(error) => Some(error.to_string()),
            Ok(_) if !executable(path) => Some("it is not an executable file".to_string()),
            Ok(_) => None,
        };
    }
    let found = std::env::var_os("PATH")
        .is_some_and(|dirs| std::env::split_paths(&dirs).any(|dir| executable(&dir.join(program))));
    (!found).then(|| "no directory of PATH has it".to_string())
}

fn not_started(program: &[OsString], why: &str) -> CliRunError {
    CliRunError::command(
        "tool_failed",
        format!(
            "the program `{}` did not start: {why}",
            program
                .first()
                .map_or_else(String::new, |p| shown(&p.to_string_lossy()).into_owned())
        ),
    )
}

/// The perf to use: the one named, or the one this machine has.
fn perf_tool(named: Option<&Path>) -> Result<PerfTool, CliRunError> {
    match named {
        Some(path) => tool_at(path),
        None => find_perf(std::env::var_os("PATH").as_deref()),
    }
    .map_err(map_perf_error)
}

fn tool_info(tool: &PerfTool) -> (Option<String>, Option<String>, Option<bool>) {
    (
        Some(tool.path.display().to_string()),
        tool.version.clone(),
        Some(tool.tested),
    )
}

/// Functions of projects, for the heat builder. A file's project is the
/// one named with `--project` for its file name, else the one beside it
/// (see `observe trace`).
struct Projects {
    given: Vec<GivenProject>,
    own_uid: Option<u32>,
    navs: Vec<damsel_project::nav::Nav>,
    /// project directory -> place in `navs`
    opened: HashMap<String, usize>,
    /// file path -> place in `navs`, for a file whose project is used
    of_module: HashMap<String, usize>,
    /// (project, start) -> name; kept to a limit
    names: HashMap<(usize, u64), Option<String>>,
}

const NAMES_KEPT: usize = 1 << 20;

impl Projects {
    fn new(projects: &[PathBuf]) -> Result<Self, CliRunError> {
        // Fail early on a project that is not there.
        for project in projects {
            resolve_project_dir(project)?;
        }
        Ok(Self {
            given: given_projects(projects)?,
            own_uid: KernelSettings::read().effective_uid,
            navs: Vec::new(),
            opened: HashMap::new(),
            of_module: HashMap::new(),
            names: HashMap::new(),
        })
    }

    /// Notes on given projects that no file used.
    fn unused(&self) -> Vec<String> {
        self.given
            .iter()
            .filter(|project| !project.used)
            .map(|project| match &project.file_name {
                Some(file_name) => format!(
                    "project {} was not used: no sampled file is named `{file_name}`, or it could not be read",
                    project.dir.display()
                ),
                None => format!(
                    "project {} was not used: its directory name does not end in `.damsel`, so the file it is for is not known",
                    project.dir.display()
                ),
            })
            .collect()
    }
}

impl FunctionSource for Projects {
    fn project_of(&mut self, module: &str) -> Option<ProjectUse> {
        let mut project = project_of_file(Path::new(module), &mut self.given, self.own_uid)?;
        if project.used {
            let at = match self.opened.get(&project.path) {
                Some(at) => Some(*at),
                None => match open_nav(Path::new(&project.path)) {
                    Ok(nav) => {
                        self.navs.push(nav);
                        self.opened
                            .insert(project.path.clone(), self.navs.len() - 1);
                        Some(self.navs.len() - 1)
                    }
                    Err(error) => {
                        project.used = false;
                        project.detail = Some(format!("the project could not be read: {error}"));
                        None
                    }
                },
            };
            if let Some(at) = at {
                self.of_module.insert(module.to_string(), at);
            }
        }
        Some(project)
    }

    fn function_at(
        &mut self,
        module: &str,
        address: u64,
    ) -> Result<Option<ProjectFunction>, String> {
        let Some(at) = self.of_module.get(module).copied() else {
            return Ok(None);
        };
        let nav = &self.navs[at];
        let Some(start) = nav
            .function_containing(address)
            .map_err(|error| error.to_string())?
        else {
            return Ok(None);
        };
        if let Some(name) = self.names.get(&(at, start)) {
            return Ok(Some(ProjectFunction {
                start,
                name: name.clone(),
            }));
        }
        let name = nav
            .function_at(start)
            .map_err(|error| error.to_string())?
            .and_then(|function| function.name);
        if self.names.len() < NAMES_KEPT {
            self.names.insert((at, start), name.clone());
        }
        Ok(Some(ProjectFunction { start, name }))
    }

    fn function_count(&mut self, module: &str) -> Result<Option<u64>, String> {
        let Some(at) = self.of_module.get(module).copied() else {
            return Ok(None);
        };
        self.navs[at]
            .function_count(None)
            .map(Some)
            .map_err(|error| error.to_string())
    }
}

pub(crate) struct PerfRequest<'a> {
    pub(crate) program: &'a [OsString],
    pub(crate) import: Option<&'a Path>,
    pub(crate) projects: &'a [PathBuf],
    pub(crate) frequency: u32,
    pub(crate) call_graph: &'a str,
    pub(crate) max_seconds: u64,
    pub(crate) keep: Option<&'a Path>,
    pub(crate) top: usize,
    pub(crate) perf: Option<&'a Path>,
}

/// The profile of an imported file: perf data, read with `perf script`,
/// or the saved text of it.
fn import(
    path: &Path,
    request: &PerfRequest<'_>,
    limits: PerfLimits,
) -> Result<(Profile, Vec<String>, RunInfo), CliRunError> {
    let mut file = open_input(path).map_err(|detail| {
        CliRunError::command(
            "perf_data_not_found",
            format!("cannot read {}: {detail}", path.display()),
        )
    })?;
    let mut head = [0u8; 8];
    let read = file.read(&mut head).unwrap_or(0);
    let is_data = is_perf_data(&head[..read]);
    let mut info = RunInfo {
        mode: "import",
        tool: "perf",
        tool_path: None,
        tool_version: None,
        tool_tested: None,
        tested_versions: TESTED_VERSIONS,
        program: Vec::new(),
        event: None,
        frequency_hz: None,
        call_graph: None,
        exit_status: None,
        stopped_early: None,
        data: Some(path.display().to_string()),
        input: Some(if is_data { "perf_data" } else { "script_text" }),
    };
    if is_data {
        let tool = perf_tool(request.perf)?;
        (info.tool_path, info.tool_version, info.tool_tested) = tool_info(&tool);
        // Perf reads the file that was opened and checked, not the path
        // again.
        let run = read_profile_file(&tool, file, path, limits, request.max_seconds.max(60))
            .map_err(map_perf_error)?;
        return Ok((run.profile, run.messages, info));
    }
    // Saved text: read from the start. A file that grew or shrank in
    // between only changes what is read.
    use std::io::Seek;
    file.rewind().map_err(|error| {
        CliRunError::command(
            "perf_data_unreadable",
            format!("cannot read {}: {error}", path.display()),
        )
    })?;
    let profile = damsel_observe::perf::parse_script(std::io::BufReader::new(file), limits)
        .map_err(|error| {
            CliRunError::command(
                "perf_data_unreadable",
                format!("cannot read {}: {error}", path.display()),
            )
        })?;
    Ok((profile, Vec::new(), info))
}

fn run(
    request: &PerfRequest<'_>,
    limits: PerfLimits,
    json: bool,
) -> Result<(Profile, Vec<String>, RunInfo, DataDir), CliRunError> {
    if !cfg!(target_os = "linux") {
        return Err(map_perf_error(PerfError::UnsupportedPlatform));
    }
    let tool = perf_tool(request.perf)?;
    let call_graph = if request.call_graph == "off" {
        CallGraph::Off
    } else {
        CallGraph::FramePointer
    };
    let dir = data_dir(request.keep)?;
    let data = dir.path.join("perf.data");
    let arguments = record_arguments(&data, request.frequency, call_graph, request.program);
    // The program's own output goes where it would go without damsel,
    // except that JSON on standard output stays JSON.
    let stdout = if json {
        #[cfg(unix)]
        {
            use std::os::fd::AsFd;
            std::io::stderr()
                .as_fd()
                .try_clone_to_owned()
                .ok()
                .map(std::process::Stdio::from)
        }
        #[cfg(not(unix))]
        {
            None
        }
    } else {
        None
    };
    signals::take();
    let recorded = run_record(&tool, &arguments, stdout, request.max_seconds, &|| {
        SIGNALLED.load(Ordering::SeqCst)
    });
    let signalled = SIGNALLED.load(Ordering::SeqCst);
    signals::release();
    let recorded = recorded.map_err(map_perf_error)?;
    if !data.is_file() {
        if let Some(why) = request.program.first().and_then(|p| why_not_started(p)) {
            return Err(not_started(request.program, &why));
        }
        let paranoid = KernelSettings::read().perf_event_paranoid;
        return Err(CliRunError::command(
            "tool_failed",
            format!(
                "perf record wrote no data (it exited with {}); its message is above{}",
                recorded
                    .exit_status
                    .map_or_else(|| "a signal".to_string(), |code| code.to_string()),
                match paranoid {
                    Some(level) if level > 2 => format!(
                        "; kernel.perf_event_paranoid is {level}, which refuses sampling to ordinary users: run as root, or see `damsel observe check` for what to change"
                    ),
                    _ => "; `damsel observe check` reports what this machine allows".to_string(),
                }
            ),
        ));
    }
    let run = match read_profile(&tool, &data, limits, request.max_seconds.max(60)) {
        Ok(run) => run,
        Err(error) => {
            // perf writes an empty file for a program it could not start.
            if let Some(why) = request.program.first().and_then(|p| why_not_started(p)) {
                return Err(not_started(request.program, &why));
            }
            return Err(map_perf_error(error));
        }
    };
    let (tool_path, tool_version, tool_tested) = tool_info(&tool);
    let info = RunInfo {
        mode: "run",
        tool: "perf",
        tool_path,
        tool_version,
        tool_tested,
        tested_versions: TESTED_VERSIONS,
        program: request
            .program
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect(),
        event: Some("cpu-clock"),
        frequency_hz: Some(request.frequency),
        call_graph: Some(if call_graph == CallGraph::Off {
            "off"
        } else {
            "frame_pointers"
        }),
        exit_status: recorded.exit_status,
        stopped_early: if signalled {
            Some("signal")
        } else if recorded.stopped_by_time {
            Some("time")
        } else {
            None
        },
        data: dir.keep.then(|| data.display().to_string()),
        input: None,
    };
    Ok((run.profile, run.messages, info, dir))
}

pub(crate) fn handle_perf(
    request: PerfRequest<'_>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let json = output_settings.format == output::OutputFormat::Json;
    if !cfg!(target_os = "linux") {
        return Err(map_perf_error(PerfError::UnsupportedPlatform));
    }
    let limits = PerfLimits::default();
    let mut projects = Projects::new(request.projects)?;
    let (profile, messages, info, _dir) = match request.import {
        Some(path) => {
            let (profile, messages, info) = import(path, &request, limits)?;
            (profile, messages, info, None)
        }
        None => {
            if request.program.is_empty() {
                return Err(CliRunError::invalid_args(
                    "name a program to run after `--`, or saved samples with `--import`",
                ));
            }
            let (profile, messages, info, dir) = run(&request, limits, json)?;
            (profile, messages, info, Some(dir))
        }
    };
    // A project beside a file is used when there is one, as in `observe trace`.
    let mut report = damsel_observe::heat_report(
        &profile,
        Some(&mut projects as &mut dyn FunctionSource),
        HeatLimits::default(),
    )
    .map_err(map_perf_error)?;
    report.notes.extend(projects.unused());
    for message in messages {
        report.notes.push(format!("perf said: {message}"));
    }
    if let Some(tool_version) = info.tool_version.as_deref()
        && info.tool_tested == Some(false)
    {
        report.notes.push(format!(
            "perf {tool_version} is outside the tested versions ({}): its output was checked against those only",
            TESTED_VERSIONS.join(", ")
        ));
    }
    if let Some(reason) = info.stopped_early {
        report.notes.push(match reason {
            "time" => format!(
                "the program ran past --max-seconds ({} s): perf was stopped and the profile is of the part that ran",
                request.max_seconds
            ),
            _ => "a signal reached this command while the program ran: the profile is of the part that ran".to_string(),
        });
    }

    let written = if json {
        write_json(&report, &info, std::io::stdout().lock())
    } else {
        write_text(&report, &info, request.top, std::io::stdout().lock())
    };
    match written {
        // The reader went away: nothing more to say to it.
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => Err(CliRunError::command(
            "output_failed",
            format!("cannot write the report: {error}"),
        )),
        _ => Ok(()),
    }
}

fn write_json(
    report: &HeatReport,
    info: &RunInfo,
    out: impl std::io::Write,
) -> std::io::Result<()> {
    #[derive(Serialize)]
    struct Whole<'a> {
        command: &'static str,
        run: &'a RunInfo,
        #[serde(flatten)]
        report: &'a HeatReport,
    }
    use std::io::Write;
    let mut out = std::io::BufWriter::new(out);
    serde_json::to_writer(
        &mut out,
        &Whole {
            command: "observe perf",
            run: info,
            report,
        },
    )
    .map_err(std::io::Error::from)?;
    out.write_all(b"\n")?;
    out.flush()
}

/// Lines of the report: what the profiled program and its files chose
/// is written with its control characters escaped.
struct Lines<W: std::io::Write>(std::io::BufWriter<W>);

impl<W: std::io::Write> Lines<W> {
    fn add(&mut self, line: std::fmt::Arguments<'_>) -> std::io::Result<()> {
        use std::io::Write;
        self.0.write_all(shown(&line.to_string()).as_bytes())?;
        self.0.write_all(b"\n")
    }
}

fn reason_text(reason: &str) -> &'static str {
    match reason {
        "kernel" => "in the kernel",
        "unknown" => "at an address perf could not place (the end of a chain, or no symbols)",
        "no_file" => "in memory with no file (anonymous memory, the vdso, the heap)",
        "no_offset" => "in a file perf did not place the address in",
        "file_deleted" => "in a file that was deleted",
        "module_limit" => "in files past the limit of files in a profile",
        "deleted" => "in a file that is not there any more",
        "unreadable" => "in a file that could not be read",
        "over_limit" => "in a file over the size limit",
        "not_an_image" => "in a file that is not an ELF image this command reads",
        "file_limit" => "in files past the limit of files opened",
        "path_relative" => "in a file named by a relative path",
        "outside_segments" => "at an offset that no loadable segment of the file holds",
        "too_many_segments" => "in a file with more loadable segments than are looked at",
        "ambiguous_offset" => "at an offset that more than one segment holds",
        "function_limit" => "in functions past the limit of functions listed",
        "no_frames" => "with no frame at all",
        _ => "for a reason this version does not describe",
    }
}

fn function_line(report: &HeatReport, function: &HeatFunction) -> String {
    let module = &report.modules[function.module];
    let file = Path::new(&module.path).file_name().map_or_else(
        || module.path.clone(),
        |name| name.to_string_lossy().into_owned(),
    );
    format!(
        "{:>8} {:>6.2}%  {:>8} {:>6.2}%  {:#x}  {}  [{}]{}",
        function.self_samples,
        function.self_percent,
        function.total_samples,
        function.total_percent,
        function.address,
        function.name.as_deref().unwrap_or("(no name)"),
        file,
        if function.source == damsel_observe::NameSource::Project {
            " (project)"
        } else {
            ""
        }
    )
}

fn module_line(module: &HeatModule) -> String {
    let mut line = format!("{}  {}", module.path, module.state);
    match (module.functions_known, module.known_from) {
        (Some(0), Some("symbols")) => line.push_str("  no symbols to know functions from"),
        (Some(known), Some(from)) => {
            line.push_str(&format!(
                "  {} of {known} functions sampled",
                module.functions_sampled
            ));
            if let Some(percent) = module.coverage_percent {
                line.push_str(&format!(" ({percent:.2}%)"));
            }
            line.push_str(&format!(", known from {from}"));
        }
        _ => line.push_str("  functions not known"),
    }
    line.push_str(&format!("; {} samples", module.self_samples));
    if module.samples_without_function > 0 {
        line.push_str(&format!(
            " ({} in no function)",
            module.samples_without_function
        ));
    }
    line
}

fn write_text(
    report: &HeatReport,
    info: &RunInfo,
    top: usize,
    out: impl std::io::Write,
) -> std::io::Result<()> {
    let mut out = Lines(std::io::BufWriter::new(out));
    let version = info.tool_version.as_deref().unwrap_or("?");
    match info.mode {
        "run" => out.add(format_args!(
            "profile of {} (perf {version}; {} at {} Hz; call graphs: {}; {})",
            info.program.join(" "),
            info.event.unwrap_or("?"),
            info.frequency_hz.unwrap_or(0),
            info.call_graph.unwrap_or("?"),
            info.exit_status.map_or_else(
                || "ended by a signal".to_string(),
                |code| format!("perf exit status {code}")
            )
        ))?,
        _ => out.add(format_args!(
            "profile from {} ({})",
            info.data.as_deref().unwrap_or("?"),
            match info.input {
                Some("perf_data") => format!("perf data, read with perf {version}"),
                _ => "saved perf script text".to_string(),
            }
        ))?,
    }
    if let Some(data) = info.data.as_deref().filter(|_| info.mode == "run") {
        out.add(format_args!("  data kept in {data}"))?;
    }
    let seconds = report
        .duration_us
        .map_or_else(String::new, |us| format!(" over {:.2} s", us as f64 / 1e6));
    out.add(format_args!(
        "  {} samples of {}{seconds}, {} threads",
        report.samples,
        report.event.as_deref().unwrap_or("no event"),
        report.thread_count
    ))?;
    if !report.threads.is_empty() {
        let threads: Vec<String> = report
            .threads
            .iter()
            .take(5)
            .map(|thread| format!("{}: {}", thread.tid, thread.samples))
            .collect();
        out.add(format_args!(
            "  busiest threads (id: samples): {}",
            threads.join(", ")
        ))?;
    }

    out.add(format_args!(
        "functions by samples in them (self) and in them or what they call (total), as a share of all samples:"
    ))?;
    out.add(format_args!(
        "    self      %      total      %   address  function  [file]"
    ))?;
    let shown_count = if top == 0 {
        report.functions.len()
    } else {
        top.min(report.functions.len())
    };
    for function in &report.functions[..shown_count] {
        out.add(format_args!("  {}", function_line(report, function)))?;
    }
    if shown_count < report.functions.len() {
        out.add(format_args!(
            "  ... {} more functions (--top 0 shows all)",
            report.functions.len() - shown_count
        ))?;
    }
    if report.functions.is_empty() {
        out.add(format_args!("  none"))?;
    }

    out.add(format_args!(
        "files (functions sampled are those with a sample in them or below them; a function that ran for less than one sampling interval can be missing):"
    ))?;
    for module in &report.modules {
        out.add(format_args!("  {}", module_line(module)))?;
        if let Some(project) = &module.project {
            out.add(format_args!(
                "    project {}  {}{}",
                project.path,
                if project.used { "used" } else { "not used" },
                project
                    .detail
                    .as_deref()
                    .map_or_else(String::new, |detail| format!(": {detail}"))
            ))?;
        }
        if module.state != "read"
            && let Some(detail) = &module.detail
        {
            out.add(format_args!("    {detail}"))?;
        }
    }
    if report.modules.is_empty() {
        out.add(format_args!("  none"))?;
    }

    if !report.unplaced.is_empty() {
        out.add(format_args!("samples not placed in a function of a file:"))?;
        let mut unplaced: Vec<_> = report.unplaced.iter().collect();
        unplaced.sort_by(|a, b| b.samples.cmp(&a.samples).then(a.reason.cmp(&b.reason)));
        for entry in unplaced {
            out.add(format_args!(
                "  {:>8}  {}  ({})",
                entry.samples,
                reason_text(&entry.reason),
                entry.reason
            ))?;
        }
    }
    for example in &report.unknown_examples {
        out.add(format_args!("  not understood: {example}"))?;
    }
    for note in &report.notes {
        out.add(format_args!("note: {note}"))?;
    }
    use std::io::Write;
    out.0.flush()
}
