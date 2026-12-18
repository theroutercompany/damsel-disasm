//! D5 pseudocode renderer v1 (Wave 6; strategy §Pseudocode Renderer).
//!
//! Line model: every line carries the addresses of the instructions it
//! stands for, in address order, and the start of the block it belongs
//! to. A statement line names the instruction its statement was lifted
//! from (one instruction can give several lines); a line that ends a
//! block (`goto`, `if (...) { goto ... }`, `return;`, `trap;`) names the
//! instruction that ends it. The statements are those of the simplified
//! blocks (`simplify.rs`): a line whose statement took the value of
//! instructions that no longer have a line of their own (a definition
//! that a later one overwrote) names them too, so each source address
//! list is the line's own instruction and those, in address order and
//! without repeats. Its id is made from the first of them like any other
//! line's: `x9 = 0x4048;` from `adrp` at 0x1000 and `add` at 0x1004 is
//! `<entry>.1000.stmt.0`. IR stored before sites were recorded has no
//! such addresses, and its lines name the block start. Structural lines
//! follow one rule:
//!
//! - the signature line: the entry of the function; the closing `}` of
//!   the function: no address;
//! - a label `L_x:`: the start of the block it labels;
//! - `if (...) {` of an if/else: the conditional branch;
//! - `} else {` and `}` of an if/else: the jumps that end the then arm and
//!   the else arm (the arms' jumps to the merge block have no line of their
//!   own); each belongs to the block of the arm whose jump it names (the
//!   condition block when no jump is recorded);
//! - the `goto` printed after an if/else when the merge block is not next:
//!   the conditional branch;
//! - `do {`: the branch of the `} while (...);` that closes the loop.
//!
//! Instructions without a line are listed in `Pseudocode::elided`. The
//! exact callee-saved save/restore pairs and the frame setup and teardown
//! around them (`frame_elision.rs`) are among them; one `// elided: ...`
//! line under the signature stands for those and names their addresses. Control
//! flow renders in honest goto form until D4 structuring lands; `Unknown`
//! statements render as visible comments, never fabricated arithmetic.

use crate::ir::{
    CallOrigin, IrCallTarget, IrExpr, IrFunction, IrStatement, IrTerminator, IrValue, MemAccess,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PseudocodeLine {
    /// Stable id of the line, unique within its function.
    #[serde(default)]
    pub id: String,
    /// What the line is: `signature`, `stmt`, `branch`, `if`, `else`,
    /// `close`, `do`, `while`, `goto`, `return`, `trap`, `unknown-end`,
    /// `elided` (the fold line of the frame boilerplate, see below), `label`
    /// or `end` (`end-of-window` is never printed).
    #[serde(default)]
    pub kind: String,
    /// Start of the block the line belongs to; `None` for the signature
    /// and the closing line of the function.
    #[serde(default)]
    pub block_address: Option<u64>,
    pub indent: usize,
    pub text: String,
    /// The instructions this line stands for, in address order. The fold
    /// line (kind `elided`, DEC-F08) is a navigation line: it names the
    /// folded frame instructions, which are also listed in
    /// `Pseudocode::elided` (the entries whose reason is a frame reason)
    /// and are on no body line. A consumer that wants the instructions
    /// that have a body line skips lines of kind `elided`. The `(N
    /// instructions)` in its text is the number of addresses it names.
    pub source_addresses: Vec<u64>,
    /// Warnings (unknown semantics, unresolved targets).
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pseudocode {
    pub function: String,
    pub name: Option<String>,
    pub lines: Vec<PseudocodeLine>,
    /// Instructions left out of the body because they have no effect on
    /// it, in address order.
    #[serde(default)]
    pub elided: Vec<ElidedInstruction>,
}

/// An instruction that has no line in the pseudocode body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElidedInstruction {
    pub address: u64,
    pub mnemonic: String,
    /// Why it has no line: `pointer authentication`, `branch target
    /// marker`, `no operation`, `no modelled effect`, or for the frame
    /// boilerplate that the fold line stands for (DEC-F08) `callee-saved
    /// register save`, `callee-saved register restore`, `stack frame
    /// setup`, `stack frame teardown` and `frame pointer setup`, joined
    /// with ` and ` when one instruction is several.
    pub reason: String,
}

fn elided_instructions(
    function: &IrFunction,
    frame: &[crate::frame_elision::FrameElision],
) -> Vec<ElidedInstruction> {
    let mut elided: Vec<ElidedInstruction> = function
        .blocks
        .iter()
        .flat_map(|block| &block.statements)
        .filter_map(crate::ir::elided_instruction)
        .map(|(mnemonic, address)| ElidedInstruction {
            address,
            mnemonic: mnemonic.to_string(),
            reason: match frame.iter().find(|entry| entry.site == address) {
                Some(entry) => entry.reason.clone(),
                None => match mnemonic {
                    "bti" | "endbr64" => "branch target marker",
                    "nop" => "no operation",
                    m if m.starts_with("pac") || m.starts_with("aut") => "pointer authentication",
                    _ => "no modelled effect",
                }
                .to_string(),
            },
        })
        .collect();
    elided.sort_by_key(|entry| entry.address);
    elided
}

thread_local! {
    static OBJC_CONTEXT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

thread_local! {
    static TYPE_HINTS: std::cell::RefCell<Option<TypeHints>> =
        const { std::cell::RefCell::new(None) };
}

/// A declared struct field available to the renderer (plan feature 7,
/// slice 2): offset → name, supplied by the type system's bindings.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StructFieldHint {
    pub offset: u64,
    pub field_name: String,
}

/// User type bindings for pseudocode rendering: base pointer name →
/// the fields of the struct it is declared to point at.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TypeHints {
    bindings: std::collections::BTreeMap<String, Vec<StructFieldHint>>,
}

impl TypeHints {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind a pointer base name (register or variable) to a struct's
    /// fields. Later binds replace earlier ones for the same base.
    pub fn bind(&mut self, base: &str, fields: Vec<StructFieldHint>) {
        self.bindings.insert(base.to_ascii_lowercase(), fields);
    }

    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    /// The lowercase names the bindings are declared on.
    pub(crate) fn bound_names(&self) -> std::collections::BTreeSet<String> {
        self.bindings.keys().cloned().collect()
    }

    /// Number of active bindings.
    pub fn len(&self) -> usize {
        self.bindings.len()
    }

    fn field_for(&self, base: &str, displacement: i64) -> Option<&str> {
        if displacement < 0 {
            // Field offsets are non-negative; a negative displacement
            // never matches — render the raw form rather than guess.
            return None;
        }
        self.bindings
            .get(&base.to_ascii_lowercase())?
            .iter()
            .find(|field| field.offset == displacement as u64)
            .map(|field| field.field_name.as_str())
    }
}

thread_local! {
    /// Argument registers that no longer hold their argument at the
    /// statement being rendered (bits as in `argument_register_bit`).
    static STALE_ARGUMENTS: std::cell::Cell<u16> = const { std::cell::Cell::new(0) };
}

/// The bit of the argument register that `register` is, or is a part
/// of: arm64 `x0`-`x7` with their `w` halves, and the six x86_64
/// System V registers with their narrower names.
fn argument_register_bit(register: &str) -> Option<u16> {
    let index = match register {
        "x0" | "w0" => 0,
        "x1" | "w1" => 1,
        "x2" | "w2" => 2,
        "x3" | "w3" => 3,
        "x4" | "w4" => 4,
        "x5" | "w5" => 5,
        "x6" | "w6" => 6,
        "x7" | "w7" => 7,
        "rdi" | "edi" | "di" | "dil" => 8,
        "rsi" | "esi" | "si" | "sil" => 9,
        "rdx" | "edx" | "dx" | "dl" | "dh" => 10,
        "rcx" | "ecx" | "cx" | "cl" | "ch" => 11,
        "r8" | "r8d" | "r8w" | "r8b" => 12,
        "r9" | "r9d" | "r9w" | "r9b" => 13,
        _ => return None,
    };
    Some(1 << index)
}

