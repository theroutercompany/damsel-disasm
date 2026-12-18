use crate::output;
use clap::ValueEnum;
use damsel_core::{BinaryImage, Import, Section, Symbol};
use damsel_macho::{inspect_shared_cache, load};
use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub(crate) struct CliRunError {
    pub(crate) code: &'static str,
    pub(crate) message: String,
    pub(crate) details: Option<String>,
}

impl CliRunError {
    pub(crate) fn invalid_args(message: impl Into<String>) -> Self {
        Self {
            code: "invalid_args",
            message: message.into(),
            details: None,
        }
    }

    pub(crate) fn command(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    pub(crate) fn to_error_response(&self) -> output::ErrorResponse {
        output::ErrorResponse {
            code: self.code,
            message: self.message.clone(),
            details: self.details.clone(),
        }
    }
}

impl fmt::Display for CliRunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.details {
            Some(details) => write!(f, "{}: {} ({details})", self.code, self.message),
            None => write!(f, "{}: {}", self.code, self.message),
        }
    }
}

impl Error for CliRunError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CliRunOutcome {
    Success,
    DoctorCheckFailed,
}

pub(crate) fn analyzer_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub(crate) fn project_dir_for(target: &Path) -> PathBuf {
    let file_name = format!(
        "{}.damsel",
        target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    );
    target.with_file_name(file_name)
}

/// Deletes a project directory so `analyze --refresh` or `batch` can rebuild
/// it. Only a directory this tool provably wrote is deleted: its `project.db`
/// must be a damsel store (`damsel_project::is_project_store`: damsel's
/// schema, or an empty one left by a crash), and every entry must be a file
/// that `analyze` writes or Finder's `.DS_Store`, as a regular file or a
/// symlink to one (deleting a symlink removes the link only). The
/// navigation index (`nav.db` and its side files) counts as such a file
/// beside a non-empty `project.db`.
/// Without a `project.db`, only SQLite's side files of a deleted store may
/// remain: `project.db-shm` (a rebuildable index), and a zero-length
/// `project.db-wal` or `project.db-journal`. An empty directory counts.
/// Beside no `project.db`, or one without a byte, the index files count
/// only when they are shown to be an index build's own
/// ([`foreign_index_file`]): a reader of a project that a refresh replaced
/// can leave them there.
/// Anything else, such as a user directory that shares the `<binary>.damsel`
/// name, notes saved inside a project, or a FIFO, fails with `not_a_project`
/// before anything is deleted.
///
/// Another damsel process may read the project while it is deleted. It can
/// create the index or the store's side files again (a reader that still
/// holds the old store open builds an index from it), so the directory may
/// not be empty at the end. Such derived files are deleted again, a bounded
/// number of times; any other entry that appears stops the deletion.
pub(crate) fn remove_project_dir(project_dir: &Path) -> Result<(), CliRunError> {
    // Finder view settings, written into any folder a user opens.
    const FINDER: &str = ".DS_Store";
    let refuse = |reason: String| {
        CliRunError::command(
            "not_a_project",
            format!("refusing to delete `{}`: {reason}", project_dir.display()),
        )
    };
    let io_error = |e: std::io::Error| {
        CliRunError::command(
            "store_error",
            format!("failed to remove {}: {e}", project_dir.display()),
        )
    };

    // A symlink is not followed: deleting through it would empty the
    // project it points to.
    let is_real_dir = std::fs::symlink_metadata(project_dir).is_ok_and(|meta| meta.is_dir());
    if !is_real_dir {
        return Err(refuse("it is not a directory".to_string()));
    }
    // The store check runs before the listing: its read-only open may create
    // `project.db-shm`, which the listing must then include. It opens no
    // file that is not regular, so a FIFO cannot block it.
    let db_path = project_dir.join(DB);
    let has_db = std::fs::symlink_metadata(&db_path).is_ok();
    // A reader that has the store open can make the read-only look fail
    // for a moment (its side files change under it): look a few times.
    let is_store = || {
        (0..5).any(|attempt| {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            damsel_project::is_project_store(&db_path)
        })
    };
    if has_db && !is_store() {
        return Err(refuse(format!("it holds no damsel {DB}")));
    }

    let mut files = Vec::new();
    for entry in std::fs::read_dir(project_dir).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let name = entry.file_name();
        let known = name == DB
            || name == FINDER
            || name == damsel_project::TARGET_FILE
            || SIDE_FILES.iter().any(|side| name == *side)
            || NAV_FILES.iter().any(|nav| name == *nav);
        if !known {
            return Err(refuse(format!(
                "`{}` was not written by damsel analyze",
                name.to_string_lossy()
            )));
        }
        // `metadata` follows a symlink and opens nothing.
        let regular = std::fs::metadata(entry.path()).is_ok_and(|meta| meta.is_file());
        // A side file that a reader closed since the listing is gone; a
        // dangling symlink is still there and is refused.
        if !regular
            && std::fs::symlink_metadata(entry.path())
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        {
            continue;
        }
        if !regular {
            return Err(refuse(format!(
                "`{}` is not a regular file",
                name.to_string_lossy()
            )));
        }
        files.push((name, entry.path()));
    }

    if has_db {
        // A crash before the store writes its header leaves a zero-byte
        // file. `analyze` writes target.json only after the analysis commits,
        // so it never sits beside an empty store, and it is always a
        // descriptor.
        let empty_store = std::fs::metadata(&db_path).is_ok_and(|meta| meta.len() == 0);
        let has_target = files
            .iter()
            .any(|(name, _)| name == damsel_project::TARGET_FILE);
        // No index is built from an empty store, but a reader that held
        // the project a refresh replaced can write its index beside the
        // empty file that a failed analysis, or a crash, left. Such an
        // index is deleted with the directory; a file under its name that
        // is not shown to be one is not damsel's, and stops the deletion.
        if empty_store && let Some(name) = foreign_index_file(&files) {
            return Err(refuse(format!(
                "`{name}` sits beside an empty {DB} and is not shown to be part of a damsel navigation index"
            )));
        }
        if has_target
            && (empty_store
                || !matches!(
                    damsel_project::read_project_target(project_dir),
                    Ok(Some(_))
                ))
        {
            return Err(refuse(format!(
                "`{}` was not written by damsel analyze",
                damsel_project::TARGET_FILE
            )));
        }
    } else {
        // What an `analyze` or a deletion interrupted around the store
        // leaves: nothing, or side files with no data of their own. A
        // reader that held the deleted project can also leave its index.
        let leftover = |(name, path): &(std::ffi::OsString, PathBuf)| {
            let empty = std::fs::metadata(path).is_ok_and(|meta| meta.len() == 0);
            name == FINDER
                || name == "project.db-shm"
                || (empty && SIDE_FILES.iter().any(|side| name == *side))
                || NAV_FILES.iter().any(|nav| name == *nav)
        };
        if !files.iter().all(leftover) {
            return Err(refuse(format!("it holds no damsel {DB}")));
        }
        if let Some(name) = foreign_index_file(&files) {
            return Err(refuse(format!(
                "it holds no damsel {DB}, and `{name}` is not shown to be part of a damsel navigation index"
            )));
        }
    }

    // `project.db` goes last, so a deletion that stops part-way leaves a
    // directory this check still recognizes.
    files.sort_by_key(|(name, _)| name == DB);
    for (_, path) in files {
        remove_if_present(&path).map_err(io_error)?;
    }

    remove_emptied_dir(project_dir)
}

