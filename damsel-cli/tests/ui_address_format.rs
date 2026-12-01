//! The routes for the GUI clients send 64-bit values as exact strings. A
//! JSON number above 2^53 is rounded by a client that reads numbers as
//! doubles, so an address there would change on the way.

use reqwest::blocking::{Client, multipart};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Where the code of the synthetic image is mapped: above 2^53.
const TEXT_ADDRESS: u64 = 0xffff_fff0_0700_4100;
const MAX_EXACT_DOUBLE: u64 = 1 << 53;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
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
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ui server");
        let stdout = child.stdout.take().expect("stdout pipe");
        let mut line = String::new();
        BufReader::new(stdout)
            .read_line(&mut line)
            .expect("read ui server line");
        let printed = line.split_whitespace().last().expect("ui server url");
        let (base_url, token) = printed.split_once("/#token=").expect("token in ui url");
        let server = Self {
            child,
            base_url: base_url.to_string(),
            token: token.to_string(),
        };
        let client = server.client();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !client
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
            .timeout(Duration::from_secs(10))
            .default_headers(headers)
            .build()
            .expect("http client")
    }

    fn upload(&self, name: &str, bytes: Vec<u8>) -> Value {
        let form = multipart::Form::new().part(
            "file",
            multipart::Part::bytes(bytes).file_name(name.to_string()),
        );
        let response = self
            .client()
            .post(format!("{}/api/images", self.base_url))
            .multipart(form)
            .send()
            .expect("upload image");
        assert!(
            response.status().is_success(),
            "upload failed: {response:?}"
        );
        response.json().expect("upload json")
    }

    fn disasm(&self, image_id: &str, request: Value) -> Value {
        let response = self
            .client()
            .post(format!("{}/api/images/{image_id}/disasm", self.base_url))
            .json(&request)
            .send()
            .expect("disasm request");
        assert!(
            response.status().is_success(),
            "disasm failed: {response:?}"
        );
        response.json().expect("disasm json")
    }
}

/// A minimal arm64 Mach-O executable: one `__TEXT` segment with a `__text`
/// section of four instructions at `TEXT_ADDRESS`.
///
/// ```text
/// bl   +8
/// ret
/// mov  w0, #0x2a
/// ret
/// ```
fn kernel_address_image() -> Vec<u8> {
    const CODE_OFFSET: u64 = 0x100;
    let code: [u32; 4] = [0x9400_0002, 0xd65f_03c0, 0x5280_0540, 0xd65f_03c0];
    let code_len = (code.len() * 4) as u64;
    let segment_address = TEXT_ADDRESS - CODE_OFFSET;

    fn name16(name: &str) -> [u8; 16] {
        let mut field = [0u8; 16];
        field[..name.len()].copy_from_slice(name.as_bytes());
        field
    }

    let mut bytes = Vec::new();
    // mach_header_64
    for word in [0xfeed_facf_u32, 0x0100_000c, 0, 2, 1, 72 + 80, 0, 0] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    // segment_command_64
    bytes.extend_from_slice(&0x19_u32.to_le_bytes());
    bytes.extend_from_slice(&(72_u32 + 80).to_le_bytes());
    bytes.extend_from_slice(&name16("__TEXT"));
    for quad in [segment_address, 0x4000, 0, CODE_OFFSET + code_len] {
        bytes.extend_from_slice(&quad.to_le_bytes());
    }
    for word in [5_u32, 5, 1, 0] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    // section_64
    bytes.extend_from_slice(&name16("__text"));
    bytes.extend_from_slice(&name16("__TEXT"));
    bytes.extend_from_slice(&TEXT_ADDRESS.to_le_bytes());
    bytes.extend_from_slice(&code_len.to_le_bytes());
    for word in [CODE_OFFSET as u32, 2, 0, 0, 0x8000_0400, 0, 0, 0] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    bytes.resize(CODE_OFFSET as usize, 0);
    for word in code {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    bytes
}

/// Every JSON number in `value` that a double cannot hold exactly, with the
/// path to it.
fn inexact_numbers(value: &Value, path: &str, found: &mut Vec<String>) {
    match value {
        Value::Number(number) => {
            let exact = match (number.as_u64(), number.as_i64()) {
                (Some(unsigned), _) => unsigned <= MAX_EXACT_DOUBLE,
                (None, Some(signed)) => signed.unsigned_abs() <= MAX_EXACT_DOUBLE,
                (None, None) => true,
            };
            if !exact {
                found.push(format!("{path} = {number}"));
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                inexact_numbers(item, &format!("{path}[{index}]"), found);
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                inexact_numbers(item, &format!("{path}.{key}"), found);
            }
        }
        _ => {}
    }
}

/// Keys whose value is 64 bits wide on the wire, besides `*_address` and
/// `*_base`.
const WIDE_KEYS: [&str; 7] = [
    "address",
    "target",
    "value",
    "base",
    "window_end",
    "addend",
    "displacement",
];

/// Every number in `value` under a key that holds a 64-bit value, with its
/// path.
fn numeric_addresses(value: &Value, path: &str, found: &mut Vec<String>) {
    match value {
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                numeric_addresses(item, &format!("{path}[{index}]"), found);
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                let names_address = WIDE_KEYS.contains(&key.as_str())
                    || key.ends_with("_address")
                    || key.ends_with("_base");
                if names_address && item.is_number() {
                    found.push(format!("{path}.{key} = {item}"));
                }
                numeric_addresses(item, &format!("{path}.{key}"), found);
            }
        }
        _ => {}
    }
}