/// Argument registers that `statement` writes. A call may change every
/// one of them: they are not kept across calls.
fn argument_registers_written(statement: &IrStatement) -> u16 {
    match statement {
        IrStatement::Assign { destination, .. } | IrStatement::Load { destination, .. } => {
            argument_register_bit(destination).unwrap_or(0)
        }
        IrStatement::Call { .. } => u16::MAX,
        IrStatement::Store { .. } | IrStatement::Unknown { .. } => 0,
    }
}

/// For each block, the argument registers that may have been written
/// on some path from the function entry to the start of the block. In
/// such a block the register is not known to hold the argument.
///
/// A branch into the middle of a block counts as an edge to that block,
/// so the whole block sees what the branch brings. A block that no path
/// from the entry reaches (a jump-table case, code after an indirect
/// jump) is entered from somewhere unknown, so every argument register
/// counts as written there.
fn stale_arguments_at_entry(function: &IrFunction) -> std::collections::BTreeMap<usize, u16> {
    let count = function.blocks.len();
    let index_at: std::collections::BTreeMap<u64, usize> = function
        .blocks
        .iter()
        .enumerate()
        .map(|(index, block)| (block.start_address, index))
        .collect();
    // The block that holds `address`: the last one that starts at or
    // before it.
    // No instruction is longer than 15 bytes, so an address at or past
    // this one is outside the function for certain.
    let outside_from = function
        .entry_address
        .saturating_add(15u64.saturating_mul(function.instruction_count as u64));
    let containing = |address: &u64| {
        index_at
            .range(..=*address)
            .next_back()
            .filter(|_| *address < outside_from)
            .map(|(_, index)| *index)
    };
    let written: Vec<u16> = function
        .blocks
        .iter()
        .map(|block| {
            block.statements.iter().fold(0, |bits, statement| {
                bits | argument_registers_written(statement)
            })
        })
        .collect();
    let successors: Vec<Vec<usize>> = function
        .blocks
        .iter()
        .enumerate()
        .map(|(index, block)| match &block.terminator {
            // No hard end: the code runs on into the next block.
            IrTerminator::WindowEnd | IrTerminator::Unknown { .. } => (index + 1 < count)
                .then_some(index + 1)
                .into_iter()
                .collect(),
            terminator => terminator
                .branch_targets()
                .unwrap_or_default()
                .iter()
                .filter_map(containing)
                .collect(),
        })
        .collect();
    // Only a block the entry reaches starts with nothing written.
    let entry = index_at.get(&function.entry_address).copied().unwrap_or(0);
    let mut reached = vec![false; count];
    let mut stack = Vec::new();
    if count > 0 {
        reached[entry] = true;
        stack.push(entry);
    }
    while let Some(index) = stack.pop() {
        for successor in &successors[index] {
            if !reached[*successor] {
                reached[*successor] = true;
                stack.push(*successor);
            }
        }
    }
    let mut at_entry: Vec<u16> = reached
        .iter()
        .map(|reached| if *reached { 0 } else { u16::MAX })
        .collect();
    // The last block has no known end: a branch to an address past its
    // start that is not outside for certain may land inside it or
    // not. Nothing is known about the registers in that block then.
    if let Some((last_start, last)) = index_at.iter().next_back() {
        let past_start = |target: &u64| target > last_start && *target < outside_from;
        let unknown_entry = function.blocks.iter().any(|block| {
            block
                .terminator
                .branch_targets()
                .unwrap_or_default()
                .iter()
                .any(past_start)
        });
        if unknown_entry {
            at_entry[*last] = u16::MAX;
        }
    }
    let mut queued = vec![true; count];
    let mut work: std::collections::VecDeque<usize> = (0..count).collect();
    while let Some(index) = work.pop_front() {
        queued[index] = false;
        let at_exit = at_entry[index] | written[index];
        for successor in &successors[index] {
            if at_entry[*successor] | at_exit != at_entry[*successor] {
                at_entry[*successor] |= at_exit;
                if !queued[*successor] {
                    queued[*successor] = true;
                    work.push_back(*successor);
                }
            }
        }
    }
    function
        .blocks
        .iter()
        .zip(at_entry)
        .map(|(block, bits)| (block.id, bits))
        .collect()
}

/// `render_statement` with the argument registers in `stale` printed
/// under their machine names.
fn render_statement_at(
    statement: &IrStatement,
    stale: u16,
    segment: &CallSegment,
) -> (String, Vec<String>) {
    STALE_ARGUMENTS.with(|cell| cell.set(stale));
    let arguments = call_arguments(statement, segment);
    let rendered = render_statement(statement, &arguments);
    STALE_ARGUMENTS.with(|cell| cell.set(0));
    rendered
}

/// The integer argument registers, in order: AAPCS64 and System V.
const ARM64_ARGUMENTS: [&str; 8] = ["x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7"];
const SYSV_ARGUMENTS: [&str; 6] = ["rdi", "rsi", "rdx", "rcx", "r8", "r9"];

/// What the call arguments of a statement are read from: the statements
/// of its block (as shown, simplified) and where code can be entered.
struct CallSegment<'a> {
    statements: &'a [IrStatement],
    /// Position of the statement in `statements`.
    index: usize,
    /// `IrFunction::branch_entries` of the function.
    entries: Option<&'a std::collections::BTreeSet<u64>>,
    /// Whether the function is arm64 (System V x86_64 otherwise).
    arm64: bool,
    /// The positions in `statements` where a segment starts, from
    /// `Simplified::segment_starts` (an entry whose own statement was folded
    /// into a later one maps to that statement, or to the end). `None`: the
    /// walk goes by the statement sites alone.
    starts: Option<&'a std::collections::BTreeSet<usize>>,
}

/// The argument registers written between the start of the call's
/// segment and the call: for each position in `registers`, `Some(value)`
/// when the write left a known constant in it, `None` when the register
/// holds something else. A segment starts after the previous call (or
/// unknown instruction), and at an instruction that code can be entered
/// at; the registers written above that do not hold on every path.
fn defined_arguments(
    segment: &CallSegment,
    registers: &[&str],
) -> std::collections::BTreeMap<usize, Option<u64>> {
    segment_writes(segment, registers)
        .1
        .into_iter()
        .map(|(position, write)| (position, write.constant))
        .collect()
}

/// The last write of the segment to one of the registers.
struct SegmentWrite {
    /// The constant the write left, masked by the view width.
    constant: Option<u64>,
    /// The name the register is shown under: the written view when the
    /// write is of the whole register (`w0`, `eax`), else the full name.
    name: String,
    /// The statement site and the bit width of the view the write came from:
    /// of two writes of one site (`rax = ..; eax = ..` for one unhandled
    /// instruction) the wider names the value.
    site: u64,
    bits: u32,
}

