//! How the project routes load the binary of a project (#348).
//!
//! The tests call the routes as the server calls them: one at a time, on
//! one thread. `image::PROJECT_LOADS` counts the loads of that thread.

use super::image::PROJECT_LOADS;
use super::project_images::{MAX_PROJECT_IMAGES, ProjectImages};
use super::{
    AppState, ImageStore, bind_project, project_cfg, project_pseudocode, project_resolve,
    project_strings,
};
use crate::output::{OutputFormat, OutputSettings};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// The state of a server started without `--project`. The tests ask for a
/// binary as soon as they wrote it, so this server keeps the image of a
/// file that changed just now; `project_images` tests that a server does
/// not.
pub(super) fn unbound_state() -> AppState {
    AppState {
        store: Arc::new(ImageStore::new()),
        project: Arc::new(serde_json::Value::Null),
        project_images: Arc::new(ProjectImages::without_settle_time()),
    }
}

fn loads() -> u64 {
    PROJECT_LOADS.with(std::cell::Cell::get)
}

pub(super) fn fixture(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .join("fixtures/bin")
        .join(name);
    std::fs::read(path).expect("read fixture")
}

/// A binary and the project `analyze` made of it, in a scratch directory
/// that is removed when the test ends.
pub(super) struct Project {
    root: PathBuf,
    target: PathBuf,
    pub(super) id: String,
}

