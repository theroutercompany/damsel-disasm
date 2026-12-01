//! The grouped xref pass and the pipeline against the passes as they
//! were before: decode every chunk, then write. Small chunk caps and
//! group sizes make the fixtures span many chunks and groups.

use super::recovery::{
    FunctionBound, RecoveryError, RecoveryOutcome, Tuning, harvest_xrefs_and_recover_tuned,
    recover_bound, recover_functions_tuned, recovery_request,
};
use super::xrefs::{XrefError, XrefOutcome, classify_reference, harvest_xrefs_tuned};
use crate::disasm::{AnnotationIndex, disassemble_v2_with_index};
use crate::{ingest_binary_image, load};
use damsel_core::{DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2, DisassemblyTarget};
use damsel_project::{
    AnalysisFact, AnalysisProjectMeta, Confidence, Create, FactKind, FactProvenance, ObjectId,
    ProjectId, StoreHandle, TypedStore, function_summaries, open_store,
};
use rayon::prelude::*;
use std::path::{Path, PathBuf};

const VERSION: &str = "0.1.0";
const XREF_PASS: &str = "xref_v1";
const RECOVERY_PASS: &str = "recovery_v1";

// ---------------------------------------------------------------------------
// The passes before the pipeline, with the chunk cap as a parameter.
// ---------------------------------------------------------------------------

fn old_harvest_xrefs(
    cap: u64,
    store: &mut impl TypedStore,
    image: &damsel_core::BinaryImage,
    source_id: i64,
    function_addresses: &[u64],
    analyzer_version: &str,
) -> Result<XrefOutcome, XrefError> {
    let mut addresses: Vec<u64> = function_addresses.to_vec();
    addresses.sort_unstable();
    addresses.dedup();

    let executable_ranges: Vec<(u64, u64)> = image
        .sections()
        .iter()
        .filter(|s| s.executable && s.size > 0)
        .map(|s| (s.address, s.address.saturating_add(s.size)))
        .collect();

    let provenance = FactProvenance::analyzer(XREF_PASS, analyzer_version);
    let annotation_index = AnnotationIndex::build(image);
    let mut outcome = XrefOutcome {
        function_windows: 0,
        instructions: 0,
        xref_count: 0,
    };

    // Plan chunks, decode them in parallel, emit facts serially in chunk
    // order — fact order (and therefore canonical exports) stays identical
    // to the serial pass while the decode work spreads across cores.
    let mut chunks: Vec<(u64, u64, usize)> = Vec::new();
    let mut index = 0usize;
    while index < addresses.len() {
        let address = addresses[index];
        // Window end: next seed, else the end of the containing section.
        let Some(&(_start, section_end)) = executable_ranges
            .iter()
            .find(|(start, end)| address >= *start && address < *end)
        else {
            index += 1;
            continue;
        };

        // Merge following in-section seeds into one decode chunk while the
        // chunk stays within the byte cap.
        let mut next = index + 1;
        while next < addresses.len() {
            let candidate = addresses[next];
            if candidate <= address || candidate > section_end {
                break;
            }
            if candidate - address > cap {
                break;
            }
            next += 1;
        }
        let end = addresses
            .get(next)
            .copied()
            .filter(|next_address| *next_address > address && *next_address <= section_end)
            .unwrap_or(section_end);
        chunks.push((address, end, next - index));
        index = next;
    }

    let decoded: Vec<damsel_core::DisassemblyResultV2> = chunks
        .par_iter()
        .map(|&(address, end, _window_count)| {
            let request = DisassemblyRequestV2 {
                target: DisassemblyTarget::Address(address),
                range: Some(address..end),
                limit: DisassemblyLimit::Unlimited,
                options: DisassemblyOptions {
                    include_annotations: true,
                    include_value_flow: true,
                },
            };
            disassemble_v2_with_index(image, &annotation_index, &request)
        })
        .collect::<Result<Vec<_>, _>>()?;

    for (&(_address, _end, window_count), result) in chunks.iter().zip(&decoded) {
        outcome.function_windows += window_count;
        outcome.instructions += result.instructions.len();
        for instruction in &result.instructions {
            let mut emitted_here = 0usize;
            for reference in &instruction.references {
                let Some((kind, target_object)) = classify_reference(reference) else {
                    continue;
                };
                let object = ObjectId::new("instruction", format!("{:#x}", instruction.address));
                let payload = format!("{kind}|to={target_object}");
                store.put_fact(AnalysisFact {
                    source_id,
                    object_id: Some(object),
                    kind: FactKind::new("xref"),
                    payload,
                    confidence: Confidence::Strong,
                    provenance: provenance.clone(),
                })?;
                emitted_here += 1;
            }
            outcome.xref_count += emitted_here;
        }
    }
    Ok(outcome)
}

