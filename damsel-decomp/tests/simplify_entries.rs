//! Where a branch enters the middle of a lifted block, nothing the code
//! above the entry did may be used below it. The repository's own
//! fixtures hold six such places; each is pinned to the text the base
//! renders (the value is read from a register, not a constant). A direct
//! call into the function enters it the same way; no fixture holds one,
//! so those cases are decoded from bytes.

use damsel_core::{DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2, DisassemblyTarget};
use damsel_decomp::{Pseudocode, lift_arm64, lift_x86_64, render_pseudocode};
mod support;

fn macho_function(fixture: &str, symbol: &str) -> Pseudocode {
    let image = damsel_macho::load(support::fixture(fixture)).unwrap();
    let request = DisassemblyRequestV2 {
        target: DisassemblyTarget::Symbol(symbol.to_string()),
        range: None,
        limit: DisassemblyLimit::Unlimited,
        options: DisassemblyOptions {
            include_annotations: true,
            include_value_flow: false,
        },
    };
    let result = damsel_macho::disassemble_v2(&image, &request).unwrap();
    render_pseudocode(&lift_arm64(&result.instructions), Some(symbol))
}

fn elf_function(fixture: &str, symbol: &str) -> Pseudocode {
    let image = damsel_elf::load(support::fixture(fixture)).unwrap();
    let found = image
        .text_symbols()
        .into_iter()
        .find(|candidate| candidate.name == symbol)
        .unwrap();
    let bytes = image
        .read_at_vaddr(found.address, found.size as usize)
        .unwrap();
    let instructions = damsel_core::decode_aarch64(bytes, found.address, None).unwrap();
    render_pseudocode(&lift_arm64(&instructions), Some(symbol))
}

/// The statement lines that name the instruction at `address`.
fn lines_at(pseudocode: &Pseudocode, address: u64) -> Vec<String> {
    pseudocode
        .lines
        .iter()
        .filter(|line| line.kind == "stmt" && line.source_addresses.contains(&address))
        .map(|line| line.text.trim().to_string())
        .collect()
}

#[track_caller]
fn assert_line(pseudocode: &Pseudocode, address: u64, expected: &str) {
    let lines = lines_at(pseudocode, address);
    assert!(
        lines.iter().any(|line| line == expected),
        "{address:#x}: expected `{expected}`, got {lines:?}"
    );
}

#[test]
fn a_loop_head_reads_the_register_the_loop_changes() {
    let pseudocode = elf_function("elf-aarch64-sample", "sum_to");
    // The head of the loop, entered from above and from the back edge.
    assert_line(&pseudocode, 0x210300, "w0 = w21;");
}

#[test]
fn a_loop_exit_returns_the_register_the_loop_changes() {
    let pseudocode = elf_function("elf-aarch64-sample", "sum_to");
    assert_line(&pseudocode, 0x210320, "w0 = w20;");
}

#[test]
fn a_join_after_an_early_branch_keeps_the_register_reads() {
    let pseudocode = elf_function("elf-aarch64-sample", "early_return");
    assert_line(&pseudocode, 0x2103c8, "w0 = (w8 + 0x1);");
    let store = lines_at(&pseudocode, 0x2103cc);
    assert!(
        store.iter().any(|line| line.ends_with("= w8;")),
        "{store:?}"
    );
}

#[test]
fn a_store_after_a_join_keeps_the_register() {
    let pseudocode = macho_function("semantic-switch", "_main");
    assert_line(&pseudocode, 0x1_0000_04d4, "w0 = 0x5;");
    assert_line(&pseudocode, 0x1_0000_04d8, "*(uint32_t *)(fp - 0x14) = w0;");
}

#[test]
fn a_swift_join_keeps_the_register_per_arm() {
    let pseudocode = macho_function(
        "adversarial/swift-rich-arm64",
        "_$s10swift_rich8RendererC7summarySSyF",
    );
    assert_line(&pseudocode, 0x1_0000_19f4, "x1 = x23;");
}

#[test]
fn a_byte_store_after_a_join_keeps_the_register() {
    let pseudocode = macho_function("adversarial/swift-rich-arm64", "_$s10swift_rich4RectVwst");
    assert_line(&pseudocode, 0x1_0000_2200, "*(uint8_t *)(x0 + 0x10) = w8;");
}

/// Pseudocode of arm64 code decoded from `words` at `address`.
fn arm64_code(words: &[u32], address: u64) -> Pseudocode {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let instructions = damsel_core::decode_aarch64(&bytes, address, None).unwrap();
    render_pseudocode(&lift_arm64(&instructions), Some("entered_by_call"))
}

#[test]
fn an_arm64_call_into_the_function_keeps_the_register() {
    let pseudocode = arm64_code(
        &[
            0x9400_0002, // 0x1000  bl 0x1008
            0x5280_00a0, // 0x1004  mov w0, #0x5
            0x1100_0401, // 0x1008  add w1, w0, #0x1
            0xd65f_03c0, // 0x100c  ret
        ],
        0x1000,
    );
    // The call enters at 0x1008 with w0 as the caller left it; only the
    // return from the call arrives with w0 = 5.
    assert_line(&pseudocode, 0x1008, "w1 = (w0 + 0x1);");
}

#[test]
fn an_x86_call_into_the_function_keeps_the_register() {
    let code: Vec<u8> = vec![
        0xe8, 0x05, 0x00, 0x00, 0x00, // 0x2000  call 0x200a
        0xb8, 0x05, 0x00, 0x00, 0x00, // 0x2005  mov eax, 0x5
        0x89, 0xc1, // 0x200a  mov ecx, eax
        0xc3, // 0x200c  ret
    ];
    let instructions = damsel_core::decode_x86_64(&code, 0x2000, None).unwrap();
    let pseudocode = render_pseudocode(&lift_x86_64(&instructions), Some("entered_by_call"));
    assert_line(&pseudocode, 0x200a, "ecx = eax;");
}

#[test]
fn an_x86_call_into_an_upper_half_function_keeps_the_register() {
    // The same code linked in the upper half of the address space, where
    // a kernel image runs.
    let start = 0xffff_ffff_8100_0000;
    let code: Vec<u8> = vec![
        0xe8, 0x05, 0x00, 0x00, 0x00, // +0x0  call +0xa
        0xb8, 0x05, 0x00, 0x00, 0x00, // +0x5  mov eax, 0x5
        0x89, 0xc1, // +0xa  mov ecx, eax
        0xc3, // +0xc  ret
    ];
    let instructions = damsel_core::decode_x86_64(&code, start, None).unwrap();
    let pseudocode = render_pseudocode(&lift_x86_64(&instructions), Some("entered_by_call"));
    assert_line(&pseudocode, start + 0xa, "ecx = eax;");
}
