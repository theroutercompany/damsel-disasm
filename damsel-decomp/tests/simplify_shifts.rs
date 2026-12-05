//! Variable shifts by a constant count: the value the pass folds is the
//! value the machine computes. Expected values come from the shift rules
//! of the instruction sets (a 32-bit arm64 shift takes its count mod 32,
//! a 64-bit one mod 64; x86 masks the count to 5 bits, or 6 for 64-bit
//! operands, and an 8 or 16-bit operand shifts out), written here with
//! plain integer shifts of the right type.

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

/// The constant the line that names the instruction at `address` assigns.
#[track_caller]
fn value_at(pseudocode: &Pseudocode, address: u64) -> u64 {
    let line = pseudocode
        .lines
        .iter()
        .find(|line| line.kind == "stmt" && line.source_addresses.contains(&address))
        .unwrap_or_else(|| panic!("no line for {address:#x}: {pseudocode:#?}"));
    let text = line.text.trim();
    let (_, value) = text.split_once("= 0x").unwrap_or_else(|| panic!("{text}"));
    u64::from_str_radix(value.trim_end_matches(';'), 16).unwrap()
}

const COUNTS: [u32; 7] = [0, 1, 31, 32, 33, 63, 64];

fn movz(width64: bool, register: u32, value: u32) -> u32 {
    (if width64 { 0xd280_0000 } else { 0x5280_0000 }) | (value << 5) | register
}

#[test]
fn the_reviewers_shifts_fold_to_what_the_machine_computes() {
    // mov w1,#33 ; mov w9,#5 ; lsl w8,w9,w1
    let pseudocode = arm64(&[0x5280_0421, 0x5280_00a9, 0x1ac1_2128]);
    assert_eq!(value_at(&pseudocode, 0x1008), 0xa);
    // mov w1,#32 ; mov w9,#0xff00 ; lsr w8,w9,w1
    let pseudocode = arm64(&[0x5280_0401, 0x529f_e009, 0x1ac1_2528]);
    assert_eq!(value_at(&pseudocode, 0x1008), 0xff00);
}

#[test]
fn arm64_shifts_by_every_count_follow_the_architecture() {
    // The value has bits at both ends of a 32-bit register.
    let value: u32 = 0x8003;
    for width64 in [false, true] {
        for count in COUNTS {
            // mov r1,#count ; mov r9,#value (x: movk puts bits at 63) ;
            // op r8,r9,r1
            let mut program = vec![movz(width64, 1, count), movz(width64, 9, value)];
            if width64 {
                // movk x9,#0x8001,lsl #48
                program.push(0xf2e0_0000 | (0x8001 << 5) | 9);
            }
            let (lsl, lsr, asr) = if width64 {
                (0x9ac1_2128, 0x9ac1_2528, 0x9ac1_2928)
            } else {
                (0x1ac1_2128, 0x1ac1_2528, 0x1ac1_2928)
            };
            let at = 0x1000 + 4 * program.len() as u64;
            let wide: u64 = 0x8001_0000_0000_8003;
            let expected = |operation: usize| -> u64 {
                if width64 {
                    let shift = count % 64;
                    match operation {
                        0 => wide << shift,
                        1 => wide >> shift,
                        _ => ((wide as i64) >> shift) as u64,
                    }
                } else {
                    let shift = count % 32;
                    u64::from(match operation {
                        0 => value << shift,
                        1 => value >> shift,
                        _ => ((value as i32) >> shift) as u32,
                    })
                }
            };
            for (operation, word) in [lsl, lsr, asr].into_iter().enumerate() {
                let mut words_ = program.clone();
                words_.push(word);
                let pseudocode = arm64(&words_);
                assert_eq!(
                    value_at(&pseudocode, at),
                    expected(operation),
                    "{} operation {operation} count {count}",
                    if width64 { "x" } else { "w" }
                );
            }
        }
    }
}

#[test]
fn x86_shifts_by_every_count_follow_the_architecture() {
    // mov ecx,count ; mov <acc>,value ; shl|shr <acc>,cl
    for count in COUNTS {
        let mov_ecx = |bytes: &mut Vec<u8>| {
            bytes.push(0xb9);
            bytes.extend(count.to_le_bytes());
        };
        // 64-bit: rax.
        let value: u64 = 0x8000_0000_0000_8003;
        for (operation, opcode) in [(0usize, 0xe0u8), (1, 0xe8)] {
            let mut bytes = Vec::new();
            mov_ecx(&mut bytes);
            bytes.extend([0x48, 0xb8]);
            bytes.extend(value.to_le_bytes());
            let at = 0x1000 + bytes.len() as u64;
            bytes.extend([0x48, 0xd3, opcode]);
            let shift = count & 63;
            let expected = if operation == 0 {
                value << shift
            } else {
                value >> shift
            };
            assert_eq!(
                value_at(&x86(&bytes), at),
                expected,
                "64-bit op {operation} count {count}"
            );
        }
        // 32-bit: eax.
        let value: u32 = 0x8000_8003;
        for (operation, opcode) in [(0usize, 0xe0u8), (1, 0xe8)] {
            let mut bytes = Vec::new();
            mov_ecx(&mut bytes);
            bytes.push(0xb8);
            bytes.extend(value.to_le_bytes());
            let at = 0x1000 + bytes.len() as u64;
            bytes.extend([0xd3, opcode]);
            let shift = count & 31;
            let expected = if operation == 0 {
                value << shift
            } else {
                value >> shift
            };
            assert_eq!(
                value_at(&x86(&bytes), at),
                u64::from(expected),
                "32-bit op {operation} count {count}"
            );
        }
        // 16-bit: ax, of an eax that holds 0x8003 (upper half clear).
        for (operation, opcode) in [(0usize, 0xe0u8), (1, 0xe8)] {
            let mut bytes = Vec::new();
            mov_ecx(&mut bytes);
            bytes.push(0xb8);
            bytes.extend(0x8003u32.to_le_bytes());
            let at = 0x1000 + bytes.len() as u64;
            bytes.extend([0x66, 0xd3, opcode]);
            let shift = count & 31;
            let expected = if operation == 0 {
                (0x8003u32 << shift) & 0xffff
            } else {
                0x8003u32 >> shift
            };
            assert_eq!(
                value_at(&x86(&bytes), at),
                u64::from(expected),
                "16-bit op {operation} count {count}"
            );
        }
        // 8-bit: al, of an eax that holds 0x83.
        for (operation, opcode) in [(0usize, 0xe0u8), (1, 0xe8)] {
            let mut bytes = Vec::new();
            mov_ecx(&mut bytes);
            bytes.push(0xb8);
            bytes.extend(0x83u32.to_le_bytes());
            let at = 0x1000 + bytes.len() as u64;
            bytes.extend([0xd2, opcode]);
            let shift = count & 31;
            let expected = if operation == 0 {
                (0x83u32 << shift) & 0xff
            } else {
                0x83u32 >> shift
            };
            assert_eq!(
                value_at(&x86(&bytes), at),
                u64::from(expected),
                "8-bit op {operation} count {count}"
            );
        }
    }
}
