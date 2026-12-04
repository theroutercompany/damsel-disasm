//! Readable text for Itanium C++ names (`_Z…`, on Mach-O `__Z…`), with a
//! hard bound on the work for one name.
//!
//! A symbol name comes from an untrusted file, so one name must never be
//! able to cost more than a fixed amount. Three counts bound a call, and
//! none of them is a time:
//!
//! - **steps**: one counter for parsing and printing together. Every
//!   parser call, every loop iteration, every printed node and every 32
//!   bytes written charge it. Nodes and table entries are made only
//!   inside a charged step, so the same number bounds memory.
//! - **depth**: nesting of the parser and of the printer, which bounds
//!   the stack.
//! - **output bytes**: the length of the readable text.
//!
//! The parser is predictive: it decides on the next one or two bytes and
//! never goes back. Nodes live in one arena and name each other by index;
//! a substitution or a template parameter shares a node, so the printer
//! walks a graph and is charged per visit.
//!
//! Only part of the grammar is read. A construct outside it (an
//! expression as a template argument, `decltype`, a template-parameter
//! declaration, a `requires` clause, a module name, a block invoke
//! function, …) is [`Stop::Unsupported`]; the caller keeps the raw name.
//! Nothing is guessed. The text for a name that is read is, byte for
//! byte, what LLVM 20.1.2 prints for it (`llvm-cxxfilt`), long forms such
//! as `std::basic_string<char, std::char_traits<char>,
//! std::allocator<char>>` included.
//!
//! What the [`Limits`] fields mean here:
//!
//! - `steps`: work units for parse and print together. One per parser
//!   call, per loop iteration, per printed node, and per 32 bytes
//!   written.
//! - `depth`: nesting depth of the parser and of the printer. This is
//!   what bounds the stack, and the stack a call needs grows in
//!   proportion to it: at worst about 1.7 KiB for each level in an
//!   unoptimised build and about 0.2 KiB in an optimised one. Nothing
//!   here looks at the stack that is left, so a caller that raises the
//!   depth has to run the call on a stack that is large enough for it.
//! - `output_bytes`: bytes of readable text.
//!
//! [`demangle_with_usage`] reports the work of a call as a [`Usage`].
//!
//! The caller applies its own cap on the length of the name. A longer
//! name is safe here too: the step bound holds for every input.

#![forbid(unsafe_code)]

pub use crate::bounds::{Limits, Stop, Usage};

/// The bounds [`demangle`] works within. The largest need measured on
/// names of real libraries is about a tenth of the step bound; a name
/// with a template nested forty levels deep needs half of the depth
/// bound. The depth is chosen so that the parser and the printer fit a
/// thread with 1 MiB of stack in an unoptimised build: the most measured
/// at this depth is under 448 KiB there, and under 64 KiB in an optimised
/// build.
pub const DEFAULT_LIMITS: Limits = Limits {
    steps: 16_384,
    depth: 256,
    output_bytes: 16_384,
};

/// Changes whenever the text for any name can change (a fix, a new
/// construct). A stored readable name is keyed by it.
pub const VERSION: u32 = 1;

/// Counts of one call. For tests of the bound. Not for callers.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    /// Steps charged; never more than `Limits::steps`.
    pub steps: u32,
    /// Nodes made by the parser.
    pub nodes: u32,
    /// Deepest nesting reached; at most one more than `Limits::depth`.
    pub max_depth: u32,
    /// Bytes written by the printer, erased ones included.
    pub bytes_written: u64,
}

/// `_Z…` or `__Z…` to readable text within [`DEFAULT_LIMITS`]; `None` for
/// anything else.
pub fn demangle(mangled: &str) -> Option<String> {
    demangle_with(mangled, &DEFAULT_LIMITS).ok()
}

/// `_Z…` or `__Z…` to readable text within `limits`.
///
/// The steps and the output bound the time and the memory for any input.
/// The stack is bounded by `limits.depth` alone and grows with it; see
/// `Limits::depth` (see the module documentation) before raising it above
/// the default.
pub fn demangle_with(mangled: &str, limits: &Limits) -> Result<String, Stop> {
    demangle_with_stats(mangled, limits).0
}

/// [`demangle_with`], and the [`Usage`] of the call, with the text on
/// success and with the stop on a failure.
///
/// `steps` is the steps charged, never more than `limits.steps`.
/// `output_bytes` is every byte the printer wrote, bytes it later erased
/// included, so it is at least the length of the text and may be more
/// (the output bound is checked against the text as it stands, which is
/// never longer). It saturates at `usize::MAX`. On a stop it is what was
/// written before the stop.
///
/// After a call that returned text, a call given `Limits { steps:
/// usage.steps, output_bytes: usage.output_bytes, ..}` and the same depth
/// reads the same name to the same text with the same usage: it charges
/// the same steps and its text never outgrows the bytes written. This
/// does not hold after `Stop::Output`: the bytes written there can exceed
/// the bound that was given, so they are a larger budget than the one
/// that stopped the call.
pub fn demangle_with_usage(mangled: &str, limits: &Limits) -> (Result<String, Stop>, Usage) {
    let (result, stats) = demangle_with_stats(mangled, limits);
    let usage = Usage {
        steps: stats.steps,
        output_bytes: usize::try_from(stats.bytes_written).unwrap_or(usize::MAX),
    };
    (result, usage)
}

/// [`demangle_with`], and what the call cost. For tests of the bound.
#[doc(hidden)]
pub fn demangle_with_stats(mangled: &str, limits: &Limits) -> (Result<String, Stop>, Stats) {
    let mut d = Demangler::new(mangled.as_bytes(), limits);
    let result = d.run();
    let stats = Stats {
        steps: d.steps,
        nodes: d.nodes.len() as u32,
        max_depth: d.deepest,
        bytes_written: d.bytes_written,
    };
    let text = result.and_then(|()| String::from_utf8(d.out).map_err(|_| Stop::Malformed));
    (text, stats)
}

type R<T> = Result<T, Stop>;

/// Bytes of output that one step pays for.
const BYTES_PER_STEP: u64 = 32;

/// Answers to "does this node print something on the right of a
/// declarator", "is it an array", "is it a function": known when the node
/// is made, or asked of the node it stands for when printing.
const NO: u8 = 0;
const YES: u8 = 1;
const UNKNOWN: u8 = 2;

/// "No node" in a node field.
const NONE: u32 = u32::MAX;

const Q_CONST: u8 = 1;
const Q_VOLATILE: u8 = 2;
const Q_RESTRICT: u8 = 4;

/// Which cached answer [`Demangler::has`] reads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ask {
    Rhs,
    Array,
    Function,
}

/// A run of node indexes in `Demangler::lists`.
#[derive(Clone, Copy)]
struct List {
    at: u32,
    len: u32,
}

