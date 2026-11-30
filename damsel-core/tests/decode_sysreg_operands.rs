//! System-class arm64 instructions (MRS/MSR, PSTATE writes, SYS/SYSL and
//! their DC/IC/AT/TLBI aliases, barriers, hints) through the real decoder.
//!
//! Every decode runs in a child process (this test binary, re-invoked with
//! `CHILD_MODE` set and the words on stdin) under a timeout, so a decoder
//! that crashes or hangs fails the assertion instead of taking the test
//! runner down with it.
//! Expected text is `llvm-objdump -d` / `otool -tv` output for the same
//! words; those tools print register names in upper case and immediates in
//! hex, capstone prints lower case.

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use damsel_core::{
    DecodedInstruction, DisassemblyLimit, DisassemblyOptions, Operand, decode_aarch64_v2,
};

const CHILD_MODE: &str = "DAMSEL_SYSREG_DECODE_CHILD";
const CHILD_TIMEOUT: Duration = Duration::from_secs(60);

fn decode_words(words: &[u32]) -> Vec<DecodedInstruction> {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    decode_aarch64_v2(
        &bytes,
        0x1000,
        DisassemblyLimit::Unlimited,
        DisassemblyOptions::default(),
    )
    .expect("arm64 decode succeeds")
}

/// Child side: decode the hex words on stdin as one buffer and print one
/// `RESULT <mnemonic>|<operands>` line per instruction. A no-op in a
/// normal test run.
#[test]
fn child_entry() {
    if std::env::var_os(CHILD_MODE).is_none() {
        return;
    }
    let mut words = String::new();
    std::io::stdin()
        .read_to_string(&mut words)
        .expect("read words from stdin");
    let words: Vec<u32> = words
        .split_whitespace()
        .map(|word| u32::from_str_radix(word, 16).expect("hex word"))
        .collect();
    let mut out = String::new();
    for instruction in decode_words(&words) {
        writeln!(
            out,
            "RESULT {}|{:?}",
            instruction.mnemonic, instruction.operands
        )
        .unwrap();
    }
    print!("{out}");
}

/// Parent side: decode `words` in a child process and return its status
/// and output, or `None` if it did not finish within the timeout.
fn decode_in_child(words: &[u32]) -> Option<Output> {
    let list = words
        .iter()
        .map(|word| format!("{word:08x}"))
        .collect::<Vec<_>>()
        .join(" ");
    let mut child = Command::new(std::env::current_exe().expect("test binary path"))
        .args(["--exact", "child_entry", "--nocapture", "--test-threads=1"])
        .env(CHILD_MODE, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn child decoder");
    // Drain both pipes on their own threads: a child that fills a pipe
    // nobody reads would block and look like a hang.
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            pipe.expect("child pipe").read_to_end(&mut bytes).ok();
            bytes
        })
    };
    let stdout = drain(child.stdout.take().map(|pipe| Box::new(pipe) as _));
    let stderr = drain(child.stderr.take().map(|pipe| Box::new(pipe) as _));
    // Dropping stdin after the write closes it, so the child sees EOF.
    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(list.as_bytes())
        .expect("send words to child");
    let deadline = Instant::now() + CHILD_TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll child") {
            break status;
        }
        if Instant::now() > deadline {
            child.kill().ok();
            child.wait().ok();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Some(Output {
        status,
        stdout: stdout.join().expect("stdout reader"),
        stderr: stderr.join().expect("stderr reader"),
    })
}

/// The `RESULT` lines of a child that exited normally, or a description of
/// how it failed.
fn child_results(words: &[u32]) -> Result<Vec<String>, String> {
    let Some(output) = decode_in_child(words) else {
        return Err(format!(
            "decoder did not finish within {CHILD_TIMEOUT:?} (hang)"
        ));
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let panic = stderr
            .lines()
            .skip_while(|line| !line.contains("panicked"))
            .take(2)
            .collect::<Vec<_>>()
            .join(" ");
        return Err(format!("decoder child failed: {:?} {panic}", output.status));
    }
    // libtest prints `test child_entry ... ` without a newline before the
    // first line of the test's own output.
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout
        .split("RESULT ")
        .skip(1)
        .map(|chunk| chunk.lines().next().unwrap_or("").to_string())
        .collect())
}

fn reg(name: &str) -> Operand {
    Operand::Register(name.to_string())
}