/// The store, its SQLite side files and the navigation index files.
const DB: &str = "project.db";
const SIDE_FILES: [&str; 3] = ["project.db-wal", "project.db-shm", "project.db-journal"];
// The navigation index is derived from the store and rebuilt on use.
const NAV_FILES: [&str; 4] = ["nav.db", "nav.db-wal", "nav.db-shm", "nav.db-journal"];

/// The first of the listed index files that is not shown to be an index
/// build's own, for a directory with no store or an empty one, where no
/// store vouches for them. `None` when there is no such file.
///
/// `nav.db` must be a navigation index or hold nothing
/// (`damsel_project::nav::file_kind`, a read-only look at that file
/// alone). Beside an index, its side files are taken as they are. Beside
/// a `nav.db` that holds nothing, or beside none, only side files without
/// data of their own are taken, as for the store: `nav.db-shm`, and an
/// empty `nav.db-wal` or `nav.db-journal`. Every one of them must be a
/// regular file itself, not a link to one. A file that went away since
/// the listing is not held against the directory.
fn foreign_index_file(files: &[(std::ffi::OsString, PathBuf)]) -> Option<String> {
    use damsel_project::nav::{NAV_FILE, NavFileKind, file_kind};

    // Length of a regular file; `Ok(None)` for a file that is gone.
    let regular_len = |path: &Path| match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Some(meta.len())),
        Ok(_) => Err(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(()),
    };
    let index = files.iter().find(|(name, _)| name == NAV_FILE);
    let kind = match index {
        Some((_, path)) if regular_len(path) != Ok(None) => file_kind(path),
        _ => NavFileKind::Empty,
    };
    let foreign = |(name, path): &&(std::ffi::OsString, PathBuf)| {
        if !NAV_FILES.iter().any(|nav| name == *nav) {
            return false;
        }
        let Ok(len) = regular_len(path) else {
            return true;
        };
        if name == NAV_FILE {
            return kind == NavFileKind::Other && len.is_some();
        }
        match kind {
            NavFileKind::Index => false,
            NavFileKind::Empty if name == "nav.db-shm" => {
                // SQLite's shared memory is whole regions of 32 KiB. A
                // process stopped while the file is made leaves 3 bytes
                // (the first connection truncates it) or a multiple of
                // 4096 (the file is being extended): SQLite's own states.
                len.is_some_and(|len| len != 3 && len % 4096 != 0)
            }
            NavFileKind::Empty => len.is_some_and(|len| len > 0),
            // Reported under `nav.db` itself.
            NavFileKind::Other => false,
        }
    };
    files
        .iter()
        .find(foreign)
        .map(|(name, _)| name.to_string_lossy().into_owned())
}

