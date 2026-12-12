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
        lines.iter().any(|l| l.starts_with("return x0;")),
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
    let lines = arm64(&[0x94000002, 0xd65f03c0, 0xd65f03c0], Some((0x1000, "_free")));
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
    let lines = arm64(&[0x52800020, 0x94000002, 0xd65f03c0], Some((0x1004, "_exit")));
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
    assert!(
        lines
            .iter()
            .any(|l| l == "return 0x0;" || l == "return eax;"),
        "{}",
        listing(&lines)
    );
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
        lines.iter().any(|l| l.starts_with("return rax;")),
        "{}",
        listing(&lines)
    );
}
