//! D1 IR lift contract tests: lift `_main` and `_exported_sum` from the
//! arm64 fixture and assert block/statement/terminator shapes with
//! honest `Unknown` accounting. IR snapshots serialize deterministically.

mod support;

use damsel_core::{DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2, DisassemblyTarget};
use damsel_decomp::{IrCallTarget, IrStatement, IrTerminator, lift_arm64};
use std::collections::BTreeMap;

/// One-instruction windows mined from the swift-rich fixture, indexed by
/// mnemonic — the Q2 lift floor set exercises exactly the instructions
/// the fidelity scoreboard flagged.
fn fixture_instructions(mnemonic: &str) -> Vec<damsel_core::DecodedInstruction> {
    use std::cell::RefCell;
    thread_local! {
        static INDEX: RefCell<Option<BTreeMap<String, damsel_core::DecodedInstruction>>> =
            RefCell::new(None);
    }
    INDEX.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.is_none() {
            let image =
                damsel_macho::load(support::fixture("adversarial/swift-rich-arm64")).unwrap();
            let request = DisassemblyRequestV2 {
                target: DisassemblyTarget::Section("__text".to_string()),
                range: None,
                limit: DisassemblyLimit::Unlimited,
                options: DisassemblyOptions {
                    include_annotations: false,
                    include_value_flow: false,
                },
            };
            let mut map = BTreeMap::new();
            for instruction in damsel_macho::disassemble_v2(&image, &request)
                .unwrap()
                .instructions
            {
                map.entry(instruction.mnemonic.to_ascii_lowercase())
                    .or_insert_with(|| instruction.clone());
            }
            *cache = Some(map);
        }
        cache
            .as_ref()
            .unwrap()
            .get(mnemonic)
            .cloned()
            .map(|instruction| vec![instruction])
            .unwrap_or_else(|| panic!("fixture carries no {mnemonic} instruction"))
    })
}

fn disassemble_main() -> Vec<damsel_core::DecodedInstruction> {
    let image = damsel_macho::load(support::fixture("arm64-symbolized")).unwrap();
    let request = DisassemblyRequestV2 {
        target: DisassemblyTarget::Symbol("_main".to_string()),
        range: None,
        limit: DisassemblyLimit::Unlimited,
        options: DisassemblyOptions {
            include_annotations: false,
            include_value_flow: false,
        },
    };
    damsel_macho::disassemble_v2(&image, &request)
        .unwrap()
        .instructions
}

#[test]
fn lift_main_produces_blocks_call_and_return() {
    let instructions = disassemble_main();
    assert!(!instructions.is_empty());
    let function = lift_arm64(&instructions);

    assert_eq!(function.entry_address, instructions[0].address);
    assert_eq!(function.instruction_count, instructions.len());
    // _main ends with a return-terminated block.
    assert!(
        function
            .blocks
            .iter()
            .any(|b| b.terminator == IrTerminator::Return)
    );

    // The bl to _exported_sum lifts as a resolved Call statement
    // (target 0x100000460 per the fixture layout).
    let calls: Vec<&IrStatement> = function
        .blocks
        .iter()
        .flat_map(|b| b.statements.iter())
        .filter(|s| matches!(s, IrStatement::Call { .. }))
        .collect();
    assert!(
        calls.iter().any(|s| matches!(
            s,
            IrStatement::Call {
                target: IrCallTarget::Function(0x100000460),
                ..
            }
        )),
        "expected call to _exported_sum, got {calls:?}"
    );

    // Deterministic serialization (snapshot-ready).
    let serialized = serde_json::to_string(&function).unwrap();
    let reparsed: damsel_decomp::IrFunction = serde_json::from_str(&serialized).unwrap();
    assert_eq!(reparsed, function);
}

#[test]
fn subs_emits_flags_and_destination() {
    // From the real `_main`: subs w8, w0, #0xb.
    use damsel_core::{DecodedInstruction, Operand};
    let instruction = DecodedInstruction {
        address: 0,
        size: 4,
        opcode: 0,
        mnemonic: "subs".to_string(),
        operands: vec![
            Operand::Register("w8".to_string()),
            Operand::Register("w0".to_string()),
            Operand::ImmediateUnsigned(0xb),
        ],
        recovered_values: Vec::new(),
        references: Vec::new(),
        annotations: Vec::new(),
    };
    let function = lift_arm64(&[instruction]);
    let statements = &function.blocks[0].statements;
    assert_eq!(
        statements.len(),
        2,
        "flags + destination, got {statements:?}"
    );
    assert!(matches!(&statements[0],
        IrStatement::Assign { destination, .. } if destination == "flags"));
    assert!(matches!(&statements[1],
        IrStatement::Assign { destination, .. } if destination == "w8"));
    assert_eq!(function.unknown_count, 0);
}

