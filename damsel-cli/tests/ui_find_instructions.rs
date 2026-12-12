//! `GET /api/images/{id}/find-instructions` (WEB-F38): the instructions of
//! the executable code of an image whose text matches a query, the text the
//! listing shows. Every test talks to a really started server over HTTP, on
//! real fixtures.

use reqwest::StatusCode;
use reqwest::blocking::{Client, multipart};
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::{Value, json};
use std::collections::BTreeMap;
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

    /// Upload a file; the answer is the image summary.
    fn upload(&self, name: &str, bytes: Vec<u8>) -> Value {
        let form = multipart::Form::new().part(
            "file",
            multipart::Part::bytes(bytes).file_name(name.to_string()),
        );
        let response = self
            .client()
            .post(self.url("/api/images"))
            .multipart(form)
            .send()
            .expect("upload");
        assert_eq!(response.status(), StatusCode::OK);
        response.json().expect("json body")
    }

    fn post(&self, path: &str, body: &Value) -> (StatusCode, Value) {
        let response = self
            .client()
            .post(self.url(path))
            .json(body)
            .send()
            .expect("post request");
        let status = response.status();
        let text = response.text().expect("body text");
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// `find-instructions` for `q` with more query parameters.
    fn find(&self, image: &str, q: &str, extra: &str) -> (StatusCode, Value) {
        let q: String = q
            .bytes()
            .map(|byte| match byte {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.' => {
                    (byte as char).to_string()
                }
                _ => format!("%{byte:02X}"),
            })
            .collect();
        self.get(&format!(
            "/api/images/{image}/find-instructions?q={q}{extra}"
        ))
    }

    fn find_ok(&self, image: &str, q: &str, extra: &str) -> Value {
        let (status, body) = self.find(image, q, extra);
        assert_eq!(status, StatusCode::OK, "{q}: {body}");
        body
    }

    /// The listing of a section through the disasm route: address to the
    /// `rendered` text of the row, the text the listing shows.
    fn listing(&self, image: &str, section: &str) -> BTreeMap<u64, String> {
        let (status, body) = self.post(
            &format!("/api/images/{image}/disasm"),
            &json!({
                "target": { "kind": "section", "value": section },
                "window": { "limit": 4096 },
            }),
        );
        assert_eq!(status, StatusCode::OK, "{body}");
        body["instructions"]
            .as_array()
            .expect("instructions")
            .iter()
            .map(|row| {
                (
                    number(row["address"].as_str().expect("address")),
                    row["rendered"].as_str().expect("rendered").to_string(),
                )
            })
            .collect()
    }
}

fn image_id(opened: &Value) -> String {
    opened["imageId"].as_str().expect("imageId").to_string()
}

