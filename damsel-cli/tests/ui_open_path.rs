//! `POST /api/images/open` (#443): the server opens a local file by its
//! path and answers what an upload answers. Every test talks to a really
//! started server over HTTP.

use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response, multipart};
use reqwest::header::{CONTENT_TYPE, HOST, HeaderMap, HeaderValue, ORIGIN};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const TOKEN_HEADER: &str = "x-damsel-token";

/// The file size the server opens: a copy of the constant in
/// `damsel-cli/src/ui/open_path.rs`.
const MAX_OPEN_BYTES: u64 = 1 << 30;
/// The size the upload route takes: `MAX_UPLOAD_BYTES` in `ui.rs`.
const MAX_UPLOAD_BYTES: usize = 128 * 1024 * 1024;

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
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn ui server");
        let mut line = String::new();
        BufReader::new(child.stdout.take().expect("stdout pipe"))
            .read_line(&mut line)
            .expect("read ui server line");
        let printed = line.split_whitespace().last().expect("ui server url");
        let (base, fragment) = printed.split_once('#').expect("token in the url");
        let base_url = base.trim_end_matches('/').to_string();
        let token = fragment
            .strip_prefix("token=")
            .expect("token fragment")
            .to_string();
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

    /// A client that sends the session token like the real UI clients.
    fn client(&self) -> Client {
        let mut headers = HeaderMap::new();
        headers.insert(
            TOKEN_HEADER,
            HeaderValue::from_str(&self.token).expect("token"),
        );
        Client::builder()
            .timeout(Duration::from_secs(60))
            .default_headers(headers)
            .build()
            .expect("http client")
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    fn alive(&mut self) -> bool {
        self.child.try_wait().expect("child status").is_none()
    }
}

fn plain_client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("http client")
}

/// A scratch directory, removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        // Tests run side by side: each directory is its own.
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "damsel-ui-open-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch directory");
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// A copy of a fixture binary in this directory.
    fn copy_fixture(&self, name: &str) -> PathBuf {
        let target = self.path(name);
        std::fs::copy(fixture(name), &target).expect("copy fixture");
        target
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn json_body(response: Response) -> Value {
    response.json().expect("json body")
}

fn path_text(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 path")
}

fn open_request(client: &Client, server: &UiServer, path: &str) -> RequestBuilder {
    client
        .post(server.url("/api/images/open"))
        .json(&json!({ "path": path }))
}

/// Open `path` with the legitimate client.
fn open(server: &UiServer, path: &Path) -> Response {
    open_request(&server.client(), server, path_text(path))
        .send()
        .expect("open request")
}

/// Open a path that must open, and return the answer.
fn open_ok(server: &UiServer, path: &Path) -> Value {
    let response = open(server, path);
    let status = response.status();
    let body = json_body(response);
    assert_eq!(status, StatusCode::OK, "open {path:?}: {body}");
    body
}

fn try_upload(server: &UiServer, name: &str, bytes: Vec<u8>) -> Result<Response, reqwest::Error> {
    let form = multipart::Form::new().part(
        "file",
        multipart::Part::bytes(bytes).file_name(name.to_string()),
    );
    server
        .client()
        .post(server.url("/api/images"))
        .multipart(form)
        .send()
}

fn upload(server: &UiServer, name: &str, bytes: Vec<u8>) -> Response {
    try_upload(server, name, bytes).expect("upload")
}

fn disasm(server: &UiServer, image_id: &str) -> Response {
    server
        .client()
        .post(server.url(&format!("/api/images/{image_id}/disasm")))
        .json(&json!({
            "target": { "kind": "section", "value": "__TEXT:__text" },
            "window": { "limit": 16 },
            "options": { "includeAnnotations": true, "includeValueFlow": true, "includeAnalysis": true },
        }))
        .send()
        .expect("disasm request")
}

fn image_id(answer: &Value) -> String {
    answer["imageId"].as_str().expect("image id").to_string()
}

/// A refused open stores nothing: the next image the server holds is the
/// first one.
fn assert_nothing_stored(server: &UiServer) {
    let scratch = Scratch::new("nothing-stored");
    let answer = open_ok(server, &scratch.copy_fixture("semantic-switch"));
    assert_eq!(image_id(&answer), "1", "a refused open left an image");
}

fn assert_error(response: Response, status: StatusCode, code: &str) -> Value {
    let got = response.status();
    let body = json_body(response);
    assert_eq!(got, status, "status of {body}");
    assert_eq!(body["code"], code, "code of {body}");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "an error carries a message: {body}"
    );
    body
}

