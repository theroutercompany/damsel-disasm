//! MCP server contract tests (plan feature 19, slice 1): in-process tools,
//! structuredContent payloads, and the annotate → functions → undo agent
//! loop over stdio JSON-RPC.

use assert_cmd::Command;
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

/// Tells apart scratch directories made in the same clock tick: the
/// clock of some hosts counts only microseconds, and tests run in parallel.
static SCRATCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn smoke_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let seq = SCRATCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("damsel-mcp-{name}-{nanos}-{seq}"));
    std::fs::create_dir_all(&dir).expect("create smoke dir");
    dir
}

struct McpSession {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl McpSession {
    fn start(project: &Path) -> Self {
        use std::process::Command as StdCommand;
        let bin = assert_cmd::cargo_bin!("damsel-cli");
        let mut child = StdCommand::new(bin)
            .arg("serve")
            .env("DAMSEL_ACTOR", "tester")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .current_dir(project)
            .spawn()
            .expect("spawn damsel serve");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin,
            stdout,
            next_id: 1,
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let line = serde_json::to_string(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .unwrap();
        self.stdin.write_all(line.as_bytes()).unwrap();
        self.stdin.write_all(b"\n").unwrap();
        self.stdin.flush().unwrap();
        loop {
            let mut buffer = String::new();
            let read = self.stdout.read_line(&mut buffer).expect("read line");
            assert!(read > 0, "server closed stdin");
            if buffer.trim().is_empty() {
                continue;
            }
            let response: Value = serde_json::from_str(buffer.trim()).expect("json line");
            if response.get("id").and_then(|v| v.as_u64()) == Some(id) {
                return response;
            }
        }
    }

    fn call_tool(&mut self, name: &str, arguments: Value) -> Value {
        self.request(
            "tools/call",
            serde_json::json!({ "name": name, "arguments": arguments }),
        )
    }

    /// Write bytes to the server as they are (one `write` call).
    fn send_raw(&mut self, bytes: &[u8]) {
        self.stdin.write_all(bytes).unwrap();
        self.stdin.flush().unwrap();
    }

    /// The next non-empty line the server writes, or `None` at end of
    /// output.
    fn read_message(&mut self) -> Option<Value> {
        loop {
            let mut buffer = String::new();
            let read = self.stdout.read_line(&mut buffer).expect("read line");
            if read == 0 {
                return None;
            }
            if buffer.trim().is_empty() {
                continue;
            }
            return Some(serde_json::from_str(buffer.trim()).expect("json line"));
        }
    }

    /// Input schema of every listed tool, by tool name.
    fn tool_schemas(&mut self) -> Vec<(String, Value)> {
        let list = self.request("tools/list", serde_json::json!({}));
        list["result"]["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .map(|entry| {
                (
                    entry["name"].as_str().expect("tool name").to_string(),
                    entry["inputSchema"].clone(),
                )
            })
            .collect()
    }
}

/// Copy `fixtures/bin/<fixture>` to `<dir>/<name>` and analyze it with
/// the real CLI. Returns the target path and the project directory.
fn analyze_fixture(dir: &Path, fixture: &str, name: &str) -> (PathBuf, PathBuf) {
    let target = dir.join(name);
    std::fs::copy(repo_root().join("fixtures/bin").join(fixture), &target).expect("copy fixture");
    Command::new(assert_cmd::cargo_bin!("damsel-cli"))
        .arg("analyze")
        .arg(&target)
        .assert()
        .success();
    (target, dir.join(format!("{name}.damsel")))
}

fn tool_text(response: &Value) -> &str {
    response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("")
}

fn tool_failed(response: &Value) -> bool {
    response["result"]["isError"].as_bool().unwrap_or(true)
}

fn structured(response: &Value) -> &Value {
    &response["result"]["structuredContent"]
}

fn rows<'a>(response: &'a Value, key: &str) -> &'a Vec<Value> {
    structured(response)[key]
        .as_array()
        .unwrap_or_else(|| panic!("`{key}` rows missing: {response:#}"))
}

/// Arguments that satisfy the schema of each listed tool. A tool that is
/// added to the list must be added here.
fn sample_arguments(tool: &str, target: &Path, project: &Path, out: &Path) -> Value {
    let target = target.display().to_string();
    let project = project.display().to_string();
    let out = out.display().to_string();
    match tool {
        "damsel_analyze" | "damsel_recon" => serde_json::json!({ "path": target }),
        "damsel_functions"
        | "damsel_xrefs"
        | "damsel_strings"
        | "damsel_identify"
        | "damsel_refine"
        | "damsel_annotate_undo" => serde_json::json!({ "project": project }),
        "damsel_search" => serde_json::json!({ "project": project, "query": "main" }),
        "damsel_summary" | "damsel_decompile" => {
            serde_json::json!({ "project": project, "function": "_main" })
        }
        "damsel_diff" => serde_json::json!({ "left": project, "right": project }),
        "damsel_query" => serde_json::json!({ "project": project, "callers_of": "_helper" }),
        "damsel_annotate" => {
            serde_json::json!({ "project": project, "function": "_main", "comment": "entry" })
        }
        "damsel_corpus_export" => {
            serde_json::json!({ "project": project, "out": out, "library": "sample" })
        }
        other => panic!("no sample arguments for listed tool {other}; add them here"),
    }
}