/// Where the segment of `segment.index` starts (the index of its first
/// statement) and the last write to each register of `registers`.
fn segment_writes(
    segment: &CallSegment,
    registers: &[&str],
) -> (usize, std::collections::BTreeMap<usize, SegmentWrite>) {
    use crate::registers::{Register, classify};
    let site_of = |statement: &IrStatement| match statement {
        IrStatement::Assign { site, .. }
        | IrStatement::Load { site, .. }
        | IrStatement::Store { site, .. }
        | IrStatement::Call { site, .. }
        | IrStatement::Unknown { site, .. } => *site,
    };
    let is_entry = |site: u64| {
        segment
            .entries
            .is_none_or(|entries| entries.contains(&site))
    };
    let mut start = segment.index;
    while start > 0 {
        // A path can enter here without passing the statements above.
        if segment.starts.is_some_and(|starts| starts.contains(&start)) {
            break;
        }
        let previous = &segment.statements[start - 1];
        if matches!(
            previous,
            IrStatement::Call { .. } | IrStatement::Unknown { .. }
        ) {
            break;
        }
        // The terminator of the block is not a statement: when the segment
        // ends there, the block's own end is no entry the segment crosses.
        let before = site_of(previous);
        let here = segment.statements.get(start).map(site_of);
        // A statement with no site cannot be told from its neighbours.
        if before == 0 {
            break;
        }
        if let Some(here) = here
            && (here == 0 || (before != here && is_entry(here)))
        {
            break;
        }
        start -= 1;
    }
    let mut defined = std::collections::BTreeMap::new();
    for statement in &segment.statements[start..segment.index] {
        let (destination, expression) = match statement {
            IrStatement::Assign {
                destination,
                expression,
                ..
            } => (destination, Some(expression)),
            IrStatement::Load { destination, .. } => (destination, None),
            _ => continue,
        };
        let Register::View(view) = classify(destination) else {
            continue;
        };
        let Some(position) = registers.iter().position(|name| *name == view.canonical) else {
            continue;
        };
        // A write of 16 or 8 bits keeps the rest of the register.
        let whole = view.bits == 64 || view.zero_extends;
        // A 32-bit write zero-extends: the register holds the low 32 bits
        // of the constant (the arm64 lift sign-extends `mov w0, #-1`).
        let constant = match expression {
            Some(IrExpr::Value(IrValue::Const(value))) if whole => Some(*value & view.mask()),
            _ => None,
        };
        let name = if whole {
            destination.clone()
        } else {
            view.canonical.clone()
        };
        let site = site_of(statement);
        if let Some(previous) = defined.get(&position) {
            let previous: &SegmentWrite = previous;
            if site != 0 && previous.site == site && previous.bits > view.bits {
                continue;
            }
        }
        defined.insert(
            position,
            SegmentWrite {
                constant,
                name,
                site,
                bits: view.bits,
            },
        );
    }
    (start, defined)
}

/// The text between the parentheses of a direct call: the arguments the
/// callee takes, and a marker for what is inferred or not shown. Empty for
/// any other statement, and for a call that passes nothing known.
///
/// A prototype (an import with a name of the table) fixes how many
/// arguments there are; the fixed ones that no write of the segment
/// defines read as the register does at the call. Without a prototype
/// the arguments are the registers the segment defines, in order up to
/// the first one it does not.
fn call_arguments(statement: &IrStatement, segment: &CallSegment) -> String {
    let IrStatement::Call { target, .. } = statement else {
        return String::new();
    };
    let (prototype, origin) = match target {
        IrCallTarget::Named {
            name,
            origin: origin @ (CallOrigin::MachOImport | CallOrigin::ElfImport),
            ..
        } => (crate::prototypes::prototype(name), *origin),
        IrCallTarget::Named { .. } | IrCallTarget::Function(_) => (None, CallOrigin::Symbol),
        IrCallTarget::Register(_) | IrCallTarget::Unknown(_) => return String::new(),
    };
    let registers: &[&str] = if segment.arm64 {
        &ARM64_ARGUMENTS
    } else {
        &SYSV_ARGUMENTS
    };
    let defined = defined_arguments(segment, registers);
    let argument = |position: usize| match defined.get(&position) {
        Some(Some(value)) => format!("{value:#x}"),
        _ => render_expr(&IrExpr::Value(IrValue::Register(
            registers[position].to_string(),
        ))),
    };
    // How many registers from `from` on are defined, with no gap.
    let defined_run = |from: usize| {
        (from..registers.len())
            .take_while(|position| defined.contains_key(position))
            .count()
    };
    let (arguments, marker): (Vec<String>, Option<String>) = match prototype {
        None => {
            let count = defined_run(0);
            (
                (0..count).map(argument).collect(),
                (count > 0).then(|| format!("inferred: {count} args")),
            )
        }
        Some(prototype) => {
            let fixed = usize::from(prototype.fixed);
            let in_registers = fixed.min(registers.len());
            let mut arguments: Vec<String> = (0..in_registers).map(argument).collect();
            let mut marker =
                (fixed > in_registers).then(|| format!("+ {} on stack", fixed - in_registers));
            match prototype.variadic {
                crate::prototypes::Variadic::No => {}
                // Apple arm64 puts the variadic arguments on the stack;
                // the stores are not tracked.
                crate::prototypes::Variadic::C
                    if segment.arm64 && origin == CallOrigin::MachOImport =>
                {
                    marker = Some("variadic args on stack not shown".to_string());
                }
                crate::prototypes::Variadic::C | crate::prototypes::Variadic::Cast => {
                    let extra = if fixed < registers.len() {
                        defined_run(fixed)
                    } else {
                        0
                    };
                    arguments.extend((fixed..fixed + extra).map(argument));
                    if extra > 0 {
                        marker = Some(format!("+ {extra} variadic inferred"));
                    }
                }
            }
            (arguments, marker)
        }
    };
    match (arguments.is_empty(), marker) {
        (_, None) => arguments.join(", "),
        (true, Some(marker)) => format!("/* {marker} */"),
        (false, Some(marker)) => format!("{} /* {marker} */", arguments.join(", ")),
    }
}

/// What a `ret` returns (DEC-F14).
enum ReturnedValue {
    /// The return register was written in the block since the previous call
    /// or block entry: the value, or the name it is shown under.
    Defined(String),
    /// A call came last: the register holds its result. The flag says
    /// whether the callee is known to return a value (a prototype) or the
    /// result is only assumed.
    CallResult { known: bool, bits: Option<u8> },
    /// The `ret` is a possible entry of the function (a branch target, or any
    /// instruction when an indirect branch makes the entries unknown): the
    /// writes above it do not hold on every path.
    Merged,
    /// A call whose prototype returns nothing came last.
    Void,
    /// The block does not set the register.
    Unset,
}

/// What the `ret` of the block at `position` returns, read from the
/// block's statements as shown (the same segment rule as call arguments).
fn returned_value(
    statements: &[IrStatement],
    entries: Option<&std::collections::BTreeSet<u64>>,
    arm64: bool,
    ret_is_entry: bool,
    starts: &std::collections::BTreeSet<usize>,
) -> ReturnedValue {
    if ret_is_entry && !statements.is_empty() {
        return ReturnedValue::Merged;
    }
    let register = if arm64 { "x0" } else { "rax" };
    let segment = CallSegment {
        statements,
        index: statements.len(),
        entries,
        arm64,
        starts: Some(starts),
    };
    let (start, writes) = segment_writes(&segment, &[register]);
    if let Some(write) = writes.get(&0) {
        return ReturnedValue::Defined(match write.constant {
            Some(value) => format!("{value:#x}"),
            None => write.name.clone(),
        });
    }
    // The segment starts at an entry and writes nothing: what the register
    // holds comes from the paths that reach the entry, not from the
    // statements above it (a call result, or an earlier write).
    if start > 0 && starts.contains(&start) {
        return ReturnedValue::Merged;
    }
    match start.checked_sub(1).map(|previous| &statements[previous]) {
        Some(IrStatement::Call { target, .. }) => match call_returns(target) {
            Some(crate::prototypes::Returns::Void) => ReturnedValue::Void,
            Some(crate::prototypes::Returns::Bits(bits)) => ReturnedValue::CallResult {
                known: true,
                bits: Some(bits),
            },
            None => ReturnedValue::CallResult {
                known: false,
                bits: None,
            },
        },
        // The block writes the register but not in this segment (an unknown
        // instruction or an entry sits between): the value is not the
        // register's start value either.
        _ if writes_return_register(statements, arm64) => ReturnedValue::Merged,
        _ => ReturnedValue::Unset,
    }
}

/// What the prototype table says a call returns; `None` when it is not known.
fn call_returns(target: &IrCallTarget) -> Option<crate::prototypes::Returns> {
    match target {
        IrCallTarget::Named {
            name,
            origin: CallOrigin::MachOImport | CallOrigin::ElfImport,
            ..
        } => crate::prototypes::prototype(name).map(|prototype| prototype.returns),
        _ => None,
    }
}

/// Whether any statement writes the return register (any view of it), or is
/// a call that may return a value.
fn writes_return_register(statements: &[IrStatement], arm64: bool) -> bool {
    use crate::registers::{Register, classify};
    let register = if arm64 { "x0" } else { "rax" };
    statements.iter().any(|statement| match statement {
        // A call whose prototype is not void (or not known) may leave a
        // value in the register, even when an unknown instruction or a
        // join keeps the `ret` from reading it as the call result.
        IrStatement::Call { target, .. } => {
            !matches!(call_returns(target), Some(crate::prototypes::Returns::Void))
        }
        IrStatement::Assign { destination, .. } | IrStatement::Load { destination, .. } => {
            matches!(classify(destination), Register::View(view) if view.canonical == register)
        }
        _ => false,
    })
}