/// A thin arm64 Mach-O whose `__TEXT,__text` section holds
/// `instruction_count` instructions (NOPs, then one RET).
fn macho_with_text(instruction_count: usize) -> Vec<u8> {
    const TEXT_OFFSET: usize = 0x1000;
    const VM_BASE: u64 = 0x1_0000_0000;
    let text_size = instruction_count * 4;
    let file_size = (TEXT_OFFSET + text_size) as u64;
    let mut commands = Vec::new();
    commands.extend(0x19_u32.to_le_bytes());
    commands.extend((72_u32 + 80).to_le_bytes());
    commands.extend(*b"__TEXT\0\0\0\0\0\0\0\0\0\0");
    commands.extend(VM_BASE.to_le_bytes());
    commands.extend(file_size.to_le_bytes());
    commands.extend(0_u64.to_le_bytes());
    commands.extend(file_size.to_le_bytes());
    commands.extend(5_u32.to_le_bytes());
    commands.extend(5_u32.to_le_bytes());
    commands.extend(1_u32.to_le_bytes());
    commands.extend(0_u32.to_le_bytes());
    commands.extend(*b"__text\0\0\0\0\0\0\0\0\0\0");
    commands.extend(*b"__TEXT\0\0\0\0\0\0\0\0\0\0");
    commands.extend((VM_BASE + TEXT_OFFSET as u64).to_le_bytes());
    commands.extend((text_size as u64).to_le_bytes());
    commands.extend((TEXT_OFFSET as u32).to_le_bytes());
    commands.extend(2_u32.to_le_bytes());
    commands.extend([0_u8; 8]);
    commands.extend(0x8000_0400_u32.to_le_bytes());
    commands.extend([0_u8; 12]);

    let mut bytes = Vec::with_capacity(file_size as usize);
    bytes.extend(0xfeed_facf_u32.to_le_bytes());
    bytes.extend(0x0100_000c_u32.to_le_bytes());
    bytes.extend(0_u32.to_le_bytes());
    bytes.extend(2_u32.to_le_bytes());
    bytes.extend(1_u32.to_le_bytes());
    bytes.extend((commands.len() as u32).to_le_bytes());
    bytes.extend([0_u8; 8]);
    bytes.extend(commands);
    bytes.resize(TEXT_OFFSET, 0);
    let nop = 0xd503_201f_u32.to_le_bytes();
    bytes.extend(
        nop.iter()
            .copied()
            .cycle()
            .take(4 * (instruction_count - 1)),
    );
    bytes.extend(0xd65f_03c0_u32.to_le_bytes());
    bytes
}

// --- What the route answers.

/// The answer to an open is the answer to an upload of the same file, and
/// so is every later answer about the image.
#[test]
fn open_by_path_answers_what_an_upload_answers() {
    let server = UiServer::spawn();
    for name in ["semantic-switch", "elf-x86_64-sample"] {
        let uploaded = {
            let response = upload(
                &server,
                name,
                std::fs::read(fixture(name)).expect("read fixture"),
            );
            assert_eq!(response.status(), StatusCode::OK, "upload of {name}");
            json_body(response)
        };
        let opened = open_ok(&server, &fixture(name));

        assert_ne!(opened["imageId"], uploaded["imageId"], "{name}: own id");
        let mut expected = uploaded.clone();
        expected["imageId"] = opened["imageId"].clone();
        expected["path"] = json!(path_text(&fixture(name)));
        assert_eq!(
            opened, expected,
            "{name}: the payload of an upload and a path"
        );
    }
}

