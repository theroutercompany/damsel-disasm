use crate::{
    CliRunError, DisasmFlagArgs, execute_disassembly, map_macho_error, output, parse_address,
};
use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use damsel_core::{BinaryImage, Section};
use damsel_macho::{analyze_disassembly_with_image, load_bytes};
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

const INDEX_HTML: &str = include_str!("../ui/index.html");
const APP_JS: &str = include_str!("../ui/app.js");
const STYLES_CSS: &str = include_str!("../ui/styles.css");
const MAX_UPLOAD_BYTES: usize = 128 * 1024 * 1024;
/// Most uploaded images the server keeps. The least recently used one is
/// dropped first; a request that already holds it finishes normally.
const MAX_STORED_IMAGES: usize = 8;
/// Most uploaded bytes the server keeps across all images. The newest
/// image always stays, even when it alone passes the budget.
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

struct StoredImage {
    image: Arc<BinaryImage>,
    labels: Arc<OnceLock<output::RowLabels>>,
    digest: u64,
    len: usize,
    last_used: u64,
}

#[derive(Clone)]
struct StoredImageHandle {
    image: Arc<BinaryImage>,
    labels: Arc<OnceLock<output::RowLabels>>,
}

impl StoredImage {
    fn handle(&self) -> StoredImageHandle {
        StoredImageHandle {
            image: Arc::clone(&self.image),
            labels: Arc::clone(&self.labels),
        }
    }
}

impl StoredImageHandle {
    /// The image's symbol names by address. Built on first use and kept for
    /// as long as the image is stored.
    fn labels(&self) -> &output::RowLabels {
        self.labels.get_or_init(|| {
            output::RowLabels::new(
                self.image
                    .symbols()
                    .iter()
                    .filter(|symbol| symbol.defined && !symbol.name.is_empty())
                    .map(|symbol| (symbol.address, symbol.name.clone())),
            )
        })
    }
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    error: output::ErrorResponse,
}

