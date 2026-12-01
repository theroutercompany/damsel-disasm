//! DEC-F04: a `goto` inside a function names a label, and the listing
//! has that label where the target block starts.
//!
//! The code is compiler output (clang 18, `-O1`, aarch64) for
//!
//! ```c
//! int sink;
//! int four_returns(int a) {
//!     if (a == 1) return 10;
//!     if (a == 2) { sink = 7; return 20; }
//!     if (a == 3) { sink = 9; return 30; }
//!     return a * 3;
//! }
//! ```
//!
//! linked at 0x2101f4. It goes through the real decoder, lift and
//! renderer.

use damsel_decomp::{Pseudocode, lift_arm64, render_pseudocode};
use std::collections::BTreeMap;

const FOUR_RETURNS_ADDRESS: u64 = 0x2101f4;
#[rustfmt::skip]
const FOUR_RETURNS: [u32; 20] = [
    0x7100041f, // cmp  w0, #0x1
    0x540001e0, // b.eq 0x210234
    0x71000c1f, // cmp  w0, #0x3
    0x54000100, // b.eq 0x210220
    0x7100081f, // cmp  w0, #0x2
    0x540001a1, // b.ne 0x21023c
    0x90000088, // adrp x8, 0x220000
    0x528000e9, // mov  w9, #0x7
    0x52800280, // mov  w0, #0x14
    0xb9028909, // str  w9, [x8, #0x288]
    0xd65f03c0, // ret
    0x90000088, // adrp x8, 0x220000
    0x52800129, // mov  w9, #0x9
    0x528003c0, // mov  w0, #0x1e
    0xb9028909, // str  w9, [x8, #0x288]
    0xd65f03c0, // ret
    0x52800140, // mov  w0, #0xa
    0xd65f03c0, // ret
    0x0b000400, // add  w0, w0, w0, lsl #1
    0xd65f03c0, // ret
];

fn render(words: &[u32], address: u64) -> Pseudocode {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let instructions = damsel_core::decode_aarch64(&bytes, address, None).unwrap();
    assert_eq!(instructions.len(), words.len(), "{instructions:#?}");
    render_pseudocode(&lift_arm64(&instructions), Some("f"))
}

/// Every address after `goto <prefix>` in the listing, with its count.
fn goto_targets(pseudocode: &Pseudocode, prefix: &str) -> BTreeMap<u64, usize> {
    let needle = format!("goto {prefix}");
    let mut targets = BTreeMap::new();
    for line in &pseudocode.lines {
        for part in line.text.split(&needle).skip(1) {
            let hex: String = part.chars().take_while(char::is_ascii_hexdigit).collect();
            *targets
                .entry(u64::from_str_radix(&hex, 16).unwrap())
                .or_insert(0) += 1;
        }
    }
    targets
}

/// Address → number of `L_<address>:` lines.
fn labels(pseudocode: &Pseudocode) -> BTreeMap<u64, usize> {
    let mut labels = BTreeMap::new();
    for line in &pseudocode.lines {
        if let Some(hex) = line
            .text
            .strip_prefix("L_")
            .and_then(|rest| rest.strip_suffix(':'))
        {
            *labels
                .entry(u64::from_str_radix(hex, 16).unwrap())
                .or_insert(0) += 1;
        }
    }
    labels
}

fn listing(pseudocode: &Pseudocode) -> String {
    pseudocode
        .lines
        .iter()
        .map(|line| format!("{}{}", "  ".repeat(line.indent), line.text))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn every_goto_has_one_label() {
    let pseudocode = render(&FOUR_RETURNS, FOUR_RETURNS_ADDRESS);
    let text = listing(&pseudocode);
    let targets = goto_targets(&pseudocode, "L_");
    assert!(!targets.is_empty(), "no `goto L_` in:\n{text}");
    let labels = labels(&pseudocode);
    for target in targets.keys() {
        assert_eq!(
            labels.get(target),
            Some(&1),
            "label for {target:#x} in:\n{text}"
        );
    }
    // Every jump here stays inside the function, so none keeps the
    // function-style name.
    assert!(
        goto_targets(&pseudocode, "sub_").is_empty(),
        "function-style goto in:\n{text}"
    );
}

#[test]
fn no_label_is_unused() {
    let pseudocode = render(&FOUR_RETURNS, FOUR_RETURNS_ADDRESS);
    let targets = goto_targets(&pseudocode, "L_");
    for label in labels(&pseudocode).keys() {
        assert!(
            targets.contains_key(label),
            "unused label {label:#x} in:\n{}",
            listing(&pseudocode)
        );
    }
}

/// The label is the line before the first line of the block it names.
#[test]
fn label_sits_where_its_block_starts() {
    let pseudocode = render(&FOUR_RETURNS, FOUR_RETURNS_ADDRESS);
    let mut seen = 0;
    for (index, line) in pseudocode.lines.iter().enumerate() {
        let Some(hex) = line
            .text
            .strip_prefix("L_")
            .and_then(|rest| rest.strip_suffix(':'))
        else {
            continue;
        };
        let address = u64::from_str_radix(hex, 16).unwrap();
        assert_eq!(line.source_addresses, vec![address]);
        assert_eq!(
            pseudocode.lines[index + 1].source_addresses.first(),
            Some(&address),
            "line after the label in:\n{}",
            listing(&pseudocode)
        );
        seen += 1;
    }
    assert!(seen > 0, "no labels in:\n{}", listing(&pseudocode));
}

/// A jump out of the function has no block to label. It keeps the
/// function-style target and gets no label line.
#[test]
fn jump_out_of_the_function_keeps_its_target_name() {
    let pseudocode = render(
        &[
            0x7100041f, // cmp  w0, #0x1
            0x54000040, // b.eq 0x100c
            0x14000800, // b    0x3008
            0xd65f03c0, // ret
        ],
        0x1000,
    );
    let text = listing(&pseudocode);
    assert!(text.contains("goto sub_3008;"), "{text}");
    assert!(!text.contains("L_3008"), "{text}");
}
