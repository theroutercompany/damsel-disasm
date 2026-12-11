//! `GET /api/images/{id}/exports` (#526): the exported symbols of an image,
//! filtered by name, sorted and paged. Every test talks to a really started
//! server over HTTP, on a real Mach-O fixture and a real ELF fixture.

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

    fn exports(&self, image: &str, query: &str) -> Response {
        self.client()
            .get(self.url(&format!("/api/images/{image}/exports{query}")))
            .send()
            .expect("exports request")
    }

    /// The answer of a request that must succeed.
    fn exports_ok(&self, image: &str, query: &str) -> Value {
        let response = self.exports(image, query);
        let status = response.status();
        let text = response.text().expect("body");
        assert_eq!(status, StatusCode::OK, "exports{query}: {text}");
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
    answer["exports"]
        .as_array()
        .expect("exports array")
        .iter()
        .map(|entry| entry["name"].as_str().expect("name"))
        .collect()
}

fn entry<'a>(answer: &'a Value, name: &str) -> &'a Value {
    answer["exports"]
        .as_array()
        .expect("exports array")
        .iter()
        .find(|entry| entry["name"] == name)
        .unwrap_or_else(|| panic!("{name} is not exported: {answer}"))
}

// --- Mach-O.

#[test]
fn macho_exports_are_the_defined_external_symbols_sorted_by_name() {
    let server = UiServer::spawn();
    let image = server.open("arm64-symbolized");
    let answer = server.exports_ok(&image, "");

    // `_helper` and `__dyld_private` are local; `_puts` and the other
    // imports are not defined here.
    assert_eq!(
        names(&answer),
        ["__mh_execute_header", "_exported_sum", "_main"]
    );
    assert_eq!(answer["total"], 3);
    assert_eq!(answer["offset"], 0);

    let sum = entry(&answer, "_exported_sum");
    assert_eq!(sum["address"], "0x100000460");
    assert_eq!(sum["kind"], "code");
    assert_eq!(sum["section"], "__text");
    assert_eq!(entry(&answer, "_main")["address"], "0x1000004b8");
}

#[test]
fn macho_exports_leave_out_private_externs_and_say_data_from_code() {
    let server = UiServer::spawn();
    let image = server.open("export-kinds");
    let answer = server.exports_ok(&image, "");

    // `_main` and `__mh_execute_header` are private externals here.
    assert_eq!(
        names(&answer),
        [
            "_exported_absolute",
            "_exported_regular",
            "_exported_tls",
            "_exported_weak"
        ]
    );
    let regular = entry(&answer, "_exported_regular");
    assert_eq!(regular["address"], "0x1000004f8");
    assert_eq!(regular["kind"], "code");
    let weak = entry(&answer, "_exported_weak");
    assert_eq!(weak["address"], "0x100000500");
    assert_eq!(weak["kind"], "code");
    let tls = entry(&answer, "_exported_tls");
    assert_eq!(tls["address"], "0x100008000");
    assert_eq!(tls["kind"], "data");
    assert_eq!(tls["section"], "__thread_vars");
    // An absolute symbol has a value, no section: the answer says null.
    let absolute = entry(&answer, "_exported_absolute");
    assert_eq!(absolute["address"], "0x1234");
    assert!(absolute["section"].is_null());
    assert!(absolute["kind"].is_null());
}

#[test]
fn macho_exports_page_with_offset_and_limit() {
    let server = UiServer::spawn();
    let image = server.open("export-kinds");
    let all = ["_exported_absolute", "_exported_regular", "_exported_tls", "_exported_weak"];

    let first = server.exports_ok(&image, "?offset=0&limit=3");
    assert_eq!(names(&first), all[..3]);
    assert_eq!(first["total"], 4);

    let second = server.exports_ok(&image, "?offset=3&limit=3");
    assert_eq!(names(&second), all[3..]);
    assert_eq!(second["offset"], 3);

    let beyond = server.exports_ok(&image, "?offset=50&limit=3");
    assert!(names(&beyond).is_empty());
    assert_eq!(beyond["total"], 4);
}

