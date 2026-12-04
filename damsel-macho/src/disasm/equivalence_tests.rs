//! Differential tests for the lookup helpers of the disassembler.
//!
//! Each `linear_*` function is the scan-based form of one helper: it asks
//! the image the same questions in the same order, with one linear scan per
//! question. The tests compare the production helper with that reference on
//! every fixture binary and on generated images whose records share
//! addresses and whose sections overlap.
//!
//! `Subject` and `subject_edges` adapt the tests to the signatures of the
//! lookup helpers; no other code in this file depends on those signatures.

use super::*;
use damsel_core::{
    Architecture, BinaryFormat, DisassemblyOptions, DyldMetadata, ExportFlags, ExportKind,
    ExportRecord, ObjcClassRecord, ObjcMetadata, ObjcNameSource, ObjcPointerKind, ObjcPointerRef,
    Platform, SliceInfo, StubKind,
};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

// ---------------------------------------------------------------------
// Production helpers under test.
// ---------------------------------------------------------------------

struct Subject<'a> {
    image: &'a BinaryImage,
    classes: ValueClassIndex,
}

impl<'a> Subject<'a> {
    fn new(image: &'a BinaryImage) -> Self {
        Self {
            image,
            classes: ValueClassIndex::build(image),
        }
    }

    fn classify(&self, value: u64, fallback: RecoveredValueKind) -> RecoveredValueKind {
        classify_recovered_value(self.image, &self.classes, value, fallback)
    }

    fn unresolved_load_reference_kind(&self, address: u64) -> Option<RecoveredValueKind> {
        unresolved_load_reference_kind(self.image, &self.classes, address)
    }

    fn indirect_target_reason(&self, target: u64) -> IndirectTargetReason {
        indirect_target_reason(&self.classes, target)
    }

    fn has_export_at(&self, address: u64) -> bool {
        self.classes.has_export_at(address)
    }

    fn relocations_for(&self, instruction: &DecodedInstruction) -> Vec<&'a Relocation> {
        overlapping_relocations(self.image, instruction)
    }
}

/// Pushes `seed` through the production de-duplication, then adds the
/// fall-through edges of `window` when one is given.
fn subject_edges(
    seed: &[ControlFlowEdge],
    window: Option<(&[DecodedInstruction], &[BasicBlock])>,
) -> Vec<ControlFlowEdge> {
    let mut edges = EdgeList::default();
    for edge in seed {
        push_edge(&mut edges, edge.clone());
    }
    if let Some((instructions, blocks)) = window {
        add_fallthrough_edges(instructions, blocks, &mut edges);
    }
    edges.into_edges()
}

// ---------------------------------------------------------------------
// Linear references.
// ---------------------------------------------------------------------

fn linear_classify(
    image: &BinaryImage,
    value: u64,
    fallback: RecoveredValueKind,
) -> RecoveredValueKind {
    if image.dyld().bindings_at_address(value).next().is_some() {
        return RecoveredValueKind::ImportPointer;
    }
    if image.dyld().stub_for_address(value).is_some() {
        return RecoveredValueKind::StubAddress;
    }
    if image.dyld().export_by_address(value).is_some() {
        return RecoveredValueKind::ExportAddress;
    }
    if image.symbols().iter().any(|symbol| {
        symbol.address == value && matches!(symbol.kind, damsel_core::SymbolKind::Text)
    }) {
        return RecoveredValueKind::FunctionPointer;
    }
    if image.objc_selector_name_at_address(value).is_some() {
        return RecoveredValueKind::ObjcSelector;
    }
    if image.objc_class_name_at_address(value).is_some() {
        return RecoveredValueKind::ObjcClass;
    }
    if image.objc_method_list_owner_at_address(value).is_some() {
        return RecoveredValueKind::ObjcMethodList;
    }
    if image.read_c_string_at_address(value, 128).is_some() {
        return RecoveredValueKind::CString;
    }
    if image.containing_section(value).is_some() {
        return RecoveredValueKind::Address;
    }
    fallback
}

fn linear_unresolved_load_reference_kind(
    image: &BinaryImage,
    address: u64,
) -> Option<RecoveredValueKind> {
    let kind = linear_classify(image, address, RecoveredValueKind::Address);
    if matches!(
        kind,
        RecoveredValueKind::ObjcSelector
            | RecoveredValueKind::ObjcClass
            | RecoveredValueKind::ObjcMethodList
    ) || image.objc_selector_ref_at_address(address).is_some()
        || image.objc_class_ref_at_address(address).is_some()
        || image.objc_imported_class_name_at_address(address).is_some()
        || image.objc_method_list_owner_at_address(address).is_some()
    {
        Some(kind)
    } else {
        None
    }
}

fn linear_indirect_target_reason(image: &BinaryImage, target: u64) -> IndirectTargetReason {
    if image.dyld().helper_for_address(target).is_some() {
        IndirectTargetReason::HelperTarget
    } else if image.dyld().stub_for_address(target).is_some() {
        IndirectTargetReason::StubTarget
    } else if image.dyld().export_by_address(target).is_some() {
        IndirectTargetReason::ExportAddress
    } else if image.dyld().bindings_at_address(target).next().is_some() {
        IndirectTargetReason::ImportPointer
    } else if image.symbols().iter().any(|symbol| {
        symbol.address == target && matches!(symbol.kind, damsel_core::SymbolKind::Text)
    }) {
        IndirectTargetReason::FunctionPointer
    } else {
        IndirectTargetReason::RegisterState
    }
}

fn linear_relocations_for<'a>(
    image: &'a BinaryImage,
    instruction: &DecodedInstruction,
) -> Vec<&'a Relocation> {
    let start = instruction.address;
    let end = instruction
        .address
        .saturating_add(u64::from(instruction.size));
    image
        .relocations()
        .iter()
        .filter(|relocation| relocation.address >= start && relocation.address < end)
        .collect()
}

fn linear_push_edge(target: &mut Vec<ControlFlowEdge>, edge: ControlFlowEdge) {
    if !target.contains(&edge) {
        target.push(edge);
    }
}

