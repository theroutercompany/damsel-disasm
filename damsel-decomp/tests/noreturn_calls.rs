//! A direct call to a function that never returns ends the path: the
//! block closes with a trap and the bytes after the call start another
//! block, so they never read as running after the call.

use damsel_decomp::{
    IrCallTarget, IrFunction, IrStatement, IrTerminator, lift_arm64, lift_x86_64, render_pseudocode,
};

#[rustfmt::skip]
const ARM64: [u32; 3] = [
    0x94000004, // 1000: bl 0x1010
    0xd2800020, // 1004: mov x0, #0x1
    0xd65f03c0, // 1008: ret
];

/// 1000: call 0x1010; 1005: mov eax, 1; 100a: ret
const X86_64: [u8; 11] = [
    0xe8, 0x0b, 0x00, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0xc3,
];

/// How the disassembly names the callee of the first instruction.
#[derive(Clone, Copy)]
enum Naming {
    /// A target-symbol annotation on the call: a function defined in the
    /// image, or a name the user gave.
    Symbol,
    /// A stub reference whose section is a Mach-O one (leading `__`): an
    /// import. This is the only shape a noreturn call has today.
    MachOStub,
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
        Naming::MachOStub => {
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
    }
}

fn arm64(callee: &str, naming: Naming) -> IrFunction {
    let bytes: Vec<u8> = ARM64.iter().flat_map(|word| word.to_le_bytes()).collect();
    let mut instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), ARM64.len());
    name_callee(&mut instructions[0], callee, naming);
    lift_arm64(&instructions)
}

fn x86_64(callee: &str, naming: Naming) -> IrFunction {
    let mut instructions = damsel_core::decode_x86_64(&X86_64, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), 3);
    name_callee(&mut instructions[0], callee, naming);
    lift_x86_64(&instructions)
}

fn lines(function: &IrFunction) -> Vec<String> {
    render_pseudocode(function, Some("f"))
        .lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .collect()
}

fn calls_in(function: &IrFunction, block: usize) -> usize {
    function.blocks[block]
        .statements
        .iter()
        .filter(|statement| matches!(statement, IrStatement::Call { .. }))
        .count()
}

/// The call ends its block with a trap; the code after it is a block of
/// its own and the call line still renders right before the trap.
fn assert_ends_path(function: &IrFunction, call_text: &str, next: u64) {
    let first = &function.blocks[0];
    assert_eq!(calls_in(function, 0), 1, "{function:#?}");
    assert!(
        matches!(first.statements.last(), Some(IrStatement::Call { .. })),
        "{function:#?}"
    );
    assert_eq!(first.terminator, IrTerminator::Trap, "{function:#?}");
    assert_eq!(first.terminator_site, Some(0x1000), "{function:#?}");
    assert!(function.blocks.len() >= 2, "{function:#?}");
    assert_eq!(function.blocks[1].start_address, next, "{function:#?}");
    let listing = lines(function);
    let call = listing
        .iter()
        .position(|line| line.ends_with("();") && line.contains(call_text))
        .unwrap_or_else(|| panic!("no call to `{call_text}` in {listing:#?}"));
    assert_eq!(listing[call + 1], "// does not return", "{listing:#?}");
    assert!(!listing.contains(&"trap;".to_string()), "{listing:#?}");
}

#[test]
fn arm64_bl_abort_ends_the_path() {
    for (name, naming) in [("_abort", Naming::MachOStub), ("_exit", Naming::MachOStub)] {
        let function = arm64(name, naming);
        assert_ends_path(&function, name.trim_start_matches('_'), 0x1004);
    }
}

#[test]
fn x86_64_call_stack_chk_fail_ends_the_path() {
    for (name, naming) in [
        ("___stack_chk_fail", Naming::MachOStub),
        ("___longjmp_chk", Naming::MachOStub),
    ] {
        let function = x86_64(name, naming);
        assert_ends_path(&function, name.trim_start_matches('_'), 0x1005);
    }
}

#[test]
fn a_call_to_an_ordinary_function_falls_through() {
    for function in [
        arm64("_printf", Naming::MachOStub),
        x86_64("printf", Naming::Symbol),
    ] {
        assert_eq!(function.blocks.len(), 1, "{function:#?}");
        assert_eq!(calls_in(&function, 0), 1, "{function:#?}");
        assert_eq!(function.blocks[0].terminator, IrTerminator::Return);
        let listing = lines(&function);
        assert!(!listing.contains(&"trap;".to_string()), "{listing:#?}");
        let call = listing
            .iter()
            .position(|l| l.starts_with("printf"))
            .unwrap_or_else(|| panic!("{listing:#?}"));
        assert!(listing[call + 1].contains('='), "{listing:#?}");
    }
}

