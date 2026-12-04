//! Access-control and robustness checks for the local `damsel ui` server.
//! Every test talks to a really started server over its HTTP routes.

use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response, multipart};
use reqwest::header::{HOST, HeaderMap, HeaderValue, ORIGIN};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const TOKEN_HEADER: &str = "x-damsel-token";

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
    port: u16,
    token: Option<String>,
}

impl Drop for UiServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl UiServer {
    /// Start `damsel-cli ui` and read its start-up line. The printed URL
    /// may carry the session token as `#token=...`.
    fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
            .args(["ui", "--no-open", "--port", "0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn ui server");
        let mut line = String::new();
        BufReader::new(child.stdout.take().expect("stdout pipe"))
            .read_line(&mut line)
            .expect("read ui server line");
        let printed = line.split_whitespace().last().expect("ui server url");
        let (base, fragment) = printed.split_once('#').unwrap_or((printed, ""));
        let base_url = base.trim_end_matches('/').to_string();
        let token = fragment.strip_prefix("token=").map(str::to_string);
        let port = base_url
            .rsplit(':')
            .next()
            .and_then(|port| port.parse().ok())
            .expect("ui server port");
        let server = Self {
            child,
            base_url,
            port,
            token,
        };
        server.wait_until_ready();
        server
    }

    fn wait_until_ready(&self) {
        let client = plain_client();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !client
            .get(&self.base_url)
            .send()
            .is_ok_and(|response| response.status().is_success())
        {
            assert!(Instant::now() < deadline, "ui server did not become ready");
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// A client that sends what the real UI clients send.
    fn client(&self) -> Client {
        let mut headers = HeaderMap::new();
        if let Some(token) = &self.token {
            headers.insert(TOKEN_HEADER, HeaderValue::from_str(token).expect("token"));
        }
        Client::builder()
            .timeout(Duration::from_secs(10))
            .default_headers(headers)
            .build()
            .expect("http client")
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }
}

/// A client that sends no session token.
fn plain_client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("http client")
}

fn upload_request(client: &Client, server: &UiServer, bytes: Vec<u8>) -> RequestBuilder {
    let form =
        multipart::Form::new().part("file", multipart::Part::bytes(bytes).file_name("upload"));
    client.post(server.url("/api/images")).multipart(form)
}

fn fixture_bytes(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).expect("read fixture")
}

/// Upload with the legitimate client and return the assigned image id.
/// Ids are sequential from 1, so the id shows how many uploads the
/// server accepted before this one.
fn legitimate_upload(server: &UiServer, bytes: Vec<u8>) -> String {
    let response = upload_request(&server.client(), server, bytes)
        .send()
        .expect("upload");
    assert_eq!(response.status(), StatusCode::OK, "legitimate upload");
    json_body(response)["imageId"]
        .as_str()
        .expect("image id")
        .to_string()
}

