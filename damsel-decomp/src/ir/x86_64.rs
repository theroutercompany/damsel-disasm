use super::{
    IrBinOp, IrBlock, IrCallTarget, IrCondition, IrExpr, IrFunction, IrStatement, IrTerminator,
    IrValue, memory_expr_from, operand_expr, register_of,
};
use damsel_core::{DecodedInstruction, Operand};

fn simd_compare(instruction: &DecodedInstruction, op: IrBinOp) -> Option<IrStatement> {
    let dest = instruction.operands.first().and_then(register_of)?;
    let src = instruction.operands.get(1).and_then(register_of)?;
    Some(IrStatement::Assign {
        destination: dest.clone(),
        expression: IrExpr::BinOp {
            op,
            lhs: Box::new(IrExpr::Value(IrValue::Register(dest))),
            rhs: Box::new(IrExpr::Value(IrValue::Register(src))),
        },
    })
}

// ---------------------------------------------------------------------------
// x86-64 lift (Wave 6; shares the D1 vocabulary). Floor set: mov/movabs
// (reg↔imm/reg/mem), lea, add/sub/and/or/xor/shl/shr, call (direct via
// references, indirect → Unknown target), ret/jmp/jcc/trap terminators.
// Indexed memory (base+index*scale) stays `Unknown` until D2 models
// scale — never guessed.
// ---------------------------------------------------------------------------