#[test]
fn a_call_by_address_or_through_a_register_falls_through() {
    // No name: nothing is inferred.
    let bytes: Vec<u8> = ARM64.iter().flat_map(|word| word.to_le_bytes()).collect();
    let instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    let function = lift_arm64(&instructions);
    assert!(matches!(
        function.blocks[0].statements[0],
        IrStatement::Call {
            target: IrCallTarget::Function(0x1010),
            ..
        }
    ));
    assert_eq!(function.blocks.len(), 1);
}

/// A function defined in the image: the disassembly names its address
/// with a target-symbol annotation and there is no stub reference.
#[test]
fn a_defined_function_named_like_a_noreturn_one_falls_through() {
    for callee in ["err", "errx", "abort", "exit", "_abort", "__stack_chk_fail"] {
        for function in [
            arm64(callee, Naming::Symbol),
            x86_64(callee, Naming::Symbol),
        ] {
            assert_eq!(function.blocks.len(), 1, "{callee}: {function:#?}");
            assert_eq!(
                function.blocks[0].terminator,
                IrTerminator::Return,
                "{callee}: {function:#?}"
            );
            let listing = lines(&function);
            assert!(!listing.contains(&"trap;".to_string()), "{listing:#?}");
        }
    }
}

/// An import the user renamed to a table name is a name the user chose,
/// not the import: the call is an ordinary one.
#[test]
fn a_user_rename_to_a_noreturn_name_falls_through() {
    for build in [arm64_renamed, x86_64_renamed] {
        let function = build("_printf", "abort");
        assert_eq!(function.blocks.len(), 1, "{function:#?}");
        assert_eq!(function.blocks[0].terminator, IrTerminator::Return);
        let listing = lines(&function);
        assert!(!listing.contains(&"trap;".to_string()), "{listing:#?}");
    }
}

fn renamed(call: &mut damsel_core::DecodedInstruction, import: &str, new_name: &str) {
    name_callee(call, import, Naming::MachOStub);
    // What `apply_names` does with a project name for the target.
    for annotation in &mut call.annotations {
        if let damsel_core::Annotation::TargetSymbol { name, .. } = annotation {
            *name = new_name.to_string();
        }
    }
    let target = call
        .references
        .iter()
        .find_map(|r| match r {
            damsel_core::Reference::Call { target } => Some(*target),
            _ => None,
        })
        .unwrap();
    if !call
        .annotations
        .iter()
        .any(|a| matches!(a, damsel_core::Annotation::TargetSymbol { .. }))
    {
        call.annotations
            .push(damsel_core::Annotation::TargetSymbol {
                address: target,
                name: new_name.to_string(),
            });
    }
}

fn arm64_renamed(import: &str, new_name: &str) -> IrFunction {
    let bytes: Vec<u8> = ARM64.iter().flat_map(|word| word.to_le_bytes()).collect();
    let mut instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    renamed(&mut instructions[0], import, new_name);
    lift_arm64(&instructions)
}

fn x86_64_renamed(import: &str, new_name: &str) -> IrFunction {
    let mut instructions = damsel_core::decode_x86_64(&X86_64, 0x1000, None).unwrap();
    renamed(&mut instructions[0], import, new_name);
    lift_x86_64(&instructions)
}

/// Mach-O C symbols carry exactly one underscore: `__abort` is the C name
/// `_abort`, which is not in the table.
#[test]
fn a_second_underscore_is_part_of_the_name() {
    for function in [
        arm64("__abort", Naming::MachOStub),
        x86_64("__abort", Naming::MachOStub),
    ] {
        assert_eq!(function.blocks.len(), 1, "{function:#?}");
        assert_eq!(function.blocks[0].terminator, IrTerminator::Return);
    }
}

/// A real trap instruction keeps `trap;`; only the end of a path at a
/// noreturn call reads `// does not return`.
#[test]
fn a_trap_instruction_still_renders_as_trap() {
    // 1000: brk #1
    let arm = lift_arm64(
        &damsel_core::decode_aarch64(&0xd4200020u32.to_le_bytes(), 0x1000, None).unwrap(),
    );
    // 1000: ud2
    let x86 = lift_x86_64(&damsel_core::decode_x86_64(&[0x0f, 0x0b], 0x1000, None).unwrap());
    for function in [arm, x86] {
        assert_eq!(function.blocks[0].terminator, IrTerminator::Trap);
        let listing = lines(&function);
        assert!(listing.contains(&"trap;".to_string()), "{listing:#?}");
        assert!(
            !listing.iter().any(|l| l.contains("does not return")),
            "{listing:#?}"
        );
    }
}
