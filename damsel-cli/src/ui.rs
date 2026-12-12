use crate::{CliRunError, DisasmFlagArgs, execute_disassembly_with_tables, output, parse_address};
use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, RawQuery, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use damsel_core::{BinaryImage, Section};
use damsel_macho::analyze_disassembly_with_image;
use image::ServedImage;
use serde::{Deserialize, Deserializer, de};
use serde_json::json;
use std::collections::HashMap;
use std::hash::{BuildHasher as _, RandomState};
use std::io::{self, Read as _, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// How long in-flight requests may run after a shutdown signal before
/// the server stops anyway.
const SHUTDOWN_DRAIN_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

#[cfg(test)]
mod annotation_index_tests;
mod annotations_list;
mod call_path;
mod coverage;
mod exports;
mod find_bytes;
mod find_instructions;
mod functions;
mod image;
mod imports;
mod open_path;
mod overview;
#[cfg(test)]
mod project_image_tests;
mod project_images;
mod sections;

const INDEX_HTML: &str = include_str!("../ui/index.html");
const APP_JS: &str = include_str!("../ui/app.js");
const STYLES_CSS: &str = include_str!("../ui/styles.css");
const MAX_UPLOAD_BYTES: usize = 128 * 1024 * 1024;
/// Most uploaded images the server keeps. The least recently used one is
/// dropped first; a request that already holds it finishes normally.
const MAX_STORED_IMAGES: usize = 8;
/// Most uploaded bytes the server keeps across all images: their files and
/// the lookup tables of their disassemblers (`ServedImage::index_bytes`).
/// The newest image always stays, even when it alone passes the budget.
const MAX_STORED_IMAGE_BYTES: usize = 4 * MAX_UPLOAD_BYTES;
/// With this variable set to `1`, the server exits when its stdin reaches
/// end of file. A launching app passes a pipe, so the server ends with the
/// app even when the app is killed.
const EXIT_ON_STDIN_EOF_ENV: &str = "DAMSEL_UI_EXIT_ON_STDIN_EOF";
/// Most instructions, and most window bytes, one disassembly response
/// decodes.
const MAX_DISASM_INSTRUCTIONS: usize = 4096;
const MAX_DISASM_WINDOW_BYTES: usize = MAX_DISASM_INSTRUCTIONS * 4;
const SESSION_TOKEN_HEADER: &str = "x-damsel-token";
/// The page and its assets carry no secret, so they load without a token.
const PAGE_ASSET_PATHS: [&str; 4] = ["/", "/app.js", "/styles.css", "/favicon.ico"];

#[derive(Debug, Clone)]
pub(crate) struct UiConfig {
    pub(crate) port: u16,
    pub(crate) open_browser: bool,
    /// An analysed project to bind for the life of the server.
    pub(crate) project: Option<std::path::PathBuf>,
}

#[derive(Clone)]
struct AppState {
    store: Arc<ImageStore>,
    /// The `project` member of the session answer: the project the server
    /// was started with, or null.
    project: Arc<serde_json::Value>,
    /// The loaded binaries of the projects the server is not bound to.
    project_images: Arc<project_images::ProjectImages>,
}

impl AppState {
    /// The id, in the image store, of the image of the project the server
    /// is bound to, if `project_id` is that project.
    fn bound_image_id(&self, project_id: &str) -> Option<&str> {
        if self.project["id"].as_str() != Some(project_id) {
            return None;
        }
        self.project["image"]["imageId"].as_str()
    }

    /// Bring the caches that hold the image of a project back inside their
    /// byte bounds after a request on it: the request may have built the
    /// lookup tables of the image, which count with its bytes.
    fn settle_project(&self, project_id: &str) {
        match self.bound_image_id(project_id) {
            Some(image_id) => self.store.settle(image_id),
            None => self.project_images.settle(),
        }
    }
}

/// Uploaded images, bounded by count and bytes (WEB-D17). The same bytes
/// uploaded again map to the image already stored.
struct ImageStore {
    next_id: AtomicU64,
    digest_state: RandomState,
    inner: Mutex<StoreInner>,
}

#[derive(Default)]
struct StoreInner {
    images: HashMap<String, StoredImage>,
    clock: u64,
    total_bytes: usize,
    /// The bound project's image: never evicted.
    pinned: Option<String>,
}

impl StoreInner {
    /// The bytes the stored images hold: their files, which are counted
    /// as they are stored, and the lookup tables built since.
    fn counted_bytes(&self) -> usize {
        self.total_bytes
            + self
                .images
                .values()
                .map(|stored| stored.image.index_bytes())
                .sum::<usize>()
    }

    /// Drop the least recently used images, never `keep` and never the
    /// pinned one, while there are more than `MAX_STORED_IMAGES` or more
    /// than `max_bytes` bytes.
    fn evict_over_bounds(&mut self, keep: &str, max_bytes: usize) {
        while self.images.len() > MAX_STORED_IMAGES
            || (self.counted_bytes() > max_bytes && self.images.len() > 1)
        {
            let Some(oldest) = self
                .images
                .iter()
                .filter(|(id, _)| **id != keep && self.pinned.as_ref() != Some(*id))
                .min_by_key(|(_, stored)| stored.last_used)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            if let Some(evicted) = self.images.remove(&oldest) {
                self.total_bytes -= evicted.len;
            }
        }
    }
}

struct StoredImage {
    image: Arc<ServedImage>,
    labels: Arc<OnceLock<output::RowLabels>>,
    exports: Arc<OnceLock<exports::ExportRows>>,
    /// The call graph of the image, built by the first call-path request.
    call_index: Arc<OnceLock<call_path::CallIndex>>,
    /// The sections route's answer, measured by the first request.
    sections: Arc<OnceLock<serde_json::Value>>,
    /// The overview route's answer, built by the first request.
    overview: Arc<OnceLock<serde_json::Value>>,
    /// The file the image was read from, for an image opened by path: its
    /// requests check that it is still that file. `None` for an upload.
    origin: Option<Arc<open_path::Origin>>,
    digest: u64,
    len: usize,
    last_used: u64,
}

#[derive(Clone)]
struct StoredImageHandle {
    image: Arc<ServedImage>,
    labels: Arc<OnceLock<output::RowLabels>>,
    exports: Arc<OnceLock<exports::ExportRows>>,
    call_index: Arc<OnceLock<call_path::CallIndex>>,
    sections: Arc<OnceLock<serde_json::Value>>,
    overview: Arc<OnceLock<serde_json::Value>>,
    origin: Option<Arc<open_path::Origin>>,
}

impl StoredImage {
    fn handle(&self) -> StoredImageHandle {
        StoredImageHandle {
            image: Arc::clone(&self.image),
            labels: Arc::clone(&self.labels),
            exports: Arc::clone(&self.exports),
            call_index: Arc::clone(&self.call_index),
            sections: Arc::clone(&self.sections),
            overview: Arc::clone(&self.overview),
            origin: self.origin.clone(),
        }
    }
}

impl StoredImageHandle {
    /// The image's symbol names by address. Built on first use and kept for
    /// as long as the image is stored.
    fn labels(&self) -> &output::RowLabels {
        self.labels.get_or_init(|| self.image.row_labels())
    }

    /// The image's exports, sorted. Built on first use and kept for as long
    /// as the image is stored.
    fn exports(&self) -> &exports::ExportRows {
        self.exports
            .get_or_init(|| exports::image_exports(&self.image))
    }
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    error: output::ErrorResponse,
}

async fn project_xrefs(
    State(_state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let db = match project_db(&project_id) {
        Ok(db) => db,
        Err(error) => return error.into_response(),
    };
    let meta = damsel_project::AnalysisProjectMeta {
        project_id: damsel_project::ProjectId::new("ui"),
        name: String::new(),
        analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    let Ok(store) = damsel_project::open_store(&db, damsel_project::Create::Existing, &meta) else {
        return unknown_project().into_response();
    };
    let Some(to_addr) = query.get("to").and_then(|v| parse_address(v).ok()) else {
        return ApiError {
            status: StatusCode::BAD_REQUEST,
            error: crate::output::ErrorResponse {
                code: "invalid_args",
                message: "missing or invalid `to` address".into(),
                details: None,
            },
        }
        .into_response();
    };
    // The navigation index answers this from an indexed table when it
    // matches the project. `analyze` and `index` build it; this reader
    // never does: it creates no index file, rebuilds no stale one and
    // waits for no build, so it takes no write lock and adds no writer
    // for a refresh of the project to meet (a refresh can still fail
    // once while any reader has the project open, #292). A missing,
    // stale, busy or unreadable index leaves the answer to the facts.
    let indexed = match damsel_project::nav::open_fresh(&store) {
        Ok(Ok(nav)) => indexed_xrefs_to(&nav, to_addr).ok(),
        Ok(Err(_)) | Err(_) => None,
    };
    let xrefs = match indexed {
        Some(xrefs) => xrefs,
        None => match scanned_xrefs_to(&store, to_addr) {
            Ok(xrefs) => xrefs,
            Err(_) => return internal_error("store_error", "failed to read facts"),
        },
    };
    Json(json!({ "xrefs": xrefs, "count": xrefs.len() })).into_response()
}

async fn project_decompile(
    State(_state): State<AppState>,
    Path((project_id, function)): Path<(String, String)>,
) -> Response {
    let db = match project_db(&project_id) {
        Ok(db) => db,
        Err(error) => return error.into_response(),
    };
    let meta = damsel_project::AnalysisProjectMeta {
        project_id: damsel_project::ProjectId::new("ui"),
        name: String::new(),
        analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    let Ok(store) = damsel_project::open_store(&db, damsel_project::Create::Existing, &meta) else {
        return unknown_project().into_response();
    };
    let Ok(sources) = damsel_project::ProjectStore::sources(&store) else {
        return ApiError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error: crate::output::ErrorResponse {
                code: "store_error",
                message: "failed to list sources".into(),
                details: None,
            },
        }
        .into_response();
    };
    let Some(source) = sources.first() else {
        return ApiError {
            status: StatusCode::NOT_FOUND,
            error: crate::output::ErrorResponse {
                code: "project_not_found",
                message: "project has no sources".into(),
                details: None,
            },
        }
        .into_response();
    };
    match damsel_decomp::summarize_named_indexed(&store, source.source_id, &function) {
        Ok(report) => Json(json!({ "summary": report })).into_response(),
        Err(e) => ApiError {
            status: StatusCode::NOT_FOUND,
            error: crate::output::ErrorResponse {
                code: "function_not_found",
                message: e.to_string(),
                details: None,
            },
        }
        .into_response(),
    }
}

/// Every reference to `to` from an instruction, in instruction order, read
/// from the navigation index.
fn indexed_xrefs_to(
    nav: &damsel_project::nav::Nav,
    to: u64,
) -> Result<Vec<serde_json::Value>, damsel_project::StoreError> {
    const PAGE: usize = 4096;
    let target = damsel_project::nav::XrefTarget::Address(to);
    let mut xrefs = Vec::new();
    let mut after = None;
    loop {
        let page = nav.xrefs_to(&target, None, after, PAGE)?;
        after = page.last().map(|xref| xref.cursor);
        let full = page.len() == PAGE;
        xrefs.extend(page.into_iter().map(|xref| {
            json!({
                "from": format!("{:#x}", xref.from),
                "kind": xref.kind,
                "to": xref.target,
            })
        }));
        if !full {
            return Ok(xrefs);
        }
    }
}

/// The same answer as [`indexed_xrefs_to`], from the `xref` facts: a target
/// counts only when it is spelled as an address (`kind:0x...`), and the same
/// reference recorded by two sources is one row.
fn scanned_xrefs_to(
    store: &damsel_project::StoreHandle,
    to: u64,
) -> Result<Vec<serde_json::Value>, damsel_project::StoreError> {
    let facts = damsel_project::ProjectStore::facts_of_kinds(store, &["xref"])?;
    let mut xrefs: Vec<(u64, serde_json::Value)> = facts
        .iter()
        .filter_map(|f| {
            let object = f.object_id.as_ref()?;
            if object.kind() != "instruction" {
                return None;
            }
            let from = hex_address(object.key())?;
            let (_, target) = f.payload.split_once("|to=")?;
            let (_, addr) = target.split_once(':')?;
            let target_addr = u64::from_str_radix(addr.strip_prefix("0x")?, 16).ok()?;
            (target_addr == to).then(|| {
                (
                    from,
                    json!({
                        "from": format!("{from:#x}"),
                        "kind": f.payload.split('|').next().unwrap_or(""),
                        "to": target,
                    }),
                )
            })
        })
        .collect();
    xrefs.sort_by_key(|(from, _)| *from);
    xrefs.dedup();
    Ok(xrefs.into_iter().map(|(_, xref)| xref).collect())
}

#[derive(Debug, Deserialize)]
struct SymbolQuery {
    q: Option<String>,
    limit: Option<usize>,
    mode: Option<String>,
}

/// How a name search matches: `substring` (the default) keeps names that
/// contain the query; `fuzzy` ranks names the query is a subsequence of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchMode {
    Substring,
    Fuzzy,
}

impl SearchMode {
    fn parse(mode: Option<&str>) -> Result<Self, ApiError> {
        match mode {
            None | Some("substring") => Ok(Self::Substring),
            Some("fuzzy") => Ok(Self::Fuzzy),
            Some(_) => Err(CliRunError::invalid_args(
                "unknown `mode`; known modes: substring, fuzzy",
            )
            .into()),
        }
    }
}

/// Results of a fuzzy search when the request names no `limit`.
const DEFAULT_FUZZY_RESULTS: usize = 50;
/// The most results of one fuzzy search; a larger `limit` is cut to it.
const MAX_FUZZY_RESULTS: usize = 500;

/// The matcher of a fuzzy search for `query`, trimmed. A query over
/// [`damsel_project::nav::fuzzy::MAX_QUERY_CHARS`] characters is refused.
fn fuzzy_matcher(query: &str) -> Result<damsel_project::nav::fuzzy::FuzzyMatcher, ApiError> {
    damsel_project::nav::fuzzy::FuzzyMatcher::new(query.trim())
        .map_err(|error| CliRunError::invalid_args(error.to_string()).into())
}

/// The `limit` of a fuzzy search: 50 by default, between 1 and 500.
fn fuzzy_limit(limit: Option<usize>) -> usize {
    limit
        .unwrap_or(DEFAULT_FUZZY_RESULTS)
        .clamp(1, MAX_FUZZY_RESULTS)
}

/// A searchable name's kind and, for a function, address: what a fuzzy
/// hit carries besides its name, and what orders equal names.
type NameTag = (Option<damsel_project::nav::NameKind>, Option<u64>);

/// True when the query string of a request is UTF-8 once its percent
/// escapes are decoded. The query extractor puts U+FFFD where it is
/// not; the fuzzy mode refuses such a request.
fn query_is_utf8(raw: Option<&str>) -> bool {
    let raw = raw.unwrap_or_default().as_bytes();
    let hex = |digit: u8| char::from(digit).to_digit(16).map(|value| value as u8);
    let mut decoded = Vec::with_capacity(raw.len());
    let mut at = 0;
    while at < raw.len() {
        let escaped = match raw[at..] {
            [b'%', high, low, ..] => hex(high).zip(hex(low)),
            _ => None,
        };
        match escaped {
            Some((high, low)) => {
                decoded.push(high << 4 | low);
                at += 3;
            }
            None => {
                decoded.push(raw[at]);
                at += 1;
            }
        }
    }
    std::str::from_utf8(&decoded).is_ok()
}

/// Rank `names` against the query of `matcher` within the bounds of
/// [`damsel_project::nav::fuzzy::RankLimits::new`]: at most 2^20 names
/// read, a fixed number of placement steps shared by the matches, and
/// `limit` results. The members every fuzzy answer has, without its
/// list: `mode`, `count`, `total` and `truncated`; and the hits.
fn fuzzy_rank<'a>(
    matcher: &mut damsel_project::nav::fuzzy::FuzzyMatcher,
    names: impl Iterator<Item = (&'a str, NameTag)>,
    limit: usize,
) -> (
    serde_json::Map<String, serde_json::Value>,
    Vec<damsel_project::nav::fuzzy::RankedName<'a, NameTag>>,
) {
    use damsel_project::nav::fuzzy::{RankLimits, rank};
    let ranking = rank(matcher, names, RankLimits::new(limit));
    let mut answer = serde_json::Map::new();
    answer.insert("mode".into(), json!("fuzzy"));
    answer.insert("count".into(), json!(ranking.hits.len()));
    answer.insert("total".into(), json!(ranking.total));
    answer.insert("truncated".into(), json!(ranking.truncated));
    (answer, ranking.hits)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DisasmApiRequest {
    target: ApiDisasmTarget,
    #[serde(default)]
    window: DisasmWindow,
    #[serde(default)]
    options: DisasmOptions,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiDisasmTarget {
    kind: TargetKind,
    value: String,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum TargetKind {
    Section,
    Symbol,
    Address,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DisasmWindow {
    #[serde(default, deserialize_with = "deserialize_optional_u64")]
    from: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_optional_u64")]
    to: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_optional_usize")]
    bytes: Option<usize>,
    #[serde(default, deserialize_with = "deserialize_optional_usize")]
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DisasmOptions {
    #[serde(default = "default_true")]
    include_annotations: bool,
    #[serde(default)]
    include_value_flow: bool,
    #[serde(default)]
    include_analysis: bool,
}

impl Default for DisasmOptions {
    fn default() -> Self {
        Self {
            include_annotations: true,
            include_value_flow: false,
            include_analysis: false,
        }
    }
}

impl ImageStore {
    fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            digest_state: RandomState::new(),
            inner: Mutex::new(StoreInner::default()),
        }
    }

    /// Keyed digest of uploaded bytes. A match is confirmed by comparing
    /// the bytes, so a collision never maps two inputs to one image.
    fn digest(&self, bytes: &[u8]) -> u64 {
        self.digest_state.hash_one(bytes)
    }

    /// The id of a stored image loaded from exactly these bytes.
    fn find_same(&self, digest: u64, bytes: &[u8]) -> Option<(String, StoredImageHandle)> {
        let mut inner = self.inner.lock().expect("image store lock");
        inner.clock += 1;
        let now = inner.clock;
        let (image_id, stored) = inner.images.iter_mut().find(|(_, stored)| {
            // An image opened by path is of a file that can change.
            stored.origin.is_none()
                && stored.digest == digest
                && stored.len == bytes.len()
                && stored.image.file_bytes() == bytes
        })?;
        stored.last_used = now;
        Some((image_id.clone(), stored.handle()))
    }

    fn insert(&self, image: ServedImage, digest: u64, len: usize) -> (String, StoredImageHandle) {
        self.insert_with(image, digest, len, None)
    }

    /// Store an image; `origin` is the file of an image opened by path.
    /// The bounds count `len`, the bytes of the file, either way.
    fn insert_with(
        &self,
        image: ServedImage,
        digest: u64,
        len: usize,
        origin: Option<Arc<open_path::Origin>>,
    ) -> (String, StoredImageHandle) {
        let image_id = format!("{:x}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let image = Arc::new(image);
        let mut inner = self.inner.lock().expect("image store lock");
        inner.clock += 1;
        let now = inner.clock;
        inner.total_bytes += len;
        let stored = StoredImage {
            image,
            labels: Arc::new(OnceLock::new()),
            exports: Arc::new(OnceLock::new()),
            call_index: Arc::new(OnceLock::new()),
            sections: Arc::new(OnceLock::new()),
            overview: Arc::new(OnceLock::new()),
            origin,
            digest,
            len,
            last_used: now,
        };
        let handle = stored.handle();
        inner.images.insert(image_id.clone(), stored);
        inner.evict_over_bounds(&image_id, MAX_STORED_IMAGE_BYTES);
        (image_id, handle)
    }

    /// Bring the stored images back inside the bounds after a request on
    /// `image_id` that may have built the lookup tables of its image. The
    /// bounds count the bytes of the images only; the tables built on a
    /// request (the exports, sections and call-graph caches, the labels) are not
    /// counted. The least recently used images go first; `image_id` stays,
    /// as the newest image of an upload does.
    fn settle(&self, image_id: &str) {
        self.inner
            .lock()
            .expect("image store lock")
            .evict_over_bounds(image_id, MAX_STORED_IMAGE_BYTES);
    }

    /// Store the image of the project the server is bound to. It stays
    /// for the life of the server, whatever is uploaded later.
    fn insert_pinned(&self, image: ServedImage) -> (String, StoredImageHandle) {
        let digest = self.digest(image.file_bytes());
        let len = image.file_bytes().len();
        let (image_id, handle) = self.insert(image, digest, len);
        self.inner.lock().expect("image store lock").pinned = Some(image_id.clone());
        (image_id, handle)
    }

    fn get(&self, image_id: &str) -> Option<StoredImageHandle> {
        let mut inner = self.inner.lock().expect("image store lock");
        inner.clock += 1;
        let now = inner.clock;
        inner.images.get_mut(image_id).map(|stored| {
            stored.last_used = now;
            stored.handle()
        })
    }
}

impl ApiError {
    fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            error: output::ErrorResponse {
                code,
                message: message.into(),
                details: None,
            },
        }
    }
}

impl From<CliRunError> for ApiError {
    fn from(error: CliRunError) -> Self {
        let status = match error.code {
            "image_not_found" => StatusCode::NOT_FOUND,
            _ => StatusCode::BAD_REQUEST,
        };
        Self {
            status,
            error: error.to_error_response(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        json_body(self.status, output::render_error_json(&self.error, false))
    }
}

/// Check the project the server is asked to bind and load its binary, once.
/// The answer is the `project` member of `GET /api/session`.
fn bind_project(
    store: &ImageStore,
    project_dir: &std::path::Path,
) -> Result<serde_json::Value, CliRunError> {
    let not_found = || {
        CliRunError::command(
            "project_not_found",
            format!(
                "`{}` is not an analysed project; run `damsel analyze` first",
                project_dir.display()
            ),
        )
    };
    // The full path: the id works on the project routes whatever directory
    // the server was started in, and `--project .` names the project.
    let Ok(project_dir) = project_dir.canonicalize() else {
        return Err(not_found());
    };
    let project_dir = project_dir.as_path();
    let db = project_dir.join("project.db");
    if !db.is_file() || !damsel_project::is_project_store(&db) {
        return Err(not_found());
    }
    let project = damsel_project::open_store(&db, damsel_project::Create::Existing, &open_meta())
        .map_err(crate::commands::common::map_store_error)?;
    let meta = damsel_project::ProjectStore::meta(&project).map_err(crate::commands::common::map_store_error)?;
    let sources = damsel_project::ProjectStore::sources(&project).map_err(crate::commands::common::map_store_error)?;
    let image = ServedImage::from_project(project_dir)?;
    let directory_name = project_dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file_name = sources
        .iter()
        .find_map(|source| source.label.clone())
        .unwrap_or_else(|| {
            directory_name
                .strip_suffix(".damsel")
                .unwrap_or(&directory_name)
                .to_string()
        });
    let name = if meta.name.is_empty() {
        file_name.clone()
    } else {
        meta.name
    };
    let (image_id, stored) = store.insert_pinned(image);
    Ok(json!({
        "id": project_dir.to_string_lossy(),
        "name": name,
        "sources": sources
            .iter()
            .map(|source| {
                json!({
                    "id": source.source_id,
                    "kind": source.kind.as_str(),
                    "label": source.label,
                })
            })
            .collect::<Vec<_>>(),
        "image": stored.image.payload(&image_id, &file_name),
    }))
}

async fn session(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({ "project": *state.project }))
}

pub(crate) fn run(config: UiConfig) -> Result<(), CliRunError> {
    // A project that cannot be served ends the command before anything
    // listens or prints a URL.
    let store = ImageStore::new();
    let project = match &config.project {
        Some(project_dir) => bind_project(&store, project_dir)?,
        None => serde_json::Value::Null,
    };
    let state = AppState {
        store: Arc::new(store),
        project: Arc::new(project),
        project_images: Arc::new(project_images::ProjectImages::new()),
    };
    // The watcher starts here, outside any runtime and before the URL is
    // printed, so a signal sent as soon as the URL appears is handled.
    let exit_on_stdin_eof =
        std::env::var_os(EXIT_ON_STDIN_EOF_ENV).is_some_and(|value| value == "1");
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    spawn_shutdown_watcher(exit_on_stdin_eof, stop_tx)
        .map_err(|error| CliRunError::command("ui_runtime_error", error.to_string()))?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| CliRunError::command("ui_runtime_error", error.to_string()))?
        .block_on(run_async(config, state, stop_rx))
}

async fn run_async(
    config: UiConfig,
    state: AppState,
    stop_rx: tokio::sync::oneshot::Receiver<()>,
) -> Result<(), CliRunError> {
    let app = Router::new()
        .route("/", get(index))
        .route("/app.js", get(app_js))
        .route("/styles.css", get(styles))
        .route("/favicon.ico", get(favicon))
        .route("/api/session", get(session))
        .route("/api/images", post(upload_image))
        .route("/api/images/open", post(open_path::open_image))
        .route("/api/images/{image_id}/symbols", get(symbol_suggestions))
        .route("/api/images/{image_id}/disasm", post(disassemble_image))
        .route("/api/images/{image_id}/decompile", post(decompile_image))
        .route("/api/images/{image_id}/cfg", post(cfg_image))
        .route(
            "/api/projects/{project_id}/functions",
            get(functions::project_functions),
        )
        .route("/api/projects/{project_id}/xrefs", get(project_xrefs))
        .route(
            "/api/projects/{project_id}/decompile/{function}",
            get(project_decompile),
        )
        .route("/api/projects/{project_id}/search", get(project_search))
        .route(
            "/api/projects/{project_id}/annotations",
            get(list_annotations)
                .post(add_annotation)
                .delete(remove_annotation)
                .layer(DefaultBodyLimit::max(MAX_ANNOTATION_BODY_BYTES)),
        )
        .route(
            "/api/projects/{project_id}/annotations/undo",
            post(undo_annotation),
        )
        .route("/api/projects/{project_id}/strings", get(project_strings))
        .route(
            "/api/projects/{project_id}/callgraph",
            get(project_callgraph),
        )
        .route("/api/projects/{project_id}/coverage", get(project_coverage))
        .route("/api/projects/{project_id}/resolve", get(project_resolve))
        .route(
            "/api/projects/{project_id}/summary/{function}",
            get(project_summary),
        )
        .route(
            "/api/projects/{project_id}/pseudocode/{function}",
            get(project_pseudocode),
        )
        .route(
            "/api/projects/{project_id}/cfg/{function}",
            get(project_cfg),
        )
        .route(
            "/api/images/{image_id}/annotations",
            get(annotations_list::image_annotations),
        )
        .route("/api/images/{image_id}/hex", get(image_hex))
        .route(
            "/api/images/{image_id}/find-bytes",
            get(find_bytes::image_find_bytes),
        )
        .route(
            "/api/images/{image_id}/find-instructions",
            get(find_instructions::image_find_instructions),
        )
        .route(
            "/api/images/{image_id}/imports",
            get(imports::image_imports_page),
        )
        .route(
            "/api/images/{image_id}/exports",
            get(exports::image_exports_page),
        )
        .route(
            "/api/images/{image_id}/call-path",
            get(call_path::image_call_path),
        )
        .route(
            "/api/images/{image_id}/sections",
            get(sections::image_sections),
        )
        .route(
            "/api/images/{image_id}/overview",
            get(overview::image_overview),
        )
        .layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", config.port))
        .await
        .map_err(|error| CliRunError::command("ui_bind_error", error.to_string()))?;
    let address = listener
        .local_addr()
        .map_err(|error| CliRunError::command("ui_bind_error", error.to_string()))?;
    // The token rides in the URL fragment: the browser never sends a
    // fragment to a server, and the page moves it out of the address bar.
    let token = session_token()?;
    let url = format!("http://{address}/#token={token}");
    let guard = Arc::new(RequestGuard::new(address.port(), token));
    let app = app.layer(middleware::from_fn_with_state(guard, check_request));

    // The URL is the only way to reach the server. When nobody reads
    // stdout (CLI-D49), nobody can use it: end quietly instead of panicking
    // in `println!`. SIGPIPE stays ignored for `ui`, so this is an error.
    let mut stdout = io::stdout().lock();
    match writeln!(stdout, "UI available at {url}").and_then(|()| stdout.flush()) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
        Err(error) => return Err(CliRunError::command("ui_stdout_error", error.to_string())),
    }
    drop(stdout);

    if config.open_browser
        && let Err(error) = webbrowser::open(&url)
    {
        let _ = writeln!(
            io::stderr(),
            "warning: failed to open browser automatically: {error}"
        );
    }

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            if stop_rx.await.is_err() {
                // The watcher went away without a signal: keep serving.
                std::future::pending::<()>().await;
            }
        })
        .await
        .map_err(|error| CliRunError::command("ui_server_error", error.to_string()))
}

/// Waits for the shutdown signal on its own thread and runtime, then asks
/// the server to stop through `stop`.
///
/// Request handlers run their analysis on the server's single runtime
/// thread without yielding, so nothing on that runtime can be relied on to
/// notice a signal or a deadline while a handler is busy. This thread can.
/// The graceful shutdown waits for in-flight requests; when they are not
/// done `SHUTDOWN_DRAIN_LIMIT` after the signal, this thread ends the
/// process, so a busy or stalled request never keeps it alive.
fn spawn_shutdown_watcher(
    exit_on_stdin_eof: bool,
    stop: tokio::sync::oneshot::Sender<()>,
) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    // Signal handlers are registered here, by the caller, not at some
    // later point on the new thread.
    let signalled = {
        let _context = runtime.enter();
        ShutdownSignals::register()
    };
    std::thread::Builder::new()
        .name("ui-shutdown".to_string())
        .spawn(move || {
            runtime.block_on(signalled.wait(exit_on_stdin_eof));
            let _ = stop.send(());
            std::thread::sleep(SHUTDOWN_DRAIN_LIMIT);
            let _ = writeln!(
                io::stderr(),
                "warning: stopped with requests still open after {} s",
                SHUTDOWN_DRAIN_LIMIT.as_secs()
            );
            std::process::exit(0);
        })?;
    Ok(())
}

