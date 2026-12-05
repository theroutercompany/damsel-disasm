//! Block simplifier: the pseudocode shows the value, not the machine's
//! steps (`x9 = 0x100004000; x9 = x9 + 0x48;` is `x9 = 0x100004048;`).
//!
//! One segment at a time, forward, with what is known about the registers
//! at each point: a register holds a constant, or holds a copy of another
//! register as it was. A segment is a maximal run of the instructions of a
//! lifted block that no branch or call enters: the lifter closes a block
//! only at a terminator, so a branch or call target can lie inside one,
//! and what the code above such a target did does not hold when the
//! branch or call arrives.
//!
//! An entry is the first instruction of a block, every instruction that
//! is the target of a terminator of the function (both arms of a
//! conditional branch) and every instruction that a direct call of the
//! function names (the code there runs with the registers as the caller
//! left them; a call through a register or memory is taken to go to
//! another function). At an entry everything is dropped: no constant, no
//! copy, no pending removal and no provenance crosses it. When some
//! terminator of the function has targets that are not listed (an
//! indirect branch: arm64 `br`, x86 `jmp` through a register or memory, a
//! jump table, or any other `Unknown` terminator) any instruction may be
//! entered, so every instruction is an entry and the pass works only
//! within the statements of one instruction (`ldp`, `push`, a compare
//! that writes flags and a register). A statement with no site (IR stored
//! before sites were recorded) cannot be told from its neighbours: it is an
//! entry too.
//!
//! The pass
//!
//! - folds an expression whose operands are all constant, through
//!   [`IrBinOp::eval`], the code the emulator runs;
//! - replaces a read of a register by the constant it holds, and a read of
//!   a copy by the register it copies, in the right side of an assignment
//!   and in the address and value of a store and the address of a load
//!   (a copy goes into a plain read only: never into an address; and a
//!   register that a type binding names is never replaced in an address,
//!   so the binding still reads `x19->count`);
//! - removes an assignment that a later statement of the same segment
//!   overwrites with nothing reading the register in between.
//!
//! The result is plain IR, so the emulator runs it. What each kind of
//! statement does to the knowledge, and to the statements around it:
//!
//! | statement | knowledge | removable |
//! |-----------|-----------|-----------|
//! | `Assign` to a general register | the register (every name of it) is forgotten, then learned when the value is a constant (a write of 32 or 64 bits) or a same-width copy (a write of the whole register) | yes, when overwritten (below) |
//! | `Assign` to `flags` | nothing changes; the statement is never read through, rewritten or removed | no |
//! | `Assign` to the stack pointer, a vector register, a lift temporary, any other name | nothing is ever known about it | no |
//! | `Assign` to `xzr`/`wzr` | nothing | no |
//! | `Load` | the destination is forgotten; the address is rewritten; the load is never moved, copied or removed | no |
//! | `Store` | address and value are rewritten; registers are not memory, so nothing is forgotten | no |
//! | `Call` | everything is forgotten; the statement is untouched | no |
//! | `Unknown` | everything is forgotten | no |
//! | elided marker | passes through untouched | no |
//!
//! A write of 16 or 8 bits (`ax`, `al`, `ah`, `r8w`, `r8b`) forgets the
//! whole register and teaches nothing. A 32-bit write (`w0`, `eax`,
//! `r8d`) clears the upper half, so `w0 = 5` leaves `x0` known to be 5.
//! Reading `w0` is the low 32 bits of what `x0` is known to hold.
//! An expression the pass does not read (`Select`, an operand without
//! semantics) is left as it is, and counts as a read of everything.
//!
//! `Asr` and `Sdiv` read the width of their left operand from its register
//! name, so nothing is put into either operand: the statement either folds
//! to a constant as a whole or is left as it was. A shift (`Shl`, `Shr`)
//! reads its width from a register on the left in the same way: that
//! register is never replaced, the count may be.
//!
//! An assignment is removed only when a later write of the same register
//! covers every bit it wrote, and no statement in between reads any name of
//! the register, calls, or is unknown; the end of the segment and its
//! terminator count as reads. The instruction of a removed assignment is
//! named by the statements that took its value (or, when none did, by the
//! statement that overwrote it), so no instruction loses its line.

