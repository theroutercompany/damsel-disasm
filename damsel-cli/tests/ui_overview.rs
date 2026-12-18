//! `GET /api/images/{id}/overview` (WEB-F37): the facts about the loaded
//! image for the "Image overview" panel. Every test talks to a really
//! started server over HTTP, on real ELF and Mach-O fixtures; a Mach-O
//! variant (a weak dylib, a dylib file type) is the fixture with one field of
//! its header changed.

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

    fn overview(&self, image: &str) -> Response {
        self.client()
            .get(self.url(&format!("/api/images/{image}/overview")))
            .send()
            .expect("overview request")
    }

    /// The answer of a request that must succeed.
    fn overview_ok(&self, image: &str) -> Value {
        let response = self.overview(image);
        let status = response.status();
        let text = response.text().expect("body");
        assert_eq!(status, StatusCode::OK, "overview: {text}");
        serde_json::from_str(&text).expect("json body")
    }

    fn sections_ok(&self, image: &str) -> Value {
        let response = self
            .client()
            .get(self.url(&format!("/api/images/{image}/sections")))
            .send()
            .expect("sections request");
        assert_eq!(response.status(), StatusCode::OK);
        response.json().expect("json body")
    }
}

fn plain_client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("http client")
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
    let dir = std::env::temp_dir().join(format!("damsel-ui-overview-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("image.bin");
    std::fs::write(&path, bytes).expect("write image");
    (server.open_path(&path), TempDir(dir))
}

/// The text of the names of a list of objects, by `key`.
fn names(list: &Value, key: &str) -> Vec<String> {
    list.as_array()
        .expect("a list")
        .iter()
        .map(|entry| entry[key].as_str().expect("a name").to_string())
        .collect()
}

/// Facts that hold for every image: the shape of the answer.
fn check_shape(answer: &Value) {
    for key in [
        "format",
        "architecture",
        "fileType",
        "entryPoint",
        "imageBase",
        "buildId",
        "installName",
        "libraries",
        "librariesTruncated",
        "rpaths",
        "interpreter",
        "stripped",
        "symbols",
        "counts",
        "codeSignature",
        "minimumOs",
        "sdk",
    ] {
        assert!(answer.get(key).is_some(), "no `{key}` in {answer}");
    }
    for key in ["sections", "segments", "functions", "imports", "exports"] {
        assert!(answer["counts"].get(key).is_some(), "no counts.{key}");
    }
    for key in ["entryPoint", "imageBase"] {
        if let Some(text) = answer[key].as_str() {
            let digits = text
                .strip_prefix("0x")
                .unwrap_or_else(|| panic!("{key}: {text}"));
            u64::from_str_radix(digits, 16).unwrap_or_else(|_| panic!("{key}: {text}"));
        }
    }
}

// --- ELF.

#[test]
fn a_dynamic_pie_says_what_it_links_and_where_it_starts() {
    let server = UiServer::spawn();
    let image = server.open("elf-x86_64-dynamic");
    let answer = server.overview_ok(&image);
    check_shape(&answer);

    assert_eq!(answer["format"], "ELF");
    assert_eq!(answer["architecture"], "x86_64");
    assert_eq!(answer["fileType"], "PIE executable");
    assert_eq!(answer["entryPoint"], "0x1080");
    assert_eq!(answer["imageBase"], "0x0");
    assert_eq!(answer["buildId"]["kind"], "GNU build ID");
    assert_eq!(
        answer["buildId"]["value"],
        "f2f845d3dbdeff9c77efea91c36a2264207cd4c2"
    );
    assert_eq!(
        names(&answer["libraries"], "name"),
        ["libm.so.6", "libc.so.6"]
    );
    assert_eq!(answer["libraries"][0]["kind"], "needed");
    // An ELF has no weak libraries: the answer does not say "not weak".
    assert!(answer["libraries"][0]["weak"].is_null());
    assert_eq!(answer["librariesTruncated"], false);
    assert_eq!(
        answer["rpaths"],
        json!([{ "path": "/opt/damsel/lib", "kind": "runpath" }])
    );
    assert_eq!(answer["interpreter"], "/lib64/ld-linux-x86-64.so.2");
    assert_eq!(answer["stripped"], false);
    assert!(answer["symbols"].as_u64().expect("symbol count") > 10);
    // What a Mach-O file says and an ELF does not stays unknown.
    assert!(answer["codeSignature"].is_null());
    assert!(answer["minimumOs"].is_null());
    assert!(answer["sdk"].is_null());
    assert!(answer["installName"].is_null());
}

#[test]
fn counts_are_those_of_the_image() {
    let server = UiServer::spawn();
    let image = server.open("elf-x86_64-dynamic");
    let answer = server.overview_ok(&image);
    let counts = &answer["counts"];

    let sections = server.sections_ok(&image)["sections"]
        .as_array()
        .expect("sections")
        .len() as u64;
    assert!(sections > 0);
    assert_eq!(
        counts["sections"].as_u64(),
        Some(sections),
        "the count is the sections panel's total"
    );
    // PHDR, INTERP, LOAD x4, DYNAMIC, NOTE ... : more than the loads.
    assert!(counts["segments"].as_u64().expect("segments count") >= 4);
    // `main` and `exported_root` at least.
    assert!(counts["functions"].as_u64().expect("functions count") >= 2);
    // `printf` and `sqrt` are bound by name.
    assert!(counts["imports"].as_u64().expect("imports count") >= 2);
    // A PIE exports nothing it was not linked to (`-rdynamic`).
    assert_eq!(counts["exports"], 0);

    let imports: Value = server
        .client()
        .get(server.url(&format!("/api/images/{image}/imports?limit=1000")))
        .send()
        .expect("imports")
        .json()
        .expect("imports body");
    assert_eq!(
        counts["imports"].as_u64(),
        imports["total"].as_u64(),
        "the count is the imports panel's total: {imports}"
    );
}

#[test]
fn a_stripped_elf_is_told_from_one_with_symbols() {
    let server = UiServer::spawn();
    let image = server.open("elf-x86_64-dynamic-stripped");
    let answer = server.overview_ok(&image);
    check_shape(&answer);
    assert_eq!(answer["stripped"], true);
    assert_eq!(answer["symbols"], 0);
    // The libraries and the build id do not depend on the symbol table.
    assert_eq!(
        names(&answer["libraries"], "name"),
        ["libm.so.6", "libc.so.6"]
    );
    assert_eq!(
        answer["buildId"]["value"],
        "f2f845d3dbdeff9c77efea91c36a2264207cd4c2"
    );
    // Without symbols the image does not say how many functions it has.
    assert!(answer["counts"]["functions"].is_null());
}

#[test]
fn a_shared_object_has_no_interpreter_and_names_itself() {
    let server = UiServer::spawn();
    let image = server.open("elf-x86_64-shared");
    let answer = server.overview_ok(&image);
    check_shape(&answer);
    assert_eq!(answer["fileType"], "shared object");
    assert!(answer["interpreter"].is_null());
    assert_eq!(answer["installName"], "libdamselroot.so.1");
    assert_eq!(answer["imageBase"], "0x0");
    // `exported_root` is in its dynamic symbol table.
    assert!(answer["counts"]["exports"].as_u64().expect("exports") >= 1);
}

#[test]
fn a_static_executable_has_no_libraries_no_build_id_and_a_fixed_base() {
    let server = UiServer::spawn();
    let image = server.open("elf-x86_64-sample");
    let answer = server.overview_ok(&image);
    check_shape(&answer);
    assert_eq!(answer["format"], "ELF");
    assert_eq!(answer["fileType"], "executable");
    assert_eq!(answer["entryPoint"], "0x201340");
    assert_eq!(answer["imageBase"], "0x200000");
    assert_eq!(answer["libraries"], json!([]));
    assert_eq!(answer["rpaths"], json!([]));
    assert!(answer["buildId"].is_null());
    assert!(answer["interpreter"].is_null());
}

#[test]
fn an_arm64_elf_says_its_architecture() {
    let server = UiServer::spawn();
    let image = server.open("elf-aarch64-sample");
    let answer = server.overview_ok(&image);
    check_shape(&answer);
    assert_eq!(answer["architecture"], "arm64");
    assert_eq!(answer["entryPoint"], "0x210378");
}

// --- Mach-O.

#[test]
fn a_macho_executable_says_its_uuid_libraries_and_versions() {
    let server = UiServer::spawn();
    let image = server.open("import-lazy");
    let answer = server.overview_ok(&image);
    check_shape(&answer);

    assert_eq!(answer["format"], "Mach-O");
    assert_eq!(answer["architecture"], "arm64");
    assert_eq!(answer["fileType"], "PIE executable");
    assert_eq!(answer["entryPoint"], "0x1000005b8");
    assert_eq!(answer["imageBase"], "0x100000000");
    assert_eq!(answer["buildId"]["kind"], "LC_UUID");
    assert_eq!(
        answer["buildId"]["value"],
        "B49BD322-134C-353F-AAB0-9276B07D4A58"
    );
    assert_eq!(
        answer["libraries"],
        json!([{ "name": "/usr/lib/libSystem.B.dylib", "kind": "load", "weak": false }])
    );
    assert_eq!(answer["rpaths"], json!([]));
    assert!(answer["interpreter"].is_null());
    assert_eq!(answer["codeSignature"], true);
    assert_eq!(
        answer["minimumOs"],
        json!({ "platform": "macOS", "version": "13.0" })
    );
    assert_eq!(answer["sdk"], "26.4");
    assert_eq!(answer["stripped"], false);
    assert!(answer["symbols"].as_u64().expect("symbols") >= 5);

    let counts = &answer["counts"];
    let sections = server.sections_ok(&image)["sections"]
        .as_array()
        .expect("sections")
        .len() as u64;
    assert_eq!(counts["sections"].as_u64(), Some(sections));
    // __PAGEZERO, __TEXT, __DATA_CONST, __DATA, __LINKEDIT.
    assert_eq!(counts["segments"], 5);
    assert!(counts["functions"].as_u64().expect("functions") >= 2);
    assert!(counts["imports"].as_u64().expect("imports") >= 5);
    assert!(counts["exports"].as_u64().expect("exports") >= 1);
}

#[test]
fn a_stripped_macho_is_told_from_one_with_local_symbols() {
    let server = UiServer::spawn();
    let stripped = server.overview_ok(&server.open("arm64-stripped"));
    let symbolized = server.overview_ok(&server.open("arm64-symbolized"));
    check_shape(&stripped);
    assert_eq!(stripped["stripped"], true);
    assert_eq!(symbolized["stripped"], false);
    assert!(
        symbolized["symbols"].as_u64().expect("symbols")
            > stripped["symbols"].as_u64().expect("symbols")
    );
}

#[test]
fn a_macho_without_a_signature_says_so() {
    const LC_CODE_SIGNATURE: u32 = 0x1d;
    const LC_SEGMENT_SPLIT_INFO: u32 = 0x1e;
    let server = UiServer::spawn();
    let mut bytes = fixture_bytes("import-lazy");
    let (_, at) = load_commands(&bytes)
        .into_iter()
        .find(|(found, _)| *found == LC_CODE_SIGNATURE)
        .expect("a signature command");
    bytes[at..at + 4].copy_from_slice(&LC_SEGMENT_SPLIT_INFO.to_le_bytes());
    let (image, _dir) = open_built(&server, "unsigned", &bytes);
    let answer = server.overview_ok(&image);
    check_shape(&answer);
    assert_eq!(answer["codeSignature"], false);
    assert_eq!(answer["buildId"]["kind"], "LC_UUID");
}

#[test]
fn macho_rpaths_and_all_its_libraries_are_listed_in_load_order() {
    let server = UiServer::spawn();
    let answer = server.overview_ok(&server.open("swift-sample"));
    check_shape(&answer);
    assert_eq!(
        names(&answer["libraries"], "name"),
        [
            "/usr/lib/libSystem.B.dylib",
            "/usr/lib/swift/libswiftCore.dylib"
        ]
    );
    assert_eq!(
        answer["rpaths"],
        json!([{ "path": "/usr/lib/swift", "kind": "rpath" }])
    );

    let answer = server.overview_ok(&server.open("objc-sample"));
    assert_eq!(answer["libraries"].as_array().expect("libraries").len(), 4);
    assert_eq!(answer["libraries"][3]["name"], "/usr/lib/libobjc.A.dylib");
}

/// The load commands of the thin 64-bit Mach-O `bytes` as `(command, offset)`.
fn load_commands(bytes: &[u8]) -> Vec<(u32, usize)> {
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"));
    let mut found = Vec::new();
    let mut at = 32;
    for _ in 0..word(16) {
        found.push((word(at), at));
        at += word(at + 4) as usize;
    }
    found
}

fn fixture_bytes(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).expect("read fixture")
}

