//! The loaded binaries of the projects a server is not bound to (#348).
//!
//! A server started without `--project` is asked for a project by its
//! directory, and the routes that read the project's binary share the
//! images kept here: a warm request does not read or parse the file.
//!
//! A kept image is used only while its file is what it was when the image
//! was loaded ([`FileIdentity`]), which every request checks. The images
//! are bounded by count and by bytes; the least recently used goes first.
//!
//! The list is a `Vec` in order of use. With [`MAX_PROJECT_IMAGES`]
//! entries a scan is a few string compares, and the byte bound and the
//! identity check are specific to this server, so an LRU crate (`hashlink`
//! is in the lock file through `rusqlite`, bounded by count only) would be
//! a new direct dependency that replaces about ten of these lines.

use super::image::ServedImage;
use crate::{CliRunError, ProjectImageSource};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// Most project images kept.
///
/// A page works on one project; a second and a third are the other side
/// of a comparison or a library of the first. Four covers that, and each
/// kept image also holds its parsed tables, which the byte bound does not
/// count; it counts only the lookup tables of the disassembler.
pub(super) const MAX_PROJECT_IMAGES: usize = 4;

/// Most bytes the kept images hold together: their files, and the lookup
/// tables of their disassemblers once a request has built them
/// (`ServedImage::index_bytes`). An image with more is served and not
/// kept: its requests load it each time, as before #348.
///
/// The bound has to admit the binaries the reload cost most for, and a
/// project's binary has no size limit, unlike an upload. The largest
/// program on the machine the change was measured on is a browser of
/// 295 MiB; 1 GiB keeps three of that size, or one of a debug build
/// several times larger. Without the kept images a request already held
/// its whole binary, so the bound adds no new peak for one image, only
/// what stays between requests.
const MAX_PROJECT_IMAGE_BYTES: usize = 1 << 30;

/// How long a file must have been left alone before its image is kept.
///
/// A file written twice within one step of its file system's clock, with
/// the same length, has the same identity before and after the second
/// write. An image loaded between the two writes would be served for the
/// new bytes. So the image of a file that changed less than this long
/// before the load is served and not kept: by the next request either the
/// time has passed or the file's times have moved. Two seconds is the
/// coarsest step of the file systems in use (FAT; one second on HFS+ and
/// ext3). The check compares the file's times with this machine's clock,
/// so it does not cover a file server whose clock is further off than
/// this.
const SETTLE_TIME: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy)]
struct Limits {
    images: usize,
    bytes: usize,
    settle: Duration,
}

/// What tells one state of a project's binary from another without
/// reading it. Two equal identities are taken to be the same bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileIdentity {
    /// The path as the project names it: the image's label comes from it.
    source: PathBuf,
    /// The file the path leads to now: a link that is pointed at another
    /// file is another file.
    canonical: PathBuf,
    len: u64,
    modified: SystemTime,
    /// The device and the inode: another file moved to the same name is
    /// another file, whatever its length and modification time.
    #[cfg(unix)]
    node: (u64, u64),
    /// The inode change time, in seconds and nanoseconds. Unlike the
    /// modification time, a program cannot set it: a write that keeps or
    /// restores the modification time (`cp -p`) still moves it.
    #[cfg(unix)]
    changed: (i64, i64),
}

impl FileIdentity {
    /// `None` for a path that leads to no file, or to one that cannot be
    /// examined.
    fn of(source: &Path) -> Option<Self> {
        let canonical = source.canonicalize().ok()?;
        let metadata = std::fs::metadata(&canonical).ok()?;
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        Some(Self {
            source: source.to_path_buf(),
            len: metadata.len(),
            modified: metadata.modified().ok()?,
            #[cfg(unix)]
            node: (metadata.dev(), metadata.ino()),
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            canonical,
        })
    }

    /// Whether the file's times are at least `settle` away from `now`; see
    /// [`SETTLE_TIME`]. A time ahead of the clock counts by its distance
    /// too: only a time close to `now` can repeat on a later write.
    fn settled(&self, now: SystemTime, settle: Duration) -> bool {
        let apart = |time: SystemTime| match now.duration_since(time) {
            Ok(behind) => behind,
            Err(ahead) => ahead.duration(),
        };
        // The change time, where there is one. `None` also for one that
        // is not a time after 1970, which is far from now.
        #[cfg(unix)]
        let changed = u64::try_from(self.changed.0)
            .ok()
            .zip(u32::try_from(self.changed.1).ok())
            .and_then(|(seconds, nanos)| {
                SystemTime::UNIX_EPOCH.checked_add(Duration::new(seconds, nanos))
            });
        #[cfg(not(unix))]
        let changed: Option<SystemTime> = None;
        apart(self.modified) >= settle && changed.is_none_or(|changed| apart(changed) >= settle)
    }
}

