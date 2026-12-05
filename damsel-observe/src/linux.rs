//! Linux collector: reads `/proc/<pid>`.
//!
//! Everything here is readable without privilege for a process the
//! kernel lets the caller inspect (same user, and the ptrace access
//! check for `maps` and `syscall`).

use crate::error::ObserveError;
use crate::model::{ProcessSnapshot, ThreadActivity, ThreadSnapshot};
use crate::model::MemoryRegion;
use crate::procfs::{
    MapsLimits, MapsRead, MapsReadError, parse_context_switches, parse_syscall, parse_thread_stat,
    read_maps,
};
use crate::elf::read_module;
use crate::report::{
    FileState, ModuleFile, ModuleImage, ModuleLoader, ProcessReport, build_report,
};
use crate::trace::{TraceFile, TraceFileLoader};
use std::io::ErrorKind;

/// `ESRCH`: the task went away between opening and reading its file.
const NO_SUCH_PROCESS: i32 = 3;

enum ReadError {
    Gone,
    Denied,
    Other(String),
}

fn read_error(error: std::io::Error) -> ReadError {
    if error.kind() == ErrorKind::NotFound || error.raw_os_error() == Some(NO_SUCH_PROCESS) {
        ReadError::Gone
    } else if error.kind() == ErrorKind::PermissionDenied {
        ReadError::Denied
    } else {
        ReadError::Other(error.to_string())
    }
}

/// The longest per-thread `/proc` file read: `stat`, `status` and
/// `syscall` are a few hundred bytes; a thread name is at most 16.
const MAX_THREAD_FILE_BYTES: u64 = 64 * 1024;

/// Read a small `/proc` text file, at most [`MAX_THREAD_FILE_BYTES`].
/// Kernel text is ASCII apart from file and thread names, which need
/// not be UTF-8: those bytes are replaced.
fn read(path: &str) -> Result<String, ReadError> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_THREAD_FILE_BYTES).read_to_end(&mut bytes))
        .map_err(read_error)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn process_error(pid: u32, path: String, error: ReadError) -> ObserveError {
    match error {
        ReadError::Gone => ObserveError::ProcessNotFound { pid },
        ReadError::Denied => ObserveError::PermissionDenied { pid, path },
        ReadError::Other(message) => ObserveError::Io { path, message },
    }
}

pub(crate) fn snapshot(pid: u32) -> Result<ProcessSnapshot, ObserveError> {
    snapshot_in("/proc", pid)
}

