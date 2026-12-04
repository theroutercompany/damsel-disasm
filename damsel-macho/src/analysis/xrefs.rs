//! Xref harvesting pass (`xref_v1`, Wave 4 spec §4 pass 4–5): run the
//! existing analysis engine over each seeded function window and promote
//! instruction references into stored `xref` facts.
//!
//! Canonical payload format (provenance pass `xref_v1`):
//! `<xref_kind>|to=<object_id>` attached to the source
//! `instruction:<0xADDR>` object. Kinds: `call`, `branch`, `data`,
//! `page`, `import`, `stub`, `stub_helper`, `import_binding`,
//! `indirect_call`, `indirect_branch`, `relocation_evidence`.
//!
//! v1 boundary policy: a function window runs from its seed address to
//! the next seed address or the end of its executable section — the
//! recursive-descent recovery worker (Unit 4.4b) refines bounds later;
//! this pass stays read-only over engine output.

use crate::MachoError;
use crate::disasm::{AnnotationIndex, disassemble_v2_with_index};
use damsel_core::{
    DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2, DisassemblyTarget, Reference,
};
use damsel_project::{AnalysisFact, Confidence, FactKind, FactProvenance, ObjectId, TypedStore};
use rayon::prelude::*;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum XrefError {
    #[error("project store error during xref harvest: {0}")]
    Store(#[from] damsel_project::StoreError),
    #[error("disassembly error during xref harvest: {0}")]
    Disassembly(#[from] MachoError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XrefOutcome {
    pub function_windows: usize,
    pub instructions: usize,
    pub xref_count: usize,
}

const PASS: &str = "xref_v1";
/// Merge consecutive function windows into decode chunks of at most this
/// many bytes. Per-window decoding rebuilds a capstone instance and the
/// value-flow pass for every symbol (70k+ on large system images); chunking
/// keeps coverage identical — windows still start at seed addresses and end
/// at the next seed or section end — while collapsing the pass to hundreds
/// of decodes.
const MAX_CHUNK_BYTES: u64 = 256 * 1024;

/// Harvest xref facts for the given seeded function addresses (sorted
/// ascending by the caller; deduplicated here).
///
/// Chunks decode in groups, and a group's facts are written while the
/// next group decodes, so memory holds two groups of decoded instructions
/// and not the whole image. When a chunk fails to decode, the facts of
/// the groups before it are already in the store: run the pass inside a
/// batch and roll the batch back on an error.
pub fn harvest_xrefs(
    store: &mut impl TypedStore,
    image: &damsel_core::BinaryImage,
    source_id: i64,
    function_addresses: &[u64],
    analyzer_version: &str,
) -> Result<XrefOutcome, XrefError> {
    harvest_xrefs_tuned(
        store,
        image,
        source_id,
        function_addresses,
        analyzer_version,
        Tuning::default(),
    )
}

/// Sizes of the decode work. The stored facts do not depend on
/// `group_size`; they depend on the chunk caps only through where a chunk
/// decode starts. Each pass has its own cap.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tuning {
    /// Cap on the bytes of one decode chunk of the xref pass.
    pub(crate) chunk_bytes: u64,
    /// Cap on the bytes of one decode chunk of the recovery pass.
    pub(crate) recovery_chunk_bytes: u64,
    /// Chunks decoded in parallel and handed over together.
    pub(crate) group_size: usize,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            chunk_bytes: MAX_CHUNK_BYTES,
            recovery_chunk_bytes: super::recovery::MAX_CHUNK_BYTES,
            group_size: rayon::current_num_threads().max(1),
        }
    }
}

pub(crate) fn harvest_xrefs_tuned(
    store: &mut impl TypedStore,
    image: &damsel_core::BinaryImage,
    source_id: i64,
    function_addresses: &[u64],
    analyzer_version: &str,
    tuning: Tuning,
) -> Result<XrefOutcome, XrefError> {
    let annotation_index = AnnotationIndex::build(image);
    let chunks = plan_chunks(image, function_addresses, tuning.chunk_bytes);
    let mut writer = XrefWriter::new(source_id, analyzer_version);
    pipeline(
        |deliver| {
            decode_groups(
                image,
                &annotation_index,
                &chunks,
                tuning.group_size,
                deliver,
            )
        },
        |group: Result<DecodedGroup, MachoError>| {
            writer.write_group(store, group?)?;
            Ok::<_, XrefError>(())
        },
    )?;
    Ok(writer.outcome)
}

