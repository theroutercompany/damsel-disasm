//! An if/else whose branch is a compare-and-branch instruction shows
//! the register test, as the same branch does outside an if/else.

use damsel_decomp::{lift_arm64, render_pseudocode};

/// `branch` is the conditional branch at 0x1004 to the arm at 0x1010.
fn listing(branch: u32) -> String {
    #[rustfmt::skip]
    let words: [u32; 8] = [
        0xb9400043, // 1000: ldr w3, [x2]
        branch,     // 1004: branch to 0x1010
        0x52800023, // 1008: mov w3, #0x1
        0x14000003, // 100c: b   0x1018
        0x52800043, // 1010: mov w3, #0x2
        0x14000001, // 1014: b   0x1018
        0x2a0303e0, // 1018: mov w0, w3
        0xd65f03c0, // 101c: ret
    ];
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), words.len(), "{instructions:#?}");
    render_pseudocode(&lift_arm64(&instructions), Some("f"))
        .lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The arm that the branch jumps to (`w3 = 0x2`) is under the `if`.
fn assert_if(listing: &str, condition: &str) {
    let expected = format!("if ({condition}) {{\nw3 = 0x2;\n}} else {{\nw3 = 0x1;\n}}");
    assert!(listing.contains(&expected), "{listing}");
}

#[test]
fn cbz_if_else_shows_the_register_test() {
    // 1004: cbz w0, 0x1010
    assert_if(&listing(0x34000060), "w0 == 0");
}

#[test]
fn cbnz_if_else_shows_the_register_test() {
    // 1004: cbnz w0, 0x1010
    assert_if(&listing(0x35000060), "w0 != 0");
}

#[test]
fn tbnz_if_else_shows_the_bit_test() {
    // 1004: tbnz w0, #3, 0x1010
    assert_if(&listing(0x37180060), "(w0 & (1 << 3)) != 0");
}

#[test]
fn tbz_if_else_shows_the_bit_test() {
    // 1004: tbz w0, #3, 0x1010
    assert_if(&listing(0x36180060), "(w0 & (1 << 3)) == 0");
}
