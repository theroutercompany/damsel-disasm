//! A direct call prints the arguments the argument registers hold: the
//! registers written in the same stretch of the block since the previous
//! call, or the arity of a known prototype. What is inferred says so.

use damsel_decomp::{lift_arm64, lift_x86_64, render_pseudocode};

/// How the disassembly names the callee of a call.
#[derive(Clone, Copy)]
enum Naming {
    /// A stub reference of a Mach-O section: an import, `_` prefix and all.
    MachOStub,
    /// A stub reference of an ELF PLT section: an import, bare name.
    ElfStub,
    /// A target-symbol annotation: a function of the image.
    Symbol,
}

fn name_callee(call: &mut damsel_core::DecodedInstruction, callee: &str, naming: Naming) {
    let target = call
        .references
        .iter()
        .find_map(|reference| match reference {
            damsel_core::Reference::Call { target } => Some(*target),
            _ => None,
        })
        .unwrap();
    match naming {
        Naming::Symbol => call
            .annotations
            .push(damsel_core::Annotation::TargetSymbol {
                address: target,
                name: callee.to_string(),
            }),
        Naming::MachOStub | Naming::ElfStub => {
            let section = match naming {
                Naming::MachOStub => "__stubs",
                _ => ".plt",
            };
            call.references.push(damsel_core::Reference::Stub {
                stub_address: target,
                section: Some(section.to_string()),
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
    }
}

fn texts(pseudocode: damsel_decomp::Pseudocode) -> Vec<String> {
    pseudocode
        .lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .collect()
}

/// The pseudocode of `words` at 0x1000; each `(address, name, naming)` of
/// `callees` names the call at that address.
fn arm64(words: &[u32], callees: &[(u64, &str, Naming)]) -> Vec<String> {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let mut instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), words.len(), "{instructions:#?}");
    for (address, name, naming) in callees {
        let call = instructions
            .iter_mut()
            .find(|instruction| instruction.address == *address)
            .unwrap();
        name_callee(call, name, *naming);
    }
    texts(render_pseudocode(&lift_arm64(&instructions), Some("f")))
}

fn x86_64(bytes: &[u8], call: u64, callee: &str, naming: Naming) -> Vec<String> {
    let mut instructions = damsel_core::decode_x86_64(bytes, 0x1000, None).unwrap();
    let instruction = instructions
        .iter_mut()
        .find(|instruction| instruction.address == call)
        .unwrap();
    name_callee(instruction, callee, naming);
    texts(render_pseudocode(&lift_x86_64(&instructions), Some("f")))
}

fn has(lines: &[String], text: &str) -> bool {
    lines.iter().any(|line| line == text)
}

fn listing(lines: &[String]) -> String {
    lines.join("\n")
}

#[test]
fn arm64_defined_register_without_prototype_is_inferred() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0x52800020, // 1000: mov w0, #1
        0x94000003, // 1004: bl  0x1010
        0xd65f03c0, // 1008: ret
    ], &[(0x1004, "_helper", Naming::MachOStub)]);
    assert!(
        has(&lines, "helper(0x1 /* inferred: 1 args */);"),
        "{}",
        listing(&lines)
    );
    // The write stays: the call line adds to the listing, it does not replace.
    assert!(has(&lines, "w0 = 0x1;"), "{}", listing(&lines));
}

#[test]
fn arm64_prototype_arity_wins_over_defined_registers() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0x90000000, // 1000: adrp x0, 0x1000
        0x91004000, // 1004: add  x0, x0, #0x10
        0xd2800041, // 1008: mov  x1, #2
        0x94000004, // 100c: bl   0x101c
        0xd65f03c0, // 1010: ret
    ], &[(0x100c, "_puts", Naming::MachOStub)]);
    // `puts` takes one argument; x1 is defined but not passed.
    assert!(has(&lines, "puts(0x1010);"), "{}", listing(&lines));
}

#[test]
fn arm64_gap_ends_the_inferred_arguments() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0xd2800020, // 1000: mov x0, #1
        0xd2800062, // 1004: mov x2, #3
        0x94000003, // 1008: bl  0x1014
        0xd65f03c0, // 100c: ret
    ], &[(0x1008, "_helper", Naming::MachOStub)]);
    assert!(
        has(&lines, "helper(0x1 /* inferred: 1 args */);"),
        "{}",
        listing(&lines)
    );
}

#[test]
fn arm64_two_defined_registers_are_both_inferred() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0xd2800020, // 1000: mov x0, #1
        0xd2800041, // 1004: mov x1, #2
        0x94000003, // 1008: bl  0x1014
        0xd65f03c0, // 100c: ret
    ], &[(0x1008, "_helper", Naming::MachOStub)]);
    assert!(
        has(&lines, "helper(0x1, 0x2 /* inferred: 2 args */);"),
        "{}",
        listing(&lines)
    );
}