#[test]
fn open_by_path_disassembly_equals_the_upload_of_the_same_file() {
    let server = UiServer::spawn();
    let uploaded = {
        let response = upload(
            &server,
            "semantic-switch",
            std::fs::read(fixture("semantic-switch")).expect("read fixture"),
        );
        json_body(response)
    };
    let opened = open_ok(&server, &fixture("semantic-switch"));

    let from_upload = json_body(disasm(&server, &image_id(&uploaded)));
    let from_path = json_body(disasm(&server, &image_id(&opened)));
    assert!(
        from_upload["instructions"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    );
    assert_eq!(from_path, from_upload);

    // The other image routes answer for it too.
    let id = image_id(&opened);
    let symbols = server
        .client()
        .get(server.url(&format!("/api/images/{id}/symbols?q=main")))
        .send()
        .expect("symbols");
    assert_eq!(symbols.status(), StatusCode::OK);
    let hex = server
        .client()
        .get(server.url(&format!("/api/images/{id}/hex?length=16")))
        .send()
        .expect("hex");
    assert_eq!(hex.status(), StatusCode::OK);
}

#[test]
fn open_by_path_names_the_file_after_the_last_component() {
    let server = UiServer::spawn();
    let scratch = Scratch::new("name");
    let path = scratch.path("renamed binary");
    std::fs::copy(fixture("semantic-switch"), &path).expect("copy");
    let answer = open_ok(&server, &path);
    assert_eq!(answer["fileName"], "renamed binary");
    assert_eq!(answer["path"], path_text(&path));
}

/// A link is followed, as the user may point at one. The file it leads to
/// is the one that counts.
#[cfg(unix)]
#[test]
fn open_by_path_follows_a_link_to_a_regular_file() {
    let server = UiServer::spawn();
    let scratch = Scratch::new("link");
    let target = scratch.copy_fixture("semantic-switch");
    let link = scratch.path("link-to-binary");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");
    let answer = open_ok(&server, &link);
    assert_eq!(answer["fileName"], "link-to-binary");
    assert_eq!(disasm(&server, &image_id(&answer)).status(), StatusCode::OK);
}

/// The same file opened again, unchanged, is the image the server already
/// holds: no second read and no second copy.
#[test]
fn open_by_path_again_answers_the_image_already_held() {
    let server = UiServer::spawn();
    let scratch = Scratch::new("again");
    let path = scratch.copy_fixture("semantic-switch");
    let first = open_ok(&server, &path);
    let second = open_ok(&server, &path);
    assert_eq!(second, first);
}

// --- The checks every API route has, for this route by name.

#[test]
fn open_by_path_without_a_token_is_refused() {
    let server = UiServer::spawn();
    let path = fixture("semantic-switch");
    let anonymous = plain_client();

    let response = open_request(&anonymous, &server, path_text(&path))
        .send()
        .expect("open without a token");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_nothing_stored(&server);
}

#[test]
fn open_by_path_with_a_wrong_token_is_refused() {
    let server = UiServer::spawn();
    let path = fixture("semantic-switch");
    let wrong: String = server
        .token
        .chars()
        .map(|c| if c == '0' { '1' } else { '0' })
        .collect();
    let response = open_request(&plain_client(), &server, path_text(&path))
        .header(TOKEN_HEADER, wrong)
        .send()
        .expect("open with a wrong token");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_nothing_stored(&server);
}

#[test]
fn open_by_path_from_a_foreign_origin_is_refused() {
    let server = UiServer::spawn();
    let path = fixture("semantic-switch");
    let response = open_request(&server.client(), &server, path_text(&path))
        .header(ORIGIN, "https://evil.example")
        .send()
        .expect("cross-origin open");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(
        response
            .headers()
            .get("access-control-allow-origin")
            .is_none()
    );
    assert_nothing_stored(&server);

    // The page's own origin is accepted.
    let same = open_request(&server.client(), &server, path_text(&path))
        .header(ORIGIN, server.base_url.as_str())
        .send()
        .expect("same-origin open");
    assert_eq!(same.status(), StatusCode::OK);
}

#[test]
fn open_by_path_with_a_foreign_host_is_refused() {
    let server = UiServer::spawn();
    let path = fixture("semantic-switch");
    let response = open_request(&server.client(), &server, path_text(&path))
        .header(HOST, format!("evil.example:{}", server.port))
        .send()
        .expect("open with a foreign host");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_nothing_stored(&server);
}

/// A plain cross-site form cannot send JSON: the body must say it is.
#[test]
fn open_by_path_needs_a_json_body() {
    let server = UiServer::spawn();
    let path = fixture("semantic-switch");
    let body = json!({ "path": path_text(&path) }).to_string();
    for content_type in [
        Some("text/plain"),
        Some("application/x-www-form-urlencoded"),
        Some("multipart/form-data; boundary=x"),
        Some("application/jsonp"),
        None,
    ] {
        let mut request = server
            .client()
            .post(server.url("/api/images/open"))
            .body(body.clone());
        if let Some(content_type) = content_type {
            request = request.header(CONTENT_TYPE, content_type);
        }
        let response = request.send().expect("open request");
        assert_error(
            response,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
        );
    }
    assert_nothing_stored(&server);

    // A charset parameter and another case are still JSON.
    let response = server
        .client()
        .post(server.url("/api/images/open"))
        .header(CONTENT_TYPE, "Application/JSON; charset=utf-8")
        .body(body)
        .send()
        .expect("open request");
    assert_eq!(response.status(), StatusCode::OK);
}

#[test]
fn open_by_path_only_answers_post() {
    let server = UiServer::spawn();
    let response = server
        .client()
        .get(server.url("/api/images/open"))
        .send()
        .expect("get");
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
}

// --- What is refused, and how.

#[test]
fn open_by_path_refuses_a_request_that_names_no_usable_path() {
    let server = UiServer::spawn();
    let send = |body: &str| {
        server
            .client()
            .post(server.url("/api/images/open"))
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send()
            .expect("open request")
    };
    for body in [
        "",
        "not json",
        "[]",
        "{}",
        r#"{"path": 1}"#,
        r#"{"path": null}"#,
        r#"{"path": ""}"#,
        r#"{"path": "relative/binary"}"#,
        r#"{"path": "./binary"}"#,
        r#"{"path": "~/binary"}"#,
        r#"{"path": "binary"}"#,
        r#"{"path": "/tmp/with\u0000nul"}"#,
        r#"{"path": "/tmp/lone-surrogate-\ud800"}"#,
        r#"{"path": "/tmp/x", "other": 1}"#,
    ] {
        let answer = assert_error(send(body), StatusCode::BAD_REQUEST, "invalid_args");
        let text = answer.to_string();
        assert!(!text.contains("relative/binary"), "the path is not echoed");
    }
    assert_nothing_stored(&server);
}

#[test]
fn open_by_path_refuses_an_oversized_request_body() {
    let server = UiServer::spawn();
    let long = format!("/{}", "a".repeat(200_000));
    let response = open_request(&server.client(), &server, &long)
        .send()
        .expect("open request");
    assert_error(response, StatusCode::PAYLOAD_TOO_LARGE, "request_too_large");
    assert_nothing_stored(&server);
}

#[test]
fn open_by_path_refuses_a_missing_file() {
    let server = UiServer::spawn();
    let scratch = Scratch::new("missing");
    let answer = assert_error(
        open(&server, &scratch.path("nothing-here")),
        StatusCode::NOT_FOUND,
        "file_not_found",
    );
    assert!(!answer.to_string().contains("nothing-here"));
    // A path below a file, and a link to nowhere, are missing files too.
    let file = scratch.copy_fixture("semantic-switch");
    assert_error(
        open(&server, &file.join("below")),
        StatusCode::NOT_FOUND,
        "file_not_found",
    );
    #[cfg(unix)]
    {
        let dangling = scratch.path("dangling");
        std::os::unix::fs::symlink(scratch.path("gone"), &dangling).expect("symlink");
        assert_error(
            open(&server, &dangling),
            StatusCode::NOT_FOUND,
            "file_not_found",
        );
    }
    assert_nothing_stored(&server);
}

#[test]
fn open_by_path_refuses_a_directory() {
    let server = UiServer::spawn();
    let scratch = Scratch::new("directory");
    let directory = scratch.path("a-directory");
    std::fs::create_dir(&directory).expect("directory");
    assert_error(
        open(&server, &directory),
        StatusCode::BAD_REQUEST,
        "file_not_regular",
    );
    assert_error(
        open(&server, &scratch.0),
        StatusCode::BAD_REQUEST,
        "file_not_regular",
    );
    #[cfg(unix)]
    {
        let link = scratch.path("link-to-directory");
        std::os::unix::fs::symlink(&directory, &link).expect("symlink");
        assert_error(
            open(&server, &link),
            StatusCode::BAD_REQUEST,
            "file_not_regular",
        );
    }
    assert_nothing_stored(&server);
}

/// A device is not read, whatever it would give: `/dev/null` reads as
/// empty and `/dev/zero` never ends.
#[cfg(unix)]
#[test]
fn open_by_path_refuses_a_device_file() {
    let server = UiServer::spawn();
    for device in ["/dev/null", "/dev/zero", "/dev/urandom"] {
        if !Path::new(device).exists() {
            continue;
        }
        assert_error(
            open(&server, Path::new(device)),
            StatusCode::BAD_REQUEST,
            "file_not_regular",
        );
    }
    assert_nothing_stored(&server);
}

/// A pipe with no writer must not hold the server: opening it for reading
/// would wait for one.
#[cfg(unix)]
#[test]
fn open_by_path_refuses_a_pipe_and_does_not_wait_for_it() {
    let mut server = UiServer::spawn();
    let scratch = Scratch::new("fifo");
    let fifo = scratch.path("a-pipe");
    let made = Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("run mkfifo");
    assert!(made.success(), "mkfifo");
    let started = Instant::now();
    assert_error(
        open(&server, &fifo),
        StatusCode::BAD_REQUEST,
        "file_not_regular",
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the open waited"
    );
    assert!(server.alive());
    assert_nothing_stored(&server);
}

#[cfg(unix)]
#[test]
fn open_by_path_refuses_a_socket() {
    let server = UiServer::spawn();
    let scratch = Scratch::new("sock");
    let path = scratch.path("s");
    let _listener = std::os::unix::net::UnixListener::bind(&path).expect("bind socket");
    assert_error(
        open(&server, &path),
        StatusCode::BAD_REQUEST,
        "file_not_regular",
    );
    assert_nothing_stored(&server);
}

#[cfg(unix)]
#[test]
fn open_by_path_refuses_a_file_that_cannot_be_read() {
    use std::os::unix::fs::PermissionsExt as _;
    let server = UiServer::spawn();
    let scratch = Scratch::new("unreadable");
    let file = scratch.copy_fixture("semantic-switch");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let file = if std::fs::File::open(&file).is_err() {
        file
    } else {
        // The superuser reads a mode-000 file anyway. A write-only sysfs
        // attribute is a regular file that nobody opens for reading.
        root_unreadable_file()
    };
    assert!(
        std::fs::File::open(&file).is_err(),
        "{} can be read",
        file.display()
    );
    assert_error(
        open(&server, &file),
        StatusCode::BAD_REQUEST,
        "file_unreadable",
    );
    assert_nothing_stored(&server);
}

/// A regular file that not even the superuser can open for reading.
#[cfg(target_os = "linux")]
fn root_unreadable_file() -> PathBuf {
    let file = PathBuf::from("/sys/bus/platform/uevent");
    assert!(
        std::fs::metadata(&file).is_ok_and(|metadata| metadata.is_file()),
        "no write-only sysfs attribute to test an unreadable file as root"
    );
    file
}

#[cfg(all(unix, not(target_os = "linux")))]
fn root_unreadable_file() -> PathBuf {
    panic!("run this test as a user other than root: root reads a mode-000 file")
}

#[test]
fn open_by_path_refuses_an_empty_file() {
    let server = UiServer::spawn();
    let scratch = Scratch::new("empty");
    let file = scratch.path("empty");
    std::fs::write(&file, b"").expect("write");
    assert_error(open(&server, &file), StatusCode::BAD_REQUEST, "empty_file");
    assert_nothing_stored(&server);
}

/// What the loader does not know is refused with the loader's own error,
/// as for an upload; nothing of the file is in it.
#[test]
fn open_by_path_refuses_a_format_it_does_not_know() {
    let server = UiServer::spawn();
    let scratch = Scratch::new("format");
    let marker = "SECRET-MARKER-0123456789";
    let text = scratch.path("notes.txt");
    std::fs::write(
        &text,
        format!("{marker} is not a binary at all\n").repeat(64),
    )
    .expect("write");
    let uploaded = upload(&server, "notes.txt", std::fs::read(&text).expect("read"));
    let uploaded_status = uploaded.status();
    let uploaded = json_body(uploaded);
    assert_eq!(uploaded_status, StatusCode::BAD_REQUEST);

    let answer = assert_error(
        open(&server, &text),
        StatusCode::BAD_REQUEST,
        "unsupported_input",
    );
    // The same refusal as an upload of the same bytes.
    assert_eq!(answer["code"], uploaded["code"]);
    assert!(!answer.to_string().contains(marker), "the file is echoed");

    // A damaged file of a known format: an ELF cut short.
    let elf = std::fs::read(fixture("elf-x86_64-sample")).expect("read");
    let cut = scratch.path("cut.elf");
    std::fs::write(&cut, &elf[..40]).expect("write");
    let response = open(&server, &cut);
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let answer = json_body(response);
    assert!(answer["code"].is_string());

    // A shared cache is not an image the page can open by itself.
    let cache = fixture("../shared-cache-corpus/local-symbols-present-arm64.cache");
    if cache.exists() {
        let response = open(&server, &cache);
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "a shared cache");
    }
    // None of these left an image behind.
    assert_nothing_stored(&server);
}