/// The registered signals that stop the server.
struct ShutdownSignals {
    #[cfg(unix)]
    terminate: Option<tokio::signal::unix::Signal>,
    #[cfg(unix)]
    interrupt: Option<tokio::signal::unix::Signal>,
}

impl ShutdownSignals {
    /// Registers the SIGTERM and SIGINT handlers. Call inside a runtime
    /// context.
    fn register() -> Self {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            Self {
                terminate: signal(SignalKind::terminate()).ok(),
                interrupt: signal(SignalKind::interrupt()).ok(),
            }
        }
        #[cfg(not(unix))]
        Self {}
    }

    /// Resolves when the server should stop: Ctrl-C, SIGTERM, or, when
    /// asked for, end of file on stdin (MAC-D06).
    async fn wait(mut self, exit_on_stdin_eof: bool) {
        let stdin_closed = async {
            if exit_on_stdin_eof {
                stdin_eof().await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            () = self.signalled() => {}
            () = stdin_closed => {}
        }
    }

    #[cfg(unix)]
    async fn signalled(&mut self) {
        async fn received(signal: &mut Option<tokio::signal::unix::Signal>) {
            match signal.as_mut() {
                Some(signal) => {
                    signal.recv().await;
                }
                None => std::future::pending::<()>().await,
            }
        }
        tokio::select! {
            () = received(&mut self.terminate) => {}
            () = received(&mut self.interrupt) => {}
        }
    }

    #[cfg(not(unix))]
    async fn signalled(&mut self) {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Resolves when stdin reaches end of file or fails. Input is discarded.
/// The reader is a detached thread: a blocking read cannot be cancelled,
/// and the process exits right after the server stops.
async fn stdin_eof() {
    let (closed, wait) = tokio::sync::oneshot::channel::<()>();
    let spawned = std::thread::Builder::new()
        .name("ui-stdin-watch".to_string())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            let mut buffer = [0_u8; 256];
            loop {
                match stdin.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            let _ = closed.send(());
        });
    if spawned.is_err() {
        std::future::pending::<()>().await;
    }
    let _ = wait.await;
}

/// Per-launch checks that run before any route. A request must name
/// this server's loopback address (stops DNS rebinding), must not come
/// from another web origin, and outside the page assets must carry the
/// session token that only the launching client received.
struct RequestGuard {
    token: String,
    hosts: [String; 2],
    origins: [String; 2],
}

impl RequestGuard {
    fn new(port: u16, token: String) -> Self {
        let hosts = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
        let origins = hosts.clone().map(|host| format!("http://{host}"));
        Self {
            token,
            hosts,
            origins,
        }
    }

    fn refusal(&self, request: &Request) -> Option<ApiError> {
        let headers = request.headers();
        let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
        let allowed = |value: &str, set: &[String; 2]| {
            set.iter().any(|entry| entry.eq_ignore_ascii_case(value))
        };
        let refuse = |status, code, message: &str| {
            Some(ApiError {
                status,
                error: output::ErrorResponse {
                    code,
                    message: message.to_string(),
                    details: None,
                },
            })
        };
        // Exactly one Host header: with two, a proxy or a browser and this
        // check could each read a different one.
        let one_host = headers.get_all(header::HOST).iter().count() == 1;
        if !one_host || !text(header::HOST).is_some_and(|host| allowed(host, &self.hosts)) {
            return refuse(
                StatusCode::FORBIDDEN,
                "forbidden_host",
                "the request host is not this server's loopback address",
            );
        }
        if text(header::ORIGIN).is_some_and(|origin| !allowed(origin, &self.origins)) {
            return refuse(
                StatusCode::FORBIDDEN,
                "forbidden_origin",
                "requests from other web origins are not accepted",
            );
        }
        let public = PAGE_ASSET_PATHS.contains(&request.uri().path());
        let token_ok = headers
            .get(SESSION_TOKEN_HEADER)
            .is_some_and(|value| constant_time_eq(value.as_bytes(), self.token.as_bytes()));
        if !public && !token_ok {
            return refuse(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "missing or wrong session token; open the URL that `damsel ui` printed",
            );
        }
        None
    }
}

async fn check_request(
    State(guard): State<Arc<RequestGuard>>,
    request: Request,
    next: Next,
) -> Response {
    let mut response = match guard.refusal(&request) {
        None => next.run(request).await,
        Some(refusal) => {
            discard_body(request.into_body()).await;
            refusal.into_response()
        }
    };
    protect_response(response.headers_mut());
    response
}

/// Headers for every response, refusals included: the browser must not
/// guess a content type, and no other page may put this one in a frame.
fn protect_response(headers: &mut axum::http::HeaderMap) {
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("frame-ancestors 'none'"),
    );
}