// Kept in the scan form of the helper it mirrors.
#[allow(clippy::double_ended_iterator_last)]
fn linear_add_fallthrough_edges(
    instructions: &[DecodedInstruction],
    blocks: &[BasicBlock],
    edges: &mut Vec<ControlFlowEdge>,
) {
    for block in blocks {
        let Some(last) = instructions
            .iter()
            .filter(|instruction| {
                instruction.address >= block.start_address
                    && instruction.address < block.end_address
            })
            .last()
        else {
            continue;
        };
        let lower = last.mnemonic.to_ascii_lowercase();
        if is_return_mnemonic(&lower)
            || is_unconditional_transfer_mnemonic(&lower)
            || is_terminal_trap_mnemonic(&lower)
        {
            continue;
        }
        let next_address = last.address.saturating_add(u64::from(last.size));
        if let Some(target_block) = blocks
            .iter()
            .find(|candidate| candidate.start_address == next_address)
        {
            linear_push_edge(
                edges,
                ControlFlowEdge {
                    from_block: block.id,
                    to_block: Some(target_block.id),
                    source_address: last.address,
                    target_address: Some(target_block.start_address),
                    kind: ControlFlowEdgeKind::Fallthrough,
                    via: None,
                },
            );
        }
    }
}

fn linear_edges(
    seed: &[ControlFlowEdge],
    window: Option<(&[DecodedInstruction], &[BasicBlock])>,
) -> Vec<ControlFlowEdge> {
    let mut edges = Vec::new();
    for edge in seed {
        linear_push_edge(&mut edges, edge.clone());
    }
    if let Some((instructions, blocks)) = window {
        linear_add_fallthrough_edges(instructions, blocks, &mut edges);
    }
    edges
}

/// The direct branch and call edges that `basic_block_join_addresses`
/// collects before it adds the fall-through edges.
fn direct_transfer_edges(
    instructions: &[DecodedInstruction],
    blocks: &[BasicBlock],
) -> Vec<ControlFlowEdge> {
    let instruction_addresses = instructions
        .iter()
        .map(|instruction| instruction.address)
        .collect::<BTreeSet<_>>();
    let mut edges = Vec::new();
    for instruction in instructions {
        let from_block = block_id_for_address(blocks, instruction.address).unwrap_or(0);
        for reference in &instruction.references {
            if let Reference::Branch { target } | Reference::Call { target } = reference
                && instruction_addresses.contains(target)
            {
                let kind = match reference {
                    Reference::Call { .. } => ControlFlowEdgeKind::Call,
                    _ => ControlFlowEdgeKind::Branch,
                };
                edges.push(ControlFlowEdge {
                    from_block,
                    to_block: block_id_for_address(blocks, *target),
                    source_address: instruction.address,
                    target_address: Some(*target),
                    kind,
                    via: None,
                });
            }
        }
    }
    edges
}

fn linear_join_addresses(instructions: &[DecodedInstruction]) -> BTreeSet<u64> {
    let blocks = build_basic_blocks(None, instructions);
    if blocks.len() < 2 {
        return BTreeSet::new();
    }
    let edges = linear_edges(
        &direct_transfer_edges(instructions, &blocks),
        Some((instructions, &blocks)),
    );
    let mut incoming_counts = BTreeMap::<u64, usize>::new();
    for edge in edges {
        if let Some(target_address) = edge.target_address {
            *incoming_counts.entry(target_address).or_default() += 1;
        }
    }
    blocks
        .iter()
        .filter(|block| {
            incoming_counts
                .get(&block.start_address)
                .copied()
                .unwrap_or_default()
                > 1
        })
        .map(|block| block.start_address)
        .collect()
}

// ---------------------------------------------------------------------
// Inputs.
// ---------------------------------------------------------------------

/// Every fixture binary that the loader accepts.
fn fixture_images() -> Vec<(String, BinaryImage)> {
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
    let images = paths
        .iter()
        .filter_map(|path| {
            let image = crate::load(path).ok()?;
            Some((path.file_name()?.to_string_lossy().into_owned(), image))
        })
        .collect::<Vec<_>>();
    assert!(
        images.len() >= 20,
        "expected the fixture corpus, loaded {} images",
        images.len()
    );
    images
}

fn window_request(
    range: std::ops::Range<u64>,
    include_annotations: bool,
    include_value_flow: bool,
) -> DisassemblyRequestV2 {
    DisassemblyRequestV2 {
        target: DisassemblyTarget::Address(range.start),
        range: Some(range),
        limit: DisassemblyLimit::Unlimited,
        options: DisassemblyOptions {
            include_annotations,
            include_value_flow,
        },
    }
}

fn executable_ranges(image: &BinaryImage) -> Vec<std::ops::Range<u64>> {
    image
        .sections()
        .iter()
        .filter(|section| section.executable && section.size > 0)
        .map(|section| section.address..section.address.saturating_add(section.size))
        .collect()
}

/// The decoded instructions of every executable section, with value flow
/// and annotations.
fn section_windows(image: &BinaryImage) -> Vec<Vec<DecodedInstruction>> {
    executable_ranges(image)
        .into_iter()
        .filter_map(|range| disassemble_v2(image, &window_request(range, true, true)).ok())
        .map(|result| result.instructions)
        .filter(|instructions| !instructions.is_empty())
        .collect()
}

/// Orderings of one window: as decoded, with gaps, with a repeated
/// instruction, reversed, and rotated. The last two are not address-ordered.
fn window_variants(instructions: &[DecodedInstruction]) -> Vec<Vec<DecodedInstruction>> {
    let middle = instructions.len() / 2;
    let mut repeated = instructions[..middle.max(1)].to_vec();
    repeated.extend_from_slice(&instructions[middle.max(1) - 1..]);
    let mut rotated = instructions[middle..].to_vec();
    rotated.extend_from_slice(&instructions[..middle]);
    vec![
        instructions.to_vec(),
        instructions.iter().step_by(2).cloned().collect(),
        repeated,
        instructions.iter().rev().cloned().collect(),
        rotated,
    ]
}

fn with_neighbours(seeds: BTreeSet<u64>) -> BTreeSet<u64> {
    let mut addresses = BTreeSet::new();
    for seed in seeds {
        addresses.insert(seed);
        for delta in [1, 2, 4, 8] {
            addresses.insert(seed.wrapping_add(delta));
            addresses.insert(seed.wrapping_sub(delta));
        }
    }
    addresses
}

