//! DEC-F30: a load or store through `base + index * scale` renders as an
//! array subscript when the scale equals the access width.
//!
//! Bytes come from `llvm-mc -show-encoding`; the assembly is next to each
//! case. They go through the real decoder, lift and renderer.

use damsel_decomp::{IrFunction, lift_arm64, lift_x86_64, render_pseudocode};

fn line(function: &IrFunction) -> String {
    let lines: Vec<String> = render_pseudocode(function, Some("f"))
        .lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .filter(|text| !text.starts_with("fn ") && text != "}" && text != "return;" && !text.starts_with("return "))
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    lines[0].clone()
}

fn arm64(word: [u8; 4]) -> String {
    let bytes = [word, [0xc0, 0x03, 0x5f, 0xd6]].concat(); // + ret
    let instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), 2, "{instructions:#?}");
    line(&lift_arm64(&instructions))
}

fn x86(bytes: &[u8]) -> String {
    let bytes = [bytes, &[0xc3]].concat(); // + ret
    let instructions = damsel_core::decode_x86_64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), 2, "{instructions:#?}");
    line(&lift_x86_64(&instructions))
}

#[test]
fn scaled_index_renders_subscript() {
    // ldr x9, [x10, x11, lsl #3]
    assert_eq!(
        arm64([0x49, 0x79, 0x6b, 0xf8]),
        "x9 = ((uint64_t *)x10)[x11];"
    );
    // ldrb w9, [x10, x11]
    assert_eq!(
        arm64([0x49, 0x69, 0x6b, 0x38]),
        "w9 = ((uint8_t *)x10)[x11];"
    );
    // ldrh w9, [x10, x11, lsl #1]
    assert_eq!(
        arm64([0x49, 0x79, 0x6b, 0x78]),
        "w9 = ((uint16_t *)x10)[x11];"
    );
    // ldrsw x9, [x10, x11, lsl #2]: the element type is signed.
    assert_eq!(
        arm64([0x49, 0x79, 0xab, 0xb8]),
        "x9 = ((int32_t *)x10)[x11];"
    );
    // str w9, [x10, x11, lsl #2]
    assert_eq!(
        arm64([0x49, 0x79, 0x2b, 0xb8]),
        "((uint32_t *)x10)[x11] = w9;"
    );
}

#[test]
fn x86_scaled_index_renders_subscript() {
    // mov eax, [rdi + rcx*4]
    assert_eq!(x86(&[0x8b, 0x04, 0x8f]), "eax = ((uint32_t *)rdi)[rcx];");
    // mov [rdi + rcx*8], rbx
    assert_eq!(
        x86(&[0x48, 0x89, 0x1c, 0xcf]),
        "((uint64_t *)rdi)[rcx] = rbx;"
    );
    // mov al, [rdi + rcx]
    assert_eq!(x86(&[0x8a, 0x04, 0x0f]), "al = ((uint8_t *)rdi)[rcx];");
}

#[test]
fn other_indexed_forms_keep_pointer_arithmetic() {
    // ldr w9, [x10, x11]: a byte step with a 4-byte access.
    assert_eq!(
        arm64([0x49, 0x69, 0x6b, 0xb8]),
        "w9 = *(uint32_t *)(&x10[x11]);"
    );
    // mov eax, [rdi + rcx*8]: the step is twice the access width.
    assert_eq!(
        x86(&[0x8b, 0x04, 0xcf]),
        "eax = *(uint32_t *)(&rdi[rcx * 0x8]);"
    );
    // mov eax, [rdi + rcx*4 + 8]: a displacement.
    assert_eq!(
        x86(&[0x8b, 0x44, 0x8f, 0x08]),
        "eax = *(uint32_t *)(&rdi[rcx * 0x4 + 0x8]);"
    );
    // mov rax, [rcx*8]: no base register, so there is no array to name.
    assert_eq!(
        x86(&[0x48, 0x8b, 0x04, 0xcd, 0x00, 0x00, 0x00, 0x00]),
        "rax = *(uint64_t *)(&[rcx * 0x8]);"
    );
}
