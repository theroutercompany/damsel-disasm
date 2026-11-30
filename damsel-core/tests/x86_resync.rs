//! The x86_64 decoder resynchronises after a byte it cannot decode: the byte
//! becomes a one-byte `.byte` data entry and decoding continues at the next
//! byte, as the arm64 decoder does with an `.inst` entry for a word.
//!
//! 0x06 (`push es`) and 0x27 (`daa`) are invalid in 64-bit mode.

use damsel_core::{
    DecodedInstruction, DisassemblyLimit, DisassemblyOptions, Operand, Reference, decode_x86_64,
    decode_x86_64_with_limit,
};

fn summary(decoded: &[DecodedInstruction]) -> Vec<(u64, u8, &str)> {
    decoded
        .iter()
        .map(|i| (i.address, i.size, i.mnemonic.as_str()))
        .collect()
}

#[test]
fn x86_decode_resyncs_after_bad_byte() {
    // nop; (0x06); mov rbp, rsp; ret
    let decoded = decode_x86_64(&[0x90, 0x06, 0x48, 0x89, 0xe5, 0xc3], 0x1000, None).unwrap();
    assert_eq!(
        summary(&decoded),
        vec![
            (0x1000, 1, "nop"),
            (0x1001, 1, ".byte"),
            (0x1002, 3, "mov"),
            (0x1005, 1, "ret"),
        ]
    );
    assert_eq!(decoded[1].operands, vec![Operand::ImmediateUnsigned(0x06)]);
    assert_eq!(decoded[1].references, Vec::<Reference>::new());

    // A bad byte first, two in a row, and an instruction cut off by the end
    // of the buffer (a lone REX prefix).
    let decoded = decode_x86_64(&[0x27, 0x06, 0x90, 0x48], 0x2000, None).unwrap();
    assert_eq!(
        summary(&decoded),
        vec![
            (0x2000, 1, ".byte"),
            (0x2001, 1, ".byte"),
            (0x2002, 1, "nop"),
            (0x2003, 1, ".byte"),
        ]
    );
}

#[test]
fn x86_data_bytes_count_against_limits() {
    let bytes = [0x90, 0x06, 0x90, 0x90];
    let decode = |limit| {
        decode_x86_64_with_limit(&bytes, 0, limit, DisassemblyOptions::default()).unwrap()
    };
    assert_eq!(
        summary(&decode(DisassemblyLimit::Instructions(2))),
        vec![(0, 1, "nop"), (1, 1, ".byte")]
    );
    assert_eq!(
        summary(&decode(DisassemblyLimit::Bytes(2))),
        vec![(0, 1, "nop"), (1, 1, ".byte")]
    );
    assert_eq!(decode(DisassemblyLimit::Bytes(4)).len(), 4);
}