/// Removes a project directory whose checked files are gone. A concurrent
/// reader may have created derived files in it since the check: the index,
/// the store's side files, or an empty store (opening a store that has just
/// gone creates a zero-byte file). Those regular files are deleted and the
/// removal is tried again, a bounded number of times, while the directory
/// is not empty. Any other entry stops it with nothing more deleted.
fn remove_emptied_dir(project_dir: &Path) -> Result<(), CliRunError> {
    let derived = |entry: &std::fs::DirEntry| {
        let name = entry.file_name();
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            return true; // gone already
        };
        meta.is_file()
            && (NAV_FILES.iter().any(|nav| name == *nav)
                || SIDE_FILES.iter().any(|side| name == *side)
                || (name == DB && meta.len() == 0))
    };
    let failed = |error: &dyn std::fmt::Display, entries: &[std::fs::DirEntry]| {
        let left: Vec<String> = entries
            .iter()
            .map(|entry| format!("`{}`", entry.file_name().to_string_lossy()))
            .collect();
        CliRunError::command(
            "store_error",
            format!(
                "failed to remove {}: {error}; it now holds {}",
                project_dir.display(),
                left.join(", ")
            ),
        )
    };
    const ATTEMPTS: u32 = 10;
    let mut attempt = 0;
    loop {
        let error = match std::fs::remove_dir(project_dir) {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        let entries: Vec<std::fs::DirEntry> = std::fs::read_dir(project_dir)
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        attempt += 1;
        if error.kind() != std::io::ErrorKind::DirectoryNotEmpty
            || attempt > ATTEMPTS
            || !entries.iter().all(derived)
        {
            return Err(failed(&error, &entries));
        }
        for entry in &entries {
            remove_if_present(&entry.path()).map_err(|e| failed(&e, &entries))?;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Removes the navigation index files of a project directory that holds no
/// store or a zero-byte one: what a reader of the old project may have
/// written into the directory after it was deleted, when the new analysis
/// then failed. Left there, they would make every later refresh refuse the
/// directory. Only regular files with the index's names; nothing beside a
/// store with content.
pub(crate) fn remove_orphan_index(project_dir: &Path) {
    if !holds_no_store(project_dir) {
        return;
    }
    for name in NAV_FILES {
        let path = project_dir.join(name);
        if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// True when `project_dir` holds no `project.db`, or a regular one without
/// a byte: no project that an index could belong to.
pub(crate) fn holds_no_store(project_dir: &Path) -> bool {
    match std::fs::symlink_metadata(project_dir.join(DB)) {
        Ok(meta) => meta.is_file() && meta.len() == 0,
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Calls [`remove_orphan_index`] when dropped before [`Self::committed`]:
/// on every way out of an analysis that did not commit its facts.
pub(crate) struct OrphanIndexCleanup<'a> {
    project_dir: &'a Path,
    committed: bool,
}

impl<'a> OrphanIndexCleanup<'a> {
    pub(crate) fn new(project_dir: &'a Path) -> Self {
        Self {
            project_dir,
            committed: false,
        }
    }

    pub(crate) fn committed(&mut self) {
        self.committed = true;
    }
}

impl Drop for OrphanIndexCleanup<'_> {
    fn drop(&mut self) {
        if !self.committed {
            remove_orphan_index(self.project_dir);
        }
    }
}

/// The guard of a command that can build the navigation index of a
/// project it has open. An `analyze --refresh` or `batch` beside it can
/// delete the store at any time, and an index built after that sits in a
/// directory that holds no project, where it has no store to belong to.
///
/// Declare it before the store and before anything that holds the index,
/// so that it is dropped after both have closed. [`Self::arm`] it once the
/// store has opened: before that, the command has written nothing. After
/// the index is open, [`Self::check`] fails with `project_not_found` when
/// the store is gone or empty by then. On every way out of an armed guard
/// the index files are removed if there is no store, and nothing is done
/// beside a store.
pub(crate) struct IndexGuard {
    project_dir: PathBuf,
    /// The project as the command was given it, for the message.
    project: PathBuf,
    armed: bool,
}

impl IndexGuard {
    pub(crate) fn new(project_dir: &Path, project: &Path) -> Self {
        Self {
            project_dir: project_dir.to_path_buf(),
            project: project.to_path_buf(),
            armed: false,
        }
    }

    pub(crate) fn arm(&mut self) {
        self.armed = true;
    }

    pub(crate) fn check(&self) -> Result<(), CliRunError> {
        require_store(&self.project_dir, &self.project)
    }
}

impl Drop for IndexGuard {
    fn drop(&mut self) {
        if self.armed {
            remove_orphan_index(&self.project_dir);
        }
    }
}

/// Fails with `project_not_found`, as for a project that was gone at the
/// start, when `project_dir` holds no store or an empty one.
fn require_store(project_dir: &Path, project: &Path) -> Result<(), CliRunError> {
    if holds_no_store(project_dir) {
        return Err(CliRunError::command(
            "project_not_found",
            format!("no project database found for `{}`", project.display()),
        ));
    }
    Ok(())
}

/// [`super::demangle::open_index`] for a caller that cannot hold an
/// [`IndexGuard`] across the life of the index: the index is closed and
/// removed here when the store is gone once it is open.
pub(crate) fn open_index_unless_orphaned(
    store: &damsel_project::StoreHandle,
    project_dir: &Path,
) -> Result<(damsel_project::nav::Nav, damsel_project::nav::NavStatus), CliRunError> {
    let opened = super::demangle::open_index(store).map_err(map_store_error)?;
    if let Err(error) = require_store(project_dir, project_dir) {
        drop(opened);
        remove_orphan_index(project_dir);
        return Err(error);
    }
    Ok(opened)
}

/// Removes a file; one that is already gone counts as removed.
fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Builds the navigation index again after an analysis committed its
/// facts: the analysis logs no event, so the index cannot see them by
/// itself. The index is derived data, so a failure is one warning line on
/// stderr, naming the project, and the next use builds it.
pub(crate) fn rebuild_nav_index(store: &damsel_project::StoreHandle, project_dir: &Path) {
    if let Err(error) = super::demangle::rebuild_index(store) {
        // One line, whatever the directory name or the error holds.
        let one_line = |text: String| -> String {
            text.chars()
                .flat_map(|ch| {
                    let escaped: Vec<char> = if ch.is_control() {
                        ch.escape_default().collect()
                    } else {
                        vec![ch]
                    };
                    escaped
                })
                .collect()
        };
        eprintln!(
            "warning: navigation index not built for {}: {}",
            one_line(project_dir.display().to_string()),
            one_line(error.to_string())
        );
    }
}

pub(crate) fn resolve_project_dir(arg: &Path) -> Result<PathBuf, CliRunError> {
    let has_store = |dir: &Path| dir.join("project.db").is_file();
    if arg.is_dir() && has_store(arg) {
        return Ok(arg.to_path_buf());
    }
    let adjacent = project_dir_for(arg);
    if adjacent.is_dir() && has_store(&adjacent) {
        return Ok(adjacent);
    }
    Err(CliRunError::command(
        "project_not_found",
        format!("no project database found for `{}`", arg.display()),
    ))
}

/// Where a project's analyzed bytes can be re-materialized from.
#[derive(Debug, Clone)]
pub(crate) enum ProjectImageSource {
    /// A file on disk (legacy adjacent-file convention or an explicit
    /// `target.json` descriptor).
    File(PathBuf),
    /// An image projected from a dyld shared cache.
    SharedCache { cache: PathBuf, selector: String },
}

fn legacy_project_target_path(project_dir: &Path) -> Option<PathBuf> {
    project_dir
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".damsel"))
        .map(|stem| project_dir.with_file_name(stem))
}

/// Resolve the image source for a project: descriptor first, then the
/// legacy adjacent-file convention.
pub(crate) fn project_image_source(
    project_dir: &Path,
) -> Result<Option<ProjectImageSource>, CliRunError> {
    match damsel_project::read_project_target(project_dir) {
        Ok(Some(damsel_project::ProjectTarget::SharedCacheProjectedImage {
            cache_path,
            image_selector,
            ..
        })) => {
            return Ok(Some(ProjectImageSource::SharedCache {
                cache: PathBuf::from(cache_path),
                selector: image_selector,
            }));
        }
        Ok(Some(damsel_project::ProjectTarget::MachOImage { path })) => {
            return Ok(Some(ProjectImageSource::File(PathBuf::from(path))));
        }
        Ok(None) => {}
        Err(error) => {
            return Err(CliRunError::command(
                "target_read_error",
                format!("{}: {error}", project_dir.display()),
            ));
        }
    }
    Ok(legacy_project_target_path(project_dir)
        .filter(|path| path.is_file())
        .map(ProjectImageSource::File))
}

/// Load the exact image a project was analyzed from.
pub(crate) fn load_project_image(project_dir: &Path) -> Result<BinaryImage, CliRunError> {
    match project_image_source(project_dir)? {
        Some(ProjectImageSource::File(path)) => load_image(path),
        Some(ProjectImageSource::SharedCache { cache, selector }) => {
            load_shared_cache_image(&cache, &selector)
        }
        None => Err(CliRunError::command(
            "project_not_found",
            "project has no resolvable target; re-run `damsel analyze`",
        )),
    }
}

fn load_shared_cache_image(cache: &Path, selector: &str) -> Result<BinaryImage, CliRunError> {
    let session = inspect_shared_cache(cache).map_err(map_cache_error)?;
    session
        .project_image(selector)
        .map(|projected| projected.image)
        .map_err(map_cache_error)
}

pub(crate) fn is_elf_file(path: &Path) -> bool {
    damsel_elf::looks_like_elf(path).unwrap_or(false)
}

pub(crate) fn looks_like_shared_cache(path: &Path) -> bool {
    damsel_macho::looks_like_shared_cache(path).unwrap_or(false)
}

/// The loader a target file needs, from its first bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetLoader {
    Elf,
    MachO,
    /// Neither format, or a file that cannot be read.
    Other,
}

/// Chooses the loader for a target file by reading its first bytes, so that
/// no caller reads a whole file only to have a loader refuse it.
pub(crate) fn target_loader(path: &Path) -> TargetLoader {
    if damsel_elf::looks_like_elf(path).unwrap_or(false) {
        TargetLoader::Elf
    } else if damsel_macho::looks_like_macho(path).unwrap_or(false) {
        TargetLoader::MachO
    } else {
        TargetLoader::Other
    }
}

/// What a project's string values are read through, once the target is
/// open.
enum OpenedValues {
    /// An ELF object, read through its string reader.
    Elf(damsel_elf::ElfStringReader),
    /// A Mach-O file, read through the bytes of the strings asked for.
    MachO(damsel_macho::MachoStringReader),
    /// An image projected from a shared cache.
    Image(BinaryImage),
}

/// Opens the target for string values, or `None` when there is none to
/// open. The loader is chosen from the first bytes of a file target, so a
/// file of another format is not read further. ELF values are read only
/// when `elf` is set.
fn open_values(source: &ProjectImageSource, elf: bool) -> Option<OpenedValues> {
    match source {
        ProjectImageSource::File(path) => match target_loader(path) {
            TargetLoader::Elf if elf => damsel_elf::ElfStringReader::open(path)
                .ok()
                .map(OpenedValues::Elf),
            TargetLoader::MachO => damsel_macho::MachoStringReader::open(path)
                .ok()
                .map(OpenedValues::MachO),
            TargetLoader::Elf | TargetLoader::Other => None,
        },
        ProjectImageSource::SharedCache { cache, selector } => {
            load_shared_cache_image(cache, selector)
                .ok()
                .map(OpenedValues::Image)
        }
    }
}

fn is_image(opened: &Option<OpenedValues>) -> bool {
    matches!(
        opened,
        Some(OpenedValues::MachO(_) | OpenedValues::Image(_))
    )
}

/// Whether a string fact's encoding is UTF-16 little-endian, whose
/// recorded length counts 16-bit units.
pub(crate) fn is_utf16le(encoding: &str) -> bool {
    encoding == "utf16le"
}

/// The length of a string fact in bytes: its recorded length is in bytes
/// for `utf8` and in 16-bit units for `utf16le`.
pub(crate) fn string_byte_len(encoding: &str, len: u64) -> u64 {
    if is_utf16le(encoding) {
        len.saturating_mul(2)
    } else {
        len
    }
}

/// UTF-16LE text from `bytes`, a trailing odd byte ignored and unpaired
/// surrogates shown as U+FFFD.
pub(crate) fn utf16le_text(bytes: &[u8]) -> String {
    char::decode_utf16(
        bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]])),
    )
    .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
    .collect()
}

