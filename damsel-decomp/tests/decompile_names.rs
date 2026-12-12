//! DEC-F06: calls render with the callee's name when the disassembly
//! knows it. An import reached through a stub renders by its C name
//! (`atoi();`), a function of the image by its symbol (`_helper();`).
//! A call whose target has no name keeps the `sub_<address>(...)` form.
//! The tests read the callee only: the arguments of a call are the
//! subject of `call_arguments.rs`.
//!
//! Every function here is read from a fixture binary through the real
//! loader, disassembler, lift and renderer.

mod support;

use damsel_core::{DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2, DisassemblyTarget};
use damsel_decomp::{lift_arm64, lift_x86_64, render_pseudocode};

fn instructions(fixture: &str, symbol: &str) -> Vec<damsel_core::DecodedInstruction> {
    let image = damsel_macho::load(support::fixture(fixture)).unwrap();
    image_instructions(&image, symbol)
}

fn image_instructions(
    image: &damsel_core::BinaryImage,
    symbol: &str,
) -> Vec<damsel_core::DecodedInstruction> {
    let request = DisassemblyRequestV2 {
        target: DisassemblyTarget::Symbol(symbol.to_string()),
        range: None,
        limit: DisassemblyLimit::Unlimited,
        options: DisassemblyOptions {
            include_annotations: true,
            include_value_flow: false,
        },
    };
    damsel_macho::disassemble_v2(image, &request)
        .unwrap()
        .instructions
}

fn call_lines(pseudocode: &damsel_decomp::Pseudocode) -> Vec<String> {
    pseudocode
        .lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .filter_map(|text| call_without_arguments(&text))
        .collect()
}

/// `callee();` for a line that is a direct call, whatever its arguments
/// (and every other `call_...` line as it is); `None` for any other line.
fn call_without_arguments(text: &str) -> Option<String> {
    if text.contains("call_") {
        return Some(text.to_string());
    }
    let callee = text.strip_suffix(");")?.split('(').next()?;
    if callee.is_empty() || callee.contains([' ', '*', '[', '=']) {
        return None;
    }
    Some(format!("{callee}();"))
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
        .find(|line| line.text.trim().starts_with("atoi("))
        .unwrap_or_else(|| panic!("no atoi line: {:#?}", call_lines(&pseudocode)));
    assert!(
        line.source_addresses.contains(&atoi_site),
        "line maps back to the call instruction: {line:?}"
    );
}

/// `call .+1; ret; ret` at 0x1000 from the real decoder, with the
/// annotation a symbolizer would attach to the call. The x86 disassembly
/// paths attach no symbol to a call today.
fn x86_calls_with_symbol(address: u64, name: &str) -> Vec<String> {
    let mut instructions =
        damsel_core::decode_x86_64(&[0xe8, 0x01, 0x00, 0x00, 0x00, 0xc3, 0xc3], 0x1000, None)
            .unwrap();
    assert_eq!(instructions[0].mnemonic, "call", "{instructions:#?}");
    instructions[0]
        .annotations
        .push(damsel_core::Annotation::TargetSymbol {
            address,
            name: name.to_string(),
        });
    let function = lift_x86_64(&instructions);
    call_lines(&render_pseudocode(&function, Some("f")))
}

#[test]
fn x86_callee_names_from_annotations() {
    assert_eq!(x86_calls_with_symbol(0x1006, "helper"), ["helper();"]);
}

#[test]
fn call_without_a_name_keeps_the_address_form() {
    let instructions =
        damsel_core::decode_x86_64(&[0xe8, 0x01, 0x00, 0x00, 0x00, 0xc3, 0xc3], 0x1000, None)
            .unwrap();
    let calls = call_lines(&render_pseudocode(&lift_x86_64(&instructions), Some("f")));
    assert_eq!(calls, ["sub_1006();"]);
    // A symbol of another address does not name this call.
    assert_eq!(x86_calls_with_symbol(0x2000, "other"), ["sub_1006();"]);
}

#[test]
fn name_that_is_not_one_identifier_is_not_printed() {
    // Symbol names come from the analysed file.
    for name in [
        "",
        "a b",
        "f(); g",
        "x */ y",
        "line\nbreak",
        "sub_2000",
        "call_via_x8",
        "9lives",
    ] {
        assert_eq!(
            x86_calls_with_symbol(0x1006, name),
            ["sub_1006();"],
            "name {name:?}"
        );
    }
}

#[test]
fn stub_name_that_contradicts_the_target_symbol_is_not_printed() {
    // The stub section header of the fixture is moved onto the function
    // `_exported_sum` (address and file offset, one byte each), so the
    // stub tables claim that function is the import `_puts`. The call
    // must not read as a call to `puts`.
    let mut bytes = std::fs::read(support::fixture("arm64-symbolized")).unwrap();
    for offset in [288usize, 304] {
        assert_eq!(bytes[offset], 0xf4, "fixture layout changed");
        bytes[offset] = 0x60;
    }
    let image = damsel_macho::load_bytes(None, bytes).unwrap();
    let function = lift_arm64(&image_instructions(&image, "_main"));
    let calls = call_lines(&render_pseudocode(&function, Some("_main")));
    assert!(!calls.iter().any(|line| line == "puts();"), "{calls:#?}");
    assert!(
        calls.iter().any(|line| line == "sub_100000460();"),
        "the call with two different names keeps its address: {calls:#?}"
    );
}

#[test]
fn callee_name_starts_like_an_identifier_and_is_no_keyword() {
    for name in ["$", ".", "@plt", "return", "if", "goto", "while"] {
        assert_eq!(
            x86_calls_with_symbol(0x1006, name),
            ["sub_1006();"],
            "name {name:?}"
        );
    }
}

#[test]
fn import_keeps_its_underscore_when_the_rest_is_no_identifier() {
    // A Swift import `_$s…` without its underscore would start with `$`.
    let calls = arm64_calls("swift-sample", "_main");
    assert!(
        calls
            .iter()
            .any(|line| line == "swift_bridgeObjectRelease();"),
        "{calls:#?}"
    );
    // A Swift name that prints mangled (a default-argument thunk has no
    // readable form) keeps its underscore.
    assert!(
        calls
            .iter()
            .any(|line| line == "_$ss5print_9separator10terminatoryypd_S2StFfA0_();"),
        "{calls:#?}"
    );
    assert!(
        !calls.iter().any(|line| line.starts_with('$')),
        "{calls:#?}"
    );
}
