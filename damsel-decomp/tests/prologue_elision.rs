//! DEC-F08: exact callee-saved save/restore pairs and the frame setup
//! and teardown around them leave the pseudocode body. One fold line
//! `// elided: <reasons> (<N> instructions)` under the signature stands
//! for them, and every folded instruction is listed in the `elided` array
//! with its address and a reason, so each instruction is in exactly one
//! line or in `elided`.
//!
//! Bytes come from `llvm-mc -show-encoding`; the assembly is next to each
//! word. They go through the real decoder, lift and renderer.

use damsel_decomp::{Pseudocode, lift_arm64, lift_x86_64, render_pseudocode};

const FOLD: &str = "// elided: callee-saved register save/restore, stack frame setup/teardown, \
                    frame pointer setup";

struct Rendered {
    pseudocode: Pseudocode,
    addresses: Vec<u64>,
}

fn arm64(words: &[[u8; 4]]) -> Rendered {
    let instructions = damsel_core::decode_aarch64(&words.concat(), 0x1000, None).unwrap();
    assert_eq!(instructions.len(), words.len(), "{instructions:#?}");
    Rendered {
        addresses: instructions.iter().map(|i| i.address).collect(),
        pseudocode: render_pseudocode(&lift_arm64(&instructions), Some("f")),
    }
}

fn x86(bytes: &[u8]) -> Rendered {
    let instructions = damsel_core::decode_x86_64(bytes, 0x1000, None).unwrap();
    Rendered {
        addresses: instructions.iter().map(|i| i.address).collect(),
        pseudocode: render_pseudocode(&lift_x86_64(&instructions), Some("f")),
    }
}

fn body(pseudocode: &Pseudocode) -> Vec<&str> {
    pseudocode
        .lines
        .iter()
        .map(|line| line.text.trim())
        .collect()
}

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

fn elided_addresses(pseudocode: &Pseudocode) -> Vec<u64> {
    elided(pseudocode).into_iter().map(|e| e.0).collect()
}

fn fold_line(pseudocode: &Pseudocode) -> Option<&str> {
    pseudocode
        .lines
        .iter()
        .map(|line| line.text.as_str())
        .find(|text| text.trim_start().starts_with("// elided:"))
        .map(str::trim)
}

/// Every instruction is in the sites of a line or in `elided`, and not
/// in both. (An instruction can give several lines, so it can name more
/// than one.)
fn assert_coverage(rendered: &Rendered) {
    let in_lines: std::collections::BTreeSet<u64> = rendered
        .pseudocode
        .lines
        .iter()
        // The signature names the entry for navigation, and the fold line
        // names the folded instructions (every line has a source
        // address); neither is a body line of its own.
        .filter(|line| line.kind != "signature" && line.kind != "elided")
        .flat_map(|line| line.source_addresses.iter().copied())
        .collect();
    let in_elided: std::collections::BTreeSet<u64> =
        elided_addresses(&rendered.pseudocode).into_iter().collect();
    for address in &rendered.addresses {
        assert!(
            in_lines.contains(address) != in_elided.contains(address),
            "{address:#x} must be in a line or in `elided`, not both or neither: {:#?}",
            rendered.pseudocode
        );
    }
    for address in in_lines.iter().chain(&in_elided) {
        assert!(rendered.addresses.contains(address), "{address:#x}");
    }
    // The fold line names exactly the instructions it folds, in address
    // order.
    let frame: Vec<u64> = rendered
        .pseudocode
        .elided
        .iter()
        .filter(|entry| entry.reason.contains("frame") || entry.reason.contains("callee-saved"))
        .map(|entry| entry.address)
        .collect();
    let named: Vec<u64> = rendered
        .pseudocode
        .lines
        .iter()
        .filter(|line| line.kind == "elided")
        .flat_map(|line| line.source_addresses.iter().copied())
        .collect();
    assert_eq!(named, frame);
}

const RET: [u8; 4] = [0xc0, 0x03, 0x5f, 0xd6]; // ret

/// Non-leaf with a callee-saved pair.
fn non_leaf() -> Rendered {
    arm64(&[
        [0xfd, 0x7b, 0xbe, 0xa9], // stp x29, x30, [sp, #-32]!
        [0xf4, 0x4f, 0x01, 0xa9], // stp x20, x19, [sp, #16]
        [0xfd, 0x03, 0x00, 0x91], // mov x29, sp
        [0xf3, 0x03, 0x00, 0xaa], // mov x19, x0
        [0x10, 0x00, 0x00, 0x94], // bl .+64
        [0x60, 0x02, 0x00, 0x8b], // add x0, x19, x0
        [0xf4, 0x4f, 0x41, 0xa9], // ldp x20, x19, [sp, #16]
        [0xfd, 0x7b, 0xc2, 0xa8], // ldp x29, x30, [sp], #32
        RET,
    ])
}

