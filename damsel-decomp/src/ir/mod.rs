//! D1 low-level IR (Wave 6; decompiler-ir-strategy §Low-Level IR).
//!
//! The module holds two lifts, arm64 and x86_64. Each covers a floor
//! instruction set (data movement, arithmetic, loads/stores, direct
//! control flow);
//! anything else lifts as `Unknown` — visible, never guessed. Values
//! carry widths where the operand names encode them (`x0`/`w0`).

use damsel_core::Operand;
use serde::{Deserialize, Serialize};

mod arm64;
mod x86_64;

pub use arm64::lift_arm64;
pub use x86_64::lift_x86_64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IrValue {
    Const(u64),
    Register(String),
    Unknown(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IrBinOp {
    Add,
    Sub,
    Mul,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    /// Arithmetic (sign-preserving) shift right — arm64 `asr`.
    Asr,
    /// Unsigned division — arm64 `udiv`. Division by zero gives zero.
    Div,
    /// Signed division — arm64 `sdiv`. Division by zero gives zero.
    Sdiv,
    /// Element-wise equality mask (SSE pcmpeqb family).
    CmpEq,
    /// Element-wise greater-than mask (SSE pcmpgtb family).
    CmpGt,
}

impl IrBinOp {
    /// Value of the operator on two 64-bit operands. `lhs` is the left
    /// operand as written: the signed operators read its width from it.
    /// The emulator and the block simplifier both evaluate through this.
    pub(crate) fn eval(self, lhs: &IrExpr, left: u64, right: u64) -> u64 {
        match self {
            Self::Add => left.wrapping_add(right),
            Self::Sub => left.wrapping_sub(right),
            Self::Mul => left.wrapping_mul(right),
            Self::And => left & right,
            Self::Or => left | right,
            Self::Xor => left ^ right,
            // A shift of a 32-bit register takes its count mod 32 (arm64
            // `lslv`/`lsrv` on `w` registers), as `eval_signed` does for
            // `Asr`; the x86 lift masks the count itself. Any other width
            // shifts the 64 bits by the count mod 64.
            Self::Shl | Self::Shr if Self::is_narrow(lhs) => {
                let (left, count) = (left as u32, right as u32);
                u64::from(if self == Self::Shl {
                    left.wrapping_shl(count)
                } else {
                    left.wrapping_shr(count)
                })
            }
            Self::Shl => left.wrapping_shl(right as u32),
            Self::Shr => left.wrapping_shr(right as u32),
            Self::Asr | Self::Sdiv => self.eval_signed(lhs, left, right),
            // arm64 `udiv` by zero gives zero.
            Self::Div => left.checked_div(right).unwrap_or(0),
            Self::CmpEq => u64::from(left == right),
            Self::CmpGt => u64::from(left > right),
        }
    }

    /// Whether the left operand is a register of 32 bits.
    fn is_narrow(lhs: &IrExpr) -> bool {
        matches!(
            lhs,
            IrExpr::Value(IrValue::Register(register))
                if crate::structure::register_width(register) == Some(32)
        )
    }

    /// Value of a signed operator (`Asr`, `Sdiv`) at the width of its
    /// left operand: 32 bits for a 32-bit register, else 64.
    pub(crate) fn eval_signed(self, lhs: &IrExpr, left: u64, right: u64) -> u64 {
        if Self::is_narrow(lhs) {
            let (left, right) = (left as u32 as i32, right as u32);
            let value = match self {
                Self::Asr => left.wrapping_shr(right),
                _ if right == 0 => 0,
                _ => left.wrapping_div(right as i32),
            };
            u64::from(value as u32)
        } else {
            let left = left as i64;
            let value = match self {
                Self::Asr => left.wrapping_shr(right as u32),
                _ if right == 0 => 0,
                _ => left.wrapping_div(right as i64),
            };
            value as u64
        }
    }
}

/// The address `base + displacement`, as the emulator computes it.
pub(crate) fn address_value(base: u64, displacement: i64) -> u64 {
    base.wrapping_add_signed(displacement)
}

/// The address `base + index * scale + displacement`, as the emulator
/// computes it.
pub(crate) fn indexed_address_value(base: u64, index: u64, scale: u64, displacement: i64) -> u64 {
    base.wrapping_add(index.wrapping_mul(scale))
        .wrapping_add_signed(displacement)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IrExpr {
    Value(IrValue),
    BinOp {
        op: IrBinOp,
        lhs: Box<IrExpr>,
        rhs: Box<IrExpr>,
    },
    /// Conditional select (arm64 `csel`/`csinc`/…). The condition is the
    /// raw condition site v1 — flag resolution in D4 replaces `cond`
    /// with the real expression; renderers must show it, not invent one.
    Select {
        condition: String,
        taken: Box<IrExpr>,
        not_taken: Box<IrExpr>,
    },
    /// Memory address: base register + displacement.
    AddrOf {
        base: String,
        displacement: i64,
    },
    /// Indexed address: base + index * scale + displacement
    /// (scale 1 = plain index; models x86 [base+idx*scale+disp] and
    /// arm64 [base, idx, lsl #n] once the lift forwards shifts).
    IndexedAddr {
        base: String,
        index: String,
        scale: u64,
        displacement: i64,
    },
    /// Segment-relative address (x86 fs:/gs: TLS access).
    SegmentAddr {
        segment: String,
        displacement: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IrCallTarget {
    Function(u64),
    /// Indirect call through a register (arm64 `blr` family).
    Register(String),
    Unknown(String),
    /// Direct call whose callee the disassembly names.
    Named {
        address: u64,
        name: String,
        /// Where the name comes from; decides whether a prototype of a
        /// well-known function applies.
        #[serde(default)]
        origin: CallOrigin,
    },
}

/// Where the name of a direct call's callee comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallOrigin {
    /// A symbol of the analysed image, or a name the user gave; also IR
    /// stored before the origin was recorded. Never a known function.
    #[default]
    Symbol,
    /// A Mach-O stub import (the name has lost its one underscore).
    MachOImport,
    /// An ELF PLT import (the name is the C name).
    ElfImport,
}

/// Target of a direct call to `address`: named when a stub reference or
/// a target-symbol annotation of the calling instruction names exactly
/// that address, by address otherwise.
pub(crate) fn direct_call_target(
    instruction: &damsel_core::DecodedInstruction,
    address: u64,
) -> IrCallTarget {
    match callee_name(instruction, address) {
        Some((name, origin)) => IrCallTarget::Named {
            address,
            name,
            origin,
        },
        None => IrCallTarget::Function(address),
    }
}

/// Whether the statement is a direct call to an import that never returns
/// (see `prototypes`). The lift ends the block after it.
///
/// Only an import counts: the callee must be named by a stub reference of
/// the instruction, and no other name (a symbol of the image, a name the
/// user gave) may stand at the same address. A function defined in the
/// image that happens to be called `err` returns as far as anyone knows.
pub(crate) fn is_noreturn_call(
    statement: &IrStatement,
    instruction: &damsel_core::DecodedInstruction,
) -> bool {
    match statement {
        IrStatement::Call {
            target: IrCallTarget::Named { address, .. },
            ..
        } => is_noreturn_import(instruction, *address),
        _ => false,
    }
}

fn is_noreturn_import(instruction: &damsel_core::DecodedInstruction, address: u64) -> bool {
    let Some((import, mach_o)) = instruction.references.iter().find_map(|r| match r {
        damsel_core::Reference::Stub {
            stub_address,
            section,
            name: Some(name),
            ..
        } if *stub_address == address => Some((
            name.as_str(),
            section.as_deref().is_some_and(|s| s.starts_with("__")),
        )),
        _ => None,
    }) else {
        return false;
    };
    let renamed = instruction.annotations.iter().any(|a| {
        matches!(
            a,
            damsel_core::Annotation::TargetSymbol { address: symbol_address, name }
                if *symbol_address == address && name != import
        )
    });
    if renamed {
        return false;
    }
    crate::prototypes::is_noreturn_function(c_name(import, mach_o))
}

/// The C name of an import: Mach-O prefixes every C symbol with exactly
/// one underscore; ELF symbols are the C names.
fn c_name(import: &str, mach_o: bool) -> &str {
    if mach_o {
        import.strip_prefix('_').unwrap_or(import)
    } else {
        import
    }
}

fn callee_name(
    instruction: &damsel_core::DecodedInstruction,
    address: u64,
) -> Option<(String, CallOrigin)> {
    let stub = instruction.references.iter().find_map(|r| match r {
        damsel_core::Reference::Stub {
            stub_address,
            section,
            name: Some(name),
            ..
        } if *stub_address == address => {
            // Mach-O prefixes C names with one underscore; its section
            // names start with two. Other formats keep the name as is.
            let mach_o = section.as_deref().is_some_and(|s| s.starts_with("__"));
            Some((name.as_str(), mach_o))
        }
        _ => None,
    });
    let symbol = instruction.annotations.iter().find_map(|a| match a {
        damsel_core::Annotation::TargetSymbol {
            address: symbol_address,
            name,
        } if *symbol_address == address => Some(name.as_str()),
        _ => None,
    });
    match (stub, symbol) {
        // The stub tables and the symbol table name the same address
        // differently: neither is printed.
        (Some((import, _)), Some(symbol)) if import != symbol => None,
        (Some((import, mach_o)), _) => {
            let c_name = import
                .strip_prefix('_')
                .filter(|c_name| mach_o && printable_callee_name(c_name));
            // A Mach-O import has exactly one leading underscore; one
            // without is not a C name (as for the noreturn lookup), and no
            // prototype applies to it.
            let origin = match (mach_o, c_name) {
                (true, Some(_)) => CallOrigin::MachOImport,
                (true, None) => CallOrigin::Symbol,
                (false, _) => CallOrigin::ElfImport,
            };
            c_name
                .or(printable_callee_name(import).then_some(import))
                .map(|name| (name.to_string(), origin))
        }
        (None, Some(symbol)) => printable_callee_name(symbol)
            .then(|| (symbol.to_string(), CallOrigin::Symbol)),
        (None, None) => None,
    }
}

/// Words that would read as a statement of the pseudocode, not as a call.
const CALLEE_KEYWORDS: &[&str] = &[
    "break", "case", "continue", "default", "do", "else", "fn", "for", "goto", "if", "return",
    "sizeof", "switch", "while",
];

/// Symbol names come from the analysed file. Only a name that reads as
/// one identifier is printed as a callee, and never one in the form the
/// renderer uses for calls it could not name.
fn printable_callee_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 512
        && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && !CALLEE_KEYWORDS.contains(&name)
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '.' | '@'))
        && !["sub_", "call_via_", "call_unknown", "objc:"]
            .iter()
            .any(|reserved| name.starts_with(reserved))
}

/// Width of a load or store in bytes, and whether a load sign-extends.
/// `bytes == 0` means the lift does not know the width.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemAccess {
    pub bytes: u8,
    pub signed: bool,
}