/// Every address that a lookup could treat specially: each address the
/// image metadata names, each section boundary, a sweep through every
/// section, each value the disassembler itself recovers or references,
/// and the close neighbours of all of them.
fn candidate_addresses(image: &BinaryImage) -> BTreeSet<u64> {
    let mut seeds = BTreeSet::from([0, 1, u64::MAX]);
    seeds.extend(image.entry_point());
    let dyld = image.dyld();
    seeds.extend(dyld.function_starts.iter().copied());
    for binding in &dyld.import_bindings {
        seeds.extend(binding.address);
    }
    for stub in &dyld.stubs {
        seeds.insert(stub.stub_address);
        seeds.extend(stub.pointer_address);
        seeds.extend(stub.helper_address);
    }
    for helper in &dyld.stub_helpers {
        seeds.insert(helper.helper_address);
        seeds.extend(helper.target_stub);
        seeds.extend(helper.pointer_address);
    }
    for export in &dyld.exported_symbols {
        seeds.extend(export.address);
    }
    for symbol in image.symbols() {
        seeds.insert(symbol.address);
    }
    for import in image.imports() {
        seeds.extend(import.address);
    }
    for relocation in image.relocations() {
        seeds.insert(relocation.address);
    }
    for entry in &image.objc().pointer_refs {
        seeds.insert(entry.table_address);
        seeds.insert(entry.raw_pointer);
        seeds.extend(entry.resolved_address);
    }
    for record in &image.objc().classes {
        seeds.insert(record.class_pointer);
        seeds.extend(record.superclass_pointer);
        seeds.extend(record.metaclass_pointer);
        seeds.extend(record.ro_pointer);
        seeds.extend(record.method_list_pointer);
        seeds.extend(record.property_list_pointer);
        seeds.extend(record.protocol_list_pointer);
        seeds.extend(record.ivar_list_pointer);
    }
    for section in image.sections() {
        seeds.insert(section.address);
        seeds.insert(section.address.saturating_add(section.size));
        seeds.insert(section.address.saturating_add(section.file_size));
        let stride = usize::try_from(section.size / 1024)
            .unwrap_or(usize::MAX)
            .max(1);
        seeds.extend(
            (0..section.size.min(1 << 24))
                .step_by(stride)
                .map(|offset| section.address.wrapping_add(offset)),
        );
    }
    for instructions in section_windows(image) {
        for instruction in &instructions {
            seeds.insert(instruction.address);
            seeds.extend(instruction.recovered_values.iter().map(|value| value.value));
            for reference in &instruction.references {
                if let Reference::Call { target }
                | Reference::Branch { target }
                | Reference::Page { target }
                | Reference::Data { target } = reference
                {
                    seeds.insert(*target);
                }
            }
        }
    }
    with_neighbours(seeds)
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn pick<T: Clone>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())].clone()
    }

    fn maybe<T: Clone>(&mut self, items: &[T]) -> Option<T> {
        (self.below(3) != 0).then(|| self.pick(items))
    }
}

/// A small address pool, so that generated records share addresses often.
const POOL: [u64; 12] = [
    0,
    0x1000,
    0x1004,
    0x1008,
    0x1010,
    0x1020,
    0x1040,
    0x1080,
    0x10fc,
    0x1100,
    0x2000,
    u64::MAX - 3,
];

