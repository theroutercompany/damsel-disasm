//! Refine contexts, user-type tags, and fuzzy-match pruning.

use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, AnnotationKind,
    Confidence, Create, FactKind, FactProvenance, ObjectId, ProjectId, SourceRecord, StoreHandle,
    TypedStore, list_annotations, open_store, put_annotation,
};
use damsel_recon_catalog::matching::{
    FuzzyMatch, FuzzySignature, match_fuzzy, sequence_similarity, similarity_upper_bound,
};
use damsel_recon_catalog::refine;
use damsel_recon_catalog::types::{StructDecl, StructField, TypeTable};

fn store(dir: &std::path::Path) -> (StoreHandle, i64) {
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc9"),
        name: "recon-fixture".to_string(),
        analyzer_version: "0.1.0".to_string(),
    };
    let db = dir.join("p.damsel").join("project.db");
    let mut store = open_store(&db, Create::New, &meta).unwrap();
    let source = store
        .add_source(SourceRecord {
            source_id: 0,
            kind: AnalysisSourceKind::MachOImage,
            label: Some("image".to_string()),
            content_hash: None,
            parent_source_id: None,
            address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
        })
        .unwrap();
    (store, source)
}

fn put(store: &mut StoreHandle, source_id: i64, object: &str, kind: &str, payload: &str) {
    store
        .put_fact(AnalysisFact {
            source_id,
            object_id: Some(ObjectId::parse(object).unwrap()),
            kind: FactKind::new(kind),
            payload: payload.to_string(),
            confidence: Confidence::Exact,
            provenance: FactProvenance::analyzer("xref_v1", "0.1.0"),
        })
        .unwrap();
}

fn field(offset: u64, type_name: &str, field_name: &str) -> StructField {
    StructField {
        offset,
        type_name: type_name.to_string(),
        field_name: field_name.to_string(),
    }
}

fn tags_on(store: &StoreHandle, object: &str) -> Vec<String> {
    list_annotations(store)
        .unwrap()
        .into_iter()
        .filter(|annotation| annotation.object_id.as_str() == object)
        .map(|annotation| annotation.value)
        .collect()
}

// ---------------------------------------------------------------------------
// Refine
// ---------------------------------------------------------------------------

/// The xref pass stores a call to an imported function as
/// `stub|to=import:NAME` on the calling instruction (next to the plain
/// `call|to=function:<stub address>`), and a reference through an import
/// pointer as `import|to=import:NAME`. Both name the import the function
/// uses. An instruction counts an import once, whichever kinds it carries.
#[test]
fn refine_counts_import_calls() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, source) = store(dir.path());
    put(
        &mut store,
        source,
        "function:0x1000",
        "seed",
        "symbol_table|name=sub_1000|size=0",
    );
    put(
        &mut store,
        source,
        "function:0x1000",
        "function_bound",
        "0x1000-0x1040|stop=return",
    );
    put(&mut store, source, "import:_malloc", "import", "dylib=1");
    put(&mut store, source, "import:_free", "import", "dylib=1");

    for instruction in ["0x1004", "0x1008"] {
        let object = format!("instruction:{instruction}");
        put(
            &mut store,
            source,
            &object,
            "xref",
            "call|to=function:0x3000",
        );
        put(
            &mut store,
            source,
            &object,
            "xref",
            "stub|to=import:_malloc",
        );
    }
    put(
        &mut store,
        source,
        "instruction:0x100c",
        "xref",
        "import|to=import:_free",
    );
    // One instruction, both kinds, one import: counted once.
    put(
        &mut store,
        source,
        "instruction:0x1010",
        "xref",
        "stub|to=import:_malloc",
    );
    put(
        &mut store,
        source,
        "instruction:0x1010",
        "xref",
        "import|to=import:_malloc",
    );
    // Not calls of a named import.
    put(
        &mut store,
        source,
        "instruction:0x1014",
        "xref",
        "stub|to=stub:0x3010",
    );
    put(
        &mut store,
        source,
        "instruction:0x1018",
        "xref",
        "import_binding|to=import:_free",
    );
    put(
        &mut store,
        source,
        "instruction:0x101c",
        "xref",
        "call|to=function:0x2000",
    );
    // Outside every function.
    put(
        &mut store,
        source,
        "instruction:0x5000",
        "xref",
        "stub|to=import:_free",
    );

    let contexts = refine::collect_contexts(&store).unwrap();
    let context = contexts
        .iter()
        .find(|context| context.address == 0x1000)
        .expect("context for 0x1000");
    assert_eq!(
        context.imports,
        vec![("_malloc".to_string(), 3), ("_free".to_string(), 1)]
    );
    assert_eq!(context.string_refs, 0);

    let proposals = refine::propose(&store).unwrap();
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].proposed_name, "fn_1000_calls_malloc");
}

