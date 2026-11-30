//! Pseudocode diffing (plan feature 16, slice 2): for matched function
//! pairs, decompile both sides and compare the rendered lines — a
//! classic LCS line diff over pseudocode, so "what changed inside this
//! function between versions" reads like a source diff.
//!
//! The line text is the comparison key (addresses are provenance, not
//! identity): two lines are equal when they render identically, so
//! pure address moves don't pollute the diff.

use crate::ir::IrFunction;
use crate::render::render_pseudocode;

/// One pseudocode diff line.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PseudocodeDiffLine {
    pub kind: &'static str, // "same" | "add" | "remove"
    pub text: String,
}

/// Diff result for one matched pair.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PseudocodeDiff {
    pub function: String,
    pub left_lines: usize,
    pub right_lines: usize,
    pub added: usize,
    pub removed: usize,
    pub lines: Vec<PseudocodeDiffLine>,
}

/// Compute the LCS line diff between two lifted functions'
/// pseudocode.
pub fn diff_pseudocode(name: &str, left: &IrFunction, right: &IrFunction) -> PseudocodeDiff {
    let left_text: Vec<String> = render_pseudocode(left, None)
        .lines
        .into_iter()
        .map(|line| line.text)
        .collect();
    let right_text: Vec<String> = render_pseudocode(right, None)
        .lines
        .into_iter()
        .map(|line| line.text)
        .collect();
    diff_lines(name, &left_text, &right_text)
}

