use reqwest::blocking::{Client, Response, multipart};
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn fixture(name: &str) -> PathBuf {
    repo_root().join("fixtures/bin").join(name)
}

struct UiServer {
    child: Child,
    base_url: String,
    token: String,
}

impl Drop for UiServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl UiServer {
    fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
            .args(["ui", "--no-open", "--port", "0"])
            // Annotation writes are attributed to this variable's value.
            .env_remove("DAMSEL_ACTOR")
            // A held index stands for a stuck build: give up on it quickly.
            .env("DAMSEL_NAV_WAIT_MS", "250")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ui server");
        let stdout = child.stdout.take().expect("stdout pipe");
        let mut stdout = BufReader::new(stdout);
        let mut line = String::new();
        stdout.read_line(&mut line).expect("read ui server line");
        // The printed URL carries the session token: `http://host:port/#token=...`.
        let printed = line.split_whitespace().last().expect("ui server url");
        let (base_url, token) = printed.split_once("/#token=").expect("token in ui url");
        let client = http_client();
        wait_until_ready(&client, base_url);
        Self {
            child,
            base_url: base_url.to_string(),
            token: token.to_string(),
        }
    }

    /// A client that sends the session token like the real UI clients.
    fn client(&self) -> Client {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "x-damsel-token",
            reqwest::header::HeaderValue::from_str(&self.token).expect("token header"),
        );
        Client::builder()
            .timeout(Duration::from_secs(5))
            .default_headers(headers)
            .build()
            .expect("http client")
    }
}

fn http_client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .expect("http client")
}

fn wait_until_ready(client: &Client, base_url: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(response) = client.get(base_url).send()
            && response.status().is_success()
        {
            break;
        }
        assert!(Instant::now() < deadline, "ui server did not become ready");
        thread::sleep(Duration::from_millis(50));
    }
}

fn upload_fixture(client: &Client, server: &UiServer, name: &str) -> Value {
    let path = fixture(name);
    let file_name = path.file_name().expect("fixture file").to_string_lossy();
    let form = multipart::Form::new().part(
        "file",
        multipart::Part::bytes(std::fs::read(&path).expect("read fixture"))
            .file_name(file_name.into_owned()),
    );
    let response = client
        .post(format!("{}/api/images", server.base_url))
        .multipart(form)
        .send()
        .expect("upload image");
    assert!(
        response.status().is_success(),
        "upload failed: {response:?}"
    );
    response.json().expect("upload json")
}

/// A 64-bit value of a GUI route: an exact `"0x..."` string.
fn wire_u64(value: &Value) -> u64 {
    let text = value
        .as_str()
        .unwrap_or_else(|| panic!("expected a hex string, got {value}"));
    let digits = text
        .strip_prefix("0x")
        .unwrap_or_else(|| panic!("expected a 0x prefix, got {text}"));
    u64::from_str_radix(digits, 16).unwrap_or_else(|_| panic!("not hex: {text}"))
}

fn parse_json(response: Response) -> Value {
    response.json().expect("json body")
}

#[test]
fn ui_upload_returns_metadata_and_default_section() {
    let server = UiServer::spawn();
    let client = server.client();

    let payload = upload_fixture(&client, &server, "semantic-switch");

    assert_eq!(payload["fileName"], "semantic-switch");
    assert_eq!(payload["architecture"], "arm64");
    assert_eq!(payload["defaultSection"], "__TEXT:__text");
    assert!(payload["imageId"].as_str().is_some());
    // 64-bit values travel as exact strings on the GUI routes.
    assert!(
        payload["entryPoint"]
            .as_str()
            .is_some_and(|entry| entry.starts_with("0x"))
    );
    assert!(
        payload["sections"]
            .as_array()
            .is_some_and(|sections| !sections.is_empty())
    );
}

