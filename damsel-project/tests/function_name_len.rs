//! `Nav::function_name_len`: the length of a function's name in bytes,
//! asked without reading the name, so that a caller with a budget for
//! names can leave out one that does not fit before it is in memory.

use damsel_project::nav;
use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, Confidence, Create,
    FactKind, FactProvenance, ObjectId, ProjectId, SourceRecord, StoreHandle, TypedStore,
    open_store,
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

/// Three functions: 0x1000 named `abc`, 0x1100 with a name of two
/// characters that take six bytes, 0x1200 without a name.
fn project(dir: &Path) -> StoreHandle {
    let db = dir.join("p.damsel").join("project.db");
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc9"),
        name: "name-len-fixture".to_string(),
        analyzer_version: "0.1.0".to_string(),
    };
    let mut store = open_store(&db, Create::New, &meta).unwrap();
    let source = store
        .add_source(SourceRecord {
            source_id: 0,
            kind: AnalysisSourceKind::MachOImage,
            label: Some("bin".to_string()),
            content_hash: Some("abc".to_string()),
            parent_source_id: None,
            address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
        })
        .unwrap();
    store.begin_batch().unwrap();
    for (start, name) in [
        (0x1000u64, Some("abc")),
        (0x1100, Some("\u{4e2d}\u{6587}")),
        (0x1200, None),
    ] {
        let object = format!("function:{start:#x}");
        put(&mut store, source, &object, "seed", "function_starts");
        if let Some(name) = name {
            put(
                &mut store,
                source,
                &object,
                "seed",
                &format!("symbol_table|name={name}|size=0"),
            );
        }
        let bound = format!("{start:#x}-{:#x}|stop=return", start + 0x80);
        put(&mut store, source, &object, "function_bound", &bound);
    }
    store.commit_batch().unwrap();
    store
}

#[test]
fn the_length_of_a_name_is_in_bytes_and_agrees_with_the_name() {
    let dir = std::env::temp_dir().join(format!("damsel-name-len-{}", std::process::id()));
    let store = project(&dir);
    let (index, _) = nav::open(&store).unwrap();
    for address in [0x1000u64, 0x1100, 0x1200] {
        let whole = index.function_at(address).unwrap().unwrap().name;
        assert_eq!(
            index.function_name_len(address).unwrap(),
            whole.map(|name| name.len() as u64),
            "{address:#x}"
        );
    }
    assert_eq!(index.function_name_len(0x1000).unwrap(), Some(3));
    assert_eq!(index.function_name_len(0x1100).unwrap(), Some(6));
    assert_eq!(index.function_name_len(0x1200).unwrap(), None);
    // No function starts here.
    assert_eq!(index.function_name_len(0x1001).unwrap(), None);
    drop(index);
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Two sources hold a function at one address: the length is the one of
/// the name `function_at` gives, the first source's, also when that
/// source has no name and the next one has.
#[test]
fn two_sources_at_one_address_give_the_length_of_the_name_function_at_gives() {
    let dir = std::env::temp_dir().join(format!("damsel-name-len-two-{}", std::process::id()));
    let mut store = project(&dir);
    let first = 1;
    let second = store
        .add_source(SourceRecord {
            source_id: 0,
            kind: AnalysisSourceKind::MachOImage,
            label: Some("other".to_string()),
            content_hash: Some("def".to_string()),
            parent_source_id: None,
            address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
        })
        .unwrap();
    assert!(second > first, "the second source has the higher id");
    store.begin_batch().unwrap();
    for (start, names) in [
        (0x1300u64, [Some("ab"), Some("abcdef")]),
        (0x1400, [None, Some("named-by-the-second")]),
        (0x1500, [Some("named-by-the-first"), None]),
    ] {
        for (source, name) in [first, second].into_iter().zip(names) {
            let object = format!("function:{start:#x}");
            put(&mut store, source, &object, "seed", "function_starts");
            if let Some(name) = name {
                put(
                    &mut store,
                    source,
                    &object,
                    "seed",
                    &format!("symbol_table|name={name}|size=0"),
                );
            }
            let bound = format!("{start:#x}-{:#x}|stop=return", start + 0x80);
            put(&mut store, source, &object, "function_bound", &bound);
        }
    }
    store.commit_batch().unwrap();
    let (index, _) = nav::open(&store).unwrap();
    for address in [0x1300u64, 0x1400, 0x1500] {
        let whole = index.function_at(address).unwrap().unwrap().name;
        assert_eq!(
            index.function_name_len(address).unwrap(),
            whole.map(|name| name.len() as u64),
            "{address:#x}"
        );
    }
    assert_eq!(index.function_name_len(0x1300).unwrap(), Some(2));
    drop(index);
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
}