impl MemAccess {
    /// An access whose width the lift does not know.
    pub const UNKNOWN: Self = Self {
        bytes: 0,
        signed: false,
    };

    pub const fn unsigned(bytes: u8) -> Self {
        Self {
            bytes,
            signed: false,
        }
    }

    pub const fn signed(bytes: u8) -> Self {
        Self {
            bytes,
            signed: true,
        }
    }

    /// The C integer type of the accessed value, when the width has one.
    pub fn c_type(self) -> Option<&'static str> {
        Some(match (self.bytes, self.signed) {
            (1, false) => "uint8_t",
            (2, false) => "uint16_t",
            (4, false) => "uint32_t",
            (8, false) => "uint64_t",
            (16, false) => "uint128_t",
            (1, true) => "int8_t",
            (2, true) => "int16_t",
            (4, true) => "int32_t",
            (8, true) => "int64_t",
            _ => return None,
        })
    }

    /// Bytes the emulator reads or writes: the width, or 8 when unknown
    /// or wider than a register value.
    pub(crate) fn emulated_bytes(self) -> usize {
        match self.bytes {
            1 | 2 | 4 => usize::from(self.bytes),
            _ => 8,
        }
    }

    /// The value a load of `raw` (little-endian bytes of this width,
    /// zero-padded) leaves in `destination`.
    pub(crate) fn extend(self, raw: u64, destination: &str) -> u64 {
        let bits = self.emulated_bytes() as u32 * 8;
        if !self.signed || bits >= 64 {
            return raw;
        }
        let extended = (((raw << (64 - bits)) as i64) >> (64 - bits)) as u64;
        // A 32-bit arm64 destination keeps 32 bits.
        let narrow = destination
            .strip_prefix('w')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if narrow {
            extended & 0xffff_ffff
        } else {
            extended
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IrStatement {
    Assign {
        destination: String,
        expression: IrExpr,
        /// Address of the instruction the statement comes from; 0 in IR
        /// stored before sites were recorded.
        #[serde(default)]
        site: u64,
    },
    Load {
        destination: String,
        address: IrExpr,
        #[serde(default)]
        access: MemAccess,
        /// Address of the instruction the statement comes from; 0 in IR
        /// stored before sites were recorded.
        #[serde(default)]
        site: u64,
    },
    Store {
        address: IrExpr,
        value: IrExpr,
        #[serde(default)]
        access: MemAccess,
        /// Address of the instruction the statement comes from; 0 in IR
        /// stored before sites were recorded.
        #[serde(default)]
        site: u64,
    },
    Call {
        target: IrCallTarget,
        site: u64,
    },
    /// Instructions without v1 semantics — surfaced honestly.
    Unknown {
        mnemonic: String,
        site: u64,
    },
}

impl IrStatement {
    /// The statement with the address of the instruction it comes from
    /// set. Calls and unknown statements keep the site they were built
    /// with.
    pub(crate) fn with_site(mut self, address: u64) -> Self {
        match &mut self {
            Self::Assign { site, .. } | Self::Load { site, .. } | Self::Store { site, .. } => {
                *site = address;
            }
            Self::Call { .. } | Self::Unknown { .. } => {}
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IrCondition {
    /// Flag condition not yet modeled — kept as the mnemonic so
    /// renderers can show it instead of inventing one.
    Raw(String),
    /// Combined compare-and-branch (arm64 cbz/cbnz/tbz/tbnz): the
    /// tested register IS the condition — `reg != 0` (cbnz), `reg == 0`
    /// (cbz), `reg & (1 << bit) == 0` (tbz), `!= 0` (tbnz).
    CompareBranch {
        register: String,
        nonzero: bool,
        bit: Option<u32>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IrTerminator {
    Return,
    Branch(u64),
    CondBranch {
        condition: IrCondition,
        taken: u64,
        fallthrough: u64,
    },
    Trap,
    /// End of the decoded window without a hard terminator.
    WindowEnd,
    Unknown {
        mnemonic: String,
    },
}

impl IrTerminator {
    /// The addresses this terminator branches to, both arms of a
    /// conditional branch included. `None` when it can go somewhere that is
    /// not listed: an indirect branch (`br`, `jmp` through a register or
    /// memory, a jump table), or any other `Unknown` terminator.
    pub fn branch_targets(&self) -> Option<Vec<u64>> {
        match self {
            Self::Return | Self::Trap | Self::WindowEnd => Some(Vec::new()),
            Self::Branch(target) => Some(vec![*target]),
            Self::CondBranch {
                taken, fallthrough, ..
            } => Some(vec![*taken, *fallthrough]),
            Self::Unknown { .. } => None,
        }
    }
}

impl IrFunction {
    /// Every address that a branch or a direct call of the function goes
    /// to, or `None` when some terminator has targets that are not listed
    /// (see [`IrTerminator::branch_targets`]): then any instruction may be
    /// entered. A direct call can name an instruction of the function
    /// itself, inside a block (the lifter does not end a block at a
    /// call). A call through a register or memory is taken to go to
    /// another function, and is not listed. The start of a block is an
    /// entry as well, but is not listed here unless a branch or a call
    /// names it.
    pub fn branch_entries(&self) -> Option<std::collections::BTreeSet<u64>> {
        let mut entries = std::collections::BTreeSet::new();
        for block in &self.blocks {
            entries.extend(block.terminator.branch_targets()?);
            entries.extend(block.statements.iter().filter_map(|statement| match statement {
                IrStatement::Call {
                    target: IrCallTarget::Function(address) | IrCallTarget::Named { address, .. },
                    ..
                } => Some(*address),
                _ => None,
            }));
        }
        Some(entries)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrBlock {
    pub id: usize,
    pub start_address: u64,
    pub statements: Vec<IrStatement>,
    pub terminator: IrTerminator,
    /// Address of the instruction that ends the block. `None` when the
    /// block ends at the end of the decoded window, and in IR stored
    /// before sites were recorded.
    #[serde(default)]
    pub terminator_site: Option<u64>,
}

/// The architecture a function was lifted from; it fixes the registers the
/// renderer reads call arguments from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum IrArchitecture {
    /// AAPCS64: `x0` to `x7`. What IR stored before the field was recorded
    /// reads as.
    #[default]
    Arm64,
    /// System V x86_64: `rdi`, `rsi`, `rdx`, `rcx`, `r8`, `r9`.
    X86_64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IrFunction {
    pub entry_address: u64,
    pub blocks: Vec<IrBlock>,
    pub instruction_count: usize,
    pub unknown_count: usize,
    /// Mnemonic of each lifted instruction, by address. Recorded by the
    /// lifters; not serialized, so IR read back from storage has none.
    #[serde(default, skip_serializing)]
    pub mnemonics: std::collections::BTreeMap<u64, String>,
    /// The lifter that made the function. Part of the IR: it is serialized
    /// and compared.
    #[serde(default)]
    pub architecture: IrArchitecture,
}

/// Equality is that of the IR itself: the mnemonics are provenance, kept
/// out of the serialized form, so IR read back from storage equals the
/// lift it came from.
impl PartialEq for IrFunction {
    fn eq(&self, other: &Self) -> bool {
        // Destructured so that a field added later is a compile error
        // here until it is compared or left out on purpose.
        let Self {
            entry_address,
            blocks,
            instruction_count,
            unknown_count,
            mnemonics: _,
            architecture,
        } = self;
        *entry_address == other.entry_address
            && *blocks == other.blocks
            && *instruction_count == other.instruction_count
            && *unknown_count == other.unknown_count
            && *architecture == other.architecture
    }
}

impl Eq for IrFunction {}

/// Destination prefix of the statement that stands for an instruction
/// without effect on the modelled body (pointer authentication, branch
/// target markers, no-ops).
const ELIDED_PREFIX: &str = "_elided:";

/// The statement for such an instruction: an assignment of the
/// instruction's address to a name no register has. Passes treat it as a
/// write to an unused name; the renderer leaves it out of the body and
/// lists the instruction as elided.
pub(crate) fn elided_marker(mnemonic: &str, site: u64) -> IrStatement {
    IrStatement::Assign {
        destination: format!("{ELIDED_PREFIX}{mnemonic}"),
        expression: IrExpr::Value(IrValue::Const(site)),
        site,
    }
}

/// Mnemonic and address of the instruction an [`elided_marker`]
/// statement stands for; `None` for every other statement.
pub(crate) fn elided_instruction(statement: &IrStatement) -> Option<(&str, u64)> {
    match statement {
        IrStatement::Assign {
            destination,
            expression: IrExpr::Value(IrValue::Const(site)),
            ..
        } => Some((destination.strip_prefix(ELIDED_PREFIX)?, *site)),
        _ => None,
    }
}

fn register_of(operand: &Operand) -> Option<String> {
    match operand {
        Operand::Register(register) => Some(register.clone()),
        Operand::QualifiedRegister { register, .. } => Some(register.clone()),
        _ => None,
    }
}

fn operand_expr(operand: Option<&Operand>) -> IrExpr {
    match operand {
        Some(Operand::Register(register)) | Some(Operand::QualifiedRegister { register, .. }) => {
            IrExpr::Value(IrValue::Register(register.clone()))
        }
        Some(Operand::ImmediateSigned(value)) => IrExpr::Value(IrValue::Const(*value as u64)),
        Some(Operand::ImmediateUnsigned(value)) => IrExpr::Value(IrValue::Const(*value)),
        Some(Operand::Label(target)) => IrExpr::Value(IrValue::Const(*target)),
        // An operand form without modelled semantics (a shifted or
        // extended register, a memory operand of an arithmetic
        // instruction). Its text is kept so that two different unmodelled
        // operands do not compare equal.
        Some(other) => IrExpr::Value(IrValue::Unknown(other.to_string())),
        None => IrExpr::Value(IrValue::Unknown("operand".to_string())),
    }
}

fn memory_expr_from(operand: &Operand) -> Option<IrExpr> {
    match operand {
        Operand::Memory {
            base,
            index,
            index_modifier,
            displacement,
            ..
        } => {
            // Segment-prefixed memory (fs:/gs:) → SegmentAddr.
            if base == "fs" || base == "gs" {
                return Some(IrExpr::SegmentAddr {
                    segment: base.clone(),
                    displacement: *displacement,
                });
            }
            match (index, index_modifier) {
                (Some(index), Some(modifier)) => {
                    let scale = modifier
                        .strip_prefix('*')
                        .and_then(|n| n.parse::<u64>().ok())
                        .unwrap_or(1);
                    Some(IrExpr::IndexedAddr {
                        base: base.clone(),
                        index: index.clone(),
                        scale,
                        displacement: *displacement,
                    })
                }
                (Some(index), None) => Some(IrExpr::IndexedAddr {
                    base: base.clone(),
                    index: index.clone(),
                    scale: 1,
                    displacement: *displacement,
                }),
                _ => Some(IrExpr::AddrOf {
                    base: base.clone(),
                    displacement: *displacement,
                }),
            }
        }
        _ => None,
    }
}

/// Whether the loader marked `instruction` as holding a relocation field
/// it did not apply (an object file): its operand there is a placeholder.
pub(super) fn holds_unapplied_relocation(instruction: &damsel_core::DecodedInstruction) -> bool {
    instruction.annotations.iter().any(|annotation| {
        matches!(annotation, damsel_core::Annotation::Relocation { kind, .. }
            if kind == damsel_core::UNAPPLIED_RELOCATION)
    })
}
