use super::{
    IrBinOp, IrBlock, IrCallTarget, IrCondition, IrExpr, IrFunction, IrStatement, IrTerminator,
    IrValue, MemAccess, memory_expr_from, operand_expr, register_of,
};
use damsel_core::{DecodedInstruction, Operand};

/// Lift decoded arm64 instructions into D1 IR. Pure function of the
/// instruction stream (no image context): address resolution beyond
/// direct targets is deliberately out of scope for v1.
pub fn lift_arm64(instructions: &[DecodedInstruction]) -> IrFunction {
    let mut blocks: Vec<IrBlock> = Vec::new();
    let mut current = IrBlock {
        id: 0,
        start_address: instructions.first().map(|i| i.address).unwrap_or(0),
        statements: Vec::new(),
        terminator: IrTerminator::WindowEnd,
    };
    let mut unknown_count = 0usize;

    let statement_for = |instruction: &DecodedInstruction,
                         statements: &mut Vec<IrStatement>,
                         unknowns: &mut usize| {
        let lower = instruction.mnemonic.to_ascii_lowercase();
        let site = instruction.address;
        // Data movement / arithmetic floor set.
        let binary_op = match lower.as_str() {
            "add" | "adds" => Some(IrBinOp::Add),
            "sub" | "subs" => Some(IrBinOp::Sub),
            "and" | "ands" => Some(IrBinOp::And),
            "orr" => Some(IrBinOp::Or),
            "eor" => Some(IrBinOp::Xor),
            "lsl" => Some(IrBinOp::Shl),
            "lsr" => Some(IrBinOp::Shr),
            "asr" => Some(IrBinOp::Asr),
            "sdiv" | "udiv" | "fdiv" => Some(IrBinOp::Div),
            "fmul" | "fnmul" | "mul" => Some(IrBinOp::Mul),
            "fadd" | "fadds" => Some(IrBinOp::Add),
            "fsub" | "fsubs" => Some(IrBinOp::Sub),
            _ => None,
        };
        // Flag-setting compares (arm64: cmp/cmn/tst) mirror the x86
        // cmp/test model — the shared substrate for condition resolution.
        let flag_op = match lower.as_str() {
            "cmp" | "subs" => Some(IrBinOp::Sub),
            "cmn" | "adds" => Some(IrBinOp::Add),
            "tst" | "ands" => Some(IrBinOp::And),
            _ => None,
        };
        let destination = instruction
            .operands
            .first()
            .and_then(register_of)
            .map(|d| d.clone());
        // Memory-destination arithmetic: add [rax], 5 → Load temp;
        // Store temp + 5 back. v1: load to a synthetic temp, apply op,
        // store back — the D2 renaming gives it a proper name.
        if let Some(op) = binary_op {
            let first_is_mem = matches!(instruction.operands.first(), Some(Operand::Memory { .. }));
            if first_is_mem {
                if let Some(address) = instruction.operands.first().and_then(memory_expr_from) {
                    let temp = "_mem";
                    let value = operand_expr(instruction.operands.get(1));
                    statements.push(IrStatement::Load {
                        destination: temp.to_string(),
                        address: address.clone(),
                        access: MemAccess::UNKNOWN,
                    });
                    statements.push(IrStatement::Store {
                        address,
                        value: IrExpr::BinOp {
                            op,
                            lhs: Box::new(IrExpr::Value(IrValue::Register(temp.to_string()))),
                            rhs: Box::new(value),
                        },
                        access: MemAccess::UNKNOWN,
                    });
                    return;
                }
            }
        }
        if let Some(op) = flag_op {
            // Register-destination variants (subs/adds/ands) compare
            // operands [1],[2]; compare-only forms (cmp/cmn/tst) use
            // [0],[1].
            let has_destination = destination.is_some() && binary_op.is_some();
            let (flag_lhs, flag_rhs) = if has_destination { (1, 2) } else { (0, 1) };
            statements.push(IrStatement::Assign {
                destination: "flags".to_string(),
                expression: IrExpr::BinOp {
                    op,
                    lhs: Box::new(operand_expr(instruction.operands.get(flag_lhs))),
                    rhs: Box::new(operand_expr(instruction.operands.get(flag_rhs))),
                },
            });
            if has_destination {
                let dst = destination.clone().unwrap();
                statements.push(IrStatement::Assign {
                    destination: dst,
                    expression: IrExpr::BinOp {
                        op,
                        lhs: Box::new(operand_expr(instruction.operands.get(1))),
                        rhs: Box::new(operand_expr(instruction.operands.get(2))),
                    },
                });
            }
            return;
        }
        if let (Some(op), Some(dst)) = (binary_op, destination.clone()) {
            statements.push(IrStatement::Assign {
                destination: dst,
                expression: IrExpr::BinOp {
                    op,
                    lhs: Box::new(operand_expr(instruction.operands.get(1))),
                    rhs: Box::new(operand_expr(instruction.operands.get(2))),
                },
            });
            return;
        }
        match lower.as_str() {
            "mov" | "movz" | "movk" => {
                if let Some(dst) = destination.clone() {
                    statements.push(IrStatement::Assign {
                        destination: dst,
                        expression: operand_expr(instruction.operands.get(1)),
                    });
                }
            }
            "stp" | "stp.nu" => {
                // Pair store: reg1 at [base+d], reg2 at [base+d+width].
                // The pre-index writeback's sp adjustment is tracked by
                // the stack-frame analyzer via the explicit sub/add sp.
                if let Some(IrExpr::AddrOf { base, displacement }) = memory_expr(instruction) {
                    for (index, operand) in instruction.operands.iter().take(2).enumerate() {
                        if let Some(register) = register_of(operand) {
                            let access = register_access(&register);
                            statements.push(IrStatement::Store {
                                address: IrExpr::AddrOf {
                                    base: base.clone(),
                                    displacement: displacement + pair_stride(access) * index as i64,
                                },
                                value: IrExpr::Value(IrValue::Register(register)),
                                access,
                            });
                        }
                    }
                } else {
                    *unknowns += 1;
                    statements.push(IrStatement::Unknown {
                        mnemonic: lower,
                        site,
                    });
                }
            }
            "ldp" | "ldp.nu" => {
                // Pair load: mirrors stp.
                if let Some(IrExpr::AddrOf { base, displacement }) = memory_expr(instruction) {
                    for (index, operand) in instruction.operands.iter().take(2).enumerate() {
                        if let Some(register) = register_of(operand) {
                            let access = register_access(&register);
                            statements.push(IrStatement::Load {
                                destination: register,
                                address: IrExpr::AddrOf {
                                    base: base.clone(),
                                    displacement: displacement + pair_stride(access) * index as i64,
                                },
                                access,
                            });
                        }
                    }
                } else {
                    *unknowns += 1;
                    statements.push(IrStatement::Unknown {
                        mnemonic: lower,
                        site,
                    });
                }
            }
            "cset" | "cinc" => {
                // Conditional set: dest = (flags condition) ? 1 : 0.
                // v1 renders the condition from the mnemonic suffix —
                // resolved precisely in the D4 pass.
                if let Some(dst) = destination.clone() {
                    statements.push(IrStatement::Assign {
                        destination: dst,
                        expression: IrExpr::Value(IrValue::Unknown(format!(
                            "cond:{}",
                            lower.trim_start_matches("cset").trim_start_matches("cinc")
                        ))),
                    });
                } else {
                    *unknowns += 1;
                    statements.push(IrStatement::Unknown {
                        mnemonic: lower,
                        site,
                    });
                }
            }
            "adrp" | "adr" => {
                // Page/label materialization: the decoder already
                // resolved the absolute target into a Page/Data
                // reference — lift as a constant assignment.
                let target = instruction.references.iter().find_map(|r| match r {
                    damsel_core::Reference::Page { target }
                    | damsel_core::Reference::Data { target } => Some(*target),
                    _ => None,
                });
                if let (Some(dst), Some(target)) = (destination.clone(), target) {
                    statements.push(IrStatement::Assign {
                        destination: dst,
                        expression: IrExpr::Value(IrValue::Const(target)),
                    });
                } else {
                    *unknowns += 1;
                    statements.push(IrStatement::Unknown {
                        mnemonic: lower,
                        site,
                    });
                }
            }
            "ldr" | "ldur" | "ldrb" | "ldurb" | "ldrsb" | "ldursb" | "ldrh" | "ldurh" | "ldrsh"
            | "ldursh" | "ldrsw" | "ldursw" | "ldurw" | "ldar" | "ldarb" | "ldarh" | "ldxr"
            | "ldxrb" | "ldxrh" => {
                // Byte/half/word loads share the Load model and carry
                // their width and signedness. The acquire/exclusive
                // flavors differ in ordering only.
                if let Some(dst) = destination.clone() {
                    if let Some(address) = memory_expr(instruction) {
                        let access = mnemonic_access(&lower, &dst);
                        statements.push(IrStatement::Load {
                            destination: dst,
                            address,
                            access,
                        });
                    } else {
                        *unknowns += 1;
                        statements.push(IrStatement::Unknown {
                            mnemonic: lower,
                            site,
                        });
                    }
                }
            }
            "str" | "stur" | "strb" | "sturb" | "strh" | "sturh" | "stlr" | "stlrb" | "stlrh"
            | "stxr" | "stxrb" | "stxrh" => {
                if let Some(address) = memory_expr(instruction) {
                    let value = operand_expr(instruction.operands.first());
                    let access = instruction
                        .operands
                        .first()
                        .and_then(register_of)
                        .map_or(MemAccess::UNKNOWN, |register| {
                            mnemonic_access(&lower, &register)
                        });
                    statements.push(IrStatement::Store {
                        address,
                        value,
                        access,
                    });
                } else {
                    *unknowns += 1;
                    statements.push(IrStatement::Unknown {
                        mnemonic: lower,
                        site,
                    });
                }
            }
            "csel" | "csinc" | "csinv" | "csneg" => {
                // Conditional select: dst = cond ? a : b. The condition
                // code is not decoded v1 — rendered as `cond` with the
                // line's provenance pointing at the instruction; D4 flag
                // resolution replaces it with the real expression.
                if let Some(dst) = destination.clone() {
                    statements.push(IrStatement::Assign {
                        destination: dst,
                        expression: IrExpr::Select {
                            condition: "cond".to_string(),
                            taken: Box::new(operand_expr(instruction.operands.get(1))),
                            not_taken: Box::new(operand_expr(instruction.operands.get(2))),
                        },
                    });
                } else {
                    *unknowns += 1;
                    statements.push(IrStatement::Unknown {
                        mnemonic: lower,
                        site,
                    });
                }
            }
            "fmov" => {
                // FP register move: dst = src (immediates surface as
                // constants; the FP-vs-integer distinction is type work).
                if let Some(dst) = destination.clone() {
                    statements.push(IrStatement::Assign {
                        destination: dst,
                        expression: operand_expr(instruction.operands.get(1)),
                    });
                }
            }
            "madd" | "msub" => {
                // Multiply-accumulate: dst = a ± b*c (operands 3..5 for
                // the 4-register forms: madd Xd, Xn, Xm, Xa).
                if let Some(dst) = destination.clone() {
                    let (op, accumul) = if lower == "madd" {
                        (IrBinOp::Add, 3)
                    } else {
                        (IrBinOp::Sub, 3)
                    };
                    statements.push(IrStatement::Assign {
                        destination: dst,
                        expression: IrExpr::BinOp {
                            op,
                            lhs: Box::new(operand_expr(instruction.operands.get(accumul))),
                            rhs: Box::new(IrExpr::BinOp {
                                op: IrBinOp::Mul,
                                lhs: Box::new(operand_expr(instruction.operands.get(1))),
                                rhs: Box::new(operand_expr(instruction.operands.get(2))),
                            }),
                        },
                    });
                }
            }
            "movi" => {
                // Vector move-immediate: constant when the decoder gave us
                // one; vector lane specs stay unknown rather than fake.
                let immediate = instruction
                    .operands
                    .get(1)
                    .and_then(|operand| match operand {
                        damsel_core::Operand::ImmediateSigned(value) => {
                            Some(IrExpr::Value(IrValue::Const(*value as u64)))
                        }
                        damsel_core::Operand::ImmediateUnsigned(value) => {
                            Some(IrExpr::Value(IrValue::Const(*value)))
                        }
                        damsel_core::Operand::FloatingImmediate(value) => {
                            Some(IrExpr::Value(IrValue::Const(u64::from(*value))))
                        }
                        _ => None,
                    });
                if let (Some(dst), Some(value)) = (destination.clone(), immediate) {
                    statements.push(IrStatement::Assign {
                        destination: dst,
                        expression: value,
                    });
                } else {
                    *unknowns += 1;
                    statements.push(IrStatement::Unknown {
                        mnemonic: lower,
                        site,
                    });
                }
            }
            "pacibsp" | "paciasp" | "autibsp" | "autiasp" | "bti" | "nop" => {
                // Pointer-authentication sign/verify and branch targets:
                // LR transform only, no dataflow effect on the modeled
                // function body — the standard decompiler treatment (and
                // the arm64e entry marker). The marker keeps the site.
                statements.push(super::elided_marker(&lower, site));
            }
            "blr" | "blraa" | "blraaz" | "blrab" | "blrabz" => {
                // Indirect call through a register (arm64e-authenticated
                // included): modeled as an inline call like `bl`, with the
                // target register named — PAC signatures surface through
                // the engine's reference annotations (feature 5).
                if let Some(via) = instruction.operands.first().and_then(register_of) {
                    statements.push(IrStatement::Call {
                        target: IrCallTarget::Register(via),
                        site,
                    });
                } else {
                    *unknowns += 1;
                    statements.push(IrStatement::Unknown {
                        mnemonic: lower,
                        site,
                    });
                }
            }
            "bl" => {
                let call_target = instruction.references.iter().find_map(|r| match r {
                    damsel_core::Reference::Call { target } => Some(*target),
                    _ => None,
                });
                // ObjC stub calls: the engine resolves stub targets to
                // names like _objc_msgSend$SELECTOR in TargetSymbol
                // annotations on the calling instruction. Also check the
                // Stub/Import references for the same.
                let objc_name = instruction.annotations.iter().find_map(|a| match a {
                    damsel_core::Annotation::TargetSymbol { address, name }
                        if name.contains("objc_msgSend")
                            && call_target.is_some_and(|t| t == *address) =>
                    {
                        Some(name.clone())
                    }
                    _ => None,
                });
                let import_name = objc_name.or_else(|| {
                    instruction.references.iter().find_map(|r| match r {
                        damsel_core::Reference::Stub {
                            name: Some(name), ..
                        } if name.contains("objc_msgSend") => Some(name.clone()),
                        damsel_core::Reference::Import { name, .. }
                            if name.contains("objc_msgSend") =>
                        {
                            Some(name.clone())
                        }
                        _ => None,
                    })
                });
                if let Some(name) = import_name {
                    statements.push(IrStatement::Call {
                        target: IrCallTarget::Unknown(format!("objc:{name}")),
                        site,
                    });
                } else if let Some(target) = call_target {
                    statements.push(IrStatement::Call {
                        target: super::direct_call_target(instruction, target),
                        site,
                    });
                } else {
                    *unknowns += 1;
                    statements.push(IrStatement::Unknown {
                        mnemonic: lower,
                        site,
                    });
                }
            }
            _ if damsel_core::semantics_arm64::is_cfg_boundary(&lower) => {
                // Handled as terminators below; no statement.
            }
            _ => {
                *unknowns += 1;
                statements.push(IrStatement::Unknown {
                    mnemonic: lower,
                    site,
                });
            }
        }
    };

    for instruction in instructions {
        let lower = instruction.mnemonic.to_ascii_lowercase();
        // Indirect calls (blr family) flow like direct calls: a Call
        // statement in the block, not a terminator — the callee returns.
        let is_boundary = damsel_core::semantics_arm64::is_cfg_boundary(&lower)
            && !matches!(
                lower.as_str(),
                "blr" | "blraa" | "blraaz" | "blrab" | "blrabz"
            );
        if !is_boundary {
            let first_statement = current.statements.len();
            statement_for(instruction, &mut current.statements, &mut unknown_count);
            mark_unmodelled_effects(
                instruction,
                &lower,
                &mut current.statements,
                first_statement,
            );
            continue;
        }
        // Boundary instruction: close the block with a terminator.
        let next = instruction.address + instruction.size as u64;
        let terminator =
            if damsel_core::semantics_arm64::is_return(&lower) {
                IrTerminator::Return
            } else if damsel_core::semantics_arm64::is_trap(&lower) {
                IrTerminator::Trap
            } else if let Some(target) = branch_target(instruction) {
                let target = *target;
                if damsel_core::semantics_arm64::is_conditional_branch(&lower) {
                    let condition =
                        match lower.as_str() {
                            "cbz" | "cbnz" => instruction.operands.first().map(|operand| {
                                IrCondition::CompareBranch {
                                    register: register_name_of(operand),
                                    nonzero: lower == "cbnz",
                                    bit: None,
                                }
                            }),
                            "tbz" | "tbnz" => {
                                let bit =
                                    instruction
                                        .operands
                                        .get(1)
                                        .and_then(|operand| match operand {
                                            damsel_core::Operand::ImmediateSigned(value) => {
                                                u32::try_from(*value).ok()
                                            }
                                            damsel_core::Operand::ImmediateUnsigned(value) => {
                                                u32::try_from(*value).ok()
                                            }
                                            _ => None,
                                        });
                                instruction.operands.first().map(|operand| {
                                    IrCondition::CompareBranch {
                                        register: register_name_of(operand),
                                        nonzero: lower == "tbnz",
                                        bit,
                                    }
                                })
                            }
                            _ => None,
                        }
                        .unwrap_or(IrCondition::Raw(lower));
                    IrTerminator::CondBranch {
                        condition,
                        taken: target,
                        fallthrough: next,
                    }
                } else {
                    IrTerminator::Branch(target)
                }
            } else {
                IrTerminator::Unknown {
                    mnemonic: lower.clone(),
                }
            };
        current.terminator = terminator;
        blocks.push(std::mem::replace(
            &mut current,
            IrBlock {
                id: blocks.len() + 1,
                start_address: next,
                statements: Vec::new(),
                terminator: IrTerminator::WindowEnd,
            },
        ));
        unknown_count += usize::from(matches!(
            blocks.last().unwrap().terminator,
            IrTerminator::Unknown { .. }
        ));
    }
    // Final open block (e.g. window ended after a return's fallthrough
    // padding or the last instruction was not a boundary).
    if !current.statements.is_empty() || (blocks.is_empty() && !instructions.is_empty()) {
        blocks.push(current);
    }

    IrFunction {
        entry_address: instructions.first().map(|i| i.address).unwrap_or(0),
        blocks,
        instruction_count: instructions.len(),
        unknown_count,
    }
}

