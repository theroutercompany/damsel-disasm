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
use crate::disasm::{AnnotationIndex, request_bytes};
#[cfg(test)]
use damsel_core::{DecodedInstruction, Operand};
use damsel_core::{DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2, DisassemblyTarget};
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

/// What an instruction does to the flow of control, as far as a bound
/// needs it. Targets are absolute addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flow {
    /// `b`: an unconditional direct branch.
    Jump(Option<u64>),
    /// A conditional direct branch: `b.<cond>`, `bc.<cond>`, `cbz`,
    /// `cbnz`, `tbz`, `tbnz`.
    Branch(Option<u64>),
    /// `ret` and its authenticated forms, `braa`, `brab`.
    Return,
    /// `brk`, `hlt`, `udf`.
    Trap,
    /// Anything else, calls and words that do not decode included.
    Other,
}

/// Sign-extends the low `bits` bits of `value`.
fn sign_extend(value: u32, bits: u32) -> i64 {
    i64::from(((value << (32 - bits)) as i32) >> (32 - bits))
}

impl Flow {
    /// The flow of the arm64 instruction word `word` at `address`, read
    /// from its encoding. It equals [`Flow::of_instruction`] on the
    /// decoder's output for every 32-bit word; the test
    /// `word_flow_matches_the_decoder_for_every_word` checks that and is
    /// run by hand, a fixed sample of it runs with the other tests.
    pub(crate) fn of_word(word: u32, address: u64) -> Flow {
        let target = |offset: i64| Some(address.wrapping_add(offset.wrapping_mul(4) as u64));
        // B: 000101 imm26.
        if word & 0xfc00_0000 == 0x1400_0000 {
            return Flow::Jump(target(sign_extend(word & 0x03ff_ffff, 26)));
        }
        // B.cond (bit 4 clear) and BC.cond (bit 4 set): 01010100 imm19 o0 cond.
        if word & 0xff00_0000 == 0x5400_0000 {
            return Flow::Branch(target(sign_extend((word >> 5) & 0x7_ffff, 19)));
        }
        // CBZ, CBNZ: sf 011010 op imm19 Rt.
        if word & 0x7e00_0000 == 0x3400_0000 {
            return Flow::Branch(target(sign_extend((word >> 5) & 0x7_ffff, 19)));
        }
        // TBZ, TBNZ: b5 011011 op b40 imm14 Rt.
        if word & 0x7e00_0000 == 0x3600_0000 {
            return Flow::Branch(target(sign_extend((word >> 5) & 0x3fff, 14)));
        }
        // RET Rn, RETAA, RETAB.
        if word & 0xffff_fc1f == 0xd65f_0000 || word == 0xd65f_0bff || word == 0xd65f_0fff {
            return Flow::Return;
        }
        // BRAA, BRAB: 1101011 1000 11111 00001 M Rn Rm.
        if word & 0xffff_f800 == 0xd71f_0800 {
            return Flow::Return;
        }
        // BRK, HLT: 11010100 0x1 imm16 00000, opc 001 or 010.
        if word & 0xffe0_001f == 0xd420_0000 || word & 0xffe0_001f == 0xd440_0000 {
            return Flow::Trap;
        }
        // UDF: 0000000000000000 imm16.
        if word & 0xffff_0000 == 0 {
            return Flow::Trap;
        }
        Flow::Other
    }

    /// The flow of a decoded instruction, from its mnemonic and its last
    /// operand. The reference that [`Flow::of_word`] is held to.
    #[cfg(test)]
    pub(crate) fn of_instruction(instruction: &DecodedInstruction) -> Flow {
        let lower = instruction.mnemonic.to_ascii_lowercase();
        let target = || match instruction.operands.last() {
            Some(Operand::Label(target) | Operand::ImmediateUnsigned(target)) => Some(*target),
            _ => None,
        };
        if lower == "b" {
            Flow::Jump(target())
        } else if matches!(lower.as_str(), "cbz" | "cbnz" | "tbz" | "tbnz")
            || lower.starts_with("b.")
            || lower.starts_with("bc.")
        {
            Flow::Branch(target())
        } else if matches!(lower.as_str(), "braa" | "brab") || lower.starts_with("ret") {
            Flow::Return
        } else if matches!(lower.as_str(), "brk" | "hlt" | "udf") {
            Flow::Trap
        } else {
            Flow::Other
        }
    }
}

