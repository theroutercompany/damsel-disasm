//! The server opens ELF64 files and projects: `damsel ui --project` on a
//! project analysed from an ELF, and an ELF uploaded to `POST /api/images`.
//! The image routes answer the shapes they answer for a Mach-O.

use reqwest::blocking::{Client, multipart};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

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

    fn get(&self, path: &str) -> (u16, Value) {
        let response = self
            .client()
            .get(format!("{}{path}", self.base_url))
            .send()
            .expect("get request");
        (
            response.status().as_u16(),
            response.json().expect("json body"),
        )
    }

    fn post(&self, path: &str, body: &Value) -> (u16, Value) {
        let response = self
            .client()
            .post(format!("{}{path}", self.base_url))
            .json(body)
            .send()
            .expect("post request");
        (
            response.status().as_u16(),
            response.json().expect("json body"),
        )
    }

    fn upload(&self, name: &str, bytes: Vec<u8>) -> (u16, Value) {
        let form = multipart::Form::new().part(
            "file",
            multipart::Part::bytes(bytes).file_name(name.to_string()),
        );
        let response = self
            .client()
            .post(format!("{}/api/images", self.base_url))
            .multipart(form)
            .send()
            .expect("upload");
        (
            response.status().as_u16(),
            response.json().expect("json body"),
        )
    }

    /// The listing of a target of an image: the answer of the disasm route.
    fn listing(&self, image_id: &str, kind: &str, value: &str, window: Value) -> (u16, Value) {
        self.post(
            &format!("/api/images/{image_id}/disasm"),
            &json!({ "target": { "kind": kind, "value": value }, "window": window, "options": {} }),
        )
    }
}

