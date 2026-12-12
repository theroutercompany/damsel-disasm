//! DEC-F08: exact prologue and epilogue pairs.
//!
//! The callee-saved register saves and restores, the stack-pointer
//! adjustments around them and the frame-pointer setup are boilerplate:
//! they say nothing about what the function does. The renderer leaves
//! them out of the body, lists each instruction in `Pseudocode::elided`
//! and puts one fold line under the signature.
//!
//! The rule is *exact pairs only*. A callee-saved register is folded when
//!
//! - it is saved by a store of the whole register to a stack slot in the
//!   entry block, before anything reads or writes the register;
//! - every exit of the function (a return, or a jump out of the function)
//!   restores it from that same slot, with a load of the same width, and
//!   nothing touches the register after the restore;
//! - nothing else in the function reads, writes or takes the address of
//!   that slot.
//!
//! The stack-pointer adjustments fold when they are plain constant
//! lowerings in the entry block and constant raises (or a reset from the
//! frame pointer, x86 `leave`) in the exits, and the stack pointer is back
//! at its entry value at every exit. They fold only if every statement
//! that stays visible and names `sp` sees the same `sp` offset, the body
//! offset (after the lowerings); otherwise the function keeps its `sp`
//! updates, because a line like `*(sp + 0x8)` must mean one slot.
//!
//! The frame-pointer setup (`mov x29, sp`, `add x29, sp, #n`, `mov rbp,
//! rsp`) folds when the frame pointer itself is one of the folded pairs
//! and no statement that stays visible names the frame pointer. Where the
//! body still says `fp - 4` next to `sp + 8`, the setup stays, so the
//! relation `fp = sp + 0x10` is on the page.
//!
//! A register that holds a copy of `sp` or `fp` (`mov x9, sp`) and is
//! dereferenced is placed when its offset is known (the access counts as
//! an access of that slot); when it is not known (an indexed access, a
//! copy that came from another block), no save or restore folds.
//!
//! The fold line counts the instructions it names. They are exactly the
//! `elided` entries whose reason is one of the frame reasons (callee-saved
//! register save or restore, stack frame setup or teardown, frame pointer
//! setup); pointer authentication and other DEC-F07 entries have no line
//! and are not counted. A folded address is on the fold line and in
//! `elided`, never on a body line.
//!
//! An instruction folds only when every statement it lifted to folds (a
//! pre-indexed `stp` is two stores and an `sp` update). Anything the model
//! does not recognise, such as an unmodelled instruction, an `sp` that is
//! computed, a block that ends in the unknown, or a frame address used in
//! a way the pass cannot place, leaves the whole function as it is. A
//! pointer to a local is taken to stay inside its local: only an address
//! that lands on a saved slot itself counts as a read of the slot.
//!
//! Operand text the lifter keeps opaque (the memory operand of an x86
//! `cmp`/`add`/`call [mem]`, a shifted register) is scanned for register
//! names. One that names `sp`, or `fp` while the frame pointer is
//! tracked, cannot be placed, so the function folds nothing. A copy of
//! `sp` that goes through memory (`str x9, [sp, #16]` then a load) is not
//! followed. The x86 sub-register names (`eax`, `ax`, `al`, `spl`, `r8d`)
//! count as the 64-bit register they belong to. A write to an 8-bit or 16-bit
//! name of a register that may hold a copy of `sp` keeps the other bits of the
//! address, so it does not end the copy: the function folds nothing.
//!
//! x86 `lea rbp, [rsp+n]` counts as a frame-pointer setup, like `mov rbp,
//! rsp`. The setup is recognised only in the entry block, once; a frame
//! pointer set from `sp` anywhere else makes the function fold nothing.
//!
//! The renderer keeps a block label on a visible address: a label whose
//! block starts with a folded instruction takes the first source address of
//! the block's first body line, so no label names an address that is in
//! `elided`. The label text and its `block_address` do not change.

use crate::ir::{
    IrBinOp, IrCallTarget, IrCondition, IrExpr, IrFunction, IrStatement, IrTerminator, IrValue,
    elided_marker,
};
use std::collections::{BTreeMap, BTreeSet};

/// One instruction the renderer folds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrameElision {
    pub site: u64,
    /// The mnemonic of the decoded instruction.
    pub mnemonic: String,
    /// The reason for the `elided` array.
    pub reason: String,
    pub save_restore: bool,
    pub frame: bool,
    pub frame_pointer: bool,
}

/// The instructions to fold; empty when the function is not understood.
pub(crate) fn plan(function: &IrFunction) -> Vec<FrameElision> {
    analyze(function).unwrap_or_default()
}

