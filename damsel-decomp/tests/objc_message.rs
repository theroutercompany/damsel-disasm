//! A call through an Objective-C selector stub prints as a message
//! send: the receiver from `x0`, one argument per colon from `x2` on.

use damsel_decomp::{lift_arm64, render_pseudocode};

/// The pseudocode of `words` at 0x1000, where the `bl` at `call`
/// goes to a stub named `stub`.
fn lines(words: &[u32], call: u64, stub: &str) -> Vec<String> {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let mut instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    assert_eq!(instructions.len(), words.len(), "{instructions:#?}");
    let instruction = instructions
        .iter_mut()
        .find(|instruction| instruction.address == call)
        .unwrap();
    let target = instruction
        .references
        .iter()
        .find_map(|reference| match reference {
            damsel_core::Reference::Call { target } => Some(*target),
            _ => None,
        })
        .unwrap();
    instruction
        .annotations
        .push(damsel_core::Annotation::TargetSymbol {
            address: target,
            name: stub.to_string(),
        });
    render_pseudocode(&lift_arm64(&instructions), Some("f"))
        .lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .collect()
}

fn has(lines: &[String], text: &str) -> bool {
    lines.iter().any(|line| line == text)
}

#[rustfmt::skip]
const LOAD_THEN_SEND: [u32; 3] = [
    0xf9400260, // 1000: ldr x0, [x19]
    0x94000003, // 1004: bl  0x1010
    0xd65f03c0, // 1008: ret
];

#[test]
fn selector_without_arguments_prints_receiver_and_selector() {
    let lines = lines(&LOAD_THEN_SEND, 0x1004, "_objc_msgSend$title");
    assert!(has(&lines, "[x0 title];"), "{}", lines.join("\n"));
}

#[test]
fn each_colon_takes_one_argument_from_x2_on() {
    let lines = lines(&LOAD_THEN_SEND, 0x1004, "_objc_msgSend$setName:age:");
    // x2 and x3 still hold what the function was called with.
    assert!(
        has(
            &lines,
            "[x0 setName:arg2 age:arg3]; /* arguments as integer registers */"
        ),
        "{}",
        lines.join("\n")
    );
}

#[test]
fn receiver_that_is_still_the_argument_prints_as_one() {
    #[rustfmt::skip]
    let words = [
        0x94000003, // 1000: bl  0x100c
        0xd65f03c0, // 1004: ret
    ];
    let lines = lines(&words, 0x1000, "_objc_msgSend$count");
    assert!(has(&lines, "[arg0 count];"), "{}", lines.join("\n"));
}

#[test]
fn arguments_past_x7_are_marked_as_on_the_stack() {
    let lines = lines(&LOAD_THEN_SEND, 0x1004, "_objc_msgSend$a:b:c:d:e:f:g:");
    assert!(
        has(
            &lines,
            "[x0 a:arg2 b:arg3 c:arg4 d:arg5 e:arg6 f:arg7 g:/* stack */]; /* arguments as integer registers */"
        ),
        "{}",
        lines.join("\n")
    );
}

#[test]
fn stub_without_a_selector_keeps_its_form() {
    for stub in [
        "_objc_msgSend",
        "_objc_msgSendSuper2",
        "_objc_msgSendSuper2$init",
    ] {
        let lines = lines(&LOAD_THEN_SEND, 0x1004, stub);
        assert!(
            has(&lines, &format!("objc:{stub}(x0, x1);")),
            "{}",
            lines.join("\n")
        );
    }
}

#[test]
fn selector_that_does_not_print_as_one_keeps_its_form() {
    for stub in [
        "_objc_msgSend$",
        "_objc_msgSend$a b:",
        "_objc_msgSend$:x",
        "_objc_msgSend$]; f(:",
    ] {
        let lines = lines(&LOAD_THEN_SEND, 0x1004, stub);
        assert!(
            has(&lines, &format!("objc:{stub}(x0, x1);")),
            "{}",
            lines.join("\n")
        );
    }
}

#[test]
fn unnamed_keyword_after_the_first_is_kept() {
    let lines = lines(&LOAD_THEN_SEND, 0x1004, "_objc_msgSend$at::");
    assert!(
        has(
            &lines,
            "[x0 at:arg2 :arg3]; /* arguments as integer registers */"
        ),
        "{}",
        lines.join("\n")
    );
}

#[rustfmt::skip]
const FLOAT_THEN_SEND: [u32; 4] = [
    0xf9400260, // 1000: ldr  x0, [x19]
    0x1e6e1000, // 1004: fmov d0, #1.0
    0x94000003, // 1008: bl   0x1014
    0xd65f03c0, // 100c: ret
];

/// A selector's arguments may be floating-point or structs, which are
/// not passed in x2 on. Which registers hold them is not known, so a
/// send with arguments says that it reads them as integer registers.
#[test]
fn arguments_read_as_integer_registers_are_marked() {
    let float = lines(&FLOAT_THEN_SEND, 0x1008, "_objc_msgSend$setAlpha:");
    assert!(
        has(
            &float,
            "[x0 setAlpha:arg2]; /* arguments as integer registers */"
        ),
        "{}",
        float.join("\n")
    );
    // No arguments, nothing to mark.
    let plain = lines(&LOAD_THEN_SEND, 0x1004, "_objc_msgSend$title");
    assert!(has(&plain, "[x0 title];"), "{}", plain.join("\n"));
}