// --- A file that goes away or changes after it was opened.

/// Wait out the clock step of the file system, so that a change that
/// follows an open has other times than the file had when it was opened.
fn let_the_clock_move() {
    thread::sleep(Duration::from_millis(60));
}

fn assert_file_changed(server: &UiServer, id: &str) {
    for (what, response) in [
        ("disasm", disasm(server, id)),
        (
            "symbols",
            server
                .client()
                .get(server.url(&format!("/api/images/{id}/symbols?q=main")))
                .send()
                .expect("symbols"),
        ),
        (
            "hex",
            server
                .client()
                .get(server.url(&format!("/api/images/{id}/hex?length=16")))
                .send()
                .expect("hex"),
        ),
    ] {
        let answer = assert_error(response, StatusCode::CONFLICT, "file_changed");
        assert!(
            answer.get("instructions").is_none() && answer.get("symbols").is_none(),
            "{what} served an image of a file that changed: {answer}"
        );
    }
}

#[test]
fn open_by_path_then_the_file_is_rewritten_is_an_error_that_says_so() {
    let mut server = UiServer::spawn();
    let scratch = Scratch::new("rewritten");
    let path = scratch.copy_fixture("semantic-switch");
    let id = image_id(&open_ok(&server, &path));
    assert_eq!(disasm(&server, &id).status(), StatusCode::OK);

    let_the_clock_move();
    // The same length, other bytes.
    let mut bytes = std::fs::read(&path).expect("read");
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&path, &bytes).expect("rewrite in place");

    assert_file_changed(&server, &id);
    assert!(server.alive());
}

