//! `GET /api/images/{id}/find-bytes` (#494): the addresses where a byte
//! pattern with `??` wildcards occurs in the mapped sections of an image.
//! Every test talks to a really started server over HTTP, on real
//! fixtures.

use reqwest::StatusCode;
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderValue};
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
        let server = Self {
            child,
            base_url: base.trim_end_matches('/').to_string(),
            token: fragment
                .strip_prefix("token=")
                .expect("token fragment")
                .to_string(),
        };
        let plain = Client::new();
        let deadline = Instant::now() + Duration::from_secs(10);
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

    /// Open a fixture by its path; the answer is the image summary.
    fn open(&self, name: &str) -> Value {
        let path = fixture(name);
        let response = self
            .client()
            .post(self.url("/api/images/open"))
            .json(&json!({ "path": path.to_str().expect("a UTF-8 path") }))
            .send()
            .expect("open request");
        assert_eq!(response.status(), StatusCode::OK);
        response.json().expect("json body")
    }

    fn get(&self, path: &str) -> (StatusCode, Value) {
        let response = self
            .client()
            .get(self.url(path))
            .send()
            .expect("get request");
        let status = response.status();
        // A route the server does not have answers with no body.
        let text = response.text().expect("body text");
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// `find-bytes` for `pattern` with more query parameters.
    fn find(&self, image: &str, pattern: &str, extra: &str) -> (StatusCode, Value) {
        let pattern = pattern.replace(' ', "%20").replace('?', "%3F");
        self.get(&format!(
            "/api/images/{image}/find-bytes?pattern={pattern}{extra}"
        ))
    }

    fn find_ok(&self, image: &str, pattern: &str, extra: &str) -> Value {
        let (status, body) = self.find(image, pattern, extra);
        assert_eq!(status, StatusCode::OK, "{pattern}: {body}");
        body
    }
}

fn image_id(opened: &Value) -> String {
    opened["imageId"].as_str().expect("imageId").to_string()
}