impl Drop for McpSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn mcp_lists_twelve_tools_with_output_schemas() {
    let dir = smoke_dir("tools-list");
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));
    let list = session.request("tools/list", serde_json::json!({}));
    let tools = list["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 15, "tool inventory: {tools:#?}");
    for entry in tools {
        assert!(
            entry["outputSchema"].is_object(),
            "missing outputSchema on {}",
            entry["name"]
        );
    }
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for expected in [
        "damsel_analyze",
        "damsel_functions",
        "damsel_xrefs",
        "damsel_search",
        "damsel_refine",
        "damsel_query",
        "damsel_strings",
        "damsel_summary",
        "damsel_decompile",
        "damsel_recon",
        "damsel_diff",
        "damsel_identify",
        "damsel_annotate",
        "damsel_annotate_undo",
        "damsel_corpus_export",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }
}

#[test]
fn mcp_agent_loop_functions_annotate_undo_in_process() {
    let dir = smoke_dir("agent-loop");
    let target = dir.join("arm64-symbolized");
    std::fs::copy(repo_root().join("fixtures/bin/arm64-symbolized"), &target).unwrap();

    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));

    // analyze (subprocess tool) returns structuredContent too.
    let analyzed = session.call_tool(
        "damsel_analyze",
        serde_json::json!({ "path": target.display().to_string() }),
    );
    assert!(
        !analyzed["result"]["isError"].as_bool().unwrap_or(true),
        "analyze failed: {analyzed:#?}"
    );
    let structured = analyzed["result"]["structuredContent"].clone();
    assert_eq!(structured["command"], "analyze");
    assert!(structured["facts"].as_u64().unwrap_or(0) > 0);

    let project = dir.join("arm64-symbolized.damsel");
    let functions = session.call_tool(
        "damsel_functions",
        serde_json::json!({ "project": project.display().to_string(), "name": "_main" }),
    );
    let structured = functions["result"]["structuredContent"].clone();
    assert_eq!(structured["command"], "functions");
    assert_eq!(structured["count"], 1);
    let address = structured["functions"][0]["address"]
        .as_str()
        .unwrap()
        .to_string();

    // Agent rename writes through the in-process mutation path.
    session.call_tool(
        "damsel_annotate",
        serde_json::json!({
            "project": project.display().to_string(),
            "function": "_main",
            "rename": "entrypoint",
        }),
    );
    let renamed = session.call_tool(
        "damsel_functions",
        serde_json::json!({ "project": project.display().to_string(), "name": "entrypoint" }),
    );
    let structured = renamed["result"]["structuredContent"].clone();
    assert_eq!(
        structured["count"], 1,
        "renamed function visible through in-process functions: {structured:#?}"
    );
    assert_eq!(
        structured["functions"][0]["address"].as_str(),
        Some(address.as_str())
    );

    // Summary resolves renamed functions (facts only).
    let summary = session.call_tool(
        "damsel_summary",
        serde_json::json!({
            "project": project.display().to_string(),
            "function": "entrypoint",
        }),
    );
    assert!(
        !summary["result"]["isError"].as_bool().unwrap_or(true),
        "summary failed: {summary:#?}"
    );

    // Decompile runs in-process against the cached image (two calls:
    // materialization + cache hit) and returns typed pseudocode.
    for _ in 0..2 {
        let decompiled = session.call_tool(
            "damsel_decompile",
            serde_json::json!({
                "project": project.display().to_string(),
                "function": "entrypoint",
            }),
        );
        assert!(
            !decompiled["result"]["isError"].as_bool().unwrap_or(true),
            "decompile failed: {decompiled:#?}"
        );
        let structured = decompiled["result"]["structuredContent"].clone();
        assert_eq!(structured["command"], "decompile");
        assert!(
            structured["pseudocode"]["lines"]
                .as_array()
                .is_some_and(|l| !l.is_empty()),
            "expected pseudocode lines"
        );
    }

    // Xrefs for the function return typed rows.
    let xrefs = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project.display().to_string(), "from": &address }),
    );
    let structured = xrefs["result"]["structuredContent"].clone();
    assert_eq!(structured["command"], "xrefs");

    // Undo reverts the rename for the acting user.
    session.call_tool(
        "damsel_annotate_undo",
        serde_json::json!({ "project": project.display().to_string() }),
    );
    let reverted = session.call_tool(
        "damsel_functions",
        serde_json::json!({ "project": project.display().to_string(), "name": "_main" }),
    );
    let structured = reverted["result"]["structuredContent"].clone();
    assert_eq!(structured["count"], 1, "seed name returns after undo");
}

#[test]
fn every_listed_tool_dispatches() {
    let dir = smoke_dir("dispatch");
    let (target, project) = analyze_fixture(&dir, "arm64-symbolized", "sample");
    let out = dir.join("corpus.json");
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));

    for (name, _schema) in session.tool_schemas() {
        let response = session.call_tool(&name, sample_arguments(&name, &target, &project, &out));
        assert!(
            !tool_text(&response).starts_with("unknown tool"),
            "{name} is listed but not dispatched: {response:#}"
        );
        // The project exists already, so analyze is refused; every other
        // tool succeeds on its sample arguments.
        if name != "damsel_analyze" {
            assert!(!tool_failed(&response), "{name} failed: {response:#}");
        }
    }

    let refined = session.call_tool(
        "damsel_refine",
        serde_json::json!({ "project": project.display().to_string() }),
    );
    assert_eq!(structured(&refined)["command"], "refine", "{refined:#}");
    assert_eq!(structured(&refined)["applied"], false, "dry-run by default");

    let callers = session.call_tool(
        "damsel_query",
        serde_json::json!({ "project": project.display().to_string(), "callers_of": "_helper" }),
    );
    assert_eq!(structured(&callers)["command"], "query", "{callers:#}");
    assert_eq!(structured(&callers)["callers"][0]["name"], "_exported_sum");
}

#[test]
fn xrefs_exact_address() {
    let dir = smoke_dir("xrefs-exact");
    let (_target, project) = analyze_fixture(&dir, "arm64-symbolized", "sample");
    let project = project.display().to_string();
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));

    // `_helper` is at 0x1000004a0 and has one caller.
    let exact = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "to": "0x1000004a0" }),
    );
    assert_eq!(rows(&exact, "xrefs").len(), 1, "{exact:#}");
    assert_eq!(rows(&exact, "xrefs")[0]["to"], "function:0x1000004a0");

    // 0x4a0 is a different address: it must not match as a text fragment.
    let fragment = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "to": "0x4a0" }),
    );
    assert_eq!(
        rows(&fragment, "xrefs").len(),
        0,
        "0x4a0 is not 0x1000004a0: {fragment:#}"
    );

    let from_fragment = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "from": "0x4d0" }),
    );
    assert_eq!(
        rows(&from_fragment, "xrefs").len(),
        0,
        "0x4d0 is not 0x1000004d0: {from_fragment:#}"
    );

    let from_exact = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "from": "0x1000004d0" }),
    );
    assert!(!rows(&from_exact, "xrefs").is_empty(), "{from_exact:#}");
    for row in rows(&from_exact, "xrefs") {
        assert_eq!(row["from"], "instruction:0x1000004d0");
    }

    // The same number in another spelling is the same address.
    let padded = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "to": "0x00000001000004A0" }),
    );
    assert_eq!(rows(&padded, "xrefs").len(), 1, "{padded:#}");

    // A filter that is not an address is a name. A fragment of a name
    // matches nothing; it is not an error and not a text match.
    let fragment = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "to": "puts" }),
    );
    assert!(
        !tool_failed(&fragment),
        "a name filter is not an error: {fragment:#}"
    );
    assert_eq!(rows(&fragment, "xrefs").len(), 0, "{fragment:#}");
}