/// An image with random metadata over `POOL`: records that share an
/// address in every order, unnamed records ahead of named ones, sections
/// that overlap, are empty, lack file bytes, or run past the address space.
fn generated_image(rng: &mut Rng) -> BinaryImage {
    let pattern = b"alpha\0beta gamma\0\0\x01\xffdelta:eps\0\ttab\0";
    let shift = rng.below(pattern.len());
    let data: Vec<u8> = (0..0x200)
        .map(|index| pattern[(index + shift) % pattern.len()])
        .collect();

    let sections = (0..rng.below(5))
        .map(|_| Section {
            segment_name: "__TEXT".to_string(),
            name: rng
                .pick(&["__text", "__cstring", "__objc_methname", "__data"])
                .to_string(),
            address: rng.pick(&POOL),
            size: rng.pick(&[0, 4, 0x10, 0x40, 0x100, 0x1000, u64::MAX]),
            file_offset: rng.pick(&[None, Some(0), Some(0x40), Some(0x1f0)]),
            file_size: rng.pick(&[0, 8, 0x40, 0x100, 0x400]),
            kind: rng
                .pick(&["Regular", "CStringLiterals", "Text"])
                .to_string(),
            executable: rng.below(2) == 0,
        })
        .collect();

    let symbols = (0..rng.below(7))
        .map(|index| Symbol {
            name: format!("_symbol{index}"),
            address: rng.pick(&POOL),
            size: 0,
            kind: rng.pick(&[
                SymbolKind::Text,
                SymbolKind::Text,
                SymbolKind::Data,
                SymbolKind::Section,
                SymbolKind::Label,
                SymbolKind::Unknown("other".to_string()),
            ]),
            defined: rng.below(4) != 0,
            global: true,
            weak: false,
            section: None,
        })
        .collect();

    let relocations = (0..rng.below(9))
        .map(|index| Relocation {
            section: "__text".to_string(),
            address: rng.pick(&POOL).wrapping_add(rng.below(9) as u64),
            size: 4,
            kind: format!("kind{index}"),
            encoding: "raw".to_string(),
            target: format!("_target{index}"),
            addend: 0,
        })
        .collect();

    let import_bindings = (0..rng.below(5))
        .map(|_| ImportBindingRecord {
            dylib: "libexample.dylib".to_string(),
            name: rng
                .pick(&[
                    "_printf",
                    "_OBJC_CLASS_$_Example",
                    "_OBJC_METACLASS_$_Example",
                ])
                .to_string(),
            address: rng.maybe(&POOL),
            offset: None,
            addend: 0,
            ordinal: None,
            symbol_index: None,
            binding_kind: ImportBindingKind::NonLazy,
            source: ImportBindingSource::Other,
            is_weak: false,
        })
        .collect();

    let stubs = (0..rng.below(4))
        .map(|_| StubEntry {
            stub_address: rng.pick(&POOL),
            section: None,
            pointer_section: None,
            pointer_address: rng.maybe(&POOL),
            helper_address: rng.maybe(&POOL),
            binding_ordinal: None,
            stub_kind: StubKind::Lazy,
            dylib: None,
            name: None,
            source: ImportBindingSource::Stub,
        })
        .collect();

    let stub_helpers = (0..rng.below(4))
        .map(|_| StubHelperEntry {
            helper_address: rng.pick(&POOL),
            target_stub: rng.maybe(&POOL),
            stub_section: None,
            pointer_address: rng.maybe(&POOL),
            pointer_section: None,
            binding_ordinal: None,
            dylib: None,
            name: None,
        })
        .collect();

    let exported_symbols = (0..rng.below(4))
        .map(|index| ExportRecord {
            name: format!("_export{index}"),
            address: rng.maybe(&POOL),
            raw_flags: "Regular".to_string(),
            flags: ExportFlags::from_bits(0),
            kind: ExportKind::Regular,
            reexport_target: None,
            resolver_target: None,
        })
        .collect();

    let pointer_refs = (0..rng.below(7))
        .map(|index| ObjcPointerRef {
            kind: rng.pick(&[
                ObjcPointerKind::SelRef,
                ObjcPointerKind::ClassRef,
                ObjcPointerKind::ClassList,
            ]),
            table_address: rng.pick(&POOL),
            raw_pointer: rng.pick(&POOL),
            resolved_address: rng.maybe(&POOL),
            resolved_name: (rng.below(2) == 0).then(|| format!("name{index}")),
        })
        .collect();

    let classes = (0..rng.below(5))
        .map(|index| ObjcClassRecord {
            class_pointer: rng.pick(&POOL),
            name: (rng.below(2) == 0).then(|| format!("Class{index}")),
            name_source: ObjcNameSource::Runtime,
            superclass_pointer: None,
            superclass_name: None,
            metaclass_pointer: rng.maybe(&POOL),
            ro_pointer: None,
            method_list_pointer: rng.maybe(&POOL),
            property_list_pointer: rng.maybe(&POOL),
            protocol_list_pointer: rng.maybe(&POOL),
            ivar_list_pointer: rng.maybe(&POOL),
            methods: Vec::new(),
            class_methods: Vec::new(),
            properties: Vec::new(),
            ivars: Vec::new(),
            adopted_protocols: Vec::new(),
        })
        .collect();

    let data: Arc<[u8]> = data.into();
    BinaryImage::from_memory_bytes(
        Some("generated".to_string()),
        BinaryFormat::MachO,
        Architecture::Arm64,
        Endianness::Little,
        None,
        Some(Platform::unknown("macos")),
        SliceInfo {
            offset: 0,
            size: data.len() as u64,
            is_universal: false,
            cpu_subtype: 0,
        },
        Vec::new(),
        sections,
        symbols,
        Vec::new(),
        relocations,
        ObjcMetadata {
            pointer_refs,
            classes,
            ..ObjcMetadata::default()
        },
        DyldMetadata {
            import_bindings,
            stubs,
            stub_helpers,
            exported_symbols,
            ..DyldMetadata::default()
        },
        data,
    )
}

fn probe_instruction(address: u64, size: u8) -> DecodedInstruction {
    DecodedInstruction {
        address,
        size,
        opcode: 0,
        mnemonic: "nop".to_string(),
        operands: Vec::new(),
        recovered_values: Vec::new(),
        references: Vec::new(),
        annotations: Vec::new(),
    }
}

// ---------------------------------------------------------------------
// Checks.
// ---------------------------------------------------------------------

#[derive(Default)]
struct Observed {
    kinds: BTreeSet<RecoveredValueKind>,
    reasons: HashSet<IndirectTargetReason>,
    unresolved_load_kinds: usize,
}

fn assert_value_lookups_match(
    label: &str,
    image: &BinaryImage,
    subject: &Subject<'_>,
    value: u64,
    observed: &mut Observed,
) {
    for fallback in [RecoveredValueKind::Literal, RecoveredValueKind::Address] {
        let expected = linear_classify(image, value, fallback);
        assert_eq!(
            subject.classify(value, fallback),
            expected,
            "{label}: classification of {value:#x} with fallback {fallback:?}"
        );
        observed.kinds.insert(expected);
    }

    let expected = linear_unresolved_load_reference_kind(image, value);
    assert_eq!(
        subject.unresolved_load_reference_kind(value),
        expected,
        "{label}: unresolved load reference kind of {value:#x}"
    );
    observed.unresolved_load_kinds += usize::from(expected.is_some());

    let expected = linear_indirect_target_reason(image, value);
    assert_eq!(
        subject.indirect_target_reason(value),
        expected,
        "{label}: indirect target reason of {value:#x}"
    );
    observed.reasons.insert(expected);

    assert_eq!(
        subject.has_export_at(value),
        image.dyld().export_by_address(value).is_some(),
        "{label}: export at {value:#x}"
    );
}

fn assert_relocations_match(
    label: &str,
    image: &BinaryImage,
    subject: &Subject<'_>,
    instruction: &DecodedInstruction,
) -> usize {
    let expected = linear_relocations_for(image, instruction);
    let actual = subject.relocations_for(instruction);
    assert_eq!(
        actual.len(),
        expected.len(),
        "{label}: relocation count at {:#x}+{}",
        instruction.address,
        instruction.size
    );
    for (position, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
        assert!(
            std::ptr::eq(*actual, *expected),
            "{label}: relocation {position} at {:#x}+{} is {actual:?}, expected {expected:?}",
            instruction.address,
            instruction.size
        );
    }
    expected.len()
}

const EVERY_KIND_A_LOOKUP_RETURNS: [RecoveredValueKind; 10] = [
    RecoveredValueKind::ImportPointer,
    RecoveredValueKind::StubAddress,
    RecoveredValueKind::ExportAddress,
    RecoveredValueKind::FunctionPointer,
    RecoveredValueKind::ObjcSelector,
    RecoveredValueKind::ObjcClass,
    RecoveredValueKind::ObjcMethodList,
    RecoveredValueKind::CString,
    RecoveredValueKind::Address,
    RecoveredValueKind::Literal,
];

