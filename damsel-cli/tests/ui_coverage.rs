//! The coverage route of the `ui` server: `GET /api/projects/{id}/coverage`.
//!
//! The helpers are those of `ui_api.rs` that these tests need; a test
//! file of its own keeps this lane's tests apart from that long file.

use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn fixture(name: &str) -> PathBuf {
    repo_root().join("fixtures/bin").join(name)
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
            .env_remove("DAMSEL_ACTOR")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ui server");
        let stdout = child.stdout.take().expect("stdout pipe");
        let mut stdout = BufReader::new(stdout);
        let mut line = String::new();
        stdout.read_line(&mut line).expect("read ui server line");
        let printed = line.split_whitespace().last().expect("ui server url");
        let (base_url, token) = printed.split_once("/#token=").expect("token in ui url");
        let server = Self {
            child,
            base_url: base_url.to_string(),
            token: token.to_string(),
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !server
            .client()
            .get(&server.base_url)
            .send()
            .is_ok_and(|response| response.status().is_success())
        {
            assert!(Instant::now() < deadline, "ui server did not become ready");
            std::thread::sleep(Duration::from_millis(50));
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
}

/// A 64-bit address of a GUI route: an exact `"0x..."` string.
fn wire_u64(value: &Value) -> u64 {
    let text = value
        .as_str()
        .unwrap_or_else(|| panic!("expected a hex string, got {value}"));
    let digits = text
        .strip_prefix("0x")
        .unwrap_or_else(|| panic!("expected a 0x prefix, got {text}"));
    u64::from_str_radix(digits, 16).unwrap_or_else(|_| panic!("not hex: {text}"))
}

fn count(value: &Value) -> u64 {
    value
        .as_u64()
        .unwrap_or_else(|| panic!("expected a count, got {value}"))
}

/// Percent-encode a path for use as a single URL segment.
fn encode_segment(raw: &str) -> String {
    let mut out = String::new();
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// A project analyzed into a scratch directory that is removed when the
/// test ends.
struct Project {
    root: PathBuf,
    target: PathBuf,
    dir: PathBuf,
}

impl Project {
    fn new(tag: &str, name: &str, bytes: &[u8]) -> Self {
        let root =
            std::env::temp_dir().join(format!("damsel-ui-coverage-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("temp dir");
        let target = root.join(name);
        std::fs::write(&target, bytes).expect("write target");
        let project = Self {
            dir: PathBuf::from(format!("{}.damsel", target.display())),
            root,
            target,
        };
        project.cli(&["analyze"]);
        project
    }

    fn fixture(tag: &str, name: &str) -> Self {
        Self::new(
            tag,
            name,
            &std::fs::read(fixture(name)).expect("read fixture"),
        )
    }

    /// Run a CLI command on the target; it must succeed.
    fn cli(&self, args: &[&str]) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
            .args(args)
            .arg(&self.target)
            .output()
            .expect("run damsel-cli");
        assert!(
            output.status.success(),
            "damsel-cli {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn url(&self, server: &UiServer, route: &str) -> String {
        format!(
            "{}/api/projects/{}/{route}",
            server.base_url,
            encode_segment(&self.dir.display().to_string())
        )
    }

    /// A route of the project: the status and the JSON body.
    fn request(&self, server: &UiServer, route: &str, query: &[(&str, &str)]) -> (u16, Value) {
        let response = server
            .client()
            .get(self.url(server, route))
            .query(query)
            .send()
            .expect("project request");
        let status = response.status().as_u16();
        // A route that does not exist answers with no body.
        let text = response.text().expect("body");
        let body = serde_json::from_str(&text).unwrap_or(Value::String(text));
        (status, body)
    }

    fn get(&self, server: &UiServer, route: &str) -> Value {
        let (status, body) = self.request(server, route, &[]);
        assert_eq!(status, 200, "{route}: {body}");
        body
    }

    /// The coverage of the project: all sections, or one cut in buckets.
    fn coverage(&self, server: &UiServer, query: &[(&str, &str)]) -> Value {
        let (status, body) = self.request(server, "coverage", query);
        assert_eq!(status, 200, "coverage {query:?}: {body}");
        body
    }

    fn index_file(&self) -> PathBuf {
        self.dir.join("nav.db")
    }

    fn remove_index(&self) {
        for name in ["nav.db", "nav.db-wal", "nav.db-shm", "nav.db-journal"] {
            let _ = std::fs::remove_file(self.dir.join(name));
        }
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The entries of the section list, as `(name, entry)`.
fn sections(answer: &Value) -> Vec<(String, Value)> {
    answer["sections"]
        .as_array()
        .unwrap_or_else(|| panic!("`sections` is a list: {answer}"))
        .iter()
        .map(|entry| {
            (
                entry["name"].as_str().expect("name").to_string(),
                entry.clone(),
            )
        })
        .collect()
}

fn section_entry(list: &Value, name: &str) -> Value {
    sections(list)
        .into_iter()
        .find(|(found, _)| found == name)
        .unwrap_or_else(|| panic!("no section {name}: {list}"))
        .1
}

/// The members of a section entry and of a bucket, as numbers:
/// `(functions, function_bytes, estimated_bytes, xref_targets, strings)`.
fn numbers(entry: &Value) -> [u64; 5] {
    [
        "functions",
        "function_bytes",
        "estimated_bytes",
        "xref_targets",
        "strings",
    ]
    .map(|member| count(&entry[member]))
}

/// What every answer for a section must satisfy, whatever the project:
/// the buckets tile the section from its start to its end in steps of
/// `bucket_bytes`, the last one possibly shorter, never empty; there are
/// no more than were asked for, and one per byte when the section is
/// smaller; and the buckets add up to the totals of the section, which
/// are those the list of sections gives.
fn check_section_answer(list_entry: &Value, answer: &Value, requested: u64) {
    assert_eq!(
        &answer["section"], list_entry,
        "the section entry is the list's"
    );
    let start = wire_u64(&list_entry["start"]);
    let end = wire_u64(&list_entry["end"]);
    let size = end - start;
    let bucket_bytes = count(&answer["bucket_bytes"]);
    let buckets = answer["buckets"].as_array().expect("buckets");
    if size == 0 {
        assert!(buckets.is_empty(), "{answer}");
        assert_eq!(bucket_bytes, 0);
        return;
    }
    assert_eq!(bucket_bytes, size.div_ceil(requested).max(1), "{answer}");
    assert_eq!(
        buckets.len() as u64,
        size.div_ceil(bucket_bytes),
        "{answer}"
    );
    assert!(buckets.len() as u64 <= requested, "{answer}");
    if size <= requested {
        assert_eq!(buckets.len() as u64, size, "one bucket per byte: {answer}");
    }
    let mut at = start;
    let mut sums = [0u64; 5];
    for (index, bucket) in buckets.iter().enumerate() {
        assert_eq!(
            wire_u64(&bucket["start"]),
            at,
            "bucket {index} starts where the last ended"
        );
        let bucket_end = wire_u64(&bucket["end"]);
        let width = bucket_end - at;
        let last = index + 1 == buckets.len();
        assert!(width > 0, "no empty bucket: {bucket}");
        if last {
            assert!(width <= bucket_bytes, "{bucket}");
            assert_eq!(bucket_end, end, "the last bucket ends the section");
        } else {
            assert_eq!(width, bucket_bytes, "{bucket}");
        }
        let numbers = numbers(bucket);
        assert!(
            numbers[1] <= width,
            "bytes of functions fit the bucket: {bucket}"
        );
        assert!(
            numbers[2] <= numbers[1],
            "estimates are part of the bytes: {bucket}"
        );
        for (sum, number) in sums.iter_mut().zip(numbers) {
            *sum += number;
        }
        at = bucket_end;
    }
    assert_eq!(
        sums,
        numbers(list_entry),
        "the buckets add up to the section: {answer}"
    );
}

fn bucket_numbers(answer: &Value) -> Vec<[u64; 5]> {
    answer["buckets"]
        .as_array()
        .expect("buckets")
        .iter()
        .map(numbers)
        .collect()
}

fn entry(name: &str, start: &str, end: &str, numbers: [u64; 5]) -> Value {
    json!({
        "name": name,
        "start": start,
        "end": end,
        "functions": numbers[0],
        "function_bytes": numbers[1],
        "estimated_bytes": numbers[2],
        "xref_targets": numbers[3],
        "strings": numbers[4],
    })
}

#[test]
fn ui_project_coverage_lists_the_sections_of_a_mach_o() {
    let server = UiServer::spawn();
    let project = Project::fixture("list-macho", "arm64-symbolized");
    let list = project.coverage(&server, &[]);
    // `[functions, function_bytes, estimated_bytes, xref_targets, strings]`.
    // The header symbol at 0x100000000 and its reference are in no
    // section. The three functions fill `__text` to its last byte, and
    // each ends at a stored bound, so nothing is estimated.
    assert_eq!(
        list,
        json!({ "sections": [
            entry("__TEXT:__text", "0x100000460", "0x1000004f4", [3, 148, 0, 2, 0]),
            entry("__TEXT:__stubs", "0x1000004f4", "0x100000500", [0, 0, 0, 1, 0]),
            entry("__TEXT:__cstring", "0x100000500", "0x100000512", [0, 0, 0, 1, 1]),
            entry("__TEXT:__unwind_info", "0x100000514", "0x100000574", [0, 0, 0, 0, 0]),
            entry("__DATA_CONST:__got", "0x100004000", "0x100004008", [0, 0, 0, 0, 0]),
        ] })
    );
}

#[test]
fn ui_project_coverage_buckets_a_mach_o_section() {
    let server = UiServer::spawn();
    let project = Project::fixture("buckets-macho", "arm64-symbolized");
    let list = project.coverage(&server, &[]);
    let text = section_entry(&list, "__TEXT:__text");

    // 148 bytes in 4 buckets of 37. Functions start at 0x460, 0x4a0 and
    // 0x4b8, which are 0, 64 and 88 bytes in; they leave no byte of the
    // section uncovered; 0x460 and 0x4a0 are the targets of references.
    let answer = project.coverage(&server, &[("section", "__TEXT:__text"), ("buckets", "4")]);
    check_section_answer(&text, &answer, 4);
    assert_eq!(answer["bucket_bytes"], 37);
    assert_eq!(
        answer["buckets"],
        json!([
            { "start": "0x100000460", "end": "0x100000485", "functions": 1, "function_bytes": 37,
              "estimated_bytes": 0, "xref_targets": 1, "strings": 0 },
            { "start": "0x100000485", "end": "0x1000004aa", "functions": 1, "function_bytes": 37,
              "estimated_bytes": 0, "xref_targets": 1, "strings": 0 },
            { "start": "0x1000004aa", "end": "0x1000004cf", "functions": 1, "function_bytes": 37,
              "estimated_bytes": 0, "xref_targets": 0, "strings": 0 },
            { "start": "0x1000004cf", "end": "0x1000004f4", "functions": 0, "function_bytes": 37,
              "estimated_bytes": 0, "xref_targets": 0, "strings": 0 },
        ])
    );

    // The default is 256 buckets, so one per byte here.
    let default = project.coverage(&server, &[("section", "__TEXT:__text")]);
    check_section_answer(&text, &default, 256);
    assert_eq!(default["bucket_bytes"], 1);
    assert_eq!(default["buckets"].as_array().unwrap().len(), 148);
    assert_eq!(default["buckets"][0]["functions"], 1);
    assert_eq!(default["buckets"][64]["functions"], 1);
    assert_eq!(default["buckets"][88]["functions"], 1);
    assert_eq!(default["buckets"][1]["functions"], 0);

    // The string of `__cstring` is in the first bucket.
    let strings = project.coverage(
        &server,
        &[("section", "__TEXT:__cstring"), ("buckets", "256")],
    );
    check_section_answer(&section_entry(&list, "__TEXT:__cstring"), &strings, 256);
    assert_eq!(strings["buckets"].as_array().unwrap().len(), 18);
    assert_eq!(bucket_numbers(&strings)[0], [0, 0, 0, 1, 1]);

    for (name, _) in sections(&list) {
        let entry = section_entry(&list, &name);
        for requested in [1u64, 2, 3, 5, 7, 12, 13, 100, 256, 4096] {
            let answer = project.coverage(
                &server,
                &[("section", &name), ("buckets", &requested.to_string())],
            );
            check_section_answer(&entry, &answer, requested);
        }
    }
}

#[test]
fn ui_project_coverage_a_section_smaller_than_the_bucket_count() {
    let server = UiServer::spawn();
    let project = Project::fixture("small", "arm64-symbolized");
    let list = project.coverage(&server, &[]);

    // `__stubs` has 12 bytes: 12 buckets of one byte, never 256, and the
    // reference to the stub is in the first.
    let stubs = project.coverage(
        &server,
        &[("section", "__TEXT:__stubs"), ("buckets", "256")],
    );
    check_section_answer(&section_entry(&list, "__TEXT:__stubs"), &stubs, 256);
    assert_eq!(stubs["bucket_bytes"], 1);
    let buckets = bucket_numbers(&stubs);
    assert_eq!(buckets.len(), 12);
    assert_eq!(buckets[0], [0, 0, 0, 1, 0]);
    assert!(buckets[1..].iter().all(|bucket| *bucket == [0; 5]));

    // 12 bytes asked in 5 buckets: 3 bytes each make 4 buckets, not 5 of
    // which one would be empty; in 7: 2 bytes each make 6.
    let five = project.coverage(&server, &[("section", "__TEXT:__stubs"), ("buckets", "5")]);
    assert_eq!(five["bucket_bytes"], 3);
    assert_eq!(five["buckets"].as_array().unwrap().len(), 4);
    let seven = project.coverage(&server, &[("section", "__TEXT:__stubs"), ("buckets", "7")]);
    assert_eq!(seven["bucket_bytes"], 2);
    assert_eq!(seven["buckets"].as_array().unwrap().len(), 6);
    // 8 bytes in 3 buckets: 3, 3 and a last one of 2.
    let got = project.coverage(
        &server,
        &[("section", "__DATA_CONST:__got"), ("buckets", "3")],
    );
    assert_eq!(got["bucket_bytes"], 3);
    let widths: Vec<u64> = got["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|bucket| wire_u64(&bucket["end"]) - wire_u64(&bucket["start"]))
        .collect();
    assert_eq!(widths, vec![3, 3, 2], "the last bucket is the short one");
}

#[test]
fn ui_project_coverage_lists_and_buckets_an_elf() {
    let server = UiServer::spawn();
    let project = Project::fixture("elf", "elf-x86_64-sample");
    let list = project.coverage(&server, &[]);
    // Eight functions with symbol sizes of 4, 45, 16, 36, 28, 46, 12 and
    // 61 bytes, which are exact: nothing is estimated. `sample_sink` in
    // `.bss` is referenced seven times and is one target.
    assert_eq!(
        list,
        json!({ "sections": [
            entry(".eh_frame_hdr", "0x200190", "0x2001dc", [0, 0, 0, 0, 0]),
            entry(".eh_frame", "0x2001e0", "0x2002bc", [0, 0, 0, 0, 0]),
            entry(".text", "0x2012c0", "0x2013dd", [8, 248, 0, 15, 0]),
            entry(".bss", "0x2023e0", "0x2023e4", [0, 0, 0, 1, 0]),
        ] })
    );

    let text = project.coverage(&server, &[("section", ".text"), ("buckets", "3")]);
    check_section_answer(&section_entry(&list, ".text"), &text, 3);
    assert_eq!(text["bucket_bytes"], 95);
    assert_eq!(
        bucket_numbers(&text),
        vec![[4, 80, 0, 7, 0], [2, 79, 0, 2, 0], [2, 89, 0, 6, 0]]
    );

    // `.bss` has four bytes: the target is in the first of four buckets.
    let bss = project.coverage(&server, &[("section", ".bss")]);
    check_section_answer(&section_entry(&list, ".bss"), &bss, 256);
    assert_eq!(
        bucket_numbers(&bss),
        vec![[0, 0, 0, 1, 0], [0; 5], [0; 5], [0; 5]]
    );

    for (name, _) in sections(&list) {
        let entry = section_entry(&list, &name);
        for requested in [1u64, 2, 3, 4, 5, 64, 285, 286, 4096] {
            let answer = project.coverage(
                &server,
                &[("section", &name), ("buckets", &requested.to_string())],
            );
            check_section_answer(&entry, &answer, requested);
        }
    }
}

/// The totals of the sections are what the functions, strings and
/// cross-reference routes say about the addresses of each section.
fn assert_totals_match_the_other_routes(project: &Project, server: &UiServer) {
    let list = project.coverage(server, &[]);
    let functions: Vec<u64> = project.get(server, "functions?limit=1000000")["functions"]
        .as_array()
        .expect("functions")
        .iter()
        .map(|function| wire_u64(&function["address"]))
        .collect();
    let mut strings = Vec::new();
    let mut route = "strings?limit=1000".to_string();
    loop {
        let page = project.get(server, &route);
        strings.extend(
            page["strings"]
                .as_array()
                .expect("strings")
                .iter()
                .map(|string| wire_u64(&string["address"])),
        );
        match page["next"].as_str() {
            Some(after) => route = format!("strings?limit=1000&after={after}"),
            None => break,
        }
    }
    for (name, entry) in sections(&list) {
        let (start, end) = (wire_u64(&entry["start"]), wire_u64(&entry["end"]));
        let in_section = |address: &&u64| (start..end).contains(*address);
        assert_eq!(
            count(&entry["functions"]),
            functions.iter().filter(in_section).count() as u64,
            "functions of {name}"
        );
        assert_eq!(
            count(&entry["strings"]),
            strings.iter().filter(in_section).count() as u64,
            "strings of {name}"
        );
        // An address is a target when some reference points at it.
        let targets: BTreeSet<u64> = (start..end)
            .filter(|address| {
                project.get(server, &format!("xrefs?to={address:#x}"))["count"]
                    .as_u64()
                    .is_some_and(|count| count > 0)
            })
            .collect();
        assert_eq!(
            count(&entry["xref_targets"]),
            targets.len() as u64,
            "targets of {name}"
        );
    }
}

#[test]
fn ui_project_coverage_totals_match_the_other_routes() {
    let server = UiServer::spawn();
    assert_totals_match_the_other_routes(
        &Project::fixture("other-macho", "arm64-symbolized"),
        &server,
    );
    assert_totals_match_the_other_routes(
        &Project::fixture("other-elf", "elf-x86_64-sample"),
        &server,
    );
}

/// The answers of a project for every section at several bucket counts.
fn every_answer(project: &Project, server: &UiServer) -> Vec<Value> {
    let list = project.coverage(server, &[]);
    let mut answers = vec![list.clone()];
    for (name, _) in sections(&list) {
        for requested in ["1", "3", "7", "256", "4096"] {
            answers.push(project.coverage(server, &[("section", &name), ("buckets", requested)]));
        }
    }
    answers
}

/// The coverage route says the same with a current index, with no index
/// and with an index of an older project state; it builds a missing index
/// and rebuilds a stale one, and never counts the facts.
fn coverage_answers_in_every_index_state(project: &Project, function: &str) {
    let server = UiServer::spawn();
    let index = project.index_file();
    assert!(index.is_file(), "analyze builds the index");
    let expected = every_answer(project, &server);
    assert!(expected.len() > 5);
    let built = std::fs::read(&index).expect("read index");

    // No index: an older project, or one whose index was deleted.
    project.remove_index();
    assert_eq!(every_answer(project, &server), expected, "no index");
    assert!(index.is_file(), "the route builds the missing index");
    project.remove_index();

    // An annotation moves the project on; with no index file there is
    // nothing to patch, so the index put back is one of an older state.
    let annotated = server
        .client()
        .post(project.url(&server, "annotations"))
        .json(&json!({ "function": function, "kind": "comment", "value": "seen" }))
        .send()
        .expect("annotation request");
    assert!(annotated.status().is_success(), "{annotated:?}");
    project.remove_index();
    std::fs::write(&index, &built).expect("restore index");
    assert_eq!(every_answer(project, &server), expected, "stale index");
    assert_ne!(
        std::fs::read(&index).expect("read index"),
        built,
        "the route rebuilds the stale index"
    );
    project.remove_index();

    // `index` brings it up to date, and the answers stay.
    let report = project.cli(&["--format", "json", "index"]);
    assert!(report.contains("\"rebuilt\""), "{report}");
    assert_eq!(every_answer(project, &server), expected, "rebuilt index");
}

#[test]
fn ui_project_coverage_same_in_every_index_state() {
    coverage_answers_in_every_index_state(&Project::fixture("states", "arm64-symbolized"), "_main");
}

#[test]
fn ui_project_coverage_same_in_every_index_state_elf() {
    coverage_answers_in_every_index_state(
        &Project::fixture("states-elf", "elf-x86_64-sample"),
        "sample_main",
    );
}

#[test]
fn ui_project_coverage_refuses_what_it_cannot_answer() {
    let server = UiServer::spawn();
    let project = Project::fixture("errors", "arm64-symbolized");
    let invalid = |query: &[(&str, &str)]| {
        let (status, body) = project.request(&server, "coverage", query);
        assert_eq!(status, 400, "{query:?}: {body}");
        assert_eq!(body["code"], "invalid_args", "{query:?}: {body}");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|text| !text.is_empty())
        );
    };
    for buckets in [
        "0",
        "4097",
        "100000",
        "-1",
        "+4",
        "1.5",
        "abc",
        "",
        " 4",
        "0x10",
        "99999999999999999999999",
    ] {
        invalid(&[("section", "__TEXT:__text"), ("buckets", buckets)]);
        // The parameter is checked whether or not a section is named.
        invalid(&[("buckets", buckets)]);
    }
    // The bounds themselves are fine.
    for buckets in ["1", "4096", "0004"] {
        let answer = project.coverage(
            &server,
            &[("section", "__TEXT:__text"), ("buckets", buckets)],
        );
        assert!(answer["buckets"].as_array().unwrap().len() <= 4096);
    }

    // A section that does not exist, spelled any other way than the
    // listed name, is a 404 in the shape of every error of the page.
    for section in [
        "__text",
        "__TEXT,__text",
        "__TEXT:__TEXT",
        "__text:__TEXT",
        "__TEXT:__TEXT:__text",
        " __TEXT:__text",
        "__TEXT:__text ",
        "__text:",
        "nosuch",
        "",
    ] {
        let (status, body) = project.request(&server, "coverage", &[("section", section)]);
        assert_eq!(status, 404, "{section:?}: {body}");
        assert_eq!(body["code"], "section_not_found", "{section:?}: {body}");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|text| !text.is_empty())
        );
        assert_eq!(
            body.as_object()
                .map(|object| object.contains_key("message")),
            Some(true)
        );
    }
    // The case counts, as it does for symbol names.
    let (status, _) = project.request(&server, "coverage", &[("section", "__text:__TEXT")]);
    assert_eq!(status, 404);
    let (status, _) = project.request(&server, "coverage", &[("section", "__TEXT:__TEXT")]);
    assert_eq!(status, 404);

    // The parameters are refused before the project is looked at; an
    // unknown project is the 404 of the other project routes.
    let response = server
        .client()
        .get(format!(
            "{}/api/projects/{}/coverage",
            server.base_url,
            encode_segment("/no/such/project.damsel")
        ))
        .send()
        .expect("request");
    assert_eq!(response.status().as_u16(), 404);
    let body: Value = response.json().expect("json");
    assert_eq!(body["code"], "project_not_found");

    // The route needs the token like the others.
    let response = reqwest::blocking::Client::new()
        .get(project.url(&server, "coverage"))
        .send()
        .expect("request");
    assert!(!response.status().is_success(), "{response:?}");
}

/// Change the size of the symbol at `at` in a synthetic ELF from `from`
/// to `to` bytes.
fn resize(bytes: &mut [u8], at: u64, from: u64, to: u64) {
    let symbol: Vec<u8> = [at, from].iter().flat_map(|v| v.to_le_bytes()).collect();
    let found = bytes
        .windows(symbol.len())
        .position(|window| window == symbol)
        .expect("the symbol");
    bytes[found + 8..found + 16].copy_from_slice(&to.to_le_bytes());
}

/// Store a `function_bound` fact on a project, as the analysis of an older
/// version wrote them: the bound ends at the first return. The index is
/// not told, so the caller removes it first and builds it again after.
fn add_bound(project: &Project, function: u64, end: u64) {
    use damsel_project::{ProjectStore as _, TypedStore as _};
    let meta = damsel_project::AnalysisProjectMeta {
        project_id: damsel_project::ProjectId::new("ui"),
        name: String::new(),
        analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    let mut store = damsel_project::open_store(
        &project.dir.join("project.db"),
        damsel_project::Create::Existing,
        &meta,
    )
    .expect("open the project");
    let source_id = store.sources().expect("sources")[0].source_id;
    store
        .put_fact(damsel_project::AnalysisFact {
            source_id,
            object_id: damsel_project::ObjectId::parse(&format!("function:{function:#x}")),
            kind: damsel_project::FactKind::new("function_bound"),
            payload: format!("{function:#x}-{end:#x}|stop=return"),
            confidence: damsel_project::Confidence::Strong,
            provenance: damsel_project::FactProvenance::analyzer("recovery_v1", "0.1.0"),
        })
        .expect("store the bound");
}

/// An ELF whose symbols have no size, as in a stripped build: a function
/// ends at its stored bound or at the next function, and the bytes that
/// no bound and no size says are an estimate the answer marks.
#[test]
fn ui_project_coverage_estimates_the_extent_of_a_function_without_a_size() {
    let server = UiServer::spawn();
    let mut bytes = damsel_elf::synth::static_exec();
    // `main_func` at 0x40, 15 bytes (a `ret` at 0x4a, then padding), and
    // `helper_func` at 0x4f, 1 byte, in `.text`, which ends at 0x50.

    // With their sizes: 16 bytes, all exact.
    let sized = Project::new("extent-sized", "static", &bytes);
    let list = sized.coverage(&server, &[]);
    assert_eq!(
        section_entry(&list, ".text"),
        entry(".text", "0x40", "0x50", [2, 16, 0, 0, 0])
    );

    // Without sizes and with no bound stored, each function runs to the
    // next one or the end of the section, and all of it is an estimate.
    resize(&mut bytes, 0x40, 15, 0);
    resize(&mut bytes, 0x4f, 1, 0);
    let stripped = Project::new("extent-unsized", "static", &bytes);
    let list = stripped.coverage(&server, &[]);
    assert_eq!(
        section_entry(&list, ".text"),
        entry(".text", "0x40", "0x50", [2, 16, 16, 0, 0])
    );

    // With the bounds that end at the first return, as an older analysis
    // stored them: the bounds are certain, and `main_func` runs on from
    // 0x4b to the next function at 0x4f, the four bytes of an estimate.
    // The route builds the index of the changed project and the numbers
    // are the same from a rebuilt one.
    stripped.remove_index();
    add_bound(&stripped, 0x40, 0x4b);
    add_bound(&stripped, 0x4f, 0x50);
    let from_facts = stripped.coverage(&server, &[]);
    assert!(stripped.index_file().exists());
    stripped.remove_index();
    let report = stripped.cli(&["--format", "json", "index"]);
    assert!(report.contains("\"rebuilt\""), "{report}");
    assert_eq!(stripped.coverage(&server, &[]), from_facts);
    assert_eq!(
        section_entry(&from_facts, ".text"),
        entry(".text", "0x40", "0x50", [2, 16, 4, 0, 0])
    );
    let answer = stripped.coverage(&server, &[("section", ".text"), ("buckets", "4")]);
    check_section_answer(&section_entry(&from_facts, ".text"), &answer, 4);
    // Four buckets of four bytes. The estimate is the bytes 0x4b..0x4f:
    // one in the third bucket, three in the last, where the function at
    // 0x4f starts.
    assert_eq!(
        bucket_numbers(&answer),
        vec![
            [1, 4, 0, 0, 0],
            [0, 4, 0, 0, 0],
            [0, 4, 1, 0, 0],
            [1, 4, 3, 0, 0],
        ]
    );
}

/// Functions whose extents overlap, and extents that reach past the end
/// of their section, count each byte once and only inside the section.
#[test]
fn ui_project_coverage_counts_overlapping_functions_once() {
    let server = UiServer::spawn();
    let mut bytes = damsel_elf::synth::static_exec();
    // `main_func` claims 0x40..0x54 and `helper_func` 0x4f..0x57: they
    // overlap each other and both reach past `.text`, which ends at 0x50.
    resize(&mut bytes, 0x40, 15, 20);
    resize(&mut bytes, 0x4f, 1, 8);
    let project = Project::new("overlap", "static", &bytes);
    let list = project.coverage(&server, &[]);
    assert_eq!(
        section_entry(&list, ".text"),
        entry(".text", "0x40", "0x50", [2, 16, 0, 0, 0])
    );
    let answer = project.coverage(&server, &[("section", ".text"), ("buckets", "2")]);
    check_section_answer(&section_entry(&list, ".text"), &answer, 2);
    assert_eq!(
        bucket_numbers(&answer),
        vec![[1, 8, 0, 0, 0], [1, 8, 0, 0, 0]]
    );
}