#[test]
fn xrefs_exact_import_name() {
    let dir = smoke_dir("xrefs-import");
    let (_target, project) = analyze_fixture(&dir, "objc-sample", "objc");
    let project = project.display().to_string();
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));

    let all = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "limit": 1000, "max_bytes": 1_048_576 }),
    );
    let all = rows(&all, "xrefs").clone();
    let expected = |target: &str| -> Vec<Value> {
        all.iter()
            .filter(|row| row["to"] == target)
            .cloned()
            .collect()
    };
    let to_log = expected("import:_NSLog");
    let to_super = expected("import:_objc_msgSendSuper2");
    assert!(
        !to_log.is_empty() && !to_super.is_empty(),
        "fixture imports"
    );

    // An import has no address. Its name selects the references to it.
    let by_name = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "to": "_NSLog", "limit": 1000 }),
    );
    assert!(
        !tool_failed(&by_name),
        "an import name must select its references: {by_name:#}"
    );
    assert_eq!(rows(&by_name, "xrefs"), &to_log);
    assert_eq!(structured(&by_name)["count"], to_log.len());

    // The whole object id works too.
    let by_id = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "to": "import:_NSLog", "limit": 1000 }),
    );
    assert_eq!(rows(&by_id, "xrefs"), &to_log, "{by_id:#}");

    // The name must be whole: a prefix of another import matches nothing.
    let exact = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "to": "_objc_msgSendSuper2" }),
    );
    assert_eq!(rows(&exact, "xrefs"), &to_super, "{exact:#}");
    let prefix = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "to": "_objc_msgSendSuper" }),
    );
    assert_eq!(rows(&prefix, "xrefs").len(), 0, "{prefix:#}");

    // The source side takes an object id as well.
    let source = to_log[0]["from"].as_str().expect("from").to_string();
    let by_source = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "from": source, "to": "_NSLog" }),
    );
    assert!(!rows(&by_source, "xrefs").is_empty(), "{by_source:#}");
    for row in rows(&by_source, "xrefs") {
        assert_eq!(row["from"], source.as_str());
        assert_eq!(row["to"], "import:_NSLog");
    }

    // An empty filter is no filter.
    let unfiltered = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "to": "", "from": "", "limit": 1000 }),
    );
    assert!(!tool_failed(&unfiltered), "{unfiltered:#}");
    assert_eq!(structured(&unfiltered)["count"], all.len());
}

#[test]
fn schema_matches_handlers() {
    let dir = smoke_dir("schema");
    let (_target, project) = analyze_fixture(&dir, "arm64-symbolized", "sample");
    let project = project.display().to_string();
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));

    // Each handler honours these arguments.
    let limited = session.call_tool(
        "damsel_functions",
        serde_json::json!({ "project": project, "limit": 1 }),
    );
    assert_eq!(rows(&limited, "functions").len(), 1, "{limited:#}");
    let limited = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "limit": 2 }),
    );
    assert_eq!(rows(&limited, "xrefs").len(), 2, "{limited:#}");
    let calls = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "kind": "call" }),
    );
    assert!(!rows(&calls, "xrefs").is_empty(), "{calls:#}");
    for row in rows(&calls, "xrefs") {
        assert_eq!(row["kind"], "call");
    }
    let limited = session.call_tool(
        "damsel_search",
        serde_json::json!({ "project": project, "query": "e", "limit": 1 }),
    );
    assert_eq!(rows(&limited, "results").len(), 1, "{limited:#}");
    let sections = session.call_tool(
        "damsel_search",
        serde_json::json!({ "project": project, "query": "e", "kind": "section" }),
    );
    assert!(!rows(&sections, "results").is_empty(), "{sections:#}");
    for row in rows(&sections, "results") {
        assert_eq!(row["kind"], "section");
    }

    // So the schemas must declare them.
    let schemas = session.tool_schemas();
    for (tool, argument) in [
        ("damsel_functions", "limit"),
        ("damsel_xrefs", "limit"),
        ("damsel_xrefs", "kind"),
        ("damsel_search", "limit"),
        ("damsel_search", "kind"),
    ] {
        let (_, schema) = schemas
            .iter()
            .find(|(name, _)| name == tool)
            .unwrap_or_else(|| panic!("{tool} is not listed"));
        assert!(
            schema["properties"][argument].is_object(),
            "{tool} honours `{argument}` but its schema does not declare it: {schema:#}"
        );
    }
    for (tool, schema) in &schemas {
        for required in schema["required"].as_array().into_iter().flatten() {
            let required = required.as_str().expect("required name");
            assert!(
                schema["properties"][required].is_object(),
                "{tool} requires `{required}` but does not declare it"
            );
        }
    }
}

#[test]
fn missing_required_argument_is_rejected() {
    let dir = smoke_dir("required");
    let (target, project) = analyze_fixture(&dir, "arm64-symbolized", "sample");
    let out = dir.join("corpus.json");
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));

    // Without `library` nothing may be exported under an empty label.
    let unlabeled = session.call_tool(
        "damsel_corpus_export",
        serde_json::json!({
            "project": project.display().to_string(),
            "out": out.display().to_string(),
        }),
    );
    assert!(
        tool_failed(&unlabeled),
        "export without `library` must fail: {unlabeled:#}"
    );
    assert!(!out.exists(), "no corpus file without `library`");

    for (name, schema) in session.tool_schemas() {
        for required in schema["required"].as_array().into_iter().flatten() {
            let required = required.as_str().expect("required name");
            let mut arguments = sample_arguments(&name, &target, &project, &out);
            arguments
                .as_object_mut()
                .expect("arguments object")
                .remove(required);
            let response = session.call_tool(&name, arguments);
            assert!(
                tool_failed(&response),
                "{name} without `{required}`: {response:#}"
            );
            assert!(
                tool_text(&response).contains(&format!("missing required argument `{required}`")),
                "{name} without `{required}` must name the argument: {response:#}"
            );
        }
    }
    assert!(!out.exists(), "a rejected call writes nothing");

    // An empty string is not a value for a required argument.
    let empty = session.call_tool("damsel_functions", serde_json::json!({ "project": "" }));
    assert!(tool_failed(&empty), "{empty:#}");
    assert!(
        tool_text(&empty).contains("argument `project`"),
        "{empty:#}"
    );
}

#[test]
fn mistyped_argument_is_rejected() {
    let dir = smoke_dir("mistyped");
    let (_target, project) = analyze_fixture(&dir, "arm64-symbolized", "sample");
    let project = project.display().to_string();
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));

    // A declared argument of the wrong type must not be dropped silently.
    let text_limit = session.call_tool(
        "damsel_functions",
        serde_json::json!({ "project": project, "limit": "1" }),
    );
    assert!(
        tool_failed(&text_limit),
        "a string `limit` must be rejected, not ignored: {text_limit:#}"
    );
    assert!(tool_text(&text_limit).contains("`limit`"), "{text_limit:#}");

    let text_threshold = session.call_tool(
        "damsel_identify",
        serde_json::json!({ "project": project, "threshold": "0.9" }),
    );
    assert!(tool_failed(&text_threshold), "{text_threshold:#}");
    assert!(
        tool_text(&text_threshold).contains("`threshold`"),
        "{text_threshold:#}"
    );

    let negative = session.call_tool(
        "damsel_functions",
        serde_json::json!({ "project": project, "limit": -1 }),
    );
    assert!(tool_failed(&negative), "{negative:#}");

    // `null` means "not set" for an optional argument.
    let unset = session.call_tool(
        "damsel_functions",
        serde_json::json!({ "project": project, "limit": null, "name": null }),
    );
    assert!(!tool_failed(&unset), "{unset:#}");
}