/// The function with each folded instruction replaced by an elided marker.
pub(crate) fn apply(function: &IrFunction, plan: &[FrameElision]) -> IrFunction {
    let by_site: BTreeMap<u64, &FrameElision> = plan.iter().map(|e| (e.site, e)).collect();
    let mut result = function.clone();
    for block in &mut result.blocks {
        let mut seen: BTreeSet<u64> = BTreeSet::new();
        let mut statements = Vec::with_capacity(block.statements.len());
        for statement in std::mem::take(&mut block.statements) {
            match by_site.get(&site_of(&statement)) {
                Some(entry) => {
                    if seen.insert(entry.site) {
                        statements.push(elided_marker(&entry.mnemonic, entry.site));
                    }
                }
                None => statements.push(statement),
            }
        }
        block.statements = statements;
    }
    result
}

fn site_of(statement: &IrStatement) -> u64 {
    match statement {
        IrStatement::Assign { site, .. }
        | IrStatement::Load { site, .. }
        | IrStatement::Store { site, .. }
        | IrStatement::Call { site, .. }
        | IrStatement::Unknown { site, .. } => *site,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Id {
    block: usize,
    index: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Category {
    Save,
    Restore,
    Frame,
    FramePointer,
}

#[derive(Debug, Clone, Copy)]
enum SpEvent {
    /// Add (positive) or subtract (negative) a constant.
    Delta(i64),
    /// Reset from the frame pointer.
    Set,
}

fn canon(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "sp" | "x31" | "rsp" | "wsp" | "esp" | "spl" => return "sp".into(),
        "fp" | "x29" | "w29" | "rbp" | "ebp" | "bp" | "bpl" => return "fp".into(),
        "lr" | "x30" | "w30" => return "lr".into(),
        "rbx" | "ebx" | "bx" | "bl" | "bh" => return "rbx".into(),
        "rax" | "eax" | "ax" | "al" | "ah" => return "rax".into(),
        "rcx" | "ecx" | "cx" | "cl" | "ch" => return "rcx".into(),
        "rdx" | "edx" | "dx" | "dl" | "dh" => return "rdx".into(),
        "rsi" | "esi" | "si" | "sil" => return "rsi".into(),
        "rdi" | "edi" | "di" | "dil" => return "rdi".into(),
        _ => {}
    }
    // arm64 `w19` is the low half of `x19`; x86 `r12d`, `r12w`, `r12b`.
    if let Some(number) = lower.strip_prefix('w')
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
    {
        return format!("x{number}");
    }
    if let Some(rest) = lower.strip_prefix('r') {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && matches!(&rest[digits..], "" | "d" | "w" | "b") {
            return format!("r{}", &rest[..digits]);
        }
    }
    lower
}

/// x86 8- and 16-bit register names: a write keeps the other bits.
fn is_partial(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "al" | "ah" | "ax" | "bl" | "bh" | "bx" | "cl" | "ch" | "cx" | "dl" | "dh" | "dx"
            | "sil" | "si" | "dil" | "di"
    ) || lower.strip_prefix('r').is_some_and(|rest| {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        digits > 0 && matches!(&rest[digits..], "w" | "b")
    })
}

/// Whether the register (canonical name) may hold a copy of `sp` here.
fn may_hold_copy(ctx: &Context, register: &str) -> bool {
    ctx.copy_regs.contains(register) && ctx.block_copies.get(register) != Some(&None)
}

fn is_callee_saved(register: &str) -> bool {
    matches!(
        register,
        "fp" | "lr" | "rbx" | "r12" | "r13" | "r14" | "r15"
    ) || register
        .strip_prefix('x')
        .and_then(|number| number.parse::<u32>().ok())
        .is_some_and(|number| (19..=28).contains(&number))
}

#[derive(Default)]
struct Context {
    /// Registers read or written so far in the entry block.
    touched: BTreeSet<String>,
    /// Reads and writes of registers, in order, for the restore check.
    log: Vec<(Id, String)>,
    /// Register -> (slot position, id of the save).
    saves: BTreeMap<String, (i64, Id)>,
    /// Frame accesses: (position, width, id).
    accesses: Vec<(i64, u64, Id)>,
    /// Positions of addresses computed from the stack or frame pointer.
    taken: Vec<i64>,
    /// Frame loads: (id, canonical destination, position, width).
    loads: Vec<(Id, String, i64, u64)>,
    sp_events: Vec<(Id, SpEvent)>,
    setup: Option<Id>,
    fp_other_write: bool,
    final_offsets: BTreeMap<usize, i64>,
    /// The stack pointer offset each statement is evaluated at.
    offsets: BTreeMap<Id, i64>,
    /// Registers that are ever assigned a copy of the stack or frame
    /// pointer (or of such a copy, plus or minus a constant).
    copy_regs: BTreeSet<String>,
    /// In the block being walked: the frame position a copy register
    /// holds, or `None` once it holds something else.
    block_copies: BTreeMap<String, Option<i64>>,
    /// A copy register is used in a way the pass cannot place.
    copy_unknown: bool,
}

/// Position of the frame address an expression names, relative to the
/// entry value of the stack pointer.
fn base_position(base: &str, offset: i64, fp: Option<i64>) -> Option<i64> {
    match canon(base).as_str() {
        "sp" => Some(offset),
        "fp" => fp,
        _ => None,
    }
}

fn constant(value: u64) -> Option<i64> {
    i64::try_from(value).ok()
}

fn analyze(function: &IrFunction) -> Option<Vec<FrameElision>> {
    let entry = function
        .blocks
        .iter()
        .position(|block| block.start_address == function.entry_address)?;
    let starts: BTreeSet<u64> = function.blocks.iter().map(|b| b.start_address).collect();
    let mut exits: BTreeSet<usize> = BTreeSet::new();
    for (index, block) in function.blocks.iter().enumerate() {
        match &block.terminator {
            IrTerminator::Return => {
                exits.insert(index);
            }
            IrTerminator::Trap => {}
            IrTerminator::Branch(target) => {
                if *target == function.entry_address {
                    return None;
                }
                if !starts.contains(target) {
                    exits.insert(index);
                }
            }
            IrTerminator::CondBranch {
                taken, fallthrough, ..
            } => {
                for target in [taken, fallthrough] {
                    if *target == function.entry_address || !starts.contains(target) {
                        return None;
                    }
                }
            }
            IrTerminator::WindowEnd | IrTerminator::Unknown { .. } => return None,
        }
        for statement in &block.statements {
            if site_of(statement) == 0 || matches!(statement, IrStatement::Unknown { .. }) {
                return None;
            }
        }
    }
    if exits.is_empty() {
        return None;
    }

    let mut ctx = Context {
        copy_regs: copy_registers(function),
        ..Context::default()
    };
    let (entry_offset, entry_fp) = walk(&mut ctx, function, entry, 0, None, true)?;
    for index in 0..function.blocks.len() {
        if index != entry {
            walk(&mut ctx, function, index, entry_offset, entry_fp, false)?;
        }
    }
    if ctx.setup.is_some() && ctx.fp_other_write {
        return None;
    }

    // The stack pointer moves only as the model allows.
    for (index, _) in function.blocks.iter().enumerate() {
        let events: Vec<SpEvent> = ctx
            .sp_events
            .iter()
            .filter(|(id, _)| id.block == index)
            .map(|(_, event)| *event)
            .collect();
        let is_exit = exits.contains(&index);
        let lowers = |event: &SpEvent| matches!(event, SpEvent::Delta(delta) if *delta < 0);
        if index == entry {
            if is_exit {
                let first_raise = events
                    .iter()
                    .position(|e| !lowers(e))
                    .unwrap_or(events.len());
                if events[first_raise..].iter().any(lowers) {
                    return None;
                }
            } else if !events.iter().all(lowers) {
                return None;
            }
        } else if is_exit {
            if events.iter().any(lowers) {
                return None;
            }
        } else if !events.is_empty() {
            return None;
        }
        if is_exit && ctx.final_offsets.get(&index) != Some(&0) {
            return None;
        }
    }

    // The body offset: where the entry block's lowerings leave the stack
    // pointer. The model allows no raise before the last lowering there.
    let body_offset = ctx
        .offsets
        .iter()
        .filter(|(id, _)| id.block == entry)
        .map(|(_, offset)| *offset)
        .chain(ctx.final_offsets.get(&entry).copied())
        .min()
        .unwrap_or(0);

    // Registers whose save and restore are exact.
    let mut registers: BTreeSet<String> = BTreeSet::new();
    let mut restores: BTreeMap<Id, String> = BTreeMap::new();
    for (register, (slot, save)) in &ctx.saves {
        let mut matched: Vec<Id> = Vec::new();
        let mut exact = true;
        for exit in &exits {
            let found: Vec<Id> = ctx
                .loads
                .iter()
                .filter(|(id, dest, pos, width)| {
                    id.block == *exit && dest == register && pos == slot && *width == 8
                })
                .map(|(id, ..)| *id)
                .collect();
            if found.len() != 1 {
                exact = false;
                break;
            }
            let restore = found[0];
            // The restore comes after the save.
            if restore.block == save.block && restore.index < save.index {
                exact = false;
                break;
            }
            // Nothing touches the register after the restore.
            if ctx
                .log
                .iter()
                .any(|(id, name)| id.block == *exit && id.index > restore.index && name == register)
            {
                exact = false;
                break;
            }
            matched.push(restore);
        }
        if !exact || ctx.copy_unknown {
            continue;
        }
        let overlaps = |start: i64, width: u64| {
            // An access whose width the lift does not know counts as a
            // full register, the safe side.
            let width = if width == 0 { 8 } else { width as i64 };
            start < slot + 8 && *slot < start + width
        };
        let others = ctx
            .accesses
            .iter()
            .any(|(pos, width, id)| overlaps(*pos, *width) && id != save && !matched.contains(id));
        let taken = ctx.taken.iter().any(|pos| overlaps(*pos, 1));
        if others || taken {
            continue;
        }
        registers.insert(register.clone());
        for restore in matched {
            restores.insert(restore, register.clone());
        }
    }

    // Every statement of the function, by instruction.
    let mut sites: BTreeMap<u64, Vec<Id>> = BTreeMap::new();
    for (block, b) in function.blocks.iter().enumerate() {
        for (index, statement) in b.statements.iter().enumerate() {
            sites
                .entry(site_of(statement))
                .or_default()
                .push(Id { block, index });
        }
    }
    let save_of: BTreeMap<Id, String> = ctx
        .saves
        .iter()
        .map(|(register, (_, id))| (*id, register.clone()))
        .collect();
    let sp_event: BTreeMap<Id, SpEvent> = ctx.sp_events.iter().copied().collect();

    let mut frame = true;
    let mut frame_pointer = ctx.setup.is_some();
    let categorize = |id: Id,
                      registers: &BTreeSet<String>,
                      frame: bool,
                      frame_pointer: bool|
     -> Option<Category> {
        if save_of.get(&id).is_some_and(|r| registers.contains(r)) {
            Some(Category::Save)
        } else if restores.get(&id).is_some_and(|r| registers.contains(r)) {
            Some(Category::Restore)
        } else if frame && sp_event.contains_key(&id) {
            Some(Category::Frame)
        } else if frame_pointer && ctx.setup == Some(id) {
            Some(Category::FramePointer)
        } else {
            None
        }
    };
    loop {
        let mut changed = false;
        if frame_pointer && !registers.contains("fp") {
            frame_pointer = false;
            changed = true;
        }
        // The setup stays while a visible statement names the frame
        // pointer: the reader needs `fp = sp + n` to place it.
        if frame_pointer {
            let named = sites.values().flatten().any(|id| {
                ctx.setup != Some(*id)
                    && categorize(*id, &registers, frame, frame_pointer).is_none()
                    && statement_names(&function.blocks[id.block].statements[id.index], "fp")
            }) || function.blocks.iter().any(|block| {
                // A branch condition is a use too (`cbz x29, L`).
                matches!(
                    &block.terminator,
                    IrTerminator::CondBranch {
                        condition: IrCondition::CompareBranch { register, .. },
                        ..
                    } if canon(register) == "fp"
                )
            });
            if named {
                frame_pointer = false;
                changed = true;
            }
        }
        // The stack pointer adjustments fold only if every visible
        // statement that names `sp` sees the body offset.
        if frame {
            let moved = sites.values().flatten().any(|id| {
                categorize(*id, &registers, frame, frame_pointer).is_none()
                    && statement_names(&function.blocks[id.block].statements[id.index], "sp")
                    && ctx.offsets.get(id) != Some(&body_offset)
            });
            if moved {
                frame = false;
                changed = true;
            }
        }
        for ids in sites.values() {
            let categories: Vec<Option<Category>> = ids
                .iter()
                .map(|id| categorize(*id, &registers, frame, frame_pointer))
                .collect();
            let folded = categories.iter().filter(|c| c.is_some()).count();
            if folded == 0 || folded == ids.len() {
                continue;
            }
            for (id, category) in ids.iter().zip(&categories) {
                match category {
                    Some(Category::Save) => {
                        changed |= registers.remove(&save_of[id]);
                    }
                    Some(Category::Restore) => {
                        changed |= registers.remove(&restores[id]);
                    }
                    Some(Category::Frame) => {
                        changed |= std::mem::replace(&mut frame, false);
                    }
                    Some(Category::FramePointer) => {
                        changed |= std::mem::replace(&mut frame_pointer, false);
                    }
                    None => {}
                }
            }
        }
        if !changed {
            break;
        }
    }

    let mut plan = Vec::new();
    for (site, ids) in &sites {
        let categories: Vec<Option<Category>> = ids
            .iter()
            .map(|id| categorize(*id, &registers, frame, frame_pointer))
            .collect();
        if categories.iter().any(|c| c.is_none()) {
            continue;
        }
        let has = |wanted: Category| categories.contains(&Some(wanted));
        let lowers = ids
            .iter()
            .any(|id| matches!(sp_event.get(id), Some(SpEvent::Delta(delta)) if *delta < 0));
        let mut reasons: Vec<&str> = Vec::new();
        if has(Category::Save) {
            reasons.push("callee-saved register save");
        }
        if has(Category::Restore) {
            reasons.push("callee-saved register restore");
        }
        if has(Category::Frame) {
            reasons.push(if lowers {
                "stack frame setup"
            } else {
                "stack frame teardown"
            });
        }
        if has(Category::FramePointer) {
            reasons.push("frame pointer setup");
        }
        plan.push(FrameElision {
            site: *site,
            mnemonic: function.mnemonics.get(site)?.clone(),
            reason: reasons.join(" and "),
            save_restore: has(Category::Save) || has(Category::Restore),
            frame: has(Category::Frame),
            frame_pointer: has(Category::FramePointer),
        });
    }
    Some(plan)
}

/// Walk one block, tracking the stack pointer and the frame pointer
/// relative to the entry stack pointer. `None` when the block does
/// something the model cannot place.
fn walk(
    ctx: &mut Context,
    function: &IrFunction,
    block: usize,
    start_offset: i64,
    start_fp: Option<i64>,
    is_entry: bool,
) -> Option<(i64, Option<i64>)> {
    let mut offset = start_offset;
    let mut fp = start_fp;
    ctx.block_copies.clear();
    for (index, statement) in function.blocks[block].statements.iter().enumerate() {
        let id = Id { block, index };
        ctx.offsets.insert(id, offset);
        match statement {
            IrStatement::Assign {
                destination,
                expression,
                ..
            } => {
                let partial = is_partial(destination);
                let destination = canon(destination);
                if destination == "sp" {
                    let (new_offset, event) = match expression {
                        IrExpr::BinOp { op, lhs, rhs } => {
                            let (
                                IrExpr::Value(IrValue::Register(register)),
                                IrExpr::Value(IrValue::Const(amount)),
                            ) = (&**lhs, &**rhs)
                            else {
                                return None;
                            };
                            let amount = constant(*amount)?;
                            let (position, sign) = match op {
                                IrBinOp::Add => (base_position(register, offset, fp)?, 1),
                                IrBinOp::Sub => (base_position(register, offset, fp)?, -1),
                                _ => return None,
                            };
                            let moved = position.checked_add(sign * amount)?;
                            if canon(register) == "sp" {
                                (moved, SpEvent::Delta(sign * amount))
                            } else {
                                (moved, SpEvent::Set)
                            }
                        }
                        IrExpr::Value(IrValue::Register(register)) if canon(register) == "fp" => {
                            (fp?, SpEvent::Set)
                        }
                        _ => return None,
                    };
                    offset = new_offset;
                    ctx.sp_events.push((id, event));
                    continue;
                }
                if destination == "fp" {
                    let position = match expression {
                        IrExpr::Value(IrValue::Register(register)) if canon(register) == "sp" => {
                            Some(offset)
                        }
                        // x86 `lea rbp, [rsp+n]`.
                        IrExpr::AddrOf { base, displacement } if canon(base) == "sp" => {
                            offset.checked_add(*displacement)
                        }
                        IrExpr::BinOp { op, lhs, rhs } => match (&**lhs, &**rhs, op) {
                            (
                                IrExpr::Value(IrValue::Register(register)),
                                IrExpr::Value(IrValue::Const(amount)),
                                IrBinOp::Add | IrBinOp::Sub,
                            ) if canon(register) == "sp" => {
                                let amount = constant(*amount)?;
                                let signed = if matches!(op, IrBinOp::Add) {
                                    amount
                                } else {
                                    -amount
                                };
                                offset.checked_add(signed)
                            }
                            _ => None,
                        },
                        _ => None,
                    };
                    match position {
                        Some(position) if is_entry && ctx.setup.is_none() => {
                            ctx.setup = Some(id);
                            fp = Some(position);
                            touch(ctx, id, "fp", is_entry);
                        }
                        // A frame pointer set from `sp` anywhere else (another
                        // block, or a second time) is a frame address the
                        // pass does not track.
                        Some(_) => return None,
                        _ => {
                            scan(ctx, id, expression, true, offset, fp, is_entry)?;
                            // The frame pointer set from a copy of `sp` is
                            // a frame address the pass cannot follow.
                            if mentions_copy(ctx, expression) {
                                return None;
                            }
                            ctx.fp_other_write = true;
                            fp = None;
                            touch(ctx, id, "fp", is_entry);
                        }
                    }
                    continue;
                }
                scan(ctx, id, expression, true, offset, fp, is_entry)?;
                let copy = copy_position(ctx, expression, offset, fp);
                if copy.is_none() && mentions_copy(ctx, expression) {
                    ctx.copy_unknown = true;
                }
                if partial && may_hold_copy(ctx, &destination) {
                    ctx.copy_unknown = true;
                } else {
                    ctx.block_copies.insert(destination.clone(), copy);
                }
                touch(ctx, id, &destination, is_entry);
            }
            IrStatement::Load {
                destination,
                address,
                access,
                ..
            } => {
                let partial = is_partial(destination);
                let destination = canon(destination);
                if destination == "sp" {
                    return None;
                }
                let width = u64::from(access.bytes);
                let position = frame_address(ctx, id, address, offset, fp, is_entry, width)?;
                if partial && may_hold_copy(ctx, &destination) {
                    ctx.copy_unknown = true;
                } else {
                    ctx.block_copies.insert(destination.clone(), None);
                }
                if let Some(position) = position {
                    ctx.accesses.push((position, width, id));
                    ctx.loads.push((id, destination.clone(), position, width));
                }
                if destination == "fp" {
                    if position.is_none() {
                        ctx.fp_other_write = true;
                    }
                    fp = None;
                }
                touch(ctx, id, &destination, is_entry);
            }
            IrStatement::Store {
                address,
                value,
                access,
                ..
            } => {
                let width = u64::from(access.bytes);
                let position = frame_address(ctx, id, address, offset, fp, is_entry, width)?;
                if let Some(position) = position {
                    ctx.accesses.push((position, width, id));
                    if is_entry
                        && width == 8
                        && let IrExpr::Value(IrValue::Register(register)) = value
                    {
                        let register = canon(register);
                        if is_callee_saved(&register)
                            && !ctx.touched.contains(&register)
                            && !ctx.saves.contains_key(&register)
                        {
                            ctx.saves.insert(register, (position, id));
                            continue;
                        }
                    }
                }
                scan(ctx, id, value, true, offset, fp, is_entry)?;
            }
            IrStatement::Call { target, .. } => {
                if let IrCallTarget::Register(register) = target {
                    let register = canon(register);
                    if register == "sp" || (register == "fp" && fp.is_some()) {
                        return None;
                    }
                    touch(ctx, id, &register, is_entry);
                }
                if let IrCallTarget::Unknown(text) = target {
                    scan_text(ctx, id, text, fp, is_entry)?;
                }
                touch(ctx, id, "lr", is_entry);
            }
            IrStatement::Unknown { .. } => return None,
        }
    }
    ctx.final_offsets.insert(block, offset);
    Some((offset, fp))
}

fn touch(ctx: &mut Context, id: Id, register: &str, is_entry: bool) {
    if is_entry {
        ctx.touched.insert(register.to_string());
    }
    ctx.log.push((id, register.to_string()));
}

/// The frame position a memory address names: `Some(Some(p))` for a
/// stack or frame slot, `Some(None)` for any other address (its registers
/// are recorded as read), `None` when the address uses the stack or frame
/// pointer in a way the model cannot place.
fn frame_address(
    ctx: &mut Context,
    id: Id,
    address: &IrExpr,
    offset: i64,
    fp: Option<i64>,
    is_entry: bool,
    width: u64,
) -> Option<Option<i64>> {
    match address {
        IrExpr::AddrOf { base, displacement } => match base_position(base, offset, fp) {
            Some(position) => Some(Some(position.checked_add(*displacement)?)),
            None => {
                let base = canon(base);
                if base == "sp" {
                    return None;
                }
                // A dereference through a copy of the stack or frame
                // pointer: an access of that slot when it is known.
                if ctx.copy_regs.contains(&base) {
                    match ctx.block_copies.get(&base) {
                        Some(Some(position)) => {
                            let slot = position.checked_add(*displacement)?;
                            ctx.accesses.push((slot, width.max(8), id));
                        }
                        Some(None) => {}
                        None => ctx.copy_unknown = true,
                    }
                }
                touch(ctx, id, &base, is_entry);
                Some(None)
            }
        },
        other => {
            scan(ctx, id, other, false, offset, fp, is_entry)?;
            Some(None)
        }
    }
}

/// Record the registers an expression reads. A frame address computed
/// at the top of an assignment (`x0 = sp + 16`) is recorded as taken.
/// `None` when the stack or frame pointer is used in any other way.
fn scan(
    ctx: &mut Context,
    id: Id,
    expression: &IrExpr,
    top: bool,
    offset: i64,
    fp: Option<i64>,
    is_entry: bool,
) -> Option<()> {
    let frame = |register: &str| base_position(register, offset, fp);
    let is_frame_register = |register: &str| {
        let register = canon(register);
        register == "sp" || (register == "fp" && fp.is_some())
    };
    match expression {
        IrExpr::Value(IrValue::Register(register)) => {
            if is_frame_register(register) {
                if !top {
                    return None;
                }
                ctx.taken.push(frame(register)?);
            } else {
                touch(ctx, id, &canon(register), is_entry);
            }
        }
        IrExpr::Value(IrValue::Unknown(text)) => scan_text(ctx, id, text, fp, is_entry)?,
        IrExpr::Value(_) => {}
        IrExpr::BinOp { op, lhs, rhs } => {
            if let (
                true,
                IrExpr::Value(IrValue::Register(register)),
                IrExpr::Value(IrValue::Const(amount)),
                IrBinOp::Add | IrBinOp::Sub,
            ) = (top, &**lhs, &**rhs, op)
                && is_frame_register(register)
            {
                let amount = constant(*amount)?;
                let signed = if matches!(op, IrBinOp::Add) {
                    amount
                } else {
                    -amount
                };
                ctx.taken.push(frame(register)?.checked_add(signed)?);
                return Some(());
            }
            scan(ctx, id, lhs, false, offset, fp, is_entry)?;
            scan(ctx, id, rhs, false, offset, fp, is_entry)?;
        }
        IrExpr::Select {
            taken, not_taken, ..
        } => {
            scan(ctx, id, taken, false, offset, fp, is_entry)?;
            scan(ctx, id, not_taken, false, offset, fp, is_entry)?;
        }
        IrExpr::AddrOf { base, displacement } => {
            if is_frame_register(base) {
                ctx.taken.push(frame(base)?.checked_add(*displacement)?);
            } else {
                touch(ctx, id, &canon(base), is_entry);
            }
        }
        IrExpr::IndexedAddr { base, index, .. } => {
            if is_frame_register(base) || is_frame_register(index) {
                return None;
            }
            for register in [canon(base), canon(index)] {
                if ctx.copy_regs.contains(&register)
                    && ctx.block_copies.get(&register) != Some(&None)
                {
                    ctx.copy_unknown = true;
                }
            }
            touch(ctx, id, &canon(base), is_entry);
            touch(ctx, id, &canon(index), is_entry);
        }
        IrExpr::SegmentAddr { .. } => {}
    }
    Some(())
}

/// Opaque operand text (`[sp, #0x10]`, `[rbp, #0x10]`): the lifter keeps
/// a memory operand of an arithmetic instruction, or the target of an
/// indirect call, as text. The model cannot place a stack or frame slot
/// named there, so the function is not placeable (`None`) and nothing
/// folds. Any other register the text names is recorded as read.
fn scan_text(ctx: &mut Context, id: Id, text: &str, fp: Option<i64>, is_entry: bool) -> Option<()> {
    for name in text_registers(text) {
        if name == "sp" || (name == "fp" && fp.is_some()) {
            return None;
        }
        // A register that holds a copy of `sp` reads whatever slot the
        // text places; the pass cannot say which, so it keeps the saves.
        if ctx.copy_regs.contains(&name) && ctx.block_copies.get(&name) != Some(&None) {
            ctx.copy_unknown = true;
        }
        touch(ctx, id, &name, is_entry);
    }
    Some(())
}

/// The canonical names of the register-like words in operand text.
fn text_registers(text: &str) -> Vec<String> {
    // `objc:<import name>` is a call to an import, not an operand: a
    // selector such as `fp:` is not the frame pointer.
    if text.starts_with("objc:") {
        return Vec::new();
    }
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|word| word.starts_with(|c: char| c.is_ascii_alphabetic()))
        .map(canon)
        .collect()
}

