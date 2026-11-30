//! arm64 lift after instructions it does not model (DECOMP-D24, DECOMP-D27),
//! on real decoder output. Each test writes instruction words over
//! `_exported_sum` in an in-memory copy of a linked fixture, loads the copy
//! with the real loader, decodes it with the real decoder, then lifts and
//! renders it as `damsel-cli decompile` does.
//!
//! Every word was assembled with `xcrun clang -c -arch arm64` and checked
//! with `otool -tv`; the assembly is in the comment next to it.

mod support;

use damsel_core::{
    DecodedInstruction, DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2,
    DisassemblyTarget,
};
use damsel_decomp::{lift_arm64, render_pseudocode};
use damsel_macho::{disassemble_v2, load, load_bytes};

const CMP_X0_X1: u32 = 0xeb01001f; // cmp  x0, x1
const B_GT_PLUS_8: u32 = 0x5400004c; // b.gt .+8 (skips the next instruction)
const MOV_X0_1: u32 = 0xd2800020; // mov  x0, #0x1
const RET: u32 = 0xd65f03c0; // ret
const FCMP_D0_D1: u32 = 0x1e612000; // fcmp d0, d1
const FCCMP_D0_D1: u32 = 0x1e610400; // fccmp d0, d1, #0x0, eq
const ADCS_X2_X3_X4: u32 = 0xba040062; // adcs x2, x3, x4
const CCMP_X0_X1: u32 = 0xfa410000; // ccmp x0, x1, #0x0, eq
const MSR_NZCV_X2: u32 = 0xd51b4202; // msr  NZCV, x2
const FMOV_D0_D1: u32 = 0x1e604020; // fmov d0, d1
const CSET_W0_GT: u32 = 0x1a9fd7e0; // cset w0, gt
const CSEL_X9_GT: u32 = 0x9a8bc149; // csel x9, x10, x11, gt

/// Writes `words` over `_exported_sum` of `arm64-symbolized` (37 free
/// instruction slots before the stubs) and decodes exactly those words.
fn decode_patched(words: &[u32], value_flow: bool) -> Vec<DecodedInstruction> {
    let path = support::fixture("arm64-symbolized");
    let image = load(&path).expect("load fixture");
    let start_address = image
        .symbol_by_name("_exported_sum")
        .expect("_exported_sum exists")
        .address;
    let section = image
        .sections()
        .iter()
        .find(|section| {
            start_address >= section.address && start_address < section.address + section.size
        })
        .expect("section holds _exported_sum");
    let file_offset =
        section.file_offset.expect("file-backed section") + (start_address - section.address);
    let start = usize::try_from(file_offset).expect("offset fits usize");

    let code: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let mut bytes = std::fs::read(&path).expect("read fixture");
    bytes[start..start + code.len()].copy_from_slice(&code);
    let patched = load_bytes(None, bytes).expect("load patched fixture");

    let request = DisassemblyRequestV2 {
        target: DisassemblyTarget::Address(start_address),
        range: None,
        limit: DisassemblyLimit::Instructions(words.len()),
        options: DisassemblyOptions {
            include_annotations: true,
            include_value_flow: value_flow,
        },
    };
    let instructions = disassemble_v2(&patched, &request)
        .expect("disassemble patched code")
        .instructions;
    assert_eq!(instructions.len(), words.len(), "{instructions:#?}");
    instructions
}

/// Decodes, lifts and renders `words`. Returns the decoded mnemonics and
/// the pseudocode lines.
fn pseudocode(words: &[u32]) -> (Vec<String>, Vec<String>) {
    let instructions = decode_patched(words, false);
    let mnemonics = instructions
        .iter()
        .map(|instruction| instruction.mnemonic.clone())
        .collect();
    let lines = render_pseudocode(&lift_arm64(&instructions), None)
        .lines
        .into_iter()
        .map(|line| line.text)
        .collect();
    (mnemonics, lines)
}

fn branch_line(lines: &[String]) -> &str {
    lines
        .iter()
        .find(|line| line.starts_with("if ("))
        .unwrap_or_else(|| panic!("no conditional branch line: {lines:#?}"))
}