#[test]
fn arm64_non_leaf_prologue_and_epilogue_fold_into_one_line() {
    let rendered = non_leaf();
    let lines = body(&rendered.pseudocode);
    assert_eq!(lines[0], "fn f() {");
    assert_eq!(lines[1], format!("{FOLD} (5 instructions)"));
    assert_eq!(
        elided_addresses(&rendered.pseudocode),
        [0x1000, 0x1004, 0x1008, 0x1018, 0x101c]
    );
    // What stays is the body: the copy of the argument, the call, the sum
    // and the return.
    assert!(lines.contains(&"x19 = arg0;"), "{lines:#?}");
    assert!(lines.contains(&"return;"), "{lines:#?}");
    for line in &lines[2..] {
        assert!(
            !line.contains("sp") && !line.contains("fp") && !line.contains("lr"),
            "{line}: {lines:#?}"
        );
    }
    assert_eq!(
        elided(&rendered.pseudocode)[0],
        (
            0x1000,
            "stp".to_string(),
            "callee-saved register save and stack frame setup".to_string()
        )
    );
    assert_coverage(&rendered);
}

#[test]
fn arm64_leaf_with_frame_folds_sub_sp_and_frame_pointer() {
    let rendered = arm64(&[
        [0xff, 0x83, 0x00, 0xd1], // sub sp, sp, #32
        [0xfd, 0x7b, 0x01, 0xa9], // stp x29, x30, [sp, #16]
        [0xfd, 0x43, 0x00, 0x91], // add x29, sp, #16
        [0xa0, 0x00, 0x80, 0x52], // mov w0, #5
        [0xa0, 0xc3, 0x1f, 0xb8], // stur w0, [x29, #-4]
        [0xa0, 0xc3, 0x5f, 0xb8], // ldur w0, [x29, #-4]
        [0xfd, 0x7b, 0x41, 0xa9], // ldp x29, x30, [sp, #16]
        [0xff, 0x83, 0x00, 0x91], // add sp, sp, #32
        RET,
    ]);
    let lines = body(&rendered.pseudocode);
    assert_eq!(lines[1], format!("{FOLD} (5 instructions)"));
    assert_eq!(
        elided_addresses(&rendered.pseudocode),
        [0x1000, 0x1004, 0x1008, 0x1018, 0x101c]
    );
    // The local stays visible.
    assert!(
        lines
            .iter()
            .any(|l| l.contains("w0 = 0x5") || l.contains("= 0x5;")),
        "{lines:#?}"
    );
    assert_eq!(lines.last(), Some(&"}"));
    assert_coverage(&rendered);
}

#[test]
fn x86_push_rbp_frame_with_rbx_and_sub_rsp_folds() {
    let rendered = x86(&[
        0x55, // push rbp
        0x48, 0x89, 0xe5, // mov rbp, rsp
        0x53, // push rbx
        0x48, 0x83, 0xec, 0x08, // sub rsp, 8
        0x48, 0x89, 0xfb, // mov rbx, rdi
        0x48, 0x83, 0xc3, 0x01, // add rbx, 1
        0x48, 0x89, 0xd8, // mov rax, rbx
        0x48, 0x83, 0xc4, 0x08, // add rsp, 8
        0x5b, // pop rbx
        0x5d, // pop rbp
        0xc3, // ret
    ]);
    let lines = body(&rendered.pseudocode);
    assert_eq!(lines[1], format!("{FOLD} (7 instructions)"));
    assert_eq!(elided_addresses(&rendered.pseudocode).len(), 7);
    assert!(lines.contains(&"return;"), "{lines:#?}");
    for line in &lines[2..] {
        assert!(!line.contains("rsp") && !line.contains("rbp"), "{line}");
    }
    assert_coverage(&rendered);
}

#[test]
fn x86_leave_epilogue_folds() {
    let rendered = x86(&[
        0x55, // push rbp
        0x48, 0x89, 0xe5, // mov rbp, rsp
        0xc7, 0x45, 0xfc, 0x07, 0x00, 0x00, 0x00, // mov dword ptr [rbp-4], 7
        0x8b, 0x45, 0xfc, // mov eax, dword ptr [rbp-4]
        0xc9, // leave
        0xc3, // ret
    ]);
    let lines = body(&rendered.pseudocode);
    assert_eq!(lines[1], format!("{FOLD} (3 instructions)"));
    assert_eq!(
        elided(&rendered.pseudocode)
            .into_iter()
            .map(|(address, mnemonic, _)| (address, mnemonic))
            .collect::<Vec<_>>(),
        [
            (0x1000, "push".to_string()),
            (0x1001, "mov".to_string()),
            (0x100e, "leave".to_string()),
        ]
    );
    assert_coverage(&rendered);
}

