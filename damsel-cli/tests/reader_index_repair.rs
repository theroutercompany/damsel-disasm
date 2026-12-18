//! A reader never answers from a scan of the facts because the navigation
//! index (`nav.db`) is missing, stale or damaged: it brings the index up
//! to date and answers from it, or it fails with an error that names the
//! index (issue #572).
//!
//! The projects are written through `damsel_project`, two sources with
//! the shapes in which a scan and the index differ.

use damsel_project::nav;
use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, Confidence, Create,
    FactKind, FactProvenance, ObjectId, ProjectId, SourceRecord, StoreHandle, TypedStore,
    open_store,
};
use reqwest::blocking::Client;
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Tells apart scratch directories made in the same clock tick: the
/// clock of some hosts counts only microseconds, and tests run in parallel.
static SCRATCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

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
            .env_remove("DAMSEL_NAV_INDEX")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ui server");
        let mut stdout = BufReader::new(child.stdout.take().expect("stdout pipe"));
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

    fn client(&self) -> Client {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "x-damsel-token",
            reqwest::header::HeaderValue::from_str(&self.token).expect("token header"),
        );
        Client::builder()
            .timeout(Duration::from_secs(60))
            .default_headers(headers)
            .build()
            .expect("http client")
    }
}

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

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "damsel-reader-repair-{name}-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            SCRATCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn project_dir(&self) -> PathBuf {
        self.0.join("p.damsel")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn put(store: &mut StoreHandle, source_id: i64, object: &str, kind: &str, payload: &str) {
    store
        .put_fact(AnalysisFact {
            source_id,
            object_id: Some(ObjectId::parse(object).unwrap()),
            kind: FactKind::new(kind),
            payload: payload.to_string(),
            confidence: Confidence::Exact,
            provenance: FactProvenance::analyzer("ingest_v1", "0.1.0"),
        })
        .unwrap();
}

fn add_source(store: &mut StoreHandle, label: &str) -> i64 {
    store
        .add_source(SourceRecord {
            source_id: 0,
            kind: AnalysisSourceKind::MachOImage,
            label: Some(label.to_string()),
            content_hash: Some(label.to_string()),
            parent_source_id: None,
            address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
        })
        .unwrap()
}

fn symbol(store: &mut StoreHandle, source: i64, address: u64, name: &str) {
    put(
        store,
        source,
        &format!("function:{address:#x}"),
        "seed",
        &format!("symbol_table|name={name}|size=0"),
    );
}

