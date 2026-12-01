//! Resource bounds and process lifecycle of the local `damsel ui` server.
//! Every test starts the real binary and talks to it over HTTP or its
//! standard streams.

use reqwest::StatusCode;
use reqwest::blocking::{Client, multipart};
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const TOKEN_HEADER: &str = "x-damsel-token";
/// More uploads than the server may keep. The bound itself is the
/// server's choice; this only has to exceed it.
const DISTINCT_UPLOADS: usize = 40;

fn fixture_bytes(name: &str) -> Vec<u8> {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .join("fixtures/bin")
        .join(name);
    std::fs::read(path).expect("read fixture")
}

struct UiServer {
    child: Child,
    stdin: Option<ChildStdin>,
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
    /// Start `damsel-cli ui`, read its start-up line, wait until it serves.
    /// With `watch_stdin`, the server gets a stdin pipe and is asked to
    /// exit when that pipe closes, as the macOS app launches it.
    fn spawn(watch_stdin: bool) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_damsel-cli"));
        command
            .args(["ui", "--no-open", "--port", "0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if watch_stdin {
            command
                .env("DAMSEL_UI_EXIT_ON_STDIN_EOF", "1")
                .stdin(Stdio::piped());
        } else {
            command.stdin(Stdio::null());
        }
        let mut child = command.spawn().expect("spawn ui server");
        let stdin = child.stdin.take();
        let mut line = String::new();
        BufReader::new(child.stdout.take().expect("stdout pipe"))
            .read_line(&mut line)
            .expect("read ui server line");
        let printed = line.split_whitespace().last().expect("ui server url");
        let (base, fragment) = printed.split_once('#').expect("url with token");
        let server = Self {
            child,
            stdin,
            base_url: base.trim_end_matches('/').to_string(),
            token: fragment
                .strip_prefix("token=")
                .expect("token fragment")
                .to_string(),
        };
        server.wait_until_ready();
        server
    }

