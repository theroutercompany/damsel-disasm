//! ELF engine passes (Wave 5B.4): xrefs and recovery over the decoder of
//! the image's architecture (`ElfImage::decode`) — the same fact
//! vocabulary as the Mach-O passes, so Wave 4 queries work unchanged.
//! Strings arrive with the ELF strings unit.

use crate::image::ElfImage;
use damsel_core::{ControlFlowClass, DecodedInstruction, Reference};
use damsel_project::{AnalysisFact, Confidence, FactKind, FactProvenance, ObjectId, TypedStore};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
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

/// Harvest xrefs over seeded function windows and recover bounds.
///
/// A direct call from inside a recovered function to an address with no
/// seed starts a function too. Such an address gets a `seed` fact
/// `call_target`, and the windows around it are cut again at it.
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

    let exec_ranges = image.executable_ranges();
    let extents = known_extents(image);

    let provenance = FactProvenance::analyzer(PASS, analyzer_version);
    let mut outcome = ElfXrefOutcome {
        function_windows: 0,
        xref_count: 0,
        bounds: 0,
    };
    // start → (end, stop reason). Written after discovery, because a
    // discovered function start can cut the function before it.
    let mut bounds: BTreeMap<u64, (u64, &'static str)> = BTreeMap::new();
    // Direct call targets seen inside recovered functions.
    let mut call_targets: Vec<u64> = Vec::new();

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
        outcome.xref_count += put_xrefs(store, source_id, &provenance, &instructions, None)?;
        collect_call_targets(&instructions, end, &mut call_targets);
        bounds.insert(address, (end, stop_reason));
    }

    let discovered = discover_call_targets(image, &exec_ranges, &extents, &seeds, call_targets)?;
    if !discovered.is_empty() {
        outcome.xref_count += cut_windows_at_discovered(
            store,
            image,
            source_id,
            &provenance,
            &exec_ranges,
            &extents,
            &seeds,
            &discovered,
            &mut bounds,
            &mut outcome.function_windows,
        )?;
        for address in &discovered {
            if !bounds.contains_key(address) {
                continue;
            }
            store.put_fact(AnalysisFact {
                source_id,
                object_id: Some(ObjectId::new("function", format!("{address:#x}"))),
                kind: FactKind::new("seed"),
                payload: SEED_CALL_TARGET.to_string(),
                confidence: Confidence::Strong,
                provenance: provenance.clone(),
            })?;
        }
    }

    // Function bound facts (same payload vocabulary as recovery_v1).
    for (address, (end, stop_reason)) in &bounds {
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

/// Seed kind of a function start found as the target of a direct call.
const SEED_CALL_TARGET: &str = "call_target";

/// Store the references of `instructions` as xref facts on instruction
/// objects. Instructions whose address is in `already_stored` are left
/// out. Returns the number of facts stored.
fn put_xrefs(
    store: &mut impl TypedStore,
    source_id: i64,
    provenance: &FactProvenance,
    instructions: &[DecodedInstruction],
    already_stored: Option<&HashSet<u64>>,
) -> Result<usize, ElfAnalysisError> {
    let mut count = 0;
    for instruction in instructions {
        if already_stored.is_some_and(|stored| stored.contains(&instruction.address)) {
            continue;
        }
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
            count += 1;
        }
    }
    Ok(count)
}

/// Targets of the direct calls among the instructions before `end`
/// (the end of the function's bound). Bytes after the bound may be data
/// or padding, and a call decoded from those says nothing.
fn collect_call_targets(instructions: &[DecodedInstruction], end: u64, targets: &mut Vec<u64>) {
    for instruction in instructions {
        if instruction.address >= end {
            break;
        }
        for reference in &instruction.references {
            if let Reference::Call { target } = reference {
                targets.push(*target);
            }
        }
    }
}

/// The exec range that holds `address`.
fn range_of(exec_ranges: &[(u64, u64)], address: u64) -> Option<(u64, u64)> {
    exec_ranges
        .iter()
        .copied()
        .find(|(start, end)| address >= *start && address < *end)
}