/// Read and drop a refused request's body, up to the upload limit. If
/// the server closed the connection with body bytes still unread, the
/// client would see a connection reset instead of the refusal.
async fn discard_body(body: axum::body::Body) {
    use axum::body::HttpBody as _;
    let mut body = std::pin::pin!(body);
    let mut remaining = MAX_UPLOAD_BYTES;
    while let Some(Ok(frame)) = std::future::poll_fn(|cx| body.as_mut().poll_frame(cx)).await {
        let size = frame.data_ref().map_or(0, |data| data.len());
        let Some(left) = remaining.checked_sub(size) else {
            break;
        };
        remaining = left;
    }
}

/// 32 bytes from the operating system's random source, hex-encoded.
fn session_token() -> Result<String, CliRunError> {
    let mut bytes = [0_u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|error| CliRunError::command("ui_token_error", error.to_string()))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Equality without an early exit, so the time taken does not tell how
/// many leading bytes of a guess were right.
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0, |difference, (l, r)| difference | (l ^ r))
            == 0
}

async fn index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn app_js() -> Response {
    text_body("application/javascript; charset=utf-8", APP_JS)
}

async fn styles() -> Response {
    text_body("text/css; charset=utf-8", STYLES_CSS)
}

async fn favicon() -> Response {
    Response::builder()
        .status(StatusCode::NO_CONTENT)
        .body(axum::body::Body::empty())
        .expect("empty favicon response")
}

