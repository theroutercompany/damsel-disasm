//! A signed or equality relation whose constant is wider than the compare.
//! The IR holds an immediate sign-extended to 64 bits. Printing it as a
//! 64-bit hex literal next to a narrower register (`eax < 0xffffffffffffffff`)
//! is wrong C: the literal is unsigned, so the compare would be unsigned
//! and 64-bit. Unsigned relations carry explicit casts, so a bare
//! relation reads as signed: its constant prints as the signed value of
//! the compare's width. Equality at 32 and 64 bits keeps a hex literal
//! truncated to that width. A negative constant prints in
//! decimal: a hex literal that does not fit `int` is unsigned in C, so
//! `-0x80000000` would not be negative.
//!
//! Bytes come from `llvm-mc -show-encoding`; the assembly is next to each
//! case. They go through the real decoder, lift and renderer.

use damsel_decomp::{lift_x86_64, render_pseudocode};

/// Decode `<cmp>; <jcc> .+1; ret; ret` at 0x1000, lift and render.
fn x86_condition_line(cmp: &[u8], jcc: u8) -> String {
    let bytes: Vec<u8> = [cmp, &[jcc, 0x01, 0xc3, 0xc3]].concat();
    let instructions = damsel_core::decode_x86_64(&bytes, 0x1000, None).unwrap();
    let function = lift_x86_64(&instructions);
    let pseudocode = render_pseudocode(&function, Some("f"));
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

const JL: u8 = 0x7c;
const JLE: u8 = 0x7e;
const JG: u8 = 0x7f;
const JGE: u8 = 0x7d;
const JE: u8 = 0x74;
const JNE: u8 = 0x75;

const CMP_EAX_M1: [u8; 3] = [0x83, 0xf8, 0xff]; // cmp eax, -1
const CMP_RAX_M5: [u8; 4] = [0x48, 0x83, 0xf8, 0xfb]; // cmp rax, -5
const CMP_AX_M3: [u8; 4] = [0x66, 0x83, 0xf8, 0xfd]; // cmp ax, -3
const CMP_AL_M128: [u8; 2] = [0x3c, 0x80]; // cmp al, -128
const CMP_EAX_5: [u8; 3] = [0x83, 0xf8, 0x05]; // cmp eax, 5
const CMP_R8D_M2: [u8; 4] = [0x41, 0x83, 0xf8, 0xfe]; // cmp r8d, -2
const CMP_EAX_MIN: [u8; 5] = [0x3d, 0x00, 0x00, 0x00, 0x80]; // cmp eax, 0x80000000

fn assert_relation(line: &str, expected: &str) {
    assert!(
        line.contains(&format!("({expected})")),
        "expected `{expected}` in `{line}`"
    );
}

#[test]
fn signed_relation_prints_a_negative_constant_as_negative() {
    assert_relation(&x86_condition_line(&CMP_EAX_M1, JL), "eax < -1");
    assert_relation(&x86_condition_line(&CMP_RAX_M5, JG), "rax > -5");
    assert_relation(&x86_condition_line(&CMP_AX_M3, JLE), "ax <= -3");
    assert_relation(&x86_condition_line(&CMP_R8D_M2, JGE), "r8d >= -2");
}

#[test]
fn signed_relation_uses_the_sign_bit_of_the_compare_width() {
    // 0x80 is the most negative 8-bit value, 0x80000000 the most
    // negative 32-bit value, however the decoder extends them.
    assert_relation(&x86_condition_line(&CMP_AL_M128, JL), "al < -128");
    assert_relation(&x86_condition_line(&CMP_EAX_MIN, JL), "eax < -2147483648");
}

#[test]
fn equality_keeps_hex_at_32_and_64_bits() {
    // Equality does not depend on signedness at 32 and 64 bits, so the
    // constant stays hex, truncated to the compare width: magic numbers
    // stay recognisable.
    // cmp eax, 0xdeadbeef
    let magic = [0x3d, 0xef, 0xbe, 0xad, 0xde];
    assert_relation(&x86_condition_line(&magic, JE), "eax == 0xdeadbeef");
    assert_relation(&x86_condition_line(&CMP_EAX_M1, JE), "eax == 0xffffffff");
    assert_relation(
        &x86_condition_line(&CMP_RAX_M5, JNE),
        "rax != 0xfffffffffffffffb",
    );
}

#[test]
fn equality_below_32_bits_prints_the_signed_constant() {
    // Integer promotion makes a hex literal wrong for a signed 8-bit or
    // 16-bit value, so these follow the signed relations.
    assert_relation(&x86_condition_line(&CMP_AX_M3, JNE), "ax != -3");
    assert_relation(&x86_condition_line(&CMP_AL_M128, JE), "al == -128");
}

#[test]
fn sign_extended_constant_of_unknown_width_keeps_the_sign() {
    // cmp dword ptr [rdi], -1. The resolver does not render the memory
    // operand, so no width is known; the sign-extended immediate still
    // must not print as a huge unsigned literal.
    let line = x86_condition_line(&[0x83, 0x3f, 0xff], JL);
    assert!(!line.contains("0xffffffffffffffff"), "{line}");
    assert!(line.contains("< -1"), "{line}");
}

#[test]
fn positive_constants_are_unchanged() {
    assert_relation(&x86_condition_line(&CMP_EAX_5, JL), "eax < 0x5");
    assert_relation(&x86_condition_line(&CMP_EAX_5, JE), "eax == 0x5");
}

#[test]
fn equality_of_unknown_width_keeps_the_sign() {
    // cmp dword ptr [rdi], -1; je. With no known width the literal
    // cannot be truncated, so equality follows the signed form too.
    let line = x86_condition_line(&[0x83, 0x3f, 0xff], JE);
    assert!(!line.contains("0xffffffffffffffff"), "{line}");
    assert!(line.contains("== -1"), "{line}");
}
