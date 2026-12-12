//! `GET /api/images/{id}/call-path` (WEB-F40): the shortest call paths between
//! two functions of an image. Every test talks to a really started server
//! over HTTP, on a real Mach-O fixture, a real ELF fixture and crafted ELF
//! files with call graphs of a chosen shape.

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
        self.open_path(&fixture(name))
    }

    fn open_path(&self, path: &Path) -> String {
        let name = path.display();
        let response = self
            .client()
            .post(self.url("/api/images/open"))
            .json(&json!({ "path": path.to_str().expect("UTF-8 path") }))
            .send()
            .expect("open request");
        assert_eq!(response.status(), StatusCode::OK, "open {name}");
        let answer: Value = response.json().expect("open answer");
        answer["imageId"].as_str().expect("image id").to_string()
    }

    fn call_path(&self, image: &str, query: &str) -> Response {
        self.client()
            .get(self.url(&format!("/api/images/{image}/call-path{query}")))
            .send()
            .expect("call-path request")
    }

    /// The answer of one request that must succeed, whether or not the
    /// index of the image is built yet.
    fn call_path_once(&self, image: &str, query: &str) -> Value {
        let response = self.call_path(image, query);
        let status = response.status();
        let text = response.text().expect("body");
        assert_eq!(status, StatusCode::OK, "call-path{query}: {text}");
        serde_json::from_str(&text).expect("json body")
    }

    /// The answer of a request that must succeed: asked again while the
    /// index of the image is being built.
    fn call_path_ok(&self, image: &str, query: &str) -> Value {
        for _ in 0..5000 {
            let answer = self.call_path_once(image, query);
            if answer["stopped"] != "index_building" {
                return answer;
            }
        }
        panic!("the index of the image was never built: call-path{query}");
    }
}

fn plain_client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("http client")
}

/// The functions of a path as `name` and the call site in it, in order.
fn steps(path: &Value) -> Vec<(String, Option<String>)> {
    path["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .map(|step| {
            (
                step["name"].as_str().unwrap_or("").to_string(),
                step["site"].as_str().map(str::to_string),
            )
        })
        .collect()
}

fn hop(name: &str, site: Option<&str>) -> (String, Option<String>) {
    (name.to_string(), site.map(str::to_string))
}

fn paths(answer: &Value) -> &Vec<Value> {
    answer["paths"].as_array().expect("paths")
}

// --- Real fixtures.

#[test]
fn an_arm64_macho_has_a_path_between_two_functions_with_call_sites() {
    let server = UiServer::spawn();
    let image = server.open("arm64-symbolized");
    // _main -> _exported_sum -> _helper
    let answer = server.call_path_ok(&image, "?from=0x1000004b8&to=0x1000004a0");
    assert_eq!(answer["found"], true);
    assert_eq!(answer["complete"], true);
    assert_eq!(answer["stopped"], Value::Null);
    assert_eq!(answer["to"], "0x1000004a0");
    assert_eq!(answer["from"], "0x1000004b8");
    assert_eq!(answer["reverse"], false);
    assert_eq!(answer["indirect_calls"], "not_followed");
    assert_eq!(paths(&answer).len(), 1);
    let path = &paths(&answer)[0];
    assert_eq!(path["length"], 2);
    assert_eq!(path["origin"], "from");
    assert_eq!(
        steps(path),
        [
            hop("_main", Some("0x1000004dc")),
            hop("_exported_sum", Some("0x100000488")),
            hop("_helper", None),
        ]
    );
    assert_eq!(path["steps"][0]["address"], "0x1000004b8");
    assert_eq!(path["steps"][2]["address"], "0x1000004a0");
    assert_eq!(answer["index"]["complete"], true);
    assert_eq!(answer["index"]["functions"], 4);
    assert_eq!(answer["index"]["edges"], 3);
}

#[test]
fn any_entry_point_is_the_entry_of_an_executable_and_not_its_exports() {
    let server = UiServer::spawn();
    let image = server.open("arm64-symbolized");
    // _exported_sum is in the symbol table's exports but this is an
    // executable: the origin is its entry point, _main.
    let answer = server.call_path_ok(&image, "?from=entry&to=0x1000004a0");
    assert_eq!(answer["from"], "entry");
    assert_eq!(paths(&answer).len(), 1);
    let path = &paths(&answer)[0];
    assert_eq!(path["length"], 2);
    assert_eq!(path["origin"], "entry");
    assert_eq!(
        steps(path),
        [
            hop("_main", Some("0x1000004dc")),
            hop("_exported_sum", Some("0x100000488")),
            hop("_helper", None)
        ]
    );
}