#[test]
fn weak_and_reexported_dylibs_are_marked() {
    const LC_LOAD_DYLIB: u32 = 0xc;
    const LC_LOAD_WEAK_DYLIB: u32 = 0x8000_0018;
    const LC_REEXPORT_DYLIB: u32 = 0x8000_001f;
    let server = UiServer::spawn();

    for (command, kind, weak) in [
        (LC_LOAD_WEAK_DYLIB, "weak", true),
        (LC_REEXPORT_DYLIB, "reexport", false),
    ] {
        let mut bytes = fixture_bytes("import-lazy");
        let (_, at) = load_commands(&bytes)
            .into_iter()
            .find(|(found, _)| *found == LC_LOAD_DYLIB)
            .expect("a dylib command");
        bytes[at..at + 4].copy_from_slice(&command.to_le_bytes());
        let (image, _dir) = open_built(&server, kind, &bytes);
        let answer = server.overview_ok(&image);
        assert_eq!(
            answer["libraries"],
            json!([{ "name": "/usr/lib/libSystem.B.dylib", "kind": kind, "weak": weak }]),
            "{kind}"
        );
    }
}

#[test]
fn the_macho_file_type_is_read_from_the_header() {
    let server = UiServer::spawn();
    for (file_type, flags, expected) in [
        (2u32, None, "PIE executable"),
        (2, Some(0u32), "executable"),
        (6, None, "dylib"),
        (8, None, "bundle"),
    ] {
        let mut bytes = fixture_bytes("import-lazy");
        bytes[12..16].copy_from_slice(&file_type.to_le_bytes());
        if let Some(flags) = flags {
            bytes[24..28].copy_from_slice(&flags.to_le_bytes());
        }
        let (image, _dir) = open_built(&server, expected, &bytes);
        let answer = server.overview_ok(&image);
        assert_eq!(answer["fileType"], expected, "type {file_type}");
    }
}

