//! A `ret` prints the value the return register holds when the block
//! defines it (since the block start or the previous call), or the
//! register name after a call; with no definition it prints `return;`,
//! with a marker when the function writes the register elsewhere.

use damsel_decomp::{lift_arm64, lift_x86_64, render_pseudocode};

fn texts(pseudocode: damsel_decomp::Pseudocode) -> Vec<String> {
    pseudocode
        .lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .collect()
}

fn named(instructions: &mut [damsel_core::DecodedInstruction], address: u64, callee: &str) {
    let call = instructions
        .iter_mut()
        .find(|instruction| instruction.address == address)
        .unwrap();
    let target = call
        .references
        .iter()
        .find_map(|reference| match reference {
            damsel_core::Reference::Call { target } => Some(*target),
            _ => None,
        })
        .unwrap();
    call.references.push(damsel_core::Reference::Stub {
        stub_address: target,
        section: Some("__stubs".to_string()),
        pointer_section: None,
        pointer_address: None,
        helper_address: None,
        binding_ordinal: None,
        stub_kind: damsel_core::StubKind::Lazy,
        dylib: None,
        name: Some(callee.to_string()),
        source: damsel_core::ImportBindingSource::Stub,
    });
}

fn arm64(words: &[u32], callee: Option<(u64, &str)>) -> Vec<String> {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let mut instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), words.len(), "{instructions:#?}");
    if let Some((address, name)) = callee {
        named(&mut instructions, address, name);
    }
    texts(render_pseudocode(&lift_arm64(&instructions), Some("f")))
}

fn x86_64(bytes: &[u8], callee: Option<(u64, &str)>) -> Vec<String> {
    let mut instructions = damsel_core::decode_x86_64(bytes, 0x1000, None).unwrap();
    if let Some((address, name)) = callee {
        named(&mut instructions, address, name);
    }
    texts(render_pseudocode(&lift_x86_64(&instructions), Some("f")))
}

fn has(lines: &[String], text: &str) -> bool {
    lines.iter().any(|line| line == text)
}

fn listing(lines: &[String]) -> String {
    lines.join("\n")
}

#[test]
fn arm64_constant_in_w0_is_returned() {
    let lines = arm64(&[0x52800540, 0xd65f03c0], None); // mov w0,#0x2a; ret
    assert!(has(&lines, "return 0x2a;"), "{}", listing(&lines));
}

#[test]
fn arm64_minus_one_in_w0_is_masked_to_the_view_width() {
    let lines = arm64(&[0x12800000, 0xd65f03c0], None); // mov w0,#-1; ret
    assert!(has(&lines, "return 0xffffffff;"), "{}", listing(&lines));
}

#[test]
fn arm64_computed_value_returns_the_register() {
    let lines = arm64(&[0x91000820, 0xd65f03c0], None); // add x0,x1,#2; ret
    assert!(has(&lines, "return x0;"), "{}", listing(&lines));
}

#[test]
fn arm64_call_result_is_returned_from_the_register() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0x94000002, // 1000: bl _helper (0x1008)
        0xd65f03c0, // 1004: ret
        0xd65f03c0, // 1008: ret (callee)
    ], Some((0x1000, "_helper")));
    assert!(
        has(&lines, "return x0; /* callee result, if it returns one */"),
        "{}",
        listing(&lines)
    );
    assert!(
        lines.iter().any(|l| l.starts_with("helper(")),
        "{}",
        listing(&lines)
    );
}

#[test]
fn arm64_void_prototype_call_returns_nothing() {
    let lines = arm64(
        &[0x94000002, 0xd65f03c0, 0xd65f03c0],
        Some((0x1000, "_free")),
    );
    assert!(has(&lines, "return;"), "{}", listing(&lines));
}

#[test]
fn arm64_ret_with_no_definition_is_void() {
    let lines = arm64(&[0xd65f03c0], None);
    assert!(has(&lines, "return;"), "{}", listing(&lines));
}

#[test]
fn arm64_definition_in_another_block_gives_no_constant_and_a_marker() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0x52800020, // 1000: mov w0, #1
        0xb4000041, // 1004: cbz x1, 0x100c
        0xd65f03c0, // 1008: ret
        0xd65f03c0, // 100c: ret
    ], None);
    assert!(
        !lines.iter().any(|l| l.starts_with("return 0x")),
        "{}",
        listing(&lines)
    );
    assert!(
        lines.iter().any(|l| l.starts_with("return; /*")),
        "{}",
        listing(&lines)
    );
}

#[test]
fn arm64_noreturn_end_has_no_return() {
    let lines = arm64(
        &[0x52800020, 0x94000002, 0xd65f03c0],
        Some((0x1004, "_exit")),
    );
    assert!(
        !lines.iter().any(|l| l.starts_with("return 0x1")),
        "{}",
        listing(&lines)
    );
    assert!(has(&lines, "// does not return"), "{}", listing(&lines));
}

