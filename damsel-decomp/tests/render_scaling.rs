//! Rendering time grows about linearly with the number of basic blocks.
//! The inputs are branch-dense on purpose: one block per instruction.

use damsel_decomp::{lift_arm64, render_pseudocode};
use std::time::{Duration, Instant};

/// `count` conditional branches, one per block, then a return.
/// `target(index)` gives the branch displacement in instructions.
fn branch_dense(count: usize, target: impl Fn(usize) -> i32) -> Vec<u8> {
    let mut bytes = Vec::with_capacity((count + 1) * 4);
    for index in 0..count {
        let displacement = (target(index) as u32) & 0x7ffff;
        // cbnz w0, <displacement>
        let word = 0x3500_0000u32 | (displacement << 5);
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    bytes.extend_from_slice(&0xd65f_03c0u32.to_le_bytes()); // ret
    bytes
}

fn render_time(bytes: &[u8]) -> (Duration, usize) {
    let instructions = damsel_core::decode_aarch64(bytes, 0x10000, None).unwrap();
    let function = lift_arm64(&instructions);
    let start = Instant::now();
    let pseudocode = render_pseudocode(&function, Some("f"));
    (start.elapsed(), pseudocode.lines.len())
}

/// Four times the blocks may take at most `factor` times as long.
/// Linear work gives 4, quadratic 16; the bound sits between with room
/// for noise on a busy machine.
fn assert_near_linear(shape: &str, target: impl Fn(usize) -> i32 + Copy) {
    let small = 4_000;
    let large = 16_000;
    // Best of three: a single slow run does not fail the test.
    let best = |count: usize| {
        let bytes = branch_dense(count, target);
        (0..3).map(|_| render_time(&bytes).0).min().unwrap()
    };
    let small_time = best(small).max(Duration::from_micros(500));
    let large_time = best(large);
    assert!(
        large_time < small_time * 9,
        "{shape}: {small} blocks took {small_time:?}, {large} blocks took {large_time:?}"
    );
}

#[test]
fn forward_branches_render_in_near_linear_time() {
    // Each branch skips the next instruction.
    assert_near_linear("forward", |_| 2);
}

#[test]
fn backward_branches_render_in_near_linear_time() {
    // Each branch goes to the block before it.
    assert_near_linear("backward", |index| if index == 0 { 2 } else { -1 });
}

#[test]
fn self_loops_render_in_near_linear_time() {
    // Each block loops on itself: one do-while per block.
    assert_near_linear("self loop", |_| 0);
}

#[test]
fn sixteen_thousand_blocks_render_within_the_time_bound() {
    for (shape, bytes) in [
        ("forward", branch_dense(16_000, |_| 2)),
        ("self loop", branch_dense(16_000, |_| 0)),
    ] {
        // Best of three: a single slow run does not fail the test.
        let (time, lines) = (0..3).map(|_| render_time(&bytes)).min().unwrap();
        assert!(lines > 16_000, "{shape}: {lines} lines");
        assert!(
            time < Duration::from_secs(2),
            "{shape}: 16000 blocks took {time:?}"
        );
    }
}