    fn wait_until_ready(&self) {
        let client = self.client();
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

    fn client(&self) -> Client {
        let mut headers = HeaderMap::new();
        headers.insert(
            TOKEN_HEADER,
            HeaderValue::from_str(&self.token).expect("token"),
        );
        Client::builder()
            .timeout(Duration::from_secs(10))
            .default_headers(headers)
            .build()
            .expect("http client")
    }

    fn upload(&self, bytes: Vec<u8>) -> String {
        let form =
            multipart::Form::new().part("file", multipart::Part::bytes(bytes).file_name("upload"));
        let response = self
            .client()
            .post(format!("{}/api/images", self.base_url))
            .multipart(form)
            .send()
            .expect("upload");
        assert_eq!(response.status(), StatusCode::OK, "upload");
        let body: Value = response.json().expect("json body");
        body["imageId"].as_str().expect("image id").to_string()
    }

    fn image_status(&self, image_id: &str) -> StatusCode {
        self.client()
            .get(format!(
                "{}/api/images/{image_id}/symbols?q=main",
                self.base_url
            ))
            .send()
            .expect("symbols request")
            .status()
    }
}

/// Wait for the child to exit, at most `limit`.
fn wait_with_limit(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            return Some(status);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// WEB-D17: the server keeps a bounded number of uploaded images. The
/// oldest one is evicted once the bound is passed, and the newest stays.
#[test]
fn image_store_is_bounded() {
    let server = UiServer::spawn(false);
    let base = fixture_bytes("semantic-switch");
    let mut ids = Vec::new();
    for index in 0..DISTINCT_UPLOADS {
        // Trailing bytes past the last load command keep the image valid
        // and make every upload distinct.
        let mut bytes = base.clone();
        bytes.extend(std::iter::repeat_n(0_u8, index + 1));
        ids.push(server.upload(bytes));
    }
    assert_eq!(
        server.image_status(&ids[0]),
        StatusCode::NOT_FOUND,
        "the oldest of {DISTINCT_UPLOADS} uploads must be evicted"
    );
    assert_eq!(
        server.image_status(ids.last().expect("last id")),
        StatusCode::OK,
        "the newest upload must stay"
    );
}

/// WEB-D17: uploading the same bytes again reuses the stored image
/// instead of parsing and keeping a second copy.
#[test]
fn same_bytes_same_id() {
    let server = UiServer::spawn(false);
    let first = server.upload(fixture_bytes("semantic-switch"));
    let second = server.upload(fixture_bytes("semantic-switch"));
    assert_eq!(first, second, "same bytes must map to the same image");
    let other = server.upload(fixture_bytes("arm64-symbolized"));
    assert_ne!(first, other, "different bytes must map to another image");
    assert_eq!(server.image_status(&first), StatusCode::OK);
}

/// A universal binary uploaded twice is one stored image. The stored
/// image is compared by its complete bytes, not by the selected slice.
#[test]
fn same_universal_bytes_same_id() {
    let server = UiServer::spawn(false);
    let first = server.upload(fixture_bytes("universal-hello"));
    let second = server.upload(fixture_bytes("universal-hello"));
    assert_eq!(first, second, "same universal bytes must map to one image");
}

/// MAC-D06: a server launched by an app that asks for it exits when its
/// stdin closes, so it does not outlive a crashed or killed parent.
#[test]
fn server_exits_on_stdin_eof() {
    let mut server = UiServer::spawn(true);
    drop(server.stdin.take());
    let status = wait_with_limit(&mut server.child, Duration::from_secs(10))
        .expect("server must exit after its stdin closes");
    assert!(status.success(), "clean exit after stdin EOF: {status:?}");
}

/// MAC-D06: SIGTERM shuts the server down gracefully with a clean exit.
#[cfg(unix)]
#[test]
fn server_exits_cleanly_on_sigterm() {
    let mut server = UiServer::spawn(false);
    let sent = Command::new("kill")
        .args(["-TERM", &server.child.id().to_string()])
        .status()
        .expect("run kill");
    assert!(sent.success(), "kill -TERM");
    let status = wait_with_limit(&mut server.child, Duration::from_secs(10))
        .expect("server must exit after SIGTERM");
    assert!(status.success(), "graceful exit after SIGTERM: {status:?}");
}

impl UiServer {
    /// Open an upload and leave it unfinished: the headers and the first
    /// bytes of a body that promises more. The caller keeps the stream
    /// open for as long as the request should stay in flight.
    fn start_unfinished_upload(&self) -> TcpStream {
        let authority = self
            .base_url
            .strip_prefix("http://")
            .expect("http base url");
        let mut stream = TcpStream::connect(authority).expect("connect");
        let head = format!(
            "POST /api/images HTTP/1.1\r\nHost: {authority}\r\n{TOKEN_HEADER}: {}\r\n\
             Content-Type: multipart/form-data; boundary=damselboundary\r\n\
             Content-Length: 100000\r\n\r\n\
             --damselboundary\r\n\
             Content-Disposition: form-data; name=\"file\"; filename=\"upload\"\r\n\r\nabc",
            self.token
        );
        stream.write_all(head.as_bytes()).expect("write request");
        stream.flush().expect("flush request");
        // Let the server accept the connection and start the handler.
        thread::sleep(Duration::from_millis(500));
        stream
    }
}

/// The upload was in flight when the signal came: an idle server exits at
/// once, and one with an open request waits for the drain first.
fn assert_drained(signalled: Instant) {
    assert!(
        signalled.elapsed() >= Duration::from_secs(1),
        "the server exited at once, so the upload was not in flight"
    );
}

/// An unfinished upload does not keep the server alive after SIGTERM: the
/// drain has a deadline.
#[cfg(unix)]
#[test]
fn sigterm_exit_is_bounded_with_unfinished_upload() {
    let mut server = UiServer::spawn(false);
    let _upload = server.start_unfinished_upload();
    let sent = Command::new("kill")
        .args(["-TERM", &server.child.id().to_string()])
        .status()
        .expect("run kill");
    assert!(sent.success(), "kill -TERM");
    let signalled = Instant::now();
    let status = wait_with_limit(&mut server.child, Duration::from_secs(20))
        .expect("server must exit after SIGTERM even with an unfinished upload");
    assert_drained(signalled);
    assert!(status.success(), "clean exit after the drain: {status:?}");
}

/// An unfinished upload does not keep the server alive after its
/// launcher's stdin pipe closes.
#[test]
fn stdin_eof_exit_is_bounded_with_unfinished_upload() {
    let mut server = UiServer::spawn(true);
    let _upload = server.start_unfinished_upload();
    drop(server.stdin.take());
    let signalled = Instant::now();
    let status = wait_with_limit(&mut server.child, Duration::from_secs(20))
        .expect("server must exit after stdin EOF even with an unfinished upload");
    assert_drained(signalled);
    assert!(status.success(), "clean exit after the drain: {status:?}");
}

/// CLI-D49: a closed stdout at start-up ends `damsel ui` quietly, with no
/// panic message.
#[test]
fn closed_stdout_at_startup_exits_quietly() {
    // The read end is closed before the server starts, so its first write
    // to stdout always meets a closed pipe.
    let (reader, writer) = std::io::pipe().expect("stdout pipe");
    drop(reader);
    let mut child = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .args(["ui", "--no-open", "--port", "0"])
        .stdin(Stdio::null())
        .stdout(writer)
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ui server");
    let mut stderr_pipe = child.stderr.take().expect("stderr pipe");
    let status = wait_with_limit(&mut child, Duration::from_secs(10));
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let mut stderr = String::new();
    stderr_pipe
        .read_to_string(&mut stderr)
        .expect("read stderr");
    let status = status.expect("server must exit when it cannot print its URL");
    assert!(
        !stderr.contains("panicked"),
        "no panic on a closed stdout, stderr was: {stderr}"
    );
    assert!(status.success(), "quiet exit: {status:?}, stderr: {stderr}");
}

/// Start of `__text` in an image of `macho_with_text`.
const MACHO_TEXT: u64 = 0x1_0000_1000;
const NOP: u32 = 0xd503_201f;
const RET: u32 = 0xd65f_03c0;
/// Instructions of `_small` in `macho_function_then_long_code`.
const SMALL_FUNCTION: [u32; 8] = [
    0xa9bf_7bfd, // stp x29, x30, [sp, #-16]!
    0x9400_0000, // bl <helper>, the offset is filled in
    0xb400_0060, // cbz x0, +12
    0xd280_0020, // mov x0, #1
    0x1400_0002, // b +8
    0xd280_0040, // mov x0, #2
    0xa8c1_7bfd, // ldp x29, x30, [sp], #16
    0xd65f_03c0, // ret
];
/// Instructions after `_small` before the function without a symbol, and
/// again after that function: more than the server lifts.
const LONG_CODE_FILL: usize = 20_000;

/// The start of the function without a symbol that `_small` calls.
fn long_code_helper() -> u64 {
    MACHO_TEXT + (SMALL_FUNCTION.len() + LONG_CODE_FILL + 1) as u64 * 4
}

/// An arm64 Mach-O whose `__text` holds a small function `_small`, then
/// `_big` (`LONG_CODE_FILL` `nop`s and a `ret`), then a function without
/// a symbol that `_small` calls (`mov x0, #3; ret`), then
/// `LONG_CODE_FILL` more `nop`s to the end of the section.
fn macho_function_then_long_code() -> Vec<u8> {
    let helper_index = (long_code_helper() - MACHO_TEXT) / 4;
    let mut words = SMALL_FUNCTION.to_vec();
    words[1] |= u32::try_from(helper_index - 1).expect("bl offset");
    words.extend(std::iter::repeat_n(NOP, LONG_CODE_FILL));
    words.push(RET);
    words.extend([0xd280_0060, RET]); // mov x0, #3; ret
    words.extend(std::iter::repeat_n(NOP, LONG_CODE_FILL));
    macho_with_text(
        &words,
        &[
            ("_small", MACHO_TEXT),
            ("_big", MACHO_TEXT + SMALL_FUNCTION.len() as u64 * 4),
        ],
    )
}

/// An arm64 Mach-O executable whose `__text` at `MACHO_TEXT` holds the
/// instructions `words`. The `symbols`, a name and an address each, are
/// in a `__LINKEDIT` symbol table and have no sizes.
fn macho_with_text(words: &[u32], symbols: &[(&str, u64)]) -> Vec<u8> {
    const TEXT_OFFSET: usize = 0x1000;
    const VM_BASE: u64 = 0x1_0000_0000;
    let text: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let text_size = text.len() as u64;
    let linkedit_offset = (TEXT_OFFSET + text.len()) as u64;

    let mut strings = vec![0_u8];
    let mut nlist = Vec::new();
    for &(name, address) in symbols {
        nlist.extend(u32::try_from(strings.len()).expect("strx").to_le_bytes());
        nlist.push(0x0f); // N_SECT | N_EXT
        nlist.push(1); // section 1
        nlist.extend(0_u16.to_le_bytes());
        nlist.extend(address.to_le_bytes());
        strings.extend(name.as_bytes());
        strings.push(0);
    }
    let symbol_offset = linkedit_offset;
    let string_offset = symbol_offset + nlist.len() as u64;
    let mut linkedit = nlist;
    linkedit.extend(&strings);
    linkedit.resize(linkedit.len().next_multiple_of(8), 0);
    let file_size = linkedit_offset + linkedit.len() as u64;

    let mut commands = Vec::new();
    // LC_SEGMENT_64 __TEXT with one section.
    commands.extend(0x19_u32.to_le_bytes());
    commands.extend((72_u32 + 80).to_le_bytes());
    commands.extend(*b"__TEXT\0\0\0\0\0\0\0\0\0\0");
    commands.extend(VM_BASE.to_le_bytes());
    commands.extend(linkedit_offset.to_le_bytes());
    commands.extend(0_u64.to_le_bytes());
    commands.extend(linkedit_offset.to_le_bytes());
    commands.extend(5_u32.to_le_bytes()); // maxprot r-x
    commands.extend(5_u32.to_le_bytes()); // initprot r-x
    commands.extend(1_u32.to_le_bytes()); // nsects
    commands.extend(0_u32.to_le_bytes()); // flags
    // section_64 __text.
    commands.extend(*b"__text\0\0\0\0\0\0\0\0\0\0");
    commands.extend(*b"__TEXT\0\0\0\0\0\0\0\0\0\0");
    commands.extend(MACHO_TEXT.to_le_bytes());
    commands.extend(text_size.to_le_bytes());
    commands.extend((TEXT_OFFSET as u32).to_le_bytes());
    commands.extend(2_u32.to_le_bytes()); // align 2^2
    commands.extend([0_u8; 8]); // reloff, nreloc
    commands.extend(0x8000_0400_u32.to_le_bytes()); // pure + some instructions
    commands.extend([0_u8; 12]); // reserved1..3
    // LC_SEGMENT_64 __LINKEDIT.
    commands.extend(0x19_u32.to_le_bytes());
    commands.extend(72_u32.to_le_bytes());
    commands.extend(*b"__LINKEDIT\0\0\0\0\0\0");
    commands.extend((VM_BASE + linkedit_offset).to_le_bytes());
    commands.extend((linkedit.len() as u64).to_le_bytes());
    commands.extend(linkedit_offset.to_le_bytes());
    commands.extend((linkedit.len() as u64).to_le_bytes());
    commands.extend(1_u32.to_le_bytes()); // maxprot r
    commands.extend(1_u32.to_le_bytes()); // initprot r
    commands.extend(0_u32.to_le_bytes()); // nsects
    commands.extend(0_u32.to_le_bytes()); // flags
    // LC_SYMTAB.
    commands.extend(2_u32.to_le_bytes());
    commands.extend(24_u32.to_le_bytes());
    commands.extend(u32::try_from(symbol_offset).expect("symoff").to_le_bytes());
    commands.extend(u32::try_from(symbols.len()).expect("nsyms").to_le_bytes());
    commands.extend(u32::try_from(string_offset).expect("stroff").to_le_bytes());
    commands.extend(u32::try_from(strings.len()).expect("strsize").to_le_bytes());

    let mut bytes = Vec::with_capacity(usize::try_from(file_size).expect("file size"));
    bytes.extend(0xfeed_facf_u32.to_le_bytes()); // MH_MAGIC_64
    bytes.extend(0x0100_000c_u32.to_le_bytes()); // CPU_TYPE_ARM64
    bytes.extend(0_u32.to_le_bytes()); // subtype
    bytes.extend(2_u32.to_le_bytes()); // MH_EXECUTE
    bytes.extend(3_u32.to_le_bytes()); // ncmds
    bytes.extend(
        u32::try_from(commands.len())
            .expect("sizeofcmds")
            .to_le_bytes(),
    );
    bytes.extend([0_u8; 8]); // flags, reserved
    bytes.extend(commands);
    bytes.resize(TEXT_OFFSET, 0);
    bytes.extend(text);
    bytes.extend(linkedit);
    bytes
}

/// An empty directory of one test, removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(test: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("damsel-ui-limits-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    /// Write `bytes` to the directory and run `damsel analyze` on the
    /// file; returns the project directory.
    fn analyze(&self, bytes: &[u8]) -> PathBuf {
        let target = self.0.join("binary");
        std::fs::write(&target, bytes).expect("write binary");
        let status = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
            .arg("analyze")
            .arg(&target)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run analyze");
        assert!(status.success(), "analyze failed");
        PathBuf::from(format!("{}.damsel", target.display()))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The stored bound of the project's function at `address`, as
/// `damsel functions` prints it: the start and the exclusive end.
fn stored_bound(project: &Path, address: u64) -> (u64, u64) {
    let output = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .arg("functions")
        .arg(project)
        .args(["--format", "json"])
        .output()
        .expect("run functions");
    assert!(output.status.success(), "functions failed");
    let listing: Value = serde_json::from_slice(&output.stdout).expect("functions json");
    let function = listing["functions"]
        .as_array()
        .expect("functions")
        .iter()
        .find(|function| function["address"] == format!("{address:#x}").as_str())
        .unwrap_or_else(|| panic!("no function at {address:#x}: {listing}"));
    let bound = function["bound"].as_str().expect("bound");
    let (from, to) = bound
        .split('|')
        .next()
        .and_then(|range| range.split_once('-'))
        .expect("bound range");
    (wire_address(from), wire_address(to))
}

/// An address as the routes and the commands print it: `0x` and hex.
fn wire_address(text: &str) -> u64 {
    let hex = text.strip_prefix("0x").expect("0x address");
    u64::from_str_radix(hex, 16).expect("hex address")
}

/// The addresses of the lines of a pseudocode answer.
fn line_addresses(pseudocode: &Value) -> Vec<u64> {
    pseudocode["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .flat_map(|line| line["addresses"].as_array().expect("addresses"))
        .map(|address| wire_address(address.as_str().expect("address")))
        .collect()
}

/// The addresses of the blocks of a cfg answer.
fn block_addresses(cfg: &Value) -> Vec<u64> {
    cfg["blocks"]
        .as_array()
        .expect("blocks")
        .iter()
        .map(|block| wire_address(block["address"].as_str().expect("address")))
        .collect()
}

/// Percent-encode a value for one URL path segment.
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

impl UiServer {
    /// GET a project route for `function`: the status and the JSON body.
    fn project_function(&self, project: &Path, route: &str, function: &str) -> (StatusCode, Value) {
        let response = self
            .client()
            .get(format!(
                "{}/api/projects/{}/{route}/{}",
                self.base_url,
                encode_segment(&project.display().to_string()),
                encode_segment(function)
            ))
            .send()
            .expect("project request");
        (response.status(), response.json().expect("json body"))
    }

    /// POST an image route for a target: the status and the JSON body.
    fn image_function(
        &self,
        image_id: &str,
        route: &str,
        kind: &str,
        value: &str,
    ) -> (StatusCode, Value) {
        let response = self
            .client()
            .post(format!("{}/api/images/{image_id}/{route}", self.base_url))
            .json(&serde_json::json!({ "target": { "kind": kind, "value": value } }))
            .send()
            .expect("image request");
        (response.status(), response.json().expect("json body"))
    }
}

/// Assert that two answers of the pseudocode or cfg routes for one
/// function, one by name and one by address, are the same but for the
/// `function` member, which echoes the request.
fn assert_same_function(
    what: &str,
    by_name: &Value,
    name: &str,
    by_address: &Value,
    address: &str,
) {
    let mut by_name = by_name.clone();
    let mut by_address = by_address.clone();
    assert_eq!(by_name["function"], name, "{what}: {by_name}");
    assert_eq!(by_address["function"], address, "{what}: {by_address}");
    by_name["function"] = Value::Null;
    by_address["function"] = Value::Null;
    assert_eq!(by_address, by_name, "{what}: by address and by name differ");
}

/// B196: a function asked for by its start address ends where it ends by
/// name, at the next symbol. Decoding from the address to the end of the
/// section instead takes in the code after it, and with enough code there
/// the server refuses the function as too large.
#[test]
fn macho_function_by_address_is_sized_like_by_name() {
    let server = UiServer::spawn(false);
    let bytes = macho_function_then_long_code();
    let address = format!("{MACHO_TEXT:#x}");

    let scratch = Scratch::new("by-address");
    let project = scratch.analyze(&bytes);
    for route in ["pseudocode", "cfg"] {
        let (status, by_name) = server.project_function(&project, route, "_small");
        assert_eq!(status, StatusCode::OK, "project {route} by name: {by_name}");
        let (status, by_address) = server.project_function(&project, route, &address);
        assert_eq!(
            status,
            StatusCode::OK,
            "project {route} by address: {by_address}"
        );
        assert_same_function(
            &format!("project {route}"),
            &by_name,
            "_small",
            &by_address,
            &address,
        );
    }

    let image_id = server.upload(bytes);
    for route in ["decompile", "cfg"] {
        let (status, by_name) = server.image_function(&image_id, route, "symbol", "_small");
        assert_eq!(status, StatusCode::OK, "image {route} by name: {by_name}");
        let (status, by_address) = server.image_function(&image_id, route, "address", &address);
        assert_eq!(
            status,
            StatusCode::OK,
            "image {route} by address: {by_address}"
        );
        assert_same_function(
            &format!("image {route}"),
            &by_name,
            "_small",
            &by_address,
            &address,
        );
    }
}

/// B196: a function of a project without a symbol, asked for by its start
/// address, is lifted inside its stored bound when the code up to the end
/// of its section is over the limits, as on an ELF project.
#[test]
fn macho_project_function_without_symbol_by_address_uses_its_bound() {
    let server = UiServer::spawn(false);
    let scratch = Scratch::new("bound");
    let project = scratch.analyze(&macho_function_then_long_code());
    let helper = long_code_helper();
    let address = format!("{helper:#x}");

    let (status, cfg) = server.project_function(&project, "cfg", &address);
    assert_eq!(status, StatusCode::OK, "cfg: {cfg}");
    let blocks = cfg["blocks"].as_array().expect("blocks");
    assert_eq!(blocks.len(), 1, "one block: {cfg}");
    assert_eq!(blocks[0]["address"], address.as_str());
    assert_eq!(blocks[0]["terminator"], "return", "{cfg}");

    let (status, pseudocode) = server.project_function(&project, "pseudocode", &address);
    assert_eq!(status, StatusCode::OK, "pseudocode: {pseudocode}");
    let addresses = line_addresses(&pseudocode);
    assert!(
        !addresses.is_empty()
            && addresses
                .iter()
                .all(|line| (helper..helper + 8).contains(line)),
        "lines inside the bound {helper:#x}..{:#x}: {pseudocode}",
        helper + 8
    );
}

/// Instructions that follow the functions of `macho_window_too_short`:
/// more than the server lifts, and a block each.
const TOO_SHORT_FILL: usize = 20_000;

/// An arm64 Mach-O whose `__text` starts with the symbol `_a` and has the
/// symbol `_b` two bytes after it, inside the first instruction: the
/// window of `_a` holds no instruction. `TOO_SHORT_FILL` conditional
/// branches (`cbz x0, +8`) and a `ret` fill the section.
fn macho_window_too_short() -> Vec<u8> {
    let mut words = vec![0xb400_0040; TOO_SHORT_FILL]; // cbz x0, +8
    words.push(RET);
    macho_with_text(&words, &[("_a", MACHO_TEXT), ("_b", MACHO_TEXT + 2)])
}

/// B196: a function whose window is shorter than an instruction is no
/// function by its start address, as it is none by name. The server does
/// not decode the rest of the section for it instead, which here is more
/// than it lifts.
#[test]
fn macho_function_shorter_than_an_instruction_by_address_answers_like_by_name() {
    let server = UiServer::spawn(false);
    let bytes = macho_window_too_short();
    let address = format!("{MACHO_TEXT:#x}");
    let assert_no_function = |what: &str, (status, body): (StatusCode, Value)| {
        // A wrong answer can be the code of the whole section: only its
        // start is shown.
        let shown: String = body.to_string().chars().take(300).collect();
        assert_eq!(status, StatusCode::NOT_FOUND, "{what}: {shown}");
        assert_eq!(body["code"], "function_not_found", "{what}: {shown}");
    };

    let scratch = Scratch::new("too-short");
    let project = scratch.analyze(&bytes);
    for route in ["pseudocode", "cfg"] {
        assert_no_function(
            &format!("project {route} by name"),
            server.project_function(&project, route, "_a"),
        );
        assert_no_function(
            &format!("project {route} by address"),
            server.project_function(&project, route, &address),
        );
    }

    let image_id = server.upload(bytes);
    for route in ["decompile", "cfg"] {
        assert_no_function(
            &format!("image {route} by name"),
            server.image_function(&image_id, route, "symbol", "_a"),
        );
        assert_no_function(
            &format!("image {route} by address"),
            server.image_function(&image_id, route, "address", &address),
        );
    }
}

/// Index in `__text` of the function without a symbol in
/// `macho_code_after_first_return`, and of `_f` and `_g`.
const AFTER_RETURN_HELPER: u64 = 4;
const AFTER_RETURN_F: u64 = 8;
const AFTER_RETURN_G: u64 = 12;

/// An arm64 Mach-O with two functions that have code after their first
/// return which nothing refers to, so the stored bound of each ends at
/// that return: a function without a symbol that `_entry` calls, and
/// `_f`. `_g` follows.
fn macho_code_after_first_return() -> Vec<u8> {
    let words = [
        0xa9bf_7bfd, // _entry: stp x29, x30, [sp, #-16]!
        0x9400_0003, // bl +12: the function without a symbol
        0xa8c1_7bfd, // ldp x29, x30, [sp], #16
        RET,
        0xd280_0060, // mov x0, #3
        RET,
        0xd280_0080, // mov x0, #4
        RET,
        0xd280_0020, // _f: mov x0, #1
        RET,
        0xd280_0040, // mov x0, #2
        RET,
        RET, // _g
    ];
    macho_with_text(
        &words,
        &[
            ("_entry", MACHO_TEXT),
            ("_f", MACHO_TEXT + AFTER_RETURN_F * 4),
            ("_g", MACHO_TEXT + AFTER_RETURN_G * 4),
        ],
    )
}

/// B196: a function of a project without a symbol, asked for by its start
/// address, runs on to the next function start where that is inside the
/// limits. Its stored bound alone is not its end: it ends at the first
/// return.
#[test]
fn macho_project_function_without_symbol_by_address_runs_to_the_next_start() {
    let server = UiServer::spawn(false);
    let scratch = Scratch::new("next-start");
    let project = scratch.analyze(&macho_code_after_first_return());
    let helper = MACHO_TEXT + AFTER_RETURN_HELPER * 4;
    let next = MACHO_TEXT + AFTER_RETURN_F * 4;
    let address = format!("{helper:#x}");
    assert_eq!(
        stored_bound(&project, helper),
        (helper, helper + 8),
        "the stored bound ends at the first return"
    );

    let (status, cfg) = server.project_function(&project, "cfg", &address);
    assert_eq!(status, StatusCode::OK, "cfg: {cfg}");
    assert_eq!(block_addresses(&cfg), [helper, helper + 8], "{cfg}");

    let (status, pseudocode) = server.project_function(&project, "pseudocode", &address);
    assert_eq!(status, StatusCode::OK, "pseudocode: {pseudocode}");
    let addresses = line_addresses(&pseudocode);
    assert!(
        addresses.contains(&(helper + 8))
            && addresses.iter().all(|line| (helper..next).contains(line)),
        "lines up to the next function start {next:#x}: {pseudocode}"
    );
}

/// B196: a function with a symbol, asked for by its start address, has
/// the window of the symbol also where its stored bound ends before
/// that: by address it is still the function it is by name.
#[test]
fn macho_function_by_address_is_not_cut_at_a_shorter_stored_bound() {
    let server = UiServer::spawn(false);
    let bytes = macho_code_after_first_return();
    let start = MACHO_TEXT + AFTER_RETURN_F * 4;
    let address = format!("{start:#x}");

    let scratch = Scratch::new("short-bound");
    let project = scratch.analyze(&bytes);
    assert_eq!(
        stored_bound(&project, start),
        (start, start + 8),
        "the stored bound ends at the first return"
    );
    for route in ["pseudocode", "cfg"] {
        let (status, by_name) = server.project_function(&project, route, "_f");
        assert_eq!(status, StatusCode::OK, "project {route} by name: {by_name}");
        let (status, by_address) = server.project_function(&project, route, &address);
        assert_eq!(
            status,
            StatusCode::OK,
            "project {route} by address: {by_address}"
        );
        assert_same_function(
            &format!("project {route}"),
            &by_name,
            "_f",
            &by_address,
            &address,
        );
        if route == "cfg" {
            assert_eq!(
                block_addresses(&by_address),
                [start, start + 8],
                "{by_address}"
            );
        }
    }
}