#[test]
fn positional_cannot_be_flag() {
    let dir = smoke_dir("positional");
    std::fs::copy(
        repo_root().join("fixtures/bin/arm64-symbolized"),
        dir.join("-dash"),
    )
    .expect("copy fixture");
    let (_target, project) = analyze_fixture(&dir, "objc-sample", "objc");
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));

    // A path that looks like a flag is still a path.
    let flag_like = session.call_tool("damsel_recon", serde_json::json!({ "path": "--help" }));
    assert!(
        tool_failed(&flag_like),
        "`--help` is a path that does not exist, not a flag: {flag_like:#}"
    );
    assert!(
        !tool_text(&flag_like).contains("Usage:"),
        "the path was read as a flag: {flag_like:#}"
    );

    // A file whose name starts with a dash can be used.
    let dashed = session.call_tool("damsel_recon", serde_json::json!({ "path": "-dash" }));
    assert!(!tool_failed(&dashed), "{dashed:#}");
    assert_eq!(structured(&dashed)["command"], "recon");

    let flag_like = session.call_tool(
        "damsel_diff",
        serde_json::json!({ "left": "--help", "right": project.display().to_string() }),
    );
    assert!(tool_failed(&flag_like), "{flag_like:#}");
    assert!(!tool_text(&flag_like).contains("Usage:"), "{flag_like:#}");

    // Option values too: Objective-C method names start with a dash.
    let callers = session.call_tool(
        "damsel_query",
        serde_json::json!({
            "project": project.display().to_string(),
            "callers_of": "-[Speaker init]",
        }),
    );
    assert!(!tool_failed(&callers), "{callers:#}");
    assert_eq!(structured(&callers)["function"], "-[Speaker init]");
}

#[test]
fn parse_error_reply() {
    let dir = smoke_dir("parse-error");
    let mut session = McpSession::start(&dir);

    // A broken line, an empty line, then a valid request. The server
    // must answer the broken line with a parse error and stay silent
    // on the empty one.
    session.send_raw(
        b"{\"jsonrpc\": \"2.0\", \"id\": 1, \"method\":\n\n{\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"tools/list\"}\n",
    );
    let first = session.read_message().expect("a reply");
    assert_eq!(
        first["error"]["code"], -32700,
        "malformed JSON must get a parse-error reply: {first:#}"
    );
    assert_eq!(first["jsonrpc"], "2.0");
    assert!(first["id"].is_null(), "{first:#}");
    assert!(first.get("result").is_none(), "{first:#}");

    let second = session.read_message().expect("a reply");
    assert_eq!(second["id"], 99, "{second:#}");
    assert!(second["result"]["tools"].is_array(), "{second:#}");
}

#[test]
fn non_utf8_input_gets_error_reply() {
    let dir = smoke_dir("non-utf8");
    let mut session = McpSession::start(&dir);

    // Line 1 is not text at all. Line 2 is a request whose path argument
    // holds a byte that is not UTF-8. Line 3 is a valid request.
    let mut input: Vec<u8> = Vec::new();
    input.extend_from_slice(b"\xff\xfe\x00\x01\n");
    input.extend_from_slice(
        b"{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"damsel_recon\",\"arguments\":{\"path\":\"a\xffb\"}}}\n",
    );
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/list\"}\n");
    session.send_raw(&input);

    let first = session
        .read_message()
        .expect("the server must answer input that is not UTF-8, not exit");
    assert_eq!(first["error"]["code"], -32700, "{first:#}");
    assert!(first["id"].is_null(), "{first:#}");

    // The request is not run with altered bytes; its id is still answered.
    let second = session.read_message().expect("a reply");
    assert_eq!(second["error"]["code"], -32700, "{second:#}");
    assert_eq!(second["id"], 5, "{second:#}");

    let third = session.read_message().expect("the server keeps serving");
    assert_eq!(third["id"], 7, "{third:#}");
    assert!(third["result"]["tools"].is_array(), "{third:#}");
}

/// Every xref of the project (the fixture has fewer than the maximum
/// limit), read with a byte bound that cannot cut it.
fn all_xrefs(session: &mut McpSession, project: &str) -> usize {
    let all = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "limit": 1000, "max_bytes": 1_048_576 }),
    );
    let total = rows(&all, "xrefs").len();
    assert!(
        total > 100 && total < 1000,
        "the fixture must hold more xrefs than the default limit: {total}"
    );
    total
}

#[test]
fn list_tools_default_limit() {
    let dir = smoke_dir("default-limit");
    let (_target, project) = analyze_fixture(&dir, "adversarial/swift-rich-arm64", "swift-rich");
    let project = project.display().to_string();
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));
    let total = all_xrefs(&mut session, &project);

    // No `limit`: 100 rows, the total count, and the truncation flag.
    let default = session.call_tool("damsel_xrefs", serde_json::json!({ "project": project }));
    assert_eq!(
        rows(&default, "xrefs").len(),
        100,
        "default limit is 100 rows (project has {total})"
    );
    assert_eq!(structured(&default)["count"], total);
    assert_eq!(structured(&default)["truncated"], true);
    assert_eq!(structured(&default)["limit"], 100);

    // A limit above the maximum is lowered to 1000.
    let capped = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "limit": 5000, "max_bytes": 1_048_576 }),
    );
    assert_eq!(structured(&capped)["limit"], 1000);
    assert_eq!(rows(&capped, "xrefs").len(), total);
    assert_eq!(structured(&capped)["truncated"], false);

    // The other list tools report the same default and the same fields.
    let functions = session.call_tool(
        "damsel_functions",
        serde_json::json!({ "project": project }),
    );
    assert_eq!(
        structured(&functions)["limit"],
        100,
        "functions default limit"
    );
    assert_eq!(
        structured(&functions)["count"],
        rows(&functions, "functions").len()
    );
    assert_eq!(structured(&functions)["truncated"], false);

    let strings = session.call_tool("damsel_strings", serde_json::json!({ "project": project }));
    assert_eq!(structured(&strings)["limit"], 100, "strings default limit");
    let one_string = session.call_tool(
        "damsel_strings",
        serde_json::json!({ "project": project, "limit": 1 }),
    );
    assert_eq!(rows(&one_string, "strings").len(), 1);
    assert_eq!(
        structured(&one_string)["count"],
        structured(&strings)["count"]
    );
    assert_eq!(structured(&one_string)["truncated"], true, "{one_string:#}");

    let search = session.call_tool(
        "damsel_search",
        serde_json::json!({ "project": project, "query": "s", "limit": 5000 }),
    );
    assert_eq!(structured(&search)["limit"], 1000, "search maximum limit");
}

#[test]
fn xrefs_count_is_total_with_truncated_flag() {
    let dir = smoke_dir("xrefs-count");
    let (_target, project) = analyze_fixture(&dir, "adversarial/swift-rich-arm64", "swift-rich");
    let project = project.display().to_string();
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));
    let total = all_xrefs(&mut session, &project);

    let two = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "limit": 2 }),
    );
    assert_eq!(rows(&two, "xrefs").len(), 2);
    assert_eq!(
        structured(&two)["count"],
        total,
        "count is the number of matching xrefs, not of returned rows"
    );
    assert_eq!(structured(&two)["truncated"], true, "{two:#}");
}