#[test]
fn open_by_path_then_the_file_is_truncated_is_an_error_that_says_so() {
    let mut server = UiServer::spawn();
    let scratch = Scratch::new("truncated");
    let path = scratch.copy_fixture("semantic-switch");
    let id = image_id(&open_ok(&server, &path));

    let_the_clock_move();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open for writing");
    file.set_len(100).expect("truncate");
    drop(file);

    assert_file_changed(&server, &id);
    // The server is still there for other work.
    assert!(server.alive());
    assert_eq!(
        upload(
            &server,
            "again",
            std::fs::read(fixture("semantic-switch")).expect("read fixture")
        )
        .status(),
        StatusCode::OK
    );
}

#[test]
fn open_by_path_then_another_file_takes_its_place_is_an_error_that_says_so() {
    let mut server = UiServer::spawn();
    let scratch = Scratch::new("replaced");
    let path = scratch.copy_fixture("semantic-switch");
    let id = image_id(&open_ok(&server, &path));

    let_the_clock_move();
    // A different binary moved over the name: another inode.
    let other = scratch.path("other");
    std::fs::copy(fixture("elf-x86_64-sample"), &other).expect("copy");
    std::fs::rename(&other, &path).expect("rename over");

    assert_file_changed(&server, &id);
    assert!(server.alive());

    // The new file is another image under another id.
    let reopened = open_ok(&server, &path);
    assert_ne!(image_id(&reopened), id);
    assert_eq!(reopened["fileName"], "semantic-switch");
    let symbols = server
        .client()
        .get(server.url(&format!("/api/images/{}/symbols?q=a", image_id(&reopened))))
        .send()
        .expect("symbols");
    assert_eq!(symbols.status(), StatusCode::OK);
    // The old id keeps saying so.
    assert_file_changed(&server, &id);
}