// ---------------------------------------------------------------------------
// User types
// ---------------------------------------------------------------------------

/// A second bind of a register replaces the first one, whichever struct
/// name sorts first, and leaves one tag on the bind object. The same
/// holds for a struct that is declared again.
#[test]
fn rebind_replaces() {
    for (first, second) in [("Alpha", "Zeta"), ("Zeta", "Alpha")] {
        let dir = tempfile::tempdir().unwrap();
        let (mut store, _) = store(dir.path());
        TypeTable::bind(&mut store, "FP", first, "user").unwrap();
        TypeTable::bind(&mut store, "fp", second, "user").unwrap();

        let table = TypeTable::from_store(&store).unwrap();
        assert_eq!(
            table.bindings.get("fp").map(String::as_str),
            Some(second),
            "{first} then {second}"
        );
        assert_eq!(tags_on(&store, "type:bind:fp").len(), 1);

        // Binding the same struct again changes nothing.
        TypeTable::bind(&mut store, "fp", second, "user").unwrap();
        assert_eq!(tags_on(&store, "type:bind:fp").len(), 1);
    }

    for (first, second) in [("u64", "char*"), ("char*", "u64")] {
        let dir = tempfile::tempdir().unwrap();
        let (mut store, _) = store(dir.path());
        for type_name in [first, second] {
            let decl = StructDecl {
                name: "Frame".to_string(),
                fields: vec![field(0x10, type_name, "slot")],
            };
            TypeTable::declare(&mut store, &decl, "user").unwrap();
        }
        let table = TypeTable::from_store(&store).unwrap();
        assert_eq!(table.structs["Frame"].fields[0].type_name, second);
        assert_eq!(tags_on(&store, "type:struct:Frame").len(), 1);
    }
}

/// Replacing a bind leaves the actor's other tags on the object alone.
#[test]
fn rebind_keeps_unrelated_tags() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, _) = store(dir.path());
    let object = ObjectId::new("type", "bind:fp");
    TypeTable::bind(&mut store, "fp", "Alpha", "user").unwrap();
    put_annotation(&mut store, &object, AnnotationKind::Tag, "reviewed", "user").unwrap();
    TypeTable::bind(&mut store, "fp", "Zeta", "user").unwrap();

    let mut tags = tags_on(&store, "type:bind:fp");
    tags.sort();
    assert_eq!(tags.len(), 2, "{tags:?}");
    assert_eq!(tags[1], "reviewed");
    let table = TypeTable::from_store(&store).unwrap();
    assert_eq!(table.bindings.get("fp").map(String::as_str), Some("Zeta"));
}

/// Type and field names keep every character through the payload and
/// through the store, including the ones the old payload used as
/// separators.
#[test]
fn template_type_round_trips() {
    let decl = StructDecl {
        name: "Map<K, V>".to_string(),
        fields: vec![
            field(0x0, "std::pair<int, char*>", "entry"),
            field(0x10, "a|b", "either"),
            field(0x18, "void (*)(int, \"x\")", "call:back"),
            field(0x20, "u64", "plain"),
        ],
    };
    assert_eq!(
        StructDecl::parse_payload(&decl.payload()).as_ref(),
        Some(&decl)
    );

    let dir = tempfile::tempdir().unwrap();
    let (mut store, _) = store(dir.path());
    TypeTable::declare(&mut store, &decl, "user").unwrap();
    TypeTable::bind(&mut store, "x0", "Map<K, V>", "user").unwrap();
    let table = TypeTable::from_store(&store).unwrap();
    assert_eq!(table.structs.get("Map<K, V>"), Some(&decl));
    assert_eq!(
        table.bindings.get("x0").map(String::as_str),
        Some("Map<K, V>")
    );
    assert_eq!(
        table.render_field_access("Map<K, V>", 0x10),
        Some("Map<K, V>->either".to_string())
    );
}