#[test]
fn cache_reopens_after_refresh() {
    let dir = smoke_dir("cache-store");
    let (target, project) = analyze_fixture(&dir, "arm64-symbolized", "target");
    let project = project.display().to_string();
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));

    let before = session.call_tool(
        "damsel_functions",
        serde_json::json!({ "project": project, "name": "_helper" }),
    );
    assert_eq!(structured(&before)["count"], 1, "{before:#}");

    // Another process replaces the target and analyzes it again.
    std::fs::copy(repo_root().join("fixtures/bin/objc-sample"), &target).expect("replace target");
    Command::new(assert_cmd::cargo_bin!("damsel-cli"))
        .arg("analyze")
        .arg(&target)
        .arg("--refresh")
        .assert()
        .success();

    let after = session.call_tool(
        "damsel_functions",
        serde_json::json!({ "project": project, "name": "Speaker" }),
    );
    assert!(
        structured(&after)["count"].as_u64().unwrap_or(0) > 0,
        "the server must read the project that is on disk now: {after:#}"
    );
    let gone = session.call_tool(
        "damsel_functions",
        serde_json::json!({ "project": project, "name": "_helper" }),
    );
    assert_eq!(structured(&gone)["count"], 0, "{gone:#}");

    // Writes go to the new project too.
    let annotated = session.call_tool(
        "damsel_annotate",
        serde_json::json!({ "project": project, "function": "-[Speaker init]", "tag": "seen" }),
    );
    assert!(!tool_failed(&annotated), "{annotated:#}");
    let listed = Command::new(assert_cmd::cargo_bin!("damsel-cli"))
        .arg("annotate")
        .arg(&project)
        .arg("--list")
        .output()
        .expect("list annotations");
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains("seen"),
        "the annotation must reach the project on disk"
    );
}

#[test]
fn image_cache_reopens_after_refresh() {
    let dir = smoke_dir("cache-image");
    let (target, project) = analyze_fixture(&dir, "arm64-symbolized", "target");
    let project = project.display().to_string();
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));

    // By address, so only the image cache is used. `_main` of the first
    // binary is at 0x1000004b8.
    let before = session.call_tool(
        "damsel_decompile",
        serde_json::json!({ "project": project, "function": "0x1000004b8" }),
    );
    assert!(!tool_failed(&before), "{before:#}");

    std::fs::copy(repo_root().join("fixtures/bin/objc-sample"), &target).expect("replace target");
    Command::new(assert_cmd::cargo_bin!("damsel-cli"))
        .arg("analyze")
        .arg(&target)
        .arg("--refresh")
        .assert()
        .success();

    // `-[Speaker init]` of the second binary is at 0x100000ad4, an
    // address the first binary does not map.
    let after = session.call_tool(
        "damsel_decompile",
        serde_json::json!({ "project": project, "function": "0x100000ad4" }),
    );
    assert!(
        !tool_failed(&after),
        "the server must decompile the image that was analyzed last: {after:#}"
    );
    assert!(
        structured(&after)["pseudocode"]["lines"]
            .as_array()
            .is_some_and(|lines| !lines.is_empty()),
        "{after:#}"
    );
}

#[test]
fn max_bytes_truncates_rows() {
    let dir = smoke_dir("max-bytes");
    let (target, project) = analyze_fixture(&dir, "adversarial/swift-rich-arm64", "swift-rich");
    let project = project.display().to_string();
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));
    let total = all_xrefs(&mut session, &project);

    // Every listed tool declares the argument.
    for (name, schema) in session.tool_schemas() {
        assert!(
            schema["properties"]["max_bytes"].is_object(),
            "{name} does not declare `max_bytes`"
        );
    }

    // A list tool drops rows from the end until the result fits.
    let bounded = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "limit": 1000, "max_bytes": 4096 }),
    );
    assert!(!tool_failed(&bounded), "{bounded:#}");
    let text = tool_text(&bounded);
    assert!(
        text.len() <= 4096,
        "result is {} bytes, max_bytes is 4096",
        text.len()
    );
    let parsed: Value = serde_json::from_str(text).expect("a bounded result is still JSON");
    assert_eq!(&parsed, structured(&bounded));
    let kept = rows(&bounded, "xrefs").len();
    assert!(kept > 0 && kept < total, "kept {kept} of {total}");
    assert_eq!(structured(&bounded)["count"], total);
    assert_eq!(structured(&bounded)["truncated"], true);
    assert_eq!(structured(&bounded)["omitted_rows"]["/xrefs"], total - kept);

    // The default bound is 64 KiB. The pseudocode of `_main` is larger.
    let full = session.call_tool(
        "damsel_decompile",
        serde_json::json!({ "project": project, "function": "_main", "max_bytes": 1_048_576 }),
    );
    assert!(!tool_failed(&full), "{full:#}");
    assert!(
        tool_text(&full).len() > 65_536,
        "the fixture must exceed the default bound"
    );
    assert!(structured(&full).get("truncated").is_none());
    let all_lines = structured(&full)["pseudocode"]["lines"]
        .as_array()
        .expect("lines")
        .len();

    let default = session.call_tool(
        "damsel_decompile",
        serde_json::json!({ "project": project, "function": "_main" }),
    );
    assert!(!tool_failed(&default), "{default:#}");
    assert!(tool_text(&default).len() <= 65_536);
    assert_eq!(structured(&default)["truncated"], true);
    let kept_lines = structured(&default)["pseudocode"]["lines"]
        .as_array()
        .expect("lines")
        .len();
    assert!(kept_lines > 0 && kept_lines < all_lines);
    assert_eq!(
        structured(&default)["omitted_rows"]["/pseudocode/lines"],
        all_lines - kept_lines
    );
    // The kept rows are the first rows.
    assert_eq!(
        structured(&default)["pseudocode"]["lines"][kept_lines - 1],
        structured(&full)["pseudocode"]["lines"][kept_lines - 1]
    );

    // A tool that runs the CLI is bounded the same way.
    let recon = session.call_tool(
        "damsel_recon",
        serde_json::json!({ "path": target.display().to_string(), "max_bytes": 1024 }),
    );
    assert!(!tool_failed(&recon), "{recon:#}");
    assert!(
        tool_text(&recon).len() <= 1024,
        "{}",
        tool_text(&recon).len()
    );
    assert_eq!(structured(&recon)["command"], "recon");
    assert_eq!(structured(&recon)["truncated"], true);

    // A bound too small to hold any result is refused.
    let tiny = session.call_tool(
        "damsel_xrefs",
        serde_json::json!({ "project": project, "max_bytes": 10 }),
    );
    assert!(tool_failed(&tiny), "{tiny:#}");
    assert!(tool_text(&tiny).contains("`max_bytes`"), "{tiny:#}");
}

