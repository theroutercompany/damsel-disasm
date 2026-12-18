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
    // The call shows the constant it is given; x0 after it is its result.
    assert_eq!(lines[1], "sub_100c(0x7 /* inferred: 1 args */);");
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

/// The reviewer's smallest case: a branch enters the block at its store.
/// The store writes 7 on the path from `0x1008` and 5 on the path from
/// the fall-through, so it reads `w0`.
#[test]
fn an_arm64_branch_into_a_block_stops_the_fold() {
    // cmp w0,#2 ; b.lt 0x1010 ; mov w0,#7 ; b 0x1014 ;
    // mov w0,#5 ; str w0,[sp,#12] ; mov w0,#0 ; ret
    let pseudocode = arm64(&[
        0x7100_081f,
        0x5400_006b,
        0x5280_00e0,
        0x1400_0002,
        0x5280_00a0,
        0xb900_0fe0,
        0x5280_0000,
        RET,
    ]);
    let lines = body(&pseudocode);
    assert!(
        lines.contains(&("w0 = 0x5;".to_string(), vec![0x1010])),
        "{lines:?}"
    );
    assert!(
        lines.contains(&("*(uint32_t *)(sp + 0xc) = w0;".to_string(), vec![0x1014])),
        "{lines:?}"
    );
    assert!(
        lines.contains(&("w0 = 0x7;".to_string(), vec![0x1008])),
        "{lines:?}"
    );
}

#[test]
fn an_x86_branch_into_a_block_stops_the_fold() {
    // cmp edi,2 ; jl +7 ; mov eax,7 ; jmp +5 ; mov eax,5 ;
    // mov [rsp+0xc],eax ; mov eax,0 ; ret
    let pseudocode = x86(&[
        0x83, 0xff, 0x02, 0x7c, 0x07, 0xb8, 0x07, 0, 0, 0, 0xeb, 0x05, 0xb8, 0x05, 0, 0, 0, 0x89,
        0x44, 0x24, 0x0c, 0xb8, 0, 0, 0, 0, 0xc3,
    ]);
    let lines = body(&pseudocode);
    let store = lines
        .iter()
        .find(|(text, _)| text.contains("= eax;") && text.contains("0xc"))
        .unwrap_or_else(|| panic!("{lines:?}"));
    assert_eq!(store.1, vec![0x1011], "{lines:?}");
    assert!(
        lines.contains(&("eax = 0x5;".to_string(), vec![0x100c])),
        "{lines:?}"
    );
}

#[test]
fn a_function_with_an_indirect_branch_folds_nothing_across_instructions() {
    // mov w0,#5 ; add w1,w0,#1 ; br x2
    let pseudocode = arm64(&[0x5280_00a0, 0x1100_0401, 0xd61f_0040]);
    assert_eq!(texts(&pseudocode), ["w0 = 0x5;", "w1 = (w0 + 0x1);"]);
    // x86: mov eax,5 ; add ebx,eax ; jmp rcx
    let pseudocode = x86(&[0xb8, 5, 0, 0, 0, 0x01, 0xc3, 0xff, 0xe1]);
    assert_eq!(texts(&pseudocode), ["eax = 0x5;", "ebx = (ebx + eax);"]);
}

#[test]
fn a_function_without_a_branch_into_it_still_folds() {
    // The same shape with a direct branch to the instruction after: not
    // an entry in the middle of anything that matters.
    let pseudocode = arm64(&[0x5280_00a0, 0x1100_0401, RET]);
    assert_eq!(texts(&pseudocode), ["w0 = 0x5;", "w1 = 0x6;"]);
}

#[test]
fn a_type_bound_register_stays_in_an_address() {
    use damsel_decomp::{StructFieldHint, TypeHints, lift_arm64, render_pseudocode_with_types};
    // adrp x19,#0 ; ldr w8,[x19,#0x10] ; ret
    let instructions =
        damsel_core::decode_aarch64(&words(&[0x9000_0013, 0xb940_1268, RET]), 0x1000, None)
            .unwrap();
    let function = lift_arm64(&instructions);
    let mut hints = TypeHints::new();
    hints.bind(
        "x19",
        vec![StructFieldHint {
            offset: 0x10,
            field_name: "count".to_string(),
        }],
    );
    let typed = render_pseudocode_with_types(&function, Some("f"), &hints);
    let lines = body(&typed);
    assert!(
        lines.iter().any(|(text, _)| text.contains("count")),
        "{lines:?}"
    );
}

#[test]
fn a_32_bit_lea_address_is_computed_in_32_bits() {
    // mov ecx,0xfffffff0 ; lea rax,[ecx+0x20] (address-size prefix)
    let pseudocode = x86(&[
        0xb9, 0xf0, 0xff, 0xff, 0xff, 0x67, 0x48, 0x8d, 0x41, 0x20, 0xc3,
    ]);
    let lines = texts(&pseudocode);
    assert!(
        !lines.iter().any(|line| line.contains("0x100000010")),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"rax = 0x10;".to_string())
            || lines.iter().any(|line| line.contains("unknown")),
        "{lines:?}"
    );
}

#[test]
fn a_signed_operator_keeps_its_operands_unless_the_whole_folds() {
    // mov w1,#-1 (movn w1,#0) ; sdiv w0,w2,w1 ; ret
    let lines = texts(&arm64(&[0x1280_0001, 0x1ac1_0c40, RET]));
    assert_eq!(lines[1], "w0 = (w2 / w1);", "{lines:?}");
    // mov w1,#33 ; asr w0,w2,w1 ; ret
    let lines = texts(&arm64(&[0x5280_0421, 0x1ac1_2840, RET]));
    assert_eq!(lines[1], "w0 = (w2 >> w1);", "{lines:?}");
}