/// Tags written by earlier versions still load.
#[test]
fn earlier_type_payloads_still_load() {
    let legacy = StructDecl::parse_payload("struct|Frame|0x10:u64:x,0x18:char*:name").unwrap();
    assert_eq!(legacy.name, "Frame");
    assert_eq!(
        legacy.fields,
        vec![field(0x10, "u64", "x"), field(0x18, "char*", "name")]
    );
    assert!(StructDecl::parse_payload("rename|to=x").is_none());

    let dir = tempfile::tempdir().unwrap();
    let (mut store, _) = store(dir.path());
    put_annotation(
        &mut store,
        &ObjectId::new("type", "struct:Frame"),
        AnnotationKind::Tag,
        "struct|Frame|0x10:u64:x",
        "user",
    )
    .unwrap();
    put_annotation(
        &mut store,
        &ObjectId::new("type", "bind:fp"),
        AnnotationKind::Tag,
        "bind|reg=fp|struct=Frame",
        "user",
    )
    .unwrap();
    let table = TypeTable::from_store(&store).unwrap();
    assert_eq!(table.structs["Frame"].fields, vec![field(0x10, "u64", "x")]);
    assert_eq!(table.bindings.get("fp").map(String::as_str), Some("Frame"));

    // A new bind replaces the tag an earlier version wrote.
    TypeTable::bind(&mut store, "fp", "Other", "user").unwrap();
    let table = TypeTable::from_store(&store).unwrap();
    assert_eq!(table.bindings.get("fp").map(String::as_str), Some("Other"));
    assert_eq!(tags_on(&store, "type:bind:fp").len(), 1);
}

// ---------------------------------------------------------------------------
// Fuzzy matching
// ---------------------------------------------------------------------------

type Candidate = (u64, usize, FuzzySignature, Option<String>);

/// Deterministic signatures: short alphabets so that pairs share tokens,
/// lengths from empty to a few dozen.
fn candidates(seed: u64, count: usize, base: u64) -> Vec<Candidate> {
    let mut state = seed;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state >> 33
    };
    (0..count)
        .map(|index| {
            let length = (next() % 40) as usize;
            let alphabet = 2 + next() % 6;
            let tokens: Vec<u64> = (0..length).map(|_| next() % alphabet).collect();
            let signature = FuzzySignature {
                instruction_count: tokens.len(),
                tokens,
            };
            (
                base + index as u64 * 0x10,
                length,
                signature,
                Some(format!("f{index}")),
            )
        })
        .collect()
}

/// Scoring every pair, as `match_fuzzy` did before it pruned.
fn score_every_pair(left: &[Candidate], right: &[Candidate], threshold: f64) -> Vec<FuzzyMatch> {
    let mut scored: Vec<(f64, usize, usize)> = Vec::new();
    for (i, (_, _, left_sig, _)) in left.iter().enumerate() {
        for (j, (_, _, right_sig, _)) in right.iter().enumerate() {
            let score = sequence_similarity(left_sig, right_sig);
            if score >= threshold {
                scored.push((score, i, j));
            }
        }
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut left_used = vec![false; left.len()];
    let mut right_used = vec![false; right.len()];
    let mut matches = Vec::new();
    for (score, i, j) in scored {
        if left_used[i] || right_used[j] {
            continue;
        }
        left_used[i] = true;
        right_used[j] = true;
        matches.push(FuzzyMatch {
            left_address: left[i].0,
            right_address: right[j].0,
            right_name: right[j].3.clone(),
            score: (score * 10_000.0).round() / 10_000.0,
            instruction_count: left[i].1,
        });
    }
    matches.sort_by(|a, b| a.left_address.cmp(&b.left_address));
    matches
}

/// The bound used to skip a pair is never below the pair's score, so no
/// pair at or above the threshold is skipped.
#[test]
fn fuzzy_bound_never_below_score() {
    let left = candidates(7, 60, 0x1000);
    let right = candidates(11, 60, 0x9000);
    let mut tight = 0usize;
    for (_, _, a, _) in &left {
        for (_, _, b, _) in &right {
            let score = sequence_similarity(a, b);
            let bound = similarity_upper_bound(a, b);
            assert!(bound >= score, "bound {bound} below score {score}");
            assert!(bound <= 1.0);
            if bound < 0.8 {
                tight += 1;
            }
        }
    }
    // The bound does rule pairs out at a usual threshold.
    assert!(tight > 0);
    let same = &left[1].2;
    assert_eq!(
        similarity_upper_bound(same, same),
        sequence_similarity(same, same)
    );
}

/// Pruned matching returns the pairs and scores of scoring every pair.
#[test]
fn fuzzy_pruning_changes_no_result() {
    let left = candidates(3, 70, 0x1000);
    let right = candidates(5, 70, 0x9000);
    for threshold in [0.0, 0.3, 0.5, 0.8, 0.95, 1.0, 1.1] {
        assert_eq!(
            match_fuzzy(&left, &right, threshold),
            score_every_pair(&left, &right, threshold),
            "threshold {threshold}"
        );
    }
    assert!(match_fuzzy(&left, &[], 0.5).is_empty());
    assert!(match_fuzzy(&[], &right, 0.5).is_empty());
}