/// Read a whole listing page by page: each call starts where the page
/// before it ended.
fn walk_pages(session: &mut McpSession, tool: &str, key: &str, arguments: Value) -> Vec<Value> {
    let mut collected: Vec<Value> = Vec::new();
    for _ in 0..1000 {
        let mut page_arguments = arguments.clone();
        page_arguments["offset"] = serde_json::json!(collected.len());
        let page = session.call_tool(tool, page_arguments);
        assert!(!tool_failed(&page), "{tool}: {page:#}");
        assert_eq!(
            structured(&page)["offset"],
            collected.len(),
            "{tool} must report the offset it applied: {:#}",
            structured(&page)["offset"]
        );
        let page_rows = rows(&page, key);
        collected.extend(page_rows.iter().cloned());
        if structured(&page)["truncated"] == false {
            assert_eq!(structured(&page)["count"], collected.len(), "{tool}");
            return collected;
        }
        assert!(!page_rows.is_empty(), "{tool}: a cut page must hold rows");
    }
    panic!("{tool}: the listing did not end");
}

#[test]
fn offset_pages_cover_every_row_once() {
    let dir = smoke_dir("offset");
    let (_target, project) = analyze_fixture(&dir, "adversarial/swift-rich-arm64", "swift-rich");
    let project = project.display().to_string();
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));

    for (tool, key, filter) in [
        ("damsel_xrefs", "xrefs", serde_json::json!({})),
        (
            "damsel_xrefs",
            "xrefs",
            serde_json::json!({ "kind": "call" }),
        ),
        ("damsel_functions", "functions", serde_json::json!({})),
        ("damsel_strings", "strings", serde_json::json!({})),
        (
            "damsel_search",
            "results",
            serde_json::json!({ "query": "s" }),
        ),
    ] {
        let mut arguments = filter.clone();
        arguments["project"] = serde_json::json!(project);

        // The whole listing in one call (every fixture listing is under
        // the maximum limit).
        let mut whole_arguments = arguments.clone();
        whole_arguments["limit"] = serde_json::json!(1000);
        whole_arguments["max_bytes"] = serde_json::json!(1_048_576);
        let whole = session.call_tool(tool, whole_arguments);
        assert_eq!(structured(&whole)["truncated"], false, "{tool}");
        let whole = rows(&whole, key).clone();
        assert!(whole.len() > 1, "{tool}: the fixture must hold rows");

        // Two pages: the first holds half of the rows.
        let half = whole.len().div_ceil(2);
        let mut first_arguments = arguments.clone();
        first_arguments["limit"] = serde_json::json!(half);
        let first = session.call_tool(tool, first_arguments.clone());
        assert_eq!(structured(&first)["truncated"], true, "{tool}");
        let mut second_arguments = first_arguments;
        second_arguments["offset"] = serde_json::json!(half);
        let second = session.call_tool(tool, second_arguments);
        assert_eq!(
            structured(&second)["offset"],
            half,
            "{tool} must apply and report `offset`: {second:#}"
        );
        assert_eq!(structured(&second)["truncated"], false, "{tool}");
        assert_eq!(structured(&second)["count"], whole.len(), "{tool}");
        let mut two_pages = rows(&first, key).clone();
        two_pages.extend(rows(&second, key).iter().cloned());
        assert_eq!(two_pages, whole, "{tool}: two pages hold every row once");

        // Many pages, cut by the row limit and by the byte bound.
        let mut small_arguments = arguments.clone();
        small_arguments["limit"] = serde_json::json!(7);
        assert_eq!(walk_pages(&mut session, tool, key, small_arguments), whole);
        let mut bounded_arguments = arguments.clone();
        bounded_arguments["limit"] = serde_json::json!(1000);
        bounded_arguments["max_bytes"] = serde_json::json!(2048);
        assert_eq!(
            walk_pages(&mut session, tool, key, bounded_arguments),
            whole,
            "{tool}: pages cut by `max_bytes`"
        );

        // Past the end: no rows, and nothing more to read.
        let mut past_arguments = arguments.clone();
        past_arguments["offset"] = serde_json::json!(whole.len() + 5);
        let past = session.call_tool(tool, past_arguments);
        assert_eq!(rows(&past, key).len(), 0, "{tool}");
        assert_eq!(structured(&past)["truncated"], false, "{tool}");
        assert_eq!(structured(&past)["count"], whole.len(), "{tool}");
    }

    for (name, schema) in session.tool_schemas() {
        if schema["properties"]["limit"].is_object() {
            assert!(
                schema["properties"]["offset"].is_object(),
                "{name} has a row limit but does not declare `offset`"
            );
        }
    }
    let negative = session.call_tool(
        "damsel_functions",
        serde_json::json!({ "project": project, "offset": -1 }),
    );
    assert!(tool_failed(&negative), "{negative:#}");
    assert!(tool_text(&negative).contains("`offset`"), "{negative:#}");
}

#[test]
fn undo_over_byte_bound_still_succeeds() {
    let dir = smoke_dir("undo-bound");
    let (_target, project) = analyze_fixture(&dir, "arm64-symbolized", "sample");
    let project = project.display().to_string();
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));

    // Two comments on two functions. The newer one is longer than the
    // smallest byte bound.
    let long_comment = "long note ".repeat(120);
    for (function, comment) in [("_helper", "short note"), ("_main", long_comment.as_str())] {
        let added = session.call_tool(
            "damsel_annotate",
            serde_json::json!({ "project": project, "function": function, "comment": comment }),
        );
        assert!(!tool_failed(&added), "{added:#}");
    }

    // The undo is applied, so the reply must say so, whatever the bound.
    let undone = session.call_tool(
        "damsel_annotate_undo",
        serde_json::json!({ "project": project, "max_bytes": 1024 }),
    );
    assert!(
        !tool_failed(&undone),
        "an applied undo must not be reported as an error: {undone:#}"
    );
    assert!(tool_text(&undone).len() <= 1024);
    assert_eq!(structured(&undone)["action"], "undo");
    assert_eq!(structured(&undone)["truncated"], true);
    // The reply still says which annotation was removed.
    assert_eq!(
        structured(&undone)["annotation"]["object"],
        "function:0x1000004b8"
    );
    assert_eq!(structured(&undone)["annotation"]["kind"], "comment");
    let kept = structured(&undone)["annotation"]["value"]
        .as_str()
        .expect("value");
    assert!(!kept.is_empty() && long_comment.starts_with(kept), "{kept}");
    assert_eq!(
        structured(&undone)["omitted_bytes"]["/annotation/value"],
        long_comment.len() - kept.len()
    );

    // Exactly one annotation is gone.
    let listed = Command::new(assert_cmd::cargo_bin!("damsel-cli"))
        .arg("annotate")
        .arg(&project)
        .arg("--list")
        .output()
        .expect("list annotations");
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    assert!(listed.contains("short note"), "{listed}");
    assert!(!listed.contains("long note"), "{listed}");

    // A long value in the reply of the write itself is not an error
    // either, and the write is reported.
    let added = session.call_tool(
        "damsel_annotate",
        serde_json::json!({
            "project": project,
            "function": "_main",
            "comment": long_comment,
            "max_bytes": 1024,
        }),
    );
    assert!(!tool_failed(&added), "{added:#}");
    assert!(tool_text(&added).len() <= 1024);
    assert_eq!(structured(&added)["action"], "added");
    assert_eq!(structured(&added)["truncated"], true);
}

