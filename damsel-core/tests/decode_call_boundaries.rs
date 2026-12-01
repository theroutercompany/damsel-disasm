//! The decoders ask Capstone for a bounded number of instructions per
//! call. These tests pin the decoded output on long buffers: data the
//! decoder cannot decode at every phase of short runs, and runs longer
//! than a call followed by an instruction, data, or the end, so the size
//! of a call never shows in the result.

use damsel_core::{
    DecodedInstruction, DisassemblyLimit, DisassemblyOptions, decode_aarch64_with_limit,
    decode_x86_64_with_limit,
};

/// Longer than several Capstone calls of any plausible size.
const ENTRIES: usize = 9_000;

fn arm64(bytes: &[u8], start: u64, limit: DisassemblyLimit) -> Vec<DecodedInstruction> {
    decode_aarch64_with_limit(bytes, start, limit, DisassemblyOptions::default()).unwrap()
}

fn x86(bytes: &[u8], start: u64, limit: DisassemblyLimit) -> Vec<DecodedInstruction> {
    decode_x86_64_with_limit(bytes, start, limit, DisassemblyOptions::default()).unwrap()
}

const NOP: [u8; 4] = [0x1f, 0x20, 0x03, 0xd5];
const RET: [u8; 4] = [0xc0, 0x03, 0x5f, 0xd6];
/// `bl` to itself plus 8.
const BL: [u8; 4] = [0x02, 0x00, 0x00, 0x94];
/// Not an instruction.
const BAD_WORD: [u8; 4] = [0xff, 0xff, 0xff, 0xff];

/// A word every `period` entries is undecodable, starting at `phase`.
fn arm64_buffer(period: usize, phase: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(ENTRIES * 4);
    for index in 0..ENTRIES {
        let word = if index % period == phase % period {
            BAD_WORD
        } else {
            match index % 3 {
                0 => NOP,
                1 => BL,
                _ => RET,
            }
        };
        bytes.extend_from_slice(&word);
    }
    bytes
}

/// arm64 words decode independently of their neighbours, so a buffer
/// decodes to what its words decode to one at a time.
#[test]
fn arm64_buffer_decodes_as_its_words_do() {
    let start = 0x1_0000_0000u64;
    for (period, phase) in [
        (4, 0),
        (4, 1),
        (4, 2),
        (4, 3),
        (1024, 1023),
        (1024, 0),
        (7, 3),
        (1025, 1024),
        (1025, 0),
        (2049, 2048),
        (3000, 2999),
    ] {
        let bytes = arm64_buffer(period, phase);
        let whole = arm64(&bytes, start, DisassemblyLimit::Unlimited);
        assert_eq!(whole.len(), ENTRIES, "period {period} phase {phase}");
        for (index, instruction) in whole.iter().enumerate() {
            let address = start + 4 * index as u64;
            assert_eq!(instruction.address, address);
            let alone = arm64(
                &bytes[4 * index..4 * index + 4],
                address,
                DisassemblyLimit::Unlimited,
            );
            assert_eq!(alone.len(), 1);
            // Annotations may name the start of the decoded buffer.
            let mut alone = alone[0].clone();
            alone.annotations = instruction.annotations.clone();
            assert_eq!(*instruction, alone, "at {address:#x}");
        }
        let bad = whole.iter().filter(|i| i.mnemonic == ".inst").count();
        assert_eq!(
            bad,
            (0..ENTRIES)
                .filter(|i| i % period == phase % period)
                .count()
        );
    }
}

#[test]
fn arm64_limits_cut_the_same_prefix() {
    let bytes = arm64_buffer(4, 3);
    let whole = arm64(&bytes, 0x4000, DisassemblyLimit::Unlimited);
    for count in [
        0,
        1,
        3,
        4,
        1023,
        1024,
        1025,
        2048,
        4097,
        ENTRIES,
        ENTRIES + 5,
    ] {
        let cut = arm64(&bytes, 0x4000, DisassemblyLimit::Instructions(count));
        assert_eq!(cut, whole[..count.min(ENTRIES)], "limit {count}");
    }
    // One to three bytes after the last word are not an entry.
    for extra in 1..4 {
        let mut longer = bytes.clone();
        longer.extend_from_slice(&NOP[..extra]);
        assert_eq!(arm64(&longer, 0x4000, DisassemblyLimit::Unlimited), whole);
    }
    // An all-data buffer.
    let data = BAD_WORD.repeat(3000);
    let decoded = arm64(&data, 0, DisassemblyLimit::Unlimited);
    assert_eq!(decoded.len(), 3000);
    assert!(decoded.iter().all(|i| i.mnemonic == ".inst"));
}