#[test]
fn a_macho_object_file_has_no_entry_and_no_base() {
    let server = UiServer::spawn();
    let image = server.open("hello-dwarf.o");
    let answer = server.overview_ok(&image);
    check_shape(&answer);
    assert_eq!(answer["format"], "Mach-O");
    assert_eq!(answer["fileType"], "object file");
    assert!(answer["entryPoint"].is_null());
    assert!(answer["imageBase"].is_null());
    assert!(answer["interpreter"].is_null());
    let sections = server.sections_ok(&image)["sections"]
        .as_array()
        .expect("sections")
        .len() as u64;
    assert!(sections > 0);
    assert_eq!(answer["counts"]["sections"].as_u64(), Some(sections));
}

#[test]
fn an_elf_counts_the_sections_of_the_sections_panel() {
    let server = UiServer::spawn();
    for name in ["elf-x86_64-shared", "elf-x86_64-sample", "elf-x86_64-dynamic-stripped"] {
        let image = server.open(name);
        let answer = server.overview_ok(&image);
        let sections = server.sections_ok(&image)["sections"]
            .as_array()
            .expect("sections")
            .len() as u64;
        assert_eq!(answer["counts"]["sections"].as_u64(), Some(sections), "{name}");
    }
}

// --- Every image.

#[test]
fn a_second_request_gives_the_same_answer() {
    let server = UiServer::spawn();
    for name in ["import-lazy", "elf-x86_64-dynamic"] {
        let image = server.open(name);
        let first = server.overview_ok(&image);
        let second = server.overview_ok(&image);
        assert_eq!(first, second, "{name}");
    }
}