/// Run `produce` on a second thread and `consume` on this one, handing
/// items over one at a time: the producer works on its next item while
/// the consumer handles the current one, and is never more than one item
/// ahead. `produce` gets a `deliver` function that returns false once the
/// consumer has failed; it should stop then. A panic in `produce` is
/// raised again here.
///
/// On a rayon worker thread both run on this thread, one item at a time:
/// a worker that waits for another thread which needs the same pool can
/// wait forever.
pub(crate) fn pipeline<T: Send, E>(
    produce: impl FnOnce(&mut dyn FnMut(T) -> bool) + Send,
    mut consume: impl FnMut(T) -> Result<(), E>,
) -> Result<(), E> {
    if rayon::current_thread_index().is_some() {
        let mut failure = None;
        produce(&mut |item| match consume(item) {
            Ok(()) => true,
            Err(error) => {
                failure = Some(error);
                false
            }
        });
        return failure.map_or(Ok(()), Err);
    }
    std::thread::scope(|scope| {
        let (sender, receiver) = std::sync::mpsc::sync_channel(0);
        let producer = scope.spawn(move || produce(&mut |item| sender.send(item).is_ok()));
        let mut result = Ok(());
        // Leaving the loop drops the receiver, which fails the producer's
        // next send.
        for item in receiver {
            if let Err(error) = consume(item) {
                result = Err(error);
                break;
            }
        }
        if let Err(panic) = producer.join() {
            std::panic::resume_unwind(panic);
        }
        result
    })
}

/// One decode chunk: `(start, end, function windows merged into it)`.
pub(crate) type XrefChunk = (u64, u64, usize);

/// What the writer needs of one decoded chunk. A decode worker builds it
/// and frees the decoded instructions there, so the writing thread, which
/// every worker waits on, only writes.
pub(crate) struct ChunkXrefs {
    /// Function windows merged into the chunk.
    window_count: usize,
    /// Instructions decoded in the chunk.
    instructions: usize,
    /// `(instruction object key, payload)` of every xref fact, in
    /// instruction order and, within an instruction, reference order.
    rows: Vec<(String, String)>,
    /// Targets of the direct calls, in the same order.
    call_targets: Vec<u64>,
}

impl ChunkXrefs {
    fn of(chunk: XrefChunk, result: &damsel_core::DisassemblyResultV2) -> Self {
        let (_address, _end, window_count) = chunk;
        let mut rows = Vec::new();
        let mut call_targets = Vec::new();
        for instruction in &result.instructions {
            for reference in &instruction.references {
                if let Reference::Call { target } = reference {
                    call_targets.push(*target);
                }
                let Some((kind, target_object)) = classify_reference(reference) else {
                    continue;
                };
                rows.push((
                    format!("{:#x}", instruction.address),
                    format!("{kind}|to={target_object}"),
                ));
            }
        }
        Self {
            window_count,
            instructions: result.instructions.len(),
            rows,
            call_targets,
        }
    }
}

/// One group of chunks reduced to their xref facts, in chunk order.
pub(crate) type DecodedGroup = Vec<ChunkXrefs>;

