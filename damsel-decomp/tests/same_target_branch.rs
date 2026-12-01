//! A conditional branch whose two targets are the same block is not an
//! if/else: the block's statements are printed once.

use damsel_decomp::{lift_arm64, render_pseudocode};

#[test]
fn branch_to_the_next_instruction_prints_the_block_once() {
    #[rustfmt::skip]
    let words: [u32; 7] = [
        0x7100041f, // 1000: cmp  w0, #0x1
        0x54000020, // 1004: b.eq 0x1008
        0x52800023, // 1008: mov  w3, #0x1
        0x14000002, // 100c: b    0x1014
        0xd65f03c0, // 1010: ret
        0x2a0303e0, // 1014: mov  w0, w3
        0xd65f03c0, // 1018: ret
    ];
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), words.len(), "{instructions:#?}");
    let lines: Vec<String> = render_pseudocode(&lift_arm64(&instructions), Some("f"))
        .lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .collect();
    let listing = lines.join("\n");
    let count = |text: &str| lines.iter().filter(|line| line.as_str() == text).count();
    assert_eq!(count("w3 = 0x1;"), 1, "{listing}");
    assert_eq!(count("} else {"), 0, "{listing}");
    // Braces match.
    let opens = listing.matches('{').count();
    let closes = listing.matches('}').count();
    assert_eq!(opens, closes, "{listing}");
}