/// One node. A `u32` field is the index of another node, made earlier.
#[derive(Clone, Copy)]
enum Kind<'a> {
    Text(&'a [u8]),
    /// `scope::name`.
    Nested(u32, u32),
    /// `name<args>`; the second node is a `TemplateArgs`.
    Template(u32, u32),
    TemplateArgs(List),
    /// A `J…E` argument pack as written.
    ArgPack(List),
    /// A template parameter that stands for a pack.
    ParamPack(List),
    /// `Dp`: the pattern, printed once per pack element.
    PackExpansion(u32),
    /// `Sa`, `Sb`, `Ss`, `Si`, `So`, `Sd`; `true` once it names a
    /// constructor's class and is printed in its long form.
    Special(u8, bool),
    /// A constructor (`false`) or destructor (`true`) of the class node.
    CtorDtor(u32, bool),
    Conversion(u32),
    LiteralOperator(u32),
    AbiTag(u32, &'a [u8]),
    UnnamedType(&'a [u8]),
    Lambda(List, &'a [u8]),
    /// `encoding::entity`.
    Local(u32, u32),
    Qualified(u32, u8),
    Pointer(u32),
    /// The second field is `true` for `&&`.
    Reference(u32, bool),
    /// Class, then member type.
    PointerToMember(u32, u32),
    Array(u32, &'a [u8]),
    Function {
        ret: u32,
        params: List,
        cv: u8,
        refq: u8,
        exception: u32,
    },
    Encoding {
        ret: u32,
        name: u32,
        params: List,
        cv: u8,
        refq: u8,
    },
    /// `vtable for `, `guard variable for `, … and the entity.
    Prefixed(&'static str, u32),
    CtorVtable(u32, u32),
    /// A `.suffix` after the encoding (`.cold`, `.constprop.0`).
    DotSuffix(u32, &'a [u8]),
    IntLiteral(&'static str, &'a [u8]),
    Bool(bool),
    EnumLiteral(u32, &'a [u8]),
    VendorQualified(u32, &'a [u8], u32),
    Postfix(u32, &'static str),
    /// `struct`, `union` or `enum`, and the name.
    Elaborated(&'static str, u32),
    DynamicExceptionSpec(List),
    FloatN(&'a [u8]),
    /// `u…I type E`: a vendor type transform.
    Transformed(&'a [u8], u32),
}

#[derive(Clone, Copy)]
struct Node<'a> {
    kind: Kind<'a>,
    rhs: u8,
    array: u8,
    function: u8,
}

/// What the parser learns about the name of an encoding.
#[derive(Default)]
struct NameState {
    ctor_dtor_conversion: bool,
    ends_with_template_args: bool,
    cv: u8,
    refq: u8,
}

/// Operator encodings in byte order, for a binary search. An empty text
/// is an encoding that only an expression may hold.
static OPERATORS: &[(&[u8; 2], &str)] = &[
    (b"aN", "operator&="),
    (b"aS", "operator="),
    (b"aa", "operator&&"),
    (b"ad", "operator&"),
    (b"an", "operator&"),
    (b"at", ""),
    (b"aw", "operator co_await"),
    (b"az", ""),
    (b"cc", ""),
    (b"cl", "operator()"),
    (b"cm", "operator,"),
    (b"co", "operator~"),
    (b"cp", "operator()"),
    (b"cv", "cv"),
    (b"dV", "operator/="),
    (b"da", "operator delete[]"),
    (b"dc", ""),
    (b"de", "operator*"),
    (b"dl", "operator delete"),
    (b"ds", ""),
    (b"dt", ""),
    (b"dv", "operator/"),
    (b"eO", "operator^="),
    (b"eo", "operator^"),
    (b"eq", "operator=="),
    (b"ge", "operator>="),
    (b"gt", "operator>"),
    (b"ix", "operator[]"),
    (b"lS", "operator<<="),
    (b"le", "operator<="),
    (b"ls", "operator<<"),
    (b"lt", "operator<"),
    (b"mI", "operator-="),
    (b"mL", "operator*="),
    (b"mi", "operator-"),
    (b"ml", "operator*"),
    (b"mm", "operator--"),
    (b"na", "operator new[]"),
    (b"ne", "operator!="),
    (b"ng", "operator-"),
    (b"nt", "operator!"),
    (b"nw", "operator new"),
    (b"oR", "operator|="),
    (b"oo", "operator||"),
    (b"or", "operator|"),
    (b"pL", "operator+="),
    (b"pl", "operator+"),
    (b"pm", "->*"),
    (b"pp", "operator++"),
    (b"ps", "operator+"),
    (b"pt", "operator->"),
    (b"qu", "operator?"),
    (b"rM", "operator%="),
    (b"rS", "operator>>="),
    (b"rc", ""),
    (b"rm", "operator%"),
    (b"rs", "operator>>"),
    (b"sc", ""),
    (b"ss", "operator<=>"),
    (b"st", ""),
    (b"sz", ""),
    (b"te", ""),
    (b"ti", ""),
];

/// Builtin types of one letter.
fn builtin_one(c: u8) -> Option<&'static str> {
    Some(match c {
        b'v' => "void",
        b'w' => "wchar_t",
        b'b' => "bool",
        b'c' => "char",
        b'a' => "signed char",
        b'h' => "unsigned char",
        b's' => "short",
        b't' => "unsigned short",
        b'i' => "int",
        b'j' => "unsigned int",
        b'l' => "long",
        b'm' => "unsigned long",
        b'x' => "long long",
        b'y' => "unsigned long long",
        b'n' => "__int128",
        b'o' => "unsigned __int128",
        b'f' => "float",
        b'd' => "double",
        b'e' => "long double",
        b'g' => "__float128",
        b'z' => "...",
        _ => return None,
    })
}

/// Builtin types spelled `D` and one more letter.
fn builtin_d(c: u8) -> Option<&'static str> {
    Some(match c {
        b'd' => "decimal64",
        b'e' => "decimal128",
        b'f' => "decimal32",
        b'h' => "half",
        b'i' => "char32_t",
        b's' => "char16_t",
        b'u' => "char8_t",
        b'a' => "auto",
        b'c' => "decltype(auto)",
        b'n' => "std::nullptr_t",
        _ => return None,
    })
}

/// The type of an integer literal, as its suffix or its cast.
fn int_literal_type(c: u8) -> Option<&'static str> {
    Some(match c {
        b'w' => "wchar_t",
        b'c' => "char",
        b'a' => "signed char",
        b'h' => "unsigned char",
        b's' => "short",
        b't' => "unsigned short",
        b'i' => "",
        b'j' => "u",
        b'l' => "l",
        b'm' => "ul",
        b'x' => "ll",
        b'y' => "ull",
        b'n' => "__int128",
        b'o' => "unsigned __int128",
        _ => return None,
    })
}

fn special_base(kind: u8, expanded: bool) -> &'static str {
    match (kind, expanded) {
        (0, _) => "allocator",
        (1, _) => "basic_string",
        (2, true) => "basic_string",
        (2, false) => "string",
        (3, true) => "basic_istream",
        (3, false) => "istream",
        (4, true) => "basic_ostream",
        (4, false) => "ostream",
        (_, true) => "basic_iostream",
        (_, false) => "iostream",
    }
}

struct Demangler<'a> {
    input: &'a [u8],
    at: usize,
    nodes: Vec<Node<'a>>,
    /// Finished lists, each a run that a `List` names.
    lists: Vec<u32>,
    /// The list being collected; a finished one moves to `lists`.
    pending: Vec<u32>,
    substitutions: Vec<u32>,
    /// Arguments of the template whose parameters `T_`, `T0_`, … name.
    outer_args: Vec<u32>,
    /// One entry per template-parameter level in scope: `true` for the
    /// level that `outer_args` holds, `false` for a lambda's `auto` level.
    param_levels: Vec<bool>,
    lambda_level: usize,
    try_template_args: bool,
    in_conversion: bool,
    steps: u32,
    max_steps: u32,
    depth: u32,
    max_depth: u32,
    deepest: u32,
    // Printer state.
    out: Vec<u8>,
    max_out: usize,
    bytes_written: u64,
    pack_index: u32,
    pack_len: u32,
}

impl<'a> Demangler<'a> {
    fn new(input: &'a [u8], limits: &Limits) -> Self {
        Demangler {
            input,
            at: 0,
            nodes: Vec::new(),
            lists: Vec::new(),
            pending: Vec::new(),
            substitutions: Vec::new(),
            outer_args: Vec::new(),
            param_levels: Vec::new(),
            lambda_level: usize::MAX,
            try_template_args: true,
            in_conversion: false,
            steps: 0,
            max_steps: limits.steps,
            depth: 0,
            max_depth: limits.depth,
            deepest: 0,
            out: Vec::new(),
            max_out: limits.output_bytes,
            bytes_written: 0,
            pack_index: u32::MAX,
            pack_len: u32::MAX,
        }
    }

    fn run(&mut self) -> R<()> {
        let root = self.mangled_name()?;
        self.depth = 0;
        self.print(root)
    }

    // ------------------------------------------------------------ bounds

    /// Charges one unit of work. Every loop iteration and every parser or
    /// printer call goes through here; nothing in this file loops or
    /// recurses without it.
    fn step(&mut self) -> R<()> {
        if self.steps >= self.max_steps {
            return Err(Stop::Steps);
        }
        self.steps += 1;
        Ok(())
    }

    /// One step, one level deeper. The caller takes the level back with
    /// [`Self::leave`] when its work returns.
    fn enter(&mut self) -> R<()> {
        self.step()?;
        self.depth = self.depth.saturating_add(1);
        if self.depth > self.deepest {
            self.deepest = self.depth;
        }
        if self.depth > self.max_depth {
            return Err(Stop::Depth);
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    // ------------------------------------------------------------ input

    fn look(&self) -> u8 {
        self.look_at(0)
    }

    /// The byte `n` after the cursor, or 0 past the end.
    fn look_at(&self, n: usize) -> u8 {
        self.at
            .checked_add(n)
            .and_then(|i| self.input.get(i))
            .copied()
            .unwrap_or(0)
    }

    fn rest(&self) -> &'a [u8] {
        self.input.get(self.at..).unwrap_or(&[])
    }

    fn left(&self) -> usize {
        self.input.len().saturating_sub(self.at)
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.at < self.input.len() && self.input[self.at] == c {
            self.at += 1;
            true
        } else {
            false
        }
    }

    /// `text` is a short constant, so the comparison is constant work.
    fn eat_str(&mut self, text: &[u8]) -> bool {
        if self.rest().starts_with(text) {
            self.at += text.len();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, c: u8) -> R<()> {
        if self.eat(c) {
            Ok(())
        } else {
            Err(Stop::Malformed)
        }
    }

    /// Moves over `n` bytes the caller has looked at.
    fn skip(&mut self, n: usize) {
        self.at = self.at.saturating_add(n).min(self.input.len());
    }

    // ------------------------------------------------------------ nodes

    fn make(&mut self, kind: Kind<'a>) -> u32 {
        self.make_with(kind, NO, NO, NO)
    }

    fn make_with(&mut self, kind: Kind<'a>, rhs: u8, array: u8, function: u8) -> u32 {
        self.nodes.push(Node {
            kind,
            rhs,
            array,
            function,
        });
        (self.nodes.len() - 1) as u32
    }

    fn text(&mut self, text: &'a [u8]) -> u32 {
        self.make(Kind::Text(text))
    }

    fn literal(&mut self, text: &'static str) -> u32 {
        self.make(Kind::Text(text.as_bytes()))
    }

    fn node(&self, n: u32) -> Node<'a> {
        self.nodes[n as usize]
    }

    /// Moves the entries collected since `begin` into a finished list.
    /// Each entry was pushed inside a charged step.
    fn finish_list(&mut self, begin: usize) -> List {
        let at = self.lists.len() as u32;
        let len = (self.pending.len() - begin) as u32;
        self.lists.extend_from_slice(&self.pending[begin..]);
        self.pending.truncate(begin);
        List { at, len }
    }

    fn item(&self, list: List, i: u32) -> u32 {
        self.lists[(list.at + i) as usize]
    }

    // ------------------------------------------------------------ lexical

    /// Digits, after an `n` when a negative number is allowed. Empty when
    /// no digit follows; an `n` stays consumed then, as the reference does.
    fn number(&mut self, allow_negative: bool) -> R<&'a [u8]> {
        let start = self.at;
        if allow_negative {
            self.eat(b'n');
        }
        if !self.look().is_ascii_digit() {
            return Ok(&self.input[start..start]);
        }
        while self.look().is_ascii_digit() {
            self.step()?;
            self.at += 1;
        }
        Ok(&self.input[start..self.at])
    }

    fn positive(&mut self) -> R<u64> {
        if !self.look().is_ascii_digit() {
            return Err(Stop::Malformed);
        }
        let mut value: u64 = 0;
        while self.look().is_ascii_digit() {
            self.step()?;
            value = value.checked_mul(10).ok_or(Stop::Malformed)?;
            value = value
                .checked_add(u64::from(self.look() - b'0'))
                .ok_or(Stop::Malformed)?;
            self.at += 1;
        }
        Ok(value)
    }

    /// A length and that many bytes.
    fn bare_source_name(&mut self) -> R<&'a [u8]> {
        let len = self.positive()?;
        if len == 0 || len > self.left() as u64 {
            return Err(Stop::Malformed);
        }
        let len = len as usize;
        let name = &self.input[self.at..self.at + len];
        self.at += len;
        Ok(name)
    }

    fn cv_qualifiers(&mut self) -> u8 {
        let mut quals = 0;
        if self.eat(b'r') {
            quals |= Q_RESTRICT;
        }
        if self.eat(b'V') {
            quals |= Q_VOLATILE;
        }
        if self.eat(b'K') {
            quals |= Q_CONST;
        }
        quals
    }

    /// A base-36 sequence id (digits and upper-case letters). `None` when
    /// none starts here.
    fn seq_id(&mut self) -> R<Option<u64>> {
        let c = self.look();
        if !(c.is_ascii_digit() || c.is_ascii_uppercase()) {
            return Ok(None);
        }
        let mut id: u64 = 0;
        loop {
            self.step()?;
            let c = self.look();
            let digit = if c.is_ascii_digit() {
                u64::from(c - b'0')
            } else if c.is_ascii_uppercase() {
                u64::from(c - b'A') + 10
            } else {
                return Ok(Some(id));
            };
            id = id.wrapping_mul(36).wrapping_add(digit);
            self.at += 1;
        }
    }

    /// Skips a discriminator of a local name: `_d`, `__ddd_`, or digits
    /// up to the end of the name.
    fn discriminator(&mut self) -> R<()> {
        let end = self.input.len();
        if self.at >= end {
            return Ok(());
        }
        if self.look() == b'_' {
            let next = self.look_at(1);
            if self.at + 1 < end && next.is_ascii_digit() {
                self.at += 2;
            } else if self.at + 1 < end && next == b'_' {
                let mut t = self.at + 2;
                while t < end && self.input[t].is_ascii_digit() {
                    self.step()?;
                    t += 1;
                }
                if t < end && self.input[t] == b'_' {
                    self.at = t + 1;
                }
            }
        } else if self.look().is_ascii_digit() {
            let mut t = self.at + 1;
            while t < end && self.input[t].is_ascii_digit() {
                self.step()?;
                t += 1;
            }
            if t == end {
                self.at = end;
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------ parser

    fn mangled_name(&mut self) -> R<u32> {
        if !(self.eat_str(b"_Z") || self.eat_str(b"__Z")) {
            if self.rest().starts_with(b"___Z") || self.rest().starts_with(b"____Z") {
                // A block invoke function.
                return Err(Stop::Unsupported);
            }
            return Err(Stop::Malformed);
        }
        let mut encoding = self.encoding()?;
        if self.at < self.input.len() && self.look() == b'.' {
            let suffix = self.rest();
            encoding = self.make(Kind::DotSuffix(encoding, suffix));
            self.at = self.input.len();
        }
        if self.left() != 0 {
            return Err(Stop::Malformed);
        }
        Ok(encoding)
    }

    fn encoding(&mut self) -> R<u32> {
        self.enter()?;
        // An encoding has its own template parameters.
        let saved_levels = std::mem::take(&mut self.param_levels);
        let saved_args = std::mem::take(&mut self.outer_args);
        let r = self.encoding_inner();
        self.param_levels = saved_levels;
        self.outer_args = saved_args;
        self.leave();
        r
    }

    fn end_of_encoding(&self) -> bool {
        self.left() == 0 || matches!(self.look(), b'E' | b'.' | b'_')
    }

    fn encoding_inner(&mut self) -> R<u32> {
        if matches!(self.look(), b'G' | b'T') {
            return self.special_name();
        }
        let mut state = NameState::default();
        let name = self.name(Some(&mut state))?;
        if self.end_of_encoding() {
            return Ok(name);
        }
        if self.rest().starts_with(b"Ua9enable_ifI") {
            return Err(Stop::Unsupported);
        }
        let mut ret = NONE;
        if !state.ctor_dtor_conversion && state.ends_with_template_args {
            ret = self.ty()?;
        }
        let params = self.encoding_params()?;
        Ok(self.make_with(
            Kind::Encoding {
                ret,
                name,
                params,
                cv: state.cv,
                refq: state.refq,
            },
            YES,
            NO,
            YES,
        ))
    }

    fn encoding_params(&mut self) -> R<List> {
        let begin = self.pending.len();
        if !self.eat(b'v') {
            loop {
                self.step()?;
                let param = self.ty()?;
                self.pending.push(param);
                if self.end_of_encoding() {
                    break;
                }
                if self.look() == b'Q' {
                    // A trailing requires clause.
                    return Err(Stop::Unsupported);
                }
            }
        }
        if self.look() == b'Q' {
            return Err(Stop::Unsupported);
        }
        Ok(self.finish_list(begin))
    }

    fn call_offset(&mut self) -> R<()> {
        if self.eat(b'h') {
            if self.number(true)?.is_empty() || !self.eat(b'_') {
                return Err(Stop::Malformed);
            }
            return Ok(());
        }
        if self.eat(b'v') {
            if self.number(true)?.is_empty() || !self.eat(b'_') {
                return Err(Stop::Malformed);
            }
            if self.number(true)?.is_empty() || !self.eat(b'_') {
                return Err(Stop::Malformed);
            }
            return Ok(());
        }
        Err(Stop::Malformed)
    }

    fn special_name(&mut self) -> R<u32> {
        self.enter()?;
        let r = if self.look() == b'T' {
            self.special_name_t()
        } else {
            self.special_name_g()
        };
        self.leave();
        r
    }

    fn special_name_t(&mut self) -> R<u32> {
        let second = self.look_at(1);
        let simple = match second {
            b'V' => Some("vtable for "),
            b'T' => Some("VTT for "),
            b'I' => Some("typeinfo for "),
            b'S' => Some("typeinfo name for "),
            _ => None,
        };
        if let Some(prefix) = simple {
            self.skip(2);
            let ty = self.ty()?;
            return Ok(self.make(Kind::Prefixed(prefix, ty)));
        }
        match second {
            // A template parameter object.
            b'A' => Err(Stop::Unsupported),
            b'c' => {
                self.skip(2);
                self.call_offset()?;
                self.call_offset()?;
                let encoding = self.encoding()?;
                Ok(self.make(Kind::Prefixed("covariant return thunk to ", encoding)))
            }
            b'C' => {
                self.skip(2);
                let first = self.ty()?;
                if self.number(true)?.is_empty() || !self.eat(b'_') {
                    return Err(Stop::Malformed);
                }
                let second = self.ty()?;
                Ok(self.make(Kind::CtorVtable(second, first)))
            }
            b'W' | b'H' => {
                self.skip(2);
                let name = self.name(None)?;
                let prefix = if second == b'W' {
                    "thread-local wrapper routine for "
                } else {
                    "thread-local initialization routine for "
                };
                Ok(self.make(Kind::Prefixed(prefix, name)))
            }
            _ => {
                self.skip(1);
                let prefix = if self.look() == b'v' {
                    "virtual thunk to "
                } else {
                    "non-virtual thunk to "
                };
                self.call_offset()?;
                let encoding = self.encoding()?;
                Ok(self.make(Kind::Prefixed(prefix, encoding)))
            }
        }
    }

    fn special_name_g(&mut self) -> R<u32> {
        match self.look_at(1) {
            b'V' => {
                self.skip(2);
                let name = self.name(None)?;
                Ok(self.make(Kind::Prefixed("guard variable for ", name)))
            }
            b'R' => {
                self.skip(2);
                let name = self.name(None)?;
                let had_seq = self.seq_id()?.is_some();
                if !self.eat(b'_') && had_seq {
                    return Err(Stop::Malformed);
                }
                Ok(self.make(Kind::Prefixed("reference temporary for ", name)))
            }
            // A module initializer.
            b'I' => Err(Stop::Unsupported),
            _ => Err(Stop::Malformed),
        }
    }

    fn name(&mut self, state: Option<&mut NameState>) -> R<u32> {
        self.enter()?;
        let r = self.name_inner(state);
        self.leave();
        r
    }

    fn name_inner(&mut self, mut state: Option<&mut NameState>) -> R<u32> {
        match self.look() {
            b'N' => return self.nested_name(state),
            b'Z' => return self.local_name(state),
            _ => {}
        }
        let mut is_substitution = false;
        let name = self.unscoped_name(state.as_deref_mut(), Some(&mut is_substitution))?;
        if self.look() == b'I' {
            if !is_substitution {
                self.substitutions.push(name);
            }
            let args = self.template_args(state.is_some())?;
            if let Some(state) = state {
                state.ends_with_template_args = true;
            }
            return Ok(self.make(Kind::Template(name, args)));
        }
        if is_substitution {
            return Err(Stop::Malformed);
        }
        Ok(name)
    }

    fn unscoped_name(
        &mut self,
        state: Option<&mut NameState>,
        is_substitution: Option<&mut bool>,
    ) -> R<u32> {
        let mut std_scope = None;
        if self.eat_str(b"St") {
            std_scope = Some(self.literal("std"));
        }
        if self.look() == b'S' {
            let substitution = self.substitution()?;
            return match (is_substitution, std_scope) {
                (Some(flag), None) => {
                    *flag = true;
                    Ok(substitution)
                }
                _ => Err(Stop::Malformed),
            };
        }
        self.unqualified_name(state, &mut std_scope)
    }

    fn local_name(&mut self, state: Option<&mut NameState>) -> R<u32> {
        self.expect(b'Z')?;
        let encoding = self.encoding()?;
        self.expect(b'E')?;
        if self.eat(b's') {
            self.discriminator()?;
            let entity = self.literal("string literal");
            return Ok(self.make(Kind::Local(encoding, entity)));
        }
        // The entity is named outside the function's template parameters.
        let saved_levels = std::mem::take(&mut self.param_levels);
        let saved_args = std::mem::take(&mut self.outer_args);
        let r = self.local_entity(encoding, state);
        self.param_levels = saved_levels;
        self.outer_args = saved_args;
        r
    }

    fn local_entity(&mut self, encoding: u32, state: Option<&mut NameState>) -> R<u32> {
        if self.eat(b'd') {
            self.number(true)?;
            self.expect(b'_')?;
            let entity = self.name(state)?;
            return Ok(self.make(Kind::Local(encoding, entity)));
        }
        let entity = self.name(state)?;
        self.discriminator()?;
        Ok(self.make(Kind::Local(encoding, entity)))
    }

    fn nested_name(&mut self, mut state: Option<&mut NameState>) -> R<u32> {
        self.expect(b'N')?;
        if self.look() == b'H' {
            // An explicit object parameter.
            return Err(Stop::Unsupported);
        }
        let cv = self.cv_qualifiers();
        let mut refq = 0;
        if self.eat(b'O') {
            refq = 2;
        } else if self.eat(b'R') {
            refq = 1;
        }
        if let Some(state) = state.as_deref_mut() {
            state.cv = cv;
            state.refq = refq;
        }
        let mut so_far: Option<u32> = None;
        while !self.eat(b'E') {
            self.step()?;
            if let Some(state) = state.as_deref_mut() {
                state.ends_with_template_args = false;
            }
            let component = self.nested_component(state.as_deref_mut(), &mut so_far)?;
            so_far = Some(component.0);
            if component.1 {
                self.substitutions.push(component.0);
                self.eat(b'M');
            }
        }
        let Some(name) = so_far else {
            return Err(Stop::Malformed);
        };
        if self.substitutions.pop().is_none() {
            return Err(Stop::Malformed);
        }
        Ok(name)
    }

    /// One component of a nested name: the name so far with it, and
    /// whether that name becomes a substitution candidate.
    fn nested_component(
        &mut self,
        mut state: Option<&mut NameState>,
        so_far: &mut Option<u32>,
    ) -> R<(u32, bool)> {
        let c = self.look();
        if c == b'T' {
            if so_far.is_some() {
                return Err(Stop::Malformed);
            }
            return Ok((self.template_param()?, true));
        }
        if c == b'I' {
            let Some(previous) = *so_far else {
                return Err(Stop::Malformed);
            };
            let args = self.template_args(state.is_some())?;
            if matches!(self.node(previous).kind, Kind::Template(..)) {
                return Err(Stop::Malformed);
            }
            if let Some(state) = state.as_deref_mut() {
                state.ends_with_template_args = true;
            }
            return Ok((self.make(Kind::Template(previous, args)), true));
        }
        if c == b'D' && matches!(self.look_at(1), b't' | b'T') {
            // A decltype as a scope.
            return Err(Stop::Unsupported);
        }
        if c == b'S' {
            let scope = if self.look_at(1) == b't' {
                self.skip(2);
                self.literal("std")
            } else {
                self.substitution()?
            };
            if so_far.is_some() {
                return Err(Stop::Malformed);
            }
            return Ok((scope, false));
        }
        Ok((self.unqualified_name(state, so_far)?, true))
    }

    fn unqualified_name(
        &mut self,
        state: Option<&mut NameState>,
        scope: &mut Option<u32>,
    ) -> R<u32> {
        self.enter()?;
        let r = self.unqualified_name_inner(state, scope);
        self.leave();
        r
    }

    fn unqualified_name_inner(
        &mut self,
        mut state: Option<&mut NameState>,
        scope: &mut Option<u32>,
    ) -> R<u32> {
        if self.look() == b'W' {
            // A module name.
            return Err(Stop::Unsupported);
        }
        if scope.is_some() && self.look() == b'F' {
            // A member-like friend.
            return Err(Stop::Unsupported);
        }
        self.eat(b'L');
        let c = self.look();
        let mut name = if (b'1'..=b'9').contains(&c) {
            self.source_name()?
        } else if c == b'U' {
            self.unnamed_type(state.is_some())?
        } else if self.rest().starts_with(b"DC") {
            // A structured binding.
            return Err(Stop::Unsupported);
        } else if c == b'C' || c == b'D' {
            let Some(class) = scope.as_mut() else {
                return Err(Stop::Malformed);
            };
            self.ctor_dtor(class, state.as_deref_mut())?
        } else {
            self.operator_name(state)?
        };
        name = self.abi_tags(name)?;
        if let Some(scope) = *scope {
            name = self.make(Kind::Nested(scope, name));
        }
        Ok(name)
    }

    fn abi_tags(&mut self, mut name: u32) -> R<u32> {
        while self.eat(b'B') {
            self.step()?;
            let tag = self.bare_source_name()?;
            let base = self.node(name);
            name = self.make_with(Kind::AbiTag(name, tag), base.rhs, base.array, base.function);
        }
        Ok(name)
    }

    fn source_name(&mut self) -> R<u32> {
        let name = self.bare_source_name()?;
        if name.starts_with(b"_GLOBAL__N") {
            return Ok(self.literal("(anonymous namespace)"));
        }
        Ok(self.text(name))
    }

    fn unnamed_type(&mut self, has_state: bool) -> R<u32> {
        if has_state {
            self.param_levels.clear();
        }
        if self.eat_str(b"Ut") {
            let count = self.number(false)?;
            self.expect(b'_')?;
            return Ok(self.make(Kind::UnnamedType(count)));
        }
        if self.eat_str(b"Ul") {
            let saved_level = self.lambda_level;
            let levels = self.param_levels.len();
            self.lambda_level = levels;
            let r = self.lambda();
            self.param_levels.truncate(levels);
            self.lambda_level = saved_level;
            return r;
        }
        if self.rest().starts_with(b"Ub") {
            // A block literal.
            return Err(Stop::Unsupported);
        }
        Err(Stop::Malformed)
    }

    /// The parameter types and the number of a lambda, after `Ul`.
    fn lambda(&mut self) -> R<u32> {
        if self.look() == b'T' && b"yptnk".contains(&self.look_at(1)) {
            // An explicit template-parameter declaration.
            return Err(Stop::Unsupported);
        }
        if self.look() == b'Q' {
            return Err(Stop::Unsupported);
        }
        let begin = self.pending.len();
        if !self.eat(b'v') {
            loop {
                self.step()?;
                let param = self.ty()?;
                self.pending.push(param);
                if self.look() == b'E' {
                    break;
                }
                if self.look() == b'Q' {
                    return Err(Stop::Unsupported);
                }
            }
        }
        let params = self.finish_list(begin);
        self.expect(b'E')?;
        let count = self.number(false)?;
        self.expect(b'_')?;
        Ok(self.make(Kind::Lambda(params, count)))
    }

    fn ctor_dtor(&mut self, class: &mut u32, state: Option<&mut NameState>) -> R<u32> {
        if let Kind::Special(kind, false) = self.node(*class).kind {
            *class = self.make(Kind::Special(kind, true));
        }
        if self.eat(b'C') {
            let inherited = self.eat(b'I');
            if !(b'1'..=b'5').contains(&self.look()) {
                return Err(Stop::Malformed);
            }
            self.skip(1);
            match state {
                Some(state) => {
                    state.ctor_dtor_conversion = true;
                    if inherited {
                        self.name(Some(state))?;
                    }
                }
                None => {
                    if inherited {
                        self.name(None)?;
                    }
                }
            }
            return Ok(self.make(Kind::CtorDtor(*class, false)));
        }
        if self.look() == b'D' && matches!(self.look_at(1), b'0' | b'1' | b'2' | b'4' | b'5') {
            self.skip(2);
            if let Some(state) = state {
                state.ctor_dtor_conversion = true;
            }
            return Ok(self.make(Kind::CtorDtor(*class, true)));
        }
        Err(Stop::Malformed)
    }

    fn operator_name(&mut self, state: Option<&mut NameState>) -> R<u32> {
        let key = [self.look(), self.look_at(1)];
        if self.left() >= 2 {
            // A search over a constant table: six comparisons at most.
            if let Ok(found) = OPERATORS.binary_search_by(|(code, _)| code[..].cmp(&key[..])) {
                self.skip(2);
                let name = OPERATORS[found].1;
                if name == "cv" {
                    return self.conversion_operator(state);
                }
                if name.is_empty() {
                    return Err(Stop::Malformed);
                }
                if name == "->*" {
                    // `operator->*`: the reference does not read it as a
                    // name, so there is no text to follow.
                    return Err(Stop::Unsupported);
                }
                return Ok(self.literal(name));
            }
        }
        if self.eat_str(b"li") {
            let name = self.source_name()?;
            return Ok(self.make(Kind::LiteralOperator(name)));
        }
        if self.eat(b'v') {
            if self.look().is_ascii_digit() {
                self.skip(1);
                let name = self.source_name()?;
                return Ok(self.make(Kind::Conversion(name)));
            }
            return Err(Stop::Malformed);
        }
        Err(Stop::Malformed)
    }

    fn conversion_operator(&mut self, state: Option<&mut NameState>) -> R<u32> {
        let saved_try = self.try_template_args;
        let saved_in = self.in_conversion;
        self.try_template_args = false;
        self.in_conversion = self.in_conversion || state.is_some();
        let ty = self.ty();
        self.try_template_args = saved_try;
        self.in_conversion = saved_in;
        let ty = ty?;
        if let Some(state) = state {
            state.ctor_dtor_conversion = true;
        }
        Ok(self.make(Kind::Conversion(ty)))
    }

    fn substitution(&mut self) -> R<u32> {
        self.expect(b'S')?;
        let c = self.look();
        if c.is_ascii_lowercase() {
            let kind = match c {
                b'a' => 0,
                b'b' => 1,
                b's' => 2,
                b'i' => 3,
                b'o' => 4,
                b'd' => 5,
                _ => return Err(Stop::Malformed),
            };
            self.skip(1);
            let special = self.make(Kind::Special(kind, false));
            let tagged = self.abi_tags(special)?;
            if tagged != special {
                self.substitutions.push(tagged);
            }
            return Ok(tagged);
        }
        if self.eat(b'_') {
            return self.substitutions.first().copied().ok_or(Stop::Malformed);
        }
        let Some(id) = self.seq_id()? else {
            return Err(Stop::Malformed);
        };
        let index = id.wrapping_add(1);
        if !self.eat(b'_') || index >= self.substitutions.len() as u64 {
            return Err(Stop::Malformed);
        }
        Ok(self.substitutions[index as usize])
    }

    fn template_param(&mut self) -> R<u32> {
        self.expect(b'T')?;
        let mut level: u64 = 0;
        if self.eat(b'L') {
            level = self.positive()?.checked_add(1).ok_or(Stop::Malformed)?;
            self.expect(b'_')?;
        }
        let mut index: u64 = 0;
        if !self.eat(b'_') {
            index = self.positive()?.checked_add(1).ok_or(Stop::Malformed)?;
            self.expect(b'_')?;
        }
        if self.in_conversion && level == 0 {
            // A parameter of a conversion operator may be named before its
            // argument is read.
            return Err(Stop::Unsupported);
        }
        let levels = self.param_levels.len() as u64;
        if level == 0
            && self.param_levels.first() == Some(&true)
            && index < self.outer_args.len() as u64
        {
            return Ok(self.outer_args[index as usize]);
        }
        if level > 0 && level < levels && self.param_levels[level as usize] {
            return Err(Stop::Unsupported);
        }
        if self.lambda_level as u64 == level && level <= levels {
            // A parameter of a generic lambda.
            if level == levels {
                self.param_levels.push(false);
            }
            return Ok(self.literal("auto"));
        }
        Err(Stop::Malformed)
    }

    fn template_args(&mut self, tag: bool) -> R<u32> {
        self.enter()?;
        let r = self.template_args_inner(tag);
        self.leave();
        r
    }

    fn template_args_inner(&mut self, tag: bool) -> R<u32> {
        self.expect(b'I')?;
        if tag {
            self.param_levels.clear();
            self.param_levels.push(true);
            self.outer_args.clear();
        }
        let begin = self.pending.len();
        while !self.eat(b'E') {
            self.step()?;
            let arg = self.template_arg()?;
            self.pending.push(arg);
            if tag {
                let entry = match self.node(arg).kind {
                    Kind::ArgPack(list) => self.param_pack(list)?,
                    _ => arg,
                };
                self.outer_args.push(entry);
            }
            if self.look() == b'Q' {
                return Err(Stop::Unsupported);
            }
        }
        let list = self.finish_list(begin);
        Ok(self.make(Kind::TemplateArgs(list)))
    }

    /// The node a template parameter names when its argument is a pack.
    fn param_pack(&mut self, list: List) -> R<u32> {
        let (mut rhs, mut array, mut function) = (NO, NO, NO);
        for i in 0..list.len {
            self.step()?;
            let element = self.node(self.item(list, i));
            if element.rhs != NO {
                rhs = UNKNOWN;
            }
            if element.array != NO {
                array = UNKNOWN;
            }
            if element.function != NO {
                function = UNKNOWN;
            }
        }
        Ok(self.make_with(Kind::ParamPack(list), rhs, array, function))
    }

    fn template_arg(&mut self) -> R<u32> {
        self.enter()?;
        let r = self.template_arg_inner();
        self.leave();
        r
    }

    fn template_arg_inner(&mut self) -> R<u32> {
        match self.look() {
            // An expression.
            b'X' => Err(Stop::Unsupported),
            b'J' => {
                self.skip(1);
                let begin = self.pending.len();
                while !self.eat(b'E') {
                    self.step()?;
                    let arg = self.template_arg()?;
                    self.pending.push(arg);
                }
                let list = self.finish_list(begin);
                Ok(self.make(Kind::ArgPack(list)))
            }
            b'L' => {
                if self.look_at(1) == b'Z' {
                    self.skip(2);
                    let encoding = self.encoding()?;
                    self.expect(b'E')?;
                    return Ok(encoding);
                }
                self.literal_arg()
            }
            // A template-parameter declaration.
            b'T' if b"yptnk".contains(&self.look_at(1)) => Err(Stop::Unsupported),
            _ => self.ty(),
        }
    }

    fn int_literal(&mut self, ty: &'static str) -> R<u32> {
        self.skip(1);
        let value = self.number(true)?;
        if !value.is_empty() && self.eat(b'E') {
            return Ok(self.make(Kind::IntLiteral(ty, value)));
        }
        Err(Stop::Malformed)
    }

    /// `L…E`: a literal as a template argument.
    fn literal_arg(&mut self) -> R<u32> {
        self.expect(b'L')?;
        let c = self.look();
        if let Some(ty) = int_literal_type(c) {
            return self.int_literal(ty);
        }
        match c {
            b'b' => {
                if self.eat_str(b"b0E") {
                    Ok(self.make(Kind::Bool(false)))
                } else if self.eat_str(b"b1E") {
                    Ok(self.make(Kind::Bool(true)))
                } else {
                    Err(Stop::Malformed)
                }
            }
            // Floating-point, string and lambda literals.
            b'f' | b'd' | b'e' | b'A' | b'U' => Err(Stop::Unsupported),
            b'_' => {
                if self.eat_str(b"_Z") {
                    let encoding = self.encoding()?;
                    self.expect(b'E')?;
                    return Ok(encoding);
                }
                Err(Stop::Malformed)
            }
            b'D' => {
                if self.eat_str(b"Dn") {
                    self.eat(b'0');
                    if self.eat(b'E') {
                        return Ok(self.literal("nullptr"));
                    }
                }
                Err(Stop::Malformed)
            }
            b'T' => Err(Stop::Malformed),
            _ => {
                let ty = self.ty()?;
                let value = self.number(true)?;
                if value.is_empty() || !self.eat(b'E') {
                    return Err(Stop::Malformed);
                }
                Ok(self.make(Kind::EnumLiteral(ty, value)))
            }
        }
    }

    fn ty(&mut self) -> R<u32> {
        self.enter()?;
        let r = self.ty_inner();
        self.leave();
        r
    }

    /// Dispatch only: each kind of type has its own function, so that the
    /// frame that recursion repeats stays small.
    fn ty_inner(&mut self) -> R<u32> {
        let c = self.look();
        if let Some(name) = builtin_one(c) {
            self.skip(1);
            return Ok(self.literal(name));
        }
        let ty = match c {
            b'r' | b'V' | b'K' => self.cv_or_function_type()?,
            b'U' => self.qualified_type()?,
            b'u' => self.vendor_type()?,
            b'D' => {
                if let Some(name) = builtin_d(self.look_at(1)) {
                    self.skip(2);
                    return Ok(self.literal(name));
                }
                if self.look_at(1) == b'F' {
                    return self.float_n_type();
                }
                self.d_type()?
            }
            b'F' => self.function_type()?,
            b'A' => self.array_type()?,
            b'M' => self.pointer_to_member_type()?,
            b'T' if matches!(self.look_at(1), b's' | b'u' | b'e') => self.class_enum_type()?,
            b'T' => self.template_param_type()?,
            b'P' => self.pointer_type()?,
            b'R' | b'O' => self.reference_type()?,
            b'C' => self.postfix_type(" complex")?,
            b'G' => self.postfix_type(" imaginary")?,
            b'S' if self.look_at(1) != b't' => {
                let (ty, bare_substitution) = self.substituted_type()?;
                if bare_substitution {
                    return Ok(ty);
                }
                ty
            }
            _ => self.class_enum_type()?,
        };
        self.substitutions.push(ty);
        Ok(ty)
    }

    fn cv_or_function_type(&mut self) -> R<u32> {
        let mut after = 0;
        if self.look_at(after) == b'r' {
            after += 1;
        }
        if self.look_at(after) == b'V' {
            after += 1;
        }
        if self.look_at(after) == b'K' {
            after += 1;
        }
        let c = self.look_at(after);
        if c == b'F' || (c == b'D' && matches!(self.look_at(after + 1), b'o' | b'O' | b'w' | b'x'))
        {
            self.function_type()
        } else {
            self.qualified_type()
        }
    }

    fn vendor_type(&mut self) -> R<u32> {
        self.expect(b'u')?;
        let name = self.bare_source_name()?;
        if self.eat(b'I') {
            let base = self.ty()?;
            self.expect(b'E')?;
            Ok(self.make(Kind::Transformed(name, base)))
        } else {
            Ok(self.text(name))
        }
    }

    /// `DF…`: `_FloatN`, or `std::bfloat16_t`. Not a substitution candidate.
    fn float_n_type(&mut self) -> R<u32> {
        self.skip(2);
        if self.eat_str(b"16b") {
            return Ok(self.literal("std::bfloat16_t"));
        }
        let bits = self.number(false)?;
        self.expect(b'_')?;
        Ok(self.make(Kind::FloatN(bits)))
    }

    /// The other types that start with `D`.
    fn d_type(&mut self) -> R<u32> {
        match self.look_at(1) {
            b'p' => {
                self.skip(2);
                let pattern = self.ty()?;
                Ok(self.make(Kind::PackExpansion(pattern)))
            }
            b'o' | b'O' | b'w' | b'x' => self.function_type(),
            // decltype, vectors, _BitInt, fixed point, constrained auto,
            // pack indexing.
            b't' | b'T' | b'v' | b'B' | b'U' | b'A' | b'R' | b'S' | b'k' | b'K' | b'y' => {
                Err(Stop::Unsupported)
            }
            _ => Err(Stop::Malformed),
        }
    }

    fn pointer_to_member_type(&mut self) -> R<u32> {
        self.expect(b'M')?;
        let class = self.ty()?;
        let member = self.ty()?;
        let rhs = self.node(member).rhs;
        Ok(self.make_with(Kind::PointerToMember(class, member), rhs, NO, NO))
    }

    fn template_param_type(&mut self) -> R<u32> {
        let mut ty = self.template_param()?;
        if self.try_template_args && self.look() == b'I' {
            self.substitutions.push(ty);
            let args = self.template_args(false)?;
            ty = self.make(Kind::Template(ty, args));
        }
        Ok(ty)
    }

    fn pointer_type(&mut self) -> R<u32> {
        self.expect(b'P')?;
        let pointee = self.ty()?;
        let rhs = self.node(pointee).rhs;
        Ok(self.make_with(Kind::Pointer(pointee), rhs, NO, NO))
    }

    fn reference_type(&mut self) -> R<u32> {
        let rvalue = self.look() == b'O';
        self.skip(1);
        let pointee = self.ty()?;
        let rhs = self.node(pointee).rhs;
        Ok(self.make_with(Kind::Reference(pointee, rvalue), rhs, NO, NO))
    }

    fn postfix_type(&mut self, postfix: &'static str) -> R<u32> {
        self.skip(1);
        let ty = self.ty()?;
        Ok(self.make(Kind::Postfix(ty, postfix)))
    }

    /// A type that starts with a substitution. `true` when it is the
    /// substitution alone, which is not a new candidate.
    fn substituted_type(&mut self) -> R<(u32, bool)> {
        let mut is_substitution = false;
        let ty = self.unscoped_name(None, Some(&mut is_substitution))?;
        if self.look() == b'I' && (!is_substitution || self.try_template_args) {
            if !is_substitution {
                self.substitutions.push(ty);
            }
            let args = self.template_args(false)?;
            return Ok((self.make(Kind::Template(ty, args)), false));
        }
        Ok((ty, is_substitution))
    }

    fn class_enum_type(&mut self) -> R<u32> {
        let elaborated = if self.eat_str(b"Ts") {
            Some("struct")
        } else if self.eat_str(b"Tu") {
            Some("union")
        } else if self.eat_str(b"Te") {
            Some("enum")
        } else {
            None
        };
        let name = self.name(None)?;
        Ok(match elaborated {
            Some(keyword) => self.make(Kind::Elaborated(keyword, name)),
            None => name,
        })
    }

    fn qualified_type(&mut self) -> R<u32> {
        self.enter()?;
        let r = self.qualified_type_inner();
        self.leave();
        r
    }

    fn qualified_type_inner(&mut self) -> R<u32> {
        if self.eat(b'U') {
            let qualifier = self.bare_source_name()?;
            if qualifier.starts_with(b"objcproto") {
                return Err(Stop::Unsupported);
            }
            let mut args = NONE;
            if self.look() == b'I' {
                args = self.template_args(false)?;
            }
            let child = self.qualified_type()?;
            return Ok(self.make(Kind::VendorQualified(child, qualifier, args)));
        }
        let quals = self.cv_qualifiers();
        let ty = self.ty()?;
        if quals != 0 {
            let child = self.node(ty);
            return Ok(self.make_with(
                Kind::Qualified(ty, quals),
                child.rhs,
                child.array,
                child.function,
            ));
        }
        Ok(ty)
    }

    fn function_type(&mut self) -> R<u32> {
        let cv = self.cv_qualifiers();
        let mut exception = NONE;
        if self.eat_str(b"Do") {
            exception = self.literal("noexcept");
        } else if self.rest().starts_with(b"DO") {
            // noexcept(expression)
            return Err(Stop::Unsupported);
        } else if self.eat_str(b"Dw") {
            let begin = self.pending.len();
            while !self.eat(b'E') {
                self.step()?;
                let ty = self.ty()?;
                self.pending.push(ty);
            }
            let list = self.finish_list(begin);
            exception = self.make(Kind::DynamicExceptionSpec(list));
        }
        self.eat_str(b"Dx");
        self.expect(b'F')?;
        self.eat(b'Y');
        let ret = self.ty()?;
        let mut refq = 0;
        let begin = self.pending.len();
        loop {
            self.step()?;
            if self.eat(b'E') {
                break;
            }
            if self.eat(b'v') {
                continue;
            }
            if self.eat_str(b"RE") {
                refq = 1;
                break;
            }
            if self.eat_str(b"OE") {
                refq = 2;
                break;
            }
            let param = self.ty()?;
            self.pending.push(param);
        }
        let params = self.finish_list(begin);
        Ok(self.make_with(
            Kind::Function {
                ret,
                params,
                cv,
                refq,
                exception,
            },
            YES,
            NO,
            YES,
        ))
    }

    fn array_type(&mut self) -> R<u32> {
        self.expect(b'A')?;
        let mut bound: &[u8] = &[];
        if self.look().is_ascii_digit() {
            bound = self.number(false)?;
            self.expect(b'_')?;
        } else if !self.eat(b'_') {
            // A bound that is an expression or a template parameter.
            return Err(Stop::Unsupported);
        }
        let element = self.ty()?;
        Ok(self.make_with(Kind::Array(element, bound), YES, YES, NO))
    }

    // ------------------------------------------------------------ printer

    /// Appends `text`. Charges one step for each 32 bytes written in
    /// total, so the bytes ever written stay under 32 times the step
    /// bound whatever is erased again.
    fn put(&mut self, text: &[u8]) -> R<()> {
        let total = self.bytes_written + text.len() as u64;
        let charge = total / BYTES_PER_STEP - self.bytes_written / BYTES_PER_STEP;
        if charge > u64::from(self.max_steps.saturating_sub(self.steps)) {
            self.steps = self.max_steps;
            return Err(Stop::Steps);
        }
        self.steps += charge as u32;
        if text.len() > self.max_out.saturating_sub(self.out.len()) {
            return Err(Stop::Output);
        }
        self.out.extend_from_slice(text);
        self.bytes_written = total;
        Ok(())
    }

    fn puts(&mut self, text: &str) -> R<()> {
        self.put(text.as_bytes())
    }

    /// Inside a pack expansion, the first pack met sets its length.
    fn enter_pack(&mut self, list: List) {
        if self.pack_len == u32::MAX {
            self.pack_len = list.len;
            self.pack_index = 0;
        }
    }

    /// The current element of a pack, or `None` past its end.
    fn pack_element(&mut self, list: List) -> Option<u32> {
        self.enter_pack(list);
        if self.pack_index < list.len {
            Some(self.item(list, self.pack_index))
        } else {
            None
        }
    }

    fn has(&mut self, n: u32, ask: Ask) -> R<bool> {
        let node = self.node(n);
        let cached = match ask {
            Ask::Rhs => node.rhs,
            Ask::Array => node.array,
            Ask::Function => node.function,
        };
        if cached != UNKNOWN {
            return Ok(cached == YES);
        }
        self.enter()?;
        let r = match node.kind {
            Kind::Pointer(pointee) | Kind::Reference(pointee, _) if ask == Ask::Rhs => {
                self.has(pointee, ask)
            }
            Kind::PointerToMember(_, member) if ask == Ask::Rhs => self.has(member, ask),
            Kind::Qualified(child, _) => self.has(child, ask),
            Kind::ParamPack(list) => match self.pack_element(list) {
                Some(element) => self.has(element, ask),
                None => Ok(false),
            },
            _ => Ok(false),
        };
        self.leave();
        r
    }

    /// The node that `n` stands for: through packs to their current
    /// element.
    fn syntax_node(&mut self, mut n: u32) -> R<u32> {
        loop {
            self.step()?;
            let Kind::ParamPack(list) = self.node(n).kind else {
                return Ok(n);
            };
            match self.pack_element(list) {
                Some(element) => n = element,
                None => return Ok(n),
            }
        }
    }

    /// A reference to a reference is one reference: `&` wins over `&&`.
    fn collapse(&mut self, pointee: u32, rvalue: bool) -> R<(u32, bool)> {
        let mut so_far = (pointee, rvalue);
        loop {
            self.step()?;
            let target = self.syntax_node(so_far.0)?;
            match self.node(target).kind {
                Kind::Reference(inner, inner_rvalue) => {
                    so_far = (inner, so_far.1 && inner_rvalue);
                }
                _ => return Ok(so_far),
            }
        }
    }

    /// The last plain name of a class, for its constructor.
    fn base_name(&mut self, mut n: u32) -> R<&'a [u8]> {
        loop {
            self.step()?;
            match self.node(n).kind {
                Kind::Text(text) => return Ok(text),
                Kind::AbiTag(base, _) => n = base,
                Kind::Nested(_, name) | Kind::Template(name, _) => n = name,
                Kind::Special(kind, expanded) => {
                    return Ok(special_base(kind, expanded).as_bytes());
                }
                _ => return Ok(b""),
            }
        }
    }

    fn print(&mut self, n: u32) -> R<()> {
        self.print_left(n)?;
        if self.node(n).rhs != NO {
            self.print_right(n)?;
        }
        Ok(())
    }

    /// The list, comma separated. An element that prints nothing (an
    /// empty pack) leaves no comma.
    fn comma_list(&mut self, list: List) -> R<()> {
        let mut first = true;
        for i in 0..list.len {
            self.step()?;
            let before = self.out.len();
            if !first {
                self.puts(", ")?;
            }
            let after = self.out.len();
            self.print(self.item(list, i))?;
            if after == self.out.len() {
                self.out.truncate(before);
                continue;
            }
            first = false;
        }
        Ok(())
    }

    fn qualifiers(&mut self, quals: u8) -> R<()> {
        if quals & Q_CONST != 0 {
            self.puts(" const")?;
        }
        if quals & Q_VOLATILE != 0 {
            self.puts(" volatile")?;
        }
        if quals & Q_RESTRICT != 0 {
            self.puts(" restrict")?;
        }
        Ok(())
    }

    fn function_tail(&mut self, cv: u8, refq: u8) -> R<()> {
        self.qualifiers(cv)?;
        match refq {
            1 => self.puts(" &"),
            2 => self.puts(" &&"),
            _ => Ok(()),
        }
    }

    fn print_left(&mut self, n: u32) -> R<()> {
        self.enter()?;
        let r = self.left_inner(n);
        self.leave();
        r
    }

    /// Dispatch only, as in [`Self::ty_inner`].
    fn left_inner(&mut self, n: u32) -> R<()> {
        match self.node(n).kind {
            Kind::Text(text) => self.put(text),
            Kind::Nested(scope, name) => self.left_pair(scope, "::", name),
            Kind::Template(name, args) => self.left_pair(name, "", args),
            Kind::TemplateArgs(list) => self.left_list("<", list, ">"),
            Kind::ArgPack(list) => self.comma_list(list),
            Kind::ParamPack(list) => match self.pack_element(list) {
                Some(element) => self.print_left(element),
                None => Ok(()),
            },
            Kind::PackExpansion(pattern) => self.left_pack_expansion(pattern),
            Kind::Special(kind, expanded) => self.left_special(kind, expanded),
            Kind::CtorDtor(class, destructor) => self.left_ctor_dtor(class, destructor),
            Kind::Conversion(ty) => self.left_prefixed("operator ", ty),
            Kind::LiteralOperator(name) => self.left_prefixed("operator\"\" ", name),
            Kind::AbiTag(base, tag) => self.left_abi_tag(base, tag),
            Kind::UnnamedType(count) => self.left_unnamed(count),
            Kind::Lambda(params, count) => self.left_lambda(params, count),
            Kind::Local(encoding, entity) => self.left_pair(encoding, "::", entity),
            Kind::Qualified(child, quals) => self.left_qualified(child, quals),
            Kind::Pointer(pointee) => self.left_pointer(pointee),
            Kind::Reference(pointee, rvalue) => self.left_reference(pointee, rvalue),
            Kind::PointerToMember(class, member) => self.left_pointer_to_member(class, member),
            Kind::Array(element, _) => self.print_left(element),
            Kind::Function { ret, .. } => self.left_function(ret),
            Kind::Encoding { ret, name, .. } => self.left_encoding(ret, name),
            Kind::Prefixed(prefix, child) => self.left_prefixed(prefix, child),
            Kind::CtorVtable(first, second) => self.left_ctor_vtable(first, second),
            Kind::DotSuffix(encoding, suffix) => self.left_dot_suffix(encoding, suffix),
            Kind::IntLiteral(ty, value) => self.left_int_literal(ty, value),
            Kind::Bool(value) => self.puts(if value { "true" } else { "false" }),
            Kind::EnumLiteral(ty, value) => self.left_enum_literal(ty, value),
            Kind::VendorQualified(ty, qualifier, args) => {
                self.left_vendor_qualified(ty, qualifier, args)
            }
            Kind::Postfix(ty, postfix) => self.left_postfix(ty, postfix),
            Kind::Elaborated(keyword, name) => self.left_elaborated(keyword, name),
            Kind::DynamicExceptionSpec(list) => self.left_list("throw(", list, ")"),
            Kind::FloatN(bits) => self.left_float_n(bits),
            Kind::Transformed(name, base) => self.left_transformed(name, base),
        }
    }

    fn left_pair(&mut self, first: u32, between: &str, second: u32) -> R<()> {
        self.print(first)?;
        self.puts(between)?;
        self.print(second)
    }

    fn left_prefixed(&mut self, prefix: &str, child: u32) -> R<()> {
        self.puts(prefix)?;
        self.print(child)
    }

    fn left_list(&mut self, open: &str, list: List, close: &str) -> R<()> {
        self.puts(open)?;
        self.comma_list(list)?;
        self.puts(close)
    }

    fn left_pack_expansion(&mut self, pattern: u32) -> R<()> {
        let saved = (self.pack_index, self.pack_len);
        self.pack_index = u32::MAX;
        self.pack_len = u32::MAX;
        let r = self.expand_pack(pattern);
        self.pack_index = saved.0;
        self.pack_len = saved.1;
        r
    }

    fn expand_pack(&mut self, pattern: u32) -> R<()> {
        let start = self.out.len();
        self.print(pattern)?;
        if self.pack_len == u32::MAX {
            // No pack inside: the pattern stays a pattern.
            return self.puts("...");
        }
        if self.pack_len == 0 {
            self.out.truncate(start);
            return Ok(());
        }
        let len = self.pack_len;
        for i in 1..len {
            self.step()?;
            self.puts(", ")?;
            self.pack_index = i;
            self.print(pattern)?;
        }
        Ok(())
    }

    fn left_special(&mut self, kind: u8, expanded: bool) -> R<()> {
        self.puts("std::")?;
        self.puts(special_base(kind, expanded))?;
        if expanded && kind >= 2 {
            self.puts("<char, std::char_traits<char>")?;
            if kind == 2 {
                self.puts(", std::allocator<char>")?;
            }
            self.puts(">")?;
        }
        Ok(())
    }

    fn left_ctor_dtor(&mut self, class: u32, destructor: bool) -> R<()> {
        if destructor {
            self.puts("~")?;
        }
        let name = self.base_name(class)?;
        self.put(name)
    }

    fn left_abi_tag(&mut self, base: u32, tag: &[u8]) -> R<()> {
        self.print_left(base)?;
        self.puts("[abi:")?;
        self.put(tag)?;
        self.puts("]")
    }

    fn left_unnamed(&mut self, count: &[u8]) -> R<()> {
        self.puts("'unnamed")?;
        self.put(count)?;
        self.puts("'")
    }

    fn left_lambda(&mut self, params: List, count: &[u8]) -> R<()> {
        self.puts("'lambda")?;
        self.put(count)?;
        self.puts("'(")?;
        self.comma_list(params)?;
        self.puts(")")
    }

    fn left_qualified(&mut self, child: u32, quals: u8) -> R<()> {
        self.print_left(child)?;
        self.qualifiers(quals)
    }

    /// What goes between a pointee and its `*` or `&`: a space after an
    /// array, and an opening parenthesis before an array or a function.
    fn open_declarator(&mut self, pointee: u32) -> R<()> {
        let array = self.has(pointee, Ask::Array)?;
        if array {
            self.puts(" ")?;
        }
        if array || self.has(pointee, Ask::Function)? {
            self.puts("(")?;
        }
        Ok(())
    }

    fn close_declarator(&mut self, pointee: u32) -> R<()> {
        if self.has(pointee, Ask::Array)? || self.has(pointee, Ask::Function)? {
            self.puts(")")?;
        }
        Ok(())
    }

    fn left_pointer(&mut self, pointee: u32) -> R<()> {
        self.print_left(pointee)?;
        self.open_declarator(pointee)?;
        self.puts("*")
    }

    fn left_reference(&mut self, pointee: u32, rvalue: bool) -> R<()> {
        let (target, rvalue) = self.collapse(pointee, rvalue)?;
        self.print_left(target)?;
        self.open_declarator(target)?;
        self.puts(if rvalue { "&&" } else { "&" })
    }

    fn left_pointer_to_member(&mut self, class: u32, member: u32) -> R<()> {
        self.print_left(member)?;
        if self.has(member, Ask::Array)? || self.has(member, Ask::Function)? {
            self.puts("(")?;
        } else {
            self.puts(" ")?;
        }
        self.print(class)?;
        self.puts("::*")
    }

    fn left_function(&mut self, ret: u32) -> R<()> {
        self.print_left(ret)?;
        self.puts(" ")
    }

    fn left_encoding(&mut self, ret: u32, name: u32) -> R<()> {
        if ret != NONE {
            self.print_left(ret)?;
            if !self.has(ret, Ask::Rhs)? {
                self.puts(" ")?;
            }
        }
        self.print(name)
    }

    fn left_ctor_vtable(&mut self, first: u32, second: u32) -> R<()> {
        self.puts("construction vtable for ")?;
        self.print(first)?;
        self.puts("-in-")?;
        self.print(second)
    }

    fn left_dot_suffix(&mut self, encoding: u32, suffix: &[u8]) -> R<()> {
        self.print(encoding)?;
        self.puts(" (")?;
        self.put(suffix)?;
        self.puts(")")
    }

    /// A literal's digits; a leading `n` is a minus sign.
    fn put_value(&mut self, value: &[u8]) -> R<()> {
        match value.split_first() {
            Some((b'n', digits)) => {
                self.puts("-")?;
                self.put(digits)
            }
            _ => self.put(value),
        }
    }

    fn left_int_literal(&mut self, ty: &str, value: &[u8]) -> R<()> {
        // A short type is a suffix (`5ul`), a long one a cast (`(char)5`).
        if ty.len() > 3 {
            self.puts("(")?;
            self.puts(ty)?;
            self.puts(")")?;
        }
        self.put_value(value)?;
        if ty.len() <= 3 {
            self.puts(ty)?;
        }
        Ok(())
    }

    fn left_enum_literal(&mut self, ty: u32, value: &[u8]) -> R<()> {
        self.puts("(")?;
        self.print(ty)?;
        self.puts(")")?;
        self.put_value(value)
    }

    fn left_vendor_qualified(&mut self, ty: u32, qualifier: &[u8], args: u32) -> R<()> {
        self.print(ty)?;
        self.puts(" ")?;
        self.put(qualifier)?;
        if args != NONE {
            self.print(args)?;
        }
        Ok(())
    }

    fn left_postfix(&mut self, ty: u32, postfix: &str) -> R<()> {
        self.print_left(ty)?;
        self.puts(postfix)
    }

    fn left_elaborated(&mut self, keyword: &str, name: u32) -> R<()> {
        self.puts(keyword)?;
        self.puts(" ")?;
        self.print(name)
    }

    fn left_float_n(&mut self, bits: &[u8]) -> R<()> {
        self.puts("_Float")?;
        self.put(bits)
    }

    fn left_transformed(&mut self, name: &[u8], base: u32) -> R<()> {
        self.put(name)?;
        self.puts("(")?;
        self.print(base)?;
        self.puts(")")
    }

    fn print_right(&mut self, n: u32) -> R<()> {
        self.enter()?;
        let r = self.right_inner(n);
        self.leave();
        r
    }

    /// Dispatch only, as in [`Self::ty_inner`].
    fn right_inner(&mut self, n: u32) -> R<()> {
        match self.node(n).kind {
            Kind::ParamPack(list) => match self.pack_element(list) {
                Some(element) => self.print_right(element),
                None => Ok(()),
            },
            Kind::Qualified(child, _) => self.print_right(child),
            Kind::Pointer(pointee) => self.right_declarator(pointee),
            Kind::Reference(pointee, rvalue) => self.right_reference(pointee, rvalue),
            Kind::PointerToMember(_, member) => self.right_declarator(member),
            Kind::Array(element, bound) => self.right_array(element, bound),
            Kind::Function {
                ret,
                params,
                cv,
                refq,
                exception,
            } => self.right_function(ret, params, cv, refq, exception),
            Kind::Encoding {
                ret,
                params,
                cv,
                refq,
                ..
            } => self.right_function(ret, params, cv, refq, NONE),
            _ => Ok(()),
        }
    }

    fn right_declarator(&mut self, pointee: u32) -> R<()> {
        self.close_declarator(pointee)?;
        self.print_right(pointee)
    }

    fn right_reference(&mut self, pointee: u32, rvalue: bool) -> R<()> {
        let (target, _) = self.collapse(pointee, rvalue)?;
        self.right_declarator(target)
    }

    fn right_array(&mut self, element: u32, bound: &[u8]) -> R<()> {
        if self.out.is_empty() {
            // No reference text exists for this form; it stays raw.
            return Err(Stop::Unsupported);
        }
        if self.out.last() != Some(&b']') {
            self.puts(" ")?;
        }
        self.puts("[")?;
        self.put(bound)?;
        self.puts("]")?;
        self.print_right(element)
    }

    fn right_function(
        &mut self,
        ret: u32,
        params: List,
        cv: u8,
        refq: u8,
        exception: u32,
    ) -> R<()> {
        self.puts("(")?;
        self.comma_list(params)?;
        self.puts(")")?;
        if ret != NONE {
            self.print_right(ret)?;
        }
        self.function_tail(cv, refq)?;
        if exception != NONE {
            self.puts(" ")?;
            self.print(exception)?;
        }
        Ok(())
    }
}
