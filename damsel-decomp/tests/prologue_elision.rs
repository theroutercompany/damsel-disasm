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
    assert!(lines.contains(&"return x0;"), "{lines:#?}");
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
    // The body names the frame pointer (`[x29, #-4]`), so its setup stays
    // visible and the fold line has no frame pointer reason.
    assert_eq!(
        lines[1],
        "// elided: callee-saved register save/restore, stack frame setup/teardown (4 instructions)"
    );
    assert_eq!(
        elided_addresses(&rendered.pseudocode),
        [0x1000, 0x1004, 0x1018, 0x101c]
    );
    assert!(lines.contains(&"fp = (sp + 0x10);"), "{lines:#?}");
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
    assert!(lines.contains(&"return rax;"), "{lines:#?}");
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
        0x89, 0x7d, 0xfc, // mov dword ptr [rbp-4], edi
        0x8b, 0x45, 0xfc, // mov eax, dword ptr [rbp-4]
        0xc9, // leave
        0xc3, // ret
    ]);
    let lines = body(&rendered.pseudocode);
    // `[rbp-4]` is in the body, so `mov rbp, rsp` stays visible.
    assert_eq!(
        lines[1],
        "// elided: callee-saved register save/restore, stack frame setup/teardown (2 instructions)"
    );
    assert!(lines.contains(&"rbp = sp;"), "{lines:#?}");
    assert_eq!(
        elided(&rendered.pseudocode)
            .into_iter()
            .map(|(address, mnemonic, _)| (address, mnemonic))
            .collect::<Vec<_>>(),
        [(0x1000, "push".to_string()), (0x100a, "leave".to_string())]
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

// ---------------------------------------------------------------------------
// Review findings (H1, H2, M1, M2, M3, L4)
// ---------------------------------------------------------------------------

fn not_folded(rendered: &Rendered, addresses: &[u64]) {
    let folded = elided_addresses(&rendered.pseudocode);
    for address in addresses {
        assert!(
            !folded.contains(address),
            "{address:#x} must stay visible: {:#?}",
            rendered.pseudocode
        );
    }
}

#[test]
fn h1_x86_sp_access_between_two_sp_adjustments_keeps_the_adjustments() {
    // mov [rsp-4], edi sits at a different sp than mov [rsp+12], esi, and
    // both would render against one sp if the adjustments folded.
    let rendered = x86(&[
        0x53, // push rbx
        0x48, 0x89, 0xfb, // mov rbx, rdi
        0x89, 0x7c, 0x24, 0xfc, // mov dword ptr [rsp-4], edi
        0x48, 0x83, 0xec, 0x10, // sub rsp, 16
        0x89, 0x74, 0x24, 0x0c, // mov dword ptr [rsp+12], esi
        0xe8, 0x00, 0x00, 0x00, 0x00, // call .+5
        0x48, 0x83, 0xc4, 0x10, // add rsp, 16
        0x8b, 0x44, 0x24, 0xfc, // mov eax, dword ptr [rsp-4]
        0x5b, // pop rbx
        0xc3, // ret
    ]);
    not_folded(&rendered, &[0x1008, 0x1015]);
    let lines = body(&rendered.pseudocode);
    assert!(lines.iter().any(|l| l.starts_with("sp = ")), "{lines:#?}");
    assert_coverage(&rendered);
}

#[test]
fn h1_arm64_sp_access_between_two_sp_adjustments_keeps_the_adjustments() {
    let rendered = arm64(&[
        [0xff, 0x83, 0x00, 0xd1], // sub sp, sp, #32
        [0xe0, 0x0b, 0x00, 0xb9], // str w0, [sp, #8]
        [0xe1, 0x1b, 0x00, 0xb9], // str w1, [sp, #24]
        [0xff, 0x43, 0x00, 0x91], // add sp, sp, #16
        [0xe0, 0x0b, 0x40, 0xb9], // ldr w0, [sp, #8]
        [0xff, 0x43, 0x00, 0x91], // add sp, sp, #16
        RET,
    ]);
    not_folded(&rendered, &[0x1000, 0x100c, 0x1014]);
    let lines = body(&rendered.pseudocode);
    assert!(lines.iter().any(|l| l.starts_with("sp = ")), "{lines:#?}");
    assert_coverage(&rendered);
}

#[test]
fn h2_frame_pointer_setup_stays_while_the_body_names_the_frame_pointer() {
    // The `_exported_sum` shape, with fp - 4 and sp + 12 the same slot.
    let rendered = arm64(&[
        [0xff, 0x83, 0x00, 0xd1], // sub sp, sp, #32
        [0xfd, 0x7b, 0x01, 0xa9], // stp x29, x30, [sp, #16]
        [0xfd, 0x43, 0x00, 0x91], // add x29, sp, #16
        [0xa0, 0xc3, 0x1f, 0xb8], // stur w0, [x29, #-4]
        [0xe1, 0x0f, 0x00, 0xb9], // str w1, [sp, #12]
        [0xe0, 0x0f, 0x40, 0xb9], // ldr w0, [sp, #12]
        [0xfd, 0x7b, 0x41, 0xa9], // ldp x29, x30, [sp, #16]
        [0xff, 0x83, 0x00, 0x91], // add sp, sp, #32
        RET,
    ]);
    not_folded(&rendered, &[0x1008]);
    let lines = body(&rendered.pseudocode);
    assert!(lines.contains(&"fp = (sp + 0x10);"), "{lines:#?}");
    // Everything else of the boilerplate still folds.
    assert_eq!(
        elided_addresses(&rendered.pseudocode),
        [0x1000, 0x1004, 0x1018, 0x101c]
    );
    assert_coverage(&rendered);
}

#[test]
fn h2_x86_frame_pointer_setup_stays_while_the_body_names_the_frame_pointer() {
    // push rbp; mov rbp, rsp; sub rsp, 8; mov [rbp-4], edi; ...; leave
    let rendered = x86(&[
        0x55, // push rbp
        0x48, 0x89, 0xe5, // mov rbp, rsp
        0x48, 0x83, 0xec, 0x08, // sub rsp, 8
        0x89, 0x7d, 0xfc, // mov dword ptr [rbp-4], edi
        0x8b, 0x45, 0xfc, // mov eax, dword ptr [rbp-4]
        0xc9, // leave
        0xc3, // ret
    ]);
    not_folded(&rendered, &[0x1001]);
    assert_coverage(&rendered);
}

#[test]
fn m1_x86_r12_save_and_restore_report_push_and_pop() {
    let rendered = x86(&[
        0x41, 0x54, // push r12
        0x4d, 0x89, 0xc4, // mov r12, r8
        0xe8, 0x00, 0x00, 0x00, 0x00, // call .+5
        0x4d, 0x89, 0xe1, // mov r9, r12
        0x41, 0x5c, // pop r12
        0xc3, // ret
    ]);
    let entries: Vec<(u64, String)> = elided(&rendered.pseudocode)
        .into_iter()
        .map(|(a, m, _)| (a, m))
        .collect();
    assert_eq!(
        entries,
        [(0x1000, "push".to_string()), (0x100d, "pop".to_string())]
    );
    assert_coverage(&rendered);
}

#[test]
fn m1_arm64_stur_and_ldur_saves_report_stur_and_ldur() {
    let rendered = arm64(&[
        [0xff, 0x83, 0x00, 0xd1], // sub sp, sp, #32
        [0xfd, 0x7b, 0x01, 0xa9], // stp x29, x30, [sp, #16]
        [0xfd, 0x43, 0x00, 0x91], // add x29, sp, #16
        [0xb3, 0x83, 0x1f, 0xf8], // stur x19, [x29, #-8]
        [0xf3, 0x03, 0x00, 0xaa], // mov x19, x0
        [0x10, 0x00, 0x00, 0x94], // bl .+64
        [0xb3, 0x83, 0x5f, 0xf8], // ldur x19, [x29, #-8]
        [0xfd, 0x7b, 0x41, 0xa9], // ldp x29, x30, [sp, #16]
        [0xff, 0x83, 0x00, 0x91], // add sp, sp, #32
        RET,
    ]);
    let mnemonics: Vec<(u64, String)> = elided(&rendered.pseudocode)
        .into_iter()
        .map(|(a, m, _)| (a, m))
        .collect();
    assert!(
        mnemonics.contains(&(0x100c, "stur".to_string()))
            && mnemonics.contains(&(0x1018, "ldur".to_string())),
        "{mnemonics:#?}"
    );
    assert_coverage(&rendered);
}

#[test]
fn m2_fold_line_counts_exactly_the_elided_entries_it_names() {
    // pacibsp and autibsp are DEC-F07 entries: in `elided`, not in the
    // fold line, and not in its count.
    let rendered = arm64(&[
        [0x7f, 0x23, 0x03, 0xd5], // pacibsp
        [0xfd, 0x7b, 0xbf, 0xa9], // stp x29, x30, [sp, #-16]!
        [0x10, 0x00, 0x00, 0x94], // bl .+64
        [0xfd, 0x7b, 0xc1, 0xa8], // ldp x29, x30, [sp], #16
        [0xff, 0x23, 0x03, 0xd5], // autibsp
        RET,
    ]);
    let fold = rendered
        .pseudocode
        .lines
        .iter()
        .find(|line| line.kind == "elided")
        .expect("fold line");
    let frame_entries = rendered
        .pseudocode
        .elided
        .iter()
        .filter(|entry| entry.reason.contains("callee-saved") || entry.reason.contains("frame"))
        .count();
    assert_eq!(fold.source_addresses.len(), frame_entries);
    assert!(
        fold.text
            .ends_with(&format!("({frame_entries} instructions)")),
        "{}",
        fold.text
    );
    assert!(rendered.pseudocode.elided.len() > frame_entries);
    assert_coverage(&rendered);
}

#[test]
fn m3_saved_slot_read_through_a_copy_of_sp_is_not_folded() {
    let rendered = arm64(&[
        [0xff, 0x83, 0x00, 0xd1], // sub sp, sp, #32
        [0xfe, 0x0f, 0x00, 0xf9], // str x30, [sp, #24]
        [0xe9, 0x03, 0x00, 0x91], // mov x9, sp
        [0x20, 0x0d, 0x40, 0xf9], // ldr x0, [x9, #24]
        [0xfe, 0x0f, 0x40, 0xf9], // ldr x30, [sp, #24]
        [0xff, 0x83, 0x00, 0x91], // add sp, sp, #32
        RET,
    ]);
    not_folded(&rendered, &[0x1004, 0x1010]);
    assert_coverage(&rendered);
}

#[test]
fn m3_indexed_read_through_a_copy_of_sp_is_not_folded() {
    let rendered = arm64(&[
        [0xff, 0x83, 0x00, 0xd1], // sub sp, sp, #32
        [0xfe, 0x0f, 0x00, 0xf9], // str x30, [sp, #24]
        [0xe9, 0x03, 0x00, 0x91], // mov x9, sp
        [0x20, 0x79, 0x61, 0xf8], // ldr x0, [x9, x1, lsl #3]
        [0xfe, 0x0f, 0x40, 0xf9], // ldr x30, [sp, #24]
        [0xff, 0x83, 0x00, 0x91], // add sp, sp, #32
        RET,
    ]);
    not_folded(&rendered, &[0x1004, 0x1010]);
    assert_coverage(&rendered);
}

// ---------------------------------------------------------------------------
// Delta review (N1, N2, N3): operands the lifter keeps as opaque text
// ---------------------------------------------------------------------------

/// The x86 lifter keeps the memory operand of `cmp`, `add`, `call [mem]`
/// and the like as text (`[sp, #0x10]`), which names the stack or frame
/// pointer without the pass seeing it. A function with such a line folds
/// nothing, and the line stays in the body.
fn assert_opaque_stack_operand_keeps_everything(rendered: &Rendered, needle: &str) {
    assert_eq!(
        elided_addresses(&rendered.pseudocode),
        Vec::<u64>::new(),
        "{:#?}",
        rendered.pseudocode
    );
    assert!(fold_line(&rendered.pseudocode).is_none());
    let lines = body(&rendered.pseudocode);
    assert!(
        lines.iter().any(|line| line.contains(needle)),
        "{needle}: {lines:#?}"
    );
    assert_coverage(rendered);
}

#[test]
fn n1_x86_cmp_of_a_stack_slot_between_the_adjustments_keeps_everything() {
    // push rbx; cmp dword ptr [rsp+16], 0; sub rsp, 16;
    // mov eax, dword ptr [rsp+32]; add rsp, 16; pop rbx; ret
    let rendered = x86(&[
        0x53, // push rbx
        0x83, 0x7c, 0x24, 0x10, 0x00, // cmp dword ptr [rsp+16], 0
        0x48, 0x83, 0xec, 0x10, // sub rsp, 16
        0x8b, 0x44, 0x24, 0x20, // mov eax, dword ptr [rsp+32]
        0x48, 0x83, 0xc4, 0x10, // add rsp, 16
        0x5b, // pop rbx
        0xc3, // ret
    ]);
    assert_opaque_stack_operand_keeps_everything(&rendered, "[sp, #0x10]");
}

#[test]
fn n1_x86_add_of_a_stack_slot_after_the_adjustment_keeps_everything() {
    // push rbx; sub rsp, 16; mov [rsp+12], edi; add rsp, 16;
    // add eax, dword ptr [rsp-4]; pop rbx; ret
    let rendered = x86(&[
        0x53, // push rbx
        0x48, 0x83, 0xec, 0x10, // sub rsp, 16
        0x89, 0x7c, 0x24, 0x0c, // mov dword ptr [rsp+12], edi
        0x48, 0x83, 0xc4, 0x10, // add rsp, 16
        0x03, 0x44, 0x24, 0xfc, // add eax, dword ptr [rsp-4]
        0x5b, // pop rbx
        0xc3, // ret
    ]);
    assert_opaque_stack_operand_keeps_everything(&rendered, "sp, #0xfffffffffffffffc");
}

#[test]
fn n1_x86_cmp_of_a_stack_slot_on_the_exit_side_keeps_everything() {
    // push rbx; sub rsp, 16; mov eax, [rsp+32]; add rsp, 16;
    // cmp dword ptr [rsp-4], 0; pop rbx; ret
    let rendered = x86(&[
        0x53, // push rbx
        0x48, 0x83, 0xec, 0x10, // sub rsp, 16
        0x8b, 0x44, 0x24, 0x20, // mov eax, dword ptr [rsp+32]
        0x48, 0x83, 0xc4, 0x10, // add rsp, 16
        0x83, 0x7c, 0x24, 0xfc, 0x00, // cmp dword ptr [rsp-4], 0
        0x5b, // pop rbx
        0xc3, // ret
    ]);
    assert_opaque_stack_operand_keeps_everything(&rendered, "sp, #0xfffffffffffffffc");
}

#[test]
fn n1_x86_cmp_through_the_frame_pointer_keeps_the_frame_pointer_setup() {
    // push rbp; mov rbp, rsp; cmp qword ptr [rbp+16], 0; pop rbp; ret
    let rendered = x86(&[
        0x55, // push rbp
        0x48, 0x89, 0xe5, // mov rbp, rsp
        0x48, 0x83, 0x7d, 0x10, 0x00, // cmp qword ptr [rbp+16], 0
        0x5d, // pop rbp
        0xc3, // ret
    ]);
    assert_opaque_stack_operand_keeps_everything(&rendered, "[rbp, #0x10]");
}

#[test]
fn n1_x86_add_through_the_frame_pointer_keeps_the_frame_pointer_setup() {
    // push rbp; mov rbp, rsp; add rax, qword ptr [rbp+16]; pop rbp; ret
    let rendered = x86(&[
        0x55, // push rbp
        0x48, 0x89, 0xe5, // mov rbp, rsp
        0x48, 0x03, 0x45, 0x10, // add rax, qword ptr [rbp+16]
        0x5d, // pop rbp
        0xc3, // ret
    ]);
    assert_opaque_stack_operand_keeps_everything(&rendered, "[rbp, #0x10]");
}

#[test]
fn n1_x86_cmp_of_the_saved_slot_keeps_the_save() {
    // push rbx; sub rsp, 32; cmp qword ptr [rsp+32], 0; add rsp, 32;
    // pop rbx; ret
    let rendered = x86(&[
        0x53, // push rbx
        0x48, 0x83, 0xec, 0x20, // sub rsp, 32
        0x48, 0x83, 0x7c, 0x24, 0x20, 0x00, // cmp qword ptr [rsp+32], 0
        0x48, 0x83, 0xc4, 0x20, // add rsp, 32
        0x5b, // pop rbx
        0xc3, // ret
    ]);
    assert_opaque_stack_operand_keeps_everything(&rendered, "[sp, #0x20]");
}

#[test]
fn n1_x86_call_through_a_stack_slot_keeps_everything() {
    // push rbx; sub rsp, 32; call qword ptr [rsp+32]; add rsp, 32;
    // pop rbx; ret
    let rendered = x86(&[
        0x53, // push rbx
        0x48, 0x83, 0xec, 0x20, // sub rsp, 32
        0xff, 0x54, 0x24, 0x20, // call qword ptr [rsp+32]
        0x48, 0x83, 0xc4, 0x20, // add rsp, 32
        0x5b, // pop rbx
        0xc3, // ret
    ]);
    assert_eq!(
        elided_addresses(&rendered.pseudocode),
        Vec::<u64>::new(),
        "{:#?}",
        rendered.pseudocode
    );
    assert_coverage(&rendered);
}

#[test]
fn n2_x86_lea_of_sp_is_a_copy_of_sp() {
    // push rbx; sub rsp, 32; lea rax, [rsp+8]; mov rcx, [rax+24];
    // add rsp, 32; pop rbx; ret   ([rax+24] is the saved rbx)
    let rendered = x86(&[
        0x53, // push rbx           0x1000
        0x48, 0x83, 0xec, 0x20, // sub rsp, 32        0x1001
        0x48, 0x8d, 0x44, 0x24, 0x08, // lea rax, [rsp+8]   0x1005
        0x48, 0x8b, 0x48, 0x18, // mov rcx, [rax+24]  0x100a
        0x48, 0x83, 0xc4, 0x20, // add rsp, 32        0x100e
        0x5b, // pop rbx            0x1012
        0xc3, // ret
    ]);
    not_folded(&rendered, &[0x1000, 0x1012]);
    assert_coverage(&rendered);
}

#[test]
fn n3_arm64_branch_on_the_frame_pointer_keeps_the_frame_pointer_setup() {
    let rendered = arm64(&[
        [0xfd, 0x7b, 0xbf, 0xa9], // stp x29, x30, [sp, #-16]!
        [0xfd, 0x03, 0x00, 0x91], // mov x29, sp
        [0x9d, 0x00, 0x00, 0xb4], // cbz x29, .+16
        [0xe0, 0x03, 0x01, 0xaa], // mov x0, x1
        [0xfd, 0x7b, 0xc1, 0xa8], // ldp x29, x30, [sp], #16
        RET,
        [0xfd, 0x7b, 0xc1, 0xa8], // ldp x29, x30, [sp], #16
        RET,
    ]);
    not_folded(&rendered, &[0x1004]);
    let lines = body(&rendered.pseudocode);
    assert!(lines.contains(&"fp = sp;"), "{lines:#?}");
    // The other boilerplate still folds.
    assert_eq!(elided_addresses(&rendered.pseudocode), [0x1000, 0x1010, 0x1018]);
    assert_coverage(&rendered);
}

// ---------------------------------------------------------------------------
// A path that ends at a call that never returns (#515, #495)
// ---------------------------------------------------------------------------

/// The stack protector's failure path ends in `bl ___stack_chk_fail`, a
/// block that closes with a trap and has no epilogue. The other exits
/// restore as usual, and the fold stays exact on them.
#[test]
fn a_noreturn_call_path_has_no_epilogue_and_the_return_exit_still_folds() {
    let words: [[u8; 4]; 9] = [
        [0xfd, 0x7b, 0xbe, 0xa9], // 1000: stp x29, x30, [sp, #-32]!
        [0xf4, 0x4f, 0x01, 0xa9], // 1004: stp x20, x19, [sp, #16]
        [0xfd, 0x03, 0x00, 0x91], // 1008: mov x29, sp
        [0xf3, 0x03, 0x00, 0xaa], // 100c: mov x19, x0
        [0x88, 0x00, 0x00, 0xb5], // 1010: cbnz x8, .+16 (1020)
        [0xf4, 0x4f, 0x41, 0xa9], // 1014: ldp x20, x19, [sp, #16]
        [0xfd, 0x7b, 0xc2, 0xa8], // 1018: ldp x29, x30, [sp], #32
        RET,                      // 101c: ret
        [0x04, 0x00, 0x00, 0x94], // 1020: bl .+16 (___stack_chk_fail)
    ];
    let mut instructions = damsel_core::decode_aarch64(&words.concat(), 0x1000, None).unwrap();
    assert_eq!(instructions.len(), words.len());
    instructions[8]
        .references
        .push(damsel_core::Reference::Stub {
            stub_address: 0x1030,
            section: Some("__stubs".to_string()),
            pointer_section: None,
            pointer_address: None,
            helper_address: None,
            binding_ordinal: None,
            stub_kind: damsel_core::StubKind::Lazy,
            dylib: None,
            name: Some("___stack_chk_fail".to_string()),
            source: damsel_core::ImportBindingSource::Stub,
        });
    let rendered = Rendered {
        addresses: instructions.iter().map(|i| i.address).collect(),
        pseudocode: render_pseudocode(&lift_arm64(&instructions), Some("f")),
    };
    let lines = body(&rendered.pseudocode);
    assert!(lines.contains(&"// does not return"), "{lines:#?}");
    assert_eq!(
        elided_addresses(&rendered.pseudocode),
        [0x1000, 0x1004, 0x1008, 0x1014, 0x1018],
        "{lines:#?}"
    );
    assert!(
        fold_line(&rendered.pseudocode).is_some_and(|line| line.ends_with("(5 instructions)")),
        "{lines:#?}"
    );
}

// ---------------------------------------------------------------------------
// Delta 2 review (F1 to F5)
// ---------------------------------------------------------------------------

/// The push of the callee-saved register at `save` and its pop at `pop`
/// (instruction indexes) both stay visible.
fn assert_save_stays(rendered: &Rendered, save: usize, pop: usize) {
    not_folded(
        rendered,
        &[rendered.addresses[save], rendered.addresses[pop]],
    );
    assert_coverage(rendered);
}

#[test]
fn f1_x86_cmp_through_a_mov_copy_of_sp_does_not_read_a_folded_slot() {
    // push rbx; sub rsp, 32; mov rax, rsp; cmp qword ptr [rax+32], 0;
    // add rsp, 32; pop rbx; ret   ([rax+32] is the saved rbx)
    let rendered = x86(&[
        0x53, // push rbx
        0x48, 0x83, 0xec, 0x20, // sub rsp, 32
        0x48, 0x89, 0xe0, // mov rax, rsp
        0x48, 0x83, 0x78, 0x20, 0x00, // cmp qword ptr [rax+32], 0
        0x48, 0x83, 0xc4, 0x20, // add rsp, 32
        0x5b, // pop rbx
        0xc3, // ret
    ]);
    assert_save_stays(&rendered, 0, 5);
}

#[test]
fn f1_x86_cmp_through_a_lea_copy_of_sp_does_not_read_a_folded_slot() {
    let rendered = x86(&[
        0x53, // push rbx
        0x48, 0x83, 0xec, 0x20, // sub rsp, 32
        0x48, 0x8d, 0x04, 0x24, // lea rax, [rsp]
        0x48, 0x83, 0x78, 0x20, 0x00, // cmp qword ptr [rax+32], 0
        0x48, 0x83, 0xc4, 0x20, // add rsp, 32
        0x5b, // pop rbx
        0xc3, // ret
    ]);
    assert_save_stays(&rendered, 0, 5);
}

#[test]
fn f1_x86_add_through_a_copy_of_sp_does_not_read_a_folded_slot() {
    let rendered = x86(&[
        0x53, // push rbx
        0x48, 0x83, 0xec, 0x20, // sub rsp, 32
        0x48, 0x89, 0xe0, // mov rax, rsp
        0x48, 0x03, 0x48, 0x20, // add rcx, [rax+32]
        0x48, 0x83, 0xc4, 0x20, // add rsp, 32
        0x5b, // pop rbx
        0xc3, // ret
    ]);
    assert_save_stays(&rendered, 0, 5);
}

#[test]
fn f1_x86_call_through_a_copy_of_sp_does_not_read_a_folded_slot() {
    let rendered = x86(&[
        0x53, // push rbx
        0x48, 0x83, 0xec, 0x20, // sub rsp, 32
        0x48, 0x89, 0xe0, // mov rax, rsp
        0xff, 0x50, 0x20, // call qword ptr [rax+32]
        0x48, 0x83, 0xc4, 0x20, // add rsp, 32
        0x5b, // pop rbx
        0xc3, // ret
    ]);
    assert_save_stays(&rendered, 0, 5);
}

#[test]
fn f2_x86_lea_of_sp_into_the_frame_pointer_does_not_read_a_folded_slot() {
    // push rbp; push rbx; sub rsp, 24; lea rbp, [rsp]; mov rax, [rbp+24];
    // add rsp, 24; pop rbx; pop rbp; ret   ([rbp+24] is the saved rbx)
    let rendered = x86(&[
        0x55, // push rbp
        0x53, // push rbx
        0x48, 0x83, 0xec, 0x18, // sub rsp, 24
        0x48, 0x8d, 0x2c, 0x24, // lea rbp, [rsp]
        0x48, 0x8b, 0x45, 0x18, // mov rax, [rbp+24]
        0x48, 0x83, 0xc4, 0x18, // add rsp, 24
        0x5b, // pop rbx
        0x5d, // pop rbp
        0xc3, // ret
    ]);
    assert_save_stays(&rendered, 1, 6);
}

#[test]
fn f2_x86_lea_of_sp_into_the_frame_pointer_then_cmp_does_not_read_a_folded_slot() {
    let rendered = x86(&[
        0x55, // push rbp
        0x53, // push rbx
        0x48, 0x83, 0xec, 0x18, // sub rsp, 24
        0x48, 0x8d, 0x2c, 0x24, // lea rbp, [rsp]
        0x48, 0x83, 0x7d, 0x18, 0x00, // cmp qword ptr [rbp+24], 0
        0x48, 0x83, 0xc4, 0x18, // add rsp, 24
        0x5b, // pop rbx
        0x5d, // pop rbp
        0xc3, // ret
    ]);
    assert_save_stays(&rendered, 1, 6);
}

#[test]
fn f2_arm64_frame_pointer_copied_from_a_copy_of_sp_does_not_read_a_folded_slot() {
    // sub sp, sp, #48; stp x29, x30, [sp, #32]; mov x9, sp; mov x29, x9;
    // ldr x0, [x29, #40]; ldp x29, x30, [sp, #32]; add sp, sp, #48; ret
    // ([x29, #40] is the saved lr)
    let rendered = arm64(&[
        [0xff, 0xc3, 0x00, 0xd1], // sub sp, sp, #48
        [0xfd, 0x7b, 0x02, 0xa9], // stp x29, x30, [sp, #32]
        [0xe9, 0x03, 0x00, 0x91], // mov x9, sp
        [0xfd, 0x03, 0x09, 0xaa], // mov x29, x9
        [0xa0, 0x17, 0x40, 0xf9], // ldr x0, [x29, #40]
        [0xfd, 0x7b, 0x42, 0xa9], // ldp x29, x30, [sp, #32]
        [0xff, 0xc3, 0x00, 0x91], // add sp, sp, #48
        RET,
    ]);
    not_folded(&rendered, &[0x1004, 0x1014]);
    assert_coverage(&rendered);
}

#[test]
fn f3_x86_opaque_text_naming_the_frame_pointer_before_its_setup_keeps_the_setup() {
    // push rbp; cmp qword ptr [rbp+16], 0; mov rbp, rsp; mov eax, edi;
    // pop rbp; ret   (the cmp reads the caller's rbp)
    let rendered = x86(&[
        0x55, // push rbp           0x1000
        0x48, 0x83, 0x7d, 0x10, 0x00, // cmp qword ptr [rbp+16], 0   0x1001
        0x48, 0x89, 0xe5, // mov rbp, rsp       0x1006
        0x89, 0xf8, // mov eax, edi
        0x5d, // pop rbp
        0xc3, // ret
    ]);
    not_folded(&rendered, &[0x1006]);
    assert_coverage(&rendered);
}

#[test]
fn f3_arm64_shifted_frame_pointer_before_its_setup_keeps_the_setup() {
    // stp x29, x30, [sp, #-16]!; add x0, x1, x29, lsl #1; mov x29, sp;
    // mov x2, x3; ldp x29, x30, [sp], #16; ret
    let rendered = arm64(&[
        [0xfd, 0x7b, 0xbf, 0xa9], // stp x29, x30, [sp, #-16]!
        [0x20, 0x04, 0x1d, 0x8b], // add x0, x1, x29, lsl #1
        [0xfd, 0x03, 0x00, 0x91], // mov x29, sp
        [0xe2, 0x03, 0x03, 0xaa], // mov x2, x3
        [0xfd, 0x7b, 0xc1, 0xa8], // ldp x29, x30, [sp], #16
        RET,
    ]);
    not_folded(&rendered, &[0x1008]);
    assert_coverage(&rendered);
}

#[test]
fn f4_a_label_does_not_name_the_folded_instruction_that_starts_its_block() {
    // The N3 shape: the second block starts with the folded `ldp`.
    let rendered = arm64(&[
        [0xfd, 0x7b, 0xbf, 0xa9], // stp x29, x30, [sp, #-16]!
        [0xfd, 0x03, 0x00, 0x91], // mov x29, sp
        [0x80, 0x00, 0x00, 0xb4], // cbz x0, .+16 (0x1018)
        [0xe0, 0x03, 0x01, 0xaa], // mov x0, x1
        [0xfd, 0x7b, 0xc1, 0xa8], // ldp x29, x30, [sp], #16
        RET,
        [0xfd, 0x7b, 0xc1, 0xa8], // ldp x29, x30, [sp], #16
        RET,
    ]);
    let folded = elided_addresses(&rendered.pseudocode);
    assert!(folded.contains(&0x1018), "{:#?}", rendered.pseudocode);
    let labels: Vec<_> = rendered
        .pseudocode
        .lines
        .iter()
        .filter(|line| line.kind == "label")
        .collect();
    assert!(!labels.is_empty(), "{:#?}", rendered.pseudocode);
    for label in labels {
        assert!(
            label.source_addresses.iter().all(|a| !folded.contains(a)),
            "{label:#?}"
        );
    }
    assert_coverage(&rendered);
}

#[test]
fn f5_an_objc_selector_named_like_the_frame_pointer_does_not_block_the_fold() {
    let words: [[u8; 4]; 5] = [
        [0xfd, 0x7b, 0xbf, 0xa9], // 1000: stp x29, x30, [sp, #-16]!
        [0xfd, 0x03, 0x00, 0x91], // 1004: mov x29, sp
        [0x04, 0x00, 0x00, 0x94], // 1008: bl .+16 (objc_msgSend stub)
        [0xfd, 0x7b, 0xc1, 0xa8], // 100c: ldp x29, x30, [sp], #16
        RET,                      // 1010: ret
    ];
    let mut instructions = damsel_core::decode_aarch64(&words.concat(), 0x1000, None).unwrap();
    instructions[2]
        .references
        .push(damsel_core::Reference::Stub {
            stub_address: 0x1030,
            section: Some("__stubs".to_string()),
            pointer_section: None,
            pointer_address: None,
            helper_address: None,
            binding_ordinal: None,
            stub_kind: damsel_core::StubKind::Lazy,
            dylib: None,
            name: Some("_objc_msgSend$initWithX:fp:".to_string()),
            source: damsel_core::ImportBindingSource::Stub,
        });
    let rendered = Rendered {
        addresses: instructions.iter().map(|i| i.address).collect(),
        pseudocode: render_pseudocode(&lift_arm64(&instructions), Some("f")),
    };
    assert_eq!(
        elided_addresses(&rendered.pseudocode),
        [0x1000, 0x1004, 0x100c],
        "{:#?}",
        rendered.pseudocode
    );
    assert_coverage(&rendered);
}

#[test]
fn g1_x86_frame_pointer_set_from_sp_outside_the_entry_block_keeps_the_saved_slot() {
    // sub rsp, 40; mov [rsp+32], rbx; test edi, edi; je 1f; mov rbp, rsp;
    // mov rax, [rbp+32]; mov rbx, [rsp+32]; add rsp, 40; ret;
    // 1: mov rbx, [rsp+32]; add rsp, 40; ret   ([rbp+32] is the saved rbx)
    let rendered = x86(&[
        0x48, 0x83, 0xec, 0x28, // sub rsp, 40
        0x48, 0x89, 0x5c, 0x24, 0x20, // mov [rsp+32], rbx
        0x85, 0xff, // test edi, edi
        0x74, 0x11, // je 1f
        0x48, 0x89, 0xe5, // mov rbp, rsp
        0x48, 0x8b, 0x45, 0x20, // mov rax, [rbp+32]
        0x48, 0x8b, 0x5c, 0x24, 0x20, // mov rbx, [rsp+32]
        0x48, 0x83, 0xc4, 0x28, // add rsp, 40
        0xc3, // ret
        0x48, 0x8b, 0x5c, 0x24, 0x20, // 1: mov rbx, [rsp+32]
        0x48, 0x83, 0xc4, 0x28, // add rsp, 40
        0xc3, // ret
    ]);
    assert_eq!(rendered.addresses.len(), 12);
    not_folded(
        &rendered,
        &[
            rendered.addresses[1],
            rendered.addresses[6],
            rendered.addresses[9],
        ],
    );
    assert_coverage(&rendered);
}

#[test]
fn g1_arm64_frame_pointer_set_from_sp_outside_the_entry_block_keeps_the_saved_slot() {
    // stp x29, x30, [sp, #-32]!; str x19, [sp, #16]; cbz x0, 1f;
    // mov x29, sp; ldr x0, [x29, #16]; ldr x19, [sp, #16];
    // ldp x29, x30, [sp], #32; ret;
    // 1: ldr x19, [sp, #16]; ldp x29, x30, [sp], #32; ret
    let rendered = arm64(&[
        [0xfd, 0x7b, 0xbe, 0xa9], // stp x29, x30, [sp, #-32]!
        [0xf3, 0x0b, 0x00, 0xf9], // str x19, [sp, #16]
        [0xc0, 0x00, 0x00, 0xb4], // cbz x0, 1f
        [0xfd, 0x03, 0x00, 0x91], // mov x29, sp
        [0xa0, 0x0b, 0x40, 0xf9], // ldr x0, [x29, #16]
        [0xf3, 0x0b, 0x40, 0xf9], // ldr x19, [sp, #16]
        [0xfd, 0x7b, 0xc2, 0xa8], // ldp x29, x30, [sp], #32
        RET,
        [0xf3, 0x0b, 0x40, 0xf9], // 1: ldr x19, [sp, #16]
        [0xfd, 0x7b, 0xc2, 0xa8], // ldp x29, x30, [sp], #32
        RET,
    ]);
    not_folded(
        &rendered,
        &[
            rendered.addresses[1],
            rendered.addresses[5],
            rendered.addresses[8],
        ],
    );
    assert_coverage(&rendered);
}

#[test]
fn g2_x86_cmp_through_a_32_bit_name_of_a_copy_of_sp_does_not_read_a_folded_slot() {
    // push rbx; sub rsp, 32; mov rax, rsp; cmp qword ptr [eax+32], 0;
    // add rsp, 32; pop rbx; ret   (the address-size prefix names eax)
    let rendered = x86(&[
        0x53, // push rbx
        0x48, 0x83, 0xec, 0x20, // sub rsp, 32
        0x48, 0x89, 0xe0, // mov rax, rsp
        0x67, 0x48, 0x83, 0x78, 0x20, 0x00, // cmp qword ptr [eax+32], 0
        0x48, 0x83, 0xc4, 0x20, // add rsp, 32
        0x5b, // pop rbx
        0xc3, // ret
    ]);
    assert_save_stays(&rendered, 0, 5);
}

/// push rbx; sub rsp, 32; <copy of sp>; <partial write>;
/// cmp qword ptr [<copy>+32], 0; add rsp, 32; pop rbx; ret
fn h1_partial_write(copy: &[u8], partial: &[u8], cmp: &[u8]) {
    let mut bytes = vec![0x53, 0x48, 0x83, 0xec, 0x20];
    bytes.extend_from_slice(copy);
    bytes.extend_from_slice(partial);
    bytes.extend_from_slice(cmp);
    bytes.extend_from_slice(&[0x48, 0x83, 0xc4, 0x20, 0x5b, 0xc3]);
    let rendered = x86(&bytes);
    assert_save_stays(&rendered, 0, 6);
}

const H1_MOV_RAX_RSP: &[u8] = &[0x48, 0x89, 0xe0];
const H1_CMP_RAX: &[u8] = &[0x48, 0x83, 0x78, 0x20, 0x00];
const H1_MOV_R8_RSP: &[u8] = &[0x49, 0x89, 0xe0];
const H1_CMP_R8: &[u8] = &[0x49, 0x83, 0x78, 0x20, 0x00];

#[test]
fn h1_x86_8_bit_write_to_a_copy_of_sp_keeps_the_saved_slot_al() {
    h1_partial_write(H1_MOV_RAX_RSP, &[0xb0, 0x00], H1_CMP_RAX); // mov al, 0
}

#[test]
fn h1_x86_8_bit_write_to_a_copy_of_sp_keeps_the_saved_slot_ah() {
    h1_partial_write(H1_MOV_RAX_RSP, &[0xb4, 0x00], H1_CMP_RAX); // mov ah, 0
}

#[test]
fn h1_x86_16_bit_write_to_a_copy_of_sp_keeps_the_saved_slot_ax() {
    h1_partial_write(H1_MOV_RAX_RSP, &[0x66, 0x89, 0xf8], H1_CMP_RAX); // mov ax, di
}

#[test]
fn h1_x86_8_bit_write_to_a_copy_of_sp_keeps_the_saved_slot_sil() {
    // mov rsi, rsp; mov sil, 0; cmp qword ptr [rsi+32], 0
    h1_partial_write(
        &[0x48, 0x89, 0xe6],
        &[0x40, 0xb6, 0x00],
        &[0x48, 0x83, 0x7e, 0x20, 0x00],
    );
}

#[test]
fn h1_x86_8_bit_write_to_a_copy_of_sp_keeps_the_saved_slot_r8b() {
    h1_partial_write(H1_MOV_R8_RSP, &[0x41, 0xb0, 0x00], H1_CMP_R8); // mov r8b, 0
}

#[test]
fn h1_x86_16_bit_write_to_a_copy_of_sp_keeps_the_saved_slot_r8w() {
    h1_partial_write(H1_MOV_R8_RSP, &[0x66, 0x41, 0x89, 0xf8], H1_CMP_R8); // mov r8w, di
}

#[test]
fn h1_x86_8_bit_load_into_a_copy_of_sp_keeps_the_saved_slot() {
    h1_partial_write(H1_MOV_RAX_RSP, &[0x8a, 0x07], H1_CMP_RAX); // mov al, [rdi]
}