/// The line of a `ret`. `others_return_value` says that the function sets the
/// return register in another block or another `ret` returns a value; a `ret`
/// that sets nothing then says so, since void is not known.
fn render_return(
    value: ReturnedValue,
    arm64: bool,
    others_return_value: bool,
) -> (String, Vec<String>) {
    let register = if arm64 { "x0" } else { "rax" };
    match value {
        ReturnedValue::Defined(text) => (format!("return {text};"), Vec::new()),
        ReturnedValue::CallResult {
            known: true,
            bits: Some(32),
        } => (
            format!("return {};", if arm64 { "w0" } else { "eax" }),
            Vec::new(),
        ),
        ReturnedValue::CallResult { known: true, .. } => {
            (format!("return {register};"), Vec::new())
        }
        ReturnedValue::Merged if others_return_value => (
            format!("return {register}; /* {register} may differ by path */"),
            vec![format!("{register} may differ by path")],
        ),
        ReturnedValue::CallResult { known: false, .. } => (
            format!("return {register}; /* callee result, if it returns one */"),
            vec!["callee has no prototype".to_string()],
        ),
        ReturnedValue::Unset if others_return_value => (
            format!("return; /* {register} not set in this block */"),
            vec![format!("{register} not set in this block")],
        ),
        ReturnedValue::Void | ReturnedValue::Merged | ReturnedValue::Unset => {
            ("return;".to_string(), Vec::new())
        }
    }
}

fn is_objc_context() -> bool {
    OBJC_CONTEXT.with(|c| c.get())
}

fn typed_field(base: &str, displacement: i64) -> Option<String> {
    TYPE_HINTS.with(|cell| {
        cell.borrow()
            .as_ref()?
            .field_for(base, displacement)
            .map(ToString::to_string)
    })
}

/// Render with user type hints applied (plan feature 7, slice 2):
/// `&fp[0x10]` under a bound struct with a field at 0x10 renders
/// `fp->field`. Untyped bases and unmatched offsets render exactly as
/// before — types refine, never rewrite.
pub fn render_pseudocode_with_types(
    function: &IrFunction,
    name: Option<&str>,
    hints: &TypeHints,
) -> Pseudocode {
    TYPE_HINTS.with(|cell| {
        *cell.borrow_mut() = Some(hints.clone());
        let result = render_pseudocode(function, name);
        *cell.borrow_mut() = None;
        result
    })
}

pub fn render_pseudocode(function: &IrFunction, name: Option<&str>) -> Pseudocode {
    // Detect ObjC method context from the function name
    let is_objc = name.is_some_and(|n| n.starts_with('-') || n.starts_with('+'));
    OBJC_CONTEXT.with(|c| c.set(is_objc));
    let diamonds = crate::structure::find_diamonds(function);
    render_pseudocode_with_loops(function, name, &diamonds)
}

pub fn render_pseudocode_with_loops(
    function: &IrFunction,
    name: Option<&str>,
    diamonds: &[crate::structure::Diamond],
) -> Pseudocode {
    let (mut pseudocode, mut block_starts) = render_pseudocode_impl(function, name, diamonds);

    // The first block at each address, to read its terminator.
    let mut block_at: std::collections::BTreeMap<u64, usize> = Default::default();
    for (position, block) in function.blocks.iter().enumerate() {
        block_at.entry(block.start_address).or_insert(position);
    }
    // The block that printed the current line: the last block that
    // starts at or before it, as a count of the entries of
    // `block_starts` that do. The lines go in order, so it only grows.
    let mut started = 0;

    // A block whose own conditional branch goes back to its start is a
    // do-while when the code after the loop is the next block in the
    // listing. Any other jump to an address at or before the block it is
    // in is marked as a loop back.
    // (first line of the block, its branch line, condition text)
    let mut do_whiles: Vec<(usize, usize, String)> = Vec::new();
    for index in 0..pseudocode.lines.len() {
        let text = &pseudocode.lines[index].text;
        while started < block_starts.len() && block_starts[started].1 <= index {
            started += 1;
        }
        let Some(owner) = started.checked_sub(1) else {
            continue;
        };
        let (block_address, first_line) = block_starts[owner];
        let Some((taken, fallthrough)) = parse_goto_branch(text) else {
            // Bare `goto sub_X;` lines (Branch terminators).
            if let Some(address) = parse_goto_target(text)
                && address <= block_address
            {
                pseudocode.lines[index].text = text.replace(
                    &format!("goto sub_{address:x};"),
                    &format!("goto sub_{address:x}; /* loop back */"),
                );
            }
            continue;
        };
        if taken > block_address {
            continue;
        }
        // Every entry from `started` on begins after this line.
        let next_in_listing = block_starts.get(started).map(|(address, _)| *address);
        let own_branch = block_at
            .get(&block_address)
            .map(|position| &function.blocks[*position])
            .and_then(|block| match &block.terminator {
                IrTerminator::CondBranch {
                    condition,
                    taken: block_taken,
                    fallthrough: block_fallthrough,
                } if *block_taken == taken && *block_fallthrough == fallthrough => {
                    Some(condition_text(function, block.id, condition))
                }
                _ => None,
            });
        match own_branch {
            Some(condition) if taken == block_address && next_in_listing == Some(fallthrough) => {
                do_whiles.push((first_line, index, condition));
            }
            _ => {
                pseudocode.lines[index].text = text.replace(
                    &format!("goto sub_{taken:x};"),
                    &format!("goto sub_{taken:x}; /* loop back */"),
                );
            }
        }
    }
    if !do_whiles.is_empty() {
        // Line of each `do {`, in rising order, with the instruction of
        // the branch that closes the loop.
        let mut openings: Vec<(usize, Vec<u64>, Option<u64>)> = Vec::with_capacity(do_whiles.len());
        for (first_line, branch_line, condition) in do_whiles {
            pseudocode.lines[branch_line].text = format!("}} while ({condition});");
            pseudocode.lines[branch_line].kind = "while".to_string();
            for line in &mut pseudocode.lines[first_line..branch_line] {
                line.indent += 1;
            }
            openings.push((
                first_line,
                pseudocode.lines[branch_line].source_addresses.clone(),
                pseudocode.lines[branch_line].block_address,
            ));
        }
        // One pass puts every `do {` line in.
        let old_lines = std::mem::take(&mut pseudocode.lines);
        let mut lines = Vec::with_capacity(old_lines.len() + openings.len());
        let mut next_opening = openings.iter().peekable();
        for (index, line) in old_lines.into_iter().enumerate() {
            if let Some((_, source, opening_block)) =
                next_opening.next_if(|(at, _, _)| *at == index)
            {
                lines.push(PseudocodeLine {
                    id: String::new(),
                    kind: "do".to_string(),
                    block_address: *opening_block,
                    indent: 1,
                    text: "do {".to_string(),
                    source_addresses: source.clone(),
                    warnings: Vec::new(),
                });
            }
            lines.push(line);
        }
        pseudocode.lines = lines;
        // A block start moves down by the `do {` lines put in above it.
        for (_, line) in &mut block_starts {
            *line += openings.partition_point(|(at, _, _)| *at < *line);
        }
    }
    label_goto_targets(&mut pseudocode, &block_starts);
    assign_line_ids(&mut pseudocode.lines, function.entry_address);
    pseudocode
}

/// The kind of the line a block terminator prints as.
fn terminator_kind(terminator: &IrTerminator) -> &'static str {
    match terminator {
        IrTerminator::Return => "return",
        IrTerminator::Branch(_) => "goto",
        IrTerminator::CondBranch { .. } => "branch",
        IrTerminator::Trap => "trap",
        IrTerminator::WindowEnd => "end-of-window",
        IrTerminator::Unknown { .. } => "unknown-end",
    }
}