fn everything() -> Value {
    json!({ "includeAnnotations": true, "includeValueFlow": true, "includeAnalysis": true })
}

#[test]
fn kernel_address_round_trips() {
    let server = UiServer::spawn();
    let upload = server.upload("kernel-address", kernel_address_image());
    let image_id = upload["imageId"].as_str().expect("image id");

    // The upload answer: section address and size are exact strings.
    let section = &upload["sections"][0];
    assert_eq!(section["name"], "__TEXT:__text");
    assert_eq!(section["address"], "0xfffffff007004100");
    assert_eq!(section["size"], "0x10");

    // Decode the section.
    let listing = server.disasm(
        image_id,
        json!({
            "target": { "kind": "section", "value": "__TEXT:__text" },
            "window": {},
            "options": everything(),
        }),
    );
    assert_eq!(listing["start_address"], "0xfffffff007004100");
    assert_eq!(listing["end_address"], "0xfffffff007004110");
    let rows = listing["instructions"].as_array().expect("rows");
    assert_eq!(rows.len(), 4);
    let addresses: Vec<&str> = rows
        .iter()
        .map(|row| row["address"].as_str().expect("address string"))
        .collect();
    assert_eq!(
        addresses,
        [
            "0xfffffff007004100",
            "0xfffffff007004104",
            "0xfffffff007004108",
            "0xfffffff00700410c",
        ],
        "neighbouring addresses stay distinct"
    );
    // The branch target of the first row, in its operand.
    assert_eq!(
        rows[0]["structured_operands"][0]["target"],
        "0xfffffff007004108"
    );
    // Values widened from 8 or 32 bits fit a double and stay numbers.
    assert_eq!(rows[0]["size"], 4);
    assert_eq!(rows[0]["opcode"], 0x9400_0002_u32);
    assert_eq!(listing["instruction_count"], 4);

    // No number of the answer is beyond what a double holds, and no field
    // that names an address is a number.
    let mut inexact = Vec::new();
    inexact_numbers(&upload, "upload", &mut inexact);
    inexact_numbers(&listing, "disasm", &mut inexact);
    assert!(inexact.is_empty(), "inexact numbers: {inexact:#?}");
    let mut numeric = Vec::new();
    numeric_addresses(&upload, "upload", &mut numeric);
    numeric_addresses(&listing, "disasm", &mut numeric);
    assert!(numeric.is_empty(), "numeric addresses: {numeric:#?}");

    // The address that came back opens the same place again.
    let again = server.disasm(
        image_id,
        json!({
            "target": { "kind": "address", "value": addresses[2] },
            "window": { "limit": 1 },
            "options": everything(),
        }),
    );
    assert_eq!(again["start_address"], addresses[2]);
    assert_eq!(again["instructions"][0]["address"], addresses[2]);
    assert_eq!(again["instructions"][0]["mnemonic"], "mov");

    // A window with an end: the end comes back as an exact string too.
    let bounded = server.disasm(
        image_id,
        json!({
            "target": { "kind": "address", "value": addresses[0] },
            "window": { "to": addresses[2] },
            "options": everything(),
        }),
    );
    assert_eq!(bounded["window_end"], addresses[2]);
    let mut numeric = Vec::new();
    numeric_addresses(&bounded, "bounded", &mut numeric);
    assert!(numeric.is_empty(), "numeric addresses: {numeric:#?}");
}

