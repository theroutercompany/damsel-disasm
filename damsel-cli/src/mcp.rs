//! MCP server (Wave 7): exposes damsel's typed analysis surface over
//! stdio using JSON-RPC 2.0 (the MCP wire protocol). Tools return
//! structured, provenance-carrying JSON — same shapes as the CLI.
//!
//! Wire: one JSON object per line on stdin/stdout. The MCP handshake
//! (`initialize` → `notifications/initialized`) precedes tool calls.

use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

/// Rows a list tool returns when the call gives no `limit`.
const DEFAULT_ROW_LIMIT: usize = 100;
/// `damsel_search` keeps its earlier default.
const SEARCH_DEFAULT_ROW_LIMIT: usize = 50;
/// Largest `limit` a list tool honours; a larger one is lowered to it.
const MAX_ROW_LIMIT: usize = 1000;
/// Result size bound when the call gives no `max_bytes`.
const DEFAULT_MAX_BYTES: usize = 64 * 1024;
/// Smallest `max_bytes` a call may give.
const MIN_MAX_BYTES: usize = 1024;
/// Fewest bytes one function takes in a `query` answer, a lower bound
/// (`{"address":"0x401000","name":"f"}` is 35); the walk of a `query` stops
/// at the nodes that many bytes allow.
const MIN_NODE_BYTES: usize = 24;
/// Most nodes the CLI walks (`--max-nodes`).
const QUERY_MAX_NODES: usize = 1_000_000;
/// Appended to a plain-text result that was cut to `max_bytes`.
const TEXT_TRUNCATION_MARK: &str = "\n[truncated by max_bytes]";

pub(crate) struct McpConfig {
    /// Reserved: default project for tools that accept relative targets.
    #[allow(dead_code)]
    pub(crate) project: Option<PathBuf>,
}

/// Server-side caches for the agent loop: repeated reads reuse open
/// stores, and image materialization (fatal for shared-cache projects —
/// projecting an image dominates its analysis cost) happens once per
/// project instead of once per call.
pub(crate) struct McpState {
    stores: std::collections::HashMap<PathBuf, damsel_project::StoreHandle>,
    images: std::collections::HashMap<PathBuf, damsel_core::BinaryImage>,
    sessions: std::collections::HashMap<PathBuf, damsel_macho::SharedCacheSession>,
    /// The `project.db` each project's cached store and image belong to.
    identities: std::collections::HashMap<PathBuf, StoreIdentity>,
}

/// Which file `project.db` is. A project that is analyzed again gets a
/// new database file, so a change means the cached store and image are
/// stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StoreIdentity {
    device: u64,
    inode: u64,
    modified: Option<std::time::SystemTime>,
    len: u64,
}

fn store_identity(project_dir: &Path) -> Option<StoreIdentity> {
    let metadata = std::fs::metadata(project_dir.join("project.db")).ok()?;
    #[cfg(unix)]
    let (device, inode) = {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino())
    };
    #[cfg(not(unix))]
    let (device, inode) = (0, 0);
    Some(StoreIdentity {
        device,
        inode,
        modified: metadata.modified().ok(),
        len: metadata.len(),
    })
}

impl McpState {
    pub(crate) fn new() -> Self {
        Self {
            stores: std::collections::HashMap::new(),
            images: std::collections::HashMap::new(),
            sessions: std::collections::HashMap::new(),
            identities: std::collections::HashMap::new(),
        }
    }

    /// Drop the cached store and image of a project whose `project.db`
    /// is no longer the file they were built from.
    fn drop_stale(&mut self, dir: &Path) {
        let current = store_identity(dir);
        if self.identities.get(dir) == current.as_ref() {
            return;
        }
        self.stores.remove(dir);
        self.images.remove(dir);
        match current {
            Some(identity) => self.identities.insert(dir.to_path_buf(), identity),
            None => self.identities.remove(dir),
        };
    }

    /// A write through the cached store can change the modification time
    /// and size of the same database file. That is not a new project.
    fn note_own_write(&mut self, dir: &Path) {
        if let (Some(known), Some(current)) = (self.identities.get_mut(dir), store_identity(dir))
            && known.device == current.device
            && known.inode == current.inode
        {
            *known = current;
        }
    }

    fn project_dir(&self, project: &str) -> Result<PathBuf, String> {
        crate::resolve_project_dir(std::path::Path::new(project)).map_err(|e| e.to_string())
    }

    /// Run `f` against the (cached) store for a project.
    fn with_store<R>(
        &mut self,
        project: &str,
        f: impl FnOnce(&damsel_project::StoreHandle) -> Result<R, String>,
    ) -> Result<R, String> {
        let dir = self.project_dir(project)?;
        self.drop_stale(&dir);
        if !self.stores.contains_key(&dir) {
            let meta = damsel_project::AnalysisProjectMeta {
                project_id: damsel_project::ProjectId::new("mcp"),
                name: String::new(),
                analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
            };
            let store = damsel_project::open_store(
                &dir.join("project.db"),
                damsel_project::Create::Existing,
                &meta,
            )
            .map_err(|e| e.to_string())?;
            self.stores.insert(dir.clone(), store);
        }
        f(self.stores.get(&dir).expect("just inserted"))
    }

    /// Run `f` against a mutably-borrowed (cached) store, for annotations.
    fn with_store_mut<R>(
        &mut self,
        project: &str,
        f: impl FnOnce(&mut damsel_project::StoreHandle) -> Result<R, String>,
    ) -> Result<R, String> {
        let dir = self.project_dir(project)?;
        self.drop_stale(&dir);
        if !self.stores.contains_key(&dir) {
            let meta = damsel_project::AnalysisProjectMeta {
                project_id: damsel_project::ProjectId::new("mcp"),
                name: String::new(),
                analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
            };
            let store = damsel_project::open_store(
                &dir.join("project.db"),
                damsel_project::Create::Existing,
                &meta,
            )
            .map_err(|e| e.to_string())?;
            self.stores.insert(dir.clone(), store);
        }
        let result = f(self.stores.get_mut(&dir).expect("just inserted"));
        self.note_own_write(&dir);
        result
    }