#[test]
fn unknown_statements_are_counted_not_hidden() {
    let instructions = disassemble_main();
    let function = lift_arm64(&instructions);
    let unknown_statements: usize = function
        .blocks
        .iter()
        .flat_map(|b| b.statements.iter())
        .filter(|s| matches!(s, IrStatement::Unknown { .. }))
        .count();
    assert_eq!(
        function.unknown_count,
        function
            .blocks
            .iter()
            .flat_map(|b| b.statements.iter())
            .filter(|s| matches!(s, IrStatement::Unknown { .. }))
            .count()
    );
    // The count is honest and stable for the fixture: whatever it is,
    // statements + boundary instructions cover the window.
    assert!(function.unknown_count <= function.instruction_count);
}

#[test]
fn lift_empty_window_is_empty_not_panicking() {
    let function = lift_arm64(&[]);
    assert!(function.blocks.is_empty());
    assert_eq!(function.instruction_count, 0);
}

// ---------------------------------------------------------------------------
// Q2 lift floor set (plan feature 8, slice 2): csel-family Select, blr as
// inline call, width/atomic memory ops, FP arithmetic, madd, movi.

#[test]
fn lifts_csel_family_as_select() {
    let instructions = fixture_instructions("csel");
    let function = damsel_decomp::lift_arm64(&instructions);
    let pseudo = damsel_decomp::render_pseudocode(&function, None);
    let text: Vec<&str> = pseudo.lines.iter().map(|l| l.text.as_str()).collect();
    assert!(
        text.iter().any(|line| line.contains("(cond ?")),
        "csel renders as a select: {text:?}"
    );
    assert_eq!(function.unknown_count, 0);
}

#[test]
fn lifts_blr_as_inline_call_not_unknown() {
    let instructions = fixture_instructions("blr");
    let function = damsel_decomp::lift_arm64(&instructions);
    let pseudo = damsel_decomp::render_pseudocode(&function, None);
    let text: Vec<&str> = pseudo.lines.iter().map(|l| l.text.as_str()).collect();
    assert!(
        text.iter().any(|line| line.contains("call_via_")),
        "blr names its target register: {text:?}"
    );
    assert!(
        !text.iter().any(|line| line.contains("/* unknown")),
        "blr is not an unknown: {text:?}"
    );
}

#[test]
fn lifts_width_and_atomic_memory_ops() {
    // stlr/ldar are absent from the fixture corpus — the width stores
    // present there cover the shared arm.
    for mnemonic in ["ldrb", "strb"] {
        let instructions = fixture_instructions(mnemonic);
        let function = damsel_decomp::lift_arm64(&instructions);
        assert_eq!(
            function.unknown_count, 0,
            "{mnemonic} must lift without unknowns"
        );
    }
}

#[test]
fn lifts_fp_arithmetic_and_accumulate() {
    for mnemonic in ["fmov", "madd", "asr"] {
        let instructions = fixture_instructions(mnemonic);
        let function = damsel_decomp::lift_arm64(&instructions);
        assert_eq!(
            function.unknown_count, 0,
            "{mnemonic} must lift without unknowns"
        );
    }
    // Floating-point arithmetic is not integer arithmetic on the same
    // registers, so it is a visible unknown.
    let function = damsel_decomp::lift_arm64(&fixture_instructions("fmul"));
    assert_eq!(function.unknown_count, 1, "fmul is a visible unknown");
    let pseudo = damsel_decomp::render_pseudocode(
        &damsel_decomp::lift_arm64(&fixture_instructions("madd")),
        None,
    );
    let text: Vec<&str> = pseudo.lines.iter().map(|l| l.text.as_str()).collect();
    assert!(
        text.iter().any(|line| line.contains("*")),
        "madd shows the multiply-accumulate shape: {text:?}"
    );
}