#[test]
fn the_entry_as_target_is_a_path_of_no_calls_and_says_it_is_the_entry() {
    let server = UiServer::spawn();
    let image = server.open("arm64-symbolized");
    let answer = server.call_path_ok(&image, "?from=entry&to=0x1000004b8");
    assert_eq!(paths(&answer).len(), 1);
    assert_eq!(paths(&answer)[0]["length"], 0);
    assert_eq!(paths(&answer)[0]["origin"], "entry");
    assert_eq!(answer["target_is"], "entry");
    // Any other function is no entry.
    let other = server.call_path_ok(&image, "?from=entry&to=0x1000004a0");
    assert_eq!(other["target_is"], Value::Null);
}

#[test]
fn reverse_to_the_entry_says_the_target_is_the_entry() {
    let server = UiServer::spawn();
    let image = server.open("arm64-symbolized");
    let answer = server.call_path_ok(&image, "?to=0x1000004b8&reverse=1");
    assert_eq!(answer["found"], false);
    assert_eq!(answer["complete"], true);
    assert_eq!(answer["target_is"], "entry");
}

#[test]
fn a_path_from_an_address_inside_a_function_starts_at_that_function() {
    let server = UiServer::spawn();
    let image = server.open("arm64-symbolized");
    // 0x1000004c8 is inside _main; the target 0x1000004a8 inside _helper.
    let answer = server.call_path_ok(&image, "?from=0x1000004c8&to=0x1000004a8");
    let path = &paths(&answer)[0];
    assert_eq!(path["steps"][0]["name"], "_main");
    assert_eq!(path["steps"][2]["name"], "_helper");
    assert_eq!(path["steps"][2]["address"], "0x1000004a0");
}

#[test]
fn a_call_to_a_stub_is_a_hop_to_the_stub_address() {
    let server = UiServer::spawn();
    let image = server.open("arm64-symbolized");
    let answer = server.call_path_ok(&image, "?from=0x1000004b8&to=0x1000004f4");
    let path = &paths(&answer)[0];
    assert_eq!(path["length"], 1);
    assert_eq!(path["steps"][0]["site"], "0x1000004d0");
    assert_eq!(path["steps"][1]["address"], "0x1000004f4");
}

#[test]
fn no_path_against_the_direction_of_the_calls_is_found_and_complete() {
    let server = UiServer::spawn();
    let image = server.open("arm64-symbolized");
    let answer = server.call_path_ok(&image, "?from=0x1000004a0&to=0x1000004b8");
    assert_eq!(answer["found"], false);
    assert_eq!(answer["complete"], true);
    assert!(paths(&answer).is_empty());
}

#[test]
fn a_function_is_a_path_of_length_zero_to_itself() {
    let server = UiServer::spawn();
    let image = server.open("arm64-symbolized");
    let answer = server.call_path_ok(&image, "?from=0x1000004a0&to=0x1000004a0");
    assert_eq!(paths(&answer).len(), 1);
    assert_eq!(paths(&answer)[0]["length"], 0);
    assert_eq!(steps(&paths(&answer)[0]), [hop("_helper", None)]);
}

#[test]
fn an_x86_64_elf_has_a_path_from_the_entry_to_a_leaf() {
    let server = UiServer::spawn();
    let image = server.open("elf-x86_64-sample");
    // _start -> sample_main -> sum_to -> add_bias
    let answer = server.call_path_ok(&image, "?from=0x201340&to=0x2012c0");
    assert_eq!(paths(&answer).len(), 1);
    assert_eq!(
        steps(&paths(&answer)[0]),
        [
            hop("_start", Some("0x201341")),
            hop("sample_main", Some("0x20131a")),
            hop("sum_to", Some("0x2012e3")),
            hop("add_bias", None),
        ]
    );
    assert_eq!(paths(&answer)[0]["origin"], "from");
    // add_bias is a global symbol of the symbol table, not an entry: from
    // the entry it takes the calls.
    let entry = server.call_path_ok(&image, "?from=entry&to=0x2012c0");
    assert_eq!(paths(&entry)[0]["length"], 3);
    assert_eq!(paths(&entry)[0]["origin"], "entry");
    assert_eq!(steps(&paths(&entry)[0])[0].0, "_start");
}

#[test]
fn reverse_names_who_reaches_the_target_from_anywhere() {
    let server = UiServer::spawn();
    let image = server.open("elf-x86_64-sample");
    let answer = server.call_path_ok(&image, "?to=0x2012c0&reverse=1");
    assert_eq!(answer["reverse"], true);
    let found = paths(&answer);
    assert!(!found.is_empty());
    // The paths run from the origin to the target, shortest first.
    let lengths: Vec<u64> = found
        .iter()
        .map(|path| path["length"].as_u64().expect("length"))
        .collect();
    assert!(
        lengths.windows(2).all(|pair| pair[0] <= pair[1]),
        "{lengths:?}"
    );
    let from_start = found
        .iter()
        .find(|path| path["steps"][0]["name"] == "_start")
        .expect("a path from _start");
    assert_eq!(from_start["origin"], "entry");
    assert_eq!(steps(from_start).last().expect("last").0, "add_bias");
    assert_eq!(steps(from_start)[1], hop("sample_main", Some("0x20131a")));
}

