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
        terminator_site: None,
    };
    let mut unknown_count = 0usize;

    let statement_for = |instruction: &DecodedInstruction,
                         statements: &mut Vec<IrStatement>,
                         unknowns: &mut usize| {
        let lower = instruction.mnemonic.to_ascii_lowercase();
        let site = instruction.address;
        // An operand under a relocation the loader did not apply is a
        // placeholder, not a value. A call keeps its statement: it has
        // no target reference there.
        if lower != "bl" && super::holds_unapplied_relocation(instruction) {
            *unknowns += 1;
            statements.push(IrStatement::Unknown {
                mnemonic: lower,
                site,
            });
            return;
        }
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
            "sdiv" => Some(IrBinOp::Sdiv),
            "udiv" => Some(IrBinOp::Div),
            // Floating-point arithmetic is not integer arithmetic on the
            // same registers; it has no operator here and stays unknown.
            "mul" => Some(IrBinOp::Mul),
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
                        site,
                    });
                    statements.push(IrStatement::Store {
                        address,
                        value: IrExpr::BinOp {
                            op,
                            lhs: Box::new(IrExpr::Value(IrValue::Register(temp.to_string()))),
                            rhs: Box::new(value),
                        },
                        access: MemAccess::UNKNOWN,
                        site,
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
                site,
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
                    site,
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
                site,
            });
            return;
        }
        match lower.as_str() {
            "movk" => {
                // Keep every bit of the destination except the 16 the
                // instruction replaces.
                let merged = destination.clone().and_then(|dst| {
                    let immediate = match instruction.operands.get(1)? {
                        Operand::ImmediateUnsigned(value) => *value,
                        Operand::ImmediateSigned(value) => *value as u64,
                        _ => return None,
                    };
                    let shift = match instruction.operands.get(2) {
                        None => 0,
                        Some(Operand::Other(text)) => {
                            text.strip_prefix("lsl #")?.parse::<u32>().ok()?
                        }
                        Some(_) => return None,
                    };
                    let width_mask = match register_access(&dst).bytes {
                        4 => 0xffff_ffff,
                        8 => u64::MAX,
                        _ => return None,
                    };
                    if immediate > 0xffff || shift % 16 != 0 || shift >= 64 {
                        return None;
                    }
                    let field = 0xffffu64 << shift;
                    if field & width_mask != field {
                        return None;
                    }
                    Some(IrStatement::Assign {
                        destination: dst.clone(),
                        expression: IrExpr::BinOp {
                            op: IrBinOp::Or,
                            lhs: Box::new(IrExpr::BinOp {
                                op: IrBinOp::And,
                                lhs: Box::new(IrExpr::Value(IrValue::Register(dst))),
                                rhs: Box::new(IrExpr::Value(IrValue::Const(!field & width_mask))),
                            }),
                            rhs: Box::new(IrExpr::Value(IrValue::Const(immediate << shift))),
                        },
                        site,
                    })
                });
                match merged {
                    Some(statement) => statements.push(statement),
                    None => {
                        *unknowns += 1;
                        statements.push(IrStatement::Unknown {
                            mnemonic: lower,
                            site,
                        });
                    }
                }
            }
            "mov" | "movz" => {
                if let Some(dst) = destination.clone() {
                    statements.push(IrStatement::Assign {
                        destination: dst,
                        expression: operand_expr(instruction.operands.get(1)),
                        site,
                    });
                } else {
                    // The destination is no register (an SME tile slice):
                    // nothing is modelled, and the instruction is listed
                    // as elided, not dropped.
                    statements.push(super::elided_marker(&lower, site));
                }
            }
            "stp" | "stp.nu" => {
                // Pair store: reg1 at [base+d], reg2 at [base+d+width].
                if let Some(MemoryOperand {
                    address: IrExpr::AddrOf { base, displacement },
                    before,
                    after,
                }) = memory_operand(instruction)
                {
                    statements.extend(before);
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
                                site,
                            });
                        }
                    }
                    statements.extend(after);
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
                if let Some(MemoryOperand {
                    address: IrExpr::AddrOf { base, displacement },
                    before,
                    after,
                }) = memory_operand(instruction)
                {
                    statements.extend(before);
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
                                site,
                            });
                        }
                    }
                    statements.extend(after);
                } else {
                    *unknowns += 1;
                    statements.push(IrStatement::Unknown {
                        mnemonic: lower,
                        site,
                    });
                }
            }
            "cset" => {
                // Conditional set: dest = (flags condition) ? 1 : 0.
                // v1 renders the condition from the mnemonic suffix —
                // resolved precisely in the D4 pass.
                if let Some(dst) = destination.clone() {
                    statements.push(IrStatement::Assign {
                        destination: dst,
                        expression: IrExpr::Value(IrValue::Unknown(format!(
                            "cond:{}",
                            lower.trim_start_matches("cset")
                        ))),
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
            "ldr" | "ldur" | "ldrb" | "ldurb" | "ldrsb" | "ldursb" | "ldrh" | "ldurh" | "ldrsh"
            | "ldursh" | "ldrsw" | "ldursw" | "ldurw" | "ldar" | "ldarb" | "ldarh" | "ldxr"
            | "ldxrb" | "ldxrh" => {
                // Byte/half/word loads share the Load model and carry
                // their width and signedness. The acquire/exclusive
                // flavors differ in ordering only.
                if let Some(dst) = destination.clone() {
                    if let Some(MemoryOperand {
                        address,
                        before,
                        after,
                    }) = memory_operand(instruction)
                    {
                        let access = mnemonic_access(&lower, &dst);
                        statements.extend(before);
                        statements.push(IrStatement::Load {
                            destination: dst,
                            address,
                            access,
                            site,
                        });
                        statements.extend(after);
                    } else {
                        *unknowns += 1;
                        statements.push(IrStatement::Unknown {
                            mnemonic: lower,
                            site,
                        });
                    }
                } else {
                    // The destination is no register (an SME tile slice).
                    statements.push(super::elided_marker(&lower, site));
                }
            }
            "str" | "stur" | "strb" | "sturb" | "strh" | "sturh" | "stlr" | "stlrb" | "stlrh" => {
                if let Some(MemoryOperand {
                    address,
                    before,
                    after,
                }) = memory_operand(instruction)
                {
                    let value = operand_expr(instruction.operands.first());
                    let access = instruction
                        .operands
                        .first()
                        .and_then(register_of)
                        .map_or(MemAccess::UNKNOWN, |register| {
                            mnemonic_access(&lower, &register)
                        });
                    statements.extend(before);
                    statements.push(IrStatement::Store {
                        address,
                        value,
                        access,
                        site,
                    });
                    statements.extend(after);
                } else {
                    *unknowns += 1;
                    statements.push(IrStatement::Unknown {
                        mnemonic: lower,
                        site,
                    });
                }
            }
            "stxr" | "stxrb" | "stxrh" | "stlxr" | "stlxrb" | "stlxrh" => {
                // Exclusive store: operand 0 receives the status, operand
                // 1 is the value. Whether the store succeeds is not
                // modelled, so the status is unknown.
                let status = instruction.operands.first().and_then(register_of);
                let value = instruction.operands.get(1).and_then(register_of);
                let memory = memory_operand(instruction);
                if let (
                    Some(status),
                    Some(value),
                    Some(MemoryOperand {
                        address,
                        before: None,
                        after: None,
                    }),
                ) = (status, value, memory)
                {
                    let access = mnemonic_access(&lower, &value);
                    statements.push(IrStatement::Store {
                        address,
                        value: IrExpr::Value(IrValue::Register(value)),
                        access,
                        site,
                    });
                    statements.push(IrStatement::Assign {
                        destination: status,
                        expression: IrExpr::Value(IrValue::Unknown(format!("{lower} status"))),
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
            "csel" | "csinc" | "csinv" | "csneg" | "cinc" | "cinv" | "cneg" => {
                // Conditional select: dst = cond ? a : f(b), where f adds
                // one, inverts or negates for the csinc, csinv and csneg
                // forms. `cinc`, `cinv` and `cneg` are those forms with one
                // source: dst = cond ? f(a) : a. The condition renders as
                // `cond`; resolving it against the flags is separate work.
                let alias = matches!(lower.as_str(), "cinc" | "cinv" | "cneg");
                let sources = if alias { 1 } else { 2 };
                let registers: Vec<String> = instruction
                    .operands
                    .iter()
                    .skip(1)
                    .take(sources)
                    .filter_map(register_of)
                    .collect();
                let all_ones = destination
                    .as_deref()
                    .map(|dst| register_access(dst).bytes)
                    .and_then(|bytes| match bytes {
                        4 => Some(0xffff_ffffu64),
                        8 => Some(u64::MAX),
                        _ => None,
                    });
                if let (Some(dst), Some(all_ones), true) =
                    (destination.clone(), all_ones, registers.len() == sources)
                {
                    let register = |name: &String| IrExpr::Value(IrValue::Register(name.clone()));
                    let adjust = |value: IrExpr| match lower.as_str() {
                        "csinc" | "cinc" => IrExpr::BinOp {
                            op: IrBinOp::Add,
                            lhs: Box::new(value),
                            rhs: Box::new(IrExpr::Value(IrValue::Const(1))),
                        },
                        "csinv" | "cinv" => IrExpr::BinOp {
                            op: IrBinOp::Xor,
                            lhs: Box::new(value),
                            rhs: Box::new(IrExpr::Value(IrValue::Const(all_ones))),
                        },
                        "csneg" | "cneg" => IrExpr::BinOp {
                            op: IrBinOp::Sub,
                            lhs: Box::new(IrExpr::Value(IrValue::Const(0))),
                            rhs: Box::new(value),
                        },
                        _ => value,
                    };
                    let (taken, not_taken) = if alias {
                        (adjust(register(&registers[0])), register(&registers[0]))
                    } else {
                        (register(&registers[0]), adjust(register(&registers[1])))
                    };
                    statements.push(IrStatement::Assign {
                        destination: dst,
                        expression: IrExpr::Select {
                            condition: "cond".to_string(),
                            taken: Box::new(taken),
                            not_taken: Box::new(not_taken),
                        },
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
            "fmov" => {
                // FP register move: dst = src (immediates surface as
                // constants; the FP-vs-integer distinction is type work).
                if let Some(dst) = destination.clone() {
                    statements.push(IrStatement::Assign {
                        destination: dst,
                        expression: operand_expr(instruction.operands.get(1)),
                        site,
                    });
                } else {
                    // The destination is no register (an SME tile slice):
                    // nothing is modelled, and the instruction is listed
                    // as elided, not dropped.
                    statements.push(super::elided_marker(&lower, site));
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
                        site,
                    });
                } else {
                    // The destination is no register and `madd` sets no flags,
                    // so the result is discarded with no other effect: the
                    // instruction is listed as elided.
                    statements.push(super::elided_marker(&lower, site));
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

    let mut mnemonics = std::collections::BTreeMap::new();
    for instruction in instructions {
        let lower = instruction.mnemonic.to_ascii_lowercase();
        mnemonics.insert(instruction.address, lower.clone());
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
            // An instruction that left no statement (a pair load or store
            // with no register operand) still writes memory or registers:
            // it is an unknown, not a dropped line.
            if current.statements.len() == first_statement {
                unknown_count += 1;
                current.statements.push(IrStatement::Unknown {
                    mnemonic: lower.clone(),
                    site: instruction.address,
                });
            }
            mark_unmodelled_effects(
                instruction,
                &lower,
                &mut current.statements,
                first_statement,
            );
            // A call that never returns ends the path: the block closes
            // with a trap and the bytes after it start a block of their
            // own. The call statement stays, so it still renders.
            if current.statements[first_statement..]
                .iter()
                .any(|statement| super::is_noreturn_call(statement, instruction))
            {
                let next = instruction.address.checked_add(instruction.size as u64);
                current.terminator = IrTerminator::Trap;
                current.terminator_site = Some(instruction.address);
                blocks.push(std::mem::replace(
                    &mut current,
                    IrBlock {
                        id: blocks.len() + 1,
                        start_address: next.unwrap_or(instruction.address),
                        statements: Vec::new(),
                        terminator: IrTerminator::WindowEnd,
                        terminator_site: None,
                    },
                ));
                if next.is_none() {
                    break;
                }
            }
            continue;
        }
        // Boundary instruction: close the block with a terminator.
        // None when the instruction ends at 2^64: no address follows it.
        let next = instruction.address.checked_add(instruction.size as u64);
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
                    match next {
                        Some(fallthrough) => IrTerminator::CondBranch {
                            condition,
                            taken: target,
                            fallthrough,
                        },
                        // No fall-through address exists to name.
                        None => IrTerminator::Unknown {
                            mnemonic: instruction.mnemonic.to_ascii_lowercase(),
                        },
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
        current.terminator_site = Some(instruction.address);
        blocks.push(std::mem::replace(
            &mut current,
            IrBlock {
                id: blocks.len() + 1,
                // With no address after this instruction the window ends
                // here; the empty block is dropped below.
                start_address: next.unwrap_or(instruction.address),
                statements: Vec::new(),
                terminator: IrTerminator::WindowEnd,
                terminator_site: None,
            },
        ));
        unknown_count += usize::from(matches!(
            blocks.last().unwrap().terminator,
            IrTerminator::Unknown { .. }
        ));
        if next.is_none() {
            break;
        }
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
        mnemonics,
        architecture: super::IrArchitecture::Arm64,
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
                site: instruction.address,
            });
        }
    }
    if !assigns_flags && instruction_updates_condition_flags(lower) {
        statements.push(IrStatement::Assign {
            destination: "flags".to_string(),
            expression: unknown(),
            site: instruction.address,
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

/// The memory operand of a load or store: the address the access uses,
/// and the base-register update of a pre-indexed (`before`) or
/// post-indexed (`after`) form.
struct MemoryOperand {
    address: IrExpr,
    before: Option<IrStatement>,
    after: Option<IrStatement>,
}

/// `None` when the operand has a form the IR cannot state exactly: an
/// extended (`uxtw`, `sxtw`, `sxtx`) index, or a writeback whose base is
/// also a transferred register. The caller then emits `Unknown`.
fn memory_operand(instruction: &DecodedInstruction) -> Option<MemoryOperand> {
    let position = instruction
        .operands
        .iter()
        .position(|operand| matches!(operand, Operand::Memory { .. }))?;
    let Operand::Memory {
        base,
        index,
        index_modifier,
        displacement,
        writeback,
    } = &instruction.operands[position]
    else {
        return None;
    };
    if let Some(index) = index {
        if writeback.is_some() || register_access(index).bytes != 8 {
            return None;
        }
        let scale = match index_modifier.as_deref() {
            None => 1,
            Some(modifier) => {
                let shift = modifier.strip_prefix("lsl #")?.parse::<u32>().ok()?;
                if shift > 4 {
                    return None;
                }
                1u64 << shift
            }
        };
        return Some(MemoryOperand {
            address: IrExpr::IndexedAddr {
                base: base.clone(),
                index: index.clone(),
                scale,
                displacement: *displacement,
            },
            before: None,
            after: None,
        });
    }
    if writeback.is_none() {
        return Some(MemoryOperand {
            address: IrExpr::AddrOf {
                base: base.clone(),
                displacement: *displacement,
            },
            before: None,
            after: None,
        });
    }
    // Writeback. A transferred register that is also the base has no
    // defined result.
    if instruction.operands[..position]
        .iter()
        .filter_map(register_of)
        .any(|register| same_general_register(&register, base))
    {
        return None;
    }
    let update = |amount: i64| {
        (amount != 0).then(|| IrStatement::Assign {
            destination: base.clone(),
            expression: IrExpr::BinOp {
                op: if amount < 0 {
                    IrBinOp::Sub
                } else {
                    IrBinOp::Add
                },
                lhs: Box::new(IrExpr::Value(IrValue::Register(base.clone()))),
                rhs: Box::new(IrExpr::Value(IrValue::Const(amount.unsigned_abs()))),
            },
            site: instruction.address,
        })
    };
    let address = IrExpr::AddrOf {
        base: base.clone(),
        displacement: 0,
    };
    match instruction.operands.get(position + 1) {
        // Post-indexed: access at the base, then add the immediate.
        Some(post) => {
            let amount = match post {
                Operand::ImmediateUnsigned(value) => *value as i64,
                Operand::ImmediateSigned(value) => *value,
                _ => return None,
            };
            if *displacement != 0 {
                return None;
            }
            Some(MemoryOperand {
                address,
                before: None,
                after: update(amount),
            })
        }
        // Pre-indexed: add the displacement, then access at the base.
        None => Some(MemoryOperand {
            address,
            before: update(*displacement),
            after: None,
        }),
    }
}

fn branch_target(instruction: &DecodedInstruction) -> Option<&u64> {
    instruction.references.iter().find_map(|r| match r {
        damsel_core::Reference::Branch { target } => Some(target),
        _ => None,
    })
}

/// Whether two names are the same general register at any width
/// (`w0` and `x0`, `wsp` and `sp`).
fn same_general_register(a: &str, b: &str) -> bool {
    fn number(name: &str) -> &str {
        match name {
            "wsp" => "sp",
            "fp" => "29",
            "lr" => "30",
            _ => name
                .strip_prefix(['w', 'x'])
                .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                .unwrap_or(name),
        }
    }
    number(a) == number(b)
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
        "ldrb" | "ldurb" | "ldarb" | "ldxrb" | "strb" | "sturb" | "stlrb" | "stxrb" | "stlxrb" => {
            MemAccess::unsigned(1)
        }
        "ldrh" | "ldurh" | "ldarh" | "ldxrh" | "strh" | "sturh" | "stlrh" | "stxrh" | "stlxrh" => {
            MemAccess::unsigned(2)
        }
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
