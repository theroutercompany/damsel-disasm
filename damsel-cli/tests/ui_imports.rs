//! `GET /api/images/{id}/imports` (#493): the imports of an image, filtered
//! by name, sorted and paged. Every test talks to a really started server
//! over HTTP, on a real Mach-O fixture and a real ELF fixture.

use reqwest::StatusCode;
use reqwest::blocking::{Client, Response};
use reqwest::header::{HOST, HeaderMap, HeaderValue, ORIGIN};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const TOKEN_HEADER: &str = "x-damsel-token";

/// The imports of `fixtures/bin/import-lazy`, by name: three non-lazy
/// binds, six lazy ones.
const LAZY_NAMES: [&str; 9] = [
    "___snprintf_chk",
    "___stack_chk_fail",
    "___stack_chk_guard",
    "___stderrp",
    "_fprintf",
    "_puts",
    "_strcmp",
    "_strlen",
    "dyld_stub_binder",
];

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
    port: u16,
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
            token,
            port,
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

    /// Opens a fixture by its path and answers the id of the image.
    fn open(&self, name: &str) -> String {
        let response = self
            .client()
            .post(self.url("/api/images/open"))
            .json(&json!({ "path": fixture(name).to_str().expect("UTF-8 path") }))
            .send()
            .expect("open request");
        assert_eq!(response.status(), StatusCode::OK, "open {name}");
        let answer: Value = response.json().expect("open answer");
        answer["imageId"].as_str().expect("image id").to_string()
    }

    fn imports(&self, image: &str, query: &str) -> Response {
        self.client()
            .get(self.url(&format!("/api/images/{image}/imports{query}")))
            .send()
            .expect("imports request")
    }

    /// The answer of a request that must succeed.
    fn imports_ok(&self, image: &str, query: &str) -> Value {
        let response = self.imports(image, query);
        let status = response.status();
        let text = response.text().expect("body");
        assert_eq!(status, StatusCode::OK, "imports{query}: {text}");
        serde_json::from_str(&text).expect("json body")
    }
}

fn plain_client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("http client")
}

fn names(answer: &Value) -> Vec<&str> {
    answer["imports"]
        .as_array()
        .expect("imports array")
        .iter()
        .map(|entry| entry["name"].as_str().expect("name"))
        .collect()
}

// --- Mach-O.

#[test]
fn macho_imports_are_listed_sorted_by_name_with_their_fields() {
    let server = UiServer::spawn();
    let image = server.open("import-lazy");
    let answer = server.imports_ok(&image, "");

    assert_eq!(names(&answer), LAZY_NAMES);
    assert_eq!(answer["total"], 9);
    assert_eq!(answer["offset"], 0);

    let entries = answer["imports"].as_array().expect("imports array");
    let puts = entries
        .iter()
        .find(|entry| entry["name"] == "_puts")
        .expect("_puts");
    assert_eq!(puts["library"], "/usr/lib/libSystem.B.dylib");
    assert_eq!(puts["address"], "0x100008018");
    assert_eq!(puts["lazy"], true);
    assert_eq!(puts["weak"], false);

    let stderrp = entries
        .iter()
        .find(|entry| entry["name"] == "___stderrp")
        .expect("___stderrp");
    assert_eq!(stderrp["address"], "0x100004008");
    assert_eq!(stderrp["lazy"], false);
}

#[test]
fn macho_imports_page_with_offset_and_limit() {
    let server = UiServer::spawn();
    let image = server.open("import-lazy");

    let first = server.imports_ok(&image, "?offset=0&limit=4");
    assert_eq!(names(&first), LAZY_NAMES[..4]);
    assert_eq!(first["total"], 9);

    let second = server.imports_ok(&image, "?offset=4&limit=4");
    assert_eq!(names(&second), LAZY_NAMES[4..8]);
    assert_eq!(second["offset"], 4);

    let last = server.imports_ok(&image, "?offset=8&limit=4");
    assert_eq!(names(&last), LAZY_NAMES[8..]);

    // Past the end: no rows, and the total is still said.
    let beyond = server.imports_ok(&image, "?offset=50&limit=4");
    assert!(names(&beyond).is_empty());
    assert_eq!(beyond["total"], 9);
}

