//! D4 control-structure recovery v1 (Wave 6; strategy §Control
//! Structure Recovery).
//!
//! Scope (honest): resolve jcc conditions from the immediately
//! preceding synthetic `flags` assignment (`cmp` → relational, `test`
//! → zero/nonzero), and recognize **diamonds** — cond blocks whose two
//! arms reconverge — rendering them as if/else without gotos. Other
//! shapes stay in goto form (visible, awaiting later D4 slices).

use crate::ir::{IrBinOp, IrCondition, IrExpr, IrFunction, IrStatement, IrTerminator, IrValue};
use serde::{Deserialize, Serialize};

/// A resolved branch condition (or the raw mnemonic when the flags
/// assignment is missing — never invented).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedCondition {
    /// `a == b` / `a != b` / signed+unsigned relations after Sub.
    Relational {
        lhs: String,
        op: String,
        rhs: String,
    },
    /// `a & b` zero / nonzero after And (test).
    Mask {
        lhs: String,
        rhs: String,
        nonzero: bool,
    },
    /// Flags assignment not found in this block.
    Unresolved(String),
}

pub fn resolve_condition(function: &IrFunction, block_id: usize) -> ResolvedCondition {
    let Some(block) = function.blocks.iter().find(|b| b.id == block_id) else {
        return ResolvedCondition::Unresolved("block".to_string());
    };
    let IrTerminator::CondBranch { condition, .. } = &block.terminator else {
        return ResolvedCondition::Unresolved("not-cond".to_string());
    };
    // Find the last flags assignment in the block.
    let last_flags =
        block.statements.iter().rev().find(
            |s| matches!(s, IrStatement::Assign { destination, .. } if destination == "flags"),
        );
    let Some(IrStatement::Assign { expression, .. }) = last_flags else {
        return ResolvedCondition::Unresolved(condition_raw(condition));
    };
    let IrExpr::BinOp { op, lhs, rhs } = expression else {
        return ResolvedCondition::Unresolved(condition_raw(condition));
    };
    let (lhs, rhs) = (render_operand(lhs), render_operand(rhs));
    let mnemonic = condition_raw(condition);
    match (op, mnemonic.as_str()) {
        (IrBinOp::Sub, "je") | (IrBinOp::Sub, "b.eq") => rel(lhs, "==", rhs),
        (IrBinOp::Sub, "jne") | (IrBinOp::Sub, "b.ne") => rel(lhs, "!=", rhs),
        (IrBinOp::Sub, "jl") | (IrBinOp::Sub, "b.lt") => rel(lhs, "<", rhs),
        (IrBinOp::Sub, "jle") | (IrBinOp::Sub, "b.le") => rel(lhs, "<=", rhs),
        (IrBinOp::Sub, "jg") | (IrBinOp::Sub, "b.gt") => rel(lhs, ">", rhs),
        (IrBinOp::Sub, "jge") | (IrBinOp::Sub, "b.ge") => rel(lhs, ">=", rhs),
        (IrBinOp::Sub, "jb") | (IrBinOp::Sub, "b.lo") => rel(lhs, "<u", rhs),
        (IrBinOp::Sub, "jbe") | (IrBinOp::Sub, "b.ls") => rel(lhs, "<=u", rhs),
        (IrBinOp::Sub, "ja") | (IrBinOp::Sub, "b.hi") => rel(lhs, ">u", rhs),
        (IrBinOp::Sub, "jae") | (IrBinOp::Sub, "b.hs") => rel(lhs, ">=u", rhs),
        (IrBinOp::Add, "b.eq") => rel(lhs, "==", rhs),
        (IrBinOp::Add, "b.ne") => rel(lhs, "!=", rhs),
        (IrBinOp::And, "je") | (IrBinOp::And, "b.eq") => ResolvedCondition::Mask {
            lhs,
            rhs,
            nonzero: false,
        },
        (IrBinOp::And, "jne") | (IrBinOp::And, "b.ne") => ResolvedCondition::Mask {
            lhs,
            rhs,
            nonzero: true,
        },
        _ => ResolvedCondition::Unresolved(mnemonic),
    }
}

