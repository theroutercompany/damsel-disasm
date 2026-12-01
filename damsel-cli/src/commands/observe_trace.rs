//! `damsel observe trace`: a program run under `strace`, or a saved
//! strace log, in the terms of the static analysis.
//!
//! The adapter is `damsel_observe::strace_run` (running strace, finding
//! its logs), `damsel_observe::strace` (reading them) and
//! `damsel_observe::trace_report` (memory replayed, frames placed).
//! This module adds what belongs to the command line: projects, the
//! text output, and where the logs go.

use super::common::{CliRunError, project_json, resolve_project_dir};
use super::observe::{
    FunctionSource, IDENTITY_UNVERIFIED, NameBudget, OpenedProject, beside_project, function_text,
    open_project, owned_by, shown, trusted_dir,
};
use crate::output;
use damsel_observe::strace::{CallResult, EventKind, ParseLimits};
use damsel_observe::strace_run::{
    DEFAULT_CLASSES, TraceError, read_logs, strace_arguments, strace_has_stacks, strace_version,
    strace_version_text, thread_logs, trace_set,
};
use damsel_observe::{
    EventReport, FramePlace, KernelSettings, NameSource, ProjectUse, TraceModule, TraceReport,
};
use serde::Serialize;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// What the text output shows of the timeline when not told otherwise.
pub(crate) const DEFAULT_TIMELINE: usize = 200;

fn map_trace_error(error: TraceError) -> CliRunError {
    let message = error.to_string();
    match error {
        TraceError::UnsupportedPlatform => CliRunError::command("unsupported_platform", message),
        TraceError::ToolMissing { .. } => CliRunError::command("tool_missing", message),
        TraceError::ToolFailed { .. } => CliRunError::command("tool_failed", message),
        TraceError::BadSyscalls(_) => CliRunError::invalid_args(message),
        TraceError::NoLogs { .. } => CliRunError::command("trace_not_found", message),
        TraceError::Log { .. } => CliRunError::command("trace_unreadable", message),
    }
}

/// How the run went, for the report.
#[derive(Debug, Serialize)]
struct RunInfo {
    /// `run` or `import`.
    mode: &'static str,
    tool: &'static str,
    tool_version: Option<String>,
    /// The program and its arguments, for a run.
    program: Vec<String>,
    /// `-e trace=` set; `None` for every call.
    syscalls: Option<String>,
    stacks: bool,
    /// Exit status strace returned: the program's.
    exit_status: Option<i32>,
    /// Where the logs are, when they were kept or imported.
    logs: Option<String>,
}

/// A directory for the logs of one run, readable by this user only,
/// removed when the value is dropped unless it was asked to be kept.
struct LogDir {
    path: PathBuf,
    keep: bool,
}

