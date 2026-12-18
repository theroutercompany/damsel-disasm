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
fn macho_exports_of_a_linked_image_leave_out_private_externs_and_say_data_from_code() {
    let server = UiServer::spawn();
    let image = server.open("export-kinds");
    let answer = server.exports_ok(&image, "");

    // `_main` and `__mh_execute_header` are private externals here. (A
    // private extern, N_PEXT, is not told from an external by the model, so
    // the route does not claim it for object files.)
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
    let all = [
        "_exported_absolute",
        "_exported_regular",
        "_exported_tls",
        "_exported_weak",
    ];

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
    assert!(
        keep["section"]
            .as_str()
            .is_some_and(|section| !section.is_empty())
    );
    let sink = entry(&answer, "strings_sink");
    assert_eq!(sink["address"], "0x202320");
    assert_eq!(sink["kind"], "data");
}

#[test]
fn elf_exports_list_every_global_of_a_sample_and_page_and_filter() {
    let server = UiServer::spawn();
    for (name, base) in [
        ("elf-x86_64-sample", "0x2012c0"),
        ("elf-aarch64-sample", "0x2102d4"),
    ] {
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

// --- Crafted ELF files.

/// One symbol of a crafted ELF: name offset, `st_info`, `st_other`,
/// `st_shndx`, value, size.
type RawSymbol = (u32, u8, u8, u16, u64, u64);

const GLOBAL_FUNC: u8 = 0x12;
const LOCAL_FUNC: u8 = 0x02;
const GLOBAL_OBJECT: u8 = 0x11;
const SHN_ABS: u16 = 0xfff1;

/// A small ET_EXEC ELF64 (x86-64, little endian): a 16-byte `.text` at
/// 0x1000 (section 1), then `.symtab`, `.strtab` and `.shstrtab`.
fn crafted_elf(strtab: &[u8], symbols: &[RawSymbol]) -> Vec<u8> {
    crafted_elf_with(strtab, symbols, 0)
}

/// [`crafted_elf`] with `extra` more SHT_SYMTAB section headers, all of
/// them pointing at the one symbol table.
fn crafted_elf_with(strtab: &[u8], symbols: &[RawSymbol], extra: usize) -> Vec<u8> {
    let shstrtab = b"\0.text\0.symtab\0.strtab\0.shstrtab\0";
    let mut symtab = vec![0u8; 24];
    for &(name, info, other, shndx, value, size) in symbols {
        symtab.extend(name.to_le_bytes());
        symtab.extend([info, other]);
        symtab.extend(shndx.to_le_bytes());
        symtab.extend(value.to_le_bytes());
        symtab.extend(size.to_le_bytes());
    }
    let text_at = 64u64;
    let symtab_at = text_at + 16;
    let strtab_at = symtab_at + symtab.len() as u64;
    let shstrtab_at = strtab_at + strtab.len() as u64;
    let headers_at = (shstrtab_at + shstrtab.len() as u64).next_multiple_of(8);
    let mut out = Vec::new();
    out.extend(b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
    out.extend(2u16.to_le_bytes()); // ET_EXEC
    out.extend(62u16.to_le_bytes()); // EM_X86_64
    out.extend(1u32.to_le_bytes());
    out.extend(0x1000u64.to_le_bytes()); // entry
    out.extend(0u64.to_le_bytes()); // no program headers
    out.extend(headers_at.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(64u16.to_le_bytes()); // e_ehsize
    out.extend([0u8; 4]); // phentsize, phnum
    out.extend(64u16.to_le_bytes()); // e_shentsize
    out.extend((5 + extra as u16).to_le_bytes()); // e_shnum
    out.extend(4u16.to_le_bytes()); // e_shstrndx
    out.extend([0x90u8; 16]);
    out.extend(&symtab);
    out.extend(strtab);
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
    header(&mut out, 1, 1, 6, 0x1000, text_at, 16, 0, 0, 0);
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
    for _ in 0..extra {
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
    }
    out
}

/// A string table of the given names (NUL-terminated) and each name's offset.
fn strtab_of(names: &[&str]) -> (Vec<u8>, Vec<u32>) {
    let mut table = vec![0u8];
    let mut at = Vec::new();
    for name in names {
        at.push(table.len() as u32);
        table.extend(name.as_bytes());
        table.push(0);
    }
    (table, at)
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
    let path =
        std::env::temp_dir().join(format!("damsel-exports-{}-{label}.elf", std::process::id()));
    std::fs::write(&path, bytes).expect("write crafted elf");
    let file = Crafted(path);
    (server.open_path(&file.0), file)
}

#[test]
fn a_crafted_elf_with_huge_unterminated_names_is_answered_quickly_and_bounded() {
    // A NUL-free 256 KiB string table and 8,000 symbols whose names each
    // start a little further in: read to the next NUL they are 2 GB of text.
    let mut strtab = vec![0u8];
    strtab.extend(std::iter::repeat_n(b'a', 256 * 1024));
    let symbols: Vec<RawSymbol> = (0..8000u32)
        .map(|index| (1 + index, GLOBAL_FUNC, 0, 1, 0x1000, 0))
        .collect();
    let bytes = crafted_elf(&strtab, &symbols);
    let server = UiServer::spawn();
    let (image, _file) = open_crafted(&server, "huge-names", &bytes);

    let started = Instant::now();
    let response = server.exports(&image, "?limit=1000");
    let status = response.status();
    let body = response.text().expect("body");
    let took = started.elapsed();
    assert_eq!(status, StatusCode::OK);
    assert!(took < Duration::from_secs(2), "answered in {took:?}");
    assert!(
        body.len() < 4 * 1024 * 1024,
        "answer of {} bytes",
        body.len()
    );
}

#[test]
fn a_local_and_a_global_of_one_name_list_only_the_global() {
    let (strtab, at) = strtab_of(&["twin", "other"]);
    let bytes = crafted_elf(
        &strtab,
        &[
            (at[0], LOCAL_FUNC, 0, 1, 0x1000, 0),
            (at[0], GLOBAL_FUNC, 0, 1, 0x1008, 0),
            (at[1], LOCAL_FUNC, 0, 1, 0x100c, 0),
        ],
    );
    let server = UiServer::spawn();
    let (image, _file) = open_crafted(&server, "twins", &bytes);
    let answer = server.exports_ok(&image, "");
    assert_eq!(names(&answer), ["twin"]);
    assert_eq!(entry(&answer, "twin")["address"], "0x1008");
}

#[test]
fn a_version_definition_symbol_and_versioned_duplicates_are_not_listed() {
    let (strtab, at) = strtab_of(&["VERS_1", "foo", "foo@@VERS_1", "foo@VERS_0", "bar@@VERS_1"]);
    let bytes = crafted_elf(
        &strtab,
        &[
            // What GNU ld emits for a version definition: ABS, GLOBAL,
            // OBJECT, size 0, value 0.
            (at[0], GLOBAL_OBJECT, 0, SHN_ABS, 0, 0),
            (at[1], GLOBAL_FUNC, 0, 1, 0x1000, 0),
            (at[2], GLOBAL_FUNC, 0, 1, 0x1000, 0),
            (at[3], GLOBAL_FUNC, 0, 1, 0x1000, 0),
            // No bare `bar`: the versioned name is all there is.
            (at[4], GLOBAL_FUNC, 0, 1, 0x1008, 0),
        ],
    );
    let server = UiServer::spawn();
    let (image, _file) = open_crafted(&server, "versions", &bytes);
    let answer = server.exports_ok(&image, "");
    assert_eq!(names(&answer), ["bar@@VERS_1", "foo"]);
}

#[test]
fn exports_of_many_sections_and_many_symbols_are_answered_quickly_and_correctly() {
    // 40,000 section headers and 40,000 global functions at 0x1000 + index,
    // where only the first 16 bytes are in a section: a lookup of the
    // section of each export that walks the sections is 1.6 billion steps.
    const COUNT: u32 = 40_000;
    let labels: Vec<String> = (0..COUNT).map(|index| format!("fn_{index:05}")).collect();
    let (strtab, at) = strtab_of(&labels.iter().map(String::as_str).collect::<Vec<_>>());
    let symbols: Vec<RawSymbol> = (0..COUNT)
        .map(|index| {
            (
                at[index as usize],
                GLOBAL_FUNC,
                0,
                1,
                0x1000 + u64::from(index),
                0,
            )
        })
        .collect();
    let bytes = crafted_elf_with(&strtab, &symbols, COUNT as usize);
    let server = UiServer::spawn();
    let (image, _file) = open_crafted(&server, "many-sections", &bytes);

    let started = Instant::now();
    let answer = server.exports_ok(&image, "?limit=5&offset=10");
    let took = started.elapsed();
    assert!(took < Duration::from_secs(2), "answered in {took:?}");
    assert_eq!(answer["total"], COUNT);
    assert_eq!(
        names(&answer),
        ["fn_00010", "fn_00011", "fn_00012", "fn_00013", "fn_00014"]
    );
    // The first 16 are in `.text`; the rest are in no section.
    let first = server.exports_ok(&image, "?q=fn_00000");
    assert_eq!(entry(&first, "fn_00000")["section"], ".text");
    assert_eq!(entry(&first, "fn_00000")["kind"], "code");
    let beyond = server.exports_ok(&image, "?q=fn_00016");
    assert_eq!(entry(&beyond, "fn_00016")["section"], Value::Null);

    // The rows are kept: a second page and a filter are quick as well.
    let started = Instant::now();
    server.exports_ok(&image, "?q=fn_1&limit=3");
    server.exports_ok(&image, "?offset=39990");
    let took = started.elapsed();
    assert!(took < Duration::from_secs(2), "later pages in {took:?}");
}

#[test]
fn two_versions_of_one_name_are_listed_with_their_version() {
    // `versioned-exports.so` (gcc -shared with a version script, then
    // stripped) defines `foo@VERS_1` and `foo@@VERS_2` and `plain@@VERS_2`:
    // two rows of the name `foo`, told apart by their version.
    let server = UiServer::spawn();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/versioned-exports.so");
    let image = server.open_path(&path);
    let answer = server.exports_ok(&image, "?q=foo");
    let rows: Vec<(&str, &str, &Value)> = answer["exports"]
        .as_array()
        .expect("exports")
        .iter()
        .map(|row| {
            (
                row["name"].as_str().expect("name"),
                row["address"].as_str().expect("address"),
                &row["version"],
            )
        })
        .collect();
    let foo: Vec<_> = rows.iter().filter(|row| row.0 == "foo").collect();
    assert_eq!(foo.len(), 2, "{answer}");
    assert_ne!(foo[0].1, foo[1].1, "{answer}");
    let mut versions: Vec<_> = foo.iter().filter_map(|row| row.2.as_str()).collect();
    versions.sort_unstable();
    assert_eq!(versions, ["VERS_1", "VERS_2"], "{answer}");
    let plain = server.exports_ok(&image, "?q=plain");
    assert_eq!(entry(&plain, "plain")["version"], "VERS_2");
    // An image without versions has the field, null.
    let macho = server.open("arm64-symbolized");
    let answer = server.exports_ok(&macho, "");
    assert_eq!(entry(&answer, "_main")["version"], Value::Null);
}

/// `(name, version)` of every row of `answer`, sorted.
fn name_versions(answer: &Value) -> Vec<(String, Option<String>)> {
    let mut rows: Vec<_> = answer["exports"]
        .as_array()
        .expect("exports")
        .iter()
        .map(|row| {
            (
                row["name"].as_str().expect("name").to_owned(),
                row["version"].as_str().map(str::to_owned),
            )
        })
        .collect();
    rows.sort();
    rows
}

#[test]
fn an_unstripped_versioned_library_lists_each_export_once_with_its_version() {
    // `versioned-exports-unstripped.so` is the same library with its
    // `.symtab`: every export is there twice, as the versioned `.dynsym`
    // symbol and as the `.symtab` copy of it (no version of its own).
    let server = UiServer::spawn();
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/versioned-exports-unstripped.so");
    let image = server.open_path(&path);
    let answer = server.exports_ok(&image, "");
    let row = |name: &str, version: &str| (name.to_owned(), Some(version.to_owned()));
    assert_eq!(
        name_versions(&answer),
        [
            row("data_v", "VERS_2"),
            row("foo", "VERS_1"),
            row("foo", "VERS_2"),
            row("plain", "VERS_2"),
        ],
        "{answer}"
    );
    assert_eq!(answer["total"], 4, "{answer}");
}

#[test]
fn the_filter_matches_the_name_with_its_version_as_displayed() {
    let server = UiServer::spawn();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/versioned-exports.so");
    let image = server.open_path(&path);
    let one = |query: &str| name_versions(&server.exports_ok(&image, query));
    let foo_2 = vec![("foo".to_owned(), Some("VERS_2".to_owned()))];
    assert_eq!(one("?q=foo@VERS_2"), foo_2);
    assert_eq!(one("?q=FOO@vers_2"), foo_2);
    assert_eq!(one("?q=o%40V"), one("?q=o@V"));
    assert_eq!(one("?q=o@V").len(), 2);
    assert!(one("?q=plain@VERS_1").is_empty());
    assert!(one("?q=foo@VERS_3").is_empty());
}

#[test]
fn a_default_version_is_told_from_a_hidden_one() {
    // `versioned-exports.so` defines `foo@VERS_1` (hidden) and `foo@@VERS_2`
    // and `plain@@VERS_2` (default).
    let server = UiServer::spawn();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/versioned-exports.so");
    let image = server.open_path(&path);
    let answer = server.exports_ok(&image, "?q=foo");
    let rows = answer["exports"].as_array().expect("exports");
    let default_of = |version: &str| {
        rows.iter()
            .find(|row| row["name"] == "foo" && row["version"] == version)
            .map(|row| row["versionDefault"].clone())
            .unwrap_or_else(|| panic!("no foo@{version} in {answer}"))
    };
    assert_eq!(default_of("VERS_1"), false, "{answer}");
    assert_eq!(default_of("VERS_2"), true, "{answer}");
    let plain = server.exports_ok(&image, "?q=plain");
    assert_eq!(entry(&plain, "plain")["versionDefault"], true, "{plain}");
    // An unversioned symbol has none.
    let macho = server.open("arm64-symbolized");
    let answer = server.exports_ok(&macho, "");
    assert_eq!(entry(&answer, "_main")["versionDefault"], false, "{answer}");
}

#[test]
fn the_filter_matches_a_default_version_as_displayed_with_two_at_signs() {
    let server = UiServer::spawn();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/versioned-exports.so");
    let image = server.open_path(&path);
    let one = |query: &str| name_versions(&server.exports_ok(&image, query));
    let foo_2 = vec![("foo".to_owned(), Some("VERS_2".to_owned()))];
    assert_eq!(one("?q=foo@@VERS_2"), foo_2);
    assert_eq!(one("?q=foo%40%40vers_2"), foo_2);
    // The hidden version is displayed with one: two do not match it.
    assert!(one("?q=foo@@VERS_1").is_empty());
    // One `@` still matches both spellings' common text, as before.
    assert_eq!(one("?q=foo@VERS_2"), foo_2);
}