/// Give every line its id: `<entry>.<first address>.<kind>.<n>`, all hex
/// but the kind, where `n` counts the lines of that kind that start at
/// that address, in order. The closing line of the function is
/// `<entry>.end`, and any other line with no address has `n<index>` in
/// place of the address. The kind is the one the line was built with. The
/// id is made of the function and what the line stands for, so it stays
/// the same across renders and when other lines come or go; it never
/// depends on hashing, iteration order or the machine.
fn assign_line_ids(lines: &mut [PseudocodeLine], entry: u64) {
    let mut seen: std::collections::BTreeMap<(String, String), usize> = Default::default();
    for (index, line) in lines.iter_mut().enumerate() {
        if line.kind == "end" {
            line.id = format!("{entry:x}.end");
            continue;
        }
        let anchor = match line.source_addresses.first() {
            Some(address) => format!("{address:x}"),
            None => format!("n{index}"),
        };
        let count = seen.entry((anchor.clone(), line.kind.clone())).or_insert(0);
        line.id = format!("{entry:x}.{anchor}.{}.{count}", line.kind);
        *count += 1;
    }
}

/// Every address that follows `goto sub_` in `text`.
fn goto_addresses(text: &str) -> impl Iterator<Item = u64> + '_ {
    text.split("goto sub_").skip(1).filter_map(|part| {
        let hex: String = part.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
        u64::from_str_radix(&hex, 16).ok()
    })
}

/// Give every `goto` that stays in the function a label to go to:
/// `goto sub_X;` becomes `goto L_X;` and one `L_X:` line goes in where
/// the block at X starts. `block_starts` is (block address, index of the
/// first line of the block) in rendering order.
///
/// A `goto` to an address that is not the start of a rendered block (a
/// jump out of the function, or into the middle of a block) keeps its
/// `sub_` form, so no `goto` names a label the listing does not have.
/// A block no `goto` goes to gets no label.
fn label_goto_targets(pseudocode: &mut Pseudocode, block_starts: &[(u64, usize)]) {
    let targets: std::collections::BTreeSet<u64> = pseudocode
        .lines
        .iter()
        .flat_map(|line| goto_addresses(&line.text))
        .collect();
    if targets.is_empty() {
        return;
    }
    // One label per address: the first place a block with it starts.
    let mut labelled: std::collections::BTreeMap<u64, usize> = Default::default();
    for (address, index) in block_starts {
        if targets.contains(address) {
            labelled.entry(*address).or_insert(*index);
        }
    }
    for line in &mut pseudocode.lines {
        if !line.text.contains("goto sub_") {
            continue;
        }
        for address in goto_addresses(&line.text).collect::<Vec<_>>() {
            if labelled.contains_key(&address) {
                line.text = line.text.replace(
                    &format!("goto sub_{address:x};"),
                    &format!("goto L_{address:x};"),
                );
            }
        }
    }
    // One pass puts every label in, above the line its block starts
    // at; labels that share a line go in address order.
    let mut inserts: Vec<(usize, u64)> = labelled
        .into_iter()
        .map(|(address, index)| (index, address))
        .collect();
    inserts.sort_unstable();
    // A label names its block's address, except when the block starts with
    // a folded instruction: a folded address is never in a body line, so
    // the label names the first line of the block instead (none at the end).
    let folded: std::collections::BTreeSet<u64> = pseudocode
        .elided
        .iter()
        .map(|entry| entry.address)
        .collect();
    let old_lines = std::mem::take(&mut pseudocode.lines);
    let label = |address: u64, index: usize| PseudocodeLine {
        id: String::new(),
        kind: "label".to_string(),
        block_address: Some(address),
        indent: 0,
        text: format!("L_{address:x}:"),
        source_addresses: if folded.contains(&address) {
            old_lines
                .get(index)
                .and_then(|line| line.source_addresses.first().copied())
                .into_iter()
                .collect()
        } else {
            vec![address]
        },
        warnings: Vec::new(),
    };
    let mut lines = Vec::with_capacity(old_lines.len() + inserts.len());
    let mut next_insert = inserts.into_iter().peekable();
    for (index, line) in old_lines.iter().enumerate() {
        while let Some((at, address)) = next_insert.next_if(|(at, _)| *at <= index) {
            lines.push(label(address, at));
        }
        lines.push(line.clone());
    }
    lines.extend(next_insert.map(|(at, address)| label(address, at)));
    pseudocode.lines = lines;
}

fn parse_goto_branch(text: &str) -> Option<(u64, u64)> {
    // "if (…) { goto sub_A; } else { goto sub_B; }" → (A, B).
    // Only the hex run immediately after each "sub_" counts.
    let mut targets = Vec::new();
    for part in text.split("goto sub_").skip(1) {
        let hex: String = part.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
        if let Ok(address) = u64::from_str_radix(&hex, 16) {
            targets.push(address);
        }
    }
    match (targets.first().copied(), targets.get(1).copied()) {
        (Some(a), Some(b)) => Some((a, b)),
        _ => None,
    }
}

fn parse_goto_target(text: &str) -> Option<u64> {
    let rest = text.strip_prefix("goto sub_")?;
    let hex = rest.strip_suffix(";")?;
    u64::from_str_radix(hex, 16).ok()
}

