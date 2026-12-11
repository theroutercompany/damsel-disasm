//! `POST /api/images/open`: open a local file by its path (#443).
//!
//! The server runs on the machine of its user, so it can read the binary
//! itself where the page would upload it. The route takes
//! `{"path": "/absolute/path"}` (`Content-Type: application/json`) and
//! answers what the upload route answers, with the `path` added. Every
//! other route that takes an image id works on the image as for an upload.
//!
//! # What the route accepts
//!
//! * An absolute path, as a JSON string. JSON text is Unicode, so a file
//!   whose name is not valid UTF-8 (possible on Unix) cannot be named; it
//!   can be opened from its own directory only by a name that is. No `~`
//!   or `.` expansion, and no trimming: a name may begin or end with a
//!   space. The page trims what the user typed.
//! * A regular file after links are followed. The file is opened once and
//!   every decision is made on the open handle (`fstat`), never on a
//!   second look at the path, so a swap between a check and the read
//!   cannot turn into a device or a directory. On Unix the open does not
//!   wait (`O_NONBLOCK`), so a pipe with no writer is refused instead of
//!   holding the server.
//! * A file of 1 to [`MAX_OPEN_BYTES`] bytes that a loader knows. The
//!   loader's refusal is the one an upload of the same bytes gets.
//!
//! # How the file is read
//!
//! The whole file is read into memory, once, and the image keeps those
//! bytes. It is not mapped. The loaders take the bytes as a `Vec<u8>` (the
//! image then owns an `Arc<[u8]>`), and a mapping would turn a file that
//! is truncated under the server into `SIGBUS`, which ends the process;
//! nothing in the workspace maps a file, so nothing protects one. A read
//! copy cannot fail that way. The cost is memory in proportion to the
//! file, bounded by [`MAX_OPEN_BYTES`]. While a file loads, the read
//! buffer and the loader's `Arc` copy of it exist together (the same as
//! for an upload and for a project's binary): a peak of about twice the
//! file, then one copy.
//!
//! The image cache counts the file's length, as for an upload, against
//! its byte bound; the newest image always stays, so a file over the
//! bound is held alone. The parsed tables are not counted, as before.
//!
//! # A file that changes
//!
//! The image holds the bytes that were read, so what it serves is never
//! the bytes of another file. But a page that shows an image of a file
//! that has since changed on disk would mislead, so the file's identity
//! (device, inode, length, modification time and inode change time) is
//! taken from the open handle before and after the read, and checked
//! again, through a fresh open of the path, on every request that names
//! the image. Any difference, or a file that cannot be opened any more,
//! answers `409 file_changed`. A write within one tick of the file
//! system's clock that keeps the length is not seen: the identity cannot
//! tell it from no write.
//!
//! The same path opened again, with the identity unchanged, answers the
//! image already held: the file is not read a second time.

use super::image::{self, ServedImage};
use super::{AppState, ImageStore, StoredImageHandle};
use crate::{CliRunError, map_macho_error, output};
use axum::Json;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use damsel_macho::MachoError;
use serde::Deserialize;
use serde_json::json;
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

/// The largest file the server opens by path. A route that reads the file
/// into memory needs a bound; this is eight times the upload bound, and
/// the same as the bytes the project image cache keeps. A file over it is
/// refused from its size, before a byte is read.
pub(super) const MAX_OPEN_BYTES: u64 = 1 << 30;

/// The largest request body: a path is far shorter than this.
const MAX_REQUEST_BYTES: usize = 64 * 1024;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenRequest {
    path: String,
}

/// What tells one state of a file from another without reading it. Two
/// equal stamps are taken to be the same bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    /// The device and the inode: another file moved to the same name is
    /// another file, whatever its length and times.
    #[cfg(unix)]
    node: (u64, u64),
    /// The inode change time, which a program cannot set: a write that
    /// restores the modification time still moves it.
    #[cfg(unix)]
    changed: (i64, i64),
}