fn old_recover_functions(
    cap: u64,
    store: &mut impl TypedStore,
    image: &damsel_core::BinaryImage,
    source_id: i64,
    seed_addresses: &[u64],
    analyzer_version: &str,
) -> Result<RecoveryOutcome, RecoveryError> {
    let mut seeds: Vec<u64> = seed_addresses.to_vec();
    seeds.sort_unstable();
    seeds.dedup();

    let executable_ranges: Vec<(u64, u64)> = image
        .sections()
        .iter()
        .filter(|s| s.executable && s.size > 0)
        .map(|s| (s.address, s.address.saturating_add(s.size)))
        .collect();
    // Stub sections (Mach-O `__stubs`/`__stub_helpers`; ELF PLT in Wave 5)
    // are not functions — rank-6 candidates inside them are skipped.
    let stub_ranges: Vec<(u64, u64)> = image
        .sections()
        .iter()
        .filter(|s| s.executable && s.size > 0 && s.name.to_ascii_lowercase().contains("stub"))
        .map(|s| (s.address, s.address.saturating_add(s.size)))
        .collect();
    let in_stub = |address: u64| {
        stub_ranges
            .iter()
            .any(|(start, end)| address >= *start && address < *end)
    };
    let section_end = |address: u64| {
        executable_ranges
            .iter()
            .find(|(start, end)| address >= *start && address < *end)
            .map(|&(_, end)| end)
    };

    let provenance = FactProvenance::analyzer(RECOVERY_PASS, analyzer_version);
    let annotation_index = AnnotationIndex::build(image);
    let mut outcome = RecoveryOutcome {
        bounds: 0,
        rank6_seeded: 0,
        problems: 0,
    };

    // Rank-6 discovery: observed call targets from prior xref facts.
    let mut call_targets: Vec<u64> = Vec::new();
    for fact in store.facts_for_source(source_id)? {
        if fact.kind.as_str() != "xref" {
            continue;
        }
        if let Some(target) = fact.payload.strip_prefix("call|to=function:") {
            if let Ok(address) = u64::from_str_radix(target.trim_start_matches("0x"), 16) {
                call_targets.push(address);
            }
        }
    }
    call_targets.sort_unstable();
    call_targets.dedup();

    let mut all_work: Vec<(u64, bool)> = seeds.iter().map(|&a| (a, false)).collect();
    for target in call_targets {
        if !seeds.contains(&target) && section_end(target).is_some() && !in_stub(target) {
            all_work.push((target, true));
        }
    }
    all_work.sort();

    // Same batching strategy as the xref pass: decode merged chunks once
    // instead of building a capstone instance per seed. If a chunk decode
    // stops before covering a seed (invalid bytes in text), fall back to a
    // per-window decode for the uncovered items. Chunks decode in
    // parallel; facts emit serially in chunk order so bound order (and
    // canonical exports) match the serial pass exactly.
    let mut chunks: Vec<(u64, u64, u64, usize, usize)> = Vec::new();
    let mut index = 0usize;
    while index < all_work.len() {
        let address = all_work[index].0;
        let Some(hard_end) = section_end(address) else {
            index += 1;
            continue;
        };

        let mut next = index + 1;
        while next < all_work.len() {
            let candidate = all_work[next].0;
            if candidate <= address || candidate > hard_end {
                break;
            }
            if candidate - address > cap {
                break;
            }
            next += 1;
        }
        let chunk_end = all_work
            .get(next)
            .map(|&(a, _)| a)
            .filter(|end| *end > address && *end <= hard_end)
            .unwrap_or(hard_end);
        chunks.push((address, chunk_end, hard_end, index, next));
        index = next;
    }

    let chunk_bounds: Vec<Vec<FunctionBound>> = chunks
        .par_iter()
        .map(|&(address, chunk_end, hard_end, k_start, k_end)| {
            let chunk = disassemble_v2_with_index(
                image,
                &annotation_index,
                &recovery_request(address, chunk_end),
            )
            .ok();
            let chunk_covers_start = chunk.as_ref().is_some_and(|result| {
                result
                    .instructions
                    .first()
                    .is_some_and(|instruction| instruction.address <= address)
            });

            let mut local: Vec<FunctionBound> = Vec::new();
            for k in k_start..k_end {
                let (start, is_rank6) = all_work[k];
                let window_end = all_work
                    .get(k + 1)
                    .map(|&(a, _)| a)
                    .filter(|end| *end > start && *end <= hard_end)
                    .unwrap_or(hard_end);

                let decoded = if chunk_covers_start {
                    chunk.as_ref()
                } else {
                    None
                };
                let fallback;
                let result = match decoded {
                    Some(result) => result,
                    None => {
                        fallback = disassemble_v2_with_index(
                            image,
                            &annotation_index,
                            &recovery_request(start, window_end),
                        )
                        .ok();
                        let Some(result) = fallback.as_ref() else {
                            continue;
                        };
                        result
                    }
                };
                if result.instructions.is_empty() {
                    continue;
                }

                local.push(recover_bound(
                    &result.instructions,
                    start,
                    window_end,
                    hard_end,
                    is_rank6,
                ));
            }
            local
        })
        .collect();
    let bounds: Vec<FunctionBound> = chunk_bounds.into_iter().flatten().collect();

    // Persist facts + overlap problems.
    for index in 1..bounds.len() {
        let window = bounds[index];
        let previous = bounds[index - 1];
        if previous.end > window.start {
            for function in [previous, window] {
                let object = ObjectId::new("function", format!("{:#x}", function.start));
                store.put_fact(AnalysisFact {
                    source_id,
                    object_id: Some(object),
                    kind: FactKind::new("function_problem"),
                    payload: format!(
                        "overlap|function:{:#x}|{:#x}-{:#x}",
                        window.start, previous.start, previous.end
                    ),
                    confidence: Confidence::Ambiguous,
                    provenance: provenance.clone(),
                })?;
                outcome.problems += 1;
            }
        }
    }
    for bound in &bounds {
        let object = ObjectId::new("function", format!("{:#x}", bound.start));
        store.put_fact(AnalysisFact {
            source_id,
            object_id: Some(object.clone()),
            kind: FactKind::new("function_bound"),
            payload: format!(
                "{:#x}-{:#x}|stop={}",
                bound.start, bound.end, bound.stop_reason
            ),
            confidence: if bound.rank6 {
                Confidence::Inferred
            } else {
                Confidence::Strong
            },
            provenance: provenance.clone(),
        })?;
        outcome.bounds += 1;
        if bound.rank6 {
            store.put_fact(AnalysisFact {
                source_id,
                object_id: Some(object),
                kind: FactKind::new("seed"),
                payload: "call_target".to_string(),
                confidence: Confidence::Strong,
                provenance: provenance.clone(),
            })?;
            outcome.rank6_seeded += 1;
        }
    }

    Ok(outcome)
}

