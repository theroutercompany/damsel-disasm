//! Bridge contract tests: `refine --llm` against a loopback stub
//! provider, and `frida` against a stub `frida` executable on PATH.
//! No real network service, API key or Frida install is involved.

use assert_cmd::cargo_bin;
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Tells apart scratch directories made in the same clock tick: the
/// clock of some hosts counts only microseconds, and tests run in parallel.
static SCRATCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

/// A per-test directory, removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let seq = SCRATCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "damsel-bridges-{name}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn analyze_fixture(dir: &Path, name: &str) -> PathBuf {
    let target = dir.join(name);
    std::fs::copy(repo_root().join("fixtures/bin").join(name), &target).expect("copy fixture");
    let status = Command::new(cargo_bin!("damsel-cli"))
        .arg("analyze")
        .arg(&target)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("analyze");
    assert!(status.success(), "analyze failed");
    target
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

// ---------------------------------------------------------------------
// Loopback stub provider
// ---------------------------------------------------------------------

/// A stub LLM provider on a free loopback port. It answers every POST
/// with whatever `respond` returns for the request body, records the
/// bodies, and shuts down when dropped.
struct StubProvider {
    address: SocketAddr,
    bodies: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl StubProvider {
    fn start(respond: impl Fn(&str) -> (u16, String) + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback stub");
        let address = listener.local_addr().expect("stub address");
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let bodies = Arc::clone(&bodies);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(mut stream) = stream else { continue };
                    let Some(body) = read_request_body(&mut stream) else {
                        continue;
                    };
                    let (status, reply) = respond(&body);
                    bodies.lock().expect("bodies lock").push(body);
                    let head = format!(
                        "HTTP/1.1 {status} Stub\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        reply.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(reply.as_bytes());
                    let _ = stream.flush();
                }
            })
        };
        Self {
            address,
            bodies,
            stop,
            thread: Some(thread),
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.address)
    }

    fn bodies(&self) -> Vec<String> {
        self.bodies.lock().expect("bodies lock").clone()
    }
}

impl Drop for StubProvider {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop so it sees the stop flag.
        let _ = TcpStream::connect(self.address);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Read one HTTP request and return its body (by Content-Length).
fn read_request_body(stream: &mut TcpStream) -> Option<String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .ok()?;
    let mut data = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        if let Some(position) = data.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
        let size = stream.read(&mut chunk).ok()?;
        if size == 0 {
            return None;
        }
        data.extend_from_slice(&chunk[..size]);
    };
    let head = String::from_utf8_lossy(&data[..header_end]).to_ascii_lowercase();
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    while data.len() < header_end + length {
        let size = stream.read(&mut chunk).ok()?;
        if size == 0 {
            return None;
        }
        data.extend_from_slice(&chunk[..size]);
    }
    Some(String::from_utf8_lossy(&data[header_end..header_end + length]).into_owned())
}

fn openai_completion(text: &str, finish_reason: &str) -> String {
    serde_json::json!({
        "id": "chatcmpl-stub",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": text},
            "finish_reason": finish_reason,
        }]
    })
    .to_string()
}

fn anthropic_completion(text: &str, stop_reason: &str) -> String {
    serde_json::json!({
        "id": "msg_stub",
        "type": "message",
        "role": "assistant",
        "content": [{"type": "text", "text": text}],
        "stop_reason": stop_reason,
    })
    .to_string()
}

/// `damsel refine <target> --llm` pointed at the stub provider.
fn refine_llm(target: &Path, stub: &StubProvider, provider: &str) -> Command {
    let mut command = Command::new(cargo_bin!("damsel-cli"));
    command
        .arg("refine")
        .arg(target)
        .arg("--llm")
        .env("DAMSEL_LLM_API_KEY", "stub-key")
        .env("DAMSEL_LLM_MODEL", "stub-model")
        .env("DAMSEL_LLM_BASE_URL", stub.base_url())
        .env("DAMSEL_LLM_PROVIDER", provider)
        .env_remove("DAMSEL_LLM_BATCH_SIZE");
    command
}