/// The last line before the first line that starts with `consumer` that
/// assigns `register`.
fn last_assignment_before<'a>(lines: &'a [String], register: &str, consumer: &str) -> &'a str {
    let consumer_index = lines
        .iter()
        .position(|line| line.starts_with(consumer))
        .unwrap_or_else(|| panic!("no `{consumer}` line: {lines:#?}"));
    let assignment = format!("{register} = ");
    lines[..consumer_index]
        .iter()
        .rev()
        .find(|line| line.starts_with(&assignment))
        .unwrap_or_else(|| panic!("no `{register}` assignment before `{consumer}`: {lines:#?}"))
}

/// `cmp x0, x1 ; <writer> ; b.gt` must not render `x0 > x1`: the writer
/// replaced the flags of the `cmp`.
fn assert_branch_condition_unknown_after(writer: u32, mnemonic: &str) {
    let (mnemonics, lines) = pseudocode(&[CMP_X0_X1, writer, B_GT_PLUS_8, MOV_X0_1, RET]);
    assert_eq!(mnemonics[1], mnemonic, "{mnemonics:?}");
    assert!(
        branch_line(&lines).starts_with("if (flags:b.gt)"),
        "`{mnemonic}` writes NZCV, so `b.gt` must not test the earlier `cmp`: {lines:#?}"
    );
    assert_eq!(
        last_assignment_before(&lines, "flags", "if ("),
        format!("flags = unknown({mnemonic});"),
        "{lines:#?}"
    );
}

#[test]
fn compare_then_branch_renders_the_compare() {
    let (_, lines) = pseudocode(&[CMP_X0_X1, B_GT_PLUS_8, MOV_X0_1, RET]);
    assert!(
        branch_line(&lines).starts_with("if (x0 > x1)"),
        "{lines:#?}"
    );
}

#[test]
fn compare_survives_instruction_that_does_not_write_nzcv() {
    let (mnemonics, lines) = pseudocode(&[CMP_X0_X1, FMOV_D0_D1, B_GT_PLUS_8, MOV_X0_1, RET]);
    assert_eq!(mnemonics[1], "fmov");
    assert!(
        branch_line(&lines).starts_with("if (x0 > x1)"),
        "fmov leaves NZCV alone: {lines:#?}"
    );
}

#[test]
fn fcmp_makes_branch_condition_unknown() {
    assert_branch_condition_unknown_after(FCMP_D0_D1, "fcmp");
}

#[test]
fn fccmp_makes_branch_condition_unknown() {
    assert_branch_condition_unknown_after(FCCMP_D0_D1, "fccmp");
}

#[test]
fn adcs_makes_branch_condition_unknown() {
    assert_branch_condition_unknown_after(ADCS_X2_X3_X4, "adcs");
}

#[test]
fn ccmp_makes_branch_condition_unknown() {
    assert_branch_condition_unknown_after(CCMP_X0_X1, "ccmp");
}

#[test]
fn msr_nzcv_makes_branch_condition_unknown() {
    assert_branch_condition_unknown_after(MSR_NZCV_X2, "msr");
}

/// `cset` and `csel` render their condition as `cond` on `main` too, so the
/// stale compare shows only as the last `flags` assignment they follow.
#[test]
fn cset_and_csel_follow_unknown_flags_after_writer() {
    for (writer, mnemonic) in [
        (FCMP_D0_D1, "fcmp"),
        (FCCMP_D0_D1, "fccmp"),
        (ADCS_X2_X3_X4, "adcs"),
    ] {
        let (mnemonics, lines) = pseudocode(&[CMP_X0_X1, writer, CSET_W0_GT, CSEL_X9_GT, RET]);
        assert_eq!(mnemonics[1], mnemonic, "{mnemonics:?}");
        let expected = format!("flags = unknown({mnemonic});");
        assert_eq!(
            last_assignment_before(&lines, "flags", "w0 = "),
            expected,
            "cset after `{mnemonic}`: {lines:#?}"
        );
        assert_eq!(
            last_assignment_before(&lines, "flags", "x9 = "),
            expected,
            "csel after `{mnemonic}`: {lines:#?}"
        );
    }
}

