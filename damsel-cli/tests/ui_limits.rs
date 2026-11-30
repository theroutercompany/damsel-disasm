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