/// GET /api/projects/{id}/pseudocode/{function} — the decompiled
/// pseudocode (plan feature 20b): lines with source addresses.
///
/// For a project analysed from an ELF the function is `0x` and an address,
/// the current name of a function of the project, or a symbol of the
/// image; see `elf_project_function` for where it ends. For a Mach-O
/// project it is `0x` and an address or a symbol of the image; see
/// `MachoFunction` for where it ends.
async fn project_pseudocode(
    State(state): State<AppState>,
    Path((project_id, function)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    require_project(&project_id)?;
    let image = project_image(&state, &project_id)?;
    let image = match &*image {
        ServedImage::MachO(image) => image,
        ServedImage::Elf(image) => {
            let lifted = elf_project_function(image, &project_id, &function)?;
            let pseudocode = damsel_decomp::render_pseudocode(&lifted, Some(&function));
            return Ok(Json(json!({
                "function": function,
                "unknown_count": lifted.unknown_count,
                "lines": pseudocode_lines(&pseudocode),
            }))
            .into_response());
        }
    };
    let answer = project_macho_pseudocode(image, &project_id, &function);
    state.settle_project(&project_id);
    let decompiled = answer?;
    Ok(Json(json!({
        "function": function,
        "unknown_count": decompiled.unknown_count,
        "lines": pseudocode_lines(&decompiled.pseudocode),
    }))
    .into_response())
}

/// The pseudocode of a function of a Mach-O project route.
///
/// The function is decoded twice: once for the size check, without
/// annotations, and once for the pseudocode, with them. The second pass
/// adds the annotations the lift names calls by, and the check's lift of
/// the plain instructions can differ from the lift of the annotated ones
/// (an object file's unapplied relocation changes what is a branch), so
/// the check's decode does not stand in for it. Both read the tables of the
/// image, which the first request on it builds.
fn project_macho_pseudocode(
    image: &image::MachoImage,
    project_id: &str,
    function: &str,
) -> Result<crate::commands::decompile::DecompiledFunction, ApiError> {
    let sized = MachoFunction::new(image, project_function_target(function), Some(project_id))?;
    let (sized, _) = fit_macho_function(image, sized)?;
    sized.decompile(image, function).map_err(|error| {
        let status = if matches!(error.code, "function_not_found" | "symbol_not_found") {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::BAD_REQUEST
        };
        ApiError {
            status,
            error: error.to_error_response(),
        }
    })
}

/// The lines of a pseudocode answer: the id, the start of the block, the text
/// and the addresses of the instructions it stands for.
fn pseudocode_lines(pseudocode: &damsel_decomp::Pseudocode) -> Vec<serde_json::Value> {
    pseudocode
        .lines
        .iter()
        .map(|line| {
            json!({
                "id": line.id,
                "block": line.block_address.map(|a| format!("{a:#x}")),
                "text": line.text,
                "addresses": line.source_addresses.iter().map(|a| format!("{a:#x}")).collect::<Vec<_>>(),
            })
        })
        .collect()
}

/// A failed lift as a response: 404 for a function or symbol the image
/// does not have, 400 for anything else.
fn lift_failure(error: CliRunError) -> ApiError {
    let status = if matches!(error.code, "function_not_found" | "symbol_not_found") {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::BAD_REQUEST
    };
    ApiError {
        status,
        error: error.to_error_response(),
    }
}

/// The image of a project, for the routes that read its binary: the bound
/// project's image, which the server holds for its life, or the image of
/// the project's file, which the server keeps while the file stays what it
/// was (`project_images`). The error is that of loading the file.
fn project_image(state: &AppState, project_id: &str) -> Result<Arc<ServedImage>, CliRunError> {
    match bound_image(state, project_id) {
        Some(bound) => Ok(bound),
        None => state.project_images.image(project_id),
    }
}

/// The image of the project the server is bound to, if `project_id` is
/// that project.
fn bound_image(state: &AppState, project_id: &str) -> Option<Arc<ServedImage>> {
    let image_id = state.bound_image_id(project_id)?;
    state.store.get(image_id).map(|stored| stored.image)
}

/// For a project analysed from an ELF: the function a project route's
/// `{function}` names, lifted.
///
/// The function is the current name of a function of the project, else
/// `0x` and an address, else a defined symbol of the image. It ends with
/// the size of its symbol, else at the next function start or the end of
/// its section; see `image::elf_function`, also for a function over the
/// limits. An unknown name is a 404 `function_not_found`.
fn elf_project_function(
    image: &damsel_elf::ElfImage,
    project_id: &str,
    selector: &str,
) -> Result<damsel_decomp::IrFunction, ApiError> {
    let store = project_store(project_id)?;
    let lookup = damsel_project::FunctionLookup::open(&store).map_err(store_failure)?;
    let named = lookup.first_named(selector).map_err(store_failure)?;
    let typed = || {
        selector
            .strip_prefix("0x")
            .and_then(|hex| u64::from_str_radix(hex, 16).ok())
    };
    let start = named
        .or_else(typed)
        .or_else(|| image::elf_symbol_address(image, selector))
        .ok_or_else(|| ApiError::not_found("function_not_found", selector.to_string()))?;
    // A stored bound alone is not the function's end: the bounds of an
    // older analysis end at the first return. Where the image has no size
    // for the function it runs on to the next function start, and the
    // starts are those of `decompile --all`: a function with a name or
    // with a stored bound.
    let bounds = stored_bounds(&store)?;
    let bound = bound_and_next_start(&lookup, &bounds, start)?;
    image::elf_function(image, start, bound).map_err(lift_failure)
}

/// The stored bound of the function at `start`, if it has one: its
/// exclusive end, and the next function start above `start`, if any.
fn bound_and_next_start(
    lookup: &damsel_project::FunctionLookup,
    bounds: &std::collections::BTreeMap<u64, u64>,
    start: u64,
) -> Result<Option<(u64, Option<u64>)>, ApiError> {
    use std::ops::Bound;
    let Some(end) = bounds.get(&start) else {
        return Ok(None);
    };
    let named = lookup
        .next_named_start_after(start)
        .map_err(store_failure)?;
    let bounded = bounds
        .range((Bound::Excluded(start), Bound::Unbounded))
        .next()
        .map(|(address, _)| *address);
    Ok(Some((*end, named.into_iter().chain(bounded).min())))
}

/// `bound_and_next_start` for the function at `start` of a project. The
/// starts are those of `elf_project_function`: a function with a name or
/// with a stored bound.
fn project_bound(project_id: &str, start: u64) -> Result<Option<(u64, Option<u64>)>, ApiError> {
    let store = project_store(project_id)?;
    let bounds = stored_bounds(&store)?;
    if !bounds.contains_key(&start) {
        return Ok(None);
    }
    let lookup = damsel_project::FunctionLookup::open(&store).map_err(store_failure)?;
    bound_and_next_start(&lookup, &bounds, start)
}

/// One leading `0x` and hex digits, as the navigation index reads an address.
fn hex_address(text: &str) -> Option<u64> {
    u64::from_str_radix(text.strip_prefix("0x").unwrap_or(text), 16).ok()
}

/// The stored bounds of a project's functions: the exclusive end by start
/// (`0xSTART-0xEND|stop=..`). An empty or reversed range is no bound.
/// Reads the `function_bound` facts only.
fn stored_bounds(
    store: &damsel_project::StoreHandle,
) -> Result<std::collections::BTreeMap<u64, u64>, ApiError> {
    let facts = damsel_project::ProjectStore::facts_of_kinds(store, &["function_bound"])
        .map_err(store_failure)?;
    let hex = hex_address;
    let mut bounds = std::collections::BTreeMap::new();
    for fact in &facts {
        let bound = || {
            let start = hex(fact.object_id.as_ref()?.key())?;
            let (from, to) = fact.payload.split('|').next()?.split_once('-')?;
            let (from, to) = (hex(from)?, hex(to)?);
            (from == start && to > from).then_some((start, to))
        };
        if let Some((start, end)) = bound() {
            bounds.entry(start).or_insert(end);
        }
    }
    Ok(bounds)
}

/// GET /api/projects/{id}/cfg/{function} — the control-flow graph (plan
/// feature 20c): lifted IR blocks with statement counts and edges
/// (branch / conditional-taken / fallthrough), laid out by the client.
async fn project_cfg(
    State(state): State<AppState>,
    Path((project_id, function)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    require_project(&project_id)?;
    let image = project_image(&state, &project_id)?;
    let image = match &*image {
        ServedImage::MachO(image) => image,
        ServedImage::Elf(image) => {
            let lifted = elf_project_function(image, &project_id, &function)?;
            return Ok(Json(cfg_payload(&function, &lifted)).into_response());
        }
    };
    let lifted = project_macho_cfg(image, &project_id, &function);
    state.settle_project(&project_id);
    Ok(Json(cfg_payload(&function, &lifted?)).into_response())
}

/// The lifted function of a Mach-O project's cfg route.
fn project_macho_cfg(
    image: &image::MachoImage,
    project_id: &str,
    function: &str,
) -> Result<damsel_decomp::IrFunction, ApiError> {
    let sized = MachoFunction::new(image, project_function_target(function), Some(project_id))?;
    let (sized, checked) = fit_macho_function(image, sized)?;
    // A function that decoded inside the limits was decoded for the check
    // as this route decodes it: the same window, so the same instructions.
    if let Some(checked) = checked {
        return Ok(checked.into_arm64(image.architecture()));
    }
    let not_found = || ApiError::not_found("function_not_found", function.to_string());
    let result = decode_macho_function(image, &sized).map_err(|_| not_found())?;
    if result.instructions.is_empty() {
        return Err(not_found());
    }
    Ok(damsel_decomp::lift_arm64(&result.instructions))
}

/// What a project route's `{function}` names in a Mach-O image: `0x` and
/// an address, else a symbol.
fn project_function_target(function: &str) -> damsel_core::DisassemblyTarget {
    function
        .strip_prefix("0x")
        .and_then(|hex| u64::from_str_radix(hex, 16).ok())
        .map(damsel_core::DisassemblyTarget::Address)
        .unwrap_or_else(|| damsel_core::DisassemblyTarget::Symbol(function.to_string()))
}

/// The function of a Mach-O image that a target of the pseudocode and cfg
/// routes names, and where it ends.
///
/// 1. A symbol: the engine's window for the symbol (`disassemble_v2`): its
///    size, else up to the next defined symbol of its section, else to the
///    end of the section.
/// 2. An address where a defined symbol starts: that same window (see
///    `macho_symbol_window`), so a function is the same by its name and by
///    its start address. A stored bound is not asked: a bound of an older
///    analysis ends at the first return.
/// 3. In a project, any other address where a function with a stored
///    bound starts: as on ELF (`image::elf_function`), at the next
///    function start or the end of the section, or at the end of the
///    bound if that is further; and at the end of the bound where the
///    function is over the limits that way (`fit_macho_function`).
/// 4. Any other address: the engine's window for an address, the rest of
///    its section.
struct MachoFunction {
    target: damsel_core::DisassemblyTarget,
    /// The symbol that starts at an address target (2): the name the
    /// function's pseudocode is rendered with.
    symbol: Option<String>,
    /// The length in bytes of a function the server sizes itself (2, 3).
    /// Without it the engine's window for the target applies (1, 4).
    length: Option<u64>,
    /// The length to the end of a stored bound that ends before `length`
    /// does (3).
    bound_length: Option<u64>,
}

impl MachoFunction {
    /// The function `target` names; `project_id` for a project route.
    fn new(
        image: &image::MachoImage,
        target: damsel_core::DisassemblyTarget,
        project_id: Option<&str>,
    ) -> Result<Self, ApiError> {
        let mut function = Self {
            target,
            symbol: None,
            length: None,
            bound_length: None,
        };
        let damsel_core::DisassemblyTarget::Address(start) = function.target else {
            return Ok(function);
        };
        let Some(section) = image.containing_section(start) else {
            return Ok(function);
        };
        if let Some((symbol, length)) = macho_symbol_window(image, section, start) {
            function.symbol = Some(symbol.name.clone());
            function.length = Some(length);
        } else if let Some(project_id) = project_id
            && let Some((bound_end, next_start)) = project_bound(project_id, start)?
        {
            let section_end = section.address.saturating_add(section.size);
            let end = bound_end.max(next_start.map_or(section_end, |next| next.min(section_end)));
            function.length = Some(end.saturating_sub(start));
            function.bound_length = (bound_end < end).then(|| bound_end.saturating_sub(start));
        }
        Ok(function)
    }

    /// The start and the length in bytes of a function the server sizes
    /// itself.
    fn window(&self) -> Option<(u64, usize)> {
        match (&self.target, self.length) {
            (damsel_core::DisassemblyTarget::Address(start), Some(length)) => {
                Some((*start, usize::try_from(length).unwrap_or(usize::MAX)))
            }
            _ => None,
        }
    }

    /// The function decompiled as the decompile command does it: its
    /// pseudocode, or the error of the command. `selector` is what the
    /// request names the function with.
    ///
    /// A function the server sizes itself is decoded in its window only,
    /// under the name of its symbol if it has one, also where the window
    /// does not decode: a window shorter than an instruction is no
    /// function, by its start address as by its name. The engine's window
    /// for the address is the rest of the section, which nothing has
    /// checked against the limits.
    fn decompile(
        &self,
        image: &image::MachoImage,
        selector: &str,
    ) -> Result<crate::commands::decompile::DecompiledFunction, CliRunError> {
        match self.window() {
            Some((start, length)) => crate::decompile_project_window_with(
                image,
                Some(image.tables()),
                start,
                length,
                self.symbol.as_deref().unwrap_or(selector),
            ),
            None => crate::decompile_project_function_with(image, Some(image.tables()), selector),
        }
    }

    /// The engine request that decodes the function, without annotations;
    /// with `cap`, at most that many instructions of it.
    fn request(&self, cap: Option<usize>) -> damsel_core::DisassemblyRequestV2 {
        let limit = match (self.window(), cap) {
            // The engine takes four bytes for an instruction where it
            // turns a count into a window, too.
            (Some((_, length)), Some(cap)) => {
                damsel_core::DisassemblyLimit::Bytes(length.min(cap.saturating_mul(4)))
            }
            (Some((_, length)), None) => damsel_core::DisassemblyLimit::Bytes(length),
            (None, Some(cap)) => damsel_core::DisassemblyLimit::Instructions(cap),
            (None, None) => damsel_core::DisassemblyLimit::Unlimited,
        };
        damsel_core::DisassemblyRequestV2 {
            target: self.target.clone(),
            range: None,
            limit,
            options: damsel_core::DisassemblyOptions {
                include_annotations: false,
                include_value_flow: false,
            },
        }
    }
}

/// A defined symbol that starts at `start`, an address of `section`, and
/// the length in bytes of the engine's window for a symbol there (see
/// `damsel_macho::disassemble_v2`): its size, else up to the next defined
/// symbol of the section, else to the end of the section, and never past
/// the end of the section. Of several symbols at `start`, the first of the
/// symbol table with a size, else the first. `None` where no defined
/// symbol starts at `start`.
fn macho_symbol_window<'a>(
    image: &'a image::MachoImage,
    section: &damsel_core::Section,
    start: u64,
) -> Option<(&'a damsel_core::Symbol, u64)> {
    // The symbols and the next start come from the tables of the image,
    // not from scans of its symbol table.
    let tables = image.tables();
    let mut at_start = tables.defined_symbols_at(image, start);
    let first = at_start.next()?;
    let symbol = match first.size {
        0 => at_start.find(|symbol| symbol.size > 0).unwrap_or(first),
        _ => first,
    };
    let section_end = section.address.saturating_add(section.size);
    let end = match symbol.size {
        0 => tables
            .next_symbol_boundary(image, symbol, section)
            .filter(|next| *next < section_end)
            .unwrap_or(section_end),
        size => start.saturating_add(size).min(section_end),
    };
    Some((symbol, end.saturating_sub(start)))
}

/// The engine's decode of a Mach-O function, as the routes that lift it
/// decode it, without annotations and without a cap on the instructions;
/// the engine's tables are those of `image`.
fn decode_macho_function(
    image: &image::MachoImage,
    function: &MachoFunction,
) -> damsel_macho::Result<damsel_core::DisassemblyResultV2> {
    damsel_macho::disassemble_v2_with_tables(image, image.tables(), &function.request(None))
}

/// A Mach-O function that decodes and is inside the limits: the decode of
/// the size check and what the check lifted from it.
///
/// The check decodes at most one instruction past the limit. The decoder
/// does not stop at a word it cannot decode (it records the word and goes
/// on), so it returns fewer instructions than the cap only where the
/// function's window ends. A decode inside the limits is therefore the
/// decode of the whole window: the instructions the routes decode without a
/// cap, from the same bytes. A route that lifts a function without
/// annotations reads them here and does not decode and lift the function a
/// second time.
struct CheckedFunction {
    instructions: Vec<damsel_core::DecodedInstruction>,
    /// The lift of `instructions` for the architecture of the image, as
    /// `image::lift_within_limits` gives it.
    lifted: damsel_decomp::IrFunction,
}

impl CheckedFunction {
    /// The lift of the instructions as an arm64 function, where a route
    /// lifts the instructions of any Mach-O image as arm64: the check's own
    /// lift when the image is an arm64 image.
    fn into_arm64(self, architecture: damsel_core::Architecture) -> damsel_decomp::IrFunction {
        match architecture {
            damsel_core::Architecture::Arm64 | damsel_core::Architecture::Arm64e => self.lifted,
            damsel_core::Architecture::X86_64 => damsel_decomp::lift_arm64(&self.instructions),
        }
    }
}

/// Refuse a Mach-O function over the limits of `image::lift_within_limits`
/// with `function_too_large`, before a route lifts and renders it (#277).
/// The decode stops one instruction past the limit. `Ok(Some(..))` is a
/// function that decodes and is inside the limits, with its decode and its
/// lift. A target that does not decode is `Ok(None)`: the route answers its
/// own error for it.
fn check_macho_function(
    image: &image::MachoImage,
    function: &MachoFunction,
) -> Result<Option<CheckedFunction>, ApiError> {
    let request = function.request(Some(image::MAX_FUNCTION_INSTRUCTIONS + 1));
    match damsel_macho::disassemble_v2_with_tables(image, image.tables(), &request) {
        Ok(result) => image::lift_within_limits(image.architecture(), &result.instructions)
            .map(|lifted| {
                (!result.instructions.is_empty()).then_some(CheckedFunction {
                    instructions: result.instructions,
                    lifted,
                })
            })
            .map_err(lift_failure),
        Err(_) => Ok(None),
    }
}

/// `check_macho_function` for a function that is cut at the end of its
/// stored bound where it is over the limits and the bound ends earlier,
/// as on ELF: a function that may be cut is better than none. Returns the
/// function as the route decodes it, and the check of that function. A
/// function that does not decode is returned too: the route answers its
/// own error for it.
fn fit_macho_function(
    image: &image::MachoImage,
    mut function: MachoFunction,
) -> Result<(MachoFunction, Option<CheckedFunction>), ApiError> {
    match check_macho_function(image, &function) {
        Err(error) if error.error.code == "function_too_large" => {
            let Some(bound_length) = function.bound_length.take() else {
                return Err(error);
            };
            function.length = Some(bound_length);
            let checked = check_macho_function(image, &function)?;
            Ok((function, checked))
        }
        checked => checked.map(|checked| (function, checked)),
    }
}

/// The control-flow graph of a lifted function as the cfg routes answer
/// it: the blocks, and the edges between them.
fn cfg_payload(function: &str, lifted: &damsel_decomp::IrFunction) -> serde_json::Value {
    let blocks: Vec<serde_json::Value> = lifted
        .blocks
        .iter()
        .map(|block| {
            let terminator = &block.terminator;
            let (kind, targets) = match terminator {
                damsel_decomp::IrTerminator::Return => ("return".to_string(), vec![]),
                damsel_decomp::IrTerminator::Branch(target) => {
                    ("branch".to_string(), vec![format!("{target:#x}")])
                }
                damsel_decomp::IrTerminator::CondBranch {
                    taken, fallthrough, ..
                } => (
                    "cond_branch".to_string(),
                    vec![format!("{taken:#x}"), format!("{fallthrough:#x}")],
                ),
                damsel_decomp::IrTerminator::WindowEnd => ("window_end".to_string(), vec![]),
                damsel_decomp::IrTerminator::Trap => ("trap".to_string(), vec![]),
                damsel_decomp::IrTerminator::Unknown { mnemonic } => {
                    (format!("unknown:{mnemonic}"), vec![])
                }
            };
            json!({
                "id": block.id,
                "address": format!("{:#x}", block.start_address),
                "statements": block.statements.len(),
                "terminator": kind,
                "targets": targets,
            })
        })
        .collect();
    let edges: Vec<serde_json::Value> = lifted
        .blocks
        .iter()
        .filter_map(|block| {
            let source = format!("{:#x}", block.start_address);
            match &block.terminator {
                damsel_decomp::IrTerminator::Branch(target) => {
                    Some(vec![json!({ "from": source, "to": format!("{target:#x}"), "kind": "branch" })])
                }
                damsel_decomp::IrTerminator::CondBranch { taken, fallthrough, .. } => Some(vec![
                    json!({ "from": source, "to": format!("{taken:#x}"), "kind": "taken" }),
                    json!({ "from": source, "to": format!("{fallthrough:#x}"), "kind": "fallthrough" }),
                ]),
                _ => None,
            }
        })
        .flatten()
        .collect();

    json!({
        "function": function,
        "blocks": blocks,
        "edges": edges,
    })
}

#[derive(Debug, Deserialize)]
struct HexQuery {
    address: Option<String>,
    length: Option<u64>,
}

/// GET /api/images/{id}/hex?address=0x..&length=N — raw bytes for the
/// hex view (plan feature 20b): section-resolved, the bytes in base64
/// from `address`. The clients build their rows of 16 from that.
async fn image_hex(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
    Query(query): Query<HexQuery>,
) -> Result<Response, ApiError> {
    let stored = lookup_image(&state, &image_id)?;
    let length = query.length.unwrap_or(256).min(4096);
    let requested = match query.address.as_deref() {
        None => None,
        Some(raw) => Some(parse_address(raw).map_err(|error| {
            CliRunError::invalid_args(format!("invalid address `{raw}`: {error}"))
        })?),
    };
    let image = match &*stored.image {
        ServedImage::MachO(image) => image,
        ServedImage::Elf(image) => {
            return image::elf_hex(image, requested, length).map(|hex| Json(hex).into_response());
        }
    };
    let address = match requested {
        None => {
            // Default: the __TEXT:__text section start.
            image
                .sections()
                .iter()
                .find(|section| section.full_name() == "__TEXT:__text")
                .map(|section| section.address)
                .ok_or_else(|| ApiError::not_found("hex_unavailable", "no text section"))?
        }
        Some(address) => address,
    };

    // Resolve through the containing section.
    let containing = image.sections().iter().find(|section| {
        address >= section.address && address < section.address.saturating_add(section.size)
    });
    let Some(section) = containing else {
        return Err(ApiError::not_found(
            "address_unmapped",
            format!("{address:#x} is not inside any section"),
        ));
    };
    let section_bytes = image
        .bytes_for_section(section)
        .ok_or_else(|| ApiError::not_found("hex_unavailable", "section bytes unreadable"))?;
    let offset_into = (address - section.address) as usize;
    let available = section_bytes.len().saturating_sub(offset_into);
    let take = (length as usize).min(available);
    let bytes = &section_bytes[offset_into..offset_into + take];

    Ok(Json(json!({
        "address": format!("{address:#x}"),
        "section": section.full_name(),
        "length": take,
        "data": base64_encode(bytes),
    }))
    .into_response())
}

/// Standard base64 with padding (RFC 4648). The hex route sends its bytes
/// this way: a third larger than the bytes, where a JSON string per byte
/// is five times larger.
fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut group = [0u8; 3];
        group[..chunk.len()].copy_from_slice(chunk);
        let value = u32::from_be_bytes([0, group[0], group[1], group[2]]);
        for index in 0..4 {
            if index <= chunk.len() {
                let digit = (value >> (18 - 6 * index)) & 0x3f;
                out.push(ALPHABET[digit as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

async fn project_search(
    State(_state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<std::collections::HashMap<String, String>>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let db = match project_db(&project_id) {
        Ok(db) => db,
        Err(error) => return error.into_response(),
    };
    match SearchMode::parse(query.get("mode").map(String::as_str)) {
        Ok(SearchMode::Substring) => {}
        Ok(SearchMode::Fuzzy) if !query_is_utf8(raw_query.as_deref()) => {
            return bad_request("invalid_args", "the query is not valid UTF-8");
        }
        Ok(SearchMode::Fuzzy) => return project_fuzzy_search(&db, &query),
        Err(error) => return error.into_response(),
    }
    let Some(q) = query.get("q") else {
        return bad_request("invalid_args", "missing `q` parameter");
    };
    let meta = open_meta();
    let Ok(store) = damsel_project::open_store(&db, damsel_project::Create::Existing, &meta) else {
        return unknown_project().into_response();
    };
    let limit = query
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(50);
    let needle = q.to_lowercase();
    // From the navigation index when the project has a fresh one, else
    // from the facts, with the same rows.
    let Ok(functions) = damsel_project::list_functions(&store, None, limit, |name| {
        name.is_some_and(|name| name.to_lowercase().contains(&needle))
    }) else {
        return internal_error("store_error", "failed to list functions");
    };
    let results: Vec<_> = functions
        .into_iter()
        .map(|f| json!({ "kind": "function", "name": f.name, "address": format!("{:#x}", f.address) }))
        .collect();
    Json(json!({ "results": results, "count": results.len() })).into_response()
}

/// `search?mode=fuzzy`: the functions, symbols and imports of a project
/// ranked by [`damsel_project::nav::fuzzy`], each with its kind, name,
/// address (functions only), score and matched ranges:
///
/// ```json
/// { "mode": "fuzzy",
///   "results": [{ "kind": "function", "name": "malloc", "address": "0x..",
///                 "score": 56, "ranges": [[0, 1], [2, 3], [5, 6]] }],
///   "count": 1, "total": 1, "truncated": false }
/// ```
///
/// `ranges` are `[start, end)` positions of the matched characters in
/// `name`, counted in Unicode scalar values: not bytes, not UTF-16 code
/// units (see [`damsel_project::nav::fuzzy`]). `total` counts every
/// match; `limit` (default 50, at most 500) cuts the list. Equal scores
/// order by the shorter name, the name, the kind, the address.
///
/// The work is bounded: the query has at most 128 characters and must be
/// UTF-8 (else 400), a name is matched on its first 1024 characters, and
/// at most 2^20 names are matched, the first in kind, name and address
/// order; `truncated` says that a project has more.
///
/// The names come from the navigation index when it matches the project,
/// else from the facts, with the same answer; this route never builds or
/// writes the index.
fn project_fuzzy_search(db: &std::path::Path, query: &HashMap<String, String>) -> Response {
    let limit = match query.get("limit").map(|text| text.parse::<usize>()) {
        None => None,
        Some(Ok(limit)) => Some(limit),
        Some(Err(_)) => return bad_request("invalid_args", "invalid `limit`"),
    };
    let mut matcher = match fuzzy_matcher(query.get("q").map_or("", String::as_str)) {
        Ok(matcher) => matcher,
        Err(error) => return error.into_response(),
    };
    let names = if matcher.is_empty() {
        Vec::new()
    } else {
        let Ok(store) =
            damsel_project::open_store(db, damsel_project::Create::Existing, &open_meta())
        else {
            return unknown_project().into_response();
        };
        let indexed = match damsel_project::nav::open_fresh(&store) {
            Ok(Ok(nav)) => indexed_names(&nav).ok(),
            Ok(Err(_)) | Err(_) => None,
        };
        match indexed {
            Some(names) => names,
            None => match scanned_names(&store) {
                Ok(names) => names,
                Err(_) => return internal_error("store_error", "failed to read facts"),
            },
        }
    };
    // More names than one search reads: the index and the facts list
    // them in different orders, so a common order decides which are read.
    let mut names = names;
    if names.len() > damsel_project::nav::fuzzy::MAX_RANK_NAMES {
        names.sort_unstable();
        names.dedup();
    }
    let (mut answer, hits) = fuzzy_rank(
        &mut matcher,
        names
            .iter()
            .map(|(kind, name, address)| (name.as_str(), (Some(*kind), *address))),
        fuzzy_limit(limit),
    );
    let results: Vec<_> = hits
        .into_iter()
        .map(|hit| {
            let (kind, address) = hit.tag;
            json!({
                "kind": kind.map(|kind| kind.as_str()),
                "name": hit.name,
                "address": address.map(|address| format!("{address:#x}")),
                "score": hit.score,
                "ranges": hit.ranges,
            })
        })
        .collect();
    answer.insert("results".into(), json!(results));
    Json(answer).into_response()
}

/// A searchable name of a project: its kind, text and, for a function,
/// address.
type ProjectName = (damsel_project::nav::NameKind, String, Option<u64>);

/// The function, symbol and import names of the navigation index.
fn indexed_names(
    nav: &damsel_project::nav::Nav,
) -> Result<Vec<ProjectName>, damsel_project::StoreError> {
    use damsel_project::nav::NameKind;
    Ok(nav
        .names(None, None, usize::MAX)?
        .into_iter()
        .filter(|row| row.kind != NameKind::Section)
        .map(|row| (row.kind, row.name, row.address))
        .collect())
}

/// The names [`indexed_names`] lists, from the facts: the current name
/// of each function, and the object key of each symbol and import.
fn scanned_names(
    store: &damsel_project::StoreHandle,
) -> Result<Vec<ProjectName>, damsel_project::StoreError> {
    use damsel_project::nav::NameKind;
    let mut names: Vec<ProjectName> = damsel_project::function_summaries(store)?
        .into_iter()
        .filter_map(|f| Some((NameKind::Function, f.name?, Some(f.address))))
        .collect();
    for fact in damsel_project::ProjectStore::facts_of_kinds(store, &["symbol", "import"])? {
        let Some(object) = &fact.object_id else {
            continue;
        };
        let kind = match (fact.kind.as_str(), object.kind()) {
            ("symbol", "symbol") => NameKind::Symbol,
            ("import", "import") => NameKind::Import,
            _ => continue,
        };
        names.push((kind, object.key().to_string(), None));
    }
    Ok(names)
}

/// The most characters of a string's text the strings route answers.
const MAX_STRING_TEXT: usize = 1024;
/// The most strings one page of the strings route holds; a larger
/// `limit` is cut to it.
const MAX_STRINGS_PAGE: usize = 1000;

/// GET /api/projects/{id}/strings?after=0x..&class=..&limit=N — the
/// strings of a project in address order, a page at a time.
///
/// `after` starts the page after that address, `class` keeps the strings
/// of one class, and `limit` (default 100, at most 1000) ends the page.
/// The answer:
///
/// ```json
/// { "strings": [{ "address": "0x..", "kind": "utf8", "object": "string:0x..",
///                 "text": "..", "truncated": false, "length": 5,
///                 "encoding": "utf8", "class": "format", "section": "__TEXT:__cstring" }],
///   "count": 1, "total": 18, "next": "0x.." }
/// ```
///
/// `kind` is the encoding (`utf8` or `utf16le`) and `length` the length
/// the analysis recorded: bytes of UTF-8, 16-bit units of UTF-16. `text`
/// is read from the image at the address, at most 1024 characters, with
/// bytes that do not decode as U+FFFD; `truncated` says it is shorter
/// than the string. `text` is null when the image cannot be read there,
/// `class` and `section` are null when there is none. `total` counts the
/// strings of the class, every page; `next` is the address to pass as
/// `after` for the next page, null on the last one.
///
/// The navigation index answers when it matches the project, like the
/// cross-reference route: this route never builds or rebuilds it, and the
/// facts give the same answer without it.
async fn project_strings(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let db = match project_db(&project_id) {
        Ok(db) => db,
        Err(error) => return error.into_response(),
    };
    let meta = open_meta();
    let Ok(store) = damsel_project::open_store(&db, damsel_project::Create::Existing, &meta) else {
        return unknown_project().into_response();
    };
    let after = match query.get("after").map(|text| parse_address(text)) {
        None => None,
        Some(Ok(after)) => Some(after),
        Some(Err(_)) => return bad_request("invalid_args", "invalid `after` address"),
    };
    let class = query.get("class").map(String::as_str);
    let limit = query
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(100)
        .min(MAX_STRINGS_PAGE);
    // One more than the page tells whether another page follows.
    let indexed = match damsel_project::nav::open_fresh(&store) {
        Ok(Ok(nav)) => indexed_strings(&nav, after, class, limit + 1).ok(),
        Ok(Err(_)) | Err(_) => None,
    };
    let (mut page, total) = match indexed {
        Some(found) => found,
        None => match scanned_strings(&store, after, class, limit + 1) {
            Ok(found) => found,
            Err(_) => return internal_error("store_error", "failed to read facts"),
        },
    };
    let next = if page.len() > limit {
        limit
            .checked_sub(1)
            .and_then(|last| page.get(last))
            .map(|last| format!("{:#x}", last.address))
    } else {
        None
    };
    page.truncate(limit);
    // The bound project's image, else the project's file. Without one
    // the strings are listed with no text.
    let image = if page.is_empty() {
        None
    } else {
        project_image(&state, &project_id).ok()
    };
    let strings: Vec<_> = page
        .iter()
        .map(|string| string_entry(string, image.as_deref()))
        .collect();
    Json(json!({
        "strings": strings,
        "count": strings.len(),
        "total": total,
        "next": next,
    }))
    .into_response()
}

/// A string of a project, as its facts or the navigation index record it.
struct ProjectString {
    address: u64,
    encoding: String,
    length: u64,
    class: Option<String>,
}

/// Up to `limit` strings after `after` of class `class` (any class when
/// `None`) in address order, and the count of all strings of that class,
/// from the navigation index.
fn indexed_strings(
    nav: &damsel_project::nav::Nav,
    after: Option<u64>,
    class: Option<&str>,
    limit: usize,
) -> Result<(Vec<ProjectString>, u64), damsel_project::StoreError> {
    let page = nav
        .strings(after, class, limit)?
        .into_iter()
        .map(|string| ProjectString {
            address: string.address,
            encoding: string.encoding,
            length: string.len,
            class: string.class,
        })
        .collect();
    Ok((page, nav.string_count(class)?))
}

/// The same answer as [`indexed_strings`], from the `string` and
/// `string_class` facts, read as the index reads them.
fn scanned_strings(
    store: &damsel_project::StoreHandle,
    after: Option<u64>,
    class: Option<&str>,
    limit: usize,
) -> Result<(Vec<ProjectString>, u64), damsel_project::StoreError> {
    let facts = damsel_project::ProjectStore::facts_of_kinds(store, &["string", "string_class"])?;
    let mut strings: std::collections::BTreeMap<u64, (String, u64)> = Default::default();
    let mut classes: HashMap<u64, String> = HashMap::new();
    for fact in &facts {
        let Some(address) = fact.object_id.as_ref().and_then(|object| {
            let key = object.key();
            u64::from_str_radix(key.strip_prefix("0x").unwrap_or(key), 16).ok()
        }) else {
            continue;
        };
        match fact.kind.as_str() {
            "string" => {
                let (encoding, length) = fact.payload.split_once("|len=").unwrap_or(("utf8", "0"));
                strings.insert(address, (encoding.to_string(), length.parse().unwrap_or(0)));
            }
            "string_class" => {
                classes.insert(address, fact.payload.clone());
            }
            _ => {}
        }
    }
    let mut total = 0u64;
    let mut page = Vec::new();
    for (address, (encoding, length)) in strings {
        let string_class = classes.remove(&address);
        if class.is_some_and(|class| string_class.as_deref() != Some(class)) {
            continue;
        }
        total += 1;
        if after.is_none_or(|after| address > after) && page.len() < limit {
            page.push(ProjectString {
                address,
                encoding,
                length,
                class: string_class,
            });
        }
    }
    Ok((page, total))
}

/// One entry of the strings route; `image` gives the text and section.
fn string_entry(string: &ProjectString, image: Option<&ServedImage>) -> serde_json::Value {
    let address = format!("{:#x}", string.address);
    let (text, truncated) = match image.and_then(|image| string_text(image, string)) {
        Some((text, truncated)) => (Some(text), truncated),
        None => (None, false),
    };
    json!({
        "object": damsel_project::ObjectId::new("string", address.clone()).as_str(),
        "address": address,
        "kind": string.encoding,
        "text": text,
        "truncated": truncated,
        "length": string.length,
        "encoding": string.encoding,
        "class": string.class,
        "section": image
            .and_then(|image| image.section(string.address))
            .map(|section| section.name),
    })
}

/// The text of a string, decoded from the image's bytes at its address:
/// at most [`MAX_STRING_TEXT`] characters, and whether it is shorter than
/// the string (cut at the bound, or where the image's bytes end). Bytes
/// that do not decode become U+FFFD. `None` when the image has no bytes
/// at the address.
fn string_text(image: &ServedImage, string: &ProjectString) -> Option<(String, bool)> {
    let utf16 = string.encoding == "utf16le";
    let wanted = string.length.saturating_mul(if utf16 { 2 } else { 1 });
    // A character takes at most four bytes of UTF-8 or two 16-bit
    // units, so this many bytes hold the characters the bound keeps.
    let cap = (MAX_STRING_TEXT * 4) as u64;
    let read = usize::try_from(wanted.min(cap)).unwrap_or(usize::MAX);
    let bytes = image.bytes_at(string.address, read);
    if bytes.is_empty() && read > 0 {
        return None;
    }
    let decoded = if utf16 {
        char::decode_utf16(
            bytes
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]])),
        )
        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    let cut = decoded
        .char_indices()
        .nth(MAX_STRING_TEXT)
        .map(|(at, _)| at);
    let truncated = cut.is_some() || (bytes.len() as u64) < wanted;
    let text = match cut {
        Some(at) => decoded[..at].to_string(),
        None => decoded,
    };
    Some((text, truncated))
}

/// GET /api/projects/{id}/coverage?section=NAME&buckets=N — what the
/// analysis recovered across the sections of the image: where functions,
/// strings and much-referenced addresses lie, in one cheap request, for a
/// strip or a minimap.
///
/// Without `section` the answer lists the sections of the image, in the
/// order of the image's own listing, with their totals:
///
/// ```json
/// { "sections": [{ "name": "__TEXT:__text",
///                  "start": "0x100000460", "end": "0x1000004f4",
///                  "functions": 3, "function_bytes": 148,
///                  "estimated_bytes": 0, "xref_targets": 2, "strings": 0 }] }
/// ```
///
/// With `section` it cuts that section into buckets of equal width:
///
/// ```json
/// { "section": { "name": "__TEXT:__text", "start": "0x100000460", .. },
///   "bucket_bytes": 37,
///   "buckets": [{ "start": "0x100000460", "end": "0x100000485",
///                 "functions": 1, "function_bytes": 37,
///                 "estimated_bytes": 0, "xref_targets": 1, "strings": 0 }] }
/// ```
///
/// **Names.** A section is named as the image listing and the resolve
/// route name it: `__TEXT:__text` in a Mach-O (segment, colon, section;
/// not the short name and not a comma), `.text` in an ELF (`load@0x..`
/// for an image with no section headers). The match is exact, of the
/// whole name, with case; the first section of the name answers. A name
/// that no section has is a 404 `section_not_found`. A Mach-O section
/// with no bytes is listed with zero counts and has no buckets.
///
/// **Ranges.** `start` is the first address of the section and `end` the
/// first one after it, as `0x` strings like every address of the page.
/// Counts and byte counts are numbers.
///
/// **Buckets.** `buckets` is the number of buckets asked for: 256 when
/// absent, from 1 to 4096; anything else (zero, a sign, a fraction, text,
/// a number over 4096) is a 400 `invalid_args`, with or without `section`,
/// before the project is read. The width, `bucket_bytes`, is the section's
/// size divided by it, rounded up, so the answer has at most that many
/// buckets: `ceil(size / bucket_bytes)`. All buckets are that wide and
/// the last one is shorter where the size is no multiple; none is empty. A
/// section smaller than `buckets` has one bucket per byte. A bucket's
/// range is `start..end`, and the buckets tile the section.
///
/// **What is counted.** `functions` counts the function starts in the
/// bucket; a function is a function seed of the project or the start of a
/// stored bound (the functions of `decompile --all`). `strings` counts the
/// strings of the project that start in it. `xref_targets` counts the
/// distinct addresses in it that some reference points at, whatever its
/// kind: ten calls to one function make one target. A reference whose
/// target is no address (an import, a register) is in no bucket. The sum
/// over the buckets of every count is the count of the section, and the
/// section entry is the one the list gives; an address of the image that
/// no section holds is in no entry.
///
/// **Function extent.** `function_bytes` counts the bytes of the bucket
/// that functions cover, each byte once however many functions overlap
/// it, and only inside the section the function starts in. A function's
/// extent follows the rule of the pseudocode route and `decompile --all`
/// for the stored bounds of older projects, which end at the first return
/// and so are a lower bound: where the image has a size for the symbol
/// at the start (ELF), that long; else it runs from its start to the next
/// function start or the end of its section, or to the end of its stored
/// bound if that is further. The bytes that only the second rule gives,
/// past the end of a stored bound or a symbol, or all of a function with
/// neither, are an estimate, and `estimated_bytes` counts them: it is the
/// part of `function_bytes` that is not certain, so `0` means that every
/// covered byte is a stored bound or a symbol size. The numbers of a
/// project analysed by an older version differ from those of a newer one
/// only through those estimates.
///
/// **Cost.** The functions of the section are read once; the strings and
/// the targets are counted by the index in SQL, one pass over the rows of
/// the section, whatever the number of buckets, with no query per bucket.
/// The navigation index answers when it matches the project, like the
/// cross-reference route: this route never builds or rebuilds it, creates
/// no file and takes no write lock, and the facts give the same numbers
/// without it.
async fn project_coverage(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    // The parameters are checked before anything is read.
    let invalid = |message: String| ApiError::from(CliRunError::invalid_args(message));
    let requested = match query.get("buckets") {
        None => coverage::DEFAULT_BUCKETS,
        Some(text) => Some(text)
            .filter(|text| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|text| text.parse::<u64>().ok())
            .filter(|buckets| (1..=coverage::MAX_BUCKETS).contains(buckets))
            .ok_or_else(|| {
                invalid(format!(
                    "`buckets` must be a whole number from 1 to {}",
                    coverage::MAX_BUCKETS
                ))
            })?,
    };

    let store = project_store(&project_id)?;
    let image = resolve_image(&state, &project_id)?;
    let sections = image.section_ranges();
    let wanted = match query.get("section") {
        None => None,
        Some(name) => Some(
            sections
                .iter()
                .find(|(found, _)| found == name)
                .ok_or_else(|| {
                    ApiError::not_found(
                        "section_not_found",
                        format!("the image has no section named `{name}`"),
                    )
                })?,
        ),
    };

    let sizes = image.symbol_sizes();
    let Some((name, range)) = wanted else {
        // One bucket for each section: its totals.
        let listed = coverage::with_rows(&store, |rows| {
            sections
                .iter()
                .map(|(name, range)| {
                    let tally = coverage::tally(rows, &sizes, range, 1)?;
                    Ok(tally.totals().entry(Some(name), range))
                })
                .collect::<Result<Vec<_>, damsel_project::StoreError>>()
        })
        .map_err(store_failure)?;
        return Ok(Json(json!({ "sections": listed })));
    };
    let tally = coverage::with_rows(&store, |rows| {
        coverage::tally(rows, &sizes, range, requested)
    })
    .map_err(store_failure)?;
    let buckets: Vec<_> = tally
        .buckets
        .iter()
        .map(|(bucket, counts)| counts.entry(None, bucket))
        .collect();
    Ok(Json(json!({
        "section": tally.totals().entry(Some(name), range),
        "bucket_bytes": tally.bucket_bytes,
        "buckets": buckets,
    })))
}

/// The most edges one page of the callgraph route holds; a larger `limit`
/// is cut to it.
const MAX_CALLGRAPH_PAGE: usize = 1000;
/// The most call sites one edge of the callgraph route lists.
const MAX_EDGE_SITES: usize = 8;

/// Which end of its calls the callgraph route answers for a function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallDir {
    /// The functions that call it.
    Callers,
    /// The functions it calls.
    Callees,
}

impl CallDir {
    fn as_str(self) -> &'static str {
        match self {
            Self::Callers => "callers",
            Self::Callees => "callees",
        }
    }
}

/// The call edges of one function in one direction.
#[derive(Debug, Default)]
struct CallEdges {
    /// The function is a node of the call graph: a function of the
    /// project, the start of a recovered bound, or the target of a call.
    node: bool,
    /// The function at the other end of each edge, and the instructions
    /// of its calls.
    edges: std::collections::BTreeMap<u64, std::collections::BTreeSet<u64>>,
    /// Call sites with no function at the other end.
    unresolved: std::collections::BTreeSet<u64>,
}

impl CallEdges {
    /// Count a reference of `kind` to `target` from the instruction at
    /// `site` inside the function, for its callees. A call to a function
    /// address is an edge; a call with any other target, or an indirect
    /// call, is unresolved unless the same instruction has an edge.
    fn add_callee_site(&mut self, kind: &str, target: &str, site: u64) {
        match (kind, call_target(target)) {
            ("call", Some(callee)) => {
                self.edges.entry(callee).or_default().insert(site);
            }
            ("call" | "indirect_call", _) => {
                self.unresolved.insert(site);
            }
            _ => {}
        }
    }

    /// Count a call to the function from the instruction at `site`, which
    /// is in the function that starts at `caller`, or in none.
    fn add_caller_site(&mut self, caller: Option<u64>, site: u64) {
        self.node = true;
        match caller {
            Some(caller) => {
                self.edges.entry(caller).or_default().insert(site);
            }
            None => {
                self.unresolved.insert(site);
            }
        }
    }

    /// Drop the unresolved sites that are also the sites of an edge.
    fn finish(mut self) -> Self {
        for sites in self.edges.values() {
            for site in sites {
                self.unresolved.remove(site);
            }
        }
        self
    }
}

/// The function address of a reference target that is a function and
/// spelled as an address (`function:0x...`), as the navigation index
/// reads it.
fn call_target(target: &str) -> Option<u64> {
    let hex = target.strip_prefix("function:")?.strip_prefix("0x")?;
    u64::from_str_radix(hex, 16).ok()
}

/// GET /api/projects/{id}/callgraph?fn=..&dir=callers|callees&after=0x..&limit=N
/// — the functions that call a function, or that it calls, a page at a
/// time.
///
/// `fn` is `0x` and the function's address, or its name: the current name
/// of a function (a rename included), else the symbol name of a renamed
/// function; a name of several functions is a 400 `ambiguous_function`.
/// `after` starts the page after that address, and `limit` (default 100,
/// at most 1000) ends it. The answer:
///
/// ```json
/// { "function": { "address": "0x..", "name": ..|null },
///   "dir": "callees",
///   "edges": [{ "address": "0x..", "name": ..|null, "calls": 2,
///               "sites": ["0x..", "0x.."] }],
///   "count": 1, "total": 3, "next": "0x..", "unresolved": 1 }
/// ```
///
/// A call is a `call` reference to a function address, from the function
/// whose recovered bound holds the instruction: the edges of the call
/// graph the `query` command walks. An edge is the function at the other
/// end, in address order: `name` its current name, `calls` the number of
/// instructions that make the call, `sites` the first eight of them in
/// address order. A function that calls itself is one edge in each
/// direction. A call into a stub names the stub's address, which has no
/// name, and the stub answers its own callers. `total` counts the edges,
/// every page; `next` is the address to pass as `after` for the next
/// page, null on the last one. `unresolved` counts the call sites of the
/// answer that have no function at the other end: for callees, the calls
/// through a register or memory and the calls to a target that is not a
/// function address; for callers, the calls from code outside every
/// recovered function. Branches to another function (tail calls) are not
/// calls.
///
/// A function is a function of the project, the start of a recovered
/// bound, or the target of a call. Any other address, and an unknown
/// name, is a 404 `function_not_found`. Missing or invalid parameters
/// are a 400 `invalid_args`.
///
/// The navigation index answers when it matches the project, like the
/// cross-reference route: this route never builds or rebuilds it, and the
/// facts give the same answer without it. The index reads the callees in
/// the function's bound as it lists the function; where that bound may
/// not be the whole function (another bound starts at the same address,
/// or reaches past it) the facts answer.
async fn project_callgraph(
    Path(project_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    // The parameters are checked before anything is read.
    let invalid = |message: &str| ApiError::from(CliRunError::invalid_args(message));
    let selector = query
        .get("fn")
        .map(|text| text.trim())
        .filter(|text| !text.is_empty())
        .ok_or_else(|| invalid("missing `fn`: a function name, or 0x and its address"))?;
    let dir = match query.get("dir").map(String::as_str) {
        Some("callers") => CallDir::Callers,
        Some("callees") => CallDir::Callees,
        _ => return Err(invalid("`dir` must be callers or callees")),
    };
    let after = match query.get("after") {
        None => None,
        Some(text) => Some(parse_address(text).map_err(|_| invalid("invalid `after` address"))?),
    };
    let limit = match query.get("limit") {
        None => 100,
        Some(text) => text
            .parse::<usize>()
            .map_err(|_| invalid("`limit` must be a number"))?
            .clamp(1, MAX_CALLGRAPH_PAGE),
    };
    // A rename may not start with `0x`, so that form is never a name.
    let typed = match selector
        .strip_prefix("0x")
        .or_else(|| selector.strip_prefix("0X"))
    {
        None => None,
        Some(hex) => Some(
            (!hex.is_empty() && hex.len() <= 16 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| u64::from_str_radix(hex, 16).ok())
                .flatten()
                .ok_or_else(|| invalid("`fn` is 0x and hex digits, or a name"))?,
        ),
    };

    let store = project_store(&project_id)?;
    let nav = match damsel_project::nav::open_fresh(&store) {
        Ok(Ok(nav)) => Some(nav),
        Ok(Err(_)) | Err(_) => None,
    };
    // The functions of the project from the facts, read once and only
    // when the index cannot answer.
    let mut functions: Option<Vec<damsel_project::FunctionSummary>> = None;
    let address = match typed {
        Some(address) => address,
        None => {
            let indexed = nav
                .as_ref()
                .and_then(|nav| indexed_functions_named(nav, selector).ok())
                .filter(|addresses| !addresses.is_empty());
            let found = match indexed {
                Some(addresses) => one_address(addresses)?,
                None => function_named(project_functions_of(&store, &mut functions)?, selector)?,
            };
            found.ok_or_else(|| {
                ApiError::not_found(
                    "function_not_found",
                    format!("no function is named `{selector}`"),
                )
            })?
        }
    };
    let not_a_function = || {
        ApiError::not_found(
            "function_not_found",
            format!("no function starts at {address:#x}"),
        )
    };

    if let Some(nav) = &nav
        && let Ok(Some(found)) = indexed_call_edges(nav, address, dir)
    {
        if !found.node {
            return Err(not_a_function());
        }
        let name_of = |address: u64| -> Result<Option<String>, damsel_project::StoreError> {
            Ok(nav.function_at(address)?.and_then(|function| function.name))
        };
        if let Ok(answer) = callgraph_answer(address, dir, &found, after, limit, &name_of) {
            return Ok(Json(answer));
        }
    }
    let functions = project_functions_of(&store, &mut functions)?;
    let found = scanned_call_edges(&store, functions, address, dir).map_err(store_failure)?;
    if !found.node {
        return Err(not_a_function());
    }
    let name_of = |address: u64| -> Result<Option<String>, damsel_project::StoreError> {
        Ok(functions
            .binary_search_by_key(&address, |function| function.address)
            .ok()
            .and_then(|index| functions[index].name.clone()))
    };
    callgraph_answer(address, dir, &found, after, limit, &name_of)
        .map(Json)
        .map_err(store_failure)
}

/// The functions of a project from its facts, one per address (of the
/// lowest source), in address order: read into `slot` on first use.
fn project_functions_of<'a>(
    store: &damsel_project::StoreHandle,
    slot: &'a mut Option<Vec<damsel_project::FunctionSummary>>,
) -> Result<&'a [damsel_project::FunctionSummary], ApiError> {
    if slot.is_none() {
        let mut functions = damsel_project::function_summaries(store).map_err(store_failure)?;
        functions.dedup_by_key(|function| function.address);
        *slot = Some(functions);
    }
    Ok(slot.as_deref().unwrap_or_default())
}