/// What an instruction overwrote without a lifted model is unknown in what
/// follows: the registers of an instruction lifted as `Unknown` (DECOMP-D27),
/// and the flags of an NZCV writer that did not assign `flags` (DECOMP-D24),
/// so a later conditional never reads a stale compare. `first_statement`
/// indexes the instruction's first statement.
fn mark_unmodelled_effects(
    instruction: &DecodedInstruction,
    lower: &str,
    statements: &mut Vec<IrStatement>,
    first_statement: usize,
) {
    let unknown = || IrExpr::Value(IrValue::Unknown(lower.to_string()));
    let lifted = &statements[first_statement..];
    let unlifted = lifted
        .iter()
        .any(|statement| matches!(statement, IrStatement::Unknown { .. }));
    let assigns_flags = lifted.iter().any(|statement| {
        matches!(statement, IrStatement::Assign { destination, .. } if destination == "flags")
    });
    if unlifted {
        for register in unlifted_written_registers(instruction, lower) {
            statements.push(IrStatement::Assign {
                destination: register,
                expression: unknown(),
            });
        }
    }
    if !assigns_flags && instruction_updates_condition_flags(lower) {
        statements.push(IrStatement::Assign {
            destination: "flags".to_string(),
            expression: unknown(),
        });
    }
}