#[test]
fn imports_filter_by_name_without_regard_to_case_and_count_the_matches() {
    let server = UiServer::spawn();
    let image = server.open("import-lazy");

    let answer = server.imports_ok(&image, "?q=STACK");
    assert_eq!(names(&answer), ["___stack_chk_fail", "___stack_chk_guard"]);
    assert_eq!(answer["total"], 2, "the total counts the matches");

    // The filter applies before the paging.
    let paged = server.imports_ok(&image, "?q=_str&offset=1&limit=1");
    assert_eq!(names(&paged), ["_strlen"]);
    assert_eq!(paged["total"], 2);

    let none = server.imports_ok(&image, "?q=no-such-import");
    assert!(names(&none).is_empty());
    assert_eq!(none["total"], 0);
}

#[test]
fn imports_limit_is_capped() {
    let server = UiServer::spawn();
    let image = server.open("import-lazy");
    let answer = server.imports_ok(&image, "?limit=999999999");
    assert_eq!(answer["total"], 9);
    assert!(answer["limit"].as_u64().is_some_and(|limit| limit <= 1000));
}

// --- ELF.

/// No ELF fixture the page can open names an import (the ones with an
/// external are object files, which the page refuses): the route answers
/// the same shape with an empty list, for the whole list and for a filter.
#[test]
fn elf_without_imports_has_an_empty_list() {
    let server = UiServer::spawn();
    for name in ["elf-x86_64-sample", "elf-aarch64-sample"] {
        let image = server.open(name);
        for query in ["", "?q=anything", "?offset=3&limit=10"] {
            let answer = server.imports_ok(&image, query);
            assert!(names(&answer).is_empty(), "{name}{query}");
            assert_eq!(answer["total"], 0, "{name}{query}");
            assert!(answer["imports"].is_array(), "{name}{query}");
        }
    }
}

// --- Errors and the checks every image route has.

#[test]
fn imports_of_an_unknown_image_is_not_found() {
    let server = UiServer::spawn();
    let response = server.imports("no-such-image", "");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body: Value = response.json().expect("json body");
    assert_eq!(body["code"], "image_not_found");
}

#[test]
fn imports_with_a_malformed_paging_value_is_refused() {
    let server = UiServer::spawn();
    let image = server.open("import-lazy");
    for query in ["?offset=-1", "?limit=abc", "?offset=1.5"] {
        let response = server.imports(&image, query);
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
        let body: Value = response.json().expect("json body");
        assert_eq!(body["code"], "invalid_args", "{query}");
        assert!(body["message"].as_str().is_some_and(|m| !m.is_empty()));
    }
}

#[test]
fn imports_without_a_token_is_refused() {
    let server = UiServer::spawn();
    let image = server.open("import-lazy");
    let response = plain_client()
        .get(server.url(&format!("/api/images/{image}/imports")))
        .send()
        .expect("imports without a token");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[test]
fn imports_with_a_wrong_token_is_refused() {
    let server = UiServer::spawn();
    let image = server.open("import-lazy");
    let wrong: String = server
        .token
        .chars()
        .map(|c| if c == '0' { '1' } else { '0' })
        .collect();
    let response = plain_client()
        .get(server.url(&format!("/api/images/{image}/imports")))
        .header(TOKEN_HEADER, wrong)
        .send()
        .expect("imports with a wrong token");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[test]
fn imports_from_a_foreign_origin_or_host_is_refused() {
    let server = UiServer::spawn();
    let image = server.open("import-lazy");
    let path = format!("/api/images/{image}/imports");

    let foreign_origin = server
        .client()
        .get(server.url(&path))
        .header(ORIGIN, "https://evil.example")
        .send()
        .expect("cross-origin request");
    assert_eq!(foreign_origin.status(), StatusCode::FORBIDDEN);

    let foreign_host = server
        .client()
        .get(server.url(&path))
        .header(HOST, format!("evil.example:{}", server.port))
        .send()
        .expect("foreign host request");
    assert_eq!(foreign_host.status(), StatusCode::FORBIDDEN);

    // The page's own origin is accepted.
    let same = server
        .client()
        .get(server.url(&path))
        .header(ORIGIN, server.base_url.as_str())
        .send()
        .expect("same-origin request");
    assert_eq!(same.status(), StatusCode::OK);
}