impl Stamp {
    fn of(metadata: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(unix)]
            node: (metadata.dev(), metadata.ino()),
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

/// Where a stored image was read from, and what that file was then.
pub(super) struct Origin {
    path: PathBuf,
    stamp: Stamp,
}

impl Origin {
    /// Whether the file at the path is the file the image was read from.
    pub(super) fn check(&self) -> Result<(), ApiFailure> {
        // `stat`, not `open`: a path that is a pipe or a device now is not
        // opened by the check, and the stamp is all metadata.
        let still = stat_regular(&self.path)
            .ok()
            .map(|metadata| Stamp::of(&metadata));
        if still == Some(self.stamp) {
            Ok(())
        } else {
            Err(OpenFailure::Changed.into())
        }
    }
}

pub(super) type ApiFailure = super::ApiError;

/// Why a file was not opened. Each has a status and a code, and a message
/// that says nothing of the file's contents or of its path.
#[derive(Debug)]
enum OpenFailure {
    NotFound,
    NotRegular,
    Unreadable(String),
    Empty,
    TooLarge,
    OutOfMemory,
    /// The file differs from what it was a moment ago.
    Changed,
    /// The file reads shorter or longer than its size says, and it did not
    /// change: a file of a virtual file system (`/proc`, `/sys`).
    SizeMismatch,
    /// The loader refuses the file's first bytes.
    Format(CliRunError),
}

impl From<OpenFailure> for ApiFailure {
    fn from(failure: OpenFailure) -> Self {
        let (status, code, message) = match failure {
            OpenFailure::Format(error) => return error.into(),
            OpenFailure::NotFound => (
                StatusCode::NOT_FOUND,
                "file_not_found",
                "no file at this path".to_string(),
            ),
            OpenFailure::NotRegular => (
                StatusCode::BAD_REQUEST,
                "file_not_regular",
                "this path is not a regular file (a directory, a device, a pipe or a socket)"
                    .to_string(),
            ),
            OpenFailure::Unreadable(reason) => (
                StatusCode::BAD_REQUEST,
                "file_unreadable",
                format!("the file cannot be read: {reason}"),
            ),
            OpenFailure::Empty => (
                StatusCode::BAD_REQUEST,
                "empty_file",
                "the file is empty".to_string(),
            ),
            OpenFailure::TooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "file_too_large",
                format!(
                    "the file is larger than the {} GiB the server opens; use the command line \
                     for a file this large",
                    MAX_OPEN_BYTES >> 30
                ),
            ),
            OpenFailure::OutOfMemory => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "file_too_large",
                "the server has no memory left to read the file".to_string(),
            ),
            OpenFailure::SizeMismatch => (
                StatusCode::BAD_REQUEST,
                "file_not_regular",
                "the file does not read as long as its size says (a file of a virtual file \
                 system, such as under /proc or /sys); it is not opened"
                    .to_string(),
            ),
            OpenFailure::Changed => (
                StatusCode::CONFLICT,
                "file_changed",
                "the file changed on disk, or is gone, since it was opened; open it again"
                    .to_string(),
            ),
        };
        refusal(status, code, message)
    }
}

fn refusal(status: StatusCode, code: &'static str, message: String) -> ApiFailure {
    super::ApiError {
        status,
        error: output::ErrorResponse {
            code,
            message,
            details: None,
        },
    }
}

fn invalid(message: &str) -> ApiFailure {
    refusal(StatusCode::BAD_REQUEST, "invalid_args", message.to_string())
}

/// The metadata of the file at `path` by `stat`, links followed, without
/// opening it: a pipe, a socket or a device is refused here, so that
/// nothing is done to it (the open of a pipe matches a writer that waits
/// for it).
fn stat_regular(path: &Path) -> Result<Metadata, OpenFailure> {
    let metadata = std::fs::metadata(path).map_err(open_failure)?;
    if metadata.is_file() {
        Ok(metadata)
    } else {
        Err(OpenFailure::NotRegular)
    }
}

/// Open the regular file at `path` for reading without waiting, and take
/// its metadata from the open handle. The `stat` before the open is a
/// filter; the decision is the handle's, so that a path swapped for a
/// device or a directory in between is refused.
fn open_regular(path: &Path) -> Result<(File, Metadata), OpenFailure> {
    stat_regular(path)?;
    let file = open_nonblocking(path).map_err(open_failure)?;
    let metadata = file
        .metadata()
        .map_err(|error| OpenFailure::Unreadable(error.to_string()))?;
    if metadata.is_file() {
        Ok((file, metadata))
    } else {
        Err(OpenFailure::NotRegular)
    }
}

fn open_nonblocking(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        // A pipe with no writer would hold an open for ever, and a
        // terminal device would become the server's terminal.
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    options.open(path)
}