fn meta() -> AnalysisProjectMeta {
    AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc9"),
        name: "reader-index-repair".to_string(),
        analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

/// Two sources.
///
/// - `_main` is at 0x1000 in the first; at 0x2000 the first has `_shared`
///   and the second `_two_only`.
/// - Both sources record a call and a data reference from 0x1004 to 0x2000.
/// - Both record a string at 0x4000, the second one first.
fn project(scratch: &Scratch) -> StoreHandle {
    let db = scratch.project_dir().join("project.db");
    let mut store = open_store(&db, Create::New, &meta()).unwrap();
    let one = add_source(&mut store, "one");
    let two = add_source(&mut store, "two");
    store.begin_batch().unwrap();
    symbol(&mut store, one, 0x1000, "_main");
    symbol(&mut store, one, 0x2000, "_shared");
    symbol(&mut store, two, 0x2000, "_two_only");
    // Two references from one instruction, recorded by both sources: a
    // scan that drops only adjacent duplicates keeps four rows.
    for source in [one, two] {
        for payload in ["call|to=function:0x2000", "data|to=function:0x2000"] {
            put(&mut store, source, "instruction:0x1004", "xref", payload);
        }
    }
    put(&mut store, two, "string:0x4000", "string", "utf16le|len=2");
    put(&mut store, one, "string:0x4000", "string", "utf8|len=3");
    store.commit_batch().unwrap();
    store
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Fresh,
    Missing,
    Stale,
    Damaged,
}

/// The project with its index in `state`, the store closed.
fn project_in(scratch: &Scratch, state: State) {
    let mut store = project(scratch);
    match state {
        State::Fresh => drop(nav::rebuild(&store).unwrap()),
        State::Missing => {}
        State::Stale => {
            drop(nav::rebuild(&store).unwrap());
            // A new source is an event the index does not hold.
            add_source(&mut store, "three");
            assert!(nav::open_fresh(&store).unwrap().is_err());
        }
        State::Damaged => {
            std::fs::write(nav::nav_path(&store).unwrap(), b"not a database").unwrap();
        }
    }
}

fn index_is_fresh(scratch: &Scratch) -> bool {
    let store = open_store(
        &scratch.project_dir().join("project.db"),
        Create::Existing,
        &meta(),
    )
    .unwrap();
    nav::open_fresh(&store).unwrap().is_ok()
}

/// The status and body of `route` of the project, from a new server.
fn get(scratch: &Scratch, route: &str) -> (u16, Value) {
    let server = UiServer::spawn();
    let url = format!(
        "{}/api/projects/{}/{route}",
        server.base_url,
        encode_segment(&scratch.project_dir().display().to_string())
    );
    let response = server.client().get(url).send().expect("request");
    let status = response.status().as_u16();
    (status, response.json().unwrap_or(Value::Null))
}

/// Every route answers the same in every state, from the index, and
/// leaves a fresh index behind.
fn answers_alike(name: &str, route: &str) -> Value {
    let fresh = Scratch::new(&format!("{name}-fresh"));
    project_in(&fresh, State::Fresh);
    let expected = get(&fresh, route);
    assert_eq!(expected.0, 200, "{route}: {}", expected.1);
    for state in [State::Missing, State::Stale, State::Damaged] {
        let scratch = Scratch::new(&format!("{name}-{state:?}"));
        project_in(&scratch, state);
        assert_eq!(get(&scratch, route), expected, "{route}: {state:?}");
        assert!(
            index_is_fresh(&scratch),
            "{route}: {state:?}: the route left the index unusable"
        );
    }
    expected.1
}

#[test]
fn callgraph_resolves_a_name_of_the_second_source_in_every_index_state() {
    let body = answers_alike("callgraph", "callgraph?fn=_two_only&dir=callers");
    assert_eq!(body["function"]["address"], "0x2000", "{body}");
}

#[test]
fn xrefs_to_is_one_row_per_reference_in_every_index_state() {
    let body = answers_alike("xrefs", "xrefs?to=0x2000");
    assert_eq!(body["count"], 2, "{body}");
}

#[test]
fn strings_page_agrees_with_the_index_in_every_index_state() {
    let body = answers_alike("strings", "strings");
    assert_eq!(body["count"], 1, "{body}");
}

#[test]
fn functions_page_rebuilds_the_index() {
    answers_alike("functions", "functions");
}

/// The summary of the decompile route is read from the index, which it
/// brings up to date first.
#[test]
fn summary_rebuilds_the_index() {
    for state in [State::Missing, State::Stale, State::Damaged] {
        let scratch = Scratch::new(&format!("summary-{state:?}"));
        let db = scratch.project_dir().join("project.db");
        let mut store = open_store(&db, Create::New, &meta()).unwrap();
        let one = add_source(&mut store, "one");
        symbol(&mut store, one, 0x1000, "_main");
        match state {
            State::Missing => {}
            State::Stale => {
                let old = {
                    drop(nav::rebuild(&store).unwrap());
                    std::fs::read(nav::nav_path(&store).unwrap()).unwrap()
                };
                damsel_project::put_annotation(
                    &mut store,
                    &ObjectId::new("function", "0x1000"),
                    damsel_project::AnnotationKind::Comment,
                    "seen",
                    "tester",
                )
                .unwrap();
                let file = nav::nav_path(&store).unwrap();
                for suffix in ["-wal", "-shm"] {
                    let mut side = file.clone().into_os_string();
                    side.push(suffix);
                    let _ = std::fs::remove_file(side);
                }
                std::fs::write(&file, old).unwrap();
                assert!(
                    nav::open_fresh(&store).unwrap().is_err(),
                    "the index is stale"
                );
            }
            _ => std::fs::write(nav::nav_path(&store).unwrap(), b"not a database").unwrap(),
        }
        damsel_decomp::summarize_named_indexed(&store, one, "_main").unwrap();
        assert!(
            nav::open_fresh(&store).unwrap().is_ok(),
            "{state:?}: the summary left the index unusable"
        );
    }
}

/// `DAMSEL_NAV_INDEX` unset: an index that cannot be used is an error
/// that names the index, not an answer from the facts. `off` is the
/// explicit way to read the facts.
#[test]
fn an_unusable_index_fails_in_auto_and_off_reads_the_facts() {
    let scratch = Scratch::new("auto");
    project_in(&scratch, State::Missing);
    let dir = scratch.project_dir();
    // A directory where the index file belongs: it can be neither read
    // nor built.
    std::fs::create_dir(dir.join(nav::NAV_FILE)).unwrap();
    let run = |mode: Option<&str>, args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_damsel-cli"));
        match mode {
            Some(mode) => command.env("DAMSEL_NAV_INDEX", mode),
            None => command.env_remove("DAMSEL_NAV_INDEX"),
        };
        command.args(["--format", "json"]).args(args).arg(&dir);
        command.output().expect("run damsel-cli")
    };
    for args in [
        &["functions"][..],
        &["xrefs", "--to", "0x2000"][..],
        &["strings"][..],
    ] {
        let out = run(None, args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{args:?}: answered from the facts");
        assert!(
            stderr.contains("navigation index") && stderr.contains("DAMSEL_NAV_INDEX=off"),
            "{args:?}: {stderr}"
        );
    }
    let out = run(Some("off"), &["functions"]);
    assert!(
        out.status.success(),
        "off: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _: &Path = &dir;
}
