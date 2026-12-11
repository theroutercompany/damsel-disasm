//! `GET /api/images/{id}/sections` (#527): the sections of an image with
//! their permissions, sizes and entropy. Every test talks to a really
//! started server over HTTP, on a real Mach-O fixture and real ELF fixtures.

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

    fn sections(&self, image: &str) -> Response {
        self.client()
            .get(self.url(&format!("/api/images/{image}/sections")))
            .send()
            .expect("sections request")
    }

    /// The answer of a request that must succeed.
    fn sections_ok(&self, image: &str) -> Value {
        let response = self.sections(image);
        let status = response.status();
        let text = response.text().expect("body");
        assert_eq!(status, StatusCode::OK, "sections: {text}");
        serde_json::from_str(&text).expect("json body")
    }
}

fn plain_client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("http client")
}

/// The section called `name` (and in `segment`, where given).
fn section<'a>(answer: &'a Value, name: &str, segment: Option<&str>) -> &'a Value {
    answer["sections"]
        .as_array()
        .expect("sections array")
        .iter()
        .find(|entry| {
            entry["name"] == name && segment.is_none_or(|segment| entry["segment"] == segment)
        })
        .unwrap_or_else(|| panic!("no section {name} in {answer}"))
}

/// Facts that hold for every section of every image.
fn check_every_section(answer: &Value) {
    let sections = answer["sections"].as_array().expect("sections array");
    assert!(!sections.is_empty());
    for entry in sections {
        let address = entry["address"].as_str().expect("address is a string");
        assert!(address.starts_with("0x"), "{entry}");
        let size = entry["size"].as_u64().expect("size");
        let file_size = entry["fileSize"].as_u64().expect("fileSize");
        assert!(file_size <= size, "{entry}");
        assert!(entry["sampled"].is_boolean(), "{entry}");
        match entry["entropy"].as_f64() {
            Some(entropy) => {
                assert!(file_size > 0, "entropy without file bytes: {entry}");
                assert!((0.0..=8.0).contains(&entropy), "{entry}");
            }
            None => assert_eq!(file_size, 0, "no entropy for file bytes: {entry}"),
        }
    }
    let file = &answer["file"];
    assert!(file["size"].as_u64().expect("file size") > 0);
    let entropy = file["entropy"].as_f64().expect("file entropy");
    assert!((0.0..=8.0).contains(&entropy));
    assert_eq!(file["sampled"], false);
}

// --- Mach-O.

#[test]
fn macho_sections_say_their_permissions_sizes_and_entropy() {
    let server = UiServer::spawn();
    let image = server.open("import-lazy");
    let answer = server.sections_ok(&image);
    check_every_section(&answer);

    let text = section(&answer, "__text", Some("__TEXT"));
    assert_eq!(text["address"], "0x1000005b8");
    assert_eq!(text["size"], 0x128);
    assert_eq!(text["fileSize"], 0x128);
    assert_eq!(text["read"], true);
    assert_eq!(text["write"], false);
    assert_eq!(text["execute"], true);
    assert!(text["entropy"].as_f64().expect("text entropy") > 0.0);

    let data = section(&answer, "__data", Some("__DATA"));
    assert_eq!(data["read"], true);
    assert_eq!(data["write"], true);
    assert_eq!(data["execute"], false);

    let cstring = section(&answer, "__cstring", Some("__TEXT"));
    assert_eq!(cstring["write"], false);
    assert_eq!(cstring["execute"], false);
}

#[test]
fn macho_zero_fill_section_has_no_file_bytes_and_no_entropy() {
    let server = UiServer::spawn();
    let image = server.open("bss-flat-sample");
    let answer = server.sections_ok(&image);
    check_every_section(&answer);

    let bss = section(&answer, "__bss", Some("__DATA"));
    assert_eq!(bss["size"], 0x1000);
    assert_eq!(bss["fileSize"], 0);
    assert!(bss["entropy"].is_null(), "{bss}");
    assert_eq!(bss["write"], true);
}

#[test]
fn a_second_request_gives_the_same_answer() {
    let server = UiServer::spawn();
    let image = server.open("import-lazy");
    let first = server.sections_ok(&image);
    let second = server.sections_ok(&image);
    assert_eq!(first, second);
}

// --- ELF.

#[test]
fn elf_text_is_executable_and_not_writable() {
    let server = UiServer::spawn();
    let image = server.open("elf-x86_64-sample");
    let answer = server.sections_ok(&image);
    check_every_section(&answer);

    let text = section(&answer, ".text", None);
    assert_eq!(text["address"], "0x2012c0");
    assert_eq!(text["size"], 0x11d);
    assert_eq!(text["fileSize"], 0x11d);
    assert_eq!(text["read"], true);
    assert_eq!(text["write"], false);
    assert_eq!(text["execute"], true);
    assert!(text["segment"].is_null(), "an ELF section has no segment");
    assert!(text["entropy"].as_f64().expect("text entropy") > 0.0);
}

#[test]
fn elf_bss_is_writable_and_has_no_file_bytes() {
    let server = UiServer::spawn();
    let image = server.open("elf-x86_64-sample");
    let answer = server.sections_ok(&image);

    let bss = section(&answer, ".bss", None);
    assert_eq!(bss["size"], 4);
    assert_eq!(bss["fileSize"], 0);
    assert!(bss["entropy"].is_null(), "{bss}");
    assert_eq!(bss["write"], true);
    assert_eq!(bss["execute"], false);
}

#[test]
fn elf_aarch64_sections_are_listed() {
    let server = UiServer::spawn();
    let image = server.open("elf-aarch64-sample");
    let answer = server.sections_ok(&image);
    check_every_section(&answer);
    assert_eq!(section(&answer, ".text", None)["execute"], true);
}

// --- Errors and the checks every image route has.

#[test]
fn sections_of_an_unknown_image_is_not_found() {
    let server = UiServer::spawn();
    let response = server.sections("no-such-image");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body: Value = response.json().expect("json body");
    assert_eq!(body["code"], "image_not_found");
}

#[test]
fn sections_without_a_token_is_refused() {
    let server = UiServer::spawn();
    let image = server.open("import-lazy");
    let response = plain_client()
        .get(server.url(&format!("/api/images/{image}/sections")))
        .send()
        .expect("sections without a token");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[test]
fn sections_from_a_foreign_origin_or_host_is_refused() {
    let server = UiServer::spawn();
    let image = server.open("import-lazy");
    let path = format!("/api/images/{image}/sections");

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
}