    /// The analyzed image for a project, materialized once and cached.
    /// Shared-cache sessions are cached per cache root, so projecting a
    /// second image from the same cache skips the subcache reads.
    fn image_for(&mut self, project: &str) -> Result<damsel_core::BinaryImage, String> {
        let dir = self.project_dir(project)?;
        self.drop_stale(&dir);
        if let Some(image) = self.images.get(&dir) {
            return Ok(image.clone());
        }
        let image = match crate::project_image_source(&dir).map_err(|e| e.to_string())? {
            Some(crate::ProjectImageSource::SharedCache { cache, selector }) => {
                let session = match self.sessions.entry(cache.clone()) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let session = damsel_macho::inspect_shared_cache(&cache)
                            .map_err(|e| e.to_string())?;
                        entry.insert(session)
                    }
                };
                session
                    .project_image(&selector)
                    .map_err(|e| e.to_string())?
                    .image
            }
            _ => crate::load_project_image(&dir).map_err(|e| e.to_string())?,
        };
        self.images.insert(dir, image.clone());
        Ok(image)
    }
}

impl Default for McpState {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn run_mcp(config: McpConfig) -> Result<(), crate::CliRunError> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut writer = stdout.lock();
    let mut state = McpState::new();

    let mut reader = stdin.lock();
    let mut raw: Vec<u8> = Vec::new();
    loop {
        raw.clear();
        match reader.read_until(b'\n', &mut raw) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let request = match parse_request_line(&raw) {
            Ok(Some(request)) => request,
            Ok(None) => continue,
            Err(reply) => {
                write_message(&mut writer, &reply);
                continue;
            }
        };

        let method = request.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let id_value: Option<Value> = request.get("id").cloned();
        let params = request.get("params").cloned().unwrap_or(json!({}));

        let response: Option<Value> = match method {
            "initialize" => handle_initialize(),
            "notifications/initialized" => None,
            "tools/list" => Some(handle_list_tools()),
            "tools/call" => Some(handle_call_tool(&params, &config, &mut state)),
            _ => Some(json!({
                "jsonrpc": "2.0",
                "error": { "code": -32601, "message": format!("method not found: {method}") }
            })),
        };

        if let (Some(mut response), Some(request_id)) = (response, id_value) {
            response["id"] = request_id;
            write_message(&mut writer, &response);
        }
    }
    Ok(())
}

fn write_message(writer: &mut impl Write, message: &Value) {
    let _ = writeln!(
        writer,
        "{}",
        serde_json::to_string(message).unwrap_or_default()
    );
    let _ = writer.flush();
}

/// One input line as a request. `Ok(None)` is an empty line. `Err` holds
/// the JSON-RPC parse-error reply (-32700) for a line that is not JSON.
fn parse_request_line(raw: &[u8]) -> Result<Option<Value>, Value> {
    let parse_error = |id: Value, detail: &str| {
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32700, "message": format!("parse error: {detail}") }
        })
    };
    let Ok(line) = std::str::from_utf8(raw) else {
        // JSON is UTF-8, so this line is not a request and is not run
        // with replaced bytes. The lossy text only recovers the id, so
        // that a client waiting for this request gets its answer. An id
        // that itself held the bad bytes cannot be recovered.
        let lossy = String::from_utf8_lossy(raw);
        let id = serde_json::from_str::<Value>(&lossy)
            .ok()
            .and_then(|request| request.get("id").cloned())
            .filter(|id| match id {
                Value::Number(_) => true,
                Value::String(text) => !text.contains(char::REPLACEMENT_CHARACTER),
                _ => false,
            })
            .unwrap_or(Value::Null);
        return Err(parse_error(id, "the request is not valid UTF-8"));
    };
    if line.trim().is_empty() {
        return Ok(None);
    }
    serde_json::from_str::<Value>(line)
        .map(Some)
        .map_err(|error| parse_error(Value::Null, &error.to_string()))
}

fn handle_initialize() -> Option<Value> {
    Some(json!({
        "jsonrpc": "2.0",
        "result": {
            "protocolVersion": "2025-03-26",
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": "damsel",
                "version": env!("CARGO_PKG_VERSION")
            }
        }
    }))
}

