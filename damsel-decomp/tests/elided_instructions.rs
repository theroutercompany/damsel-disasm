//! DEC-F07: pointer-authentication instructions, branch-target markers
//! and no-ops leave the pseudocode body. Each one is listed in the
//! `elided` array of the pseudocode with its address, mnemonic and a
//! reason, so nothing disappears without a trace.
//!
//! Bytes come from `llvm-mc -show-encoding`; the assembly is next to each
//! case. They go through the real decoder, lift and renderer.

use damsel_decomp::{Pseudocode, lift_arm64, lift_x86_64, render_pseudocode};

fn arm64(words: &[[u8; 4]]) -> Pseudocode {
    let bytes = words.concat();
    let instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), words.len(), "{instructions:#?}");
    render_pseudocode(&lift_arm64(&instructions), Some("f"))
}

fn x86(bytes: &[u8]) -> Pseudocode {
    let instructions = damsel_core::decode_x86_64(bytes, 0x1000, None).unwrap();
    render_pseudocode(&lift_x86_64(&instructions), Some("f"))
}

fn body(pseudocode: &Pseudocode) -> Vec<&str> {
    pseudocode
        .lines
        .iter()
        .map(|line| line.text.trim())
        .collect()
}

/// The `elided` array as it appears in the JSON output.
fn elided(pseudocode: &Pseudocode) -> Vec<(u64, String, String)> {
    let json = serde_json::to_value(pseudocode).unwrap();
    json["elided"]
        .as_array()
        .expect("pseudocode JSON has an `elided` array")
        .iter()
        .map(|entry| {
            (
                entry["address"].as_u64().unwrap(),
                entry["mnemonic"].as_str().unwrap().to_string(),
                entry["reason"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn entries<const N: usize>(expected: [(u64, &str, &str); N]) -> Vec<(u64, String, String)> {
    expected
        .into_iter()
        .map(|(address, mnemonic, reason)| (address, mnemonic.to_string(), reason.to_string()))
        .collect()
}

const PACIBSP: [u8; 4] = [0x7f, 0x23, 0x03, 0xd5]; // pacibsp
const NOP: [u8; 4] = [0x1f, 0x20, 0x03, 0xd5]; // nop
const BTI_C: [u8; 4] = [0x5f, 0x24, 0x03, 0xd5]; // bti c
const AUTIBSP: [u8; 4] = [0xff, 0x23, 0x03, 0xd5]; // autibsp
const MOV_X0_1: [u8; 4] = [0x20, 0x00, 0x80, 0xd2]; // mov x0, #1
const RET: [u8; 4] = [0xc0, 0x03, 0x5f, 0xd6]; // ret

#[test]
fn pac_and_nop_elided() {
    let pseudocode = arm64(&[PACIBSP, NOP, RET]);
    assert_eq!(body(&pseudocode), ["fn f() {", "return;", "}"]);
    assert_eq!(
        elided(&pseudocode),
        entries([
            (0x1000, "pacibsp", "pointer authentication"),
            (0x1004, "nop", "no operation"),
        ])
    );
}

#[test]
fn elided_instructions_keep_their_order_around_real_statements() {
    let pseudocode = arm64(&[BTI_C, PACIBSP, MOV_X0_1, AUTIBSP, RET]);
    assert_eq!(body(&pseudocode), ["fn f() {", "x0 = 0x1;", "return 0x1;", "}"]);
    assert_eq!(
        elided(&pseudocode),
        entries([
            (0x1000, "bti", "branch target marker"),
            (0x1004, "pacibsp", "pointer authentication"),
            (0x100c, "autibsp", "pointer authentication"),
        ])
    );
}

#[test]
fn x86_markers_and_nops_elided() {
    // endbr64; nop; nopl (%rax); ret
    let pseudocode = x86(&[0xf3, 0x0f, 0x1e, 0xfa, 0x90, 0x0f, 0x1f, 0x00, 0xc3]);
    assert_eq!(body(&pseudocode), ["fn f() {", "return;", "}"]);
    assert_eq!(
        elided(&pseudocode),
        entries([
            (0x1000, "endbr64", "branch target marker"),
            (0x1004, "nop", "no operation"),
            (0x1005, "nop", "no operation"),
        ])
    );
}

#[test]
fn elided_list_is_part_of_the_json_output() {
    let pseudocode = arm64(&[PACIBSP, RET]);
    let json = serde_json::to_value(&pseudocode).unwrap();
    assert_eq!(
        json["elided"],
        serde_json::json!([{
            "address": 0x1000,
            "mnemonic": "pacibsp",
            "reason": "pointer authentication",
        }])
    );
    // Output written before this field existed still reads.
    let mut old = json.clone();
    old.as_object_mut().unwrap().remove("elided");
    let read: Pseudocode = serde_json::from_value(old).unwrap();
    assert_eq!(
        serde_json::to_value(&read).unwrap()["elided"],
        serde_json::json!([])
    );
}

#[test]
fn elided_instructions_stay_out_of_both_arms_of_a_condition() {
    let pseudocode = arm64(&[
        [0x1f, 0x14, 0x00, 0xf1], // cmp x0, #5
        [0x1f, 0x20, 0x03, 0xd5], // nop
        [0x80, 0x00, 0x00, 0x54], // b.eq .+16
        [0x1f, 0x20, 0x03, 0xd5], // nop
        [0x20, 0x00, 0x80, 0xd2], // mov x0, #1
        [0x04, 0x00, 0x00, 0x14], // b .+16
        [0x9f, 0x24, 0x03, 0xd5], // bti j
        [0x40, 0x00, 0x80, 0xd2], // mov x0, #2
        [0x01, 0x00, 0x00, 0x14], // b .+4
        [0xff, 0x23, 0x03, 0xd5], // autibsp
        [0xc0, 0x03, 0x5f, 0xd6], // ret
    ]);
    let lines = body(&pseudocode);
    assert!(
        lines.contains(&"x0 = 0x1;") && lines.contains(&"x0 = 0x2;"),
        "{lines:#?}"
    );
    for line in &lines {
        assert!(
            !line.contains("_elided") && !line.contains("nop") && !line.contains("bti"),
            "{lines:#?}"
        );
    }
    let sites: Vec<(u64, String)> = elided(&pseudocode)
        .into_iter()
        .map(|(address, mnemonic, _)| (address, mnemonic))
        .collect();
    assert_eq!(
        sites,
        [
            (0x1004, "nop".to_string()),
            (0x100c, "nop".to_string()),
            (0x1018, "bti".to_string()),
            (0x1024, "autibsp".to_string()),
        ]
    );
}
