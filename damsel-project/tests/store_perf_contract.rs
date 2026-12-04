//! Function summaries per source, containment in nested bounds, and
//! kind-filtered fact reads.

use damsel_project::nav::{self};
use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, AnnotationKind,
    CallGraph, Confidence, Create, FactKind, FactProvenance, FunctionBounds, ObjectId, ProjectId,
    ProjectStore, SourceRecord, StoreHandle, TypedStore, function_summaries, open_store,
    put_annotation,
};

fn meta() -> AnalysisProjectMeta {
    AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc8"),
        name: "contract-fixture".to_string(),
        analyzer_version: "0.1.0".to_string(),
    }
}

fn store_with_sources(dir: &std::path::Path, labels: &[&str]) -> (StoreHandle, Vec<i64>) {
    let db = dir.join("p.damsel").join("project.db");
    let mut store = open_store(&db, Create::New, &meta()).unwrap();
    let ids = labels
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
    (store, ids)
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

#[test]
fn summaries_per_source() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, sources) = store_with_sources(dir.path(), &["first", "second"]);
    // Two images that both have a function at 0x1000.
    put(
        &mut store,
        sources[0],
        "function:0x1000",
        "seed",
        "symbol_table|name=_first_main|size=0",
    );
    put(
        &mut store,
        sources[1],
        "function:0x1000",
        "seed",
        "symbol_table|name=_second_init|size=0",
    );
    put(
        &mut store,
        sources[1],
        "function:0x1000",
        "seed",
        "function_starts",
    );
    put(
        &mut store,
        sources[1],
        "function:0x2000",
        "seed",
        "entry_point",
    );

    let summaries = function_summaries(&store).unwrap();
    let got: Vec<(u64, i64, Option<&str>, Vec<&str>)> = summaries
        .iter()
        .map(|f| {
            (
                f.address,
                f.source_id,
                f.name.as_deref(),
                f.seeds.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            (
                0x1000,
                sources[0],
                Some("_first_main"),
                vec!["symbol_table"]
            ),
            (
                0x1000,
                sources[1],
                Some("_second_init"),
                vec!["function_starts", "symbol_table"]
            ),
            (0x2000, sources[1], None, vec!["entry_point"]),
        ],
        "one summary per (source, address), ordered by address then source"
    );

    // A rename stored on the first source's function names that one only.
    damsel_project::put_annotation(
        &mut store,
        &ObjectId::parse("function:0x1000").unwrap(),
        damsel_project::AnnotationKind::Rename,
        "renamed_first",
        "alice",
    )
    .unwrap();
    let names: Vec<Option<String>> = function_summaries(&store)
        .unwrap()
        .into_iter()
        .map(|f| f.name)
        .collect();
    assert_eq!(
        names,
        vec![
            Some("renamed_first".to_string()),
            Some("_second_init".to_string()),
            None
        ]
    );

    // The navigation index lists the same rows.
    let (index, _) = nav::open(&store).unwrap();
    let listed: Vec<(u64, i64, Option<String>)> = index
        .functions(None, None, 10)
        .unwrap()
        .into_iter()
        .map(|f| (f.address, f.source_id, f.name))
        .collect();
    assert_eq!(
        listed,
        vec![
            (0x1000, sources[0], Some("renamed_first".to_string())),
            (0x1000, sources[1], Some("_second_init".to_string())),
            (0x2000, sources[1], None),
        ]
    );
    assert_eq!(index.function_count(None).unwrap(), 3);
    // Paging by key steps over the two rows that share an address.
    let first = index.functions(None, None, 1).unwrap();
    let second = index.functions(Some(first[0].cursor()), None, 1).unwrap();
    assert_eq!(
        (second[0].address, second[0].source_id),
        (0x1000, sources[1])
    );
}

#[test]
fn nested_bounds_find_outer_caller() {
    // An inner bound (a cold part split out, or an overlapping recovery)
    // inside an outer one. A call site after the inner bound still
    // belongs to the outer function.
    let bounds = FunctionBounds::new([(0x1000, 0x2000), (0x1100, 0x1200), (0x3000, 0x3100)]);
    assert_eq!(bounds.containing(0x1050), Some(0x1000));
    assert_eq!(
        bounds.containing(0x1150),
        Some(0x1100),
        "the innermost bound wins"
    );
    assert_eq!(
        bounds.containing(0x1800),
        Some(0x1000),
        "past the inner bound"
    );
    assert_eq!(bounds.containing(0x2000), None);
    assert_eq!(bounds.containing(0x2fff), None);
    assert_eq!(bounds.containing(0x30ff), Some(0x3000));
    assert_eq!(bounds.containing(0x10), None);

    let dir = tempfile::tempdir().unwrap();
    let (mut store, sources) = store_with_sources(dir.path(), &["bin"]);
    let source = sources[0];
    for (start, end) in [(0x1000u64, 0x2000u64), (0x1100, 0x1200), (0x3000, 0x3100)] {
        let object = format!("function:{start:#x}");
        put(&mut store, source, &object, "seed", "function_starts");
        put(
            &mut store,
            source,
            &object,
            "function_bound",
            &format!("{start:#x}-{end:#x}|stop=return"),
        );
    }
    put(
        &mut store,
        source,
        "instruction:0x1800",
        "xref",
        "call|to=function:0x3000",
    );
    put(
        &mut store,
        source,
        "instruction:0x1150",
        "xref",
        "call|to=function:0x3000",
    );

    let graph = CallGraph::from_store(&store).unwrap();
    assert_eq!(graph.callers(0x3000), vec![0x1000, 0x1100]);

    let (index, _) = nav::open(&store).unwrap();
    assert_eq!(index.callers(0x3000).unwrap(), vec![0x1000, 0x1100]);
    assert_eq!(index.function_containing(0x1800).unwrap(), Some(0x1000));
    assert_eq!(index.function_containing(0x1150).unwrap(), Some(0x1100));
    assert_eq!(index.function_containing(0x2800).unwrap(), None);
    assert_eq!(index.callees(0x1000).unwrap(), vec![0x3000]);
}