use crate::ir::{
    IrBlock, IrExpr, IrFunction, IrStatement, IrValue, address_value, elided_instruction,
    indexed_address_value,
};
use crate::registers::{Register, View, classify};
use std::collections::{BTreeMap, BTreeSet};

/// A simplified function and where its statements come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Simplified {
    /// The function with each block's statements simplified. Blocks, their
    /// order, terminators and sites are those of the lifted function.
    pub function: IrFunction,
    /// For a statement of the result that stands for more than its own
    /// instruction: the other instructions it stands for, sorted and
    /// without its own. Keyed by the position of the block in the function
    /// and the position of the statement in the simplified block.
    pub absorbed: BTreeMap<(usize, usize), Vec<u64>>,
    /// Where each segment starts: the position of the block in the
    /// function, the address of the instruction that starts the segment and
    /// the position in the simplified block of its first statement. A
    /// machine that enters at the address continues from that statement.
    pub segment_starts: Vec<(usize, u64, usize)>,
}

/// Simplify every block of `function`. `bound` holds the lowercase names of
/// the registers a type binding is declared on: none of them is replaced in
/// an address.
pub fn simplify(function: &IrFunction, bound: &BTreeSet<String>) -> Simplified {
    let mut result = function.clone();
    let mut absorbed = BTreeMap::new();
    let mut segment_starts = Vec::new();
    let entries = function.branch_entries();
    let bound: BTreeSet<String> = bound
        .iter()
        .flat_map(|name| {
            let canonical = match classify(name) {
                Register::View(view) => Some(view.canonical),
                _ => None,
            };
            [Some(name.to_ascii_lowercase()), canonical]
        })
        .flatten()
        .collect();
    for (index, block) in function.blocks.iter().enumerate() {
        let (statements, extra, starts) = simplify_block(block, entries.as_ref(), &bound);
        result.blocks[index].statements = statements;
        for (position, addresses) in extra {
            absorbed.insert((index, position), addresses);
        }
        segment_starts.extend(
            starts
                .into_iter()
                .map(|(address, position)| (index, address, position)),
        );
    }
    Simplified {
        function: result,
        absorbed,
        segment_starts,
    }
}

/// What is known of one register: its whole 64 bits, and the statement
/// (index in the output) that made it known.
#[derive(Default)]
struct Known {
    consts: BTreeMap<String, (u64, Option<usize>)>,
    /// Destination name (exactly as written) to the register it copies.
    copies: BTreeMap<String, (String, Option<usize>)>,
}

impl Known {
    fn forget(&mut self, canonical: &str) {
        self.consts.remove(canonical);
        self.copies.retain(|destination, (source, _)| {
            let canonical_of = |name: &str| match classify(name) {
                Register::View(view) => Some(view.canonical),
                _ => None,
            };
            canonical_of(destination).as_deref() != Some(canonical)
                && canonical_of(source).as_deref() != Some(canonical)
        });
    }

    fn forget_all(&mut self) {
        self.consts.clear();
        self.copies.clear();
    }
}