/// LCS diff over string slices (public for callers with pre-rendered
/// text).
///
/// Linear space: lines are interned to integer ids, the common prefix and
/// suffix are taken as-is, and the middle is solved with Hirschberg's
/// divide-and-conquer LCS (two rows of lengths per split), so memory is
/// O(n + m) instead of an (n + 1) x (m + 1) table. The edit script is
/// minimal (its length is n + m - 2 * LCS).
pub fn diff_lines(name: &str, left: &[String], right: &[String]) -> PseudocodeDiff {
    let mut ids: std::collections::HashMap<&str, u32> = std::collections::HashMap::new();
    let mut left_ids = Vec::with_capacity(left.len());
    let mut right_ids = Vec::with_capacity(right.len());
    for (lines, out) in [(left, &mut left_ids), (right, &mut right_ids)] {
        for line in lines {
            let next = ids.len() as u32;
            out.push(*ids.entry(line.as_str()).or_insert(next));
        }
    }

    let prefix = left_ids
        .iter()
        .zip(&right_ids)
        .take_while(|(l, r)| l == r)
        .count();
    let suffix = left_ids[prefix..]
        .iter()
        .rev()
        .zip(right_ids[prefix..].iter().rev())
        .take_while(|(l, r)| l == r)
        .count();

    let mut ops = Vec::with_capacity(left.len().max(right.len()));
    ops.extend(std::iter::repeat_n(Op::Same, prefix));
    hirschberg(
        &left_ids[prefix..left_ids.len() - suffix],
        &right_ids[prefix..right_ids.len() - suffix],
        &mut ops,
    );
    ops.extend(std::iter::repeat_n(Op::Same, suffix));

    let mut lines = Vec::with_capacity(ops.len());
    let mut added = 0;
    let mut removed = 0;
    let (mut i, mut j) = (0usize, 0usize);
    for op in ops {
        match op {
            Op::Same => {
                lines.push(PseudocodeDiffLine {
                    kind: "same",
                    text: left[i].clone(),
                });
                i += 1;
                j += 1;
            }
            Op::Remove => {
                lines.push(PseudocodeDiffLine {
                    kind: "remove",
                    text: left[i].clone(),
                });
                removed += 1;
                i += 1;
            }
            Op::Add => {
                lines.push(PseudocodeDiffLine {
                    kind: "add",
                    text: right[j].clone(),
                });
                added += 1;
                j += 1;
            }
        }
    }
    debug_assert_eq!((i, j), (left.len(), right.len()));

    PseudocodeDiff {
        function: name.to_string(),
        left_lines: left.len(),
        right_lines: right.len(),
        added,
        removed,
        lines,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Same,
    Remove,
    Add,
}

/// Append a minimal edit script turning `a` into `b`. Removals are
/// emitted before additions where the order is free.
fn hirschberg(a: &[u32], b: &[u32], ops: &mut Vec<Op>) {
    if a.is_empty() {
        ops.extend(std::iter::repeat_n(Op::Add, b.len()));
        return;
    }
    if b.is_empty() {
        ops.extend(std::iter::repeat_n(Op::Remove, a.len()));
        return;
    }
    if a.len() == 1 {
        match b.iter().position(|&line| line == a[0]) {
            Some(k) => {
                ops.extend(std::iter::repeat_n(Op::Add, k));
                ops.push(Op::Same);
                ops.extend(std::iter::repeat_n(Op::Add, b.len() - k - 1));
            }
            None => {
                ops.push(Op::Remove);
                ops.extend(std::iter::repeat_n(Op::Add, b.len()));
            }
        }
        return;
    }
    let mid = a.len() / 2;
    let forward = lcs_row(a[..mid].iter(), b.iter(), b.len());
    let backward = lcs_row(a[mid..].iter().rev(), b.iter().rev(), b.len());
    // forward[k] = LCS(a[..mid], b[..k]); backward[n - k] = LCS(a[mid..], b[k..]).
    let split = (0..=b.len())
        .max_by_key(|&k| (forward[k] + backward[b.len() - k], std::cmp::Reverse(k)))
        .unwrap_or(0);
    // Free both rows before recursing so the live rows stay O(len(b)) in
    // total instead of one pair per recursion level.
    drop(forward);
    drop(backward);
    hirschberg(&a[..mid], &b[..split], ops);
    hirschberg(&a[mid..], &b[split..], ops);
}

/// Last row of the LCS length table of `a` against every prefix of `b`,
/// in O(len(b)) space.
fn lcs_row<'a>(
    a: impl Iterator<Item = &'a u32>,
    b: impl Iterator<Item = &'a u32> + Clone,
    b_len: usize,
) -> Vec<u32> {
    let mut previous = vec![0u32; b_len + 1];
    let mut current = vec![0u32; b_len + 1];
    for &x in a {
        for (j, &y) in b.clone().enumerate() {
            current[j + 1] = if x == y {
                previous[j] + 1
            } else {
                current[j].max(previous[j + 1])
            };
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn identical_lines_diff_clean() {
        let left = text(&["fn f() {", "  a = 1;", "}"]);
        let right = left.clone();
        let diff = diff_lines("f", &left, &right);
        assert_eq!(diff.added, 0);
        assert_eq!(diff.removed, 0);
        assert!(diff.lines.iter().all(|l| l.kind == "same"));
    }

    #[test]
    fn change_is_remove_plus_add() {
        let left = text(&["fn f() {", "  a = 1;", "}"]);
        let right = text(&["fn f() {", "  a = 2;", "}"]);
        let diff = diff_lines("f", &left, &right);
        assert_eq!(diff.removed, 1);
        assert_eq!(diff.added, 1);
        assert_eq!(diff.lines[0].kind, "same");
        assert_eq!(diff.lines[1].text, "  a = 1;");
        assert_eq!(diff.lines[1].kind, "remove");
        assert_eq!(diff.lines[2].text, "  a = 2;");
        assert_eq!(diff.lines[2].kind, "add");
    }

    #[test]
    fn pure_insertion_counts_adds_only() {
        let left = text(&["fn f() {", "}"]);
        let right = text(&["fn f() {", "  b = 9;", "}"]);
        let diff = diff_lines("f", &left, &right);
        assert_eq!(diff.added, 1);
        assert_eq!(diff.removed, 0);
    }

    /// Reference LCS length from the full table (small inputs only).
    fn reference_lcs(left: &[String], right: &[String]) -> usize {
        let mut table = vec![vec![0usize; right.len() + 1]; left.len() + 1];
        for (i, l) in left.iter().enumerate().rev() {
            for (j, r) in right.iter().enumerate().rev() {
                table[i][j] = if l == r {
                    table[i + 1][j + 1] + 1
                } else {
                    table[i + 1][j].max(table[i][j + 1])
                };
            }
        }
        table[0][0]
    }

    #[test]
    fn linear_space_diff_is_minimal_and_replays() {
        // Deterministic xorshift so the inputs are reproducible.
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for round in 0..300 {
            let alphabet = 1 + (next() % 6) as usize;
            let left: Vec<String> = (0..(next() % 25) as usize)
                .map(|_| format!("l{}", next() % alphabet as u64))
                .collect();
            let right: Vec<String> = (0..(next() % 25) as usize)
                .map(|_| format!("l{}", next() % alphabet as u64))
                .collect();
            let diff = diff_lines("f", &left, &right);
            let lcs = reference_lcs(&left, &right);
            assert_eq!(diff.removed, left.len() - lcs, "round {round}");
            assert_eq!(diff.added, right.len() - lcs, "round {round}");
            // Replaying the script rebuilds both sides.
            let rebuilt_left: Vec<&String> = diff
                .lines
                .iter()
                .filter(|l| l.kind != "add")
                .map(|l| &l.text)
                .collect();
            let rebuilt_right: Vec<&String> = diff
                .lines
                .iter()
                .filter(|l| l.kind != "remove")
                .map(|l| &l.text)
                .collect();
            assert_eq!(rebuilt_left, left.iter().collect::<Vec<_>>(), "round {round}");
            assert_eq!(rebuilt_right, right.iter().collect::<Vec<_>>(), "round {round}");
        }
    }
}