#[test]
fn facts_of_kinds_equals_the_filtered_full_read() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, sources) = store_with_sources(dir.path(), &["first", "second"]);
    for (i, source) in sources.iter().enumerate() {
        for n in 0..20u64 {
            let address = 0x1000 + n * 0x10 + i as u64;
            put(
                &mut store,
                *source,
                &format!("function:{address:#x}"),
                "seed",
                "function_starts",
            );
            put(
                &mut store,
                *source,
                &format!("instruction:{address:#x}"),
                "xref",
                "call|to=function:0x1000",
            );
            put(
                &mut store,
                *source,
                &format!("string:{address:#x}"),
                "string",
                "utf8|len=3",
            );
        }
    }
    store
        .put_fact(AnalysisFact {
            source_id: sources[0],
            object_id: None,
            kind: FactKind::new("project_note"),
            payload: "ingest_complete".to_string(),
            confidence: Confidence::Exact,
            provenance: FactProvenance::analyzer("ingest_v1", "0.1.0"),
        })
        .unwrap();

    let all = store.facts().unwrap();
    for kinds in [
        vec!["seed"],
        vec!["xref", "string"],
        vec!["project_note"],
        vec!["no_such_kind"],
        vec![],
    ] {
        let want: Vec<AnalysisFact> = all
            .iter()
            .filter(|f| kinds.contains(&f.kind.as_str()))
            .cloned()
            .collect();
        assert_eq!(
            store.facts_of_kinds(&kinds).unwrap(),
            want,
            "kinds {kinds:?}"
        );
    }
    let want: Vec<AnalysisFact> = all
        .iter()
        .filter(|f| f.source_id == sources[1])
        .cloned()
        .collect();
    assert_eq!(store.facts_for_source(sources[1]).unwrap(), want);
}

#[test]
fn fact_count_is_the_length_of_the_full_read() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, sources) = store_with_sources(dir.path(), &["first", "second"]);
    let agree = |store: &StoreHandle| {
        let count = store.fact_count().unwrap();
        assert_eq!(count, store.facts().unwrap().len() as u64);
        count
    };
    assert_eq!(agree(&store), 0);
    for (i, source) in sources.iter().enumerate() {
        for n in 0..20u64 {
            let address = 0x1000 + n * 0x10 + i as u64;
            // Two facts on one object, and the same fact written twice.
            let object = format!("function:{address:#x}");
            put(&mut store, *source, &object, "seed", "function_starts");
            put(&mut store, *source, &object, "seed", "function_starts");
            put(&mut store, *source, &object, "seed", "entry_point");
        }
    }
    let with_objects = agree(&store);
    assert!(with_objects >= 80);
    store
        .put_fact(AnalysisFact {
            source_id: sources[0],
            object_id: None,
            kind: FactKind::new("project_note"),
            payload: "ingest_complete".to_string(),
            confidence: Confidence::Exact,
            provenance: FactProvenance::analyzer("ingest_v1", "0.1.0"),
        })
        .unwrap();
    assert_eq!(agree(&store), with_objects + 1);
    put_annotation(
        &mut store,
        &ObjectId::parse("function:0x1000").unwrap(),
        AnnotationKind::Rename,
        "renamed",
        "tester",
    )
    .unwrap();
    let before_batch = agree(&store);
    assert!(before_batch > with_objects + 1);
    // Inside an open batch both see its rows, and after the commit too.
    store.begin_batch().unwrap();
    put(
        &mut store,
        sources[1],
        "string:0x9000",
        "string",
        "utf8|len=3",
    );
    assert_eq!(agree(&store), before_batch + 1);
    store.commit_batch().unwrap();
    assert_eq!(agree(&store), before_batch + 1);
}

#[test]
fn a_rename_stored_on_a_source_without_the_function_still_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, sources) = store_with_sources(dir.path(), &["first", "second"]);
    let (first, second) = (sources[0], sources[1]);
    // The first source knows the address only as a problem; the function
    // and its symbol are in the second.
    put(
        &mut store,
        first,
        "function:0x9900",
        "function_problem",
        "decode",
    );
    put(
        &mut store,
        second,
        "function:0x9900",
        "seed",
        "symbol_table|name=_seeded|size=0",
    );
    drop(nav::open(&store).unwrap());
    // The annotation lands on the lowest source that has the object.
    put_annotation(
        &mut store,
        &ObjectId::parse("function:0x9900").unwrap(),
        AnnotationKind::Rename,
        "renamed",
        "tester",
    )
    .unwrap();

    let summaries = function_summaries(&store).unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].source_id, second);
    assert_eq!(summaries[0].name.as_deref(), Some("renamed"));

    let name = |index: &nav::Nav| index.function_at(0x9900).unwrap().unwrap().name;
    let (index, _) = nav::open(&store).unwrap();
    assert_eq!(
        name(&index).as_deref(),
        Some("renamed"),
        "patched or rebuilt"
    );
    drop(index);
    assert_eq!(
        name(&nav::rebuild(&store).unwrap()).as_deref(),
        Some("renamed")
    );
}