fn rel(lhs: String, op: &str, rhs: String) -> ResolvedCondition {
    ResolvedCondition::Relational {
        lhs,
        op: op.to_string(),
        rhs,
    }
}

fn condition_raw(condition: &IrCondition) -> String {
    match condition {
        IrCondition::Raw(raw) => raw.clone(),
        // Combined compare-and-branch conditions carry their own
        // semantics (handled directly by the renderer); the resolver
        // has no flags to consult.
        IrCondition::CompareBranch { .. } => "compare-branch".to_string(),
    }
}

fn render_operand(expr: &IrExpr) -> String {
    match expr {
        IrExpr::Value(IrValue::Register(register)) => register.clone(),
        IrExpr::Value(IrValue::Const(value)) => format!("{value:#x}"),
        _ => "?".to_string(),
    }
}

/// A recognized diamond: cond block, then-arm, else-arm, merge address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diamond {
    pub cond_block: usize,
    pub condition: ResolvedCondition,
    pub then_block: usize,
    pub else_block: usize,
    pub merge_address: u64,
}

/// Detect diamonds: cond → (taken, fallthrough); both arms end in
/// Branch(M) with the same M (or WindowEnd falling to M).
pub fn find_diamonds(function: &IrFunction) -> Vec<Diamond> {
    let block_at: std::collections::BTreeMap<u64, usize> = function
        .blocks
        .iter()
        .map(|b| (b.start_address, b.id))
        .collect();
    let block = |id: usize| function.blocks.iter().find(|b| b.id == id);

    let mut out = Vec::new();
    for cond in &function.blocks {
        let IrTerminator::CondBranch {
            taken, fallthrough, ..
        } = cond.terminator
        else {
            continue;
        };
        let (Some(then_id), Some(else_id)) = (block_at.get(&taken), block_at.get(&fallthrough))
        else {
            continue;
        };
        let (Some(then_block), Some(else_block)) = (block(*then_id), block(*else_id)) else {
            continue;
        };
        // Diamond: both arms jump to one common merge address.
        let merge_of = |b: &crate::ir::IrBlock| -> Option<u64> {
            match &b.terminator {
                IrTerminator::Branch(target) => Some(*target),
                // An arm ending in return is an open diamond: merge is
                // the other arm's target only if it equals after-return
                // padding — too speculative; require explicit branches.
                _ => None,
            }
        };
        let (Some(merge_then), Some(merge_else)) = (merge_of(then_block), merge_of(else_block))
        else {
            continue;
        };
        if merge_then != merge_else || merge_then == taken || merge_then == fallthrough {
            continue;
        }
        out.push(Diamond {
            cond_block: cond.id,
            condition: resolve_condition(function, cond.id),
            then_block: *then_id,
            else_block: *else_id,
            merge_address: merge_then,
        });
    }
    out
}

