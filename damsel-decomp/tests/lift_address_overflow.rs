//! Lifting code whose last instruction ends at 2^64: the address after it
//! does not exist, so the lift must neither panic nor wrap to address 0.

use damsel_core::{DecodedInstruction, Operand, Reference};
use damsel_decomp::{IrTerminator, lift_arm64, lift_x86_64};

fn instruction(address: u64, size: u8, mnemonic: &str) -> DecodedInstruction {
    DecodedInstruction {
        address,
        size,
        opcode: 0,
        mnemonic: mnemonic.to_string(),
        operands: Vec::new(),
        recovered_values: Vec::new(),
        references: Vec::new(),
        annotations: Vec::new(),
    }
}

#[test]
fn arm64_return_at_the_last_address_lifts() {
    let ret = instruction(0xffff_ffff_ffff_fffc, 4, "ret");
    let function = lift_arm64(&[ret]);
    assert_eq!(function.blocks.len(), 1);
    assert!(matches!(
        function.blocks[0].terminator,
        IrTerminator::Return
    ));
}

#[test]
fn arm64_conditional_branch_at_the_last_address_has_no_wrapped_fallthrough() {
    let mut branch = instruction(0xffff_ffff_ffff_fffc, 4, "b.eq");
    branch.operands.push(Operand::Label(0x1000));
    branch.references.push(Reference::Branch { target: 0x1000 });
    let function = lift_arm64(&[branch]);
    assert_eq!(function.blocks.len(), 1);
    assert!(matches!(
        &function.blocks[0].terminator,
        IrTerminator::Unknown { mnemonic } if mnemonic == "b.eq"
    ));
    for block in &function.blocks {
        assert_ne!(block.start_address, 0);
        assert!(!matches!(
            block.terminator,
            IrTerminator::CondBranch { fallthrough: 0, .. }
        ));
    }
}

#[test]
fn x86_64_return_at_the_last_address_lifts() {
    let ret = instruction(0xffff_ffff_ffff_ffff, 1, "ret");
    let function = lift_x86_64(&[ret]);
    assert_eq!(function.blocks.len(), 1);
    assert!(matches!(
        function.blocks[0].terminator,
        IrTerminator::Return
    ));
}

#[test]
fn x86_64_conditional_branch_at_the_last_address_has_no_wrapped_fallthrough() {
    let mut branch = instruction(0xffff_ffff_ffff_fffa, 6, "je");
    branch.operands.push(Operand::Label(0x1000));
    branch.references.push(Reference::Branch { target: 0x1000 });
    let function = lift_x86_64(&[branch]);
    assert_eq!(function.blocks.len(), 1);
    assert_eq!(function.blocks[0].start_address, 0xffff_ffff_ffff_fffa);
    assert!(matches!(
        &function.blocks[0].terminator,
        IrTerminator::Unknown { mnemonic } if mnemonic == "je"
    ));
}