async fn project_functions(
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
    let Ok(functions) = damsel_project::function_summaries(&store) else {
        return ApiError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error: crate::output::ErrorResponse {
                code: "store_error",
                message: "failed to list functions".into(),
                details: None,
            },
        }
        .into_response();
    };
    let limit = query
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(100);
    // `from` and `to` ask for the functions of an address window: those
    // that start in it, and the one that starts at or before `from`, which
    // is the function `from` itself is in.
    let window = match (query.get("from"), query.get("to")) {
        (None, None) => None,
        (from, to) => {
            let parsed = |value: Option<&String>, default: u64| match value {
                Some(text) => parse_address(text).ok(),
                None => Some(default),
            };
            let (Some(from), Some(to)) = (parsed(from, 0), parsed(to, u64::MAX)) else {
                return bad_request("invalid_args", "invalid `from` or `to` address");
            };
            let first = functions
                .iter()
                .map(|f| f.address)
                .filter(|address| *address <= from)
                .max()
                .unwrap_or(from);
            Some(first..=to)
        }
    };
    let filtered: Vec<_> = functions
        .into_iter()
        .filter(|f| window.as_ref().is_none_or(|window| window.contains(&f.address)))
        .filter(|f| {
            query
                .get("name")
                .map(|pattern| {
                    f.name
                        .as_deref()
                        .is_some_and(|n| n.contains(pattern.as_str()))
                })
                .unwrap_or(true)
        })
        .take(limit)
        .map(|f| {
            json!({
                "address": format!("{:#x}", f.address),
                "name": f.name,
                "seeds": f.seeds,
            })
        })
        .collect();
    Json(json!({ "functions": filtered, "count": filtered.len() })).into_response()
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
    match damsel_decomp::summarize_named(&store, source.source_id, &function) {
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
            let from = u64::from_str_radix(object.key().trim_start_matches("0x"), 16).ok()?;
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
            stored.digest == digest
                && stored.len == bytes.len()
                && stored.image.file_bytes() == bytes
        })?;
        stored.last_used = now;
        Some((image_id.clone(), stored.handle()))
    }

    fn insert(&self, image: BinaryImage, digest: u64, len: usize) -> (String, StoredImageHandle) {
        let image_id = format!("{:x}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let image = Arc::new(image);
        let mut inner = self.inner.lock().expect("image store lock");
        inner.clock += 1;
        let now = inner.clock;
        inner.total_bytes += len;
        let stored = StoredImage {
            image,
            labels: Arc::new(OnceLock::new()),
            digest,
            len,
            last_used: now,
        };
        let handle = stored.handle();
        inner.images.insert(image_id.clone(), stored);
        while inner.images.len() > MAX_STORED_IMAGES
            || (inner.total_bytes > MAX_STORED_IMAGE_BYTES && inner.images.len() > 1)
        {
            let Some(oldest) = inner
                .images
                .iter()
                .filter(|(id, _)| **id != image_id && inner.pinned.as_ref() != Some(*id))
                .min_by_key(|(_, stored)| stored.last_used)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            if let Some(evicted) = inner.images.remove(&oldest) {
                inner.total_bytes -= evicted.len;
            }
        }
        (image_id, handle)
    }

    /// Store the image of the project the server is bound to. It stays
    /// for the life of the server, whatever is uploaded later.
    fn insert_pinned(&self, image: BinaryImage) -> (String, StoredImageHandle) {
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
    let image = crate::load_project_image(project_dir)?;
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
        "image": image_payload(&image_id, &file_name, &stored.image),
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
        .route("/api/images/{image_id}/symbols", get(symbol_suggestions))
        .route("/api/images/{image_id}/disasm", post(disassemble_image))
        .route("/api/images/{image_id}/decompile", post(decompile_image))
        .route("/api/images/{image_id}/cfg", post(cfg_image))
        .route(
            "/api/projects/{project_id}/functions",
            get(project_functions),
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
        .route("/api/images/{image_id}/hex", get(image_hex))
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
async fn project_pseudocode(
    State(_state): State<AppState>,
    Path((project_id, function)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    require_project(&project_id)?;
    let project_dir = std::path::PathBuf::from(&project_id);
    let image = crate::load_project_image(&project_dir).map_err(ApiError::from)?;
    let decompiled = crate::decompile_project_function(&image, &function).map_err(|error| {
        let status = if matches!(error.code, "function_not_found" | "symbol_not_found") {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::BAD_REQUEST
        };
        ApiError {
            status,
            error: error.to_error_response(),
        }
    })?;
    let lines: Vec<serde_json::Value> = decompiled
        .pseudocode
        .lines
        .iter()
        .map(|line| {
            json!({
                "text": line.text,
                "addresses": line.source_addresses.iter().map(|a| format!("{a:#x}")).collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(Json(json!({
        "function": function,
        "unknown_count": decompiled.unknown_count,
        "lines": lines,
    }))
    .into_response())
}

/// GET /api/projects/{id}/cfg/{function} — the control-flow graph (plan
/// feature 20c): lifted IR blocks with statement counts and edges
/// (branch / conditional-taken / fallthrough), laid out by the client.
async fn project_cfg(
    State(_state): State<AppState>,
    Path((project_id, function)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    require_project(&project_id)?;
    let project_dir = std::path::PathBuf::from(&project_id);
    let image = crate::load_project_image(&project_dir).map_err(ApiError::from)?;
    let selector = function
        .strip_prefix("0x")
        .map(|hex| {
            u64::from_str_radix(hex, 16)
                .map(damsel_core::DisassemblyTarget::Address)
                .unwrap_or_else(|_| damsel_core::DisassemblyTarget::Symbol(function.clone()))
        })
        .unwrap_or_else(|| damsel_core::DisassemblyTarget::Symbol(function.clone()));
    let request = damsel_core::DisassemblyRequestV2 {
        target: selector,
        range: None,
        limit: damsel_core::DisassemblyLimit::Unlimited,
        options: damsel_core::DisassemblyOptions {
            include_annotations: false,
            include_value_flow: false,
        },
    };
    let result = damsel_macho::disassemble_v2(&image, &request)
        .map_err(|_| ApiError::not_found("function_not_found", function.clone()))?;
    if result.instructions.is_empty() {
        return Err(ApiError::not_found("function_not_found", function));
    }
    let lifted = damsel_decomp::lift_arm64(&result.instructions);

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

    Ok(Json(json!({
        "function": function,
        "blocks": blocks,
        "edges": edges,
    }))
    .into_response())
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
    let address = match query.address.as_deref() {
        None => {
            // Default: the __TEXT:__text section start.
            stored
                .image
                .sections()
                .iter()
                .find(|section| section.full_name() == "__TEXT:__text")
                .map(|section| section.address)
                .ok_or_else(|| ApiError::not_found("hex_unavailable", "no text section"))?
        }
        Some(raw) => parse_address(raw).map_err(|error| {
            CliRunError::invalid_args(format!("invalid address `{raw}`: {error}"))
        })?,
    };

    // Resolve through the containing section.
    let containing = stored.image.sections().iter().find(|section| {
        address >= section.address && address < section.address.saturating_add(section.size)
    });
    let Some(section) = containing else {
        return Err(ApiError::not_found(
            "address_unmapped",
            format!("{address:#x} is not inside any section"),
        ));
    };
    let section_bytes = stored
        .image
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
) -> Response {
    let db = match project_db(&project_id) {
        Ok(db) => db,
        Err(error) => return error.into_response(),
    };
    let Some(q) = query.get("q") else {
        return bad_request("invalid_args", "missing `q` parameter");
    };
    let meta = open_meta();
    let Ok(store) = damsel_project::open_store(&db, damsel_project::Create::Existing, &meta) else {
        return unknown_project().into_response();
    };
    let Ok(functions) = damsel_project::function_summaries(&store) else {
        return internal_error("store_error", "failed to list functions");
    };
    let results: Vec<_> = functions
        .into_iter()
        .filter(|f| {
            f.name
                .as_deref()
                .is_some_and(|n| n.to_lowercase().contains(&q.to_lowercase()))
        })
        .take(query.get("limit").and_then(|v| v.parse::<usize>().ok()).unwrap_or(50))
        .map(|f| json!({ "kind": "function", "name": f.name, "address": format!("{:#x}", f.address) }))
        .collect();
    Json(json!({ "results": results, "count": results.len() })).into_response()
}

async fn project_strings(
    State(_state): State<AppState>,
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
    let Ok(facts) = damsel_project::ProjectStore::facts_of_kinds(&store, &["string"]) else {
        return internal_error("store_error", "failed to read facts");
    };
    let strings: Vec<_> = facts
        .iter()
        .filter_map(|f| {
            let object = f.object_id.as_ref()?;
            let address = u64::from_str_radix(object.key().trim_start_matches("0x"), 16).ok()?;
            Some(json!({
                "address": format!("{address:#x}"),
                "kind": f.payload.split('|').next().unwrap_or(""),
                "object": object.as_str(),
            }))
        })
        .take(
            query
                .get("limit")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(100),
        )
        .collect();
    Json(json!({ "strings": strings, "count": strings.len() })).into_response()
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
    match damsel_decomp::summarize_named(&store, source.source_id, &function) {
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
/// Cost: one read of the seed and annotation facts (the same read as the
/// functions route), and the image for the segments and sections, which
/// the store does not hold in a form that needs no scan of all facts. The
/// bound project's image is already loaded; any other project's binary is
/// loaded for the request, like the pseudocode route does. The route
/// writes nothing and does not open the navigation index.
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
    let mut functions = damsel_project::function_summaries(&store).map_err(store_failure)?;
    // Sorted by address, then source: of two sources with a function at
    // one address, the lowest source's function answers.
    functions.dedup_by_key(|function| function.address);
    let image = resolve_image(&state, &project_id)?;

    let address = match (address, expr) {
        (Some(address), _) => address,
        (None, Some(expr)) => resolve_expr(expr, &|name| resolve_name(&functions, &image, name))?,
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
    let index = functions.partition_point(|function| function.address <= address);
    let function = index
        .checked_sub(1)
        .map(|index| &functions[index])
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

/// The image a resolve request reads segments, sections and symbols from.
/// Local to the resolve route: the other project routes load Mach-O only.
enum ResolveImage {
    MachO(Arc<BinaryImage>),
    Elf(Box<damsel_elf::ElfImage>),
}

/// The section that holds an address.
struct ResolveSection {
    /// The full name: `__TEXT:__text`, or `.text` in an ELF image.
    name: String,
    /// The segment the section names (Mach-O).
    segment: Option<String>,
    range: std::ops::Range<u64>,
}

impl ResolveImage {
    fn section(&self, address: u64) -> Option<ResolveSection> {
        match self {
            Self::MachO(image) => image
                .containing_section(address)
                .map(|section| ResolveSection {
                    name: section.full_name(),
                    segment: Some(section.segment_name.clone()),
                    range: section.address..section.address.saturating_add(section.size),
                }),
            // ELF sections can share an address: `.tbss` takes no bytes
            // of the image's memory and lies over the section after it
            // (`.init_array`), and a section that is not allocated has
            // no address at all. Only allocated sections count; of two
            // that hold the address, `.tbss` comes last, and a section
            // with a known content kind comes before one without. The
            // ELF image has no flag for TLS or no-bits sections, so the
            // name stands in for it.
            Self::Elf(image) => image
                .sections
                .iter()
                .filter(|section| section.allocated)
                .map(|section| {
                    (
                        section,
                        section.address..section.address.saturating_add(section.size),
                    )
                })
                .filter(|(_, range)| range.contains(&address))
                .min_by_key(|(section, _)| {
                    (
                        section.name == ".tbss" || section.name.starts_with(".tbss."),
                        section.kind == "other",
                    )
                })
                .map(|(section, range)| ResolveSection {
                    name: section.name.clone(),
                    segment: None,
                    range,
                }),
        }
    }

    /// The name of the segment that holds an address. An ELF segment has
    /// no name: its kind is the answer, and only `load` segments map
    /// addresses.
    fn segment(&self, address: u64) -> Option<String> {
        let holds = |start: u64, size: u64| (start..start.saturating_add(size)).contains(&address);
        match self {
            Self::MachO(image) => image
                .segments()
                .iter()
                .find(|segment| holds(segment.address, segment.size))
                .map(|segment| segment.name.clone()),
            Self::Elf(image) => image
                .segments
                .iter()
                .find(|segment| segment.kind == "load" && holds(segment.address, segment.size))
                .map(|segment| segment.kind.clone()),
        }
    }

    /// The largest size the image has for a defined symbol at `address`;
    /// 0 when it has none (Mach-O symbols have no size).
    fn symbol_size(&self, address: u64) -> u64 {
        let sizes: Box<dyn Iterator<Item = u64> + '_> = match self {
            Self::MachO(image) => Box::new(
                image
                    .symbols()
                    .iter()
                    .filter(move |symbol| symbol.defined && symbol.address == address)
                    .map(|symbol| symbol.size),
            ),
            Self::Elf(image) => Box::new(
                image
                    .symbols
                    .iter()
                    .filter(move |symbol| symbol.defined && symbol.address == address)
                    .map(|symbol| symbol.size),
            ),
        };
        sizes.max().unwrap_or(0)
    }

    /// The addresses of the defined symbols with this name. An ELF symbol
    /// counts only when its address lies in an allocated section: the
    /// value of a TLS symbol is an offset into the TLS block and that of
    /// an absolute symbol is no address.
    fn symbol_addresses(&self, name: &str) -> Vec<u64> {
        match self {
            Self::MachO(image) => image
                .symbols()
                .iter()
                .filter(|symbol| symbol.defined && symbol.name == name)
                .map(|symbol| symbol.address)
                .collect(),
            Self::Elf(image) => image
                .symbols
                .iter()
                .filter(|symbol| symbol.defined && symbol.name == name)
                .map(|symbol| symbol.address)
                .filter(|address| {
                    image.sections.iter().any(|section| {
                        section.allocated
                            && (section.address..section.address.saturating_add(section.size))
                                .contains(address)
                    })
                })
                .collect(),
        }
    }
}

/// The image of a project for the resolve route: the bound project's
/// image, which the server holds, or the project's binary loaded now.
fn resolve_image(state: &AppState, project_id: &str) -> Result<ResolveImage, ApiError> {
    if state.project["id"].as_str() == Some(project_id)
        && let Some(image_id) = state.project["image"]["imageId"].as_str()
        && let Some(stored) = state.store.get(image_id)
    {
        return Ok(ResolveImage::MachO(stored.image));
    }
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
    let project_dir = std::path::Path::new(project_id);
    if let Some(crate::ProjectImageSource::File(target)) =
        crate::project_image_source(project_dir).map_err(failure)?
        && crate::is_elf_file(&target)
    {
        return damsel_elf::load(&target)
            .map(|image| ResolveImage::Elf(Box::new(image)))
            .map_err(|error| {
                failure(CliRunError::command("unsupported_input", error.to_string()))
            });
    }
    crate::load_project_image(project_dir)
        .map(|image| ResolveImage::MachO(Arc::new(image)))
        .map_err(failure)
}

/// The address a name stands for, or `None` for a name the project does
/// not know. The current names of the functions come first (a rename is
/// the current name), then the symbol names of renamed functions, then
/// the defined symbols of the image. Like the annotation routes, a name
/// that several addresses share in the first group that has it is refused
/// (`ambiguous_function`) and not guessed.
fn resolve_name(
    functions: &[damsel_project::FunctionSummary],
    image: &ResolveImage,
    name: &str,
) -> Result<Option<u64>, ApiError> {
    // The one address of a group of candidates; none; or the refusal.
    let one = |mut addresses: Vec<u64>| -> Result<Option<u64>, ApiError> {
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
                        message: format!(
                            "the name is at {} addresses; pass one of them",
                            many.len()
                        ),
                        details: Some(shown.join(", ")),
                    },
                })
            }
        }
    };
    let functions_named = |name_of: fn(&damsel_project::FunctionSummary) -> Option<&str>| {
        functions
            .iter()
            .filter(|function| name_of(function) == Some(name))
            .map(|function| function.address)
            .collect::<Vec<_>>()
    };
    if let Some(address) = one(functions_named(|function| function.name.as_deref()))? {
        return Ok(Some(address));
    }
    if let Some(address) = one(functions_named(|function| function.symbol_name.as_deref()))? {
        return Ok(Some(address));
    }
    one(image.symbol_addresses(name))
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
    let known = damsel_project::function_summaries(&store)
        .map_err(store_failure)?
        .iter()
        .any(|function| format!("function:{:#x}", function.address) == object.as_str());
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
    let file_name = field
        .file_name()
        .map(ToString::to_string)
        .unwrap_or_else(|| "uploaded-macho".to_string());
    let bytes = field.bytes().await.map_err(|error| {
        CliRunError::command(
            "upload_error",
            format!("failed to read uploaded file: {error}"),
        )
    })?;
    if bytes.is_empty() {
        return Err(CliRunError::invalid_args("uploaded file is empty").into());
    }

    let digest = state.store.digest(&bytes);
    let len = bytes.len();
    let (image_id, stored) = match state.store.find_same(digest, &bytes) {
        Some(found) => found,
        None => {
            // `Vec::from` reuses the upload's buffer when nothing else
            // holds it, where `to_vec` always copied it.
            let image =
                load_bytes(Some(file_name.clone()), Vec::from(bytes)).map_err(map_macho_error)?;
            state.store.insert(image, digest, len)
        }
    };
    Ok(Json(image_payload(&image_id, &file_name, &stored.image)))
}

/// What a client needs to start working with a stored image: the answer to
/// an upload, and the `image` of a bound project.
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

async fn symbol_suggestions(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
    Query(query): Query<SymbolQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let stored = lookup_image(&state, &image_id)?;
    let needle = query.q.unwrap_or_default().trim().to_string();
    let limit = query.limit.unwrap_or(20).clamp(1, 50);
    if needle.is_empty() {
        return Ok(Json(json!({ "symbols": [] })));
    }
    let needle_lower = needle.to_ascii_lowercase();
    let mut symbols = stored
        .image
        .symbols()
        .iter()
        .map(|symbol| symbol.name.clone())
        .filter(|name| name.to_ascii_lowercase().contains(&needle_lower))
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
fn lift_image_function(
    stored: &StoredImageHandle,
    request: &DisasmApiRequest,
) -> Result<damsel_decomp::IrFunction, ApiError> {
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
    let decompiled =
        crate::decompile_project_function(&stored.image, &selector).map_err(|error| {
            let status = if matches!(error.code, "function_not_found" | "symbol_not_found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError {
                status,
                error: error.to_error_response(),
            }
        })?;
    // Re-lift for the IR function (decompile_project_function returns
    // rendered pseudocode; the CFG needs blocks).
    let request_v2 = damsel_core::DisassemblyRequestV2 {
        target: match request.target.kind {
            TargetKind::Address => damsel_core::DisassemblyTarget::Address(
                parse_address(&request.target.value).unwrap_or_default(),
            ),
            _ => damsel_core::DisassemblyTarget::Symbol(request.target.value.clone()),
        },
        range: None,
        limit: damsel_core::DisassemblyLimit::Unlimited,
        options: damsel_core::DisassemblyOptions {
            include_annotations: false,
            include_value_flow: false,
        },
    };
    let _ = &decompiled;
    let result = damsel_macho::disassemble_v2(&stored.image, &request_v2)
        .map_err(|_| ApiError::not_found("function_not_found", request.target.value.clone()))?;
    if result.instructions.is_empty() {
        return Err(ApiError::not_found(
            "function_not_found",
            request.target.value.clone(),
        ));
    }
    Ok(damsel_decomp::lift_arm64(&result.instructions))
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
    let lifted = lift_image_function(&stored, &request)?;
    let pseudocode = damsel_decomp::render_pseudocode(&lifted, Some(&selector));
    let lines: Vec<serde_json::Value> = pseudocode
        .lines
        .iter()
        .map(|line| {
            json!({
                "text": line.text,
                "addresses": line.source_addresses.iter().map(|a| format!("{a:#x}")).collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(Json(json!({
        "function": selector,
        "unknownCount": lifted.unknown_count,
        "lines": lines,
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
    let lifted = lift_image_function(&stored, &request)?;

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

    Ok(Json(json!({
        "function": selector,
        "blocks": blocks,
        "edges": edges,
    }))
    .into_response())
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
            TargetKind::Section => window.from.or_else(|| {
                stored
                    .image
                    .section_by_name(&request.target.value)
                    .map(|section| section.address)
            }),
            TargetKind::Symbol => window.from.or_else(|| {
                stored
                    .image
                    .symbol_by_name(&request.target.value)
                    .map(|symbol| symbol.address)
            }),
        };
        if let Some(start) = start {
            window.to = Some(to.min(start.saturating_add(MAX_DISASM_WINDOW_BYTES as u64)));
        }
    }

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

    let execution = execute_disassembly(
        &stored.image,
        args,
        request.options.include_annotations,
        request.options.include_value_flow || request.options.include_analysis,
    )?;
    let base_view = execution.view();
    let analysis = request.options.include_analysis.then(|| {
        analyze_disassembly_with_image(
            &stored.image,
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
    );
    Ok(json_body(StatusCode::OK, body))
}

fn lookup_image(state: &AppState, image_id: &str) -> Result<StoredImageHandle, ApiError> {
    state.store.get(image_id).ok_or_else(|| {
        ApiError::not_found("image_not_found", format!("image not found: {image_id}"))
    })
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