/// The string values of a project's target, for the listings that print or
/// search them. The target is opened when the first value is asked for and
/// not before, so a listing that needs no value never reads it.
pub(crate) struct StringValues {
    source: Option<ProjectImageSource>,
    elf: bool,
    opened: std::cell::OnceCell<Option<OpenedValues>>,
}

impl StringValues {
    /// Values of the target `source` names. ELF targets give values only
    /// when `elf` is set.
    pub(crate) fn new(source: Option<ProjectImageSource>, elf: bool) -> Self {
        Self {
            source,
            elf,
            opened: std::cell::OnceCell::new(),
        }
    }

    /// The string of `len` bytes at `address`, with its terminator, or
    /// `None` when the target has no such string or cannot be opened.
    pub(crate) fn value(&self, address: u64, len: usize) -> Option<String> {
        let len = len.saturating_add(1);
        match self.opened().as_ref()? {
            OpenedValues::Elf(reader) => reader.read_c_string(address, len),
            OpenedValues::MachO(reader) => reader.read_c_string(address, len),
            OpenedValues::Image(image) => image.read_c_string_at_address(address, len),
        }
    }

    /// The text of a string fact: `len` is its recorded length, in bytes
    /// for `utf8` and in 16-bit units for `utf16le`, and `encoding` is the
    /// fact's own. A UTF-16 string is read from `len` units at `address`
    /// (an ELF target has none), with unpaired surrogates shown as
    /// U+FFFD and the same filter as for utf8 text (no control characters,
    /// not blank); any other encoding is read as [`Self::value`] does.
    pub(crate) fn text(&self, address: u64, encoding: &str, len: usize) -> Option<String> {
        if !is_utf16le(encoding) {
            return self.value(address, len);
        }
        let wanted = len.checked_mul(2).filter(|wanted| *wanted > 0)?;
        let bytes = match self.opened().as_ref()? {
            OpenedValues::Elf(_) => return None,
            OpenedValues::MachO(reader) => reader.read_bytes(address, wanted)?,
            OpenedValues::Image(image) => image
                .bytes_for_virtual_range(address, wanted)
                .map(|(_, data)| data.to_vec())?,
        };
        let text = utf16le_text(&bytes);
        damsel_core::is_reader_string(&text).then_some(text)
    }