fn handle_list_tools() -> Value {
    let mut list = json!({
        "jsonrpc": "2.0",
        "result": {
            "tools": [
                tool("damsel_analyze", "Analyze a binary into a project database", json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path to the binary, or to a dyld shared cache root when `image` is set" },
                        "image": { "type": "string", "description": "Projected image selector inside a dyld shared cache (install name, id, or basename)" }
                    },
                    "required": ["path"]
                })),
                tool("damsel_functions", "List functions in an analyzed project", json!({
                    "type": "object",
                    "properties": {
                        "project": { "type": "string", "description": "Path to the .damsel directory or target" },
                        "name": { "type": "string", "description": "Filter by name substring" },
                        "limit": { "type": "integer", "minimum": 0, "description": "Maximum rows (default 100, maximum 1000)" },
                        "offset": { "type": "integer", "minimum": 0, "description": "Rows to skip before the first returned row (default 0). To read on, add the number of rows returned so far." }
                    },
                    "required": ["project"]
                })),
                tool("damsel_xrefs", "Query cross-references by direction", json!({
                    "type": "object",
                    "properties": {
                        "project": { "type": "string" },
                        "to": { "type": "string", "description": "Target: an address (0x… or decimal), or the exact name or id of an object without an address, such as an import (`_puts` or `import:_puts`)" },
                        "from": { "type": "string", "description": "Source: an address (0x… or decimal), or an exact object name or id" },
                        "kind": { "type": "string", "description": "Filter by xref kind (call, branch, data, import, …)" },
                        "limit": { "type": "integer", "minimum": 0, "description": "Maximum rows (default 100, maximum 1000)" },
                        "offset": { "type": "integer", "minimum": 0, "description": "Rows to skip before the first returned row (default 0). To read on, add the number of rows returned so far." }
                    },
                    "required": ["project"]
                })),
                tool("damsel_search", "Search functions, symbols, imports, strings", json!({
                    "type": "object",
                    "properties": {
                        "project": { "type": "string" },
                        "query": { "type": "string" },
                        "kind": { "type": "string", "description": "Restrict to one kind (function, symbol, import, section)" },
                        "limit": { "type": "integer", "minimum": 0, "description": "Maximum rows (default 50, maximum 1000)" },
                        "offset": { "type": "integer", "minimum": 0, "description": "Rows to skip before the first returned row (default 0). To read on, add the number of rows returned so far." }
                    },
                    "required": ["project", "query"]
                })),
                tool("damsel_strings", "List harvested strings (values stay private to the target image)", json!({
                    "type": "object",
                    "properties": {
                        "project": { "type": "string" },
                        "class": { "type": "string", "description": "Filter by class (url, path, format, selector_like)" },
                        "limit": { "type": "integer", "minimum": 0, "description": "Maximum rows (default 100, maximum 1000)" },
                        "offset": { "type": "integer", "minimum": 0, "description": "Rows to skip before the first returned row (default 0). To read on, add the number of rows returned so far." }
                    },
                    "required": ["project"]
                })),
                tool("damsel_summary", "D0 function summary: calls, imports, strings, problems (facts only, no image needed)", json!({
                    "type": "object",
                    "properties": {
                        "project": { "type": "string" },
                        "function": { "type": "string", "description": "Function name (renames included) or 0x address" }
                    },
                    "required": ["project", "function"]
                })),
                tool("damsel_decompile", "Decompile a function to pseudocode", json!({
                    "type": "object",
                    "properties": {
                        "project": { "type": "string" },
                        "function": { "type": "string", "description": "Function name or 0x address" }
                    },
                    "required": ["project", "function"]
                })),
                tool("damsel_recon", "Triage a binary (entropy, packers, anti-analysis)", json!({
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"]
                })),
                tool("damsel_diff", "Diff two analyzed projects", json!({
                    "type": "object",
                    "properties": {
                        "left": { "type": "string" },
                        "right": { "type": "string" }
                    },
                    "required": ["left", "right"]
                })),
                tool("damsel_identify", "Identify stripped functions by fingerprint matching against a known-library corpus (strings, constants, structure)", json!({
                    "type": "object",
                    "properties": {
                        "project": { "type": "string", "description": "Path to the analyzed project" },
                        "corpus": { "type": "string", "description": "Path to a corpus JSON file (from damsel corpus-export)" },
                        "threshold": { "type": "number", "description": "Minimum match score 0.0-1.0 (default 0.7)" }
                    },
                    "required": ["project"]
                })),
                tool("damsel_refine", "Model-refine function names from context (provenance-tagged annotations, dry-run by default)", json!({
                    "type": "object",
                    "properties": {
                        "project": { "type": "string", "description": "Path to the .damsel directory or target" },
                        "apply": { "type": "boolean", "description": "Write proposals through the annotation layer (default: dry-run)" },
                        "llm": { "type": "boolean", "description": "Use the external-LLM refiner (env: DAMSEL_LLM_PROVIDER/API_KEY/MODEL/BASE_URL)" }
                    },
                    "required": ["project"]
                })),
                tool("damsel_query", "Query the call graph: shortest path between functions, reachability, or the callers or callees of a function (a tree to a depth)", json!({
                    "type": "object",
                    "properties": {
                        "project": { "type": "string", "description": "Path to the .damsel directory or target" },
                        "from": { "type": "string", "description": "Source function (0xADDR or name; renames included)" },
                        "to": { "type": "string", "description": "Sink function (0xADDR or name)" },
                        "callers_of": { "type": "string", "description": "List the callers of this function instead (0xADDR or name)" },
                        "callees_of": { "type": "string", "description": "List the callees of this function instead (0xADDR or name); not with callers_of" },
                        "depth": { "type": "integer", "minimum": 1, "maximum": 32, "description": "Levels of callers_of/callees_of to follow, 1 to 32 (default 1); above 1 the answer is a tree" },
                        "max_nodes": { "type": "integer", "minimum": 1, "maximum": 1000000, "description": "Most functions in a callers_of/callees_of answer, 1 to 1000000. Without it depth 1 lists every function, and a deeper answer stops at the nodes max_bytes can show (about max_bytes / 24). A larger value is lowered to that bound for depth above 1, and omitted_rows then counts only the nodes the walk reached" },
                        "taint_from": { "type": "string", "description": "Taint source: function whose parameters are the taint source" },
                        "taint_to": { "type": "string", "description": "Taint sink: does the source reach this function's parameters?" }
                    },
                    "required": ["project"]
                })),
                tool("damsel_annotate", "Attach a user annotation to a function (rename, comment, or tag)", json!({
                    "type": "object",
                    "properties": {
                        "project": { "type": "string", "description": "Path to the .damsel directory or target" },
                        "function": { "type": "string", "description": "Target function (0xADDR or current name; renames included)" },
                        "rename": { "type": "string", "description": "New name for the function (replaces any prior rename)" },
                        "comment": { "type": "string", "description": "Comment to attach" },
                        "tag": { "type": "string", "description": "Tag to attach" }
                    },
                    "required": ["project", "function"]
                })),
                tool("damsel_annotate_undo", "Undo the newest annotation for the acting user", json!({
                    "type": "object",
                    "properties": {
                        "project": { "type": "string", "description": "Path to the .damsel directory or target" }
                    },
                    "required": ["project"]
                })),
                tool("damsel_corpus_export", "Export a fingerprint corpus from a symbolized project for reuse identification", json!({
                    "type": "object",
                    "properties": {
                        "project": { "type": "string", "description": "Path to the symbolized project" },
                        "out": { "type": "string", "description": "Output corpus JSON path" },
                        "library": { "type": "string", "description": "Library label (e.g. glibc)" }
                    },
                    "required": ["project", "out", "library"]
                }))
            ]
        }
    });
    // Every tool returns a JSON document; declare a permissive output
    // schema so typed clients accept the structuredContent payloads.
    // Every tool also takes the result size bound.
    if let Some(tools) = list["result"]["tools"].as_array_mut() {
        for entry in tools {
            entry["outputSchema"] = json!({ "type": "object" });
            entry["inputSchema"]["properties"]["max_bytes"] = json!({
                "type": "integer",
                "minimum": MIN_MAX_BYTES,
                "description": "Largest result text in bytes (default 65536); the reply holds the same document once more as structuredContent. A larger result loses rows from the end of its largest list (a call tree loses its last nodes, level by level, `omitted_rows` counting them under `/tree`), then the end of its longest text, and carries `truncated: true` with `omitted_rows` or `omitted_bytes`."
            });
        }
    }
    list
}

/// The input schema of a listed tool.
fn tool_input_schema(name: &str) -> Option<Value> {
    handle_list_tools()["result"]["tools"]
        .as_array()?
        .iter()
        .find(|entry| entry["name"] == name)
        .map(|entry| entry["inputSchema"].clone())
}