// ---------------------------------------------------------------------------
// Comparison
// ---------------------------------------------------------------------------

fn fixture_paths() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin");
    let mut paths = Vec::new();
    for directory in [root.clone(), root.join("adversarial")] {
        for entry in std::fs::read_dir(&directory).expect("read fixture directory") {
            let path = entry.expect("fixture directory entry").path();
            if path.is_file() {
                paths.push(path);
            }
        }
    }
    paths.sort();
    paths
}

type Row = (
    i64,
    i64,
    Option<i64>,
    String,
    String,
    String,
    String,
    String,
);

/// The rows of `facts` in the order they were written.
fn fact_rows(db: &Path) -> Vec<Row> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT fact_id, source_id, object_id, kind, payload, confidence,
                    provenance_pass, analyzer_version
             FROM facts ORDER BY fact_id",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            ))
        })
        .unwrap();
    rows.map(Result::unwrap).collect()
}

struct Project {
    _dir: tempfile::TempDir,
    db: PathBuf,
    store: StoreHandle,
    source_id: i64,
    seeds: Vec<u64>,
}

fn project(image: &damsel_core::BinaryImage, earlier_call_target: Option<u64>) -> Option<Project> {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("project.db");
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("00000000-pipeline-unit-0000000001"),
        name: "pipeline-unit".to_string(),
        analyzer_version: VERSION.to_string(),
    };
    let mut store = open_store(&db, Create::New, &meta).unwrap();
    let outcome = ingest_binary_image(&mut store, image, VERSION).ok()?;
    let seeds = function_summaries(&store)
        .unwrap()
        .iter()
        .map(|function| function.address)
        .collect();
    if let Some(target) = earlier_call_target {
        store
            .put_fact(AnalysisFact {
                source_id: outcome.source_id,
                object_id: Some(ObjectId::new("instruction", "0x1".to_string())),
                kind: FactKind::new("xref"),
                payload: format!("call|to=function:{target:#x}"),
                confidence: Confidence::Strong,
                provenance: FactProvenance::analyzer(XREF_PASS, VERSION),
            })
            .unwrap();
    }
    Some(Project {
        _dir: dir,
        db,
        store,
        source_id: outcome.source_id,
        seeds,
    })
}