/// Registers that an instruction without a lifted model may write: the
/// engine's destination model, every register of a structure load, and
/// writeback bases. When operand 0 of a writing instruction is no register, the written
/// operand is not known, so every register operand counts. Compare-only flag
/// writers write no register; system and zero registers are no variables.
fn unlifted_written_registers(instruction: &DecodedInstruction, lower: &str) -> Vec<String> {
    let compare_only = matches!(
        lower,
        "fcmp"
            | "fcmpe"
            | "fccmp"
            | "fccmpe"
            | "rmif"
            | "setf8"
            | "setf16"
            | "ptest"
            | "ctermeq"
            | "ctermne"
    );
    let structure_load = matches!(
        lower,
        "ld1" | "ld2" | "ld3" | "ld4" | "ld1r" | "ld2r" | "ld3r" | "ld4r"
    );
    let mut written = Vec::new();
    if structure_load {
        // The decoder lists each vector register of `{ v0, v1, .. }` as its
        // own operand before the address; every one is loaded.
        written.extend(
            instruction
                .operands
                .iter()
                .take_while(|operand| !matches!(operand, Operand::Memory { .. }))
                .filter_map(register_of),
        );
    } else if !compare_only && damsel_core::semantics_arm64::instruction_writes_destination(lower) {
        written = damsel_core::semantics_arm64::written_destination_registers(instruction, lower);
        if !matches!(
            instruction.operands.first(),
            Some(
                Operand::Register(_)
                    | Operand::QualifiedRegister { .. }
                    | Operand::SystemRegister(_)
            )
        ) {
            written.extend(instruction.operands.iter().filter_map(register_of));
        }
    }
    written.extend(
        instruction
            .operands
            .iter()
            .filter_map(|operand| match operand {
                Operand::Memory {
                    base,
                    writeback: Some(_),
                    ..
                } => Some(base.clone()),
                _ => None,
            }),
    );
    written.retain(|register| {
        !matches!(register.as_str(), "xzr" | "wzr")
            && !instruction
                .operands
                .iter()
                .any(|operand| matches!(operand, Operand::SystemRegister(name) if name == register))
    });
    written.dedup();
    written
}