#[test]
fn no_gui_answer_holds_a_numeric_address() {
    let server = UiServer::spawn();
    for name in [
        "arm64-symbolized",
        "objc-sample",
        "import-rich",
        "semantic-switch",
    ] {
        let bytes = std::fs::read(repo_root().join("fixtures/bin").join(name)).expect("fixture");
        let upload = server.upload(name, bytes);
        let image_id = upload["imageId"].as_str().expect("image id");
        let listing = server.disasm(
            image_id,
            json!({
                "target": { "kind": "section", "value": upload["defaultSection"] },
                "window": { "limit": 400 },
                "options": everything(),
            }),
        );
        assert!(
            listing["analysis"].is_object(),
            "{name}: the analysis is part of the answer"
        );
        let mut numeric = Vec::new();
        numeric_addresses(&upload, "upload", &mut numeric);
        numeric_addresses(&listing, "disasm", &mut numeric);
        assert!(
            numeric.is_empty(),
            "{name}: numeric addresses: {numeric:#?}"
        );
        assert!(
            upload["entryPoint"].is_string() || upload["entryPoint"].is_null(),
            "{name}: entryPoint is {}",
            upload["entryPoint"]
        );
    }
}

#[test]
fn signed_values_are_decimal_strings() {
    let server = UiServer::spawn();
    let bytes = std::fs::read(repo_root().join("fixtures/bin/arm64-symbolized")).expect("fixture");
    let upload = server.upload("arm64-symbolized", bytes);
    let image_id = upload["imageId"].as_str().expect("image id");
    let listing = server.disasm(
        image_id,
        json!({
            "target": { "kind": "section", "value": upload["defaultSection"] },
            "window": {},
            "options": everything(),
        }),
    );
    // `stur w0, [fp, #-4]`: the displacement of the memory operand.
    let displacements: Vec<&Value> = listing["instructions"]
        .as_array()
        .expect("rows")
        .iter()
        .flat_map(|row| row["structured_operands"].as_array().expect("operands"))
        .filter_map(|operand| operand.get("displacement"))
        .collect();
    assert!(!displacements.is_empty());
    for displacement in &displacements {
        let text = displacement.as_str().expect("displacement is a string");
        text.parse::<i64>()
            .expect("a decimal 64-bit signed integer");
    }
    assert!(
        displacements
            .iter()
            .any(|value| value.as_str() == Some("-4")),
        "the negative displacement of stur is exact: {displacements:?}"
    );
}

#[test]
fn cli_json_stays_numeric() {
    let dir = std::env::temp_dir().join(format!("damsel-b13b-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("kernel-address");
    std::fs::write(&path, kernel_address_image()).expect("write image");
    let output = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .args(["disasm", "--section", "__TEXT:__text", "--format", "json"])
        .arg(&path)
        .output()
        .expect("run damsel-cli");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(output.status.success(), "{output:?}");
    let envelope: Value = serde_json::from_slice(&output.stdout).expect("json");
    let data = &envelope["data"];
    assert_eq!(data["start_address"].as_u64(), Some(TEXT_ADDRESS));
    assert_eq!(
        data["instructions"][0]["address"].as_u64(),
        Some(TEXT_ADDRESS)
    );
    assert_eq!(
        data["instructions"][0]["structured_operands"][0]["target"].as_u64(),
        Some(TEXT_ADDRESS + 8)
    );
}

#[test]
fn rows_carry_labels() {
    let server = UiServer::spawn();
    let bytes =
        std::fs::read(repo_root().join("fixtures/bin/arm64-symbolized")).expect("fixture");
    let upload = server.upload("arm64-symbolized", bytes);
    let image_id = upload["imageId"].as_str().expect("image id");

    for include_analysis in [false, true] {
        let listing = server.disasm(
            image_id,
            json!({
                "target": { "kind": "section", "value": "__TEXT:__text" },
                "window": { "limit": 400 },
                "options": { "includeAnalysis": include_analysis },
            }),
        );
        let rows = listing["instructions"].as_array().expect("rows");
        assert!(!rows.is_empty());
        let mut labelled = Vec::new();
        for row in rows {
            let labels = row["labels"].as_array().unwrap_or_else(|| {
                panic!(
                    "includeAnalysis={include_analysis}: row {} has no labels list",
                    row["address"]
                )
            });
            if !labels.is_empty() {
                labelled.push((row["address"].as_str().expect("address"), labels.clone()));
            }
        }
        assert_eq!(
            labelled,
            [
                ("0x100000460", vec![json!("_exported_sum")]),
                ("0x1000004a0", vec![json!("_helper")]),
                ("0x1000004b8", vec![json!("_main")]),
            ],
            "includeAnalysis={include_analysis}"
        );
    }
}

#[test]
fn cli_json_rows_carry_no_labels() {
    let fixture = repo_root().join("fixtures/bin/arm64-symbolized");
    let output = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
        .args(["disasm", "--symbol", "_main", "--format", "json"])
        .arg(&fixture)
        .output()
        .expect("run damsel-cli");
    assert!(output.status.success(), "{output:?}");
    let envelope: Value = serde_json::from_slice(&output.stdout).expect("json");
    let rows = envelope["data"]["instructions"].as_array().expect("rows");
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|row| row.get("labels").is_none()));
}