/// The addresses of the functions whose current name is `name`, from the
/// navigation index: the first group of [`function_named`].
fn indexed_functions_named(
    nav: &damsel_project::nav::Nav,
    name: &str,
) -> Result<Vec<u64>, damsel_project::StoreError> {
    const PAGE: usize = 64;
    let mut cursor = damsel_project::nav::FunctionCursor {
        address: 0,
        source_id: i64::MIN,
    };
    let mut addresses = Vec::new();
    loop {
        let page = nav.functions_by_name(Some((name, cursor)), PAGE)?;
        for function in &page {
            if function.name.as_deref() != Some(name) {
                return Ok(addresses);
            }
            addresses.push(function.address);
            cursor = function.cursor();
        }
        if page.len() < PAGE {
            return Ok(addresses);
        }
    }
}

/// The call edges of `function` in `dir`, from the navigation index.
/// `None` when the index cannot give the answer the facts give: the
/// function's bound in the index is not the whole of it.
fn indexed_call_edges(
    nav: &damsel_project::nav::Nav,
    function: u64,
    dir: CallDir,
) -> Result<Option<CallEdges>, damsel_project::StoreError> {
    const PAGE: usize = 4096;
    let known = nav.function_at(function)?;
    let bound_start = nav.function_containing(function)? == Some(function);
    let mut found = CallEdges {
        node: known.is_some() || bound_start,
        ..CallEdges::default()
    };
    // The calls to the function: its callers, and whether it is a call
    // target. For its callees that alone is asked, and one call is enough.
    let target = damsel_project::nav::XrefTarget::Address(function);
    let mut after = None;
    while dir == CallDir::Callers || !found.node {
        let page = nav.xrefs_to(&target, Some("call"), after, PAGE)?;
        after = page.last().map(|xref| xref.cursor);
        for xref in &page {
            if call_target(&xref.target) != Some(function) {
                continue;
            }
            match dir {
                CallDir::Callers => found.add_caller_site(xref.function, xref.from),
                CallDir::Callees => found.node = true,
            }
        }
        if page.len() < PAGE {
            break;
        }
    }
    if dir == CallDir::Callers {
        return Ok(Some(found.finish()));
    }

    let bound = known
        .and_then(|known| known.bound)
        .and_then(|bound| damsel_project::FunctionBounds::parse_payload(&bound))
        .filter(|(start, end)| *start == function && *end > *start);
    let Some((_, end)) = bound else {
        // A function with no bound calls nothing; one whose bound the
        // index does not list with it is left to the facts.
        return Ok((!bound_start).then_some(found));
    };
    // The bound must be the one the index places calls in, and no bound
    // that starts at the function may reach past it.
    if !bound_start || nav.function_containing(end)? == Some(function) {
        return Ok(None);
    }
    let mut after = None;
    loop {
        let page = nav.xrefs_from(function, end - 1, after, PAGE)?;
        after = page.last().map(|xref| xref.cursor);
        for xref in page.iter().filter(|xref| xref.function == Some(function)) {
            found.add_callee_site(&xref.kind, &xref.target, xref.from);
        }
        if page.len() < PAGE {
            break;
        }
    }
    let found = found.finish();
    // Every callee the index records for the function is in the bound.
    let callees: Vec<u64> = found.edges.keys().copied().collect();
    Ok((nav.callees(function)? == callees).then_some(found))
}