/// Check a call against the tool's schema before the tool runs: every
/// required argument is present, and every declared argument that is
/// given has the declared type. `null` counts as "not given".
fn validate_arguments(schema: &Value, arguments: &Value) -> Result<(), String> {
    let Some(given) = arguments.as_object() else {
        return Err("arguments must be an object".to_string());
    };
    for required in schema["required"].as_array().into_iter().flatten() {
        let Some(name) = required.as_str() else {
            continue;
        };
        match given.get(name) {
            None | Some(Value::Null) => {
                return Err(format!("missing required argument `{name}`"));
            }
            Some(Value::String(text)) if text.is_empty() => {
                return Err(format!("argument `{name}` must not be empty"));
            }
            Some(_) => {}
        }
    }
    for (name, value) in given {
        if value.is_null() {
            continue;
        }
        let Some(declared) = schema["properties"].get(name) else {
            continue;
        };
        let (matches, expected) = match declared["type"].as_str() {
            Some("string") => (value.is_string(), "a string"),
            Some("boolean") => (value.is_boolean(), "a boolean"),
            Some("number") => (value.is_number(), "a number"),
            Some("integer") => (
                value.is_u64()
                    || value.is_i64()
                    || value.as_f64().is_some_and(|number| number.fract() == 0.0),
                "an integer",
            ),
            _ => (true, ""),
        };
        if !matches {
            return Err(format!("argument `{name}` must be {expected}"));
        }
        if let (Some(minimum), Some(number)) = (declared["minimum"].as_f64(), value.as_f64())
            && number < minimum
        {
            return Err(format!("argument `{name}` must be at least {minimum}"));
        }
        if let (Some(maximum), Some(number)) = (declared["maximum"].as_f64(), value.as_f64())
            && number > maximum
        {
            return Err(format!("argument `{name}` must be at most {maximum}"));
        }
    }
    Ok(())
}

fn tool(name: &str, description: &str, schema: Value) -> Value {
    json!({ "name": name, "description": description, "inputSchema": schema })
}

fn handle_call_tool(params: &Value, _config: &McpConfig, state: &mut McpState) -> Value {
    let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
    let arguments = params
        .get("arguments")
        .filter(|arguments| !arguments.is_null())
        .cloned()
        .unwrap_or(json!({}));

    let checked = match tool_input_schema(name) {
        Some(schema) => validate_arguments(&schema, &arguments),
        None => Err(format!("unknown tool: {name}")),
    };
    // An invalid call has no usable `max_bytes`, so its error message
    // gets the default bound.
    let max_bytes = match &checked {
        Ok(()) => get_usize(&arguments, "max_bytes").unwrap_or(DEFAULT_MAX_BYTES),
        Err(_) => DEFAULT_MAX_BYTES,
    };
    let result = checked.and_then(|()| call_tool(name, &arguments, state));

    match result.map(|output| bound_output(output, max_bytes)) {
        Ok((text, structured)) => {
            // Typed clients get structuredContent (the tools emit JSON);
            // text-only clients keep the raw JSON string.
            let mut result = json!({
                "content": [{ "type": "text", "text": text }],
                "isError": false
            });
            if let Some(structured) = structured {
                result["structuredContent"] = structured;
            }
            json!({ "jsonrpc": "2.0", "result": result })
        }
        Err(error) => json!({
            "jsonrpc": "2.0",
            "result": {
                "content": [{ "type": "text", "text": truncate_text(error, max_bytes) }],
                "isError": true
            }
        }),
    }
}

fn call_tool(name: &str, arguments: &Value, state: &mut McpState) -> Result<String, String> {
    match name {
        "damsel_analyze" => {
            let mut options = Vec::new();
            if let Some(image) = arguments.get("image").and_then(|v| v.as_str()) {
                options.push(format!("--image={image}"));
            }
            run_cli("analyze", &options, &[get_str(arguments, "path")])
        }
        // In-process tools: typed reads and mutations over the project
        // store, no subprocess per call (plan feature 19, slice 1).
        "damsel_functions" => in_process_functions(state, arguments),
        "damsel_xrefs" => in_process_xrefs(state, arguments),
        "damsel_search" => in_process_search(state, arguments),
        "damsel_strings" => in_process_strings(state, arguments),
        "damsel_summary" => in_process_summary(state, arguments),
        "damsel_annotate" => in_process_annotate(state, arguments),
        "damsel_annotate_undo" => in_process_annotate_undo(state, arguments),
        "damsel_decompile" => in_process_decompile(state, arguments),
        "damsel_recon" => run_cli("recon", &[], &[get_str(arguments, "path")]),
        "damsel_diff" => run_cli(
            "diff",
            &[],
            &[get_str(arguments, "left"), get_str(arguments, "right")],
        ),
        "damsel_identify" => {
            let mut options = Vec::new();
            if let Some(corpus) = arguments.get("corpus").and_then(|v| v.as_str()) {
                options.push(format!("--corpus={corpus}"));
            }
            if let Some(threshold) = arguments.get("threshold").and_then(|v| v.as_f64()) {
                options.push(format!("--threshold={threshold}"));
            }
            run_cli("identify", &options, &[get_str(arguments, "project")])
        }
        "damsel_refine" => {
            let mut options = Vec::new();
            for (key, flag) in [("apply", "--apply"), ("llm", "--llm")] {
                if arguments.get(key).and_then(|v| v.as_bool()) == Some(true) {
                    options.push(flag.to_string());
                }
            }
            run_cli("refine", &options, &[get_str(arguments, "project")])
        }
        "damsel_query" => {
            let mut options = Vec::new();
            let present = |key: &str| arguments.get(key).and_then(|v| v.as_str()).is_some();
            for (key, flag) in [
                ("from", "--from"),
                ("to", "--to"),
                ("callers_of", "--callers-of"),
                ("callees_of", "--callees-of"),
                ("taint_from", "--taint-from"),
                ("taint_to", "--taint-to"),
            ] {
                if let Some(value) = arguments.get(key).and_then(|v| v.as_str()) {
                    options.push(format!("{flag}={value}"));
                }
            }
            let depth = get_usize(arguments, "depth");
            if let Some(depth) = depth {
                options.push(format!("--depth={depth}"));
            }
            // A tree answer is read whole, so the walk stops at the nodes
            // the byte bound can show: a bigger answer would be cut anyway.
            // A depth-1 list is bounded by the functions of the program and
            // keeps the CLI's own bound, so its omitted count stays exact.
            let mut max_nodes = get_usize(arguments, "max_nodes");
            if (present("callers_of") || present("callees_of")) && depth.unwrap_or(1) > 1 {
                let max_bytes = get_usize(arguments, "max_bytes").unwrap_or(DEFAULT_MAX_BYTES);
                let byte_bound = (max_bytes / MIN_NODE_BYTES + 1).min(QUERY_MAX_NODES);
                max_nodes = Some(max_nodes.map_or(byte_bound, |n| n.min(byte_bound)));
            }
            if let Some(max_nodes) = max_nodes {
                options.push(format!("--max-nodes={max_nodes}"));
            }
            run_cli("query", &options, &[get_str(arguments, "project")])
        }
        "damsel_corpus_export" => {
            let options = [
                format!("--out={}", get_str(arguments, "out")),
                format!("--library={}", get_str(arguments, "library")),
            ];
            run_cli("corpus-export", &options, &[get_str(arguments, "project")])
        }
        _ => Err(format!("unknown tool: {name}")),
    }
}