#[test]
fn x86_64_constant_in_eax_is_returned() {
    let lines = x86_64(&[0xb8, 1, 0, 0, 0, 0xc3], None);
    assert!(has(&lines, "return 0x1;"), "{}", listing(&lines));
}

#[test]
fn x86_64_xor_zeroing_eax_is_returned() {
    let lines = x86_64(&[0x31, 0xc0, 0xc3], None);
    assert!(has(&lines, "return eax;"), "{}", listing(&lines));
}

#[test]
fn x86_64_ret_with_no_definition_is_void() {
    let lines = x86_64(&[0xc3], None);
    assert!(has(&lines, "return;"), "{}", listing(&lines));
}

#[test]
fn x86_64_call_result_is_returned_from_rax() {
    // call 0x1010; ret
    let lines = x86_64(&[0xe8, 0x0b, 0, 0, 0, 0xc3], Some((0x1000, "_helper")));
    assert!(
        has(&lines, "return rax; /* callee result, if it returns one */"),
        "{}",
        listing(&lines)
    );
}

const MERGED_ARM64: &str = "return x0; /* x0 may differ by path */";
const MERGED_X86_64: &str = "return rax; /* rax may differ by path */";

/// No `return <constant>;` and every `return` line carries a marker.
fn assert_marked_return(lines: &[String]) {
    assert!(
        !lines.iter().any(|l| l.starts_with("return 0x")),
        "{}",
        listing(lines)
    );
    assert!(
        lines
            .iter()
            .filter(|l| l.starts_with("return"))
            .all(|l| l.contains("/*")),
        "{}",
        listing(lines)
    );
}

// Finding 1: a `ret` that a branch jumps to bypasses the writes above it.

#[test]
fn arm64_clang_null_check_ret_as_branch_target_is_marked() {
    // int h(int *p){ if (!p) return 0; *p = 3; return 1; } (clang -O2)
    let lines = arm64(
        &[0xb4000080, 0x52800068, 0xb9000008, 0x52800020, 0xd65f03c0],
        None,
    );
    assert!(has(&lines, MERGED_ARM64), "{}", listing(&lines));
    assert_marked_return(&lines);
}

#[test]
fn x86_64_gcc_null_check_ret_as_branch_target_is_marked() {
    // The same function, gcc -Os.
    #[rustfmt::skip]
    let lines = x86_64(&[
        0xf3, 0x0f, 0x1e, 0xfa,                   // endbr64
        0x31, 0xc0,                               // xor eax, eax
        0x48, 0x85, 0xff,                         // test rdi, rdi
        0x74, 0x0b,                               // jz ret
        0xc7, 0x07, 0x03, 0x00, 0x00, 0x00,       // mov dword [rdi], 3
        0xb8, 0x01, 0x00, 0x00, 0x00,             // mov eax, 1
        0xc3,                                     // ret
    ], None);
    assert!(has(&lines, MERGED_X86_64), "{}", listing(&lines));
    assert_marked_return(&lines);
}

#[test]
fn arm64_ret_as_branch_target_after_a_constant_is_marked() {
    // cbz x1, 1f; mov w0, #1; 1: ret
    let lines = arm64(&[0xb4000041, 0x52800020, 0xd65f03c0], None);
    assert!(has(&lines, MERGED_ARM64), "{}", listing(&lines));
    assert_marked_return(&lines);
}

#[test]
fn x86_64_ret_as_branch_target_after_a_constant_is_marked() {
    // test rdi, rdi; jz 1f; mov eax, 1; 1: ret
    let lines = x86_64(
        &[0x48, 0x85, 0xff, 0x74, 0x05, 0xb8, 1, 0, 0, 0, 0xc3],
        None,
    );
    assert!(has(&lines, MERGED_X86_64), "{}", listing(&lines));
    assert_marked_return(&lines);
}

#[test]
fn arm64_two_arm_merge_does_not_return_the_last_arm_constant() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0xb4000081, // 1000: cbz x1, 0x1010
        0x52800020, // 1004: mov w0, #1
        0x14000002, // 1008: b 0x1010 .. 2f
        0x52800040, // 100c: mov w0, #2
        0xd65f03c0, // 1010: ret
    ], None);
    assert!(has(&lines, MERGED_ARM64), "{}", listing(&lines));
    assert_marked_return(&lines);
}

#[test]
fn arm64_indirect_branch_makes_every_ret_a_possible_entry() {
    // br x8; mov w0, #1; ret
    let lines = arm64(&[0xd61f0100, 0x52800020, 0xd65f03c0], None);
    assert!(has(&lines, MERGED_ARM64), "{}", listing(&lines));
    assert_marked_return(&lines);
}

