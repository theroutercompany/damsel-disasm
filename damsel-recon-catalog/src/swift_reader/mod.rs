//! A bounded, safe-Rust reader for Swift symbol names (the `$s` mangling).
//!
//! The reader is a port of the Swift project's demangler: `parse` follows
//! `Demangler.cpp`, `print` follows `NodePrinter.cpp`, `punycode` follows
//! `Punycode.cpp`. Its readings are compared with the snapshot of the Swift
//! demangler it was ported from (the one in `symbolic-demangle` 12.18.3), not
//! with newer Swift versions. Where that snapshot is known to print a wrong
//! reading (an unmangled suffix after function attributes) the reader gives
//! no reading, and it gives no reading for every part of the grammar it does
//! not carry. Time, stack, memory and output are bounded per name: every
//! step, every level of nesting, every byte of node text and every byte of
//! output is counted or capped, so a
//! hostile name ends in a [`Stop`] and never in a crash or a long wait.
//!
//! Budget. `Limits::steps` is the budget of one call, across all its phases:
//! one meter is made per call and is shared by the parse and by every print
//! (`read_both` prints twice), and by the nested names a print reads. A call
//! never charges more than `Limits::steps` in total. Depth is counted per
//! recursion. `Limits::output_bytes` caps each printed text, not the sum of
//! the two texts of `read_both`. [`read_with_usage`] and
//! [`read_both_with_usage`] report the work a call did ([`Usage`]) with the
//! reading or with the stop, so a caller that reads many names can keep a
//! running total.
//!
//! Stack. The reader recurses only where the Swift demangler does, and every
//! recursive call counts one level of `Limits::depth` (64 by default). The
//! frames are kept small on purpose: the printer's cases are split into small
//! functions so that a debug build, whose frames are the largest, reads the
//! deepest names the limit allows in less than 200 KB of stack, and a release
//! build in less than 40 KB (measured over millions of changed names). The
//! reader needs a stack of at least 256 KB at the default depth; the tests
//! run it on a 256 KB thread. The reader does not check the stack itself: a
//! caller with a smaller stack, or a larger `Limits::depth`, must give it
//! more room.
//!
//! The two [`Style`]s reproduce the two option sets of the Swift demangler that
//! the product used before: the short form (`name_only`) and the full form
//! (`complete`).
//!
//! The ported files are derived from the Swift project's demangler, which is
//! under the Apache License 2.0 with Runtime Library Exception and carries the
//! line "Copyright (c) 2014 - 2017 Apple Inc. and the Swift project authors";
//! see `LICENSE-SWIFT.txt`.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    clippy::string_slice
)]

mod node;
mod parse;
mod print;
mod punycode;

/// Why a name was not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The name is not a Swift mangling the demangler reads (the Swift
    /// demangler gives up, asserts or crashes on it).
    Malformed,
    /// The name uses a part of the grammar this reader does not carry.
    Unsupported,
    /// More work than `Limits::steps` in one call.
    Steps,
    /// Nesting deeper than `Limits::depth`.
    Depth,
    /// More text than `Limits::output_bytes`.
    Output,
}

/// Bounds on one reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Parser operators, node creations, node visits and similar units of
    /// work, for one call to `read` or `read_both`: the parse and every print
    /// share this budget.
    pub steps: u32,
    /// Nested calls in the parser and the printer.
    pub depth: u32,
    /// Each printed text must be shorter than this many bytes.
    pub output_bytes: usize,
}

/// The limits the product uses. The output bound is the size of the buffer the
/// previous demangler wrote into: a reading of 4,096 bytes or more was refused.
pub const DEFAULT_LIMITS: Limits = Limits {
    steps: 400_000,
    depth: 64,
    output_bytes: 4096,
};

/// The longest mangled name read. The same bound holds for a name nested in
/// another one (a specialization names a function by its mangled name): a
/// nested name over it is not read (`Stop::Output`).
pub const MAX_MANGLED_BYTES: usize = 4096;

/// The most text one node carries (an identifier, a literal). A reading is
/// shorter than `DEFAULT_LIMITS.output_bytes` (4,096), so a longer piece of text
/// can never be part of one. The cap is checked where a node is made
/// (`Tree::push`) and while an identifier is built from word substitutions
/// and punycode, so no text in the tree is longer than this, and every loop
/// over a text, a nested name or a decoded identifier runs at most this many
/// times. Over the cap: `Stop::Output`.
pub(crate) const MAX_TEXT_BYTES: usize = 4096;

/// Which of the two readings to produce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// The short form: no module names, no types of parameters or returns.
    NameOnly,
    /// The full form: module names, parameter and return types.
    Complete,
}

/// The work one call did.
///
/// `steps` is what the call charged in total: the parse, every print, and the
/// nested names they read. On `Stop::Steps` it is `Limits::steps`. `output_bytes`
/// is the bytes written to the texts of the call (for `read_both` the sum of the
/// short and the full text); on a stop it is what was written before the stop,
/// and a text that was started and then dropped still counts.
///
/// A name refused before any work (over `MAX_MANGLED_BYTES`, or without
/// a mangling prefix the reader knows) reports `Usage::default()`:
/// nothing is charged for those checks, so a caller that keeps a running
/// total over arbitrary strings should count such calls itself.
/// `output_bytes` counts text that reached the call's output, not text
/// built for a nested name and dropped; it is not a memory figure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    /// Steps charged.
    pub steps: u32,
    /// Output bytes written.
    pub output_bytes: usize,
}