#[test]
fn open_by_path_then_the_file_is_removed_is_an_error_that_says_so() {
    let mut server = UiServer::spawn();
    let scratch = Scratch::new("removed");
    let path = scratch.copy_fixture("semantic-switch");
    let id = image_id(&open_ok(&server, &path));
    std::fs::remove_file(&path).expect("remove");
    assert_file_changed(&server, &id);
    assert!(server.alive());
}

/// A link that is pointed at another file is another file.
#[cfg(unix)]
#[test]
fn open_by_path_then_the_link_is_pointed_elsewhere_is_an_error_that_says_so() {
    let server = UiServer::spawn();
    let scratch = Scratch::new("relink");
    let first = scratch.copy_fixture("semantic-switch");
    let second = scratch.path("second");
    std::fs::copy(fixture("semantic-switch"), &second).expect("copy");
    let link = scratch.path("link");
    std::os::unix::fs::symlink(&first, &link).expect("symlink");
    let id = image_id(&open_ok(&server, &link));
    assert_eq!(disasm(&server, &id).status(), StatusCode::OK);

    std::fs::remove_file(&link).expect("remove link");
    std::os::unix::fs::symlink(&second, &link).expect("symlink");
    assert_file_changed(&server, &id);
}

/// An unchanged file stays served however often it is asked for.
#[test]
fn open_by_path_keeps_serving_a_file_that_did_not_change() {
    let server = UiServer::spawn();
    let scratch = Scratch::new("stable");
    let path = scratch.copy_fixture("semantic-switch");
    let id = image_id(&open_ok(&server, &path));
    for _ in 0..5 {
        assert_eq!(disasm(&server, &id).status(), StatusCode::OK);
    }
}