pub fn lift_x86_64(instructions: &[DecodedInstruction]) -> IrFunction {
    use damsel_core::semantics_x86_64 as sem;

    let mut blocks: Vec<IrBlock> = Vec::new();
    let mut current = IrBlock {
        id: 0,
        start_address: instructions.first().map(|i| i.address).unwrap_or(0),
        statements: Vec::new(),
        terminator: IrTerminator::WindowEnd,
    };
    let mut unknown_count = 0usize;

    for instruction in instructions {
        let lower = instruction.mnemonic.to_ascii_lowercase();
        let site = instruction.address;

        // Terminator first (x86 terminators emit no statements).
        if sem::is_return(&lower)
            || matches!(lower.as_str(), "jmp" | "ljmp")
            || sem::is_conditional_branch(&lower)
            || sem::is_trap(&lower)
        {
            let next = instruction.address + instruction.size as u64;
            let terminator = if sem::is_return(&lower) {
                IrTerminator::Return
            } else if sem::is_trap(&lower) {
                IrTerminator::Trap
            } else if let Some(target) = instruction.references.iter().find_map(|r| match r {
                damsel_core::Reference::Branch { target } => Some(*target),
                _ => None,
            }) {
                if sem::is_conditional_branch(&lower) {
                    IrTerminator::CondBranch {
                        condition: IrCondition::Raw(lower.clone()),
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
            continue;
        }

        let binary_op = match lower.as_str() {
            "add" => Some(IrBinOp::Add),
            "sub" => Some(IrBinOp::Sub),
            "and" => Some(IrBinOp::And),
            "or" => Some(IrBinOp::Or),
            "xor" => Some(IrBinOp::Xor),
            "shl" => Some(IrBinOp::Shl),
            "shr" => Some(IrBinOp::Shr),
            _ => None,
        };
        let destination = instruction.operands.first().and_then(register_of);

        // cmp/test write flags without a register destination — model
        // as an assignment to the synthetic `flags` register so D4 can
        // resolve jcc conditions later.
        let flag_op = match lower.as_str() {
            "cmp" => Some(IrBinOp::Sub),
            "test" => Some(IrBinOp::And),
            _ => None,
        };
        // Memory-destination arithmetic: add [rax], 5 → Load temp,
        // Store temp+5 (read-modify-write).
        if let Some(op) = binary_op {
            if matches!(instruction.operands.first(), Some(Operand::Memory { .. })) {
                if let Some(address) = instruction.operands.first().and_then(memory_expr_from) {
                    let temp = "_mem";
                    let value = operand_expr(instruction.operands.get(1));
                    let statement = IrStatement::Store {
                        address,
                        value: IrExpr::BinOp {
                            op,
                            lhs: Box::new(IrExpr::Value(IrValue::Register(temp.to_string()))),
                            rhs: Box::new(value),
                        },
                    };
                    current.statements.push(IrStatement::Load {
                        destination: temp.to_string(),
                        address: instruction
                            .operands
                            .first()
                            .and_then(memory_expr_from)
                            .unwrap_or(IrExpr::Value(IrValue::Unknown("mem".to_string()))),
                    });
                    current.statements.push(statement);
                    continue;
                }
            }
        }
        let statement = if let Some(op) = flag_op {
            Some(IrStatement::Assign {
                destination: "flags".to_string(),
                expression: IrExpr::BinOp {
                    op,
                    lhs: Box::new(operand_expr(instruction.operands.first())),
                    rhs: Box::new(operand_expr(instruction.operands.get(1))),
                },
            })
        } else if let (Some(op), Some(dst)) = (binary_op, destination.clone()) {
            Some(IrStatement::Assign {
                destination: dst,
                expression: IrExpr::BinOp {
                    op,
                    lhs: Box::new(operand_expr(instruction.operands.first())),
                    rhs: Box::new(operand_expr(instruction.operands.get(1))),
                },
            })
        } else {
            match lower.as_str() {
                "movzx" | "movsx" | "movsxd" => {
                    // Zero/sign-extend from narrow to wide register.
                    let destination = destination.clone();
                    let source = operand_expr(instruction.operands.get(1));
                    destination.map(|dst| IrStatement::Assign {
                        destination: dst,
                        // v1: the extension kind is visible in the
                        // mnemonic; D2 types will model the width cast.
                        expression: if lower == "movzx" {
                            source
                        } else {
                            IrExpr::BinOp {
                                op: IrBinOp::Sub,
                                lhs: Box::new(source),
                                rhs: Box::new(IrExpr::Value(IrValue::Const(0))),
                            }
                        },
                    })
                }
                "mov" | "movabs" | "movq" | "movl" => {
                    let first = instruction.operands.first();
                    let second = instruction.operands.get(1);
                    match (first, second) {
                        (Some(dst_op), Some(src_op)) => {
                            if let Some(dst) = register_of(dst_op) {
                                if matches!(src_op, Operand::Memory { .. }) {
                                    memory_expr_from(src_op).map(|address| IrStatement::Load {
                                        destination: dst,
                                        address,
                                    })
                                } else {
                                    Some(IrStatement::Assign {
                                        destination: dst,
                                        expression: operand_expr(Some(src_op)),
                                    })
                                }
                            } else if let (Some(address), Some(value)) =
                                (memory_expr_from(dst_op), operand_expr_opt(Some(src_op)))
                            {
                                Some(IrStatement::Store { address, value })
                            } else {
                                None
                            }
                        }
                        _ => None,
                    }
                }
                "lea" => {
                    // lea reg, [rip+disp] → constant (decoder resolved
                    // the absolute target into a Data reference).
                    // lea reg, [base+disp] → address expression.
                    let destination = destination.clone();
                    let rip_target = instruction.references.iter().find_map(|r| match r {
                        damsel_core::Reference::Data { target } => Some(*target),
                        _ => None,
                    });
                    if let (Some(dst), Some(target)) = (destination, rip_target) {
                        Some(IrStatement::Assign {
                            destination: dst,
                            expression: IrExpr::Value(IrValue::Const(target)),
                        })
                    } else {
                        instruction
                            .operands
                            .get(1)
                            .and_then(memory_expr_from)
                            .map(|address| IrStatement::Assign {
                                destination: instruction
                                    .operands
                                    .first()
                                    .and_then(register_of)
                                    .unwrap_or_default(),
                                expression: address,
                            })
                    }
                }
                "call" | "lcall" => {
                    let target = instruction.references.iter().find_map(|r| match r {
                        damsel_core::Reference::Call { target } => {
                            Some(IrCallTarget::Function(*target))
                        }
                        damsel_core::Reference::IndirectCall { via } => {
                            Some(IrCallTarget::Unknown(via.clone()))
                        }
                        _ => None,
                    });
                    target.map(|target| IrStatement::Call { target, site })
                }
                "xchg" => {
                    // v1: swap as two assignments through a temp.
                    let (a, b) = (
                        instruction.operands.first().and_then(register_of),
                        instruction.operands.get(1).and_then(register_of),
                    );
                    if let (Some(a), Some(b)) = (a, b) {
                        current.statements.push(IrStatement::Assign {
                            destination: "_tmp".into(),
                            expression: IrExpr::Value(IrValue::Register(a.clone())),
                        });
                        current.statements.push(IrStatement::Assign {
                            destination: a,
                            expression: IrExpr::Value(IrValue::Register(b.clone())),
                        });
                        current.statements.push(IrStatement::Assign {
                            destination: b,
                            expression: IrExpr::Value(IrValue::Register("_tmp".into())),
                        });
                    }
                    None // handled inline
                }
                "imul" | "mul" => {
                    // v1: single-operand imul/mul = dest = dest * src
                    let destination = destination.clone();
                    let source = operand_expr(instruction.operands.get(1));
                    destination.map(|dst| {
                        if instruction.operands.len() >= 2 {
                            IrStatement::Assign {
                                destination: dst.clone(),
                                expression: IrExpr::BinOp {
                                    op: IrBinOp::Mul,
                                    lhs: Box::new(IrExpr::Value(IrValue::Register(dst))),
                                    rhs: Box::new(source),
                                },
                            }
                        } else {
                            IrStatement::Assign {
                                destination: dst,
                                expression: IrExpr::Value(IrValue::Register("rax".into())),
                            }
                        }
                    })
                }
                "cdq" | "cqo" | "cdqe" => {
                    // Sign-extend eax→edx:eax (or rax→rdx:rax).
                    let (src, dst) = if lower == "cdq" {
                        ("eax", "edx")
                    } else if lower == "cqo" {
                        ("rax", "rdx")
                    } else {
                        ("eax", "rax")
                    };
                    Some(IrStatement::Assign {
                        destination: dst.to_string(),
                        expression: IrExpr::Value(IrValue::Register(src.to_string())),
                    })
                }
                "leave" => {
                    // leave = mov rsp, rbp; pop rbp
                    Some(IrStatement::Assign {
                        destination: "rsp".into(),
                        expression: IrExpr::Value(IrValue::Register("rbp".into())),
                    })
                }
                "movs" | "movsb" | "movsw" | "movsd" | "movsq" => {
                    // String move: rdi = rsi (simplified; direction flag
                    // and memory semantics in the string-ops slice).
                    Some(IrStatement::Assign {
                        destination: "rdi".into(),
                        expression: IrExpr::Value(IrValue::Register("rsi".into())),
                    })
                }
                "stos" | "stosb" | "stosw" | "stosd" | "stosq" => {
                    // String store: [rdi] = rax (simplified).
                    Some(IrStatement::Store {
                        address: IrExpr::AddrOf {
                            base: "rdi".into(),
                            displacement: 0,
                        },
                        value: IrExpr::Value(IrValue::Register("rax".into())),
                    })
                }
                "nop" | "nopl" | "endbr64" => {
                    // Explicit no-ops: consume a statement slot, no effect.
                    Some(IrStatement::Assign {
                        destination: "_nop".to_string(),
                        expression: IrExpr::Value(IrValue::Const(0)),
                    })
                }
                // SIMD floor set (Wave 6 D-4 quality; SSE2/SSE4.1):
                // the vector instructions used by glibc strlen/strcmp/
                // memcpy fast paths. Modeled as readable pseudo-ops —
                // the vector semantics are described, not simulated.
                "movdqa" | "movdqu" | "movaps" | "movups" | "movdqu8" | "movd" => {
                    // Vector move: reg←reg, reg←[mem], or [mem]←reg.
                    if let Some(dest_reg) = instruction.operands.first().and_then(register_of) {
                        if let Some(src_reg) = instruction.operands.get(1).and_then(register_of) {
                            Some(IrStatement::Assign {
                                destination: dest_reg,
                                expression: IrExpr::Value(IrValue::Register(src_reg)),
                            })
                        } else if let Some(address) =
                            instruction.operands.get(1).and_then(memory_expr_from)
                        {
                            Some(IrStatement::Load {
                                destination: dest_reg,
                                address,
                            })
                        } else {
                            None
                        }
                    } else if let Some(address) =
                        instruction.operands.first().and_then(memory_expr_from)
                    {
                        let src = instruction
                            .operands
                            .get(1)
                            .and_then(register_of)
                            .map(|r| IrExpr::Value(IrValue::Register(r)))
                            .unwrap_or(IrExpr::Value(IrValue::Const(0)));
                        Some(IrStatement::Store {
                            address,
                            value: src,
                        })
                    } else {
                        None
                    }
                }
                "pxor" | "xorps" | "xorpd" => {
                    // pxor xmm0, xmm0 (self-zero) is the common idiom.
                    let dest = instruction.operands.first().and_then(register_of);
                    let src = instruction.operands.get(1).and_then(register_of);
                    if dest.is_some() && dest == src {
                        Some(IrStatement::Assign {
                            destination: dest.unwrap_or_default(),
                            expression: IrExpr::Value(IrValue::Const(0)),
                        })
                    } else if let (Some(d), Some(s)) = (dest, src) {
                        Some(IrStatement::Assign {
                            destination: d.clone(),
                            expression: IrExpr::BinOp {
                                op: IrBinOp::Xor,
                                lhs: Box::new(IrExpr::Value(IrValue::Register(d))),
                                rhs: Box::new(IrExpr::Value(IrValue::Register(s))),
                            },
                        })
                    } else {
                        None
                    }
                }
                "pcmpeqb" | "pcmpeqw" | "pcmpeqd" | "pcmpeqq" => {
                    // Element-wise equality mask: dest = (dest == src).
                    simd_compare(instruction, IrBinOp::CmpEq)
                }
                "pcmpgtb" | "pcmpgtw" | "pcmpgtd" | "pcmpgtq" => {
                    // Element-wise greater-than: dest = (dest > src).
                    simd_compare(instruction, IrBinOp::CmpGt)
                }
                "pmovmskb" => {
                    // Byte-mask extract: gpr = high-bit mask of each
                    // byte in xmm. Modeled as reading the integer view
                    // of the vector register.
                    let dest = instruction.operands.first().and_then(register_of);
                    let src = instruction.operands.get(1).and_then(register_of);
                    (dest.zip(src)).map(|(d, s)| IrStatement::Load {
                        destination: d,
                        address: IrExpr::AddrOf {
                            base: s,
                            displacement: 0,
                        },
                    })
                }
                "psrldq" | "pslldq" => {
                    // Byte-wise 128-bit shift: dest = dest << / >> imm bytes.
                    let op = if lower == "pslldq" {
                        IrBinOp::Shl
                    } else {
                        IrBinOp::Shr
                    };
                    let dest = instruction.operands.first().and_then(register_of);
                    let count = instruction.operands.get(1).and_then(|o| match o {
                        Operand::ImmediateUnsigned(v) => Some(*v),
                        Operand::ImmediateSigned(v) => Some(v.unsigned_abs()),
                        _ => None,
                    });
                    (dest.zip(count)).map(|(d, c)| IrStatement::Assign {
                        destination: d.clone(),
                        expression: IrExpr::BinOp {
                            op,
                            lhs: Box::new(IrExpr::Value(IrValue::Register(d))),
                            rhs: Box::new(IrExpr::Value(IrValue::Const(c))),
                        },
                    })
                }
                "psubb" | "psubw" | "psubd" | "psubq" | "paddb" | "paddw" | "paddd" | "paddq" => {
                    // Packed integer add/sub: element-wise, modeled as
                    // scalar add/sub on the vector register.
                    let op = if lower.starts_with("padd") {
                        IrBinOp::Add
                    } else {
                        IrBinOp::Sub
                    };
                    let dest = instruction.operands.first().and_then(register_of);
                    let src_reg = instruction.operands.get(1).and_then(register_of);
                    (dest.zip(src_reg)).map(|(d, sr)| IrStatement::Assign {
                        destination: d.clone(),
                        expression: IrExpr::BinOp {
                            op,
                            lhs: Box::new(IrExpr::Value(IrValue::Register(d))),
                            rhs: Box::new(IrExpr::Value(IrValue::Register(sr))),
                        },
                    })
                }
                "por" | "pand" | "pandn" => {
                    // Packed bitwise ops: element-wise, same as scalar.
                    let op = match lower.as_str() {
                        "por" => IrBinOp::Or,
                        "pand" => IrBinOp::And,
                        _ => IrBinOp::And, // pandn: AND-NOT, approximated
                    };
                    let dest = instruction.operands.first().and_then(register_of);
                    let src = instruction.operands.get(1).and_then(register_of);
                    (dest.zip(src)).map(|(d, sr)| IrStatement::Assign {
                        destination: d.clone(),
                        expression: IrExpr::BinOp {
                            op,
                            lhs: Box::new(IrExpr::Value(IrValue::Register(d))),
                            rhs: Box::new(IrExpr::Value(IrValue::Register(sr))),
                        },
                    })
                }
                "movlpd" | "movhpd" | "movlps" | "movhps" => {
                    // Partial vector load/store (low/high 64 bits).
                    if let Some(dest_reg) = instruction.operands.first().and_then(register_of) {
                        if let Some(address) =
                            instruction.operands.get(1).and_then(memory_expr_from)
                        {
                            Some(IrStatement::Load {
                                destination: dest_reg,
                                address,
                            })
                        } else {
                            None
                        }
                    } else if let Some(address) =
                        instruction.operands.first().and_then(memory_expr_from)
                    {
                        let src = instruction
                            .operands
                            .get(1)
                            .and_then(register_of)
                            .map(|r| IrExpr::Value(IrValue::Register(r)))
                            .unwrap_or(IrExpr::Value(IrValue::Const(0)));
                        Some(IrStatement::Store {
                            address,
                            value: src,
                        })
                    } else {
                        None
                    }
                }
                "bsf" | "bsr" | "tzcnt" | "lzcnt" => {
                    // Bit scan: dest = index of first/last set bit in
                    // src. Model as reading the integer view of src.
                    let dest = instruction.operands.first().and_then(register_of);
                    let _src = instruction.operands.get(1).and_then(|op| {
                        register_of(op).or_else(|| memory_expr_from(op).map(|_| String::new()))
                    });
                    // For memory sources, load from the address.
                    if let Some(d) = dest {
                        if let Some(address) =
                            instruction.operands.get(1).and_then(memory_expr_from)
                        {
                            Some(IrStatement::Load {
                                destination: d,
                                address,
                            })
                        } else if let Some(s) = instruction.operands.get(1).and_then(register_of) {
                            Some(IrStatement::Load {
                                destination: d,
                                address: IrExpr::AddrOf {
                                    base: s,
                                    displacement: 0,
                                },
                            })
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
                "ptest" => {
                    // Packed test: ZF = (dest AND src) == 0; CF = (dest
                    // AND NOT src) == 0. Model the AND (flag substrate).
                    let lhs = instruction.operands.first().and_then(register_of);
                    let rhs = instruction.operands.get(1).and_then(register_of);
                    (lhs.zip(rhs)).map(|(l, r)| IrStatement::Assign {
                        destination: "flags".to_string(),
                        expression: IrExpr::BinOp {
                            op: IrBinOp::And,
                            lhs: Box::new(IrExpr::Value(IrValue::Register(l))),
                            rhs: Box::new(IrExpr::Value(IrValue::Register(r))),
                        },
                    })
                }
                "push" | "pop" => {
                    // Stack discipline: push = Store [&sp-8] = reg,
                    // pop = Load reg [&sp]. v1 keeps sp adjustment
                    // implicit (the frame analyzer reads explicit
                    // sub/add sp); direction is the operand position.
                    let register = instruction.operands.first().and_then(register_of);
                    register.map(|register| {
                        if lower == "push" {
                            IrStatement::Store {
                                address: IrExpr::AddrOf {
                                    base: "sp".to_string(),
                                    displacement: -8,
                                },
                                value: IrExpr::Value(IrValue::Register(register)),
                            }
                        } else {
                            IrStatement::Load {
                                destination: register,
                                address: IrExpr::AddrOf {
                                    base: "sp".to_string(),
                                    displacement: 0,
                                },
                            }
                        }
                    })
                }
                _ => None,
            }
        };

        match statement {
            Some(statement) => current.statements.push(statement),
            None => {
                unknown_count += 1;
                current.statements.push(IrStatement::Unknown {
                    mnemonic: lower,
                    site,
                });
            }
        }
    }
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

fn operand_expr_opt(operand: Option<&Operand>) -> Option<IrExpr> {
    operand.map(|o| operand_expr(Some(o)))
}
