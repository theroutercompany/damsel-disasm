//! `damsel observe`: a running process in the terms of the static
//! analysis.
//!
//! The collection is `damsel-observe`. This module adds what belongs to
//! the command line: the names a project has for the functions of a
//! module, and the text output.

use super::common::{
    AnalysisProjectMetaShim, CliRunError, analyzer_version, project_dir_for, project_json,
    resolve_project_dir,
};
use crate::output;
use clap::{Args, Subcommand};
use damsel_observe::{
    Access, FunctionName, KernelSettings, ModuleReport, NameSource, ObserveError, ProcessReport,
    ProjectUse, RegionNote, ThreadReport, ThreadState, ToolReport, ToolState,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Args)]
#[group(id = "Observe")]
#[command(
    about = "Observe a running process (Linux)",
    long_about = "Observe a running process in the terms of the static analysis.\n\n`observe snapshot <PID>` reads the memory map and the threads of a process once and places every waiting thread in a module and a function. `observe check` reports which tracing tools are installed and what the kernel settings allow this user to observe.\n\nLinux only. Nothing is changed in the observed process, and no kernel setting is changed."
)]
pub(crate) struct ObserveArgs {
    #[command(subcommand)]
    pub(crate) command: ObserveCommand,
}

#[derive(Debug, Subcommand)]
pub(crate) enum ObserveCommand {
    /// One snapshot of a running process: modules, threads, memory
    #[command(
        long_about = "One snapshot of a running process: its modules, its threads, and a summary of its memory.\n\nEvery mapped file is listed as a module with its extent, its load bias, and whether the file now at that path is the file that is mapped. Only a regular file is opened. The memory map is read up to 256 MiB; a path over 16 KiB, or past 64 MiB of paths, is left out and no file is read for it; the notes say so. A file that was deleted or replaced on disk is listed with that reason, and nothing is placed in it. A module file over 1 GiB is listed as over the limit and not read, and so is a file that would take the files read for one snapshot past 4 GiB. The symbol tables kept for one snapshot stay within 1 GiB: a file past that, or one whose symbol table claims more names than the file can hold, is listed without symbols, and addresses in it are placed without a function name.\n\nEvery thread is listed with its state and CPU time. For a thread that waits in a system call the output gives the call number and the place it was called from: module, static address, and function. The function name comes from the project beside the module (`<file>.damsel`), when it belongs to this user and no other user can change the directories it is in, or from a project given with `--project`, and otherwise from the symbol table of the file. The output says which.\n\nThe memory summary lists the mappings that can be written and executed, and the executable mappings with no file on disk behind them.\n\nReads `/proc/<PID>` only: the process is not stopped and no tracer is attached. Where the kernel hides thread positions from this user, `observe check` says why.\n\nExit codes:\n  0 => success\n  1 => typed command error (`process_not_found`, `permission_denied`, `unsupported_platform`, `project_not_found`)\n  2 => argument parsing failure"
    )]
    Snapshot {
        /// Process id
        pid: u32,
        /// Project to take function names from, for the module with the
        /// project's file name; may be given more than once
        #[arg(long = "project", value_name = "PROJECT")]
        projects: Vec<PathBuf>,
    },
    /// Report the tracing tools installed and what the kernel allows
    #[command(
        long_about = "Report what this machine allows for observation.\n\nLists the tracing tools found on `PATH` with their versions (strace, perf, bpftrace, gdb, lldb, frida, valgrind, rr, uftrace), the kernel settings `kernel.perf_event_paranoid` and `kernel.yama.ptrace_scope`, the rights of this user, and from those what may be observed and the command that allows what is refused. Inside a user namespace other than the initial one (a rootless container, `unshare -r`) the capabilities of this process count for the processes of that namespace only.\n\nRuns nothing but each tool with its version flag. Changes no setting. Exits with 0 whatever it finds."
    )]
    Check,
}

pub(crate) fn handle_observe(
    command: ObserveCommand,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    match command {
        ObserveCommand::Snapshot { pid, projects } => {
            handle_snapshot(pid, &projects, output_settings)
        }
        ObserveCommand::Check => {
            handle_check(output_settings);
            Ok(())
        }
    }
}

fn map_observe_error(error: ObserveError) -> CliRunError {
    let message = error.to_string();
    match error {
        ObserveError::UnsupportedPlatform => CliRunError::command("unsupported_platform", message),
        ObserveError::ProcessNotFound { .. } => CliRunError::command("process_not_found", message),
        ObserveError::PermissionDenied { .. } => CliRunError::command(
            "permission_denied",
            format!(
                "{message}: the process belongs to another user, or the kernel restricts who may inspect it; `damsel observe check` reports what this user may read"
            ),
        ),
        ObserveError::Io { .. } => CliRunError::command("observe_read_error", message),
        ObserveError::Parse(_) => CliRunError::command("observe_parse_error", message),
    }
}

/// A project named with `--project`.
struct GivenProject {
    dir: PathBuf,
    /// Name of the file the project is for: the directory name without
    /// `.damsel`.
    file_name: Option<String>,
    used: bool,
}

/// How far a project is known to describe the mapped file. A project
/// does not record the identity of the file it was made from yet, so
/// the match is by path or by file name.
const IDENTITY_UNVERIFIED: &str = "unverified";

fn same_file_on_disk(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(a), std::fs::metadata(b)) {
            (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        false
    }
}

/// Whether `path` itself (a link is not followed) belongs to user `uid`.
fn owned_by(path: &Path, uid: Option<u32>) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::symlink_metadata(path), uid) {
            (Ok(metadata), Some(uid)) => metadata.uid() == uid,
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, uid);
        false
    }
}

