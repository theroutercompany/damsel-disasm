//! arm64 instructions that the lift stated with a meaning they do not
//! have: indexed addressing, `movk`, exclusive stores, writeback, signed
//! and unsigned shift and divide, the conditional-select family and
//! floating-point arithmetic.
//!
//! Bytes come from `llvm-mc -triple=aarch64 -show-encoding`; the assembly
//! is next to each case. They go through the real decoder, lift, renderer
//! and emulator.

use damsel_decomp::{
    EmulationOutcome, Emulator, IrFunction, analyze_stack_frame, lift_arm64, record_trace,
};

const RET: [u8; 4] = [0xc0, 0x03, 0x5f, 0xd6]; // ret

fn arm64(words: &[[u8; 4]]) -> IrFunction {
    let bytes: Vec<u8> = [words, &[RET]].concat().concat();
    let instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), words.len() + 1, "{instructions:#?}");
    lift_arm64(&instructions)
}

/// Pseudocode of one instruction, without the function frame.
fn lines(word: [u8; 4]) -> Vec<String> {
    let pseudocode = damsel_decomp::render_pseudocode(&arm64(&[word]), Some("f"));
    pseudocode
        .lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .filter(|text| !text.starts_with("fn ") && text != "}" && text != "return;")
        .collect()
}