/// Seed subsets that leave call targets unseeded (rank-6 work) and move
/// the chunk boundaries.
fn seed_subsets(seeds: &[u64]) -> Vec<Vec<u64>> {
    vec![
        seeds.to_vec(),
        seeds.iter().copied().take(1).collect(),
        seeds.iter().copied().step_by(2).collect(),
        seeds.iter().copied().skip(1).step_by(3).collect(),
        Vec::new(),
    ]
}

#[derive(Default)]
struct Seen {
    comparisons: usize,
    most_chunk_groups: usize,
    rank6: usize,
    xrefs: usize,
}

fn compare_one(
    image: &damsel_core::BinaryImage,
    subset: usize,
    earlier: bool,
    tuning: Tuning,
    seen: &mut Seen,
) {
    let Some(probe) = project(image, None) else {
        return;
    };
    let seeds = seed_subsets(&probe.seeds).swap_remove(subset);
    // A call target stored by an earlier run: an executable address that
    // is no seed.
    let earlier_target = earlier
        .then(|| {
            image
                .sections()
                .iter()
                .filter(|section| section.executable && section.size >= 8)
                .map(|section| section.address + 4)
                .find(|address| !seeds.contains(address))
        })
        .flatten();
    drop(probe);

    let mut old = project(image, earlier_target).unwrap();
    let old_xrefs = old_harvest_xrefs(
        tuning.chunk_bytes,
        &mut old.store,
        image,
        old.source_id,
        &seeds,
        VERSION,
    );
    let old_recovery = old_recover_functions(
        tuning.recovery_chunk_bytes,
        &mut old.store,
        image,
        old.source_id,
        &seeds,
        VERSION,
    );

    let mut two = project(image, earlier_target).unwrap();
    let two_xrefs = harvest_xrefs_tuned(
        &mut two.store,
        image,
        two.source_id,
        &seeds,
        VERSION,
        tuning,
    );
    let two_recovery = recover_functions_tuned(
        &mut two.store,
        image,
        two.source_id,
        &seeds,
        VERSION,
        tuning,
    );

    let mut one = project(image, earlier_target).unwrap();
    let both = harvest_xrefs_and_recover_tuned(
        &mut one.store,
        image,
        one.source_id,
        &seeds,
        VERSION,
        tuning,
    );

    let (Ok(old_xrefs), Ok(old_recovery)) = (old_xrefs, old_recovery) else {
        assert!(two_xrefs.is_err() || two_recovery.is_err());
        assert!(both.is_err());
        return;
    };
    assert_eq!(two_xrefs.unwrap(), old_xrefs);
    assert_eq!(two_recovery.unwrap(), old_recovery);
    assert_eq!(both.unwrap(), (old_xrefs, old_recovery));
    drop((old.store, two.store, one.store));
    let rows = fact_rows(&old.db);
    assert_eq!(fact_rows(&two.db), rows, "two passes, {tuning:?}");
    assert_eq!(fact_rows(&one.db), rows, "pipeline, {tuning:?}");

    let chunks = super::xrefs::plan_chunks(image, &seeds, tuning.chunk_bytes).len();
    seen.comparisons += 1;
    seen.most_chunk_groups = seen
        .most_chunk_groups
        .max(chunks.div_ceil(tuning.group_size));
    seen.rank6 += old_recovery.rank6_seeded;
    seen.xrefs += old_xrefs.xref_count;
}

#[test]
fn grouped_passes_and_pipeline_store_what_the_old_passes_stored() {
    let mut seen = Seen::default();
    for path in fixture_paths() {
        let Ok(image) = load(&path) else {
            continue;
        };
        for tuning in [
            Tuning {
                chunk_bytes: 64,
                recovery_chunk_bytes: 128,
                group_size: 1,
            },
            Tuning {
                chunk_bytes: 128,
                recovery_chunk_bytes: 64,
                group_size: 2,
            },
            Tuning {
                chunk_bytes: 256,
                recovery_chunk_bytes: 96,
                group_size: 3,
            },
            Tuning::default(),
        ] {
            for subset in 0..5 {
                compare_one(&image, subset, subset % 2 == 1, tuning, &mut seen);
            }
        }
    }
    assert!(seen.comparisons >= 100, "{} comparisons", seen.comparisons);
    assert!(
        seen.most_chunk_groups >= 8,
        "{} groups",
        seen.most_chunk_groups
    );
    assert!(seen.rank6 >= 10, "{} rank-6 functions", seen.rank6);
    assert!(seen.xrefs >= 1000, "{} xref facts", seen.xrefs);
}