// The NZCV-writer predicate below is a verbatim copy, doc comments included,
// of the one in damsel-macho/src/disasm.rs (B01b; checked against the
// `Defs = [NZCV]` instructions of LLVM 19.1 AArch64 TableGen), so "does not
// model" refers to the disassembler's value flow. The two copies must stay
// equal until both call one predicate in damsel-core (CORE-I01).
// tests/arm64_flag_writers.rs compares their behaviour on a sample.

/// NZCV writers that `synthesize_condition_flags` does not model, so the
/// flags are unknown after them. Source: the `Defs = [NZCV]` instructions
/// of LLVM's AArch64 TableGen files (LLVM 19.1), plus `msr nzcv` and
/// `svc`/`hvc`/`smc`, whose exception return restores NZCV from SPSR
/// (Darwin syscalls report errors in C). Every `msr`/`mrs` counts: the
/// decoder does not render the system register reliably, and `mrs` of
/// RNDR/RNDRRS writes NZCV.
const UNMODELLED_NZCV_WRITERS: &[&str] = &[
    // Base A64.
    "fcmp", "fcmpe", "fccmp", "fccmpe", "fjcvtzs", "rmif", "setf8", "setf16", "cfinv", "axflag",
    "xaflag", "subps", "cmpp", "msr", "mrs", "smstart", "smstop", "svc", "hvc", "smc",
    // SVE predicate-setting forms (`ands`/`bics` share the modelled
    // mnemonics and yield `None` for predicate registers).
    "ptest", "ptrues", "pfirst", "pnext", "rdffrs", "ctermeq", "ctermne", "match", "nmatch",
    "brkas", "brkbs", "brkns", "brkpas", "brkpbs", "eors", "nands", "nors", "orns", "orrs", "movs",
    "nots", "cmpeq", "cmpne", "cmpge", "cmpgt", "cmphi", "cmphs", "cmple", "cmplt", "cmplo",
    "cmpls",
];