/// Keep a tool result within `max_bytes`. Returns the result text and,
/// when the text is a JSON document, its parsed form. The tool has run
/// by now and may have changed the project, so a result that is too
/// large is shortened, never turned into an error.
fn bound_output(output: String, max_bytes: usize) -> (String, Option<Value>) {
    let parsed = serde_json::from_str::<Value>(&output).ok();
    if output.len() <= max_bytes {
        return (output, parsed);
    }
    match parsed {
        Some(mut document) if document.is_object() => {
            shrink_to_fit(&mut document, max_bytes, output.len());
            (document.to_string(), Some(document))
        }
        _ => (truncate_text(output, max_bytes), None),
    }
}

/// Shorten `document` until its serialized form fits `max_bytes`:
///
/// 1. Drop rows from the end of the largest array. `omitted_rows` maps
///    the JSON pointer of each shortened array to the rows dropped.
/// 2. When no array holds a row, cut the end of the longest string.
///    `omitted_bytes` maps its JSON pointer to the bytes cut. The
///    top-level `command` is never cut.
/// 3. When nothing is left to shorten, replace the document by
///    `command`, the size of the full result and the bound.
///
/// In every case the document carries `truncated: true`.
fn shrink_to_fit(document: &mut Value, max_bytes: usize, original_len: usize) {
    let mut omitted_rows: std::collections::BTreeMap<String, u64> =
        std::collections::BTreeMap::new();
    let mut omitted_bytes: std::collections::BTreeMap<String, u64> =
        std::collections::BTreeMap::new();
    loop {
        let size = document.to_string().len();
        if size <= max_bytes {
            return;
        }
        // The marker fields set below cost bytes too; the next round
        // pays for them. Every round drops at least one row or cuts at
        // least one byte, so the loop ends.
        let excess = size - max_bytes;

        let mut largest: Option<(String, usize)> = None;
        find_largest_array(document, &mut String::new(), &mut largest);
        // A tree loses its last nodes, level by level, not whole subtrees.
        if largest
            .as_ref()
            .is_some_and(|(pointer, _)| pointer.starts_with("/tree/children"))
        {
            let tree_size = document["tree"].to_string().len();
            let nodes = tree_nodes(&document["tree"]);
            if nodes > 1 {
                // The last nodes are the smallest, so the average
                // under-drops and the next round drops the rest.
                let average = (tree_size / nodes).max(1);
                let drop = (excess.div_ceil(average)).clamp(1, nodes - 1);
                keep_first_nodes(&mut document["tree"], nodes - drop);
                *omitted_rows.entry("/tree".to_string()).or_insert(0) += drop as u64;
                document["truncated"] = json!(true);
                document["omitted_rows"] = json!(omitted_rows);
                continue;
            }
        }
        let rows = largest
            .as_ref()
            .and_then(|(pointer, _)| document.pointer_mut(pointer))
            .and_then(Value::as_array_mut);
        if let (Some((pointer, _)), Some(rows)) = (&largest, rows) {
            // A dropped row frees its own bytes and one separator.
            let mut freed = 0usize;
            let mut dropped = 0u64;
            while freed < excess {
                let Some(row) = rows.pop() else { break };
                freed += row.to_string().len() + 1;
                dropped += 1;
            }
            *omitted_rows.entry(pointer.clone()).or_insert(0) += dropped;
            document["truncated"] = json!(true);
            document["omitted_rows"] = json!(omitted_rows);
            continue;
        }

        let mut longest: Option<(String, usize)> = None;
        find_longest_string(document, &mut String::new(), &mut longest);
        let text = longest
            .as_ref()
            .and_then(|(pointer, _)| document.pointer_mut(pointer));
        if let (Some((pointer, _)), Some(Value::String(text))) = (&longest, text) {
            // A byte of the string is at least one byte of the
            // serialized form, so cutting `excess` bytes is enough.
            let mut keep = text.len().saturating_sub(excess);
            while !text.is_char_boundary(keep) {
                keep -= 1;
            }
            *omitted_bytes.entry(pointer.clone()).or_insert(0) += (text.len() - keep) as u64;
            text.truncate(keep);
            document["truncated"] = json!(true);
            document["omitted_bytes"] = json!(omitted_bytes);
            continue;
        }

        let mut short = json!({
            "truncated": true,
            "result_bytes": original_len,
            "max_bytes": max_bytes,
        });
        if let Some(command) = document
            .get("command")
            .and_then(Value::as_str)
            .filter(|command| command.len() <= 64)
        {
            short["command"] = json!(command);
        }
        *document = short;
        return;
    }
}

/// Nodes of a tree of `{children: [...]}` objects, the root included.
fn tree_nodes(node: &Value) -> usize {
    1 + node
        .get("children")
        .and_then(Value::as_array)
        .map_or(0, |children| children.iter().map(tree_nodes).sum())
}

/// Keep the first `keep` (at least 1) nodes of a tree in breadth-first
/// order: every level above a cut level, and the first nodes of the cut
/// level. A node's parent is always kept.
fn keep_first_nodes(tree: &mut Value, keep: usize) {
    fn count(node: &Value, level: usize, per_level: &mut Vec<usize>) {
        if per_level.len() <= level {
            per_level.resize(level + 1, 0);
        }
        per_level[level] += 1;
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            for child in children {
                count(child, level + 1, per_level);
            }
        }
    }
    /// `node` is on `level`; the children of the level before `cut_level`
    /// are cut to the `quota`, and the kept ones lose their own.
    fn cut(node: &mut Value, level: usize, cut_level: usize, quota: &mut usize) {
        let Some(children) = node.get_mut("children").and_then(Value::as_array_mut) else {
            return;
        };
        if level + 1 == cut_level {
            let allowed = (*quota).min(children.len());
            children.truncate(allowed);
            *quota -= allowed;
            for child in children.iter_mut() {
                child["children"] = json!([]);
            }
        } else {
            for child in children.iter_mut() {
                cut(child, level + 1, cut_level, quota);
            }
        }
    }
    let mut per_level = Vec::new();
    count(tree, 0, &mut per_level);
    let mut left = keep.max(1);
    let mut cut_level = per_level.len();
    for (level, &width) in per_level.iter().enumerate() {
        if width > left {
            cut_level = level;
            break;
        }
        left -= width;
    }
    if cut_level < per_level.len() {
        let mut quota = left;
        cut(tree, 0, cut_level, &mut quota);
    }
}