/// The identity of the file a project was analysed from.
///
/// `None` for a project whose binary is not one file that a `stat` tells
/// apart: an image projected from a shared cache, which is read from the
/// cache's several files; a project with no binary; a binary that is gone
/// or cannot be examined. Such a project is loaded for each request, so
/// its answer or its error is the load's.
fn source_identity(project_dir: &Path) -> Option<FileIdentity> {
    match crate::project_image_source(project_dir) {
        Ok(Some(ProjectImageSource::File(source))) => FileIdentity::of(&source),
        Ok(Some(ProjectImageSource::SharedCache { .. }) | None) | Err(_) => None,
    }
}

struct KeptImage {
    /// The project id of the request, as the routes receive it.
    project: String,
    identity: FileIdentity,
    image: Arc<ServedImage>,
    /// The file bytes the image holds.
    bytes: usize,
}

impl KeptImage {
    /// What the image counts against the byte bound now: its file, and the
    /// lookup tables built since it was kept.
    fn counted_bytes(&self) -> usize {
        self.bytes + self.image.index_bytes()
    }
}

/// The project images a server keeps between requests.
///
/// Threads: the server answers one request at a time, on the one thread
/// of its runtime, and a route does not yield while it works. So today
/// the lock is never contended and no two loads overlap. Nothing here
/// depends on that. The lock is held only to look at the list and to
/// change it, never while a file is read or parsed, so a request for one
/// project would not wait for the load of another. Two requests that
/// overlap on a project that is not kept would both load it, and the
/// second to finish drops its copy and answers from the first's
/// ([`ProjectImages::keep`]): one copy stays. Making the second wait for
/// the first instead is not written, because this server cannot run it.
pub(super) struct ProjectImages {
    limits: Limits,
    /// The kept images, the least recently used first.
    kept: Mutex<Vec<KeptImage>>,
}

impl ProjectImages {
    pub(super) fn new() -> Self {
        Self::with_limits(Limits {
            images: MAX_PROJECT_IMAGES,
            bytes: MAX_PROJECT_IMAGE_BYTES,
            settle: SETTLE_TIME,
        })
    }

    fn with_limits(limits: Limits) -> Self {
        Self {
            limits,
            kept: Mutex::new(Vec::new()),
        }
    }

    /// For tests that write a binary and ask for it at once: the bounds
    /// of a server, and no wait for the file to settle.
    #[cfg(test)]
    pub(super) fn without_settle_time() -> Self {
        Self::with_limits(Limits {
            images: MAX_PROJECT_IMAGES,
            bytes: MAX_PROJECT_IMAGE_BYTES,
            settle: Duration::ZERO,
        })
    }

    /// The image of the project in the directory `project_id`: the kept
    /// one while the project's binary is the file it was loaded from,
    /// else loaded now, exactly as [`ServedImage::from_project`] loads
    /// it. The error of a failed load is that function's error.
    pub(super) fn image(&self, project_id: &str) -> Result<Arc<ServedImage>, CliRunError> {
        let project_dir = Path::new(project_id);
        self.image_with(
            project_id,
            || source_identity(project_dir),
            || ServedImage::from_project(project_dir),
        )
    }

    fn image_with(
        &self,
        project: &str,
        identity: impl Fn() -> Option<FileIdentity>,
        load: impl FnOnce() -> Result<ServedImage, CliRunError>,
    ) -> Result<Arc<ServedImage>, CliRunError> {
        let before = identity();
        if let Some(image) = self.kept_image(project, before.as_ref()) {
            return Ok(image);
        }
        let image = Arc::new(load()?);
        let Some(before) = before else {
            return Ok(image);
        };
        // The identity is the file's before the load. The image is that
        // file's only when the file is still the same after the load.
        let same_file = identity().as_ref() == Some(&before);
        if !same_file || !before.settled(SystemTime::now(), self.limits.settle) {
            return Ok(image);
        }
        Ok(self.keep(project, before, image))
    }