/// The same answer as [`indexed_call_edges`], from the `function_bound`
/// and `xref` facts, read as the index reads them. `functions` are the
/// project's functions in address order.
fn scanned_call_edges(
    store: &damsel_project::StoreHandle,
    functions: &[damsel_project::FunctionSummary],
    function: u64,
    dir: CallDir,
) -> Result<CallEdges, damsel_project::StoreError> {
    let facts = damsel_project::ProjectStore::facts_of_kinds(store, &["function_bound", "xref"])?;
    let bounds = damsel_project::FunctionBounds::from_facts(&facts);
    let mut found = CallEdges {
        node: functions
            .binary_search_by_key(&function, |known| known.address)
            .is_ok()
            || bounds.containing(function) == Some(function),
        ..CallEdges::default()
    };
    for fact in &facts {
        if fact.kind.as_str() != "xref" {
            continue;
        }
        let Some(object) = fact
            .object_id
            .as_ref()
            .filter(|o| o.kind() == "instruction")
        else {
            continue;
        };
        let key = object.key();
        let Ok(site) = u64::from_str_radix(key.strip_prefix("0x").unwrap_or(key), 16) else {
            continue;
        };
        let Some((kind, target)) = fact.payload.split_once("|to=") else {
            continue;
        };
        let caller = bounds.containing(site);
        match dir {
            CallDir::Callers => {
                if kind == "call" && call_target(target) == Some(function) {
                    found.add_caller_site(caller, site);
                }
            }
            CallDir::Callees => {
                if kind == "call" && call_target(target) == Some(function) {
                    found.node = true;
                }
                if caller == Some(function) {
                    found.add_callee_site(kind, target, site);
                }
            }
        }
    }
    Ok(found.finish())
}

/// The answer of the callgraph route: the page of `found` after `after`,
/// at most `limit` edges, named by `name_of`.
fn callgraph_answer(
    function: u64,
    dir: CallDir,
    found: &CallEdges,
    after: Option<u64>,
    limit: usize,
    name_of: &dyn Fn(u64) -> Result<Option<String>, damsel_project::StoreError>,
) -> Result<serde_json::Value, damsel_project::StoreError> {
    use std::ops::Bound;
    let start = after.map_or(Bound::Unbounded, Bound::Excluded);
    let mut rest = found.edges.range((start, Bound::Unbounded));
    let page: Vec<_> = rest.by_ref().take(limit).collect();
    let next = rest
        .next()
        .and(page.last())
        .map(|(address, _)| format!("{address:#x}"));
    let mut edges = Vec::with_capacity(page.len());
    for (address, sites) in &page {
        edges.push(json!({
            "address": format!("{address:#x}"),
            "name": name_of(**address)?,
            "calls": sites.len(),
            "sites": sites
                .iter()
                .take(MAX_EDGE_SITES)
                .map(|site| format!("{site:#x}"))
                .collect::<Vec<_>>(),
        }));
    }
    Ok(json!({
        "function": {
            "address": format!("{function:#x}"),
            "name": name_of(function)?,
        },
        "dir": dir.as_str(),
        "count": edges.len(),
        "edges": edges,
        "total": found.edges.len(),
        "next": next,
        "unresolved": found.unresolved.len(),
    }))
}

async fn project_summary(
    State(_state): State<AppState>,
    Path((project_id, function)): Path<(String, String)>,
) -> Response {
    let db = match project_db(&project_id) {
        Ok(db) => db,
        Err(error) => return error.into_response(),
    };
    let meta = open_meta();
    let Ok(store) = damsel_project::open_store(&db, damsel_project::Create::Existing, &meta) else {
        return unknown_project().into_response();
    };
    let Ok(sources) = damsel_project::ProjectStore::sources(&store) else {
        return internal_error("store_error", "failed to list sources");
    };
    let Some(source) = sources.first() else {
        return not_found("project_not_found", "project has no sources");
    };
    match damsel_decomp::summarize_named_indexed(&store, source.source_id, &function) {
        Ok(report) => Json(json!({ "summary": serde_json::to_value(&report).unwrap_or_default() }))
            .into_response(),
        Err(e) => not_found("function_not_found", &e.to_string()),
    }
}

/// The longest `expr` the resolve route reads, in bytes.
const MAX_RESOLVE_EXPR_BYTES: usize = 1024;

/// GET /api/projects/{id}/resolve?address=0x.. or ?expr=.. — where an
/// address is: the function that holds it, the offset into the function,
/// the segment and the section.
///
/// `expr` is an address, a name, or one of them and `+` or `-` an offset.
/// Addresses and offsets are `0x` hex or decimal. A name is the current
/// name of a function (a rename included), else the symbol name of a
/// renamed function, else a defined symbol of the image.
///
/// The answer:
///
/// ```json
/// { "address": "0x..",
///   "function": { "address": "0x..", "name": ..|null, "rename": ..|null,
///                 "offset": "0x.." } | null,
///   "segment": ..|null, "section": ..|null }
/// ```
///
/// `name` is the symbol table's name and `rename` the project's rename,
/// each null when there is none. `section` is the section's full name, as
/// in the image payload (`__TEXT:__text`; `.text` in an ELF image). An ELF
/// segment has no name: `segment` is `load` inside a `PT_LOAD` segment. An
/// address in a segment but in no function or no section answers 200 with
/// those members null. An address outside every segment and section of
/// the image is a 404 `address_unmapped`: there is nothing to show at it.
///
/// Cost: the functions it needs come from the navigation index when the
/// project has a fresh one (`FunctionLookup`: it is never built, written
/// or waited for here), so a name and the function at an address cost a
/// few index seeks. Without one the route reads the seed and annotation
/// facts, once. A name that is no current function name, or an expression
/// with an offset, is answered from the index too: the symbol names of
/// the renamed functions are read from their own seed facts. The
/// image is needed for the segments and sections, which the store does
/// not hold in a form that needs no scan of all facts. The bound
/// project's image is already loaded; any other project's binary is
/// loaded once and kept while its file stays what it was, as for the
/// pseudocode route (`project_image`). The route writes nothing.
async fn project_resolve(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    // The parameters are checked before anything is read.
    let invalid = |message: String| ApiError::from(CliRunError::invalid_args(message));
    let (address, expr) = match (query.get("address"), query.get("expr")) {
        (Some(text), None) | (None, Some(text)) if text.len() > MAX_RESOLVE_EXPR_BYTES => {
            return Err(invalid(format!(
                "the parameter is longer than {MAX_RESOLVE_EXPR_BYTES} bytes"
            )));
        }
        (Some(address), None) => (Some(address), None),
        (None, Some(expr)) if expr.trim().is_empty() => {
            return Err(invalid("`expr` is empty".into()));
        }
        (None, Some(expr)) => (None, Some(expr)),
        _ => return Err(invalid("pass exactly one of `address` and `expr`".into())),
    };
    let address = match address {
        Some(text) => Some(resolve_number(text).ok_or_else(|| {
            invalid("`address` must be 0x and hex digits, or decimal digits".into())
        })?),
        None => None,
    };

    let store = project_store(&project_id)?;
    // Of two sources with a function at one address, the lowest source's
    // function answers.
    let lookup = damsel_project::FunctionLookup::open(&store).map_err(store_failure)?;
    let image = resolve_image(&state, &project_id)?;

    let address = match (address, expr) {
        (Some(address), _) => address,
        (None, Some(expr)) => resolve_expr(expr, &|name| resolve_name(&lookup, &image, name))?,
        (None, None) => unreachable!("one of the two parameters is set"),
    };

    let section = image.section(address);
    let segment = image
        .segment(address)
        .or_else(|| section.as_ref().and_then(|section| section.segment.clone()))
        .filter(|name| !name.is_empty());
    if segment.is_none() && section.is_none() {
        return Err(ApiError::not_found(
            "address_unmapped",
            format!("{address:#x} is not inside any segment"),
        ));
    }

    // The function that starts last at or before the address. Where the
    // image has a size for the symbol at the start (ELF), the function
    // ends at start + size. Otherwise it is taken to reach the next
    // function start or the end of the section its start is in, whichever
    // comes first. The stored bounds (`function_bound`) are not used: a
    // bound ends at the first terminator, so the code of the function
    // after its first return lies past it.
    let function = lookup
        .at_or_before(address)
        .map_err(store_failure)?
        .filter(|function| {
            let start = function.address;
            match image.symbol_size(start) {
                0 => {
                    start == address
                        || section
                            .as_ref()
                            .is_some_and(|section| section.range.contains(&start))
                }
                size => address - start < size,
            }
        });

    Ok(Json(json!({
        "address": format!("{address:#x}"),
        "function": function.map(|function| {
            // A rename that repeats the symbol's name reads as no rename.
            let rename = function
                .name
                .as_ref()
                .filter(|name| function.symbol_name.as_ref() != Some(name));
            json!({
                "address": format!("{:#x}", function.address),
                "name": function.symbol_name,
                "rename": rename,
                "offset": format!("{:#x}", address - function.address),
            })
        }),
        "segment": segment,
        "section": section.map(|section| section.name),
    })))
}

