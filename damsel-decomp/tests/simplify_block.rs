//! The block simplifier through the pseudocode: what a reader sees, and
//! the instructions each line names. Bytes are decoded by the real
//! decoder; the compare, the call and the load stay where the machine put
//! them.

use damsel_decomp::{Pseudocode, lift_arm64, lift_x86_64, render_pseudocode};

fn words(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

fn arm64(words_: &[u32]) -> Pseudocode {
    let instructions = damsel_core::decode_aarch64(&words(words_), 0x1000, None).unwrap();
    render_pseudocode(&lift_arm64(&instructions), Some("f"))
}

fn x86(bytes: &[u8]) -> Pseudocode {
    let instructions = damsel_core::decode_x86_64(bytes, 0x1000, None).unwrap();
    render_pseudocode(&lift_x86_64(&instructions), Some("f"))
}

/// The statement lines, as text and the addresses they stand for.
fn body(pseudocode: &Pseudocode) -> Vec<(String, Vec<u64>)> {
    pseudocode
        .lines
        .iter()
        .filter(|line| line.kind == "stmt")
        .map(|line| (line.text.trim().to_string(), line.source_addresses.clone()))
        .collect()
}

fn texts(pseudocode: &Pseudocode) -> Vec<String> {
    body(pseudocode).into_iter().map(|(text, _)| text).collect()
}

const RET: u32 = 0xd65f_03c0;

#[test]
fn an_address_built_in_two_instructions_is_one_line() {
    // adrp x9, #0x4000 ; add x9, x9, #0x48 ; ret
    let pseudocode = arm64(&[0xf000_0009, 0x9101_2129, RET]);
    assert_eq!(
        body(&pseudocode),
        [("x9 = 0x4048;".to_string(), vec![0x1000, 0x1004])]
    );
}

#[test]
fn a_merged_line_has_the_id_of_its_first_address() {
    let pseudocode = arm64(&[0xf000_0009, 0x9101_2129, RET]);
    let line = pseudocode
        .lines
        .iter()
        .find(|line| line.text.trim() == "x9 = 0x4048;")
        .unwrap();
    assert_eq!(line.id, "1000.1000.stmt.0");
    let ids: std::collections::BTreeSet<&str> = pseudocode
        .lines
        .iter()
        .map(|line| line.id.as_str())
        .collect();
    assert_eq!(ids.len(), pseudocode.lines.len());
}

#[test]
fn an_x86_constant_built_in_two_instructions_is_one_line() {
    // mov eax, 5 ; add eax, 3 ; ret
    let pseudocode = x86(&[0xb8, 5, 0, 0, 0, 0x83, 0xc0, 3, 0xc3]);
    assert_eq!(
        body(&pseudocode),
        [("eax = 0x8;".to_string(), vec![0x1000, 0x1005])]
    );
}

#[test]
fn a_constant_goes_into_a_later_read() {
    // mov w0, #5 ; add x1, x0, #1 ; ret
    let pseudocode = arm64(&[0x5280_00a0, 0x9100_0401, RET]);
    assert_eq!(
        body(&pseudocode),
        [
            ("w0 = 0x5;".to_string(), vec![0x1000]),
            ("x1 = 0x6;".to_string(), vec![0x1004]),
        ]
    );
}

#[test]
fn a_w_write_clears_the_upper_half_of_x() {
    // movn x0, #0 (x0 = -1) ; mov w0, #5 ; add x1, x0, #1 ; ret
    let pseudocode = arm64(&[0x9280_0000, 0x5280_00a0, 0x9100_0401, RET]);
    assert_eq!(
        texts(&pseudocode),
        ["w0 = 0x5;", "x1 = 0x6;"],
        "{pseudocode:#?}"
    );
    // The overwritten `movn` is named by the line that overwrote it or
    // that took its value.
    let named: Vec<u64> = body(&pseudocode)
        .into_iter()
        .flat_map(|(_, addresses)| addresses)
        .collect();
    assert!(named.contains(&0x1000));
}

#[test]
fn a_partial_x86_write_forgets_the_register() {
    // mov eax, 5 ; mov al, 3 ; add ebx, eax ; ret
    let pseudocode = x86(&[0xb8, 5, 0, 0, 0, 0xb0, 3, 0x01, 0xc3, 0xc3]);
    assert_eq!(
        texts(&pseudocode),
        ["eax = 0x5;", "al = 0x3;", "ebx = (ebx + eax);"]
    );
}

#[test]
fn a_call_between_the_definition_and_the_use_blocks_the_fold() {
    // mov x0, #7 ; bl +8 ; add x1, x0, #1 ; ret
    let pseudocode = arm64(&[0xd280_00e0, 0x9400_0002, 0x9100_0401, RET]);
    let lines = texts(&pseudocode);
    assert_eq!(lines[0], "x0 = 0x7;");
    assert!(lines[1].ends_with("();"), "{lines:?}");
    assert_eq!(lines[2], "x1 = (x0 + 0x1);");
}

#[test]
fn a_load_is_never_moved_or_removed() {
    // mov x9, #0x40 ; ldr x1, [x9] ; ldr x2, [x9] ; ret
    let pseudocode = arm64(&[0xd280_0809, 0xf940_0121, 0xf940_0122, RET]);
    assert_eq!(
        body(&pseudocode),
        [
            ("x9 = 0x40;".to_string(), vec![0x1000]),
            ("x1 = *(uint64_t *)(0x40);".to_string(), vec![0x1004]),
            ("x2 = *(uint64_t *)(0x40);".to_string(), vec![0x1008]),
        ]
    );
}

#[test]
fn a_compare_and_its_branch_read_the_machine_registers() {
    // mov w0, #1 ; cmp w0, #1 ; b.eq +8 ; ret ; ret
    let pseudocode = arm64(&[0x5280_0020, 0x7100_041f, 0x5400_0040, RET, RET]);
    let lines = texts(&pseudocode);
    assert!(lines.contains(&"w0 = 0x1;".to_string()), "{lines:?}");
    assert!(
        lines.contains(&"flags = (w0 - 0x1);".to_string()),
        "{lines:?}"
    );
    assert!(
        pseudocode
            .lines
            .iter()
            .any(|line| line.text.contains("if (w0 == 0x1)")),
        "{pseudocode:#?}"
    );
}

#[test]
fn a_definition_is_removed_only_when_overwritten() {
    // mov w0, #1 ; mov w1, #2 ; ret: nothing overwrites, nothing goes.
    assert_eq!(
        texts(&arm64(&[0x5280_0020, 0x5280_0041, RET])),
        ["w0 = 0x1;", "w1 = 0x2;"]
    );
    // mov w0, #1 ; mov w0, #2 ; ret
    assert_eq!(
        body(&arm64(&[0x5280_0020, 0x5280_0040, RET])),
        [("w0 = 0x2;".to_string(), vec![0x1000, 0x1004])]
    );
    // mov w0, #1 ; add w1, w0, #1 ; mov w0, #2 ; ret: the first `w0` is
    // read, the read becomes the constant, and the line of the add names
    // the instruction its value came from.
    assert_eq!(
        body(&arm64(&[0x5280_0020, 0x1100_0401, 0x5280_0040, RET])),
        [
            ("w1 = 0x2;".to_string(), vec![0x1000, 0x1004]),
            ("w0 = 0x2;".to_string(), vec![0x1008]),
        ]
    );
}