/// The function addresses a request asks about (the JSON context list
/// that follows the instructions in the prompt).
fn prompt_addresses(request_body: &str) -> Vec<String> {
    let body: Value = serde_json::from_str(request_body).expect("request body json");
    let prompt = body["messages"][0]["content"].as_str().expect("prompt");
    let (_, payload) = prompt.split_once("\n\n").expect("context list in prompt");
    let contexts: Value = serde_json::from_str(payload).expect("context list json");
    contexts
        .as_array()
        .expect("context array")
        .iter()
        .map(|context| context["address"].as_str().expect("address").to_string())
        .collect()
}

fn annotation_values(target: &Path) -> Vec<String> {
    let list = Command::new(cargo_bin!("damsel-cli"))
        .arg("annotate")
        .arg(target)
        .arg("--list")
        .arg("--format")
        .arg("json")
        .output()
        .expect("annotate list");
    assert!(list.status.success(), "{}", stderr_of(&list));
    let body: Value = serde_json::from_slice(&list.stdout).expect("annotations json");
    body["annotations"]
        .as_array()
        .expect("annotations")
        .iter()
        .filter_map(|annotation| annotation["value"].as_str().map(ToString::to_string))
        .collect()
}

// ---------------------------------------------------------------------
// refine --llm
// ---------------------------------------------------------------------