/// An empty directory of one test, removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("damsel-ui-elf-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }

    /// Write `bytes` as `name` and analyze it; the project directory.
    fn analyze(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let target = self.0.join(name);
        std::fs::write(&target, bytes).expect("write target");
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
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Percent-encode a path for use as a single URL segment.
fn encode_segment(raw: &Path) -> String {
    let mut out = String::new();
    for byte in raw.to_string_lossy().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn base64_decode(text: &str) -> Vec<u8> {
    let value = |c: u8| match c {
        b'A'..=b'Z' => u32::from(c - b'A'),
        b'a'..=b'z' => u32::from(c - b'a') + 26,
        b'0'..=b'9' => u32::from(c - b'0') + 52,
        b'+' => 62,
        b'/' => 63,
        _ => panic!("not base64: {text}"),
    };
    let mut out = Vec::new();
    for chunk in text.as_bytes().chunks(4) {
        let digits: Vec<u8> = chunk.iter().copied().filter(|c| *c != b'=').collect();
        let mut group = 0u32;
        for (index, digit) in digits.iter().enumerate() {
            group |= value(*digit) << (18 - 6 * index);
        }
        out.extend(group.to_be_bytes()[1..].iter().take(digits.len() - 1));
    }
    out
}

/// The x86_64 shared object of the ELF crate's fixtures: `.text` is
/// 0xe8..0xf8, `exported_func` is 0xe8..0xf7 and calls the `ret` at 0xf7.
fn shared_object() -> Vec<u8> {
    damsel_elf::synth::shared_object()
}

/// The same file for arm64: the machine is `EM_AARCH64` and `.text` holds
/// four arm64 instructions; `exported_func` is all of them.
fn shared_object_arm64() -> Vec<u8> {
    let mut bytes = shared_object();
    bytes[0x12..0x14].copy_from_slice(&183u16.to_le_bytes());
    let code: [u8; 16] = [
        0xfd, 0x7b, 0xbf, 0xa9, // stp x29, x30, [sp, #-0x10]!
        0x02, 0x00, 0x00, 0x94, // bl 0xf4
        0xfd, 0x7b, 0xc1, 0xa8, // ldp x29, x30, [sp], #0x10
        0xc0, 0x03, 0x5f, 0xd6, // ret
    ];
    bytes[0xe8..0xf8].copy_from_slice(&code);
    let symbol: Vec<u8> = [0xe8u64, 15].iter().flat_map(|v| v.to_le_bytes()).collect();
    let at = bytes
        .windows(symbol.len())
        .position(|window| window == symbol)
        .expect("the exported_func symbol");
    bytes[at + 8..at + 16].copy_from_slice(&16u64.to_le_bytes());
    bytes
}

fn mnemonics(listing: &Value) -> Vec<&str> {
    listing["instructions"]
        .as_array()
        .expect("instructions")
        .iter()
        .map(|row| row["mnemonic"].as_str().expect("mnemonic"))
        .collect()
}

/// The image summary of an ELF has every member the summary of a Mach-O
/// has, with the same types.
fn assert_image_summary(image: &Value, file_name: &str, architecture: &str) {
    assert_eq!(image["fileName"], file_name, "{image}");
    assert_eq!(image["architecture"], architecture, "{image}");
    assert!(
        image["imageId"].as_str().is_some_and(|id| !id.is_empty()),
        "{image}"
    );
    // The fixture's entry address is 0: it has no entry point.
    assert!(image["entryPoint"].is_null(), "{image}");
    assert_eq!(image["defaultSection"], ".text", "{image}");
    let sections = image["sections"].as_array().expect("sections");
    assert_eq!(
        sections[0],
        json!({
            "name": ".text",
            "shortName": ".text",
            "segmentName": "",
            "address": "0xe8",
            "size": "0x10",
            "executable": true,
        })
    );
    let names: Vec<&str> = sections
        .iter()
        .map(|section| section["name"].as_str().expect("section name"))
        .collect();
    // Sections that are not part of the loaded image have no address and
    // are not listed.
    assert!(names.contains(&".rodata"), "{names:?}");
    assert!(!names.contains(&".shstrtab"), "{names:?}");
    for section in sections {
        for member in ["address", "size"] {
            assert!(
                section[member]
                    .as_str()
                    .is_some_and(|text| text.starts_with("0x")),
                "{section}"
            );
        }
        assert!(section["executable"].is_boolean(), "{section}");
        assert!(section["segmentName"].is_string(), "{section}");
    }
}

/// `damsel ui --project` binds a project analysed from an ELF: the session
/// has the image, and the image and project routes answer.
#[test]
fn elf_project_is_bound_and_served() {
    let scratch = Scratch::new("bound");
    let project = scratch.analyze("fake-shared", &shared_object());
    let server = UiServer::spawn(&["--project".as_ref(), project.as_os_str()]);

    let (status, session) = server.get("/api/session");
    assert_eq!(status, 200, "{session}");
    let bound = &session["project"];
    let full = project.canonicalize().expect("project path");
    assert_eq!(bound["id"], full.to_string_lossy().as_ref());
    assert_eq!(bound["name"], "fake-shared");
    assert!(
        bound["sources"].as_array().is_some_and(|s| !s.is_empty()),
        "{bound}"
    );
    let image = &bound["image"];
    assert_image_summary(image, "fake-shared", "x86_64");
    let image_id = image["imageId"].as_str().expect("image id");

    // A listing of the default section: x86_64 code, rows with labels.
    let (status, section) = server.listing(image_id, "section", ".text", json!({}));
    assert_eq!(status, 200, "{section}");
    assert_eq!(section["target"], ".text");
    assert_eq!(section["start_address"], "0xe8");
    assert_eq!(section["end_address"], "0xf8");
    assert_eq!(
        mnemonics(&section),
        [
            "push", "mov", "call", "pop", "ret", "nop", "nop", "nop", "nop", "ret"
        ]
    );
    let rows = section["instructions"].as_array().expect("rows");
    assert_eq!(rows[0]["address"], "0xe8");
    assert_eq!(rows[0]["labels"], json!(["exported_func"]));
    assert_eq!(rows[1]["labels"], json!([]));
    assert_eq!(rows[1]["size"], 3);
    assert_eq!(rows[2]["address"], "0xec");
    assert_eq!(
        rows[2]["references"],
        json!([{ "type": "call", "target": "0xf7" }])
    );
    assert!(
        rows[2]["rendered"]
            .as_str()
            .is_some_and(|text| text.starts_with("call")),
        "{}",
        rows[2]
    );

    // A listing at a function, by name and by address.
    let (status, function) = server.listing(image_id, "symbol", "exported_func", json!({}));
    assert_eq!(status, 200, "{function}");
    assert_eq!(function["target"], "exported_func");
    assert_eq!(function["start_address"], "0xe8");
    // The symbol's size ends the listing: 0xf7 is not part of it.
    assert_eq!(function["end_address"], "0xf7");
    assert_eq!(mnemonics(&function).len(), 9);
    let (status, at) = server.listing(image_id, "address", "0xec", json!({ "limit": 2 }));
    assert_eq!(status, 200, "{at}");
    assert_eq!(at["start_address"], "0xec");
    assert_eq!(mnemonics(&at), ["call", "pop"]);
    assert_eq!(at["end_address"], "0xf2");
    // A window ends at `to`.
    let (status, window) = server.listing(
        image_id,
        "section",
        ".text",
        json!({ "from": "0xe9", "to": "0xf1" }),
    );
    assert_eq!(status, 200, "{window}");
    assert_eq!(mnemonics(&window), ["mov", "call"]);
    assert_eq!(window["window_end"], "0xf1");

    // The bytes for the hex pane.
    let (status, hex) = server.get(&format!(
        "/api/images/{image_id}/hex?address=0xe8&length=16"
    ));
    assert_eq!(status, 200, "{hex}");
    assert_eq!(hex["address"], "0xe8");
    assert_eq!(hex["section"], ".text");
    assert_eq!(hex["length"], 16);
    let (code, _, _) = damsel_elf::synth::text_two_functions();
    assert_eq!(base64_decode(hex["data"].as_str().expect("data")), code);
    // With no address: the start of the default section.
    let (status, start) = server.get(&format!("/api/images/{image_id}/hex?length=4"));
    assert_eq!(status, 200, "{start}");
    assert_eq!(start["address"], "0xe8");

    // Symbol names for the symbol box.
    let (status, symbols) = server.get(&format!("/api/images/{image_id}/symbols?q=exported"));
    assert_eq!(status, 200, "{symbols}");
    assert_eq!(symbols["symbols"], json!(["exported_func"]));

    // Pseudocode and the control-flow graph of a function of the image.
    let target = json!({ "target": { "kind": "symbol", "value": "exported_func" } });
    let (status, pseudocode) = server.post(&format!("/api/images/{image_id}/decompile"), &target);
    assert_eq!(status, 200, "{pseudocode}");
    assert_eq!(pseudocode["function"], "exported_func");
    assert!(
        pseudocode["lines"].as_array().is_some_and(
            |lines| !lines.is_empty() && lines.iter().all(|line| line["text"].is_string())
        ),
        "{pseudocode}"
    );
    let (status, cfg) = server.post(&format!("/api/images/{image_id}/cfg"), &target);
    assert_eq!(status, 200, "{cfg}");
    assert_eq!(cfg["blocks"][0]["address"], "0xe8", "{cfg}");

    // The project routes.
    let id = encode_segment(&full);
    let (status, functions) = server.get(&format!("/api/projects/{id}/functions"));
    assert_eq!(status, 200, "{functions}");
    assert!(
        functions["functions"]
            .as_array()
            .is_some_and(|list| list.iter().any(|function| {
                function["address"] == "0xe8" && function["name"] == "exported_func"
            })),
        "{functions}"
    );
    let (status, resolved) = server.get(&format!("/api/projects/{id}/resolve?address=0xec"));
    assert_eq!(status, 200, "{resolved}");
    assert_eq!(
        resolved,
        json!({
            "address": "0xec",
            "function": {
                "address": "0xe8",
                "name": "exported_func",
                "rename": null,
                "offset": "0x4",
            },
            "segment": "load",
            "section": ".text",
        })
    );
    for route in ["xrefs?to=0xf7", "strings", "annotations"] {
        let (status, body) = server.get(&format!("/api/projects/{id}/{route}"));
        assert_eq!(status, 200, "{route}: {body}");
    }
    let (status, pseudocode) = server.get(&format!("/api/projects/{id}/pseudocode/exported_func"));
    assert_eq!(status, 200, "{pseudocode}");
    assert!(
        pseudocode["lines"]
            .as_array()
            .is_some_and(|lines| !lines.is_empty()),
        "{pseudocode}"
    );
    let (status, cfg) = server.get(&format!("/api/projects/{id}/cfg/0xe8"));
    assert_eq!(status, 200, "{cfg}");
    assert_eq!(cfg["blocks"][0]["address"], "0xe8", "{cfg}");

    // The project's own file, uploaded, is the bound image.
    let (status, same) = server.upload("fake-shared", shared_object());
    assert_eq!(status, 200, "{same}");
    assert_eq!(same["imageId"], image_id);
}

/// The shared object with a function of two returns: `exported_func`
/// (0xe8..0xf7) returns at 0xee and again at 0xf4, in the block at 0xef
/// that its first branch jumps to.
fn shared_object_two_returns() -> Vec<u8> {
    let mut bytes = shared_object();
    let code: [u8; 16] = [
        0x85, 0xff, // 0xe8 test edi, edi
        0x74, 0x03, // 0xea je 0xef
        0x31, 0xc0, // 0xec xor eax, eax
        0xc3, // 0xee ret
        0xb8, 0x01, 0x00, 0x00, 0x00, // 0xef mov eax, 1
        0xc3, // 0xf4 ret
        0x90, 0x90, // 0xf5 nop, nop
        0xc3, // 0xf7 ret
    ];
    bytes[0xe8..0xf8].copy_from_slice(&code);
    bytes
}

/// The shared object with a function whose symbol has no size and whose
/// code goes on after its only reachable return: `exported_func` returns
/// at 0xea, and the block at 0xeb follows.
fn shared_object_code_after_return() -> Vec<u8> {
    let mut bytes = shared_object();
    let code: [u8; 16] = [
        0x85, 0xff, // 0xe8 test edi, edi
        0xc3, // 0xea ret
        0xb8, 0x01, 0x00, 0x00, 0x00, // 0xeb mov eax, 1
        0xc3, // 0xf0 ret
        0x90, 0x90, 0x90, 0x90, 0x90, 0x90, // 0xf1 nop
        0xc3, // 0xf7 ret
    ];
    bytes[0xe8..0xf8].copy_from_slice(&code);
    let symbol: Vec<u8> = [0xe8u64, 15].iter().flat_map(|v| v.to_le_bytes()).collect();
    let at = bytes
        .windows(symbol.len())
        .position(|window| window == symbol)
        .expect("the exported_func symbol");
    bytes[at + 8..at + 16].copy_from_slice(&0u64.to_le_bytes());
    bytes
}

/// A stored bound can end at the first return of its function: every
/// bound of an older analysis does, and a newer one does where neither a
/// symbol size nor a branch says that the function goes on. The project
/// routes do not take such a bound for the function's end: the pseudocode
/// and the graph hold the code after the first return.
#[test]
fn elf_project_function_runs_past_its_first_return() {
    for (tag, bytes, after_return) in [
        // The size of the symbol ends the function.
        ("two-returns", shared_object_two_returns(), "0xef"),
        // No size: the function runs to the end of its section.
        ("no-size", shared_object_code_after_return(), "0xeb"),
    ] {
        let scratch = Scratch::new(tag);
        let project = scratch.analyze(tag, &bytes);
        let server = UiServer::spawn(&["--project".as_ref(), project.as_os_str()]);
        let id = encode_segment(&project.canonicalize().expect("project path"));

        for selector in ["exported_func", "0xe8"] {
            let (status, cfg) = server.get(&format!("/api/projects/{id}/cfg/{selector}"));
            assert_eq!(status, 200, "{tag}: {cfg}");
            let blocks: Vec<&str> = cfg["blocks"]
                .as_array()
                .expect("blocks")
                .iter()
                .map(|block| block["address"].as_str().expect("block address"))
                .collect();
            assert_eq!(blocks[0], "0xe8", "{tag}: {cfg}");
            assert!(blocks.contains(&after_return), "{tag} {selector}: {cfg}");

            let (status, pseudocode) =
                server.get(&format!("/api/projects/{id}/pseudocode/{selector}"));
            assert_eq!(status, 200, "{tag}: {pseudocode}");
            let text: Vec<&str> = pseudocode["lines"]
                .as_array()
                .expect("lines")
                .iter()
                .map(|line| line["text"].as_str().expect("line text"))
                .collect();
            // `mov eax, 1` of the block after the first return.
            assert!(
                text.iter().any(|line| line.contains("eax = 0x1")),
                "{tag} {selector}: {text:?}"
            );
        }
    }
}

/// An ELF dropped on the page: the upload answers the image summary and
/// the listing decodes arm64 code.
#[test]
fn elf_upload_is_listed() {
    let server = UiServer::spawn(&[]);

    let (status, image) = server.upload("libfake-arm64.so", shared_object_arm64());
    assert_eq!(status, 200, "{image}");
    assert_image_summary(&image, "libfake-arm64.so", "arm64");
    let image_id = image["imageId"].as_str().expect("image id");

    let (status, section) = server.listing(image_id, "section", ".text", json!({}));
    assert_eq!(status, 200, "{section}");
    assert_eq!(mnemonics(&section), ["stp", "bl", "ldp", "ret"]);
    let rows = section["instructions"].as_array().expect("rows");
    assert_eq!(rows[0]["address"], "0xe8");
    assert_eq!(rows[0]["size"], 4);
    assert_eq!(rows[0]["labels"], json!(["exported_func"]));
    assert_eq!(
        rows[1]["references"],
        json!([{ "type": "call", "target": "0xf4" }])
    );
    assert_eq!(section["end_address"], "0xf8");

    let (status, function) = server.listing(image_id, "symbol", "exported_func", json!({}));
    assert_eq!(status, 200, "{function}");
    assert_eq!(mnemonics(&function), ["stp", "bl", "ldp", "ret"]);
    let (status, at) = server.listing(image_id, "address", "0xf0", json!({ "limit": 1 }));
    assert_eq!(status, 200, "{at}");
    assert_eq!(mnemonics(&at), ["ldp"]);

    let (status, hex) = server.get(&format!(
        "/api/images/{image_id}/hex?address=0xf4&length=64"
    ));
    assert_eq!(status, 200, "{hex}");
    // The bytes end with the section.
    assert_eq!(hex["length"], 4);
    assert_eq!(
        base64_decode(hex["data"].as_str().expect("data")),
        [0xc0, 0x03, 0x5f, 0xd6]
    );

    let target = json!({ "target": { "kind": "symbol", "value": "exported_func" } });
    let (status, pseudocode) = server.post(&format!("/api/images/{image_id}/decompile"), &target);
    assert_eq!(status, 200, "{pseudocode}");
    assert!(
        pseudocode["lines"]
            .as_array()
            .is_some_and(|lines| !lines.is_empty()),
        "{pseudocode}"
    );

    // The x86_64 file is another image; the same bytes again are not.
    let (status, other) = server.upload("libfake.so.1", shared_object());
    assert_eq!(status, 200, "{other}");
    assert_eq!(other["architecture"], "x86_64");
    assert_ne!(other["imageId"], image_id);
    let (status, again) = server.upload("libfake-arm64.so", shared_object_arm64());
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["imageId"], image_id);
}

/// An ELF with no section headers: its `PT_LOAD` segment stands in for the
/// sections, so the code can still be listed.
#[test]
fn elf_without_section_headers_is_listed() {
    let server = UiServer::spawn(&[]);
    let (status, image) = server.upload("stripped.so", damsel_elf::synth::elf_nosections());
    assert_eq!(status, 200, "{image}");
    assert_eq!(image["defaultSection"], "load@0x0", "{image}");
    let sections = image["sections"].as_array().expect("sections");
    assert_eq!(sections.len(), 1, "{image}");
    assert_eq!(sections[0]["name"], "load@0x0");
    assert_eq!(sections[0]["address"], "0x0");
    assert_eq!(sections[0]["executable"], true);
    let image_id = image["imageId"].as_str().expect("image id");

    // The dynamic symbol table still names the function.
    let (status, function) = server.listing(image_id, "symbol", "exported_func", json!({}));
    assert_eq!(status, 200, "{function}");
    assert_eq!(function["start_address"], "0xe8");
    assert_eq!(function["end_address"], "0xf7");
    assert_eq!(
        function["instructions"][0]["labels"],
        json!(["exported_func"])
    );
    let (status, at) = server.listing(image_id, "address", "0xec", json!({ "limit": 1 }));
    assert_eq!(status, 200, "{at}");
    assert_eq!(mnemonics(&at), ["call"]);
    let (status, hex) = server.get(&format!("/api/images/{image_id}/hex?address=0xe8&length=4"));
    assert_eq!(status, 200, "{hex}");
    assert_eq!(hex["section"], "load@0x0");
    assert_eq!(
        base64_decode(hex["data"].as_str().expect("data")),
        [0x55, 0x48, 0x89, 0xe5]
    );
}

/// An ELF can define one name at several addresses. The decompile and cfg
/// routes take the address of the one that is meant in `window.from`.
#[test]
fn elf_function_of_a_repeated_name() {
    // The second dynamic symbol (`malloc`, undefined) becomes a second
    // `exported_func`, defined at the `ret` at 0xf7.
    let mut bytes = shared_object();
    let first: Vec<u8> = [0xe8u64, 15].iter().flat_map(|v| v.to_le_bytes()).collect();
    let at = bytes
        .windows(first.len())
        .position(|window| window == first)
        .expect("the exported_func symbol")
        - 8;
    let mut second = bytes[at..at + 24].to_vec();
    second[8..16].copy_from_slice(&0xf7u64.to_le_bytes());
    second[16..24].copy_from_slice(&1u64.to_le_bytes());
    bytes[at + 24..at + 48].copy_from_slice(&second);

    let server = UiServer::spawn(&[]);
    let (status, image) = server.upload("twice.so", bytes);
    assert_eq!(status, 200, "{image}");
    let image_id = image["imageId"].as_str().expect("image id");
    let start_of = |window: Value| {
        let (status, cfg) = server.post(
            &format!("/api/images/{image_id}/cfg"),
            &json!({ "target": { "kind": "symbol", "value": "exported_func" }, "window": window }),
        );
        assert_eq!(status, 200, "{cfg}");
        cfg["blocks"][0]["address"].clone()
    };
    assert_eq!(start_of(json!({})), "0xe8");
    assert_eq!(start_of(json!({ "from": "0xe8" })), "0xe8");
    assert_eq!(start_of(json!({ "from": "0xf7" })), "0xf7");
    // An address that has no symbol of the name: the first one.
    assert_eq!(start_of(json!({ "from": "0xec" })), "0xe8");
}

/// What an ELF listing cannot answer is a plain error, like for a Mach-O.
#[test]
fn elf_listing_errors_are_plain() {
    let server = UiServer::spawn(&[]);
    let (status, image) = server.upload("libfake.so.1", shared_object());
    assert_eq!(status, 200, "{image}");
    let image_id = image["imageId"].as_str().expect("image id");

    for (kind, value, window, code) in [
        ("symbol", "no_such_symbol", json!({}), "symbol_not_found"),
        (
            "section",
            ".no_such_section",
            json!({}),
            "section_not_found",
        ),
        ("address", "0x100000", json!({}), "address_not_mapped"),
        (
            "section",
            ".text",
            json!({ "bytes": 8, "limit": 2 }),
            "invalid_args",
        ),
        (
            "section",
            ".text",
            json!({ "from": "0xf0", "to": "0xe8" }),
            "invalid_args",
        ),
    ] {
        let (status, body) = server.listing(image_id, kind, value, window);
        assert_eq!(status, 400, "{kind} {value}: {body}");
        assert_eq!(body["code"], code, "{kind} {value}: {body}");
    }
    let (status, hex) = server.get(&format!("/api/images/{image_id}/hex?address=0x100000"));
    assert_eq!(status, 404, "{hex}");
    assert_eq!(hex["code"], "address_unmapped");
    let (status, missing) = server.post(
        &format!("/api/images/{image_id}/decompile"),
        &json!({ "target": { "kind": "symbol", "value": "no_such_symbol" } }),
    );
    assert_eq!(status, 404, "{missing}");
    assert_eq!(missing["code"], "symbol_not_found");

    // A file with no program headers maps no bytes: the summary lists its
    // sections, and a listing says that there is nothing to decode.
    let (status, unmapped) = server.upload("static-exec", damsel_elf::synth::static_exec());
    assert_eq!(status, 200, "{unmapped}");
    assert_eq!(unmapped["defaultSection"], ".text");
    let unmapped_id = unmapped["imageId"].as_str().expect("image id");
    let (status, body) = server.listing(unmapped_id, "section", ".text", json!({}));
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], "no_file_bytes", "{body}");
}