impl Drop for LogDir {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

fn log_dir(keep: Option<&Path>) -> Result<LogDir, CliRunError> {
    #[cfg(unix)]
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    if let Some(keep) = keep {
        builder.recursive(true).create(keep).map_err(|error| {
            CliRunError::command(
                "trace_unwritable",
                format!("cannot create {}: {error}", keep.display()),
            )
        })?;
        // Logs of an earlier run would be read as threads of this one.
        if thread_logs(&keep.join("trace")).is_ok() {
            return Err(CliRunError::command(
                "trace_unwritable",
                format!(
                    "{} already holds strace logs (trace.<thread id>); name an empty directory",
                    keep.display()
                ),
            ));
        }
        return Ok(LogDir {
            path: keep.to_path_buf(),
            keep: true,
        });
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let path = std::env::temp_dir().join(format!("damsel-trace-{}-{nanos}", std::process::id()));
    // `create`, not `create_all`: a directory that is already there is
    // someone else's.
    builder.create(&path).map_err(|error| {
        CliRunError::command(
            "trace_unwritable",
            format!("cannot create {}: {error}", path.display()),
        )
    })?;
    Ok(LogDir { path, keep: false })
}

fn run_strace(
    program: &[OsString],
    syscalls: &[String],
    keep: Option<&Path>,
    json: bool,
) -> Result<(damsel_observe::strace::StraceLog, RunInfo, LogDir), CliRunError> {
    if !cfg!(target_os = "linux") {
        return Err(map_trace_error(TraceError::UnsupportedPlatform));
    }
    let classes: Vec<String> = if syscalls.is_empty() {
        DEFAULT_CLASSES
            .iter()
            .map(|class| (*class).to_string())
            .collect()
    } else {
        syscalls.to_vec()
    };
    let set = trace_set(&classes).map_err(map_trace_error)?;
    let version_text = strace_version_text().map_err(map_trace_error)?;
    let stacks = strace_has_stacks(&version_text);
    let dir = log_dir(keep)?;
    let prefix = dir.path.join("trace");
    let arguments = strace_arguments(&prefix, set.as_deref(), stacks, program);

    let mut command = std::process::Command::new("strace");
    command.args(&arguments);
    // The program's own output goes where it would go without damsel,
    // except that JSON on standard output stays JSON.
    if json {
        #[cfg(unix)]
        {
            use std::os::fd::AsFd;
            if let Ok(stderr) = std::io::stderr().as_fd().try_clone_to_owned() {
                command.stdout(std::process::Stdio::from(stderr));
            }
        }
    }
    let status = command.status().map_err(|error| {
        map_trace_error(TraceError::ToolFailed {
            tool: "strace",
            message: error.to_string(),
        })
    })?;
    let log = read_logs(&prefix, ParseLimits::default()).map_err(|error| match error {
        TraceError::NoLogs { .. } => CliRunError::command(
            "tool_failed",
            format!(
                "strace wrote no log (it exited with {}); its message is above",
                status
                    .code()
                    .map_or_else(|| "a signal".to_string(), |code| code.to_string())
            ),
        ),
        other => map_trace_error(other),
    })?;
    let info = RunInfo {
        mode: "run",
        tool: "strace",
        tool_version: strace_version(&version_text),
        program: program
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect(),
        syscalls: set,
        stacks,
        exit_status: status.code(),
        logs: dir.keep.then(|| dir.path.display().to_string()),
    };
    Ok((log, info, dir))
}

/// A project named with `--project`, by the file name it is for.
struct GivenProject {
    dir: PathBuf,
    file_name: Option<String>,
    used: bool,
}

/// The project to name the frames of `module` with: one named with
/// `--project` for its file name, else the one beside the file when it
/// belongs to this user and is not older than the file.
fn trace_project_of(
    module: &TraceModule,
    given: &mut [GivenProject],
    own_uid: Option<u32>,
) -> Option<ProjectUse> {
    if module.state != "read" {
        return None;
    }
    let path = Path::new(&module.path);
    let file_name = path.file_name()?.to_str()?;
    let project_use = |dir: &Path, used: bool, detail: &str| ProjectUse {
        path: dir.display().to_string(),
        used,
        identity: IDENTITY_UNVERIFIED,
        detail: Some(detail.to_string()),
    };
    if let Some(project) = given
        .iter_mut()
        .find(|project| project.file_name.as_deref() == Some(file_name))
    {
        project.used = true;
        return Some(project_use(
            &project.dir,
            true,
            "given on the command line, matched by file name",
        ));
    }
    let beside = beside_project(path)?;
    let store = beside.join("project.db");
    if !trusted_dir(&beside, own_uid) {
        return Some(project_use(
            &beside,
            false,
            "another user can change the directories the project is in; name it with `--project` to use it",
        ));
    }
    if !(owned_by(&beside, own_uid) && owned_by(&store, own_uid)) {
        return Some(project_use(
            &beside,
            false,
            "the project belongs to another user; name it with `--project` to use it",
        ));
    }
    let modified = |path: &Path| std::fs::metadata(path).and_then(|metadata| metadata.modified());
    if let (Ok(file), Ok(project)) = (modified(path), modified(&store))
        && file > project
    {
        return Some(project_use(
            &beside,
            false,
            "the project is older than the file: the file changed after the project was last written; `damsel analyze --refresh` makes a new one",
        ));
    }
    Some(project_use(&beside, true, "beside the file"))
}

fn add_trace_project_names(
    report: &mut TraceReport,
    projects: &[PathBuf],
) -> Result<Vec<String>, CliRunError> {
    let mut given = projects
        .iter()
        .map(|project| {
            let dir = resolve_project_dir(project)?;
            let file_name = dir
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".damsel"))
                .map(str::to_string);
            Ok(GivenProject {
                dir,
                file_name,
                used: false,
            })
        })
        .collect::<Result<Vec<_>, CliRunError>>()?;
    let own_uid = KernelSettings::read().effective_uid;