/// Mnemonic families that write NZCV: SVE `while*`, the MOPS prologues
/// (`cpyfp*`, `cpyp*`, `setp*`, `setgp*`) and the FEAT_THE `rcw*` atomics.
const UNMODELLED_NZCV_WRITER_PREFIXES: &[&str] =
    &["while", "cpyfp", "cpyp", "setp", "setgp", "rcw"];

fn instruction_updates_condition_flags(mnemonic: &str) -> bool {
    matches!(
        mnemonic,
        "adds"
            | "adcs"
            | "cmn"
            | "subs"
            | "sbcs"
            | "cmp"
            | "negs"
            | "ngcs"
            | "ands"
            | "bics"
            | "tst"
            | "ccmp"
            | "ccmn"
    ) || UNMODELLED_NZCV_WRITERS.contains(&mnemonic)
        || UNMODELLED_NZCV_WRITER_PREFIXES
            .iter()
            .any(|prefix| mnemonic.starts_with(prefix))
}

/// Register name of an operand (registers and qualified registers).
fn register_name_of(operand: &Operand) -> String {
    match operand {
        Operand::Register(register) => register.clone(),
        Operand::QualifiedRegister { register, .. } => register.clone(),
        _ => "?".to_string(),
    }
}

fn memory_expr(instruction: &DecodedInstruction) -> Option<IrExpr> {
    instruction
        .operands
        .iter()
        .find_map(|operand| match operand {
            Operand::Memory {
                base, displacement, ..
            } => Some(IrExpr::AddrOf {
                base: base.clone(),
                displacement: *displacement,
            }),
            _ => None,
        })
}