/// The non-empty array with the longest serialized form, as a JSON
/// pointer and its length in bytes.
fn find_largest_array(value: &Value, pointer: &mut String, largest: &mut Option<(String, usize)>) {
    let base = pointer.len();
    match value {
        Value::Array(items) => {
            if !items.is_empty() {
                let size = value.to_string().len();
                if largest.as_ref().is_none_or(|(_, best)| size > *best) {
                    *largest = Some((pointer.clone(), size));
                }
            }
            for (index, item) in items.iter().enumerate() {
                if item.is_array() || item.is_object() {
                    pointer.push_str(&format!("/{index}"));
                    find_largest_array(item, pointer, largest);
                    pointer.truncate(base);
                }
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                if item.is_array() || item.is_object() {
                    pointer.push('/');
                    pointer.push_str(&key.replace('~', "~0").replace('/', "~1"));
                    find_largest_array(item, pointer, largest);
                    pointer.truncate(base);
                }
            }
        }
        _ => {}
    }
}

/// The longest non-empty string value, as a JSON pointer and its length
/// in bytes. The top-level `command` is not a candidate.
fn find_longest_string(value: &Value, pointer: &mut String, longest: &mut Option<(String, usize)>) {
    let base = pointer.len();
    match value {
        Value::String(text) => {
            if !text.is_empty()
                && pointer != "/command"
                && longest.as_ref().is_none_or(|(_, best)| text.len() > *best)
            {
                *longest = Some((pointer.clone(), text.len()));
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                pointer.push_str(&format!("/{index}"));
                find_longest_string(item, pointer, longest);
                pointer.truncate(base);
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                pointer.push('/');
                pointer.push_str(&key.replace('~', "~0").replace('/', "~1"));
                find_longest_string(item, pointer, longest);
                pointer.truncate(base);
            }
        }
        _ => {}
    }
}