    // Frames by module, so that a project is opened once.
    let mut frames_of: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
    for (event_index, event) in report.events.iter().enumerate() {
        for (frame_index, frame) in event.frames.iter().enumerate() {
            if let (Some(module), Some(_)) = (&frame.module, frame.static_address) {
                frames_of
                    .entry(module.clone())
                    .or_default()
                    .push((event_index, frame_index));
            }
        }
    }
    let mut opened: HashMap<String, Result<OpenedProject<damsel_project::nav::Nav>, String>> =
        HashMap::new();
    let TraceReport {
        modules,
        events,
        notes,
        name_budget,
        ..
    } = report;
    let name_budget = *name_budget;
    let (held, left_out) = frame_names(events);
    let mut names = NameBudget::holding(name_budget, held, left_out);
    for module in modules.iter_mut() {
        let Some(mut project) = trace_project_of(module, &mut given, own_uid) else {
            continue;
        };
        if project.used {
            let opened = opened
                .entry(project.path.clone())
                .or_insert_with(|| open_project(Path::new(&project.path)));
            let named = match opened {
                Ok(opened) => frames_of
                    .get(&module.path)
                    .map_or(&[][..], Vec::as_slice)
                    .iter()
                    .try_for_each(|(event, frame)| {
                        name_frame(opened, &mut events[*event].frames[*frame], &mut names)
                    }),
                Err(error) => Err(error.clone()),
            };
            if let Err(error) = named {
                project.used = false;
                project.detail = Some(format!("the project could not be read: {error}"));
            }
        }
        module.project = Some(project);
    }
    let (_, left_out) = frame_names(events);
    names.finish_with(notes, left_out, |count| {
        damsel_observe::frame_names_left_out_note(count, name_budget)
    });
    Ok(given
        .iter()
        .filter(|project| !project.used)
        .map(|project| match &project.file_name {
            Some(file_name) => format!(
                "project {} was not used: no frame is in a file named `{file_name}` that was read",
                project.dir.display()
            ),
            None => format!(
                "project {} was not used: its directory name does not end in `.damsel`, so the file it is for is not known",
                project.dir.display()
            ),
        })
        .collect())
}

/// (bytes of function names the frames hold, frames whose function
/// name was left out).
fn frame_names(events: &[damsel_observe::EventReport]) -> (u64, usize) {
    let mut held = 0u64;
    let mut left_out = 0;
    for function in events
        .iter()
        .flat_map(|event| event.frames.iter())
        .filter_map(|frame| frame.function.as_ref())
    {
        held += function.name.as_ref().map_or(0, |name| name.len() as u64);
        left_out += usize::from(function.name_left_out);
    }
    (held, left_out)
}

/// Name `frame` with the function of the project that its static
/// address is in. A frame is named by a project once.
fn name_frame<S: FunctionSource>(
    project: &mut OpenedProject<S>,
    frame: &mut FramePlace,
    names: &mut NameBudget,
) -> Result<(), String> {
    let Some(address) = frame.static_address else {
        return Ok(());
    };
    if frame
        .function
        .as_ref()
        .is_some_and(|function| function.source == NameSource::Project)
    {
        return Ok(());
    }
    let held = frame
        .function
        .as_ref()
        .and_then(|function| function.name.as_ref())
        .map_or(0, |name| name.len() as u64);
    if let Some(function) = project.function_of(address, held, names)? {
        frame.function = Some(function);
    }
    Ok(())
}