// --- Files larger than an upload.

/// A file over the upload bound opens, and its first rows are served; an
/// upload of the same file is refused for its size.
#[test]
fn open_by_path_takes_a_file_larger_than_the_upload_bound() {
    let server = UiServer::spawn();
    let scratch = Scratch::new("large");
    let instructions = (MAX_UPLOAD_BYTES + (4 << 20)) / 4;
    let path = scratch.path("large-binary");
    let bytes = macho_with_text(instructions);
    assert!(bytes.len() > MAX_UPLOAD_BYTES);
    std::fs::write(&path, &bytes).expect("write");

    // Refused with an answer, or by closing the connection.
    let refused = try_upload(&server, "large-binary", bytes);
    assert!(
        refused.map_or(true, |response| response.status() != StatusCode::OK),
        "the upload is over its bound"
    );

    let opened = open_ok(&server, &path);
    assert_eq!(opened["fileName"], "large-binary");
    assert_eq!(opened["architecture"], "arm64");
    let rows = json_body(disasm(&server, &image_id(&opened)));
    assert_eq!(rows["instructions"].as_array().map(Vec::len), Some(16));
}

/// What the server does not open: a file over the bound is refused from
/// its size, before any byte is read.
#[test]
fn open_by_path_refuses_a_file_over_the_bound() {
    let server = UiServer::spawn();
    let scratch = Scratch::new("too-large");
    let path = scratch.path("sparse");
    let file = std::fs::File::create(&path).expect("create");
    // A hole: no disk is used.
    file.set_len(MAX_OPEN_BYTES + 1).expect("set length");
    drop(file);
    let answer = assert_error(
        open(&server, &path),
        StatusCode::PAYLOAD_TOO_LARGE,
        "file_too_large",
    );
    assert!(
        answer["message"]
            .as_str()
            .is_some_and(|message| message.contains("GiB")),
        "the message gives the bound: {answer}"
    );
    assert_nothing_stored(&server);
}

// --- Non-regular files are not opened at all (review of #450).

/// A writer that is blocked opening `fifo` for writing. It waits for a
/// reader: if the server opened the pipe for reading, the writer's open
/// would complete and its pipe would break when the server closed it.
#[cfg(unix)]
struct WaitingWriter {
    done: std::sync::mpsc::Receiver<std::io::Result<()>>,
    fifo: PathBuf,
    thread: Option<thread::JoinHandle<()>>,
}

#[cfg(unix)]
impl WaitingWriter {
    fn start(fifo: &Path) -> Self {
        let (done_tx, done) = std::sync::mpsc::channel();
        let (started_tx, started) = std::sync::mpsc::channel();
        let path = fifo.to_path_buf();
        let thread = thread::spawn(move || {
            started_tx.send(()).expect("started");
            let opened = std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .map(drop);
            let _ = done_tx.send(opened);
        });
        started.recv().expect("writer started");
        // Time for the writer to reach the blocking open.
        thread::sleep(Duration::from_millis(150));
        Self {
            done,
            fifo: fifo.to_path_buf(),
            thread: Some(thread),
        }
    }