    /// The kept image of a project whose binary has the identity
    /// `identity` now. A kept image of any other state of the binary is
    /// dropped: the file changed, or is gone.
    fn kept_image(
        &self,
        project: &str,
        identity: Option<&FileIdentity>,
    ) -> Option<Arc<ServedImage>> {
        let mut kept = self.kept.lock().expect("project images lock");
        let at = kept.iter().position(|kept| kept.project == project)?;
        let found = kept.remove(at);
        if Some(&found.identity) != identity {
            return None;
        }
        let image = Arc::clone(&found.image);
        kept.push(found);
        Some(image)
    }

    /// Keep a loaded image inside the bounds, and answer the image to
    /// serve. An image dropped here stays alive for the requests that
    /// hold it.
    fn keep(
        &self,
        project: &str,
        identity: FileIdentity,
        image: Arc<ServedImage>,
    ) -> Arc<ServedImage> {
        let bytes = image.file_bytes().len();
        if bytes > self.limits.bytes {
            return image;
        }
        let mut kept = self.kept.lock().expect("project images lock");
        if let Some(at) = kept.iter().position(|kept| kept.project == project) {
            let other = kept.remove(at);
            if other.identity == identity {
                // Another request loaded the same file during this load:
                // its image stays and this one ends with this request.
                let image = Arc::clone(&other.image);
                kept.push(other);
                return image;
            }
        }
        kept.push(KeptImage {
            project: project.to_string(),
            identity,
            image: Arc::clone(&image),
            bytes,
        });
        self.drop_over_bounds(&mut kept);
        image
    }

    /// Bring the kept images back inside the bounds after a request that
    /// may have built the lookup tables of one of them: the tables count
    /// with the image's bytes. The least recently used image goes first;
    /// where one image alone is over the byte bound, it is served and not
    /// kept, as an image whose file is over it is.
    pub(super) fn settle(&self) {
        let mut kept = self.kept.lock().expect("project images lock");
        self.drop_over_bounds(&mut kept);
    }