#[test]
fn analyze_over_byte_bound_still_succeeds() {
    // The analyze summary holds no list. JSON writes each control
    // character of the file name as six bytes, so the summary is larger
    // than the smallest byte bound while the path stays short.
    let dir = smoke_dir("analyze-bound");
    let name = "\u{1}".repeat(150);
    let target = dir.join(&name);
    std::fs::copy(repo_root().join("fixtures/bin/arm64-symbolized"), &target)
        .expect("copy fixture");
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));

    let analyzed = session.call_tool(
        "damsel_analyze",
        serde_json::json!({ "path": target.display().to_string(), "max_bytes": 1024 }),
    );
    assert!(
        dir.join(format!("{name}.damsel"))
            .join("project.db")
            .is_file(),
        "the project must exist for this test to mean anything: {analyzed:#}"
    );
    assert!(
        !tool_failed(&analyzed),
        "a project was created, so the reply must not be an error: {analyzed:#}"
    );
    assert!(tool_text(&analyzed).len() <= 1024);
    assert_eq!(structured(&analyzed)["command"], "analyze");
    assert_eq!(structured(&analyzed)["truncated"], true);
    assert!(structured(&analyzed)["facts"].as_u64().unwrap_or(0) > 0);
}

/// What `damsel query --format json <project> <args>` prints, parsed.
fn cli_query(project: &Path, args: &[&str]) -> Value {
    let output = std::process::Command::new(assert_cmd::cargo_bin!("damsel-cli"))
        .args(["query", "--format", "json"])
        .args(args)
        .arg("--")
        .arg(project)
        .output()
        .expect("run query");
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("query JSON")
}

#[test]
fn damsel_query_lists_callees_depth_and_node_bound_with_the_cli_bounds() {
    let dir = smoke_dir("query-callees");
    let (_target, project) = analyze_fixture(&dir, "elf-x86_64-sample", "chain");
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));

    // The schema names the three fields and the bounds of the CLI.
    let schemas = session.tool_schemas();
    let (_, schema) = schemas
        .iter()
        .find(|(name, _)| name == "damsel_query")
        .expect("damsel_query");
    let properties = &schema["properties"];
    assert_eq!(properties["callees_of"]["type"], "string", "{schema:#}");
    assert_eq!(properties["depth"]["type"], "integer", "{schema:#}");
    assert_eq!(properties["depth"]["minimum"], 1, "{schema:#}");
    assert_eq!(properties["depth"]["maximum"], 32, "{schema:#}");
    assert_eq!(properties["max_nodes"]["type"], "integer", "{schema:#}");
    assert_eq!(properties["max_nodes"]["minimum"], 1, "{schema:#}");
    assert_eq!(properties["max_nodes"]["maximum"], 1_000_000, "{schema:#}");
    for field in ["callees_of", "depth", "max_nodes"] {
        assert!(
            properties[field]["description"]
                .as_str()
                .is_some_and(|text| !text.is_empty()),
            "{field} is described: {schema:#}"
        );
    }

    // A call with each returns the answer of the CLI.
    let path = project.display().to_string();
    let cases: Vec<(Value, Vec<&str>)> = vec![
        (
            serde_json::json!({ "project": path, "callees_of": "sample_main" }),
            vec!["--callees-of", "sample_main"],
        ),
        (
            serde_json::json!({ "project": path, "callees_of": "_start", "depth": 3 }),
            vec!["--callees-of", "_start", "--depth", "3"],
        ),
        (
            serde_json::json!({ "project": path, "callers_of": "add_bias", "depth": 3 }),
            vec!["--callers-of", "add_bias", "--depth", "3"],
        ),
        (
            serde_json::json!({
                "project": path, "callees_of": "_start", "depth": 3, "max_nodes": 2
            }),
            vec!["--callees-of", "_start", "--depth", "3", "--max-nodes", "2"],
        ),
    ];
    for (arguments, args) in cases {
        let response = session.call_tool("damsel_query", arguments.clone());
        assert!(!tool_failed(&response), "{arguments}: {response:#}");
        assert_eq!(
            structured(&response),
            &cli_query(&project, &args),
            "{arguments}"
        );
    }
    let cut = session.call_tool(
        "damsel_query",
        serde_json::json!({ "project": path, "callees_of": "_start", "depth": 3, "max_nodes": 2 }),
    );
    assert_eq!(structured(&cut)["truncated"], true, "{cut:#}");

    // The bounds of the CLI are the bounds of the tool.
    for arguments in [
        serde_json::json!({ "project": path, "callees_of": "_start", "depth": 0 }),
        serde_json::json!({ "project": path, "callees_of": "_start", "depth": 33 }),
        serde_json::json!({ "project": path, "callees_of": "_start", "max_nodes": 0 }),
        serde_json::json!({ "project": path, "callees_of": "_start", "max_nodes": 1_000_001 }),
        serde_json::json!({ "project": path, "callees_of": "_start", "depth": "2" }),
        serde_json::json!({ "project": path, "callees_of": "_start", "callers_of": "_start" }),
        serde_json::json!({ "project": path, "from": "_start", "depth": 2 }),
    ] {
        let response = session.call_tool("damsel_query", arguments.clone());
        assert!(tool_failed(&response), "{arguments}: {response:#}");
    }
}

/// An analyzed static x86_64 ELF of `functions` functions `f0`, `f1`, ...
/// where each calls `calls` others, built with the C compiler. `None` where
/// there is no compiler or the host is not x86_64. Returns the project
/// directory.
fn build_call_graph(dir: &Path, functions: usize, calls: usize) -> Option<PathBuf> {
    if !cfg!(target_arch = "x86_64") {
        return None;
    }
    let mut source = String::from(".text\n");
    for at in 0..functions {
        source.push_str(&format!(".globl f{at}\n.type f{at},@function\nf{at}:\n"));
        for call in 0..calls {
            let to = (at * (2 * call + 3) + call * 7919 + 1) % functions;
            source.push_str(&format!("\tcall f{to}\n"));
        }
        source.push_str(&format!("\tret\n.size f{at}, .-f{at}\n"));
    }
    source.push_str(".globl _start\n.type _start,@function\n_start:\n\tcall f0\n\tret\n");
    source.push_str(".size _start, .-_start\n");
    build_from_source(dir, &source)
}

/// Assemble and link `source` as a static x86_64 ELF and analyze it.
fn build_from_source(dir: &Path, source: &str) -> Option<PathBuf> {
    let asm = dir.join("graph.s");
    std::fs::write(&asm, source).expect("write source");
    let target = dir.join("graph");
    let built = std::process::Command::new("cc")
        .args([
            "-nostdlib",
            "-static",
            "-no-pie",
            "-Wl,-Ttext=0x401000",
            "-o",
        ])
        .arg(&target)
        .arg(&asm)
        .status()
        .is_ok_and(|status| status.success());
    if !built {
        return None;
    }
    Command::new(assert_cmd::cargo_bin!("damsel-cli"))
        .env_remove("DAMSEL_ACTOR")
        .arg("analyze")
        .arg(&target)
        .assert()
        .success();
    Some(dir.join("graph.damsel"))
}