    /// Whether the target gave a Mach-O or shared-cache image, or `None`
    /// when no value has been asked for and the target is not open.
    pub(crate) fn image_opened(&self) -> Option<bool> {
        self.opened.get().map(is_image)
    }

    /// Whether the target gives a Mach-O or shared-cache image, opening it
    /// if no value has been asked for. A Mach-O file whose headers the
    /// reader serves is not read past them.
    pub(crate) fn image_available(&self) -> bool {
        is_image(self.opened())
    }

    fn opened(&self) -> &Option<OpenedValues> {
        self.opened
            .get_or_init(|| open_values(self.source.as_ref()?, self.elf))
    }
}

pub(crate) fn map_store_error(error: damsel_project::StoreError) -> CliRunError {
    match error {
        damsel_project::StoreError::AlreadyExists(path) => CliRunError::command(
            "project_exists",
            format!(
                "project already exists at `{}`; pass --refresh to rebuild",
                path.parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            ),
        ),
        damsel_project::StoreError::UnsupportedSchema {
            path,
            found,
            supported,
        } => CliRunError {
            code: "stale_schema",
            message: format!(
                "project at `{}` has schema version {found}; this damsel supports {supported}",
                path.display()
            ),
            details: None,
        },
        damsel_project::StoreError::ProjectNotFound(p) => {
            CliRunError::command("project_not_found", p)
        }
        // Damage that a read of the navigation index found, as the nav
        // layer reports it: never an error of `project.db`.
        damsel_project::StoreError::IndexDamaged(text) => CliRunError {
            code: "store_error",
            message: text,
            details: None,
        },
        // A missing nav table that no reader of the nav layer classified.
        damsel_project::StoreError::Sqlite(error) if names_nav_table(&error.to_string()) => {
            CliRunError {
                code: "store_error",
                message: format!(
                    "the navigation index is damaged: {error}; run `damsel index --force` to rebuild it"
                ),
                details: None,
            }
        }
        other => CliRunError {
            code: "store_error",
            message: other.to_string(),
            details: None,
        },
    }
}

/// True for a SQLite error about a missing table or column of the
/// navigation index (`nav_*`): the index opened and its key matched, but
/// what it holds is not what this build wrote.
fn names_nav_table(text: &str) -> bool {
    (text.starts_with("no such table:") || text.starts_with("no such column:"))
        && text.contains("nav_")
}

pub(crate) fn project_json(value: serde_json::Value) -> String {
    serde_json::to_string(&value).unwrap_or_default()
}

pub(crate) fn resolve_query_target(
    store: &damsel_project::StoreHandle,
    target: &str,
) -> Result<u64, CliRunError> {
    resolve_query_target_with(store, None, target)
}

/// [`resolve_query_target`], where a name that exactly one function has is
/// looked up in the navigation index `index` (one row read) instead of
/// loading every function summary. An index that cannot be read is an
/// error, as for every reader of the index. Every other case (an address,
/// a name that no function or several functions have) goes on to the
/// summaries, so the errors, with their suggestions and candidates, are
/// those of the facts.
pub(crate) fn resolve_query_target_with(
    store: &damsel_project::StoreHandle,
    index: Option<&damsel_project::nav::Nav>,
    target: &str,
) -> Result<u64, CliRunError> {
    if let Some(index) = index
        && !target.starts_with("0x")
        && let Some(address) = unique_indexed_name(index, target)
            .map_err(|error| super::listing_source::index_error(&map_store_error(error).message))?
    {
        return Ok(address);
    }
    if let Some(hex) = target.strip_prefix("0x") {
        return u64::from_str_radix(hex, 16)
            .map_err(|_| CliRunError::invalid_args(format!("bad address: {target}")));
    }
    let summaries = damsel_project::function_summaries(store).map_err(map_store_error)?;
    let matches: Vec<_> = summaries
        .iter()
        .filter(|summary| summary.name.as_deref() == Some(target))
        .collect();
    match matches.as_slice() {
        [one] => Ok(one.address),
        [] => Err(CliRunError {
            code: "function_not_found",
            message: format!("no function named `{target}` (renames included)"),
            details: near_function_names(&summaries, target),
        }),
        many => Err(CliRunError {
            code: "ambiguous_function",
            message: format!("`{target}` matches {} functions; pass 0xADDR", many.len()),
            details: Some(function_candidates(many)),
        }),
    }
}

/// The address of the one function the index has under `name`; `None` when
/// it has none or several.
pub(crate) fn unique_indexed_name(
    index: &damsel_project::nav::Nav,
    name: &str,
) -> Result<Option<u64>, damsel_project::StoreError> {
    use damsel_project::nav::FunctionCursor;
    if name.contains('\0') {
        return Ok(None);
    }
    // The rows named `name` follow this position in name order.
    let before = FunctionCursor {
        address: 0,
        source_id: i64::MIN,
    };
    let mut named = index
        .functions_by_name(Some((name, before)), 2)?
        .into_iter()
        .filter(|function| function.name.as_deref() == Some(name));
    Ok(match (named.next(), named.next()) {
        (Some(function), None) => Some(function.address),
        _ => None,
    })
}

/// The functions that share a name, for the details of an
/// `ambiguous_function` error: each address with its source.
fn function_candidates(functions: &[&damsel_project::FunctionSummary]) -> String {
    use damsel_project::nav::resolve::{Candidate, MAX_CANDIDATES, candidates_text};
    let mut candidates: Vec<Candidate> = functions
        .iter()
        .map(|function| Candidate {
            address: function.address,
            source_id: function.source_id,
        })
        .collect();
    candidates.sort();
    let total = candidates.len();
    candidates.truncate(MAX_CANDIDATES);
    candidates_text(&candidates, total)
}