/// A 32-bit ELF, a big-endian ELF, an object file that is not linked and
/// an ELF for another machine are refused with the reason, on upload and
/// for `--project`.
#[test]
fn unsupported_elf_is_refused() {
    let server = UiServer::spawn(&[]);
    let mut class32 = shared_object();
    class32[4] = 1;
    let mut big_endian = shared_object();
    big_endian[5] = 2;
    let mut no_byte_order = shared_object();
    no_byte_order[5] = 0;
    // `e_type` 1 is ET_REL: the sections of an object file have no
    // addresses yet.
    let mut object_file = shared_object();
    object_file[0x10..0x12].copy_from_slice(&1u16.to_le_bytes());
    let mut riscv = shared_object();
    riscv[0x12..0x14].copy_from_slice(&243u16.to_le_bytes());

    for (bytes, code, reason) in [
        (class32.clone(), "unsupported_input", "32-bit ELF"),
        (big_endian, "unsupported_input", "big-endian ELF"),
        (no_byte_order, "unsupported_input", "unknown byte order"),
        (object_file, "unsupported_input", "object file"),
        (riscv, "unsupported_architecture", "ELF machine 243"),
    ] {
        let (status, body) = server.upload("other.elf", bytes);
        assert_eq!(status, 400, "{reason}: {body}");
        assert_eq!(body["code"], code, "{reason}: {body}");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|message| message.contains(reason)),
            "{reason}: {body}"
        );
    }
    // A file that is neither format is still refused as before.
    let (status, text) = server.upload("notes.txt", b"plain text\n".to_vec());
    assert_eq!(status, 400, "{text}");
    assert_eq!(text["code"], "unsupported_input");

    // A project whose file is now a 32-bit ELF: the server does not start.
    let scratch = Scratch::new("refused");
    let project = scratch.analyze("libfake.so.1", &shared_object());
    std::fs::write(scratch.0.join("libfake.so.1"), &class32).expect("replace target");
    let mut child = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .args(["ui", "--no-open", "--port", "0", "--project"])
        .arg(&project)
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
            panic!("ui kept running with a 32-bit ELF project");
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
    assert!(
        stderr.contains("unsupported_input") && stderr.contains("32-bit ELF"),
        "stderr: {stderr}"
    );
}

/// `damsel analyze` takes an object file that is not linked (ET_REL), so
/// the server serves the project made from one: `ui --project` starts, the
/// image routes list its sections and the project routes answer.
///
/// The file is real compiler output (`fixtures/bin/elf-object-x86_64.o`,
/// from `fixtures/src/elf-object.c`): `f` at `.text` + 0 and `h` at
/// `.text` + 0xd, which calls `f` and the undefined `ext`. The loader lays
/// `.text` out at 0x1000 and gives `ext` a slot after the sections, at
/// 0x10b0; the calls are relocated to them.
#[test]
fn elf_object_file_project_is_served() {
    let object_file = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/elf-object-x86_64.o"),
    )
    .expect("object file fixture");
    let scratch = Scratch::new("object");
    let project = scratch.analyze("elf-object-x86_64.o", &object_file);
    let server = UiServer::spawn(&["--project".as_ref(), project.as_os_str()]);

    let (status, session) = server.get("/api/session");
    assert_eq!(status, 200, "{session}");
    let image = &session["project"]["image"];
    let image_id = image["imageId"].as_str().expect("image id");
    assert_eq!(image["defaultSection"], ".text", "{image}");
    assert_eq!(
        image["sections"][0],
        json!({
            "name": ".text",
            "shortName": ".text",
            "segmentName": "",
            "address": "0x1000",
            "size": "0x31",
            "executable": true,
        }),
        "{image}"
    );

    // `.text` lists with rows: `f`, then `h` with its two calls.
    let (status, section) = server.listing(image_id, "section", ".text", json!({}));
    assert_eq!(status, 200, "{section}");
    assert_eq!(section["target"], ".text");
    assert_eq!(section["start_address"], "0x1000");
    assert_eq!(section["end_address"], "0x1031");
    assert_eq!(
        mnemonics(&section),
        [
            "endbr64", "mov", "add", "ret", // f
            "endbr64", "push", "push", "sub", "mov", "call", "mov", "mov", "call", "lea", "add",
            "pop", "pop", "ret", // h
        ],
        "{section}"
    );
    let rows = section["instructions"].as_array().expect("rows");
    assert_eq!(rows[0]["address"], "0x1000");
    assert_eq!(rows[0]["labels"], json!(["f"]));
    assert_eq!(rows[4]["address"], "0x100d");
    assert_eq!(rows[4]["labels"], json!(["h"]));
    for (row, target, name) in [(&rows[9], "0x1000", "f"), (&rows[12], "0x10b0", "ext")] {
        assert_eq!(
            row["references"],
            json!([{ "type": "call", "target": target }]),
            "{row}"
        );
        assert!(
            row["annotations"].as_array().is_some_and(|annotations| {
                annotations.iter().any(|annotation| {
                    annotation["type"] == "target_symbol" && annotation["name"] == name
                })
            }),
            "{row}"
        );
    }

    let id = encode_segment(&project.canonicalize().expect("project path"));
    let (status, functions) = server.get(&format!("/api/projects/{id}/functions"));
    assert_eq!(status, 200, "{functions}");
    for (address, name) in [("0x1000", "f"), ("0x100d", "h")] {
        assert!(
            functions["functions"].as_array().is_some_and(|list| list
                .iter()
                .any(|function| { function["address"] == address && function["name"] == name })),
            "{functions}"
        );
    }
    let (status, cfg) = server.get(&format!("/api/projects/{id}/cfg/h"));
    assert_eq!(status, 200, "{cfg}");
    assert_eq!(cfg["blocks"][0]["address"], "0x100d", "{cfg}");
    // An upload of an object file stays refused (`unsupported_elf_is_refused`);
    // an upload of these same bytes answers with the bound project's image.
    let (status, body) = server.upload("elf-object-x86_64.o", object_file);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["imageId"], image_id, "{body}");
}

/// An absolute symbol of an object file whose value equals an address of
/// the layout labels no row and names no call target.
#[test]
fn elf_object_file_absolute_symbol_is_no_label() {
    let mut object_file = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/elf-object-x86_64.o"),
    )
    .expect("object file fixture");
    // `.symtab` is at 0x120. Symbol 1 (`elf-object.c`, STT_FILE, SHN_ABS)
    // becomes an untyped absolute symbol with the value 0x1000, where `f`
    // is laid out.
    let symbol = 0x120 + 24;
    assert_eq!(object_file[symbol + 6..symbol + 8], 0xfff1u16.to_le_bytes());
    object_file[symbol + 4] = 0;
    object_file[symbol + 8..symbol + 16].copy_from_slice(&0x1000u64.to_le_bytes());
    let scratch = Scratch::new("object-absolute");
    let project = scratch.analyze("absolute.o", &object_file);
    let server = UiServer::spawn(&["--project".as_ref(), project.as_os_str()]);
    let (status, session) = server.get("/api/session");
    assert_eq!(status, 200, "{session}");
    let image_id = session["project"]["image"]["imageId"]
        .as_str()
        .expect("image id");
    let (status, section) = server.listing(image_id, "section", ".text", json!({}));
    assert_eq!(status, 200, "{section}");
    let rows = section["instructions"].as_array().expect("rows");
    assert_eq!(rows[0]["labels"], json!(["f"]), "{}", rows[0]);
    let names: Vec<&str> = rows[9]["annotations"]
        .as_array()
        .expect("annotations of the call to f")
        .iter()
        .filter(|annotation| annotation["type"] == "target_symbol")
        .filter_map(|annotation| annotation["name"].as_str())
        .collect();
    assert_eq!(names, ["f"], "{}", rows[9]);
}

