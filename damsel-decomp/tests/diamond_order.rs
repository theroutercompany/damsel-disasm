//! A structured if/else must read in the order the code runs: the
//! statements of the block that holds the condition come before the
//! `if`, and after the arms the listing continues at the block where
//! they meet.
//!
//! The code is assembled by clang from the assembly next to each word
//! and goes through the real decoder, lift and renderer.

use damsel_decomp::{Pseudocode, lift_arm64, lift_x86_64, render_pseudocode};

/// The arms meet at 0x1028, and another block (0x1020) sits between
/// them and that block.
#[rustfmt::skip]
const ARM64_MERGE_NOT_NEXT: [u32; 12] = [
    0xb9400043, // 1000: ldr  w3, [x2]
    0xb9000041, // 1004: str  w1, [x2]
    0x7100041f, // 1008: cmp  w0, #0x1
    0x54000060, // 100c: b.eq 0x1018
    0x52800023, // 1010: mov  w3, #0x1
    0x14000005, // 1014: b    0x1028
    0x52800043, // 1018: mov  w3, #0x2
    0x14000003, // 101c: b    0x1028
    0x528000e7, // 1020: mov  w7, #0x7
    0xd65f03c0, // 1024: ret
    0x2a0303e0, // 1028: mov  w0, w3
    0xd65f03c0, // 102c: ret
];

/// The same if/else with the meeting block right after the arms.
#[rustfmt::skip]
const ARM64_MERGE_NEXT: [u32; 10] = [
    0xb9400043, // 1000: ldr  w3, [x2]
    0xb9000041, // 1004: str  w1, [x2]
    0x7100041f, // 1008: cmp  w0, #0x1
    0x54000060, // 100c: b.eq 0x1018
    0x52800023, // 1010: mov  w3, #0x1
    0x14000003, // 1014: b    0x1020
    0x52800043, // 1018: mov  w3, #0x2
    0x14000001, // 101c: b    0x1020
    0x2a0303e0, // 1020: mov  w0, w3
    0xd65f03c0, // 1024: ret
];

/// x86_64, the arms meet at 0x101e and a block (0x1017) sits before it.
#[rustfmt::skip]
const X86_64_MERGE_NOT_NEXT: [u8; 33] = [
    0x8b, 0x0a,                         // 1000: movl (%rdx), %ecx
    0x89, 0x32,                         // 1002: movl %esi, (%rdx)
    0x83, 0xff, 0x01,                   // 1004: cmpl $0x1, %edi
    0x74, 0x07,                         // 1007: je   0x1010
    0xb9, 0x01, 0x00, 0x00, 0x00,       // 1009: movl $0x1, %ecx
    0xeb, 0x0e,                         // 100e: jmp  0x101e
    0xb9, 0x02, 0x00, 0x00, 0x00,       // 1010: movl $0x2, %ecx
    0xeb, 0x07,                         // 1015: jmp  0x101e
    0x41, 0xb8, 0x07, 0x00, 0x00, 0x00, // 1017: movl $0x7, %r8d
    0xc3,                               // 101d: retq
    0x89, 0xc8,                         // 101e: movl %ecx, %eax
    0xc3,                               // 1020: retq
];

fn arm64(words: &[u32]) -> Vec<String> {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), words.len(), "{instructions:#?}");
    texts(&render_pseudocode(&lift_arm64(&instructions), Some("f")))
}

fn x86_64(bytes: &[u8]) -> Vec<String> {
    let instructions = damsel_core::decode_x86_64(bytes, 0x1000, None).unwrap();
    texts(&render_pseudocode(&lift_x86_64(&instructions), Some("f")))
}

fn texts(pseudocode: &Pseudocode) -> Vec<String> {
    pseudocode
        .lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .collect()
}

/// Index of the one line that contains `needle`.
fn line_of(lines: &[String], needle: &str) -> usize {
    let found: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.contains(needle))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(found.len(), 1, "`{needle}` in:\n{}", lines.join("\n"));
    found[0]
}

/// Index of the `}` that closes the if/else.
fn end_of_if_else(lines: &[String]) -> usize {
    let else_line = line_of(lines, "} else {");
    else_line
        + lines[else_line..]
            .iter()
            .position(|line| line == "}")
            .unwrap_or_else(|| panic!("no closing brace in:\n{}", lines.join("\n")))
}

#[test]
fn arm64_condition_block_runs_before_the_if() {
    let lines = arm64(&ARM64_MERGE_NOT_NEXT);
    let listing = lines.join("\n");
    let condition = line_of(&lines, "if (w0 == 0x1) {");
    let load = line_of(&lines, "w3 = *(uint32_t *)(x2);");
    let store = line_of(&lines, "*(uint32_t *)(x2) = w1;");
    assert!(load < condition, "load after the if in:\n{listing}");
    assert!(store < condition, "store after the if in:\n{listing}");
    // Both arms are inside the if/else, after the load.
    assert!(line_of(&lines, "w3 = 0x2;") > condition, "{listing}");
    assert!(line_of(&lines, "w3 = 0x1;") > condition, "{listing}");
}

#[test]
fn arm64_arms_continue_at_the_block_where_they_meet() {
    let lines = arm64(&ARM64_MERGE_NOT_NEXT);
    let listing = lines.join("\n");
    let end = end_of_if_else(&lines);
    // The block at 0x1020 is next in the listing, so the jump to the
    // meeting block has to be said.
    assert_eq!(lines[end + 1], "goto L_1028;", "{listing}");
    assert!(
        line_of(&lines, "L_1028:") < line_of(&lines, "w0 = w3;"),
        "{listing}"
    );
}

#[test]
fn arm64_no_jump_when_the_meeting_block_is_next() {
    let lines = arm64(&ARM64_MERGE_NEXT);
    let listing = lines.join("\n");
    let condition = line_of(&lines, "if (w0 == 0x1) {");
    assert!(
        line_of(&lines, "w3 = *(uint32_t *)(x2);") < condition,
        "{listing}"
    );
    let end = end_of_if_else(&lines);
    assert_eq!(lines[end + 1], "w0 = w3;", "{listing}");
    assert!(!listing.contains("goto"), "{listing}");
}

#[test]
fn x86_64_condition_block_runs_before_the_if_and_arms_continue_at_the_merge() {
    let lines = x86_64(&X86_64_MERGE_NOT_NEXT);
    let listing = lines.join("\n");
    let condition = line_of(&lines, "if (edi == 0x1) {");
    assert!(
        line_of(&lines, "ecx = *(uint32_t *)(rdx);") < condition,
        "{listing}"
    );
    assert!(
        line_of(&lines, "*(uint32_t *)(rdx) = esi;") < condition,
        "{listing}"
    );
    let end = end_of_if_else(&lines);
    assert_eq!(lines[end + 1], "goto L_101e;", "{listing}");
}