impl Project {
    pub(super) fn new(tag: &str, name: &str, bytes: &[u8]) -> Self {
        let root = std::env::temp_dir().join(format!(
            "damsel-ui-project-images-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("scratch directory");
        let target = root.join(name);
        std::fs::write(&target, bytes).expect("write the binary");
        let settings = OutputSettings {
            format: OutputFormat::Json,
            pretty: false,
        };
        crate::commands::analyze::handle_analyze(target.clone(), false, None, &settings)
            .expect("analyze");
        Self {
            id: format!("{}.damsel", target.display()),
            root,
            target,
        }
    }

    fn modified(&self) -> SystemTime {
        std::fs::metadata(&self.target)
            .and_then(|metadata| metadata.modified())
            .expect("modification time")
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn set_modified(path: &std::path::Path, time: SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .and_then(|file| file.set_modified(time))
        .expect("set the modification time");
}

/// The status and the raw body of a route's answer.
pub(super) type Answer = (StatusCode, Vec<u8>);

pub(super) fn answer<R: IntoResponse>(route: impl Future<Output = R>) -> Answer {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let response = route.await.into_response();
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("body");
            (status, body.to_vec())
        })
}

fn resolve(state: &AppState, project: &Project, address: &str) -> Answer {
    let query = HashMap::from([("address".to_string(), address.to_string())]);
    answer(project_resolve(
        State(state.clone()),
        Path(project.id.clone()),
        Query(query),
    ))
}

fn strings(state: &AppState, project: &Project) -> Answer {
    answer(project_strings(
        State(state.clone()),
        Path(project.id.clone()),
        Query(HashMap::new()),
    ))
}

fn pseudocode(state: &AppState, project: &Project, function: &str) -> Answer {
    answer(project_pseudocode(
        State(state.clone()),
        Path((project.id.clone(), function.to_string())),
    ))
}

fn cfg(state: &AppState, project: &Project, function: &str) -> Answer {
    answer(project_cfg(
        State(state.clone()),
        Path((project.id.clone(), function.to_string())),
    ))
}

pub(super) fn text(answer: &Answer) -> &str {
    std::str::from_utf8(&answer.1).expect("utf8 body")
}

/// The four routes that read the binary, each asked once.
fn every_route(state: &AppState, project: &Project, function: &str, address: &str) -> Vec<Answer> {
    let answers = vec![
        resolve(state, project, address),
        pseudocode(state, project, function),
        cfg(state, project, function),
        strings(state, project),
    ];
    for answer in &answers {
        assert_eq!(answer.0, StatusCode::OK, "{}", text(answer));
    }
    answers
}

/// One load of a project's binary serves every route that reads it, and
/// every later request, with the same answers.
#[test]
fn a_second_request_does_not_load_the_binary_again() {
    let state = unbound_state();
    for (name, function, address) in [
        ("arm64-symbolized", "_main", "0x1000004b8"),
        ("elf-x86_64-sample", "sum_to", "0x2012d0"),
    ] {
        let project = Project::new(&format!("warm-{name}"), name, &fixture(name));
        let before = loads();
        let cold = every_route(&state, &project, function, address);
        assert_eq!(loads() - before, 1, "{name}: the first requests");
        let warm = every_route(&state, &project, function, address);
        assert_eq!(loads() - before, 1, "{name}: the second requests");
        assert_eq!(cold, warm, "{name}");
    }
}

const OLD_TEXT: &[u8] = b"hello from damsel elf";
const NEW_TEXT: &[u8] = b"HELLO FROM DAMSEL ELF";

/// `bytes` with the first `from` replaced by `to`, which is as long.
fn patched(bytes: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    let at = bytes
        .windows(from.len())
        .position(|window| window == from)
        .expect("the text is in the file");
    let mut patched = bytes.to_vec();
    patched[at..at + to.len()].copy_from_slice(to);
    patched
}

fn has(answer: &Answer, needle: &[u8]) -> bool {
    text(answer).contains(std::str::from_utf8(needle).expect("utf8"))
}

/// A project whose binary changed is answered from the binary as it is
/// now: after a write in place, after another file took its name, and
/// after it was removed and written again.
#[test]
fn a_changed_file_is_loaded_again_and_the_answer_follows_it() {
    let old = damsel_elf::synth::shared_object();
    let new = patched(&old, OLD_TEXT, NEW_TEXT);
    let project = Project::new("changed", "libfake.so.1", &old);
    let state = unbound_state();
    let an_hour_ago = SystemTime::now() - Duration::from_secs(3600);
    set_modified(&project.target, an_hour_ago);

    let first = strings(&state, &project);
    assert_eq!(first.0, StatusCode::OK);
    assert!(
        has(&first, OLD_TEXT) && !has(&first, NEW_TEXT),
        "{}",
        text(&first)
    );

    // The same length, written in place, with a later modification time.
    let before = loads();
    std::fs::write(&project.target, &new).expect("write in place");
    set_modified(&project.target, an_hour_ago + Duration::from_secs(60));
    let second = strings(&state, &project);
    assert_eq!(loads() - before, 1);
    assert!(
        has(&second, NEW_TEXT) && !has(&second, OLD_TEXT),
        "{}",
        text(&second)
    );

    // Another file takes the name: the same length and the same
    // modification time, so only the file itself tells them apart.
    #[cfg(unix)]
    {
        let before = loads();
        let other = project.root.join("other");
        std::fs::write(&other, &old).expect("write the other file");
        set_modified(&other, project.modified());
        std::fs::rename(&other, &project.target).expect("replace the binary");
        let third = strings(&state, &project);
        assert_eq!(loads() - before, 1);
        assert!(
            has(&third, OLD_TEXT) && !has(&third, NEW_TEXT),
            "{}",
            text(&third)
        );
    }

    // Removed: the answers are those of a server that never loaded it.
    std::fs::remove_file(&project.target).expect("remove the binary");
    let fresh = unbound_state();
    let gone = strings(&state, &project);
    assert_eq!(gone, strings(&fresh, &project));
    assert!(
        !has(&gone, OLD_TEXT) && !has(&gone, NEW_TEXT),
        "{}",
        text(&gone)
    );
    let unresolved = resolve(&state, &project, "0x0");
    assert_eq!(unresolved, resolve(&fresh, &project, "0x0"));
    assert_ne!(unresolved.0, StatusCode::OK, "{}", text(&unresolved));

    // Written again: it is loaded again.
    let before = loads();
    std::fs::write(&project.target, &new).expect("write again");
    let last = strings(&state, &project);
    assert_eq!(loads() - before, 1);
    assert!(has(&last, NEW_TEXT), "{}", text(&last));
}

/// The server keeps `MAX_PROJECT_IMAGES` projects: one more drops the
/// least recently used, which is loaded again when it is asked for.
#[test]
fn the_least_recently_used_project_is_loaded_again() {
    let state = unbound_state();
    let bytes = fixture("elf-x86_64-sample");
    let projects: Vec<Project> = (0..=MAX_PROJECT_IMAGES)
        .map(|n| Project::new(&format!("bound-{n}"), "elf-x86_64-sample", &bytes))
        .collect();
    let ask = |project: &Project| {
        let answer = resolve(&state, project, "0x2012d0");
        assert_eq!(answer.0, StatusCode::OK, "{}", text(&answer));
        answer
    };

    let before = loads();
    let cold: Vec<Answer> = projects.iter().map(ask).collect();
    assert_eq!(loads() - before, projects.len() as u64);
    // Every project but the first is kept.
    let warm: Vec<Answer> = projects.iter().skip(1).map(ask).collect();
    assert_eq!(loads() - before, projects.len() as u64);
    assert_eq!(cold[1..], warm[..]);
    assert_eq!(ask(&projects[0]), cold[0]);
    assert_eq!(loads() - before, projects.len() as u64 + 1);
}

/// A server bound to a project answers that project from the image it
/// loaded when it started: no request loads the binary again, and the
/// answers are those of a server that is not bound.
#[test]
fn a_bound_project_is_answered_from_its_image() {
    for (name, function, address) in [
        ("arm64-symbolized", "_main", "0x1000004b8"),
        ("elf-x86_64-sample", "sum_to", "0x2012d0"),
    ] {
        let mut project = Project::new(&format!("pinned-{name}"), name, &fixture(name));
        let unbound = every_route(&unbound_state(), &project, function, address);

        let store = ImageStore::new();
        let bound = bind_project(&store, std::path::Path::new(&project.id)).expect("bind");
        // The id of a bound project is its full path.
        project.id = bound["id"].as_str().expect("project id").to_string();
        let state = AppState {
            store: Arc::new(store),
            project: Arc::new(bound),
            project_images: Arc::new(ProjectImages::without_settle_time()),
        };
        let before = loads();
        assert_eq!(every_route(&state, &project, function, address), unbound);
        assert_eq!(loads() - before, 0, "{name}");
    }
}
