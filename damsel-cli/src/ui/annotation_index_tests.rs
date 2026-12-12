//! How the routes that disassemble a function treat the annotation index of
//! a Mach-O image (#455).
//!
//! The index is the engine's lookup table of an image's symbols, imports and
//! stubs. A request that rebuilds it costs what the image's size costs, for
//! a function of a few instructions. The tests call the routes as the server
//! calls them: one at a time, on one thread, which
//! `damsel_macho::annotation_index_builds` counts the builds of.

use super::project_image_tests::{Answer, Project, answer, fixture, text, unbound_state};
use super::{
    AppState, ImageStore, ServedImage, bind_project, cfg_image, decompile_image, disassemble_image,
    project_cfg, project_pseudocode,
};
use crate::ui::project_images::ProjectImages;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use damsel_macho::annotation_index_builds;
use std::sync::Arc;

const MACHO: &str = "arm64-symbolized";
const FUNCTION: &str = "_main";
const ADDRESS: &str = "0x1000004b8";

/// Run `request` and count the indexes it built.
fn builds_of(request: impl FnOnce() -> Answer) -> (Answer, u64) {
    let before = annotation_index_builds();
    let answer = request();
    let answer_builds = annotation_index_builds() - before;
    assert_eq!(answer.0, StatusCode::OK, "{}", text(&answer));
    (answer, answer_builds)
}

fn project_requests(state: &AppState, project: &Project) -> Vec<(&'static str, Answer, u64)> {
    let ask = |function: &str| {
        [
            (
                "pseudocode",
                builds_of(|| {
                    answer(project_pseudocode(
                        State(state.clone()),
                        Path((project.id.clone(), function.to_string())),
                    ))
                }),
            ),
            (
                "cfg",
                builds_of(|| {
                    answer(project_cfg(
                        State(state.clone()),
                        Path((project.id.clone(), function.to_string())),
                    ))
                }),
            ),
        ]
    };
    ask(FUNCTION)
        .into_iter()
        .chain(ask(ADDRESS))
        .map(|(route, (answer, builds))| (route, answer, builds))
        .collect()
}

/// An image of the project's binary served as an upload: its id, in a store
/// of a server that is not bound.
fn uploaded(state: &AppState, name: &str) -> String {
    let bytes = fixture(name);
    let digest = state.store.digest(&bytes);
    let len = bytes.len();
    let image = ServedImage::from_bytes(name.to_string(), bytes).expect("load the fixture");
    state.store.insert(image, digest, len).0
}

fn image_request(kind: &str, value: &str) -> axum::Json<super::DisasmApiRequest> {
    axum::Json(
        serde_json::from_value(serde_json::json!({
            "target": { "kind": kind, "value": value },
            "window": { "limit": 24 },
        }))
        .expect("request"),
    )
}

fn image_requests(state: &AppState, image_id: &str) -> Vec<(&'static str, Answer, u64)> {
    let mut out = Vec::new();
    for (kind, value) in [("symbol", FUNCTION), ("address", ADDRESS)] {
        let (body, builds) = builds_of(|| {
            answer(decompile_image(
                State(state.clone()),
                Path(image_id.to_string()),
                image_request(kind, value),
            ))
        });
        out.push(("decompile", body, builds));
        let (body, builds) = builds_of(|| {
            answer(cfg_image(
                State(state.clone()),
                Path(image_id.to_string()),
                image_request(kind, value),
            ))
        });
        out.push(("cfg", body, builds));
        let (body, builds) = builds_of(|| {
            answer(disassemble_image(
                State(state.clone()),
                Path(image_id.to_string()),
                image_request(kind, value),
            ))
        });
        out.push(("disasm", body, builds));
    }
    out
}

/// Every request after the first on a project's image builds no index, and
/// the first builds one.
#[test]
fn a_second_project_request_does_not_build_the_index_again() {
    let state = unbound_state();
    let project = Project::new("index-project", MACHO, &fixture(MACHO));
    let requests = project_requests(&state, &project);
    let builds: Vec<u64> = requests.iter().map(|(_, _, builds)| *builds).collect();
    assert_eq!(
        builds,
        [1, 0, 0, 0],
        "pseudocode and cfg, by name and address"
    );

    // The answers are the same whether the index was built for the request
    // or found.
    let again = project_requests(&state, &project);
    for ((route, answer, _), (_, again, builds)) in requests.iter().zip(&again) {
        assert_eq!(answer, again, "{route}");
        assert_eq!(*builds, 0, "{route}");
    }
}

/// The same for the image of a project the server is bound to, which the
/// server holds for its life.
#[test]
fn a_second_request_on_a_bound_project_does_not_build_the_index_again() {
    let mut project = Project::new("index-bound", MACHO, &fixture(MACHO));
    let store = ImageStore::new();
    let bound = bind_project(&store, std::path::Path::new(&project.id)).expect("bind");
    project.id = bound["id"].as_str().expect("project id").to_string();
    let state = AppState {
        store: Arc::new(store),
        project: Arc::new(bound),
        project_images: Arc::new(ProjectImages::without_settle_time()),
    };
    let builds: Vec<u64> = project_requests(&state, &project)
        .iter()
        .map(|(_, _, builds)| *builds)
        .collect();
    assert_eq!(builds, [1, 0, 0, 0]);
}