/// The function names nearest to a name that no function has, for the
/// details of a `function_not_found` error; `None` when none is near.
fn near_function_names(
    functions: &[damsel_project::FunctionSummary],
    target: &str,
) -> Option<String> {
    use damsel_project::nav::resolve::{suggest_names, suggestions_text};
    suggestions_text(&suggest_names(
        target,
        functions
            .iter()
            .filter_map(|function| function.name.as_deref()),
    ))
}

pub(crate) fn resolve_function_object(
    store: &damsel_project::StoreHandle,
    target: &str,
) -> Result<damsel_project::ObjectId, CliRunError> {
    if let Some(hex) = target.strip_prefix("0x") {
        let address = u64::from_str_radix(hex, 16)
            .map_err(|_| CliRunError::invalid_args(format!("bad address: {target}")))?;
        return Ok(damsel_project::ObjectId::new(
            "function",
            format!("{address:#x}"),
        ));
    }
    let summaries = damsel_project::function_summaries(store).map_err(map_store_error)?;
    let matches: Vec<_> = summaries
        .iter()
        .filter(|summary| summary.name.as_deref() == Some(target))
        .collect();
    match matches.as_slice() {
        [one] => Ok(damsel_project::ObjectId::new(
            "function",
            format!("{:#x}", one.address),
        )),
        [] => Err(CliRunError {
            code: "function_not_found",
            message: format!(
                "no function named `{target}` (renames included); pass 0xADDR otherwise"
            ),
            details: near_function_names(&summaries, target),
        }),
        many => Err(CliRunError {
            code: "ambiguous_function",
            message: format!("`{target}` matches {} functions; pass 0xADDR", many.len()),
            details: Some(function_candidates(many)),
        }),
    }
}

pub(crate) fn annotation_json(record: &damsel_project::AnnotationRecord) -> serde_json::Value {
    serde_json::json!({
        "object": record.object_id.as_str(),
        "kind": record.kind.as_str(),
        "value": record.value,
        "actor": record.actor,
        "source_id": record.source_id,
    })
}

/// `project show/export` open with the current analyzer version; the store
/// records observed-version drift without rewriting stored metadata.
pub(crate) struct AnalysisProjectMetaShim;
impl AnalysisProjectMetaShim {
    pub(crate) fn meta_for_open(version: &str) -> damsel_project::AnalysisProjectMeta {
        damsel_project::AnalysisProjectMeta {
            project_id: damsel_project::ProjectId::new("open"),
            name: String::new(),
            analyzer_version: version.to_string(),
        }
    }
}

/// Loads a file and says on stderr which optional tables it skipped, so no
/// command that loads a file drops a load diagnostic silently. Stdout and
/// JSON output are not changed.
pub(crate) fn load_image(path: PathBuf) -> Result<BinaryImage, CliRunError> {
    let image = load_image_quiet(path)?;
    warn_load_diagnostics(&image);
    Ok(image)
}

/// Like [`load_image`], for a command that prints the diagnostics itself.
pub(crate) fn load_image_quiet(path: PathBuf) -> Result<BinaryImage, CliRunError> {
    load(path).map_err(map_macho_error)
}

/// Says which optional tables of the image were skipped. Text mode prints a
/// `warning:` line; JSON mode keeps stderr one JSON value (see
/// [`output::report_load_diagnostics`]).
pub(crate) fn warn_load_diagnostics(image: &BinaryImage) {
    output::report_load_diagnostics(image.diagnostics());
}

pub(crate) fn map_cache_error(error: damsel_macho::MachoError) -> CliRunError {
    match error {
        damsel_macho::MachoError::UnsupportedInputKind(kind) => CliRunError::command(
            "unsupported_input",
            format!("unsupported input kind: {kind}"),
        ),
        damsel_macho::MachoError::UnsupportedSharedCacheArchitecture(_) => {
            CliRunError::command("unsupported_architecture", error.to_string())
        }
        damsel_macho::MachoError::UnsupportedThinArchitecture { .. }
        | damsel_macho::MachoError::MissingArm64SliceInUniversal
        | damsel_macho::MachoError::UnsupportedArchitecture(_) => {
            CliRunError::command("unsupported_architecture", error.to_string())
        }
        damsel_macho::MachoError::IncompleteSharedCacheSet(_) => {
            CliRunError::command("cache_incomplete", error.to_string())
        }
        damsel_macho::MachoError::CacheImageNotFound(_) => {
            CliRunError::command("cache_image_not_found", error.to_string())
        }
        damsel_macho::MachoError::CacheImageAmbiguous(_) => {
            CliRunError::command("cache_image_ambiguous", error.to_string())
        }
        damsel_macho::MachoError::AddressNotMapped(address) => CliRunError::command(
            "address_not_mapped",
            format!("address {address:#x} is not mapped"),
        ),
        damsel_macho::MachoError::SymbolNotFound(symbol) => {
            CliRunError::command("symbol_not_found", format!("symbol not found: {symbol}"))
        }
        damsel_macho::MachoError::MalformedSharedCache(_) => {
            CliRunError::command("malformed_input", error.to_string())
        }
        damsel_macho::MachoError::MalformedFatBinary(_)
        | damsel_macho::MachoError::MalformedDyldPayload(_)
        | damsel_macho::MachoError::SliceOutOfBounds { .. }
        | damsel_macho::MachoError::LinkeditRangeOutOfBounds { .. } => {
            CliRunError::command("malformed_input", error.to_string())
        }
        other => CliRunError::command("load_error", other.to_string()),
    }
}