#[test]
fn exports_filter_by_name_without_regard_to_case_and_count_the_matches() {
    let server = UiServer::spawn();
    let image = server.open("export-kinds");

    let answer = server.exports_ok(&image, "?q=EXPORTED_T");
    assert_eq!(names(&answer), ["_exported_tls"]);
    assert_eq!(answer["total"], 1);

    // The filter applies before the paging.
    let paged = server.exports_ok(&image, "?q=_exported_&offset=2&limit=1");
    assert_eq!(names(&paged), ["_exported_tls"]);
    assert_eq!(paged["total"], 4);

    let none = server.exports_ok(&image, "?q=no-such-export");
    assert!(names(&none).is_empty());
    assert_eq!(none["total"], 0);
}

#[test]
fn exports_limit_is_capped() {
    let server = UiServer::spawn();
    let image = server.open("export-kinds");
    let answer = server.exports_ok(&image, "?limit=999999999");
    assert_eq!(answer["total"], 4);
    assert!(answer["limit"].as_u64().is_some_and(|limit| limit <= 1000));
}

// --- ELF.

#[test]
fn elf_exports_are_the_global_symbols_and_not_the_local_ones() {
    let server = UiServer::spawn();
    let image = server.open("elf-x86_64-strings");
    let answer = server.exports_ok(&image, "");

    // `usage_text`, `keep.specialized.1` and the other statics are LOCAL.
    assert_eq!(names(&answer), ["_start", "keep", "strings_sink"]);
    assert_eq!(answer["total"], 3);
    let keep = entry(&answer, "keep");
    assert_eq!(keep["address"], "0x2012a0");
    assert_eq!(keep["kind"], "code");
    assert!(keep["section"].as_str().is_some_and(|section| !section.is_empty()));
    let sink = entry(&answer, "strings_sink");
    assert_eq!(sink["address"], "0x202320");
    assert_eq!(sink["kind"], "data");
}

#[test]
fn elf_exports_list_every_global_of_a_sample_and_page_and_filter() {
    let server = UiServer::spawn();
    for (name, base) in [("elf-x86_64-sample", "0x2012c0"), ("elf-aarch64-sample", "0x2102d4")] {
        let image = server.open(name);
        let answer = server.exports_ok(&image, "");
        assert_eq!(
            names(&answer),
            [
                "_start",
                "add_bias",
                "checked_div",
                "classify",
                "early_return",
                "sample_main",
                "sample_sink",
                "several_returns",
                "sum_to"
            ],
            "{name}"
        );
        assert_eq!(entry(&answer, "add_bias")["address"], base, "{name}");
        // The aarch64 `$x.0` and `$d.1` markers are local.
        assert_eq!(answer["total"], 9, "{name}");

        let page = server.exports_ok(&image, "?q=SAMPLE&offset=1&limit=1");
        assert_eq!(names(&page), ["sample_sink"], "{name}");
        assert_eq!(page["total"], 2, "{name}");
    }
}

// --- Errors and the checks every image route has.

#[test]
fn exports_of_an_unknown_image_is_not_found() {
    let server = UiServer::spawn();
    let response = server.exports("no-such-image", "");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body: Value = response.json().expect("json body");
    assert_eq!(body["code"], "image_not_found");
}

#[test]
fn exports_with_a_malformed_paging_value_is_refused() {
    let server = UiServer::spawn();
    let image = server.open("export-kinds");
    for query in ["?offset=-1", "?limit=abc", "?offset=1.5"] {
        let response = server.exports(&image, query);
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
        let body: Value = response.json().expect("json body");
        assert_eq!(body["code"], "invalid_args", "{query}");
        assert!(body["message"].as_str().is_some_and(|m| !m.is_empty()));
    }
}

#[test]
fn exports_without_a_token_is_refused() {
    let server = UiServer::spawn();
    let image = server.open("export-kinds");
    let response = plain_client()
        .get(server.url(&format!("/api/images/{image}/exports")))
        .send()
        .expect("exports without a token");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[test]
fn exports_with_a_wrong_token_is_refused() {
    let server = UiServer::spawn();
    let image = server.open("export-kinds");
    let wrong: String = server
        .token
        .chars()
        .map(|c| if c == '0' { '1' } else { '0' })
        .collect();
    let response = plain_client()
        .get(server.url(&format!("/api/images/{image}/exports")))
        .header(TOKEN_HEADER, wrong)
        .send()
        .expect("exports with a wrong token");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[test]
fn exports_from_a_foreign_origin_or_host_is_refused() {
    let server = UiServer::spawn();
    let image = server.open("export-kinds");
    let path = format!("/api/images/{image}/exports");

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
