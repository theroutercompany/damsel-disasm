//! A bit test prints its mask as a constant of the register's width.
//! `1 << 40` and `1 << 31` read as C shift an `int` too far.

use damsel_decomp::{lift_arm64, render_pseudocode};

/// `branch` at 0x1000 goes to 0x1008.
fn listing(branch: u32) -> String {
    #[rustfmt::skip]
    let words: [u32; 3] = [
        branch,     // 1000: branch to 0x1008
        0xd65f03c0, // 1004: ret
        0xd65f03c0, // 1008: ret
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

#[test]
fn bit_40_of_a_64_bit_register() {
    // 1000: tbz x0, #40, 0x1008
    let listing = listing(0xb6400040);
    assert!(
        listing.contains("if ((x0 & 0x10000000000) == 0)"),
        "{listing}"
    );
}

#[test]
fn bit_31_of_a_32_bit_register() {
    // 1000: tbnz w0, #31, 0x1008
    let listing = listing(0x37f80040);
    assert!(listing.contains("if ((w0 & 0x80000000) != 0)"), "{listing}");
}

#[test]
fn bit_3_of_a_32_bit_register() {
    // 1000: tbnz w0, #3, 0x1008
    let listing = listing(0x37180040);
    assert!(listing.contains("if ((w0 & 0x8) != 0)"), "{listing}");
}