/// Cut plain text to `max_bytes` at a character boundary and mark it.
fn truncate_text(text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes.saturating_sub(TEXT_TRUNCATION_MARK.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{TEXT_TRUNCATION_MARK}", &text[..end])
}

/// The rows of a filtered listing that one list tool call returns:
/// `limit` rows, starting after `offset` rows.
struct Page {
    offset: usize,
    limit: usize,
}

impl Page {
    fn of(arguments: &Value, default_limit: usize) -> Self {
        Self {
            offset: get_usize(arguments, "offset").unwrap_or(0),
            limit: get_usize(arguments, "limit")
                .map_or(default_limit, |limit| limit.min(MAX_ROW_LIMIT)),
        }
    }

    /// Keep only this page of `rows`. Returns whether rows follow it.
    fn cut(&self, rows: &mut Vec<Value>) -> bool {
        let count = rows.len();
        rows.drain(..self.offset.min(count));
        rows.truncate(self.limit);
        self.offset.saturating_add(rows.len()) < count
    }
}

/// A `to` or `from` filter of `damsel_xrefs`: an address, or the exact
/// name or id of an object that has no address (an import).
enum ObjectFilter {
    Address(u64),
    Name(String),
}

impl ObjectFilter {
    /// An absent or empty argument is no filter.
    fn of(arguments: &Value, key: &str) -> Option<Self> {
        let text = arguments.get(key).and_then(|v| v.as_str())?;
        if text.is_empty() {
            return None;
        }
        Some(match crate::parse_address(text) {
            Ok(address) => Self::Address(address),
            Err(_) => Self::Name(text.to_string()),
        })
    }

    /// Addresses are compared as integers and names for equality with
    /// the object id (`import:_puts`) or its key (`_puts`). Neither is
    /// matched as a text fragment.
    fn matches(&self, object: &str) -> bool {
        match self {
            Self::Address(want) => object_address(object) == Some(*want),
            Self::Name(want) => {
                object == want || object.split_once(':').is_some_and(|(_, key)| key == want)
            }
        }
    }
}

/// The address of an object id such as `function:0x1000004a0`. Objects
/// that are not keyed by an address (`import:_puts`) have none.
fn object_address(object: &str) -> Option<u64> {
    let (_, key) = object.split_once(':')?;
    u64::from_str_radix(key.strip_prefix("0x")?, 16).ok()
}

fn in_process_functions(state: &mut McpState, arguments: &Value) -> Result<String, String> {
    use damsel_project::ProjectStore;
    let name_filter = arguments.get("name").and_then(|v| v.as_str());
    let page = Page::of(arguments, DEFAULT_ROW_LIMIT);
    let facts = state.with_store(get_str(arguments, "project"), |store| {
        store.facts().map_err(|e| e.to_string())
    })?;
    let mut bounds = std::collections::BTreeMap::new();
    for fact in &facts {
        if fact.kind.as_str() == "function_bound" {
            if let Some(object) = &fact.object_id {
                bounds.insert(object.as_str().to_string(), fact.payload.clone());
            }
        }
    }
    let mut rows: Vec<Value> = state
        .with_store(get_str(arguments, "project"), |store| {
            damsel_project::function_summaries(store).map_err(|e| e.to_string())
        })?
        .into_iter()
        .into_iter()
        .filter(|summary| {
            name_filter.is_none_or(|needle| {
                summary
                    .name
                    .as_deref()
                    .is_some_and(|name| name.contains(needle))
            })
        })
        .map(|summary| {
            let object = format!("function:{:#x}", summary.address);
            json!({
                "address": format!("{:#x}", summary.address),
                "name": summary.name,
                "bound": bounds.get(&object),
                "seeds": summary.seeds,
            })
        })
        .collect();
    let count = rows.len();
    let truncated = page.cut(&mut rows);
    Ok(json!({
        "command": "functions",
        "count": count,
        "offset": page.offset,
        "limit": page.limit,
        "truncated": truncated,
        "functions": rows,
    })
    .to_string())
}

fn in_process_xrefs(state: &mut McpState, arguments: &Value) -> Result<String, String> {
    use damsel_project::ProjectStore;
    let to_filter = ObjectFilter::of(arguments, "to");
    let from_filter = ObjectFilter::of(arguments, "from");
    let kind_filter = arguments.get("kind").and_then(|v| v.as_str());
    let page = Page::of(arguments, DEFAULT_ROW_LIMIT);
    let mut rows: Vec<Value> = Vec::new();
    let mut count = 0usize;
    let facts = state.with_store(get_str(arguments, "project"), |store| {
        store.facts().map_err(|e| e.to_string())
    })?;
    for fact in &facts {
        if fact.kind.as_str() != "xref" {
            continue;
        }
        let Some(object) = &fact.object_id else {
            continue;
        };
        let from = object.as_str();
        let Some((kind, to)) = fact.payload.split_once("|to=") else {
            continue;
        };
        if to_filter.as_ref().is_some_and(|filter| !filter.matches(to)) {
            continue;
        }
        if from_filter
            .as_ref()
            .is_some_and(|filter| !filter.matches(from))
        {
            continue;
        }
        if let Some(want) = kind_filter {
            if kind != want {
                continue;
            }
        }
        if count >= page.offset && rows.len() < page.limit {
            rows.push(json!({ "from": from, "kind": kind, "to": to }));
        }
        count += 1;
    }
    Ok(json!({
        "command": "xrefs",
        "count": count,
        "offset": page.offset,
        "limit": page.limit,
        "truncated": page.offset.saturating_add(rows.len()) < count,
        "xrefs": rows,
    })
    .to_string())
}

fn in_process_search(state: &mut McpState, arguments: &Value) -> Result<String, String> {
    use damsel_project::ProjectStore;
    let query = get_str(arguments, "query");
    if query.is_empty() {
        return Err("query is required".to_string());
    }
    let kind_filter = arguments.get("kind").and_then(|v| v.as_str());
    let page = Page::of(arguments, SEARCH_DEFAULT_ROW_LIMIT);
    let mut rows: Vec<Value> = Vec::new();
    let summaries = state.with_store(get_str(arguments, "project"), |store| {
        damsel_project::function_summaries(store).map_err(|e| e.to_string())
    })?;
    for summary in &summaries {
        if let Some(name) = &summary.name {
            if name.contains(query) && kind_filter.is_none_or(|k| k == "function") {
                rows.push(json!({
                    "kind": "function",
                    "name": name,
                    "address": format!("{:#x}", summary.address),
                }));
            }
        }
    }
    let facts = state.with_store(get_str(arguments, "project"), |store| {
        store.facts().map_err(|e| e.to_string())
    })?;
    for fact in &facts {
        let Some(object) = &fact.object_id else {
            continue;
        };
        let (kind, name) = match (object.kind(), fact.kind.as_str()) {
            ("symbol", "symbol") => ("symbol", object.key().to_string()),
            ("import", "import") => ("import", object.key().to_string()),
            ("section", "byte_class") => ("section", object.key().to_string()),
            _ => continue,
        };
        if kind_filter.is_some_and(|k| k != kind) {
            continue;
        }
        if name.contains(query) {
            rows.push(json!({ "kind": kind, "name": name }));
        }
    }
    let count = rows.len();
    let truncated = page.cut(&mut rows);
    Ok(json!({
        "command": "search",
        "query": query,
        "count": count,
        "offset": page.offset,
        "limit": page.limit,
        "truncated": truncated,
        "results": rows,
    })
    .to_string())
}

fn in_process_strings(state: &mut McpState, arguments: &Value) -> Result<String, String> {
    use damsel_project::ProjectStore;
    let class_filter = arguments.get("class").and_then(|v| v.as_str());
    let page = Page::of(arguments, DEFAULT_ROW_LIMIT);
    let facts = state.with_store(get_str(arguments, "project"), |store| {
        store.facts().map_err(|e| e.to_string())
    })?;
    let mut classes = std::collections::BTreeMap::new();
    for fact in &facts {
        if fact.kind.as_str() == "string_class" {
            if let Some(object) = &fact.object_id {
                classes.insert(object.as_str().to_string(), fact.payload.clone());
            }
        }
    }
    let mut rows: Vec<Value> = Vec::new();
    for fact in &facts {
        if fact.kind.as_str() != "string" {
            continue;
        }
        let Some(object) = &fact.object_id else {
            continue;
        };
        let (encoding, len_part) = fact.payload.split_once("|len=").unwrap_or(("utf8", "0"));
        let class = classes.get(object.as_str()).cloned();
        if let Some(want) = class_filter {
            if class.as_deref() != Some(want) {
                continue;
            }
        }
        rows.push(json!({
            "address": object.key(),
            "encoding": encoding,
            // The recorded length: bytes for utf8, 16-bit units for utf16le.
            "bytes": len_part.parse::<u64>().unwrap_or(0),
            "byte_len": crate::commands::common::string_byte_len(
                encoding,
                len_part.parse::<u64>().unwrap_or(0),
            ),
            "class": class,
            // Values stay out of the store by privacy design; the CLI
            // reads them from the target image when present.
            "value": Value::Null,
        }));
    }
    let count = rows.len();
    let truncated = page.cut(&mut rows);
    Ok(json!({
        "command": "strings",
        "count": count,
        "offset": page.offset,
        "limit": page.limit,
        "truncated": truncated,
        "values_available": false,
        "strings": rows,
    })
    .to_string())
}

fn in_process_summary(state: &mut McpState, arguments: &Value) -> Result<String, String> {
    let report = state.with_store(get_str(arguments, "project"), |store| {
        use damsel_project::ProjectStore;
        let source = store
            .sources()
            .map_err(|e| e.to_string())?
            .first()
            .ok_or_else(|| "project has no sources".to_string())?
            .source_id;
        damsel_decomp::summarize_named_indexed(store, source, get_str(arguments, "function"))
            .map_err(|e| e.to_string())
    })?;
    Ok(json!({ "command": "summary", "summary": report }).to_string())
}

fn in_process_annotate(state: &mut McpState, arguments: &Value) -> Result<String, String> {
    use damsel_project::{AnnotationKind, ObjectId};
    let target = get_str(arguments, "function");
    if target.is_empty() {
        return Err("function is required".to_string());
    }
    let summaries = state.with_store(get_str(arguments, "project"), |store| {
        damsel_project::function_summaries(store).map_err(|e| e.to_string())
    })?;
    let object = if let Some(hex) = target.strip_prefix("0x") {
        let address = u64::from_str_radix(hex, 16).map_err(|_| format!("bad address: {target}"))?;
        ObjectId::new("function", format!("{address:#x}"))
    } else {
        let matches: Vec<_> = summaries
            .iter()
            .filter(|summary| summary.name.as_deref() == Some(target))
            .collect();
        match matches.as_slice() {
            [one] => ObjectId::new("function", format!("{:#x}", one.address)),
            [] => return Err(format!("function_not_found: no function named `{target}`")),
            many => {
                return Err(format!(
                    "ambiguous_function: `{target}` matches {} functions; pass 0xADDR",
                    many.len()
                ));
            }
        }
    };
    let actor = std::env::var("DAMSEL_ACTOR").unwrap_or_else(|_| "mcp".to_string());
    let mut stored: Vec<Value> = Vec::new();
    for (kind, key) in [
        (AnnotationKind::Rename, "rename"),
        (AnnotationKind::Comment, "comment"),
        (AnnotationKind::Tag, "tag"),
    ] {
        let Some(value) = arguments.get(key).and_then(|v| v.as_str()) else {
            continue;
        };
        let outcome = state.with_store_mut(get_str(arguments, "project"), |store| {
            damsel_project::put_annotation(store, &object, kind, value, &actor)
                .map_err(|e| e.to_string())
        })?;
        stored.push(json!({
            "kind": kind.as_str(),
            "value": value,
            "event_seq": outcome.event_seq,
        }));
    }
    if stored.is_empty() {
        return Err("pass rename, comment, or tag".to_string());
    }
    Ok(json!({
        "command": "annotate",
        "action": "added",
        "object": object.as_str(),
        "actor": actor,
        "annotations": stored,
    })
    .to_string())
}

fn in_process_annotate_undo(state: &mut McpState, arguments: &Value) -> Result<String, String> {
    let actor = std::env::var("DAMSEL_ACTOR").unwrap_or_else(|_| "mcp".to_string());
    let undone = state.with_store_mut(get_str(arguments, "project"), |store| {
        damsel_project::undo_last_annotation(store, &actor).map_err(|e| e.to_string())
    })?;
    Ok(json!({
        "command": "annotate",
        "action": "undo",
        "actor": actor,
        "annotation": undone.map(|record| json!({
            "object": record.object_id.as_str(),
            "kind": record.kind.as_str(),
            "value": record.value,
            "actor": record.actor,
        })),
    })
    .to_string())
}

fn in_process_decompile(state: &mut McpState, arguments: &Value) -> Result<String, String> {
    let project = get_str(arguments, "project");
    let function = get_str(arguments, "function");
    // ELF projects keep the CLI's dedicated x86_64 path (subprocess, still
    // structuredContent) until the lift shares this core.
    let dir = state.project_dir(project)?;
    if let Some(crate::ProjectImageSource::File(target)) =
        crate::project_image_source(&dir).map_err(|e| e.to_string())?
    {
        if crate::is_elf_file(&target) {
            return run_cli("decompile", &[format!("--function={function}")], &[project]);
        }
    }
    let image = state.image_for(project)?;
    // Resolve project names (renames included) to addresses; the engine
    // resolves symbols against the image, not the annotation layer.
    let selector = if function.starts_with("0x") {
        function.to_string()
    } else {
        state.with_store(project, |store| {
            let summaries = damsel_project::function_summaries(store).map_err(|e| e.to_string())?;
            let matches: Vec<_> = summaries
                .iter()
                .filter(|summary| summary.name.as_deref() == Some(function))
                .collect();
            match matches.as_slice() {
                [one] => Ok(format!("{:#x}", one.address)),
                [] => Err(format!(
                    "function_not_found: no function named `{function}`"
                )),
                many => Err(format!(
                    "ambiguous_function: `{function}` matches {} functions; pass 0xADDR",
                    many.len()
                )),
            }
        })?
    };
    let decompiled =
        crate::decompile_project_function(&image, &selector).map_err(|e| e.to_string())?;
    Ok(json!({
        "command": "decompile",
        "pseudocode": serde_json::to_value(&decompiled.pseudocode).unwrap_or_default(),
        "frame": decompiled.frame,
        "unknown_count": decompiled.unknown_count,
    })
    .to_string())
}

fn get_str<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

/// A non-negative integer argument. A JSON number with a zero fraction
/// (`5.0`) counts as an integer.
fn get_usize(value: &Value, key: &str) -> Option<usize> {
    let number = value.get(key)?;
    number
        .as_u64()
        .or_else(|| {
            number
                .as_f64()
                .filter(|float| *float >= 0.0 && float.fract() == 0.0)
                .map(|float| float as u64)
        })
        .map(|integer| usize::try_from(integer).unwrap_or(usize::MAX))
}

/// Run one CLI command with JSON output. Option values are passed as
/// `--name=value` and positional arguments come after `--`, so the CLI
/// reads no argument value as a flag.
fn run_cli(command: &str, options: &[String], positionals: &[&str]) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("failed to find damsel binary: {e}"))?;
    let output = std::process::Command::new(exe)
        .arg(command)
        .args(options)
        .arg("--format")
        .arg("json")
        .arg("--")
        .args(positionals)
        .output()
        .map_err(|e| format!("failed to run damsel: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into_owned())
    }
}

