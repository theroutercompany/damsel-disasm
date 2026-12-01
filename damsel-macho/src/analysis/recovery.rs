//! Function recovery worker v1 (Wave 4 spec §5; function-recovery plan
//! "Recovery Worker").
//!
//! From each seeded address, linear-decode the function window and record
//! as the bound the first hard terminator (a return or a trap) that no
//! earlier direct branch of the function passes. Rank-6
//! discovery promotes observed direct-call targets that validate by
//! decoding. Overlaps become `function_problem` facts, never silent
//! merges.
//!
//! Fact vocabulary (`recovery_v1`):
//! - `function_bound` on `function:<start>` → `0xSTART-0xEND|stop=<reason>`
//!   (`return` | `trap` | `jump` | `seed_boundary` | `section_end`), confidence
//!   `strong` for rank-1..5 seeds, `inferred` for rank-6 call targets.
//! - `seed` on new rank-6 functions → `call_target`.
//! - `function_problem` → `overlap|<other function id>|<range>`.

pub(crate) use super::xrefs::Tuning;
use super::xrefs::{self, XrefError, XrefOutcome};
use crate::MachoError;
use crate::disasm::{AnnotationIndex, disassemble_v2_with_index};
use damsel_core::{
    DecodedInstruction, DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2,
    DisassemblyTarget, Operand,
};
use damsel_project::{AnalysisFact, Confidence, FactKind, FactProvenance, ObjectId, TypedStore};
use rayon::prelude::*;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RecoveryError {
    #[error("project store error during recovery: {0}")]
    Store(#[from] damsel_project::StoreError),
    #[error("disassembly error during recovery: {0}")]
    Disassembly(#[from] MachoError),
}

/// A failure of [`harvest_xrefs_and_recover`], from either pass.
#[derive(Debug, Error)]
pub enum CodePassError {
    #[error(transparent)]
    Xref(#[from] XrefError),
    #[error(transparent)]
    Recovery(#[from] RecoveryError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryOutcome {
    pub bounds: usize,
    pub rank6_seeded: usize,
    pub problems: usize,
}

const PASS: &str = "recovery_v1";
/// Merge consecutive recovery windows into decode chunks of at most this
/// many bytes (same batching rationale as the xref pass).
pub(crate) const MAX_CHUNK_BYTES: u64 = 256 * 1024;

pub(crate) fn recovery_request(start: u64, end: u64) -> DisassemblyRequestV2 {
    DisassemblyRequestV2 {
        target: DisassemblyTarget::Address(start),
        range: Some(start..end),
        limit: DisassemblyLimit::Unlimited,
        options: DisassemblyOptions {
            include_annotations: false,
            include_value_flow: false,
        },
    }
}

/// The target of a direct branch that stays in the function: `b`,
/// `b.<cond>`, `cbz`, `cbnz`, `tbz`, `tbnz`. Calls are not branches here.
fn direct_branch_target(instruction: &DecodedInstruction, lower: &str) -> Option<u64> {
    let is_branch = matches!(lower, "b" | "cbz" | "cbnz" | "tbz" | "tbnz")
        || lower.starts_with("b.")
        || lower.starts_with("bc.");
    if !is_branch {
        return None;
    }
    match instruction.operands.last()? {
        Operand::Label(target) | Operand::ImmediateUnsigned(target) => Some(*target),
        _ => None,
    }
}

/// A hard terminator (`ret` or a trap) within `[start, window_end)` ends
/// the function unless an instruction before it branches forward past
/// it: compilers place blocks after the return that the function still
/// reaches (overflow traps, cold paths, shared exits). The bound then
/// runs to the terminator that no earlier branch passes. Past the first
/// terminator an unconditional `b` that nothing branches over ends the
/// function too (a cold block jumping back), so the scan does not run on
/// into code that follows without a function start. Without any of
/// these, the seed boundary or section end wins.
pub(crate) fn recover_bound(
    instructions: &[DecodedInstruction],
    start: u64,
    window_end: u64,
    section_end: u64,
    rank6: bool,
) -> FunctionBound {
    let begin = instructions.partition_point(|instruction| instruction.address < start);
    let mut bound_end = None;
    let mut stop_reason = "seed_boundary";
    // The farthest address in the window that a branch seen so far goes to.
    let mut farthest_target = start;
    // Set once the scan has gone past a return or trap.
    let mut passed_terminator = false;
    for instruction in &instructions[begin..] {
        if instruction.address >= window_end {
            break;
        }
        let lower = instruction.mnemonic.to_ascii_lowercase();
        if let Some(target) = direct_branch_target(instruction, &lower)
            && target > instruction.address
            && target < window_end
        {
            farthest_target = farthest_target.max(target);
        }
        let is_return = matches!(lower.as_str(), "ret" | "retab" | "retaa" | "braa" | "brab")
            || lower.starts_with("ret");
        let is_trap = matches!(lower.as_str(), "brk" | "hlt" | "udf");
        if is_return || is_trap {
            let end = instruction.address + instruction.size as u64;
            if farthest_target >= end {
                passed_terminator = true;
                continue;
            }
            bound_end = Some(end);
            stop_reason = if is_return { "return" } else { "trap" };
            break;
        }
        if passed_terminator && lower == "b" {
            let end = instruction.address + instruction.size as u64;
            if farthest_target < end {
                bound_end = Some(end);
                stop_reason = "jump";
                break;
            }
        }
    }
    let end = bound_end.unwrap_or(window_end);
    if bound_end.is_none() {
        stop_reason = if window_end == section_end {
            "section_end"
        } else {
            "seed_boundary"
        };
    }
    FunctionBound {
        start,
        end,
        stop_reason,
        rank6,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FunctionBound {
    pub start: u64,
    pub end: u64,
    pub stop_reason: &'static str,
    pub rank6: bool,
}

/// Recover bounds for seeded functions and discover rank-6 call targets.
///
/// `seed_addresses` are the rank-1..5 seeds (ascending order not
/// required). Returns the bounds also persisted as facts.
pub fn recover_functions(
    store: &mut impl TypedStore,
    image: &damsel_core::BinaryImage,
    source_id: i64,
    seed_addresses: &[u64],
    analyzer_version: &str,
) -> Result<RecoveryOutcome, RecoveryError> {
    recover_functions_tuned(
        store,
        image,
        source_id,
        seed_addresses,
        analyzer_version,
        Tuning::default(),
    )
}

pub(crate) fn recover_functions_tuned(
    store: &mut impl TypedStore,
    image: &damsel_core::BinaryImage,
    source_id: i64,
    seed_addresses: &[u64],
    analyzer_version: &str,
    tuning: Tuning,
) -> Result<RecoveryOutcome, RecoveryError> {
    let call_targets = stored_call_targets(store, source_id)?;
    let annotation_index = AnnotationIndex::build(image);
    let plan = RecoveryPlan::new(
        image,
        seed_addresses,
        call_targets,
        tuning.recovery_chunk_bytes,
    );
    let bounds = plan.decode_bounds(image, &annotation_index);
    persist_bounds(store, source_id, analyzer_version, &bounds)
}

/// Run the xref pass and the recovery pass as one pipeline. The store
/// ends up with the facts, in the order, that [`crate::harvest_xrefs`]
/// followed by [`recover_functions`] writes. The difference is in when
/// the work happens: xref facts are written while later chunks decode,
/// and recovery decodes while the last xref facts are written.
///
/// On an error, facts written before it stay in the store: run inside a
/// batch and roll the batch back.
pub fn harvest_xrefs_and_recover(
    store: &mut impl TypedStore,
    image: &damsel_core::BinaryImage,
    source_id: i64,
    seed_addresses: &[u64],
    analyzer_version: &str,
) -> Result<(XrefOutcome, RecoveryOutcome), CodePassError> {
    harvest_xrefs_and_recover_tuned(
        store,
        image,
        source_id,
        seed_addresses,
        analyzer_version,
        Tuning::default(),
    )
}

/// Each pass plans its chunks with its own cap from `tuning`, as the
/// two separate passes do.
pub(crate) fn harvest_xrefs_and_recover_tuned(
    store: &mut impl TypedStore,
    image: &damsel_core::BinaryImage,
    source_id: i64,
    seed_addresses: &[u64],
    analyzer_version: &str,
    tuning: Tuning,
) -> Result<(XrefOutcome, RecoveryOutcome), CodePassError> {
    enum Step {
        Xrefs(Result<xrefs::DecodedGroup, MachoError>),
        Bounds(Vec<FunctionBound>),
    }

    // Recovery reads the call targets of every xref fact of the source:
    // the ones stored before this run and the ones this run writes.
    let stored = stored_call_targets(store, source_id).map_err(RecoveryError::from)?;
    let annotation_index = AnnotationIndex::build(image);
    let chunks = xrefs::plan_chunks(image, seed_addresses, tuning.chunk_bytes);
    let mut writer = xrefs::XrefWriter::new(source_id, analyzer_version);
    let mut bounds = Vec::new();
    xrefs::pipeline(
        |deliver| {
            let mut call_targets = stored;
            let mut complete = true;
            xrefs::decode_groups(
                image,
                &annotation_index,
                &chunks,
                tuning.group_size,
                &mut |group| {
                    match &group {
                        Ok(group) => xrefs::call_targets(group, &mut call_targets),
                        Err(_) => complete = false,
                    }
                    let delivered = deliver(Step::Xrefs(group));
                    complete &= delivered;
                    delivered
                },
            );
            if complete {
                let plan = RecoveryPlan::new(
                    image,
                    seed_addresses,
                    call_targets,
                    tuning.recovery_chunk_bytes,
                );
                deliver(Step::Bounds(plan.decode_bounds(image, &annotation_index)));
            }
        },
        |step| {
            match step {
                Step::Xrefs(group) => writer
                    .write_group(store, group.map_err(XrefError::from)?)
                    .map_err(XrefError::from)?,
                Step::Bounds(decoded) => bounds = decoded,
            }
            Ok::<_, CodePassError>(())
        },
    )?;
    let recovery = persist_bounds(store, source_id, analyzer_version, &bounds)?;
    Ok((writer.outcome, recovery))
}

/// Direct call targets of the source's stored xref facts.
fn stored_call_targets(
    store: &impl TypedStore,
    source_id: i64,
) -> Result<Vec<u64>, damsel_project::StoreError> {
    const PREFIX: &str = "call|to=function:";
    Ok(store
        .fact_payloads(source_id, "xref", PREFIX)?
        .iter()
        .filter_map(|payload| {
            let target = payload.strip_prefix(PREFIX)?;
            u64::from_str_radix(target.trim_start_matches("0x"), 16).ok()
        })
        .collect())
}

/// What recovery decodes: the windows (seeds and rank-6 call targets, in
/// address order) and the chunks that cover them.
struct RecoveryPlan {
    /// `(start, is rank 6)`.
    all_work: Vec<(u64, bool)>,
    /// `(start, end, section end, first window, one past the last window)`.
    chunks: Vec<(u64, u64, u64, usize, usize)>,
}

impl RecoveryPlan {
    fn new(
        image: &damsel_core::BinaryImage,
        seed_addresses: &[u64],
        mut call_targets: Vec<u64>,
        chunk_bytes: u64,
    ) -> Self {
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

        // Rank-6 discovery: observed call targets that are not seeds.
        call_targets.sort_unstable();
        call_targets.dedup();
        let mut all_work: Vec<(u64, bool)> = seeds.iter().map(|&a| (a, false)).collect();
        for target in call_targets {
            if seeds.binary_search(&target).is_err()
                && section_end(target).is_some()
                && !in_stub(target)
            {
                all_work.push((target, true));
            }
        }
        all_work.sort();

        // Same batching strategy as the xref pass: decode merged chunks once
        // instead of building a capstone instance per seed.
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
                if candidate - address > chunk_bytes {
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
        Self { all_work, chunks }
    }

    /// Decode the chunks in parallel and find each window's bound. If a
    /// chunk decode stops before covering a seed (invalid bytes in text),
    /// the uncovered windows decode one by one. Bounds come back in chunk
    /// order, so their order (and canonical exports) match a serial pass.
    /// Only a chunk's bounds are kept, never its instructions.
    fn decode_bounds(
        &self,
        image: &damsel_core::BinaryImage,
        annotation_index: &AnnotationIndex,
    ) -> Vec<FunctionBound> {
        let all_work = &self.all_work;
        let chunk_bounds: Vec<Vec<FunctionBound>> = self
            .chunks
            .par_iter()
            .map(|&(address, chunk_end, hard_end, k_start, k_end)| {
                let chunk = disassemble_v2_with_index(
                    image,
                    annotation_index,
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
                                annotation_index,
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
        chunk_bounds.into_iter().flatten().collect()
    }
}

/// Persist bound facts and overlap problems.
fn persist_bounds(
    store: &mut impl TypedStore,
    source_id: i64,
    analyzer_version: &str,
    bounds: &[FunctionBound],
) -> Result<RecoveryOutcome, RecoveryError> {
    let provenance = FactProvenance::analyzer(PASS, analyzer_version);
    let mut outcome = RecoveryOutcome {
        bounds: 0,
        rank6_seeded: 0,
        problems: 0,
    };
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
    for bound in bounds {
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

#[cfg(test)]
mod bound_tests {
    use super::*;

    fn ins(address: u64, mnemonic: &str, target: Option<u64>) -> DecodedInstruction {
        DecodedInstruction {
            address,
            size: 4,
            opcode: 0,
            mnemonic: mnemonic.to_string(),
            operands: target.map(Operand::Label).into_iter().collect(),
            recovered_values: Vec::new(),
            references: Vec::new(),
            annotations: Vec::new(),
        }
    }

    fn bound(instructions: &[DecodedInstruction]) -> (u64, &'static str) {
        let bound = recover_bound(instructions, 0x1000, 0x2000, 0x2000, false);
        (bound.end, bound.stop_reason)
    }

    #[test]
    fn branch_to_the_return_itself_does_not_pass_it() {
        let code = [
            ins(0x1000, "cbz", Some(0x1004)),
            ins(0x1004, "ret", None),
            ins(0x1008, "ret", None),
        ];
        assert_eq!(bound(&code), (0x1008, "return"));
    }

    #[test]
    fn branch_past_the_return_extends_to_the_next_terminator() {
        let code = [
            ins(0x1000, "cbz", Some(0x1008)),
            ins(0x1004, "ret", None),
            ins(0x1008, "brk", None),
            ins(0x100c, "ret", None),
        ];
        assert_eq!(bound(&code), (0x100c, "trap"));
    }

    #[test]
    fn calls_do_not_extend_the_bound() {
        let code = [
            ins(0x1000, "bl", Some(0x1008)),
            ins(0x1004, "ret", None),
            ins(0x1008, "ret", None),
        ];
        assert_eq!(bound(&code), (0x1008, "return"));
    }

    #[test]
    fn cold_block_that_jumps_back_ends_the_function() {
        // cbz over the return into a cold block that jumps back; the code
        // after it has no function start and must stay out of the bound.
        let code = [
            ins(0x1000, "cbz", Some(0x1008)),
            ins(0x1004, "ret", None),
            ins(0x1008, "b", Some(0x1000)),
            ins(0x100c, "mov", None),
            ins(0x1010, "ret", None),
        ];
        assert_eq!(bound(&code), (0x100c, "jump"));
    }

    #[test]
    fn jump_back_does_not_end_a_function_with_a_later_block() {
        let code = [
            ins(0x1000, "cbz", Some(0x1008)),
            ins(0x1004, "ret", None),
            ins(0x1008, "cbz", Some(0x1010)),
            ins(0x100c, "b", Some(0x1000)),
            ins(0x1010, "brk", None),
        ];
        assert_eq!(bound(&code), (0x1014, "trap"));
    }

    #[test]
    fn unconditional_branch_before_any_return_does_not_end_the_function() {
        let code = [
            ins(0x1000, "b", Some(0x1000)),
            ins(0x1004, "mov", None),
            ins(0x1008, "ret", None),
        ];
        assert_eq!(bound(&code), (0x100c, "return"));
    }
}