/// Where `elf_with_code` maps its code.
const CODE_BASE: u64 = 0x10000;
const EM_X86_64: u16 = 62;
const EM_AARCH64: u16 = 183;

/// An ELF64 with one executable `PT_LOAD` segment that maps `code` at
/// `CODE_BASE`. With `symbols` (name, address, size) the file has `.text`
/// over the code and a `.symtab` with those functions; with none it has
/// no section headers.
fn elf_with_code(machine: u16, code: &[u8], symbols: &[(&str, u64, u64)]) -> Vec<u8> {
    const OFFSET: usize = 0x1000;
    let words = |values: &[u64]| -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    };
    // What follows the code, and the place and count of the section headers.
    let mut tail = Vec::new();
    let mut headers = (0u64, 0u16, 0u16);
    if !symbols.is_empty() {
        // `.text` is name 1, `.symtab` 7, `.strtab` 15, `.shstrtab` 23.
        let shstrtab = b"\0.text\0.symtab\0.strtab\0.shstrtab\0";
        let mut strtab = vec![0u8];
        let mut symtab = vec![0u8; 24];
        for (name, address, size) in symbols {
            symtab.extend((strtab.len() as u32).to_le_bytes());
            symtab.extend([0x12, 0]); // STB_GLOBAL | STT_FUNC
            symtab.extend(1u16.to_le_bytes()); // in `.text`
            symtab.extend(words(&[*address, *size]));
            strtab.extend(name.as_bytes());
            strtab.push(0);
        }
        let symtab_at = OFFSET + code.len();
        let strtab_at = symtab_at + symtab.len();
        let shstrtab_at = strtab_at + strtab.len();
        let section = |name: u32, kind: u32, fields: [u64; 4], link: u32, entry: u64| {
            let mut header = Vec::new();
            header.extend(name.to_le_bytes());
            header.extend(kind.to_le_bytes());
            header.extend(words(&fields)); // flags, address, offset, size
            header.extend(link.to_le_bytes());
            header.extend(1u32.to_le_bytes()); // info
            header.extend(words(&[1, entry])); // alignment, entry size
            header
        };
        let size = |length: usize| length as u64;
        headers = (size(shstrtab_at + shstrtab.len()), 5, 4);
        tail.extend(&symtab);
        tail.extend(&strtab);
        tail.extend(shstrtab);
        tail.extend([0u8; 64]);
        tail.extend(section(
            1,
            1,
            [6, CODE_BASE, size(OFFSET), size(code.len())],
            0,
            0,
        ));
        tail.extend(section(
            7,
            2,
            [0, 0, size(symtab_at), size(symtab.len())],
            3,
            24,
        ));
        tail.extend(section(
            15,
            3,
            [0, 0, size(strtab_at), size(strtab.len())],
            0,
            0,
        ));
        tail.extend(section(
            23,
            3,
            [0, 0, size(shstrtab_at), size(shstrtab.len())],
            0,
            0,
        ));
    }
    let (section_headers_at, section_count, names_index) = headers;
    let mut file = b"\x7fELF\x02\x01\x01\0".to_vec();
    file.extend([0u8; 8]);
    file.extend(3u16.to_le_bytes()); // ET_DYN
    file.extend(machine.to_le_bytes());
    file.extend(1u32.to_le_bytes());
    file.extend(words(&[CODE_BASE, 64, section_headers_at])); // entry, phoff, shoff
    file.extend(0u32.to_le_bytes());
    for half in [64u16, 56, 1, 64, section_count, names_index] {
        file.extend(half.to_le_bytes());
    }
    // PT_LOAD, readable and executable.
    file.extend(1u32.to_le_bytes());
    file.extend(5u32.to_le_bytes());
    let length = code.len() as u64;
    file.extend(words(&[
        OFFSET as u64,
        CODE_BASE,
        CODE_BASE,
        length,
        length,
        0x1000,
    ]));
    file.resize(OFFSET, 0);
    file.extend(code);
    file.extend(tail);
    file
}

/// x86_64 code of `count` blocks: `je` to the next instruction, `count - 1`
/// times, and a `ret`.
fn branches_x86(count: usize) -> Vec<u8> {
    let mut code = [0x74, 0x00].repeat(count - 1);
    code.push(0xc3);
    code
}

/// The answer of a decompile or cfg request must come in this time. A
/// function over the limits is refused before the work; without the
/// limits these requests take from seconds to many minutes.
const REFUSAL_TIME: Duration = Duration::from_secs(10);

fn assert_too_large(what: &str, status: u16, body: &Value, started: Instant) {
    assert!(
        started.elapsed() < REFUSAL_TIME,
        "{what}: answered after {:?}",
        started.elapsed()
    );
    assert_eq!(status, 400, "{what}: {body}");
    assert_eq!(body["code"], "function_too_large", "{what}: {body}");
    // The message says the limits.
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|message| message.contains("2048 blocks")),
        "{what}: {body}"
    );
}

/// One request must not keep the server busy for long: it serves one
/// request at a time. A function with more code, instructions or blocks
/// than the server decompiles is refused with `function_too_large`, at
/// once, and the next request is answered.
#[test]
fn elf_function_over_the_limits_is_refused() {
    let server = UiServer::spawn(&[]);
    let arm64 = |word: u32, count: usize| word.to_le_bytes().repeat(count);
    let mut pushes = [0x50].repeat(20_000); // push rax
    pushes.push(0xc3);
    // movabs rax, 0: ten bytes each.
    let wide = [0x48, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0].repeat(13_200);
    for (what, machine, code) in [
        ("blocks, x86_64", EM_X86_64, branches_x86(8192)),
        // cbz x0, the next instruction
        ("blocks, arm64", EM_AARCH64, arm64(0xb400_0020, 8192)),
        ("instructions", EM_X86_64, pushes),
        ("bytes", EM_X86_64, wide),
        ("1 MiB of branches", EM_X86_64, branches_x86(1 << 19)),
        (
            "1 MiB of branches, arm64",
            EM_AARCH64,
            arm64(0xb400_0020, 1 << 18),
        ),
    ] {
        let (status, image) = server.upload("dense.elf", elf_with_code(machine, &code, &[]));
        assert_eq!(status, 200, "{what}: {image}");
        let image_id = image["imageId"].as_str().expect("image id");
        let target = json!({ "target": { "kind": "address", "value": "0x10000" } });
        for route in ["decompile", "cfg"] {
            let started = Instant::now();
            let (status, body) = server.post(&format!("/api/images/{image_id}/{route}"), &target);
            assert_too_large(&format!("{what}, {route}"), status, &body, started);
            let (status, session) = server.get("/api/session");
            assert_eq!(status, 200, "{what}, after {route}: {session}");
        }
    }

    // A function inside the limits is still answered.
    let (status, image) = server.upload(
        "inside.elf",
        elf_with_code(EM_X86_64, &branches_x86(2000), &[]),
    );
    assert_eq!(status, 200, "{image}");
    let image_id = image["imageId"].as_str().expect("image id");
    let target = json!({ "target": { "kind": "address", "value": "0x10000" } });
    let (status, cfg) = server.post(&format!("/api/images/{image_id}/cfg"), &target);
    assert_eq!(status, 200, "{cfg}");
    assert_eq!(cfg["blocks"].as_array().map(Vec::len), Some(2000), "{cfg}");
    let (status, pseudocode) = server.post(&format!("/api/images/{image_id}/decompile"), &target);
    assert_eq!(status, 200, "{pseudocode}");
}

/// The project routes refuse a function over the limits the same way.
#[test]
fn elf_project_function_over_the_limits_is_refused() {
    let code = branches_x86(8192);
    let scratch = Scratch::new("dense");
    let project = scratch.analyze(
        "dense",
        &elf_with_code(
            EM_X86_64,
            &code,
            &[("dense_function", CODE_BASE, code.len() as u64)],
        ),
    );
    let server = UiServer::spawn(&["--project".as_ref(), project.as_os_str()]);
    let id = encode_segment(&project.canonicalize().expect("project path"));
    for route in [
        "cfg/dense_function",
        "pseudocode/dense_function",
        "cfg/0x10000",
        "pseudocode/0x10000",
    ] {
        let started = Instant::now();
        let (status, body) = server.get(&format!("/api/projects/{id}/{route}"));
        assert_too_large(route, status, &body, started);
        let (status, session) = server.get("/api/session");
        assert_eq!(status, 200, "after {route}: {session}");
    }
}

