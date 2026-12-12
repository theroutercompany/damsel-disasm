//! `GET /api/images/{id}/annotations` (WEB-F39): the renames and comments of
//! the bound project as the annotations panel lists them, paged and
//! filtered, with the function that holds each one. Every test talks to a
//! really started `damsel ui --project` server over HTTP, on a project made
//! by the CLI from a real Mach-O fixture, with notes written by the CLI (as
//! other actors) and through the server's own annotation routes.

use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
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
            .env_remove("DAMSEL_ACTOR")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn ui server");
        let mut line = String::new();
        BufReader::new(child.stdout.take().expect("stdout pipe"))
            .read_line(&mut line)
            .expect("read ui server line");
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

    fn send(&self, request: reqwest::blocking::RequestBuilder) -> (u16, Value) {
        let response = request.send().expect("request");
        let status = response.status().as_u16();
        // A route that does not exist answers with no JSON body.
        let text = response.text().expect("body");
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }

    fn get(&self, path: &str) -> (u16, Value) {
        self.send(self.client().get(format!("{}{path}", self.base_url)))
    }

    /// The id of the image of the bound project.
    fn bound_image(&self) -> (String, String) {
        let (status, session) = self.get("/api/session");
        assert_eq!(status, 200, "{session}");
        (
            session["project"]["image"]["imageId"]
                .as_str()
                .expect("image id")
                .to_string(),
            session["project"]["id"]
                .as_str()
                .expect("project id")
                .to_string(),
        )
    }
}

/// A project made from the `arm64-symbolized` fixture in a scratch
/// directory that is removed when the test ends. Its functions are
/// `_exported_sum` at 0x100000460, `_helper` at 0x1000004a0 and `_main` at
/// 0x1000004b8, which ends at 0x1000004f4.
struct Project {
    root: PathBuf,
    dir: PathBuf,
}