/// Every request after the first on an uploaded image builds no index.
#[test]
fn a_second_image_request_does_not_build_the_index_again() {
    let state = unbound_state();
    let image_id = uploaded(&state, MACHO);
    let requests = image_requests(&state, &image_id);
    let builds: Vec<u64> = requests.iter().map(|(_, _, builds)| *builds).collect();
    assert_eq!(
        builds,
        [1, 0, 0, 0, 0, 0],
        "decompile, cfg and disasm, by symbol and by address"
    );
    let again = image_requests(&state, &image_id);
    for ((route, answer, _), (_, again, builds)) in requests.iter().zip(&again) {
        assert_eq!(answer, again, "{route}");
        assert_eq!(*builds, 0, "{route}");
    }
}

/// A store of uploaded images: the fixture, `count` times.
fn store_of(count: usize) -> (super::StoreInner, usize) {
    let bytes = fixture(MACHO);
    let length = bytes.len();
    let mut inner = super::StoreInner::default();
    for at in 0..count {
        let image = ServedImage::from_bytes(MACHO.to_string(), bytes.clone()).expect("load");
        inner.images.insert(
            format!("{at}"),
            super::StoredImage {
                image: Arc::new(image),
                labels: Arc::new(std::sync::OnceLock::new()),
                exports: Arc::new(std::sync::OnceLock::new()),
                call_index: Arc::new(super::call_path::CallState::default()),
                sections: Arc::new(std::sync::OnceLock::new()),
                overview: Arc::new(std::sync::OnceLock::new()),
                origin: None,
                digest: at as u64,
                len: length,
                last_used: at as u64,
            },
        );
        inner.total_bytes += length;
    }
    (inner, length)
}

fn build_tables(inner: &super::StoreInner, id: &str) -> usize {
    let ServedImage::MachO(macho) = &*inner.images[id].image else {
        panic!("a Mach-O image");
    };
    macho.tables();
    inner.images[id].image.index_bytes()
}

/// The lookup tables of an uploaded image count with its file: a request
/// that builds them can push the stored images over the byte bound, and the
/// least recently used one goes. The image the request is for, and the
/// pinned one, stay.
#[test]
fn the_lookup_tables_count_against_the_byte_bound_of_uploads() {
    let (mut inner, length) = store_of(3);
    let tables = build_tables(&inner, "2");
    assert!(tables > 0);
    assert_eq!(inner.counted_bytes(), 3 * length + tables);
    // Three files fit; with the tables of two of them they do not.
    let bound = 3 * length + tables;
    inner.evict_over_bounds("2", bound);
    assert_eq!(inner.images.len(), 3);
    build_tables(&inner, "1");
    inner.evict_over_bounds("2", bound);
    let mut kept: Vec<_> = inner.images.keys().cloned().collect();
    kept.sort();
    assert_eq!(kept, ["1", "2"]);
    assert_eq!(inner.total_bytes, 2 * length);

    // The image of the request stays, though it is over the bound alone.
    inner.evict_over_bounds("2", length);
    assert_eq!(inner.images.keys().cloned().collect::<Vec<_>>(), ["2"]);

    // The pinned image stays, too.
    let (mut inner, length) = store_of(3);
    inner.pinned = Some("0".to_string());
    build_tables(&inner, "0");
    inner.evict_over_bounds("2", length);
    let mut kept: Vec<_> = inner.images.keys().cloned().collect();
    kept.sort();
    assert_eq!(kept, ["0", "2"]);
}

/// An index belongs to its image: a second image builds its own, once.
#[test]
fn each_image_builds_its_own_index_once() {
    let state = unbound_state();
    let first = uploaded(&state, MACHO);
    let second = uploaded(&state, "arm64-symbolized-v2");
    let builds: u64 = [&first, &second, &first, &second]
        .into_iter()
        .flat_map(|image_id| image_requests(&state, image_id))
        .map(|(_, _, builds)| builds)
        .sum();
    assert_eq!(builds, 2);
}

/// The server runs its routes on one thread today. If it ran them on several,
/// requests that ask for the tables of one image at once build them once and
/// all read the same tables.
#[test]
fn requests_that_overlap_build_the_index_once() {
    fn send_and_sync<T: Send + Sync>() {}
    send_and_sync::<ServedImage>();

    let image = Arc::new(
        ServedImage::from_bytes(MACHO.to_string(), fixture(MACHO)).expect("load the fixture"),
    );
    let threads = 8;
    let start = Arc::new(std::sync::Barrier::new(threads));
    let requests: Vec<_> = (0..threads)
        .map(|_| {
            let (image, start) = (Arc::clone(&image), Arc::clone(&start));
            std::thread::spawn(move || {
                let ServedImage::MachO(macho) = &*image else {
                    panic!("a Mach-O image");
                };
                start.wait();
                let before = annotation_index_builds();
                let tables = macho.tables() as *const damsel_macho::AnnotationTables as usize;
                (annotation_index_builds() - before, tables)
            })
        })
        .collect();
    let answers: Vec<(u64, usize)> = requests
        .into_iter()
        .map(|request| request.join().expect("request"))
        .collect();
    assert_eq!(answers.iter().map(|(builds, _)| builds).sum::<u64>(), 1);
    assert!(answers.iter().all(|(_, tables)| *tables == answers[0].1));
}
