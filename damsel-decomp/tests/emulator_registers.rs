//! The emulator is the oracle for passes over the IR, so it must read and
//! write registers the way the machine does.
//!
//! arm64: a write of `wN` clears the upper half of `xN`, a read of `wN`
//! is the low half of `xN`, `xzr` and `wzr` read as zero and swallow
//! writes. x86_64: a write of `eax` clears the upper half of `rax`; a
//! write of `ax`, `al` or `ah` keeps the rest; `al`, `ah` and `ax` read
//! the bits they name. The result of an operation is cut to the width of
//! the register it is written to.

use std::collections::BTreeMap;

use damsel_decomp::{
    EmulationOutcome, Emulator, IrBinOp, IrBlock, IrExpr, IrFunction, IrStatement, IrTerminator,
    IrValue,
};

fn reg(name: &str) -> IrExpr {
    IrExpr::Value(IrValue::Register(name.to_string()))
}

fn konst(value: u64) -> IrExpr {
    IrExpr::Value(IrValue::Const(value))
}

fn bin(op: IrBinOp, lhs: IrExpr, rhs: IrExpr) -> IrExpr {
    IrExpr::BinOp {
        op,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
    }
}

fn assign(destination: &str, expression: IrExpr) -> IrStatement {
    IrStatement::Assign {
        destination: destination.to_string(),
        expression,
        site: 0,
    }
}

/// Run `statements` from `initial` and give the register file.
fn run(initial: &[(&str, u64)], statements: Vec<IrStatement>) -> BTreeMap<String, u64> {
    let function = IrFunction {
        entry_address: 0x1000,
        instruction_count: statements.len(),
        unknown_count: 0,
        mnemonics: Default::default(),
        architecture: Default::default(),
        blocks: vec![IrBlock {
            id: 1,
            start_address: 0x1000,
            statements,
            terminator: IrTerminator::Return,
            terminator_site: None,
        }],
    };
    let mut emulator = Emulator::new(1000);
    for (name, value) in initial {
        emulator.set_register(name, *value);
    }
    match emulator.run(&function) {
        EmulationOutcome::Returned { registers, .. } => registers,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_w_write_clears_the_upper_half_of_x() {
    let registers = run(
        &[("x0", u64::MAX)],
        vec![assign("w0", konst(5)), assign("x1", reg("x0"))],
    );
    assert_eq!(registers["x1"], 5);
}

#[test]
fn a_w_read_is_the_low_half_of_x() {
    let registers = run(
        &[("x0", 0x1_2345_6789)],
        vec![
            assign("x1", reg("w0")),
            assign("x2", bin(IrBinOp::Add, reg("w0"), konst(1))),
        ],
    );
    assert_eq!(registers["x1"], 0x2345_6789);
    assert_eq!(registers["x2"], 0x2345_678a);
}

#[test]
fn a_w_result_is_cut_to_32_bits() {
    let registers = run(
        &[("w0", 0xffff_ffff)],
        vec![
            assign("w1", bin(IrBinOp::Add, reg("w0"), konst(1))),
            assign("x2", reg("x1")),
        ],
    );
    assert_eq!(registers["w1"], 0);
    assert_eq!(registers["x2"], 0);
}

#[test]
fn a_zero_register_reads_zero_and_ignores_writes() {
    let registers = run(
        &[("x5", 9)],
        vec![
            assign("x1", bin(IrBinOp::Add, reg("xzr"), konst(3))),
            assign("w2", bin(IrBinOp::Or, reg("wzr"), reg("x5"))),
            assign("xzr", konst(7)),
            assign("x3", reg("xzr")),
        ],
    );
    assert_eq!(registers["x1"], 3);
    assert_eq!(registers["w2"], 9);
    assert_eq!(registers["x3"], 0);
    assert!(!registers.contains_key("xzr"));
}

#[test]
fn an_eax_write_clears_the_upper_half_of_rax() {
    let registers = run(
        &[("rax", u64::MAX)],
        vec![assign("eax", konst(1)), assign("rbx", reg("rax"))],
    );
    assert_eq!(registers["rbx"], 1);
}

#[test]
fn a_16_or_8_bit_write_keeps_the_rest() {
    let registers = run(
        &[("rax", 0x1122_3344_5566_7788)],
        vec![
            assign("al", konst(0xaa)),
            assign("rbx", reg("rax")),
            assign("ah", konst(0xbb)),
            assign("rcx", reg("rax")),
            assign("ax", konst(0xcdef)),
            assign("rdx", reg("rax")),
        ],
    );
    assert_eq!(registers["rbx"], 0x1122_3344_5566_77aa);
    assert_eq!(registers["rcx"], 0x1122_3344_5566_bbaa);
    assert_eq!(registers["rdx"], 0x1122_3344_5566_cdef);
}

#[test]
fn sub_registers_read_the_bits_they_name() {
    let registers = run(
        &[("rax", 0x1122_3344_5566_7788)],
        vec![
            assign("rbx", reg("al")),
            assign("rcx", reg("ah")),
            assign("rdx", reg("ax")),
            assign("rsi", reg("eax")),
        ],
    );
    assert_eq!(registers["rbx"], 0x88);
    assert_eq!(registers["rcx"], 0x77);
    assert_eq!(registers["rdx"], 0x7788);
    assert_eq!(registers["rsi"], 0x5566_7788);
}

#[test]
fn an_x86_32_bit_result_is_cut_and_extended() {
    let registers = run(
        &[("rax", 0xffff_ffff_ffff_ffff)],
        vec![
            assign("eax", bin(IrBinOp::Add, reg("eax"), konst(2))),
            assign("rbx", reg("rax")),
        ],
    );
    assert_eq!(registers["rbx"], 1);
}

#[test]
fn r8_views_alias_like_the_legacy_ones() {
    let registers = run(
        &[("r8", u64::MAX)],
        vec![
            assign("r8b", konst(0)),
            assign("r9", reg("r8")),
            assign("r8d", konst(2)),
            assign("r10", reg("r8")),
        ],
    );
    assert_eq!(registers["r9"], 0xffff_ffff_ffff_ff00);
    assert_eq!(registers["r10"], 2);
}

#[test]
fn a_wide_write_after_a_narrow_one_keeps_every_name_in_step() {
    // `esi` was written, so a 32-bit name is held; the 64-bit write after
    // it must not leave `esi` standing for the whole register.
    let registers = run(
        &[
            ("rsi", 0x1111_2222_3333_4444),
            ("rcx", 0x5555_6666_7777_8888),
        ],
        vec![
            assign("esi", bin(IrBinOp::Add, reg("esi"), konst(1))),
            assign("rsi", reg("rcx")),
            assign("sil", konst(0x01)),
            assign("rdx", reg("rsi")),
        ],
    );
    assert_eq!(registers["rdx"], 0x5555_6666_7777_8801);
}
