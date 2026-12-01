//! ELF engine passes (Wave 5B.4): xrefs and recovery over the decoder of
//! the image's architecture (`ElfImage::decode`) — the same fact
//! vocabulary as the Mach-O passes, so Wave 4 queries work unchanged.
//! Strings arrive with the ELF strings unit.

use crate::image::ElfImage;
use damsel_core::{ControlFlowClass, DecodedInstruction, Reference};
use damsel_project::{AnalysisFact, Confidence, FactKind, FactProvenance, ObjectId, TypedStore};
use std::collections::HashMap;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ElfAnalysisError {
    #[error("project store error during ELF analysis: {0}")]
    Store(#[from] damsel_project::StoreError),
    #[error("decode error during ELF analysis: {0}")]
    Decode(#[from] damsel_core::DecodeError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElfXrefOutcome {
    pub function_windows: usize,
    pub xref_count: usize,
    pub bounds: usize,
}

const PASS: &str = "elf_analysis_v1";

/// Harvest xrefs over seeded function windows and recover bounds in one
/// pass (windows are small in v1; splitting mirrors the Mach-O passes
/// when the recovery worker grows).
pub fn harvest_elf_xrefs(
    store: &mut impl TypedStore,
    image: &ElfImage,
    source_id: i64,
    seed_addresses: &[u64],
    analyzer_version: &str,
) -> Result<ElfXrefOutcome, ElfAnalysisError> {
    let mut seeds = seed_addresses.to_vec();
    seeds.sort_unstable();
    seeds.dedup();

    let exec_ranges: Vec<(u64, u64)> = image
        .sections
        .iter()
        .filter(|s| s.executable && s.size > 0)
        .map(|s| (s.address, s.address.saturating_add(s.size)))
        .collect();

    let extents = known_extents(image);

    let provenance = FactProvenance::analyzer(PASS, analyzer_version);
    let mut outcome = ElfXrefOutcome {
        function_windows: 0,
        xref_count: 0,
        bounds: 0,
    };

    for (index, &address) in seeds.iter().enumerate() {
        let Some(&(_, section_end)) = exec_ranges
            .iter()
            .find(|(start, end)| address >= *start && address < *end)
        else {
            continue;
        };
        let window_end = seeds
            .get(index + 1)
            .copied()
            .filter(|next| *next > address && *next <= section_end)
            .unwrap_or(section_end);

        let Some(_offset) = image.vaddr_to_offset(address) else {
            continue;
        };
        let Some(bytes) = image.read_at_vaddr(address, (window_end - address) as usize) else {
            continue;
        };
        let instructions = image.decode(bytes, address)?;
        if instructions.is_empty() {
            continue;
        }
        outcome.function_windows += 1;

        let (end, stop_reason) = recover_elf_bound(
            image,
            &instructions,
            window_end,
            section_end,
            extents.get(&address).copied(),
        );

        // References → xref facts on instruction objects.
        for instruction in &instructions {
            for reference in &instruction.references {
                let payload = match reference {
                    Reference::Call { target } => format!("call|to=function:{target:#x}"),
                    Reference::Branch { target } => format!("branch|to=function:{target:#x}"),
                    Reference::IndirectCall { via } => format!("indirect_call|to=register:{via}"),
                    Reference::IndirectBranch { via } => {
                        format!("indirect_branch|to=register:{via}")
                    }
                    Reference::Data { target } => format!("data|to=data:{target:#x}"),
                    _ => continue,
                };
                let object = ObjectId::new("instruction", format!("{:#x}", instruction.address));
                store.put_fact(AnalysisFact {
                    source_id,
                    object_id: Some(object),
                    kind: FactKind::new("xref"),
                    payload,
                    confidence: Confidence::Strong,
                    provenance: provenance.clone(),
                })?;
                outcome.xref_count += 1;
            }
        }

        // Function bound fact (same payload vocabulary as recovery_v1).
        let object = ObjectId::new("function", format!("{address:#x}"));
        store.put_fact(AnalysisFact {
            source_id,
            object_id: Some(object),
            kind: FactKind::new("function_bound"),
            payload: format!("{address:#x}-{end:#x}|stop={stop_reason}"),
            confidence: Confidence::Strong,
            provenance: provenance.clone(),
        })?;
        outcome.bounds += 1;
    }

    Ok(outcome)
}

/// Function start → end of its known extent: start + symbol size for text
/// symbols with a size, and the end of the `.eh_frame` FDE range. The
/// larger wins when a function has both.
fn known_extents(image: &ElfImage) -> HashMap<u64, u64> {
    let mut extents: HashMap<u64, u64> = HashMap::new();
    let mut record = |start: u64, end: u64| {
        if end > start {
            let entry = extents.entry(start).or_insert(end);
            *entry = (*entry).max(end);
        }
    };
    for symbol in &image.symbols {
        if symbol.defined && symbol.is_text && symbol.size > 0 {
            record(symbol.address, symbol.address.saturating_add(symbol.size));
        }
    }
    if let Some(section) = image.sections.iter().find(|s| s.name == ".eh_frame")
        && let Some(bytes) = image.read_at_vaddr(section.address, section.size as usize)
    {
        for fde in crate::eh_frame::parse_eh_frame(bytes, section.address) {
            record(fde.start, fde.end);
        }
    }
    extents
}

/// End and stop reason of the function decoded into `instructions`
/// (which run from its start to `window_end`, the next function start or
/// the section end).
///
/// With a known extent the bound ends there, cut at `window_end`: the
/// symbol table or the unwind table says where the function ends, and
/// returns and traps before that point are inside it. An extent that
/// does not end on an instruction boundary is not used.
///
/// Without one, a return or trap ends the function unless an earlier
/// direct branch goes past it (blocks placed after the first return).
/// Past the first return, an unconditional jump that nothing branches
/// over ends the function too, so the bound does not run on into code
/// with no function start.
fn recover_elf_bound(
    image: &ElfImage,
    instructions: &[DecodedInstruction],
    window_end: u64,
    section_end: u64,
    extent_end: Option<u64>,
) -> (u64, &'static str) {
    let start = instructions.first().map_or(window_end, |i| i.address);
    // An extent that reaches past the window is cut by it, and the cut is
    // what ends the function. An extent that ends inside an instruction
    // is a wrong size: it is ignored and the scan below decides.
    let cut_by_window = extent_end.is_some_and(|end| end > window_end);
    let extent_end = extent_end
        .map(|end| end.min(window_end))
        .filter(|end| *end > start)
        .filter(|end| {
            instructions
                .iter()
                .any(|i| i.address + i.size as u64 == *end)
        });
    let window_reason = if window_end == section_end {
        "section_end"
    } else {
        "seed_boundary"
    };
    let mut farthest_target = start;
    let mut passed_terminator = false;
    for instruction in instructions {
        let end = instruction.address + instruction.size as u64;
        let lower = instruction.mnemonic.to_ascii_lowercase();
        let class = image.control_flow(&lower);
        if let Some(extent_end) = extent_end {
            if end >= extent_end {
                let reason = match class {
                    ControlFlowClass::Return => "return",
                    ControlFlowClass::Trap => "trap",
                    _ if cut_by_window => window_reason,
                    _ => "extent",
                };
                return (extent_end, reason);
            }
            continue;
        }
        for reference in &instruction.references {
            if let Reference::Branch { target } = reference
                && *target > instruction.address
                && *target < window_end
            {
                farthest_target = farthest_target.max(*target);
            }
        }
        match class {
            ControlFlowClass::Return | ControlFlowClass::Trap => {
                if farthest_target >= end {
                    passed_terminator = true;
                    continue;
                }
                let reason = if class == ControlFlowClass::Return {
                    "return"
                } else {
                    "trap"
                };
                return (end, reason);
            }
            // A jump through a register may be a jump table whose cases
            // follow; only a jump with a known target closes the function.
            ControlFlowClass::DirectBranch
                if passed_terminator
                    && farthest_target < end
                    && instruction
                        .references
                        .iter()
                        .any(|r| matches!(r, Reference::Branch { .. })) =>
            {
                return (end, "jump");
            }
            _ => {}
        }
    }
    (window_end, window_reason)
}