/// Whether no user but `uid` and root can change what `dir` names: `dir`
/// is absolute and in plain form, and every directory from the root
/// down to it is a directory (not a link), belongs to one of them and
/// is writable by no one else. Two exceptions: a directory on the way
/// that is sticky (`/tmp`), where others may add entries but not rename
/// or remove ours; and a directory of a user other than root, without
/// an ACL, that only the user's private group can write (umask 002 with
/// user private groups). The project directory itself is never open to
/// others. A project is opened by its path some time after it was
/// looked at; in a directory another user can change, that user could
/// put another project there in between.
pub(crate) fn trusted_dir(dir: &Path, uid: Option<u32>) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Some(uid) = uid else {
            return false;
        };
        // The path as given, not looked up again: a link anywhere on it
        // is not a directory to `symlink_metadata`, so it is refused.
        // The path must be in its plain form: `..` could leave the
        // directories judged, and a trailing `/` or `/.` would follow a
        // link at the end.
        let plain: PathBuf = dir.components().collect();
        if !dir.is_absolute()
            || plain.as_os_str() != dir.as_os_str()
            || dir
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            return false;
        }
        // A directory of the user that only the user's private group can
        // write is the user's alone (umask 002 with user private groups).
        let mut files: Option<(String, String)> = None;
        let mut private_to_user = |gid: u32| {
            let (passwd, group) = files.get_or_insert_with(|| {
                let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
                (read("/etc/passwd"), read("/etc/group"))
            });
            private_group(gid, uid, passwd, group)
        };
        dir.ancestors().enumerate().all(|(depth, component)| {
            std::fs::symlink_metadata(component).is_ok_and(|metadata| {
                let owner = metadata.uid();
                if !metadata.is_dir() || (owner != uid && owner != 0) {
                    return false;
                }
                let mode = metadata.mode();
                // Root has no private group of a login user: a group-writable
                // directory of root is one an ACL or an administrator
                // opened. With an ACL the group bits are its mask, and
                // the users it names are not in the group.
                let group_ok = mode & 0o020 == 0
                    || (uid != 0
                        && owner == uid
                        && !has_acl(component)
                        && private_to_user(metadata.gid()));
                let closed = group_ok && mode & 0o002 == 0;
                // Sticky directories (`/tmp`) on the way are fine: others
                // may add entries there but not rename or remove ours.
                // The project directory itself is never open to others.
                closed || (depth > 0 && mode & 0o1000 != 0)
            })
        })
    }
    #[cfg(not(unix))]
    {
        let _ = (dir, uid);
        false
    }
}

/// Whether `path` itself (a link is not followed) has an access ACL.
/// Anything but a clear "no" counts as yes.
fn has_acl(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return true;
        };
        // SAFETY: both strings are NUL-terminated and live for the call;
        // a null buffer of size 0 asks only for the size.
        let size = unsafe {
            libc::lgetxattr(
                path.as_ptr(),
                c"system.posix_acl_access".as_ptr(),
                std::ptr::null_mut(),
                0,
            )
        };
        if size >= 0 {
            return true;
        }
        let error = std::io::Error::last_os_error().raw_os_error();
        !matches!(error, Some(libc::ENODATA) | Some(libc::ENOTSUP))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        true
    }
}

/// Whether group `gid` is the private group of user `uid`, from the
/// text of `/etc/passwd` and `/etc/group`.
///
/// It is private when it is named after the user, lists no members, and
/// is no other user's primary group. A user or group missing from the
/// files (one served by a directory service) gives false.
pub(crate) fn private_group(gid: u32, uid: u32, passwd: &str, group: &str) -> bool {
    // name:password:id:...
    fn entries(text: &str) -> Vec<Vec<&str>> {
        text.lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| line.split(':').collect::<Vec<_>>())
            .filter(|fields| fields.len() >= 4)
            .collect()
    }
    let users = entries(passwd);
    let Some(user) = users
        .iter()
        .find(|fields| fields[2].parse::<u32>() == Ok(uid))
    else {
        return false;
    };
    // Every entry with the number counts: the system takes members
    // from all of them.
    let groups = entries(group);
    let mut named = groups
        .iter()
        .filter(|fields| fields[2].parse::<u32>() == Ok(gid))
        .peekable();
    if named.peek().is_none() {
        return false;
    }
    let only_the_user = named.all(|entry| entry[0] == user[0] && entry[3].trim().is_empty());
    let others_primary = users.iter().any(|fields| {
        fields[2].parse::<u32>() != Ok(uid) && fields[3].parse::<u32>() == Ok(gid)
    });
    only_the_user && !others_primary
}

/// The project directory beside the file at `path`, when it holds a
/// project.
///
/// The directory is taken by its real path, links resolved: that path
/// is the one `trusted_dir` judges, and the one opened. A link on the
/// way, in a directory of the observed program's owner, could otherwise
/// point at a project that passes the check and then at another one.
pub(crate) fn beside_project(path: &Path) -> Option<PathBuf> {
    let beside = std::fs::canonicalize(project_dir_for(path)).ok()?;
    // The path is carried as text and opened from that text: a path
    // that is not UTF-8 would be opened as another one.
    beside.to_str()?;
    beside.join("project.db").is_file().then_some(beside)
}

/// Text that the observed process or its files chose, made safe to
/// print on a terminal: control characters (escape sequences, carriage
/// returns, newlines) and the characters that reorder text on screen
/// are written as escapes, and a backslash as two, so that an escape
/// in the text itself does not read as one of these.
pub(crate) fn shown(text: &str) -> std::borrow::Cow<'_, str> {
    let unsafe_char = |character: char| {
        character.is_control()
            || matches!(
                character,
                '\\'
                    | '\u{61c}'
                    | '\u{200e}'
                    | '\u{200f}'
                    | '\u{2028}'
                    | '\u{2029}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
            )
    };
    if !text.chars().any(unsafe_char) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for character in text.chars() {
        if character == '\\' {
            out.push_str("\\\\");
        } else if unsafe_char(character) {
            if (character as u32) < 0x80 {
                out.push_str(&format!("\\x{:02x}", character as u32));
            } else {
                out.push_str(&format!("\\u{{{:x}}}", character as u32));
            }
        } else {
            out.push(character);
        }
    }
    std::borrow::Cow::Owned(out)
}