/// The registers that are ever assigned the stack or frame pointer, or a
/// register that holds one, plus or minus a constant.
fn copy_registers(function: &IrFunction) -> BTreeSet<String> {
    let mut copies: BTreeSet<String> = BTreeSet::new();
    loop {
        let before = copies.len();
        for statement in function.blocks.iter().flat_map(|b| &b.statements) {
            let IrStatement::Assign {
                destination,
                expression,
                ..
            } = statement
            else {
                continue;
            };
            let destination = canon(destination);
            if destination == "sp" || destination == "fp" {
                continue;
            }
            let source = match expression {
                IrExpr::Value(IrValue::Register(register)) => Some(register),
                IrExpr::BinOp {
                    op: IrBinOp::Add | IrBinOp::Sub,
                    lhs,
                    rhs,
                } => match (&**lhs, &**rhs) {
                    (
                        IrExpr::Value(IrValue::Register(register)),
                        IrExpr::Value(IrValue::Const(_)),
                    ) => Some(register),
                    _ => None,
                },
                // x86 `lea rax, [rsp+8]` is an address of the stack
                // pointer plus a constant, as `add x0, sp, #8` is.
                IrExpr::AddrOf { base, .. } => Some(base),
                _ => None,
            };
            if let Some(register) = source {
                let register = canon(register);
                if register == "sp" || register == "fp" || copies.contains(&register) {
                    copies.insert(destination);
                }
            }
        }
        if copies.len() == before {
            return copies;
        }
    }
}

