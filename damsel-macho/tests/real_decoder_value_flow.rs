//! Value flow on real decoder output: each test writes instruction bytes
//! over `_main` in an in-memory copy of a fixture, loads the copy with the
//! real loader and disassembles it with value flow on. No operand is built
//! by hand.

use damsel_core::{
    DecodedInstruction, DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2,
    DisassemblyTarget,
};
use damsel_macho::{disassemble_v2, load, load_bytes};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(name)
}

/// Writes `code` at `_main` and returns the value-flow disassembly of it.
fn value_flow_at_main(code: &[u8]) -> Vec<DecodedInstruction> {
    let path = fixture("arm64-symbolized");
    let image = load(&path).expect("load fixture");
    let main = image.symbol_by_name("_main").expect("_main exists").address;
    let section = image
        .sections()
        .iter()
        .find(|section| main >= section.address && main < section.address + section.size)
        .expect("section holds _main");
    let file_offset =
        section.file_offset.expect("_main section is file-backed") + (main - section.address);
    let start = usize::try_from(file_offset).expect("offset fits usize");

    let mut bytes = std::fs::read(&path).expect("read fixture");
    bytes[start..start + code.len()].copy_from_slice(code);
    let patched = load_bytes(None, bytes).expect("load patched fixture");

    let request = DisassemblyRequestV2 {
        target: DisassemblyTarget::Address(main),
        range: None,
        limit: DisassemblyLimit::Instructions(code.len() / 4),
        options: DisassemblyOptions {
            include_annotations: true,
            include_value_flow: true,
        },
    };
    disassemble_v2(&patched, &request)
        .expect("disassemble patched _main")
        .instructions
}

fn recovered(instruction: &DecodedInstruction, register: &str) -> Option<u64> {
    instruction
        .recovered_values
        .iter()
        .find(|value| value.register == register)
        .map(|value| value.value)
}

#[test]
fn movk_recovers_full_constant() {
    let instructions = value_flow_at_main(&[
        0x08, 0xcf, 0x8a, 0xd2, // mov  x8, #0x5678
        0x88, 0x46, 0xa2, 0xf2, // movk x8, #0x1234, lsl #16
    ]);
    assert_eq!(recovered(&instructions[0], "x8"), Some(0x5678));
    assert_eq!(
        recovered(&instructions[1], "x8"),
        Some(0x1234_5678),
        "movk must insert its payload at the lane its shift names: {instructions:#?}"
    );
}

#[test]
fn cset_recovers_value() {
    let instructions = value_flow_at_main(&[
        0xe0, 0x03, 0x1f, 0xaa, // mov  x0, xzr
        0x1f, 0x00, 0x00, 0xf1, // cmp  x0, #0
        0xe0, 0x17, 0x9f, 0x1a, // cset w0, eq
    ]);
    assert_eq!(
        recovered(&instructions[2], "w0"),
        Some(1),
        "cset after an equal compare must recover 1: {instructions:#?}"
    );
}

#[test]
fn shifted_compare_feeds_condition() {
    let instructions = value_flow_at_main(&[
        0x00, 0x00, 0x82, 0xd2, // mov  x0, #0x1000
        0x1f, 0x04, 0x40, 0xf1, // cmp  x0, #1, lsl #12
        0xe0, 0x17, 0x9f, 0x1a, // cset w0, eq
    ]);
    assert_eq!(recovered(&instructions[0], "x0"), Some(0x1000));
    assert_eq!(
        recovered(&instructions[2], "w0"),
        Some(1),
        "cmp must compare against 1 << 12, so eq holds: {instructions:#?}"
    );
}