fn render_pseudocode_impl(
    function: &IrFunction,
    name: Option<&str>,
    diamonds: &[crate::structure::Diamond],
) -> (Pseudocode, Vec<(u64, usize)>) {
    // The exact save and restore pairs and the frame setup and teardown
    // around them leave the body (DEC-F08); the fold line stands for them.
    let frame_plan = crate::frame_elision::plan(function);
    let framed;
    let function = if frame_plan.is_empty() {
        function
    } else {
        framed = crate::frame_elision::apply(function, &frame_plan);
        &framed
    };
    // (block address, index of the first line the block renders).
    let mut block_starts: Vec<(u64, usize)> = Vec::new();
    let stale_at_entry = stale_arguments_at_entry(function);
    // The statements the body shows; the conditions, the diamonds and the
    // argument registers come from the lifted function.
    let bound = TYPE_HINTS.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(TypeHints::bound_names)
            .unwrap_or_default()
    });
    let simplified = crate::simplify::simplify(function, &bound);
    let entries = function.branch_entries();
    let arm64 = function.architecture == crate::ir::IrArchitecture::Arm64;
    let position_of = |block: &crate::ir::IrBlock| {
        function
            .blocks
            .iter()
            .position(|candidate| std::ptr::eq(candidate, block))
    };
    let mut lines = vec![PseudocodeLine {
        id: String::new(),
        kind: "signature".to_string(),
        block_address: None,
        indent: 0,
        text: format!(
            "fn {}() {{",
            name.map(display_name)
                .unwrap_or_else(|| function.function_id_placeholder())
        ),
        source_addresses: vec![function.entry_address],
        warnings: Vec::new(),
    }];
    if !frame_plan.is_empty() {
        // One line for all the folded instructions. It names them, so
        // that every line has a source address (the provenance rule);
        // they are also listed in `elided`, which is where the
        // instructions without a body line are counted.
        let mut reasons: Vec<&str> = Vec::new();
        if frame_plan.iter().any(|entry| entry.save_restore) {
            reasons.push("callee-saved register save/restore");
        }
        if frame_plan.iter().any(|entry| entry.frame) {
            reasons.push("stack frame setup/teardown");
        }
        if frame_plan.iter().any(|entry| entry.frame_pointer) {
            reasons.push("frame pointer setup");
        }
        let count = frame_plan.len();
        lines.push(PseudocodeLine {
            id: String::new(),
            kind: "elided".to_string(),
            block_address: None,
            indent: 1,
            text: format!(
                "// elided: {} ({count} instruction{})",
                reasons.join(", "),
                if count == 1 { "" } else { "s" }
            ),
            source_addresses: {
                let mut sites: Vec<u64> = frame_plan.iter().map(|entry| entry.site).collect();
                sites.sort_unstable();
                sites
            },
            warnings: Vec::new(),
        });
    }

    // A `ret` that sets nothing is `return;` unless the function returns a
    // value elsewhere: another `ret` does, or a block sets the register.
    let others_return_value = simplified.function.blocks.iter().any(|block| {
        // Any write to the register counts, wherever it sits in the block:
        // a path can reach a `ret` with it set, and an argument written for
        // a call looks the same. A block that ends with a call result hands
        // that on as well.
        (writes_return_register(&block.statements, arm64)
            || matches!(
                returned_value(
                    &block.statements,
                    entries.as_ref(),
                    arm64,
                    false,
                    &Default::default()
                ),
                ReturnedValue::Defined(_) | ReturnedValue::CallResult { .. }
            ))
            // A block that ends in an indirect jump counts too: its write may
            // be an argument of a tail call or a value another path returns.
            && !matches!(block.terminator, IrTerminator::Trap)
    });

    let mut starts_of: Vec<std::collections::BTreeSet<usize>> =
        vec![Default::default(); simplified.function.blocks.len()];
    for &(block, _, position) in &simplified.segment_starts {
        starts_of[block].insert(position);
    }

    let mut rendered_blocks: std::collections::BTreeSet<usize> = Default::default();
    // Diamond arms render inside their cond block; skip standalone.
    for diamond in diamonds {
        rendered_blocks.insert(diamond.then_block);
        rendered_blocks.insert(diamond.else_block);
    }

    // The first diamond of each cond block.
    let mut diamond_of: std::collections::BTreeMap<usize, &crate::structure::Diamond> =
        Default::default();
    for diamond in diamonds {
        diamond_of.entry(diamond.cond_block).or_insert(diamond);
    }

    for (position, block) in function.blocks.iter().enumerate() {
        // Diamond cond block: structured if/else with arm bodies.
        if let Some(diamond) = diamond_of.get(&block.id).copied() {
            block_starts.push((block.start_address, lines.len()));
            // The block's own statements run before its branch, so
            // they come before the `if`.
            let mut stale = stale_at_entry.get(&block.id).copied().unwrap_or(0);
            for (index, statement) in simplified.function.blocks[position]
                .statements
                .iter()
                .enumerate()
            {
                let stale_before = stale;
                stale |= argument_registers_written(statement);
                if crate::ir::elided_instruction(statement).is_some() {
                    continue;
                }
                let (text, warnings) = render_statement_at(
                    statement,
                    stale_before,
                    &CallSegment {
                        statements: &simplified.function.blocks[position].statements,
                        index,
                        entries: entries.as_ref(),
                        arm64,
                        starts: None,
                    },
                );
                lines.push(PseudocodeLine {
                    id: String::new(),
                    kind: "stmt".to_string(),
                    block_address: Some(block.start_address),
                    indent: 1,
                    text,
                    source_addresses: statement_source(
                        statement,
                        block.start_address,
                        simplified.absorbed.get(&(position, index)),
                    ),
                    warnings,
                });
            }
            // The same text as the branch has outside an if/else, so
            // a compare-and-branch keeps its register test.
            let condition_text = match &block.terminator {
                IrTerminator::CondBranch { condition, .. } => {
                    condition_text(function, block.id, condition)
                }
                _ => crate::structure::render_condition_text(&diamond.condition),
            };
            lines.push(PseudocodeLine {
                id: String::new(),
                kind: "if".to_string(),
                block_address: Some(block.start_address),
                indent: 1,
                text: format!("if ({condition_text}) {{"),
                source_addresses: terminator_source(block),
                warnings: Vec::new(),
            });
            // Each arm ends in a jump to the merge block, which has no line
            // of its own: the line that closes the arm stands for it
            // (`} else {` for the then arm, `}` for the else arm).
            // The line belongs to the block of the arm whose jump it names;
            // with no jump recorded it names the condition branch and
            // belongs to the condition block.
            let arm_end = |arm_id: usize| {
                let arm = crate::structure::block_by_id(function, arm_id);
                match arm.and_then(|arm| arm.terminator_site.map(|site| (arm, site))) {
                    Some((arm, site)) => (vec![site], Some(arm.start_address)),
                    None => (terminator_source(block), Some(block.start_address)),
                }
            };
            for arm_id in [diamond.then_block, diamond.else_block] {
                let is_else = arm_id == diamond.else_block;
                if is_else {
                    lines.push(PseudocodeLine {
                        id: String::new(),
                        kind: "else".to_string(),
                        block_address: arm_end(diamond.then_block).1,
                        indent: 1,
                        text: "} else {".to_string(),
                        source_addresses: arm_end(diamond.then_block).0,
                        warnings: Vec::new(),
                    });
                }
                if let Some(arm) = crate::structure::block_by_id(function, arm_id) {
                    block_starts.push((arm.start_address, lines.len()));
                    let mut stale = stale_at_entry.get(&arm.id).copied().unwrap_or(0);
                    let arm_position = position_of(arm).unwrap_or(position);
                    for (index, statement) in simplified.function.blocks[arm_position]
                        .statements
                        .iter()
                        .enumerate()
                    {
                        let stale_before = stale;
                        stale |= argument_registers_written(statement);
                        if crate::ir::elided_instruction(statement).is_some() {
                            continue;
                        }
                        let (text, warnings) = render_statement_at(
                            statement,
                            stale_before,
                            &CallSegment {
                                statements: &simplified.function.blocks[arm_position].statements,
                                index,
                                entries: entries.as_ref(),
                                arm64,
                                starts: None,
                            },
                        );
                        lines.push(PseudocodeLine {
                            id: String::new(),
                            kind: "stmt".to_string(),
                            block_address: Some(arm.start_address),
                            indent: 2,
                            text,
                            source_addresses: statement_source(
                                statement,
                                arm.start_address,
                                simplified.absorbed.get(&(arm_position, index)),
                            ),
                            warnings,
                        });
                    }
                }
            }
            lines.push(PseudocodeLine {
                id: String::new(),
                kind: "close".to_string(),
                block_address: arm_end(diamond.else_block).1,
                indent: 1,
                text: "}".to_string(),
                source_addresses: arm_end(diamond.else_block).0,
                warnings: Vec::new(),
            });
            // Both arms end in a jump to the merge block. When that
            // block is the next one in the listing the code falls
            // into it; when another block comes first, say the jump.
            let next_in_listing = function.blocks[position + 1..]
                .iter()
                .find(|later| !rendered_blocks.contains(&later.id))
                .map(|later| later.start_address);
            if next_in_listing != Some(diamond.merge_address) {
                lines.push(PseudocodeLine {
                    id: String::new(),
                    kind: "goto".to_string(),
                    block_address: Some(block.start_address),
                    indent: 1,
                    text: format!("goto sub_{:x};", diamond.merge_address),
                    source_addresses: terminator_source(block),
                    warnings: Vec::new(),
                });
            }
            continue;
        }
        if rendered_blocks.contains(&block.id) {
            continue;
        }
        block_starts.push((block.start_address, lines.len()));
        let mut stale = stale_at_entry.get(&block.id).copied().unwrap_or(0);
        for (index, statement) in simplified.function.blocks[position]
            .statements
            .iter()
            .enumerate()
        {
            let stale_before = stale;
            stale |= argument_registers_written(statement);
            if crate::ir::elided_instruction(statement).is_some() {
                continue;
            }
            let (text, warnings) = render_statement_at(
                statement,
                stale_before,
                &CallSegment {
                    statements: &simplified.function.blocks[position].statements,
                    index,
                    entries: entries.as_ref(),
                    arm64,
                    starts: None,
                },
            );
            lines.push(PseudocodeLine {
                id: String::new(),
                kind: "stmt".to_string(),
                block_address: Some(block.start_address),
                indent: 1,
                text,
                source_addresses: statement_source(
                    statement,
                    block.start_address,
                    simplified.absorbed.get(&(position, index)),
                ),
                warnings,
            });
        }
        let (text, warnings) = if matches!(block.terminator, IrTerminator::Return) {
            // A `ret` that a branch can jump to is reached with other
            // values than the block's own writes; with the entries unknown,
            // or no site recorded, it may be.
            let ret_is_entry = block.terminator_site.is_none_or(|site| {
                entries
                    .as_ref()
                    .is_none_or(|entries| entries.contains(&site))
            });
            let value = returned_value(
                &simplified.function.blocks[position].statements,
                entries.as_ref(),
                arm64,
                ret_is_entry,
                &starts_of[position],
            );
            render_return(value, arm64, others_return_value)
        } else {
            render_terminator(&block.terminator, function, block.id)
        };
        if !text.is_empty() {
            lines.push(PseudocodeLine {
                id: String::new(),
                kind: terminator_kind(&block.terminator).to_string(),
                block_address: Some(block.start_address),
                indent: 1,
                text,
                source_addresses: terminator_source(block),
                warnings,
            });
        }
    }

    lines.push(PseudocodeLine {
        id: String::new(),
        kind: "end".to_string(),
        block_address: None,
        indent: 0,
        text: "}".to_string(),
        source_addresses: Vec::new(),
        warnings: Vec::new(),
    });

    let pseudocode = Pseudocode {
        function: format!("{:#x}", function.entry_address),
        name: name.map(str::to_string),
        lines,
        elided: elided_instructions(function, &frame_plan),
    };
    (pseudocode, block_starts)
}

