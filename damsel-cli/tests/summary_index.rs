//! A function summary read from the navigation index is the summary
//! read from the facts, for every function of a project.

use assert_cmd::Command;
use damsel_decomp::{SummaryError, summarize_from_index, summarize_named, summarize_named_indexed};
use damsel_project::{
    AnalysisProjectMeta, Create, ProjectId, ProjectStore, StoreHandle, function_summaries,
    open_store,
};
use std::path::{Path, PathBuf};

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

/// A copy of fixture `name` in a directory of its own, analyzed.
fn analyzed(name: &str, tag: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "damsel-summary-index-{tag}-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let target = dir.join(name);
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .join("fixtures/bin")
        .join(name);
    std::fs::copy(fixture, &target).expect("copy fixture");
    damsel().arg("analyze").arg(&target).assert().success();
    let project = dir.join(format!("{name}.damsel"));
    (dir, project)
}

fn open(project: &Path) -> StoreHandle {
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("open"),
        name: String::new(),
        analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    open_store(&project.join("project.db"), Create::Existing, &meta).expect("open project")
}

/// What a summary call answered, in a form that compares.
fn outcome(
    result: Result<damsel_decomp::FunctionSummaryReport, SummaryError>,
) -> Result<damsel_decomp::FunctionSummaryReport, String> {
    result.map_err(|error| format!("{error:?}"))
}

/// Both paths for `selector`; the index must be the one that answers.
fn assert_same(store: &StoreHandle, source: i64, selector: &str) {
    let from_facts = outcome(summarize_named(store, source, selector));
    let from_index = summarize_from_index(store, source, selector)
        .expect("read index")
        .unwrap_or_else(|| panic!("the index did not answer for {selector}"));
    assert_eq!(outcome(from_index), from_facts, "{selector}");
}

/// Every function by address and by name, and selectors that name none.
fn assert_project_same(project: &Path) -> usize {
    let store = open(project);
    let source = store.sources().unwrap()[0].source_id;
    let functions = function_summaries(&store).unwrap();
    assert!(!functions.is_empty());
    let mut with_evidence = 0;
    for function in &functions {
        let by_address = format!("{:#x}", function.address);
        assert_same(&store, source, &by_address);
        if let Some(name) = &function.name {
            assert_same(&store, source, name);
        }
        let report = summarize_named(&store, source, &by_address).unwrap();
        with_evidence += usize::from(!report.calls.is_empty());
    }
    for selector in [
        "no_such_function",
        "",
        "0x",
        "0xzz",
        "0x1",
        "0xffffffffffffffff",
    ] {
        assert_same(&store, source, selector);
    }
    with_evidence
}