#[test]
fn an_x86_64_elf_with_plt_calls_reaches_the_plt_stub() {
    let server = UiServer::spawn();
    let image = server.open("elf-plt-x86_64");
    let answer = server.call_path_ok(&image, "?from=0x1460&to=0x1490");
    let path = &paths(&answer)[0];
    assert_eq!(path["steps"][0]["name"], "_start");
    assert_eq!(path["steps"][1]["name"], "plt_main");
    assert_eq!(path["steps"][1]["site"], "0x1433");
    assert_eq!(path["steps"][2]["address"], "0x1490");
}

// --- Requests that are refused.

#[test]
fn bad_requests_are_refused_with_a_code() {
    let server = UiServer::spawn();
    let image = server.open("arm64-symbolized");
    for (query, status, code) in [
        ("", StatusCode::BAD_REQUEST, "invalid_args"),
        ("?from=entry", StatusCode::BAD_REQUEST, "invalid_args"),
        ("?to=0x1000004a0", StatusCode::BAD_REQUEST, "invalid_args"),
        (
            "?from=main&to=0x1000004a0",
            StatusCode::BAD_REQUEST,
            "invalid_args",
        ),
        (
            "?from=entry&to=nope",
            StatusCode::BAD_REQUEST,
            "invalid_args",
        ),
        (
            "?from=entry&to=0x1000004a0&max_paths=0",
            StatusCode::BAD_REQUEST,
            "invalid_args",
        ),
        (
            "?from=entry&to=0x1000004a0&max_paths=11",
            StatusCode::BAD_REQUEST,
            "invalid_args",
        ),
        (
            "?from=entry&to=0x1000004a0&max_paths=x",
            StatusCode::BAD_REQUEST,
            "invalid_args",
        ),
        (
            "?from=entry&to=0x1000004a0&reverse=maybe",
            StatusCode::BAD_REQUEST,
            "invalid_args",
        ),
        (
            "?from=0x10&to=0x1000004a0",
            StatusCode::NOT_FOUND,
            "function_not_found",
        ),
        (
            "?from=entry&to=0x10",
            StatusCode::NOT_FOUND,
            "function_not_found",
        ),
    ] {
        let response = server.call_path(&image, query);
        assert_eq!(response.status(), status, "{query}");
        let body: Value = response.json().expect("error body");
        assert_eq!(body["code"], code, "{query}: {body}");
    }
    let response = server.call_path("nope", "?from=entry&to=0x1000004a0");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body: Value = response.json().expect("error body");
    assert_eq!(body["code"], "image_not_found");
}

#[test]
fn call_path_needs_the_token_and_a_local_origin() {
    let server = UiServer::spawn();
    let image = server.open("arm64-symbolized");
    let path = format!("/api/images/{image}/call-path?from=entry&to=0x1000004a0");
    let response = plain_client()
        .get(server.url(&path))
        .send()
        .expect("call-path without a token");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let foreign = server
        .client()
        .get(server.url(&path))
        .header(ORIGIN, "https://evil.example")
        .send()
        .expect("cross-origin request");
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    let host = server
        .client()
        .get(server.url(&path))
        .header(HOST, format!("evil.example:{}", server.port))
        .send()
        .expect("foreign host request");
    assert_eq!(host.status(), StatusCode::FORBIDDEN);
    let same = server
        .client()
        .get(server.url(&path))
        .header(ORIGIN, server.base_url.as_str())
        .send()
        .expect("same-origin request");
    assert_eq!(same.status(), StatusCode::OK);
}

// --- Crafted ELF files with a call graph of a chosen shape.

const LOAD_AT: u64 = 0x1000;

