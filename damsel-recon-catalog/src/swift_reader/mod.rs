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
    /// More work than `Limits::steps`.
    Steps,
    /// Nesting deeper than `Limits::depth`.
    Depth,
    /// More text than `Limits::output_bytes`.
    Output,
}

/// Bounds on one reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Parser operators, node creations, node visits and similar units of work.
    pub steps: u32,
    /// Nested calls in the parser and the printer.
    pub depth: u32,
    /// A reading must be shorter than this many bytes.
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

/// Counts work and depth for one parse or one print.
#[derive(Clone)]
pub(crate) struct Meter {
    steps_left: u32,
    depth: u32,
    max_depth: u32,
}

impl Meter {
    pub(crate) fn new(limits: Limits) -> Self {
        Meter {
            steps_left: limits.steps,
            depth: 0,
            max_depth: limits.depth,
        }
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
pub fn read(mangled: &str, style: Style, limits: Limits) -> Result<String, Stop> {
    let (tree, root) = parse_checked(mangled, limits)?;
    print::print(&tree, root, style, limits)
}

/// Reads one mangled name in both styles, parsing once.
pub fn read_both(mangled: &str, limits: Limits) -> Result<(String, String), Stop> {
    let (tree, root) = parse_checked(mangled, limits)?;
    let short = print::print(&tree, root, Style::NameOnly, limits)?;
    let full = print::print(&tree, root, Style::Complete, limits)?;
    Ok((short, full))
}

/// Work done by one call. Placeholder: the real values arrive with the meter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    /// Steps charged.
    pub steps: u32,
    /// Output bytes written.
    pub output_bytes: usize,
}

/// Placeholder: reads as `read` does and reports no usage.
pub fn read_with_usage(
    mangled: &str,
    style: Style,
    limits: Limits,
) -> (Result<String, Stop>, Usage) {
    (read(mangled, style, limits), Usage::default())
}

/// Placeholder: reads as `read_both` does and reports no usage.
pub fn read_both_with_usage(
    mangled: &str,
    limits: Limits,
) -> (Result<(String, String), Stop>, Usage) {
    (read_both(mangled, limits), Usage::default())
}

fn parse_checked(mangled: &str, limits: Limits) -> Result<(node::Tree, node::Id), Stop> {
    if mangled.len() > MAX_MANGLED_BYTES {
        return Err(Stop::Malformed);
    }
    parse::demangle_symbol(mangled.as_bytes(), limits)
}

/// The parse tree in the format of the Swift node dumper (tests and tooling).
#[allow(dead_code)]
pub(crate) fn dump_tree(mangled: &str, limits: Limits) -> Result<String, Stop> {
    let (tree, root) = parse_checked(mangled, limits)?;
    Ok(tree.dump(root))
}