fn json_body(response: Response) -> Value {
    response.json().expect("json body")
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("damsel-ui-sec-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// Run `damsel analyze` on a copy of a fixture and return the project
/// directory (`<binary>.damsel`).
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

/// Percent-encode a value as one URL path segment.
fn encode_segment(raw: &str) -> String {
    raw.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn project_url(server: &UiServer, project: &Path, route: &str) -> String {
    server.url(&format!(
        "/api/projects/{}/{route}",
        encode_segment(&project.display().to_string())
    ))
}

/// A thin arm64 Mach-O whose `__TEXT,__text` section holds
/// `instruction_count` instructions (NOPs, then one RET).
fn macho_with_large_text(instruction_count: usize) -> Vec<u8> {
    const TEXT_OFFSET: usize = 0x1000;
    const VM_BASE: u64 = 0x1_0000_0000;
    let text_size = instruction_count * 4;
    let file_size = (TEXT_OFFSET + text_size) as u64;
    let mut commands = Vec::new();
    // LC_SEGMENT_64 __TEXT with one section.
    commands.extend(0x19_u32.to_le_bytes());
    commands.extend((72_u32 + 80).to_le_bytes());
    commands.extend(*b"__TEXT\0\0\0\0\0\0\0\0\0\0");
    commands.extend(VM_BASE.to_le_bytes());
    commands.extend(file_size.to_le_bytes());
    commands.extend(0_u64.to_le_bytes());
    commands.extend(file_size.to_le_bytes());
    commands.extend(5_u32.to_le_bytes()); // maxprot r-x
    commands.extend(5_u32.to_le_bytes()); // initprot r-x
    commands.extend(1_u32.to_le_bytes()); // nsects
    commands.extend(0_u32.to_le_bytes()); // flags
    // section_64 __text.
    commands.extend(*b"__text\0\0\0\0\0\0\0\0\0\0");
    commands.extend(*b"__TEXT\0\0\0\0\0\0\0\0\0\0");
    commands.extend((VM_BASE + TEXT_OFFSET as u64).to_le_bytes());
    commands.extend((text_size as u64).to_le_bytes());
    commands.extend((TEXT_OFFSET as u32).to_le_bytes());
    commands.extend(2_u32.to_le_bytes()); // align 2^2
    commands.extend([0_u8; 8]); // reloff, nreloc
    commands.extend(0x8000_0400_u32.to_le_bytes()); // pure + some instructions
    commands.extend([0_u8; 12]); // reserved1..3

    let mut bytes = Vec::with_capacity(file_size as usize);
    bytes.extend(0xfeed_facf_u32.to_le_bytes()); // MH_MAGIC_64
    bytes.extend(0x0100_000c_u32.to_le_bytes()); // CPU_TYPE_ARM64
    bytes.extend(0_u32.to_le_bytes()); // subtype
    bytes.extend(2_u32.to_le_bytes()); // MH_EXECUTE
    bytes.extend(1_u32.to_le_bytes()); // ncmds
    bytes.extend((commands.len() as u32).to_le_bytes());
    bytes.extend([0_u8; 8]); // flags, reserved
    bytes.extend(commands);
    bytes.resize(TEXT_OFFSET, 0);
    for _ in 1..instruction_count {
        bytes.extend(0xd503_201f_u32.to_le_bytes()); // nop
    }
    bytes.extend(0xd65f_03c0_u32.to_le_bytes()); // ret
    bytes
}

/// CLI-D01: a request that names a host other than this server's
/// loopback address is refused before it reaches a route.
#[test]
fn foreign_host_rejected() {
    let server = UiServer::spawn();
    let client = server.client();
    let foreign = format!("evil.example:{}", server.port);

    let page = client
        .get(server.url("/"))
        .header(HOST, &foreign)
        .send()
        .expect("page with foreign host");
    assert_eq!(
        page.status(),
        StatusCode::FORBIDDEN,
        "page with foreign host"
    );

    let upload = upload_request(&client, &server, fixture_bytes("semantic-switch"))
        .header(HOST, &foreign)
        .send()
        .expect("upload with foreign host");
    assert_eq!(
        upload.status(),
        StatusCode::FORBIDDEN,
        "upload with foreign host"
    );

    // No side effect: the next legitimate upload is the first one stored.
    assert_eq!(
        legitimate_upload(&server, fixture_bytes("semantic-switch")),
        "1"
    );

    for host in [
        format!("127.0.0.1:{}", server.port),
        format!("localhost:{}", server.port),
    ] {
        let page = client
            .get(server.url("/"))
            .header(HOST, &host)
            .send()
            .expect("page with loopback host");
        assert_eq!(page.status(), StatusCode::OK, "page with Host {host}");
    }
}

/// CLI-D01: a request from another web origin is refused, and the
/// server grants no cross-origin access.
#[test]
fn cross_origin_request_rejected() {
    let server = UiServer::spawn();
    let client = server.client();

    let upload = upload_request(&client, &server, fixture_bytes("semantic-switch"))
        .header(ORIGIN, "https://evil.example")
        .send()
        .expect("cross-origin upload");
    assert_eq!(
        upload.status(),
        StatusCode::FORBIDDEN,
        "cross-origin upload"
    );
    assert!(
        upload
            .headers()
            .get("access-control-allow-origin")
            .is_none()
    );

    let preflight = client
        .request(reqwest::Method::OPTIONS, server.url("/api/images"))
        .header(ORIGIN, "https://evil.example")
        .header("access-control-request-method", "POST")
        .header("access-control-request-headers", TOKEN_HEADER)
        .send()
        .expect("preflight");
    assert!(
        !preflight.status().is_success(),
        "preflight must not succeed"
    );
    assert!(
        preflight
            .headers()
            .get("access-control-allow-origin")
            .is_none()
    );

    assert_eq!(
        legitimate_upload(&server, fixture_bytes("semantic-switch")),
        "1"
    );

    // The page's own origin is accepted.
    let same_origin = upload_request(&client, &server, fixture_bytes("semantic-switch"))
        .header(ORIGIN, server.base_url.as_str())
        .send()
        .expect("same-origin upload");
    assert_eq!(same_origin.status(), StatusCode::OK, "same-origin upload");
}

/// CLI-D01: every API route needs the per-launch session token; the
/// static page does not.
#[test]
fn missing_token_rejected() {
    let server = UiServer::spawn();
    let anonymous = plain_client();

    let upload = upload_request(&anonymous, &server, fixture_bytes("semantic-switch"))
        .send()
        .expect("upload without token");
    assert_eq!(
        upload.status(),
        StatusCode::UNAUTHORIZED,
        "upload without token"
    );

    let token = server.token.clone().expect("printed URL carries a token");
    let wrong: String = token
        .chars()
        .map(|c| if c == '0' { '1' } else { '0' })
        .collect();
    let upload = upload_request(&anonymous, &server, fixture_bytes("semantic-switch"))
        .header(TOKEN_HEADER, wrong)
        .send()
        .expect("upload with wrong token");
    assert_eq!(
        upload.status(),
        StatusCode::UNAUTHORIZED,
        "upload with wrong token"
    );

    // No side effect: the next legitimate upload is the first one stored.
    assert_eq!(
        legitimate_upload(&server, fixture_bytes("semantic-switch")),
        "1"
    );

    let symbols = anonymous
        .get(server.url("/api/images/1/symbols?q=main"))
        .send()
        .expect("symbols without token");
    assert_eq!(symbols.status(), StatusCode::UNAUTHORIZED);
    let symbols = server
        .client()
        .get(server.url("/api/images/1/symbols?q=main"))
        .send()
        .expect("symbols with token");
    assert_eq!(symbols.status(), StatusCode::OK);

    for path in ["/", "/app.js", "/styles.css"] {
        let asset = anonymous
            .get(server.url(path))
            .send()
            .expect("static asset");
        assert_eq!(
            asset.status(),
            StatusCode::OK,
            "static {path} needs no token"
        );
    }
}

/// CLI-D04: an id that is not an analysed project gets one fixed 404
/// that does not echo the path and does not say why it failed.
#[test]
fn unknown_project_is_uniform_404() {
    let server = UiServer::spawn();
    let client = server.client();
    let dir = temp_dir("projects");

    let missing = dir.join("missing.damsel");
    let unopenable = dir.join("unopenable.damsel");
    std::fs::create_dir_all(&unopenable).expect("unopenable dir");
    std::fs::write(unopenable.join("project.db"), b"not a database").expect("write db");
    // A plain binary next to a non-project id must not be loaded.
    std::fs::copy(fixture("arm64-symbolized"), dir.join("plain")).expect("copy binary");
    let sibling = dir.join("plain.damsel");
    // Nor when the id only holds a file named `project.db` that is not one.
    std::fs::copy(fixture("arm64-symbolized"), dir.join("fake")).expect("copy binary");
    let fake = dir.join("fake.damsel");
    std::fs::create_dir_all(&fake).expect("fake dir");
    std::fs::write(fake.join("project.db"), b"not a database").expect("write db");

    let mut bodies = Vec::new();
    for (project, route) in [
        (&missing, "functions"),
        (&unopenable, "functions"),
        (&unopenable, "xrefs?to=0x1"),
        (&unopenable, "strings"),
        (&sibling, "pseudocode/_main"),
        (&sibling, "cfg/_main"),
        (&fake, "pseudocode/_main"),
        (&fake, "cfg/_main"),
    ] {
        let response = client
            .get(project_url(&server, project, route))
            .send()
            .expect("project request");
        let status = response.status();
        let body = response.text().expect("body");
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "{route} on {}: {body}",
            project.display()
        );
        assert!(
            !body.contains(&dir.display().to_string()),
            "body echoes the path: {body}"
        );
        bodies.push(body);
    }
    assert!(
        bodies.iter().all(|body| body == &bodies[0]),
        "error bodies differ: {bodies:#?}"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&bodies[0]).expect("json")["code"],
        "project_not_found"
    );

    let project = analyze_fixture(&dir, "arm64-symbolized");
    let functions = client
        .get(project_url(&server, &project, "functions"))
        .send()
        .expect("functions");
    assert_eq!(functions.status(), StatusCode::OK);
    assert!(json_body(functions)["count"].as_u64().unwrap_or(0) > 0);
}

/// CLI-D12: an `0x` target is always hex, also when its digits are 0-9.
#[test]
fn xrefs_to_parses_hex() {
    let server = UiServer::spawn();
    let client = server.client();
    let dir = temp_dir("xrefs");
    let project = analyze_fixture(&dir, "arm64-symbolized");

    // 0x100000460 is a call target in this fixture (decimal 4294968416).
    let hex = json_body(
        client
            .get(project_url(&server, &project, "xrefs?to=0x100000460"))
            .send()
            .expect("hex target"),
    );
    let decimal = json_body(
        client
            .get(project_url(&server, &project, "xrefs?to=4294968416"))
            .send()
            .expect("decimal target"),
    );
    assert!(decimal["count"].as_u64().unwrap_or(0) >= 1, "{decimal}");
    assert_eq!(hex, decimal, "hex and decimal spellings of one address");
}

/// WEB-D01: the functions panel must not build rows from binary-controlled
/// names with HTML string interpolation.
#[test]
fn functions_panel_escapes_names() {
    let server = UiServer::spawn();
    let js = plain_client()
        .get(server.url("/app.js"))
        .send()
        .expect("app.js")
        .text()
        .expect("app.js body");
    let start = js
        .find("// --- The functions of the bound project")
        .expect("functions panel");
    let end = js[start + 1..]
        .find("\n// --- ")
        .map_or(js.len(), |offset| start + 1 + offset);
    let panel = &js[start..end];
    assert!(
        !panel.contains("innerHTML") && !panel.contains("insertAdjacentHTML"),
        "panel builds markup from text"
    );
    assert!(
        !panel.contains("${f.name") && !panel.contains("${f.address"),
        "panel interpolates function fields into HTML"
    );
    assert!(panel.contains("name.textContent = parts.name"), "{panel}");
}

/// WEB-D09: a section request without a window bound returns one capped
/// page with a continuation address, not the whole section.
#[test]
fn section_disasm_is_capped() {
    const CAP: u64 = 4096;
    let server = UiServer::spawn();
    let client = server.client();
    let image_id = legitimate_upload(&server, macho_with_large_text(10_000));
    let disasm = |window: Value| {
        let response = client
            .post(server.url(&format!("/api/images/{image_id}/disasm")))
            .json(&json!({
                "target": { "kind": "section", "value": "__TEXT:__text" },
                "window": window,
            }))
            .send()
            .expect("disasm");
        assert_eq!(response.status(), StatusCode::OK, "window {window}");
        json_body(response)
    };

    let page = disasm(json!({ "limit": null }));
    assert_eq!(page["instruction_count"].as_u64(), Some(CAP), "limit null");
    assert_eq!(page["stop_reason"], "InstructionLimitReached");
    // 64-bit values travel as exact `"0x..."` strings on the GUI routes.
    let wire_u64 = |value: &Value| {
        let digits = value
            .as_str()
            .and_then(|text| text.strip_prefix("0x"))
            .unwrap_or_else(|| panic!("expected a hex string, got {value}"));
        u64::from_str_radix(digits, 16).expect("hex digits")
    };
    let start = wire_u64(&page["start_address"]);
    assert_eq!(
        wire_u64(&page["end_address"]),
        start + CAP * 4,
        "end_address is the next decode address"
    );

    for window in [
        json!({ "limit": 1_000_000 }),
        json!({ "bytes": 1_000_000 }),
        json!({ "to": start + 1_000_000 }),
    ] {
        let page = disasm(window.clone());
        let count = page["instruction_count"].as_u64().expect("count");
        assert!(
            count <= CAP,
            "window {window} returned {count} instructions"
        );
    }

    // A bounded request inside the cap is unchanged.
    assert_eq!(disasm(json!({ "limit": 8 }))["instruction_count"], 8);
}

/// A function too large to decompile in a moment is refused. The server
/// answers one request at a time, and the cost of rendering grows much
/// faster than the function (#277), so one such request would keep every
/// other one waiting.
#[test]
fn branch_dense_function_is_refused() {
    let server = UiServer::spawn();
    let client = server.client();
    // 20000 times `cbz x0, <the next instruction>`: a block each.
    let mut bytes = macho_with_large_text(20_000);
    for word in bytes[0x1000..].chunks_exact_mut(4) {
        word.copy_from_slice(&0xb400_0020_u32.to_le_bytes());
    }
    let image_id = legitimate_upload(&server, bytes);
    for route in ["decompile", "cfg"] {
        let started = Instant::now();
        let response = client
            .post(server.url(&format!("/api/images/{image_id}/{route}")))
            .json(&json!({ "target": { "kind": "address", "value": "0x100001000" } }))
            .send()
            .expect(route);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{route}: answered after {:?}",
            started.elapsed()
        );
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{route}");
        let body = json_body(response);
        assert_eq!(body["code"], "function_too_large", "{route}: {body}");
        let session = client
            .get(server.url("/api/session"))
            .send()
            .expect("session");
        assert_eq!(session.status(), StatusCode::OK, "after {route}");
    }
}

/// WEB-D16: error responses must not leak memory. A leaked error code
/// costs one small heap block (16 to 32 bytes), so 50k errors grow the
/// server by at least 800 KiB; without the leak the growth stays near zero.
#[test]
fn error_responses_do_not_leak_memory() {
    const REQUESTS: usize = 50_000;
    let server = UiServer::spawn();
    let client = server.client();
    let dir = temp_dir("leak");
    let project = analyze_fixture(&dir, "arm64-symbolized");
    // An analysed project with no `q` is a 400 from the error helpers.
    let url = project_url(&server, &project, "search");
    let pid = server.child.id().to_string();
    let rss_kib = || -> u64 {
        let output = Command::new("ps")
            .args(["-o", "rss=", "-p", &pid])
            .output()
            .expect("run ps");
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .expect("rss value")
    };
    let hammer = |count: usize| {
        for _ in 0..count {
            let response = client.get(&url).send().expect("error request");
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        }
    };

    hammer(5_000);
    let before = rss_kib();
    hammer(REQUESTS);
    let growth = rss_kib().saturating_sub(before);
    assert!(
        growth < 512,
        "server grew by {growth} KiB over {REQUESTS} error responses"
    );
}
