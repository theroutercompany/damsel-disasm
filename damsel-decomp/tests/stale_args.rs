//! An argument register reads as `argN` only while it still holds the
//! argument. After a write to it, or after a call, it reads under its
//! machine name.

use damsel_decomp::{lift_arm64, lift_x86_64, render_pseudocode};

fn arm64(words: &[u32]) -> Vec<String> {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), words.len(), "{instructions:#?}");
    texts(render_pseudocode(&lift_arm64(&instructions), Some("f")))
}

fn x86_64(bytes: &[u8]) -> Vec<String> {
    let instructions = damsel_core::decode_x86_64(bytes, 0x1000, None).unwrap();
    texts(render_pseudocode(&lift_x86_64(&instructions), Some("f")))
}

fn texts(pseudocode: damsel_decomp::Pseudocode) -> Vec<String> {
    pseudocode
        .lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .collect()
}

fn has(lines: &[String], text: &str) -> bool {
    lines.iter().any(|line| line == text)
}

#[test]
fn arm64_register_read_after_a_call_is_not_the_argument() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0xaa0003f4, // 1000: mov x20, x0
        0x94000003, // 1004: bl  0x1010
        0xaa0003f3, // 1008: mov x19, x0
        0xd65f03c0, // 100c: ret
    ]);
    let listing = lines.join("\n");
    // Before the call x0 is the argument; after it, the call's result.
    assert!(has(&lines, "x20 = arg0;"), "{listing}");
    assert!(has(&lines, "x19 = x0;"), "{listing}");
}

#[test]
fn arm64_register_read_after_a_write_is_not_the_argument() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0x91000422, // 1000: add x2, x1, #0x1
        0xf9400121, // 1004: ldr x1, [x9]
        0x91000423, // 1008: add x3, x1, #0x1
        0xd65f03c0, // 100c: ret
    ]);
    let listing = lines.join("\n");
    assert!(has(&lines, "x2 = (arg1 + 0x1);"), "{listing}");
    assert!(has(&lines, "x3 = (x1 + 0x1);"), "{listing}");
}

#[test]
fn arm64_write_of_the_32_bit_half_counts() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0xb9400121, // 1000: ldr w1, [x9]
        0x91000423, // 1004: add x3, x1, #0x1
        0xd65f03c0, // 1008: ret
    ]);
    let listing = lines.join("\n");
    assert!(has(&lines, "x3 = (x1 + 0x1);"), "{listing}");
}

#[test]
fn arm64_register_changed_in_a_loop_is_not_the_argument_at_its_top() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0x91000403, // 1000: add  x3, x0, #0x1
        0xaa0303e0, // 1004: mov  x0, x3
        0xb5ffffc2, // 1008: cbnz x2, 0x1000
        0xd65f03c0, // 100c: ret
    ]);
    let listing = lines.join("\n");
    // The second time round x0 holds what the loop wrote.
    assert!(has(&lines, "x3 = (x0 + 0x1);"), "{listing}");
    // No read of x0 in the loop is the argument for certain.
    assert!(!listing.contains("arg0"), "{listing}");
}

#[test]
fn arm64_loop_that_starts_inside_a_block_is_followed() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0x91000423, // 1000: add  x3, x1, #0x1
        0x91000404, // 1004: add  x4, x0, #0x1
        0xaa0403e0, // 1008: mov  x0, x4
        0xb5ffffc2, // 100c: cbnz x2, 0x1004
        0xd65f03c0, // 1010: ret
    ]);
    let listing = lines.join("\n");
    // The branch goes back into the middle of the block; the second
    // time round x0 holds what the loop wrote.
    assert!(has(&lines, "x4 = (x0 + 0x1);"), "{listing}");
}

#[test]
fn arm64_join_inside_a_block_sees_the_write_on_one_path() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0xb4000062, // 1000: cbz  x2, 0x100c
        0xd28000a0, // 1004: mov  x0, #0x5
        0x14000003, // 1008: b    0x1014
        0x91000423, // 100c: add  x3, x1, #0x1
        0x91000424, // 1010: add  x4, x1, #0x1
        0xaa0003e5, // 1014: mov  x5, x0
        0xd65f03c0, // 1018: ret
    ]);
    let listing = lines.join("\n");
    assert!(has(&lines, "x5 = x0;"), "{listing}");
}

#[test]
fn arm64_block_that_no_branch_reaches_assumes_nothing() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0xd65f03c0, // 1000: ret
        0xaa0003e5, // 1004: mov  x5, x0
        0xd65f03c0, // 1008: ret
    ]);
    let listing = lines.join("\n");
    // Reached from somewhere unknown, such as a jump table.
    assert!(has(&lines, "x5 = x0;"), "{listing}");
}

#[test]
fn arm64_branch_out_of_the_function_reaches_no_block() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0x14000400, // 1000: b    0x2000
        0xaa0003e5, // 1004: mov  x5, x0
        0xd65f03c0, // 1008: ret
    ]);
    let listing = lines.join("\n");
    assert!(has(&lines, "x5 = x0;"), "{listing}");
}

#[test]
fn arm64_loop_the_entry_cannot_reach_assumes_nothing() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0xd65f03c0, // 1000: ret
        0xaa0003e5, // 1004: mov  x5, x0
        0xb5ffffe2, // 1008: cbnz x2, 0x1004
        0xd65f03c0, // 100c: ret
    ]);
    let listing = lines.join("\n");
    assert!(has(&lines, "x5 = x0;"), "{listing}");
}

#[test]
fn x86_64_register_read_after_a_write_is_not_the_argument() {
    #[rustfmt::skip]
    let lines = x86_64(&[
        0x48, 0x89, 0xf8,             // 1000: mov rax, rdi
        0x8b, 0x3b,                   // 1003: mov edi, [rbx]
        0x48, 0x89, 0xfb,             // 1005: mov rbx, rdi
        0xc3,                         // 1008: ret
    ]);
    let listing = lines.join("\n");
    assert!(has(&lines, "rax = arg0;"), "{listing}");
    assert!(has(&lines, "rbx = rdi;"), "{listing}");
}
