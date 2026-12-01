//! A branch condition is rendered from the operands of the instruction
//! that set the flags. Two cases made the rendered condition mean
//! something else than the machine code:
//!
//! - arm64 `cmn`/`adds` followed by `b.eq`/`b.ne`: the flags come from a
//!   sum, so the test is `a + b == 0`, not `a == b`.
//! - an operand register written between the flag-setting instruction and
//!   the branch: the condition then names a register that no longer holds
//!   the compared value.
//!
//! Bytes come from `llvm-mc -show-encoding`; the assembly is next to each
//! case. They go through the real decoder, lift and renderer.

use damsel_decomp::{Pseudocode, lift_arm64, lift_x86_64, render_pseudocode};

const MOV_X0_1: [u8; 4] = [0x20, 0x00, 0x80, 0xd2]; // mov x0, #1
const RET: [u8; 4] = [0xc0, 0x03, 0x5f, 0xd6]; // ret
const B_EQ: [u8; 4] = [0x40, 0x00, 0x00, 0x54]; // b.eq #8
const B_NE: [u8; 4] = [0x41, 0x00, 0x00, 0x54]; // b.ne #8
const B_HS: [u8; 4] = [0x42, 0x00, 0x00, 0x54]; // b.hs #8
const B_LT: [u8; 4] = [0x4b, 0x00, 0x00, 0x54]; // b.lt #8

/// Decode `<body>; b.<cond> .+8; mov x0, #1; ret` at 0x1000, lift and
/// render; return the `if (` line.
fn arm64_condition_line(body: &[[u8; 4]], branch: [u8; 4]) -> String {
    let mut bytes: Vec<u8> = body.concat();
    bytes.extend([branch, MOV_X0_1, RET].concat());
    let instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), body.len() + 3, "{instructions:#?}");
    condition_line(&render_pseudocode(&lift_arm64(&instructions), Some("f")))
}

/// Decode `<body>; <jcc> .+1; ret; ret` at 0x1000, lift and render.
fn x86_condition_line(body: &[u8], jcc: u8) -> String {
    let bytes: Vec<u8> = [body, &[jcc, 0x01, 0xc3, 0xc3]].concat();
    let instructions = damsel_core::decode_x86_64(&bytes, 0x1000, None).unwrap();
    condition_line(&render_pseudocode(&lift_x86_64(&instructions), Some("f")))
}