fn sysreg(name: &str) -> Operand {
    Operand::SystemRegister(name.to_string())
}

fn other(text: &str) -> Operand {
    Operand::Other(text.to_string())
}

fn imm(value: u64) -> Operand {
    Operand::ImmediateUnsigned(value)
}

#[test]
fn system_instruction_operands_match_disassembly_text() {
    // (word, disassembly text, mnemonic, operands)
    let cases: Vec<(u32, &str, &str, Vec<Operand>)> = vec![
        // Thread pointers: present in nearly every Darwin and Linux binary.
        (
            0xd53bd040,
            "mrs x0, TPIDR_EL0",
            "mrs",
            vec![reg("x0"), sysreg("tpidr_el0")],
        ),
        (
            0xd53bd068,
            "mrs x8, TPIDRRO_EL0",
            "mrs",
            vec![reg("x8"), sysreg("tpidrro_el0")],
        ),
        (
            0xd51bd040,
            "msr TPIDR_EL0, x0",
            "msr",
            vec![sysreg("tpidr_el0"), reg("x0")],
        ),
        // Flags, FP control and status, counters, ID registers.
        (
            0xd51b4200,
            "msr NZCV, x0",
            "msr",
            vec![sysreg("nzcv"), reg("x0")],
        ),
        (
            0xd53b4200,
            "mrs x0, NZCV",
            "mrs",
            vec![reg("x0"), sysreg("nzcv")],
        ),
        (
            0xd53b4202,
            "mrs x2, NZCV",
            "mrs",
            vec![reg("x2"), sysreg("nzcv")],
        ),
        (
            0xd51b4400,
            "msr FPCR, x0",
            "msr",
            vec![sysreg("fpcr"), reg("x0")],
        ),
        (
            0xd51b4403,
            "msr FPCR, x3",
            "msr",
            vec![sysreg("fpcr"), reg("x3")],
        ),
        (
            0xd53b4423,
            "mrs x3, FPSR",
            "mrs",
            vec![reg("x3"), sysreg("fpsr")],
        ),
        (
            0xd53be040,
            "mrs x0, CNTVCT_EL0",
            "mrs",
            vec![reg("x0"), sysreg("cntvct_el0")],
        ),
        (
            0xd5380009,
            "mrs x9, MIDR_EL1",
            "mrs",
            vec![reg("x9"), sysreg("midr_el1")],
        ),
        (
            0xd53b4240,
            "mrs x0, SVCR",
            "mrs",
            vec![reg("x0"), sysreg("svcr")],
        ),
        // One encoding, two names: the direction picks the name.
        (
            0xd5330501,
            "mrs x1, DBGDTRRX_EL0",
            "mrs",
            vec![reg("x1"), sysreg("dbgdtrrx_el0")],
        ),
        (
            0xd5130501,
            "msr DBGDTRTX_EL0, x1",
            "msr",
            vec![sysreg("dbgdtrtx_el0"), reg("x1")],
        ),
        // Implementation-defined register: no name, generic spelling.
        (
            0xd538f220,
            "mrs x0, S3_0_C15_C2_1",
            "mrs",
            vec![reg("x0"), sysreg("s3_0_c15_c2_1")],
        ),
        (
            0xd518f221,
            "msr S3_0_C15_C2_1, x1",
            "msr",
            vec![sysreg("s3_0_c15_c2_1"), reg("x1")],
        ),
        // PSTATE field writes.
        (
            0xd50342df,
            "msr DAIFSet, #0x2",
            "msr",
            vec![other("daifset"), imm(2)],
        ),
        (
            0xd50343ff,
            "msr DAIFClr, #0x3",
            "msr",
            vec![other("daifclr"), imm(3)],
        ),
        (
            0xd503415f,
            "msr DIT, #0x1",
            "msr",
            vec![other("dit"), imm(1)],
        ),
        (
            0xd503413f,
            "msr SSBS, #0x1",
            "msr",
            vec![other("ssbs"), imm(1)],
        ),
        (
            0xd500419f,
            "msr PAN, #0x1",
            "msr",
            vec![other("pan"), imm(1)],
        ),
        (
            0xd50041bf,
            "msr SPSel, #0x1",
            "msr",
            vec![other("spsel"), imm(1)],
        ),
        // SYS / SYSL and their aliases.
        (
            0xd50bf220,
            "sys #0x3, c15, c2, #0x1, x0",
            "sys",
            vec![imm(3), other("c15"), other("c2"), imm(1), reg("x0")],
        ),
        (
            0xd5281260,
            "sysl x0, #0x0, c1, c2, #0x3",
            "sysl",
            vec![reg("x0"), imm(0), other("c1"), other("c2"), imm(3)],
        ),
        (
            0xd50b7420,
            "dc zva, x0",
            "dc",
            vec![other("zva"), reg("x0")],
        ),
        (
            0xd50b7520,
            "ic ivau, x0",
            "ic",
            vec![other("ivau"), reg("x0")],
        ),
        (0xd5087500, "ic iallu", "ic", vec![other("iallu")]),
        (
            0xd5087800,
            "at s1e1r, x0",
            "at",
            vec![other("s1e1r"), reg("x0")],
        ),
        (0xd508871f, "tlbi vmalle1", "tlbi", vec![other("vmalle1")]),
        // Barriers and hints.
        (0xd5033bbf, "dmb ish", "dmb", vec![other("ish")]),
        (0xd5033f9f, "dsb sy", "dsb", vec![other("sy")]),
        (0xd5033fdf, "isb", "isb", vec![]),
        (0xd503245f, "bti c", "bti", vec![other("c")]),
        (0xd5032fff, "hint #0x7f", "hint", vec![imm(0x7f)]),
        (0xd503201f, "nop", "nop", vec![]),
        (0xd503437f, "smstart sm", "smstart", vec![other("sm")]),
    ];

    let children: Vec<_> = cases
        .iter()
        .map(|(word, ..)| {
            let word = *word;
            std::thread::spawn(move || child_results(&[word]))
        })
        .collect();
    let mut failures = Vec::new();
    for ((word, text, mnemonic, operands), child) in cases.iter().zip(children) {
        let expected = format!("{mnemonic}|{operands:?}");
        match child.join().expect("child thread") {
            Ok(lines) if lines == [expected.clone()] => {}
            Ok(lines) => failures.push(format!(
                "{word:08x} `{text}`: expected {expected}, decoded {lines:?}"
            )),
            Err(error) => failures.push(format!("{word:08x} `{text}`: {error}")),
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} system instructions decoded wrong:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

/// Every MRS and register-form MSR encoding (op0 2 and 3, all op1, CRn,
/// CRm, op2) decodes without a crash, and its system-register operand is
/// a lower-case name or, where capstone has no name, exactly the generic
/// `s<op0>_<op1>_c<CRn>_c<CRm>_<op2>` spelling of the encoded fields.
#[test]
fn every_system_register_encoding_decodes_to_a_faithful_name() {
    let mut words = Vec::new();
    for read in [false, true] {
        for fields in 0x8000u32..0x1_0000 {
            // Rt = x1; bit 21 is L (1 = MRS).
            words.push(0xd510_0001 | (u32::from(read) << 21) | (fields << 5));
        }
    }
    let lines = child_results(&words).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(lines.len(), words.len(), "one instruction per word");

    let mut failures = Vec::new();
    for (word, line) in words.iter().zip(&lines) {
        let read = word & (1 << 21) != 0;
        let fields = (word >> 5) & 0xffff;
        let generic = format!(
            "s{}_{}_c{}_c{}_{}",
            fields >> 14,
            (fields >> 11) & 7,
            (fields >> 7) & 15,
            (fields >> 3) & 15,
            fields & 7
        );
        let (mnemonic, rest) = line.split_once('|').unwrap_or((line, ""));
        let name = rest
            .split("SystemRegister(\"")
            .nth(1)
            .and_then(|tail| tail.split('"').next());
        let shape_ok = if read {
            mnemonic == "mrs" && rest.starts_with("[Register(\"x1\"), SystemRegister(")
        } else {
            mnemonic == "msr" && rest.ends_with("), Register(\"x1\")]")
        };
        let name_ok = name.is_some_and(|name| {
            let looks_generic = name.starts_with('s')
                && name.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
                && name.as_bytes().get(2) == Some(&b'_');
            !name.is_empty()
                && name == name.to_ascii_lowercase()
                && (!looks_generic || name == generic)
        });
        if !shape_ok || !name_ok {
            failures.push(format!("{word:08x} ({generic}): {line}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} system-register encodings decoded wrong, first 10:\n{}",
        failures.len(),
        words.len(),
        failures
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