/// A provider error whose body has a multi-byte character across the
/// excerpt limit is reported as a typed error, not a crash.
#[test]
fn llm_error_body_multibyte() {
    let scratch = Scratch::new("error-body");
    let target = analyze_fixture(scratch.path(), "arm64-stripped");

    let mut body = String::from(r#"{"error":{"message":""#);
    while body.len() < 299 {
        body.push('x');
    }
    body.push_str("語語語 upstream overloaded\"}}");
    assert!(
        !body.is_char_boundary(300),
        "the excerpt limit must fall inside a multi-byte character"
    );

    let stub = StubProvider::start(move |_| (500, body.clone()));
    let output = refine_llm(&target, &stub, "openai")
        .output()
        .expect("refine --llm");
    let stderr = stderr_of(&output);
    assert_eq!(
        output.status.code(),
        Some(1),
        "a provider error must be a typed error: {stderr}"
    );
    assert!(stderr.contains("refine_error"), "{stderr}");
    assert!(stderr.contains("llm http 500"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert_eq!(stub.bodies().len(), 1, "one request reached the stub");
}

/// A completion that stops before its JSON array is closed is an
/// error. It must not be reported as "0 proposals".
#[test]
fn truncated_completion_is_error() {
    let scratch = Scratch::new("truncated");
    let target = analyze_fixture(scratch.path(), "arm64-stripped");

    // One complete entry for the real stripped function, then the
    // completion is cut off inside the next entry.
    let cut_off = r#"[{"address":"0x1000004a0","name":"add_five_helper","evidence":"leaf arithmetic"},{"address":"0x1000004b"#;
    let cases = [
        ("openai", openai_completion(cut_off, "length")),
        ("anthropic", anthropic_completion(cut_off, "max_tokens")),
    ];
    for (provider, response) in cases {
        let stub = StubProvider::start(move |_| (200, response.clone()));
        let output = refine_llm(&target, &stub, provider)
            .arg("--apply")
            .arg("--format")
            .arg("json")
            .output()
            .expect("refine --llm");
        let stderr = stderr_of(&output);
        assert_eq!(
            output.status.code(),
            Some(1),
            "{provider}: a cut-off completion must be an error, got stdout {} stderr {stderr}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(stderr.contains("refine_error"), "{provider}: {stderr}");
        assert_eq!(stub.bodies().len(), 1, "{provider}: one request");
    }
    assert!(
        annotation_values(&target).is_empty(),
        "nothing is applied from a cut-off completion"
    );
}

/// Contexts go to the provider in bounded batches, not in one request
/// that grows with the number of unnamed functions.
#[test]
fn llm_contexts_are_batched() {
    let scratch = Scratch::new("batched");
    let target = analyze_fixture(scratch.path(), "arm64-stripped");

    // The fixture has one unnamed function. Give two more functions
    // placeholder names (as a name import from another tool does), so
    // that three functions need a name.
    for (function, placeholder) in [
        ("_exported_sum", "sub_100000460"),
        ("_main", "sub_1000004b8"),
    ] {
        let renamed = Command::new(cargo_bin!("damsel-cli"))
            .arg("annotate")
            .arg(&target)
            .arg("--function")
            .arg(function)
            .arg("--rename")
            .arg(placeholder)
            .output()
            .expect("annotate rename");
        assert!(renamed.status.success(), "{}", stderr_of(&renamed));
    }

    let stub = StubProvider::start(|request| {
        let entries: Vec<Value> = prompt_addresses(request)
            .iter()
            .map(|address| {
                serde_json::json!({
                    "address": address,
                    "name": format!("named_{}", address.trim_start_matches("0x")),
                    "evidence": "stub",
                })
            })
            .collect();
        let text = serde_json::to_string(&entries).expect("completion json");
        (200, openai_completion(&text, "stop"))
    });
    let output = refine_llm(&target, &stub, "openai")
        .env("DAMSEL_LLM_BATCH_SIZE", "2")
        .arg("--format")
        .arg("json")
        .output()
        .expect("refine --llm");
    assert!(output.status.success(), "{}", stderr_of(&output));

    let per_request: Vec<Vec<String>> = stub
        .bodies()
        .iter()
        .map(|body| prompt_addresses(body))
        .collect();
    let mut asked: Vec<String> = per_request.iter().flatten().cloned().collect();
    asked.sort();
    assert_eq!(
        asked,
        ["0x100000460", "0x1000004a0", "0x1000004b8"],
        "every unnamed function is asked about exactly once"
    );
    assert!(
        per_request.iter().all(|addresses| addresses.len() <= 2),
        "no request may carry more contexts than the batch bound: {per_request:?}"
    );

    // Proposals from every batch are merged into one report.
    let body: Value = serde_json::from_slice(&output.stdout).expect("refine json");
    assert_eq!(body["proposals"], 3, "{body:#?}");
}

/// The batch bound must be a positive integer.
#[test]
fn llm_batch_size_must_be_positive() {
    let scratch = Scratch::new("batch-size");
    let target = analyze_fixture(scratch.path(), "arm64-stripped");
    let stub = StubProvider::start(|_| (200, openai_completion("[]", "stop")));
    for invalid in ["0", "many"] {
        let output = refine_llm(&target, &stub, "openai")
            .env("DAMSEL_LLM_BATCH_SIZE", invalid)
            .output()
            .expect("refine --llm");
        let stderr = stderr_of(&output);
        assert_eq!(output.status.code(), Some(1), "{invalid}: {stderr}");
        assert!(
            stderr.contains("refine_unconfigured"),
            "{invalid}: {stderr}"
        );
        assert!(
            stderr.contains("DAMSEL_LLM_BATCH_SIZE"),
            "{invalid}: {stderr}"
        );
    }
    assert!(stub.bodies().is_empty(), "no request with an invalid bound");
}

// ---------------------------------------------------------------------
// frida
// ---------------------------------------------------------------------

#[cfg(unix)]
mod frida {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    fn write_executable(path: &Path, text: &str) {
        std::fs::write(path, text).expect("write stub");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .expect("mark stub executable");
    }

    /// PATH with `dir` in front, so the CLI finds the stub tool.
    fn path_with(dir: &Path) -> std::ffi::OsString {
        let mut entries = vec![dir.to_path_buf()];
        if let Some(path) = std::env::var_os("PATH") {
            entries.extend(std::env::split_paths(&path));
        }
        std::env::join_paths(entries).expect("PATH")
    }

    /// Shell fragment that puts the value of `-l` into `$script`.
    const SCRIPT_ARGUMENT: &str = r#"script=
while [ "$#" -gt 0 ]; do
    case "$1" in
        -l) script="$2"; shift 2 ;;
        *) shift ;;
    esac
done
"#;

    fn damsel_frida(target: &Path, stub_dir: &Path) -> Command {
        let mut command = Command::new(cargo_bin!("damsel-cli"));
        command
            .arg("frida")
            .arg(target)
            .env("PATH", path_with(stub_dir));
        command
    }

    /// A stand-in for the Frida runtime: it runs the agent script the
    /// CLI generated, with one fake class, and then calls every hook
    /// the agent installed once.
    const AGENT_HARNESS: &str = r#"
const fs = require("fs");
const vm = require("vm");
const source = fs.readFileSync(process.argv[2], "utf8");
const hooks = [];
function pointer(text, isNull) {
    return { isNull: () => isNull, toString: () => text };
}
const greeter = {
    $className: "Greeter",
    $ownMethods: ["- greet:", "+ shared"],
    "- greet:": { implementation: pointer("0x100", false) },
    "+ shared": { implementation: pointer("0x200", false) },
};
vm.runInNewContext(source, {
    console,
    Process: { enumerateModules: () => [{}, {}] },
    ObjC: { available: true, classes: { Greeter: greeter } },
    Interceptor: { attach: (target, callbacks) => hooks.push(callbacks) },
});
// self, _cmd, then three argument slots.
const args = [
    pointer("0x1", false),
    pointer("0x2", false),
    pointer("0x1000", false),
    pointer("0x0", true),
    pointer("0x3000", false),
];
for (const hook of hooks) hook.onEnter(args);
"#;

    fn node_on_path() -> bool {
        Command::new("node")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
    }

    /// Whether a test that runs the generated agent under Node goes ahead.
    /// Without Node it skips on a developer machine. Under CI a missing
    /// Node fails the test, so a runner image cannot turn it into a pass.
    fn node_test_runs(node_found: bool, ci: bool) -> bool {
        assert!(
            node_found || !ci,
            "node is required under CI: install it in the job that runs this test"
        );
        if !node_found {
            eprintln!("skipping: node not on PATH (needed to run the generated agent)");
        }
        node_found
    }

    #[test]
    fn node_test_skips_without_node_outside_ci() {
        assert!(!node_test_runs(false, false));
        assert!(node_test_runs(true, false));
        assert!(node_test_runs(true, true));
    }

    #[test]
    #[should_panic(expected = "node is required under CI")]
    fn node_test_fails_without_node_under_ci() {
        node_test_runs(false, true);
    }

    /// The arguments the agent prints for a call come back as separate
    /// values.
    #[test]
    fn frida_args_round_trip() {
        if !node_test_runs(node_on_path(), std::env::var_os("CI").is_some()) {
            return;
        }
        let scratch = Scratch::new("frida-args");
        let target = analyze_fixture(scratch.path(), "objc-sample");
        let stubs = scratch.path().join("stubs");
        std::fs::create_dir_all(&stubs).expect("stub dir");
        let harness = stubs.join("harness.js");
        std::fs::write(&harness, AGENT_HARNESS).expect("write harness");
        write_executable(
            &stubs.join("frida"),
            &format!(
                "#!/bin/sh\n{SCRIPT_ARGUMENT}exec node '{}' \"$script\"\n",
                harness.display()
            ),
        );

        let output = damsel_frida(&target, &stubs)
            .arg("--class")
            .arg("Greeter")
            .arg("--format")
            .arg("json")
            .output()
            .expect("frida");
        assert!(output.status.success(), "{}", stderr_of(&output));
        let body: Value = serde_json::from_slice(&output.stdout).expect("frida json");
        let calls = body["calls"].as_array().expect("calls");
        assert_eq!(calls.len(), 2, "{body:#?}");
        assert_eq!(calls[0]["class_name"], "Greeter");
        assert_eq!(calls[0]["method_name"], "greet:");
        assert_eq!(calls[0]["is_class_method"], false);
        assert_eq!(calls[1]["method_name"], "shared");
        assert_eq!(calls[1]["is_class_method"], true);
        for call in calls {
            assert_eq!(
                call["args"],
                serde_json::json!(["0x1000", "NULL", "0x3000"]),
                "each printed argument is one value: {call:#?}"
            );
        }
    }

    /// When the tool fails before the tracer is ready, the command
    /// fails and shows the tool's message.
    #[test]
    fn frida_failure_is_error() {
        let scratch = Scratch::new("frida-failure");
        let target = analyze_fixture(scratch.path(), "objc-sample");
        let stubs = scratch.path().join("stubs");
        std::fs::create_dir_all(&stubs).expect("stub dir");
        write_executable(
            &stubs.join("frida"),
            "#!/bin/sh\necho 'Failed to spawn: unable to find executable' >&2\nexit 1\n",
        );

        let output = damsel_frida(&target, &stubs).output().expect("frida");
        let stderr = stderr_of(&output);
        assert_eq!(
            output.status.code(),
            Some(1),
            "a failed tool run must be an error, got stdout {} stderr {stderr}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(stderr.contains("frida_error"), "{stderr}");
        assert!(stderr.contains("Failed to spawn"), "{stderr}");
    }

    /// A tool run that exits with a failure status after the tracer
    /// reported ready keeps its captured calls.
    #[test]
    fn frida_failure_after_ready_keeps_calls() {
        let scratch = Scratch::new("frida-late-failure");
        let target = analyze_fixture(scratch.path(), "objc-sample");
        let stubs = scratch.path().join("stubs");
        std::fs::create_dir_all(&stubs).expect("stub dir");
        write_executable(
            &stubs.join("frida"),
            "#!/bin/sh\necho 'DAMSEL_FRIDA_MODULES 2'\necho 'DAMSEL_FRIDA_READY 0'\necho 'DAMSEL_FRIDA_CALL Greeter init - 0x1'\nexit 1\n",
        );

        let output = damsel_frida(&target, &stubs)
            .arg("--format")
            .arg("json")
            .output()
            .expect("frida");
        assert!(output.status.success(), "{}", stderr_of(&output));
        let body: Value = serde_json::from_slice(&output.stdout).expect("frida json");
        assert_eq!(body["calls"].as_array().expect("calls").len(), 1);
    }

    fn wait_for(path: &Path, what: &str) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !path.exists() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The agent script is written to a new private file. A link that
    /// already exists in the temporary directory is never written
    /// through.
    #[test]
    fn agent_script_path_not_followed() {
        let scratch = Scratch::new("frida-script");
        let target = analyze_fixture(scratch.path(), "objc-sample");
        let stubs = scratch.path().join("stubs");
        let temp = scratch.path().join("tmp");
        std::fs::create_dir_all(&stubs).expect("stub dir");
        std::fs::create_dir_all(&temp).expect("temp dir");
        let reached = scratch.path().join("tool-check-reached");
        let gate = scratch.path().join("gate");
        let record = scratch.path().join("script-record");
        let bystander = scratch.path().join("bystander.txt");
        std::fs::write(&bystander, "keep").expect("write bystander");

        // The tool check runs before the script is written. This stub
        // holds the CLI there until the test opens the gate.
        write_executable(
            &stubs.join("which"),
            &format!(
                "#!/bin/sh\n: > '{}'\nn=0\nwhile [ ! -e '{}' ] && [ \"$n\" -lt 600 ]; do sleep 0.1; n=$((n + 1)); done\nexit 0\n",
                reached.display(),
                gate.display()
            ),
        );
        // The stub tool records what it was given as the script.
        write_executable(
            &stubs.join("frida"),
            &format!(
                "#!/bin/sh\n{SCRIPT_ARGUMENT}{{ printf '%s\\n' \"$script\"; ls -ld \"$script\"; }} > '{}'\necho 'DAMSEL_FRIDA_READY 0'\n",
                record.display()
            ),
        );

        let child = damsel_frida(&target, &stubs)
            .env("TMPDIR", &temp)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn frida command");
        wait_for(&reached, "the tool check");
        // A link that is already in place in the temporary directory
        // before the script is written.
        let link = temp.join(format!("damsel-frida-agent-{}.js", child.id()));
        std::os::unix::fs::symlink(&bystander, &link).expect("create link");
        std::fs::write(&gate, "").expect("open gate");
        let output = child.wait_with_output().expect("frida command");
        assert!(output.status.success(), "{}", stderr_of(&output));

        assert_eq!(
            std::fs::read_to_string(&bystander).expect("read bystander"),
            "keep",
            "a file behind an existing link must not be written"
        );
        let recorded = std::fs::read_to_string(&record).expect("script record");
        let mut lines = recorded.lines();
        let script_path = PathBuf::from(lines.next().expect("script path"));
        let listing = lines.next().expect("script listing");
        assert_ne!(
            script_path, link,
            "the script path is not the existing link"
        );
        assert!(
            listing.starts_with("-rw-------"),
            "the script is a regular file that only its owner can read: {listing}"
        );
        assert!(
            !script_path.exists(),
            "the script is removed after the run: {}",
            script_path.display()
        );
        assert!(
            link.symlink_metadata().is_ok(),
            "an entry the CLI did not create is left alone"
        );
    }

    /// A stand-in for the Frida runtime that records every class name
    /// the generated agent looks up. Arguments: the agent script, a
    /// JSON list of the class names that exist, and the file that
    /// receives the looked-up names as JSON.
    const CLASS_LOOKUP_HARNESS: &str = r#"
const fs = require("fs");
const vm = require("vm");
const source = fs.readFileSync(process.argv[2], "utf8");
const known = JSON.parse(fs.readFileSync(process.argv[3], "utf8"));
const lookups = [];
const hooks = [];
function pointer(text, isNull) {
    return { isNull: () => isNull, toString: () => text };
}
// No $className: the agent prints the name it holds itself.
const classes = new Proxy({}, {
    get(target, name) {
        if (typeof name !== "string") return undefined;
        lookups.push(name);
        if (!known.includes(name)) return undefined;
        return {
            $ownMethods: ["- greet"],
            "- greet": { implementation: pointer("0x100", false) },
        };
    },
});
try {
    vm.runInNewContext(source, {
        console,
        Process: { enumerateModules: () => [{}, {}] },
        ObjC: { available: true, classes },
        Interceptor: { attach: (target, callbacks) => hooks.push(callbacks) },
    });
} catch (error) {
    console.error("the agent script did not run: " + error);
    process.exit(1);
}
fs.writeFileSync(process.argv[4], JSON.stringify(lookups));
const args = [
    pointer("0x1", false),
    pointer("0x2", false),
    pointer("0x1000", false),
    pointer("0x0", true),
    pointer("0x3000", false),
];
for (const hook of hooks) hook.onEnter(args);
"#;

    /// `--class` values are data for the generated agent: whatever
    /// characters a value holds, the agent looks up exactly that name,
    /// and the trace output names the class unchanged.
    #[test]
    fn class_names_reach_agent_as_data() {
        let node = Command::new("node").arg("--version").output();
        if !node.is_ok_and(|output| output.status.success()) {
            eprintln!("skipping: node not on PATH (needed to run the generated agent)");
            return;
        }
        // Characters that have a meaning in script source. The event
        // line is split on spaces and lines, so the name that is traced
        // has no white space; the second name has, and is only looked up.
        let traced = "Quote\"Back\\slash{brace}'single`tick$";
        let spaced = "two words\nnext line\t{\"key\": [1]}";
        let plain = "Greeter";

        let scratch = Scratch::new("frida-class-data");
        let target = analyze_fixture(scratch.path(), "objc-sample");
        let stubs = scratch.path().join("stubs");
        std::fs::create_dir_all(&stubs).expect("stub dir");
        let harness = stubs.join("harness.js");
        std::fs::write(&harness, CLASS_LOOKUP_HARNESS).expect("write harness");
        let known = scratch.path().join("known-classes.json");
        std::fs::write(
            &known,
            serde_json::to_string(&[traced, plain]).expect("known classes"),
        )
        .expect("write known classes");
        let lookups = scratch.path().join("lookups.json");
        write_executable(
            &stubs.join("frida"),
            &format!(
                "#!/bin/sh\n{SCRIPT_ARGUMENT}exec node '{}' \"$script\" '{}' '{}'\n",
                harness.display(),
                known.display(),
                lookups.display()
            ),
        );

        let output = damsel_frida(&target, &stubs)
            .args(["--class", traced, "--class", spaced, "--class", plain])
            .arg("--format")
            .arg("json")
            .output()
            .expect("frida");
        assert!(
            output.status.success(),
            "the generated agent must run whatever the class names hold: {}",
            stderr_of(&output)
        );
        let looked_up: Vec<String> =
            serde_json::from_slice(&std::fs::read(&lookups).expect("lookup record"))
                .expect("lookup json");
        assert_eq!(
            looked_up,
            [traced, spaced, plain],
            "the agent looks up each value exactly as it was given"
        );
        let body: Value = serde_json::from_slice(&output.stdout).expect("frida json");
        let calls = body["calls"].as_array().expect("calls");
        assert_eq!(calls.len(), 2, "{body:#?}");
        assert_eq!(calls[0]["class_name"], traced);
        assert_eq!(calls[0]["method_name"], "greet");
        assert_eq!(calls[1]["class_name"], plain);
    }

    /// A `damsel frida` run that is held at the point where the CLI has
    /// written the agent script and waits for the stub tool. Dropping
    /// it ends the CLI and the stub, also when a test stops early.
    struct HeldTrace {
        child: std::process::Child,
        /// Written by the stub tool when it runs. The stub stays alive
        /// while this file exists, for at most a minute.
        tool_marker: PathBuf,
        /// Written by the stub tool when it ends.
        tool_finished: PathBuf,
        /// The temporary directory of the CLI.
        temp: PathBuf,
        script_path: PathBuf,
        stderr: PathBuf,
    }

    impl HeldTrace {
        /// Starts the CLI in the new directory `run` and returns when
        /// the stub tool is running. `ignored` names a signal that the
        /// CLI is started with as ignored. `tool_ending` is shell text
        /// that the stub tool runs after it is let go.
        fn start(run: &Path, target: &Path, ignored: Option<&str>, tool_ending: &str) -> Self {
            let stubs = run.join("stubs");
            let temp = run.join("tmp");
            std::fs::create_dir_all(&stubs).expect("stub dir");
            std::fs::create_dir_all(&temp).expect("temp dir");
            let tool_marker = run.join("tool-started");
            let tool_finished = run.join("tool-finished");
            let stderr = run.join("cli-stderr");
            // The marker holds the script path and appears complete, by
            // a rename.
            write_executable(
                &stubs.join("frida"),
                &format!(
                    "#!/bin/sh\n{SCRIPT_ARGUMENT}printf '%s\\n' \"$script\" > '{started}.partial'\nmv '{started}.partial' '{started}'\nn=0\nwhile [ -e '{started}' ] && [ \"$n\" -lt 600 ]; do sleep 0.1; n=$((n + 1)); done\n{tool_ending}: > '{finished}'\n",
                    started = tool_marker.display(),
                    finished = tool_finished.display()
                ),
            );

            let mut command = match ignored {
                None => damsel_frida(target, &stubs),
                // A shell sets the signal to "ignore" and then becomes
                // the CLI, which inherits that.
                Some(signal) => {
                    let mut command = Command::new("sh");
                    command
                        .arg("-c")
                        .arg(format!("trap '' {signal}; exec \"$0\" \"$@\""))
                        .arg(cargo_bin!("damsel-cli"))
                        .arg("frida")
                        .arg(target)
                        .env("PATH", path_with(&stubs));
                    command
                }
            };
            let child = command
                .env("TMPDIR", &temp)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(std::fs::File::create(&stderr).expect("stderr file"))
                .spawn()
                .expect("spawn frida command");
            let mut trace = Self {
                child,
                tool_marker,
                tool_finished,
                temp,
                script_path: PathBuf::new(),
                stderr,
            };
            wait_for(&trace.tool_marker, "the stub tool");
            let recorded = std::fs::read_to_string(&trace.tool_marker).expect("script record");
            trace.script_path = PathBuf::from(recorded.trim_end_matches('\n'));
            assert!(
                trace.script_path.starts_with(&trace.temp) && trace.script_path.is_file(),
                "the script is a file in the temporary directory while the tool runs: {}",
                trace.script_path.display()
            );
            trace
        }

        /// Sends a signal to the CLI.
        fn send(&self, signal: &str) {
            let sent = Command::new("sh")
                .arg("-c")
                .arg(format!("kill -s {signal} {}", self.child.id()))
                .status()
                .expect("send the signal");
            assert!(sent.success(), "send SIG{signal}");
        }

        /// Lets the stub tool go on to its ending.
        fn release_tool(&self) {
            std::fs::remove_file(&self.tool_marker).expect("let the stub tool go");
        }

        /// Waits for the CLI to end, for a bounded time.
        fn wait_for_exit(&mut self) -> std::process::ExitStatus {
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                if let Some(status) = self.child.try_wait().expect("poll the CLI") {
                    return status;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for the CLI to end"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        /// What the CLI left in its temporary directory.
        fn left_in_temp(&self) -> Vec<std::ffi::OsString> {
            std::fs::read_dir(&self.temp)
                .expect("list the temporary directory")
                .map(|entry| entry.expect("entry").file_name())
                .collect()
        }

        fn stderr(&self) -> String {
            std::fs::read_to_string(&self.stderr).unwrap_or_default()
        }
    }

    impl Drop for HeldTrace {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_file(&self.tool_marker);
        }
    }

    /// True when this test process ignores the signal, and with it
    /// every process it starts: a shell that sends the signal to itself
    /// survives only then.
    fn ignored_in_this_environment(signal: &str) -> bool {
        Command::new("sh")
            .arg("-c")
            .arg(format!("kill -s {signal} $$; exit 0"))
            .status()
            .expect("probe the signal")
            .success()
    }

    /// Stops a held trace with the signal. The agent script file must
    /// not outlive the CLI, and the CLI must end by the signal, as it
    /// does without the cleanup: not with an exit code.
    fn signal_removes_script_and_ends_cli(signal: &str, number: i32) {
        use std::os::unix::process::ExitStatusExt;
        if ignored_in_this_environment(signal) {
            eprintln!("skipping: SIG{signal} is ignored in this environment");
            return;
        }
        let scratch = Scratch::new(&format!("frida-sig{}", signal.to_lowercase()));
        let target = analyze_fixture(scratch.path(), "objc-sample");
        let mut trace = HeldTrace::start(&scratch.path().join("run"), &target, None, "");

        trace.send(signal);
        let status = trace.wait_for_exit();

        assert!(
            !trace.script_path.exists(),
            "SIG{signal}: the script file is left behind: {}",
            trace.script_path.display()
        );
        let left = trace.left_in_temp();
        assert!(left.is_empty(), "SIG{signal}: left in place: {left:?}");
        assert_eq!(
            status.signal(),
            Some(number),
            "SIG{signal}: the CLI must end by the signal, not with an exit code: {status:?} {}",
            trace.stderr()
        );

        trace.release_tool();
        wait_for(&trace.tool_finished, "the stub tool to end");
    }

    #[test]
    fn agent_script_removed_on_sigterm() {
        signal_removes_script_and_ends_cli("TERM", 15);
    }

    #[test]
    fn agent_script_removed_on_sigint() {
        signal_removes_script_and_ends_cli("INT", 2);
    }

    #[test]
    fn agent_script_removed_on_sighup() {
        signal_removes_script_and_ends_cli("HUP", 1);
    }

    /// A CLI that was started with SIGINT ignored, as a shell starts a
    /// background job of a script, keeps ignoring it, and so does the
    /// tool it starts. The trace completes and the script file is
    /// removed the normal way.
    #[test]
    fn ignored_sigint_stays_ignored() {
        let scratch = Scratch::new("frida-sigint-ignored");
        let target = analyze_fixture(scratch.path(), "objc-sample");
        // Once it is let go, the stub tool sends SIGINT to itself. It
        // goes on only if it inherited "ignore" through the CLI.
        let mut trace = HeldTrace::start(
            &scratch.path().join("run"),
            &target,
            Some("INT"),
            "kill -s INT $$\necho 'DAMSEL_FRIDA_READY 0'\n",
        );

        trace.send("INT");
        trace.release_tool();
        let status = trace.wait_for_exit();

        assert_eq!(
            status.code(),
            Some(0),
            "an ignored SIGINT must not change the run: {status:?} {}",
            trace.stderr()
        );
        assert!(
            trace.tool_finished.exists(),
            "the tool must survive SIGINT as well"
        );
        assert!(
            !trace.script_path.exists(),
            "the script file is left behind: {}",
            trace.script_path.display()
        );
        let left = trace.left_in_temp();
        assert!(left.is_empty(), "left in place: {left:?}");
    }
}