#[test]
fn ui_disasm_supports_section_symbol_and_address_targets() {
    let server = UiServer::spawn();
    let client = server.client();
    let upload = upload_fixture(&client, &server, "semantic-switch");
    let image_id = upload["imageId"].as_str().expect("image id");

    let section_response = client
        .post(format!("{}/api/images/{image_id}/disasm", server.base_url))
        .json(&serde_json::json!({
            "target": { "kind": "section", "value": upload["defaultSection"] },
            "window": { "limit": 8 },
            "options": { "includeAnnotations": true, "includeValueFlow": true, "includeAnalysis": true },
        }))
        .send()
        .expect("section request");
    assert!(section_response.status().is_success());
    let section_json = parse_json(section_response);
    let first_address = wire_u64(&section_json["instructions"][0]["address"]);
    assert!(
        section_json["analysis"]["summary"]["basic_block_count"]
            .as_u64()
            .is_some_and(|count| count > 0)
    );
    assert!(
        section_json["analysis"]["overview"]["data_targets"]
            .as_array()
            .is_some()
    );

    let symbol_response = client
        .post(format!("{}/api/images/{image_id}/disasm", server.base_url))
        .json(&serde_json::json!({
            "target": { "kind": "symbol", "value": "_main" },
            "window": { "limit": 8 },
            "options": { "includeAnnotations": true, "includeValueFlow": false },
        }))
        .send()
        .expect("symbol request");
    assert!(symbol_response.status().is_success());
    let symbol_json = parse_json(symbol_response);
    assert_eq!(symbol_json["target"], "_main");
    assert!(
        symbol_json["instructions"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    );

    let address_response = client
        .post(format!("{}/api/images/{image_id}/disasm", server.base_url))
        .json(&serde_json::json!({
            "target": { "kind": "address", "value": format!("0x{first_address:x}") },
            "window": { "limit": 8 },
            "options": { "includeAnnotations": true, "includeValueFlow": false },
        }))
        .send()
        .expect("address request");
    assert!(address_response.status().is_success());
    let address_json = parse_json(address_response);
    assert_eq!(wire_u64(&address_json["start_address"]), first_address);
    assert_eq!(
        wire_u64(&address_json["instructions"][0]["address"]),
        first_address
    );

    let bounded_to = first_address + 0x10;
    let bounded_response = client
        .post(format!("{}/api/images/{image_id}/disasm", server.base_url))
        .json(&serde_json::json!({
            "target": { "kind": "section", "value": upload["defaultSection"] },
            "window": {
                "from": format!("0X{first_address:x}"),
                "to": format!("0x{bounded_to:x}")
            },
            "options": { "includeAnnotations": true, "includeValueFlow": false },
        }))
        .send()
        .expect("string window request");
    assert!(bounded_response.status().is_success());
    let bounded_json = parse_json(bounded_response);
    assert_eq!(wire_u64(&bounded_json["start_address"]), first_address);
    assert_eq!(wire_u64(&bounded_json["window_end"]), bounded_to);
}

#[test]
fn ui_disasm_returns_typed_errors_for_invalid_windows_and_missing_targets() {
    let server = UiServer::spawn();
    let client = server.client();
    let upload = upload_fixture(&client, &server, "semantic-switch");
    let image_id = upload["imageId"].as_str().expect("image id");

    let invalid_window = client
        .post(format!("{}/api/images/{image_id}/disasm", server.base_url))
        .json(&serde_json::json!({
            "target": { "kind": "section", "value": upload["defaultSection"] },
            "window": { "bytes": 32, "limit": 8 },
            "options": { "includeAnnotations": true, "includeValueFlow": false },
        }))
        .send()
        .expect("invalid window request");
    assert_eq!(invalid_window.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(parse_json(invalid_window)["code"], "invalid_args");

    let unknown_symbol = client
        .post(format!("{}/api/images/{image_id}/disasm", server.base_url))
        .json(&serde_json::json!({
            "target": { "kind": "symbol", "value": "_missing_symbol" },
            "window": { "limit": 8 },
            "options": { "includeAnnotations": true, "includeValueFlow": false },
        }))
        .send()
        .expect("unknown symbol request");
    assert_eq!(unknown_symbol.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(parse_json(unknown_symbol)["code"], "symbol_not_found");

    let unknown_section = client
        .post(format!("{}/api/images/{image_id}/disasm", server.base_url))
        .json(&serde_json::json!({
            "target": { "kind": "section", "value": "__TEXT:__missing" },
            "window": { "limit": 8 },
            "options": { "includeAnnotations": true, "includeValueFlow": false },
        }))
        .send()
        .expect("unknown section request");
    assert_eq!(unknown_section.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(parse_json(unknown_section)["code"], "section_not_found");

    let unmapped_address = client
        .post(format!("{}/api/images/{image_id}/disasm", server.base_url))
        .json(&serde_json::json!({
            "target": { "kind": "address", "value": "0x1" },
            "window": { "limit": 8 },
            "options": { "includeAnnotations": true, "includeValueFlow": false },
        }))
        .send()
        .expect("unmapped address request");
    assert_eq!(unmapped_address.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(parse_json(unmapped_address)["code"], "address_not_mapped");
}

#[test]
fn ui_shell_smoke_test_serves_html_assets_and_api() {
    let server = UiServer::spawn();
    let client = server.client();

    let html = client
        .get(&server.base_url)
        .send()
        .expect("fetch html")
        .text()
        .expect("html body");
    assert!(html.contains("data-page=\"damsel-workbench\""));
    assert!(html.contains("data-theme=\"dark\""));
    assert!(html.contains("data-component=\"floating-dock\""));
    assert!(html.contains("data-component=\"floating-load\""));
    assert!(html.contains("Drop Mach-O or ELF, or choose file"));
    assert!(html.contains("id=\"from-input\" type=\"text\""));
    assert!(html.contains("id=\"to-input\" type=\"text\""));
    assert!(html.contains("0x100000460 or decimal"));

    let js = client
        .get(format!("{}/app.js", server.base_url))
        .send()
        .expect("fetch js")
        .text()
        .expect("js body");
    assert!(js.contains("syncWorkbenchState"));
    assert!(js.contains("includeAnalysis"));
    assert!(js.contains("parseOptionalInteger"));
    assert!(js.contains("decimal or hex integer"));
    assert!(js.contains("unsigned 64-bit integer"));
    assert!(js.contains("BigInt"));
    assert!(js.contains("requestIntegerValue"));
    assert!(js.contains("structuredOperandEntries"));
    assert!(js.contains("renderBlockLinks"));
    assert!(js.contains("renderBlockLink(edge.from_block"));
    assert!(js.contains("renderAnalysisEdges(analysis.edges || [], blockById)"));
    assert!(js.contains("renderExternalSuccessors"));
    assert!(js.contains("external-successor-list"));
    assert!(js.contains("block-jump"));
    assert!(!js.contains("Number(jumpButton.dataset.target)"));
    assert!(!js.contains("Number(button.dataset.jumpTarget)"));
    assert!(js.contains("renderResultAnalysisMeta"));
    assert!(js.contains("renderAnalysisEdges"));
    assert!(js.contains("renderAnalysisTargetUses"));
    assert!(js.contains("renderAnalysisIndirectControls"));
    assert!(js.contains("renderAnalysisJumpTables"));
    assert!(js.contains("renderAnalysisRecoveredValues"));
    assert!(js.contains("renderAnalysisObjcReferences"));
    assert!(js.contains("resolved_address"));
    assert!(js.contains("import_dylib"));
    assert!(js.contains("import_symbol"));
    assert!(js.contains("renderAnalysisOverview"));
    assert!(js.contains("renderOverviewCacheLinks"));
    assert!(js.contains("renderOverviewIndirectControls"));
    assert!(js.contains("renderOverviewJumpTables"));
    assert!(js.contains("first_instruction_address"));
    assert!(js.contains("resolved_target"));
    assert!(js.contains("entry.source"));
    assert!(js.contains("Jump Table"));
    assert!(js.contains("to_block"));
    assert!(js.contains("Intra-window Edges"));
    assert!(js.contains("Direct Calls"));
    assert!(js.contains("Branch Targets"));
    assert!(js.contains("data refs"));
    assert!(js.contains("Data Refs"));
    assert!(js.contains("Data References"));
    assert!(js.contains("Indirect Controls"));
    assert!(js.contains("Jump Tables"));
    assert!(js.contains("Unresolved Indirect"));
    assert!(js.contains("Overview"));
    assert!(js.contains("ObjC Selectors"));
    assert!(js.contains("ObjC Sends"));
    assert!(js.contains("Basic Blocks"));
    assert!(js.contains(">n/a<"));

    let css = client
        .get(format!("{}/styles.css", server.base_url))
        .send()
        .expect("fetch css")
        .text()
        .expect("css body");
    assert!(css.contains(".block-link-list"));
    assert!(css.contains(".block-jump"));
    assert!(css.contains(".external-successor-list"));
    assert!(css.contains(".external-successor"));

    let upload = upload_fixture(&client, &server, "semantic-switch");
    let image_id = upload["imageId"].as_str().expect("image id");
    let disasm = client
        .post(format!("{}/api/images/{image_id}/disasm", server.base_url))
        .json(&serde_json::json!({
            "target": { "kind": "section", "value": upload["defaultSection"] },
            "window": { "limit": 12 },
            "options": { "includeAnnotations": true, "includeValueFlow": true, "includeAnalysis": true },
        }))
        .send()
        .expect("smoke disasm request");
    assert!(disasm.status().is_success());
    let disasm_json = parse_json(disasm);
    assert!(
        disasm_json["instructions"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    );
    assert!(
        disasm_json["instructions"][0]["structured_operands"]
            .as_array()
            .is_some_and(|operands| !operands.is_empty())
    );
    assert!(
        disasm_json["instructions"][0]["structured_operands"]
            .as_array()
            .expect("structured operands")
            .iter()
            .all(|operand| operand["type"].is_string() && operand["display"].is_string())
    );
    assert!(
        disasm_json["analysis"]["edges"]
            .as_array()
            .is_some_and(|edges| !edges.is_empty())
    );
    assert!(
        disasm_json["analysis"]["basic_blocks"]
            .as_array()
            .expect("basic blocks")
            .iter()
            .all(|block| {
                block["entry"].is_boolean()
                    && block["exit"].is_boolean()
                    && block["predecessors"].is_array()
                    && block["successors"].is_array()
                    && block["external_successors"].is_array()
                    && block["terminal"].is_boolean()
            })
    );
    assert!(
        disasm_json["analysis"]["overview"]["branch_targets"]
            .as_array()
            .is_some()
    );
    assert!(
        disasm_json["analysis"]["overview"]["jump_tables"]
            .as_array()
            .is_some()
    );
    assert!(
        disasm_json["analysis"]["overview"]["indirect_controls"]
            .as_array()
            .is_some()
    );
    assert!(
        disasm_json["analysis"]["indirect_controls"]
            .as_array()
            .is_some()
    );
    assert!(disasm_json["analysis"]["direct_calls"].as_array().is_some());
    assert!(
        disasm_json["analysis"]["branch_targets"]
            .as_array()
            .is_some()
    );
    assert!(
        disasm_json["analysis"]["data_references"]
            .as_array()
            .is_some()
    );
    assert!(disasm_json["analysis"]["jump_tables"].as_array().is_some());
    assert!(
        disasm_json["analysis"]["recovered_values"]
            .as_array()
            .is_some()
    );
}

/// Run `damsel analyze` on a copy of a fixture into `dir`, returning the
/// project directory path (`.damsel`).
fn analyze_fixture(dir: &Path, name: &str) -> PathBuf {
    let target = dir.join(name);
    std::fs::copy(fixture(name), &target).expect("copy fixture");
    let status = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .arg("analyze")
        .arg(&target)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run analyze");
    assert!(status.success(), "analyze failed for {name}");
    PathBuf::from(format!("{}.damsel", target.display()))
}

/// Percent-encode a path for use as a single URL segment (project ids
/// are filesystem paths and contain `/`).
fn encode_segment(raw: &str) -> String {
    let mut out = String::new();
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Each line of the pseudocode route has an id, unique in the answer, and
/// the start of its block; its addresses are the instructions it stands for.
#[test]
fn ui_pseudocode_lines_carry_id_and_block() {
    let server = UiServer::spawn();
    let client = server.client();
    let dir = std::env::temp_dir().join(format!("damsel-ui-pseudo-id-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let project = analyze_fixture(&dir, "arm64-symbolized");
    let project_id = encode_segment(&project.display().to_string());
    let response = client
        .get(format!(
            "{}/api/projects/{}/pseudocode/_main",
            server.base_url, project_id
        ))
        .send()
        .expect("pseudocode request");
    assert!(response.status().is_success(), "{response:?}");
    let payload = parse_json(response);
    let lines = payload["lines"].as_array().expect("lines");
    let ids: std::collections::BTreeSet<&str> = lines
        .iter()
        .map(|line| line["id"].as_str().expect("every line has an id"))
        .collect();
    assert_eq!(ids.len(), lines.len(), "ids are unique: {lines:#?}");
    // The signature and the closing brace belong to no block.
    assert!(lines[0]["block"].is_null(), "{:#?}", lines[0]);
    assert!(lines[lines.len() - 1]["block"].is_null());
    let puts = lines
        .iter()
        .find(|line| line["text"] == "  puts(0x100000500);")
        .or_else(|| lines.iter().find(|line| line["text"] == "puts(0x100000500);"))
        .expect("a puts line");
    assert_eq!(puts["addresses"], serde_json::json!(["0x1000004d0"]));
    assert_eq!(puts["block"], "0x1000004b8");
    assert_eq!(puts["id"], "1000004b8.1000004d0.stmt.0");
}

/// Workbench completion (plan feature 20b/c): the pseudocode route
/// returns decompiled lines with source addresses.
#[test]
fn ui_pseudocode_route_returns_lines() {
    let server = UiServer::spawn();
    let client = server.client();
    let dir = std::env::temp_dir().join(format!("damsel-ui-pseudo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let project = analyze_fixture(&dir, "arm64-symbolized");

    let project_id = encode_segment(&project.display().to_string());
    let response = client
        .get(format!(
            "{}/api/projects/{}/pseudocode/_main",
            server.base_url, project_id
        ))
        .send()
        .expect("pseudocode request");
    assert!(response.status().is_success(), "{response:?}");
    let payload = parse_json(response);
    assert_eq!(payload["function"], "_main");
    assert!(payload["lines"].as_array().unwrap().len() >= 10);
    assert_eq!(payload["lines"][0]["text"], "fn _main() {");
    assert!(
        payload["lines"][0]["addresses"][0]
            .as_str()
            .unwrap()
            .starts_with("0x")
    );

    // Unknown functions are typed 404s.
    let missing = client
        .get(format!(
            "{}/api/projects/{}/pseudocode/_nope",
            server.base_url, project_id
        ))
        .send()
        .expect("missing request");
    assert_eq!(missing.status().as_u16(), 404);
}

/// Workbench completion (plan feature 20c): the CFG route returns
/// blocks with terminators and taken/fallthrough edges — verified on a
/// function with real branching.
#[test]
fn ui_cfg_route_returns_blocks_and_edges() {
    let server = UiServer::spawn();
    let client = server.client();
    let dir = std::env::temp_dir().join(format!("damsel-ui-cfg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let project = analyze_fixture(&dir, "swift-sample");

    // Find a branching function: chooseValue has cond branches.
    let function = "_$s17DamselSwiftSample11chooseValueyS2iF";
    let project_id = encode_segment(&project.display().to_string());
    let function_id = encode_segment(function);
    let response = client
        .get(format!(
            "{}/api/projects/{}/cfg/{}",
            server.base_url, project_id, function_id
        ))
        .send()
        .expect("cfg request");
    assert!(response.status().is_success(), "{response:?}");
    let payload = parse_json(response);
    let blocks = payload["blocks"].as_array().unwrap();
    let edges = payload["edges"].as_array().unwrap();
    assert!(
        blocks.len() >= 5,
        "branching function has {}/blocks",
        blocks.len()
    );
    assert!(edges.len() >= 5);
    // At least one cond_branch with taken+fallthrough targets.
    assert!(
        blocks.iter().any(
            |b| b["terminator"] == "cond_branch" && b["targets"].as_array().unwrap().len() == 2
        ),
        "cond branch with two targets: {blocks:#?}"
    );
    // Edge kinds cover taken and fallthrough.
    assert!(edges.iter().any(|e| e["kind"] == "taken"));
    assert!(edges.iter().any(|e| e["kind"] == "fallthrough"));
    // Every edge endpoint is a real block address.
    let addresses: Vec<&str> = blocks
        .iter()
        .map(|b| b["address"].as_str().unwrap())
        .collect();
    for edge in edges {
        assert!(
            addresses.contains(&edge["from"].as_str().unwrap()),
            "edge source is a block"
        );
    }
}

/// Workbench completion (plan feature 20b): the hex route returns
/// section-resolved rows with hex + ascii, and typed errors off-map.
#[test]
fn ui_hex_route_returns_bytes() {
    let server = UiServer::spawn();
    let client = server.client();
    let payload = upload_fixture(&client, &server, "arm64-symbolized");
    let image_id = payload["imageId"].as_str().unwrap();

    // Default address (text section start).
    let response = client
        .get(format!(
            "{}/api/images/{}/hex?length=32",
            server.base_url, image_id
        ))
        .send()
        .expect("hex request");
    assert!(response.status().is_success(), "{response:?}");
    let hex = parse_json(response);
    assert_eq!(hex["section"], "__TEXT:__text");
    assert_eq!(hex["length"], 32);
    assert!(hex.get("rows").is_none(), "the row form is gone");
    let start = hex["address"].as_str().unwrap();
    assert!(start.starts_with("0x"));
    let bytes = base64_decode(hex["data"].as_str().expect("data is a string"));
    assert_eq!(bytes.len(), 32);

    // The bytes are the section's: the first eight instructions, little endian.
    let listing: Value = client
        .post(format!(
            "{}/api/images/{}/disasm",
            server.base_url, image_id
        ))
        .json(&serde_json::json!({
            "target": { "kind": "section", "value": "__TEXT:__text" },
            "window": { "limit": 8 },
            "options": {},
        }))
        .send()
        .expect("disasm request")
        .json()
        .expect("disasm json");
    let expected: Vec<u8> = listing["instructions"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|row| (row["opcode"].as_u64().unwrap() as u32).to_le_bytes())
        .collect();
    assert_eq!(bytes, expected);

    // Explicit address inside the section.
    let at = format!(
        "{:#x}",
        u64::from_str_radix(start.trim_start_matches("0x"), 16).unwrap() + 16
    );
    let response = client
        .get(format!(
            "{}/api/images/{}/hex?address={}&length=16",
            server.base_url, image_id, at
        ))
        .send()
        .expect("hex at address");
    assert!(response.status().is_success());
    let hex = parse_json(response);
    assert_eq!(hex["address"], at);
    assert_eq!(
        base64_decode(hex["data"].as_str().unwrap()),
        expected[16..32]
    );

    // A full window is at least five times smaller than a JSON string per
    // byte in rows of 16 with an address and an ASCII column.
    let response = client
        .get(format!(
            "{}/api/images/{}/hex?address={}&length=4096",
            server.base_url, image_id, start
        ))
        .send()
        .expect("large hex request");
    assert!(response.status().is_success());
    let body = response.text().expect("hex body");
    let hex: Value = serde_json::from_str(&body).expect("hex json");
    let bytes = base64_decode(hex["data"].as_str().unwrap());
    assert_eq!(hex["length"], bytes.len());
    assert!(bytes.len() >= 64, "the fixture has a real text section");
    let row_form: usize = bytes
        .chunks(16)
        .map(|chunk| {
            serde_json::json!({
                "address": start,
                "hex": chunk.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>(),
                "ascii": ".".repeat(chunk.len()),
            })
            .to_string()
            .len()
                + 1
        })
        .sum();
    assert!(
        body.len() * 5 <= row_form + 128,
        "compact body {} bytes, row form {} bytes",
        body.len(),
        row_form
    );

    // Off-map addresses are typed 404s.
    let unmapped = client
        .get(format!(
            "{}/api/images/{}/hex?address=0xdeadbeef",
            server.base_url, image_id
        ))
        .send()
        .expect("unmapped request");
    assert_eq!(unmapped.status().as_u16(), 404);
    let body: Value = unmapped.json().expect("error json");
    assert_eq!(body["code"], "address_unmapped");
}

/// Workbench image routes (plan feature 20b/c): the app's upload flow
/// gets pseudocode and CFG without a project — POST with the disasm
/// target shape.
#[test]
fn ui_image_decompile_and_cfg_routes() {
    let server = UiServer::spawn();
    let client = server.client();
    let payload = upload_fixture(&client, &server, "arm64-symbolized");
    let image_id = payload["imageId"].as_str().unwrap();

    // Decompile by symbol.
    let response = client
        .post(format!(
            "{}/api/images/{}/decompile",
            server.base_url, image_id
        ))
        .json(&serde_json::json!({
            "target": { "kind": "symbol", "value": "_main" }
        }))
        .send()
        .expect("decompile request");
    assert!(response.status().is_success(), "{response:?}");
    let body = parse_json(response);
    assert_eq!(body["function"], "_main");
    assert!(body["lines"].as_array().unwrap().len() >= 10);
    assert_eq!(body["unknownCount"], 0);

    // CFG by address (the address of _main).
    let response = client
        .post(format!("{}/api/images/{}/cfg", server.base_url, image_id))
        .json(&serde_json::json!({
            "target": { "kind": "address", "value": "0x1000004b8" }
        }))
        .send()
        .expect("cfg request");
    assert!(response.status().is_success(), "{response:?}");
    let body = parse_json(response);
    assert!(!body["blocks"].as_array().unwrap().is_empty());
    // The first block is the entry at the requested address.
    assert_eq!(body["blocks"][0]["address"], "0x1000004b8");

    // Missing symbols are typed 404s.
    let missing = client
        .post(format!(
            "{}/api/images/{}/decompile",
            server.base_url, image_id
        ))
        .json(&serde_json::json!({
            "target": { "kind": "symbol", "value": "_nope" }
        }))
        .send()
        .expect("missing request");
    assert_eq!(missing.status().as_u16(), 404);
    let error: Value = missing.json().expect("error json");
    assert_eq!(error["code"], "symbol_not_found");
}

/// Send one raw HTTP/1.1 request and return the status line and headers.
/// A client library cannot send a request with two `Host` headers.
fn raw_request(server: &UiServer, head: &str) -> String {
    use std::io::{Read, Write};
    let address = server
        .base_url
        .strip_prefix("http://")
        .expect("http base url");
    let mut stream = std::net::TcpStream::connect(address).expect("connect to ui server");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream.write_all(head.as_bytes()).expect("send request");
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    response
}

#[test]
fn page_headers_deny_framing_and_sniffing() {
    let server = UiServer::spawn();
    let client = server.client();
    for path in [
        "/",
        "/app.js",
        "/styles.css",
        "/api/images/none/symbols?query=a",
    ] {
        let response = client
            .get(format!("{}{path}", server.base_url))
            .send()
            .expect("request");
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string)
        };
        assert_eq!(
            header("x-content-type-options").as_deref(),
            Some("nosniff"),
            "{path}"
        );
        assert_eq!(header("x-frame-options").as_deref(), Some("DENY"), "{path}");
        assert_eq!(
            header("content-security-policy").as_deref(),
            Some("frame-ancestors 'none'"),
            "{path}"
        );
    }
}

#[test]
fn second_host_header_is_refused() {
    let server = UiServer::spawn();
    let host = server
        .base_url
        .strip_prefix("http://")
        .expect("http base url");
    let one = raw_request(
        &server,
        &format!("GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
    );
    assert!(one.starts_with("HTTP/1.1 200"), "{one}");
    for second in [host, "other.example"] {
        let two = raw_request(
            &server,
            &format!(
                "GET / HTTP/1.1\r\nHost: {host}\r\nHost: {second}\r\nConnection: close\r\n\r\n"
            ),
        );
        let status = two.lines().next().unwrap_or_default();
        assert!(
            status.starts_with("HTTP/1.1 403") || status.starts_with("HTTP/1.1 400"),
            "two Host headers ({second}) got: {status}"
        );
        assert!(!two.contains("<html"), "the page was served: {status}");
    }
}

/// Standard base64 with padding, as the hex route sends it.
fn base64_decode(text: &str) -> Vec<u8> {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    assert_eq!(text.len() % 4, 0, "padded base64: {text}");
    let mut out = Vec::new();
    for group in text.as_bytes().chunks(4) {
        let mut value = 0u32;
        let mut filled = 0;
        for &symbol in group {
            value <<= 6;
            if symbol != b'=' {
                let digit = ALPHABET
                    .iter()
                    .position(|&c| c == symbol)
                    .unwrap_or_else(|| panic!("not base64: {text}"));
                value |= digit as u32;
                filled += 1;
            }
        }
        let bytes = value.to_be_bytes();
        out.extend_from_slice(&bytes[1..filled]);
    }
    out
}

/// The project cross-reference and string routes: exact answers, so a
/// change of where they read from cannot change what they say.
#[test]
fn ui_project_xrefs_and_strings_answers_are_pinned() {
    let server = UiServer::spawn();
    let client = server.client();
    let dir = std::env::temp_dir().join(format!("damsel-ui-xrefs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let project = analyze_fixture(&dir, "arm64-symbolized");
    let project_id = encode_segment(&project.display().to_string());
    let get = |route: &str| {
        let response = client
            .get(format!(
                "{}/api/projects/{}/{route}",
                server.base_url, project_id
            ))
            .send()
            .expect("project request");
        let status = response.status();
        (status, parse_json(response))
    };

    let one_call = serde_json::json!({
        "count": 1,
        "xrefs": [{ "from": "0x100000488", "kind": "call", "to": "function:0x1000004a0" }],
    });
    // Twice: a request leaves the project as it found it.
    for _ in 0..2 {
        let (status, xrefs) = get("xrefs?to=0x1000004a0");
        assert!(status.is_success());
        assert_eq!(xrefs, one_call);
    }
    // Decimal is the same address.
    assert_eq!(get("xrefs?to=4294968480").1, one_call);
    // Nothing refers to this address.
    assert_eq!(
        get("xrefs?to=0x100000464").1,
        serde_json::json!({ "count": 0, "xrefs": [] })
    );
    let (status, error) = get("xrefs");
    assert_eq!(status, reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(error["code"], "invalid_args");

    let one_string = serde_json::json!({
        "count": 1,
        "next": null,
        "strings": [{
            "address": "0x100000500",
            "class": null,
            "encoding": "utf8",
            "kind": "utf8",
            "length": 17,
            "object": "string:0x100000500",
            "section": "__TEXT:__cstring",
            "text": "hello from damsel",
            "truncated": false,
        }],
        "total": 1,
    });
    assert_eq!(get("strings").1, one_string);
    assert_eq!(get("strings?limit=5").1, one_string);
    assert_eq!(
        get("strings?limit=0").1,
        serde_json::json!({ "count": 0, "next": null, "strings": [], "total": 1 })
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A UTF-16LE string with a non-ASCII character and one with a surrogate
/// pair, back to back: the strings route reads each one exactly, because
/// the recorded length counts 16-bit units.
#[test]
fn ui_project_strings_route_reads_utf16_strings_exactly() {
    let server = UiServer::spawn();
    let client = server.client();
    let dir = std::env::temp_dir().join(format!("damsel-ui-utf16-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let target = dir.join("objc-sample");
    std::fs::copy(fixture("objc-sample"), &target).expect("copy fixture");
    let sections = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .args(["--format", "json", "sections"])
        .arg(&target)
        .output()
        .expect("run sections");
    let sections: Value = serde_json::from_slice(&sections.stdout).expect("sections JSON");
    let section = sections["data"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == "__cstring"))
        .expect("__cstring section");
    let offset = section["file_offset"].as_u64().expect("file offset") as usize;
    let size = section["size"].as_u64().expect("size") as usize;
    // The section becomes `__ustring` (as long as `__cstring`) and holds two
    // UTF-16LE strings back to back.
    let mut bytes = std::fs::read(&target).expect("read copy");
    let mut name = [0u8; 16];
    name[..9].copy_from_slice(b"__cstring");
    let at = bytes
        .windows(16)
        .position(|window| window == name)
        .expect("section header");
    bytes[at..at + 9].copy_from_slice(b"__ustring");
    let mut units: Vec<u16> = "caf\u{e9}".encode_utf16().collect();
    units.push(0);
    units.extend("a\u{1f600}bc".encode_utf16());
    units.push(0);
    assert!(units.len() * 2 <= size, "the strings fit the section");
    bytes[offset..offset + size].fill(0);
    for (index, unit) in units.iter().enumerate() {
        bytes[offset + index * 2..offset + index * 2 + 2].copy_from_slice(&unit.to_le_bytes());
    }
    std::fs::write(&target, bytes).expect("write patched copy");
    let status = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .arg("analyze")
        .arg(&target)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run analyze");
    assert!(status.success(), "analyze failed");

    let project = PathBuf::from(format!("{}.damsel", target.display()));
    let response = client
        .get(format!(
            "{}/api/projects/{}/strings",
            server.base_url,
            encode_segment(&project.display().to_string())
        ))
        .send()
        .expect("strings request");
    let body = parse_json(response);
    let rows: Vec<(&str, u64, bool)> = body["strings"]
        .as_array()
        .expect("strings")
        .iter()
        .filter(|row| row["encoding"] == "utf16le")
        .map(|row| {
            (
                row["text"].as_str().expect("text"),
                row["length"].as_u64().expect("length"),
                row["truncated"].as_bool().expect("truncated"),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [("caf\u{e9}", 4, false), ("a\u{1f600}bc", 5, false)],
        "{body}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Annotations written through the server: add, list, remove, undo. The
/// CLI reads the same store and sees the same annotations.
#[test]
fn annotation_round_trip_and_undo() {
    let server = UiServer::spawn();
    let client = server.client();
    let dir = std::env::temp_dir().join(format!("damsel-ui-annotate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(dir.clone());
    let project = analyze_fixture(&dir, "arm64-symbolized");
    let project_id = encode_segment(&project.display().to_string());
    let url = format!("{}/api/projects/{project_id}/annotations", server.base_url);
    let list = || parse_json(client.get(&url).send().expect("list"));
    let send = |request: reqwest::blocking::RequestBuilder, body: Value| {
        let response = request.json(&body).send().expect("annotation request");
        (response.status(), parse_json(response))
    };
    let add = |function: &str, kind: &str, value: &str| {
        send(
            client.post(&url),
            serde_json::json!({ "function": function, "kind": kind, "value": value }),
        )
    };
    let entry = |kind: &str, value: &str| {
        serde_json::json!({
            "object": "function:0x1000004b8",
            "address": "0x1000004b8",
            "kind": kind,
            "value": value,
            "actor": "ui",
        })
    };

    assert_eq!(list(), serde_json::json!({ "count": 0, "annotations": [] }));

    // A rename by current name, then a comment and a tag by address.
    let (status, added) = add("_main", "rename", "entry");
    assert_eq!(status, reqwest::StatusCode::OK, "{added}");
    assert_eq!(added["annotation"], entry("rename", "entry"));
    assert!(added["eventSeq"].is_i64());
    assert!(
        add("0x1000004b8", "comment", "parses the arguments | first")
            .0
            .is_success()
    );
    assert!(add("entry", "tag", "reviewed").0.is_success());
    let listed = list();
    assert_eq!(listed["count"], 3);
    let annotations = listed["annotations"].as_array().expect("annotations");
    for expected in [
        entry("rename", "entry"),
        entry("comment", "parses the arguments | first"),
        entry("tag", "reviewed"),
    ] {
        assert!(annotations.contains(&expected), "{expected} in {listed}");
    }

    // The rename is the function's name on the other routes.
    let functions = parse_json(
        client
            .get(format!(
                "{}/api/projects/{project_id}/functions?name=entry",
                server.base_url
            ))
            .send()
            .expect("functions"),
    );
    assert_eq!(functions["functions"][0]["address"], "0x1000004b8");

    // A second rename replaces the first.
    assert!(add("entry", "rename", "start").0.is_success());
    let listed = list();
    assert_eq!(listed["count"], 3);
    assert!(
        listed["annotations"]
            .as_array()
            .unwrap()
            .contains(&entry("rename", "start"))
    );

    // Remove one annotation; removing it again finds nothing.
    let remove = |kind: &str, value: &str| {
        send(
            client.delete(&url),
            serde_json::json!({ "function": "0x1000004b8", "kind": kind, "value": value }),
        )
    };
    let (status, removed) = remove("tag", "reviewed");
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(removed, serde_json::json!({ "removed": true }));
    let (status, missing) = remove("tag", "reviewed");
    assert_eq!(status, reqwest::StatusCode::NOT_FOUND);
    assert_eq!(missing["code"], "annotation_not_found");

    // Undo pops the newest annotation, the second rename, then the comment.
    let undo = || {
        let response = client.post(format!("{url}/undo")).send().expect("undo");
        assert!(response.status().is_success());
        parse_json(response)
    };
    assert_eq!(undo()["annotation"], entry("rename", "start"));
    assert_eq!(
        undo()["annotation"],
        entry("comment", "parses the arguments | first")
    );
    assert_eq!(undo(), serde_json::json!({ "annotation": null }));
    assert_eq!(list()["count"], 0);

    // What the server wrote is what the CLI reads.
    assert!(add("_main", "comment", "kept").0.is_success());
    let cli = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .env_remove("DAMSEL_ACTOR")
        .args(["--format", "json", "annotate"])
        .arg(&project)
        .arg("--list")
        .output()
        .expect("run annotate --list");
    let cli: Value = serde_json::from_slice(&cli.stdout).expect("cli json");
    assert_eq!(cli["count"], 1);
    assert_eq!(cli["annotations"][0]["value"], "kept");
    assert_eq!(cli["annotations"][0]["actor"], "ui");

    // Requests the server refuses, each with its own code and no write.
    for (function, kind, value, status, code) in [
        ("_main", "note", "x", 400, "invalid_args"),
        ("_main", "comment", "", 400, "invalid_args"),
        ("_main", "rename", "two\nlines", 400, "invalid_args"),
        ("_nope", "comment", "x", 404, "function_not_found"),
        ("0xzz", "comment", "x", 400, "invalid_args"),
        ("0x+1000004b8", "comment", "x", 400, "invalid_args"),
        // No function starts here.
        ("0x1000004bc", "comment", "x", 404, "function_not_found"),
        ("_main", "tag", " padded ", 400, "invalid_args"),
        ("_main", "tag", "a\u{202e}b", 400, "invalid_args"),
        ("_main", "tag", "\u{200b}", 400, "invalid_args"),
        ("_main", "rename", "0x100000460", 400, "invalid_args"),
    ] {
        let (got, body) = add(function, kind, value);
        assert_eq!(got.as_u16(), status, "{function} {kind}: {body}");
        assert_eq!(body["code"], code, "{function} {kind}: {body}");
    }
    let (status, body) = add("_main", "comment", &"c".repeat(4097));
    assert_eq!(status.as_u16(), 400, "{body}");
    assert_eq!(list()["count"], 1);

    // An annotation the CLI wrote in a form the server would not write can
    // still be removed through the server.
    let wrote = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .env("DAMSEL_ACTOR", "ui")
        .arg("annotate")
        .arg(&project)
        .args(["--function", "_main", "--tag", "two\nlines "])
        .output()
        .expect("run annotate --tag");
    assert!(wrote.status.success());
    assert_eq!(list()["count"], 2);
    let (status, removed) = send(
        client.delete(&url),
        serde_json::json!({ "function": "_main", "kind": "tag", "value": "two\nlines " }),
    );
    assert_eq!(status, reqwest::StatusCode::OK, "{removed}");
    assert_eq!(list()["count"], 1);

    // Not a project: the one answer every project route gives.
    let nowhere = format!(
        "{}/api/projects/{}/annotations",
        server.base_url,
        encode_segment(&dir.join("nothing.damsel").display().to_string())
    );
    let response = client.get(&nowhere).send().expect("unknown project");
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);
    assert_eq!(parse_json(response)["code"], "project_not_found");
    // No token, no write.
    let anonymous = http_client()
        .post(&url)
        .json(&serde_json::json!({ "function": "_main", "kind": "tag", "value": "x" }))
        .send()
        .expect("anonymous");
    assert!(!anonymous.status().is_success());
    assert_eq!(list()["count"], 1);
}

/// The functions of an address window: those that start in it and the one
/// the window's first address is in.
#[test]
fn ui_project_functions_of_a_window() {
    let server = UiServer::spawn();
    let client = server.client();
    let dir = std::env::temp_dir().join(format!("damsel-ui-window-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let project = analyze_fixture(&dir, "arm64-symbolized");
    let project_id = encode_segment(&project.display().to_string());
    let starts = |query: &str| -> Vec<String> {
        let response = client
            .get(format!(
                "{}/api/projects/{project_id}/functions?{query}",
                server.base_url
            ))
            .send()
            .expect("functions request");
        assert!(response.status().is_success(), "{query}: {response:?}");
        parse_json(response)["functions"]
            .as_array()
            .expect("functions")
            .iter()
            .map(|f| f["address"].as_str().expect("address").to_string())
            .collect()
    };
    let all = starts("limit=1000");
    assert_eq!(
        all,
        ["0x100000000", "0x100000460", "0x1000004a0", "0x1000004b8"]
    );
    // A window inside the second function up to the start of the third.
    assert_eq!(
        starts("from=0x1000004a8&to=0x1000004b8"),
        ["0x1000004a0", "0x1000004b8"]
    );
    // Inside one function only.
    assert_eq!(starts("from=0x1000004bc&to=0x1000004c0"), ["0x1000004b8"]);
    // Before the first function: only what starts in the window.
    assert_eq!(starts("from=0xfff&to=0x100000000"), ["0x100000000"]);
    assert_eq!(starts("from=0x1000004a0"), ["0x1000004a0", "0x1000004b8"]);
    let bad = client
        .get(format!(
            "{}/api/projects/{project_id}/functions?from=nope",
            server.base_url
        ))
        .send()
        .expect("bad window");
    assert_eq!(bad.status(), reqwest::StatusCode::BAD_REQUEST);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The resolve route: an address or an expression answers the function
/// that holds it, the offset into the function, the segment and the
/// section.
#[test]
fn ui_project_resolve_address_and_expr() {
    let server = UiServer::spawn();
    let client = server.client();
    let dir = std::env::temp_dir().join(format!("damsel-ui-resolve-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(dir.clone());
    let project = analyze_fixture(&dir, "arm64-stripped");
    let project_id = encode_segment(&project.display().to_string());
    let url = format!("{}/api/projects/{project_id}/resolve", server.base_url);
    let resolve = |query: &[(&str, &str)]| {
        let response = client
            .get(&url)
            .query(query)
            .send()
            .expect("resolve request");
        (response.status().as_u16(), parse_json(response))
    };
    let answer = |query: &[(&str, &str)]| {
        let (status, body) = resolve(query);
        assert_eq!(status, 200, "{query:?}: {body}");
        body
    };
    let refused = |query: &[(&str, &str)], status: u16, code: &str| {
        let (got, body) = resolve(query);
        assert_eq!(got, status, "{query:?}: {body}");
        assert_eq!(body["code"], code, "{query:?}: {body}");
    };

    // An address inside `_main`.
    let in_main = serde_json::json!({
        "address": "0x1000004dc",
        "function": {
            "address": "0x1000004b8",
            "name": "_main",
            "rename": null,
            "offset": "0x24",
        },
        "segment": "__TEXT",
        "section": "__TEXT:__text",
    });
    assert_eq!(answer(&[("address", "0x1000004dc")]), in_main);

    // The same place as an expression: a name and an offset in hex or
    // decimal, a plain address, an address and an offset.
    for expr in [
        "_main+0x24",
        "_main+36",
        " _main + 0x24 ",
        "0x1000004dc",
        "4294968540",
        "0x1000004b8+0x24",
        "0x1000004e0-4",
    ] {
        assert_eq!(answer(&[("expr", expr)]), in_main, "{expr}");
    }
    // The longest expression the route reads is 1024 bytes.
    let padded = |len: usize| format!("_main+0x{}24", "0".repeat(len - "_main+0x24".len()));
    assert_eq!(padded(1024).len(), 1024);
    assert_eq!(answer(&[("expr", &padded(1024))]), in_main);
    refused(&[("expr", &padded(1025))], 400, "invalid_args");
    // A `+` that was not percent-encoded reaches the server as a space.
    let unencoded = client
        .get(format!("{url}?expr=_main+0x24"))
        .send()
        .expect("unencoded plus");
    assert_eq!(unencoded.status().as_u16(), 200);
    assert_eq!(parse_json(unencoded), in_main);

    // A function start, by name and by address.
    let main_start = answer(&[("expr", "_main")]);
    assert_eq!(main_start["address"], "0x1000004b8");
    assert_eq!(main_start["function"]["address"], "0x1000004b8");
    assert_eq!(main_start["function"]["offset"], "0x0");
    assert_eq!(wire_u64(&main_start["function"]["offset"]), 0);
    assert_eq!(answer(&[("address", "0x1000004b8")]), main_start);

    // The function without a name: by address, and by a negative offset
    // from the next function.
    let unnamed = serde_json::json!({
        "address": "0x1000004a4",
        "function": {
            "address": "0x1000004a0",
            "name": null,
            "rename": null,
            "offset": "0x4",
        },
        "segment": "__TEXT",
        "section": "__TEXT:__text",
    });
    assert_eq!(answer(&[("address", "0x1000004a4")]), unnamed);
    assert_eq!(answer(&[("expr", "_main-0x14")]), unnamed);
    let exported = answer(&[("expr", "_exported_sum+8")]);
    assert_eq!(exported["address"], "0x100000468");
    assert_eq!(exported["function"]["name"], "_exported_sum");

    // A rename made through the annotation route is a name, and shows.
    let rename = |function: &str, value: &str| {
        let response = client
            .post(format!(
                "{}/api/projects/{project_id}/annotations",
                server.base_url
            ))
            .json(&serde_json::json!({ "function": function, "kind": "rename", "value": value }))
            .send()
            .expect("rename");
        assert!(response.status().is_success(), "{response:?}");
    };
    rename("_main", "entry");
    rename("0x1000004a0", "helper");
    let renamed = serde_json::json!({
        "address": "0x1000004dc",
        "function": {
            "address": "0x1000004b8",
            "name": "_main",
            "rename": "entry",
            "offset": "0x24",
        },
        "segment": "__TEXT",
        "section": "__TEXT:__text",
    });
    assert_eq!(answer(&[("expr", "entry+0x24")]), renamed);
    assert_eq!(answer(&[("address", "0x1000004dc")]), renamed);
    // The symbol's own name still resolves.
    assert_eq!(answer(&[("expr", "_main+0x24")]), renamed);
    let helper = answer(&[("expr", "helper+4")]);
    assert_eq!(helper["address"], "0x1000004a4");
    assert_eq!(
        helper["function"],
        serde_json::json!({
            "address": "0x1000004a0",
            "name": null,
            "rename": "helper",
            "offset": "0x4",
        })
    );

    // An address in a segment but in no function and no section.
    let header = answer(&[("address", "0x10")]);
    assert_eq!(header["address"], "0x10");
    assert!(header["function"].is_null(), "{header}");
    assert!(header["section"].is_null(), "{header}");
    assert_eq!(header["segment"], "__PAGEZERO");
    let gap = answer(&[("address", "0x100000010")]);
    assert!(gap["function"].is_null(), "{gap}");
    assert!(gap["section"].is_null(), "{gap}");
    assert_eq!(gap["segment"], "__TEXT");
    // Past the last function's section: in no function.
    let stubs = answer(&[("address", "0x1000004f4")]);
    assert!(stubs["function"].is_null(), "{stubs}");
    assert_eq!(stubs["section"], "__TEXT:__stubs");

    // Exactly one of the two parameters.
    refused(&[], 400, "invalid_args");
    refused(
        &[("address", "0x1000004dc"), ("expr", "_main")],
        400,
        "invalid_args",
    );
    // A malformed address or expression.
    refused(&[("address", "nope")], 400, "invalid_args");
    refused(&[("address", "_main")], 400, "invalid_args");
    refused(&[("address", "0x1ffffffffffffffff")], 400, "invalid_args");
    refused(&[("expr", "")], 400, "invalid_args");
    refused(&[("expr", "_main+")], 400, "invalid_args");
    refused(&[("expr", "_main+0xzz")], 400, "invalid_args");
    refused(&[("expr", "0xzz")], 400, "invalid_args");
    refused(&[("address", "+4294968540")], 400, "invalid_args");
    refused(&[("address", "0x+1000004dc")], 400, "invalid_args");
    let long_address = format!("0x{}", "0".repeat(1024));
    refused(&[("address", &long_address)], 400, "invalid_args");
    // One base, one operator, one offset.
    for expr in ["-4", "+4", "_main+-4", "_main++4", "_main+4+4", "_main-4-4"] {
        refused(&[("expr", expr)], 400, "invalid_args");
    }
    // An offset that leaves the 64-bit address space.
    refused(&[("expr", "0xffffffffffffffff+1")], 400, "invalid_args");
    refused(&[("expr", "0x10-0x11")], 400, "invalid_args");
    refused(&[("expr", "_main+0xffffffffffffffff")], 400, "invalid_args");
    // An expression over the length limit.
    let long = format!("_main+{}", "0".repeat(1024));
    refused(&[("expr", &long)], 400, "invalid_args");
    // A name the project does not know.
    refused(&[("expr", "_nope")], 404, "symbol_not_found");
    refused(&[("expr", "_nope+4")], 404, "symbol_not_found");
    // An address outside every segment of the image.
    refused(
        &[("address", "0xffffffffffff0000")],
        404,
        "address_unmapped",
    );
    refused(&[("expr", "_main+0x10000000")], 404, "address_unmapped");

    // An id that is not an analysed project.
    let missing = client
        .get(format!(
            "{}/api/projects/{}/resolve?address=0x1000004dc",
            server.base_url,
            encode_segment(&dir.join("absent.damsel").display().to_string())
        ))
        .send()
        .expect("unknown project");
    assert_eq!(missing.status().as_u16(), 404);
    assert_eq!(parse_json(missing)["code"], "project_not_found");
}

/// A scratch directory of one resolve test, removed when the test ends.
struct ResolveDir(PathBuf);

impl ResolveDir {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("damsel-ui-resolve-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    /// Analyze `bytes` as a file named `name`; answers the resolve URL of
    /// the project.
    fn project(&self, server: &UiServer, name: &str, bytes: &[u8]) -> String {
        let target = self.0.join(name);
        std::fs::write(&target, bytes).expect("write target");
        let status = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
            .arg("analyze")
            .arg(&target)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run analyze");
        assert!(status.success(), "analyze failed for {name}");
        format!(
            "{}/api/projects/{}/resolve",
            server.base_url,
            encode_segment(&format!("{}.damsel", target.display()))
        )
    }
}

impl Drop for ResolveDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn resolve_at(client: &Client, url: &str, query: &[(&str, &str)]) -> (u16, Value) {
    let response = client
        .get(url)
        .query(query)
        .send()
        .expect("resolve request");
    (response.status().as_u16(), parse_json(response))
}

/// A name that two functions have is refused, with both addresses.
#[test]
fn ui_project_resolve_refuses_an_ambiguous_name() {
    let server = UiServer::spawn();
    let client = server.client();
    let dir = ResolveDir::new("ambiguous");
    let bytes = std::fs::read(fixture("arm64-stripped")).expect("fixture");
    let url = dir.project(&server, "arm64-stripped", &bytes);
    let renamed = client
        .post(url.replace("/resolve", "/annotations"))
        .json(&serde_json::json!({ "function": "0x1000004a0", "kind": "rename", "value": "_main" }))
        .send()
        .expect("rename");
    assert!(renamed.status().is_success(), "{renamed:?}");

    for expr in ["_main", "_main+4"] {
        let (status, body) = resolve_at(&client, &url, &[("expr", expr)]);
        assert_eq!(status, 400, "{body}");
        assert_eq!(body["code"], "ambiguous_function", "{body}");
        assert_eq!(body["details"], "0x1000004a0, 0x1000004b8", "{body}");
    }
    // Each of them still resolves by address.
    let (status, body) = resolve_at(&client, &url, &[("address", "0x1000004a0")]);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["function"]["rename"], "_main");
}

/// A data symbol of the image is a name: it resolves to its address, in
/// no function.
#[test]
fn ui_project_resolve_a_data_symbol() {
    let server = UiServer::spawn();
    let client = server.client();
    let dir = ResolveDir::new("data");
    let bytes = std::fs::read(fixture("objc-sample")).expect("fixture");
    let url = dir.project(&server, "objc-sample", &bytes);
    let (status, body) = resolve_at(&client, &url, &[("expr", "_OBJC_CLASS_$_Greeter")]);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        serde_json::json!({
            "address": "0x1000086a0",
            "function": null,
            "segment": "__DATA",
            "section": "__DATA:__objc_data",
        })
    );
}

/// A stored bound ends at the first terminator and is not the function's
/// end: an address past it and before the next function start is still in
/// the function.
#[test]
fn ui_project_resolve_does_not_end_a_function_at_its_stored_bound() {
    let server = UiServer::spawn();
    let client = server.client();
    let dir = ResolveDir::new("bound");
    let bytes = std::fs::read(fixture("swift-sample")).expect("fixture");
    let url = dir.project(&server, "swift-sample", &bytes);
    // The bound of the function at 0x100000840 is 0x100000840-0x10000086c;
    // the next function starts at 0x100000870.
    for (address, offset) in [("0x100000868", "0x28"), ("0x10000086c", "0x2c")] {
        let (status, body) = resolve_at(&client, &url, &[("address", address)]);
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["function"]["address"], "0x100000840", "{body}");
        assert_eq!(body["function"]["offset"], offset, "{body}");
        assert_eq!(body["section"], "__TEXT:__text");
    }
    let (status, next) = resolve_at(&client, &url, &[("address", "0x100000870")]);
    assert_eq!(status, 200, "{next}");
    assert_eq!(next["function"]["address"], "0x100000870");
    assert_eq!(next["function"]["offset"], "0x0");
}

/// ELF projects resolve: sections and the `load` segment come from the
/// ELF image, and a symbol's size ends its function.
#[test]
fn ui_project_resolve_elf() {
    let server = UiServer::spawn();
    let client = server.client();
    let dir = ResolveDir::new("elf");

    // A shared object with a `PT_LOAD` segment: `exported_func` at 0xe8
    // with size 15, its first `ret` at 0xf2 and its stored bound
    // 0xe8-0xf3; `.text` is 0xe8-0xf8.
    let shared = dir.project(&server, "libfake.so.1", &damsel_elf::synth::shared_object());
    let (status, body) = resolve_at(&client, &shared, &[("expr", "exported_func+4")]);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        serde_json::json!({
            "address": "0xec",
            "function": {
                "address": "0xe8",
                "name": "exported_func",
                "rename": null,
                "offset": "0x4",
            },
            "segment": "load",
            "section": ".text",
        })
    );
    let (status, same) = resolve_at(&client, &shared, &[("address", "0xec")]);
    assert_eq!((status, &same), (200, &body));
    // After the first `ret` and the stored bound, inside the symbol's size.
    let (status, after_ret) = resolve_at(&client, &shared, &[("address", "0xf4")]);
    assert_eq!(status, 200, "{after_ret}");
    assert_eq!(
        after_ret["function"]["name"], "exported_func",
        "{after_ret}"
    );
    assert_eq!(after_ret["function"]["offset"], "0xc", "{after_ret}");
    // Past the symbol's size: 0xf7 has no symbol, but `exported_func`
    // calls it, so it is a function of its own.
    let (status, past) = resolve_at(&client, &shared, &[("address", "0xf7")]);
    assert_eq!(status, 200, "{past}");
    assert_eq!(past["function"]["address"], "0xf7", "{past}");
    assert!(past["function"]["name"].is_null(), "{past}");
    assert_eq!(past["function"]["offset"], "0x0", "{past}");
    assert_eq!(past["section"], ".text");
    let (status, outside) = resolve_at(&client, &shared, &[("address", "0x100000")]);
    assert_eq!(status, 404, "{outside}");
    assert_eq!(outside["code"], "address_unmapped");

    // A static executable with no program headers and no stored bounds:
    // `main_func` at 0x40 and `helper_func` at 0x4f. The size of
    // `main_func` is set to 11 here, so 0x4b to 0x4e are in no function.
    let mut bytes = damsel_elf::synth::static_exec();
    let symbol: Vec<u8> = [0x40u64, 15].iter().flat_map(|v| v.to_le_bytes()).collect();
    let at = bytes
        .windows(symbol.len())
        .position(|window| window == symbol)
        .expect("the main_func symbol");
    bytes[at + 8..at + 16].copy_from_slice(&11u64.to_le_bytes());
    let fixed = dir.project(&server, "static-exec", &bytes);
    let function_at = |address: &str| {
        let (status, body) = resolve_at(&client, &fixed, &[("address", address)]);
        assert_eq!(status, 200, "{address}: {body}");
        assert_eq!(body["section"], ".text", "{address}: {body}");
        assert!(body["segment"].is_null(), "{address}: {body}");
        body["function"].clone()
    };
    assert_eq!(
        function_at("0x4a"),
        serde_json::json!({
            "address": "0x40",
            "name": "main_func",
            "rename": null,
            "offset": "0xa",
        })
    );
    assert!(function_at("0x4b").is_null());
    assert!(function_at("0x4e").is_null());
    assert_eq!(function_at("0x4f")["name"], "helper_func");
    // A symbol whose value lies in no allocated section (as a TLS offset
    // or an absolute symbol does) is not a name: `helper_func` moved to
    // 0x4000.
    let mut bytes = damsel_elf::synth::static_exec();
    let symbol: Vec<u8> = [0x4fu64, 1].iter().flat_map(|v| v.to_le_bytes()).collect();
    let at = bytes
        .windows(symbol.len())
        .position(|window| window == symbol)
        .expect("the helper_func symbol");
    bytes[at..at + 8].copy_from_slice(&0x4000u64.to_le_bytes());
    let moved = dir.project(&server, "static-moved", &bytes);
    let (status, body) = resolve_at(&client, &moved, &[("expr", "helper_func")]);
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["code"], "symbol_not_found");
    let (status, body) = resolve_at(&client, &moved, &[("expr", "main_func")]);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["address"], "0x40");
}

/// A project analyzed into a scratch directory that is removed when the
/// test ends, for the tests of the cross-reference route.
struct XrefProject {
    root: PathBuf,
    target: PathBuf,
    dir: PathBuf,
}

impl XrefProject {
    fn new(tag: &str, name: &str, bytes: &[u8]) -> Self {
        let root =
            std::env::temp_dir().join(format!("damsel-ui-xrefs-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("temp dir");
        let target = root.join(name);
        std::fs::write(&target, bytes).expect("write target");
        let project = Self {
            dir: PathBuf::from(format!("{}.damsel", target.display())),
            root,
            target,
        };
        project.cli(&["analyze"]);
        project
    }

    /// Run a CLI command on the target; it must succeed.
    fn cli(&self, args: &[&str]) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
            .args(args)
            .arg(&self.target)
            .output()
            .expect("run damsel-cli");
        assert!(
            output.status.success(),
            "damsel-cli {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn url(&self, server: &UiServer, route: &str) -> String {
        format!(
            "{}/api/projects/{}/{route}",
            server.base_url,
            encode_segment(&self.dir.display().to_string())
        )
    }

    fn get(&self, server: &UiServer, route: &str) -> Value {
        let response = server
            .client()
            .get(self.url(server, route))
            .send()
            .expect("project request");
        assert!(response.status().is_success(), "{route}: {response:?}");
        parse_json(response)
    }

    fn index_file(&self) -> PathBuf {
        self.dir.join("nav.db")
    }

    fn remove_index(&self) {
        for name in ["nav.db", "nav.db-wal", "nav.db-shm", "nav.db-journal"] {
            let _ = std::fs::remove_file(self.dir.join(name));
        }
    }
}

impl Drop for XrefProject {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The cross-reference route says the same with a current index, with no
/// index and with an index of an older project state. It reads the index
/// only, built or brought up to date first: it never scans the facts.
fn xrefs_answer_in_every_index_state(
    tag: &str,
    name: &str,
    bytes: &[u8],
    function: &str,
    route: &str,
    expected: Value,
) {
    let server = UiServer::spawn();
    let project = XrefProject::new(tag, name, bytes);
    let index = project.index_file();

    // `analyze` built the index.
    assert!(index.is_file(), "analyze builds the index");
    assert_eq!(project.get(&server, route), expected, "current index");
    let built = std::fs::read(&index).expect("read index");

    // No index: an older project, or one whose index was deleted.
    project.remove_index();
    assert_eq!(project.get(&server, route), expected, "no index");
    assert!(index.is_file(), "the route builds the missing index");
    project.remove_index();

    // An annotation moves the project on; with no index file there is
    // nothing to patch, so the index put back is one of an older state.
    let annotated = server
        .client()
        .post(project.url(&server, "annotations"))
        .json(&serde_json::json!({ "function": function, "kind": "comment", "value": "seen" }))
        .send()
        .expect("annotation request");
    assert!(annotated.status().is_success(), "{annotated:?}");
    project.remove_index();
    std::fs::write(&index, &built).expect("restore index");
    assert_eq!(project.get(&server, route), expected, "stale index");
    assert_ne!(
        std::fs::read(&index).expect("read index"),
        built,
        "the route rebuilds the stale index"
    );
    project.remove_index();

    // `index` brings it up to date, and the answer stays.
    let report = project.cli(&["--format", "json", "index"]);
    assert!(report.contains("\"rebuilt\""), "{report}");
    assert_eq!(project.get(&server, route), expected, "rebuilt index");
    let report = project.cli(&["--format", "json", "index"]);
    assert!(report.contains("\"fresh\""), "{report}");
}

#[test]
fn ui_project_xrefs_answer_in_every_index_state() {
    xrefs_answer_in_every_index_state(
        "states",
        "arm64-symbolized",
        &std::fs::read(fixture("arm64-symbolized")).expect("read fixture"),
        "_main",
        "xrefs?to=0x1000004a0",
        serde_json::json!({
            "count": 1,
            "xrefs": [{ "from": "0x100000488", "kind": "call", "to": "function:0x1000004a0" }],
        }),
    );
}

#[test]
fn ui_project_xrefs_answer_in_every_index_state_elf() {
    xrefs_answer_in_every_index_state(
        "states-elf",
        "libfake.so.1",
        &damsel_elf::synth::shared_object(),
        "exported_func",
        "xrefs?to=0xf7",
        serde_json::json!({
            "count": 1,
            "xrefs": [{ "from": "0xec", "kind": "call", "to": "function:0xf7" }],
        }),
    );
}

/// The index of `dir` held by another connection, as a process that is
/// stopped in the middle of a build holds it.
fn hold_index(dir: &Path) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open(dir.join("nav.db")).expect("open index");
    conn.execute_batch(
        "PRAGMA locking_mode = EXCLUSIVE;
         BEGIN EXCLUSIVE;
         SELECT count(*) FROM sqlite_master;",
    )
    .expect("hold index");
    conn
}

/// An index that another process holds past the reader's wait is `503`
/// with the code `index_busy` on every route that reads it, the substring
/// search included; it is never an answer from the facts.
#[test]
fn ui_project_routes_answer_index_busy_while_the_index_is_held() {
    let server = UiServer::spawn();
    let project = XrefProject::new(
        "busy",
        "arm64-symbolized",
        &std::fs::read(fixture("arm64-symbolized")).expect("read fixture"),
    );
    let routes = ["xrefs?to=0x1000004a0", "search?q=main"];
    for route in routes {
        let _ = project.get(&server, route);
    }
    let _held = hold_index(&project.dir);
    for route in routes {
        let response = server
            .client()
            .get(project.url(&server, route))
            .send()
            .expect("project request");
        assert_eq!(response.status().as_u16(), 503, "{route}");
        let body = parse_json(response);
        assert_eq!(body["code"], "index_busy", "{route}: {body}");
    }
}

/// Damage the index so that its key still matches: drop `nav_function`, or
/// overwrite the root page of that table.
fn damage_index(index: &Path, drop_table: bool) {
    let conn = rusqlite::Connection::open(index).expect("open index");
    if drop_table {
        conn.execute_batch("DROP TABLE IF EXISTS nav_function")
            .expect("drop table");
        return;
    }
    let page_size: u64 = conn
        .query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))
        .expect("page size") as u64;
    let root: u64 = conn
        .query_row(
            "SELECT rootpage FROM sqlite_master WHERE name = 'nav_function'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .expect("root page") as u64;
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .expect("checkpoint");
    drop(conn);
    let mut bytes = std::fs::read(index).expect("read index");
    let start = ((root - 1) * page_size) as usize;
    bytes[start..start + page_size as usize].fill(0xff);
    std::fs::write(index, bytes).expect("write index");
}

/// An index that is fresh by its key but damaged (a table is gone, or a
/// page of it is overwritten): the route that hits it rebuilds the index
/// and answers from it in the same request, as it did before the damage.
fn ui_project_damaged_index_is_rebuilt(tag: &str, drop_table: bool) {
    let server = UiServer::spawn();
    let project = XrefProject::new(
        tag,
        "arm64-symbolized",
        &std::fs::read(fixture("arm64-symbolized")).expect("read fixture"),
    );
    let routes = ["search?q=main", "functions", "strings", "coverage"];
    let expected: Vec<Value> = routes
        .iter()
        .map(|route| project.get(&server, route))
        .collect();
    for (route, want) in routes.iter().zip(&expected) {
        damage_index(&project.index_file(), drop_table);
        assert_eq!(&project.get(&server, route), want, "{route}");
        let meta = damsel_project::AnalysisProjectMeta {
            project_id: damsel_project::ProjectId::new("ui"),
            name: String::new(),
            analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
        };
        let store = damsel_project::open_store(
            &project.dir.join("project.db"),
            damsel_project::Create::Existing,
            &meta,
        )
        .expect("open store");
        assert!(
            matches!(damsel_project::nav::open_fresh(&store), Ok(Ok(_))),
            "{route}: the index is fresh again"
        );
    }
}

#[test]
fn ui_project_dropped_index_table_is_rebuilt() {
    ui_project_damaged_index_is_rebuilt("dropped", true);
}

#[test]
fn ui_project_corrupt_index_page_is_rebuilt() {
    ui_project_damaged_index_is_rebuilt("corrupt", false);
}

/// `analyze --refresh` replaces a project the server has answered from,
/// once the server is gone, and the next server reads the new project.
#[test]
fn ui_project_refresh_after_xrefs_request() {
    let project = XrefProject::new(
        "refresh",
        "arm64-symbolized",
        &std::fs::read(fixture("arm64-symbolized")).expect("read fixture"),
    );
    let route = "xrefs?to=0x1000004a0";
    let one_call = serde_json::json!({
        "count": 1,
        "xrefs": [{ "from": "0x100000488", "kind": "call", "to": "function:0x1000004a0" }],
    });
    // Once with the index `analyze` built and once without one.
    for with_index in [true, false] {
        if !with_index {
            project.remove_index();
        }
        let server = UiServer::spawn();
        assert_eq!(project.get(&server, route), one_call);
        assert_eq!(project.get(&server, "strings")["count"], 1);
        drop(server);
        project.cli(&["analyze", "--refresh"]);
        assert!(project.index_file().is_file(), "refresh builds the index");
        let server = UiServer::spawn();
        assert_eq!(project.get(&server, route), one_call);
    }
}

/// Every page of the strings route for `query`, from the first page on,
/// following `next` until it is null.
fn string_pages(project: &XrefProject, server: &UiServer, query: &str) -> Vec<Value> {
    let mut pages: Vec<Value> = Vec::new();
    let mut route = format!("strings?{query}");
    loop {
        let page = project.get(server, &route);
        let next = page["next"].clone();
        pages.push(page);
        match next.as_str() {
            Some(after) => route = format!("strings?{query}&after={after}"),
            None => {
                assert!(next.is_null(), "`next` is an address or null: {next}");
                return pages;
            }
        }
        assert!(pages.len() < 10_000, "the pages do not end");
    }
}

/// The entries of `pages`, checked as one walk: every page says the same
/// `total` and counts its entries, the addresses only go up (so no string
/// comes twice), each `next` is the last address of its page, and the walk
/// visits `total` strings.
fn walked_strings(pages: &[Value]) -> Vec<Value> {
    let total = pages[0]["total"]
        .as_u64()
        .unwrap_or_else(|| panic!("`total` is a count: {}", pages[0]));
    let mut entries: Vec<Value> = Vec::new();
    for page in pages {
        assert_eq!(page["total"], total, "{page}");
        let strings = page["strings"].as_array().expect("strings");
        assert_eq!(page["count"], strings.len(), "{page}");
        if !page["next"].is_null() {
            assert_eq!(
                page["next"],
                strings.last().expect("a full page")["address"]
            );
        }
        entries.extend(strings.iter().cloned());
    }
    let addresses: Vec<u64> = entries
        .iter()
        .map(|entry| wire_u64(&entry["address"]))
        .collect();
    assert!(
        addresses.windows(2).all(|pair| pair[0] < pair[1]),
        "addresses go up: {addresses:x?}"
    );
    assert_eq!(entries.len() as u64, total, "the walk visits every string");
    entries
}

/// What the strings route says about a project: the whole list in one
/// answer, a walk of small pages, and a walk of one class.
fn strings_answers(project: &XrefProject, server: &UiServer, class: Option<&str>) -> Vec<Value> {
    let mut answers = vec![project.get(server, "strings?limit=1000")];
    answers.extend(string_pages(project, server, "limit=2"));
    if let Some(class) = class {
        answers.extend(string_pages(
            project,
            server,
            &format!("class={class}&limit=2"),
        ));
    }
    answers
}

/// The strings route answers the same with the index `analyze` built,
/// with no index (it builds one), and with the index `damsel index`
/// builds again.
fn assert_strings_same_in_every_index_state(project: &XrefProject, class: Option<&str>) {
    let server = UiServer::spawn();
    let index = project.index_file();
    assert!(index.is_file(), "analyze builds the index");
    let indexed = strings_answers(project, &server, class);
    project.remove_index();
    assert_eq!(
        strings_answers(project, &server, class),
        indexed,
        "no index"
    );
    assert!(index.is_file(), "the strings route builds the index");
    project.remove_index();
    let report = project.cli(&["--format", "json", "index"]);
    assert!(report.contains("\"rebuilt\""), "{report}");
    assert_eq!(
        strings_answers(project, &server, class),
        indexed,
        "rebuilt index"
    );
}

/// The strings of an analysed Mach-O: each entry has the text at its
/// address, its encoding, length, class and section; the pages walk every
/// string once; `class=` keeps one class; and the answers do not depend on
/// the navigation index.
#[test]
fn ui_project_strings_text_paging_and_class() {
    let bytes = std::fs::read(fixture("objc-sample")).expect("read fixture");
    let image =
        damsel_macho::load_bytes(Some("objc-sample".into()), bytes.clone()).expect("load fixture");
    let project = XrefProject::new("strings-macho", "objc-sample", &bytes);
    let server = UiServer::spawn();

    // The fixture's `__cstring` holds 18 strings, 5 of them format strings.
    let all = project.get(&server, "strings?limit=1000");
    assert_eq!(all["total"], 18, "{all}");
    assert_eq!(all["count"], 18, "{all}");
    assert!(all["next"].is_null(), "{all}");
    let entries = all["strings"].as_array().expect("strings").clone();
    for entry in &entries {
        let address = wire_u64(&entry["address"]);
        let length = entry["length"].as_u64().expect("length") as usize;
        // The text is the bytes at the address, up to their terminator.
        let (_, at) = image
            .bytes_for_virtual_range(address, length + 1)
            .expect("the string's bytes");
        assert_eq!(at[length], 0, "{entry}");
        let text = std::str::from_utf8(&at[..length]).expect("utf8");
        assert_eq!(entry["text"], text, "{entry}");
        assert_eq!(entry["truncated"], false, "{entry}");
        assert_eq!(entry["encoding"], "utf8", "{entry}");
        // The members current clients read stay.
        assert_eq!(entry["kind"], "utf8", "{entry}");
        assert_eq!(entry["object"], format!("string:{address:#x}"), "{entry}");
        assert_eq!(entry["section"], "__TEXT:__cstring", "{entry}");
        assert!(
            entry["class"].is_null() || entry["class"] == "format",
            "{entry}"
        );
    }
    // The default limit is 100: one page holds them all.
    assert_eq!(project.get(&server, "strings"), all);

    // Pages of 5: four pages, every string once, in the same order.
    let pages = string_pages(&project, &server, "limit=5");
    assert_eq!(pages.len(), 4, "{pages:?}");
    assert_eq!(walked_strings(&pages), entries);

    // `class=format` keeps the format strings.
    let formats: Vec<Value> = entries
        .iter()
        .filter(|entry| entry["class"] == "format")
        .cloned()
        .collect();
    assert_eq!(formats.len(), 5);
    let pages = string_pages(&project, &server, "class=format&limit=2");
    assert_eq!(pages.len(), 3, "{pages:?}");
    assert_eq!(pages[0]["total"], 5);
    assert_eq!(walked_strings(&pages), formats);
    let none = project.get(&server, "strings?class=no-such-class");
    assert_eq!(
        none,
        serde_json::json!({ "count": 0, "next": null, "strings": [], "total": 0 })
    );

    // `after` that is not an address is refused.
    let response = server
        .client()
        .get(project.url(&server, "strings?after=nowhere"))
        .send()
        .expect("strings request");
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(parse_json(response)["code"], "invalid_args");

    drop(server);
    assert_strings_same_in_every_index_state(&project, Some("format"));
}

/// The strings of an analysed ELF have their text, read from the file.
#[test]
fn ui_project_strings_elf_text() {
    let bytes = damsel_elf::synth::shared_object();
    let project = XrefProject::new("strings-elf", "libfake.so.1", &bytes);
    let server = UiServer::spawn();

    let all = project.get(&server, "strings?limit=1000");
    let entries = all["strings"].as_array().expect("strings");
    assert!(entries.len() > 2, "{all}");
    assert_eq!(all["total"], entries.len(), "{all}");
    for entry in entries {
        // The fixture maps each address to the same file offset.
        let address = wire_u64(&entry["address"]) as usize;
        let length = entry["length"].as_u64().expect("length") as usize;
        let text = std::str::from_utf8(&bytes[address..address + length]).expect("utf8");
        assert_eq!(entry["text"], text, "{entry}");
        assert_eq!(bytes[address + length], 0, "{entry}");
        assert_eq!(entry["truncated"], false, "{entry}");
        assert_eq!(entry["encoding"], "utf8", "{entry}");
        assert!(entry["class"].is_null(), "{entry}");
        assert!(entry["section"].is_string(), "{entry}");
    }
    let hello = entries
        .iter()
        .find(|entry| entry["text"] == "hello from damsel elf")
        .unwrap_or_else(|| panic!("the `.rodata` string: {all}"));
    assert_eq!(hello["section"], ".rodata", "{hello}");
    assert_eq!(
        walked_strings(&string_pages(&project, &server, "limit=2")),
        *entries
    );

    drop(server);
    assert_strings_same_in_every_index_state(&project, None);
}

/// Where `elf_with_rodata` maps the file.
const RODATA_BASE: u64 = 0x10000;
/// The file offset of `elf_with_rodata`'s `.rodata`.
const RODATA_OFFSET: usize = 0x200;

/// An x86_64 ELF64 shared object with one `PT_LOAD` that maps the whole
/// file at `RODATA_BASE`: a `.text` of one `ret` at offset 0x100 and a
/// `.rodata` of `rodata` at `RODATA_OFFSET`.
fn elf_with_rodata(rodata: &[u8]) -> Vec<u8> {
    let words = |values: &[u64]| -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    };
    // `.text` is name 1, `.rodata` 7, `.shstrtab` 15.
    let shstrtab = b"\0.text\0.rodata\0.shstrtab\0";
    let shstrtab_at = RODATA_OFFSET + rodata.len();
    let headers_at = (shstrtab_at + shstrtab.len()).next_multiple_of(8);
    let loaded = shstrtab_at as u64;
    let mut file = b"\x7fELF\x02\x01\x01\0".to_vec();
    file.extend([0u8; 8]);
    file.extend(3u16.to_le_bytes()); // ET_DYN
    file.extend(62u16.to_le_bytes()); // EM_X86_64
    file.extend(1u32.to_le_bytes());
    file.extend(words(&[RODATA_BASE + 0x100, 64, headers_at as u64])); // entry, phoff, shoff
    file.extend(0u32.to_le_bytes());
    for half in [64u16, 56, 1, 64, 4, 3] {
        file.extend(half.to_le_bytes());
    }
    // PT_LOAD, readable and executable, from the start of the file.
    file.extend(1u32.to_le_bytes());
    file.extend(5u32.to_le_bytes());
    file.extend(words(&[
        0,
        RODATA_BASE,
        RODATA_BASE,
        loaded,
        loaded,
        0x1000,
    ]));
    file.resize(0x100, 0);
    file.push(0xc3); // ret
    file.resize(RODATA_OFFSET, 0);
    file.extend(rodata);
    file.extend(shstrtab);
    file.resize(headers_at, 0);
    let section = |name: u32, kind: u32, fields: [u64; 4]| {
        let mut header = Vec::new();
        header.extend(name.to_le_bytes());
        header.extend(kind.to_le_bytes());
        header.extend(words(&fields)); // flags, address, offset, size
        header.extend(0u32.to_le_bytes()); // link
        header.extend(0u32.to_le_bytes()); // info
        header.extend(words(&[1, 0])); // alignment, entry size
        header
    };
    file.extend([0u8; 64]);
    file.extend(section(1, 1, [6, RODATA_BASE + 0x100, 0x100, 1]));
    file.extend(section(
        7,
        1,
        [
            2,
            RODATA_BASE + RODATA_OFFSET as u64,
            RODATA_OFFSET as u64,
            rodata.len() as u64,
        ],
    ));
    file.extend(section(
        15,
        3,
        [0, 0, shstrtab_at as u64, shstrtab.len() as u64],
    ));
    file
}

/// A string longer than the bound is cut to it and flagged, and `limit`
/// has a default and an upper bound: a larger one is cut to the bound.
#[test]
fn ui_project_strings_long_text_and_limit_bound() {
    // One string of 1500 characters, then 1100 short ones.
    let long: String = (0..1500)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    let mut rodata = long.as_bytes().to_vec();
    rodata.push(0);
    for i in 0..1100 {
        rodata.extend(format!("s{i:04}").as_bytes());
        rodata.push(0);
    }
    let project = XrefProject::new("strings-long", "long-strings.so", &elf_with_rodata(&rodata));
    let server = UiServer::spawn();

    let first = project.get(&server, "strings?limit=1");
    assert_eq!(first["total"], 1101, "{first}");
    let entry = &first["strings"][0];
    assert_eq!(
        wire_u64(&entry["address"]),
        RODATA_BASE + RODATA_OFFSET as u64,
        "{entry}"
    );
    assert_eq!(entry["length"], 1500, "{entry}");
    assert_eq!(entry["text"], long[..1024], "{entry}");
    assert_eq!(entry["truncated"], true, "{entry}");
    assert_eq!(entry["section"], ".rodata", "{entry}");
    let second = project.get(
        &server,
        &format!(
            "strings?limit=1&after={}",
            entry["address"].as_str().unwrap()
        ),
    );
    assert_eq!(second["strings"][0]["text"], "s0000", "{second}");
    assert_eq!(second["strings"][0]["truncated"], false, "{second}");

    // The default page is 100 strings.
    let page = project.get(&server, "strings");
    assert_eq!(page["count"], 100, "{page}");
    assert_eq!(page["next"], page["strings"][99]["address"], "{page}");
    // A limit over 1000 is cut to 1000.
    let page = project.get(&server, "strings?limit=5000");
    assert_eq!(page["count"], 1000, "{page}");
    assert_eq!(page["total"], 1101, "{page}");
    assert_eq!(page["next"], page["strings"][999]["address"], "{page}");
    let pages = string_pages(&project, &server, "limit=5000");
    assert_eq!(pages.len(), 2);
    let entries = walked_strings(&pages);
    assert_eq!(entries[1100]["text"], "s1099");

    drop(server);
    assert_strings_same_in_every_index_state(&project, None);
}

/// Every page of the callgraph route for `query`, from the first page on,
/// following `next` until it is null.
fn callgraph_pages(project: &XrefProject, server: &UiServer, query: &str) -> Vec<Value> {
    let mut pages: Vec<Value> = Vec::new();
    let mut route = format!("callgraph?{query}");
    loop {
        let page = project.get(server, &route);
        let next = page["next"].clone();
        pages.push(page);
        match next.as_str() {
            Some(after) => route = format!("callgraph?{query}&after={after}"),
            None => {
                assert!(next.is_null(), "`next` is an address or null: {next}");
                return pages;
            }
        }
        assert!(pages.len() < 10_000, "the pages do not end");
    }
}

/// The edges of `pages`, checked as one walk: every page names the same
/// function and says the same `total` and `unresolved`, counts its edges,
/// ends with its `next`, and the addresses only go up, so the walk visits
/// each of the `total` edges once.
fn walked_edges(pages: &[Value]) -> Vec<Value> {
    let first = &pages[0];
    let total = first["total"]
        .as_u64()
        .unwrap_or_else(|| panic!("`total` is a count: {first}"));
    let mut edges: Vec<Value> = Vec::new();
    for page in pages {
        for member in ["function", "dir", "total", "unresolved"] {
            assert_eq!(page[member], first[member], "{member}: {page}");
        }
        let page_edges = page["edges"].as_array().expect("edges");
        assert_eq!(page["count"], page_edges.len(), "{page}");
        if !page["next"].is_null() {
            assert_eq!(
                page["next"],
                page_edges.last().expect("a full page")["address"]
            );
        }
        edges.extend(page_edges.iter().cloned());
    }
    let addresses: Vec<u64> = edges
        .iter()
        .map(|edge| wire_u64(&edge["address"]))
        .collect();
    assert!(
        addresses.windows(2).all(|pair| pair[0] < pair[1]),
        "addresses go up: {addresses:x?}"
    );
    assert_eq!(edges.len() as u64, total, "the walk visits every edge");
    edges
}

/// What the callgraph route says about a project: for every function of
/// the functions route and every function an edge names, the callers and
/// the callees, in one page and in pages of one edge. Checks that the two
/// directions agree: B is a callee of A, with some calls and sites, when
/// and only when A is a caller of B with the same calls and sites.
fn callgraph_answers(project: &XrefProject, server: &UiServer) -> Vec<Value> {
    let functions = project.get(server, "functions?limit=100000");
    let mut queue: std::collections::VecDeque<String> = functions["functions"]
        .as_array()
        .expect("functions")
        .iter()
        .map(|function| function["address"].as_str().expect("address").to_string())
        .collect();
    let mut seen: std::collections::BTreeSet<String> = queue.iter().cloned().collect();
    let mut graph = std::collections::BTreeMap::new();
    let mut answers = Vec::new();
    while let Some(function) = queue.pop_front() {
        for dir in ["callers", "callees"] {
            let whole = project.get(
                server,
                &format!("callgraph?fn={function}&dir={dir}&limit=1000"),
            );
            assert_eq!(whole["function"]["address"], function.as_str(), "{whole}");
            let pages =
                callgraph_pages(project, server, &format!("fn={function}&dir={dir}&limit=1"));
            let edges = walked_edges(&pages);
            assert_eq!(whole["edges"].as_array(), Some(&edges), "{whole}");
            for edge in &edges {
                let address = edge["address"].as_str().expect("address").to_string();
                assert!(
                    edge["calls"].as_u64().is_some_and(|calls| calls > 0),
                    "{edge}"
                );
                if seen.insert(address.clone()) {
                    queue.push_back(address);
                }
            }
            graph.insert((function.clone(), dir), edges);
            answers.push(whole);
            answers.extend(pages);
        }
    }
    for ((function, dir), edges) in &graph {
        let other = if *dir == "callers" {
            "callees"
        } else {
            "callers"
        };
        for edge in edges {
            let address = edge["address"].as_str().expect("address").to_string();
            let back = graph[&(address.clone(), other)]
                .iter()
                .find(|back| back["address"] == function.as_str())
                .unwrap_or_else(|| panic!("{dir} of {function} has {address}, not the reverse"));
            assert_eq!(back["calls"], edge["calls"], "{function} {dir} {address}");
            assert_eq!(back["sites"], edge["sites"], "{function} {dir} {address}");
        }
    }
    answers
}

/// The callgraph route answers the same with the index `analyze` built,
/// with no index (it builds one), and with the index `damsel index`
/// builds again.
fn assert_callgraph_same_in_every_index_state(project: &XrefProject) -> Vec<Value> {
    let server = UiServer::spawn();
    let index = project.index_file();
    assert!(index.is_file(), "analyze builds the index");
    let indexed = callgraph_answers(project, &server);
    project.remove_index();
    assert_eq!(callgraph_answers(project, &server), indexed, "no index");
    assert!(index.is_file(), "the callgraph route builds the index");
    project.remove_index();
    let report = project.cli(&["--format", "json", "index"]);
    assert!(report.contains("\"rebuilt\""), "{report}");
    assert_eq!(
        callgraph_answers(project, &server),
        indexed,
        "rebuilt index"
    );
    indexed
}

/// The callers and callees of the functions of an analysed Mach-O: a
/// call into a stub names the stub's address with no name, the stub's
/// callers answer like any function's, a rename names the function in
/// every answer, and an address that is no function start is refused.
#[test]
fn ui_project_callgraph_macho() {
    let project = XrefProject::new(
        "callgraph-macho",
        "arm64-symbolized",
        &std::fs::read(fixture("arm64-symbolized")).expect("read fixture"),
    );
    let server = UiServer::spawn();
    let callgraph = |query: &str| {
        let response = server
            .client()
            .get(project.url(&server, &format!("callgraph?{query}")))
            .send()
            .expect("callgraph request");
        (response.status().as_u16(), parse_json(response))
    };

    // `_main` calls `_puts` through its stub at 0x1000004f4, which is no
    // function of the project, and `_exported_sum`.
    let main_callees = serde_json::json!({
        "function": { "address": "0x1000004b8", "name": "_main" },
        "dir": "callees",
        "edges": [
            { "address": "0x100000460", "name": "_exported_sum", "calls": 1, "sites": ["0x1000004dc"] },
            { "address": "0x1000004f4", "name": null, "calls": 1, "sites": ["0x1000004d0"] },
        ],
        "count": 2,
        "total": 2,
        "next": null,
        "unresolved": 0,
    });
    assert_eq!(callgraph("fn=_main&dir=callees"), (200, main_callees));
    let stub_callers = serde_json::json!({
        "function": { "address": "0x1000004f4", "name": null },
        "dir": "callers",
        "edges": [
            { "address": "0x1000004b8", "name": "_main", "calls": 1, "sites": ["0x1000004d0"] },
        ],
        "count": 1,
        "total": 1,
        "next": null,
        "unresolved": 0,
    });
    assert_eq!(callgraph("fn=0x1000004f4&dir=callers"), (200, stub_callers));
    let (status, main_callers) = callgraph("fn=_main&dir=callers");
    assert_eq!(status, 200, "{main_callers}");
    assert_eq!(main_callers["total"], 0, "{main_callers}");
    assert_eq!(main_callers["next"], Value::Null, "{main_callers}");

    // Past the stub's first instruction there is no function start.
    let (status, body) = callgraph("fn=0x1000004f8&dir=callers");
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["code"], "function_not_found", "{body}");

    // A rename names the function in the answers; the function is found
    // by its new name and by its symbol name.
    let rename = |function: &str, value: &str| {
        let response = server
            .client()
            .post(project.url(&server, "annotations"))
            .json(&serde_json::json!({ "function": function, "kind": "rename", "value": value }))
            .send()
            .expect("annotation request");
        assert!(response.status().is_success(), "{response:?}");
    };
    rename("_helper", "sum_helper");
    let helper = serde_json::json!({ "address": "0x1000004a0", "name": "sum_helper" });
    let expected = serde_json::json!({
        "function": helper,
        "dir": "callers",
        "edges": [
            { "address": "0x100000460", "name": "_exported_sum", "calls": 1, "sites": ["0x100000488"] },
        ],
        "count": 1,
        "total": 1,
        "next": null,
        "unresolved": 0,
    });
    let renamed = || {
        let (status, callees) = callgraph("fn=_exported_sum&dir=callees");
        assert_eq!(status, 200, "{callees}");
        assert_eq!(
            callees["edges"][0],
            serde_json::json!({ "address": "0x1000004a0", "name": "sum_helper", "calls": 1, "sites": ["0x100000488"] })
        );
        assert_eq!(
            callgraph("fn=sum_helper&dir=callers"),
            (200, expected.clone())
        );
        assert_eq!(callgraph("fn=_helper&dir=callers"), (200, expected.clone()));
        assert_eq!(
            callgraph("fn=0x1000004a0&dir=callers"),
            (200, expected.clone())
        );
    };
    renamed();
    project.remove_index();
    renamed();

    // A name that two functions have is refused, not guessed.
    rename("_main", "sum_helper");
    let (status, body) = callgraph("fn=sum_helper&dir=callers");
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], "ambiguous_function", "{body}");
}

/// The callgraph answers of two analysed Mach-O projects are the same in
/// every state of the navigation index, and the two directions agree.
#[test]
fn ui_project_callgraph_same_in_every_index_state() {
    for (tag, name) in [
        ("callgraph-states", "arm64-symbolized"),
        ("callgraph-states-objc", "objc-sample"),
    ] {
        let project = XrefProject::new(
            tag,
            name,
            &std::fs::read(fixture(name)).expect("read fixture"),
        );
        let answers = assert_callgraph_same_in_every_index_state(&project);
        assert!(
            answers
                .iter()
                .any(|answer| answer["total"].as_u64() > Some(1)),
            "{name}: some function has more than one edge"
        );
    }
}

/// The names of a fuzzy answer's `member` rows, with their ranges.
fn fuzzy_names(answer: &Value, member: &str) -> Vec<(String, Value)> {
    answer[member]
        .as_array()
        .unwrap_or_else(|| panic!("`{member}` is a list: {answer}"))
        .iter()
        .map(|row| {
            assert!(row["score"].is_i64(), "{row}");
            (
                row["name"].as_str().expect("name").to_string(),
                row["ranges"].clone(),
            )
        })
        .collect()
}

/// `mode=fuzzy` on a Mach-O: the image route ranks the image's symbols
/// and the project search route ranks the project's functions and
/// imports, with the same answer whether the navigation index is
/// current, missing or rebuilt. A leading `_` does not keep a name from
/// being an exact or prefix match.
#[test]
fn ui_symbols_fuzzy_mach_o() {
    let server = UiServer::spawn();
    let client = server.client();
    let upload = upload_fixture(&client, &server, "arm64-symbolized");
    let image_id = upload["imageId"].as_str().expect("image id");
    let symbols = |query: &str| {
        let response = client
            .get(format!(
                "{}/api/images/{image_id}/symbols?{query}",
                server.base_url
            ))
            .send()
            .expect("symbols request");
        assert!(response.status().is_success(), "{query}: {response:?}");
        parse_json(response)
    };
    let answer = symbols("q=hlp&mode=fuzzy");
    assert_eq!(
        fuzzy_names(&answer, "symbols"),
        [("_helper".to_string(), serde_json::json!([[1, 2], [3, 5]]))],
        "{answer}"
    );
    let answer = symbols("q=main&mode=fuzzy");
    assert_eq!(
        fuzzy_names(&answer, "symbols")[0],
        ("_main".to_string(), serde_json::json!([[1, 5]])),
        "{answer}"
    );

    let project = XrefProject::new(
        "fuzzy-macho",
        "arm64-symbolized",
        &std::fs::read(fixture("arm64-symbolized")).expect("read fixture"),
    );
    let answers = || {
        ["search?q=m&mode=fuzzy", "search?q=pts&mode=fuzzy"]
            .map(|route| project.get(&server, route))
    };
    let indexed = answers();
    let names: Vec<String> = fuzzy_names(&indexed[0], "results")
        .into_iter()
        .map(|row| row.0)
        .collect();
    assert_eq!(
        names,
        ["_main", "__mh_execute_header", "_exported_sum"],
        "{}",
        indexed[0]
    );
    assert_eq!(indexed[0]["results"][0]["kind"], "function");
    assert_eq!(indexed[0]["results"][0]["address"], "0x1000004b8");
    // `_puts` (a run after `_`) before the scattered `_exported_sum`.
    assert_eq!(
        indexed[1]["results"][0],
        serde_json::json!({
            "kind": "import", "name": "_puts", "address": null,
            "score": indexed[1]["results"][0]["score"], "ranges": [[1, 2], [3, 5]],
        })
    );
    assert_eq!(
        fuzzy_names(&indexed[1], "results")[1],
        (
            "_exported_sum".to_string(),
            serde_json::json!([[3, 4], [6, 7], [10, 11]])
        ),
        "{}",
        indexed[1]
    );
    assert_eq!(indexed[1]["total"], 2, "{}", indexed[1]);
    assert_eq!(indexed[1]["truncated"], false, "{}", indexed[1]);
    assert_eq!(answer["truncated"], false, "{answer}");
    project.remove_index();
    assert_eq!(answers(), indexed, "no index");
    assert!(project.index_file().is_file(), "the route builds the index");
    project.remove_index();
    let report = project.cli(&["--format", "json", "index"]);
    assert!(report.contains("\"rebuilt\""), "{report}");
    assert_eq!(answers(), indexed, "rebuilt index");
}
