use super::{
    IrBinOp, IrBlock, IrCallTarget, IrCondition, IrExpr, IrFunction, IrStatement, IrTerminator,
    IrValue, MemAccess, memory_expr_from, operand_expr, register_of,
};
use damsel_core::semantics_x86_64 as sem;
use damsel_core::{DecodedInstruction, Operand};
use std::borrow::Cow;

// ---------------------------------------------------------------------------
// x86-64 lift (Wave 6; shares the D1 vocabulary). An instruction lifts to IR
// with exactly its meaning, or to an `Unknown` statement followed by an
// unknown value for every register it writes (operand or implicit), so no
// older value survives an unmodelled write.
//
// Flags: `cmp`, `test` and `ptest` write a `flags` statement. The other
// writers are recorded and resolved at the next conditional branch of the
// block: after `and`/`or`/`xor` the flags equal `cmp result, 0`; after
// `add`/`sub`/`inc`/`dec`/`neg`/`shl`/`shr` only ZF is known (the zero test of
// the result), so `je`/`jne` test the result register and every other
// condition stays raw. Any other writer, call or unmodelled op makes the
// condition raw.
// ---------------------------------------------------------------------------

/// The IR name of the x86 stack pointer. The arm64 lift, the frame pass, the
/// emulator and the renderer all use `sp`. Capstone's 16-bit `sp` (the low
/// half of rsp) never reaches the IR under this name: an instruction that
/// names it is left unmodelled.
const STACK_POINTER: &str = "sp";

/// The decoder's entry for a byte that does not decode. What runs after it
/// is not known (data, or an instruction capstone does not decode), so it
/// ends the block with an unknown terminator.
const UNDECODABLE: &str = ".byte";

/// How a lifted instruction leaves the flags.
enum Flags {
    Unchanged,
    /// The flags are those of `cmp` (Sub) or `test` (And) on the operands.
    Exact(IrExpr),
    /// The flags are written. `zero` names a register whose zero test is ZF
    /// until the register is written again. `logical`: CF and OF are clear,
    /// so the flags equal `cmp zero, 0`.
    Written { zero: Option<String>, logical: bool },
}

/// The last flag writer of the current block without a `flags` statement.
struct FlagWriter {
    mnemonic: String,
    zero: Option<String>,
    logical: bool,
    /// Statement index just after the writer's own statements.
    end: usize,
    /// Address of the instruction that wrote the flags.
    site: u64,
}

