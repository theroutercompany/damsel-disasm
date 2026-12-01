//! DEC-F05: unsigned relations render in C form. A compare followed by
//! an unsigned branch (`b.lo`/`b.ls`/`b.hi`/`b.hs`, `jb`/`jbe`/`ja`/
//! `jae`) renders `(uint64_t)a < (uint64_t)b` (or `uint32_t` for 32-bit
//! registers) instead of the non-C `a <u b`. Signed branches keep the
//! bare relation.
//!
//! Bytes come from `llvm-mc -show-encoding`; the assembly is next to each
//! word. They go through the real decoder, lift and renderer.

use damsel_decomp::{lift_arm64, lift_x86_64, render_pseudocode};

const MOV_X0_1: [u8; 4] = [0x20, 0x00, 0x80, 0xd2]; // mov x0, #1
const RET: [u8; 4] = [0xc0, 0x03, 0x5f, 0xd6]; // ret

/// Decode `cmp; b.<cond> .+8; mov x0, #1; ret` at 0x1000, lift and render.
fn arm64_condition_line(cmp: [u8; 4], branch: [u8; 4]) -> String {
    let bytes: Vec<u8> = [cmp, branch, MOV_X0_1, RET].concat();
    let instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), 4, "{instructions:#?}");
    let function = lift_arm64(&instructions);
    condition_line(&render_pseudocode(&function, Some("f")))
}

fn x86_condition_line(bytes: &[u8]) -> String {
    let instructions = damsel_core::decode_x86_64(bytes, 0x1000, None).unwrap();
    let function = lift_x86_64(&instructions);
    condition_line(&render_pseudocode(&function, Some("f")))
}

fn condition_line(pseudocode: &damsel_decomp::Pseudocode) -> String {
    pseudocode
        .lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .find(|text| text.starts_with("if ("))
        .unwrap_or_else(|| {
            panic!(
                "no condition line: {:#?}",
                pseudocode.lines.iter().map(|l| &l.text).collect::<Vec<_>>()
            )
        })
}

fn assert_c_form(line: &str, expected: &str) {
    assert!(
        line.contains(expected),
        "expected `{expected}` in `{line}`"
    );
    for non_c in ["<u", ">u", "<=u", ">=u"] {
        assert!(!line.contains(non_c), "non-C operator `{non_c}` in `{line}`");
    }
}

const CMP_X22_X19: [u8; 4] = [0xdf, 0x02, 0x13, 0xeb]; // cmp x22, x19
const CMP_W8_W9: [u8; 4] = [0x1f, 0x01, 0x09, 0x6b]; // cmp w8, w9
const CMP_W8_5: [u8; 4] = [0x1f, 0x15, 0x00, 0x71]; // cmp w8, #5
const CMP_X0_X1: [u8; 4] = [0x1f, 0x00, 0x01, 0xeb]; // cmp x0, x1
const B_LO: [u8; 4] = [0x43, 0x00, 0x00, 0x54]; // b.lo #8
const B_LT: [u8; 4] = [0x4b, 0x00, 0x00, 0x54]; // b.lt #8
const B_HI: [u8; 4] = [0x48, 0x00, 0x00, 0x54]; // b.hi #8
const B_HS: [u8; 4] = [0x42, 0x00, 0x00, 0x54]; // b.hs #8
const B_LS: [u8; 4] = [0x49, 0x00, 0x00, 0x54]; // b.ls #8

#[test]
fn unsigned_relation_uses_c_cast() {
    let unsigned = arm64_condition_line(CMP_X22_X19, B_LO);
    let signed = arm64_condition_line(CMP_X22_X19, B_LT);
    assert_c_form(&unsigned, "(uint64_t)x22 < (uint64_t)x19");
    assert!(
        signed.contains("x22 < x19") && !signed.contains("uint"),
        "signed relation stays bare: `{signed}`"
    );
    assert_ne!(unsigned, signed, "b.lo and b.lt must render differently");
}

#[test]
fn unsigned_relations_keep_operand_width() {
    assert_c_form(
        &arm64_condition_line(CMP_W8_W9, B_HI),
        "(uint32_t)w8 > (uint32_t)w9",
    );
    assert_c_form(&arm64_condition_line(CMP_W8_5, B_HS), "(uint32_t)w8 >= 0x5");
    assert_c_form(
        &arm64_condition_line(CMP_X0_X1, B_LS),
        "(uint64_t)x0 <= (uint64_t)x1",
    );
}

#[test]
fn x86_unsigned_relations_use_c_cast() {
    // cmp eax, ecx; jb .+1; ret; ret
    let jb = x86_condition_line(&[0x39, 0xc8, 0x72, 0x01, 0xc3, 0xc3]);
    assert_c_form(&jb, "(uint32_t)eax < (uint32_t)ecx");
    // cmp rdi, rsi; ja .+1; ret; ret
    let ja = x86_condition_line(&[0x48, 0x39, 0xf7, 0x77, 0x01, 0xc3, 0xc3]);
    assert_c_form(&ja, "(uint64_t)rdi > (uint64_t)rsi");
}

#[test]
fn unsigned_constant_is_truncated_to_the_compare_width() {
    // cmp eax, -2; jb .+1; ret; ret. The immediate is sign-extended to
    // 64 bits in the IR; the compare is 32-bit, so the literal must be
    // 0xfffffffe, or C would compare 64-bit values.
    let line = x86_condition_line(&[0x83, 0xf8, 0xfe, 0x72, 0x01, 0xc3, 0xc3]);
    assert_c_form(&line, "(uint32_t)eax < 0xfffffffe)");
    assert!(!line.contains("0xfffffffffffffffe"), "{line}");
}

#[test]
fn unsigned_relation_of_unknown_width_is_marked_not_guessed() {
    // cmp byte ptr [rdi], 0x41; jb .+1; ret; ret. The resolver does not
    // render the memory operand, so no width is known: no type is
    // invented, and the relation carries a visible marker.
    let line = x86_condition_line(&[0x80, 0x3f, 0x41, 0x72, 0x01, 0xc3, 0xc3]);
    assert!(!line.contains("uint"), "no invented width: {line}");
    assert!(line.contains("/* unsigned */"), "{line}");
    for non_c in ["<u", ">u", "<=u", ">=u"] {
        assert!(!line.contains(non_c), "non-C operator `{non_c}` in `{line}`");
    }
}

#[test]
fn x86_16_bit_sp_compare_gets_no_invented_width() {
    // `sp` in the IR is the full stack pointer on both architectures.
    // The x86 lift does not model a compare of the 16-bit `sp`, so the
    // branch keeps its raw flags marker and no 64-bit cast appears.
    // cmp sp, ax; jb .+1; ret; ret
    let reg = x86_condition_line(&[0x66, 0x39, 0xc4, 0x72, 0x01, 0xc3, 0xc3]);
    // cmp sp, -1; jb .+1; ret; ret
    let imm = x86_condition_line(&[0x66, 0x83, 0xfc, 0xff, 0x72, 0x01, 0xc3, 0xc3]);
    for line in [reg, imm] {
        assert!(!line.contains("uint64_t"), "invented width: {line}");
        assert!(line.contains("flags:jb"), "{line}");
    }
}

#[test]
fn full_stack_pointer_compares_at_64_bits() {
    // cmp rsp, -1; jb .+1; ret; ret
    let line = x86_condition_line(&[0x48, 0x83, 0xfc, 0xff, 0x72, 0x01, 0xc3, 0xc3]);
    assert_c_form(&line, "(uint64_t)sp < 0xffffffffffffffff");
}