#[test]
fn arm64_ret_as_branch_target_after_a_call_does_not_claim_a_call_result() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0xb4000041, // 1000: cbz x1, 0x1008
        0x94000002, // 1004: bl _helper (0x100c)
        0xd65f03c0, // 1008: ret
        0xd65f03c0, // 100c: ret (callee)
    ], Some((0x1004, "_helper")));
    assert!(has(&lines, MERGED_ARM64), "{}", listing(&lines));
    assert!(
        !lines.iter().any(|l| l.contains("callee result")),
        "{}",
        listing(&lines)
    );
}

#[test]
fn arm64_ret_as_branch_target_after_a_void_call_is_not_a_bare_return() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0x528000e0, // 1000: mov w0, #7
        0xb4000041, // 1004: cbz x1, 0x100c
        0x94000002, // 1008: bl _free (0x1010)
        0xd65f03c0, // 100c: ret
        0xd65f03c0, // 1010: ret (callee)
    ], Some((0x1008, "_free")));
    assert!(has(&lines, MERGED_ARM64), "{}", listing(&lines));
}

// Finding 2: a write in the block before an unknown instruction or an entry.

#[test]
fn x86_64_write_before_cdq_is_marked() {
    let lines = x86_64(&[0xb8, 5, 0, 0, 0, 0x99, 0xc3], None); // mov eax,5; cdq; ret
    assert!(
        has(&lines, "return; /* rax not set in this block */"),
        "{}",
        listing(&lines)
    );
}

#[test]
fn x86_64_write_before_rep_stosb_is_marked() {
    let lines = x86_64(&[0xb8, 5, 0, 0, 0, 0xf3, 0xaa, 0xc3], None);
    assert!(
        has(&lines, "return; /* rax not set in this block */"),
        "{}",
        listing(&lines)
    );
}

#[test]
fn arm64_write_above_a_mid_block_entry_is_marked() {
    // cbz x1, 1f; mov w0, #1; 1: mov x1, #0; ret
    let lines = arm64(&[0xb4000041, 0x52800020, 0xd2800001, 0xd65f03c0], None);
    assert!(
        has(&lines, "return; /* x0 not set in this block */"),
        "{}",
        listing(&lines)
    );
}

#[test]
fn arm64_write_then_indirect_branch_then_ret_is_marked() {
    // cbz x1, 1f; br x8; 1: mov w0, #1; mov x1, #2; ret
    let lines = arm64(
        &[0xb4000041, 0xd61f0100, 0x52800020, 0xd2800041, 0xd65f03c0],
        None,
    );
    assert_marked_return(&lines);
}

// Finding 3: the widest view written by the same instruction names the value.

#[test]
fn x86_64_movsxd_after_a_32_bit_write_returns_rax() {
    // mov eax, 5; movsxd rax, edi; ret
    let lines = x86_64(&[0xb8, 5, 0, 0, 0, 0x48, 0x63, 0xc7, 0xc3], None);
    assert!(has(&lines, "return rax;"), "{}", listing(&lines));
}

// Known prototypes and x86 markers.

#[test]
fn arm64_known_64_bit_prototype_returns_x0_unmarked() {
    let lines = arm64(
        &[0x94000002, 0xd65f03c0, 0xd65f03c0],
        Some((0x1000, "_strlen")),
    );
    assert!(has(&lines, "return x0;"), "{}", listing(&lines));
}

#[test]
fn arm64_known_32_bit_prototype_returns_w0() {
    let lines = arm64(
        &[0x94000002, 0xd65f03c0, 0xd65f03c0],
        Some((0x1000, "_atoi")),
    );
    assert!(has(&lines, "return w0;"), "{}", listing(&lines));
}

#[test]
fn x86_64_known_32_bit_prototype_returns_eax() {
    let lines = x86_64(&[0xe8, 0x0b, 0, 0, 0, 0xc3], Some((0x1000, "_atoi")));
    assert!(has(&lines, "return eax;"), "{}", listing(&lines));
}

#[test]
fn x86_64_ret_that_sets_nothing_is_marked_when_another_returns_a_value() {
    // test rdi,rdi; jz 1f; mov eax,1; ret; 1: ret
    let lines = x86_64(
        &[0x48, 0x85, 0xff, 0x74, 0x06, 0xb8, 1, 0, 0, 0, 0xc3, 0xc3],
        None,
    );
    assert!(has(&lines, "return 0x1;"), "{}", listing(&lines));
    assert!(
        has(&lines, "return; /* rax not set in this block */"),
        "{}",
        listing(&lines)
    );
}