pub fn lift_x86_64(instructions: &[DecodedInstruction]) -> IrFunction {
    let mut blocks: Vec<IrBlock> = Vec::new();
    let mut current = IrBlock {
        id: 0,
        start_address: instructions.first().map(|i| i.address).unwrap_or(0),
        statements: Vec::new(),
        terminator: IrTerminator::WindowEnd,
        terminator_site: None,
    };
    let mut unknown_count = 0usize;
    let mut writer: Option<FlagWriter> = None;
    // Every register name an operand of this window uses. A kill covers each
    // of these that shares a register with a written one, so a later read
    // through another name (`eax` after a write to `rax`) sees the kill.
    let read_names: Vec<String> = {
        let mut names: Vec<String> = Vec::new();
        for instruction in instructions {
            for operand in &instruction.operands {
                for name in operand_register_names(operand) {
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
            }
        }
        names
    };

    let mut mnemonics = std::collections::BTreeMap::new();
    for original in instructions {
        let lower = original.mnemonic.to_ascii_lowercase();
        mnemonics.insert(original.address, lower.clone());
        let op = sem::strip_prefixes(&lower);
        let site = original.address;

        // Terminator first (x86 terminators emit no statements of their own).
        if sem::is_return(&lower)
            || sem::is_unconditional_transfer(&lower)
            || sem::is_conditional_branch(&lower)
            || sem::is_trap(&lower)
            || op == UNDECODABLE
        {
            // None when the instruction ends at 2^64: no address follows it.
            let next = original.address.checked_add(original.size as u64);
            let terminator = if sem::is_return(&lower) {
                IrTerminator::Return
            } else if sem::is_trap(&lower) {
                IrTerminator::Trap
            } else if let Some(target) = original.references.iter().find_map(|r| match r {
                damsel_core::Reference::Branch { target } => Some(*target),
                _ => None,
            }) {
                if sem::is_conditional_branch(&lower) {
                    let condition =
                        branch_condition(original, op, &mut current.statements, writer.take());
                    match next {
                        Some(fallthrough) => IrTerminator::CondBranch {
                            condition,
                            taken: target,
                            fallthrough,
                        },
                        // No fall-through address exists to name.
                        None => IrTerminator::Unknown {
                            mnemonic: lower.clone(),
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
            current.terminator_site = Some(site);
            blocks.push(std::mem::replace(
                &mut current,
                IrBlock {
                    id: blocks.len() + 1,
                    // With no address after this instruction the window ends
                    // here; the empty block is dropped below.
                    start_address: next.unwrap_or(original.address),
                    statements: Vec::new(),
                    terminator: IrTerminator::WindowEnd,
                    terminator_site: None,
                },
            ));
            writer = None;
            unknown_count += usize::from(matches!(
                blocks.last().unwrap().terminator,
                IrTerminator::Unknown { .. }
            ));
            if next.is_none() {
                break;
            }
            continue;
        }

        let instruction = canonical_stack_pointer(original);
        let lifted = instruction
            .as_deref()
            .and_then(|instruction| lift_instruction(instruction, op, &lower));
        match lifted {
            Some((statements, flags)) => {
                current
                    .statements
                    .extend(statements.into_iter().map(|s| s.with_site(site)));
                let noreturn = current
                    .statements
                    .last()
                    .is_some_and(|statement| super::is_noreturn_call(statement, original));
                match flags {
                    Flags::Unchanged => {}
                    Flags::Exact(expression) => {
                        current
                            .statements
                            .push(assign("flags", expression).with_site(site));
                        writer = None;
                    }
                    Flags::Written { zero, logical } => {
                        writer = Some(FlagWriter {
                            mnemonic: op.to_string(),
                            zero,
                            logical,
                            end: current.statements.len(),
                            site,
                        });
                    }
                }
                // A call that never returns ends the path: the block closes
                // with a trap and the bytes after it start a block of their
                // own. The call statement stays, so it still renders.
                if noreturn {
                    let next = original.address.checked_add(original.size as u64);
                    current.terminator = IrTerminator::Trap;
                    current.terminator_site = Some(site);
                    blocks.push(std::mem::replace(
                        &mut current,
                        IrBlock {
                            id: blocks.len() + 1,
                            start_address: next.unwrap_or(original.address),
                            statements: Vec::new(),
                            terminator: IrTerminator::WindowEnd,
                            terminator_site: None,
                        },
                    ));
                    writer = None;
                    if next.is_none() {
                        break;
                    }
                }
            }
            None => {
                let source = instruction.as_deref().unwrap_or(original);
                unknown_count += 1;
                current.statements.push(IrStatement::Unknown {
                    mnemonic: unknown_text(source, &lower),
                    site,
                });
                for register in written_registers(source, strip_lock(op), &lower, &read_names) {
                    current.statements.push(
                        assign(&register, IrExpr::Value(IrValue::Unknown(op.to_string())))
                            .with_site(site),
                    );
                }
                writer = Some(FlagWriter {
                    mnemonic: op.to_string(),
                    zero: None,
                    logical: false,
                    end: current.statements.len(),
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
        mnemonics,
        architecture: super::IrArchitecture::X86_64,
    }
}

/// Lift one non-terminator. `None` means no exact lift.
fn lift_instruction(
    instruction: &DecodedInstruction,
    op: &str,
    lower: &str,
) -> Option<(Vec<IrStatement>, Flags)> {
    let operands = &instruction.operands;
    let first = operands.first();
    let second = operands.get(1);
    let destination = first.and_then(register_of);

    // An operand under a relocation the loader did not apply is a
    // placeholder: neither its displacement nor its immediate is a value.
    if super::holds_unapplied_relocation(instruction) {
        return None;
    }

    // `rep`, `lock` and the other prefixes change the meaning of everything
    // but a call.
    if lower != op && !matches!(op, "call" | "lcall") {
        return None;
    }
    if operands.iter().any(|operand| {
        matches!(operand, Operand::Memory { .. }) && memory_address(instruction, operand).is_none()
    }) {
        return None;
    }

    let lifted = match op {
        "add" | "sub" | "and" | "or" | "xor" => {
            let bin_op = match op {
                "add" => IrBinOp::Add,
                "sub" => IrBinOp::Sub,
                "and" => IrBinOp::And,
                "or" => IrBinOp::Or,
                _ => IrBinOp::Xor,
            };
            let value = operand_expr(second);
            if matches!(first, Some(Operand::Memory { .. })) {
                // Read-modify-write: add [rax], 5 → load, then store the sum.
                let address = memory_address(instruction, first?)?;
                let temp = "_mem";
                // The register operand gives the width; an immediate
                // operand does not, so that form stays unknown.
                let access = second
                    .and_then(register_of)
                    .map_or(MemAccess::UNKNOWN, |src| register_access(&src));
                (
                    vec![
                        IrStatement::Load {
                            destination: temp.to_string(),
                            address: address.clone(),
                            access,
                            site: 0,
                        },
                        IrStatement::Store {
                            address,
                            value: bin(bin_op, reg(temp), value),
                            access,
                            site: 0,
                        },
                    ],
                    Flags::Written {
                        zero: None,
                        logical: false,
                    },
                )
            } else {
                let dst = destination?;
                (
                    vec![assign(&dst, bin(bin_op, reg(&dst), value))],
                    Flags::Written {
                        zero: Some(dst),
                        logical: matches!(op, "and" | "or" | "xor"),
                    },
                )
            }
        }
        "shl" | "shr" => {
            let dst = destination?;
            let mask = if register_width(&dst)? == 64 { 0x3f } else { 0x1f };
            let (count, flags) = match second? {
                Operand::ImmediateUnsigned(count) => {
                    let count = count & mask;
                    // A masked count of 0 leaves the flags alone.
                    let flags = if count == 0 {
                        Flags::Unchanged
                    } else {
                        Flags::Written {
                            zero: Some(dst.clone()),
                            logical: false,
                        }
                    };
                    (konst(count), flags)
                }
                Operand::Register(count) => (
                    bin(IrBinOp::And, reg(count), konst(mask)),
                    Flags::Written {
                        zero: None,
                        logical: false,
                    },
                ),
                _ => return None,
            };
            let shift = if op == "shl" {
                IrBinOp::Shl
            } else {
                IrBinOp::Shr
            };
            (vec![assign(&dst, bin(shift, reg(&dst), count))], flags)
        }
        "inc" | "dec" | "neg" => {
            let dst = destination?;
            let expression = match op {
                "inc" => bin(IrBinOp::Add, reg(&dst), konst(1)),
                "dec" => bin(IrBinOp::Sub, reg(&dst), konst(1)),
                _ => bin(IrBinOp::Sub, konst(0), reg(&dst)),
            };
            (
                vec![assign(&dst, expression)],
                Flags::Written {
                    zero: Some(dst),
                    logical: false,
                },
            )
        }
        "not" => {
            let dst = destination?;
            let mask = u64::MAX >> (64 - register_width(&dst)?);
            (
                vec![assign(&dst, bin(IrBinOp::Xor, reg(&dst), konst(mask)))],
                Flags::Unchanged,
            )
        }
        "cmp" | "test" => {
            let bin_op = if op == "cmp" {
                IrBinOp::Sub
            } else {
                IrBinOp::And
            };
            (
                Vec::new(),
                Flags::Exact(bin(bin_op, operand_expr(first), operand_expr(second))),
            )
        }
        "imul" => {
            let dst = destination?;
            let product = match operands.as_slice() {
                [_, source] => bin(IrBinOp::Mul, reg(&dst), operand_expr(Some(source))),
                [_, source, factor] => bin(
                    IrBinOp::Mul,
                    operand_expr(Some(source)),
                    operand_expr(Some(factor)),
                ),
                // One operand: edx:eax = eax * source.
                _ => return None,
            };
            (
                vec![assign(&dst, product)],
                Flags::Written {
                    zero: None,
                    logical: false,
                },
            )
        }
        "mov" | "movabs" => {
            let (first, second) = (first?, second?);
            let statement = if let Some(dst) = register_of(first) {
                if matches!(second, Operand::Memory { .. }) {
                    IrStatement::Load {
                        access: register_access(&dst),
                        destination: dst,
                        address: memory_address(instruction, second)?,
                        site: 0,
                    }
                } else {
                    assign(&dst, operand_expr(Some(second)))
                }
            } else {
                // An immediate store has no register to take a width from.
                IrStatement::Store {
                    address: memory_address(instruction, first)?,
                    value: operand_expr(Some(second)),
                    access: register_of(second)
                        .map_or(MemAccess::UNKNOWN, |src| register_access(&src)),
                    site: 0,
                }
            };
            (vec![statement], Flags::Unchanged)
        }
        "movzx" => {
            // Zero extension: the narrow value assigned to the wide register.
            let dst = destination?;
            (vec![assign(&dst, operand_expr(second))], Flags::Unchanged)
        }
        "lea" => {
            // lea computes the address only: a segment override adds nothing.
            let dst = destination?;
            let address = match second? {
                Operand::Memory { base, .. } if base == "fs" || base == "gs" => return None,
                // A 32-bit (or 16-bit) address size, from the 0x67 prefix,
                // wraps the sum at that width before the result is
                // zero-extended; the 64-bit IR sum would not: not lifted.
                Operand::Memory { base, index, .. }
                    if [Some(base.as_str()), index.as_deref()]
                        .into_iter()
                        .flatten()
                        .any(|name| register_width(name).is_some_and(|bits| bits < 64)) =>
                {
                    return None;
                }
                memory => memory_address(instruction, memory)?,
            };
            (vec![assign(&dst, address)], Flags::Unchanged)
        }
        "call" | "lcall" => {
            let target = instruction.references.iter().find_map(|r| match r {
                damsel_core::Reference::Call { target } => {
                    Some(super::direct_call_target(instruction, *target))
                }
                damsel_core::Reference::IndirectCall { via } => {
                    Some(IrCallTarget::Unknown(via.clone()))
                }
                _ => None,
            })?;
            // The callee does not preserve the flags.
            (
                vec![IrStatement::Call {
                    target,
                    site: instruction.address,
                }],
                Flags::Written {
                    zero: None,
                    logical: false,
                },
            )
        }
        "xchg" => {
            let a = first.and_then(register_of)?;
            let b = second.and_then(register_of)?;
            (
                vec![
                    assign("_tmp", reg(&a)),
                    assign(&a, reg(&b)),
                    assign(&b, reg("_tmp")),
                ],
                Flags::Unchanged,
            )
        }
        "leave" => (
            // mov rsp, rbp; pop rbp
            vec![
                assign(STACK_POINTER, reg("rbp")),
                IrStatement::Load {
                    destination: "rbp".to_string(),
                    address: stack_slot(0),
                    access: MemAccess::unsigned(8),
                    site: 0,
                },
                adjust_stack(IrBinOp::Add, 8),
            ],
            Flags::Unchanged,
        ),
        "push" => {
            // The store addresses the old stack pointer, so `push rsp` pushes
            // the value it had before the instruction.
            let (value, size) = match first? {
                Operand::Register(register) => (reg(register), register_width(register)? / 8),
                // push imm8 (6a ib, 2 bytes) and push imm32 (68 id, 5 bytes)
                // store 8 bytes; the 16-bit forms are 3 and 4 bytes.
                immediate @ (Operand::ImmediateUnsigned(_) | Operand::ImmediateSigned(_))
                    if matches!(instruction.size, 2 | 5) =>
                {
                    (operand_expr(Some(immediate)), 8)
                }
                _ => return None,
            };
            (
                vec![
                    IrStatement::Store {
                        address: stack_slot(-i64::from(size)),
                        value,
                        access: MemAccess::unsigned(size as u8),
                        site: 0,
                    },
                    adjust_stack(IrBinOp::Sub, u64::from(size)),
                ],
                Flags::Unchanged,
            )
        }
        "pop" => {
            let dst = destination?;
            let size = register_width(&dst)? / 8;
            let mut statements = vec![IrStatement::Load {
                destination: dst.clone(),
                address: stack_slot(0),
                access: MemAccess::unsigned(size as u8),
                site: 0,
            }];
            // pop rsp leaves the loaded value in rsp.
            if dst != STACK_POINTER {
                statements.push(adjust_stack(IrBinOp::Add, u64::from(size)));
            }
            (statements, Flags::Unchanged)
        }
        "nop" | "nopl" | "endbr64" => (
            // Explicit no-ops and the CET branch-target marker: no
            // effect on the modelled body.
            vec![super::elided_marker(
                if op == "endbr64" { "endbr64" } else { "nop" },
                instruction.address,
            )],
            Flags::Unchanged,
        ),
        // SSE: full-width moves and bitwise operations only. Lane-wise
        // arithmetic and compares have no IR operator that keeps the lane
        // width, so they stay unknown.
        "movdqa" | "movdqu" | "movaps" | "movups" | "movdqu8" => {
            let (first, second) = (first?, second?);
            let statement = match (register_of(first), register_of(second)) {
                (Some(dst), Some(src)) => assign(&dst, reg(&src)),
                (Some(dst), None) => IrStatement::Load {
                    access: vector_access(&dst),
                    destination: dst,
                    address: memory_address(instruction, second)?,
                    site: 0,
                },
                (None, Some(src)) => IrStatement::Store {
                    address: memory_address(instruction, first)?,
                    access: vector_access(&src),
                    value: reg(&src),
                    site: 0,
                },
                (None, None) => return None,
            };
            (vec![statement], Flags::Unchanged)
        }
        "movd" | "movq" => {
            // Between a general register and a vector register the value is
            // truncated or zero-extended to the destination. The memory and
            // vector-to-vector forms move part of a register.
            let dst = destination?;
            let src = second.and_then(register_of)?;
            if register_width(&dst).is_none() && register_width(&src).is_none() {
                return None;
            }
            (vec![assign(&dst, reg(&src))], Flags::Unchanged)
        }
        "pxor" | "xorps" | "xorpd" | "por" | "pand" => {
            let dst = destination?;
            let src = second.and_then(register_of)?;
            let expression = if dst == src && op != "por" && op != "pand" {
                // pxor xmm0, xmm0: the self-zero idiom.
                konst(0)
            } else {
                let bin_op = match op {
                    "por" => IrBinOp::Or,
                    "pand" => IrBinOp::And,
                    _ => IrBinOp::Xor,
                };
                bin(bin_op, reg(&dst), reg(&src))
            };
            (vec![assign(&dst, expression)], Flags::Unchanged)
        }
        "psrldq" | "pslldq" => {
            // The count is in bytes; 16 or more clears the register.
            let dst = destination?;
            let Some(Operand::ImmediateUnsigned(count)) = second else {
                return None;
            };
            let expression = if *count > 15 {
                konst(0)
            } else {
                let shift = if op == "pslldq" {
                    IrBinOp::Shl
                } else {
                    IrBinOp::Shr
                };
                bin(shift, reg(&dst), konst(count * 8))
            };
            (vec![assign(&dst, expression)], Flags::Unchanged)
        }
        "ptest" => {
            // ZF = (dest AND src) == 0, which the And flags model gives for
            // je/jne; CF needs AND-NOT and stays raw.
            let lhs = first.and_then(register_of)?;
            let rhs = second.and_then(register_of)?;
            (
                Vec::new(),
                Flags::Exact(bin(IrBinOp::And, reg(&lhs), reg(&rhs))),
            )
        }
        _ => return None,
    };
    Some(lifted)
}

/// The condition of a conditional branch. Materializes the flags of the
/// block's last recorded writer where they are exact.
fn branch_condition(
    instruction: &DecodedInstruction,
    op: &str,
    statements: &mut Vec<IrStatement>,
    writer: Option<FlagWriter>,
) -> IrCondition {
    let count_test = |register: &str, nonzero: bool| IrCondition::CompareBranch {
        register: register.to_string(),
        nonzero,
        bit: None,
    };
    match op {
        // loop* decrement rcx without touching the flags. The 2-byte form
        // (e2/e1/e0 rel8) counts rcx; an address-size prefix counts ecx.
        "loop" | "loope" | "loopz" | "loopne" | "loopnz" => {
            if instruction.size != 2 {
                statements.push(
                    assign("rcx", IrExpr::Value(IrValue::Unknown(op.to_string())))
                        .with_site(instruction.address),
                );
                return IrCondition::Raw(op.to_string());
            }
            statements.push(
                assign("rcx", bin(IrBinOp::Sub, reg("rcx"), konst(1))).with_site(instruction.address),
            );
            return if op == "loop" {
                count_test("rcx", true)
            } else {
                IrCondition::Raw(op.to_string())
            };
        }
        "jrcxz" => return count_test("rcx", false),
        "jecxz" => return count_test("ecx", false),
        _ => {}
    }
    let Some(writer) = writer else {
        return IrCondition::Raw(op.to_string());
    };
    let zero = writer
        .zero
        .filter(|register| !statements[writer.end..].iter().any(|s| defines(s, register)));
    match zero {
        Some(register) if writer.logical => {
            statements.push(
                assign("flags", bin(IrBinOp::Sub, reg(&register), konst(0))).with_site(writer.site),
            );
            IrCondition::Raw(op.to_string())
        }
        Some(register) if matches!(op, "je" | "jz" | "jne" | "jnz") => {
            count_test(&register, op.starts_with("jn"))
        }
        _ => {
            statements.push(
                assign("flags", IrExpr::Value(IrValue::Unknown(writer.mnemonic)))
                    .with_site(writer.site),
            );
            IrCondition::Raw(op.to_string())
        }
    }
}

/// Whether `statement` writes `register` under any of its names (`al`,
/// `eax` and `rax` are one register).
fn defines(statement: &IrStatement, register: &str) -> bool {
    matches!(statement,
        IrStatement::Assign { destination, .. } | IrStatement::Load { destination, .. }
            if register_family(destination) == register_family(register))
}

/// The 64-bit name of a general-purpose register; other names unchanged.
fn register_family(name: &str) -> &str {
    match name {
        "al" | "ah" | "ax" | "eax" | "rax" => "rax",
        "bl" | "bh" | "bx" | "ebx" | "rbx" => "rbx",
        "cl" | "ch" | "cx" | "ecx" | "rcx" => "rcx",
        "dl" | "dh" | "dx" | "edx" | "rdx" => "rdx",
        "sil" | "si" | "esi" | "rsi" => "rsi",
        "dil" | "di" | "edi" | "rdi" => "rdi",
        "bpl" | "bp" | "ebp" | "rbp" => "rbp",
        "spl" | "esp" | "rsp" => STACK_POINTER,
        // r8..r15 with an optional d/w/b suffix.
        _ if name.starts_with('r') && name[1..].starts_with(|c: char| c.is_ascii_digit()) => {
            name.trim_end_matches(['d', 'w', 'b'])
        }
        _ => name,
    }
}

/// Renames `rsp` to [`STACK_POINTER`]. `None` for an instruction that names
/// capstone's 16-bit `sp`, which the IR cannot tell apart from the stack
/// pointer.
fn canonical_stack_pointer(
    instruction: &DecodedInstruction,
) -> Option<Cow<'_, DecodedInstruction>> {
    let names = |operand: &Operand, name: &str| match operand {
        Operand::Register(register) => register == name,
        Operand::Memory { base, index, .. } => base == name || index.as_deref() == Some(name),
        _ => false,
    };
    if instruction.operands.iter().any(|o| names(o, "sp")) {
        return None;
    }
    if !instruction.operands.iter().any(|o| names(o, "rsp")) {
        return Some(Cow::Borrowed(instruction));
    }
    let mut renamed = instruction.clone();
    for operand in &mut renamed.operands {
        match operand {
            Operand::Register(register) if register == "rsp" => {
                *register = STACK_POINTER.to_string()
            }
            Operand::Memory { base, .. } if base == "rsp" => *base = STACK_POINTER.to_string(),
            _ => {}
        }
    }
    Some(Cow::Owned(renamed))
}

/// The address of an x86 memory operand. RIP-relative and absolute forms
/// become the constant address. `None` when the IR cannot express it: a
/// segment override together with a base or index register (the decoder
/// spells such a base `fs:rax`).
fn memory_address(instruction: &DecodedInstruction, operand: &Operand) -> Option<IrExpr> {
    let Operand::Memory {
        base,
        index,
        displacement,
        ..
    } = operand
    else {
        return None;
    };
    if base.contains(':') {
        return None;
    }
    if base == "rip" {
        let next = instruction.address.wrapping_add(instruction.size as u64);
        return Some(konst(next.wrapping_add_signed(*displacement)));
    }
    if base.is_empty() && index.is_none() {
        return Some(konst(*displacement as u64));
    }
    memory_expr_from(operand)
}

/// Access width of a `mov` between memory and the general register `name`.
fn register_access(name: &str) -> MemAccess {
    register_width(name).map_or(MemAccess::UNKNOWN, |bits| MemAccess::unsigned((bits / 8) as u8))
}

/// Access width of a full-width move of the vector register `name`: 16
/// bytes for an xmm register, unknown for the wider ones.
fn vector_access(name: &str) -> MemAccess {
    if name.starts_with("xmm") {
        MemAccess::unsigned(16)
    } else {
        MemAccess::UNKNOWN
    }
}

/// Bit width of a general-purpose register name; `None` for any other
/// register. [`STACK_POINTER`] is the 64-bit stack pointer here.
fn register_width(name: &str) -> Option<u32> {
    match name {
        STACK_POINTER => Some(64),
        "al" | "bl" | "cl" | "dl" | "ah" | "bh" | "ch" | "dh" | "sil" | "dil" | "bpl" | "spl" => {
            Some(8)
        }
        "ax" | "bx" | "cx" | "dx" | "si" | "di" | "bp" => Some(16),
        "eax" | "ebx" | "ecx" | "edx" | "esi" | "edi" | "ebp" | "esp" => Some(32),
        "rax" | "rbx" | "rcx" | "rdx" | "rsi" | "rdi" | "rbp" | "rsp" => Some(64),
        _ => {
            // r8..r15 with an optional d/w/b suffix.
            let rest = name.strip_prefix('r')?;
            let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
            let number: u32 = rest[..digits].parse().ok()?;
            if !(8..=15).contains(&number) {
                return None;
            }
            match &rest[digits..] {
                "" => Some(64),
                "d" => Some(32),
                "w" => Some(16),
                "b" => Some(8),
                _ => None,
            }
        }
    }
}

/// The marker text of an unmodelled instruction: mnemonic and operands.
fn unknown_text(instruction: &DecodedInstruction, lower: &str) -> String {
    if instruction.operands.is_empty() {
        return lower.to_string();
    }
    let operands: Vec<String> = instruction.operands.iter().map(Operand::to_string).collect();
    format!("{lower} {}", operands.join(", "))
}

/// `op` without the `lock`, `xacquire` and `xrelease` prefixes, which
/// capstone spells as part of the mnemonic. They do not change which
/// registers the op writes.
fn strip_lock(op: &str) -> &str {
    const PREFIXES: &[&str] = &["lock ", "xacquire ", "xrelease "];
    let mut rest = op;
    while let Some(stripped) = PREFIXES.iter().find_map(|prefix| rest.strip_prefix(prefix)) {
        rest = stripped;
    }
    rest
}

/// General-purpose and other register names an operand uses, including the
/// base and index of a memory operand.
fn operand_register_names(operand: &Operand) -> Vec<String> {
    match operand {
        Operand::Memory { base, index, .. } => {
            let mut names = Vec::new();
            if !base.is_empty() {
                names.push(base.to_ascii_lowercase());
            }
            names.extend(index.iter().map(|index| index.to_ascii_lowercase()));
            names
        }
        other => register_of(other).into_iter().collect(),
    }
}

/// Registers an unmodelled instruction writes: its first operand when that
/// is a written register, both operands of an exchange, the two destinations
/// of `mulx`, and the implicit destinations. Each is followed by every other
/// name in `read_names` for the same register.
fn written_registers(
    instruction: &DecodedInstruction,
    op: &str,
    lower: &str,
    read_names: &[String],
) -> Vec<String> {
    let operands = &instruction.operands;
    let string_op = string_operation(op, operands);
    // mul, imul, div and idiv with one operand: it is the source.
    let accumulator_op = matches!(op, "mul" | "imul" | "div" | "idiv") && operands.len() == 1;
    let mut written: Vec<String> = Vec::new();
    if matches!(op, "xchg" | "xadd") {
        written.extend(operands.iter().filter_map(register_of));
    } else if op == "mulx" {
        written.extend(operands.iter().take(2).filter_map(register_of));
    } else if !reads_only_first_operand(op) && !accumulator_op && string_op != Some("scas") {
        written.extend(operands.first().and_then(register_of));
    }
    let implicit: &[&str] = match op {
        _ if accumulator_op => {
            match operands.first().and_then(register_of).and_then(|r| register_width(&r)) {
                Some(8) => &["ax"],
                Some(16) => &["ax", "dx"],
                Some(32) => &["eax", "edx"],
                _ => &["rax", "rdx"],
            }
        }
        "cmpxchg" => {
            match operands.get(1).and_then(register_of).and_then(|r| register_width(&r)) {
                Some(8) => &["al"],
                Some(16) => &["ax"],
                Some(32) => &["eax"],
                _ => &["rax"],
            }
        }
        "cbw" => &["ax"],
        "cwde" => &["eax"],
        "cdqe" => &["rax"],
        "cwd" => &["dx"],
        "cdq" => &["edx"],
        "cqo" => &["rdx"],
        "cpuid" => &["eax", "ebx", "ecx", "edx"],
        "rdtsc" | "rdmsr" | "rdpmc" | "xgetbv" | "cmpxchg8b" => &["eax", "edx"],
        "rdtscp" => &["eax", "ecx", "edx"],
        "cmpxchg16b" => &["rax", "rdx"],
        "syscall" => &["rax", "rcx", "r11"],
        "lahf" => &["ah"],
        "xlatb" => &["al"],
        "push" | "pop" | "pushf" | "pushfq" | "popf" | "popfq" => &[STACK_POINTER],
        "enter" => &[STACK_POINTER, "rbp"],
        "pcmpestri" | "pcmpistri" | "vpcmpestri" | "vpcmpistri" => &["ecx"],
        "pcmpestrm" | "pcmpistrm" | "vpcmpestrm" | "vpcmpistrm" => &["xmm0"],
        _ => match string_op {
            Some("lods" | "outs") => &["rsi"],
            Some("stos" | "scas" | "ins") => &["rdi"],
            Some("movs" | "cmps") => &["rsi", "rdi"],
            _ => &[],
        },
    };
    written.extend(implicit.iter().map(|register| register.to_string()));
    if string_op.is_some() && lower.starts_with("rep") {
        written.push("rcx".to_string());
    }
    let mut unique: Vec<String> = Vec::with_capacity(written.len());
    for register in written {
        let aliases = read_names
            .iter()
            .filter(|name| register_family(name) == register_family(&register))
            .cloned();
        for name in std::iter::once(register.clone()).chain(aliases) {
            if !unique.contains(&name) {
                unique.push(name);
            }
        }
    }
    unique
}

/// Instructions whose first operand is a register they only read.
fn reads_only_first_operand(op: &str) -> bool {
    matches!(
        op,
        "cmp"
            | "test"
            | "ptest"
            | "bt"
            | "push"
            | "out"
            | "verr"
            | "verw"
            | "ucomiss"
            | "ucomisd"
            | "comiss"
            | "comisd"
            | "vucomiss"
            | "vucomisd"
            | "vcomiss"
            | "vcomisd"
            | "vptest"
            | "vtestps"
            | "vtestpd"
            | "pcmpestri"
            | "pcmpistri"
            | "pcmpestrm"
            | "pcmpistrm"
            | "vpcmpestri"
            | "vpcmpistri"
            | "vpcmpestrm"
            | "vpcmpistrm"
    )
}

/// The string instruction family of `op` (`movsb` → `movs`), or `None`.
/// The SSE `movsd` and `cmpsd` share mnemonics with string forms; they name
/// vector registers.
fn string_operation(op: &str, operands: &[Operand]) -> Option<&'static str> {
    let family = op.strip_suffix(['b', 'w', 'd', 'q'])?;
    let family = ["lods", "stos", "scas", "cmps", "movs", "ins", "outs"]
        .into_iter()
        .find(|candidate| *candidate == family)?;
    let names_vector = operands
        .iter()
        .any(|o| matches!(o, Operand::Register(r) if r.starts_with("xmm")));
    (!names_vector).then_some(family)
}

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

fn stack_slot(displacement: i64) -> IrExpr {
    IrExpr::AddrOf {
        base: STACK_POINTER.to_string(),
        displacement,
    }
}

fn adjust_stack(op: IrBinOp, amount: u64) -> IrStatement {
    assign(STACK_POINTER, bin(op, reg(STACK_POINTER), konst(amount)))
}