/// A crafted x86-64 ET_EXEC ELF64 whose function `i` is at the address
/// `addresses[i]` and calls `calls[i]` (function numbers, `call rel32`) and
/// returns. Each function is a symbol `f<i>`, global when it is one of
/// `exported`. The entry point is function `entry`. Answers the file and the addresses.
fn call_graph_elf(calls: &[Vec<usize>], entry: usize, exported: &[usize]) -> (Vec<u8>, Vec<u64>) {
    let mut addresses = Vec::new();
    let mut at = 0usize;
    for list in calls {
        addresses.push(LOAD_AT + at as u64);
        at = (at + 5 * list.len() + 1).next_multiple_of(16);
    }
    let mut text = vec![0xccu8; at];
    for (index, list) in calls.iter().enumerate() {
        let mut offset = (addresses[index] - LOAD_AT) as usize;
        for &callee in list {
            let next =
                addresses[index] + (offset - (addresses[index] - LOAD_AT) as usize) as u64 + 5;
            let rel = (addresses[callee] as i64 - next as i64) as i32;
            text[offset] = 0xe8;
            text[offset + 1..offset + 5].copy_from_slice(&rel.to_le_bytes());
            offset += 5;
        }
        text[offset] = 0xc3;
    }
    let mut strtab = vec![0u8];
    let mut symtab = vec![0u8; 24];
    for (index, list) in calls.iter().enumerate() {
        let name = strtab.len() as u32;
        strtab.extend(format!("f{index}").as_bytes());
        strtab.push(0);
        symtab.extend(name.to_le_bytes());
        // GLOBAL FUNC for an exported function, else LOCAL FUNC.
        symtab.extend([
            if exported.contains(&index) {
                0x12u8
            } else {
                0x02
            },
            0,
        ]);
        symtab.extend(1u16.to_le_bytes());
        symtab.extend(addresses[index].to_le_bytes());
        symtab.extend(((5 * list.len() + 1) as u64).to_le_bytes());
    }
    let shstrtab = b"\0.text\0.symtab\0.strtab\0.shstrtab\0";
    let text_at = 64u64 + 56;
    let symtab_at = (text_at + text.len() as u64).next_multiple_of(8);
    let strtab_at = symtab_at + symtab.len() as u64;
    let shstrtab_at = strtab_at + strtab.len() as u64;
    let headers_at = (shstrtab_at + shstrtab.len() as u64).next_multiple_of(8);
    let mut out = Vec::new();
    out.extend(b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
    out.extend(2u16.to_le_bytes()); // ET_EXEC
    out.extend(62u16.to_le_bytes()); // EM_X86_64
    out.extend(1u32.to_le_bytes());
    out.extend(addresses[entry].to_le_bytes()); // entry
    out.extend(64u64.to_le_bytes()); // phoff
    out.extend(headers_at.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(64u16.to_le_bytes()); // e_ehsize
    out.extend(56u16.to_le_bytes()); // e_phentsize
    out.extend(1u16.to_le_bytes()); // e_phnum
    out.extend(64u16.to_le_bytes()); // e_shentsize
    out.extend(5u16.to_le_bytes()); // e_shnum
    out.extend(4u16.to_le_bytes()); // e_shstrndx
    // One PT_LOAD (R+X) over the code, so that the image maps it.
    out.extend(1u32.to_le_bytes());
    out.extend(5u32.to_le_bytes());
    out.extend(text_at.to_le_bytes());
    out.extend(LOAD_AT.to_le_bytes());
    out.extend(LOAD_AT.to_le_bytes());
    out.extend((text.len() as u64).to_le_bytes());
    out.extend((text.len() as u64).to_le_bytes());
    out.extend(1u64.to_le_bytes());
    out.extend(&text);
    out.resize(symtab_at as usize, 0);
    out.extend(&symtab);
    out.extend(&strtab);
    out.extend(shstrtab);
    out.resize(headers_at as usize, 0);
    let header = |out: &mut Vec<u8>,
                  name: u32,
                  kind: u32,
                  flags: u64,
                  addr: u64,
                  at: u64,
                  size: u64,
                  link: u32,
                  info: u32,
                  entsize: u64| {
        out.extend(name.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(flags.to_le_bytes());
        out.extend(addr.to_le_bytes());
        out.extend(at.to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend(link.to_le_bytes());
        out.extend(info.to_le_bytes());
        out.extend(1u64.to_le_bytes());
        out.extend(entsize.to_le_bytes());
    };
    out.extend([0u8; 64]);
    header(
        &mut out,
        1,
        1,
        6,
        LOAD_AT,
        text_at,
        text.len() as u64,
        0,
        0,
        0,
    );
    header(
        &mut out,
        7,
        2,
        0,
        0,
        symtab_at,
        symtab.len() as u64,
        3,
        1,
        24,
    );
    header(
        &mut out,
        15,
        3,
        0,
        0,
        strtab_at,
        strtab.len() as u64,
        0,
        0,
        0,
    );
    header(
        &mut out,
        23,
        3,
        0,
        0,
        shstrtab_at,
        shstrtab.len() as u64,
        0,
        0,
        0,
    );
    (out, addresses)
}

/// A crafted file on disk, removed when dropped (the server checks the
/// file is unchanged on every request).
struct Crafted(PathBuf);

impl Drop for Crafted {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn open_crafted(server: &UiServer, label: &str, bytes: &[u8]) -> (String, Crafted) {
    let path = std::env::temp_dir().join(format!(
        "damsel-call-path-{}-{label}.elf",
        std::process::id()
    ));
    std::fs::write(&path, bytes).expect("write crafted elf");
    let file = Crafted(path);
    (server.open_path(&file.0), file)
}

fn address(value: u64) -> String {
    format!("{value:#x}")
}

/// 0 calls 1 and 2; 1 and 2 call 3; 3 calls 4; and 0 reaches 4 the long way
/// by 5, 6, 7.
fn diamond() -> Vec<Vec<usize>> {
    vec![
        vec![1, 2, 5],
        vec![3],
        vec![3],
        vec![4],
        vec![],
        vec![6],
        vec![7],
        vec![4],
    ]
}

#[test]
fn every_distinct_shortest_path_is_listed_and_the_longer_ones_are_not() {
    let (bytes, at) = call_graph_elf(&diamond(), 0, &[]);
    let server = UiServer::spawn();
    let (image, _file) = open_crafted(&server, "diamond", &bytes);
    let query = format!("?from={}&to={}", address(at[0]), address(at[4]));
    let answer = server.call_path_ok(&image, &query);
    assert_eq!(answer["found"], true);
    let found = paths(&answer);
    assert_eq!(found.len(), 2);
    let names: Vec<Vec<String>> = found
        .iter()
        .map(|path| steps(path).into_iter().map(|(name, _)| name).collect())
        .collect();
    assert!(names.contains(&vec!["f0".into(), "f1".into(), "f3".into(), "f4".into()]));
    assert!(names.contains(&vec!["f0".into(), "f2".into(), "f3".into(), "f4".into()]));
    for path in found {
        assert_eq!(path["length"], 3);
    }
    // The call site of a hop is the address of the call instruction: the
    // first call of f0 is at its start, the second five bytes on.
    let via_f1 = found
        .iter()
        .find(|path| path["steps"][1]["name"] == "f1")
        .expect("path by f1");
    assert_eq!(via_f1["steps"][0]["site"], address(at[0]));
    let via_f2 = found
        .iter()
        .find(|path| path["steps"][1]["name"] == "f2")
        .expect("path by f2");
    assert_eq!(via_f2["steps"][0]["site"], address(at[0] + 5));
}

#[test]
fn max_paths_caps_the_paths_listed() {
    let (bytes, at) = call_graph_elf(&diamond(), 0, &[]);
    let server = UiServer::spawn();
    let (image, _file) = open_crafted(&server, "diamond-cap", &bytes);
    let query = format!("?from={}&to={}&max_paths=1", address(at[0]), address(at[4]));
    let answer = server.call_path_ok(&image, &query);
    assert_eq!(paths(&answer).len(), 1);
    assert_eq!(answer["complete"], true);
}

#[test]
fn entry_means_the_image_entry_and_not_every_global_symbol_and_reverse_stops_at_what_nothing_calls()
{
    // 0 is the entry and calls 1; 2 calls 1 and nothing calls 2; 3 is a
    // global symbol of the symbol table (no dynamic export), calls 1 and 4,
    // and 4 calls 5.
    let calls = [vec![1], vec![], vec![1], vec![1, 4], vec![5], vec![]];
    let (bytes, at) = call_graph_elf(&calls, 0, &[3]);
    let server = UiServer::spawn();
    let (image, _file) = open_crafted(&server, "roots", &bytes);
    let target = address(at[1]);
    let forward = server.call_path_ok(&image, &format!("?from=entry&to={target}"));
    let origins: Vec<(&str, &str)> = paths(&forward)
        .iter()
        .map(|path| {
            (
                path["steps"][0]["name"].as_str().expect("name"),
                path["origin"].as_str().expect("origin"),
            )
        })
        .collect();
    // f2 and f3 are called by nobody and are not the entry; a global symbol
    // of `.symtab` is no entry point.
    assert_eq!(origins, [("f0", "entry")]);
    let reverse = server.call_path_ok(&image, &format!("?to={target}&reverse=1"));
    assert_eq!(reverse["from"], Value::Null);
    let origins: Vec<(&str, &str)> = paths(&reverse)
        .iter()
        .map(|path| {
            (
                path["steps"][0]["name"].as_str().expect("name"),
                path["origin"].as_str().expect("origin"),
            )
        })
        .collect();
    assert_eq!(origins, [("f0", "entry"), ("f2", "root"), ("f3", "root")]);
    // Reverse reads max_paths too.
    let one = server.call_path_ok(&image, &format!("?to={target}&reverse=1&max_paths=1"));
    assert_eq!(paths(&one).len(), 1);
    // Nothing calls f5 but f4 and f3 reaches f4: the far entry is found.
    let far = server.call_path_ok(&image, &format!("?to={}&reverse=1", address(at[5])));
    let first = &paths(&far)[0];
    assert_eq!(
        steps(first)
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>(),
        ["f3", "f4", "f5"]
    );
}

#[test]
fn a_cycle_does_not_loop_the_search() {
    // 0 -> 1 -> 2 -> 0, and 2 -> 3.
    let (bytes, at) = call_graph_elf(&[vec![1], vec![2], vec![0, 3], vec![]], 0, &[]);
    let server = UiServer::spawn();
    let (image, _file) = open_crafted(&server, "cycle", &bytes);
    let answer = server.call_path_ok(
        &image,
        &format!("?from={}&to={}", address(at[0]), address(at[3])),
    );
    assert_eq!(paths(&answer).len(), 1);
    assert_eq!(paths(&answer)[0]["length"], 3);
    let away = server.call_path_ok(
        &image,
        &format!("?from={}&to={}", address(at[3]), address(at[0])),
    );
    assert_eq!(away["found"], false);
    assert_eq!(away["complete"], true);
}

#[test]
fn a_changed_file_is_refused_like_the_other_image_routes() {
    let (bytes, at) = call_graph_elf(&diamond(), 0, &[]);
    let server = UiServer::spawn();
    let (image, file) = open_crafted(&server, "changed", &bytes);
    let query = format!("?from={}&to={}", address(at[0]), address(at[4]));
    assert_eq!(server.call_path(&image, &query).status(), StatusCode::OK);
    thread::sleep(Duration::from_millis(50));
    let mut longer = bytes.clone();
    longer.extend([0u8; 16]);
    std::fs::write(&file.0, &longer).expect("change the file");
    let response = server.call_path(&image, &query);
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body: Value = response.json().expect("body");
    assert_eq!(body["code"], "file_changed");
}

// --- The work bound.

/// A graph of `size` functions that call each other (every function calls
/// every other except the last, which nothing calls and which calls
/// nothing): the search from function 0 to the last one visits every edge
/// and finds nothing.
fn dense_graph(size: usize) -> Vec<Vec<usize>> {
    (0..size)
        .map(|from| {
            if from == size - 1 {
                Vec::new()
            } else {
                (0..size - 1).filter(|to| *to != from).collect()
            }
        })
        .collect()
}

#[test]
fn a_dense_graph_is_cut_by_the_edge_budget_and_says_so_and_stays_fast() {
    // 1,700 functions with 1,698 calls each: 2.9 million edges, over the
    // 2,000,000 edge visits one request may make.
    let size = 1700;
    let (bytes, at) = call_graph_elf(&dense_graph(size), 0, &[]);
    let server = UiServer::spawn();
    let (image, _file) = open_crafted(&server, "dense", &bytes);
    let query = format!("?from={}&to={}", address(at[0]), address(at[size - 1]));
    // The first request builds the index of the image.
    let first = server.call_path_ok(&image, &query);
    assert_eq!(first["found"], false);
    assert_eq!(first["complete"], false);
    assert_eq!(first["stopped"], "budget");
    assert!(first["edges_visited"].as_u64().expect("visited") <= 2_000_000);
    assert!(first["index"]["edges"].as_u64().expect("edges") > 2_000_000);
    assert_eq!(first["index"]["functions"], size);
    // A target that is reached at once is answered whole, bound or not.
    let near = server.call_path_ok(
        &image,
        &format!("?from={}&to={}", address(at[0]), address(at[1])),
    );
    assert_eq!(near["found"], true);
    assert_eq!(paths(&near)[0]["length"], 1);
    assert_eq!(near["complete"], true);
}

// --- Where `from=entry` starts.

#[test]
fn main_is_tried_with_the_entry_before_any_export() {
    let server = UiServer::spawn();
    // `main` and `exported_root` are in `.symtab` only; the entry `_start`
    // calls nothing direct. sqrt@plt is reached by main -> exported_root.
    let image = server.open("elf-x86_64-dynamic");
    let answer = server.call_path_ok(&image, "?from=entry&to=0x1070");
    assert_eq!(paths(&answer).len(), 1);
    let path = &paths(&answer)[0];
    assert_eq!(path["origin"], "main");
    assert_eq!(path["length"], 2);
    assert_eq!(
        steps(path).into_iter().map(|(name, _)| name).collect::<Vec<_>>(),
        ["main", "exported_root", "sqrt@plt"]
    );
}

#[test]
fn the_dynamic_exports_are_tried_only_when_the_entry_and_main_reach_nothing() {
    let server = UiServer::spawn();
    // A shared object: no entry; `main` is in `.dynsym` too, and calls
    // only the stubs of exported_root and printf. sqrt is reached from
    // exported_root, an export.
    let image = server.open("elf-x86_64-shared");
    let answer = server.call_path_ok(&image, "?from=entry&to=0x1090");
    assert_eq!(paths(&answer).len(), 1);
    let path = &paths(&answer)[0];
    assert_eq!(path["origin"], "export");
    assert_eq!(path["length"], 1);
    assert_eq!(
        steps(path).into_iter().map(|(name, _)| name).collect::<Vec<_>>(),
        ["exported_root", "sqrt@plt"]
    );
}

#[test]
fn a_target_that_is_itself_exported_has_no_path_of_no_calls_and_says_so() {
    let server = UiServer::spawn();
    let image = server.open("elf-x86_64-shared");
    let forward = server.call_path_ok(&image, "?from=entry&to=0x1159");
    assert_eq!(forward["found"], false);
    assert!(paths(&forward).is_empty());
    assert_eq!(forward["complete"], true);
    assert_eq!(forward["target_is"], "export");
    let reverse = server.call_path_ok(&image, "?to=0x1159&reverse=1");
    assert_eq!(reverse["found"], false);
    assert_eq!(reverse["target_is"], "export");
}

#[test]
fn a_stub_is_named_by_its_import() {
    let server = UiServer::spawn();
    let image = server.open("arm64-symbolized");
    let answer = server.call_path_ok(&image, "?from=0x1000004b8&to=0x1000004f4");
    assert_eq!(paths(&answer)[0]["steps"][1]["name"], "_puts");
    let plt = server.open("elf-plt-x86_64");
    let answer = server.call_path_ok(&plt, "?from=0x1460&to=0x1490");
    let name = paths(&answer)[0]["steps"][2]["name"]
        .as_str()
        .expect("a name")
        .to_string();
    assert!(name.ends_with("@plt"), "{name}");
}

// --- More shortest paths than are listed.

#[test]
fn more_says_that_there_are_more_shortest_paths_than_listed() {
    let (bytes, at) = call_graph_elf(&diamond(), 0, &[]);
    let server = UiServer::spawn();
    let (image, _file) = open_crafted(&server, "diamond-more", &bytes);
    let to = address(at[4]);
    let from = address(at[0]);
    let one = server.call_path_ok(&image, &format!("?from={from}&to={to}&max_paths=1"));
    assert_eq!(paths(&one).len(), 1);
    assert_eq!(one["more"], true);
    let all = server.call_path_ok(&image, &format!("?from={from}&to={to}&max_paths=2"));
    assert_eq!(paths(&all).len(), 2);
    assert_eq!(all["more"], false);
    // Three functions nothing calls reach f3.
    let (bytes, at) = call_graph_elf(&[vec![3], vec![3], vec![3], vec![]], 0, &[]);
    let (image, _file) = open_crafted(&server, "roots-more", &bytes);
    let to = address(at[3]);
    let some = server.call_path_ok(&image, &format!("?to={to}&reverse=1&max_paths=2"));
    assert_eq!(paths(&some).len(), 2);
    assert_eq!(some["more"], true);
    let every = server.call_path_ok(&image, &format!("?to={to}&reverse=1&max_paths=3"));
    assert_eq!(paths(&every).len(), 3);
    assert_eq!(every["more"], false);
    assert_eq!(every["complete"], true);
}

// --- The index is built in steps.

/// `f0` calls `f1` `count` times; `f1` calls `f2`; `f2` calls nothing: a
/// crafted image of `5 * count` bytes of code.
fn long_call_image(count: usize) -> (Vec<u8>, Vec<u64>) {
    call_graph_elf(&[vec![1; count], vec![2], vec![]], 0, &[])
}

#[test]
fn a_large_image_is_indexed_over_several_requests_and_then_searched() {
    let (bytes, at) = long_call_image(1_000_000);
    let server = UiServer::spawn();
    let (image, _file) = open_crafted(&server, "steps", &bytes);
    let query = format!("?from={}&to={}", address(at[0]), address(at[2]));
    let mut steps_taken = 0;
    let mut last_decoded = 0;
    let answer = loop {
        let began = Instant::now();
        let answer = server.call_path_once(&image, &query);
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "one request took {:?}",
            began.elapsed()
        );
        if answer["index"]["complete"] == true {
            break answer;
        }
        assert_eq!(answer["stopped"], "index_building", "{answer}");
        assert_eq!(answer["found"], false);
        assert_eq!(answer["complete"], false);
        assert!(paths(&answer).is_empty());
        let decoded = answer["index"]["decoded"].as_u64().expect("decoded");
        let total = answer["index"]["total"].as_u64().expect("total");
        let done = answer["index"]["done"].as_u64().expect("done");
        // The requests after the last of the decoding make the functions and
        // the links: they decode nothing.
        assert!(decoded > last_decoded || done == total, "no progress: {answer}");
        last_decoded = decoded;
        assert!(total >= 5_000_000 && done <= total, "{answer}");
        steps_taken += 1;
        assert!(steps_taken < 2000, "the index never completed");
    };
    assert!(steps_taken >= 2, "built in {steps_taken} steps");
    // The search is the one a whole build would make.
    assert_eq!(answer["found"], true);
    assert_eq!(answer["complete"], true);
    assert_eq!(answer["index"]["functions"], 3);
    assert_eq!(answer["index"]["edges"], 2);
    assert!(answer["index"]["decoded"].as_u64().expect("decoded") >= 1_000_002);
    let path = &paths(&answer)[0];
    assert_eq!(
        steps(path),
        [
            hop("f0", Some(&address(at[0]))),
            hop("f1", Some(&address(at[1]))),
            hop("f2", None)
        ]
    );
}

#[test]
fn other_routes_answer_while_the_index_is_being_built() {
    let (bytes, at) = long_call_image(1_000_000);
    let server = UiServer::spawn();
    let (image, _file) = open_crafted(&server, "frozen", &bytes);
    let query = format!("?from={}&to={}", address(at[0]), address(at[2]));
    let client = server.client();
    let url = server.url(&format!("/api/images/{image}/call-path{query}"));
    let asking = thread::spawn(move || client.get(url).send().expect("first request").status());
    // The first request is on its way; the server is not held by it.
    thread::sleep(Duration::from_millis(100));
    let began = Instant::now();
    let response = server
        .client()
        .get(server.url(&format!("/api/images/{image}/sections")))
        .send()
        .expect("sections request");
    let waited = began.elapsed();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        waited < Duration::from_millis(600),
        "the sections route waited {waited:?} for the index"
    );
    assert_eq!(asking.join().expect("first request"), StatusCode::OK);
    let answer = server.call_path_ok(&image, &query);
    assert_eq!(answer["found"], true);
}

// --- A Mach-O dylib or bundle: its exports are entry points.

#[test]
fn the_export_of_a_bundle_is_an_entry_point_at_its_real_address() {
    let server = UiServer::spawn();
    // `_plugin_entry` is at 0x348 (the export trie, the exports route);
    // the dyld listing shifts it by the image base it guesses.
    let image = server.open("bundle-loader-plugin");
    let target = server.call_path_ok(&image, "?from=entry&to=0x348");
    assert_eq!(target["target_is"], "export");
    assert_eq!(target["found"], false);
    assert_eq!(target["complete"], true);
    // From the export to the stub it calls: _plugin_entry -> _host_symbol.
    let forward = server.call_path_ok(&image, "?from=entry&to=0x360");
    assert_eq!(paths(&forward).len(), 1, "{forward}");
    let path = &paths(&forward)[0];
    assert_eq!(path["origin"], "export");
    assert_eq!(
        steps(path),
        [
            hop("_plugin_entry", Some("0x350")),
            hop("_host_symbol", None)
        ]
    );
    let reverse = server.call_path_ok(&image, "?to=0x360&reverse=1");
    assert_eq!(paths(&reverse).len(), 1, "{reverse}");
    assert_eq!(paths(&reverse)[0]["origin"], "export");
    assert_eq!(paths(&reverse)[0]["steps"][0]["address"], "0x348");
}

#[test]
fn an_executable_macho_still_has_no_export_entry_points() {
    let server = UiServer::spawn();
    let image = server.open("arm64-symbolized");
    // _exported_sum (0x1000004a0) is exported, but the image has an entry.
    let answer = server.call_path_ok(&image, "?from=entry&to=0x1000004a0");
    assert_eq!(answer["target_is"], Value::Null);
}

// --- Functions of a stripped image start where the unwind table says.

#[test]
fn a_stripped_elf_has_the_functions_its_unwind_table_lists() {
    let server = UiServer::spawn();
    let image = server.open("elf-x86_64-dynamic-stripped");
    // main (0x118a, no symbol, no caller) calls the function at 0x1169,
    // which calls sqrt@plt (0x1070): the nearest origin is main.
    let answer = server.call_path_ok(&image, "?to=0x1070&reverse=1");
    let path = &paths(&answer)[0];
    assert_eq!(path["steps"][0]["address"], "0x118a", "{answer}");
    assert_eq!(path["length"], 2);
}
