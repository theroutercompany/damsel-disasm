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

    /// Opens a file by its path and answers the id of the image.
    fn open_path(&self, path: &Path) -> String {
        let response = self
            .client()
            .post(self.url("/api/images/open"))
            .json(&json!({ "path": path.to_str().expect("UTF-8 path") }))
            .send()
            .expect("open request");
        let status = response.status();
        let text = response.text().expect("open body");
        assert_eq!(status, StatusCode::OK, "open {path:?}: {text}");
        let answer: Value = serde_json::from_str(&text).expect("open answer");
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

/// A byte count the route sends as "0x.." text.
fn hex(value: &Value) -> u64 {
    let text = value
        .as_str()
        .unwrap_or_else(|| panic!("not a hex string: {value}"));
    u64::from_str_radix(text.strip_prefix("0x").expect("0x prefix"), 16).expect("hex digits")
}

/// Facts that hold for every section of every image.
fn check_every_section(answer: &Value) {
    let sections = answer["sections"].as_array().expect("sections array");
    assert!(!sections.is_empty());
    for entry in sections {
        let address = entry["address"].as_str().expect("address is a string");
        assert!(address.starts_with("0x"), "{entry}");
        let size = hex(&entry["size"]);
        let file_size = hex(&entry["fileSize"]);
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
    assert!(hex(&file["size"]) > 0);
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
    assert_eq!(text["size"], "0x128");
    assert_eq!(text["fileSize"], "0x128");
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
}

#[test]
fn macho_zero_fill_section_has_no_file_bytes_and_no_entropy() {
    let server = UiServer::spawn();
    let image = server.open("bss-flat-sample");
    let answer = server.sections_ok(&image);
    check_every_section(&answer);

    let bss = section(&answer, "__bss", Some("__DATA"));
    assert_eq!(bss["size"], "0x1000");
    assert_eq!(bss["fileSize"], "0x0");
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
    assert_eq!(text["size"], "0x11d");
    assert_eq!(text["fileSize"], "0x11d");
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
    assert_eq!(bss["size"], "0x4");
    assert_eq!(bss["fileSize"], "0x0");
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

// --- Built images: bounded work, huge sizes, unreadable bytes, permissions.

const LOAD: u32 = 1;
const GNU_RELRO: u32 = 0x6474_e552;
const SHT_PROGBITS: u32 = 1;
const SHT_NOBITS: u32 = 8;
const SHF_WRITE: u64 = 1;
const SHF_ALLOC: u64 = 2;

/// (type, flags, offset, address, file size, memory size)
type Program = (u32, u32, u64, u64, u64, u64);
/// (type, flags, address, offset, size)
type Header = (u32, u64, u64, u64, u64);

/// A little-endian x86_64 ELF64 whose file starts with `data` and holds the
/// given program headers, and a section header for each entry of `sections`
/// (all named `.s`).
fn elf64(data: &[u8], programs: &[Program], sections: &[Header]) -> Vec<u8> {
    let names = b"\0.s\0.shstrtab\0";
    let mut file = vec![0u8; 64 + 56 * programs.len()];
    file.extend_from_slice(data);
    while !file.len().is_multiple_of(8) {
        file.push(0);
    }
    let names_at = file.len() as u64;
    file.extend_from_slice(names);
    while !file.len().is_multiple_of(8) {
        file.push(0);
    }
    let headers_at = file.len() as u64;
    let mut header = |name: u32, kind: u32, flags: u64, address: u64, offset: u64, size: u64| {
        file.extend_from_slice(&name.to_le_bytes());
        file.extend_from_slice(&kind.to_le_bytes());
        file.extend_from_slice(&flags.to_le_bytes());
        file.extend_from_slice(&address.to_le_bytes());
        file.extend_from_slice(&offset.to_le_bytes());
        file.extend_from_slice(&size.to_le_bytes());
        file.extend_from_slice(&0u32.to_le_bytes());
        file.extend_from_slice(&0u32.to_le_bytes());
        file.extend_from_slice(&1u64.to_le_bytes());
        file.extend_from_slice(&0u64.to_le_bytes());
    };
    header(0, 0, 0, 0, 0, 0);
    header(4, 3, 0, 0, names_at, names.len() as u64);
    for (kind, flags, address, offset, size) in sections {
        header(1, *kind, *flags, *address, *offset, *size);
    }
    let mut out = b"\x7fELF".to_vec();
    out.extend_from_slice(&[2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&3u16.to_le_bytes()); // ET_DYN
    out.extend_from_slice(&62u16.to_le_bytes()); // x86_64
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes()); // entry
    out.extend_from_slice(&64u64.to_le_bytes()); // program headers
    out.extend_from_slice(&headers_at.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&64u16.to_le_bytes());
    out.extend_from_slice(&56u16.to_le_bytes());
    out.extend_from_slice(&(programs.len() as u16).to_le_bytes());
    out.extend_from_slice(&64u16.to_le_bytes());
    out.extend_from_slice(&(sections.len() as u16 + 2).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    for (kind, flags, offset, address, file_size, memory_size) in programs {
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&address.to_le_bytes());
        out.extend_from_slice(&address.to_le_bytes());
        out.extend_from_slice(&file_size.to_le_bytes());
        out.extend_from_slice(&memory_size.to_le_bytes());
        out.extend_from_slice(&0x1000u64.to_le_bytes());
    }
    file[..out.len()].copy_from_slice(&out);
    file
}

/// A directory removed when the test ends (the server reads its file again
/// on each request).
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Writes `bytes` to a file of its own and opens it.
fn open_built(server: &UiServer, tag: &str, bytes: &[u8]) -> (String, TempDir) {
    let dir = std::env::temp_dir().join(format!("damsel-ui-sections-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("image.elf");
    std::fs::write(&path, bytes).expect("write image");
    (server.open_path(&path), TempDir(dir))
}

#[test]
fn many_sections_over_one_large_range_cost_one_pass() {
    // 2,000 section headers over the same 4 MiB: measured per section that
    // is 8 GiB of reading.
    const LEN: usize = 4 << 20;
    let data: Vec<u8> = (0..LEN)
        .map(|at| (at.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    let base = 64 + 56;
    let headers: Vec<Header> = (0..2000)
        .map(|_| (SHT_PROGBITS, SHF_ALLOC, 0x1000, base as u64, LEN as u64))
        .collect();
    let bytes = elf64(
        &data,
        &[(
            LOAD,
            5,
            0,
            0x1000 - base as u64,
            (base + LEN) as u64,
            (base + LEN) as u64,
        )],
        &headers,
    );
    let server = UiServer::spawn();
    let (image, _dir) = open_built(&server, "overlap", &bytes);

    let started = Instant::now();
    let answer = server.sections_ok(&image);
    let took = started.elapsed();
    assert!(
        took < Duration::from_secs(2),
        "2,000 overlapping sections took {took:?}"
    );
    let sections = answer["sections"].as_array().expect("sections");
    assert!(sections.len() >= 2000, "{}", sections.len());
    for entry in sections {
        // One whole read of 4 MiB is affordable, so no row is sampled.
        assert!(entry["entropy"].is_number(), "no entropy: {entry}");
        assert_eq!(
            entry["sampled"], false,
            "sampled though affordable: {entry}"
        );
    }
}

#[test]
fn many_sections_in_many_segments_are_answered_in_linear_time() {
    // 20,000 PT_LOADs with a section in each: a scan of the program headers
    // per section is 4 * 10^8 header tests and more.
    const COUNT: usize = 20_000;
    let base = 64 + 56 * COUNT;
    let data = vec![0x5au8; 4096];
    let programs: Vec<Program> = (0..COUNT)
        .map(|index| {
            let address = 0x10_0000 + index as u64 * 0x1000;
            (LOAD, 5, base as u64, address, 16, 0x1000)
        })
        .collect();
    let headers: Vec<Header> = (0..COUNT)
        .map(|index| {
            let address = 0x10_0000 + index as u64 * 0x1000;
            (SHT_PROGBITS, SHF_ALLOC, address, base as u64, 8)
        })
        .collect();
    let bytes = elf64(&data, &programs, &headers);
    let server = UiServer::spawn();
    let (image, _dir) = open_built(&server, "manyloads", &bytes);

    let started = Instant::now();
    let answer = server.sections_ok(&image);
    let took = started.elapsed();
    assert!(
        took < Duration::from_secs(2),
        "{COUNT} sections in {COUNT} segments took {took:?}"
    );
    let sections = answer["sections"].as_array().expect("sections");
    assert_eq!(sections.len(), COUNT);
    for entry in sections {
        assert_eq!(entry["fileBacked"], "file", "{entry}");
        assert_eq!(entry["read"], true, "{entry}");
    }
}

#[test]
fn a_section_inside_the_segment_but_past_the_end_of_the_file_is_unreadable() {
    // The program header says 1 MiB of file bytes; the file is a few KiB
    // (truncated). Bytes the segment holds but the file does not are not
    // zero-fill; only what is past the segment's file size is.
    let data = vec![0x41u8; 4096];
    let base = 64 + 56;
    let load_address = 0x10000u64;
    let bytes = elf64(
        &data,
        &[(
            LOAD,
            6,
            0,
            load_address - base as u64,
            1 << 20,
            (1 << 20) + 0x1000,
        )],
        &[
            (SHT_PROGBITS, SHF_ALLOC, load_address + 0x80000, 0, 256),
            (
                SHT_NOBITS,
                SHF_ALLOC | SHF_WRITE,
                load_address + (1 << 20) + 0x100,
                0,
                256,
            ),
        ],
    );
    let server = UiServer::spawn();
    let (image, _dir) = open_built(&server, "truncated", &bytes);
    let answer = server.sections_ok(&image);
    let rows = answer["sections"].as_array().expect("sections");
    let at = |address: &str| {
        rows.iter()
            .find(|entry| entry["address"] == address)
            .unwrap_or_else(|| panic!("no section at {address} in {answer}"))
    };
    let truncated = at("0x90000");
    assert_eq!(truncated["fileBacked"], "unreadable", "{truncated}");
    assert!(truncated["entropy"].is_null());
    let tail = at("0x110100");
    assert_eq!(tail["fileBacked"], "zero-fill", "{tail}");
}

#[test]
fn a_size_past_two_to_the_53_is_sent_exactly() {
    let data = vec![7u8; 4096];
    let huge = (1u64 << 60) + 1;
    let bytes = elf64(
        &data,
        &[(LOAD, 5, 0, 0x1000 - 120, 4096 + 120, 4096 + 120)],
        &[
            (SHT_PROGBITS, SHF_ALLOC, 0x1000, 120, 64),
            (SHT_PROGBITS, SHF_ALLOC, 0x1000, 120, huge),
        ],
    );
    let server = UiServer::spawn();
    let (image, _dir) = open_built(&server, "huge", &bytes);
    let answer = server.sections_ok(&image);
    let sizes: Vec<u64> = answer["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .map(|entry| hex(&entry["size"]))
        .collect();
    assert!(sizes.contains(&huge), "{sizes:?}");
    assert!(sizes.contains(&64), "{sizes:?}");
}

#[test]
fn what_the_file_does_not_hold_is_told_apart() {
    let data = vec![0x41u8; 8192];
    let base = 64 + 56 * 2;
    let load_address = 0x10000u64;
    let bytes = elf64(
        &data,
        // 8 KiB in the file, 16 KiB in memory; the last page is zero-fill.
        &[
            (
                LOAD,
                6,
                0,
                load_address - base as u64,
                (base + 8192) as u64,
                (base + 16384) as u64,
            ),
            (GNU_RELRO, 4, 0, load_address - base as u64, 4096, 4096),
        ],
        &[
            // In the file, and in the RELRO range.
            (
                SHT_PROGBITS,
                SHF_ALLOC | SHF_WRITE,
                load_address,
                base as u64,
                256,
            ),
            // In the file, past RELRO.
            (
                SHT_PROGBITS,
                SHF_ALLOC | SHF_WRITE,
                load_address + 0x2000 - 0x100,
                (base + 0x2000 - 0x100) as u64,
                256,
            ),
            // Zero-fill inside the segment.
            (
                SHT_NOBITS,
                SHF_ALLOC | SHF_WRITE,
                load_address + 0x3000,
                0,
                256,
            ),
            // Outside every segment.
            (SHT_PROGBITS, SHF_ALLOC, 0x90000, base as u64, 256),
        ],
    );
    let server = UiServer::spawn();
    let (image, _dir) = open_built(&server, "backing", &bytes);
    let answer = server.sections_ok(&image);
    let rows = answer["sections"].as_array().expect("sections");
    let by_address = |address: &str| {
        rows.iter()
            .find(|entry| entry["address"] == address)
            .unwrap_or_else(|| panic!("no section at {address} in {answer}"))
    };

    let relro = by_address("0x10000");
    assert_eq!(relro["fileBacked"], "file");
    assert_eq!(relro["write"], false, "{relro}");
    assert!(
        relro["note"]
            .as_str()
            .expect("a note")
            .contains("relocation"),
        "{relro}"
    );

    let plain = by_address("0x11f00");
    assert_eq!(plain["fileBacked"], "file");
    assert_eq!(plain["write"], true);
    assert!(plain["note"].is_null(), "{plain}");

    let zero = by_address("0x13000");
    assert_eq!(zero["fileBacked"], "zero-fill");
    assert!(zero["entropy"].is_null());

    let outside = by_address("0x90000");
    assert_eq!(outside["fileBacked"], "unreadable");
    assert!(outside["entropy"].is_null());
    assert_eq!(outside["fileSize"], "0x0");
    // Not mapped: no permission to report, and the note says why.
    assert!(outside["read"].is_null(), "{outside}");
    assert!(outside["write"].is_null(), "{outside}");
    assert!(outside["execute"].is_null(), "{outside}");
    assert!(outside["note"].as_str().is_some(), "{outside}");
}

#[test]
fn macho_zero_fill_and_file_sections_say_how_they_are_backed() {
    let server = UiServer::spawn();
    let image = server.open("bss-flat-sample");
    let answer = server.sections_ok(&image);
    assert_eq!(
        section(&answer, "__bss", Some("__DATA"))["fileBacked"],
        "zero-fill"
    );
    assert_eq!(
        section(&answer, "__text", Some("__TEXT"))["fileBacked"],
        "file"
    );
}

#[test]
fn an_object_file_section_has_the_protections_of_its_one_segment() {
    let server = UiServer::spawn();
    let image = server.open("hello-dwarf.o");
    let answer = server.sections_ok(&image);
    for entry in answer["sections"].as_array().expect("sections") {
        assert!(
            entry["read"].is_boolean()
                && entry["write"].is_boolean()
                && entry["execute"].is_boolean(),
            "no protections for a section of an object file: {entry}"
        );
    }
    assert_eq!(section(&answer, "__text", None)["execute"], true);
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

// --- Object files (ET_REL) and PN_XNUM images built from bytes.

/// `elf64` turned into an object file: ET_REL, no program headers.
fn object64(data: &[u8], sections: &[Header]) -> Vec<u8> {
    let mut bytes = elf64(data, &[], sections);
    bytes[16..18].copy_from_slice(&1u16.to_le_bytes());
    bytes
}

/// A server bound to the project `damsel analyze` makes of an object file
/// (an upload of one is refused), and the id of its image.
fn serve_object(tag: &str, bytes: &[u8]) -> (UiServer, String, TempDir) {
    let dir = std::env::temp_dir().join(format!("damsel-ui-sections-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let target = dir.join("image.o");
    std::fs::write(&target, bytes).expect("write object");
    let status = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .arg("analyze")
        .arg(&target)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run analyze");
    assert!(status.success(), "analyze failed");
    let project = format!("{}.damsel", target.display());
    let mut child = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .args(["ui", "--no-open", "--port", "0", "--project", &project])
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
    let token = fragment.strip_prefix("token=").expect("token").to_string();
    let port = base_url
        .rsplit(':')
        .next()
        .and_then(|p| p.parse().ok())
        .expect("port");
    let server = UiServer {
        child,
        base_url,
        token,
        port,
    };
    let session: Value = server
        .client()
        .get(server.url("/api/session"))
        .send()
        .expect("session")
        .json()
        .expect("session json");
    let id = session["project"]["image"]["imageId"]
        .as_str()
        .unwrap_or_else(|| panic!("no image in {session}"))
        .to_string();
    (server, id, TempDir(dir))
}

#[test]
fn an_object_file_progbits_section_past_the_end_of_the_file_is_unreadable() {
    let data = vec![0x41u8; 64];
    let past = 1 << 20;
    let bytes = object64(
        &data,
        &[
            (SHT_PROGBITS, SHF_ALLOC, 0, 64, 16),
            (SHT_PROGBITS, SHF_ALLOC, 0, past, 16),
            (SHT_NOBITS, SHF_ALLOC | SHF_WRITE, 0, 0, 32),
        ],
    );
    let (server, image, _dir) = serve_object("relpast", &bytes);
    let answer = server.sections_ok(&image);
    let rows = answer["sections"].as_array().expect("sections");
    let backing: Vec<&Value> = rows.iter().map(|row| &row["fileBacked"]).collect();
    assert_eq!(backing, ["file", "unreadable", "zero-fill"], "{answer}");
}

#[test]
fn an_object_file_with_60000_sections_answers_quickly() {
    const COUNT: usize = 60_000;
    let data = vec![0x5au8; 4096];
    let headers: Vec<Header> = (0..COUNT)
        .map(|_| (SHT_PROGBITS, SHF_ALLOC, 0, 64, 8))
        .collect();
    let bytes = object64(&data, &headers);
    let (server, image, _dir) = serve_object("rel60k", &bytes);
    // The server's time: the answer is complete when its headers arrive. The
    // body is read and parsed (in a debug build, megabytes of JSON) after.
    // Building 60,000 rows of JSON costs about a second in a debug build; a
    // scan of the load table per section (the cost this guards) is far more.
    let started = Instant::now();
    let response = server.sections(&image);
    let took = started.elapsed();
    assert!(
        took < Duration::from_secs(6),
        "{COUNT} object sections took {took:?}"
    );
    assert_eq!(response.status(), StatusCode::OK);
    let answer: Value = response.json().expect("json body");
    assert_eq!(
        answer["sections"].as_array().expect("sections").len(),
        COUNT
    );
}

#[test]
fn a_pn_xnum_image_gives_the_same_bytes_in_the_route_and_in_the_loader() {
    // e_phnum = 0xffff; the real count (1) is in section 0's sh_info.
    let data: Vec<u8> = (0..256).map(|at| at as u8 ^ 0x5a).collect();
    let base = 64 + 56;
    let address = 0x10000u64;
    let mut bytes = elf64(
        &data,
        &[(LOAD, 5, 0, address - base as u64, 4096, 4096)],
        &[(SHT_PROGBITS, SHF_ALLOC, address + 16, 0, 32)],
    );
    let headers_at = u64::from_le_bytes(bytes[40..48].try_into().unwrap()) as usize;
    bytes[56..58].copy_from_slice(&0xffffu16.to_le_bytes());
    bytes[headers_at + 44..headers_at + 48].copy_from_slice(&1u32.to_le_bytes());

    let image = damsel_elf::load_bytes(None, bytes.clone()).expect("load");
    let expected = image.bytes_from_vaddr(address + 16, 32).to_vec();
    assert_eq!(expected.len(), 32, "the loader maps the section");

    let server = UiServer::spawn();
    let (id, _dir) = open_built(&server, "xnum", &bytes);
    let answer = server.sections_ok(&id);
    let row = section(&answer, ".s", None);
    assert_eq!(row["fileBacked"], "file", "{row}");
    assert_eq!(row["fileSize"], "0x20", "{row}");
}