/// An analyzed ELF where `callers` functions `c0`, `c1`, ... each call `f0`.
fn build_fan_in(dir: &Path, callers: usize) -> Option<PathBuf> {
    if !cfg!(target_arch = "x86_64") {
        return None;
    }
    let mut source = String::from(".text\n");
    source.push_str(".globl f0\n.type f0,@function\nf0:\n\tret\n.size f0, .-f0\n");
    for at in 0..callers {
        source.push_str(&format!(".globl c{at}\n.type c{at},@function\nc{at}:\n"));
        source.push_str(&format!("\tcall f0\n\tret\n.size c{at}, .-c{at}\n"));
    }
    source.push_str(".globl _start\n.type _start,@function\n_start:\n\tcall f0\n\tret\n");
    source.push_str(".size _start, .-_start\n");
    build_from_source(dir, &source)
}

/// A flat list of callers at depth 1 keeps the exact count of the rows
/// that did not fit: the walk is not cut before the answer is.
#[test]
fn damsel_query_callers_of_counts_every_caller_at_depth_one() {
    let dir = smoke_dir("query-fan-in");
    let Some(project) = build_fan_in(&dir, 5_999) else {
        eprintln!("skipped: needs an x86_64 host with a C compiler");
        return;
    };
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));
    let response = session.call_tool(
        "damsel_query",
        serde_json::json!({ "project": project.display().to_string(), "callers_of": "f0" }),
    );
    assert!(!tool_failed(&response), "{response:#}");
    let document = structured(&response);
    assert_eq!(document["truncated"], true);
    let shown = document["callers"].as_array().expect("callers").len() as u64;
    let omitted = document["omitted_rows"]["/callers"].as_u64().expect("omitted");
    // 5,999 callers plus _start.
    assert_eq!(shown + omitted, 6_000, "{} shown, {omitted} omitted", shown);
}

/// The fields of the path query that the CLI rejects are rejected here too,
/// and a null caller or callee field is an absent one.
#[test]
fn damsel_query_path_call_takes_no_node_bound_and_null_means_absent() {
    let dir = smoke_dir("query-path-fields");
    let Some(project) = build_call_graph(&dir, 20, 2) else {
        eprintln!("skipped: needs an x86_64 host with a C compiler");
        return;
    };
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));
    let path = project.display().to_string();
    let response = session.call_tool(
        "damsel_query",
        serde_json::json!({ "project": path, "from": "f0", "to": "f1", "max_nodes": 5 }),
    );
    assert!(tool_failed(&response), "{response:#}");
    for field in ["callers_of", "callees_of"] {
        let response = session.call_tool(
            "damsel_query",
            serde_json::json!({ "project": path, "from": "f0", "to": "f1", field: null }),
        );
        assert!(!tool_failed(&response), "{field}: {response:#}");
    }
}

/// The functions of a `tree` value, the root included.
fn tree_nodes(tree: &Value) -> usize {
    1 + tree["children"]
        .as_array()
        .map_or(0, |children| children.iter().map(tree_nodes).sum())
}

/// A tree over `max_bytes` keeps the nodes that fit, from the root down,
/// and says it was cut; it is not replaced by a bare root.
#[test]
fn damsel_query_tree_over_max_bytes_keeps_the_nodes_that_fit() {
    let dir = smoke_dir("query-tree-bound");
    let Some(project) = build_call_graph(&dir, 3_000, 8) else {
        eprintln!("skipped: needs an x86_64 host with a C compiler");
        return;
    };
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));
    let path = project.display().to_string();
    for (depth, max_bytes) in [(4, 4096), (6, 16384), (3, 2048)] {
        let response = session.call_tool(
            "damsel_query",
            serde_json::json!({
                "project": path, "callees_of": "f0", "depth": depth,
                "max_nodes": 100000, "max_bytes": max_bytes
            }),
        );
        assert!(!tool_failed(&response), "{response:#}");
        let text = tool_text(&response);
        assert!(
            text.len() <= max_bytes,
            "{} bytes > {max_bytes}",
            text.len()
        );
        let document = structured(&response);
        assert_eq!(document["truncated"], true, "{text}");
        // More than the root and its direct callees: a tree of depth.
        let nodes = tree_nodes(&document["tree"]);
        assert!(
            nodes > 10,
            "depth {depth}, max_bytes {max_bytes}: {nodes} nodes in {text}"
        );
        // The kept and the omitted nodes are the nodes the CLI walks for
        // the same bound.
        let bound = max_bytes / 24 + 1;
        let walked = Command::new(assert_cmd::cargo_bin!("damsel-cli"))
            .env_remove("DAMSEL_ACTOR")
            .args(["query", "--format", "json", "--callees-of", "f0"])
            .arg(format!("--depth={depth}"))
            .arg(format!("--max-nodes={bound}"))
            .arg(&path)
            .output()
            .expect("run the CLI");
        assert!(walked.status.success(), "{walked:?}");
        let walked: Value = serde_json::from_slice(&walked.stdout).expect("CLI JSON");
        let omitted = document["omitted_rows"]["/tree"].as_u64().expect("omitted");
        assert_eq!(
            nodes as u64 + omitted,
            tree_nodes(&walked["tree"]) as u64,
            "depth {depth}, max_bytes {max_bytes}: {text}"
        );
        let deepest = text.matches("\"depth\":").count();
        assert!(deepest > 1, "{text}");
        // The text and structuredContent are one document.
        assert_eq!(&serde_json::from_str::<Value>(text).unwrap(), document);
    }
}

/// The peak resident memory of a live process, in kilobytes.
#[cfg(target_os = "linux")]
fn peak_resident_kb(pid: u32) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).expect("status");
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|rest| rest.trim().trim_end_matches("kB").trim().parse().ok())
        .expect("VmHWM")
}

/// The server does not hold the whole answer of a request for a million
/// nodes: its peak memory stays small while the bound still applies.
#[cfg(target_os = "linux")]
#[test]
fn damsel_query_big_node_request_keeps_the_server_small() {
    let dir = smoke_dir("query-server-memory");
    let Some(project) = build_call_graph(&dir, 20_000, 8) else {
        eprintln!("skipped: needs an x86_64 host with a C compiler");
        return;
    };
    let mut session = McpSession::start(&dir);
    session.request("initialize", serde_json::json!({}));
    let before = peak_resident_kb(session.child.id());
    let response = session.call_tool(
        "damsel_query",
        serde_json::json!({
            "project": project.display().to_string(), "callees_of": "f0",
            "depth": 7, "max_nodes": 1_000_000
        }),
    );
    assert!(!tool_failed(&response), "{}", &tool_text(&response)[..200]);
    assert_eq!(structured(&response)["truncated"], true);
    assert!(tool_text(&response).len() <= 65536);
    let after = peak_resident_kb(session.child.id());
    assert!(
        after < before + 40_000,
        "server peak went from {before} kB to {after} kB"
    );
}