/// Called on the workers of the pool that the decoder would use, the
/// passes must not wait for that pool: every worker would block on a
/// decoder that needs a worker. More calls than workers, each with
/// several chunks per group.
#[test]
fn passes_finish_when_every_pool_worker_calls_them() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/objc-sample");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let image = load(&path).unwrap();
        let tuning = Tuning {
            chunk_bytes: 64,
            recovery_chunk_bytes: 64,
            group_size: 3,
        };
        let calls = 4 * rayon::current_num_threads();
        let outcomes: Vec<_> = (0..calls)
            .into_par_iter()
            .map(|call| {
                let mut project = project(&image, None).unwrap();
                let seeds = project.seeds.clone();
                assert!(super::xrefs::plan_chunks(&image, &seeds, tuning.chunk_bytes).len() > 3);
                if call % 2 == 0 {
                    let xrefs = harvest_xrefs_tuned(
                        &mut project.store,
                        &image,
                        project.source_id,
                        &seeds,
                        VERSION,
                        tuning,
                    )
                    .unwrap();
                    let recovery = recover_functions_tuned(
                        &mut project.store,
                        &image,
                        project.source_id,
                        &seeds,
                        VERSION,
                        tuning,
                    )
                    .unwrap();
                    (xrefs, recovery)
                } else {
                    harvest_xrefs_and_recover_tuned(
                        &mut project.store,
                        &image,
                        project.source_id,
                        &seeds,
                        VERSION,
                        tuning,
                    )
                    .unwrap()
                }
            })
            .collect();
        let _ = sender.send(outcomes);
    });
    let outcomes = receiver
        .recv_timeout(std::time::Duration::from_secs(120))
        .expect("the passes did not finish on the pool's workers");
    assert!(outcomes.iter().all(|outcome| *outcome == outcomes[0]));
    assert!(outcomes[0].0.xref_count > 0);
}

// ---------------------------------------------------------------------------
// The hand-over helper
// ---------------------------------------------------------------------------

/// Runs `body` on this thread and on a pool worker (where the helper
/// takes its single-thread path).
fn on_both_paths(body: impl Fn() + Send + Sync) {
    body();
    rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap()
        .install(&body);
}

#[test]
fn hand_over_delivers_in_order() {
    on_both_paths(|| {
        let mut got = Vec::new();
        let result: Result<(), ()> = super::xrefs::pipeline(
            |deliver| {
                for item in 0..50 {
                    assert!(deliver(item));
                }
            },
            |item| {
                got.push(item);
                Ok(())
            },
        );
        assert_eq!(result, Ok(()));
        assert_eq!(got, (0..50).collect::<Vec<_>>());
    });
}

#[test]
fn hand_over_stops_at_a_consumer_error() {
    on_both_paths(|| {
        let produced = std::sync::atomic::AtomicUsize::new(0);
        let mut consumed = Vec::new();
        let result = super::xrefs::pipeline(
            |deliver| {
                for item in 0..50 {
                    produced.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if !deliver(item) {
                        return;
                    }
                }
            },
            |item| {
                consumed.push(item);
                if item == 3 { Err("stop") } else { Ok(()) }
            },
        );
        assert_eq!(result, Err("stop"));
        assert_eq!(consumed, vec![0, 1, 2, 3]);
        // The producer is at most one item ahead when it learns of it.
        assert!(produced.load(std::sync::atomic::Ordering::SeqCst) <= 6);
    });
}

#[test]
fn hand_over_raises_a_producer_panic_in_the_caller() {
    on_both_paths(|| {
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            super::xrefs::pipeline(
                |deliver: &mut dyn FnMut(u32) -> bool| {
                    deliver(1);
                    panic!("decoder failed: {}", 7);
                },
                |_item| Ok::<_, ()>(()),
            )
        }));
        let payload = caught.expect_err("the panic reaches the caller");
        let message = payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|text| text.to_string()));
        assert_eq!(message.as_deref(), Some("decoder failed: 7"));
    });
}