/// The code bytes of a recovery window, read as whole instruction words
/// from the address the decoder would start at. A trailing part of a
/// word is dropped, as the decoder drops it.
pub(crate) struct CodeWords<'a> {
    start: u64,
    bytes: &'a [u8],
}

impl<'a> CodeWords<'a> {
    /// The words a disassembly of `[start, end)` would decode, or `None`
    /// where that disassembly fails.
    pub(crate) fn read(image: &'a damsel_core::BinaryImage, start: u64, end: u64) -> Option<Self> {
        let (start, bytes) = request_bytes(image, &recovery_request(start, end)).ok()?;
        Some(Self {
            start,
            bytes: &bytes[..bytes.len() / 4 * 4],
        })
    }

    pub(crate) fn first_address(&self) -> Option<u64> {
        (!self.bytes.is_empty()).then_some(self.start)
    }

    /// [`recover_bound`] over these words.
    pub(crate) fn bound(
        &self,
        start: u64,
        window_end: u64,
        section_end: u64,
        rank6: bool,
    ) -> FunctionBound {
        // The first word at or after `start`.
        let count = self.bytes.len() / 4;
        let begin = if start <= self.start {
            0
        } else {
            usize::try_from((start - self.start).div_ceil(4))
                .unwrap_or(usize::MAX)
                .min(count)
        };
        let steps = self.bytes[begin * 4..]
            .chunks_exact(4)
            .enumerate()
            .map(|(index, word)| {
                let address = self
                    .start
                    .wrapping_add(((begin + index) as u64).wrapping_mul(4));
                let word = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
                (address, 4, Flow::of_word(word, address))
            });
        bound_of_steps(steps, start, window_end, section_end, rank6)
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
#[cfg(test)]
pub(crate) fn recover_bound(
    instructions: &[DecodedInstruction],
    start: u64,
    window_end: u64,
    section_end: u64,
    rank6: bool,
) -> FunctionBound {
    let begin = instructions.partition_point(|instruction| instruction.address < start);
    let steps = instructions[begin..].iter().map(|instruction| {
        (
            instruction.address,
            u64::from(instruction.size),
            Flow::of_instruction(instruction),
        )
    });
    bound_of_steps(steps, start, window_end, section_end, rank6)
}

/// The bound rule of [`recover_bound`] over `(address, size, flow)`
/// steps in address order, from the first step at or after `start`.
fn bound_of_steps(
    steps: impl Iterator<Item = (u64, u64, Flow)>,
    start: u64,
    window_end: u64,
    section_end: u64,
    rank6: bool,
) -> FunctionBound {
    let mut bound_end = None;
    let mut stop_reason = "seed_boundary";
    // The farthest address in the window that a branch seen so far goes to.
    let mut farthest_target = start;
    // Set once the scan has gone past a return or trap.
    let mut passed_terminator = false;
    for (address, size, flow) in steps {
        if address >= window_end {
            break;
        }
        if let Flow::Jump(Some(target)) | Flow::Branch(Some(target)) = flow
            && target > address
            && target < window_end
        {
            farthest_target = farthest_target.max(target);
        }
        let end = address + size;
        match flow {
            Flow::Return | Flow::Trap => {
                if farthest_target >= end {
                    passed_terminator = true;
                    continue;
                }
                bound_end = Some(end);
                stop_reason = if flow == Flow::Return {
                    "return"
                } else {
                    "trap"
                };
                break;
            }
            Flow::Jump(_) if passed_terminator && farthest_target < end => {
                bound_end = Some(end);
                stop_reason = "jump";
                break;
            }
            _ => {}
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
    let plan = RecoveryPlan::new(
        image,
        seed_addresses,
        call_targets,
        tuning.recovery_chunk_bytes,
    );
    let bounds = plan.decode_bounds(image);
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
                deliver(Step::Bounds(plan.decode_bounds(image)));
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

    /// Read the chunks in parallel and find each window's bound from
    /// its instruction words; nothing is decoded. Where a chunk's words
    /// do not start at its first window, the windows are read one by
    /// one, as a decode of each would. Bounds come back in chunk order,
    /// so their order (and canonical exports) match a serial pass.
    fn decode_bounds(&self, image: &damsel_core::BinaryImage) -> Vec<FunctionBound> {
        let all_work = &self.all_work;
        let chunk_bounds: Vec<Vec<FunctionBound>> = self
            .chunks
            .par_iter()
            .map(|&(address, chunk_end, hard_end, k_start, k_end)| {
                let chunk = CodeWords::read(image, address, chunk_end);
                let chunk_covers_start = chunk.as_ref().is_some_and(|words| {
                    words.first_address().is_some_and(|first| first <= address)
                });

                let mut local: Vec<FunctionBound> = Vec::new();
                for k in k_start..k_end {
                    let (start, is_rank6) = all_work[k];
                    let window_end = all_work
                        .get(k + 1)
                        .map(|&(a, _)| a)
                        .filter(|end| *end > start && *end <= hard_end)
                        .unwrap_or(hard_end);

                    let covering = if chunk_covers_start {
                        chunk.as_ref()
                    } else {
                        None
                    };
                    let fallback;
                    let words = match covering {
                        Some(words) => words,
                        None => {
                            fallback = CodeWords::read(image, start, window_end);
                            let Some(words) = fallback.as_ref() else {
                                continue;
                            };
                            words
                        }
                    };
                    if words.first_address().is_none() {
                        continue;
                    }

                    local.push(words.bound(start, window_end, hard_end, is_rank6));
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

#[cfg(test)]
mod word_flow_tests {
    use super::Flow;
    use rayon::prelude::*;

    /// Where the words sit. Branch targets are relative, so any address
    /// whose targets do not wrap around zero gives the same answers.
    const BASE: u64 = 0x1_0000_0000;

    /// `(word, from the encoding, from the decoder)` for each word that
    /// the two readings disagree on, decoded at consecutive addresses
    /// from `BASE`.
    fn mismatches(words: &[u32]) -> Vec<(u32, Flow, Flow)> {
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        let decoded = damsel_core::decode_aarch64(&bytes, BASE, None).expect("decode");
        assert_eq!(decoded.len(), words.len(), "one instruction per word");
        words
            .iter()
            .zip(&decoded)
            .enumerate()
            .filter_map(|(index, (&word, instruction))| {
                let address = BASE + 4 * index as u64;
                assert_eq!(instruction.address, address);
                let from_word = Flow::of_word(word, address);
                let from_decoder = Flow::of_instruction(instruction);
                (from_word != from_decoder).then_some((word, from_word, from_decoder))
            })
            .collect()
    }

    fn assert_same(words: Vec<u32>) {
        let found: Vec<(u32, Flow, Flow)> =
            words.par_chunks(4096).flat_map_iter(mismatches).collect();
        assert!(found.is_empty(), "{}", report(&found));
    }

    fn report(found: &[(u32, Flow, Flow)]) -> String {
        let mut text = format!(
            "{} words read differently (word: encoding / decoder):",
            found.len()
        );
        for (word, from_word, from_decoder) in &found[..found.len().min(50)] {
            text.push_str(&format!(
                "\n  {word:#010x}: {from_word:x?} / {from_decoder:x?}"
            ));
        }
        text
    }

    /// A small fixed generator, so the sample is the same on every run.
    fn sample(seed: u64, count: usize) -> Vec<u32> {
        let mut state = seed;
        (0..count)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 16) as u32
            })
            .collect()
    }

    #[test]
    fn word_flow_matches_the_decoder_on_each_flow_family_and_its_neighbours() {
        let mut words = Vec::new();
        // Every value of the low half under the top halves of the return,
        // authenticated branch, trap and udf encodings, and the halves
        // next to them.
        for high in [
            0xd65f_u32, 0xd65e, 0xd67f, 0xd63f, 0xd61f, 0xd71f, 0xd73f, 0xd70f, 0xd420, 0xd43f,
            0xd440, 0xd45f, 0xd400, 0xd4a0, 0x0000, 0x0001, 0x8000, 0x5500, 0x5400,
        ] {
            words.extend((0..=0xffff_u32).map(|low| (high << 16) | low));
        }
        // brk and hlt immediates: every high half they use.
        for high in 0xd420_u32..=0xd45f {
            words.extend((0..64_u32).map(|low| (high << 16) | (low << 10) | (low & 0x1f)));
        }
        // Every top byte with the low bits that select b.cond, bc.cond,
        // cbz, tbz and their neighbours, under varied middle bits.
        for top in 0..=0xff_u32 {
            for low in [
                0x00_u32, 0x01, 0x0e, 0x0f, 0x10, 0x11, 0x1e, 0x1f, 0x20, 0x3f,
            ] {
                for middle in [0, 0x1, 0x7_fffe, 0x7_ffff, 0x4_0000, 0x2_aaaa, 0x5555] {
                    words.push((top << 24) | ((middle & 0x7_ffff) << 5) | low);
                }
            }
        }
        assert_same(words);
    }

    #[test]
    fn word_flow_matches_the_decoder_on_every_opcode_top_half() {
        // Every top half (bits 31..16) with low halves that set and clear
        // the register and immediate fields.
        let words = (0..=0xffff_u32)
            .flat_map(|high| {
                [
                    0x0000_u32, 0xffff, 0x001f, 0xffe0, 0x03e0, 0x7c1f, 0x8001, 0x0bff,
                ]
                .map(|low| (high << 16) | low)
            })
            .collect();
        assert_same(words);
    }

    #[test]
    fn word_flow_matches_the_decoder_on_a_fixed_random_sample() {
        assert_same(sample(0x9e37_79b9_7f4a_7c15, 1 << 19));
    }

    #[test]
    fn branch_targets_are_relative_to_the_word() {
        // b . + 8, b . - 4, b.ne . + 16, cbz x0 . - 8, tbnz w1, #3, . + 12.
        assert_eq!(Flow::of_word(0x1400_0002, 0x1000), Flow::Jump(Some(0x1008)));
        assert_eq!(Flow::of_word(0x17ff_ffff, 0x1000), Flow::Jump(Some(0xffc)));
        assert_eq!(
            Flow::of_word(0x5400_0081, 0x1000),
            Flow::Branch(Some(0x1010))
        );
        assert_eq!(
            Flow::of_word(0xb4ff_ffc0, 0x1000),
            Flow::Branch(Some(0xff8))
        );
        assert_eq!(
            Flow::of_word(0x3718_0061, 0x1000),
            Flow::Branch(Some(0x100c))
        );
        assert_eq!(Flow::of_word(0xd65f_03c0, 0x1000), Flow::Return);
        assert_eq!(Flow::of_word(0xd420_0020, 0x1000), Flow::Trap);
        assert_eq!(Flow::of_word(0x9400_0002, 0x1000), Flow::Other);
    }

    /// Every 32-bit word, in parallel: about half an hour on four cores
    /// in a release build. Run by hand after a decoder upgrade:
    /// `cargo test --release -p damsel-macho word_flow_matches_the_decoder_for_every_word -- --ignored`
    #[test]
    #[ignore = "exhaustive; run by hand"]
    fn word_flow_matches_the_decoder_for_every_word() {
        let found: Vec<(u32, Flow, Flow)> = (0..=0xffff_u32)
            .into_par_iter()
            .flat_map_iter(|high| {
                let words: Vec<u32> = (0..=0xffff_u32).map(|low| (high << 16) | low).collect();
                words.chunks(4096).flat_map(mismatches).collect::<Vec<_>>()
            })
            .collect();
        assert!(found.is_empty(), "{}", report(&found));
    }
}