/// Plan the decode chunks of the xref pass: every seed inside an
/// executable section starts a window that runs to the next seed or the
/// end of the section, and consecutive windows merge into one chunk up to
/// `chunk_bytes`.
pub(crate) fn plan_chunks(
    image: &damsel_core::BinaryImage,
    function_addresses: &[u64],
    chunk_bytes: u64,
) -> Vec<XrefChunk> {
    let mut addresses: Vec<u64> = function_addresses.to_vec();
    addresses.sort_unstable();
    addresses.dedup();

    let executable_ranges: Vec<(u64, u64)> = image
        .sections()
        .iter()
        .filter(|s| s.executable && s.size > 0)
        .map(|s| (s.address, s.address.saturating_add(s.size)))
        .collect();

    let mut chunks: Vec<XrefChunk> = Vec::new();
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
            if candidate - address > chunk_bytes {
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
    chunks
}

/// Decode `chunks` in groups of `group_size`, each group in parallel, and
/// hand every group to `deliver` in chunk order. Stops
/// after the first group that fails to decode (delivered as the error) or
/// when `deliver` returns false.
pub(crate) fn decode_groups(
    image: &damsel_core::BinaryImage,
    annotation_index: &AnnotationIndex,
    chunks: &[XrefChunk],
    group_size: usize,
    deliver: &mut dyn FnMut(Result<DecodedGroup, MachoError>) -> bool,
) {
    for group in chunks.chunks(group_size.max(1)) {
        let decoded: Result<DecodedGroup, MachoError> = group
            .par_iter()
            .map(|&chunk| {
                let (address, end, _window_count) = chunk;
                let request = DisassemblyRequestV2 {
                    target: DisassemblyTarget::Address(address),
                    range: Some(address..end),
                    limit: DisassemblyLimit::Unlimited,
                    options: DisassemblyOptions {
                        include_annotations: true,
                        include_value_flow: true,
                    },
                };
                disassemble_v2_with_index(image, annotation_index, &request)
                    .map(|result| ChunkXrefs::of(chunk, &result))
            })
            .collect();
        let failed = decoded.is_err();
        if !deliver(decoded) || failed {
            return;
        }
    }
}

/// Direct call targets among the references of a decoded group: the
/// addresses its `call|to=function:` facts name.
pub(crate) fn call_targets(group: &DecodedGroup, targets: &mut Vec<u64>) {
    for chunk in group {
        targets.extend_from_slice(&chunk.call_targets);
    }
}

/// Writes the xref facts of decoded groups, in the order given.
pub(crate) struct XrefWriter {
    source_id: i64,
    provenance: FactProvenance,
    pub(crate) outcome: XrefOutcome,
}

impl XrefWriter {
    pub(crate) fn new(source_id: i64, analyzer_version: &str) -> Self {
        Self {
            source_id,
            provenance: FactProvenance::analyzer(PASS, analyzer_version),
            outcome: XrefOutcome {
                function_windows: 0,
                instructions: 0,
                xref_count: 0,
            },
        }
    }

    pub(crate) fn write_group(
        &mut self,
        store: &mut impl TypedStore,
        group: DecodedGroup,
    ) -> Result<(), damsel_project::StoreError> {
        for chunk in group {
            self.outcome.function_windows += chunk.window_count;
            self.outcome.instructions += chunk.instructions;
            for (object, payload) in chunk.rows {
                store.put_fact(AnalysisFact {
                    source_id: self.source_id,
                    object_id: Some(ObjectId::new("instruction", object)),
                    kind: FactKind::new("xref"),
                    payload,
                    confidence: Confidence::Strong,
                    provenance: self.provenance.clone(),
                })?;
                self.outcome.xref_count += 1;
            }
        }
        Ok(())
    }
}

/// Map engine references onto the canonical (kind, target-object-id)
/// vocabulary. `None` skips reference classes without a durable target
/// object yet (strings arrive with the strings pass).
pub(crate) fn classify_reference(reference: &Reference) -> Option<(&'static str, String)> {
    match reference {
        Reference::Call { target } => Some(("call", format!("function:{target:#x}"))),
        Reference::Branch { target } => Some(("branch", format!("function:{target:#x}"))),
        Reference::IndirectCall { via } => Some(("indirect_call", format!("register:{via}"))),
        Reference::IndirectBranch { via } => Some(("indirect_branch", format!("register:{via}"))),
        Reference::Page { target } | Reference::Data { target } => {
            Some(("data", format!("data:{target:#x}")))
        }
        Reference::Import { name, dylib, .. } => {
            let _ = dylib;
            Some(("import", format!("import:{name}")))
        }
        Reference::ImportBinding { name, .. } => Some(("import_binding", format!("import:{name}"))),
        Reference::Stub {
            name, stub_address, ..
        } => match name {
            Some(name) => Some(("stub", format!("import:{name}"))),
            None => Some(("stub", format!("stub:{stub_address:#x}"))),
        },
        Reference::StubHelper { helper_address, .. } => {
            Some(("stub_helper", format!("stub:{helper_address:#x}")))
        }
        Reference::RelocationEvidence { address, kind, .. } => {
            let _ = kind;
            Some(("relocation_evidence", format!("data:{address:#x}")))
        }
    }
}