pub(crate) struct TraceRequest<'a> {
    pub(crate) program: &'a [OsString],
    pub(crate) import: Option<&'a Path>,
    pub(crate) syscalls: &'a [String],
    pub(crate) projects: &'a [PathBuf],
    pub(crate) keep: Option<&'a Path>,
    pub(crate) timeline: usize,
}

pub(crate) fn handle_trace(
    request: TraceRequest<'_>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let json = output_settings.format == output::OutputFormat::Json;
    let (log, info, _dir) = match request.import {
        Some(path) => {
            if !cfg!(target_os = "linux") {
                return Err(map_trace_error(TraceError::UnsupportedPlatform));
            }
            let log = read_logs(path, ParseLimits::default()).map_err(map_trace_error)?;
            let info = RunInfo {
                mode: "import",
                tool: "strace",
                tool_version: None,
                program: Vec::new(),
                syscalls: None,
                stacks: log.events.iter().any(|event| !event.frames.is_empty()),
                exit_status: None,
                logs: Some(path.display().to_string()),
            };
            (log, info, None)
        }
        None => {
            if request.program.is_empty() {
                return Err(CliRunError::invalid_args(
                    "name a program to run after `--`, or a saved log with `--import`",
                ));
            }
            let (log, info, dir) =
                run_strace(request.program, request.syscalls, request.keep, json)?;
            (log, info, Some(dir))
        }
    };
    let mut report = damsel_observe::trace_report(log).map_err(map_trace_error)?;
    let notes = add_trace_project_names(&mut report, request.projects)?;
    report.notes.extend(notes);
    if info.mode == "run" && !info.stacks {
        report.notes.push(
            "this strace was built without stack support, so calls have no callers".to_string(),
        );
    }

    if json {
        let mut value = serde_json::to_value(&report).unwrap_or_default();
        if let Some(object) = value.as_object_mut() {
            object.insert("command".to_string(), "observe trace".into());
            object.insert(
                "run".to_string(),
                serde_json::to_value(&info).unwrap_or_default(),
            );
        }
        println!("{}", project_json(value));
    } else {
        print!("{}", trace_text(&report, &info, request.timeline));
    }
    Ok(())
}

/// `+1.234567` seconds after the first event.
fn time_text(time: Option<u64>, started: Option<u64>) -> String {
    match (time, started) {
        (Some(time), Some(started)) => {
            let micros = time.saturating_sub(started);
            format!("+{}.{:06}", micros / 1_000_000, micros % 1_000_000)
        }
        _ => "        ".to_string(),
    }
}

fn frame_text(frame: &FramePlace) -> String {
    if let Some(memory) = &frame.memory {
        let mapped = memory
            .mapped_by
            .map_or_else(String::new, |event| format!(", mapped by event {event}"));
        return format!(
            "{:#x} in {} memory at {:#x} ({}{}){mapped}",
            frame.value,
            memory.backing.text(),
            memory.start,
            memory.protection.text(),
            if memory.were_writable {
                ", was writable"
            } else {
                ""
            },
        );
    }
    let module = frame
        .module
        .as_deref()
        .and_then(|module| Path::new(module).file_name())
        .map_or_else(
            || "?".to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
    match (&frame.function, frame.static_address) {
        (Some(function), Some(address)) => format!(
            "{} in {module} ({address:#x}) [{}]",
            function_text(function),
            match function.source {
                NameSource::ElfSymbols => "elf symbols",
                NameSource::Project => "project",
            }
        ),
        (None, Some(address)) => format!("{address:#x} in {module} [no name]"),
        _ => match &frame.unresolved {
            Some(unresolved) => format!(
                "{module} offset {:#x} [not placed: {}]",
                frame.value, unresolved.reason
            ),
            None => format!("{module} offset {:#x}", frame.value),
        },
    }
}

fn caller_text(event: &EventReport) -> Option<String> {
    event
        .caller
        .and_then(|index| event.frames.get(index))
        .map(frame_text)
}

fn result_text(result: &CallResult) -> String {
    match result {
        CallResult::Value { text, .. } => text.clone(),
        CallResult::Error { errno, .. } => format!("-1 {errno}"),
        CallResult::NoReturn => "?".to_string(),
        CallResult::Unfinished => "(unfinished)".to_string(),
    }
}

/// At most `limit` characters of `text`, with `...` when cut.
fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let cut: String = text.chars().take(limit).collect();
    format!("{cut}...")
}

