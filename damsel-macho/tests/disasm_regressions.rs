//! Condition flags on real decoder output. Each test writes instruction
//! bytes over `_main` in an in-memory copy of a fixture, loads the copy with
//! the real loader and disassembles it with value flow on.
//!
//! Every sequence first makes the flags known (`cmp x0, #0` with x0 = 0, so
//! `eq` holds), then runs one instruction, then reads the flags with
//! `cset w0, eq`. When that instruction writes NZCV in a way the value flow
//! does not model, the old flags are stale and `cset` must recover nothing.

use damsel_core::{
    DecodedInstruction, DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2,
    DisassemblyTarget,
};
use damsel_macho::{disassemble_v2, load, load_bytes};
use std::path::{Path, PathBuf};

// Copied from tests/real_decoder_value_flow.rs.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(name)
}

// Copied from tests/real_decoder_value_flow.rs.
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

// Copied from tests/real_decoder_value_flow.rs.
fn recovered(instruction: &DecodedInstruction, register: &str) -> Option<u64> {
    instruction
        .recovered_values
        .iter()
        .find(|value| value.register == register)
        .map(|value| value.value)
}

const MOV_X0_XZR: [u8; 4] = [0xe0, 0x03, 0x1f, 0xaa]; // mov  x0, xzr
const CMP_X0_0: [u8; 4] = [0x1f, 0x00, 0x00, 0xf1]; // cmp  x0, #0
const CSET_W0_EQ: [u8; 4] = [0xe0, 0x17, 0x9f, 0x1a]; // cset w0, eq

/// Runs `mov x0, xzr; cmp x0, #0; <middle>; cset w0, eq` and returns the
/// decoded `<middle>` mnemonic and the value recovered for `w0` at `cset`.
fn cset_after(middle: [u8; 4]) -> (String, Option<u64>) {
    let code = [MOV_X0_XZR, CMP_X0_0, middle, CSET_W0_EQ].concat();
    let instructions = value_flow_at_main(&code);
    assert_eq!(instructions.len(), 4, "{instructions:#?}");
    assert_eq!(instructions[3].mnemonic, "cset", "{instructions:#?}");
    (
        instructions[2].mnemonic.clone(),
        recovered(&instructions[3], "w0"),
    )
}

fn assert_flags_unknown_after(middle: [u8; 4], expected_mnemonic: &str) {
    let (mnemonic, value) = cset_after(middle);
    assert_eq!(mnemonic, expected_mnemonic);
    assert_eq!(
        value, None,
        "`{mnemonic}` writes NZCV, so `cset` must not use the flags of the earlier `cmp`"
    );
}

#[test]
fn flags_survive_instruction_that_does_not_write_nzcv() {
    // fmov d0, d1
    let (mnemonic, value) = cset_after([0x20, 0x40, 0x60, 0x1e]);
    assert_eq!(mnemonic, "fmov");
    assert_eq!(value, Some(1), "fmov leaves NZCV alone, so eq still holds");
}

#[test]
fn fcmp_clears_known_flags() {
    assert_flags_unknown_after([0x00, 0x20, 0x61, 0x1e], "fcmp"); // fcmp d0, d1
}

#[test]
fn fccmp_clears_known_flags() {
    assert_flags_unknown_after([0x00, 0x14, 0x61, 0x1e], "fccmp"); // fccmp d0, d1, #0, ne
}

#[test]
fn msr_pstate_clears_known_flags() {
    // `msr dit, #1` does not itself write NZCV. The analysis does not inspect
    // the system-register operand, so it treats every `msr` as a writer to
    // cover `msr nzcv, xN`; that register form has no real-path test yet.
    assert_flags_unknown_after([0x5f, 0x41, 0x03, 0xd5], "msr"); // msr dit, #1
}

#[test]
fn sve_whilelo_clears_known_flags() {
    assert_flags_unknown_after([0x00, 0x1c, 0xa1, 0x25], "whilelo"); // whilelo p0.s, x0, x1
}

#[test]
fn unmodelled_nzcv_writers_clear_known_flags() {
    let writers: &[([u8; 4], &str)] = &[
        ([0x10, 0x20, 0x21, 0x1e], "fcmpe"),   // fcmpe s0, s1
        ([0x14, 0x04, 0x21, 0x1e], "fccmpe"),  // fccmpe s0, s1, #4, eq
        ([0x08, 0x20, 0xe0, 0x1e], "fcmp"),    // fcmp h0, #0.0
        ([0x01, 0x00, 0x7e, 0x1e], "fjcvtzs"), // fjcvtzs w1, d0
        ([0x22, 0x84, 0x01, 0xba], "rmif"),    // rmif x1, #3, #2
        ([0x2d, 0x08, 0x00, 0x3a], "setf8"),   // setf8 w1
        ([0x2d, 0x48, 0x00, 0x3a], "setf16"),  // setf16 w1
        ([0x1f, 0x40, 0x00, 0xd5], "cfinv"),   // cfinv
        ([0x5f, 0x40, 0x00, 0xd5], "axflag"),  // axflag
        ([0x3f, 0x40, 0x00, 0xd5], "xaflag"),  // xaflag
        ([0x41, 0x00, 0xc3, 0xba], "subps"),   // subps x1, x2, x3
        ([0x01, 0x10, 0x00, 0xd4], "svc"),     // svc #0x80
        ([0x20, 0xc0, 0x50, 0x25], "ptest"),   // ptest p0, p1.b
        ([0xe0, 0xe3, 0x99, 0x25], "ptrues"),  // ptrues p0.s
        ([0x40, 0x44, 0x50, 0x25], "brkas"),   // brkas p0.b, p1/z, p2.b
        ([0x20, 0xc0, 0x58, 0x25], "pfirst"),  // pfirst p0.b, p1, p0.b
        ([0x40, 0x46, 0x41, 0x25], "nots"),    // nots p0.b, p1/z, p2.b
        ([0x00, 0x20, 0xe1, 0x25], "ctermeq"), // ctermeq x0, x1
        ([0x20, 0xf0, 0x58, 0x25], "rdffrs"),  // rdffrs p0.b, p1/z
        ([0x00, 0x84, 0x21, 0x45], "match"),   // match p0.b, p1/z, z0.b, z1.b
        ([0x00, 0xa4, 0x81, 0x24], "cmpeq"),   // cmpeq p0.s, p1/z, z0.s, z1.s
        ([0x00, 0x30, 0xa1, 0x25], "whilewr"), // whilewr p0.s, x0, x1
    ];
    // Each failure is (decoded mnemonic, value cset recovered).
    let failures: Vec<(String, Option<u64>)> = writers
        .iter()
        .map(|(middle, mnemonic)| (cset_after(*middle), *mnemonic))
        .filter(|((decoded, value), mnemonic)| decoded != mnemonic || value.is_some())
        .map(|(result, _)| result)
        .collect();
    assert!(
        failures.is_empty(),
        "cset must recover nothing after an NZCV writer: {failures:?}"
    );
}