/// A number of the resolve route: `0x` and hex digits, or decimal digits,
/// with no sign.
fn resolve_number(text: &str) -> Option<u64> {
    let text = text.trim();
    let (digits, radix) = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => (hex, 16),
        None => (text, 10),
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(digits, radix).ok()
}

/// The image of a project for the resolve route, with the route's errors.
fn resolve_image(state: &AppState, project_id: &str) -> Result<Arc<ServedImage>, ApiError> {
    // The store opened but its binary cannot be read.
    let failure = |error: CliRunError| {
        let status = if error.code == "project_not_found" {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::BAD_REQUEST
        };
        ApiError {
            status,
            error: error.to_error_response(),
        }
    };
    project_image(state, project_id).map_err(failure)
}

/// The address a name stands for, or `None` for a name the project does
/// not know. The current names of the functions come first (a rename is
/// the current name), then the symbol names of renamed functions, then
/// the defined symbols of the image. Like the annotation routes, a name
/// that several addresses share in the first group that has it is refused
/// (`ambiguous_function`) and not guessed.
fn resolve_name(
    lookup: &damsel_project::FunctionLookup,
    image: &ServedImage,
    name: &str,
) -> Result<Option<u64>, ApiError> {
    let current = lookup.named_addresses(name).map_err(store_failure)?;
    if let Some(address) = one_address(current)? {
        return Ok(Some(address));
    }
    let symbol = lookup.symbol_named_addresses(name).map_err(store_failure)?;
    if let Some(address) = one_address(symbol)? {
        return Ok(Some(address));
    }
    one_address(image.symbol_addresses(name))
}

/// The function a name stands for: the current names of the functions,
/// then the symbol names of renamed functions (the first two groups of
/// [`resolve_name`], here from summaries read whole).
fn function_named(
    functions: &[damsel_project::FunctionSummary],
    name: &str,
) -> Result<Option<u64>, ApiError> {
    let functions_named = |name_of: fn(&damsel_project::FunctionSummary) -> Option<&str>| {
        functions
            .iter()
            .filter(|function| name_of(function) == Some(name))
            .map(|function| function.address)
            .collect::<Vec<_>>()
    };
    if let Some(address) = one_address(functions_named(|function| function.name.as_deref()))? {
        return Ok(Some(address));
    }
    one_address(functions_named(|function| function.symbol_name.as_deref()))
}

/// The one address of a group of candidates for a name; none; or the
/// refusal of a name that several addresses share.
fn one_address(mut addresses: Vec<u64>) -> Result<Option<u64>, ApiError> {
    addresses.sort_unstable();
    addresses.dedup();
    match addresses.as_slice() {
        [] => Ok(None),
        [address] => Ok(Some(*address)),
        many => {
            let shown: Vec<String> = many
                .iter()
                .take(8)
                .map(|address| format!("{address:#x}"))
                .collect();
            Err(ApiError {
                status: StatusCode::BAD_REQUEST,
                error: output::ErrorResponse {
                    code: "ambiguous_function",
                    message: format!("the name is at {} addresses; pass one of them", many.len()),
                    details: Some(shown.join(", ")),
                },
            })
        }
    }
}

/// The address of a resolve expression. `name` answers a name's address.
fn resolve_expr(
    expr: &str,
    name: &dyn Fn(&str) -> Result<Option<u64>, ApiError>,
) -> Result<u64, ApiError> {
    let invalid = |message: &str| ApiError::from(CliRunError::invalid_args(message));
    let unknown = || ApiError::not_found("symbol_not_found", "the project has no such name");
    // A number: `0x` and hex digits, or decimal digits. A rename may not
    // start with `0x`, so that form is never a name.
    let hex_led = |text: &str| text.starts_with("0x") || text.starts_with("0X");
    let number_led = |text: &str| {
        hex_led(text) || (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
    };
    let number =
        |text: &str| resolve_number(text).ok_or_else(|| invalid("invalid number in `expr`"));

    let expr = expr.trim();
    if expr.is_empty() {
        return Err(invalid("`expr` is empty"));
    }
    // A name can hold `+`, `-` and spaces (`-[Foo bar]`, `operator+`), so
    // the whole text is tried as a name before it is split.
    if !number_led(expr)
        && let Some(address) = name(expr)?
    {
        return Ok(address);
    }
    // A sign and a number is not an address.
    if let Some(rest) = expr.strip_prefix(['+', '-'])
        && number_led(rest.trim())
    {
        return Err(invalid("`expr` starts with an operator"));
    }
    // The offset follows the last `+` or `-`. A `+` that the client did
    // not percent-encode arrives as a space, so white space before a
    // number reads as `+`. The answer is the base, the offset and whether
    // the operator is `-`.
    let offset_led = |text: &str| text.trim_start().starts_with(|c: char| c.is_ascii_digit());
    let split = |text: &'_ str| -> Result<Option<(usize, usize, bool)>, ApiError> {
        let operator = text
            .char_indices()
            .rev()
            .find(|(index, c)| *index > 0 && matches!(c, '+' | '-'));
        Ok(match operator {
            Some((index, _)) if text[index + 1..].trim().is_empty() => {
                return Err(invalid("`expr` ends with an operator"));
            }
            Some((index, c)) if offset_led(&text[index + 1..]) => {
                Some((index, index + 1, c == '-'))
            }
            _ => text
                .char_indices()
                .rev()
                .find(|(_, c)| c.is_whitespace())
                .filter(|(index, _)| offset_led(&text[*index..]))
                .map(|(index, _)| (index, index, false)),
        })
    };
    let Some((base_end, offset_start, minus)) = split(expr)? else {
        return if number_led(expr) {
            number(expr)
        } else {
            Err(unknown())
        };
    };
    let (base, offset) = (expr[..base_end].trim(), number(&expr[offset_start..])?);
    let base = if number_led(base) {
        number(base)?
    } else if let Some(address) = name(base)? {
        address
    } else if base.ends_with(['+', '-']) || split(base)?.is_some() {
        // `_main+-4`, `_main++4`, `_main+4+4`: one operator and one
        // offset, no more.
        return Err(invalid("`expr` takes one offset"));
    } else {
        return Err(unknown());
    };
    let address = if minus {
        base.checked_sub(offset)
    } else {
        base.checked_add(offset)
    };
    address.ok_or_else(|| invalid("`expr` leaves the 64-bit address space"))
}

