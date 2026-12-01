//! `damsel ui --project <dir>` binds an analysed project to the server, and
//! `GET /api/session` tells a client what the server was started with.

use reqwest::blocking::Client;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .join("fixtures/bin")
        .join(name)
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
    fn spawn(extra: &[&std::ffi::OsStr]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
            .args(["ui", "--no-open", "--port", "0"])
            .args(extra)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ui server");
        let stdout = child.stdout.take().expect("stdout pipe");
        let mut line = String::new();
        BufReader::new(stdout)
            .read_line(&mut line)
            .expect("read ui server line");
        // The printed URL carries the session token: `http://host:port/#token=...`.
        let printed = line.split_whitespace().last().expect("ui server url");
        let (base_url, token) = printed.split_once("/#token=").expect("token in ui url");
        let server = Self {
            child,
            base_url: base_url.to_string(),
            token: token.to_string(),
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        let plain = Client::new();
        while !plain
            .get(&server.base_url)
            .send()
            .is_ok_and(|response| response.status().is_success())
        {
            assert!(Instant::now() < deadline, "ui server did not become ready");
            thread::sleep(Duration::from_millis(50));
        }
        server
    }

    /// A client that sends the session token like the real UI clients.
    fn client(&self) -> Client {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "x-damsel-token",
            reqwest::header::HeaderValue::from_str(&self.token).expect("token header"),
        );
        Client::builder()
            .timeout(Duration::from_secs(30))
            .default_headers(headers)
            .build()
            .expect("http client")
    }

    fn session(&self) -> Value {
        let response = self
            .client()
            .get(format!("{}/api/session", self.base_url))
            .send()
            .expect("session request");
        assert!(response.status().is_success(), "session: {response:?}");
        response.json().expect("session json")
    }
}

/// Run `damsel analyze` on a copy of a fixture in `dir`; the project
/// directory (`.damsel`) is returned.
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

/// An empty directory of this test's own.
fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("damsel-ui-session-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

#[test]
fn session_lists_project() {
    let dir = scratch_dir("bound");
    let project = analyze_fixture(&dir, "arm64-symbolized");
    let server = UiServer::spawn(&["--project".as_ref(), project.as_os_str()]);

    let session = server.session();
    let bound = &session["project"];
    let full = project.canonicalize().expect("project path");
    assert_eq!(bound["id"], full.to_string_lossy().as_ref());
    assert_eq!(bound["name"], "arm64-symbolized");
    let sources = bound["sources"].as_array().expect("sources");
    assert!(!sources.is_empty(), "sources: {bound}");
    assert!(sources[0]["id"].is_i64() && sources[0]["kind"].is_string());

    // The image is loaded: its id works on the image routes with no upload.
    let image = &bound["image"];
    assert_eq!(image["fileName"], "arm64-symbolized");
    assert!(image["sections"].as_array().is_some_and(|s| !s.is_empty()));
    let image_id = image["imageId"].as_str().expect("image id");
    let section = image["defaultSection"].as_str().expect("default section");
    let response = server
        .client()
        .post(format!("{}/api/images/{image_id}/disasm", server.base_url))
        .json(&serde_json::json!({ "target": { "kind": "section", "value": section } }))
        .send()
        .expect("disasm request");
    assert!(response.status().is_success(), "disasm: {response:?}");
    let disasm: Value = response.json().expect("disasm json");
    assert!(
        disasm["instructions"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    );

    // The resolve route reads the bound project's image, which the server
    // holds, and answers the section an address is in.
    let resolved: Value = server
        .client()
        .get(format!(
            "{}/api/projects/{}/resolve",
            server.base_url,
            full.to_string_lossy().replace('/', "%2F")
        ))
        .query(&[("expr", "_main+4")])
        .send()
        .expect("resolve request")
        .json()
        .expect("resolve json");
    assert_eq!(resolved["address"], "0x1000004bc", "{resolved}");
    assert_eq!(resolved["function"]["name"], "_main");
    assert_eq!(resolved["function"]["offset"], "0x4");
    assert_eq!(resolved["section"], "__TEXT:__text");

    // The session is as private as every other API route.
    let anonymous = Client::new()
        .get(format!("{}/api/session", server.base_url))
        .send()
        .expect("anonymous request");
    assert!(!anonymous.status().is_success());
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Uploads push older uploads out of the server's bounded store, but never
/// the bound project's image.
#[test]
fn uploads_never_evict_the_bound_image() {
    let dir = scratch_dir("pinned");
    let project = analyze_fixture(&dir, "arm64-symbolized");
    let server = UiServer::spawn(&["--project".as_ref(), project.as_os_str()]);
    let client = server.client();
    let bound = server.session()["project"]["image"]["imageId"]
        .as_str()
        .expect("image id")
        .to_string();

    let upload = |bytes: Vec<u8>| -> Value {
        let form = reqwest::blocking::multipart::Form::new().part(
            "file",
            reqwest::blocking::multipart::Part::bytes(bytes).file_name("upload"),
        );
        let response = client
            .post(format!("{}/api/images", server.base_url))
            .multipart(form)
            .send()
            .expect("upload");
        assert!(response.status().is_success(), "upload: {response:?}");
        response.json().expect("upload json")
    };
    let decodes = |image_id: &str| {
        client
            .get(format!(
                "{}/api/images/{image_id}/symbols?q=main",
                server.base_url
            ))
            .send()
            .expect("symbols request")
            .status()
            .is_success()
    };

    // Twelve different files: more than the store keeps. Bytes after the
    // end of a Mach-O do not change how it loads.
    let other = std::fs::read(fixture("arm64-stripped")).expect("read fixture");
    let mut first_upload = None;
    for extra in 0..12u8 {
        let mut bytes = other.clone();
        bytes.extend(std::iter::repeat_n(extra, usize::from(extra) + 1));
        let id = upload(bytes)["imageId"].as_str().expect("id").to_string();
        first_upload.get_or_insert(id);
    }
    let first_upload = first_upload.expect("an upload");
    assert!(!decodes(&first_upload), "the oldest upload was not evicted");
    assert!(decodes(&bound), "the bound image was evicted");

    // The project's own binary, uploaded, is the bound image.
    let same = upload(std::fs::read(dir.join("arm64-symbolized")).expect("read binary"));
    assert_eq!(same["imageId"], bound.as_str());
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn session_without_project_is_null() {
    let server = UiServer::spawn(&[]);
    assert_eq!(server.session(), serde_json::json!({ "project": null }));
}

#[test]
fn ui_refuses_a_missing_project() {
    let dir = scratch_dir("missing");
    let mut child = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .args(["ui", "--no-open", "--port", "0", "--project"])
        .arg(dir.join("nothing.damsel"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ui");
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("ui kept running with a project that does not exist");
        }
        thread::sleep(Duration::from_millis(20));
    };
    assert!(!status.success());
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut stderr)
        .expect("read stderr");
    assert!(stderr.contains("project_not_found"), "stderr: {stderr}");
    let mut stdout = String::new();
    child
        .stdout
        .take()
        .expect("stdout")
        .read_to_string(&mut stdout)
        .expect("read stdout");
    assert!(!stdout.contains("UI available"), "stdout: {stdout}");
    let _ = std::fs::remove_dir_all(&dir);
}
