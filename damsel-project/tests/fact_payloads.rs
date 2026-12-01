//! Reading one source's fact payloads by kind and payload prefix.

use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, Confidence, Create,
    FactKind, FactProvenance, ObjectId, ProjectId, SourceRecord, StoreHandle, TypedStore,
    open_store,
};

fn store(dir: &std::path::Path) -> (StoreHandle, Vec<i64>) {
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bca"),
        name: "payload-fixture".to_string(),
        analyzer_version: "0.1.0".to_string(),
    };
    let mut store =
        open_store(&dir.join("p.damsel").join("project.db"), Create::New, &meta).unwrap();
    let sources = ["first", "second"]
        .iter()
        .map(|label| {
            store
                .add_source(SourceRecord {
                    source_id: 0,
                    kind: AnalysisSourceKind::MachOImage,
                    label: Some(label.to_string()),
                    content_hash: None,
                    parent_source_id: None,
                    address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
                })
                .unwrap()
        })
        .collect();
    (store, sources)
}

fn put(store: &mut StoreHandle, source_id: i64, object: Option<&str>, kind: &str, payload: &str) {
    store
        .put_fact(AnalysisFact {
            source_id,
            object_id: object.map(|object| ObjectId::parse(object).unwrap()),
            kind: FactKind::new(kind),
            payload: payload.to_string(),
            confidence: Confidence::Strong,
            provenance: FactProvenance::analyzer("xref_v1", "0.1.0"),
        })
        .unwrap();
}

/// What the trait's default implementation returns: a filter over
/// `facts_for_source`.
fn by_filter(store: &StoreHandle, source_id: i64, kind: &str, prefix: &str) -> Vec<String> {
    let mut payloads: Vec<String> = store
        .facts_for_source(source_id)
        .unwrap()
        .into_iter()
        .filter(|fact| fact.kind.as_str() == kind && fact.payload.starts_with(prefix))
        .map(|fact| fact.payload)
        .collect();
    payloads.sort();
    payloads
}

fn sorted(mut payloads: Vec<String>) -> Vec<String> {
    payloads.sort();
    payloads
}

#[test]
fn payloads_by_kind_and_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, sources) = store(dir.path());
    let (first, second) = (sources[0], sources[1]);
    put(
        &mut store,
        first,
        Some("instruction:0x1000"),
        "xref",
        "call|to=function:0x2000",
    );
    put(
        &mut store,
        first,
        Some("instruction:0x1004"),
        "xref",
        "call|to=function:0x2000",
    );
    put(
        &mut store,
        first,
        Some("instruction:0x1008"),
        "xref",
        "call|to=function:0x3000",
    );
    put(
        &mut store,
        first,
        Some("instruction:0x1008"),
        "xref",
        "data|to=data:0x9000",
    );
    put(
        &mut store,
        first,
        Some("instruction:0x100c"),
        "xref",
        "indirect_call|to=register:x8",
    );
    put(&mut store, first, None, "xref", "call|to=function:0x4000");
    put(
        &mut store,
        first,
        Some("function:0x1000"),
        "note",
        "call|to=function:0x5000",
    );
    put(
        &mut store,
        second,
        Some("instruction:0x1000"),
        "xref",
        "call|to=function:0x6000",
    );

    let calls = sorted(
        store
            .fact_payloads(first, "xref", "call|to=function:")
            .unwrap(),
    );
    assert_eq!(
        calls,
        vec![
            "call|to=function:0x2000",
            "call|to=function:0x2000",
            "call|to=function:0x3000",
            "call|to=function:0x4000",
        ]
    );
    assert_eq!(calls, by_filter(&store, first, "xref", "call|to=function:"));
    assert_eq!(
        store.fact_payloads(second, "xref", "call|").unwrap(),
        vec!["call|to=function:0x6000"]
    );
    assert_eq!(store.fact_payloads(first, "xref", "").unwrap().len(), 6);
    assert!(
        store
            .fact_payloads(first, "xref", "nothing")
            .unwrap()
            .is_empty()
    );
    assert!(store.fact_payloads(99, "xref", "call").unwrap().is_empty());
}

/// The prefix is text, not a pattern.
#[test]
fn prefix_is_literal() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, sources) = store(dir.path());
    let source = sources[0];
    for payload in [
        "50%_off",
        "50x_off",
        "50%xoff",
        "Ünï|cödé",
        "Unï|code",
        "CALL|x",
        "call|x",
    ] {
        put(&mut store, source, Some("function:0x1"), "tag", payload);
    }
    for prefix in ["50%", "50%_", "5", "Ünï|", "Ü", "call", "CALL", "_", "%"] {
        assert_eq!(
            sorted(store.fact_payloads(source, "tag", prefix).unwrap()),
            by_filter(&store, source, "tag", prefix),
            "prefix {prefix:?}"
        );
    }
    assert_eq!(
        store.fact_payloads(source, "tag", "50%_").unwrap(),
        vec!["50%_off"]
    );
    assert_eq!(
        store.fact_payloads(source, "tag", "call").unwrap(),
        vec!["call|x"]
    );

    // A NUL in the payload or the prefix is a character like any other.
    put(&mut store, source, Some("function:0x2"), "raw", "a\0b");
    put(&mut store, source, Some("function:0x2"), "raw", "a\0c");
    put(&mut store, source, Some("function:0x2"), "raw", "ab");
    for prefix in ["a", "a\0", "a\0b", "\0"] {
        assert_eq!(
            sorted(store.fact_payloads(source, "raw", prefix).unwrap()),
            by_filter(&store, source, "raw", prefix),
            "prefix {prefix:?}"
        );
    }
    assert_eq!(
        sorted(store.fact_payloads(source, "raw", "a\0").unwrap()),
        vec!["a\0b", "a\0c"]
    );

    // An empty payload has the empty prefix.
    put(&mut store, source, Some("function:0x3"), "blank", "");
    put(&mut store, source, Some("function:0x3"), "blank", "x");
    assert_eq!(
        sorted(store.fact_payloads(source, "blank", "").unwrap()),
        vec!["", "x"]
    );
    assert!(
        store
            .fact_payloads(source, "blank", "y")
            .unwrap()
            .is_empty()
    );
}