/// Function starts found by following direct calls: from `call_targets`
/// (seen inside the seeded functions) and then from the functions found
/// that way. Sorted.
///
/// A target is a function start when it lies in executable bytes, is
/// not a seed, is not inside the known extent of another function, and
/// is not in a PLT section (a PLT stub is an import, which binding
/// facts describe).
fn discover_call_targets(
    image: &ElfImage,
    exec_ranges: &[(u64, u64)],
    extents: &HashMap<u64, u64>,
    seeds: &[u64],
    call_targets: Vec<u64>,
) -> Result<Vec<u64>, ElfAnalysisError> {
    let mut starts: BTreeSet<u64> = seeds.iter().copied().collect();
    let initial = starts.len();
    let plt: Vec<(u64, u64)> = image
        .sections
        .iter()
        .filter(|s| s.name.starts_with(".plt") || s.name.starts_with(".iplt"))
        .map(|s| (s.address, s.address.saturating_add(s.size)))
        .collect();
    // Known extents as sorted ranges that do not overlap.
    let mut covered: Vec<(u64, u64)> = Vec::new();
    let mut covered_ready = false;
    let instruction_align = match image.architecture {
        damsel_core::Architecture::X86_64 => 1,
        _ => 4,
    };

    let mut discovered = Vec::new();
    let mut queue = call_targets;
    while let Some(target) = queue.pop() {
        if starts.contains(&target) || target % instruction_align != 0 {
            continue;
        }
        let Some((_, section_end)) = range_of(exec_ranges, target) else {
            continue;
        };
        if plt
            .iter()
            .any(|(start, end)| target >= *start && target < *end)
        {
            continue;
        }
        if !covered_ready {
            covered = merged_ranges(extents);
            covered_ready = true;
        }
        let inside = covered.partition_point(|(start, _)| *start < target);
        if inside > 0 && covered[inside - 1].1 > target {
            continue;
        }
        let limit = starts
            .range(target + 1..)
            .next()
            .copied()
            .filter(|next| *next <= section_end)
            .unwrap_or(section_end);
        let Some((instructions, end)) = decode_function(image, target, limit, section_end)? else {
            continue;
        };
        starts.insert(target);
        discovered.push(target);
        collect_call_targets(&instructions, end, &mut queue);
    }
    debug_assert_eq!(starts.len(), initial + discovered.len());
    discovered.sort_unstable();
    Ok(discovered)
}