fn branch_target(instruction: &DecodedInstruction) -> Option<&u64> {
    instruction.references.iter().find_map(|r| match r {
        damsel_core::Reference::Branch { target } => Some(target),
        _ => None,
    })
}

/// Access width of a plain load or store of `register`: the register's
/// own width. Unknown for a name that is not an arm64 register.
fn register_access(register: &str) -> MemAccess {
    if matches!(register, "sp" | "fp" | "lr" | "xzr") {
        return MemAccess::unsigned(8);
    }
    if register == "wzr" || register == "wsp" {
        return MemAccess::unsigned(4);
    }
    let mut chars = register.chars();
    let class = chars.next();
    let number = chars.as_str();
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return MemAccess::UNKNOWN;
    }
    match class {
        Some('b') => MemAccess::unsigned(1),
        Some('h') => MemAccess::unsigned(2),
        Some('w' | 's') => MemAccess::unsigned(4),
        Some('x' | 'd') => MemAccess::unsigned(8),
        Some('q') => MemAccess::unsigned(16),
        _ => MemAccess::UNKNOWN,
    }
}

/// Access width of a single-register load or store: the mnemonic's
/// size suffix when it has one, else the width of `register`.
fn mnemonic_access(mnemonic: &str, register: &str) -> MemAccess {
    match mnemonic {
        "ldrsb" | "ldursb" => MemAccess::signed(1),
        "ldrsh" | "ldursh" => MemAccess::signed(2),
        "ldrsw" | "ldursw" => MemAccess::signed(4),
        "ldrb" | "ldurb" | "ldarb" | "ldxrb" | "strb" | "sturb" | "stlrb" | "stxrb" => {
            MemAccess::unsigned(1)
        }
        "ldrh" | "ldurh" | "ldarh" | "ldxrh" | "strh" | "sturh" | "stlrh" | "stxrh" => {
            MemAccess::unsigned(2)
        }
        // `stxr` lists its status register first, so the first register
        // does not give the width of the stored value.
        "stxr" => MemAccess::UNKNOWN,
        _ => register_access(register),
    }
}

/// Distance between the two slots of a pair access.
fn pair_stride(access: MemAccess) -> i64 {
    match access.bytes {
        0 => 8,
        bytes => i64::from(bytes),
    }
}