pub(crate) fn map_macho_error(error: damsel_macho::MachoError) -> CliRunError {
    match error {
        // The commands that read a file directly are Mach-O only; an ELF
        // file is read through `analyze` and the project commands.
        damsel_macho::MachoError::UnsupportedInputKind(kind) if kind == "Elf64" => {
            CliRunError::command(
                "unsupported_input",
                format!(
                    "unsupported input kind: {kind}; this command reads Mach-O files. \
                     For an ELF file run `damsel analyze <file>`, then the project \
                     commands (functions, decompile, disasm --function, strings, xrefs)"
                ),
            )
        }
        damsel_macho::MachoError::UnsupportedInputKind(kind) => CliRunError::command(
            "unsupported_input",
            format!("unsupported input kind: {kind}"),
        ),
        damsel_macho::MachoError::UnsupportedThinArchitecture { .. }
        | damsel_macho::MachoError::MissingArm64SliceInUniversal
        | damsel_macho::MachoError::UnsupportedArchitecture(_) => {
            CliRunError::command("unsupported_architecture", error.to_string())
        }
        damsel_macho::MachoError::SymbolNotFound(symbol) => {
            CliRunError::command("symbol_not_found", format!("symbol not found: {symbol}"))
        }
        damsel_macho::MachoError::SectionNotFound(section) => {
            CliRunError::command("section_not_found", format!("section not found: {section}"))
        }
        damsel_macho::MachoError::AddressNotMapped(address) => CliRunError::command(
            "address_not_mapped",
            format!("address {address:#x} is not mapped"),
        ),
        damsel_macho::MachoError::Decode(inner) => {
            CliRunError::command("decode_error", format!("decode error: {inner}"))
        }
        damsel_macho::MachoError::MalformedFatBinary(_)
        | damsel_macho::MachoError::MalformedDyldPayload(_)
        | damsel_macho::MachoError::SliceOutOfBounds { .. }
        | damsel_macho::MachoError::LinkeditRangeOutOfBounds { .. } => {
            CliRunError::command("malformed_input", error.to_string())
        }
        other => CliRunError::command("load_error", other.to_string()),
    }
}

pub(crate) fn parse_address(value: &str) -> Result<u64, String> {
    let value = value.trim();
    if let Some(stripped) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        u64::from_str_radix(stripped, 16).map_err(|error| error.to_string())
    } else {
        value.parse::<u64>().map_err(|error| error.to_string())
    }
}

