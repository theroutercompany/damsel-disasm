//! Decoder robustness guard: a fixed pseudo-random sweep over the arm64
//! decoder (random 32-bit words) and the x86_64 decoder (random byte
//! windows).
//!
//! capstone 0.14 once aborted the process (a non-unwinding panic) on some
//! arm64 words, so the sweep runs in a child process (this test binary,
//! re-invoked with `CHILD_MODE` set) under a timeout: an abort, a panic or
//! a hang fails the parent's assertion instead of the test runner. The seed
//! is fixed, so a failure reproduces.

use std::io::Read as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use damsel_core::{DisassemblyLimit, DisassemblyOptions, decode_aarch64_v2, decode_x86_64};

const CHILD_MODE: &str = "DAMSEL_RANDOM_WORDS_CHILD";
const CHILD_TIMEOUT: Duration = Duration::from_secs(120);
const SEED: u64 = 0x9e37_79b9_7f4a_7c15;
const ARM64_WORDS: usize = 1_000_000;
const X86_WINDOWS: usize = 100_000;
const X86_WINDOW_MAX: usize = 48;
const BASE: u64 = 0x1_0000_0000;

/// xorshift64 (Marsaglia): deterministic, no dependency.
struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn sweep() -> String {
    let mut rng = XorShift(SEED);

    // arm64: one buffer of random words. Every word yields one entry (an
    // instruction or an `.inst` entry for a word that does not decode).
    let bytes: Vec<u8> = (0..ARM64_WORDS)
        .flat_map(|_| (rng.next() as u32).to_le_bytes())
        .collect();
    let instructions = decode_aarch64_v2(
        &bytes,
        BASE,
        DisassemblyLimit::Unlimited,
        DisassemblyOptions::default(),
    )
    .expect("arm64 decode of random words");
    assert_eq!(instructions.len(), ARM64_WORDS, "one entry per word");
    for (index, instruction) in instructions.iter().enumerate() {
        assert_eq!(instruction.size, 4, "{instruction:?}");
        assert_eq!(instruction.address, BASE + 4 * index as u64, "{instruction:?}");
    }

    // x86_64: random windows. Instructions are 1 to 15 bytes, follow each
    // other without gaps from the window start, and end inside the window.
    let mut x86_instructions = 0usize;
    for _ in 0..X86_WINDOWS {
        let length = 1 + (rng.next() as usize % X86_WINDOW_MAX);
        let window: Vec<u8> = (0..length).map(|_| rng.next() as u8).collect();
        let decoded = decode_x86_64(&window, BASE, None)
            .unwrap_or_else(|error| panic!("x86_64 decode of {window:02x?}: {error}"));
        let mut next = BASE;
        for instruction in &decoded {
            assert!(
                (1..=15).contains(&instruction.size),
                "{window:02x?}: {instruction:?}"
            );
            assert_eq!(instruction.address, next, "{window:02x?}: {instruction:?}");
            next += u64::from(instruction.size);
        }
        assert!(next <= BASE + length as u64, "{window:02x?}: {decoded:?}");
        x86_instructions += decoded.len();
    }

    format!(
        "SWEEP arm64_words={ARM64_WORDS} x86_windows={X86_WINDOWS} x86_instructions={x86_instructions}"
    )
}

/// Child side: run the sweep and print its summary. A no-op in a normal
/// test run.
#[test]
fn child_entry() {
    if std::env::var_os(CHILD_MODE).is_none() {
        return;
    }
    println!("{}", sweep());
}

#[test]
fn random_words_and_byte_windows_decode_without_abort() {
    let mut child = Command::new(std::env::current_exe().expect("test binary path"))
        .args(["--exact", "child_entry", "--nocapture", "--test-threads=1"])
        .env(CHILD_MODE, "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn sweep child");
    // Drain both pipes on their own threads so a full pipe cannot stall the
    // child and look like a hang.
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            pipe.expect("child pipe").read_to_string(&mut text).ok();
            text
        })
    };
    let stdout = drain(child.stdout.take().map(|pipe| Box::new(pipe) as _));
    let stderr = drain(child.stderr.take().map(|pipe| Box::new(pipe) as _));
    let deadline = Instant::now() + CHILD_TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll child") {
            break status;
        }
        if Instant::now() > deadline {
            child.kill().ok();
            child.wait().ok();
            panic!("decoder sweep did not finish within {CHILD_TIMEOUT:?} (hang)");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let stdout = stdout.join().expect("stdout reader");
    let stderr = stderr.join().expect("stderr reader");
    assert!(
        status.success(),
        "decoder sweep child failed: {status:?}\n{stderr}"
    );
    assert!(
        stdout.contains(&format!(
            "SWEEP arm64_words={ARM64_WORDS} x86_windows={X86_WINDOWS}"
        )),
        "the child ran the sweep: {stdout}"
    );
}