#[test]
fn every_fixture_has_an_overview() {
    let server = UiServer::spawn();
    for name in [
        "arm64e-sample",
        "bss-flat-sample",
        "export-kinds",
        "elf-x86_64-strings",
        "objc-sample",
    ] {
        let image = server.open(name);
        check_shape(&server.overview_ok(&image));
    }
}

// --- Errors and the checks every image route has.

#[test]
fn overview_of_an_unknown_image_is_not_found() {
    let server = UiServer::spawn();
    let response = server.overview("no-such-image");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body: Value = response.json().expect("json body");
    assert_eq!(body["code"], "image_not_found");
}

#[test]
fn overview_without_a_token_is_refused() {
    let server = UiServer::spawn();
    let image = server.open("import-lazy");
    let response = plain_client()
        .get(server.url(&format!("/api/images/{image}/overview")))
        .send()
        .expect("overview without a token");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[test]
fn overview_from_a_foreign_origin_or_host_is_refused() {
    let server = UiServer::spawn();
    let image = server.open("import-lazy");
    let path = format!("/api/images/{image}/overview");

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

#[test]
fn overview_of_an_image_whose_file_changed_is_refused() {
    let server = UiServer::spawn();
    let bytes = fixture_bytes("import-lazy");
    let (image, dir) = open_built(&server, "changed", &bytes);
    assert_eq!(server.overview(&image).status(), StatusCode::OK);
    let mut changed = bytes;
    changed.push(0);
    std::fs::write(dir.0.join("image.bin"), changed).expect("rewrite");
    let response = server.overview(&image);
    assert_ne!(response.status(), StatusCode::OK);
}

#[test]
fn a_static_pie_is_a_pie_executable_by_its_dt_flags_1() {
    // `elf-plt-x86_64` is a PIE with `DF_1_PIE` and no SONAME. Without its
    // interpreter (PT_INTERP turned into PT_NULL) it is what a static PIE is
    // in `e_type` and the dynamic section: ET_DYN, no interpreter, no SONAME.
    let mut bytes = fixture_bytes("elf-plt-x86_64");
    let word = |bytes: &[u8], at: usize, size: usize| {
        let mut value = [0u8; 8];
        value[..size].copy_from_slice(&bytes[at..at + size]);
        u64::from_le_bytes(value) as usize
    };
    let (table, count, entry) = (
        word(&bytes, 0x20, 8),
        word(&bytes, 0x38, 2),
        word(&bytes, 0x36, 2),
    );
    let interp = (0..count)
        .map(|index| table + index * entry)
        .find(|at| word(&bytes, *at, 4) == 3)
        .expect("a PT_INTERP");
    bytes[interp..interp + 4].fill(0);
    let server = UiServer::spawn();
    let (image, _dir) = open_built(&server, "staticpie", &bytes);
    let answer = server.overview_ok(&image);
    assert!(answer["interpreter"].is_null(), "{answer}");
    assert_eq!(answer["fileType"], "PIE executable", "{answer}");
}

#[test]
fn a_dylib_command_whose_name_is_inside_its_header_marks_the_list_incomplete() {
    const LC_LOAD_DYLIB: u32 = 0xc;
    let mut bytes = fixture_bytes("import-lazy");
    let (_, at) = load_commands(&bytes)
        .into_iter()
        .find(|(found, _)| *found == LC_LOAD_DYLIB)
        .expect("a dylib command");
    // The name offset is read from the dylib_command; 16 is inside it.
    bytes[at + 8..at + 12].copy_from_slice(&16u32.to_le_bytes());
    let server = UiServer::spawn();
    let (image, _dir) = open_built(&server, "dylibhdr", &bytes);
    let answer = server.overview_ok(&image);
    assert_eq!(answer["libraries"], json!([]), "{answer}");
    assert_eq!(answer["librariesTruncated"], true, "{answer}");
}