#[cfg(test)]
mod keep_first_nodes_tests {
    use super::*;

    fn node(name: &str, children: Vec<Value>) -> Value {
        json!({ "name": name, "children": children })
    }

    fn names(tree: &Value, out: &mut Vec<String>) {
        out.push(tree["name"].as_str().unwrap().to_string());
        for child in tree["children"].as_array().unwrap() {
            names(child, out);
        }
    }

    /// root -> a(a1, a2), b(b1)
    fn sample() -> Value {
        node(
            "r",
            vec![
                node("a", vec![node("a1", vec![]), node("a2", vec![])]),
                node("b", vec![node("b1", vec![])]),
            ],
        )
    }

    fn kept(keep: usize) -> Vec<String> {
        let mut tree = sample();
        keep_first_nodes(&mut tree, keep);
        let mut found = Vec::new();
        names(&tree, &mut found);
        assert_eq!(found.len(), tree_nodes(&tree));
        found
    }

    #[test]
    fn keeps_whole_levels_then_the_first_nodes_of_the_cut_level() {
        assert_eq!(kept(1), ["r"]);
        assert_eq!(kept(2), ["r", "a"]);
        assert_eq!(kept(3), ["r", "a", "b"]);
        assert_eq!(kept(4), ["r", "a", "a1", "b"]);
        assert_eq!(kept(5), ["r", "a", "a1", "a2", "b"]);
        assert_eq!(kept(6), ["r", "a", "a1", "a2", "b", "b1"]);
        assert_eq!(kept(99), ["r", "a", "a1", "a2", "b", "b1"]);
    }

    #[test]
    fn never_cuts_the_root() {
        assert_eq!(kept(0), ["r"]);
    }
}