/// The instructions a statement line stands for: the one the statement
/// was lifted from, and those the simplifier folded into it, in address
/// order. IR stored before sites were recorded has 0 there; the line then
/// names the block start.
fn statement_source(
    statement: &IrStatement,
    block_start: u64,
    absorbed: Option<&Vec<u64>>,
) -> Vec<u64> {
    let site = match statement {
        IrStatement::Assign { site, .. }
        | IrStatement::Load { site, .. }
        | IrStatement::Store { site, .. }
        | IrStatement::Call { site, .. }
        | IrStatement::Unknown { site, .. } => *site,
    };
    let mut sources = vec![if site == 0 { block_start } else { site }];
    sources.extend(absorbed.into_iter().flatten().copied());
    sources.sort_unstable();
    sources.dedup();
    sources
}

/// The instruction that ends a block, or the block start when the IR has
/// none (IR stored before sites were recorded).
fn terminator_source(block: &crate::ir::IrBlock) -> Vec<u64> {
    vec![block.terminator_site.unwrap_or(block.start_address)]
}

impl IrFunction {
    fn function_id_placeholder(&self) -> String {
        format!("sub_{:x}", self.entry_address)
    }
}

/// The memory operand of a load or store. A known access width shows as
/// a cast to the accessed type, `*(uint8_t *)(x0 + 0x4)`; an unknown one
/// keeps the untyped `*(&x0[0x4])` form, as does a typed struct field.
/// An index scaled by the access width shows as `((uint64_t *)x0)[x1]`.
fn render_dereference(address: &IrExpr, access: MemAccess) -> String {
    let Some(c_type) = access.c_type() else {
        return format!("*({})", render_expr(address));
    };
    match address {
        IrExpr::AddrOf { base, displacement } => {
            if typed_field(base, *displacement).is_some() {
                return format!("*({})", render_expr(address));
            }
            if *displacement == 0 {
                format!("*({c_type} *)({base})")
            } else if *displacement < 0 {
                format!("*({c_type} *)({base} - {:#x})", displacement.unsigned_abs())
            } else {
                format!("*({c_type} *)({base} + {displacement:#x})")
            }
        }
        // One element per index step: an array subscript says the same.
        IrExpr::IndexedAddr {
            base,
            index,
            scale,
            displacement: 0,
        } if *scale == u64::from(access.bytes) && !base.is_empty() => {
            format!("(({c_type} *){base})[{index}]")
        }
        _ => format!("*({c_type} *)({})", render_expr(address)),
    }
}

/// `call_arguments` is the text between the parentheses of a direct call.
fn render_statement(statement: &IrStatement, call_arguments: &str) -> (String, Vec<String>) {
    match statement {
        IrStatement::Assign {
            destination,
            expression,
            ..
        } => (
            format!("{destination} = {};", render_expr(expression)),
            Vec::new(),
        ),
        IrStatement::Load {
            destination,
            address,
            access,
            ..
        } => (
            format!("{destination} = {};", render_dereference(address, *access)),
            Vec::new(),
        ),
        IrStatement::Store {
            address,
            value,
            access,
            ..
        } => (
            format!(
                "{} = {};",
                render_dereference(address, *access),
                render_expr(value)
            ),
            Vec::new(),
        ),
        IrStatement::Call { target, .. } => match target {
            IrCallTarget::Function(address) => {
                (format!("sub_{address:x}({call_arguments});"), Vec::new())
            }
            IrCallTarget::Named { name, .. } => (
                format!("{}({call_arguments});", display_name(name)),
                Vec::new(),
            ),
            IrCallTarget::Register(register) => (format!("call_via_{register}();"), Vec::new()),
            IrCallTarget::Unknown(via) if via.starts_with("objc:") => {
                match objc_message_send(via) {
                    Some(send) => (send, Vec::new()),
                    None => (format!("{via}(x0, x1);"), Vec::new()),
                }
            }
            IrCallTarget::Unknown(via) => (
                format!("call_unknown({via});"),
                vec!["unresolved target".to_string()],
            ),
        },
        IrStatement::Unknown { mnemonic, .. } => (
            format!("/* unknown: {mnemonic} */"),
            vec![format!("no v1 semantics for `{mnemonic}`")],
        ),
    }
}

/// The message send a call through a selector stub makes, as text:
/// `[x0 setName:x2 age:x3]; /* arguments as integer registers */`. The stub is `_objc_msgSend$<selector>`;
/// it loads the selector itself, the receiver is in `x0`, and each
/// colon of the selector takes one argument, `x2` first. Arguments are
/// read as integer registers (a floating-point or struct argument is
/// passed elsewhere), and those past `x7` are on the stack. `None` for
/// any other name, among them the variants whose receiver is not `x0`.
fn objc_message_send(via: &str) -> Option<String> {
    let selector = via.strip_prefix("objc:_objc_msgSend$")?;
    let printable = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
    };
    let register = |name: String| render_expr(&IrExpr::Value(IrValue::Register(name)));
    let receiver = register("x0".to_string());
    let Some(keywords) = selector.strip_suffix(':') else {
        return printable(selector).then(|| format!("[{receiver} {selector}];"));
    };
    let mut send = format!("[{receiver}");
    for (index, keyword) in keywords.split(':').enumerate() {
        // `a::` is a selector too: a part after the first may be empty.
        if !(printable(keyword) || index > 0 && keyword.is_empty()) {
            return None;
        }
        let argument = match index {
            0..=5 => register(format!("x{}", index + 2)),
            _ => "/* stack */".to_string(),
        };
        send.push_str(&format!(" {keyword}:{argument}"));
    }
    // The registers are right only when every argument is an integer
    // or a pointer; the line says how they were read.
    send.push_str("]; /* arguments as integer registers */");
    Some(send)
}

fn render_terminator(
    terminator: &IrTerminator,
    function: &IrFunction,
    block_id: usize,
) -> (String, Vec<String>) {
    match terminator {
        IrTerminator::Return => ("return;".to_string(), Vec::new()),
        IrTerminator::Branch(target) => (format!("goto sub_{target:x};"), Vec::new()),
        IrTerminator::CondBranch {
            condition,
            taken,
            fallthrough,
        } => (
            format!(
                "if ({}) {{ goto sub_{taken:x}; }} else {{ goto sub_{fallthrough:x}; }}",
                condition_text(function, block_id, condition)
            ),
            Vec::new(),
        ),
        IrTerminator::Trap if ends_at_noreturn_call(function, block_id) => {
            ("// does not return".to_string(), Vec::new())
        }
        IrTerminator::Trap => ("trap;".to_string(), Vec::new()),
        IrTerminator::WindowEnd => (String::new(), Vec::new()),
        IrTerminator::Unknown { mnemonic } => (
            format!("/* terminator unknown: {mnemonic} */"),
            vec!["unresolved terminator".to_string()],
        ),
    }
}