fn addresses(answer: &Value) -> Vec<u64> {
    answer["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .map(|found| number(found["address"].as_str().expect("address")))
        .collect()
}

fn number(text: &str) -> u64 {
    u64::from_str_radix(text.trim_start_matches("0x"), 16).expect("an address")
}

/// The addresses of the rows of `listing` whose text `keep` accepts.
fn rows_where(listing: &BTreeMap<u64, String>, keep: impl Fn(&str) -> bool) -> Vec<u64> {
    listing
        .iter()
        .filter(|(_, text)| keep(text))
        .map(|(address, _)| *address)
        .collect()
}

#[test]
fn a_mnemonic_finds_its_instructions_with_function_and_text_on_arm64() {
    let server = UiServer::spawn();
    let image = image_id(&server.open("arm64-symbolized"));
    let answer = server.find_ok(&image, "ret", "");
    assert_eq!(
        addresses(&answer),
        [0x10000049c, 0x1000004b4, 0x1000004f0],
        "{answer}"
    );
    assert_eq!(answer["complete"], true, "{answer}");
    assert_eq!(answer["next"], Value::Null);
    assert_eq!(answer["stopped"], Value::Null);
    let first = &answer["matches"][0];
    assert_eq!(first["text"], "ret");
    assert_eq!(first["section"], "__TEXT:__text");
    assert_eq!(first["function"]["name"], "_exported_sum");
    assert_eq!(first["function"]["address"], "0x100000460");
    assert_eq!(answer["matches"][1]["function"]["name"], "_helper");
    assert_eq!(answer["matches"][2]["function"]["name"], "_main");
}

#[test]
fn the_text_is_the_text_the_listing_shows_on_arm64_and_elf() {
    let server = UiServer::spawn();
    for (name, section) in [
        ("arm64-symbolized", "__TEXT:__text"),
        ("elf-aarch64-sample", ".text"),
        ("elf-x86_64-sample", ".text"),
    ] {
        let image = image_id(&server.open(name));
        let listing = server.listing(&image, section);
        assert!(listing.len() > 20, "{name}: {}", listing.len());
        // Every row's own text, asked for as it is shown, finds the row, and
        // every row found shows the text the listing shows.
        for (address, text) in &listing {
            let answer = server.find_ok(&image, text, &format!("&section={section}&limit=1000"));
            let found = addresses(&answer);
            assert!(found.contains(address), "{name} {text}: {answer}");
            for row in answer["matches"].as_array().expect("matches") {
                let at = number(row["address"].as_str().expect("address"));
                assert_eq!(row["text"].as_str(), listing.get(&at).map(String::as_str));
            }
        }
        // `*` as the mnemonic is every instruction of the section.
        let all = server.find_ok(&image, "*", &format!("&section={section}&limit=1000"));
        assert_eq!(
            addresses(&all),
            listing.keys().copied().collect::<Vec<_>>(),
            "{name}"
        );
        assert_eq!(all["complete"], true);
    }
}

#[test]
fn case_and_spacing_do_not_matter_and_a_star_is_any_text() {
    let server = UiServer::spawn();
    let image = image_id(&server.open("arm64-symbolized"));
    let listing = server.listing(&image, "__TEXT:__text");
    let want = rows_where(&listing, |text| text == "ldp fp, lr, [sp, #0x10]");
    assert_eq!(want.len(), 2, "{listing:?}");
    for q in [
        "ldp fp, lr, [sp, #0x10]",
        "LDP FP, LR, [SP, #0X10]",
        "ldp fp,lr,[sp,#0x10]",
        "  ldp   fp ,  lr , [ sp , #0x10 ]  ",
        "ldp * [sp, #0x10]",
        "ldp fp*",
        "ldp *lr*",
        "ldp *",
        "l*p fp, lr, *",
    ] {
        assert_eq!(addresses(&server.find_ok(&image, q, "")), want, "{q}");
    }
    // The operands match whole: a part of them is no match.
    for q in [
        "ldp fp",
        "ldp fp, lr",
        "ldp fp, lr, [sp, #0x1]",
        "ld",
        "ldp x",
    ] {
        assert!(
            addresses(&server.find_ok(&image, q, "")).is_empty(),
            "{q} matches no instruction"
        );
    }
    // The mnemonic matches whole too: `b` is not `bl`; `b*` is both.
    assert!(addresses(&server.find_ok(&image, "b", "")).is_empty());
    let calls = rows_where(&listing, |text| text.starts_with("bl "));
    assert_eq!(addresses(&server.find_ok(&image, "bl", "")), calls);
    assert_eq!(addresses(&server.find_ok(&image, "BL", "")), calls);
    assert_eq!(
        addresses(&server.find_ok(&image, "bl 0x1000004a0", "")),
        [0x100000488]
    );
    assert!(addresses(&server.find_ok(&image, "bl 0x1000004a", "")).is_empty());
    assert_eq!(
        addresses(&server.find_ok(&image, "bl 0x1000004*", "")),
        [0x100000488, 0x1000004d0, 0x1000004dc]
    );
    assert_eq!(
        addresses(&server.find_ok(&image, "b*", "&section=__TEXT:__text")),
        rows_where(&listing, |text| text.starts_with('b'))
    );
}

#[test]
fn x86_64_elf_instructions_match_with_a_wildcard_in_the_operands() {
    let server = UiServer::spawn();
    let image = image_id(&server.open("elf-x86_64-sample"));
    let listing = server.listing(&image, ".text");
    let calls = rows_where(&listing, |text| text.starts_with("call "));
    assert_eq!(calls.len(), 4, "{listing:?}");
    let answer = server.find_ok(&image, "call", "");
    assert_eq!(addresses(&answer), calls);
    let first = &answer["matches"][0];
    assert_eq!(first["section"], ".text");
    assert_eq!(first["function"]["name"], "sum_to");
    assert_eq!(first["text"], "call 0x2012c0");
    let loads = rows_where(&listing, |text| {
        text.starts_with("mov ") && text.contains("[rip")
    });
    assert!(loads.len() >= 5, "{listing:?}");
    for q in ["mov * [rip*", "MOV *[RIP,*", "mov *rip*"] {
        assert_eq!(addresses(&server.find_ok(&image, q, "")), loads, "{q}");
    }
    assert_eq!(
        addresses(&server.find_ok(&image, "xor r14d, r14d", "")),
        [0x2012da]
    );
    assert_eq!(
        addresses(&server.find_ok(&image, "xor *, *", "")),
        rows_where(&listing, |text| text.starts_with("xor "))
    );
    // An address with a function that has a size: the offset is the client's.
    let ret = server.find_ok(&image, "ret", "");
    assert!(
        ret["matches"]
            .as_array()
            .expect("matches")
            .iter()
            .all(|row| row["function"]["name"].is_string()),
        "{ret}"
    );
}

#[test]
fn only_the_executable_sections_are_searched() {
    let server = UiServer::spawn();
    let opened = server.open("arm64-symbolized");
    let image = image_id(&opened);
    // `br x16` is in the stubs, which hold code; the strings and the
    // pointers do not.
    let stubs = server.find_ok(&image, "br x16", "");
    assert_eq!(addresses(&stubs), [0x1000004fc]);
    assert_eq!(stubs["matches"][0]["section"], "__TEXT:__stubs");
    let all = server.find_ok(&image, "*", "&limit=1000");
    let code: Vec<(u64, u64)> = opened["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .filter(|section| section["executable"] == true)
        .map(|section| {
            let start = number(section["address"].as_str().expect("address"));
            (
                start,
                start + number(section["size"].as_str().expect("size")),
            )
        })
        .collect();
    assert_eq!(code.len(), 2, "{opened}");
    for at in addresses(&all) {
        assert!(
            code.iter().any(|(from, to)| (*from..*to).contains(&at)),
            "{at:#x} is outside the code"
        );
    }
    assert_eq!(addresses(&all).len(), 37 + 3, "{all}");
    // A data section is no section to search.
    let (status, body) = server.find(&image, "ret", "&section=__TEXT:__cstring");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_args");
    // A section restricts the search.
    let only = server.find_ok(&image, "*", "&section=__TEXT:__stubs");
    assert_eq!(addresses(&only), [0x1000004f4, 0x1000004f8, 0x1000004fc]);
    let (status, body) = server.find(&image, "ret", "&section=__NO:__such");
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "section_not_found");
    let empty = server.find_ok(&image, "ret", "&section=");
    assert_eq!(addresses(&empty).len(), 3, "an empty section is all");
}

#[test]
fn paging_with_after_covers_every_match_once() {
    let server = UiServer::spawn();
    for (name, q) in [("arm64-symbolized", "add"), ("elf-x86_64-sample", "mov")] {
        let image = image_id(&server.open(name));
        let all = server.find_ok(&image, q, "&limit=1000");
        let expected = addresses(&all);
        assert!(
            expected.len() >= 6,
            "{name}: too few matches to page: {all}"
        );
        assert_eq!(all["complete"], true);
        for limit in [1usize, 2, 5] {
            let mut paged = Vec::new();
            let mut after = String::new();
            let mut pages = 0;
            loop {
                let answer = server.find_ok(&image, q, &format!("&limit={limit}{after}"));
                pages += 1;
                assert!(pages <= expected.len() + 2, "{name}: does not end");
                paged.extend(addresses(&answer));
                if answer["complete"] == true {
                    assert_eq!(answer["next"], Value::Null);
                    break;
                }
                assert_eq!(answer["stopped"], "limit", "{answer}");
                let next = answer["next"].as_str().expect("next of an incomplete page");
                // A full page goes on after its last match.
                assert_eq!(
                    addresses(&answer)
                        .last()
                        .map(|at| format!("{at:#x}"))
                        .as_deref(),
                    Some(next)
                );
                after = format!("&after={next}");
            }
            assert_eq!(paged, expected, "{name} limit {limit}");
        }
    }
}

#[test]
fn a_page_ends_at_the_limit_only_when_more_follow() {
    let server = UiServer::spawn();
    let image = image_id(&server.open("arm64-symbolized"));
    // Three `ret`: a page of exactly three is the last, a page of two is not.
    let exact = server.find_ok(&image, "ret", "&limit=3");
    assert_eq!(exact["complete"], true, "{exact}");
    let short = server.find_ok(&image, "ret", "&limit=2");
    assert_eq!(short["complete"], false, "{short}");
    assert_eq!(short["next"], "0x1000004b4");
    let rest = server.find_ok(&image, "ret", "&limit=2&after=0x1000004b4");
    assert_eq!(addresses(&rest), [0x1000004f0]);
    assert_eq!(rest["complete"], true);
    // An `after` past everything is the end.
    let past = server.find_ok(&image, "ret", "&after=0x2000000000");
    assert_eq!(past["matches"], json!([]));
    assert_eq!(past["complete"], true);
    // An `after` before everything is the start.
    let before = server.find_ok(&image, "ret", "&after=0x0");
    assert_eq!(addresses(&before).len(), 3);
}

#[test]
fn a_query_that_is_no_query_is_refused() {
    let server = UiServer::spawn();
    let image = image_id(&server.open("arm64-symbolized"));
    let long = "a".repeat(129);
    let stars = format!("mov {}", "*,".repeat(9));
    for (q, why) in [
        ("", "empty"),
        ("   ", "blank"),
        (long.as_str(), "over 128 characters"),
        (stars.as_str(), "over 8 wildcards"),
        ("mov\u{1}x0", "a control character"),
    ] {
        let (status, body) = server.find(&image, q, "");
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {body}");
        assert_eq!(body["code"], "invalid_args", "{why}: {body}");
        assert!(!body["message"].as_str().unwrap_or("").is_empty(), "{why}");
    }
    let (status, body) = server.find(&image, &"a".repeat(128), "");
    assert_eq!(status, StatusCode::OK, "128 characters: {body}");
    let (status, body) = server.get(&format!("/api/images/{image}/find-instructions"));
    assert_eq!(status, StatusCode::BAD_REQUEST, "no q: {body}");
    for extra in ["&limit=0", "&limit=abc", "&after=zz"] {
        let (status, body) = server.find(&image, "ret", extra);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{extra}: {body}");
        assert_eq!(body["code"], "invalid_args", "{extra}: {body}");
    }
    // A limit over 1000 is cut to 1000.
    let answer = server.find_ok(&image, "ret", "&limit=5000");
    assert!(answer["matches"].is_array());
}

#[test]
fn an_unknown_image_is_not_found_and_the_token_is_needed() {
    let server = UiServer::spawn();
    let (status, body) = server.find("nope", "ret", "");
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "image_not_found");
    let image = image_id(&server.open("arm64-symbolized"));
    let response = Client::new()
        .get(server.url(&format!("/api/images/{image}/find-instructions?q=ret")))
        .send()
        .expect("request without a token");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// An x86_64 ELF64 with program headers only (no sections): one `PT_LOAD`
/// per `(address, bytes)`, readable and executable, one after the other in
/// the file.
fn elf_with_loads(loads: &[(u64, &[u8])]) -> Vec<u8> {
    let mut file = Vec::new();
    file.extend_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1, 0]);
    file.extend_from_slice(&[0; 8]);
    file.extend_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    file.extend_from_slice(&62u16.to_le_bytes()); // x86_64
    file.extend_from_slice(&1u32.to_le_bytes());
    file.extend_from_slice(&loads[0].0.to_le_bytes()); // entry
    file.extend_from_slice(&64u64.to_le_bytes()); // phoff
    file.extend_from_slice(&0u64.to_le_bytes()); // shoff
    file.extend_from_slice(&0u32.to_le_bytes());
    file.extend_from_slice(&64u16.to_le_bytes());
    file.extend_from_slice(&56u16.to_le_bytes());
    file.extend_from_slice(&(loads.len() as u16).to_le_bytes());
    file.extend_from_slice(&64u16.to_le_bytes());
    file.extend_from_slice(&0u16.to_le_bytes()); // shnum
    file.extend_from_slice(&0u16.to_le_bytes());
    let mut offset = 0x1000u64;
    for (vaddr, bytes) in loads {
        file.extend_from_slice(&1u32.to_le_bytes()); // PT_LOAD
        file.extend_from_slice(&5u32.to_le_bytes()); // R+X
        file.extend_from_slice(&offset.to_le_bytes());
        file.extend_from_slice(&vaddr.to_le_bytes());
        file.extend_from_slice(&vaddr.to_le_bytes());
        file.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        file.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        file.extend_from_slice(&1u64.to_le_bytes());
        offset += bytes.len() as u64;
    }
    file.resize(0x1000, 0);
    for (_, bytes) in loads {
        file.extend_from_slice(bytes);
    }
    file
}