    /// The writer is still waiting for a reader.
    fn still_blocked(&self) -> bool {
        matches!(
            self.done.recv_timeout(Duration::from_millis(400)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        )
    }
}

#[cfg(unix)]
impl Drop for WaitingWriter {
    fn drop(&mut self) {
        // Let a writer that still waits go: open the pipe for reading.
        use std::os::unix::fs::OpenOptionsExt as _;
        let _reader = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&self.fifo);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(unix)]
fn make_fifo(path: &Path) {
    let made = Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("run mkfifo");
    assert!(made.success(), "mkfifo");
}

#[cfg(unix)]
#[test]
fn open_by_path_does_not_open_a_pipe_that_a_writer_waits_on() {
    let server = UiServer::spawn();
    let scratch = Scratch::new("fifo-writer");
    let fifo = scratch.path("pipe");
    make_fifo(&fifo);
    let writer = WaitingWriter::start(&fifo);

    assert_error(
        open(&server, &fifo),
        StatusCode::BAD_REQUEST,
        "file_not_regular",
    );
    assert!(writer.still_blocked(), "the server opened the pipe");
    assert_nothing_stored(&server);
}

/// The identity check of an opened image looks at the path with `stat`: a
/// pipe put in place of the file is not opened by it.
#[cfg(unix)]
#[test]
fn the_identity_check_does_not_open_a_pipe_put_in_place_of_the_file() {
    let server = UiServer::spawn();
    let scratch = Scratch::new("fifo-swap");
    let path = scratch.copy_fixture("semantic-switch");
    let id = image_id(&open_ok(&server, &path));

    std::fs::remove_file(&path).expect("remove");
    make_fifo(&path);
    let writer = WaitingWriter::start(&path);

    assert_file_changed(&server, &id);
    assert!(writer.still_blocked(), "the identity check opened the pipe");
}

/// A file that no loader knows is refused from its first bytes: the
/// server does not read, or hold, the rest of it.
#[cfg(target_os = "linux")]
#[test]
fn open_by_path_refuses_an_unknown_format_without_reading_the_file() {
    let server = UiServer::spawn();
    let scratch = Scratch::new("sparse-unknown");
    let path = scratch.path("zeros");
    let file = std::fs::File::create(&path).expect("create");
    // A hole of the largest size the server opens: reading it would
    // allocate a gigabyte.
    file.set_len(MAX_OPEN_BYTES).expect("set length");
    drop(file);

    let started = Instant::now();
    assert_error(
        open(&server, &path),
        StatusCode::BAD_REQUEST,
        "unsupported_input",
    );
    let took = started.elapsed();

    let status = std::fs::read_to_string(format!("/proc/{}/status", server.child.id()))
        .expect("server status");
    let peak_kib: u64 = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|number| number.parse().ok())
        .expect("peak resident size");
    assert!(
        peak_kib < 200 * 1024,
        "the server's peak memory was {} MiB after refusing the file in {took:?}",
        peak_kib / 1024
    );
    assert_nothing_stored(&server);
}

/// A file of a virtual file system says it has 4096 bytes and reads
/// shorter. It did not change: it is no file the server can take.
#[cfg(target_os = "linux")]
#[test]
fn open_by_path_does_not_call_a_virtual_file_changed() {
    let server = UiServer::spawn();
    let candidates = [
        "/sys/kernel/uevent_seqnum",
        "/sys/devices/system/cpu/online",
        "/sys/class/net/lo/address",
    ];
    let Some(path) = candidates.iter().find(|path| {
        let path = Path::new(path);
        std::fs::metadata(path).is_ok_and(|meta| {
            meta.len() > 0
                && std::fs::read(path).is_ok_and(|bytes| (bytes.len() as u64) < meta.len())
        })
    }) else {
        return;
    };
    // Its first bytes may already tell it is no binary; either way it is
    // refused as what it is, not as a file that changed.
    let response = open(&server, Path::new(path));
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let answer = json_body(response);
    assert!(
        matches!(
            answer["code"].as_str(),
            Some("file_not_regular" | "unsupported_input")
        ),
        "{answer}"
    );
    assert!(
        !answer["message"]
            .as_str()
            .is_some_and(|message| message.contains("changed")),
        "{answer}"
    );
}