/// The project to ask for the names of `module`, and what to say when
/// it is not used after all.
///
/// A project named with `--project` is used for the module with its
/// file name. Otherwise the project beside the module is used when it
/// belongs to user `own_uid` and is not older than the file.
fn project_of(
    module: &ModuleReport,
    given: &mut [GivenProject],
    own_uid: Option<u32>,
) -> Option<ProjectUse> {
    let opened_at = module.opened_at.as_deref()?;
    if !module.image {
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
    // The path of the memory map is a path of the observed process. A
    // project beside that path here is about the mapped file only when
    // the path names the same file here.
    if !same_file_on_disk(path, Path::new(opened_at)) {
        return None;
    }
    // The directory of the observed program belongs to whoever runs
    // that program. A project found there is opened, and its index is
    // written, with the rights of this process: only a project of this
    // user is taken without being named.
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

/// Open the navigation index of the project at `project_dir`. This
/// builds the index when it is missing or stale.
fn open_project(project_dir: &Path) -> Result<damsel_project::nav::Nav, String> {
    use damsel_project::{Create, open_store};

    let meta = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(&project_dir.join("project.db"), Create::Existing, &meta)
        .map_err(|error| error.to_string())?;
    let (nav, _) = damsel_project::nav::open(&store).map_err(|error| error.to_string())?;
    Ok(nav)
}

/// Name the threads at `placed` with the functions of a project: the
/// recovered function that contains the address, under the name the
/// analyst gave it.
fn apply_project_names(
    nav: &damsel_project::nav::Nav,
    placed: &[usize],
    threads: &mut [ThreadReport],
    names: &mut NameBudget,
) -> Result<(), String> {
    name_threads(
        placed,
        threads,
        names,
        |address| {
            nav.function_containing(address)
                .map_err(|error| error.to_string())
        },
        |start| {
            Ok(nav
                .function_at(start)
                .map_err(|error| error.to_string())?
                .and_then(|function| function.name))
        },
    )
}

/// What is left of the bytes of function names one report may hold, and
/// how many names were left out for it.
pub(crate) struct NameBudget {
    left: u64,
    dropped: usize,
}

impl NameBudget {
    /// The budget of a report whose threads already hold the names they
    /// hold.
    pub(crate) fn after(threads: &[ThreadReport]) -> Self {
        let held: u64 = threads.iter().map(held_name).sum();
        Self {
            left: damsel_observe::FUNCTION_NAME_BUDGET.saturating_sub(held),
            dropped: 0,
        }
    }

    /// `name`, when it fits in what is left.
    fn take(&mut self, name: &str) -> Option<String> {
        let bytes = name.len() as u64;
        if bytes > self.left {
            self.dropped += 1;
            return None;
        }
        self.left -= bytes;
        Some(name.to_string())
    }
}

/// Bytes of the function name `thread` holds.
fn held_name(thread: &ThreadReport) -> u64 {
    thread
        .place
        .as_ref()
        .and_then(|place| place.function.as_ref()?.name.as_ref())
        .map_or(0, |name| name.len() as u64)
}

/// What a project says of the name of one function, kept for the
/// threads after the first one in it.
enum KnownName {
    /// The project has no name for it.
    Unnamed,
    /// Its name. The first thread in the function took it from the
    /// budget, so the names kept here are never more than the budget.
    Named(String),
    /// Its name did not fit in what was left of the budget, and was not
    /// kept.
    LeftOut,
}

/// Name the threads at `placed` with the function their static address
/// is in: `start_of` gives the start of that function, and `name_of` the
/// name of the function that starts there.
fn name_threads(
    placed: &[usize],
    threads: &mut [ThreadReport],
    names: &mut NameBudget,
    mut start_of: impl FnMut(u64) -> Result<Option<u64>, String>,
    mut name_of: impl FnMut(u64) -> Result<Option<String>, String>,
) -> Result<(), String> {
    // The observed process chooses where its threads wait, so nothing
    // kept here grows with a name for each address: an address keeps
    // the start of its function, and a function keeps its name once.
    // The project is read once for a name, however many threads are in
    // the function and whether the name fits or not; each thread gets a
    // copy while the budget lasts.
    let mut starts: HashMap<u64, Option<u64>> = HashMap::new();
    let mut known: HashMap<u64, KnownName> = HashMap::new();
    for index in placed {
        let held = held_name(&threads[*index]);
        let Some(place) = threads[*index].place.as_mut() else {
            continue;
        };
        let Some(address) = place.static_address else {
            continue;
        };
        let start = match starts.get(&address) {
            Some(start) => *start,
            None => {
                let start = start_of(address)?;
                starts.insert(address, start);
                start
            }
        };
        let Some(start) = start else {
            continue;
        };
        let read = if known.contains_key(&start) {
            None
        } else {
            Some(name_of(start)?)
        };
        // The name this thread held goes back to the budget.
        names.left = names.left.saturating_add(held);
        let name = match read {
            Some(None) => {
                known.insert(start, KnownName::Unnamed);
                None
            }
            Some(Some(name)) => match names.take(&name) {
                Some(copy) => {
                    known.insert(start, KnownName::Named(name));
                    Some(copy)
                }
                None => {
                    known.insert(start, KnownName::LeftOut);
                    None
                }
            },
            None => match known.get(&start) {
                Some(KnownName::Named(name)) => names.take(name),
                Some(KnownName::LeftOut) => {
                    names.dropped += 1;
                    None
                }
                Some(KnownName::Unnamed) | None => None,
            },
        };
        place.function = Some(FunctionName {
            name,
            address: start,
            offset: address - start,
            source: NameSource::Project,
        });
    }
    Ok(())
}

fn add_project_names(report: &mut ProcessReport, projects: &[PathBuf]) -> Result<(), CliRunError> {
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
    let ProcessReport {
        modules, threads, ..
    } = report;
    // The observed process chooses how many modules and threads there
    // are: the threads are sorted by module once, and a project is
    // opened once however many modules it is used for.
    let mut placed: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, thread) in threads.iter().enumerate() {
        if let Some(place) = &thread.place
            && let (Some(module), Some(_)) = (&place.module, place.static_address)
        {
            placed.entry(module.clone()).or_default().push(index);
        }
    }
    let mut opened: HashMap<String, Result<damsel_project::nav::Nav, String>> = HashMap::new();
    let mut names = NameBudget::after(threads);
    for module in modules.iter_mut() {
        let Some(mut project) = project_of(module, &mut given, own_uid) else {
            continue;
        };
        if project.used {
            let named = match opened
                .entry(project.path.clone())
                .or_insert_with(|| open_project(Path::new(&project.path)))
            {
                Ok(nav) => apply_project_names(
                    nav,
                    placed.get(&module.path).map_or(&[], Vec::as_slice),
                    threads,
                    &mut names,
                ),
                Err(error) => Err(error.clone()),
            };
            if let Err(error) = named {
                project.used = false;
                project.detail = Some(format!("the project could not be read: {error}"));
            }
        }
        module.project = Some(project);
    }

    if names.dropped > 0 {
        report.notes.push(format!(
            "{} function names from projects left out: the names of one snapshot are limited to {} MiB in all; those threads show the function's address",
            names.dropped,
            damsel_observe::FUNCTION_NAME_BUDGET >> 20
        ));
    }
    for project in given.iter().filter(|project| !project.used) {
        report.notes.push(match &project.file_name {
            Some(file_name) => format!(
                "project {} was not used: no file named `{file_name}` is mapped and readable in this process",
                project.dir.display()
            ),
            None => format!(
                "project {} was not used: its directory name does not end in `.damsel`, so the file it is for is not known",
                project.dir.display()
            ),
        });
    }
    Ok(())
}

fn handle_snapshot(
    pid: u32,
    projects: &[PathBuf],
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let mut report = damsel_observe::report(pid).map_err(map_observe_error)?;
    add_project_names(&mut report, projects)?;

    if output_settings.format == output::OutputFormat::Json {
        let mut value = serde_json::to_value(&report).unwrap_or_default();
        if let Some(object) = value.as_object_mut() {
            object.insert("command".to_string(), "observe snapshot".into());
        }
        println!("{}", project_json(value));
    } else {
        print!("{}", snapshot_text(&report));
    }
    Ok(())
}

/// A byte count in the largest binary unit that keeps it above 1.
fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

fn state_text(state: ThreadState) -> String {
    match state {
        ThreadState::Running => "running".to_string(),
        ThreadState::Sleeping => "sleeping".to_string(),
        ThreadState::Uninterruptible => "uninterruptible".to_string(),
        ThreadState::Stopped => "stopped".to_string(),
        ThreadState::TracingStop => "tracing stop".to_string(),
        ThreadState::Zombie => "zombie".to_string(),
        ThreadState::Dead => "dead".to_string(),
        ThreadState::Idle => "idle".to_string(),
        ThreadState::Other(letter) => format!("state {letter}"),
    }
}

fn function_text(function: &FunctionName) -> String {
    let name = function
        .name
        .clone()
        .unwrap_or_else(|| format!("sub_{:x}", function.address));
    format!("{}+{:#x}", shown(&name), function.offset)
}

fn place_text(thread: &ThreadReport) -> Option<String> {
    let Some(place) = &thread.place else {
        return match thread.activity {
            "unknown" => Some("position not shown by the kernel".to_string()),
            _ => None,
        };
    };
    let address = thread.program_counter.unwrap_or_default();
    if let Some(unresolved) = &place.unresolved {
        return Some(format!(
            "at {address:#x}  not placed ({}): {}",
            unresolved.reason,
            shown(&unresolved.detail)
        ));
    }
    let module = shown(place.module.as_deref().unwrap_or("?"));
    let static_address = place.static_address.unwrap_or_default();
    Some(match &place.function {
        Some(function) => format!(
            "at {} in {module} ({static_address:#x})  [{}]",
            function_text(function),
            match function.source {
                NameSource::ElfSymbols => "elf symbols",
                NameSource::Project => "project",
            }
        ),
        None => format!("at {static_address:#x} in {module}  [no name]"),
    })
}

fn region_lines(out: &mut String, title: &str, regions: &[RegionNote]) {
    if regions.is_empty() {
        out.push_str(&format!("  {title}: none\n"));
        return;
    }
    out.push_str(&format!("  {title}: {}\n", regions.len()));
    for region in regions {
        out.push_str(&format!(
            "    {:#x}-{:#x}  {}  {}  {}\n",
            region.start,
            region.end,
            region.permissions,
            size_text(region.end.saturating_sub(region.start)),
            shown(&region.backing)
        ));
    }
}

fn snapshot_text(report: &ProcessReport) -> String {
    let mut out = format!("process {} {}\n", report.pid, shown(&report.name));
    if let Some(executable) = &report.executable {
        out.push_str(&format!("  executable: {}\n", shown(executable)));
    }

    out.push_str(&format!("threads: {}\n", report.threads.len()));
    for thread in &report.threads {
        let mut line = format!(
            "  {}  {}  {}  cpu ticks {} user {} system",
            thread.tid,
            shown(&thread.name),
            state_text(thread.state),
            thread.user_ticks,
            thread.system_ticks
        );
        if let Some(number) = thread.syscall {
            line.push_str(&format!("  syscall {number}"));
        }
        out.push_str(&line);
        out.push('\n');
        if let Some(place) = place_text(thread) {
            out.push_str(&format!("      {place}\n"));
        }
    }

    out.push_str(&format!("modules: {}\n", report.modules.len()));
    for module in &report.modules {
        out.push_str(&format!("  {}\n", shown(&module.path)));
        let mut line = format!(
            "      {:#x}-{:#x}  {} in {} mappings",
            module.start,
            module.end,
            size_text(module.mapped_bytes),
            module.mappings
        );
        match module.load_biases.as_slice() {
            [] => {}
            [bias] => line.push_str(&format!("  bias {bias:#x}")),
            several => line.push_str(&format!(
                "  loaded {} times, biases {}",
                several.len(),
                several
                    .iter()
                    .map(|bias| format!("{bias:#x}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            )),
        }
        line.push_str(match module.file {
            damsel_observe::FileState::Same => "  file same",
            damsel_observe::FileState::Replaced => "  file replaced",
            damsel_observe::FileState::Deleted => "  file deleted",
            damsel_observe::FileState::Unreadable => "  file unreadable",
            damsel_observe::FileState::OverLimit => "  file over limit",
        });
        if module.image {
            line.push_str(&format!("  {} symbols", module.symbols));
        }
        out.push_str(&line);
        out.push('\n');
        if let Some(detail) = &module.detail {
            out.push_str(&format!("      {}\n", shown(detail)));
        }
        if let Some(project) = &module.project {
            out.push_str(&format!(
                "      project {} ({}, identity {})\n",
                shown(&project.path),
                if project.used { "used" } else { "not used" },
                project.identity
            ));
            if let Some(detail) = project.detail.as_deref().filter(|_| !project.used) {
                out.push_str(&format!("      {}\n", shown(detail)));
            }
        }
    }

    let memory = &report.memory;
    out.push_str(&format!(
        "memory: {} mapped\n",
        size_text(memory.total_bytes)
    ));
    out.push_str(&format!(
        "  file {}  heap {}  stack {}  anonymous {}  kernel {}  other {}\n",
        size_text(memory.file_bytes),
        size_text(memory.heap_bytes),
        size_text(memory.stack_bytes),
        size_text(memory.anonymous_bytes),
        size_text(memory.kernel_bytes),
        size_text(memory.other_bytes)
    ));
    region_lines(
        &mut out,
        "writable and executable",
        &memory.writable_executable,
    );
    region_lines(
        &mut out,
        "executable with no file on disk",
        &memory.executable_without_file,
    );

    if !report.notes.is_empty() {
        out.push_str("notes:\n");
        for note in &report.notes {
            out.push_str(&format!("  {}\n", shown(note)));
        }
    }
    out
}

fn handle_check(output_settings: &output::OutputSettings) {
    let tools = damsel_observe::check_tools(std::env::var_os("PATH").as_deref());
    let settings = KernelSettings::read();
    let collector = cfg!(target_os = "linux");
    let access = collector.then(|| damsel_observe::access(&settings));

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "observe check",
            "platform": { "os": std::env::consts::OS, "collector": collector },
            "tools": tools,
            "kernel": settings,
            "access": access,
        });
        println!("{}", project_json(value));
    } else {
        print!("{}", check_text(&tools, &settings, access.as_ref()));
    }
}

fn check_text(tools: &[ToolReport], settings: &KernelSettings, access: Option<&Access>) -> String {
    let mut out = String::from("tools:\n");
    for tool in tools {
        let state = match tool.state {
            ToolState::Found => shown(tool.version.as_deref().unwrap_or_default()).into_owned(),
            ToolState::Missing => "missing".to_string(),
            ToolState::Unusable => "unusable".to_string(),
        };
        out.push_str(&format!("  {:<9} {:<9} ", tool.name, state));
        match tool.state {
            ToolState::Found => {
                out.push_str(&format!(
                    "{}\n                      for: {}\n",
                    shown(tool.path.as_deref().unwrap_or("?")),
                    tool.purpose
                ));
            }
            ToolState::Missing => {
                out.push_str(&format!(
                    "{}\n                      for: {}\n",
                    tool.install_hint, tool.purpose
                ));
            }
            ToolState::Unusable => {
                out.push_str(&format!(
                    "{}: {}\n                      {}\n                      for: {}\n",
                    shown(tool.path.as_deref().unwrap_or("?")),
                    shown(tool.detail.as_deref().unwrap_or("no version")),
                    tool.install_hint,
                    tool.purpose
                ));
            }
        }
    }

    let Some(access) = access else {
        out.push_str(&format!(
            "no collector for {} yet: `damsel observe` reads Linux processes only\n",
            std::env::consts::OS
        ));
        return out;
    };

    let setting = |value: Option<String>| value.unwrap_or_else(|| "not present".to_string());
    out.push_str("kernel:\n");
    out.push_str(&format!(
        "  kernel.perf_event_paranoid = {}\n",
        setting(settings.perf_event_paranoid.map(|value| value.to_string()))
    ));
    out.push_str(&format!(
        "  kernel.yama.ptrace_scope = {}\n",
        setting(settings.ptrace_scope.map(|value| value.to_string()))
    ));
    out.push_str(&format!(
        "  effective user id = {}  capabilities = {}\n",
        setting(settings.effective_uid.map(|value| value.to_string())),
        setting(settings.capabilities.map(|value| format!("{value:#x}")))
    ));
    out.push_str(&format!(
        "  user namespace = {}\n",
        match settings.initial_user_namespace {
            Some(true) => "the initial one",
            Some(false) => "not the initial one: capabilities hold inside it only",
            None => "not known",
        }
    ));

    out.push_str(&format!(
        "tier: {}\n",
        match access.tier {
            damsel_observe::Tier::Unprivileged => "unprivileged",
            damsel_observe::Tier::Privileged => "privileged",
        }
    ));
    for ability in &access.abilities {
        out.push_str(&format!(
            "  {}  {}\n       {}\n",
            if ability.allowed { "yes" } else { "no " },
            ability.what,
            ability.reason
        ));
        if let Some(unlock) = &ability.unlock {
            out.push_str(&format!("       to allow it: {unlock}\n"));
        }
    }
    if let Some(next) = &access.next_tier {
        out.push_str(&format!("next tier: {next}\n"));
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::{beside_project, owned_by, private_group, shown, trusted_dir};

    #[test]
    fn text_that_could_drive_a_terminal_is_escaped() {
        assert_eq!(shown("/usr/lib/libc.so.6"), "/usr/lib/libc.so.6");
        assert_eq!(shown("a\x1b[2Kb"), "a\\x1b[2Kb");
        assert_eq!(shown("a\nb\rc\x7f"), "a\\x0ab\\x0dc\\x7f");
        assert_eq!(shown("\u{9b}31m"), "\\u{9b}31m");
        assert_eq!(shown("abc\u{202e}fed"), "abc\\u{202e}fed");
        assert_eq!(shown("café"), "café");
        // An escape in the name itself does not pass for one of ours,
        // and the Arabic letter mark reorders text too.
        assert_eq!(shown("a\\x1b"), "a\\\\x1b");
        assert_eq!(shown("a\u{61c}b"), "a\\u{61c}b");
        assert_eq!(shown("a\u{2028}b"), "a\\u{2028}b");
    }

    #[test]
    fn a_directory_others_can_write_is_not_trusted_unless_sticky() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let base = std::env::temp_dir().join(format!(
            "damsel-observe-trust-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let open = base.join("open");
        let project = open.join("app.damsel");
        std::fs::create_dir_all(&project).expect("create");
        for dir in [&base, &open, &project] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        let own = std::fs::metadata(&project).expect("metadata").uid();
        if !trusted_dir(&base, Some(own)) {
            // The temporary directory itself is not trusted here (for
            // example another user's); nothing below it can be.
            std::fs::remove_dir_all(&base).expect("remove");
            return;
        }
        assert!(trusted_dir(&project, Some(own)));
        assert!(!trusted_dir(&project, None));

        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).expect("chmod");
        assert!(!trusted_dir(&project, Some(own)));
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o1777)).expect("chmod");
        assert!(trusted_dir(&project, Some(own)));

        // The project directory itself is never open to others, sticky
        // or not: another user could add files beside the store.
        std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o1777))
            .expect("chmod");
        assert!(!trusted_dir(&project, Some(own)));
        std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o755)).expect("chmod");

        // A link is never trusted, even to a trusted directory, and
        // neither is a path that ends in one with `/` or `/.`.
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let link = base.join("link");
        std::os::unix::fs::symlink(&project, &link).expect("link");
        assert!(trusted_dir(&project, Some(own)));
        assert!(!trusted_dir(&link, Some(own)));
        let text = link.to_str().expect("utf-8");
        assert!(!trusted_dir(std::path::Path::new(&format!("{text}/")), Some(own)));
        assert!(!trusted_dir(std::path::Path::new(&format!("{text}/.")), Some(own)));
        std::fs::remove_dir_all(&base).expect("remove");
    }

    #[test]
    fn the_project_judged_is_the_project_opened() {
        // A link in a directory another user owns can point at a project
        // that passes the check, and point elsewhere when the project is
        // opened. The project is taken by its real path, the one judged.
        let base = std::env::temp_dir().join(format!(
            "damsel-observe-beside-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        use std::os::unix::fs::PermissionsExt;
        let kept = base.join("kept/lib.so.damsel");
        std::fs::create_dir_all(&kept).expect("create");
        std::fs::write(kept.join("project.db"), b"").expect("store");
        let other = base.join("other");
        std::fs::create_dir_all(&other).expect("create");
        // Whatever the umask: the checks below need a trusted project.
        for dir in [&base, &base.join("kept"), &kept, &other] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        std::fs::write(other.join("lib.so"), b"").expect("file");
        std::os::unix::fs::symlink(&kept, other.join("lib.so.damsel")).expect("link");

        let found = beside_project(&other.join("lib.so")).expect("a project");
        assert_eq!(found, kept.canonicalize().expect("real path"));
        assert!(beside_project(&base.join("kept/none")).is_none());

        // The check judges the path it is given, link by link, and does
        // not look it up again: a directory on the way that is a link
        // (here to a trusted directory, which another user could repoint
        // after the check) makes the path untrusted.
        let own = std::fs::metadata(&found).expect("metadata").uid();
        if trusted_dir(&found, Some(own)) {
            let swapped = base.join("swapped");
            std::os::unix::fs::symlink(base.join("kept"), &swapped).expect("link");
            assert!(!trusted_dir(&swapped.join("lib.so.damsel"), Some(own)));
            assert!(!trusted_dir(&other.join("lib.so.damsel"), Some(own)));
            assert!(!trusted_dir(std::path::Path::new("relative/dir"), Some(own)));
        }

        // A real path that is not UTF-8 would not survive the text the
        // project is carried in: no project is taken for it.
        use std::os::unix::ffi::OsStrExt;
        let odd = std::ffi::OsStr::from_bytes(b"\xff");
        let odd_dir = base.join("odd");
        // A file system that takes only UTF-8 names (APFS) refuses the
        // name, and then no such path can exist there.
        if let Err(error) =
            std::fs::create_dir_all(odd_dir.join(std::ffi::OsStr::from_bytes(b"\xff.damsel")))
        {
            assert_eq!(error.raw_os_error(), Some(libc_eilseq()), "{error}");
            eprintln!("skipped the non-UTF-8 case: {error}");
            std::fs::remove_dir_all(&base).expect("remove");
            return;
        }
        std::fs::write(
            odd_dir
                .join(std::ffi::OsStr::from_bytes(b"\xff.damsel"))
                .join("project.db"),
            b"",
        )
        .expect("store");
        std::fs::write(odd_dir.join(odd), b"").expect("file");
        // Reached through a link from a file of an ordinary name.
        std::os::unix::fs::symlink(
            odd_dir.join(std::ffi::OsStr::from_bytes(b"\xff.damsel")),
            other.join("lib2.so.damsel"),
        )
        .expect("link");
        std::fs::write(other.join("lib2.so"), b"").expect("file");
        assert!(beside_project(&other.join("lib2.so")).is_none());
        std::fs::remove_dir_all(&base).expect("remove");
    }

    /// EILSEQ, "illegal byte sequence": 84 on Linux, 92 on macOS.
    fn libc_eilseq() -> i32 {
        if cfg!(target_os = "macos") { 92 } else { 84 }
    }

    #[test]
    fn project_names_share_the_budget_of_the_report() {
        use super::{NameBudget, name_threads};
        use damsel_observe::{FunctionName, NameSource, Place, ThreadReport};
        // Threads in one function, named by the symbol table with a
        // short name, then by a project with a long one.
        let thread = |tid: u32| ThreadReport {
            tid,
            name: "t".to_string(),
            state: damsel_observe::ThreadState::Sleeping,
            user_ticks: 0,
            system_ticks: 0,
            activity: "in_syscall",
            syscall: Some(230),
            program_counter: Some(0x7000),
            place: Some(Place {
                module: Some("/opt/app".to_string()),
                static_address: Some(0x1010),
                function: Some(FunctionName {
                    name: Some("short".to_string()),
                    address: 0x1000,
                    offset: 0x10,
                    source: NameSource::ElfSymbols,
                }),
                unresolved: None,
            }),
        };
        let mut threads: Vec<ThreadReport> = (0..100).map(thread).collect();
        let placed: Vec<usize> = (0..100).collect();
        let mut names = NameBudget::after(&threads);
        let long = "n".repeat(1 << 20);
        let mut asked = 0;
        name_threads(
            &placed,
            &mut threads,
            &mut names,
            |address| {
                assert_eq!(address, 0x1010);
                Ok(Some(0x1000))
            },
            |start| {
                asked += 1;
                assert_eq!(start, 0x1000);
                Ok(Some(long.clone()))
            },
        )
        .expect("named");
        let held: usize = threads
            .iter()
            .filter_map(|thread| thread.place.as_ref()?.function.as_ref()?.name.as_ref())
            .map(String::len)
            .sum();
        assert!(
            held as u64 <= damsel_observe::FUNCTION_NAME_BUDGET,
            "{held} bytes of names"
        );
        assert!(names.dropped > 0);
        // A thread past the budget keeps the project's function, unnamed.
        let function = threads
            .iter()
            .filter_map(|thread| thread.place.as_ref()?.function.as_ref())
            .find(|function| function.name.is_none())
            .expect("a thread past the budget");
        assert_eq!(function.source, NameSource::Project);
        assert_eq!((function.address, function.offset), (0x1000, 0x10));
        // One question to the project per function, however many threads.
        assert_eq!(asked, 1);
    }

    /// `count` threads waiting at addresses one byte apart from 0x1010,
    /// in one module, with no name yet.
    fn threads_one_byte_apart(count: u32) -> Vec<damsel_observe::ThreadReport> {
        use damsel_observe::{Place, ThreadReport, ThreadState};
        (0..count)
            .map(|tid| ThreadReport {
                tid,
                name: "t".to_string(),
                state: ThreadState::Sleeping,
                user_ticks: 0,
                system_ticks: 0,
                activity: "in_syscall",
                syscall: Some(230),
                program_counter: Some(0x7010 + u64::from(tid)),
                place: Some(Place {
                    module: Some("/opt/app".to_string()),
                    static_address: Some(0x1010 + u64::from(tid)),
                    function: None,
                    unresolved: None,
                }),
            })
            .collect()
    }

    #[test]
    fn a_project_is_asked_for_a_name_once_for_each_function() {
        use super::{NameBudget, name_threads};
        // The observed process chooses where its threads wait. Every
        // thread here waits at another address of one function, so a
        // name kept for each address would be kept a hundred times.
        let mut threads = threads_one_byte_apart(100);
        let placed: Vec<usize> = (0..100).collect();
        let mut names = NameBudget::after(&threads);
        let long = "n".repeat(1 << 20);
        let (mut starts_asked, mut names_asked) = (0, 0);
        name_threads(
            &placed,
            &mut threads,
            &mut names,
            |_| {
                starts_asked += 1;
                Ok(Some(0x1000))
            },
            |start| {
                names_asked += 1;
                assert_eq!(start, 0x1000);
                Ok(Some(long.clone()))
            },
        )
        .expect("named");
        assert_eq!(starts_asked, 100);
        assert_eq!(names_asked, 1, "copies of the name taken from the project");
        let functions: Vec<_> = threads
            .iter()
            .filter_map(|thread| thread.place.as_ref()?.function.as_ref())
            .collect();
        assert_eq!(functions.len(), 100);
        for (index, function) in functions.iter().enumerate() {
            assert_eq!(function.address, 0x1000);
            assert_eq!(function.offset, 0x10 + index as u64);
        }
        // 64 names of 1 MiB fill the budget; the other 36 are left out.
        let named = functions
            .iter()
            .filter(|function| function.name.is_some())
            .count();
        assert_eq!((named, names.dropped), (64, 36));
    }

    #[test]
    fn a_name_longer_than_the_budget_is_asked_for_once_and_left_out() {
        use super::{NameBudget, name_threads};
        let mut threads = threads_one_byte_apart(40);
        let placed: Vec<usize> = (0..40).collect();
        let mut names = NameBudget::after(&threads);
        let over = "n".repeat(damsel_observe::FUNCTION_NAME_BUDGET as usize + 1);
        let mut names_asked = 0;
        name_threads(
            &placed,
            &mut threads,
            &mut names,
            |_| Ok(Some(0x1000)),
            |_| {
                names_asked += 1;
                Ok(Some(over.clone()))
            },
        )
        .expect("named");
        assert_eq!(names_asked, 1, "times the name was read from the project");
        assert_eq!(names.dropped, 40);
        for thread in &threads {
            let function = thread
                .place
                .as_ref()
                .and_then(|place| place.function.as_ref())
                .expect("the project's function");
            assert_eq!((function.address, function.name.as_ref()), (0x1000, None));
        }
    }

    #[test]
    fn a_group_is_private_when_it_is_the_user_s_own_and_no_one_else_s() {
        let passwd = "root:x:0:0:root:/root:/bin/bash\n\
                      rex:x:1000:1000:Rex:/home/rex:/bin/bash\n\
                      ann:x:1001:100:Ann:/home/ann:/bin/bash\n\
                      bob:x:1002:100:Bob:/home/bob:/bin/bash\n\
                      eve:x:1003:1004::/home/eve:/bin/sh\n\
                      mal:x:1005:1000::/home/mal:/bin/sh\n";
        let group = "root:x:0:\n\
                     users:x:100:\n\
                     rex:x:1000:\n\
                     ann:x:1001:\n\
                     eve:x:1003:\n\
                     shared:x:1004:\n\
                     dev:x:1006:rex,ann\n\
                     solo:x:1007:rex\n";
        // Rex's own group, but another user has it as primary group.
        assert!(!private_group(1000, 1000, passwd, group));
        let passwd_alone = passwd.replace("mal:x:1005:1000", "mal:x:1005:1005");
        assert!(private_group(1000, 1000, &passwd_alone, group));
        assert!(private_group(0, 0, passwd, group));
        // A shared primary group.
        assert!(!private_group(100, 1001, passwd, group));
        // A group with members, a group named for someone else.
        assert!(!private_group(1006, 1000, passwd, group));
        assert!(!private_group(1007, 1000, passwd, group));
        assert!(!private_group(1004, 1003, passwd, group));
        // Unknown user or group.
        assert!(!private_group(1000, 4242, passwd, group));
        assert!(!private_group(4242, 1000, passwd, group));
        // A second entry with the same number gives the group members.
        let doubled = format!("{group}other:x:1000:mal\n");
        assert!(!private_group(1000, 1000, &passwd_alone, &doubled));
    }

    #[test]
    fn a_private_group_helps_a_user_but_not_root_and_not_through_an_acl() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!(
            "damsel-observe-group-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let project = base.join("app.damsel");
        std::fs::create_dir_all(&project).expect("create");
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o775))
            .expect("chmod");
        let metadata = std::fs::metadata(&project).expect("metadata");
        let (own, gid) = (metadata.uid(), metadata.gid());
        if !trusted_dir(&base, Some(own)) {
            std::fs::remove_dir_all(&base).expect("remove");
            return;
        }
        let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
        let private = private_group(gid, own, &read("/etc/passwd"), &read("/etc/group"));
        // Root's group is not a private group of a login user: a
        // group-writable directory of root is one an ACL opened.
        assert_eq!(
            trusted_dir(&project, Some(own)),
            own != 0 && private && cfg!(target_os = "linux")
        );

        // An ACL shows in the group bits as its mask, and names other
        // users: the private group says nothing about them.
        #[cfg(target_os = "linux")]
        assert!(!super::has_acl(&project));
        let acl = std::process::Command::new("setfacl")
            .args(["-m", "u:65534:rwx"])
            .arg(&project)
            .status();
        if acl.is_ok_and(|status| status.success()) {
            assert!(super::has_acl(&project));
            assert!(!trusted_dir(&project, Some(own)));
        } else {
            eprintln!("skipped the ACL case: setfacl did not run");
        }
        std::fs::remove_dir_all(&base).expect("remove");
    }
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn ownership_is_of_the_path_itself_and_unknown_users_own_nothing() {
        let dir = std::env::temp_dir().join(format!(
            "damsel-observe-owner-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).expect("create");
        let own = std::fs::metadata(&dir).expect("metadata").uid();
        assert!(owned_by(&dir, Some(own)));
        assert!(!owned_by(&dir, Some(own.wrapping_add(1))));
        assert!(!owned_by(&dir, None));
        assert!(!owned_by(&dir.join("missing"), Some(own)));

        // A link to a directory of another user is this user's link:
        // the link is what is looked at, and what it points to is not
        // taken for this user's.
        let other = std::fs::metadata("/").expect("metadata").uid();
        let link = dir.join("link");
        std::os::unix::fs::symlink("/", &link).expect("link");
        assert!(owned_by(&link, Some(own)));
        if other != own {
            assert!(!owned_by(std::path::Path::new("/"), Some(own)));
        }
        std::fs::remove_dir_all(&dir).expect("remove");
    }
}