const EVERY_REASON: [IndirectTargetReason; 6] = [
    IndirectTargetReason::HelperTarget,
    IndirectTargetReason::StubTarget,
    IndirectTargetReason::ExportAddress,
    IndirectTargetReason::ImportPointer,
    IndirectTargetReason::FunctionPointer,
    IndirectTargetReason::RegisterState,
];

#[test]
fn value_lookups_match_linear_scans_on_every_fixture() {
    let mut observed = Observed::default();
    let mut checked = 0usize;
    for (name, image) in fixture_images() {
        let subject = Subject::new(&image);
        for value in candidate_addresses(&image) {
            assert_value_lookups_match(&name, &image, &subject, value, &mut observed);
            checked += 1;
        }
    }
    assert!(checked > 10_000, "only {checked} candidate addresses");
    for kind in EVERY_KIND_A_LOOKUP_RETURNS {
        assert!(
            observed.kinds.contains(&kind),
            "no fixture address classifies as {kind:?}"
        );
    }
    for reason in EVERY_REASON {
        assert!(
            observed.reasons.contains(&reason),
            "no fixture address has indirect target reason {reason:?}"
        );
    }
    assert!(observed.unresolved_load_kinds > 0);
}

#[test]
fn value_lookups_match_linear_scans_when_records_share_addresses() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut observed = Observed::default();
    for round in 0..2_000 {
        let image = generated_image(&mut rng);
        let subject = Subject::new(&image);
        let label = format!("generated image {round}");
        let mut seeds = BTreeSet::from(POOL);
        for section in image.sections() {
            seeds.insert(section.address.saturating_add(section.size));
            seeds.insert(section.address.saturating_add(section.file_size));
        }
        for value in with_neighbours(seeds) {
            assert_value_lookups_match(&label, &image, &subject, value, &mut observed);
        }
    }
    for kind in EVERY_KIND_A_LOOKUP_RETURNS {
        assert!(
            observed.kinds.contains(&kind),
            "no generated address classifies as {kind:?}"
        );
    }
    for reason in EVERY_REASON {
        assert!(
            observed.reasons.contains(&reason),
            "no generated address has indirect target reason {reason:?}"
        );
    }
    assert!(observed.unresolved_load_kinds > 0);
}

/// The first record that matches an address decides, even when a later
/// record at the same address would give a different answer.
#[test]
fn first_matching_record_decides_the_classification() {
    let pointer_ref = |kind, table_address, resolved_name: Option<&str>| ObjcPointerRef {
        kind,
        table_address,
        raw_pointer: 0,
        resolved_address: None,
        resolved_name: resolved_name.map(str::to_string),
    };
    let class = |class_pointer, name: Option<&str>, method_list_pointer| ObjcClassRecord {
        class_pointer,
        name: name.map(str::to_string),
        name_source: ObjcNameSource::Runtime,
        superclass_pointer: None,
        superclass_name: None,
        metaclass_pointer: None,
        ro_pointer: None,
        method_list_pointer,
        property_list_pointer: None,
        protocol_list_pointer: None,
        ivar_list_pointer: None,
        methods: Vec::new(),
        class_methods: Vec::new(),
        properties: Vec::new(),
        ivars: Vec::new(),
        adopted_protocols: Vec::new(),
    };
    let data: Arc<[u8]> = vec![0u8; 16].into();
    let image = BinaryImage::from_memory_bytes(
        Some("first-match".to_string()),
        BinaryFormat::MachO,
        Architecture::Arm64,
        Endianness::Little,
        None,
        Some(Platform::unknown("macos")),
        SliceInfo {
            offset: 0,
            size: 16,
            is_universal: false,
            cpu_subtype: 0,
        },
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        ObjcMetadata {
            pointer_refs: vec![
                // 0x100: the unnamed selector reference comes first.
                pointer_ref(ObjcPointerKind::SelRef, 0x100, None),
                pointer_ref(ObjcPointerKind::SelRef, 0x100, Some("later")),
                // 0x200: the named selector reference comes first.
                pointer_ref(ObjcPointerKind::SelRef, 0x200, Some("first")),
                pointer_ref(ObjcPointerKind::SelRef, 0x200, None),
                // 0x300: an unnamed class record, then a named class reference.
                pointer_ref(ObjcPointerKind::ClassRef, 0x300, Some("Referenced")),
                // 0x400: an unnamed class record and an unnamed class reference.
                pointer_ref(ObjcPointerKind::ClassList, 0x400, None),
                pointer_ref(ObjcPointerKind::ClassRef, 0x400, Some("later")),
            ],
            classes: vec![
                class(0x300, None, None),
                class(0x300, Some("Later"), None),
                class(0x400, None, None),
                // 0x500: the unnamed owner of the method list comes first.
                class(0x10, None, Some(0x500)),
                class(0x20, Some("Owner"), Some(0x500)),
                // 0x600: the named owner comes first.
                class(0x30, Some("Owner"), Some(0x600)),
                class(0x40, None, Some(0x600)),
            ],
            ..ObjcMetadata::default()
        },
        DyldMetadata::default(),
        data,
    );
    let subject = Subject::new(&image);
    let literal = RecoveredValueKind::Literal;
    for (value, expected) in [
        (0x100, literal),
        (0x200, RecoveredValueKind::ObjcSelector),
        (0x300, RecoveredValueKind::ObjcClass),
        (0x400, literal),
        (0x500, literal),
        (0x600, RecoveredValueKind::ObjcMethodList),
        (0x20, RecoveredValueKind::ObjcClass),
        (0x10, literal),
    ] {
        assert_eq!(
            linear_classify(&image, value, literal),
            expected,
            "linear classification of {value:#x}"
        );
        assert_eq!(
            subject.classify(value, literal),
            expected,
            "classification of {value:#x}"
        );
    }
}