fn open_failure(error: io::Error) -> OpenFailure {
    if matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    ) {
        return OpenFailure::NotFound;
    }
    #[cfg(unix)]
    if matches!(
        error.raw_os_error(),
        // A socket (`ENXIO` on Linux, `EOPNOTSUPP` on macOS), or a device
        // with nothing behind it.
        Some(libc::ENXIO | libc::ENODEV | libc::EISDIR | libc::EOPNOTSUPP)
    ) {
        return OpenFailure::NotRegular;
    }
    // The operating system's own text ("Permission denied (os error 13)"):
    // it names no path.
    OpenFailure::Unreadable(error.to_string())
}

/// The first bytes of a file that are looked at before the rest is read.
/// A Mach-O (thin or fat) or an ELF is told by a magic of four bytes; the
/// kinds a loader names without serving them (a dyld shared cache, an
/// archive) are told by a longer start, which this covers with room.
const PREFIX_BYTES: usize = 4096;

/// Whether a loader knows the file that starts with `prefix`. For any
/// other file the answer is the loader's own refusal of those first bytes,
/// which names the kind as an upload of the same file does.
///
/// A file with a known magic whose header the loader refuses whatever
/// follows it (an ELF of another class, byte order or machine, an object
/// file, a 32-bit Mach-O, a thin Mach-O for another CPU, a universal file
/// with no arm64 entry) is refused here too, with the refusal an upload
/// of the whole file gets (see [`macho_header_refusal`] for where the
/// words can differ), so that it is not read first. Nothing the
/// loader could take is refused: a header these checks cannot see in
/// `prefix` passes, and the loader decides.
fn known_format(prefix: &[u8], name: &str) -> Result<(), OpenFailure> {
    if image::is_elf(prefix) {
        return image::check_uploaded_elf_header(prefix).map_err(OpenFailure::Format);
    }
    if damsel_macho::has_macho_magic(prefix) {
        return macho_header_refusal(prefix).map_or(Ok(()), |error| {
            Err(OpenFailure::Format(map_macho_error(error)))
        });
    }
    match ServedImage::from_bytes(name.to_string(), prefix.to_vec()) {
        Err(error) => Err(OpenFailure::Format(error)),
        Ok(_) => Ok(()),
    }
}

/// The loader's refusal of a Mach-O file that starts with `prefix`, when
/// its header alone decides it; `None` when the loader has to see more.
/// For a well-formed file each answer is the error the loader returns for
/// the whole file. A thin file for another CPU that is also malformed past
/// its header is named here by its CPU, where the loader, which parses the
/// load commands first, calls it malformed: both refuse it.
fn macho_header_refusal(prefix: &[u8]) -> Option<MachoError> {
    const CPU_TYPE_ARM64: u32 = 0x0100_000c;
    const CPU_SUBTYPE_MASK: u32 = 0xff00_0000;
    /// The loader reads 16 bytes to tell a kind; a shorter file gets its
    /// own refusal from the loader, so it is left to it.
    const KIND_BYTES: usize = 16;
    if prefix.len() < KIND_BYTES {
        return None;
    }
    let magic = prefix.get(..4)?;
    let word = |at: usize, big: bool| {
        let bytes: [u8; 4] = prefix.get(at..at + 4)?.try_into().ok()?;
        Some(if big {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        })
    };
    match magic {
        // A thin 32-bit file: the loader names its kind and stops.
        [0xfe, 0xed, 0xfa, 0xce] | [0xce, 0xfa, 0xed, 0xfe] => {
            Some(MachoError::UnsupportedInputKind("MachO32".to_string()))
        }
        // A thin 64-bit file for another CPU.
        [0xfe, 0xed, 0xfa, 0xcf] | [0xcf, 0xfa, 0xed, 0xfe] => {
            let big = magic[0] == 0xfe;
            let cputype = word(4, big)?;
            let cpusubtype = word(8, big)?;
            (cputype != CPU_TYPE_ARM64).then_some(MachoError::UnsupportedThinArchitecture {
                cputype,
                cpusubtype: cpusubtype & !CPU_SUBTYPE_MASK,
            })
        }
        // A universal file (big-endian header) whose whole entry table is
        // in `prefix`: no entry, or no arm64 entry.
        [0xca, 0xfe, 0xba, 0xbe] | [0xca, 0xfe, 0xba, 0xbf] => {
            let entry = if magic[3] == 0xbe { 20 } else { 32 };
            let count = usize::try_from(word(4, true)?).ok()?;
            let table = prefix.get(8..count.checked_mul(entry)?.checked_add(8)?)?;
            if count == 0 {
                return Some(MachoError::MalformedFatBinary(
                    "fat binary declares zero architecture entries".to_string(),
                ));
            }
            let arm64 = table.chunks_exact(entry).any(|arch| {
                arch.get(..4)
                    .is_some_and(|cputype| cputype == CPU_TYPE_ARM64.to_be_bytes())
            });
            (!arm64).then_some(MachoError::MissingArm64SliceInUniversal)
        }
        _ => None,
    }
}