#[test]
fn overlapping_loads_are_searched_once_in_address_order() {
    // 0x1000..0x1040 holds `nop` bytes and 0x1020..0x1060 `ret` bytes, so
    // 0x1020..0x1040 is in both; the first load answers for it, as the image
    // resolves an address.
    let server = UiServer::spawn();
    let file = elf_with_loads(&[(0x1000, &[0x90; 0x40]), (0x1020, &[0xc3; 0x40])]);
    let image = image_id(&server.upload("overlap.elf", file));
    let nops: Vec<u64> = (0x1000..0x1040).collect();
    let rets: Vec<u64> = (0x1040..0x1060).collect();
    for (q, expected) in [("nop", &nops), ("ret", &rets)] {
        let all = server.find_ok(&image, q, "&limit=1000");
        assert_eq!(all["complete"], true, "{all}");
        let found = addresses(&all);
        assert_eq!(&found, expected, "{q}");
        for limit in [1, 5, 7] {
            let mut paged = Vec::new();
            let mut after = String::new();
            for _ in 0..found.len() + 2 {
                let answer = server.find_ok(&image, q, &format!("&limit={limit}{after}"));
                paged.extend(addresses(&answer));
                if answer["complete"] == true {
                    break;
                }
                after = format!("&after={}", answer["next"].as_str().expect("next"));
            }
            assert_eq!(paged, found, "{q} limit {limit}");
        }
    }
}