fn open_meta() -> damsel_project::AnalysisProjectMeta {
    damsel_project::AnalysisProjectMeta {
        project_id: damsel_project::ProjectId::new("ui"),
        name: String::new(),
        analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

/// The longest annotation value the server stores, in bytes.
const MAX_ANNOTATION_BYTES: usize = 4096;

/// The largest annotation request body: a value at its limit, JSON-escaped,
/// with room for the other fields.
const MAX_ANNOTATION_BODY_BYTES: usize = 32 * 1024;

/// Who the server's annotation writes are attributed to.
fn annotation_actor() -> String {
    std::env::var("DAMSEL_ACTOR")
        .ok()
        .filter(|actor| !actor.is_empty())
        .unwrap_or_else(|| "ui".to_string())
}

#[derive(Debug, Deserialize)]
struct AnnotationRequest {
    /// The function: `0xADDR` or its current name (a rename included).
    function: String,
    kind: String,
    value: String,
}

fn project_store(project_id: &str) -> Result<damsel_project::StoreHandle, ApiError> {
    let db = project_db(project_id)?;
    damsel_project::open_store(&db, damsel_project::Create::Existing, &open_meta())
        .map_err(|_| unknown_project())
}

fn store_failure(error: damsel_project::StoreError) -> ApiError {
    let status = match &error {
        damsel_project::StoreError::ProjectNotFound(_) => StatusCode::NOT_FOUND,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    ApiError {
        status,
        error: crate::commands::common::map_store_error(error).to_error_response(),
    }
}

/// An annotation as the server's clients read it. `address` is set for an
/// object that is an address (`function:0x...`).
fn annotation_entry(
    object: &damsel_project::ObjectId,
    kind: damsel_project::AnnotationKind,
    value: &str,
    actor: &str,
) -> serde_json::Value {
    let address = object
        .key()
        .strip_prefix("0x")
        .and_then(|hex| u64::from_str_radix(hex, 16).ok())
        .map(|address| format!("{address:#x}"));
    json!({
        "object": object.as_str(),
        "address": address,
        "kind": kind.as_str(),
        "value": value,
        "actor": actor,
    })
}

/// The address an object key spells as `{address:#x}` does, and no other
/// spelling of it (no padding, no upper case).
fn canonical_address(key: &str) -> Option<u64> {
    key.strip_prefix("0x")
        .and_then(|hex| u64::from_str_radix(hex, 16).ok())
        .filter(|address| format!("{address:#x}") == key)
}

/// The function and kind an annotation request names. The function is
/// `0x` and hex digits, or the current name of exactly one function.
fn annotation_target(
    store: &damsel_project::StoreHandle,
    request: &AnnotationRequest,
) -> Result<(damsel_project::ObjectId, damsel_project::AnnotationKind), ApiError> {
    let kind = damsel_project::AnnotationKind::from_str(&request.kind).ok_or_else(|| {
        ApiError::from(CliRunError::invalid_args(
            "`kind` must be rename, comment or tag",
        ))
    })?;
    let function = request.function.trim();
    if let Some(hex) = function.strip_prefix("0x")
        && !(hex.len() <= 16 && !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(CliRunError::invalid_args(format!("bad address: {function}")).into());
    }
    let object =
        crate::commands::common::resolve_function_object(store, function).map_err(|error| {
            let status = if error.code == "function_not_found" {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError {
                status,
                error: error.to_error_response(),
            }
        })?;
    Ok((object, kind))
}

/// Refuse a value the server will not write: empty or padded with white
/// space, over the size limit, or holding characters that do not show or
/// that reorder text. A comment may have line breaks and tabs; a rename or
/// tag is one line. A rename may not look like an address, which would hide
/// the function behind another one's address.
fn check_annotation_value(
    kind: damsel_project::AnnotationKind,
    value: &str,
) -> Result<(), ApiError> {
    let comment = matches!(kind, damsel_project::AnnotationKind::Comment);
    let hidden = |c: char| {
        (c.is_control() && !(comment && matches!(c, '\n' | '\t')))
            || matches!(
                c,
                '\u{200B}'..='\u{200F}'
                    | '\u{2028}'..='\u{202E}'
                    | '\u{2060}'..='\u{2069}'
                    | '\u{FEFF}'
            )
    };
    let address_like = matches!(kind, damsel_project::AnnotationKind::Rename)
        && (value.starts_with("0x") || value.starts_with("0X"));
    if value.is_empty()
        || value.trim() != value
        || value.len() > MAX_ANNOTATION_BYTES
        || value.chars().any(hidden)
        || address_like
    {
        return Err(CliRunError::invalid_args(format!(
            "`value` must be 1 to {MAX_ANNOTATION_BYTES} bytes of visible text with no white \
             space around it; a rename may not start with 0x"
        ))
        .into());
    }
    Ok(())
}

async fn list_annotations(
    Path(project_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let store = project_store(&project_id)?;
    let annotations = damsel_project::list_annotations(&store).map_err(store_failure)?;
    let entries: Vec<_> = annotations
        .iter()
        .map(|record| {
            annotation_entry(
                &record.object_id,
                record.kind,
                &record.value,
                &record.actor,
            )
        })
        .collect();
    Ok(Json(
        json!({ "count": entries.len(), "annotations": entries }),
    ))
}

async fn add_annotation(
    Path(project_id): Path<String>,
    Json(request): Json<AnnotationRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut store = project_store(&project_id)?;
    let (object, kind) = annotation_target(&store, &request)?;
    check_annotation_value(kind, &request.value)?;
    // An address must be a function the project knows: a note on any
    // other address would show nowhere.
    let known = match canonical_address(object.key()) {
        Some(address) => damsel_project::FunctionLookup::open(&store)
            .and_then(|lookup| lookup.exists_at(address))
            .map_err(store_failure)?,
        None => false,
    };
    if !known {
        return Err(ApiError::not_found(
            "function_not_found",
            format!("no function at `{}`", request.function.trim()),
        ));
    }
    let actor = annotation_actor();
    let stored = damsel_project::put_annotation(&mut store, &object, kind, &request.value, &actor)
        .map_err(store_failure)?;
    Ok(Json(json!({
        "annotation": annotation_entry(&object, kind, &request.value, &actor),
        "eventSeq": stored.event_seq,
    })))
}

async fn remove_annotation(
    Path(project_id): Path<String>,
    Json(request): Json<AnnotationRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut store = project_store(&project_id)?;
    // The value is matched as it is stored, whatever wrote it.
    let (object, kind) = annotation_target(&store, &request)?;
    let removed = damsel_project::remove_annotation(
        &mut store,
        &object,
        kind,
        &request.value,
        &annotation_actor(),
    )
    .map_err(store_failure)?;
    if !removed {
        return Err(ApiError::not_found(
            "annotation_not_found",
            "this actor wrote no such annotation",
        ));
    }
    Ok(Json(json!({ "removed": true })))
}

async fn undo_annotation(
    Path(project_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut store = project_store(&project_id)?;
    let undone = damsel_project::undo_last_annotation(&mut store, &annotation_actor())
        .map_err(store_failure)?;
    Ok(Json(json!({
        "annotation": undone.as_ref().map(|record| {
            annotation_entry(&record.object_id, record.kind, &record.value, &record.actor)
        }),
    })))
}

/// The `project.db` of the project at `project_id` (a `.damsel`
/// directory path), or the one fixed error for any id that is not an
/// analysed project.
fn project_db(project_id: &str) -> Result<std::path::PathBuf, ApiError> {
    let db = std::path::Path::new(project_id).join("project.db");
    if db.is_file() {
        Ok(db)
    } else {
        Err(unknown_project())
    }
}

/// The same status, code and text for every project id that cannot be
/// served, whether it is missing or cannot be opened, so the response
/// does not tell which paths exist.
fn unknown_project() -> ApiError {
    ApiError::not_found("project_not_found", "no analysed project with this id")
}

/// Refuse an id unless its `project.db` opens as a project store. For
/// routes that load the project's binary but not its store.
fn require_project(project_id: &str) -> Result<(), ApiError> {
    let db = project_db(project_id)?;
    damsel_project::open_store(&db, damsel_project::Create::Existing, &open_meta())
        .map(drop)
        .map_err(|_| unknown_project())
}

fn not_found(code: &'static str, message: &str) -> Response {
    ApiError {
        status: StatusCode::NOT_FOUND,
        error: crate::output::ErrorResponse {
            code,
            message: message.to_string(),
            details: None,
        },
    }
    .into_response()
}

fn bad_request(code: &'static str, message: &str) -> Response {
    ApiError {
        status: StatusCode::BAD_REQUEST,
        error: crate::output::ErrorResponse {
            code,
            message: message.to_string(),
            details: None,
        },
    }
    .into_response()
}

fn internal_error(code: &'static str, message: &str) -> Response {
    ApiError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        error: crate::output::ErrorResponse {
            code,
            message: message.to_string(),
            details: None,
        },
    }
    .into_response()
}

async fn upload_image(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> Result<Json<serde_json::Value>, ApiError> {
    let field = multipart
        .next_field()
        .await
        .map_err(|error| {
            CliRunError::command(
                "upload_error",
                format!("invalid multipart payload: {error}"),
            )
        })?
        .ok_or_else(|| CliRunError::invalid_args("expected one uploaded file"))?;
    let file_name = field.file_name().map(ToString::to_string);
    let bytes = field.bytes().await.map_err(|error| {
        CliRunError::command(
            "upload_error",
            format!("failed to read uploaded file: {error}"),
        )
    })?;
    if bytes.is_empty() {
        return Err(CliRunError::invalid_args("uploaded file is empty").into());
    }
    let file_name = file_name.unwrap_or_else(|| image::default_upload_name(&bytes).to_string());

    let digest = state.store.digest(&bytes);
    let len = bytes.len();
    let (image_id, stored) = match state.store.find_same(digest, &bytes) {
        Some(found) => found,
        None => {
            // `Vec::from` reuses the upload's buffer when nothing else
            // holds it, where `to_vec` always copied it.
            let image = ServedImage::from_bytes(file_name.clone(), Vec::from(bytes))?;
            state.store.insert(image, digest, len)
        }
    };
    Ok(Json(stored.image.payload(&image_id, &file_name)))
}

/// What a client needs to start working with a stored Mach-O image: the
/// answer to an upload, and the `image` of a bound project. The same for
/// an ELF image is `image::elf_payload`.
fn image_payload(image_id: &str, file_name: &str, image: &BinaryImage) -> serde_json::Value {
    let default_section = choose_default_section(image.sections());
    let sections = image
        .sections()
        .iter()
        .map(|section| {
            json!({
                "name": section.full_name(),
                "shortName": section.name,
                "segmentName": section.segment_name,
                // 64-bit values as exact strings: see
                // `output::render_disassembly_json_for_gui`.
                "address": format!("{:#x}", section.address),
                "size": format!("{:#x}", section.size),
                "executable": section.executable,
            })
        })
        .collect::<Vec<_>>();
    json!({
        "imageId": image_id,
        "fileName": file_name,
        "architecture": image.architecture().to_string(),
        "entryPoint": image.entry_point().map(|address| format!("{address:#x}")),
        "sections": sections,
        "defaultSection": default_section,
    })
}

/// GET /api/images/{id}/symbols?q=&limit=&mode= — the symbol names of an
/// image that match `q`.
///
/// Without `mode` (or with `mode=substring`): the names that contain `q`
/// without regard to ASCII case, names that start with it first, then in
/// lower-case order; `limit` is 20 by default, at most 50. The answer is
/// `{ "symbols": ["name", ..] }`.
///
/// With `mode=fuzzy`: the names `q` is a subsequence of, ranked by
/// [`damsel_project::nav::fuzzy`]; `limit` is 50 by default, at most 500:
///
/// ```json
/// { "mode": "fuzzy",
///   "symbols": [{ "name": "malloc", "score": 56,
///                 "ranges": [[0, 1], [2, 3], [5, 6]] }],
///   "count": 1, "total": 1, "truncated": false }
/// ```
///
/// `ranges` are `[start, end)` positions of the matched characters in
/// `name`, counted in Unicode scalar values: not bytes, not UTF-16 code
/// units. Equal scores order by the shorter name, then by name. `total`
/// counts every distinct match. The work is bounded as for
/// `project_fuzzy_search`; of more than 2^20 symbols the first in symbol
/// table order are matched and `truncated` is true.
async fn symbol_suggestions(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
    Query(query): Query<SymbolQuery>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<serde_json::Value>, ApiError> {
    let stored = lookup_image(&state, &image_id)?;
    if SearchMode::parse(query.mode.as_deref())? == SearchMode::Fuzzy {
        if !query_is_utf8(raw_query.as_deref()) {
            return Err(CliRunError::invalid_args("the query is not valid UTF-8").into());
        }
        let mut matcher = fuzzy_matcher(query.q.as_deref().unwrap_or_default())?;
        let names = stored.image.symbol_names().map(|name| (name, (None, None)));
        let (mut answer, hits) = fuzzy_rank(&mut matcher, names, fuzzy_limit(query.limit));
        let symbols: Vec<_> = hits
            .into_iter()
            .map(|hit| json!({ "name": hit.name, "score": hit.score, "ranges": hit.ranges }))
            .collect();
        answer.insert("symbols".into(), json!(symbols));
        return Ok(Json(answer.into()));
    }
    let needle = query.q.unwrap_or_default().trim().to_string();
    let limit = query.limit.unwrap_or(20).clamp(1, 50);
    if needle.is_empty() {
        return Ok(Json(json!({ "symbols": [] })));
    }
    let needle_lower = needle.to_ascii_lowercase();
    let mut symbols = stored
        .image
        .symbol_names()
        .filter(|name| name.to_ascii_lowercase().contains(&needle_lower))
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    symbols.sort_by(|left, right| {
        let left_lower = left.to_ascii_lowercase();
        let right_lower = right.to_ascii_lowercase();
        let left_prefix = left_lower.starts_with(&needle_lower);
        let right_prefix = right_lower.starts_with(&needle_lower);
        right_prefix
            .cmp(&left_prefix)
            .then_with(|| left_lower.cmp(&right_lower))
    });
    symbols.dedup();
    symbols.truncate(limit);
    Ok(Json(json!({ "symbols": symbols })))
}

/// Lift a function from a stored image by API target (symbol or
/// address) — shared by the decompile and cfg image routes.
///
/// For an ELF image the function ends with its symbol, and `window.from`
/// tells which symbol is meant when several addresses have the name; see
/// `image::elf_target_function`. For a Mach-O image see `MachoFunction`.
///
/// Returns the function, and for a Mach-O address where a symbol starts
/// the name of that symbol: the function's name in its pseudocode.
fn lift_image_function(
    stored: &StoredImageHandle,
    request: &DisasmApiRequest,
) -> Result<(damsel_decomp::IrFunction, Option<String>), ApiError> {
    let image = match &*stored.image {
        ServedImage::MachO(image) => image,
        ServedImage::Elf(image) => {
            return image::elf_target_function(
                image,
                request.target.kind,
                &request.target.value,
                request.window.from,
            )
            .map(|lifted| (lifted, None))
            .map_err(lift_failure);
        }
    };
    let selector = match request.target.kind {
        TargetKind::Address => format!(
            "{:#x}",
            parse_address(&request.target.value).map_err(|error| {
                CliRunError::invalid_args(format!(
                    "invalid address `{}`: {error}",
                    request.target.value
                ))
            })?
        ),
        _ => request.target.value.clone(),
    };
    // A selector that is `0x` and no hex number is an error of the
    // decompile command; any other is the target the command decodes.
    let checked = match selector.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16)
            .ok()
            .map(damsel_core::DisassemblyTarget::Address),
        None => Some(damsel_core::DisassemblyTarget::Symbol(selector.clone())),
    };
    let checked = match checked {
        Some(target) => Some(MachoFunction::new(image, target, None)?),
        None => None,
    };
    let check = match &checked {
        Some(checked) => check_macho_function(image, checked)?,
        None => None,
    };
    if check.is_none() {
        // The error of the decompile command for this selector. For a
        // function that decodes inside the limits the command would only
        // render pseudocode that both routes drop.
        match &checked {
            Some(checked) => checked.decompile(image, &selector),
            None => crate::decompile_project_function_with(image, Some(image.tables()), &selector),
        }
        .map_err(lift_failure)?;
    }
    // Lift for the IR function: the pseudocode and the CFG need blocks.
    let target = match request.target.kind {
        TargetKind::Address => damsel_core::DisassemblyTarget::Address(
            parse_address(&request.target.value).unwrap_or_default(),
        ),
        _ => damsel_core::DisassemblyTarget::Symbol(request.target.value.clone()),
    };
    let (sized, check) = match checked {
        Some(checked) if checked.target == target => (checked, check),
        _ => (MachoFunction::new(image, target, None)?, None),
    };
    // The check decoded this function and lifted it, inside the limits: the
    // same decode and the same lift as below, so a second one adds nothing.
    if let Some(check) = check {
        return Ok((check.lifted, sized.symbol));
    }
    let result = decode_macho_function(image, &sized)
        .map_err(|_| ApiError::not_found("function_not_found", request.target.value.clone()))?;
    if result.instructions.is_empty() {
        return Err(ApiError::not_found(
            "function_not_found",
            request.target.value.clone(),
        ));
    }
    image::lift_within_limits(image.architecture(), &result.instructions)
        .map(|lifted| (lifted, sized.symbol))
        .map_err(lift_failure)
}

/// POST /api/images/{id}/decompile — pseudocode for an uploaded image
/// (plan feature 20b): target {kind, value} like the disasm route.
async fn decompile_image(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
    Json(request): Json<DisasmApiRequest>,
) -> Result<Response, ApiError> {
    let stored = lookup_image(&state, &image_id)?;
    let selector = request.target.value.clone();
    let lifted = lift_image_function(&stored, &request);
    state.store.settle(&image_id);
    let (lifted, symbol) = lifted?;
    let name = symbol.as_deref().unwrap_or(&selector);
    let pseudocode = damsel_decomp::render_pseudocode(&lifted, Some(name));
    Ok(Json(json!({
        "function": selector,
        "unknownCount": lifted.unknown_count,
        "lines": pseudocode_lines(&pseudocode),
    }))
    .into_response())
}

/// POST /api/images/{id}/cfg — the control-flow graph for an uploaded
/// image function (plan feature 20c).
async fn cfg_image(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
    Json(request): Json<DisasmApiRequest>,
) -> Result<Response, ApiError> {
    let stored = lookup_image(&state, &image_id)?;
    let selector = request.target.value.clone();
    let lifted = lift_image_function(&stored, &request);
    state.store.settle(&image_id);
    let (lifted, _) = lifted?;
    Ok(Json(cfg_payload(&selector, &lifted)).into_response())
}

async fn disassemble_image(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
    Json(request): Json<DisasmApiRequest>,
) -> Result<Response, ApiError> {
    let stored = lookup_image(&state, &image_id)?;
    let address = match request.target.kind {
        TargetKind::Address => Some(parse_address(&request.target.value).map_err(|error| {
            CliRunError::invalid_args(format!(
                "invalid address value `{}`: {error}",
                request.target.value
            ))
        })?),
        _ => None,
    };

    // One response holds at most one page; the client continues from
    // `end_address`. Without a bound a section target would decode the
    // whole section into one body.
    let mut window = request.window;
    if window.limit.is_none() && window.bytes.is_none() && window.to.is_none() {
        window.limit = Some(MAX_DISASM_INSTRUCTIONS);
    }
    window.limit = window.limit.map(|limit| limit.min(MAX_DISASM_INSTRUCTIONS));
    window.bytes = window.bytes.map(|bytes| bytes.min(MAX_DISASM_WINDOW_BYTES));
    if let Some(to) = window.to {
        let start = match request.target.kind {
            TargetKind::Address => address,
            TargetKind::Section => window
                .from
                .or_else(|| stored.image.section_address(&request.target.value)),
            TargetKind::Symbol => window.from.or_else(|| {
                stored
                    .image
                    .symbol_address_for_disassembly(&request.target.value)
            }),
        };
        if let Some(start) = start {
            window.to = Some(to.min(start.saturating_add(MAX_DISASM_WINDOW_BYTES as u64)));
        }
    }

    let image = match &*stored.image {
        ServedImage::MachO(image) => image,
        ServedImage::Elf(image) => {
            let body = image::elf_disassembly(
                image,
                stored.labels(),
                request.target.kind,
                &request.target.value,
                &window,
                &request.options,
            )?;
            return Ok(json_body(StatusCode::OK, body));
        }
    };
    let args = match request.target.kind {
        TargetKind::Section => DisasmFlagArgs {
            symbol: None,
            swift_symbol: None,
            addr: None,
            section: Some(request.target.value),
            objc_owner: None,
            objc_selector: None,
            objc_method_kind: None,
            count: None,
            limit: window.limit,
            bytes: window.bytes,
            from: window.from,
            to: window.to,
        },
        TargetKind::Symbol => DisasmFlagArgs {
            symbol: Some(request.target.value),
            swift_symbol: None,
            addr: None,
            section: None,
            objc_owner: None,
            objc_selector: None,
            objc_method_kind: None,
            count: None,
            limit: window.limit,
            bytes: window.bytes,
            from: window.from,
            to: window.to,
        },
        TargetKind::Address => DisasmFlagArgs {
            symbol: None,
            swift_symbol: None,
            addr: address,
            section: None,
            objc_owner: None,
            objc_selector: None,
            objc_method_kind: None,
            count: None,
            limit: window.limit,
            bytes: window.bytes,
            from: None,
            to: window.to,
        },
    };

    let execution = execute_disassembly_with_tables(
        image,
        image.tables(),
        args,
        request.options.include_annotations,
        request.options.include_value_flow || request.options.include_analysis,
    );
    // The request built the tables of the image if it was the first.
    state.store.settle(&image_id);
    let execution = execution?;
    let base_view = execution.view();
    let analysis = request.options.include_analysis.then(|| {
        analyze_disassembly_with_image(
            image,
            base_view.target.to_string(),
            base_view.start_address,
            base_view.end_address,
            base_view.instructions,
        )
    });
    let view = analysis
        .as_ref()
        .map(|analysis| execution.view_with_analysis(analysis))
        .unwrap_or_else(|| execution.view());
    let body = output::render_disassembly_json_for_gui(
        view,
        output::DisassemblyRenderOptions {
            include_annotations: request.options.include_annotations,
            include_references: true,
            include_values: request.options.include_value_flow,
        },
        false,
        stored.labels(),
        |row| {
            image
                .bytes_for_virtual_range(row.address, usize::from(row.size))
                .map(|(_, bytes)| bytes)
        },
    );
    Ok(json_body(StatusCode::OK, body))
}

fn lookup_image(state: &AppState, image_id: &str) -> Result<StoredImageHandle, ApiError> {
    let stored = state.store.get(image_id).ok_or_else(|| {
        ApiError::not_found("image_not_found", format!("image not found: {image_id}"))
    })?;
    // An image opened by path is served while its file is the one it was
    // read from.
    if let Some(origin) = &stored.origin {
        origin.check()?;
    }
    Ok(stored)
}

fn choose_default_section(sections: &[Section]) -> Option<String> {
    sections
        .iter()
        .find(|section| section.full_name() == "__TEXT:__text")
        .or_else(|| sections.iter().find(|section| section.executable))
        .or_else(|| sections.first())
        .map(Section::full_name)
}

fn text_body(content_type: &'static str, body: &'static str) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, HeaderValue::from_static(content_type))
        .body(axum::body::Body::from(body))
        .expect("static asset response")
}

fn json_body(status: StatusCode, body: String) -> Response {
    Response::builder()
        .status(status)
        .header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=utf-8"),
        )
        .body(axum::body::Body::from(body))
        .expect("json response")
}

fn default_true() -> bool {
    true
}

fn deserialize_optional_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let Some(value) = Option::<serde_json::Value>::deserialize(deserializer)? else {
        return Ok(None);
    };
    optional_u64_from_json(value).map_err(de::Error::custom)
}

fn deserialize_optional_usize<'de, D>(deserializer: D) -> Result<Option<usize>, D::Error>
where
    D: Deserializer<'de>,
{
    let Some(value) = Option::<serde_json::Value>::deserialize(deserializer)? else {
        return Ok(None);
    };
    optional_u64_from_json(value)
        .map_err(de::Error::custom)?
        .map(|value| {
            usize::try_from(value)
                .map_err(|_| format!("integer value {value} does not fit in usize"))
        })
        .transpose()
        .map_err(de::Error::custom)
}

fn optional_u64_from_json(value: serde_json::Value) -> Result<Option<u64>, String> {
    match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::Number(number) => number
            .as_u64()
            .ok_or_else(|| format!("integer value `{number}` is not an unsigned 64-bit integer"))
            .map(Some),
        serde_json::Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            parse_address(&trimmed.replace('_', "")).map(Some)
        }
        other => Err(format!(
            "expected an unsigned integer or integer string, got {other}"
        )),
    }
}

#[cfg(test)]
mod address_tests {
    use super::hex_address;

    #[test]
    fn one_leading_0x_only() {
        assert_eq!(hex_address("0x1000"), Some(0x1000));
        assert_eq!(hex_address("1000"), Some(0x1000));
        assert_eq!(hex_address("0x0x1000"), None);
    }
}