fn condition_line(pseudocode: &Pseudocode) -> String {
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

fn assert_condition(line: &str, expected: &str) {
    assert!(
        line.starts_with(&format!("if ({expected})")),
        "expected `{expected}` in `{line}`"
    );
}

const CMN_W0_1: [u8; 4] = [0x1f, 0x04, 0x00, 0x31]; // cmn w0, #1
const CMN_X0_5: [u8; 4] = [0x1f, 0x14, 0x00, 0xb1]; // cmn x0, #5
const CMN_W0_W1: [u8; 4] = [0x1f, 0x00, 0x01, 0x2b]; // cmn w0, w1
const ADDS_W0_W0_1: [u8; 4] = [0x00, 0x04, 0x00, 0x31]; // adds w0, w0, #1
const ADDS_W2_W0_1: [u8; 4] = [0x02, 0x04, 0x00, 0x31]; // adds w2, w0, #1
const SUBS_W0_W0_1: [u8; 4] = [0x00, 0x04, 0x00, 0x71]; // subs w0, w0, #1
const SUBS_X2_X2_16: [u8; 4] = [0x42, 0x40, 0x00, 0xf1]; // subs x2, x2, #16
const CMP_W0_1: [u8; 4] = [0x1f, 0x04, 0x00, 0x71]; // cmp w0, #1
const MOV_W1_2: [u8; 4] = [0x41, 0x00, 0x80, 0x52]; // mov w1, #2
const MOV_X0_2: [u8; 4] = [0x40, 0x00, 0x80, 0xd2]; // mov x0, #2

#[test]
fn cmn_equality_tests_the_sum_against_zero() {
    assert_condition(&arm64_condition_line(&[CMN_W0_1], B_EQ), "w0 + 0x1 == 0");
    assert_condition(&arm64_condition_line(&[CMN_X0_5], B_NE), "x0 + 0x5 != 0");
    assert_condition(&arm64_condition_line(&[CMN_W0_W1], B_EQ), "w0 + w1 == 0");
    // The result goes to another register: the operands are still live.
    assert_condition(
        &arm64_condition_line(&[ADDS_W2_W0_1], B_EQ),
        "w0 + 0x1 == 0",
    );
}

#[test]
fn result_written_over_an_operand_is_tested_against_zero() {
    // `adds w0, w0, #1` and `subs w0, w0, #1` overwrite their operand.
    // After them, equality tests the new value of w0 against zero.
    assert_condition(&arm64_condition_line(&[ADDS_W0_W0_1], B_EQ), "w0 == 0");
    assert_condition(&arm64_condition_line(&[SUBS_W0_W0_1], B_NE), "w0 != 0");
}

#[test]
fn ordered_relation_on_an_overwritten_operand_is_not_resolved() {
    // `subs x2, x2, #16; b.hs` compares the old x2 with 16. The old value
    // is gone, so the branch keeps its raw flags marker.
    let unsigned = arm64_condition_line(&[SUBS_X2_X2_16], B_HS);
    assert_condition(&unsigned, "flags:b.hs");
    let signed = arm64_condition_line(&[SUBS_W0_W0_1], B_LT);
    assert_condition(&signed, "flags:b.lt");
}

#[test]
fn operand_written_before_the_branch_is_not_resolved() {
    // cmp w0, #1; mov x0, #2; b.eq: x0 holds 2 at the branch.
    let line = arm64_condition_line(&[CMP_W0_1, MOV_X0_2], B_EQ);
    assert_condition(&line, "flags:b.eq");
    // cmp eax, 1; mov al, 2; je
    let line = x86_condition_line(&[0x83, 0xf8, 0x01, 0xb0, 0x02], 0x74);
    assert_condition(&line, "flags:je");
}

#[test]
fn unrelated_write_before_the_branch_keeps_the_condition() {
    // cmp w0, #1; mov w1, #2; b.eq
    let line = arm64_condition_line(&[CMP_W0_1, MOV_W1_2], B_EQ);
    assert_condition(&line, "w0 == 0x1");
    // cmp eax, 1; mov ecx, 2; je
    let line = x86_condition_line(&[0x83, 0xf8, 0x01, 0xb9, 0x02, 0x00, 0x00, 0x00], 0x74);
    assert_condition(&line, "eax == 0x1");
}

const CMP_W0_W1_LSL2: [u8; 4] = [0x1f, 0x08, 0x01, 0x6b]; // cmp w0, w1, lsl #2
const SUB_W0_W0_W2_LSL3: [u8; 4] = [0x00, 0x0c, 0x02, 0x4b]; // sub w0, w0, w2, lsl #3
const SUB_W0_W0_W1_LSL2: [u8; 4] = [0x00, 0x08, 0x01, 0x4b]; // sub w0, w0, w1, lsl #2
const SUBS_X8_X8_X9_LSL2: [u8; 4] = [0x08, 0x09, 0x09, 0xeb]; // subs x8, x8, x9, lsl #2
const CMP_X26_4: [u8; 4] = [0x5f, 0x13, 0x00, 0xf1]; // cmp x26, #4
const CMP_X8_4: [u8; 4] = [0x1f, 0x11, 0x00, 0xf1]; // cmp x8, #4
const SMULH_X8_X9_X10: [u8; 4] = [0x28, 0x7d, 0x4a, 0x9b]; // smulh x8, x9, x10

#[test]
fn another_subtraction_over_the_operand_is_not_the_flags_result() {
    // The compare has a shifted operand the lift does not model. The
    // `sub` after it has a different shifted operand: w0 does not hold
    // the compared difference, so `w0 == 0` would be wrong.
    let line = arm64_condition_line(&[CMP_W0_W1_LSL2, SUB_W0_W0_W2_LSL3], B_EQ);
    assert_condition(&line, "flags:b.eq");
    // The same shifted operand: w0 holds exactly the compared difference.
    let line = arm64_condition_line(&[CMP_W0_W1_LSL2, SUB_W0_W0_W1_LSL2], B_EQ);
    assert_condition(&line, "w0 == 0");
    // One instruction that sets flags and writes its operand.
    let line = arm64_condition_line(&[SUBS_X8_X8_X9_LSL2], B_NE);
    assert_condition(&line, "x8 != 0");
}

#[test]
fn unmodelled_instruction_kills_only_what_it_writes() {
    // `smulh` has no modelled semantics; the lift still records that it
    // writes x8. A compare of x26 stays resolved, a compare of x8 does not.
    let line = arm64_condition_line(&[CMP_X26_4, SMULH_X8_X9_X10], B_LT);
    assert_condition(&line, "x26 < 0x4");
    let line = arm64_condition_line(&[CMP_X8_4, SMULH_X8_X9_X10], B_LT);
    assert_condition(&line, "flags:b.lt");
}

#[test]
fn instruction_with_unlisted_register_writes_ends_the_condition() {
    // Each of these writes a general register that is not its first
    // operand, or not an operand at all. The condition must not name the
    // compared registers after it.
    const CMP_X17_X1: [u8; 4] = [0x3f, 0x02, 0x01, 0xeb]; // cmp x17, x1
    const CMP_X30_X1: [u8; 4] = [0xdf, 0x03, 0x01, 0xeb]; // cmp x30, x1
    const CMP_X0_X1: [u8; 4] = [0x1f, 0x00, 0x01, 0xeb]; // cmp x0, x1
    const CMP_X0_X20: [u8; 4] = [0x1f, 0x00, 0x14, 0xeb]; // cmp x0, x20
    const CMP_X16_X20: [u8; 4] = [0x1f, 0x02, 0x14, 0xeb]; // cmp x16, x20
    const SUBS_X6_X6_1: [u8; 4] = [0xc6, 0x04, 0x00, 0xf1]; // subs x6, x6, #1
    let cases: [(&str, [u8; 4], [u8; 4], [u8; 4]); 9] = [
        ("pacia1716", CMP_X17_X1, [0x1f, 0x21, 0x03, 0xd5], B_EQ),
        ("autia1716", CMP_X17_X1, [0x9f, 0x21, 0x03, 0xd5], B_EQ),
        ("xpaclri", CMP_X30_X1, [0xff, 0x20, 0x03, 0xd5], B_EQ),
        ("paciaz", CMP_X30_X1, [0x1f, 0x23, 0x03, 0xd5], B_EQ),
        ("ld64b x0, [x9]", CMP_X0_X1, [0x20, 0xd1, 0x3f, 0xf8], B_EQ),
        (
            "st64bv x0, x2, [x9]",
            CMP_X0_X20,
            [0x22, 0xb1, 0x20, 0xf8],
            B_EQ,
        ),
        (
            "cpyfm [x5]!, [x0]!, x6!",
            CMP_X0_X1,
            [0xc5, 0x04, 0x40, 0x19],
            B_EQ,
        ),
        (
            "setm [x0]!, x6!, x7",
            SUBS_X6_X6_1,
            [0xc0, 0x44, 0xc7, 0x19],
            B_NE,
        ),
        ("chkfeat x16", CMP_X16_X20, [0x1f, 0x25, 0x03, 0xd5], B_EQ),
    ];
    for (assembly, flags, writer, branch) in cases {
        let line = arm64_condition_line(&[flags, writer], branch);
        assert!(
            line.contains("flags:"),
            "condition resolved across `{assembly}`: {line}"
        );
    }
}
#[test]
fn link_register_signing_ends_a_condition_on_the_link_register() {
    const CMP_X30_X1: [u8; 4] = [0xdf, 0x03, 0x01, 0xeb]; // cmp x30, x1
    const CMP_X0_X1: [u8; 4] = [0x1f, 0x00, 0x01, 0xeb]; // cmp x0, x1
    const PACIASP: [u8; 4] = [0x3f, 0x23, 0x03, 0xd5]; // paciasp
    const AUTIASP: [u8; 4] = [0xbf, 0x23, 0x03, 0xd5]; // autiasp
    const AUTIBSP: [u8; 4] = [0xff, 0x23, 0x03, 0xd5]; // autibsp
    const NOP: [u8; 4] = [0x1f, 0x20, 0x03, 0xd5]; // nop
    for signing in [PACIASP, AUTIASP, AUTIBSP] {
        let line = arm64_condition_line(&[CMP_X30_X1, signing], B_EQ);
        assert!(line.contains("flags:"), "{line}");
        // Other registers are not affected.
        let line = arm64_condition_line(&[CMP_X0_X1, signing], B_EQ);
        assert!(line.contains("x0 == x1"), "{line}");
    }
    // A no-op changes nothing.
    let line = arm64_condition_line(&[CMP_X30_X1, NOP], B_EQ);
    assert!(line.contains("lr == x1"), "{line}");
}
