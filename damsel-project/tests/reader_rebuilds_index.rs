//! A reader of the project never answers from a scan of the facts because
//! the navigation index is missing, stale or damaged: it brings the index
//! up to date and answers from it (issue #572).
//!
//! Each test breaks the index in one of three ways, calls one reader and
//! checks that the index is fresh afterwards.

use damsel_project::nav;
use damsel_project::nav::resolve::{NameSpace, Resolver};
use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, Confidence, Create,
    FactKind, FactProvenance, FunctionLookup, ObjectId, ProjectId, SourceRecord, StoreHandle,
    TypedStore, list_functions, open_store,
};
use std::path::Path;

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

/// Two sources. `_one` is at 0x1000 and `_shared` at 0x2000 in the first;
/// `_two_only` is at 0x2000 too and `_three` at 0x3000 in the second.
fn project(dir: &Path) -> StoreHandle {
    let db = dir.join("p.damsel").join("project.db");
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc9"),
        name: "reader-rebuilds-index".to_string(),
        analyzer_version: "0.1.0".to_string(),
    };
    let mut store = open_store(&db, Create::New, &meta).unwrap();
    let one = add_source(&mut store, "one");
    let two = add_source(&mut store, "two");
    store.begin_batch().unwrap();
    symbol(&mut store, one, 0x1000, "_one");
    symbol(&mut store, one, 0x2000, "_shared");
    symbol(&mut store, two, 0x2000, "_two_only");
    symbol(&mut store, two, 0x3000, "_three");
    store.commit_batch().unwrap();
    store
}

#[derive(Debug, Clone, Copy)]
enum State {
    Missing,
    Stale,
    Damaged,
}

const STATES: [State; 3] = [State::Missing, State::Stale, State::Damaged];

/// A project whose index is in `state`.
fn broken(dir: &Path, state: State) -> StoreHandle {
    let mut store = project(dir);
    match state {
        State::Missing => {}
        State::Stale => {
            drop(nav::rebuild(&store).unwrap());
            // A new source is an event the index does not hold.
            let three = add_source(&mut store, "three");
            symbol(&mut store, three, 0x4000, "_late");
            assert!(nav::open_fresh(&store).unwrap().is_err());
        }
        State::Damaged => {
            std::fs::write(nav::nav_path(&store).unwrap(), b"not a database").unwrap();
        }
    }
    store
}

fn assert_rebuilt(store: &StoreHandle, state: State) {
    assert!(
        nav::open_fresh(store).unwrap().is_ok(),
        "{state:?}: the reader left the index unusable"
    );
}

#[test]
fn function_lookup_rebuilds_the_index_and_reads_no_summaries() {
    for state in STATES {
        let dir = tempfile::tempdir().unwrap();
        let store = broken(dir.path(), state);
        let lookup = FunctionLookup::open(&store).unwrap();
        // A name only the second source has at an address both have.
        assert_eq!(
            lookup.first_named("_two_only").unwrap(),
            Some(0x2000),
            "{state:?}"
        );
        assert_eq!(
            lookup.at_or_before(0x2800).unwrap().unwrap().address,
            0x2000
        );
        assert!(lookup.exists_at(0x3000).unwrap());
        assert!(
            !lookup.loaded_summaries(),
            "{state:?}: the lookup read the facts"
        );
        drop(lookup);
        assert_rebuilt(&store, state);
    }
}

#[test]
fn list_functions_rebuilds_the_index() {
    for state in STATES {
        let dir = tempfile::tempdir().unwrap();
        let store = broken(dir.path(), state);
        let rows = list_functions(&store, None, 10, |_| true).unwrap();
        assert!(rows.len() >= 3, "{state:?}: {rows:?}");
        assert_rebuilt(&store, state);
    }
}

#[test]
fn resolver_open_rebuilds_the_index() {
    for state in STATES {
        let dir = tempfile::tempdir().unwrap();
        let store = broken(dir.path(), state);
        let resolver = Resolver::open(&store).unwrap();
        assert!(resolver.index().is_some(), "{state:?}: no index");
        assert_eq!(
            resolver.resolve("_one", NameSpace::All).unwrap().address,
            Some(0x1000)
        );
        drop(resolver);
        assert_rebuilt(&store, state);
    }
}