/// The bytes of the regular file at `path`, and its stamp. `accept` is
/// asked about the first bytes, before the rest is read.
fn read_file(
    path: &Path,
    accept: impl FnOnce(&[u8]) -> Result<(), OpenFailure>,
) -> Result<(Vec<u8>, Stamp), OpenFailure> {
    let (file, metadata) = open_regular(path)?;
    let stamp = Stamp::of(&metadata);
    let after = |file: &File| {
        file.metadata()
            .map_err(|error| OpenFailure::Unreadable(error.to_string()))
            .map(|metadata| Stamp::of(&metadata))
    };
    let bytes = match read_whole(&file, stamp.len, accept) {
        // The file is not what it was said to be. If its stamp is still
        // the one it had at the open, it did not change: its size is not
        // its length.
        Err(OpenFailure::Changed) if after(&file)? == stamp => {
            return Err(OpenFailure::SizeMismatch);
        }
        read => read?,
    };
    // Written to while it was read: the bytes may be of no state it had.
    if after(&file)? != stamp {
        return Err(OpenFailure::Changed);
    }
    Ok((bytes, stamp))
}

/// Exactly `len` bytes from the start of `reader`: a reader that turns out
/// shorter or longer than it was said to be has changed. `accept` sees the
/// first [`PREFIX_BYTES`] before anything else is read or allocated.
fn read_whole<R: io::Read>(
    mut reader: R,
    len: u64,
    accept: impl FnOnce(&[u8]) -> Result<(), OpenFailure>,
) -> Result<Vec<u8>, OpenFailure> {
    if len == 0 {
        return Err(OpenFailure::Empty);
    }
    if len > MAX_OPEN_BYTES {
        return Err(OpenFailure::TooLarge);
    }
    let wanted = usize::try_from(len).map_err(|_| OpenFailure::TooLarge)?;
    let unreadable = |error: io::Error| OpenFailure::Unreadable(error.to_string());
    let mut prefix = [0_u8; PREFIX_BYTES];
    let head = wanted.min(PREFIX_BYTES);
    reader
        .read_exact(&mut prefix[..head])
        .map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof => OpenFailure::Changed,
            _ => unreadable(error),
        })?;
    accept(&prefix[..head])?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(wanted)
        .map_err(|_| OpenFailure::OutOfMemory)?;
    bytes.extend_from_slice(&prefix[..head]);
    (&mut reader)
        .take(len - head as u64)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    if bytes.len() != wanted {
        return Err(OpenFailure::Changed);
    }
    let mut more = [0_u8; 1];
    match reader.read(&mut more) {
        Ok(0) => Ok(bytes),
        Ok(_) => Err(OpenFailure::Changed),
        Err(error) => Err(unreadable(error)),
    }
}

/// The name a file gets in the page: the last component of the path.
fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || "opened-file".to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

impl ImageStore {
    /// The image already held for exactly this state of the file at `path`.
    fn find_opened(&self, path: &Path, stamp: Stamp) -> Option<(String, StoredImageHandle)> {
        let mut inner = self.inner.lock().expect("image store lock");
        inner.clock += 1;
        let now = inner.clock;
        let (image_id, stored) = inner.images.iter_mut().find(|(_, stored)| {
            stored
                .origin
                .as_ref()
                .is_some_and(|origin| origin.path == path && origin.stamp == stamp)
        })?;
        stored.last_used = now;
        Some((image_id.clone(), stored.handle()))
    }
}

/// The path of a request, checked, and the file it names.
fn requested_path(body: &[u8]) -> Result<PathBuf, ApiFailure> {
    let request: OpenRequest = serde_json::from_slice(body)
        .map_err(|_| invalid("expected a JSON object with one member, `path`, a string"))?;
    if request.path.is_empty() {
        return Err(invalid("the path is empty"));
    }
    if request.path.contains('\0') {
        return Err(invalid("the path contains a NUL character"));
    }
    let path = PathBuf::from(request.path);
    if !path.is_absolute() {
        return Err(invalid(
            "the path must be absolute; it starts with `/` (`~` and relative paths are not expanded)",
        ));
    }
    Ok(path)
}