/// Runs of decodable words longer than one call, so calls end at their
/// count and the next word is an instruction, data, or the end.
#[test]
fn arm64_runs_longer_than_a_call() {
    let nops = |count: usize| NOP.repeat(count);
    for count in [1023usize, 1024, 1025, 2047, 2048, 2049, 3072, 3073] {
        let bytes = nops(count);
        let decoded = arm64(&bytes, 0x8000, DisassemblyLimit::Unlimited);
        assert_eq!(decoded.len(), count, "{count} nops");
        assert!(decoded.iter().all(|i| i.mnemonic == "nop"), "{count} nops");
        assert!(
            decoded
                .iter()
                .enumerate()
                .all(|(index, i)| i.address == 0x8000 + 4 * index as u64)
        );

        // Data right after the run, then one more instruction.
        let mut with_data = nops(count);
        with_data.extend_from_slice(&BAD_WORD);
        with_data.extend_from_slice(&RET);
        let decoded = arm64(&with_data, 0x8000, DisassemblyLimit::Unlimited);
        let mnemonics: Vec<_> = decoded.iter().map(|i| i.mnemonic.as_str()).collect();
        assert_eq!(decoded.len(), count + 2, "{count} nops, data, ret");
        assert!(mnemonics[..count].iter().all(|m| *m == "nop"));
        assert_eq!(mnemonics[count..], [".inst", "ret"], "{count} nops");

        // Limits on both sides of every call end.
        for limit in [count - 1, count, count + 1, count + 2, count + 3] {
            let cut = arm64(&with_data, 0x8000, DisassemblyLimit::Instructions(limit));
            assert_eq!(
                cut,
                decoded[..limit.min(count + 2)],
                "{count} nops limit {limit}"
            );
        }
    }
}

/// Entries of the x86 pattern: (bytes, mnemonic).
const X86_PATTERN: [(&[u8], &str); 5] = [
    (&[0x90], "nop"),
    (&[0x06], ".byte"),
    (&[0x48, 0x89, 0xe5], "mov"),
    (&[0x27], ".byte"),
    (&[0xc3], "ret"),
];

/// `shift` leading nops, then the pattern repeated.
fn x86_buffer(shift: usize) -> (Vec<u8>, Vec<(u64, u8, &'static str)>) {
    let mut bytes = Vec::new();
    let mut expected = Vec::new();
    for index in 0..ENTRIES {
        let (entry, mnemonic) = if index < shift {
            X86_PATTERN[0]
        } else {
            X86_PATTERN[(index - shift) % X86_PATTERN.len()]
        };
        expected.push((0x2000 + bytes.len() as u64, entry.len() as u8, mnemonic));
        bytes.extend_from_slice(entry);
    }
    (bytes, expected)
}

fn summary(decoded: &[DecodedInstruction]) -> Vec<(u64, u8, &str)> {
    decoded
        .iter()
        .map(|i| (i.address, i.size, i.mnemonic.as_str()))
        .collect()
}

#[test]
fn x86_long_buffer_with_data_at_every_phase() {
    for shift in 0..X86_PATTERN.len() {
        let (bytes, expected) = x86_buffer(shift);
        let whole = x86(&bytes, 0x2000, DisassemblyLimit::Unlimited);
        assert_eq!(summary(&whole), expected, "shift {shift}");
        for count in [0, 1, 1023, 1024, 1025, 2048, 4097, ENTRIES + 5] {
            let cut = x86(&bytes, 0x2000, DisassemblyLimit::Instructions(count));
            assert_eq!(
                cut,
                whole[..count.min(ENTRIES)],
                "shift {shift} limit {count}"
            );
        }
        // The byte budget stops at the first entry that starts at or
        // after it.
        for budget in [0usize, 1, 2, 1433, 1434, 1435, bytes.len(), bytes.len() + 9] {
            let cut = x86(&bytes, 0x2000, DisassemblyLimit::Bytes(budget));
            let entries = expected
                .iter()
                .take_while(|(address, _, _)| address - 0x2000 < budget as u64)
                .count();
            assert_eq!(cut, whole[..entries], "shift {shift} budget {budget}");
        }
    }
}

/// Runs of instructions longer than one call, followed by an
/// instruction, data, or the end.
#[test]
fn x86_runs_longer_than_a_call() {
    for count in [1023usize, 1024, 1025, 2048, 2049, 3073] {
        let mut bytes = vec![0x90u8; count];
        let decoded = x86(&bytes, 0x2000, DisassemblyLimit::Unlimited);
        assert_eq!(decoded.len(), count);
        assert!(decoded.iter().all(|i| i.mnemonic == "nop" && i.size == 1));
        bytes.extend_from_slice(&[0x06, 0x48, 0x89, 0xe5, 0xc3]);
        let decoded = x86(&bytes, 0x2000, DisassemblyLimit::Unlimited);
        let tail: Vec<_> = decoded[count..]
            .iter()
            .map(|i| (i.address - 0x2000 - count as u64, i.mnemonic.as_str()))
            .collect();
        assert_eq!(tail, [(0, ".byte"), (1, "mov"), (4, "ret")], "{count} nops");
        assert!(decoded[..count].iter().all(|i| i.mnemonic == "nop"));
        for limit in [count - 1, count, count + 1, count + 2] {
            let cut = x86(&bytes, 0x2000, DisassemblyLimit::Instructions(limit));
            assert_eq!(cut, decoded[..limit], "{count} nops limit {limit}");
        }
    }
}

/// An instruction cut off by the end of the buffer is data, wherever a
/// call ends: a `mov` missing its last byte after `lead` nops.
#[test]
fn x86_cut_off_instruction_at_the_end() {
    for lead in [0usize, 1, 1022, 1023, 1024, 1025, 2047, 2048, 2049] {
        let mut bytes = vec![0x90u8; lead];
        bytes.extend_from_slice(&[0x48, 0x89]);
        let decoded = x86(&bytes, 0, DisassemblyLimit::Unlimited);
        assert_eq!(decoded.len(), lead + 2, "lead {lead}");
        assert!(decoded[..lead].iter().all(|i| i.mnemonic == "nop"));
        assert!(decoded[lead..].iter().all(|i| i.mnemonic == ".byte"));
    }
}