#[test]
fn arm64_register_defined_in_another_block_is_not_an_argument() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0xd2800020, // 1000: mov x0, #1
        0xb4000049, // 1004: cbz x9, 0x100c
        0xd2800008, // 1008: mov x8, #0
        0x94000005, // 100c: bl  0x1020
        0xd65f03c0, // 1010: ret
    ], &[(0x100c, "_helper", Naming::MachOStub)]);
    assert!(has(&lines, "helper();"), "{}", listing(&lines));
}

#[test]
fn arm64_a_call_ends_what_the_registers_were_defined_for() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0xd2800020, // 1000: mov x0, #1
        0x94000007, // 1004: bl  0x1020
        0x94000006, // 1008: bl  0x1020
        0xd65f03c0, // 100c: ret
    ], &[
        (0x1004, "_first", Naming::MachOStub),
        (0x1008, "_second", Naming::MachOStub),
    ]);
    assert!(
        has(&lines, "first(0x1 /* inferred: 1 args */);"),
        "{}",
        listing(&lines)
    );
    assert!(has(&lines, "second();"), "{}", listing(&lines));
}

#[test]
fn arm64_variadic_import_shows_fixed_arguments_and_the_stack_marker() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0x90000000, // 1000: adrp x0, 0x1000
        0x91004000, // 1004: add  x0, x0, #0x10
        0xd2800041, // 1008: mov  x1, #2
        0x94000004, // 100c: bl   0x101c
        0xd65f03c0, // 1010: ret
    ], &[(0x100c, "_printf", Naming::MachOStub)]);
    // Apple arm64 passes variadic arguments on the stack, not in x1.
    assert!(
        has(
            &lines,
            "printf(0x1010 /* variadic args on stack not shown */);"
        ),
        "{}",
        listing(&lines)
    );
}

#[test]
fn arm64_fixed_argument_not_defined_in_the_block_reads_as_the_register() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0xd2800020, // 1000: mov x0, #1
        0x94000003, // 1004: bl  0x1010
        0xd65f03c0, // 1008: ret
    ], &[(0x1004, "_memcpy", Naming::MachOStub)]);
    // x1 and x2 still hold what the function was called with.
    assert!(
        has(&lines, "memcpy(0x1, arg1, arg2);"),
        "{}",
        listing(&lines)
    );
}

#[test]
fn arm64_prototype_applies_to_imports_only() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0xd2800020, // 1000: mov x0, #1
        0xd2800041, // 1004: mov x1, #2
        0x94000003, // 1008: bl  0x1014
        0xd65f03c0, // 100c: ret
    ], &[(0x1008, "puts", Naming::Symbol)]);
    // A function of the image called `puts` is not libc's.
    assert!(
        has(&lines, "puts(0x1, 0x2 /* inferred: 2 args */);"),
        "{}",
        listing(&lines)
    );
}

#[test]
fn arm64_unnamed_direct_call_is_inferred_too() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0xd2800020, // 1000: mov x0, #1
        0x94000003, // 1004: bl  0x1010
        0xd65f03c0, // 1008: ret
    ], &[]);
    assert!(
        has(&lines, "sub_1010(0x1 /* inferred: 1 args */);"),
        "{}",
        listing(&lines)
    );
}

#[test]
fn arm64_selector_stub_keeps_its_message_syntax() {
    #[rustfmt::skip]
    let lines = arm64(&[
        0xd2800042, // 1000: mov x2, #2
        0x94000003, // 1004: bl  0x1010
        0xd65f03c0, // 1008: ret
    ], &[(0x1004, "_objc_msgSend$setValue:", Naming::Symbol)]);
    // One rendering of the arguments: the selector's, not a second list.
    assert!(
        has(
            &lines,
            "[arg0 setValue:x2]; /* arguments as integer registers */"
        ),
        "{}",
        listing(&lines)
    );
}

/// 1000: mov edi, 1; 1005: call 0x1020; 100a: ret
const X86_ONE: [u8; 11] = [
    0xbf, 0x01, 0x00, 0x00, 0x00, 0xe8, 0x16, 0x00, 0x00, 0x00, 0xc3,
];

/// 1000: mov edi, 1; 1005: mov esi, 2; 100a: call 0x1020; 100f: ret
const X86_TWO: [u8; 16] = [
    0xbf, 0x01, 0x00, 0x00, 0x00, 0xbe, 0x02, 0x00, 0x00, 0x00, 0xe8, 0x11, 0x00, 0x00, 0x00, 0xc3,
];

/// 1000: mov edi, 1; 1005: mov edx, 3; 100a: call 0x1020; 100f: ret
const X86_GAP: [u8; 16] = [
    0xbf, 0x01, 0x00, 0x00, 0x00, 0xba, 0x03, 0x00, 0x00, 0x00, 0xe8, 0x11, 0x00, 0x00, 0x00, 0xc3,
];

#[test]
fn x86_64_defined_register_without_prototype_is_inferred() {
    let lines = x86_64(&X86_ONE, 0x1005, "helper", Naming::ElfStub);
    assert!(
        has(&lines, "helper(0x1 /* inferred: 1 args */);"),
        "{}",
        listing(&lines)
    );
}