fn is_json(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
}

/// POST /api/images/open — `{"path": "/abs/file"}`: the answer of an
/// upload of that file, with `path`. See the module for what is refused.
///
/// | status | code | when |
/// |---|---|---|
/// | 415 | `unsupported_media_type` | the body is not `application/json` |
/// | 413 | `request_too_large` | the body is over 64 KiB |
/// | 400 | `invalid_args` | no `path` string, empty, NUL, relative |
/// | 404 | `file_not_found` | nothing at the path |
/// | 400 | `file_not_regular` | a directory, device, pipe or socket |
/// | 400 | `file_unreadable` | the file cannot be opened or read |
/// | 400 | `empty_file` | the file has no bytes |
/// | 413 | `file_too_large` | over [`MAX_OPEN_BYTES`] |
/// | 409 | `file_changed` | it changed while it was read |
/// | 400 | the upload's | the loader refuses the bytes |
pub(super) async fn open_image(
    State(state): State<AppState>,
    request: Request,
) -> Result<Json<serde_json::Value>, ApiFailure> {
    let (parts, body) = request.into_parts();
    if !is_json(&parts.headers) {
        return Err(refusal(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "the body must be JSON (`Content-Type: application/json`)".to_string(),
        ));
    }
    let body = axum::body::to_bytes(body, MAX_REQUEST_BYTES)
        .await
        .map_err(|_| {
            refusal(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request_too_large",
                "the request body is too large for a path".to_string(),
            )
        })?;
    let path = requested_path(&body)?;
    let name = file_name(&path);
    let answer = |id: &str, stored: &StoredImageHandle| {
        let mut payload = stored.image.payload(id, &name);
        payload["path"] = json!(path.to_string_lossy());
        Json(payload)
    };

    // The same state of the same file is the image already held.
    let metadata = stat_regular(&path)?;
    if let Some((id, held)) = state.store.find_opened(&path, Stamp::of(&metadata)) {
        return Ok(answer(&id, &held));
    }

    let (bytes, stamp) = read_file(&path, |prefix| known_format(prefix, &name))?;
    let len = bytes.len();
    let image = ServedImage::from_bytes(name.clone(), bytes)?;
    let origin = Arc::new(Origin {
        path: path.clone(),
        stamp,
    });
    let (id, stored) = state.store.insert_with(image, 0, len, Some(origin));
    Ok(answer(&id, &stored))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    /// A scratch directory, removed when the test ends.
    struct Files(PathBuf);

    impl Files {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("damsel-ui-open-path-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).expect("scratch directory");
            Self(root)
        }

        fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, bytes).expect("write");
            path
        }
    }

    impl Drop for Files {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Accepts any first bytes.
    fn any(_: &[u8]) -> Result<(), OpenFailure> {
        Ok(())
    }

    /// A reader of zeros that refuses to go on once `limit` bytes were
    /// asked for in all.
    struct Zeros {
        limit: usize,
        read: usize,
    }

    impl io::Read for Zeros {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.read += buffer.len();
            if self.read > self.limit {
                return Err(io::Error::other("read past the limit"));
            }
            buffer.fill(0);
            Ok(buffer.len())
        }
    }

    /// A gigabyte of a format no loader knows is refused from its first
    /// bytes: nothing past them is read, and nothing is allocated.
    #[test]
    fn an_unknown_format_is_refused_from_its_first_bytes() {
        let mut reader = Zeros {
            limit: PREFIX_BYTES,
            read: 0,
        };
        let refused = read_whole(&mut reader, MAX_OPEN_BYTES, |prefix| {
            known_format(prefix, "zeros")
        });
        match refused {
            Err(OpenFailure::Format(error)) => assert_eq!(error.code, "unsupported_input"),
            other => panic!("expected the loader's refusal, got {other:?}"),
        }
        assert_eq!(reader.read, PREFIX_BYTES);
    }

    /// A reader that serves `head`, then zeros, and refuses to go on once
    /// `limit` bytes were asked for in all.
    struct Headed {
        head: Vec<u8>,
        limit: usize,
        read: usize,
    }

    impl io::Read for Headed {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let start = self.read;
            self.read += buffer.len();
            if self.read > self.limit {
                return Err(io::Error::other("read past the limit"));
            }
            for (at, byte) in buffer.iter_mut().enumerate() {
                *byte = self.head.get(start + at).copied().unwrap_or(0);
            }
            Ok(buffer.len())
        }
    }

    /// An ELF64 header with the given class, byte order, type and machine.
    fn elf_header(class: u8, order: u8, kind: u16, machine: u16) -> Vec<u8> {
        let mut header = vec![0_u8; 64];
        header[..4].copy_from_slice(b"\x7fELF");
        header[4] = class;
        header[5] = order;
        header[6] = 1;
        header[0x10..0x12].copy_from_slice(&kind.to_le_bytes());
        header[0x12..0x14].copy_from_slice(&machine.to_le_bytes());
        header
    }

    /// A thin 64-bit Mach-O header, little-endian, with no load commands.
    fn macho_header(cputype: u32, cpusubtype: u32) -> Vec<u8> {
        let mut header = Vec::new();
        for word in [0xfeed_facf_u32, cputype, cpusubtype, 2, 0, 0, 0, 0] {
            header.extend_from_slice(&word.to_le_bytes());
        }
        header
    }

    /// A universal header (big-endian) with one entry per CPU type.
    fn fat_header(cputypes: &[u32]) -> Vec<u8> {
        let mut header = Vec::new();
        header.extend_from_slice(&0xcafe_babe_u32.to_be_bytes());
        header.extend_from_slice(&(cputypes.len() as u32).to_be_bytes());
        for (index, cputype) in cputypes.iter().enumerate() {
            let offset = 0x1000 * (index as u32 + 1);
            for word in [*cputype, 3, offset, 0x1000, 12] {
                header.extend_from_slice(&word.to_be_bytes());
            }
        }
        header
    }

    /// A file whose magic a loader knows but whose header it refuses is
    /// refused from its first bytes, with the words an upload of the whole
    /// file gets: nothing past the first bytes is read or allocated.
    #[test]
    fn a_known_magic_with_a_refused_header_is_refused_from_its_first_bytes() {
        const EM_X86_64: u16 = 62;
        const EM_ARM: u16 = 40;
        const ET_EXEC: u16 = 2;
        const ET_REL: u16 = 1;
        const CPU_TYPE_X86_64: u32 = 0x0100_0007;
        let mut macho32 = Vec::new();
        for word in [0xfeed_face_u32, 7, 3, 2, 0, 0, 0] {
            macho32.extend_from_slice(&word.to_le_bytes());
        }
        let cases = [
            ("ELF32", elf_header(1, 1, ET_EXEC, EM_X86_64)),
            ("big-endian ELF64", elf_header(2, 2, ET_EXEC, EM_X86_64)),
            (
                "ELF64 for another machine",
                elf_header(2, 1, ET_EXEC, EM_ARM),
            ),
            ("ELF64 object file", elf_header(2, 1, ET_REL, EM_X86_64)),
            ("32-bit Mach-O", macho32),
            ("x86_64 Mach-O", macho_header(CPU_TYPE_X86_64, 3)),
            (
                "universal file with no arm64",
                fat_header(&[CPU_TYPE_X86_64]),
            ),
            ("universal file with no entries", fat_header(&[])),
        ];
        for (kind, head) in cases {
            let mut whole = head.clone();
            whole.resize(1 << 20, 0);
            let upload = ServedImage::from_bytes("x".to_string(), whole)
                .err()
                .unwrap_or_else(|| panic!("{kind}: an upload of it is refused"));
            let mut reader = Headed {
                head,
                limit: PREFIX_BYTES,
                read: 0,
            };
            match read_whole(&mut reader, MAX_OPEN_BYTES, |prefix| {
                known_format(prefix, "x")
            }) {
                Err(OpenFailure::Format(error)) => {
                    assert_eq!(error.code, upload.code, "{kind}");
                    assert_eq!(error.message, upload.message, "{kind}");
                }
                other => panic!("{kind}: expected the loader's refusal, got {other:?}"),
            }
            assert_eq!(reader.read, PREFIX_BYTES, "{kind}");
        }
    }

    /// A header the loader takes is not refused early: the rest is read.
    #[test]
    fn a_header_the_loader_takes_is_read_whole() {
        const CPU_TYPE_ARM64: u32 = 0x0100_000c;
        let cases = [
            elf_header(2, 1, 3, 62),
            elf_header(2, 1, 2, 183),
            macho_header(CPU_TYPE_ARM64, 0),
            macho_header(CPU_TYPE_ARM64, 2),
            fat_header(&[0x0100_0007, CPU_TYPE_ARM64]),
        ];
        for head in cases {
            let mut whole = head.clone();
            whole.resize(1 << 16, 0);
            let len = whole.len() as u64;
            let bytes = read_whole(whole.as_slice(), len, |prefix| known_format(prefix, "x"));
            assert_eq!(bytes.expect("read"), whole, "{:x?}", &head[..8]);
        }
    }

    #[test]
    fn the_magic_of_a_binary_is_accepted_and_the_rest_is_read() {
        // An x86_64 executable's header: the class, byte order, type and
        // machine an upload takes.
        let mut elf = elf_header(2, 1, 2, 62);
        elf.resize(64, 1);
        let bytes = read_whole(elf.as_slice(), 64, |prefix| known_format(prefix, "x"));
        assert_eq!(bytes.expect("read"), elf);
        for magic in [
            [0xcf, 0xfa, 0xed, 0xfe],
            [0xca, 0xfe, 0xba, 0xbe],
            [0xfe, 0xed, 0xfa, 0xcf],
        ] {
            assert!(known_format(&magic, "x").is_ok(), "{magic:x?}");
        }
        // Under the 16 bytes the loader reads to tell a kind, a file is
        // left to the loader, which refuses it in its own words.
        let mut thin_x86_64 = macho_header(0x0100_0007, 3);
        thin_x86_64.truncate(12);
        for short in [
            &[0xfe, 0xed, 0xfa, 0xce][..],
            &thin_x86_64,
            &fat_header(&[]),
        ] {
            assert!(known_format(short, "x").is_ok(), "{short:x?}");
        }
        for short in [&b""[..], b"\x7fE", b"MZ"] {
            assert!(
                matches!(known_format(short, "x"), Err(OpenFailure::Format(_))),
                "{short:?}"
            );
        }
        // A file of one to three bytes is refused with the same words.
        assert!(matches!(
            read_whole(&b"MZ"[..], 2, |prefix| known_format(prefix, "x")),
            Err(OpenFailure::Format(_))
        ));
    }

    /// A file of a kind the loader names but does not serve (a dyld shared
    /// cache, an archive) is refused with the words an upload of it gets,
    /// from its first bytes.
    #[test]
    fn a_named_kind_is_refused_as_an_upload_of_it_is() {
        let mut cache = b"dyld_v1  arm64e\0".to_vec();
        cache.resize(1 << 20, 0);
        let mut archive = b"!<arch>\n".to_vec();
        archive.resize(1 << 20, b' ');
        for bytes in [cache, archive] {
            let upload = ServedImage::from_bytes("x".to_string(), bytes.clone())
                .err()
                .expect("an upload of it is refused");
            let len = bytes.len() as u64;
            match read_whole(bytes.as_slice(), len, |prefix| known_format(prefix, "x")) {
                Err(OpenFailure::Format(error)) => {
                    assert_eq!(error.code, upload.code);
                    assert_eq!(error.message, upload.message);
                }
                other => panic!("expected the loader's refusal, got {other:?}"),
            }
        }
    }

    /// A reader that ends before its size says is a changed file, which
    /// `read_file` tells from a file of a virtual file system by its stamp.
    #[test]
    fn a_short_reader_is_changed() {
        assert!(matches!(
            read_whole(&b"ab"[..], 100, any),
            Err(OpenFailure::Changed)
        ));
        assert!(matches!(
            read_whole(&[1_u8; 50][..], 100, any),
            Err(OpenFailure::Changed)
        ));
    }

    /// What `open(2)` says of a path that is not a regular file: a socket
    /// is `ENXIO` on Linux and `EOPNOTSUPP` on macOS.
    #[cfg(unix)]
    #[test]
    fn the_errors_of_opening_a_special_file_say_it_is_not_regular() {
        let failure = |errno| open_failure(io::Error::from_raw_os_error(errno));
        for errno in [libc::ENXIO, libc::ENODEV, libc::EISDIR, libc::EOPNOTSUPP] {
            assert!(
                matches!(failure(errno), OpenFailure::NotRegular),
                "errno {errno}"
            );
        }
        assert!(matches!(failure(libc::ENOENT), OpenFailure::NotFound));
        assert!(matches!(failure(libc::ENOTDIR), OpenFailure::NotFound));
        assert!(matches!(failure(libc::EACCES), OpenFailure::Unreadable(_)));
    }

    #[test]
    fn a_whole_file_is_read_with_its_stamp() {
        let files = Files::new("whole");
        let path = files.write("a", b"0123456789");
        let (bytes, stamp) = read_file(&path, any).expect("read");
        assert_eq!(bytes, b"0123456789");
        assert_eq!(stamp.len, 10);
    }

    #[test]
    fn an_empty_file_and_a_directory_are_refused() {
        let files = Files::new("kinds");
        let empty = files.write("empty", b"");
        assert!(matches!(read_file(&empty, any), Err(OpenFailure::Empty)));
        assert!(matches!(
            read_file(&files.0, any),
            Err(OpenFailure::NotRegular)
        ));
        assert!(matches!(
            read_file(&files.0.join("missing"), any),
            Err(OpenFailure::NotFound)
        ));
    }

    /// A file that is shorter at the read than it was at the `fstat`, or
    /// longer, is a file that changed, not a short read to be served.
    #[test]
    fn a_file_that_changes_length_during_the_read_is_changed() {
        let files = Files::new("length");
        let path = files.write("a", &[7_u8; 4096]);
        let file = File::open(&path).expect("open");
        // The length was taken, then the file shrank.
        let said = file.metadata().expect("metadata").len();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open for writing")
            .set_len(100)
            .expect("truncate");
        assert!(matches!(
            read_whole(&file, said, any),
            Err(OpenFailure::Changed)
        ));

        // The file grew after the length was taken.
        let path = files.write("b", &[7_u8; 100]);
        let file = File::open(&path).expect("open");
        let said = file.metadata().expect("metadata").len();
        let mut more = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open for appending");
        more.write_all(&[8_u8; 50]).expect("append");
        assert!(matches!(
            read_whole(&file, said, any),
            Err(OpenFailure::Changed)
        ));
    }

    #[test]
    fn a_file_over_the_bound_is_refused_before_it_is_read() {
        let files = Files::new("bound");
        let path = files.0.join("sparse");
        let file = File::create(&path).expect("create");
        // A hole: no disk is used.
        file.set_len(MAX_OPEN_BYTES + 1).expect("set length");
        assert!(matches!(read_file(&path, any), Err(OpenFailure::TooLarge)));
    }

    #[test]
    fn the_stamp_tells_a_rewritten_file_from_the_one_it_was() {
        let files = Files::new("stamp");
        let path = files.write("a", b"first");
        let (_, before) = read_file(&path, any).expect("read");
        let origin = Origin {
            path: path.clone(),
            stamp: before,
        };
        assert!(origin.check().is_ok());
        std::thread::sleep(std::time::Duration::from_millis(60));
        std::fs::write(&path, b"other").expect("rewrite");
        assert!(origin.check().is_err());
        std::fs::remove_file(&path).expect("remove");
        assert!(origin.check().is_err());
    }

    #[test]
    fn a_request_names_an_absolute_path_and_nothing_else() {
        let path = |body: &str| requested_path(body.as_bytes());
        assert_eq!(
            path(r#"{"path": "/tmp/a b"}"#).expect("path"),
            PathBuf::from("/tmp/a b")
        );
        for body in [
            "",
            "{}",
            "[]",
            r#"{"path": ""}"#,
            r#"{"path": "a"}"#,
            r#"{"path": "/a\u0000"}"#,
            r#"{"path": "/a", "more": 1}"#,
        ] {
            assert!(path(body).is_err(), "{body}");
        }
    }

    #[test]
    fn the_name_is_the_last_component() {
        assert_eq!(file_name(Path::new("/usr/lib/libc.so.6")), "libc.so.6");
        assert_eq!(file_name(Path::new("/")), "opened-file");
    }

    #[test]
    fn only_application_json_is_json() {
        let headers = |value: &str| {
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(header::CONTENT_TYPE, value.parse().expect("value"));
            headers
        };
        assert!(is_json(&headers("application/json")));
        assert!(is_json(&headers("Application/JSON ; charset=utf-8")));
        assert!(!is_json(&headers("text/plain")));
        assert!(!is_json(&headers("application/jsonp")));
        assert!(!is_json(&axum::http::HeaderMap::new()));
    }
}
