//! DEC-F28: loads and stores show their access width and signedness,
//! pair loads and stores step by the register width, and the emulator
//! reads and writes exactly that many bytes.
//!
//! Bytes come from `llvm-mc -show-encoding`; the assembly is next to each
//! case. They go through the real decoder, lift and renderer.

use damsel_decomp::{EmulationOutcome, Emulator, IrFunction, lift_arm64, lift_x86_64};

const RET: [u8; 4] = [0xc0, 0x03, 0x5f, 0xd6]; // ret

fn arm64(words: &[[u8; 4]]) -> IrFunction {
    let bytes: Vec<u8> = [words, &[RET]].concat().concat();
    let instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), words.len() + 1, "{instructions:#?}");
    lift_arm64(&instructions)
}

fn body(function: &IrFunction) -> Vec<String> {
    let pseudocode = damsel_decomp::render_pseudocode(function, Some("f"));
    pseudocode
        .lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .filter(|text| text.contains('*'))
        .collect()
}

fn arm64_line(word: [u8; 4]) -> String {
    let lines = body(&arm64(&[word]));
    assert_eq!(lines.len(), 1, "{lines:#?}");
    lines.into_iter().next().unwrap()
}

#[test]
fn load_store_width_and_pair_stride() {
    // ldrb w8, [x0, #4]
    assert_eq!(
        arm64_line([0x08, 0x10, 0x40, 0x39]),
        "w8 = *(uint8_t *)(x0 + 0x4);"
    );
    // ldrsh w8, [x0, #4]
    assert_eq!(
        arm64_line([0x08, 0x08, 0xc0, 0x79]),
        "w8 = *(int16_t *)(x0 + 0x4);"
    );
    // ldrsw x9, [x0]
    assert_eq!(
        arm64_line([0x09, 0x00, 0x80, 0xb9]),
        "x9 = *(int32_t *)(x0);"
    );
    // ldr x1, [x0, #8]
    assert_eq!(
        arm64_line([0x01, 0x04, 0x40, 0xf9]),
        "x1 = *(uint64_t *)(x0 + 0x8);"
    );
    // strb w8, [x0]
    assert_eq!(
        arm64_line([0x08, 0x00, 0x00, 0x39]),
        "*(uint8_t *)(x0) = w8;"
    );
    // stur w8, [x29, #-4]
    assert_eq!(
        arm64_line([0xa8, 0xc3, 0x1f, 0xb8]),
        "*(uint32_t *)(fp - 0x4) = w8;"
    );

    // stp w0, w1, [sp, #8]: the second register is 4 bytes after the first.
    assert_eq!(
        body(&arm64(&[[0xe0, 0x07, 0x01, 0x29]])),
        [
            "*(uint32_t *)(sp + 0x8) = w0;",
            "*(uint32_t *)(sp + 0xc) = w1;"
        ]
    );
    // stp q0, q1, [sp]: 16 bytes apart.
    assert_eq!(
        body(&arm64(&[[0xe0, 0x07, 0x00, 0xad]])),
        [
            "*(uint128_t *)(sp) = q0;",
            "*(uint128_t *)(sp + 0x10) = q1;"
        ]
    );
    // ldp w2, w3, [x0, #8]
    assert_eq!(
        body(&arm64(&[[0x02, 0x0c, 0x41, 0x29]])),
        [
            "w2 = *(uint32_t *)(x0 + 0x8);",
            "w3 = *(uint32_t *)(x0 + 0xc);"
        ]
    );
}

#[test]
fn x86_register_moves_show_the_register_width() {
    let line = |bytes: &[u8]| {
        let bytes: Vec<u8> = [bytes, &[0xc3]].concat();
        let instructions = damsel_core::decode_x86_64(&bytes, 0x1000, None).unwrap();
        let lines = body(&lift_x86_64(&instructions));
        assert_eq!(lines.len(), 1, "{lines:#?}");
        lines.into_iter().next().unwrap()
    };
    // mov eax, dword ptr [rdi + 8]
    assert_eq!(line(&[0x8b, 0x47, 0x08]), "eax = *(uint32_t *)(rdi + 0x8);");
    // mov byte ptr [rdi], al
    assert_eq!(line(&[0x88, 0x07]), "*(uint8_t *)(rdi) = al;");
    // mov word ptr [rdi], 5: the decoded operand has no size, so no type
    // is invented.
    assert_eq!(line(&[0x66, 0xc7, 0x07, 0x05, 0x00]), "*(&rdi[0]) = 0x5;");
}

#[test]
fn emulator_reads_and_writes_the_access_width() {
    // strb w8, [x0]; ldrsb w9, [x0]; ldrb w10, [x0]; ldrsb x11, [x0]
    let function = arm64(&[
        [0x08, 0x00, 0x00, 0x39],
        [0x09, 0x00, 0xc0, 0x39],
        [0x0a, 0x00, 0x40, 0x39],
        [0x0b, 0x00, 0x80, 0x39],
    ]);
    let mut emulator = Emulator::new(100);
    emulator.set_register("x0", 0x2000);
    emulator.set_register("w8", 0x1ff);
    // Bytes next to the target must survive a one-byte store.
    emulator.memory.write_bytes(0x2000, &[0x11; 8]).unwrap();
    let outcome = emulator.run(&function);
    let EmulationOutcome::Returned { registers, .. } = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(
        emulator.memory.read_bytes(0x2000, 2),
        Some(vec![0xff, 0x11]),
        "one byte stored"
    );
    assert_eq!(
        registers.get("w9"),
        Some(&0xffff_ffff),
        "sign-extended to 32 bits"
    );
    assert_eq!(registers.get("w10"), Some(&0xff), "zero-extended");
    assert_eq!(
        registers.get("x11"),
        Some(&0xffff_ffff_ffff_ffff),
        "sign-extended to 64 bits"
    );
}

#[test]
fn x86_emulator_matches_store_and_read_modify_write_widths() {
    // mov [rdi], eax; add [rdi], ecx; mov edx, [rdi]; ret
    let bytes = [0x89, 0x07, 0x01, 0x0f, 0x8b, 0x17, 0xc3];
    let instructions = damsel_core::decode_x86_64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), 4, "{instructions:#?}");
    let function = lift_x86_64(&instructions);
    let mut emulator = Emulator::new(100);
    emulator.set_register("rdi", 0x2000);
    emulator.set_register("eax", 7);
    emulator.set_register("ecx", 1);
    // Only the four bytes the store writes are mapped.
    let outcome = emulator.run(&function);
    let EmulationOutcome::Returned { registers, .. } = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(registers.get("edx"), Some(&8));
    assert_eq!(
        emulator.memory.read_bytes(0x2000, 4),
        Some(vec![8, 0, 0, 0])
    );
    assert_eq!(
        emulator.memory.read_bytes(0x2004, 1),
        None,
        "four bytes stored"
    );
}