#[test]
fn x86_64_gap_ends_the_inferred_arguments() {
    let lines = x86_64(&X86_GAP, 0x100a, "helper", Naming::ElfStub);
    assert!(
        has(&lines, "helper(0x1 /* inferred: 1 args */);"),
        "{}",
        listing(&lines)
    );
}

#[test]
fn x86_64_variadic_import_takes_the_registers_after_the_fixed_ones() {
    // System V passes variadic arguments in registers: esi is the first.
    let lines = x86_64(&X86_TWO, 0x100a, "printf", Naming::ElfStub);
    assert!(
        has(&lines, "printf(0x1, 0x2 /* + 1 variadic inferred */);"),
        "{}",
        listing(&lines)
    );
}

#[test]
fn x86_64_prototype_arity_wins() {
    let lines = x86_64(&X86_TWO, 0x100a, "puts", Naming::ElfStub);
    assert!(has(&lines, "puts(0x1);"), "{}", listing(&lines));
}

#[test]
fn x86_64_macho_stub_import_loses_one_underscore() {
    let lines = x86_64(&X86_TWO, 0x100a, "_puts", Naming::MachOStub);
    assert!(has(&lines, "puts(0x1);"), "{}", listing(&lines));
}

/// 1000: call 0x1020; 1005: call 0x1020; 100a: ret
const X86_CALLS: [u8; 11] = [
    0xe8, 0x1b, 0x00, 0x00, 0x00, 0xe8, 0x16, 0x00, 0x00, 0x00, 0xc3,
];

/// 1000: test rdi, rdi; 1003: je 0x100b; 1005: push rax; 1006: call 0x1020;
/// 100b: ret
const X86_PUSH_CALL: [u8; 12] = [
    0x48, 0x85, 0xff, 0x74, 0x06, 0x50, 0xe8, 0x15, 0x00, 0x00, 0x00, 0xc3,
];

fn arm64_malloc(word: u32) -> Vec<String> {
    arm64(
        &[
            word, 0x94000003, // 1004: bl 0x1010
            0xd65f03c0, // 1008: ret
        ],
        &[(0x1004, "_malloc", Naming::MachOStub)],
    )
}

#[test]
fn arm64_w_register_minus_one_is_a_32_bit_argument() {
    let lines = arm64_malloc(0x12800000); // 1000: mov w0, #-1
    assert!(has(&lines, "malloc(0xffffffff);"), "{}", listing(&lines));
}

#[test]
fn arm64_w_register_minus_two_is_a_32_bit_argument() {
    let lines = arm64_malloc(0x12800020); // 1000: mov w0, #-2
    assert!(has(&lines, "malloc(0xfffffffe);"), "{}", listing(&lines));
}

#[test]
fn arm64_w_register_high_constant_is_a_32_bit_argument() {
    let lines = arm64_malloc(0x128001e0); // 1000: mov w0, #0xfffffff0
    assert!(has(&lines, "malloc(0xfffffff0);"), "{}", listing(&lines));
}

#[test]
fn x86_64_edi_minus_one_is_a_32_bit_argument() {
    // 1000: mov edi, -1; 1005: call 0x1020; 100a: ret
    let bytes = [
        0xbf, 0xff, 0xff, 0xff, 0xff, 0xe8, 0x16, 0x00, 0x00, 0x00, 0xc3,
    ];
    let lines = x86_64(&bytes, 0x1005, "malloc", Naming::ElfStub);
    assert!(has(&lines, "malloc(0xffffffff);"), "{}", listing(&lines));
}

#[test]
fn x86_64_function_with_only_stack_writes_names_sysv_registers() {
    let lines = x86_64(&X86_PUSH_CALL, 0x1006, "puts", Naming::ElfStub);
    assert!(has(&lines, "puts(rdi);"), "{}", listing(&lines));
    assert!(!listing(&lines).contains("(x0"), "{}", listing(&lines));
}

#[test]
fn x86_64_function_with_only_calls_names_sysv_registers() {
    let lines = x86_64(&X86_CALLS, 0x1005, "strcmp", Naming::ElfStub);
    assert!(has(&lines, "strcmp(rdi, rsi);"), "{}", listing(&lines));
}

#[test]
fn x86_64_macho_variadic_import_has_no_stack_marker() {
    let lines = x86_64(&X86_CALLS, 0x1005, "_printf", Naming::MachOStub);
    assert!(has(&lines, "printf(rdi);"), "{}", listing(&lines));
    assert!(!listing(&lines).contains("variadic"), "{}", listing(&lines));
}

#[test]
fn macho_import_without_the_underscore_has_no_prototype() {
    let lines = x86_64(&X86_TWO, 0x100a, "puts", Naming::MachOStub);
    assert!(
        has(&lines, "puts(0x1, 0x2 /* inferred: 2 args */);"),
        "{}",
        listing(&lines)
    );
}