/// Whether the block's `Trap` is the end of the path at a call to a
/// function that never returns, not a trap instruction: the last
/// statement is a call at the site the terminator was made at.
fn ends_at_noreturn_call(function: &IrFunction, block_id: usize) -> bool {
    function
        .blocks
        .iter()
        .find(|block| block.id == block_id)
        .is_some_and(|block| {
            matches!(
                (block.statements.last(), block.terminator_site),
                (Some(IrStatement::Call { site, .. }), Some(end)) if *site == end
            )
        })
}

/// SAILR-style condition recovery: a conditional branch renders the
/// *semantic* condition (`w0 == 0xb`) when the flag-defining compare is
/// visible in the block; raw mnemonics stay as the honest fallback.
fn condition_text(
    function: &IrFunction,
    block_id: usize,
    condition: &crate::ir::IrCondition,
) -> String {
    let resolved = crate::structure::resolve_condition(function, block_id);
    match &resolved {
        crate::structure::ResolvedCondition::Relational { .. }
        | crate::structure::ResolvedCondition::Mask { .. } => {
            crate::structure::render_condition_text(&resolved)
        }
        _ => render_condition(condition),
    }
}

fn render_condition(condition: &crate::ir::IrCondition) -> String {
    match condition {
        crate::ir::IrCondition::Raw(raw) => format!("flags:{raw}"),
        crate::ir::IrCondition::CompareBranch {
            register,
            nonzero,
            bit,
        } => match bit {
            None => format!("{register} {} 0", if *nonzero { "!=" } else { "==" }),
            // The mask as a constant: `1 << bit` read as C shifts an
            // `int`, which is wrong from bit 31 up.
            Some(bit) => format!(
                "({register} & {:#x}) {} 0",
                1u64.checked_shl(*bit).unwrap_or(0),
                if *nonzero { "!=" } else { "==" }
            ),
        },
    }
}

fn render_expr(expression: &IrExpr) -> String {
    match expression {
        IrExpr::Value(IrValue::Const(value)) => format!("{value:#x}"),
        IrExpr::Value(IrValue::Register(register)) => {
            // An argument register that was written, or that a call may
            // have changed, no longer holds the argument.
            let stale = STALE_ARGUMENTS.with(|cell| cell.get());
            if argument_register_bit(register).is_some_and(|bit| stale & bit != 0) {
                register.clone()
            } else {
                abi_register_name(register, is_objc_context())
            }
        }
        IrExpr::Value(IrValue::Unknown(what)) => format!("unknown({what})"),
        IrExpr::BinOp { op, lhs, rhs } => {
            // Operators read as signed, so the unsigned shift and divide
            // show a cast on each register operand whose width is known.
            let unsigned = |operand: &IrExpr| {
                let text = render_expr(operand);
                match operand {
                    IrExpr::Value(IrValue::Register(register)) => {
                        match crate::structure::register_width(register) {
                            Some(bits) => format!("(uint{bits}_t){text}"),
                            None => text,
                        }
                    }
                    _ => text,
                }
            };
            match op {
                crate::ir::IrBinOp::Shr => {
                    return format!("({} >> {})", unsigned(lhs), render_expr(rhs));
                }
                crate::ir::IrBinOp::Div => {
                    return format!("({} / {})", unsigned(lhs), unsigned(rhs));
                }
                _ => {}
            }
            let op = match op {
                crate::ir::IrBinOp::Add => "+",
                crate::ir::IrBinOp::Sub => "-",
                crate::ir::IrBinOp::And => "&",
                crate::ir::IrBinOp::Or => "|",
                crate::ir::IrBinOp::Xor => "^",
                crate::ir::IrBinOp::Mul => "*",
                crate::ir::IrBinOp::Shl => "<<",
                crate::ir::IrBinOp::Shr => ">>",
                crate::ir::IrBinOp::Asr => ">>",
                crate::ir::IrBinOp::Div | crate::ir::IrBinOp::Sdiv => "/",
                crate::ir::IrBinOp::CmpEq => "==",
                crate::ir::IrBinOp::CmpGt => ">",
            };
            format!("({} {} {})", render_expr(lhs), op, render_expr(rhs))
        }
        IrExpr::Select {
            condition,
            taken,
            not_taken,
        } => format!(
            "({} ? {} : {})",
            condition,
            render_expr(taken),
            render_expr(not_taken)
        ),
        IrExpr::AddrOf { base, displacement } => {
            if let Some(field) = typed_field(base, *displacement) {
                return format!("{base}->{field}");
            }
            if *displacement == 0 {
                format!("&{base}[0]")
            } else if *displacement < 0 {
                format!("&{base}[-{:#x}]", displacement.unsigned_abs())
            } else {
                format!("&{base}[{displacement:#x}]")
            }
        }
        IrExpr::SegmentAddr {
            segment,
            displacement,
        } => {
            format!("&{segment}[{displacement:#x}]")
        }
        IrExpr::IndexedAddr {
            base,
            index,
            scale,
            displacement,
        } => {
            let scaled = if *scale == 1 {
                index.clone()
            } else {
                format!("{index} * {scale:#x}")
            };
            match displacement {
                0 => format!("&{base}[{scaled}]"),
                d if *d < 0 => format!("&{base}[{scaled} - {:#x}]", d.unsigned_abs()),
                d => format!("&{base}[{scaled} + {d:#x}]"),
            }
        }
    }
}

/// Swift names longer than this are not parsed; real names are far shorter.
const MAX_SWIFT_NAME_BYTES: usize = 4096;

/// How a symbol name prints in pseudocode: the readable form of a Swift
/// name when the demangler reads the whole entity, else the name as it is.
fn display_name(name: &str) -> String {
    readable_swift_name(name).unwrap_or_else(|| name.to_string())
}

/// The readable form of a Swift function, method, getter, setter or
/// allocating initializer. The demangler gives no readable name for a
/// shape it reads only in part, and labels a thunk or something the
/// compiler made for a type (`Swift.print (default argument 1)`); a
/// callee printed by a label would not read as a call to that entity, so
/// those keep the mangled name too.
fn readable_swift_name(name: &str) -> Option<String> {
    if name.len() > MAX_SWIFT_NAME_BYTES || !(name.starts_with("_$s") || name.starts_with("$s")) {
        return None;
    }
    // A static member ends in `Z` after its kind.
    let entity = name.strip_suffix('Z').unwrap_or(name);
    let callable = entity.ends_with('F')
        || entity.ends_with("vg")
        || entity.ends_with("vs")
        || entity.ends_with("fC");
    if !callable {
        return None;
    }
    let demangled = damsel_recon_catalog::swift::demangle(name)?;
    if demangled.is_thunk {
        return None;
    }
    Some(demangled.display)
}

/// ABI-aware register display: well-known registers get human-readable
/// names (self/_cmd in ObjC, arg0–arg5 in SysV/AAPCS64, retval, sp, fp).
pub fn abi_register_name(register: &str, is_objc_method: bool) -> String {
    // ObjC method conventions: x0=self, x1=_cmd (arm64)
    if is_objc_method {
        match register {
            "x0" => return "self".to_string(),
            "x1" => return "_cmd".to_string(),
            _ => {}
        }
    }
    match register {
        // Shared: frame/stack
        "sp" | "rsp" | "x31" => "sp".to_string(),
        "fp" | "x29" | "rbp" => "fp".to_string(),
        "lr" | "x30" => "lr".to_string(),

        // arm64 AAPCS64 args
        "x0" => "arg0".to_string(),
        "x1" => "arg1".to_string(),
        "x2" => "arg2".to_string(),
        "x3" => "arg3".to_string(),
        "x4" => "arg4".to_string(),
        "x5" => "arg5".to_string(),
        "x6" => "arg6".to_string(),
        "x7" => "arg7".to_string(),

        // x86_64 SysV args
        "rdi" => "arg0".to_string(),
        "rsi" => "arg1".to_string(),
        "rdx" => "arg2".to_string(),
        "rcx" => "arg3".to_string(),
        "r8" => "arg4".to_string(),
        "r9" => "arg5".to_string(),

        // Return values
        "rax" => "retval".to_string(),

        _ => register.to_string(),
    }
}