/// The frame position an assigned expression holds: a copy of the stack
/// or frame pointer, or of a known copy, plus or minus a constant.
fn copy_position(ctx: &Context, expression: &IrExpr, offset: i64, fp: Option<i64>) -> Option<i64> {
    let held = |register: &str| match canon(register).as_str() {
        "sp" => Some(offset),
        "fp" => fp,
        other => ctx.block_copies.get(other).copied().flatten(),
    };
    match expression {
        IrExpr::Value(IrValue::Register(register)) => held(register),
        IrExpr::AddrOf { base, displacement } => held(base)?.checked_add(*displacement),
        IrExpr::BinOp { op, lhs, rhs } => match (&**lhs, &**rhs, op) {
            (
                IrExpr::Value(IrValue::Register(register)),
                IrExpr::Value(IrValue::Const(amount)),
                IrBinOp::Add | IrBinOp::Sub,
            ) => {
                let amount = constant(*amount)?;
                let signed = if matches!(op, IrBinOp::Add) {
                    amount
                } else {
                    -amount
                };
                held(register)?.checked_add(signed)
            }
            _ => None,
        },
        _ => None,
    }
}

/// Whether an expression reads a register that may hold a copy of the
/// stack or frame pointer.
fn mentions_copy(ctx: &Context, expression: &IrExpr) -> bool {
    let may_hold = |register: &str| {
        let register = canon(register);
        ctx.copy_regs.contains(&register) && ctx.block_copies.get(&register) != Some(&None)
    };
    match expression {
        IrExpr::Value(IrValue::Register(register)) => may_hold(register),
        IrExpr::Value(_) | IrExpr::SegmentAddr { .. } => false,
        IrExpr::BinOp { lhs, rhs, .. } => mentions_copy(ctx, lhs) || mentions_copy(ctx, rhs),
        IrExpr::Select {
            taken, not_taken, ..
        } => mentions_copy(ctx, taken) || mentions_copy(ctx, not_taken),
        IrExpr::AddrOf { base, .. } => may_hold(base),
        IrExpr::IndexedAddr { base, index, .. } => may_hold(base) || may_hold(index),
    }
}

