//! Pointer-authentication instructions, branch-target markers and no-ops
//! have no effect on the modelled function. The passes over the lifted
//! function (emulator, trace, register statistics, renaming) must not
//! show them as writes to a register that does not exist.
//!
//! Bytes come from `llvm-mc -show-encoding`; the assembly is next to each
//! word. They go through the real decoder and lift.

use std::collections::BTreeMap;

use damsel_decomp::{
    EmulationOutcome, Emulator, IrFunction, build_ssa, lift_arm64, record_trace, rename_registers,
};

const PACIASP: [u8; 4] = [0x3f, 0x23, 0x03, 0xd5]; // paciasp
const AUTIASP: [u8; 4] = [0xbf, 0x23, 0x03, 0xd5]; // autiasp
const NOP: [u8; 4] = [0x1f, 0x20, 0x03, 0xd5]; // nop
const MOV_X0_1: [u8; 4] = [0x20, 0x00, 0x80, 0xd2]; // mov x0, #1
const MOV_X0_2: [u8; 4] = [0x40, 0x00, 0x80, 0xd2]; // mov x0, #2
const RET: [u8; 4] = [0xc0, 0x03, 0x5f, 0xd6]; // ret

fn lift(words: &[[u8; 4]]) -> IrFunction {
    let instructions = damsel_core::decode_aarch64(&words.concat(), 0x1000, None).unwrap();
    assert_eq!(instructions.len(), words.len(), "{instructions:#?}");
    lift_arm64(&instructions)
}

fn signed_function() -> IrFunction {
    lift(&[PACIASP, NOP, MOV_X0_1, NOP, AUTIASP, RET])
}

fn is_real_register(name: &str) -> bool {
    !name.starts_with('_')
}

#[test]
fn emulator_reports_only_real_registers() {
    let mut emulator = Emulator::new(100);
    let EmulationOutcome::Returned { registers, .. } = emulator.run(&signed_function()) else {
        panic!("the function returns");
    };
    assert_eq!(registers.get("x0"), Some(&1));
    let invented: Vec<&String> = registers.keys().filter(|r| !is_real_register(r)).collect();
    assert!(invented.is_empty(), "{invented:?}");
}

#[test]
fn trace_has_no_step_for_an_instruction_without_effect() {
    let (trace, _) = record_trace(&signed_function(), &BTreeMap::new(), 100);
    let statements: Vec<&str> = trace.steps.iter().map(|s| s.statement.as_str()).collect();
    assert_eq!(
        statements.len(),
        1,
        "only `x0 = 1` is a step: {statements:#?}"
    );
    for step in &trace.steps {
        assert!(
            step.registers_written.keys().all(|r| is_real_register(r)),
            "{step:?}"
        );
    }
}

#[test]
fn register_statistics_count_only_real_registers() {
    let function = signed_function();
    let report = build_ssa(&function);
    let invented: Vec<&String> = report
        .defs
        .keys()
        .filter(|r| !is_real_register(r))
        .collect();
    assert!(invented.is_empty(), "{invented:?}");
    assert_eq!(report.total_defs, 1, "{:?}", report.defs);

    let renamed = serde_json::to_string(&rename_registers(&function)).unwrap();
    assert!(
        !renamed.contains("_v1\",\"expression\":{\"Value\":{\"Const\":4096"),
        "{renamed}"
    );
    assert!(!renamed.contains("nop_v"), "{renamed}");
}

#[test]
fn register_written_twice_and_never_read_does_not_panic() {
    // mov x0, #1; mov x0, #2; ret
    let report = build_ssa(&lift(&[MOV_X0_1, MOV_X0_2, RET]));
    assert_eq!(report.defs.get("x0"), Some(&2));
    assert!(report.phi_candidates.is_empty());
    // nop; nop; nop; ret
    let report = build_ssa(&lift(&[NOP, NOP, NOP, RET]));
    assert!(report.phi_candidates.is_empty());
}

/// Run `work` on its own thread; panic if it does not finish in time.
fn within_seconds<T: Send + 'static>(seconds: u64, work: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(work());
    });
    receiver
        .recv_timeout(std::time::Duration::from_secs(seconds))
        .expect("the step budget ends the run")
}

#[test]
fn loop_without_a_counted_statement_ends_at_the_budget() {
    const B_SELF: [u8; 4] = [0x00, 0x00, 0x00, 0x14]; // b .
    const B_BACK_4: [u8; 4] = [0xff, 0xff, 0xff, 0x17]; // b .-4
    for words in [vec![B_SELF], vec![NOP, B_BACK_4]] {
        let function = lift(&words);
        let run = function.clone();
        let outcome = within_seconds(20, move || Emulator::new(50).run(&run));
        assert!(
            matches!(outcome, EmulationOutcome::BudgetExhausted { .. }),
            "{outcome:?}"
        );
        let (trace, outcome) =
            within_seconds(20, move || record_trace(&function, &BTreeMap::new(), 50));
        assert!(
            matches!(outcome, EmulationOutcome::BudgetExhausted { .. }),
            "{outcome:?}"
        );
        assert!(trace.steps.is_empty(), "{:?}", trace.steps);
    }
}

#[test]
fn loop_with_an_uncounted_block_keeps_the_whole_step_budget() {
    // add x0, x0, #1; b .+4; nop; b .-12: one counted statement and one
    // block without any per lap.
    let function = lift(&[
        [0x00, 0x04, 0x00, 0x91],
        [0x01, 0x00, 0x00, 0x14],
        NOP,
        [0xfd, 0xff, 0xff, 0x17],
    ]);
    let initial = BTreeMap::from([("x0".to_string(), 0u64)]);
    for budget in [5usize, 10, 50] {
        let run = function.clone();
        let start = initial.clone();
        let (trace, outcome) = within_seconds(20, move || record_trace(&run, &start, budget));
        let EmulationOutcome::BudgetExhausted { steps, .. } = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(steps, budget);
        assert_eq!(trace.steps.len(), budget);
        for step in &trace.steps {
            let state = trace.state_at(&function, step.step, &initial);
            assert_eq!(
                state.registers.get("x0"),
                step.registers_written.get("x0"),
                "replay of step {} at budget {budget}",
                step.step
            );
        }
    }
}
