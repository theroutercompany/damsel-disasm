//! Real-decoder operand contracts: every test feeds raw instruction bytes
//! through the production decoder and checks the operands, references or
//! classification it emits. No operand is built by hand.

use damsel_core::semantics_x86_64::{Transfer, classify as classify_x86};
use damsel_core::{
    ControlFlowClass, DecodedInstruction, DisassemblyLimit, DisassemblyOptions, Operand, Reference,
    decode_aarch64_v2, decode_x86_64, decode_x86_64_with_limit,
};

fn decode_arm64(bytes: &[u8]) -> Vec<DecodedInstruction> {
    decode_aarch64_v2(
        bytes,
        0x1000,
        DisassemblyLimit::Unlimited,
        DisassemblyOptions::default(),
    )
    .expect("arm64 decode succeeds")
}

fn reg(name: &str) -> Operand {
    Operand::Register(name.to_string())
}

#[test]
fn imm_shift_is_kept() {
    // cmp x0, #1, lsl #12
    let cmp = decode_arm64(&[0x1f, 0x04, 0x40, 0xf1]);
    assert_eq!(cmp[0].mnemonic, "cmp");
    assert_eq!(
        cmp[0].operands,
        vec![reg("x0"), Operand::ImmediateUnsigned(0x1000)],
        "the add/sub-immediate shift must be applied to the compared value"
    );

    // add x0, x1, #1, lsl #12
    let add = decode_arm64(&[0x20, 0x04, 0x40, 0x91]);
    assert_eq!(
        add[0].operands,
        vec![reg("x0"), reg("x1"), Operand::ImmediateUnsigned(0x1000)]
    );

    // movk x8, #0x1234, lsl #16: the 16-bit payload stays as written and
    // the lane shift follows it, the shape the mov-wide value flow reads.
    let movk = decode_arm64(&[0x88, 0x46, 0xa2, 0xf2]);
    assert_eq!(movk[0].mnemonic, "movk");
    assert_eq!(
        movk[0].operands,
        vec![
            reg("x8"),
            Operand::ImmediateUnsigned(0x1234),
            Operand::Other("lsl #16".to_string()),
        ]
    );
}

#[test]
fn condition_code_is_an_operand() {
    // csel x0, x1, x2, eq
    let csel = decode_arm64(&[0x20, 0x00, 0x82, 0x9a]);
    assert_eq!(
        csel[0].operands,
        vec![
            reg("x0"),
            reg("x1"),
            reg("x2"),
            Operand::Condition("eq".to_string()),
        ]
    );

    // cset w0, eq
    let cset = decode_arm64(&[0xe0, 0x17, 0x9f, 0x1a]);
    assert_eq!(
        cset[0].operands,
        vec![reg("w0"), Operand::Condition("eq".to_string())]
    );

    // cinc x0, x1, ne
    let cinc = decode_arm64(&[0x20, 0x04, 0x81, 0x9a]);
    assert_eq!(
        cinc[0].operands,
        vec![reg("x0"), reg("x1"), Operand::Condition("ne".to_string())]
    );

    // ccmp x0, #1, #0, ne
    let ccmp = decode_arm64(&[0x00, 0x18, 0x41, 0xfa]);
    assert_eq!(
        ccmp[0].operands,
        vec![
            reg("x0"),
            Operand::ImmediateUnsigned(1),
            Operand::ImmediateUnsigned(0),
            Operand::Condition("ne".to_string()),
        ]
    );

    // b.eq carries its condition in the mnemonic; no operand is added.
    let branch = decode_arm64(&[0x40, 0x00, 0x00, 0x54]);
    assert_eq!(branch[0].mnemonic, "b.eq");
    assert_eq!(branch[0].operands, vec![Operand::Label(0x1008)]);
}

#[test]
fn decode_skips_invalid_word() {
    let bytes = [
        0x1f, 0x20, 0x03, 0xd5, // nop
        0xff, 0xff, 0xff, 0xff, // not an instruction
        0x1f, 0x20, 0x03, 0xd5, // nop
    ];
    let instructions = decode_arm64(&bytes);
    let addresses: Vec<u64> = instructions.iter().map(|insn| insn.address).collect();
    assert_eq!(
        addresses,
        vec![0x1000, 0x1004, 0x1008],
        "decoding must continue past an undecodable word: {instructions:?}"
    );
    let gap = &instructions[1];
    assert_eq!(gap.mnemonic, ".inst");
    assert_eq!(gap.size, 4);
    assert_eq!(gap.opcode, 0xffff_ffff);
    assert_eq!(gap.operands, vec![Operand::ImmediateUnsigned(0xffff_ffff)]);
    assert_eq!(
        damsel_core::semantics_arm64::classify(&gap.mnemonic),
        ControlFlowClass::Trap,
        "an undecodable word raises an undefined-instruction exception"
    );
    assert_eq!(instructions[2].mnemonic, "nop");
}

#[test]
fn x86_prefixed_control_flow() {
    // ud1 eax, eax
    let ud1 = decode_x86_64(&[0x0f, 0xb9, 0xc0], 0x1000, None).expect("decode ud1");
    assert_eq!(ud1[0].mnemonic, "ud1");
    assert_eq!(
        classify_x86(&ud1[0].mnemonic, Transfer::Direct),
        ControlFlowClass::Trap
    );

    // notrack jmp rax (CET switch dispatch)
    let notrack = decode_x86_64(&[0x3e, 0xff, 0xe0], 0x1000, None).expect("decode notrack jmp");
    assert_eq!(notrack[0].mnemonic, "notrack jmp");
    assert_eq!(
        notrack[0].references,
        vec![Reference::IndirectBranch {
            via: "rax".to_string()
        }]
    );
    assert_eq!(
        classify_x86(&notrack[0].mnemonic, Transfer::Indirect),
        ControlFlowClass::IndirectBranch
    );

    // bnd jmp rax
    let bnd = decode_x86_64(&[0xf2, 0xff, 0xe0], 0x1000, None).expect("decode bnd jmp");
    assert_eq!(
        bnd[0].references,
        vec![Reference::IndirectBranch {
            via: "rax".to_string()
        }]
    );

    // bnd call rel32
    let call = decode_x86_64(&[0xf2, 0xe8, 0, 0, 0, 0], 0x1000, None).expect("decode bnd call");
    assert_eq!(call[0].references, vec![Reference::Call { target: 0x1006 }]);

    // repz ret, bnd ret
    for bytes in [&[0xf3, 0xc3][..], &[0xf2, 0xc3]] {
        let ret = decode_x86_64(bytes, 0x1000, None).expect("decode prefixed ret");
        assert_eq!(
            classify_x86(&ret[0].mnemonic, Transfer::Direct),
            ControlFlowClass::Return,
            "{}",
            ret[0].mnemonic
        );
    }
}

#[test]
fn x86_byte_budget() {
    // Eight one-byte `push rbx` instructions.
    let bytes = [0x53; 8];
    for budget in [3, 8] {
        let instructions = decode_x86_64_with_limit(
            &bytes,
            0,
            DisassemblyLimit::Bytes(budget),
            DisassemblyOptions::default(),
        )
        .expect("x86 decode succeeds");
        assert_eq!(
            instructions.len(),
            budget,
            "a {budget}-byte budget covers {budget} one-byte instructions"
        );
    }
}