    fn drop_over_bounds(&self, kept: &mut Vec<KeptImage>) {
        // The new image is inside the byte bound by its file, so a new
        // image is never dropped: the tables of an image are built later.
        while kept.len() > self.limits.images
            || kept.iter().map(KeptImage::counted_bytes).sum::<usize>() > self.limits.bytes
        {
            kept.remove(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::Condvar;

    /// A scratch directory of binaries, removed when the test ends.
    struct Files(PathBuf);

    impl Files {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "damsel-ui-kept-images-{tag}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).expect("scratch directory");
            Self(root)
        }

        /// An ELF file of `len` bytes: the synthetic shared object and
        /// zeros after it.
        fn elf(&self, name: &str, len: usize) -> PathBuf {
            let mut bytes = damsel_elf::synth::shared_object();
            assert!(bytes.len() <= len);
            bytes.resize(len, 0);
            let path = self.0.join(name);
            std::fs::write(&path, bytes).expect("write the binary");
            path
        }
    }

    impl Drop for Files {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The length of the smallest file `Files::elf` writes.
    fn unit() -> usize {
        damsel_elf::synth::shared_object().len()
    }

    fn load(file: &Path) -> Result<ServedImage, CliRunError> {
        ServedImage::from_bytes("image".to_string(), std::fs::read(file).expect("read"))
    }

    /// Images with these bounds that do not wait for a file to settle.
    fn images(images: usize, bytes: usize) -> ProjectImages {
        ProjectImages::with_limits(Limits {
            images,
            bytes,
            settle: Duration::ZERO,
        })
    }

    impl ProjectImages {
        /// Ask for the image of `project`, whose binary is `file`.
        /// `loads` counts the loads.
        fn ask(&self, project: &str, file: &Path, loads: &Cell<u32>) -> Arc<ServedImage> {
            self.image_with(
                project,
                || FileIdentity::of(file),
                || {
                    loads.set(loads.get() + 1);
                    load(file)
                },
            )
            .expect("image")
        }

        /// The kept projects, the least recently used first.
        fn projects(&self) -> Vec<String> {
            let kept = self.kept.lock().expect("project images lock");
            kept.iter().map(|kept| kept.project.clone()).collect()
        }

        fn bytes(&self) -> usize {
            let kept = self.kept.lock().expect("project images lock");
            kept.iter().map(KeptImage::counted_bytes).sum()
        }
    }

    /// The bytes of the Mach-O fixture, and a scratch file of them.
    fn macho(files: &Files, name: &str) -> (PathBuf, usize) {
        let bytes = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../fixtures/bin")
                .join("arm64-symbolized"),
        )
        .expect("fixture");
        let path = files.0.join(name);
        std::fs::write(&path, &bytes).expect("write the binary");
        (path, bytes.len())
    }

    /// Build the lookup tables of a Mach-O image, as a request on it does,
    /// and return what they count.
    fn build_tables(image: &ServedImage) -> usize {
        let ServedImage::MachO(macho) = image else {
            panic!("a Mach-O image");
        };
        macho.tables();
        image.index_bytes()
    }

    #[test]
    fn the_kept_images_stay_within_the_count_bound() {
        let files = Files::new("count");
        let [a, b, c] = ["a", "b", "c"].map(|name| files.elf(name, unit()));
        let images = images(2, usize::MAX);
        let loads = Cell::new(0);

        images.ask("a", &a, &loads);
        images.ask("b", &b, &loads);
        assert_eq!(images.projects(), ["a", "b"]);
        // A use makes `a` the most recently used, so `b` goes first.
        images.ask("a", &a, &loads);
        assert_eq!(
            (loads.get(), images.projects()),
            (2, vec!["b".into(), "a".into()])
        );
        images.ask("c", &c, &loads);
        assert_eq!(images.projects(), ["a", "c"]);
        images.ask("b", &b, &loads);
        assert_eq!(
            (loads.get(), images.projects()),
            (4, vec!["c".into(), "b".into()])
        );
    }

    #[test]
    fn the_kept_images_stay_within_the_byte_bound() {
        let files = Files::new("bytes");
        let unit = unit();
        let bound = 3 * unit;
        let [a, b, c] = ["a", "b", "c"].map(|name| files.elf(name, unit));
        let large = files.elf("large", bound);
        let too_large = files.elf("too-large", bound + 1);
        let images = images(usize::MAX, bound);
        let loads = Cell::new(0);

        for (project, file) in [("a", &a), ("b", &b), ("c", &c)] {
            images.ask(project, file, &loads);
        }
        // Exactly the bound is inside it.
        assert_eq!(
            (images.projects(), images.bytes()),
            (vec!["a".into(), "b".into(), "c".into()], bound)
        );
        // An image of the whole bound leaves room for no other.
        images.ask("large", &large, &loads);
        assert_eq!(
            (images.projects(), images.bytes()),
            (vec!["large".into()], bound)
        );
        images.ask("a", &a, &loads);
        assert_eq!(
            (images.projects(), images.bytes()),
            (vec!["a".into()], unit)
        );

        // An image over the bound is served, and loaded for each request.
        let before = loads.get();
        for _ in 0..2 {
            let image = images.ask("too-large", &too_large, &loads);
            assert_eq!(image.file_bytes().len(), bound + 1);
        }
        assert_eq!(loads.get() - before, 2);
        assert_eq!(
            (images.projects(), images.bytes()),
            (vec!["a".into()], unit)
        );
    }

    /// The lookup tables of an image count with its file: a request that
    /// builds them can push the kept images over the byte bound, and the
    /// least recently used image goes, as when a file is added.
    #[test]
    fn the_lookup_tables_count_against_the_byte_bound() {
        let files = Files::new("tables");
        let (a, length) = macho(&files, "a");
        let (b, _) = macho(&files, "b");
        let tables = build_tables(&load(&a).expect("image"));
        assert!(tables > 0);
        let loads = Cell::new(0);

        // Two files fit; with the tables of one of them they do not.
        let images = images(4, 2 * length + tables - 1);
        images.ask("a", &a, &loads);
        images.ask("b", &b, &loads);
        let used = images.ask("a", &a, &loads);
        assert_eq!(
            (images.projects(), images.bytes()),
            (vec!["b".into(), "a".into()], 2 * length)
        );
        assert_eq!(build_tables(&used), tables);
        assert_eq!(images.bytes(), 2 * length + tables);
        images.settle();
        assert_eq!(
            (images.projects(), images.bytes()),
            (vec!["a".into()], length + tables)
        );
        // The dropped image is loaded again; the kept one is not.
        let before = loads.get();
        images.ask("a", &a, &loads);
        assert_eq!(loads.get(), before);
        images.ask("b", &b, &loads);
        assert_eq!(loads.get(), before + 1);
    }

    /// An image whose file and tables together pass the bound alone is
    /// served and not kept, as an image whose file passes it is.
    #[test]
    fn an_image_that_is_over_the_byte_bound_with_its_tables_is_not_kept() {
        let files = Files::new("tables-alone");
        let (a, length) = macho(&files, "a");
        let tables = build_tables(&load(&a).expect("image"));
        let loads = Cell::new(0);
        let images = images(4, length + tables - 1);

        let image = images.ask("a", &a, &loads);
        assert_eq!(images.projects(), ["a"]);
        build_tables(&image);
        images.settle();
        assert_eq!((images.projects(), images.bytes()), (vec![], 0));
        // The request that built them still holds its image and its tables.
        assert_eq!(image.index_bytes(), tables);
        // The next request loads the image and builds its tables again.
        let again = images.ask("a", &a, &loads);
        assert_eq!((loads.get(), again.index_bytes()), (2, 0));
    }

    #[test]
    fn the_image_of_a_file_that_changed_just_now_is_not_kept() {
        let files = Files::new("settle");
        let file = files.elf("a", unit());
        let loads = Cell::new(0);

        // The bounds and the wait of a server.
        let images = ProjectImages::new();
        images.ask("a", &file, &loads);
        images.ask("a", &file, &loads);
        assert_eq!((loads.get(), images.projects()), (2, vec![]));

        let identity = FileIdentity::of(&file).expect("identity");
        let now = SystemTime::now();
        let later = SETTLE_TIME + Duration::from_secs(1);
        assert!(!identity.settled(now, SETTLE_TIME));
        assert!(identity.settled(now + later, SETTLE_TIME));
        // A clock that is behind the file's times by more than the wait.
        assert!(identity.settled(now - later, SETTLE_TIME));
    }

    #[test]
    fn the_image_of_a_file_that_changes_during_its_load_is_not_kept() {
        let files = Files::new("during");
        let file = files.elf("a", unit());
        let images = images(2, usize::MAX);

        let image = images
            .image_with(
                "a",
                || FileIdentity::of(&file),
                || {
                    let image = load(&file);
                    files.elf("a", unit() + 1);
                    image
                },
            )
            .expect("image");
        assert_eq!(image.file_bytes().len(), unit());
        assert_eq!(images.projects(), Vec::<String>::new());

        let loads = Cell::new(0);
        let image = images.ask("a", &file, &loads);
        assert_eq!(image.file_bytes().len(), unit() + 1);
        assert_eq!((loads.get(), images.projects()), (1, vec!["a".into()]));
    }

    /// The server does not run two requests at once today. If it did:
    /// two loads overlap, whether of one project or of two, so the lock
    /// is not held while a file is loaded; and two overlapping loads of
    /// one project leave one image, which both requests answer from.
    #[test]
    fn overlapping_loads_do_not_wait_for_each_other_and_keep_one_copy() {
        let files = Files::new("overlap");
        let file = files.elf("a", unit());
        for projects in [["same", "same"], ["one", "other"]] {
            let images = Arc::new(images(4, usize::MAX));
            // How many loads have started; each waits for the other.
            let started = Arc::new((Mutex::new(0), Condvar::new()));
            let requests = projects.map(|project| {
                let (images, started, file) = (images.clone(), started.clone(), file.clone());
                std::thread::spawn(move || {
                    let load_with_the_other = || {
                        let (count, both) = &*started;
                        *count.lock().expect("count") += 1;
                        both.notify_all();
                        let wait = Duration::from_secs(30);
                        let (count, waited) = both
                            .wait_timeout_while(count.lock().expect("count"), wait, |count| {
                                *count < 2
                            })
                            .expect("count");
                        drop(count);
                        assert!(!waited.timed_out(), "the loads did not overlap");
                        load(&file)
                    };
                    images
                        .image_with(project, || FileIdentity::of(&file), load_with_the_other)
                        .expect("image")
                })
            });
            let [first, second] = requests.map(|request| request.join().expect("request"));
            if projects[0] == projects[1] {
                assert!(Arc::ptr_eq(&first, &second));
                assert_eq!(images.projects(), ["same"]);
                // The kept image and the two requests hold the one copy.
                assert_eq!(Arc::strong_count(&first), 3);
            } else {
                assert!(!Arc::ptr_eq(&first, &second));
                assert_eq!(images.projects().len(), 2);
            }
        }
    }
}