/// Counts work and depth for one call: the parse and every print share it.
#[derive(Clone)]
pub(crate) struct Meter {
    steps_start: u32,
    steps_left: u32,
    depth: u32,
    max_depth: u32,
}

impl Meter {
    pub(crate) fn new(limits: Limits) -> Self {
        Meter {
            steps_start: limits.steps,
            steps_left: limits.steps,
            depth: 0,
            max_depth: limits.depth,
        }
    }

    /// The steps charged so far.
    pub(crate) fn used(&self) -> u32 {
        self.steps_start.saturating_sub(self.steps_left)
    }

    /// Starts a phase (a print) at depth 0 and keeps the steps spent.
    pub(crate) fn begin_phase(&mut self) {
        self.depth = 0;
    }

    /// Charges `n` steps.
    pub(crate) fn charge(&mut self, n: usize) -> Result<(), Stop> {
        let n = u32::try_from(n).unwrap_or(u32::MAX);
        match self.steps_left.checked_sub(n) {
            Some(left) => {
                self.steps_left = left;
                Ok(())
            }
            None => {
                self.steps_left = 0;
                Err(Stop::Steps)
            }
        }
    }

    pub(crate) fn tick(&mut self) -> Result<(), Stop> {
        self.charge(1)
    }

    /// Enters one nested call. Pair with [`Meter::leave`].
    pub(crate) fn enter(&mut self) -> Result<(), Stop> {
        self.tick()?;
        let depth = self.depth.saturating_add(1);
        if depth > self.max_depth {
            return Err(Stop::Depth);
        }
        self.depth = depth;
        Ok(())
    }

    pub(crate) fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }
}

/// Reads one mangled name in one style.
///
/// `limits.steps` is the budget of the whole call (the parse and the print).
pub fn read(mangled: &str, style: Style, limits: Limits) -> Result<String, Stop> {
    read_with_usage(mangled, style, limits).0
}

/// Reads one mangled name in both styles, parsing once.
///
/// `limits.steps` is the budget of the whole call: the parse, the short print
/// and the full print share it. `limits.output_bytes` caps each text.
pub fn read_both(mangled: &str, limits: Limits) -> Result<(String, String), Stop> {
    read_both_with_usage(mangled, limits).0
}

/// [`read`], with the [`Usage`] of the call on success and on a stop.
pub fn read_with_usage(
    mangled: &str,
    style: Style,
    limits: Limits,
) -> (Result<String, Stop>, Usage) {
    let mut meter = Meter::new(limits);
    let mut written = 0usize;
    let result = parse_checked(mangled, &mut meter)
        .and_then(|(tree, root)| print_in(&tree, root, style, limits, &mut meter, &mut written));
    (result, usage_of(&meter, written))
}

/// [`read_both`], with the [`Usage`] of the call on success and on a stop.
pub fn read_both_with_usage(
    mangled: &str,
    limits: Limits,
) -> (Result<(String, String), Stop>, Usage) {
    let mut meter = Meter::new(limits);
    let mut written = 0usize;
    let result = parse_checked(mangled, &mut meter).and_then(|(tree, root)| {
        let short = print_in(
            &tree,
            root,
            Style::NameOnly,
            limits,
            &mut meter,
            &mut written,
        )?;
        let full = print_in(
            &tree,
            root,
            Style::Complete,
            limits,
            &mut meter,
            &mut written,
        )?;
        Ok((short, full))
    });
    (result, usage_of(&meter, written))
}

fn usage_of(meter: &Meter, written: usize) -> Usage {
    Usage {
        steps: meter.used(),
        output_bytes: written,
    }
}

/// One print on the call's meter; adds the bytes it wrote to `written`.
fn print_in(
    tree: &node::Tree,
    root: node::Id,
    style: Style,
    limits: Limits,
    meter: &mut Meter,
    written: &mut usize,
) -> Result<String, Stop> {
    meter.begin_phase();
    let (result, back, bytes) = print::print(tree, root, style, meter.clone(), limits.output_bytes);
    *meter = back;
    *written = written.saturating_add(bytes);
    result
}

/// Parses on the call's meter. A name over `MAX_MANGLED_BYTES` is refused
/// before any work and charges nothing.
fn parse_checked(mangled: &str, meter: &mut Meter) -> Result<(node::Tree, node::Id), Stop> {
    if mangled.len() > MAX_MANGLED_BYTES {
        return Err(Stop::Malformed);
    }
    let (outcome, back) = parse::demangle_symbol_metered(mangled.as_bytes(), meter.clone());
    *meter = back;
    outcome?.ok_or(Stop::Malformed)
}

/// The parse tree in the format of the Swift node dumper (tests and tooling).
#[allow(dead_code)]
pub(crate) fn dump_tree(mangled: &str, limits: Limits) -> Result<String, Stop> {
    let (tree, root) = parse_checked(mangled, &mut Meter::new(limits))?;
    Ok(tree.dump(root))
}