fn run(function: &IrFunction, emulator: &mut Emulator) -> std::collections::BTreeMap<String, u64> {
    match emulator.run(function) {
        EmulationOutcome::Returned { registers, .. } => registers.into_iter().collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn indexed_load_keeps_index() {
    // ldr x9, [x10, x11, lsl #3]
    assert_eq!(
        lines([0x49, 0x79, 0x6b, 0xf8]),
        ["x9 = ((uint64_t *)x10)[x11];"]
    );
    // ldrb w9, [x10, x11]
    assert_eq!(
        lines([0x49, 0x69, 0x6b, 0x38]),
        ["w9 = ((uint8_t *)x10)[x11];"]
    );
    // ldr x9, [x10, w11, sxtw #3]: the IR has no sign-extended index, so
    // the load is marked unknown instead of dropping the index.
    assert_eq!(
        lines([0x49, 0xd9, 0x6b, 0xf8]),
        ["/* unknown: ldr */", "x9 = unknown(ldr);"]
    );
}

#[test]
fn movk_merges_halfword() {
    // movk x9, #0x1234, lsl #16
    assert_eq!(
        lines([0x89, 0x46, 0xa2, 0xf2]),
        ["x9 = ((x9 & 0xffffffff0000ffff) | 0x12340000);"]
    );
    // movk w9, #0x1234
    assert_eq!(
        lines([0x89, 0x46, 0x82, 0x72]),
        ["w9 = ((w9 & 0xffff0000) | 0x1234);"]
    );
    let function = arm64(&[[0x89, 0x46, 0xa2, 0xf2]]);
    let mut emulator = Emulator::new(100);
    emulator.set_register("x9", u64::MAX);
    assert_eq!(
        run(&function, &mut emulator).get("x9"),
        Some(&0xffff_ffff_1234_ffff)
    );
}

#[test]
fn exclusive_store_writes_the_value_register() {
    // stxr w9, x8, [x10]: x8 is stored, w9 receives the status.
    assert_eq!(
        lines([0x48, 0x7d, 0x09, 0xc8]),
        ["*(uint64_t *)(x10) = x8;", "w9 = unknown(stxr status);"]
    );
    // stlxrb w9, w8, [x10]
    assert_eq!(
        lines([0x48, 0xfd, 0x09, 0x08]),
        ["*(uint8_t *)(x10) = w8;", "w9 = unknown(stlxrb status);"]
    );
}

#[test]
fn writeback_updates_the_base_register() {
    // ldr w9, [x10], #4
    assert_eq!(
        lines([0x49, 0x45, 0x40, 0xb8]),
        ["w9 = *(uint32_t *)(x10);", "x10 = (x10 + 0x4);"]
    );
    // ldr x9, [x10, #8]!
    assert_eq!(
        lines([0x49, 0x8d, 0x40, 0xf8]),
        ["x10 = (x10 + 0x8);", "x9 = *(uint64_t *)(x10);"]
    );
    // strb w9, [x10], #-1
    assert_eq!(
        lines([0x49, 0xf5, 0x1f, 0x38]),
        ["*(uint8_t *)(x10) = w9;", "x10 = (x10 - 0x1);"]
    );
    // stp x29, x30, [sp, #-16]!
    assert_eq!(
        lines([0xfd, 0x7b, 0xbf, 0xa9]),
        [
            "sp = (sp - 0x10);",
            "*(uint64_t *)(sp) = fp;",
            "*(uint64_t *)(sp + 0x8) = lr;"
        ]
    );
    // ldp x29, x30, [sp], #16
    assert_eq!(
        lines([0xfd, 0x7b, 0xc1, 0xa8]),
        [
            "fp = *(uint64_t *)(sp);",
            "lr = *(uint64_t *)(sp + 0x8);",
            "sp = (sp + 0x10);"
        ]
    );
}

#[test]
fn emulator_follows_writeback() {
    // stp x29, x30, [sp, #-16]!; ldp x29, x30, [sp], #16
    let function = arm64(&[[0xfd, 0x7b, 0xbf, 0xa9], [0xfd, 0x7b, 0xc1, 0xa8]]);
    let mut emulator = Emulator::new(100);
    emulator.set_register("sp", 0x3000);
    emulator.set_register("fp", 1);
    emulator.set_register("lr", 2);
    let registers = run(&function, &mut emulator);
    assert_eq!(registers.get("sp"), Some(&0x3000));
    assert_eq!(registers.get("fp"), Some(&1));
    assert_eq!(registers.get("lr"), Some(&2));
    assert_eq!(
        emulator.memory.read_bytes(0x2ff0, 16),
        Some([1u64.to_le_bytes(), 2u64.to_le_bytes()].concat())
    );

    // A pre-indexed push and a post-indexed pop are the frame.
    let frame = analyze_stack_frame(&function);
    assert_eq!(frame.frame_size, Some(16));
    assert_eq!(frame.epilogue_restore, Some(16));

    // stp x29, x30, [sp, #-16]!; sub sp, sp, #0x20; add sp, sp, #0x20;
    // ldp x29, x30, [sp], #16: the two steps add up.
    let function = arm64(&[
        [0xfd, 0x7b, 0xbf, 0xa9],
        [0xff, 0x83, 0x00, 0xd1],
        [0xff, 0x83, 0x00, 0x91],
        [0xfd, 0x7b, 0xc1, 0xa8],
    ]);
    let frame = analyze_stack_frame(&function);
    assert_eq!(frame.frame_size, Some(0x30));
    assert_eq!(frame.epilogue_restore, Some(0x30));

    // sub sp, sp, #16; add sp, sp, #16, twice: the same 16 bytes are
    // taken and released, so the frame is 16.
    let (lower, raise) = ([0xff, 0x43, 0x00, 0xd1], [0xff, 0x43, 0x00, 0x91]);
    let frame = analyze_stack_frame(&arm64(&[lower, raise, lower, raise]));
    assert_eq!(frame.frame_size, Some(16));
    assert_eq!(frame.epilogue_restore, Some(16));
}

#[test]
fn shift_and_divide_signedness_distinct() {
    // asr x9, x10, #3 / lsr x9, x10, #3
    assert_eq!(lines([0x49, 0xfd, 0x43, 0x93]), ["x9 = (x10 >> 0x3);"]);
    assert_eq!(
        lines([0x49, 0xfd, 0x43, 0xd3]),
        ["x9 = ((uint64_t)x10 >> 0x3);"]
    );
    // asr w9, w10, w11 / lsr w9, w10, #3
    assert_eq!(lines([0x49, 0x29, 0xcb, 0x1a]), ["w9 = (w10 >> w11);"]);
    assert_eq!(
        lines([0x49, 0x7d, 0x03, 0x53]),
        ["w9 = ((uint32_t)w10 >> 0x3);"]
    );
    // sdiv x9, x10, x11 / udiv x9, x10, x11 / udiv w9, w10, w11
    assert_eq!(lines([0x49, 0x0d, 0xcb, 0x9a]), ["x9 = (x10 / x11);"]);
    assert_eq!(
        lines([0x49, 0x09, 0xcb, 0x9a]),
        ["x9 = ((uint64_t)x10 / (uint64_t)x11);"]
    );
    assert_eq!(
        lines([0x49, 0x09, 0xcb, 0x1a]),
        ["w9 = ((uint32_t)w10 / (uint32_t)w11);"]
    );
}

#[test]
fn emulator_shifts_and_divides_at_the_register_width() {
    // asr w9, w10, w11
    let mut emulator = Emulator::new(100);
    emulator.set_register("w10", 0x8000_0000);
    emulator.set_register("w11", 3);
    let registers = run(&arm64(&[[0x49, 0x29, 0xcb, 0x1a]]), &mut emulator);
    assert_eq!(registers.get("w9"), Some(&0xf000_0000));

    // sdiv x9, x10, x11: -16 / 3 = -5
    let mut emulator = Emulator::new(100);
    emulator.set_register("x10", (-16i64) as u64);
    emulator.set_register("x11", 3);
    let registers = run(&arm64(&[[0x49, 0x0d, 0xcb, 0x9a]]), &mut emulator);
    assert_eq!(registers.get("x9"), Some(&((-5i64) as u64)));

    // sdiv w9, w10, w11: -16 / 3 = -5 in 32 bits
    let mut emulator = Emulator::new(100);
    emulator.set_register("w10", 0xffff_fff0);
    emulator.set_register("w11", 3);
    let registers = run(&arm64(&[[0x49, 0x0d, 0xcb, 0x1a]]), &mut emulator);
    assert_eq!(registers.get("w9"), Some(&0xffff_fffb));

    // udiv w9, w10, w11
    let mut emulator = Emulator::new(100);
    emulator.set_register("w10", 0x8000_0000);
    emulator.set_register("w11", 3);
    let registers = run(&arm64(&[[0x49, 0x09, 0xcb, 0x1a]]), &mut emulator);
    assert_eq!(registers.get("w9"), Some(&0x2aaa_aaaa));

    // sdiv x9, x10, x11 by zero gives zero on arm64.
    let mut emulator = Emulator::new(100);
    emulator.set_register("x10", 7);
    emulator.set_register("x11", 0);
    let registers = run(&arm64(&[[0x49, 0x0d, 0xcb, 0x9a]]), &mut emulator);
    assert_eq!(registers.get("x9"), Some(&0));
}

#[test]
fn conditional_select_family_exact() {
    // csinc x9, x10, x11, eq
    assert_eq!(
        lines([0x49, 0x05, 0x8b, 0x9a]),
        ["x9 = (cond ? x10 : (x11 + 0x1));"]
    );
    // csinv w9, w10, w11, eq
    assert_eq!(
        lines([0x49, 0x01, 0x8b, 0x5a]),
        ["w9 = (cond ? w10 : (w11 ^ 0xffffffff));"]
    );
    // csneg x9, x10, x11, eq
    assert_eq!(
        lines([0x49, 0x05, 0x8b, 0xda]),
        ["x9 = (cond ? x10 : (0x0 - x11));"]
    );
    // cinc x9, x10, eq
    assert_eq!(
        lines([0x49, 0x15, 0x8a, 0x9a]),
        ["x9 = (cond ? (x10 + 0x1) : x10);"]
    );
    // cinv w9, w10, eq
    assert_eq!(
        lines([0x49, 0x11, 0x8a, 0x5a]),
        ["w9 = (cond ? (w10 ^ 0xffffffff) : w10);"]
    );
    // cneg x9, x10, eq
    assert_eq!(
        lines([0x49, 0x15, 0x8a, 0xda]),
        ["x9 = (cond ? (0x0 - x10) : x10);"]
    );
}

#[test]
fn fp_arithmetic_is_unknown_op() {
    for (word, mnemonic, destination) in [
        ([0x20, 0x28, 0x62, 0x1e], "fadd", "d0"), // fadd d0, d1, d2
        ([0x20, 0x38, 0x62, 0x1e], "fsub", "d0"), // fsub d0, d1, d2
        ([0x20, 0x08, 0x22, 0x1e], "fmul", "s0"), // fmul s0, s1, s2
        ([0x20, 0x18, 0x62, 0x1e], "fdiv", "d0"), // fdiv d0, d1, d2
    ] {
        assert_eq!(
            lines(word),
            [
                format!("/* unknown: {mnemonic} */"),
                format!("{destination} = unknown({mnemonic});")
            ]
        );
    }
}

#[test]
fn trace_follows_an_indexed_store() {
    // str x9, [x10, x11, lsl #3]; mov x0, #1
    let function = arm64(&[[0x49, 0x79, 0x2b, 0xf8], [0x20, 0x00, 0x80, 0xd2]]);
    let registers = [("x9", 0x55u64), ("x10", 0x4000), ("x11", 2)]
        .into_iter()
        .map(|(name, value)| (name.to_string(), value))
        .collect();
    let (trace, outcome) = record_trace(&function, &registers, 100);
    assert!(
        matches!(outcome, EmulationOutcome::Returned { .. }),
        "{outcome:?}"
    );
    assert_eq!(trace.steps.len(), 2, "{trace:#?}");
    assert_eq!(
        trace.steps[0].memory_writes.get(&0x4010),
        Some(&0x55u64.to_le_bytes().to_vec())
    );
}

#[test]
fn writeback_with_the_base_as_the_stored_register_is_unknown() {
    // str w0, [x0, #4]! (.inst 0xb8004c00): the result is not defined.
    assert_eq!(
        lines([0x00, 0x4c, 0x00, 0xb8]),
        ["/* unknown: str */", "x0 = unknown(str);", "return x0;"]
    );
}