#[test]
fn fallthrough_edges_match_the_block_scan_on_every_fixture() {
    let mut fallthrough_edges = 0usize;
    for (name, image) in fixture_images() {
        for instructions in section_windows(&image) {
            let decoded_blocks = build_basic_blocks(Some(&image), &instructions);
            for (variant_index, variant) in window_variants(&instructions).iter().enumerate() {
                let label = format!("{name}, window variant {variant_index}");
                for blocks in [
                    build_basic_blocks(None, variant),
                    build_basic_blocks(Some(&image), variant),
                    decoded_blocks.clone(),
                ] {
                    let expected = linear_edges(&[], Some((variant, &blocks)));
                    assert_eq!(
                        subject_edges(&[], Some((variant, &blocks))),
                        expected,
                        "{label}: fall-through edges"
                    );
                    fallthrough_edges += expected.len();

                    // Fall-through edges that are already present are not
                    // added again, and edges from other sources keep their
                    // place ahead of them.
                    let mut seed = direct_transfer_edges(variant, &blocks);
                    seed.extend(expected.iter().rev().step_by(2).cloned());
                    assert_eq!(
                        subject_edges(&seed, Some((variant, &blocks))),
                        linear_edges(&seed, Some((variant, &blocks))),
                        "{label}: fall-through edges after existing edges"
                    );
                }
            }
        }
    }
    assert!(
        fallthrough_edges > 1_000,
        "only {fallthrough_edges} fall-through edges"
    );
}

#[test]
fn join_addresses_match_the_block_scan_on_every_fixture() {
    let mut joins = 0usize;
    for (name, image) in fixture_images() {
        for instructions in section_windows(&image) {
            for (variant_index, variant) in window_variants(&instructions).iter().enumerate() {
                let expected = linear_join_addresses(variant);
                assert_eq!(
                    basic_block_join_addresses(variant),
                    expected,
                    "{name}, window variant {variant_index}: join addresses"
                );
                joins += expected.len();
            }
        }
    }
    assert!(joins > 100, "only {joins} join addresses");
}

#[test]
fn edge_deduplication_matches_the_contains_scan() {
    let kinds = [
        ControlFlowEdgeKind::Fallthrough,
        ControlFlowEdgeKind::Branch,
        ControlFlowEdgeKind::ConditionalBranch,
        ControlFlowEdgeKind::Call,
        ControlFlowEdgeKind::IndirectCall,
        ControlFlowEdgeKind::IndirectBranch,
        ControlFlowEdgeKind::Return,
    ];
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let mut dropped = 0usize;
    for round in 0..500 {
        let seed = (0..rng.below(48))
            .map(|_| ControlFlowEdge {
                from_block: rng.below(2),
                to_block: rng.maybe(&[0, 1]),
                source_address: rng.pick(&[0x1000, 0x1004]),
                target_address: rng.maybe(&[0x1000, 0x2000]),
                kind: rng.pick(&kinds),
                via: rng.maybe(&["x16".to_string(), "x17".to_string()]),
            })
            .collect::<Vec<_>>();
        let expected = linear_edges(&seed, None);
        assert_eq!(subject_edges(&seed, None), expected, "edge list {round}");
        dropped += seed.len() - expected.len();
    }
    assert!(dropped > 100, "only {dropped} duplicate edges");

    // The edges of real windows, each offered twice.
    for (name, image) in fixture_images() {
        for instructions in section_windows(&image) {
            let blocks = build_basic_blocks(Some(&image), &instructions);
            let mut seed = direct_transfer_edges(&instructions, &blocks);
            seed.extend(seed.clone());
            assert_eq!(
                subject_edges(&seed, Some((&instructions, &blocks))),
                linear_edges(&seed, Some((&instructions, &blocks))),
                "{name}: repeated edges"
            );
        }
    }
}

#[test]
fn relocation_lookup_matches_the_linear_filter() {
    let mut matched = 0usize;
    for (name, image) in fixture_images() {
        let subject = Subject::new(&image);
        for instructions in section_windows(&image) {
            for instruction in &instructions {
                matched += assert_relocations_match(&name, &image, &subject, instruction);
            }
        }
        for relocation in image.relocations() {
            for address in with_neighbours(BTreeSet::from([relocation.address])) {
                for size in [0, 1, 4, 15, u8::MAX] {
                    let probe = probe_instruction(address, size);
                    matched += assert_relocations_match(&name, &image, &subject, &probe);
                }
            }
        }
    }
    assert!(matched > 100, "only {matched} fixture relocations matched");

    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut matched = 0usize;
    for round in 0..500 {
        let image = generated_image(&mut rng);
        let subject = Subject::new(&image);
        let label = format!("generated image {round}");
        for address in with_neighbours(BTreeSet::from(POOL)) {
            for size in [0, 1, 4, 15, u8::MAX] {
                let probe = probe_instruction(address, size);
                matched += assert_relocations_match(&label, &image, &subject, &probe);
            }
        }
    }
    assert!(
        matched > 1_000,
        "only {matched} generated relocations matched"
    );
}

/// One annotation index serves every window of an image: the result is the
/// same as with an index built for that window alone.
#[test]
fn shared_annotation_index_matches_an_index_per_window() {
    let mut windows = 0usize;
    for (name, image) in fixture_images() {
        let shared = AnnotationIndex::build(&image);
        let mut requests = Vec::new();
        for range in executable_ranges(&image) {
            for (include_annotations, include_value_flow) in
                [(true, true), (true, false), (false, true), (false, false)]
            {
                requests.push(window_request(
                    range.clone(),
                    include_annotations,
                    include_value_flow,
                ));
            }
            let starts = image
                .dyld()
                .function_starts
                .iter()
                .copied()
                .chain(image.symbols().iter().map(|symbol| symbol.address))
                .filter(|start| range.contains(start))
                .collect::<BTreeSet<_>>();
            let ends = starts.iter().skip(1).copied().chain([range.end]);
            for (start, end) in starts.iter().copied().zip(ends) {
                requests.push(window_request(start..end, true, true));
                requests.push(window_request(start..end, false, false));
            }
        }
        for request in &requests {
            let fresh = disassemble_v2(&image, request);
            let reused = disassemble_v2_with_index(&image, &shared, request);
            match (fresh, reused) {
                (Ok(fresh), Ok(reused)) => {
                    assert_eq!(reused, fresh, "{name}: window {:?}", request.range);
                }
                (fresh, reused) => assert_eq!(
                    format!("{reused:?}"),
                    format!("{fresh:?}"),
                    "{name}: window {:?}",
                    request.range
                ),
            }
            windows += 1;
        }
    }
    assert!(windows > 200, "only {windows} windows");
}

