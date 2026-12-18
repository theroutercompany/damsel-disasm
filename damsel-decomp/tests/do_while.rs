//! A block that loops on itself is printed as `do { ... } while (...);`:
//! the opening line is there, the condition shows what is tested, and
//! only the block's own branch closes the loop.

use damsel_decomp::{lift_arm64, render_pseudocode};

fn listing(words: &[u32]) -> Vec<String> {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), words.len(), "{instructions:#?}");
    render_pseudocode(&lift_arm64(&instructions), Some("f"))
        .lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .collect()
}

#[test]
fn loop_on_cbnz_has_an_opening_line_and_the_register_test() {
    #[rustfmt::skip]
    let lines = listing(&[
        0x51000400, // 1000: sub  w0, w0, #0x1
        0x35ffffe0, // 1004: cbnz w0, 0x1000
        0xd65f03c0, // 1008: ret
    ]);
    assert_eq!(
        lines,
        [
            "fn f() {",
            "do {",
            "w0 = (w0 - 0x1);",
            "} while (w0 != 0);",
            "return; /* x0 not set in this block */",
            "}",
        ]
    );
}

#[test]
fn loop_body_is_indented_inside_the_do() {
    #[rustfmt::skip]
    let words: [u32; 3] = [
        0x51000400, // 1000: sub  w0, w0, #0x1
        0x35ffffe0, // 1004: cbnz w0, 0x1000
        0xd65f03c0, // 1008: ret
    ];
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    let pseudocode = render_pseudocode(&lift_arm64(&instructions), Some("f"));
    let indents: Vec<(usize, &str)> = pseudocode
        .lines
        .iter()
        .map(|line| (line.indent, line.text.trim()))
        .collect();
    assert_eq!(
        indents,
        [
            (0, "fn f() {"),
            (1, "do {"),
            (2, "w0 = (w0 - 0x1);"),
            (1, "} while (w0 != 0);"),
            (1, "return; /* x0 not set in this block */"),
            (0, "}"),
        ]
    );
}

#[test]
fn loop_after_other_blocks_gets_its_label_before_the_do() {
    #[rustfmt::skip]
    let lines = listing(&[
        0x7100001f, // 1000: cmp  w0, #0x0
        0x540000a0, // 1004: b.eq 0x1018
        0x11000421, // 1008: add  w1, w1, #0x1
        0x6b00003f, // 100c: cmp  w1, w0
        0x54ffffcb, // 1010: b.lt 0x1008
        0xd65f03c0, // 1014: ret
        0xd65f03c0, // 1018: ret
    ]);
    let listing = lines.join("\n");
    let at = |text: &str| {
        let found: Vec<usize> = (0..lines.len()).filter(|i| lines[*i] == text).collect();
        assert_eq!(found.len(), 1, "`{text}` in:\n{listing}");
        found[0]
    };
    let open = at("do {");
    assert_eq!(lines[open - 1], "L_1008:", "{listing}");
    assert_eq!(lines[open + 1], "w1 = (w1 + 0x1);", "{listing}");
    assert!(at("} while (w1 < w0);") > open, "{listing}");
}

#[test]
fn a_branch_into_the_loop_from_another_block_does_not_close_it() {
    #[rustfmt::skip]
    let lines = listing(&[
        0x7100001f, // 1000: cmp  w0, #0x0
        0x54000041, // 1004: b.ne 0x100c
        0xd65f03c0, // 1008: ret
        0x11000421, // 100c: add  w1, w1, #0x1
        0x6b00003f, // 1010: cmp  w1, w0
        0x54ffffcb, // 1014: b.lt 0x100c
        0xd65f03c0, // 1018: ret
    ]);
    let listing = lines.join("\n");
    let closes = lines.iter().filter(|l| l.starts_with("} while (")).count();
    let opens = lines.iter().filter(|l| l.as_str() == "do {").count();
    assert_eq!((opens, closes), (1, 1), "{listing}");
    assert!(
        lines.contains(&"if (w0 != 0x0) { goto L_100c; } else { goto L_1008; }".to_string()),
        "{listing}"
    );
}

#[test]
fn a_back_edge_from_a_later_block_stays_a_marked_goto() {
    #[rustfmt::skip]
    let lines = listing(&[
        0x11000421, // 1000: add  w1, w1, #0x1
        0x34000040, // 1004: cbz  w0, 0x100c
        0x51000400, // 1008: sub  w0, w0, #0x1
        0x6b00003f, // 100c: cmp  w1, w0
        0x54ffff8b, // 1010: b.lt 0x1000
        0xd65f03c0, // 1014: ret
    ]);
    let listing = lines.join("\n");
    assert!(
        lines
            .iter()
            .any(|line| line.contains("goto L_1000; /* loop back */")),
        "{listing}"
    );
    assert!(!listing.contains("while ("), "{listing}");
    // The forward jump of the first block is not a loop back.
    assert!(
        lines[..3].iter().all(|line| !line.contains("loop back")),
        "{listing}"
    );
}