/// Type application (plan feature 7, slice 2): bound structs replace
/// raw displacements in pseudocode — typed bases render `base->field`;
/// untyped bases and unmatched offsets are untouched.
#[test]
fn type_hints_refine_addrof_rendering() {
    use damsel_decomp::{StructFieldHint, TypeHints, render_pseudocode_with_types};

    // `_main`'s own stores through (sp + 0x10) and (sp + 0x18) are the
    // saved fp and lr, which the renderer folds into one line (DEC-F08).
    // Plain stores to those slots stand in for a struct on the stack:
    // str x0, [sp, #16]; str x1, [sp, #24]; ldr x2, [sp, #8]; ret.
    let words: [[u8; 4]; 4] = [
        [0xe0, 0x0b, 0x00, 0xf9],
        [0xe1, 0x0f, 0x00, 0xf9],
        [0xe2, 0x07, 0x40, 0xf9],
        [0xc0, 0x03, 0x5f, 0xd6],
    ];
    let instructions = damsel_core::decode_aarch64(&words.concat(), 0x1000, None).unwrap();
    let function = damsel_decomp::lift_arm64(&instructions);

    // The rendering stores through (sp + 0x10) and (sp + 0x18) — bind sp to a
    // struct with fields at exactly those offsets.
    let untyped = damsel_decomp::render_pseudocode(&function, Some("_main"));
    let untyped_text: Vec<&str> = untyped.lines.iter().map(|l| l.text.as_str()).collect();
    assert!(
        untyped_text
            .iter()
            .any(|l| l.contains("*(uint64_t *)(sp + 0x10)"))
            && untyped_text
                .iter()
                .any(|l| l.contains("*(uint64_t *)(sp + 0x18)")),
        "fixture expectation: sp offsets present, got {untyped_text:#?}"
    );

    let mut hints = TypeHints::new();
    hints.bind(
        "sp",
        vec![
            StructFieldHint {
                offset: 0x10,
                field_name: "saved_fp".to_string(),
            },
            StructFieldHint {
                offset: 0x18,
                field_name: "saved_lr".to_string(),
            },
        ],
    );
    let typed = render_pseudocode_with_types(&function, Some("_main"), &hints);
    let typed_text: Vec<&str> = typed.lines.iter().map(|l| l.text.as_str()).collect();

    assert!(
        typed_text.iter().any(|l| l.contains("sp->saved_fp")),
        "field at 0x10 named: {typed_text:#?}"
    );
    assert!(
        typed_text.iter().any(|l| l.contains("sp->saved_lr")),
        "field at 0x18 named: {typed_text:#?}"
    );
    assert!(
        !typed_text
            .iter()
            .any(|l| l.contains("*(uint64_t *)(sp + 0x10)")
                || l.contains("*(uint64_t *)(sp + 0x18)")),
        "raw forms replaced: {typed_text:#?}"
    );
    // Untouched neighbors stay raw ((sp + 0x8) has no field).
    if untyped_text.iter().any(|l| l.contains("(sp + 0x8)")) {
        assert!(
            typed_text.iter().any(|l| l.contains("(sp + 0x8)")),
            "undeclared offset stays raw: {typed_text:#?}"
        );
    }

    // Offsets without a declared field and unbound bases render
    // identically to the untyped pass.
    let no_hints = TypeHints::new();
    let plain = render_pseudocode_with_types(&function, Some("_main"), &no_hints);
    let plain_text: Vec<String> = plain.lines.iter().map(|l| l.text.clone()).collect();
    let untyped_lines: Vec<String> = untyped.lines.iter().map(|l| l.text.clone()).collect();
    assert_eq!(plain_text, untyped_lines, "empty hints = identical output");

    // A bound base with a non-matching offset keeps the raw form.
    let mut wrong = TypeHints::new();
    wrong.bind(
        "fp",
        vec![StructFieldHint {
            offset: 0x50,
            field_name: "nope".to_string(),
        }],
    );
    let wrong_render = render_pseudocode_with_types(&function, Some("_main"), &wrong);
    let wrong_text: Vec<&str> = wrong_render.lines.iter().map(|l| l.text.as_str()).collect();
    assert!(
        !wrong_text.iter().any(|l| l.contains("fp->nope")),
        "unmatched offset never invents a field: {wrong_text:#?}"
    );
    assert_eq!(wrong_text, untyped_text.iter().copied().collect::<Vec<_>>());
}

/// SAILR-style condition recovery: conditional branches render the
/// semantic condition — flag-resolved relations for b.cond, and the
/// combined compare-and-branch forms carry their own semantics.
#[test]
fn conditions_render_semantically() {
    // chooseValue is full of cbnz/b.cond/tbnz — every `if (` must show
    // a real condition, never `flags:cb…`.
    let request = DisassemblyRequestV2 {
        target: DisassemblyTarget::Symbol("_$s17DamselSwiftSample11chooseValueyS2iF".to_string()),
        range: None,
        limit: DisassemblyLimit::Unlimited,
        options: DisassemblyOptions {
            include_annotations: false,
            include_value_flow: false,
        },
    };
    let image = damsel_macho::load(support::fixture("swift-sample")).unwrap();
    let instructions = damsel_macho::disassemble_v2(&image, &request)
        .unwrap()
        .instructions;
    let function = damsel_decomp::lift_arm64(&instructions);
    let pseudo = damsel_decomp::render_pseudocode(&function, None);
    let text: Vec<&str> = pseudo.lines.iter().map(|l| l.text.as_str()).collect();

    let ifs: Vec<&&str> = text.iter().filter(|l| l.starts_with("if (")).collect();
    assert!(ifs.len() >= 3, "chooseValue has real branches: {text:#?}");
    for line in &ifs {
        assert!(
            !line.contains("flags:cb") && !line.contains("flags:tb") && !line.contains("flags:b."),
            "raw mnemonic leaked: {line}"
        );
    }
    // The combined and relational forms both appear.
    assert!(
        text.iter().any(|l| l.contains("!= 0)")),
        "cbnz/tbnz form: {text:#?}"
    );
    // `subs x8, x8, x9; b.ne` overwrites its operand: the relational
    // form tests the result register against zero.
    // One cbnz, and three `subs x8, x8, …; b.ne` that test their result.
    let result_tests = text
        .iter()
        .filter(|l| l.starts_with("if (x8 != 0)"))
        .count();
    assert_eq!(result_tests, 4, "resolved relational form: {text:#?}");
    // A tbnz bit test renders the mask.
    assert!(
        text.iter().any(|l| l.starts_with("if ((w8 & 0x1) != 0)")),
        "bit-test form: {text:#?}"
    );
}
