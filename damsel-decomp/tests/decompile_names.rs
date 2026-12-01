//! DEC-F06: calls render with the callee's name when the disassembly
//! knows it. An import reached through a stub renders by its C name
//! (`atoi();`), a function of the image by its symbol (`_helper();`).
//! A call whose target has no name keeps the `sub_<address>();` form.
//!
//! Every function here is read from a fixture binary through the real
//! loader, disassembler, lift and renderer.

mod support;

use damsel_core::{DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2, DisassemblyTarget};
use damsel_decomp::{lift_arm64, lift_x86_64, render_pseudocode};

fn instructions(fixture: &str, symbol: &str) -> Vec<damsel_core::DecodedInstruction> {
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
    damsel_macho::disassemble_v2(&image, &request)
        .unwrap()
        .instructions
}

fn call_lines(pseudocode: &damsel_decomp::Pseudocode) -> Vec<String> {
    pseudocode
        .lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .filter(|text| text.ends_with("();") || text.contains("call_"))
        .collect()
}

fn arm64_calls(fixture: &str, symbol: &str) -> Vec<String> {
    let function = lift_arm64(&instructions(fixture, symbol));
    call_lines(&render_pseudocode(&function, Some(symbol)))
}

#[test]
fn callee_names_from_annotations() {
    let calls = arm64_calls("semantic-switch", "_main");
    for name in ["atoi();", "strlen();", "fprintf();", "printf();"] {
        assert!(
            calls.iter().any(|line| line == name),
            "{name} in {calls:#?}"
        );
    }
    assert!(
        !calls.iter().any(|line| line.starts_with("sub_")),
        "every direct call in this function has a name: {calls:#?}"
    );
    // The indirect call keeps its own form.
    assert!(
        calls.iter().any(|line| line.starts_with("call_via_x8")),
        "{calls:#?}"
    );
}

#[test]
fn function_of_the_image_keeps_its_symbol_name() {
    let calls = arm64_calls("arm64-symbolized", "_main");
    assert!(
        calls.iter().any(|line| line == "_exported_sum();"),
        "{calls:#?}"
    );
}

#[test]
fn named_call_keeps_its_instruction_address() {
    let instructions = instructions("semantic-switch", "_main");
    let atoi_site = instructions
        .iter()
        .find(|instruction| {
            instruction.references.iter().any(|reference| {
                matches!(
                    reference,
                    damsel_core::Reference::Stub { name: Some(name), .. } if name == "_atoi"
                )
            })
        })
        .map(|instruction| instruction.address)
        .expect("the fixture calls atoi through a stub");
    let pseudocode = render_pseudocode(&lift_arm64(&instructions), Some("_main"));
    let line = pseudocode
        .lines
        .iter()
        .find(|line| line.text.trim() == "atoi();")
        .unwrap_or_else(|| panic!("no atoi line: {:#?}", call_lines(&pseudocode)));
    assert!(
        line.source_addresses.contains(&atoi_site),
        "line maps back to the call instruction: {line:?}"
    );
}

#[test]
fn x86_callee_names_from_annotations() {
    // call .+1; ret; ret, decoded at 0x1000 by the real decoder. The
    // x86 disassembly paths attach no symbol to a call today, so the
    // test adds the annotation a symbolizer would attach.
    let mut instructions =
        damsel_core::decode_x86_64(&[0xe8, 0x01, 0x00, 0x00, 0x00, 0xc3, 0xc3], 0x1000, None)
            .unwrap();
    assert_eq!(instructions[0].mnemonic, "call", "{instructions:#?}");
    instructions[0]
        .annotations
        .push(damsel_core::Annotation::TargetSymbol {
            address: 0x1006,
            name: "helper".to_string(),
        });
    let function = lift_x86_64(&instructions);
    let calls = call_lines(&render_pseudocode(&function, Some("f")));
    assert_eq!(calls, ["helper();"]);
}