/// An index built from another image is not used: the window is
/// disassembled as `disassemble_v2` does it.
#[test]
fn annotation_index_of_another_image_is_not_used() {
    let images = fixture_images();
    let mut would_differ = 0usize;
    for pair in images.windows(2) {
        let (other_name, other) = &pair[0];
        let (name, image) = &pair[1];
        let other_index = AnnotationIndex::build(other);
        for range in executable_ranges(image) {
            let request = window_request(range, true, true);
            let Ok(expected) = disassemble_v2(image, &request) else {
                continue;
            };
            let actual = disassemble_v2_with_index(image, &other_index, &request)
                .expect("disassemble with the index of another image");
            assert_eq!(actual, expected, "{name} with the index of {other_name}");

            let unguarded = disassemble_impl_with_tables(image, &other_index.tables, &request)
                .expect("disassemble without the image check")
                .into_v2();
            would_differ += usize::from(unguarded != expected);
        }
    }
    assert!(
        would_differ > 0,
        "no fixture pair shows a difference without the image check"
    );
}

// ---------------------------------------------------------------------
// Annotation tables.
// ---------------------------------------------------------------------

/// An image with a text section and a stub section, with these symbols
/// (name, address, size, defined): names that repeat, symbols without
/// a size, undefined ones, and symbols at an address of no section.
fn image_with_symbols(symbols: &[(&str, u64, u64, bool)]) -> BinaryImage {
    let section = |name: &str, address: u64, file_offset: u64| Section {
        segment_name: "__TEXT".to_string(),
        name: name.to_string(),
        address,
        size: 0x40,
        file_offset: Some(file_offset),
        file_size: 0x40,
        kind: "Text".to_string(),
        executable: true,
    };
    let symbols = symbols
        .iter()
        .map(|(name, address, size, defined)| Symbol {
            name: name.to_string(),
            address: *address,
            size: *size,
            kind: SymbolKind::Text,
            defined: *defined,
            global: true,
            weak: false,
            section: None,
        })
        .collect();
    let data: Arc<[u8]> = (0..0x80u32)
        .flat_map(|word| (0xd503_201f_u32 ^ word).to_le_bytes())
        .collect::<Vec<u8>>()
        .into();
    BinaryImage::from_memory_bytes(
        Some("symbols".to_string()),
        BinaryFormat::MachO,
        Architecture::Arm64,
        Endianness::Little,
        None,
        Some(Platform::unknown("macos")),
        SliceInfo {
            offset: 0,
            size: data.len() as u64,
            is_universal: false,
            cpu_subtype: 0,
        },
        Vec::new(),
        vec![
            section("__text", 0x1000, 0),
            section("__stubs", 0x1040, 0x40),
        ],
        symbols,
        Vec::new(),
        Vec::new(),
        ObjcMetadata::default(),
        DyldMetadata::default(),
        data,
    )
}

/// Images that exercise the symbol tables: the fixtures, the generated
/// images, and images whose symbols repeat names and addresses.
fn images_with_symbols() -> Vec<(String, BinaryImage)> {
    let mut images = fixture_images();
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    for round in 0..300 {
        images.push((
            format!("generated image {round}"),
            generated_image(&mut rng),
        ));
    }
    images.push((
        "repeated".to_string(),
        image_with_symbols(&[
            ("_a", 0x1000, 0, true),
            ("_b", 0x1008, 0, true),
            ("_a", 0x1010, 0, true),
            ("_c", 0x1008, 0x10, true),
            ("_c", 0x1008, 0, false),
            ("", 0x1010, 0, true),
            ("_gone", 0x1018, 0, false),
            ("_e", 0x1020, 0, true),
            ("_stub", 0x1040, 0, true),
            ("_stub2", 0x1048, 0, true),
            ("_zero", 0, 0, true),
            ("_outside", 0x9000, 0, true),
            ("_d", 0x1008, 4, true),
        ]),
    ));
    images.push(("no symbols".to_string(), image_with_symbols(&[])));
    images
}

fn names_of(image: &BinaryImage) -> Vec<String> {
    image
        .symbols()
        .iter()
        .map(|symbol| symbol.name.clone())
        .chain(["_missing".to_string(), "_symbol0".to_string()])
        .collect()
}

fn same_symbols<'a>(left: impl Iterator<Item = &'a Symbol>, right: Vec<&Symbol>) -> bool {
    let left = left.collect::<Vec<_>>();
    left.len() == right.len()
        && left
            .iter()
            .zip(&right)
            .all(|(left, right)| std::ptr::eq(*left, *right))
}

/// What the tables say about symbols is what a scan of the symbol table
/// says: the first symbol of a name, the symbols at an address, and the
/// next symbol of a section.
#[test]
fn symbol_tables_match_linear_scans() {
    let mut boundaries = 0usize;
    let mut repeated_names = 0usize;
    for (name, image) in images_with_symbols() {
        let tables = AnnotationTables::build(&image);
        assert!(tables.is_for(&image), "{name}");
        for symbol_name in names_of(&image) {
            let found = tables.symbol_by_name(&image, &symbol_name);
            let linear = image.symbol_by_name(&symbol_name);
            assert_eq!(
                found.map(|symbol| symbol as *const Symbol),
                linear.map(|symbol| symbol as *const Symbol),
                "{name}: symbol `{symbol_name}`"
            );
            repeated_names += usize::from(
                image
                    .symbols()
                    .iter()
                    .filter(|symbol| symbol.name == symbol_name)
                    .count()
                    > 1,
            );
        }
        let addresses = image
            .symbols()
            .iter()
            .map(|symbol| symbol.address)
            .chain(POOL)
            .chain([0x1004, 0x103c, 0x1044])
            .collect::<BTreeSet<_>>();
        for address in addresses {
            assert!(
                same_symbols(
                    tables.defined_symbols_at(&image, address),
                    image
                        .symbols()
                        .iter()
                        .filter(|symbol| symbol.defined && symbol.address == address)
                        .collect()
                ),
                "{name}: defined symbols at {address:#x}"
            );
            assert!(
                same_symbols(
                    tables.annotation_symbols(&image, address),
                    image
                        .symbols()
                        .iter()
                        .filter(|symbol| symbol.defined && symbol.address != 0)
                        .filter(|symbol| symbol.address == address)
                        .collect()
                ),
                "{name}: annotation symbols at {address:#x}"
            );
        }
        for symbol in image.symbols() {
            let Some(section) = image.containing_section(symbol.address) else {
                continue;
            };
            assert_eq!(
                tables.next_symbol_boundary(&image, symbol, section),
                next_symbol_boundary(&image, symbol, section),
                "{name}: after `{}` at {:#x}",
                symbol.name,
                symbol.address
            );
            boundaries += 1;
        }
    }
    assert!(boundaries > 100, "only {boundaries} boundaries");
    assert!(repeated_names > 0, "no repeated name was looked up");
}