#[test]
fn indexed_summary_equals_the_summary_from_the_facts() {
    for name in [
        "arm64-symbolized",
        "arm64-stripped",
        "objc-sample",
        "swift-sample",
        "import-rich",
        "elf-aarch64-sample",
        "elf-x86_64-sample",
    ] {
        let (dir, project) = analyzed(name, "same");
        let with_evidence = assert_project_same(&project);
        // The comparison is of summaries that hold something.
        assert!(with_evidence > 0, "{name}: no function with a reference");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn renamed_and_duplicate_names_answer_the_same() {
    let (dir, project) = analyzed("arm64-symbolized", "rename");
    let (first, second) = {
        let store = open(&project);
        let functions = function_summaries(&store).unwrap();
        (functions[0].address, functions[1].address)
    };
    for address in [first, second] {
        damsel()
            .arg("annotate")
            .arg(&project)
            .arg("--function")
            .arg(format!("{address:#x}"))
            .arg("--rename")
            .arg("twice_used")
            .assert()
            .success();
    }
    damsel().arg("index").arg(&project).assert().success();
    let store = open(&project);
    let source = store.sources().unwrap()[0].source_id;
    // Two functions carry the name: both paths call it ambiguous.
    assert!(matches!(
        summarize_named(&store, source, "twice_used"),
        Err(SummaryError::AmbiguousName(_))
    ));
    assert_same(&store, source, "twice_used");
    assert_project_same(&project);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn without_a_fresh_index_the_summary_builds_it() {
    let (dir, project) = analyzed("arm64-symbolized", "stale");
    std::fs::remove_file(project.join("nav.db")).expect("the index file");
    let store = open(&project);
    let source = store.sources().unwrap()[0].source_id;
    let address = format!("{:#x}", function_summaries(&store).unwrap()[0].address);
    assert!(
        damsel_project::nav::open_fresh(&store).unwrap().is_err(),
        "the index is gone"
    );
    // The index answers, built first; it is not read around.
    assert!(
        summarize_from_index(&store, source, &address)
            .unwrap()
            .is_some()
    );
    assert!(damsel_project::nav::open_fresh(&store).unwrap().is_ok());
    assert_eq!(
        outcome(summarize_named_indexed(&store, source, &address)),
        outcome(summarize_named(&store, source, &address))
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn problems_of_the_function_are_in_both_answers() {
    use damsel_project::{
        AnalysisFact, Confidence, FactKind, FactProvenance, ObjectId, TypedStore,
    };

    let (dir, project) = analyzed("arm64-symbolized", "problems");
    let (address, other, source) = {
        let mut store = open(&project);
        let source = store.sources().unwrap()[0].source_id;
        let functions = function_summaries(&store).unwrap();
        let (address, other) = (functions[0].address, functions[1].address);
        for (function, payload) in [
            (address, "overlap|function:0x1|0x1-0x2"),
            (address, "a second problem"),
            (other, "a problem of another function"),
        ] {
            store
                .put_fact(AnalysisFact {
                    source_id: source,
                    object_id: Some(ObjectId::new("function", format!("{function:#x}"))),
                    kind: FactKind::new("function_problem"),
                    payload: payload.to_string(),
                    confidence: Confidence::Ambiguous,
                    provenance: FactProvenance::analyzer("test", env!("CARGO_PKG_VERSION")),
                })
                .unwrap();
        }
        (address, other, source)
    };
    damsel().arg("index").arg(&project).assert().success();
    let store = open(&project);
    for (function, count) in [(address, 2), (other, 1)] {
        let selector = format!("{function:#x}");
        let report = summarize_from_index(&store, source, &selector)
            .unwrap()
            .expect("the index answers")
            .unwrap();
        assert_eq!(report.problems.len(), count, "{:?}", report.problems);
        assert_same(&store, source, &selector);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A function can have several bound facts. The summary from the facts
/// reports the first in fact order, and so does the one from the index,
/// whose function row shows the widest.
#[test]
fn of_several_bounds_both_answers_report_the_same_one() {
    use damsel_project::{
        AnalysisFact, Confidence, FactKind, FactProvenance, ObjectId, TypedStore,
    };

    let (dir, project) = analyzed("arm64-symbolized", "bounds");
    let (address, source, first) = {
        let mut store = open(&project);
        let source = store.sources().unwrap()[0].source_id;
        let (address, bound) = function_summaries(&store)
            .unwrap()
            .into_iter()
            .find_map(|function| {
                let object = ObjectId::new("function", format!("{:#x}", function.address));
                let bounds = store
                    .facts_of_object(source, &object, "function_bound")
                    .unwrap();
                Some((function.address, bounds.into_iter().next()?.payload))
            })
            .expect("a function with a bound");
        // One bound of four bytes and one that is the widest by far.
        let narrow = format!("{address:#x}-{:#x}|stop=test", address + 4);
        let wide = format!("{address:#x}-{:#x}|stop=test", address + 0x10000);
        for payload in [&wide, &narrow] {
            store
                .put_fact(AnalysisFact {
                    source_id: source,
                    object_id: Some(ObjectId::new("function", format!("{address:#x}"))),
                    kind: FactKind::new("function_bound"),
                    payload: payload.clone(),
                    confidence: Confidence::Ambiguous,
                    provenance: FactProvenance::analyzer("test", env!("CARGO_PKG_VERSION")),
                })
                .unwrap();
        }
        let first = [bound, narrow, wide.clone()].into_iter().min().unwrap();
        assert_ne!(first, wide);
        (address, source, first)
    };
    damsel().arg("index").arg(&project).assert().success();
    let store = open(&project);
    let selector = format!("{address:#x}");
    let report = summarize_from_index(&store, source, &selector)
        .unwrap()
        .expect("the index answers")
        .unwrap();
    assert_eq!(report.bound.as_deref(), Some(first.as_str()));
    assert_same(&store, source, &selector);
    let _ = std::fs::remove_dir_all(dir);
}