/// Render a resolved condition as pseudocode text.
pub fn render_condition_text(condition: &ResolvedCondition) -> String {
    match condition {
        ResolvedCondition::Relational { lhs, op, rhs } => match op.strip_suffix('u') {
            // Unsigned relations (`<u`, `>=u`, …) in C form: register
            // operands are cast to the unsigned type of the compare's
            // width and a constant is truncated to that width (the IR
            // holds immediates sign-extended to 64 bits). When no operand
            // gives a width, no type is invented: the relation keeps a
            // visible `/* unsigned */` marker.
            Some(c_op) => match compare_width(lhs, rhs) {
                Some(bits) => format!(
                    "{} {c_op} {}",
                    unsigned_operand(lhs, bits),
                    unsigned_operand(rhs, bits)
                ),
                None => format!("{lhs} {c_op} {rhs} /* unsigned */"),
            },
            // A bare relation reads as signed (unsigned ones carry the
            // casts above), so a constant prints as the signed value of
            // the compare's width, never as a wide unsigned literal.
            // Equality at 32 or 64 bits (or unknown width) does not
            // depend on signedness: there the constant stays hex,
            // truncated to the width, so magic numbers stay readable.
            None => {
                let bits = compare_width(lhs, rhs);
                let hex_equality =
                    matches!(op.as_str(), "==" | "!=") && !matches!(bits, Some(8 | 16));
                let side = |operand: &str| {
                    if hex_equality {
                        truncated_constant(operand, bits.unwrap_or(64))
                            .unwrap_or_else(|| operand.to_string())
                    } else {
                        signed_operand(operand, bits)
                    }
                };
                format!("{} {op} {}", side(lhs), side(rhs))
            }
        },
        ResolvedCondition::Mask { lhs, rhs, nonzero } => {
            if *nonzero {
                format!("({lhs} & {rhs}) != 0")
            } else {
                format!("({lhs} & {rhs}) == 0")
            }
        }
        ResolvedCondition::Unresolved(raw) => format!("flags:{raw}"),
    }
}

/// Bit width of an arm64 or x86_64 general register name; `None` for
/// anything else (constants, unknown text).
fn register_width(operand: &str) -> Option<u32> {
    let numbered = |prefix: char| {
        operand
            .strip_prefix(prefix)
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    // arm64; `sp` is also the IR name of the x86_64 stack pointer.
    if numbered('x') || matches!(operand, "xzr" | "sp" | "fp" | "lr") {
        return Some(64);
    }
    if numbered('w') || matches!(operand, "wzr" | "wsp") {
        return Some(32);
    }
    // x86_64
    match operand {
        "rax" | "rbx" | "rcx" | "rdx" | "rsi" | "rdi" | "rbp" | "rsp" => return Some(64),
        "eax" | "ebx" | "ecx" | "edx" | "esi" | "edi" | "ebp" | "esp" => return Some(32),
        "ax" | "bx" | "cx" | "dx" | "si" | "di" | "bp" => return Some(16),
        "al" | "bl" | "cl" | "dl" | "ah" | "bh" | "ch" | "dh" | "sil" | "dil" | "bpl" | "spl" => {
            return Some(8);
        }
        _ => {}
    }
    let extended = operand.strip_prefix('r')?;
    let digits_end = extended
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(extended.len());
    let number: u32 = extended[..digits_end].parse().ok()?;
    if !(8..=15).contains(&number) {
        return None;
    }
    match &extended[digits_end..] {
        "" => Some(64),
        "d" => Some(32),
        "w" => Some(16),
        "b" => Some(8),
        _ => None,
    }
}

/// Width of a compare from its operands.
fn compare_width(lhs: &str, rhs: &str) -> Option<u32> {
    register_width(lhs).or_else(|| register_width(rhs))
}

fn unsigned_operand(operand: &str, bits: u32) -> String {
    if let Some(constant) = truncated_constant(operand, bits) {
        return constant;
    }
    let bits = register_width(operand).unwrap_or(bits);
    format!("(uint{bits}_t){operand}")
}

/// A hex constant operand truncated to `bits`; `None` for a register.
fn truncated_constant(operand: &str, bits: u32) -> Option<String> {
    let value = u64::from_str_radix(operand.strip_prefix("0x")?, 16).ok()?;
    let mask = if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    };
    Some(format!("{:#x}", value & mask))
}