/// The snapshot of process `pid` from the process file system mounted
/// at `root`.
fn snapshot_in(root: &str, pid: u32) -> Result<ProcessSnapshot, ObserveError> {
    let maps_path = format!("{root}/{pid}/maps");
    let maps = std::fs::File::open(&maps_path)
        .map_err(|error| process_error(pid, maps_path.clone(), read_error(error)))?;
    let MapsRead { regions, notes } =
        read_maps(std::io::BufReader::new(maps), MapsLimits::default()).map_err(|error| {
            match error {
                MapsReadError::Io(error) => process_error(pid, maps_path.clone(), read_error(error)),
                MapsReadError::Parse(error) => ObserveError::Parse(error),
            }
        })?;

    let task_dir = format!("{root}/{pid}/task");
    let entries = std::fs::read_dir(&task_dir).map_err(|error| {
        let error = match error.kind() {
            ErrorKind::NotFound => ReadError::Gone,
            ErrorKind::PermissionDenied => ReadError::Denied,
            _ => ReadError::Other(error.to_string()),
        };
        process_error(pid, task_dir.clone(), error)
    })?;
    let mut tids: Vec<u32> = entries
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .collect();
    tids.sort_unstable();

    let mut threads = Vec::with_capacity(tids.len());
    for tid in tids {
        match thread_snapshot(root, pid, tid) {
            Ok(thread) => threads.push(thread),
            // The thread exited after it was listed: leave it out.
            Err(ObserveError::ProcessNotFound { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    if threads.is_empty() {
        // A process has at least one thread: this one exited while it
        // was being read.
        return Err(ObserveError::ProcessNotFound { pid });
    }
    Ok(ProcessSnapshot {
        pid,
        regions,
        threads,
        notes,
    })
}

fn thread_snapshot(root: &str, pid: u32, tid: u32) -> Result<ThreadSnapshot, ObserveError> {
    let base = format!("{root}/{pid}/task/{tid}");
    let stat_path = format!("{base}/stat");
    let stat = read(&stat_path).map_err(|error| process_error(pid, stat_path, error))?;
    let stat = parse_thread_stat(&stat)?;

    // Both files are optional detail: a kernel built without them, a
    // refused read, or a thread that exits right now must not hide a
    // thread whose `stat` was just read.
    let switches = read(&format!("{base}/status"))
        .map(|text| parse_context_switches(&text))
        .unwrap_or_default();
    let activity = match read(&format!("{base}/syscall")) {
        Ok(text) => parse_syscall(&text)?,
        Err(_) => ThreadActivity::Unknown,
    };
    Ok(ThreadSnapshot {
        tid: stat.tid,
        name: stat.name,
        state: stat.state,
        user_ticks: stat.user_ticks,
        system_ticks: stat.system_ticks,
        minor_faults: stat.minor_faults,
        major_faults: stat.major_faults,
        voluntary_switches: switches.voluntary,
        involuntary_switches: switches.involuntary,
        activity,
    })
}

/// Opens the files behind the mappings of one process.
///
/// A path in a memory map is a path in the view of the process. Each
/// view is a directory that path is looked up under: first the root
/// directory of the process (`/proc/<pid>/root`), which is right for a
/// process in another mount namespace or a changed root, then the plain
/// path.
pub(crate) struct ProcessFiles {
    views: Vec<String>,
    limits: ReadLimits,
    /// Bytes read from module files so far.
    read: u64,
    /// Bytes the symbol indexes read so far take.
    indexed: u64,
}

/// How much of the module files one snapshot reads. The files are the
/// choice of the observed process, which can map a file of any size.
#[derive(Debug, Clone, Copy)]
struct ReadLimits {
    /// The largest file read as an image, in bytes.
    file: u64,
    /// The bytes read over all the module files of one snapshot.
    snapshot: u64,
    /// The bytes the symbol indexes of one snapshot take together.
    index: u64,
}

/// The largest module file read as an image: 1 GiB.
const MAX_IMAGE_BYTES: u64 = 1 << 30;

/// The bytes one snapshot reads from module files: 4 GiB.
const MAX_SNAPSHOT_BYTES: u64 = 4 << 30;

/// The bytes one snapshot keeps as symbol indexes: 1 GiB.
const MAX_INDEX_BYTES: u64 = 1 << 30;

impl ProcessFiles {
    pub(crate) fn of(pid: u32) -> Self {
        Self::under(vec![format!("/proc/{pid}/root"), String::new()])
    }

    fn under(views: Vec<String>) -> Self {
        Self {
            views,
            limits: ReadLimits {
                file: MAX_IMAGE_BYTES,
                snapshot: MAX_SNAPSHOT_BYTES,
                index: MAX_INDEX_BYTES,
            },
            read: 0,
            indexed: 0,
        }
    }

    #[cfg(test)]
    fn with_limits(mut self, limits: ReadLimits) -> Self {
        self.limits = limits;
        self
    }
}

/// `O_NONBLOCK` on x86_64 and arm64: an open that never waits, for the
/// case that the path became a pipe after it was looked at.
const NO_WAIT: i32 = 0o4000;

/// `O_PATH` on x86_64 and arm64: a handle on a path that opens nothing.
const PATH_ONLY: i32 = 0o10000000;

/// `O_NOCTTY` on x86_64 and arm64.
const NO_TERMINAL: i32 = 0o400;

/// What [`open_regular`] found at a path.
pub(crate) enum Opened {
    /// A regular file, open for reading, and its metadata.
    File(std::fs::File, std::fs::Metadata),
    /// Something else: a directory, a device, a pipe, a socket.
    Other(std::fs::Metadata),
}

/// Open `path` for reading only when it names a regular file, and open
/// nothing else on the way.
///
/// The observed process can change what a path names at any time: a
/// look at the path followed by an open of the path can open a pipe or
/// a device that was put there in between, which can block or have
/// effects. So the path is resolved once, into a handle that opens
/// nothing (`O_PATH`); the handle is looked at, and only a regular file
/// is opened for reading, through the handle itself.
pub(crate) fn open_regular(path: &str) -> std::io::Result<Opened> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(PATH_ONLY)
        .open(path)?;
    let looked = handle.metadata()?;
    if !looked.is_file() {
        return Ok(Opened::Other(looked));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(NO_WAIT | NO_TERMINAL)
        .open(format!("/proc/self/fd/{}", handle.as_raw_fd()))?;
    let metadata = file.metadata()?;
    Ok(Opened::File(file, metadata))
}

/// First bytes of an ELF file.
const ELF_MAGIC: &[u8; 4] = b"\x7fELF";

/// Why a mapped file gave no image.
enum NoImage {
    /// It is not an image this crate reads, or it could not be read.
    Not(String),
    /// It starts like an image and was left unread for its size.
    OverLimit(String),
}

fn mebibytes(bytes: u64) -> String {
    format!("{} MiB", bytes.div_ceil(1 << 20))
}

impl ProcessFiles {
    /// Read `file`, of `size` bytes, as an image when it starts like
    /// one. A mapped file can be data of any size: only its first bytes
    /// are read to tell. An image is read whole, so its size is held
    /// against the limits first, and the read itself stops at the limit
    /// for a file that grows meanwhile.
    fn read_image(
        &mut self,
        mut file: std::fs::File,
        size: u64,
    ) -> Result<(ModuleImage, Option<String>), NoImage> {
        use std::io::Read;
        let cannot_read = |error| NoImage::Not(format!("cannot read the file: {error}"));
        let mut bytes = Vec::new();
        let read = file
            .by_ref()
            .take(ELF_MAGIC.len() as u64)
            .read_to_end(&mut bytes)
            .map_err(cannot_read)?;
        self.read = self.read.saturating_add(read as u64);
        if read < ELF_MAGIC.len() || bytes != ELF_MAGIC {
            return Err(NoImage::Not("not an ELF file".to_string()));
        }

        let over_file = |size: u64| {
            NoImage::OverLimit(format!(
                "the file is {}: an image over {} is not read",
                mebibytes(size),
                mebibytes(self.limits.file)
            ))
        };
        if size > self.limits.file {
            return Err(over_file(size));
        }
        let left = self
            .limits
            .snapshot
            .saturating_sub(self.read.saturating_sub(read as u64));
        if size > left {
            return Err(NoImage::OverLimit(format!(
                "the file is {}: with the module files read before it that is more than the {} one snapshot reads",
                mebibytes(size),
                mebibytes(self.limits.snapshot)
            )));
        }
        // One byte past the limit tells a file that grew from one that
        // fits.
        let most = self.limits.file.min(left);
        let rest = file
            // The size was taken before the first bytes were read: the
            // file can have grown past a budget smaller than them.
            .take(most.saturating_sub(read as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(cannot_read)?;
        self.read = self.read.saturating_add(rest as u64);
        if bytes.len() as u64 > most {
            return Err(over_file(bytes.len() as u64));
        }
        let parts = read_module(&bytes, self.limits.index.saturating_sub(self.indexed))
            .map_err(|error| NoImage::Not(format!("not an ELF file this build reads: {error}")))?;
        self.indexed = self.indexed.saturating_add(parts.index_bytes);
        Ok((
            ModuleImage {
                layout: parts.layout,
                symbols: parts.symbols,
                build_id: parts.build_id,
            },
            parts.note,
        ))
    }
}

impl ModuleLoader for ProcessFiles {
    /// The file is the mapped one when its inode number is the one the
    /// memory map gives. The device is not compared: for a file on
    /// btrfs or an overlay the memory map and `stat` name different
    /// devices for one file. An unrelated file with the same inode
    /// number on another file system would pass; its segment table
    /// then has to fit the mappings as well before anything is placed
    /// in it.
    fn load(&mut self, path: &str, region: &MemoryRegion) -> ModuleFile {
        use std::os::unix::fs::MetadataExt;
        let mut other_inode = None;
        let mut failure = None;
        for view in self.views.clone() {
            let candidate = format!("{view}{path}");
            let (file, metadata) = match open_regular(&candidate) {
                Ok(Opened::File(file, metadata)) => (file, metadata),
                Ok(Opened::Other(metadata)) if metadata.ino() == region.inode => {
                    return ModuleFile {
                        state: FileState::Same,
                        opened_at: None,
                        detail: Some("not a regular file".to_string()),
                        image: None,
                    };
                }
                Ok(Opened::Other(metadata)) => {
                    other_inode.get_or_insert(metadata.ino());
                    continue;
                }
                Err(error) => {
                    failure.get_or_insert(format!("cannot open {candidate}: {error}"));
                    continue;
                }
            };
            if metadata.ino() != region.inode {
                other_inode.get_or_insert(metadata.ino());
                continue;
            }
            let (state, image, detail) = match self.read_image(file, metadata.len()) {
                Ok((image, note)) => (FileState::Same, Some(image), note),
                Err(NoImage::Not(detail)) => (FileState::Same, None, Some(detail)),
                Err(NoImage::OverLimit(detail)) => (FileState::OverLimit, None, Some(detail)),
            };
            return ModuleFile {
                state,
                opened_at: Some(candidate),
                detail,
                image,
            };
        }
        match other_inode {
            Some(inode) => ModuleFile {
                state: FileState::Replaced,
                opened_at: None,
                detail: Some(format!(
                    "the path names the file with inode {inode}, the mapping is of inode {}",
                    region.inode
                )),
                image: None,
            },
            None => ModuleFile {
                state: FileState::Unreadable,
                opened_at: None,
                detail: failure.or_else(|| Some("no path to look the file up under".to_string())),
                image: None,
            },
        }
    }
}

/// Opens the files that the frames of a trace are in, by their plain
/// path, with the read limits of a snapshot.
///
/// The traced process may be gone, so its files cannot be compared
/// with what it mapped. The loader gives the time the file's inode last
/// changed (written, renamed into place, its rights changed): the
/// kernel sets it itself and no user can set it back, so a frame of a
/// call made before that time is not placed in the file. The names
/// strace printed are checked against the file as well (see
/// `build_trace_report`).
pub(crate) struct TraceFiles {
    files: ProcessFiles,
}

impl TraceFiles {
    pub(crate) fn new() -> Self {
        Self {
            files: ProcessFiles::under(vec![String::new()]),
        }
    }
}

/// Change time of a file, in microseconds since the epoch, rounded up.
fn changed_us(metadata: &std::fs::Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    let seconds = u64::try_from(metadata.ctime()).ok()?;
    let nanos = u64::try_from(metadata.ctime_nsec()).ok()?;
    seconds
        .checked_mul(1_000_000)?
        .checked_add(nanos.div_ceil(1000))
}

impl TraceFileLoader for TraceFiles {
    fn load(&mut self, path: &str) -> TraceFile {
        let failed = |state: &'static str, detail: String| TraceFile {
            state,
            detail: Some(detail),
            image: None,
            changed_us: None,
        };
        // One lookup: the path is resolved once into a handle, and only a
        // regular file is opened through it, so the path cannot be swapped
        // for a device or a pipe in between.
        let (file, metadata) = match open_regular(path) {
            Ok(Opened::File(file, metadata)) => (file, metadata),
            Ok(Opened::Other(_)) => {
                return failed("not_an_image", format!("{path} is not a regular file"));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return failed("deleted", format!("{path} is not there any more"));
            }
            Err(error) => return failed("unreadable", format!("cannot open {path}: {error}")),
        };
        let changed_us = changed_us(&metadata);
        match self.files.read_image(file, metadata.len()) {
            Ok((image, note)) => TraceFile {
                state: "read",
                detail: note,
                image: Some(image),
                changed_us,
            },
            Err(NoImage::Not(detail)) => failed("not_an_image", detail),
            Err(NoImage::OverLimit(detail)) => failed("over_limit", detail),
        }
    }
}

/// The report of process `pid`: one snapshot, with the module files
/// opened as the process sees them.
pub(crate) fn report(pid: u32) -> Result<ProcessReport, ObserveError> {
    let taken = snapshot(pid)?;
    let mut report = build_report(&taken, &mut ProcessFiles::of(pid));
    report.executable = std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .map(|path| path.to_string_lossy().into_owned());
    Ok(report)
}

#[cfg(test)]
mod file_tests {
    //! The file comparison on real files. The image is the test program
    //! itself: an ELF file that is certainly there.

    use super::{MAX_IMAGE_BYTES, Opened, ProcessFiles, ReadLimits, open_regular};
    use crate::model::{Backing, MemoryRegion, Permissions};
    use crate::report::{FileState, ModuleLoader};
    use std::fs;
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    use std::path::Path;

    /// A mapping of the file with `inode` that the kernel printed as
    /// `path`.
    fn mapping(path: &str, inode: u64) -> MemoryRegion {
        MemoryRegion {
            start: 0x7f00_0000_0000,
            end: 0x7f00_0000_1000,
            permissions: Permissions {
                read: true,
                write: false,
                execute: true,
                shared: false,
            },
            offset: 0,
            device: "fe:00".to_string(),
            inode,
            backing: Backing::File(path.to_string()),
            deleted: false,
        }
    }

    /// A directory that stands for the root directory of a process,
    /// with a copy of this test program at `path` inside it. Returns
    /// the inode of the copy.
    fn view_with_image(path: &str) -> (tempfile::TempDir, u64) {
        let view = tempfile::tempdir().expect("temporary directory");
        let inside = view.path().join(path.trim_start_matches('/'));
        fs::create_dir_all(inside.parent().expect("parent")).expect("directories");
        fs::copy(std::env::current_exe().expect("test program"), &inside).expect("copy");
        let inode = fs::metadata(&inside).expect("metadata").ino();
        (view, inode)
    }

    fn text(path: &Path) -> String {
        path.to_str().expect("utf-8 path").to_string()
    }

    #[test]
    fn the_file_with_the_mapped_inode_is_read_as_an_image() {
        let (view, inode) = view_with_image("/opt/app/server");
        let mut files = ProcessFiles::under(vec![text(view.path())]);
        let file = files.load("/opt/app/server", &mapping("/opt/app/server", inode));
        assert_eq!(file.state, FileState::Same);
        assert_eq!(file.detail, None);
        let image = file.image.expect("an image");
        assert!(image.layout.segments.iter().any(|segment| segment.executable));
        assert!(!image.symbols.is_empty());
    }

    #[test]
    fn another_file_at_the_path_is_not_read() {
        let (view, inode) = view_with_image("/opt/app/server");
        let mut files = ProcessFiles::under(vec![text(view.path())]);
        let file = files.load("/opt/app/server", &mapping("/opt/app/server", inode + 1));
        assert_eq!(file.state, FileState::Replaced);
        assert!(file.image.is_none());
        let detail = file.detail.expect("says which files");
        assert!(detail.contains(&inode.to_string()), "{detail}");
        assert!(detail.contains(&(inode + 1).to_string()), "{detail}");
    }

    #[test]
    fn the_view_that_holds_the_mapped_file_is_the_one_read() {
        // The same path names one file in the first view and the mapped
        // file in the second, as for a path seen from two mount
        // namespaces.
        let (first, other_inode) = view_with_image("/usr/bin/tool");
        let (second, inode) = view_with_image("/usr/bin/tool");
        assert_ne!(other_inode, inode);
        let mut files = ProcessFiles::under(vec![text(first.path()), text(second.path())]);
        let file = files.load("/usr/bin/tool", &mapping("/usr/bin/tool", inode));
        assert_eq!(file.state, FileState::Same);
        assert!(file.image.is_some());

        // A view without the path is passed over.
        let empty = tempfile::tempdir().expect("temporary directory");
        let mut files = ProcessFiles::under(vec![text(empty.path()), text(second.path())]);
        let file = files.load("/usr/bin/tool", &mapping("/usr/bin/tool", inode));
        assert_eq!(file.state, FileState::Same);
    }

    #[test]
    fn a_mapped_file_that_is_no_image_is_the_same_file_without_an_image() {
        let view = tempfile::tempdir().expect("temporary directory");
        let data = view.path().join("locale.dat");
        fs::write(&data, b"not an image, only data that a program maps").expect("write");
        let inode = fs::metadata(&data).expect("metadata").ino();
        let mut files = ProcessFiles::under(vec![text(view.path())]);
        let file = files.load("/locale.dat", &mapping("/locale.dat", inode));
        assert_eq!(file.state, FileState::Same);
        assert!(file.image.is_none());
        assert!(file.detail.expect("says why").contains("ELF"));
    }

    /// A file of `size` bytes that starts with `start` and holds no
    /// other data (a sparse file). Returns its inode.
    fn sparse_file(path: &Path, start: &[u8], size: u64) -> u64 {
        use std::io::Write;
        let mut file = fs::File::create(path).expect("create");
        file.write_all(start).expect("write");
        file.set_len(size).expect("set the size");
        fs::metadata(path).expect("metadata").ino()
    }

    #[test]
    fn a_file_larger_than_one_image_may_be_is_not_read() {
        // The observed process chooses what it maps: four bytes make a
        // file start like an image, and its size is free.
        let view = tempfile::tempdir().expect("temporary directory");
        let inode = sparse_file(
            &view.path().join("plugin.so"),
            b"\x7fELF",
            MAX_IMAGE_BYTES + 1,
        );
        let mut files = ProcessFiles::under(vec![text(view.path())]);
        let file = files.load("/plugin.so", &mapping("/plugin.so", inode));
        assert_eq!(file.state, FileState::OverLimit);
        assert!(file.image.is_none());
        let detail = file.detail.expect("says the size and the limit");
        assert!(detail.contains("1024 MiB"), "{detail}");
        // Only the first bytes were read.
        assert_eq!(files.read, 4);
    }

    #[test]
    fn the_limit_for_one_file_is_on_images_only() {
        // A large mapped file that is no image was never read past its
        // first bytes, and is still reported as what it is.
        let view = tempfile::tempdir().expect("temporary directory");
        let inode = sparse_file(&view.path().join("table.db"), b"data", MAX_IMAGE_BYTES + 1);
        let mut files = ProcessFiles::under(vec![text(view.path())]);
        let file = files.load("/table.db", &mapping("/table.db", inode));
        assert_eq!(file.state, FileState::Same);
        assert!(file.image.is_none());
        assert!(file.detail.expect("says why").contains("ELF"));
    }

    #[test]
    fn a_file_that_grows_past_a_budget_smaller_than_its_first_bytes_stays_within_it() {
        // The size was taken while the file was under four bytes, and
        // less than four bytes of the snapshot's budget are left.
        let (view, _) = view_with_image("/opt/app/server");
        let path = view.path().join("opt/app/server");
        let mut files = ProcessFiles::under(vec![text(view.path())]).with_limits(ReadLimits {
            file: u64::MAX,
            snapshot: 2,
            index: u64::MAX,
        });
        let file = fs::File::open(&path).expect("open");
        let result = files.read_image(file, 0);
        assert!(
            matches!(result, Err(super::NoImage::OverLimit(_))),
            "an image past the budget is over the limit"
        );
        // The four bytes that tell an image, and the one past the limit.
        assert!(files.read <= 5, "read {} bytes", files.read);
    }

    #[test]
    fn the_files_of_one_snapshot_are_read_up_to_a_total() {
        let (view, first) = view_with_image("/opt/app/server");
        let copy = view.path().join("opt/app/libserver.so");
        fs::copy(view.path().join("opt/app/server"), &copy).expect("copy");
        let second = fs::metadata(&copy).expect("metadata").ino();
        let size = fs::metadata(&copy).expect("metadata").len();
        // Room for one of the two.
        let mut files = ProcessFiles::under(vec![text(view.path())]).with_limits(ReadLimits {
            file: size,
            snapshot: size + size / 2,
            index: u64::MAX,
        });

        let file = files.load("/opt/app/server", &mapping("/opt/app/server", first));
        assert_eq!(file.state, FileState::Same);
        assert!(file.image.is_some());
        assert_eq!(files.read, size);

        let file = files.load(
            "/opt/app/libserver.so",
            &mapping("/opt/app/libserver.so", second),
        );
        assert_eq!(file.state, FileState::OverLimit);
        assert!(file.image.is_none());
        let detail = file.detail.expect("says which limit");
        assert!(detail.contains("one snapshot"), "{detail}");
        // Its first bytes, to tell that it is an image, and no more.
        assert_eq!(files.read, size + 4);

        // One byte over the limit for one file is over it.
        let mut files = ProcessFiles::under(vec![text(view.path())]).with_limits(ReadLimits {
            file: size - 1,
            snapshot: u64::MAX,
            index: u64::MAX,
        });
        let file = files.load("/opt/app/server", &mapping("/opt/app/server", first));
        assert_eq!(file.state, FileState::OverLimit);
        assert_eq!(files.read, 4);
    }

    #[test]
    fn the_symbols_of_one_snapshot_are_kept_up_to_a_total() {
        let (view, first) = view_with_image("/opt/app/server");
        let copy = view.path().join("opt/app/libserver.so");
        fs::copy(view.path().join("opt/app/server"), &copy).expect("copy");
        let second = fs::metadata(&copy).expect("metadata").ino();

        // What the index of one of them takes.
        let mut files = ProcessFiles::under(vec![text(view.path())]);
        let file = files.load("/opt/app/server", &mapping("/opt/app/server", first));
        let symbols = file.image.expect("an image").symbols.len();
        let cost = files.indexed;
        assert!(cost > 40 * symbols as u64, "{cost} for {symbols} symbols");

        // Room for one of the two and a half.
        let mut files = ProcessFiles::under(vec![text(view.path())]).with_limits(ReadLimits {
            file: u64::MAX,
            snapshot: u64::MAX,
            index: cost + cost / 2,
        });
        let file = files.load("/opt/app/server", &mapping("/opt/app/server", first));
        assert_eq!(file.detail, None);
        assert_eq!(file.image.expect("an image").symbols.len(), symbols);

        let file = files.load(
            "/opt/app/libserver.so",
            &mapping("/opt/app/libserver.so", second),
        );
        assert_eq!(file.state, FileState::Same);
        let image = file.image.expect("still an image: addresses are placed in it");
        assert!(!image.layout.segments.is_empty());
        assert!(image.symbols.is_empty());
        let detail = file.detail.expect("says why there are no names");
        assert!(detail.contains("one snapshot"), "{detail}");
        assert_eq!(files.indexed, cost);
    }

    #[test]
    fn a_small_file_cannot_make_its_symbols_take_more_than_it_holds() {
        let view = tempfile::tempdir().expect("temporary directory");
        let path = view.path().join("plugin.so");
        fs::write(
            &path,
            crate::elf::test_files::with_one_name_for_all(2000, 64 << 10),
        )
        .expect("write");
        let inode = fs::metadata(&path).expect("metadata").ino();
        let mut files = ProcessFiles::under(vec![text(view.path())]);
        let file = files.load("/plugin.so", &mapping("/plugin.so", inode));
        assert_eq!(file.state, FileState::Same);
        let image = file.image.expect("an image");
        assert_eq!(image.layout.segments.len(), 1);
        assert!(image.symbols.is_empty());
        assert!(file.detail.expect("says why").contains("than the file"));
        assert_eq!(files.indexed, 0);
    }

    #[test]
    fn a_device_is_not_opened() {
        // `/dev/null` under the root view: the mapped file, and nothing
        // to read.
        let inode = fs::metadata("/dev/null").expect("metadata").ino();
        let mut files = ProcessFiles::under(vec![String::new()]);
        let file = files.load("/dev/null", &mapping("/dev/null", inode));
        assert_eq!(file.state, FileState::Same);
        assert!(file.image.is_none());
        assert_eq!(file.opened_at, None);
        assert_eq!(file.detail.as_deref(), Some("not a regular file"));
    }

    #[test]
    fn a_path_in_no_view_is_unreadable() {
        let view = tempfile::tempdir().expect("temporary directory");
        let mut files = ProcessFiles::under(vec![text(view.path())]);
        let file = files.load("/gone/away", &mapping("/gone/away", 7));
        assert_eq!(file.state, FileState::Unreadable);
        assert!(file.image.is_none());
        assert!(file.detail.is_some());
    }

    /// A pipe at `path`, and a thread that waits to write into it. Its
    /// open returns only when something opens the pipe for reading.
    fn pipe_with_a_writer(path: &Path) -> std::thread::JoinHandle<()> {
        let made = std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .expect("mkfifo");
        assert!(made.success());
        let path = path.to_path_buf();
        let writer = std::thread::spawn(move || {
            let _ = fs::OpenOptions::new().write(true).open(path);
        });
        // Let the writer reach its open: a reader that comes and goes
        // before it would not let it through.
        std::thread::sleep(std::time::Duration::from_millis(200));
        writer
    }

    /// Whether the writer got through, which it does only when the pipe
    /// was opened for reading. The writer is let through afterwards.
    fn pipe_was_opened(path: &Path, writer: std::thread::JoinHandle<()>) -> bool {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let opened = writer.is_finished();
        if !opened {
            use std::os::unix::fs::OpenOptionsExt;
            let _reader = fs::OpenOptions::new()
                .read(true)
                .custom_flags(super::NO_WAIT)
                .open(path);
            writer.join().expect("writer");
        }
        opened
    }

    #[test]
    fn a_pipe_is_never_opened_by_its_path_or_by_a_link_to_it() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let pipe = dir.path().join("pipe");
        let writer = pipe_with_a_writer(&pipe);
        assert!(matches!(
            open_regular(&text(&pipe)),
            Ok(Opened::Other(metadata)) if metadata.file_type().is_fifo()
        ));
        assert!(!pipe_was_opened(&pipe, writer), "the pipe was opened");

        let other = dir.path().join("other");
        let writer = pipe_with_a_writer(&other);
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&other, &link).expect("link");
        assert!(matches!(open_regular(&text(&link)), Ok(Opened::Other(_))));
        assert!(!pipe_was_opened(&other, writer), "the pipe was opened through the link");
    }

    #[test]
    fn a_regular_file_is_opened_and_a_directory_is_not() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let file = dir.path().join("file");
        fs::write(&file, b"bytes").expect("write");
        match open_regular(&text(&file)) {
            Ok(Opened::File(mut opened, metadata)) => {
                use std::io::Read;
                assert_eq!(metadata.ino(), fs::metadata(&file).expect("metadata").ino());
                let mut bytes = Vec::new();
                opened.read_to_end(&mut bytes).expect("read");
                assert_eq!(bytes, b"bytes");
            }
            _ => panic!("not opened"),
        }
        assert!(matches!(open_regular(&text(dir.path())), Ok(Opened::Other(_))));
        assert!(open_regular(&text(&dir.path().join("missing"))).is_err());
    }
}

#[cfg(test)]
mod tests {
    //! The collector on a directory tree shaped like `/proc`, for the
    //! cases a live kernel cannot be made to show on demand: a file that
    //! is missing, and threads that went away after they were listed.
    //! The file contents are text captured from a real kernel.

    use super::snapshot_in;
    use crate::error::ObserveError;
    use crate::model::ThreadActivity;
    use std::fs;
    use std::path::Path;

    const PID: u32 = 1127;
    const MAPS: &str = "\
560f5d6c9000-560f5d6ca000 r--p 00000000 fe:00 688186                     /work/probe
7ffd72db1000-7ffd72dd5000 rw-p 00000000 00:00 0                          [stack]
";
    const STAT: &str = "1127 (probe bin) S 1112 1127 1112 0 -1 4194304 143 0 0 0 0 0 0 0 20 0 1 0 97909 2764800 402 18446744073709551615 94623991899952 94623991900416 140726530539840 0 0 0 0 0 0 1 0 0 17 2 0 0 0 0 0 94623991909104 94623991909184 94624574898176 140726530546980 140726530547007 140726530547007 140726530559965 0\n";
    const STATUS: &str = "Name:\tprobe bin\nThreads:\t1\nvoluntary_ctxt_switches:\t5\nnonvoluntary_ctxt_switches:\t12\n";
    const SYSCALL: &str = "230 0x0 0x0 0x7ffd72dcffe0 0x7ffd72dcffe0 0x7f0311804b20 0x0 0x7ffd72dcff50 0x7f03116ecb3a\n";

    /// A process directory with its map and one directory per thread.
    /// Each thread gets the files named for it.
    fn tree(threads: &[(u32, &[&str])]) -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("temporary directory");
        let process = root.path().join(PID.to_string());
        fs::create_dir_all(process.join("task")).expect("task directory");
        fs::write(process.join("maps"), MAPS).expect("maps");
        for (tid, files) in threads {
            let thread = process.join("task").join(tid.to_string());
            fs::create_dir(&thread).expect("thread directory");
            for file in *files {
                let text = match *file {
                    "stat" => STAT.replacen("1127", &tid.to_string(), 1),
                    "status" => STATUS.to_string(),
                    "syscall" => SYSCALL.to_string(),
                    other => panic!("no text for {other}"),
                };
                fs::write(thread.join(file), text).expect("thread file");
            }
        }
        root
    }

    fn root_of(tree: &tempfile::TempDir) -> &str {
        Path::to_str(tree.path()).expect("utf-8 path")
    }

    #[test]
    fn a_complete_tree_reads_like_a_process() {
        let tree = tree(&[(PID, &["stat", "status", "syscall"])]);
        let taken = snapshot_in(root_of(&tree), PID).expect("reads");
        assert_eq!(taken.regions.len(), 2);
        assert_eq!(taken.threads.len(), 1);
        assert_eq!(taken.threads[0].tid, PID);
        assert_eq!(taken.threads[0].voluntary_switches, Some(5));
        assert_eq!(
            taken.threads[0].activity.program_counter(),
            Some(0x7f03_116e_cb3a)
        );
    }

    #[test]
    fn a_thread_without_a_syscall_file_is_still_listed() {
        // A kernel built without the file: the thread is there, what it
        // is doing is unknown.
        let tree = tree(&[(PID, &["stat", "status"])]);
        let taken = snapshot_in(root_of(&tree), PID).expect("reads");
        assert_eq!(taken.threads.len(), 1);
        assert_eq!(taken.threads[0].activity, ThreadActivity::Unknown);
        assert_eq!(taken.threads[0].voluntary_switches, Some(5));
    }

    #[test]
    fn a_thread_that_went_away_after_it_was_listed_is_left_out() {
        let tree = tree(&[(PID, &["stat", "status", "syscall"]), (1130, &[])]);
        let taken = snapshot_in(root_of(&tree), PID).expect("reads");
        assert_eq!(taken.threads.len(), 1);
        assert_eq!(taken.threads[0].tid, PID);
    }

    #[test]
    fn a_process_whose_threads_all_went_away_is_not_found() {
        // The process exited between the read of its map and the read
        // of its threads.
        let tree = tree(&[(PID, &[]), (1130, &[])]);
        assert_eq!(
            snapshot_in(root_of(&tree), PID),
            Err(ObserveError::ProcessNotFound { pid: PID })
        );
        let no_threads = self::tree(&[]);
        assert_eq!(
            snapshot_in(root_of(&no_threads), PID),
            Err(ObserveError::ProcessNotFound { pid: PID })
        );
    }
}