fn addresses(answer: &Value) -> Vec<String> {
    answer["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .map(|found| found["address"].as_str().expect("address").to_string())
        .collect()
}

fn number(text: &str) -> u64 {
    u64::from_str_radix(text.trim_start_matches("0x"), 16).expect("an address")
}

/// The bytes of `[address, address + length)` through the hex route.
fn hex_bytes(server: &UiServer, image: &str, address: u64, length: u64) -> Vec<u8> {
    let mut bytes = Vec::new();
    while (bytes.len() as u64) < length {
        let at = address + bytes.len() as u64;
        let want = (length - bytes.len() as u64).min(4096);
        let (status, body) = server.get(&format!(
            "/api/images/{image}/hex?address={at:#x}&length={want}"
        ));
        assert_eq!(status, StatusCode::OK, "{body}");
        let data = body["data"].as_str().expect("data");
        let chunk = base64_decode(data);
        assert!(!chunk.is_empty(), "no bytes at {at:#x}");
        bytes.extend(chunk);
    }
    bytes
}

fn base64_decode(text: &str) -> Vec<u8> {
    let value = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    let mut out = Vec::new();
    for group in text.as_bytes().chunks(4) {
        let digits: Vec<u8> = group
            .iter()
            .take_while(|&&c| c != b'=')
            .map(|&c| value(c))
            .collect();
        let mut word = 0u32;
        for (index, digit) in digits.iter().enumerate() {
            word |= u32::from(*digit) << (18 - 6 * index);
        }
        for index in 0..digits.len().saturating_sub(1) {
            out.push((word >> (16 - 8 * index)) as u8);
        }
    }
    out
}

fn spaced(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The first instruction of `_exported_sum` in `arm64-symbolized`:
/// `sub sp, sp, #0x20` (0xd10083ff), little-endian.
const SUB_SP_ADDRESS: &str = "0x100000be0";
const SUB_SP_BYTES: &str = "ff 83 00 d1";

#[test]
fn a_pattern_of_instruction_bytes_is_found_at_the_instruction() {
    let server = UiServer::spawn();
    let image = image_id(&server.open("arm64-symbolized"));
    let answer = server.find_ok(&image, SUB_SP_BYTES, "");
    let found = answer["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .find(|found| found["address"] == SUB_SP_ADDRESS)
        .unwrap_or_else(|| panic!("{SUB_SP_ADDRESS} not in {answer}"));
    assert_eq!(found["section"], "__TEXT:__text");
    assert_eq!(found["function"]["name"], "_exported_sum");
    assert_eq!(found["function"]["address"], SUB_SP_ADDRESS);
    assert_eq!(answer["truncated"], false);
}

#[test]
fn the_bytes_the_hex_route_gives_are_found_at_their_address_on_elf() {
    let server = UiServer::spawn();
    let opened = server.open("elf-x86_64-sample");
    let image = image_id(&opened);
    let entry = number(opened["entryPoint"].as_str().expect("entry point"));
    let bytes = hex_bytes(&server, &image, entry, 8);
    let answer = server.find_ok(&image, &spaced(&bytes), "");
    assert!(
        addresses(&answer).contains(&format!("{entry:#x}")),
        "{answer}"
    );
    let first = &answer["matches"][0];
    assert_eq!(first["section"], ".text");
    assert!(first.get("function").is_some(), "{first}");
}

#[test]
fn wildcards_match_any_byte() {
    let server = UiServer::spawn();
    let image = image_id(&server.open("arm64-symbolized"));
    for pattern in [
        "ff 83 ?? d1",
        "ff ?? 00 d1",
        "?? 83 00 d1",
        "ff83??d1",
        "FF 83 ?? D1",
    ] {
        let answer = server.find_ok(&image, pattern, "");
        assert!(
            addresses(&answer).iter().any(|a| a == SUB_SP_ADDRESS),
            "{pattern}: {answer}"
        );
    }
    // A wildcard also matches bytes that a fixed pattern does not name.
    let exact = server.find_ok(&image, SUB_SP_BYTES, "");
    let loose = server.find_ok(&image, "ff 83 ?? ??", "");
    assert!(addresses(&loose).len() >= addresses(&exact).len());
}

#[test]
fn a_pattern_that_is_not_there_has_no_match() {
    let server = UiServer::spawn();
    let image = image_id(&server.open("arm64-symbolized"));
    let answer = server.find_ok(&image, "de ad be ef ca fe 12 34 56 78", "");
    assert_eq!(answer["matches"], json!([]));
    assert_eq!(answer["truncated"], false);
}

#[test]
fn paging_with_after_covers_every_match_once() {
    let server = UiServer::spawn();
    let opened = server.open("arm64-symbolized");
    let image = image_id(&opened);
    let pattern = "fd 7b ?? ??";
    let all = server.find_ok(&image, pattern, "&limit=1000");
    let expected = addresses(&all);
    assert!(expected.len() >= 3, "too few matches to page: {all}");
    assert_eq!(all["truncated"], false);
    let mut sorted = expected.clone();
    sorted.sort_by_key(|address| number(address));
    assert_eq!(expected, sorted, "address order");

    let mut paged = Vec::new();
    let mut after = String::new();
    for _ in 0..expected.len() + 2 {
        let answer = server.find_ok(&image, pattern, &format!("&limit=2{after}"));
        paged.extend(addresses(&answer));
        if answer["truncated"] != true {
            break;
        }
        let next = answer["next"].as_str().expect("next of a truncated page");
        after = format!("&after={next}");
    }
    assert_eq!(paged, expected);
}

#[test]
fn a_section_restricts_the_search() {
    let server = UiServer::spawn();
    let opened = server.open("arm64-symbolized");
    let image = image_id(&opened);
    let inside = server.find_ok(&image, SUB_SP_BYTES, "&section=__TEXT:__text");
    assert!(addresses(&inside).iter().any(|a| a == SUB_SP_ADDRESS));
    let other = opened["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .map(|section| section["name"].as_str().expect("name"))
        .find(|name| *name != "__TEXT:__text")
        .expect("another section");
    let outside = server.find_ok(&image, SUB_SP_BYTES, &format!("&section={other}"));
    assert!(!addresses(&outside).iter().any(|a| a == SUB_SP_ADDRESS));
    let (status, body) = server.find(&image, SUB_SP_BYTES, "&section=__NO:__such");
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "section_not_found");
}

#[test]
fn a_pattern_that_is_no_pattern_is_refused() {
    let server = UiServer::spawn();
    let image = image_id(&server.open("arm64-symbolized"));
    let too_long = vec!["00"; 257].join(" ");
    for (pattern, why) in [
        ("ff 8", "odd digits"),
        ("abc", "odd digits"),
        ("zz 00", "non-hex"),
        ("?? ??", "all wildcards"),
        ("??", "all wildcards"),
        ("?", "a single question mark"),
        ("", "empty"),
        ("4 8b", "a byte split by a space"),
        (too_long.as_str(), "over 256 bytes"),
    ] {
        let (status, body) = server.find(&image, pattern, "");
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {body}");
        assert_eq!(body["error"]["code"], "invalid_args", "{why}: {body}");
        assert!(
            !body["error"]["message"].as_str().unwrap_or("").is_empty(),
            "{why}: {body}"
        );
    }
    let max = vec!["00"; 255].join(" ") + " 01";
    let (status, body) = server.find(&image, &max, "");
    assert_eq!(status, StatusCode::OK, "256 bytes: {body}");
}

#[test]
fn a_missing_pattern_a_bad_limit_or_a_bad_after_is_refused() {
    let server = UiServer::spawn();
    let image = image_id(&server.open("arm64-symbolized"));
    let (status, body) = server.get(&format!("/api/images/{image}/find-bytes"));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    for extra in ["&limit=0", "&limit=abc", "&after=zz"] {
        let (status, body) = server.find(&image, SUB_SP_BYTES, extra);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{extra}: {body}");
        assert_eq!(body["error"]["code"], "invalid_args", "{extra}: {body}");
    }
    // A limit over 1000 is cut to 1000.
    let answer = server.find_ok(&image, SUB_SP_BYTES, "&limit=5000");
    assert!(answer["matches"].is_array());
}

#[test]
fn an_unknown_image_is_not_found() {
    let server = UiServer::spawn();
    let (status, body) = server.find("nope", SUB_SP_BYTES, "");
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "image_not_found");
}

#[test]
fn a_request_without_the_token_is_refused() {
    let server = UiServer::spawn();
    let image = image_id(&server.open("arm64-symbolized"));
    let response = Client::new()
        .get(server.url(&format!(
            "/api/images/{image}/find-bytes?pattern=ff%2083%2000%20d1"
        )))
        .send()
        .expect("request without a token");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}