/// A sample of the NZCV writers that the disassembler's value flow treats as
/// unknown-flag writers (`UNMODELLED_NZCV_WRITERS` and the modelled list in
/// damsel-macho/src/disasm.rs, verified against LLVM `Defs = [NZCV]`;
/// the table is `unmodelled_nzcv_writers_clear_known_flags` in
/// damsel-macho/tests/disasm_regressions.rs). Both lists are private, so this
/// compares behaviour on a sample: for each word the value flow recovers no
/// flag value and the lift renders no stale compare. One shared predicate in
/// damsel-core replaces both lists later (CORE-I01).
#[test]
fn lift_and_disassembler_agree_on_nzcv_writer_sample() {
    const MOV_X0_XZR: u32 = 0xaa1f03e0; // mov  x0, xzr
    const CMP_X0_0: u32 = 0xf100001f; // cmp  x0, #0x0
    const CSET_W0_EQ: u32 = 0x1a9f17e0; // cset w0, eq
    let writers: &[(u32, &str)] = &[
        (FCMP_D0_D1, "fcmp"),
        (FCCMP_D0_D1, "fccmp"),
        (ADCS_X2_X3_X4, "adcs"),
        (CCMP_X0_X1, "ccmp"),
        (MSR_NZCV_X2, "msr"),
        (0x1e212010, "fcmpe"),   // fcmpe s0, s1
        (0x1e210414, "fccmpe"),  // fccmpe s0, s1, #4, eq
        (0x1ee02008, "fcmp"),    // fcmp h0, #0.0
        (0x1e7e0001, "fjcvtzs"), // fjcvtzs w1, d0
        (0xba018422, "rmif"),    // rmif x1, #3, #2
        (0x3a00082d, "setf8"),   // setf8 w1
        (0x3a00482d, "setf16"),  // setf16 w1
        (0xd500401f, "cfinv"),   // cfinv
        (0xd500405f, "axflag"),  // axflag
        (0xd500403f, "xaflag"),  // xaflag
        (0xbac30041, "subps"),   // subps x1, x2, x3
        (0xd4001001, "svc"),     // svc #0x80
        (0xd503415f, "msr"),     // msr dit, #1
        (0x2550c020, "ptest"),   // ptest p0, p1.b
        (0x2599e3e0, "ptrues"),  // ptrues p0.s
        (0x25504440, "brkas"),   // brkas p0.b, p1/z, p2.b
        (0x2558c020, "pfirst"),  // pfirst p0.b, p1, p0.b
        (0x25414640, "nots"),    // nots p0.b, p1/z, p2.b
        (0x25e12000, "ctermeq"), // ctermeq x0, x1
        (0x2558f020, "rdffrs"),  // rdffrs p0.b, p1/z
        (0x45218400, "match"),   // match p0.b, p1/z, z0.b, z1.b
        (0x2481a400, "cmpeq"),   // cmpeq p0.s, p1/z, z0.s, z1.s
        (0x25a13000, "whilewr"), // whilewr p0.s, x0, x1
        (0x25a11c00, "whilelo"), // whilelo p0.s, x0, x1
    ];
    let mut disagreements = Vec::new();
    for (writer, mnemonic) in writers {
        let flow = decode_patched(&[MOV_X0_XZR, CMP_X0_0, *writer, CSET_W0_EQ], true);
        let flow_value = flow[3]
            .recovered_values
            .iter()
            .find(|value| value.register == "w0")
            .map(|value| value.value);
        let (mnemonics, lines) = pseudocode(&[CMP_X0_X1, *writer, B_GT_PLUS_8, MOV_X0_1, RET]);
        let condition = branch_line(&lines).to_string();
        if flow[2].mnemonic != *mnemonic
            || mnemonics[1] != *mnemonic
            || flow_value.is_some()
            || !condition.starts_with("if (flags:b.gt)")
        {
            disagreements.push((mnemonic, flow_value, condition));
        }
    }
    assert!(
        disagreements.is_empty(),
        "(writer, disassembler cset value, lift branch line): {disagreements:#?}"
    );
}