#[test]
fn arm64_register_read_as_data_before_its_save_is_not_elided() {
    // x19 is read (`mov x0, x19`) before `str x19` saves it, so the
    // callee-saved value is used as data first.
    let rendered = arm64(&[
        [0xff, 0x43, 0x00, 0xd1], // sub sp, sp, #16
        [0xe0, 0x03, 0x13, 0xaa], // mov x0, x19
        [0xf3, 0x07, 0x00, 0xf9], // str x19, [sp, #8]
        [0xf3, 0x07, 0x40, 0xf9], // ldr x19, [sp, #8]
        [0xff, 0x43, 0x00, 0x91], // add sp, sp, #16
        RET,
    ]);
    let lines = body(&rendered.pseudocode);
    assert!(
        lines.iter().any(|l| l.contains("x19")),
        "the save and restore of x19 stay: {lines:#?}"
    );
    assert!(
        !elided_addresses(&rendered.pseudocode).contains(&0x1008)
            && !elided_addresses(&rendered.pseudocode).contains(&0x100c),
        "{:#?}",
        rendered.pseudocode.elided
    );
    assert_coverage(&rendered);
}

#[test]
fn arm64_saved_slot_read_in_the_body_is_not_elided() {
    let rendered = arm64(&[
        [0xff, 0x43, 0x00, 0xd1], // sub sp, sp, #16
        [0xf3, 0x07, 0x00, 0xf9], // str x19, [sp, #8]
        [0xe0, 0x07, 0x40, 0xf9], // ldr x0, [sp, #8]
        [0xf3, 0x07, 0x40, 0xf9], // ldr x19, [sp, #8]
        [0xff, 0x43, 0x00, 0x91], // add sp, sp, #16
        RET,
    ]);
    let addresses = elided_addresses(&rendered.pseudocode);
    assert!(
        !addresses.contains(&0x1004) && !addresses.contains(&0x100c),
        "{:#?}",
        rendered.pseudocode.elided
    );
    assert_coverage(&rendered);
}

#[test]
fn arm64_save_without_a_restore_on_every_return_is_not_elided() {
    // The restore of x19 is missing, so the pair is not exact.
    let rendered = arm64(&[
        [0xff, 0x43, 0x00, 0xd1], // sub sp, sp, #16
        [0xf3, 0x07, 0x00, 0xf9], // str x19, [sp, #8]
        [0xff, 0x43, 0x00, 0x91], // add sp, sp, #16
        RET,
    ]);
    assert!(!elided_addresses(&rendered.pseudocode).contains(&0x1004));
    assert_coverage(&rendered);
}

#[test]
fn x86_register_read_before_push_is_not_elided() {
    let rendered = x86(&[
        0x48, 0x89, 0xd8, // mov rax, rbx
        0x53, // push rbx
        0x48, 0x89, 0xfb, // mov rbx, rdi
        0x5b, // pop rbx
        0xc3, // ret
    ]);
    assert!(
        elided_addresses(&rendered.pseudocode).is_empty(),
        "{:#?}",
        rendered.pseudocode.elided
    );
    assert!(fold_line(&rendered.pseudocode).is_none());
    assert_coverage(&rendered);
}

#[test]
fn a_function_without_a_frame_has_no_fold_line() {
    let rendered = arm64(&[[0x20, 0x00, 0x80, 0xd2], RET]); // mov x0, #1; ret
    assert!(fold_line(&rendered.pseudocode).is_none());
    assert!(elided_addresses(&rendered.pseudocode).is_empty());
    assert_coverage(&rendered);
}

#[test]
fn x86_frame_instructions_are_in_the_json_elided_array() {
    let rendered = x86(&[0x55, 0x48, 0x89, 0xe5, 0x5d, 0xc3]); // push rbp; mov rbp, rsp; pop rbp; ret
    let json = serde_json::to_value(&rendered.pseudocode).unwrap();
    assert_eq!(
        json["elided"],
        serde_json::json!([
            {"address": 0x1000, "mnemonic": "push", "reason": "callee-saved register save and stack frame setup"},
            {"address": 0x1001, "mnemonic": "mov", "reason": "frame pointer setup"},
            {"address": 0x1004, "mnemonic": "pop", "reason": "callee-saved register restore and stack frame teardown"},
        ])
    );
    assert_coverage(&rendered);
}