/// One side of a signed or equality relation. A constant is read as a
/// two's-complement value of the compare's width (the IR holds some
/// immediates sign-extended to 64 bits and some not extended at all) and
/// a negative one prints in decimal (`-1`): a hex literal that does not
/// fit `int` is unsigned in C, so `-0x80000000` would not be negative.
/// With no known width the 64-bit sign is used. Registers print unchanged.
fn signed_operand(operand: &str, bits: Option<u32>) -> String {
    let Some(value) = operand
        .strip_prefix("0x")
        .and_then(|hex| u64::from_str_radix(hex, 16).ok())
    else {
        return operand.to_string();
    };
    let bits = bits.unwrap_or(64);
    let mask = if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    };
    let value = value & mask;
    if value >> (bits.min(64) - 1) & 1 == 1 {
        format!("-{}", value.wrapping_neg() & mask)
    } else {
        format!("{value:#x}")
    }
}

/// A detected loop back edge (target earlier than source layout).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopBack {
    pub from_block: usize,
    pub to_address: u64,
    pub condition: Option<ResolvedCondition>,
}

/// Detect back edges: Branch/CondBranch targets that are earlier in
/// layout than the branching block. Honest v1: detection + annotation;
/// while/do-while reconstruction needs dominance (later slice).
pub fn find_loops(function: &IrFunction) -> Vec<LoopBack> {
    let mut out = Vec::new();
    for block in &function.blocks {
        match &block.terminator {
            IrTerminator::Branch(target) if *target <= block.start_address => {
                out.push(LoopBack {
                    from_block: block.id,
                    to_address: *target,
                    condition: None,
                });
            }
            IrTerminator::CondBranch {
                taken, fallthrough, ..
            } if *taken <= block.start_address && *fallthrough > block.start_address => {
                out.push(LoopBack {
                    from_block: block.id,
                    to_address: *taken,
                    condition: Some(resolve_condition(function, block.id)),
                });
            }
            _ => {}
        }
    }
    out
}

/// A natural loop recognized for while-form rendering (v1): a back
/// edge whose target block dominates nothing else in the cycle —
/// approximated by "target has no predecessors outside the
/// source-to-target chain". Honest scope: single back edge, target
/// reachable from entry, arms of the header stay inline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NaturalLoop {
    pub header_block: usize,
    pub back_edge_from: usize,
    pub to_address: u64,
    pub condition: Option<ResolvedCondition>,
}

pub fn find_natural_loops(function: &IrFunction) -> Vec<NaturalLoop> {
    let block_at: std::collections::BTreeMap<u64, usize> = function
        .blocks
        .iter()
        .map(|b| (b.start_address, b.id))
        .collect();

    let mut predecessors: std::collections::BTreeMap<usize, Vec<usize>> = Default::default();
    for block in &function.blocks {
        let mut targets = Vec::new();
        match &block.terminator {
            IrTerminator::Branch(target) => targets.push(*target),
            IrTerminator::CondBranch {
                taken, fallthrough, ..
            } => {
                targets.push(*taken);
                targets.push(*fallthrough);
            }
            _ => {}
        }
        for target in targets {
            if let Some(id) = block_at.get(&target) {
                predecessors.entry(*id).or_default().push(block.id);
            }
        }
    }

    let mut out = Vec::new();
    for back in find_loops(function) {
        let Some(header_id) = block_at.get(&back.to_address) else {
            continue;
        };
        // v1 dominance approximation: the header's predecessors are all
        // inside the loop — i.e. every predecessor lies in the address
        // range [header, back-edge source].
        let source = function
            .blocks
            .iter()
            .find(|b| b.id == back.from_block)
            .map(|b| b.start_address)
            .unwrap_or(u64::MAX);
        let inside = |id: usize| {
            function
                .blocks
                .iter()
                .find(|b| b.id == id)
                .map(|b| b.start_address >= back.to_address && b.start_address <= source)
                .unwrap_or(false)
        };
        let all_inside = predecessors
            .get(header_id)
            .map(|pres| pres.iter().all(|p| inside(*p)))
            .unwrap_or(false);
        if all_inside {
            out.push(NaturalLoop {
                header_block: *header_id,
                back_edge_from: back.from_block,
                to_address: back.to_address,
                condition: back.condition,
            });
        }
    }
    out
}