const MOV_X9_7: u32 = 0xd28000e9; // mov  x9, #0x7
const ADD_X10_X9_1: u32 = 0x9100052a; // add  x10, x9, #0x1

/// `mov x9, #7 ; <unlifted op> ; <consumer>`: the last assignment to
/// `register` before the consumer must be `register = unknown(<op>);`.
fn assert_unlifted_op_kills(words: &[u32], mnemonic: &str, register: &str, consumer: &str) {
    let (mnemonics, lines) = pseudocode(words);
    assert_eq!(mnemonics[1], mnemonic, "{mnemonics:?}");
    assert!(
        lines.contains(&format!("/* unknown: {mnemonic} */")),
        "{lines:#?}"
    );
    assert_eq!(
        last_assignment_before(&lines, register, consumer),
        format!("{register} = unknown({mnemonic});"),
        "`{mnemonic}` overwrote {register}, so `{consumer}` must not read the old value: {lines:#?}"
    );
}

#[test]
fn unknown_op_kills_its_destination() {
    // mrs x9, TPIDRRO_EL0
    assert_unlifted_op_kills(
        &[MOV_X9_7, 0xd53bd069, ADD_X10_X9_1, RET],
        "mrs",
        "x9",
        "x10 = ",
    );
    // rbit x9, x1
    assert_unlifted_op_kills(
        &[MOV_X9_7, 0xdac00029, ADD_X10_X9_1, RET],
        "rbit",
        "x9",
        "x10 = ",
    );
}

/// A lifted arm that falls back to `Unknown` kills its destination too:
/// `ldr` with a literal operand has no memory operand to load from.
#[test]
fn lifted_arm_fallback_kills_its_destination() {
    // ldr x9, .+0x10 (literal)
    assert_unlifted_op_kills(
        &[MOV_X9_7, 0x58000089, ADD_X10_X9_1, RET],
        "ldr",
        "x9",
        "x10 = ",
    );
}

#[test]
fn unknown_atomic_kills_its_second_operand() {
    // mov x12, #0x7 ; ldadd x1, x12, [x3] ; add x10, x12, #0x1
    assert_unlifted_op_kills(
        &[0xd28000ec, 0xf821006c, 0x9100058a, RET],
        "ldadd",
        "x12",
        "x10 = ",
    );
}

#[test]
fn unknown_op_kills_its_writeback_base() {
    // ld1.16b { v0 }, [x9], #16
    assert_unlifted_op_kills(
        &[MOV_X9_7, 0x4cdf7120, ADD_X10_X9_1, RET],
        "ld1",
        "x9",
        "x10 = ",
    );
}

#[test]
fn msr_to_system_register_leaves_its_source_known() {
    // mov x11, #0x4 ; msr TPIDR_EL0, x11 ; add x12, x11, #0x1
    let (mnemonics, lines) = pseudocode(&[0xd280008b, 0xd51bd04b, 0x9100056c, RET]);
    assert_eq!(mnemonics[1], "msr", "{mnemonics:?}");
    assert_eq!(
        last_assignment_before(&lines, "x11", "x12 = "),
        "x11 = 0x4;",
        "{lines:#?}"
    );
    assert!(
        !lines
            .iter()
            .any(|line| line.to_ascii_lowercase().starts_with("tpidr_el0 =")),
        "the system register is not a pseudocode variable: {lines:#?}"
    );
}

#[test]
fn unknown_op_without_register_destination_keeps_values() {
    // dmb ish
    let (mnemonics, lines) = pseudocode(&[MOV_X9_7, 0xd5033bbf, ADD_X10_X9_1, RET]);
    assert_eq!(mnemonics[1], "dmb", "{mnemonics:?}");
    assert_eq!(
        last_assignment_before(&lines, "x9", "x10 = "),
        "x9 = 0x7;",
        "{lines:#?}"
    );
}