fn event_line(index: usize, event: &EventReport, started: Option<u64>) -> String {
    let head = format!(
        "  {index:>6} {} {:>7} ",
        time_text(event.time_us, started),
        event.tid
    );
    match &event.kind {
        EventKind::Call(call) => format!(
            "{head}{}({}) = {}",
            call.name,
            shorten(&call.arguments, 120),
            result_text(&call.result)
        ),
        EventKind::Signal { text } => format!("{head}--- {} ---", shorten(text, 120)),
        EventKind::Exited { code } => format!("{head}+++ exited with {code} +++"),
        EventKind::Killed { signal } => format!("{head}+++ killed by {signal} +++"),
        EventKind::Superseded { by } => {
            format!("{head}+++ superseded by execve in thread {by} +++")
        }
    }
}

/// The text report. Every line goes through `shown`: names, paths,
/// arguments and signal texts come from the traced program and its logs.
fn trace_text(report: &TraceReport, info: &RunInfo, timeline: usize) -> String {
    let text = trace_text_raw(report, info, timeline);
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let (body, end) = line
            .strip_suffix('\n')
            .map_or((line, ""), |body| (body, "\n"));
        out.push_str(&shown(body));
        out.push_str(end);
    }
    out
}

fn trace_text_raw(report: &TraceReport, info: &RunInfo, timeline: usize) -> String {
    let started = report.started_us;
    let mut out = String::new();
    match info.mode {
        "run" => out.push_str(&format!(
            "trace of {} (strace {}; {})\n",
            info.program.join(" "),
            info.tool_version.as_deref().unwrap_or("?"),
            info.exit_status.map_or_else(
                || "ended by a signal".to_string(),
                |code| format!("exit status {code}")
            )
        )),
        _ => out.push_str(&format!(
            "trace from {}\n",
            info.logs.as_deref().unwrap_or("?")
        )),
    }
    if let Some(logs) = info.logs.as_deref().filter(|_| info.mode == "run") {
        out.push_str(&format!("  logs kept in {logs}\n"));
    }
    out.push_str(&format!(
        "  {} events in {} threads\n",
        report.events.len(),
        report.threads.len()
    ));

    out.push_str(&format!("alarms: {}\n", report.alarms.len()));
    for alarm in &report.alarms {
        let kinds: Vec<&str> = alarm
            .kinds
            .iter()
            .map(|kind| match kind {
                damsel_observe::AlarmKind::WritableToExecutable => "writable_to_executable",
                damsel_observe::AlarmKind::WritableAndExecutable => "writable_and_executable",
                damsel_observe::AlarmKind::ExecutableWithoutFile => "executable_without_file",
            })
            .collect();
        out.push_str(&format!(
            "  {}  event {}  {}  thread {}\n",
            kinds.join(", "),
            alarm.event,
            time_text(alarm.time_us, started),
            alarm.tid
        ));
        out.push_str(&format!(
            "    {:#x}-{:#x}  {}{}  {}\n",
            alarm.start,
            alarm.start.saturating_add(alarm.length),
            alarm.protection.text(),
            alarm
                .before
                .as_deref()
                .map_or_else(String::new, |before| format!(" (was {before})")),
            alarm.backing.text()
        ));
        if let Some(mapped_by) = alarm.mapped_by.filter(|mapped| *mapped != alarm.event) {
            out.push_str(&format!("    mapped by event {mapped_by}\n"));
        }
        if let Some(caller) = report.events.get(alarm.event).and_then(caller_text) {
            out.push_str(&format!("    by {caller}\n"));
        }
    }

    if !report.files.is_empty() {
        out.push_str(&format!("files opened: {}\n", report.files.len()));
        for file in &report.files {
            let failed = if file.failed > 0 {
                format!(", {} failed", file.failed)
            } else {
                String::new()
            };
            out.push_str(&format!(
                "  {}  ({} opened{failed}; first at event {})\n",
                file.path, file.opened, file.first_event
            ));
        }
    }
    if !report.endpoints.is_empty() {
        out.push_str(&format!("network: {}\n", report.endpoints.len()));
        for endpoint in &report.endpoints {
            let failed = if endpoint.failed > 0 {
                format!(", {} failed", endpoint.failed)
            } else {
                String::new()
            };
            out.push_str(&format!(
                "  {} {}  ({} times{failed}; first at event {})\n",
                endpoint.call, endpoint.endpoint, endpoint.count, endpoint.first_event
            ));
        }
    }

    let listed = if timeline == 0 {
        report.events.len()
    } else {
        timeline.min(report.events.len())
    };
    out.push_str(&format!("timeline: {} events\n", report.events.len()));
    for (index, event) in report.events.iter().enumerate().take(listed) {
        out.push_str(&event_line(index, event, started));
        out.push('\n');
        if let Some(caller) = caller_text(event) {
            out.push_str(&format!("           from {caller}\n"));
        }
    }
    if listed < report.events.len() {
        out.push_str(&format!(
            "  ... {} more events; `--timeline 0` shows all, `--json` gives every event and frame\n",
            report.events.len() - listed
        ));
    }

    let unplaced: Vec<&TraceModule> = report
        .modules
        .iter()
        .filter(|module| module.state != "read")
        .collect();
    let with_project: Vec<&TraceModule> = report
        .modules
        .iter()
        .filter(|module| module.project.is_some())
        .collect();
    if !unplaced.is_empty() || !with_project.is_empty() {
        out.push_str("modules:\n");
        for module in &with_project {
            let project = module.project.as_ref().expect("project");
            out.push_str(&format!(
                "  {}  project {} ({})\n",
                module.path,
                project.path,
                if project.used {
                    project.detail.as_deref().unwrap_or("used")
                } else {
                    project.detail.as_deref().unwrap_or("not used")
                }
            ));
        }
        for module in unplaced {
            out.push_str(&format!(
                "  {}  {}: {}\n",
                module.path,
                module.state,
                module.detail.as_deref().unwrap_or("")
            ));
        }
    }
    for note in &report.notes {
        out.push_str(&format!("note: {note}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{frame_names, name_frame};
    use crate::commands::observe::{FunctionSource, NameBudget, OpenedProject};
    use damsel_observe::strace::EventKind;
    use damsel_observe::{
        EventReport, FUNCTION_NAME_BUDGET, FramePlace, FunctionName, NameSource,
        frame_names_left_out_note,
    };
    use std::cell::Cell;
    use std::rc::Rc;

    /// A project with one function, which starts at 0x1000 and holds
    /// every address; it counts what it is asked.
    struct OneFunction {
        name: String,
        starts_asked: Rc<Cell<usize>>,
        names_asked: Rc<Cell<usize>>,
    }

    impl FunctionSource for OneFunction {
        fn start_of(&self, _address: u64) -> Result<Option<u64>, String> {
            self.starts_asked.set(self.starts_asked.get() + 1);
            Ok(Some(0x1000))
        }

        fn name_of(&self, _start: u64) -> Result<Option<String>, String> {
            self.names_asked.set(self.names_asked.get() + 1);
            Ok(Some(self.name.clone()))
        }
    }

    const MIB: usize = 1 << 20;

    /// `count` calls of one frame each, at static addresses 0x1010,
    /// 0x1011 and so on, `distinct` different ones in all. The first
    /// `named` hold `symbol` from the symbol table; for the others the
    /// report left that name out.
    fn events(count: u32, distinct: u32, named: u32, symbol: &str) -> Vec<EventReport> {
        (0..count)
            .map(|index| {
                let offset = 0x10 + u64::from(index % distinct);
                EventReport {
                    tid: 1,
                    time_us: Some(u64::from(index)),
                    kind: EventKind::Exited { code: 0 },
                    frames: vec![FramePlace {
                        module: Some("/opt/app".to_string()),
                        tool_symbol: None,
                        value: 0x1000 + offset,
                        static_address: Some(0x1000 + offset),
                        function: Some(FunctionName {
                            name: (index < named).then(|| symbol.to_string()),
                            address: 0x1000,
                            offset,
                            source: NameSource::ElfSymbols,
                            name_left_out: index >= named,
                        }),
                        memory: None,
                        unresolved: None,
                    }],
                    frames_dropped: 0,
                    caller: Some(0),
                    memory: None,
                }
            })
            .collect()
    }

    #[test]
    fn the_frames_of_a_trace_ask_a_project_once_for_each_address_and_function() {
        // 100 calls from 10 addresses of one function. The report came
        // with 64 names of 1 MiB kept and 36 left out; the project has
        // the function under a name as long.
        let symbol = "s".repeat(MIB);
        let mut events = events(100, 10, 64, &symbol);
        let mut notes = vec![
            "another note".to_string(),
            frame_names_left_out_note(36, FUNCTION_NAME_BUDGET),
        ];
        let (held, left_out) = frame_names(&events);
        assert_eq!((held, left_out), (64 * MIB as u64, 36));
        let mut names = NameBudget::holding(FUNCTION_NAME_BUDGET, held, left_out);
        let (starts_asked, names_asked) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let mut project = OpenedProject::new(OneFunction {
            name: "p".repeat(MIB),
            starts_asked: starts_asked.clone(),
            names_asked: names_asked.clone(),
        });
        for event in &mut events {
            name_frame(&mut project, &mut event.frames[0], &mut names).expect("named");
        }
        // A second module with the same frames names nothing again.
        for event in &mut events {
            name_frame(&mut project, &mut event.frames[0], &mut names).expect("named");
        }
        assert_eq!((starts_asked.get(), names_asked.get()), (10, 1));
        let (held, left_out) = frame_names(&events);
        assert_eq!((held, left_out), (64 * MIB as u64, 36));
        assert!(events.iter().all(|event| {
            event.frames[0]
                .function
                .as_ref()
                .is_some_and(|function| function.source == NameSource::Project)
        }));
        names.finish_with(&mut notes, left_out, |count| {
            frame_names_left_out_note(count, FUNCTION_NAME_BUDGET)
        });
        assert_eq!(
            notes,
            vec![
                "another note".to_string(),
                frame_names_left_out_note(36, FUNCTION_NAME_BUDGET)
            ]
        );

        // With a short name every frame is named and the note goes.
        let mut events = self::events(100, 10, 64, &symbol);
        let mut notes = vec![frame_names_left_out_note(36, FUNCTION_NAME_BUDGET)];
        let (held, left_out) = frame_names(&events);
        let mut names = NameBudget::holding(FUNCTION_NAME_BUDGET, held, left_out);
        let mut project = OpenedProject::new(OneFunction {
            name: "parse".to_string(),
            starts_asked: Rc::new(Cell::new(0)),
            names_asked: Rc::new(Cell::new(0)),
        });
        for event in &mut events {
            name_frame(&mut project, &mut event.frames[0], &mut names).expect("named");
        }
        let (held, left_out) = frame_names(&events);
        assert_eq!((held, left_out), (500, 0));
        names.finish_with(&mut notes, left_out, |count| {
            frame_names_left_out_note(count, FUNCTION_NAME_BUDGET)
        });
        assert!(notes.is_empty(), "{notes:?}");
    }
}