/// Whether a statement names the register (by canonical name) anywhere.
fn statement_names(statement: &IrStatement, register: &str) -> bool {
    fn in_expr(expression: &IrExpr, register: &str) -> bool {
        match expression {
            IrExpr::Value(IrValue::Register(name)) => canon(name) == register,
            IrExpr::Value(IrValue::Unknown(text)) => {
                text_registers(text).iter().any(|n| n == register)
            }
            IrExpr::Value(_) | IrExpr::SegmentAddr { .. } => false,
            IrExpr::BinOp { lhs, rhs, .. } => in_expr(lhs, register) || in_expr(rhs, register),
            IrExpr::Select {
                taken, not_taken, ..
            } => in_expr(taken, register) || in_expr(not_taken, register),
            IrExpr::AddrOf { base, .. } => canon(base) == register,
            IrExpr::IndexedAddr { base, index, .. } => {
                canon(base) == register || canon(index) == register
            }
        }
    }
    match statement {
        IrStatement::Assign {
            destination,
            expression,
            ..
        } => canon(destination) == register || in_expr(expression, register),
        IrStatement::Load {
            destination,
            address,
            ..
        } => canon(destination) == register || in_expr(address, register),
        IrStatement::Store { address, value, .. } => {
            in_expr(address, register) || in_expr(value, register)
        }
        IrStatement::Call {
            target: IrCallTarget::Register(name),
            ..
        } => canon(name) == register,
        IrStatement::Call {
            target: IrCallTarget::Unknown(text),
            ..
        } => text_registers(text).iter().any(|name| name == register),
        IrStatement::Call { .. } | IrStatement::Unknown { .. } => false,
    }
}