/// A short function with a long stretch of the section after it and no
/// other function there. With a size for its symbol the function ends
/// there. With none, the stretch is more than the server decompiles, and
/// the function ends with its stored bound: a function that may be cut is
/// better than none.
#[test]
fn elf_project_function_before_a_gap_is_served() {
    // test edi, edi; je 0x10007; xor eax, eax; ret; mov eax, 1; ret
    let function = [
        0x85, 0xff, 0x74, 0x03, 0x31, 0xc0, 0xc3, 0xb8, 0x01, 0x00, 0x00, 0x00, 0xc3,
    ];
    let mut code = function.to_vec();
    code.resize(function.len() + (128 << 10), 0);
    for (tag, size) in [("sized", function.len() as u64), ("unsized", 0)] {
        let scratch = Scratch::new(&format!("gap-{tag}"));
        let project = scratch.analyze(
            "gap",
            &elf_with_code(EM_X86_64, &code, &[("only_function", CODE_BASE, size)]),
        );
        let server = UiServer::spawn(&["--project".as_ref(), project.as_os_str()]);
        let id = encode_segment(&project.canonicalize().expect("project path"));
        for selector in ["only_function", "0x10000"] {
            let (status, cfg) = server.get(&format!("/api/projects/{id}/cfg/{selector}"));
            assert_eq!(status, 200, "{tag} {selector}: {cfg}");
            let blocks: Vec<&str> = cfg["blocks"]
                .as_array()
                .expect("blocks")
                .iter()
                .map(|block| block["address"].as_str().expect("block address"))
                .collect();
            // Both returns, and nothing of the stretch after them.
            assert_eq!(
                blocks,
                ["0x10000", "0x10004", "0x10007"],
                "{tag} {selector}"
            );
            let (status, pseudocode) =
                server.get(&format!("/api/projects/{id}/pseudocode/{selector}"));
            assert_eq!(status, 200, "{tag} {selector}: {pseudocode}");
            let lines = pseudocode["lines"].as_array().expect("lines");
            assert!(lines.len() < 20, "{tag} {selector}: {} lines", lines.len());
            assert!(
                lines.iter().any(|line| line["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("eax = 0x1"))),
                "{tag} {selector}: {pseudocode}"
            );
        }
    }
}

/// A symbol whose value is not an address of the image (a file name, an
/// absolute or thread-local symbol) is not a name of a place: it is not
/// suggested, labels no row and is no listing target.
#[test]
fn elf_symbols_outside_the_image_are_not_names() {
    let server = UiServer::spawn(&[]);
    let code = [0x90, 0xc3]; // nop; ret
    let (status, image) = server.upload(
        "names.elf",
        elf_with_code(
            EM_X86_64,
            &code,
            &[("start_here", CODE_BASE, 2), ("prog.c", 0, 0)],
        ),
    );
    assert_eq!(status, 200, "{image}");
    let image_id = image["imageId"].as_str().expect("image id");
    let (status, symbols) = server.get(&format!("/api/images/{image_id}/symbols?q=prog"));
    assert_eq!(status, 200, "{symbols}");
    assert_eq!(symbols["symbols"], json!([]));
    let (status, symbols) = server.get(&format!("/api/images/{image_id}/symbols?q=start"));
    assert_eq!(status, 200, "{symbols}");
    assert_eq!(symbols["symbols"], json!(["start_here"]));
    let (status, listing) = server.listing(image_id, "symbol", "prog.c", json!({}));
    assert_eq!(status, 400, "{listing}");
    assert_eq!(listing["code"], "symbol_not_found", "{listing}");
}

/// A window of an ELF listing ends like a window of a Mach-O listing.
#[test]
fn elf_window_ends_like_a_mach_o_window() {
    let server = UiServer::spawn(&[]);

    // arm64: an instruction that the window cuts is not listed.
    let (status, image) = server.upload("libfake-arm64.so", shared_object_arm64());
    assert_eq!(status, 200, "{image}");
    let image_id = image["imageId"].as_str().expect("image id");
    let (status, cut) = server.listing(image_id, "section", ".text", json!({ "bytes": 6 }));
    assert_eq!(status, 200, "{cut}");
    assert_eq!(mnemonics(&cut), ["stp"]);
    assert_eq!(cut["decoded_bytes"], 4);
    assert_eq!(cut["end_address"], "0xec");
    assert_eq!(cut["window_end"], "0xee");
    assert_eq!(cut["stop_reason"], "ByteLimitReached");
    let (status, whole) = server.listing(image_id, "section", ".text", json!({ "bytes": 8 }));
    assert_eq!(status, 200, "{whole}");
    assert_eq!(mnemonics(&whole), ["stp", "bl"]);
    assert_eq!(whole["stop_reason"], "ByteLimitReached");

    // A window that reaches past the target is clipped, and says so.
    let (status, image) = server.upload("libfake.so.1", shared_object());
    assert_eq!(status, 200, "{image}");
    let image_id = image["imageId"].as_str().expect("image id");
    for (window, reason) in [
        (json!({ "to": "0x200" }), "WindowClipped"),
        (json!({ "bytes": 64 }), "WindowClipped"),
        (json!({ "to": "0xf8" }), "ByteLimitReached"),
        (json!({}), "TargetRangeEnd"),
    ] {
        let (status, listing) = server.listing(image_id, "section", ".text", window.clone());
        assert_eq!(status, 200, "{window}: {listing}");
        assert_eq!(listing["end_address"], "0xf8", "{window}");
        assert_eq!(listing["stop_reason"], reason, "{window}");
    }
}

/// A file that ends before its segment does: the bytes that are there
/// are listed.
#[test]
fn elf_cut_short_is_listed_to_its_end() {
    let server = UiServer::spawn(&[]);
    let code = [0x55, 0x48, 0x89, 0xe5, 0x5d, 0xc3]; // push; mov; pop; ret
    let mut bytes = elf_with_code(EM_X86_64, &code, &[]);
    // `p_filesz` and `p_memsz` of the one segment say 0x100 bytes.
    bytes[0x60..0x68].copy_from_slice(&0x100u64.to_le_bytes());
    bytes[0x68..0x70].copy_from_slice(&0x100u64.to_le_bytes());
    let (status, image) = server.upload("cut.elf", bytes);
    assert_eq!(status, 200, "{image}");
    let image_id = image["imageId"].as_str().expect("image id");
    let (status, listing) = server.listing(image_id, "section", "load@0x10000", json!({}));
    assert_eq!(status, 200, "{listing}");
    assert_eq!(mnemonics(&listing), ["push", "mov", "pop", "ret"]);
    assert_eq!(listing["stop_reason"], "InputExhausted");
    let (status, hex) = server.get(&format!(
        "/api/images/{image_id}/hex?address=0x10000&length=64"
    ));
    assert_eq!(status, 200, "{hex}");
    assert_eq!(base64_decode(hex["data"].as_str().expect("data")), code);
}

/// The strings of the bound ELF project have their text, read from the
/// image the server holds: the file can be gone once the server has it.
#[test]
fn elf_project_strings_have_text() {
    let bytes = shared_object();
    let scratch = Scratch::new("strings");
    let project = scratch.analyze("fake-shared", &bytes);
    let server = UiServer::spawn(&["--project".as_ref(), project.as_os_str()]);
    let id = encode_segment(&project.canonicalize().expect("project path"));
    std::fs::remove_file(scratch.0.join("fake-shared")).expect("remove the file");

    let (status, strings) = server.get(&format!("/api/projects/{id}/strings?limit=1000"));
    assert_eq!(status, 200, "{strings}");
    let entries = strings["strings"].as_array().expect("strings");
    assert!(entries.len() > 2, "{strings}");
    assert_eq!(strings["total"], entries.len(), "{strings}");
    for entry in entries {
        // The fixture maps each address to the same file offset.
        let address = usize::from_str_radix(
            entry["address"]
                .as_str()
                .and_then(|a| a.strip_prefix("0x"))
                .expect("address"),
            16,
        )
        .expect("hex address");
        let length = entry["length"].as_u64().expect("length") as usize;
        let text = std::str::from_utf8(&bytes[address..address + length]).expect("utf8");
        assert_eq!(entry["text"], text, "{entry}");
        assert!(entry["section"].is_string(), "{entry}");
    }
    assert!(
        entries
            .iter()
            .any(|entry| entry["text"] == "hello from damsel elf" && entry["section"] == ".rodata"),
        "{strings}"
    );
}

/// x86_64 code of three functions and a call outside all of them:
/// `walk` (0x10000..0x10012) calls itself, calls `leaf` twice and calls
/// through `rax`; `leaf` (0x10012) returns; `main` (0x10013..0x1001e)
/// calls `walk` and `leaf`; the code at 0x1001e, which no symbol covers,
/// calls `leaf`.
fn call_graph_elf() -> Vec<u8> {
    let code = [
        0xe8, 0xfb, 0xff, 0xff, 0xff, // 0x10000: call 0x10000
        0xe8, 0x08, 0x00, 0x00, 0x00, // 0x10005: call 0x10012
        0xe8, 0x03, 0x00, 0x00, 0x00, // 0x1000a: call 0x10012
        0xff, 0xd0, // 0x1000f: call rax
        0xc3, // 0x10011: ret
        0xc3, // 0x10012: ret
        0xe8, 0xe8, 0xff, 0xff, 0xff, // 0x10013: call 0x10000
        0xe8, 0xf5, 0xff, 0xff, 0xff, // 0x10018: call 0x10012
        0xc3, // 0x1001d: ret
        0xe8, 0xef, 0xff, 0xff, 0xff, // 0x1001e: call 0x10012
        0xc3, // 0x10023: ret
    ];
    elf_with_code(
        EM_X86_64,
        &code,
        &[
            ("walk", 0x10000, 0x12),
            ("leaf", 0x10012, 1),
            ("main", 0x10013, 0xb),
        ],
    )
}

/// Every page of the callgraph route for `query`, from the first page
/// on, following `next` until it is null.
fn callgraph_pages(server: &UiServer, id: &str, query: &str) -> Vec<Value> {
    let mut pages: Vec<Value> = Vec::new();
    let mut route = format!("/api/projects/{id}/callgraph?{query}");
    loop {
        let (status, page) = server.get(&route);
        assert_eq!(status, 200, "{route}: {page}");
        let next = page["next"].clone();
        pages.push(page);
        match next.as_str() {
            Some(after) => route = format!("/api/projects/{id}/callgraph?{query}&after={after}"),
            None => {
                assert!(next.is_null(), "`next` is an address or null: {next}");
                return pages;
            }
        }
        assert!(pages.len() < 10_000, "the pages do not end");
    }
}

/// The edges of `pages`, checked as one walk: every page names the same
/// function and says the same `total` and `unresolved`, counts its edges,
/// ends with its `next`, and the addresses only go up, so the walk visits
/// each of the `total` edges once.
fn walked_edges(pages: &[Value]) -> Vec<Value> {
    let first = &pages[0];
    let total = first["total"]
        .as_u64()
        .unwrap_or_else(|| panic!("`total` is a count: {first}"));
    let mut edges: Vec<Value> = Vec::new();
    for page in pages {
        for member in ["function", "dir", "total", "unresolved"] {
            assert_eq!(page[member], first[member], "{member}: {page}");
        }
        let page_edges = page["edges"].as_array().expect("edges");
        assert_eq!(page["count"], page_edges.len(), "{page}");
        if !page["next"].is_null() {
            assert_eq!(
                page["next"],
                page_edges.last().expect("a full page")["address"]
            );
        }
        edges.extend(page_edges.iter().cloned());
    }
    let addresses: Vec<u64> = edges
        .iter()
        .map(|edge| {
            let text = edge["address"].as_str().expect("an address");
            u64::from_str_radix(text.strip_prefix("0x").expect("0x"), 16).expect("hex")
        })
        .collect();
    assert!(
        addresses.windows(2).all(|pair| pair[0] < pair[1]),
        "addresses go up: {addresses:x?}"
    );
    assert_eq!(edges.len() as u64, total, "the walk visits every edge");
    edges
}

/// The callgraph route on a project analysed from an ELF: the callees and
/// callers of each function, with names, call counts and call sites; a
/// function that calls itself once; the indirect call and the call from
/// outside every function counted as `unresolved`; pages of one edge; and
/// the errors.
#[test]
fn elf_project_callgraph_callers_and_callees() {
    let scratch = Scratch::new("callgraph");
    let project = scratch.analyze("calls.so", &call_graph_elf());
    let server = UiServer::spawn(&[]);
    let id = encode_segment(&project.canonicalize().expect("project path"));
    let get = |query: &str| server.get(&format!("/api/projects/{id}/callgraph?{query}"));

    let walk = json!({ "address": "0x10000", "name": "walk" });
    let leaf = json!({ "address": "0x10012", "name": "leaf" });
    let main = json!({ "address": "0x10013", "name": "main" });
    let (status, callees) = get("fn=walk&dir=callees");
    assert_eq!(status, 200, "{callees}");
    assert_eq!(
        callees,
        json!({
            "function": walk,
            "dir": "callees",
            "edges": [
                { "address": "0x10000", "name": "walk", "calls": 1, "sites": ["0x10000"] },
                { "address": "0x10012", "name": "leaf", "calls": 2, "sites": ["0x10005", "0x1000a"] },
            ],
            "count": 2,
            "total": 2,
            "next": null,
            "unresolved": 1,
        })
    );
    // The function is named by its address the same way.
    assert_eq!(get("fn=0x10000&dir=callees"), (200, callees.clone()));

    let (status, callers) = get("fn=leaf&dir=callers");
    assert_eq!(status, 200, "{callers}");
    assert_eq!(
        callers,
        json!({
            "function": leaf,
            "dir": "callers",
            "edges": [
                { "address": "0x10000", "name": "walk", "calls": 2, "sites": ["0x10005", "0x1000a"] },
                { "address": "0x10013", "name": "main", "calls": 1, "sites": ["0x10018"] },
            ],
            "count": 2,
            "total": 2,
            "next": null,
            "unresolved": 1,
        })
    );
    let (status, callers) = get("fn=walk&dir=callers");
    assert_eq!(status, 200, "{callers}");
    assert_eq!(
        callers["edges"],
        json!([
            { "address": "0x10000", "name": "walk", "calls": 1, "sites": ["0x10000"] },
            { "address": "0x10013", "name": "main", "calls": 1, "sites": ["0x10013"] },
        ]),
        "{callers}"
    );
    assert_eq!(callers["unresolved"], 0, "{callers}");
    let (status, none) = get("fn=leaf&dir=callees");
    assert_eq!(status, 200, "{none}");
    assert_eq!(
        none,
        json!({
            "function": leaf, "dir": "callees", "edges": [], "count": 0,
            "total": 0, "next": null, "unresolved": 0,
        })
    );
    let (status, none) = get("fn=main&dir=callers");
    assert_eq!(status, 200, "{none}");
    assert_eq!(none["function"], main, "{none}");
    assert_eq!(none["total"], 0, "{none}");

    // Pages of one edge visit each edge once.
    let (_, first) = get("fn=walk&dir=callees&limit=1");
    assert_eq!(first["count"], 1, "{first}");
    assert_eq!(first["total"], 2, "{first}");
    assert_eq!(first["next"], "0x10000", "{first}");
    let pages = callgraph_pages(&server, &id, "fn=walk&dir=callees&limit=1");
    assert_eq!(pages.len(), 2);
    assert_eq!(
        walked_edges(&pages),
        callees["edges"].as_array().unwrap().clone()
    );

    // An address inside a function is not a function start, and an
    // unknown name is not a function.
    for query in [
        "fn=0x10005&dir=callers",
        "fn=0x10005&dir=callees",
        "fn=nosuch&dir=callers",
    ] {
        let (status, body) = get(query);
        assert_eq!(status, 404, "{query}: {body}");
        assert_eq!(body["code"], "function_not_found", "{query}: {body}");
    }
    for query in [
        "dir=callers",
        "fn=&dir=callers",
        "fn=walk",
        "fn=walk&dir=sideways",
        "fn=0xzz&dir=callers",
        "fn=walk&dir=callers&after=zz",
        "fn=walk&dir=callers&limit=many",
    ] {
        let (status, body) = get(query);
        assert_eq!(status, 400, "{query}: {body}");
        assert_eq!(body["code"], "invalid_args", "{query}: {body}");
    }
}

/// The callgraph answers of the ELF project do not depend on the
/// navigation index: with the index `analyze` built, with none (the
/// route does not create one), and with the one `damsel index` builds.
/// In every state each callee edge is a caller edge seen from the other
/// end, with the same calls and sites.
#[test]
fn elf_project_callgraph_same_in_every_index_state() {
    let scratch = Scratch::new("callgraph-states");
    let project = scratch.analyze("calls.so", &call_graph_elf());
    let server = UiServer::spawn(&[]);
    let id = encode_segment(&project.canonicalize().expect("project path"));
    let answers = || {
        let mut answers = Vec::new();
        let mut graph = std::collections::BTreeMap::new();
        for function in ["0x10000", "0x10012", "0x10013"] {
            for dir in ["callers", "callees"] {
                let pages =
                    callgraph_pages(&server, &id, &format!("fn={function}&dir={dir}&limit=1"));
                graph.insert((function.to_string(), dir), walked_edges(&pages));
                answers.extend(pages);
                answers.push(
                    server
                        .get(&format!(
                            "/api/projects/{id}/callgraph?fn={function}&dir={dir}"
                        ))
                        .1,
                );
            }
        }
        for ((function, dir), edges) in &graph {
            let other = if *dir == "callers" {
                "callees"
            } else {
                "callers"
            };
            for edge in edges {
                let address = edge["address"].as_str().unwrap().to_string();
                let back = graph[&(address.clone(), other)]
                    .iter()
                    .find(|back| back["address"] == function.as_str())
                    .unwrap_or_else(|| {
                        panic!("{function} {dir} {address}, not seen from {address}")
                    });
                assert_eq!(back["calls"], edge["calls"], "{function} {dir} {address}");
                assert_eq!(back["sites"], edge["sites"], "{function} {dir} {address}");
            }
        }
        answers
    };
    let index = project.join("nav.db");
    assert!(index.is_file(), "analyze builds the index");
    let indexed = answers();
    for name in ["nav.db", "nav.db-wal", "nav.db-shm", "nav.db-journal"] {
        let _ = std::fs::remove_file(project.join(name));
    }
    assert_eq!(answers(), indexed, "no index");
    assert!(index.is_file(), "the callgraph route builds the index");
    for name in ["nav.db", "nav.db-wal", "nav.db-shm", "nav.db-journal"] {
        let _ = std::fs::remove_file(project.join(name));
    }
    let status = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .arg("index")
        .arg(scratch.0.join("calls.so"))
        .stdout(Stdio::null())
        .status()
        .expect("run index");
    assert!(status.success());
    assert!(index.is_file(), "`damsel index` builds the index");
    assert_eq!(answers(), indexed, "rebuilt index");
}

/// The pseudocode, cfg and resolve routes look one function up. Their
/// bodies are the same with a current index, with a patched index (a
/// rename committed while the index was there), with an index of an older
/// project state, with no index and with a rebuilt one; each is compared
/// with the bodies read from the facts alone in the same project state.
#[test]
fn elf_project_function_routes_same_in_every_index_state() {
    let scratch = Scratch::new("lookup-states");
    let project = scratch.analyze("calls.so", &call_graph_elf());
    let server = UiServer::spawn(&[]);
    let id = encode_segment(&project.canonicalize().expect("project path"));
    let answers = || {
        let mut answers = Vec::new();
        for selector in [
            "walk",
            "leaf",
            "main",
            "Leaf_Renamed",
            "Walk_Renamed",
            "0x10012",
            "0x10013",
            "0x10024",
            "nothing",
        ] {
            for route in ["pseudocode", "cfg"] {
                answers.push(server.get(&format!("/api/projects/{id}/{route}/{selector}")));
            }
        }
        for query in [
            "expr=walk",
            "expr=leaf",
            "expr=Leaf_Renamed",
            "expr=Walk_Renamed",
            "expr=Walk_Renamed%2B1",
            "expr=Leaf_Renamed%2B1",
            "expr=main%2B2",
            "expr=nothing",
            "expr=no_function_has_this_name",
            "expr=nothing%2B8",
            "expr=walk%2B8",
            "expr=leaf%2B1",
            "expr=0x10000%2B3",
            "address=0x10000",
            "address=0x10011",
            "address=0x10012",
            "address=0x10013",
            "address=0x10022",
            "address=0x10",
            "address=0x20000",
        ] {
            answers.push(server.get(&format!("/api/projects/{id}/resolve?{query}")));
        }
        answers
    };
    let remove_index = || {
        for name in ["nav.db", "nav.db-wal", "nav.db-shm", "nav.db-journal"] {
            let _ = std::fs::remove_file(project.join(name));
        }
    };
    // The files of the index, copied to `aside` and back.
    let aside = scratch.0.join("index-aside");
    let save_index = |label: &str| {
        let dir = aside.join(label);
        std::fs::create_dir_all(&dir).expect("aside dir");
        for name in ["nav.db", "nav.db-wal", "nav.db-shm"] {
            let from = project.join(name);
            if from.is_file() {
                std::fs::copy(&from, dir.join(name)).expect("copy index aside");
            }
        }
    };
    let restore_index = |label: &str| {
        remove_index();
        let dir = aside.join(label);
        for name in ["nav.db", "nav.db-wal", "nav.db-shm"] {
            let from = dir.join(name);
            if from.is_file() {
                std::fs::copy(&from, project.join(name)).expect("put index back");
            }
        }
    };
    // Whether the project has a fresh index, asked of the same store the
    // routes read.
    let is_indexed = || {
        let meta = damsel_project::AnalysisProjectMeta {
            project_id: damsel_project::ProjectId::new("test"),
            name: String::new(),
            analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
        };
        let store = damsel_project::open_store(
            &project.join("project.db"),
            damsel_project::Create::Existing,
            &meta,
        )
        .expect("open store");
        damsel_project::nav::open_fresh(&store)
            .expect("probe the index")
            .is_ok()
    };
    let index = project.join("nav.db");
    let assert_answers = |expected: &[(u16, Value)], what: &str| {
        let got = answers();
        assert_eq!(got.len(), expected.len());
        for (got, expected) in got.iter().zip(expected) {
            assert_eq!(got, expected, "{what}");
        }
    };
    let rename = |function: &str, value: &str| {
        let (status, body) = server.post(
            &format!("/api/projects/{id}/annotations"),
            &json!({ "function": function, "kind": "rename", "value": value }),
        );
        assert_eq!(status, 200, "{body}");
    };

    // The index of the analysed project: fresh. Its bodies are those of
    // the facts alone.
    assert!(index.is_file(), "analyze builds the index");
    assert!(is_indexed(), "the index matches the project");
    let indexed = answers();
    assert!(indexed.iter().any(|(status, _)| *status == 200));
    assert!(indexed.iter().any(|(status, _)| *status == 404));
    save_index("analyzed");
    remove_index();
    assert!(!is_indexed());
    assert_answers(&indexed, "no index");
    assert!(is_indexed(), "the routes build the missing index");
    remove_index();
    restore_index("analyzed");
    assert!(is_indexed(), "the index put back is fresh");
    assert_answers(&indexed, "index put back");

    // A rename while the index is there patches it: a current index of a
    // new project state.
    rename("leaf", "Leaf_Renamed");
    assert!(
        is_indexed(),
        "a rename patches the index and keeps it fresh"
    );
    let patched = answers();
    assert_ne!(patched, indexed, "the rename shows");
    assert!(
        patched.iter().filter(|(status, _)| *status == 200).count()
            > indexed.iter().filter(|(status, _)| *status == 200).count(),
        "the new name resolves"
    );
    save_index("patched");
    remove_index();
    assert!(!is_indexed());
    assert_answers(&patched, "index built for the patched state");
    assert!(is_indexed());
    remove_index();
    restore_index("patched");
    assert!(is_indexed());
    assert_answers(&patched, "patched index");

    // A rename with no index there leaves the index put back behind: an
    // index of an older project state, which the routes build again.
    remove_index();
    rename("walk", "Walk_Renamed");
    assert!(
        index.is_file(),
        "a rename builds the index it looks the function up with"
    );
    let walked = answers();
    assert_ne!(walked, patched, "the second rename shows");
    restore_index("patched");
    assert!(index.is_file());
    assert!(!is_indexed(), "the index of the older state is stale");
    assert_answers(&walked, "stale index");
    assert!(is_indexed(), "the routes rebuild the stale index");
    remove_index();
    restore_index("patched");

    // `damsel index` makes the index current again.
    let status = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .arg("index")
        .arg(scratch.0.join("calls.so"))
        .stdout(Stdio::null())
        .status()
        .expect("run index");
    assert!(status.success());
    assert!(index.is_file(), "`damsel index` builds the index");
    assert!(is_indexed(), "the rebuilt index is fresh");
    assert_answers(&walked, "rebuilt index");
    // And with no index again.
    remove_index();
    assert!(!is_indexed());
    assert_answers(&walked, "no index after the renames");
    assert!(is_indexed(), "the routes build the missing index");
}

/// Names for the fuzzy symbol search: an exact match of `mlc`, a prefix
/// match, a run after a word boundary in a name with a two-byte
/// character, the scattered matches `malloc` and `memlocate_cache`, and
/// a name that has no `m`.
const FUZZY_NAMES: [&str; 6] = [
    "memlocate_cache",
    "calloc",
    "malloc",
    "café_mlc",
    "mlc_init",
    "mlc",
];

/// An x86_64 ELF with one `ret` per name, each a function.
fn fuzzy_elf(names: &[&str]) -> Vec<u8> {
    let code = vec![0xc3; names.len()];
    let symbols: Vec<(&str, u64, u64)> = names
        .iter()
        .enumerate()
        .map(|(index, name)| (*name, CODE_BASE + index as u64, 1))
        .collect();
    elf_with_code(EM_X86_64, &code, &symbols)
}

/// The status of a GET, whatever the body is.
fn status_of(server: &UiServer, path: &str) -> u16 {
    server
        .client()
        .get(format!("{}{path}", server.base_url))
        .send()
        .expect("get request")
        .status()
        .as_u16()
}

/// The names, scores and ranges of a fuzzy answer, checked for shape:
/// scores never go up, and on equal scores the shorter name comes first.
fn fuzzy_rows(answer: &Value, member: &str) -> Vec<(String, i64, Value)> {
    let rows: Vec<(String, i64, Value)> = answer[member]
        .as_array()
        .unwrap_or_else(|| panic!("`{member}` is a list: {answer}"))
        .iter()
        .map(|row| {
            (
                row["name"].as_str().expect("name").to_string(),
                row["score"].as_i64().expect("an integer score"),
                row["ranges"].clone(),
            )
        })
        .collect();
    for pair in rows.windows(2) {
        let (left, right) = (&pair[0], &pair[1]);
        assert!(
            left.1 > right.1
                || (left.1 == right.1 && left.0.chars().count() <= right.0.chars().count()),
            "{} ({}) before {} ({})",
            left.0,
            left.1,
            right.0,
            right.1
        );
    }
    assert_eq!(answer["count"], rows.len(), "{answer}");
    // Every name was read: the cap on names read is far above these.
    assert_eq!(answer["truncated"], false, "{answer}");
    rows
}

/// The status and the body of a GET, as the bytes the server sent.
fn get_text(server: &UiServer, path: &str) -> (u16, String) {
    let response = server
        .client()
        .get(format!("{}{path}", server.base_url))
        .send()
        .expect("get request");
    (
        response.status().as_u16(),
        response.text().expect("a text body"),
    )
}

/// `symbols?mode=fuzzy` ranks names by a subsequence score: the exact
/// name first, then the prefix, then a contiguous run after a boundary,
/// then scattered matches with the shorter name first. The ranges are
/// character (not byte) indices of the matched characters.
#[test]
fn elf_symbols_fuzzy_rank_and_ranges() {
    let server = UiServer::spawn(&[]);
    let (status, image) = server.upload("fuzzy.so", fuzzy_elf(&FUZZY_NAMES));
    assert_eq!(status, 200, "{image}");
    let image_id = image["imageId"].as_str().expect("image id");

    let (status, answer) = server.get(&format!("/api/images/{image_id}/symbols?q=mlc&mode=fuzzy"));
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["mode"], "fuzzy", "{answer}");
    let rows = fuzzy_rows(&answer, "symbols");
    let names: Vec<&str> = rows.iter().map(|row| row.0.as_str()).collect();
    assert_eq!(
        names,
        ["mlc", "mlc_init", "café_mlc", "malloc", "memlocate_cache"],
        "{answer}"
    );
    assert_eq!(answer["total"], 5, "{answer}");
    let ranges: Vec<&Value> = rows.iter().map(|row| &row.2).collect();
    assert_eq!(
        ranges,
        [
            &json!([[0, 3]]),
            &json!([[0, 3]]),
            // `é` is one character and two bytes: the run starts at
            // character 5, byte 6.
            &json!([[5, 8]]),
            &json!([[0, 1], [2, 3], [5, 6]]),
            &json!([[0, 1], [3, 4], [5, 6]]),
        ],
        "{answer}"
    );
    // An exact match outranks a prefix match, which outranks the rest.
    assert!(rows[0].1 > rows[1].1 && rows[1].1 > rows[2].1, "{answer}");

    // A percent-encoded upper-case `É` matches the `é` of the name.
    let (status, answer) = server.get(&format!(
        "/api/images/{image_id}/symbols?q=%C3%89M&mode=fuzzy"
    ));
    assert_eq!(status, 200, "{answer}");
    let rows = fuzzy_rows(&answer, "symbols");
    assert_eq!(rows.len(), 1, "{answer}");
    assert_eq!(rows[0].0, "café_mlc");
    assert_eq!(rows[0].2, json!([[3, 4], [5, 6]]));

    // The default mode answers as before: names that contain the query,
    // prefix matches first, then by lower-case name.
    let (status, answer) = server.get(&format!("/api/images/{image_id}/symbols?q=mlc"));
    assert_eq!(status, 200, "{answer}");
    assert_eq!(
        answer,
        json!({ "symbols": ["mlc", "mlc_init", "café_mlc"] })
    );
    let (status, explicit) = server.get(&format!(
        "/api/images/{image_id}/symbols?q=mlc&mode=substring"
    ));
    assert_eq!(status, 200, "{explicit}");
    assert_eq!(explicit, answer);
}

/// `limit` is 50 by default and at most 500 in fuzzy mode; an empty
/// query has no results; a query over 128 characters, one that is not
/// UTF-8, an unknown mode and a bad `limit` are refused with 400, never
/// a 500.
#[test]
fn elf_symbols_fuzzy_limits_and_hostile_queries() {
    let server = UiServer::spawn(&[]);
    let names: Vec<String> = (0..600)
        .map(|index| format!("sym_mlc_{index:04}"))
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let (status, image) = server.upload("many.so", fuzzy_elf(&names));
    assert_eq!(status, 200, "{image}");
    let image_id = image["imageId"].as_str().expect("image id");
    let route = |query: &str| format!("/api/images/{image_id}/symbols?{query}");

    for (query, count) in [
        ("q=mlc&mode=fuzzy", 50),
        ("q=mlc&mode=fuzzy&limit=7", 7),
        ("q=mlc&mode=fuzzy&limit=0", 1),
        ("q=mlc&mode=fuzzy&limit=500", 500),
        ("q=mlc&mode=fuzzy&limit=100000", 500),
    ] {
        let (status, answer) = server.get(&route(query));
        assert_eq!(status, 200, "{query}: {answer}");
        assert_eq!(fuzzy_rows(&answer, "symbols").len(), count, "{query}");
        assert_eq!(answer["total"], 600, "{query}");
    }
    // Equal scores: shorter names first, then by name.
    let (_, answer) = server.get(&route("q=mlc&mode=fuzzy&limit=3"));
    let names: Vec<String> = fuzzy_rows(&answer, "symbols")
        .into_iter()
        .map(|row| row.0)
        .collect();
    assert_eq!(names, ["sym_mlc_0000", "sym_mlc_0001", "sym_mlc_0002"]);

    let longest = "a".repeat(128);
    for query in [
        "q=&mode=fuzzy".to_string(),
        "mode=fuzzy".to_string(),
        "q=%20%20&mode=fuzzy".to_string(),
        "q=%00&mode=fuzzy".to_string(),
        "q=%25&mode=fuzzy".to_string(),
        format!("q={longest}&mode=fuzzy"),
    ] {
        let (status, answer) = server.get(&route(&query));
        assert_eq!(status, 200, "{query}: {answer}");
        assert_eq!(answer["symbols"], json!([]), "{query}: {answer}");
    }
    let started = Instant::now();
    for query in [
        format!("q={longest}a&mode=fuzzy"),
        format!("q={}&mode=fuzzy", "m".repeat(20_000)),
        "q=mlc&mode=bogus".to_string(),
        // Bytes that are not UTF-8: a lone byte, a cut sequence, and one
        // in a parameter the route does not read.
        "q=%FF&mode=fuzzy".to_string(),
        "q=ml%C3&mode=fuzzy".to_string(),
        "q=mlc&mode=fuzzy&other=%FF".to_string(),
    ] {
        let (status, answer) = server.get(&route(&query));
        assert_eq!(status, 400, "{query}: {answer}");
        assert_eq!(answer["code"], "invalid_args", "{query}: {answer}");
    }
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(
        status_of(&server, &route("q=mlc&mode=fuzzy&limit=many")),
        400
    );
    // The default mode still reads such a query as U+FFFD, which no name
    // has.
    let (status, body) = get_text(&server, &route("q=%FF"));
    assert_eq!((status, body.as_str()), (200, r#"{"symbols":[]}"#));
}

/// The ranges count Unicode scalar values: not bytes and not UTF-16 code
/// units. `𝔵` (U+1D535) is one scalar value, two UTF-16 units and four
/// bytes; `日` and `本` are one scalar value and three bytes each.
#[test]
fn elf_symbols_fuzzy_ranges_count_scalar_values() {
    let server = UiServer::spawn(&[]);
    let (status, image) = server.upload("wide.so", fuzzy_elf(&["日本_mlc", "𝔵_mlc", "𝔵m𝔵lc"]));
    assert_eq!(status, 200, "{image}");
    let image_id = image["imageId"].as_str().expect("image id");
    let (status, answer) = server.get(&format!("/api/images/{image_id}/symbols?q=mlc&mode=fuzzy"));
    assert_eq!(status, 200, "{answer}");
    let rows: Vec<(String, Value)> = fuzzy_rows(&answer, "symbols")
        .into_iter()
        .map(|row| (row.0, row.2))
        .collect();
    assert_eq!(
        rows,
        [
            // UTF-16 units would give [3, 6], bytes [5, 8].
            ("𝔵_mlc".to_string(), json!([[2, 5]])),
            ("日本_mlc".to_string(), json!([[3, 6]])),
            ("𝔵m𝔵lc".to_string(), json!([[1, 2], [3, 5]])),
        ],
        "{answer}"
    );
    // A query character outside the BMP matches, percent-encoded.
    let (status, answer) = server.get(&format!(
        "/api/images/{image_id}/symbols?q=%F0%9D%94%B5_&mode=fuzzy"
    ));
    assert_eq!(status, 200, "{answer}");
    let rows = fuzzy_rows(&answer, "symbols");
    assert_eq!(rows.len(), 1, "{answer}");
    assert_eq!(rows[0].0, "𝔵_mlc", "{answer}");
    assert_eq!(rows[0].2, json!([[0, 2]]), "{answer}");
}

/// Without `mode=fuzzy` both routes send the bytes they sent before the
/// mode existed: the same members in the same order, no `mode`, no
/// scores. `mode=substring` names the default.
#[test]
fn elf_default_search_bytes_unchanged_by_fuzzy_mode() {
    let scratch = Scratch::new("fuzzy-default");
    let bytes = fuzzy_elf(&FUZZY_NAMES);
    let project = scratch.analyze("fuzzy.so", &bytes);
    let server = UiServer::spawn(&[]);
    let (status, image) = server.upload("fuzzy.so", bytes);
    assert_eq!(status, 200, "{image}");
    let image_id = image["imageId"].as_str().expect("image id");
    let id = encode_segment(&project.canonicalize().expect("project path"));

    let symbols = r#"{"symbols":["mlc","mlc_init","café_mlc"]}"#;
    let search = concat!(
        r#"{"count":3,"results":["#,
        r#"{"address":"0x10003","kind":"function","name":"café_mlc"},"#,
        r#"{"address":"0x10004","kind":"function","name":"mlc_init"},"#,
        r#"{"address":"0x10005","kind":"function","name":"mlc"}]}"#,
    );
    for (path, expected) in [
        (format!("/api/images/{image_id}/symbols?q=mlc"), symbols),
        (
            format!("/api/images/{image_id}/symbols?q=mlc&mode=substring"),
            symbols,
        ),
        (
            format!("/api/images/{image_id}/symbols?q=MLC&limit=2"),
            r#"{"symbols":["mlc","mlc_init"]}"#,
        ),
        (
            format!("/api/images/{image_id}/symbols?q="),
            r#"{"symbols":[]}"#,
        ),
        (format!("/api/projects/{id}/search?q=mlc"), search),
        (
            format!("/api/projects/{id}/search?q=mlc&mode=substring"),
            search,
        ),
        (
            format!("/api/projects/{id}/search?q=mlc&limit=many"),
            search,
        ),
        (
            format!("/api/projects/{id}/search?q=%FF"),
            r#"{"count":0,"results":[]}"#,
        ),
    ] {
        let (status, body) = get_text(&server, &path);
        assert_eq!((status, body.as_str()), (200, expected), "{path}");
    }
}

/// The project search route in fuzzy mode: the functions of an ELF
/// project ranked like the image route ranks them, with their addresses,
/// and the same answer with the index `analyze` built, with no index
/// (the route does not create one) and with the one `damsel index`
/// builds. The default mode answers as before.
#[test]
fn elf_project_fuzzy_search_same_in_every_index_state() {
    let scratch = Scratch::new("fuzzy-search");
    let project = scratch.analyze("fuzzy.so", &fuzzy_elf(&FUZZY_NAMES));
    let server = UiServer::spawn(&[]);
    let id = encode_segment(&project.canonicalize().expect("project path"));
    let answers = || {
        [
            "q=mlc&mode=fuzzy",
            "q=%C3%89M&mode=fuzzy",
            "q=lc&mode=fuzzy&limit=2",
            "q=mlc",
        ]
        .map(|query| {
            let (status, answer) = server.get(&format!("/api/projects/{id}/search?{query}"));
            assert_eq!(status, 200, "{query}: {answer}");
            answer
        })
    };
    let index = project.join("nav.db");
    assert!(index.is_file(), "analyze builds the index");
    let indexed = answers();

    let rows = fuzzy_rows(&indexed[0], "results");
    let functions: Vec<(&str, &str, &Value)> = indexed[0]["results"]
        .as_array()
        .expect("results")
        .iter()
        .filter(|row| row["kind"] == "function")
        .map(|row| {
            (
                row["name"].as_str().expect("name"),
                row["address"].as_str().expect("a function has an address"),
                &row["ranges"],
            )
        })
        .collect();
    assert_eq!(
        functions,
        [
            ("mlc", "0x10005", &json!([[0, 3]])),
            ("mlc_init", "0x10004", &json!([[0, 3]])),
            ("café_mlc", "0x10003", &json!([[5, 8]])),
            ("malloc", "0x10002", &json!([[0, 1], [2, 3], [5, 6]])),
            (
                "memlocate_cache",
                "0x10000",
                &json!([[0, 1], [3, 4], [5, 6]])
            ),
        ],
        "{}",
        indexed[0]
    );
    assert!(rows.iter().all(|row| row.0 != "calloc"));
    assert_eq!(indexed[0]["mode"], "fuzzy");
    assert_eq!(indexed[1]["results"][0]["name"], "café_mlc");
    assert_eq!(indexed[1]["results"][0]["ranges"], json!([[3, 4], [5, 6]]));
    assert_eq!(fuzzy_rows(&indexed[2], "results").len(), 2);
    // The default mode: function names that contain the query, as before.
    assert_eq!(
        indexed[3],
        json!({
            "results": [
                { "kind": "function", "name": "café_mlc", "address": "0x10003" },
                { "kind": "function", "name": "mlc_init", "address": "0x10004" },
                { "kind": "function", "name": "mlc", "address": "0x10005" },
            ],
            "count": 3,
        })
    );

    for name in ["nav.db", "nav.db-wal", "nav.db-shm", "nav.db-journal"] {
        let _ = std::fs::remove_file(project.join(name));
    }
    assert_eq!(answers(), indexed, "no index");
    assert!(index.is_file(), "the search route builds the index");
    for name in ["nav.db", "nav.db-wal", "nav.db-shm", "nav.db-journal"] {
        let _ = std::fs::remove_file(project.join(name));
    }
    let status = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .arg("index")
        .arg(scratch.0.join("fuzzy.so"))
        .stdout(Stdio::null())
        .status()
        .expect("run index");
    assert!(status.success());
    assert!(index.is_file(), "`damsel index` builds the index");
    assert_eq!(answers(), indexed, "rebuilt index");

    // Hostile queries are refused or empty in the project route too.
    for (query, expected) in [
        (format!("q={}&mode=fuzzy", "a".repeat(129)), 400),
        ("q=mlc&mode=bogus".to_string(), 400),
        ("q=mlc&mode=fuzzy&limit=many".to_string(), 400),
        ("q=%FF&mode=fuzzy".to_string(), 400),
        ("q=&mode=fuzzy".to_string(), 200),
        ("mode=fuzzy".to_string(), 200),
    ] {
        let path = format!("/api/projects/{id}/search?{query}");
        assert_eq!(status_of(&server, &path), expected, "{query}");
    }
    let (_, empty) = server.get(&format!("/api/projects/{id}/search?q=&mode=fuzzy"));
    assert_eq!(empty["results"], json!([]), "{empty}");
}

/// The bytes of a listing row, decoded from its `bytes` hex digits.
fn row_bytes(row: &Value) -> Vec<u8> {
    let text = row["bytes"]
        .as_str()
        .unwrap_or_else(|| panic!("row has no bytes: {row}"));
    assert!(
        text.len().is_multiple_of(2)
            && text.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')),
        "bytes are lowercase hex pairs: {row}"
    );
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex pair"))
        .collect()
}

/// Every listing row has `bytes`, its instruction's bytes as hex digits:
/// an x86_64 row has no instruction word (its `opcode` stays 0), so a
/// client needs them to show the row. The bytes are `size` long and are
/// the bytes the hex route reads there. An arm64 row's bytes are its
/// `opcode` word in memory order, for an ELF and for a Mach-O.
#[test]
fn listing_rows_carry_their_bytes() {
    let server = UiServer::spawn(&[]);
    let macho = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .join("fixtures/bin/arm64-symbolized"),
    )
    .expect("fixture");
    for (name, file, section, x86) in [
        ("libfake.so", shared_object(), ".text", true),
        ("libfake-arm64.so", shared_object_arm64(), ".text", false),
        ("arm64-symbolized", macho, "__TEXT:__text", false),
    ] {
        let (status, image) = server.upload(name, file);
        assert_eq!(status, 200, "{name}: {image}");
        let image_id = image["imageId"].as_str().expect("image id");
        let (status, listing) =
            server.listing(image_id, "section", section, json!({ "limit": 16 }));
        assert_eq!(status, 200, "{name}: {listing}");
        let rows = listing["instructions"].as_array().expect("rows");
        assert!(!rows.is_empty(), "{name}");

        let mut listed = Vec::new();
        for row in rows {
            let bytes = row_bytes(row);
            assert_eq!(
                Some(bytes.len() as u64),
                row["size"].as_u64(),
                "{name}: {row}"
            );
            if x86 {
                assert_eq!(row["opcode"], 0, "{name}: {row}");
            } else {
                let word = u32::from_le_bytes(bytes.as_slice().try_into().expect("4 bytes"));
                assert_eq!(
                    row["opcode"].as_u64(),
                    Some(u64::from(word)),
                    "{name}: {row}"
                );
            }
            listed.extend(bytes);
        }
        if x86 {
            // push rbp; mov rbp, rsp
            assert_eq!(rows[0]["bytes"], "55", "{name}");
            assert_eq!(rows[1]["bytes"], "4889e5", "{name}");
        }

        let start = listing["start_address"].as_str().expect("start");
        let (status, hex) = server.get(&format!(
            "/api/images/{image_id}/hex?address={start}&length={}",
            listed.len()
        ));
        assert_eq!(status, 200, "{name}: {hex}");
        assert_eq!(
            base64_decode(hex["data"].as_str().expect("data")),
            listed,
            "{name}: the rows' bytes are the file's bytes"
        );
    }
}