/// An output statement under construction.
struct Entry {
    statement: IrStatement,
    absorbed: Vec<u64>,
    /// Output statements that took a value this one defined.
    consumers: Vec<usize>,
    removed: bool,
    /// The address of the instruction this statement starts a segment for.
    starts_segment: Option<u64>,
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

type Simplest = (
    Vec<IrStatement>,
    BTreeMap<usize, Vec<u64>>,
    Vec<(u64, usize)>,
);

fn simplify_block(
    block: &IrBlock,
    branch_entries: Option<&BTreeSet<u64>>,
    bound: &BTreeSet<String>,
) -> Simplest {
    let mut known = Known::default();
    let mut entries: Vec<Entry> = Vec::with_capacity(block.statements.len());
    let mut previous_site = None;
    for statement in &block.statements {
        let index = entries.len();
        let mut used = Vec::new();
        // The first statement of an instruction that a branch or a direct
        // call enters (or of any instruction, when the branches are not all
        // listed) starts a segment; so does the first of the block. A statement with no site
        // cannot be told from its neighbours: it is an entry itself.
        let site = site_of(statement);
        let starts_segment = (index == 0
            || site == 0
            || (previous_site != Some(site)
                && branch_entries.is_none_or(|entries| entries.contains(&site))))
        .then_some(site);
        previous_site = Some(site);
        if starts_segment.is_some() {
            known.forget_all();
        }
        let statement = match statement {
            _ if elided_instruction(statement).is_some() => statement.clone(),
            IrStatement::Assign {
                destination,
                expression,
                site,
            } if destination == "flags" => IrStatement::Assign {
                destination: destination.clone(),
                expression: expression.clone(),
                site: *site,
            },
            IrStatement::Assign {
                destination,
                expression,
                site,
            } => {
                let view = match classify(destination) {
                    Register::View(view) if view.tracked => Some(view),
                    _ => None,
                };
                let rewritten = rewrite(expression, &known, &mut used);
                let expression = match (rewritten, &view) {
                    (Some(IrExpr::Value(IrValue::Const(value))), Some(view)) => {
                        // What the write leaves in the register.
                        IrExpr::Value(IrValue::Const(value & view.mask()))
                    }
                    (Some(expression), _) => expression,
                    (None, _) => expression.clone(),
                };
                if let Some(view) = view {
                    known.forget(&view.canonical);
                    learn(&mut known, destination, &view, &expression, index);
                }
                IrStatement::Assign {
                    destination: destination.clone(),
                    expression,
                    site: *site,
                }
            }
            IrStatement::Load {
                destination,
                address,
                access,
                site,
            } => {
                let address = rewrite_address(address, &known, &mut used, bound);
                if let Register::View(view) = classify(destination) {
                    known.forget(&view.canonical);
                }
                IrStatement::Load {
                    destination: destination.clone(),
                    address,
                    access: *access,
                    site: *site,
                }
            }
            IrStatement::Store {
                address,
                value,
                access,
                site,
            } => IrStatement::Store {
                address: rewrite_address(address, &known, &mut used, bound),
                value: rewrite(value, &known, &mut used).unwrap_or_else(|| value.clone()),
                access: *access,
                site: *site,
            },
            IrStatement::Call { .. } | IrStatement::Unknown { .. } => {
                known.forget_all();
                statement.clone()
            }
        };
        for origin in used {
            if !entries[origin].consumers.contains(&index) {
                entries[origin].consumers.push(index);
            }
        }
        entries.push(Entry {
            statement,
            absorbed: Vec::new(),
            consumers: Vec::new(),
            removed: false,
            starts_segment,
        });
    }
    remove_overwritten(&mut entries);
    let mut statements = Vec::new();
    let mut absorbed = BTreeMap::new();
    let mut starts = Vec::new();
    for entry in entries {
        if let Some(address) = entry.starts_segment {
            starts.push((address, statements.len()));
        }
        if entry.removed {
            continue;
        }
        if !entry.absorbed.is_empty() {
            let own = site_of(&entry.statement);
            let mut addresses: Vec<u64> = entry.absorbed;
            addresses.retain(|address| *address != own);
            addresses.sort_unstable();
            addresses.dedup();
            if !addresses.is_empty() {
                absorbed.insert(statements.len(), addresses);
            }
        }
        statements.push(entry.statement);
    }
    (statements, absorbed, starts)
}

/// Record what the assignment of `expression` to `destination` made known.
fn learn(known: &mut Known, destination: &str, view: &View, expression: &IrExpr, index: usize) {
    let whole = view.bits == 64 || view.zero_extends;
    match expression {
        IrExpr::Value(IrValue::Const(value)) if whole => {
            known
                .consts
                .insert(view.canonical.clone(), (*value & view.mask(), Some(index)));
        }
        IrExpr::Value(IrValue::Register(source)) if view.bits == 64 && !view.zero_extends => {
            // A copy of a register of the same width, as another name.
            if let Register::View(from) = classify(source)
                && from.tracked
                && from.bits == view.bits
                && from.shift == 0
                && from.canonical != view.canonical
            {
                known
                    .copies
                    .insert(destination.to_string(), (source.clone(), Some(index)));
            }
        }
        IrExpr::Value(IrValue::Register(source)) if view.bits == 32 && view.zero_extends => {
            if let Register::View(from) = classify(source)
                && from.tracked
                && from.bits == 32
                && from.zero_extends
                && from.canonical != view.canonical
            {
                known
                    .copies
                    .insert(destination.to_string(), (source.clone(), Some(index)));
            }
        }
        _ => {}
    }
}

/// The value a read of `name` sees, when it is known, and the statement
/// that made it known.
fn known_value(name: &str, known: &Known) -> Option<(u64, Option<usize>)> {
    match classify(name) {
        Register::Zero => Some((0, None)),
        Register::View(view) if view.tracked => known
            .consts
            .get(&view.canonical)
            .map(|(full, origin)| (view.extract(*full), *origin)),
        _ => None,
    }
}

/// The whole expression as a constant, when every operand is known. The
/// statements that made the operands known go into `used`.
fn constant_value(expression: &IrExpr, known: &Known, used: &mut Vec<usize>) -> Option<u64> {
    let mark = used.len();
    let value = match expression {
        IrExpr::Value(IrValue::Const(value)) => Some(*value),
        IrExpr::Value(IrValue::Register(register)) => {
            known_value(register, known).map(|(value, origin)| {
                used.extend(origin);
                value
            })
        }
        IrExpr::Value(IrValue::Unknown(_)) => None,
        IrExpr::BinOp { op, lhs, rhs } => {
            let left = constant_value(lhs, known, used);
            let right = left.and_then(|_| constant_value(rhs, known, used));
            left.zip(right)
                .map(|(left, right)| op.eval(lhs, left, right))
        }
        IrExpr::AddrOf { base, displacement } => known_value(base, known).map(|(value, origin)| {
            used.extend(origin);
            address_value(value, *displacement)
        }),
        IrExpr::IndexedAddr {
            base,
            index,
            scale,
            displacement,
        } => {
            let base = known_value(base, known);
            let index = known_value(index, known);
            base.zip(index).map(|((base, a), (index, b))| {
                used.extend(a);
                used.extend(b);
                indexed_address_value(base, index, *scale, *displacement)
            })
        }
        IrExpr::Select { .. } | IrExpr::SegmentAddr { .. } => None,
    };
    if value.is_none() {
        used.truncate(mark);
    }
    value
}

/// `expression` with known constants and copies put in, or `None` when
/// nothing changes.
fn rewrite(expression: &IrExpr, known: &Known, used: &mut Vec<usize>) -> Option<IrExpr> {
    if !matches!(expression, IrExpr::Value(IrValue::Const(_)))
        && let Some(value) = constant_value(expression, known, used)
    {
        return Some(IrExpr::Value(IrValue::Const(value)));
    }
    match expression {
        IrExpr::Value(IrValue::Register(register)) => {
            if let Some((value, origin)) = known_value(register, known) {
                used.extend(origin);
                return Some(IrExpr::Value(IrValue::Const(value)));
            }
            let (source, origin) = known.copies.get(register)?;
            // The source must still be the register that was copied.
            used.extend(*origin);
            Some(IrExpr::Value(IrValue::Register(source.clone())))
        }
        // The signed operators read the width of the left operand from its
        // register name, and a count or divisor is read at that width: they
        // fold as a whole (above) or stay as they are.
        IrExpr::BinOp {
            op: crate::ir::IrBinOp::Asr | crate::ir::IrBinOp::Sdiv,
            ..
        } => None,
        IrExpr::BinOp { op, lhs, rhs } => {
            // A shift takes its count mod the width of a register on its
            // left: that register stays (the count may be replaced).
            let keeps_left = matches!(op, crate::ir::IrBinOp::Shl | crate::ir::IrBinOp::Shr)
                && matches!(**lhs, IrExpr::Value(IrValue::Register(_)));
            let new_left = if keeps_left {
                None
            } else {
                rewrite(lhs, known, used)
            };
            let new_right = rewrite(rhs, known, used);
            if new_left.is_none() && new_right.is_none() {
                return None;
            }
            Some(IrExpr::BinOp {
                op: *op,
                lhs: Box::new(new_left.unwrap_or_else(|| (**lhs).clone())),
                rhs: Box::new(new_right.unwrap_or_else(|| (**rhs).clone())),
            })
        }
        _ => None,
    }
}

/// An address: constant when its registers are known, else as it was. A
/// copy never goes into an address, and nothing goes into one that names a
/// register a type binding is declared on.
fn rewrite_address(
    address: &IrExpr,
    known: &Known,
    used: &mut Vec<usize>,
    bound: &BTreeSet<String>,
) -> IrExpr {
    if names_bound(address, bound) {
        return address.clone();
    }
    match address {
        IrExpr::AddrOf { .. } | IrExpr::IndexedAddr { .. } => constant_value(address, known, used)
            .map_or_else(
                || address.clone(),
                |value| IrExpr::Value(IrValue::Const(value)),
            ),
        other => rewrite(other, known, used).unwrap_or_else(|| other.clone()),
    }
}

/// Whether `expression` reads a register that is in `bound` (by its own
/// name or as a view of the register named there).
fn names_bound(expression: &IrExpr, bound: &BTreeSet<String>) -> bool {
    if bound.is_empty() {
        return false;
    }
    let is_bound = |name: &str| {
        bound.contains(&name.to_ascii_lowercase())
            || matches!(classify(name), Register::View(view) if bound.contains(&view.canonical))
    };
    match expression {
        IrExpr::Value(IrValue::Register(name)) => is_bound(name),
        IrExpr::AddrOf { base, .. } => is_bound(base),
        IrExpr::IndexedAddr { base, index, .. } => is_bound(base) || is_bound(index),
        IrExpr::BinOp { lhs, rhs, .. } => names_bound(lhs, bound) || names_bound(rhs, bound),
        _ => false,
    }
}

/// Whether the statement may read a bit of the register `canonical`.
/// Anything it does not spell out counts as a read.
fn may_read(statement: &IrStatement, canonical: &str) -> bool {
    fn expression_reads(expression: &IrExpr, canonical: &str) -> bool {
        let names = |names: &[&str]| {
            names.iter().any(|name| {
                matches!(classify(name), Register::View(view) if view.canonical == canonical)
            })
        };
        match expression {
            IrExpr::Value(IrValue::Const(_)) => false,
            IrExpr::Value(IrValue::Register(register)) => names(&[register]),
            // An operand without semantics may name any register.
            IrExpr::Value(IrValue::Unknown(_)) | IrExpr::Select { .. } => true,
            IrExpr::BinOp { lhs, rhs, .. } => {
                expression_reads(lhs, canonical) || expression_reads(rhs, canonical)
            }
            IrExpr::AddrOf { base, .. } => names(&[base]),
            IrExpr::IndexedAddr { base, index, .. } => names(&[base, index]),
            IrExpr::SegmentAddr { .. } => false,
        }
    }
    match statement {
        IrStatement::Assign { expression, .. } => expression_reads(expression, canonical),
        IrStatement::Load { address, .. } => expression_reads(address, canonical),
        IrStatement::Store { address, value, .. } => {
            expression_reads(address, canonical) || expression_reads(value, canonical)
        }
        IrStatement::Call { .. } | IrStatement::Unknown { .. } => true,
    }
}

/// Take out each assignment that a later statement overwrites before
/// anything reads it.
fn remove_overwritten(entries: &mut [Entry]) {
    for index in 0..entries.len() {
        let IrStatement::Assign {
            destination, site, ..
        } = &entries[index].statement
        else {
            continue;
        };
        if entries[index].removed
            || destination == "flags"
            || *site == 0
            || elided_instruction(&entries[index].statement).is_some()
        {
            continue;
        }
        let Register::View(written) = classify(destination) else {
            continue;
        };
        if !written.tracked {
            continue;
        }
        let site = *site;
        let mut overwriter = None;
        for (later, entry) in entries.iter().enumerate().skip(index + 1) {
            // A branch may arrive here: what is above is not what runs.
            if entry.starts_segment.is_some() {
                break;
            }
            if entry.removed || elided_instruction(&entry.statement).is_some() {
                continue;
            }
            if may_read(&entry.statement, &written.canonical) {
                break;
            }
            let destination = match &entry.statement {
                IrStatement::Assign { destination, .. } | IrStatement::Load { destination, .. } => {
                    destination
                }
                _ => continue,
            };
            if let Register::View(next) = classify(destination)
                && next.write_covers(&written)
            {
                overwriter = Some(later);
                break;
            }
        }
        let Some(overwriter) = overwriter else {
            continue;
        };
        let mut names = std::mem::take(&mut entries[index].absorbed);
        names.push(site);
        let takers = if entries[index].consumers.is_empty() {
            vec![overwriter]
        } else {
            entries[index].consumers.clone()
        };
        for taker in takers {
            entries[taker].absorbed.extend(names.iter().copied());
        }
        entries[index].removed = true;
    }
}