impl Project {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "damsel-ui-annotations-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("temp dir");
        let target = root.join("target");
        std::fs::copy(fixture("arm64-symbolized"), &target).expect("copy fixture");
        let project = Self {
            dir: PathBuf::from(format!("{}.damsel", target.display())),
            root,
        };
        project.cli(None, &["analyze"]);
        project
    }

    /// Runs `damsel-cli <command...> <target>`; it must succeed.
    fn cli(&self, actor: Option<&str>, args: &[&str]) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_damsel-cli"));
        command.env_remove("DAMSEL_ACTOR");
        if let Some(actor) = actor {
            command.env("DAMSEL_ACTOR", actor);
        }
        let output = command
            .arg(args[0])
            .arg(self.root.join("target"))
            .args(&args[1..])
            .output()
            .expect("run damsel-cli");
        assert!(
            output.status.success(),
            "damsel-cli {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Notes of the CLI and of another actor, written before the server
    /// starts.
    fn write_cli_notes(&self) {
        self.cli(
            Some("bob"),
            &[
                "annotate",
                "--function",
                "_exported_sum",
                "--rename",
                "adds",
            ],
        );
        self.cli(
            None,
            &["annotate", "--function", "_helper", "--rename", "tidy"],
        );
        self.cli(
            None,
            &[
                "annotate",
                "--function",
                "0x1000004a0",
                "--comment",
                "helper c",
            ],
        );
        // Inside `_main`, not at its start.
        self.cli(
            None,
            &["annotate", "--at", "0x1000004c0", "--comment", "mid main"],
        );
    }

    fn serve(&self) -> UiServer {
        UiServer::spawn(&["--project".as_ref(), self.dir.as_os_str()])
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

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

/// Writes a note through the server's own route, as the page does.
fn write_note(server: &UiServer, project: &str, function: &str, kind: &str, value: &str) {
    let url = format!(
        "{}/api/projects/{}/annotations",
        server.base_url,
        encode_segment(project)
    );
    let (status, body) = server.send(
        server
            .client()
            .post(url)
            .json(&json!({ "function": function, "kind": kind, "value": value })),
    );
    assert_eq!(status, 200, "write {kind} {value}: {body}");
}

/// A project with six notes: three by the CLI, one by another actor and two
/// through the server.
fn served_project(tag: &str) -> (Project, UiServer, String, String) {
    let project = Project::new(tag);
    project.write_cli_notes();
    let server = project.serve();
    let (image, id) = server.bound_image();
    write_note(&server, &id, "_main", "rename", "entry");
    write_note(
        &server,
        &id,
        "0x1000004b8",
        "comment",
        "parses args | first",
    );
    (project, server, image, id)
}

fn list(server: &UiServer, image: &str, query: &str) -> Value {
    let (status, body) = server.get(&format!("/api/images/{image}/annotations{query}"));
    assert_eq!(status, 200, "annotations{query}: {body}");
    body
}

fn rows(answer: &Value) -> Vec<(String, String, String)> {
    answer["annotations"]
        .as_array()
        .unwrap_or_else(|| panic!("`annotations` is a list: {answer}"))
        .iter()
        .map(|row| {
            (
                row["address"].as_str().unwrap_or("").to_string(),
                row["kind"].as_str().expect("kind").to_string(),
                row["value"].as_str().expect("value").to_string(),
            )
        })
        .collect()
}

fn row(address: &str, kind: &str, value: &str) -> (String, String, String) {
    (address.into(), kind.into(), value.into())
}

fn all_rows() -> Vec<(String, String, String)> {
    vec![
        row("0x100000460", "rename", "adds"),
        row("0x1000004a0", "comment", "helper c"),
        row("0x1000004a0", "rename", "tidy"),
        row("0x1000004b8", "comment", "parses args | first"),
        row("0x1000004b8", "rename", "entry"),
        row("0x1000004c0", "comment", "mid main"),
    ]
}

#[test]
fn lists_every_annotation_by_address_with_its_function() {
    let (_project, server, image, _id) = served_project("all");
    let answer = list(&server, &image, "");

    assert_eq!(answer["total"], 6, "{answer}");
    assert_eq!(answer["offset"], 0);
    assert_eq!(answer["limit"], 100);
    assert_eq!(rows(&answer), all_rows(), "{answer}");

    let by = |address: &str, kind: &str| {
        answer["annotations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["address"] == address && row["kind"] == kind)
            .unwrap_or_else(|| panic!("no {kind} at {address}: {answer}"))
            .clone()
    };
    // A rename of a function: the function is the one renamed, by its new
    // name; the symbol name is the one before.
    let rename = by("0x1000004b8", "rename");
    assert_eq!(rename["object"], "function:0x1000004b8");
    assert_eq!(rename["functionAddress"], "0x1000004b8");
    assert_eq!(rename["functionName"], "entry");
    assert_eq!(rename["symbolName"], "_main");
    assert_eq!(rename["actor"], "ui");
    assert_eq!(rename["deletable"], true);
    // A note inside a function names the function that holds it, by its
    // current name.
    let inside = by("0x1000004c0", "comment");
    assert_eq!(inside["functionAddress"], "0x1000004b8");
    assert_eq!(inside["functionName"], "entry");
    assert_eq!(inside["symbolName"], "_main");
    assert_eq!(inside["actor"], "cli");
    // The server removes what its own actor wrote and nothing else.
    assert_eq!(inside["deletable"], false);
    assert_eq!(by("0x100000460", "rename")["actor"], "bob");
    assert_eq!(by("0x100000460", "rename")["deletable"], false);
    // Every address on the wire is a "0x.." string.
    for row in answer["annotations"].as_array().unwrap() {
        for member in ["address", "functionAddress"] {
            let text = row[member]
                .as_str()
                .unwrap_or_else(|| panic!("{member}: {row}"));
            assert!(text.starts_with("0x") && u64::from_str_radix(&text[2..], 16).is_ok());
        }
    }
}

#[test]
fn filters_by_text_function_name_symbol_name_and_kind() {
    let (_project, server, image, _id) = served_project("filter");
    let found = |query: &str| rows(&list(&server, &image, query));

    // The text of a note, in any case.
    assert_eq!(
        found("?q=HELPER%20C"),
        [row("0x1000004a0", "comment", "helper c")]
    );
    assert_eq!(
        found("?q=%7C%20first"),
        [row("0x1000004b8", "comment", "parses args | first")]
    );
    // The current name of the function that holds the note: the rename of
    // `_main` is "entry", so every note of that function matches.
    let of_main = vec![
        row("0x1000004b8", "comment", "parses args | first"),
        row("0x1000004b8", "rename", "entry"),
        row("0x1000004c0", "comment", "mid main"),
    ];
    assert_eq!(found("?q=entry"), of_main);
    // The name the symbol table gave it.
    assert_eq!(found("?q=_main"), of_main);
    // `_helper` was renamed "tidy": its notes match either name.
    assert_eq!(found("?q=_HELPER").len(), 2);
    assert_eq!(found("?q=TIDY"), found("?q=_helper"));
    // The address.
    assert_eq!(
        found("?q=0x1000004c0"),
        [row("0x1000004c0", "comment", "mid main")]
    );
    // Nothing matches.
    let none = list(&server, &image, "?q=zzz");
    assert_eq!(none["total"], 0);
    assert_eq!(none["annotations"], json!([]));

    // The kind, alone and with the text.
    let renames = found("?kind=rename");
    assert_eq!(
        renames,
        [
            row("0x100000460", "rename", "adds"),
            row("0x1000004a0", "rename", "tidy"),
            row("0x1000004b8", "rename", "entry"),
        ]
    );
    assert_eq!(found("?kind=comment").len(), 3);
    assert_eq!(
        found("?kind=comment&q=entry"),
        [
            row("0x1000004b8", "comment", "parses args | first"),
            row("0x1000004c0", "comment", "mid main"),
        ]
    );
    assert_eq!(list(&server, &image, "?kind=tag")["total"], 0);
}

#[test]
fn pages_by_offset_and_limit_and_the_total_is_the_matches() {
    let (_project, server, image, _id) = served_project("page");
    let all = all_rows();

    let first = list(&server, &image, "?limit=4");
    assert_eq!(first["total"], 6);
    assert_eq!(first["limit"], 4);
    assert_eq!(rows(&first), all[..4]);
    let second = list(&server, &image, "?limit=4&offset=4");
    assert_eq!(second["total"], 6);
    assert_eq!(second["offset"], 4);
    assert_eq!(rows(&second), all[4..]);
    // Past the end: no rows, the same total.
    let past = list(&server, &image, "?offset=60");
    assert_eq!(past["total"], 6);
    assert_eq!(past["annotations"], json!([]));
    // The total under a filter counts the matches, not the page.
    let filtered = list(&server, &image, "?q=entry&limit=1&offset=1");
    assert_eq!(filtered["total"], 3);
    assert_eq!(rows(&filtered), [row("0x1000004b8", "rename", "entry")]);
    // The page is cut at 1 and at 1000.
    assert_eq!(list(&server, &image, "?limit=0")["limit"], 1);
    assert_eq!(list(&server, &image, "?limit=5000")["limit"], 1000);

    for query in ["?offset=-1", "?limit=x", "?offset=1.5", "?kind=note"] {
        let (status, body) = server.get(&format!("/api/images/{image}/annotations{query}"));
        assert_eq!(status, 400, "{query}: {body}");
        assert_eq!(body["code"], "invalid_args", "{query}: {body}");
    }
}

#[test]
fn follows_a_delete_and_an_undo_through_the_existing_routes() {
    let (_project, server, image, id) = served_project("delete");
    let url = format!(
        "{}/api/projects/{}/annotations",
        server.base_url,
        encode_segment(&id)
    );

    let (status, body) = server.send(server.client().delete(&url).json(&json!({
        "function": "0x1000004b8", "kind": "comment", "value": "parses args | first",
    })));
    assert_eq!(status, 200, "{body}");
    let after = list(&server, &image, "");
    assert_eq!(after["total"], 5);
    assert!(!rows(&after).contains(&row("0x1000004b8", "comment", "parses args | first")));

    // What the delete took is written again through the route that adds, as
    // the panel does for its undo.
    write_note(
        &server,
        &id,
        "0x1000004b8",
        "comment",
        "parses args | first",
    );
    assert_eq!(rows(&list(&server, &image, "")), all_rows());

    // The undo of the server takes the newest note, and the list shows it.
    let (status, body) = server.send(server.client().post(format!("{url}/undo")));
    assert_eq!(status, 200, "{body}");
    assert_eq!(list(&server, &image, "")["total"], 5);
}

#[test]
fn a_project_without_notes_lists_none() {
    let project = Project::new("empty");
    let server = project.serve();
    let (image, _) = server.bound_image();
    let answer = list(&server, &image, "");
    assert_eq!(answer["total"], 0);
    assert_eq!(answer["annotations"], json!([]));
}

#[test]
fn only_the_image_of_the_bound_project_has_annotations() {
    let project = Project::new("others");
    let server = project.serve();
    let (bound, _) = server.bound_image();

    // An image that is not the project's: opened by its path.
    let (status, opened) = server.send(
        server
            .client()
            .post(format!("{}/api/images/open", server.base_url))
            .json(&json!({ "path": fixture("elf-x86_64-sample").to_str().expect("path") })),
    );
    assert_eq!(status, 200, "{opened}");
    let other = opened["imageId"].as_str().expect("image id");
    assert_ne!(other, bound);
    let (status, body) = server.get(&format!("/api/images/{other}/annotations"));
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["code"], "annotations_need_project", "{body}");

    // An id the server does not hold.
    let (status, body) = server.get("/api/images/ffff/annotations");
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["code"], "image_not_found", "{body}");
}

#[test]
fn a_server_without_a_project_says_annotations_need_one() {
    let server = UiServer::spawn(&[]);
    let (status, opened) = server.send(
        server
            .client()
            .post(format!("{}/api/images/open", server.base_url))
            .json(&json!({ "path": fixture("arm64-symbolized").to_str().expect("path") })),
    );
    assert_eq!(status, 200, "{opened}");
    let image = opened["imageId"].as_str().expect("image id");
    let (status, body) = server.get(&format!("/api/images/{image}/annotations"));
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["code"], "annotations_need_project", "{body}");
}

#[test]
fn the_route_wants_the_session_token() {
    let project = Project::new("token");
    let server = project.serve();
    let (image, _) = server.bound_image();
    let (status, _) = server.send(Client::new().get(format!(
        "{}/api/images/{image}/annotations",
        server.base_url
    )));
    assert_eq!(status, 401);
}
