//! Per-function decompile statistics: the scorecard as code.
//!
//! The numbers come from the lifted function and the pseudocode
//! structure, so a consumer does not have to match text in rendered
//! lines to count unknowns or calls. `goto_lines` is the exception: the
//! renderer has no structural marker for a goto yet.

use crate::ir::{IrCallTarget, IrFunction, IrStatement};
use crate::render::Pseudocode;
use serde::{Deserialize, Serialize};

/// Counts for one decompiled function.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecompileStats {
    /// Instructions lifted.
    pub instructions: usize,
    /// Basic blocks of the lifted function.
    pub blocks: usize,
    /// Pseudocode lines, including the header and the closing brace.
    pub lines: usize,
    /// Instructions without an exact lift (rendered as `unknown(...)`).
    pub unknowns: usize,
    /// Instructions left out of the body on purpose (see `elided`).
    pub elided: usize,
    /// Call statements in the lifted function.
    pub calls: usize,
    /// Calls whose target is a known address or name.
    pub calls_resolved: usize,
    /// Lines that still contain a `goto` (the renderer's own keyword).
    pub goto_lines: usize,
    /// Lines that carry at least one warning.
    pub warning_lines: usize,
    /// Lines with at least one source address, the header included.
    pub addressed_lines: usize,
}

/// Compute the statistics of one function from its lift and its render.
pub fn decompile_stats(function: &IrFunction, pseudocode: &Pseudocode) -> DecompileStats {
    let mut calls = 0;
    let mut calls_resolved = 0;
    for statement in function.blocks.iter().flat_map(|block| &block.statements) {
        if let IrStatement::Call { target, .. } = statement {
            calls += 1;
            if matches!(
                target,
                IrCallTarget::Function(_) | IrCallTarget::Named { .. }
            ) {
                calls_resolved += 1;
            }
        }
    }
    DecompileStats {
        instructions: function.instruction_count,
        blocks: function.blocks.len(),
        lines: pseudocode.lines.len(),
        unknowns: function.unknown_count,
        elided: pseudocode.elided.len(),
        calls,
        calls_resolved,
        goto_lines: pseudocode
            .lines
            .iter()
            .filter(|line| line.text.contains("goto "))
            .count(),
        warning_lines: pseudocode
            .lines
            .iter()
            .filter(|line| !line.warnings.is_empty())
            .count(),
        addressed_lines: pseudocode
            .lines
            .iter()
            .filter(|line| !line.source_addresses.is_empty())
            .count(),
    }
}