pub(crate) fn contains_case_insensitive(value: &str, needle: &str) -> bool {
    value
        .to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum SectionSortArg {
    Address,
    Name,
    Size,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum SymbolSortArg {
    Address,
    Name,
    Size,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum ImportSortArg {
    Address,
    Dylib,
    Name,
}

pub(crate) fn sort_sections(sections: &mut [Section], sort: SectionSortArg) {
    match sort {
        SectionSortArg::Address => sections.sort_by_key(|section| section.address),
        SectionSortArg::Name => sections.sort_by_key(|section| section.full_name()),
        SectionSortArg::Size => sections.sort_by_key(|section| section.size),
    }
}

pub(crate) fn sort_symbols(symbols: &mut [Symbol], sort: SymbolSortArg) {
    match sort {
        SymbolSortArg::Address => symbols.sort_by_key(|symbol| symbol.address),
        SymbolSortArg::Name => symbols.sort_by_key(|symbol| symbol.name.clone()),
        SymbolSortArg::Size => symbols.sort_by_key(|symbol| symbol.size),
    }
}

pub(crate) fn sort_imports(imports: &mut [Import], sort: ImportSortArg) {
    match sort {
        ImportSortArg::Address => imports.sort_by_key(|import| import.address.unwrap_or_default()),
        ImportSortArg::Dylib => {
            imports.sort_by_key(|import| (import.dylib.clone(), import.name.clone()))
        }
        ImportSortArg::Name => imports.sort_by_key(|import| import.name.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_address_accepts_uppercase_hex_prefix() {
        assert_eq!(parse_address("0X1000004b0"), Ok(0x1000004b0));
    }

    fn temp_project(name: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("damsel-common-{name}-{nanos}.damsel"));
        std::fs::create_dir_all(&dir).unwrap();
        for (file, bytes) in files {
            std::fs::write(dir.join(file), bytes).unwrap();
        }
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    const INDEX: [&str; 4] = ["nav.db", "nav.db-wal", "nav.db-shm", "nav.db-journal"];

    #[test]
    fn orphan_index_is_removed_beside_no_store_or_an_empty_one() {
        for store in [None, Some(&b""[..])] {
            let mut files: Vec<(&str, &[u8])> =
                INDEX.iter().map(|name| (*name, &b"index"[..])).collect();
            files.push(("notes.txt", b"mine"));
            if let Some(bytes) = store {
                files.push(("project.db", bytes));
            }
            let dir = temp_project("orphan", &files);
            std::fs::create_dir(dir.join("nav.db-wal.d")).unwrap();
            remove_orphan_index(&dir);
            let mut expected = vec!["nav.db-wal.d".to_string(), "notes.txt".to_string()];
            if store.is_some() {
                expected.push("project.db".to_string());
            }
            expected.sort();
            assert_eq!(names(&dir), expected);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn index_beside_a_store_is_kept() {
        let dir = temp_project("kept", &[("project.db", b"SQLite"), ("nav.db", b"index")]);
        remove_orphan_index(&dir);
        assert_eq!(names(&dir), ["nav.db", "project.db"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_index_that_is_not_a_regular_file_is_kept() {
        let dir = temp_project("not-regular", &[]);
        std::fs::create_dir(dir.join("nav.db")).unwrap();
        remove_orphan_index(&dir);
        assert_eq!(names(&dir), ["nav.db"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn emptied_directory_removal_deletes_only_derived_files() {
        let dir = temp_project(
            "derived",
            &[
                ("nav.db", b"index"),
                ("nav.db-journal", b"j"),
                ("project.db", b""),
                ("project.db-wal", b"w"),
            ],
        );
        remove_emptied_dir(&dir).unwrap();
        assert!(!dir.exists());

        for (unknown, bytes) in [("notes.txt", &b"mine"[..]), ("project.db", b"facts")] {
            let dir = temp_project("unknown", &[("nav.db", b"index"), (unknown, bytes)]);
            let error = remove_emptied_dir(&dir).unwrap_err();
            assert_eq!(error.code, "store_error");
            assert!(error.message.contains(unknown), "{}", error.message);
            assert!(dir.join(unknown).exists(), "{unknown} was deleted");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_link_in_a_project_is_refused() {
        let dir = temp_project("dangling", &[]);
        std::os::unix::fs::symlink(dir.join("gone"), dir.join("nav.db-wal")).unwrap();
        let error = remove_project_dir(&dir).unwrap_err();
        assert_eq!(error.code, "not_a_project");
        assert!(
            error.message.contains("not a regular file"),
            "{}",
            error.message
        );
        assert!(std::fs::symlink_metadata(dir.join("nav.db-wal")).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Byte counts of the target checks on a large file. `rchar` of
/// `/proc/self/io` counts every `read` of the whole process, so the checks
/// share one lock and take the difference around the single call; a read
/// by another test thread in that window would count too.
#[cfg(all(test, target_os = "linux"))]
mod target_read_tests {
    use super::*;
    use std::sync::Mutex;

    static IO_LOCK: Mutex<()> = Mutex::new(());
    const FILE_SIZE: u64 = 16 * 1024 * 1024;
    const LIMIT: u64 = 1024 * 1024;

    fn rchar() -> u64 {
        std::fs::read_to_string("/proc/self/io")
            .expect("read /proc/self/io")
            .lines()
            .find_map(|line| line.strip_prefix("rchar: "))
            .expect("rchar field")
            .trim()
            .parse()
            .expect("rchar number")
    }

    /// `rchar` the call adds.
    fn bytes_read<T>(call: impl FnOnce() -> T) -> (T, u64) {
        let before = rchar();
        let value = call();
        (value, rchar().saturating_sub(before))
    }

    /// A 16 MiB file that starts with `prefix` and is zeros after it.
    fn large_file(name: &str, prefix: &[u8]) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("damsel-target-read-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("target");
        std::fs::write(&path, prefix).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(FILE_SIZE)
            .unwrap();
        path
    }

    fn fixture_prefix(name: &str) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("fixtures/bin")
            .join(name);
        let mut bytes = std::fs::read(path).unwrap();
        bytes.truncate(4096);
        bytes
    }

    fn remove(path: &Path) {
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn is_elf_file_reads_only_the_bytes_it_compares() {
        let _guard = IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let path = large_file("is-elf", &fixture_prefix("elf-x86_64-sample"));
        let (found, read) = bytes_read(|| is_elf_file(&path));
        remove(&path);
        assert!(found);
        assert!(
            read < LIMIT,
            "is_elf_file read {read} bytes of a {FILE_SIZE} byte file"
        );
    }

    #[test]
    fn looks_like_shared_cache_reads_only_the_bytes_it_compares() {
        let _guard = IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let path = large_file("is-cache", b"dyld_v1   arm64e\0");
        let (found, read) = bytes_read(|| looks_like_shared_cache(&path));
        remove(&path);
        assert!(found);
        assert!(
            read < LIMIT,
            "looks_like_shared_cache read {read} bytes of a {FILE_SIZE} byte file"
        );
    }

    #[test]
    fn target_loader_reads_only_the_first_bytes() {
        let _guard = IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let cases = [
            (
                "elf",
                fixture_prefix("elf-x86_64-sample"),
                TargetLoader::Elf,
            ),
            (
                "macho",
                fixture_prefix("arm64-symbolized"),
                TargetLoader::MachO,
            ),
            ("other", vec![0u8; 64], TargetLoader::Other),
        ];
        for (name, prefix, expected) in cases {
            let path = large_file(name, &prefix);
            let (loader, read) = bytes_read(|| target_loader(&path));
            remove(&path);
            assert_eq!(loader, expected, "{name}");
            assert!(
                read < LIMIT,
                "target_loader read {read} bytes of a {FILE_SIZE} byte {name} file"
            );
        }
    }
}

/// Which reader `StringValues` opens for each kind of target, and when.
#[cfg(test)]
mod string_values_tests {
    use super::*;

    fn fixture(path: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("fixtures")
            .join(path)
    }

    fn file_source(name: &str, bytes: &[u8]) -> (PathBuf, ProjectImageSource) {
        let dir = std::env::temp_dir().join(format!(
            "damsel-string-values-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("target");
        std::fs::write(&path, bytes).unwrap();
        (dir, ProjectImageSource::File(path))
    }

    #[test]
    fn the_target_is_not_opened_before_the_first_value() {
        let (dir, source) = file_source(
            "lazy",
            &std::fs::read(fixture("bin/arm64-symbolized")).unwrap(),
        );
        let values = StringValues::new(Some(source), true);
        assert_eq!(values.image_opened(), None);
        values.value(0, 4);
        assert_eq!(values.image_opened(), Some(true));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_target_of_unknown_format_gives_no_values() {
        let (dir, source) = file_source("unknown", &[0u8; 256]);
        let values = StringValues::new(Some(source), true);
        assert_eq!(values.value(0, 4), None);
        assert_eq!(values.image_opened(), Some(false));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn no_target_gives_no_values() {
        let values = StringValues::new(None, true);
        assert_eq!(values.value(0, 4), None);
        assert_eq!(values.image_opened(), Some(false));
    }

    #[test]
    fn elf_values_are_read_only_when_asked_for() {
        const TEXT: &[u8] = b"hello from damsel elf";
        let object = damsel_elf::synth::shared_object();
        // The object's virtual addresses are its file offsets.
        let address = object
            .windows(TEXT.len())
            .position(|window| window == TEXT)
            .expect("the string in the object") as u64;
        let (dir, source) = file_source("elf", &object);
        let without = StringValues::new(Some(source.clone()), false);
        assert_eq!(without.value(address, TEXT.len()), None);
        assert_eq!(without.image_opened(), Some(false));
        // The ELF arm opens its reader, which is not an image.
        let with = StringValues::new(Some(source), true);
        assert_eq!(
            with.value(address, TEXT.len()).as_deref(),
            Some("hello from damsel elf")
        );
        assert_eq!(with.image_opened(), Some(false));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_shared_cache_projection_is_an_image() {
        let source = ProjectImageSource::SharedCache {
            cache: fixture("shared-cache-corpus/valid-single-arm64.cache"),
            selector: "Foundation".to_string(),
        };
        let values = StringValues::new(Some(source), true);
        assert_eq!(values.image_opened(), None);
        values.value(0, 4);
        assert_eq!(values.image_opened(), Some(true));
    }

    #[test]
    fn a_missing_shared_cache_gives_no_values() {
        let source = ProjectImageSource::SharedCache {
            cache: fixture("shared-cache-corpus/no-such.cache"),
            selector: "Foundation".to_string(),
        };
        let values = StringValues::new(Some(source), true);
        assert_eq!(values.value(0, 4), None);
        assert_eq!(values.image_opened(), Some(false));
    }
}