#[test]
fn a_request_decodes_a_bounded_amount_and_the_cursor_continues_it() {
    // A megabyte of `nop` with one `ret` as its last byte: more than one
    // request may decode. The pages that find nothing say that they are not
    // the whole answer, and the cursor leads to the `ret`.
    let server = UiServer::spawn();
    let mut code = vec![0x90u8; 1 << 20];
    *code.last_mut().expect("code") = 0xc3;
    let file = elf_with_loads(&[(0x400000, &code)]);
    let image = image_id(&server.upload("big.elf", file));
    let last = 0x400000 + (1u64 << 20) - 1;
    let mut after = String::new();
    let mut pages = 0;
    let mut scanned = 0u64;
    let found = loop {
        let answer = server.find_ok(&image, "ret", &after);
        pages += 1;
        assert!(pages <= 200, "the search does not end");
        let this = answer["scanned"].as_u64().expect("scanned");
        assert!(this > 0 && this <= 300_000, "a request decodes {this}");
        scanned += this;
        if answer["complete"] == true {
            break addresses(&answer);
        }
        assert_eq!(answer["stopped"], "budget", "{answer}");
        assert_eq!(answer["matches"], json!([]));
        let next = answer["next"].as_str().expect("next of an incomplete page");
        // The cursor moves forward.
        if let Some(before) = after.strip_prefix("&after=") {
            assert!(number(next) > number(before), "{next} after {before}");
        }
        after = format!("&after={next}");
    };
    assert_eq!(found, [last]);
    assert!(pages >= 2, "one request decoded a megabyte: {pages} pages");
    // Every instruction was looked at once, and the cursor's own instruction
    // again with each request after the first.
    assert!(
        scanned >= 1 << 20 && scanned <= (1 << 20) + 2 * pages,
        "{scanned} instructions in {pages} pages"
    );
}

#[test]
fn a_match_on_a_page_boundary_is_not_lost_or_repeated() {
    // `ret` bytes all through a range the size of two budgets: paging by
    // `limit` of 1000 finds every one once, whatever the budget cuts.
    let server = UiServer::spawn();
    let file = elf_with_loads(&[(0x400000, &vec![0xc3u8; 5000])]);
    let image = image_id(&server.upload("rets.elf", file));
    let mut seen = Vec::new();
    let mut after = String::new();
    loop {
        let answer = server.find_ok(&image, "ret", &format!("&limit=1000{after}"));
        seen.extend(addresses(&answer));
        if answer["complete"] == true {
            break;
        }
        after = format!("&after={}", answer["next"].as_str().expect("next"));
    }
    assert_eq!(seen, (0x400000..0x400000 + 5000).collect::<Vec<u64>>());
}
