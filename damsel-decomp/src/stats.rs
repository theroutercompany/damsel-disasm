//! Per-function decompile statistics: the scorecard as code.
//!
//! The numbers come from the lifted function and the pseudocode
//! structure, so a consumer does not have to match text in rendered
//! lines to count unknowns or calls.

use crate::ir::{IrCallTarget, IrFunction, IrStatement};
use crate::render::Pseudocode;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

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
    /// Call sites that a pseudocode line names in its source addresses.
    /// Equal to `calls` when no call was lost between lift and render.
    pub calls_rendered: usize,
    /// Lines that still contain a `goto`.
    pub goto_lines: usize,
    /// Lines that carry at least one warning.
    pub warning_lines: usize,
    /// Body lines with at least one source address.
    pub addressed_lines: usize,
}

/// Compute the statistics of one function from its lift and its render.
pub fn decompile_stats(function: &IrFunction, pseudocode: &Pseudocode) -> DecompileStats {
    let mut calls = 0;
    let mut calls_resolved = 0;
    let mut call_sites = BTreeSet::new();
    for statement in function.blocks.iter().flat_map(|block| &block.statements) {
        if let IrStatement::Call { target, site } = statement {
            calls += 1;
            call_sites.insert(*site);
            if matches!(
                target,
                IrCallTarget::Function(_) | IrCallTarget::Named { .. }
            ) {
                calls_resolved += 1;
            }
        }
    }
    let rendered_sites: BTreeSet<u64> = pseudocode
        .lines
        .iter()
        .flat_map(|line| line.source_addresses.iter().copied())
        .filter(|address| call_sites.contains(address))
        .collect();

    DecompileStats {
        instructions: function.instruction_count,
        blocks: function.blocks.len(),
        lines: pseudocode.lines.len(),
        unknowns: function.unknown_count,
        elided: pseudocode.elided.len(),
        calls,
        calls_resolved,
        calls_rendered: rendered_sites.len().min(calls),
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