/// `extents` as sorted ranges, with ranges that overlap or touch merged.
fn merged_ranges(extents: &HashMap<u64, u64>) -> Vec<(u64, u64)> {
    let mut ranges: Vec<(u64, u64)> = extents.iter().map(|(s, e)| (*s, *e)).collect();
    ranges.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// Longest encoded instruction of any supported machine (x86_64).
const MAX_INSTRUCTION_LEN: u64 = 15;

/// Decode the function at `start` (no known extent) up to the end of
/// its bound, without decoding the whole window to `limit`: a window can
/// be a whole section, and a function is usually a small part of it.
/// Returns the instructions read and the end of the bound; `None` when
/// the bytes cannot be read.
fn decode_function(
    image: &ElfImage,
    start: u64,
    limit: u64,
    section_end: u64,
) -> Result<Option<(Vec<DecodedInstruction>, u64)>, ElfAnalysisError> {
    // Most functions are small. A window can run to the section end,
    // so the first read is short and grows only when the function does.
    let mut chunk: u64 = 256;
    loop {
        let length = (limit - start).min(chunk);
        let whole = length == limit - start;
        let Some(bytes) = image.read_at_vaddr(start, length as usize) else {
            return Ok(None);
        };
        let mut instructions = image.decode(bytes, start)?;
        if !whole {
            // An instruction near the cut may be decoded from part of
            // its bytes. Keep the ones that had all their bytes.
            let safe_end = start + length - MAX_INSTRUCTION_LEN;
            instructions.retain(|i| i.address < safe_end);
        }
        if instructions.is_empty() && whole {
            return Ok(None);
        }
        let (end, _) = recover_elf_bound(image, &instructions, limit, section_end, None);
        if whole || end < limit {
            return Ok(Some((instructions, end)));
        }
        chunk *= 4;
    }
}

/// Recompute the windows that the `discovered` starts cut: the bound of
/// the seeded function before each one, and the bound of each
/// discovered function. References in a discovered function's window
/// are stored unless the first pass already stored them (it read those
/// bytes as the tail of the window before). Returns the number of xref
/// facts stored.
#[allow(clippy::too_many_arguments)]
fn cut_windows_at_discovered(
    store: &mut impl TypedStore,
    image: &ElfImage,
    source_id: i64,
    provenance: &FactProvenance,
    exec_ranges: &[(u64, u64)],
    extents: &HashMap<u64, u64>,
    seeds: &[u64],
    discovered: &[u64],
    bounds: &mut BTreeMap<u64, (u64, &'static str)>,
    function_windows: &mut usize,
) -> Result<usize, ElfAnalysisError> {
    let mut all: Vec<u64> = seeds.iter().chain(discovered).copied().collect();
    all.sort_unstable();
    all.dedup();
    let window_end_of = |address: u64, section_end: u64| {
        let next = all.partition_point(|start| *start <= address);
        all.get(next)
            .copied()
            .filter(|next| *next <= section_end)
            .unwrap_or(section_end)
    };

    let mut xrefs = 0;
    let mut index = 0;
    while index < discovered.len() {
        let first = discovered[index];
        let Some((range_start, section_end)) = range_of(exec_ranges, first) else {
            index += 1;
            continue;
        };
        // The seeded function whose first-pass window holds `first`,
        // and the end of that window (the next seed or the section end).
        let before = seeds.partition_point(|seed| *seed < first);
        let owner = before
            .checked_sub(1)
            .map(|i| seeds[i])
            .filter(|seed| *seed >= range_start && bounds.contains_key(seed));
        let group_end = seeds
            .get(before)
            .copied()
            .filter(|next| *next <= section_end)
            .unwrap_or(section_end);
        let group_len = discovered[index..].partition_point(|start| *start < group_end);
        let group = &discovered[index..index + group_len];
        index += group_len.max(1);

        // What the first pass read in this window: the owner's bound is
        // recomputed from the part before the first discovered start,
        // and the addresses tell which references are already stored.
        let mut stored: Option<HashSet<u64>> = None;
        if let Some(owner) = owner
            && let Some(bytes) = image.read_at_vaddr(owner, (group_end - owner) as usize)
        {
            let mut instructions = image.decode(bytes, owner)?;
            stored = Some(
                instructions
                    .iter()
                    .filter(|i| i.address >= first)
                    .map(|i| i.address)
                    .collect(),
            );
            instructions.retain(|i| i.address + i.size as u64 <= first);
            // With no whole instruction before the new start, the
            // owner still ends there: two bounds never overlap.
            let bound = if instructions.is_empty() {
                (first, "seed_boundary")
            } else {
                recover_elf_bound(
                    image,
                    &instructions,
                    first,
                    section_end,
                    extents.get(&owner).copied(),
                )
            };
            bounds.insert(owner, bound);
        }

        for &start in group {
            let window_end = window_end_of(start, section_end);
            let Some(bytes) = image.read_at_vaddr(start, (window_end - start) as usize) else {
                continue;
            };
            let instructions = image.decode(bytes, start)?;
            if instructions.is_empty() {
                continue;
            }
            *function_windows += 1;
            let bound = recover_elf_bound(image, &instructions, window_end, section_end, None);
            xrefs += put_xrefs(store, source_id, provenance, &instructions, stored.as_ref())?;
            bounds.insert(start, bound);
        }
    }
    Ok(xrefs)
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