/// A request for a symbol is answered the same with the tables and without:
/// the window, the instructions and the error of a symbol that is not there.
#[test]
fn disassembly_by_symbol_with_tables_matches_disassemble_v2() {
    let mut answered = 0usize;
    let mut refused = 0usize;
    for (name, image) in images_with_symbols() {
        // A section that runs to the end of the address space overflows
        // the window arithmetic of `disassemble_v2` itself, with or
        // without tables.
        let wraps = image
            .sections()
            .iter()
            .any(|section| section.size > 0x10000 || section.address > 0x1_0000_0000_0000);
        if name.starts_with("generated") && wraps {
            continue;
        }
        let tables = AnnotationTables::build(&image);
        for symbol_name in names_of(&image) {
            for limit in [
                DisassemblyLimit::Unlimited,
                DisassemblyLimit::Instructions(3),
                DisassemblyLimit::Bytes(10),
            ] {
                for (include_annotations, include_value_flow) in [(true, false), (false, true)] {
                    let request = DisassemblyRequestV2 {
                        target: DisassemblyTarget::Symbol(symbol_name.clone()),
                        range: None,
                        limit,
                        options: damsel_core::DisassemblyOptions {
                            include_annotations,
                            include_value_flow,
                        },
                    };
                    let plain = disassemble_v2(&image, &request);
                    let with_tables = disassemble_v2_with_tables(&image, &tables, &request);
                    match (&plain, &with_tables) {
                        (Ok(plain), Ok(with_tables)) => {
                            assert_eq!(plain, with_tables, "{name}: `{symbol_name}`");
                            answered += 1;
                        }
                        _ => {
                            assert_eq!(
                                format!("{plain:?}"),
                                format!("{with_tables:?}"),
                                "{name}: `{symbol_name}`"
                            );
                            refused += 1;
                        }
                    }
                }
            }
        }
    }
    assert!(answered > 200, "only {answered} answers");
    assert!(refused > 50, "only {refused} refusals");
}

/// Tables of an image with other lists are not used: the request is
/// answered as `disassemble_v2` answers it.
#[test]
fn tables_of_a_differently_shaped_image_are_not_used() {
    let small = image_with_symbols(&[("_a", 0x1000, 0, true)]);
    let large = image_with_symbols(&[
        ("_a", 0x1000, 0, true),
        ("_b", 0x1008, 0, true),
        ("_c", 0x1010, 0, true),
    ]);
    let tables = AnnotationTables::build(&small);
    assert!(tables.is_for(&small));
    assert!(!tables.is_for(&large));
    let request = DisassemblyRequestV2 {
        target: DisassemblyTarget::Symbol("_b".to_string()),
        range: None,
        limit: DisassemblyLimit::Unlimited,
        options: damsel_core::DisassemblyOptions {
            include_annotations: true,
            include_value_flow: false,
        },
    };
    assert_eq!(
        disassemble_v2_with_tables(&large, &tables, &request).expect("answer"),
        disassemble_v2(&large, &request).expect("answer")
    );
}

/// The tables count the builds of a thread, one for each table built.
#[test]
fn building_tables_is_counted() {
    let image = image_with_symbols(&[("_a", 0x1000, 0, true)]);
    let before = crate::annotation_index_builds();
    let tables = AnnotationTables::build(&image);
    let _ = AnnotationIndex::build(&image);
    let request = DisassemblyRequestV2 {
        target: DisassemblyTarget::Symbol("_a".to_string()),
        range: None,
        limit: DisassemblyLimit::Instructions(2),
        options: damsel_core::DisassemblyOptions::default(),
    };
    let _ = disassemble_v2(&image, &request);
    assert_eq!(crate::annotation_index_builds() - before, 3);
    let _ = disassemble_v2_with_tables(&image, &tables, &request);
    assert_eq!(crate::annotation_index_builds() - before, 3);
}

/// The size the tables report follows what they hold.
#[test]
fn table_size_follows_the_records() {
    let few = image_with_symbols(&[("_a", 0x1000, 0, true)]);
    let many_names: Vec<String> = (0..2000).map(|index| format!("_symbol{index}")).collect();
    let many = image_with_symbols(
        &many_names
            .iter()
            .enumerate()
            .map(|(index, name)| (name.as_str(), 0x1000 + index as u64 * 4, 0, true))
            .collect::<Vec<_>>(),
    );
    let few = AnnotationTables::build(&few).heap_bytes();
    let mut many_tables = AnnotationTables::build(&many);
    let many_bytes = many_tables.heap_bytes();
    // Two tables of 16 bytes for every symbol.
    assert!(many_bytes >= 2000 * 32, "{many_bytes}");
    assert!(many_bytes > few * 100, "{many_bytes} against {few}");
    // The value-flow table counts once a window has asked for it.
    let request = DisassemblyRequestV2 {
        target: DisassemblyTarget::Section("__text".to_string()),
        range: None,
        limit: DisassemblyLimit::Instructions(4),
        options: damsel_core::DisassemblyOptions {
            include_annotations: false,
            include_value_flow: true,
        },
    };
    disassemble_v2_with_tables(&many, &many_tables, &request).expect("answer");
    assert!(many_tables.heap_bytes() > many_bytes);
    many_tables.value_classes = OnceLock::new();
    assert_eq!(many_tables.heap_bytes(), many_bytes);
}
