//! x86_64 lift regressions on real decoder bytes (B82).
//!
//! Every byte string goes through the real decoder (`decode_x86_64`) and the
//! real lift. The bytes were assembled with `clang -arch x86_64 -c` from
//! Intel-syntax source and checked with `otool -tvj`; the instruction is in
//! the comment next to them. The contract: an instruction lifts either to IR
//! with exactly its meaning, or to an `Unknown` statement followed by an
//! unknown value for each register it writes.

use damsel_core::decode_x86_64;
use damsel_decomp::{
    IrBinOp, IrExpr, IrFunction, IrStatement, IrTerminator, IrValue, MemAccess, build_ssa,
    lift_x86_64, render_pseudocode,
};

const BASE: u64 = 0x1000;

fn lift(bytes: &[u8]) -> IrFunction {
    let instructions = decode_x86_64(bytes, BASE, None).expect("x86_64 decode");
    let decoded: usize = instructions.iter().map(|i| i.size as usize).sum();
    assert_eq!(decoded, bytes.len(), "every byte decodes: {instructions:?}");
    lift_x86_64(&instructions)
}

fn statements(function: &IrFunction) -> Vec<IrStatement> {
    function
        .blocks
        .iter()
        .flat_map(|block| block.statements.iter().cloned())
        .collect()
}

fn texts(function: &IrFunction) -> Vec<String> {
    render_pseudocode(function, None)
        .lines
        .into_iter()
        .map(|line| line.text)
        .collect()
}

fn condition_line(bytes: &[u8]) -> String {
    let lines = texts(&lift(bytes));
    lines
        .iter()
        .find(|text| text.starts_with("if ("))
        .cloned()
        .unwrap_or_else(|| panic!("no conditional line in {lines:?}"))
}

fn reg(name: &str) -> IrExpr {
    IrExpr::Value(IrValue::Register(name.to_string()))
}

fn konst(value: u64) -> IrExpr {
    IrExpr::Value(IrValue::Const(value))
}

fn bin(op: IrBinOp, lhs: IrExpr, rhs: IrExpr) -> IrExpr {
    IrExpr::BinOp {
        op,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
    }
}

fn assign(destination: &str, expression: IrExpr) -> IrStatement {
    IrStatement::Assign {
        destination: destination.to_string(),
        expression,
        site: 0,
    }
}

fn stack_slot(displacement: i64) -> IrExpr {
    IrExpr::AddrOf {
        base: "sp".to_string(),
        displacement,
    }
}

/// The statement with the site of its instruction cleared: these cases
/// pin what an instruction means; `statement_sites.rs` pins where it is.
fn without_site(statement: IrStatement) -> IrStatement {
    match statement {
        IrStatement::Assign {
            destination,
            expression,
            ..
        } => IrStatement::Assign {
            destination,
            expression,
            site: 0,
        },
        IrStatement::Load {
            destination,
            address,
            access,
            ..
        } => IrStatement::Load {
            destination,
            address,
            access,
            site: 0,
        },
        IrStatement::Store {
            address,
            value,
            access,
            ..
        } => IrStatement::Store {
            address,
            value,
            access,
            site: 0,
        },
        other => other,
    }
}

fn assert_lifts_to(bytes: &[u8], expected: Vec<IrStatement>) {
    let function = lift(bytes);
    let lifted: Vec<IrStatement> = statements(&function)
        .into_iter()
        .map(without_site)
        .collect();
    assert_eq!(lifted, expected, "bytes {bytes:02x?}");
    assert_eq!(function.unknown_count, 0, "bytes {bytes:02x?}");
}

/// The instruction lifts to one `Unknown` statement followed by exactly one
/// unknown value for each register in `kills`, and nothing else.
fn assert_unknown_with_kills(bytes: &[u8], kills: &[&str]) {
    let function = lift(bytes);
    let statements = statements(&function);
    assert_eq!(function.unknown_count, 1, "bytes {bytes:02x?}: {statements:?}");
    assert!(
        matches!(statements.first(), Some(IrStatement::Unknown { .. })),
        "bytes {bytes:02x?}: {statements:?}"
    );
    let mut killed: Vec<&str> = statements[1..]
        .iter()
        .map(|statement| match statement {
            IrStatement::Assign {
                destination,
                expression: IrExpr::Value(IrValue::Unknown(_)),
                ..
            } => destination.as_str(),
            other => panic!("bytes {bytes:02x?}: only kills follow the op, got {other:?}"),
        })
        .collect();
    killed.sort_unstable();
    let mut expected = kills.to_vec();
    expected.sort_unstable();
    assert_eq!(killed, expected, "bytes {bytes:02x?}: {statements:?}");
}

#[test]
fn x86_mul_and_sign_extension() {
    // imul eax, ecx, 7: the product of the source and the immediate.
    assert_lifts_to(
        &[0x6b, 0xc1, 0x07],
        vec![assign("eax", bin(IrBinOp::Mul, reg("ecx"), konst(7)))],
    );
    // imul rax, rcx: two-operand form (positive control).
    assert_lifts_to(
        &[0x48, 0x0f, 0xaf, 0xc1],
        vec![assign("rax", bin(IrBinOp::Mul, reg("rax"), reg("rcx")))],
    );
    // mul ecx / imul ecx: edx:eax = eax * ecx. The source is read, not
    // written; both result halves are written.
    assert_unknown_with_kills(&[0xf7, 0xe1], &["eax", "edx"]);
    assert_unknown_with_kills(&[0xf7, 0xe9], &["eax", "edx"]);
    // cdq / cqo: edx (rdx) becomes the sign of eax (rax), not a copy of it.
    assert_unknown_with_kills(&[0x99], &["edx"]);
    assert_unknown_with_kills(&[0x48, 0x99], &["rdx"]);
}

#[test]
fn no_fabricated_x86_semantics() {
    // Each of these has no exact lift today: no load from a register, no
    // AND for AND-NOT, no subtraction for a sign extension, no `rdi = rsi`
    // for a string move, no scalar arithmetic for a lane-wise operation.
    let unknowns: &[(&[u8], &[&str])] = &[
        (&[0x66, 0x0f, 0xd7, 0xc0], &["eax"]),  // pmovmskb eax, xmm0
        (&[0x0f, 0xbc, 0xc1], &["eax"]),        // bsf eax, ecx
        (&[0x0f, 0xbd, 0xc1], &["eax"]),        // bsr eax, ecx
        (&[0xf3, 0x0f, 0xbc, 0xc1], &["eax"]),  // tzcnt eax, ecx
        (&[0xf3, 0x0f, 0xbd, 0xc1], &["eax"]),  // lzcnt eax, ecx
        (&[0x66, 0x0f, 0xdf, 0xc1], &["xmm0"]), // pandn xmm0, xmm1
        (&[0x0f, 0xbe, 0xc1], &["eax"]),        // movsx eax, cl
        (&[0x48, 0x63, 0xc1], &["rax"]),        // movsxd rax, ecx
        (&[0xa4], &["rdi", "rsi"]),             // movsb
        (&[0xaa], &["rdi"]),                    // stosb
        (&[0xf2, 0x0f, 0x10, 0xc1], &["xmm0"]), // movsd xmm0, xmm1 (scalar double)
        (&[0xf3, 0x0f, 0x7e, 0xc1], &["xmm0"]), // movq xmm0, xmm1 (zeroes the high half)
        (&[0x66, 0x0f, 0x6e, 0x07], &["xmm0"]), // movd xmm0, dword ptr [rdi]
        (&[0x66, 0x0f, 0x12, 0x07], &["xmm0"]), // movlpd xmm0, qword ptr [rdi]
        (&[0x66, 0x0f, 0xfc, 0xc1], &["xmm0"]), // paddb xmm0, xmm1
        (&[0x66, 0x0f, 0x74, 0xc1], &["xmm0"]), // pcmpeqb xmm0, xmm1
        (&[0x64, 0x8b, 0x00], &["eax"]),        // mov eax, dword ptr fs:[rax]
    ];
    for (bytes, kills) in unknowns {
        assert_unknown_with_kills(bytes, kills);
    }

    // psrldq / pslldq count bytes, not bits.
    assert_lifts_to(
        &[0x66, 0x0f, 0x73, 0xd8, 0x04], // psrldq xmm0, 4
        vec![assign("xmm0", bin(IrBinOp::Shr, reg("xmm0"), konst(0x20)))],
    );
    assert_lifts_to(
        &[0x66, 0x0f, 0x73, 0xf8, 0x14], // pslldq xmm0, 20
        vec![assign("xmm0", konst(0))],
    );
    // fs:[0x28] is thread-local, not absolute address 0x28.
    assert_lifts_to(
        &[0x64, 0x48, 0x8b, 0x04, 0x25, 0x28, 0x00, 0x00, 0x00], // mov rax, qword ptr fs:[0x28]
        vec![IrStatement::Load {
            destination: "rax".to_string(),
            address: IrExpr::SegmentAddr {
                segment: "fs".to_string(),
                displacement: 0x28,
            },
            access: MemAccess::unsigned(8),
            site: 0,
        }],
    );
    // RIP-relative operands address the next instruction plus the
    // displacement; `rip` is not a register the IR defines.
    assert_lifts_to(
        &[0x8b, 0x05, 0x00, 0x01, 0x00, 0x00], // mov eax, dword ptr [rip + 0x100]
        vec![IrStatement::Load {
            destination: "eax".to_string(),
            address: konst(BASE + 6 + 0x100),
            access: MemAccess::unsigned(4),
            site: 0,
        }],
    );
    assert_lifts_to(
        &[0x89, 0x05, 0x00, 0x01, 0x00, 0x00], // mov dword ptr [rip + 0x100], eax
        vec![IrStatement::Store {
            address: konst(BASE + 6 + 0x100),
            value: reg("eax"),
            access: MemAccess::unsigned(4),
            site: 0,
        }],
    );
    assert_lifts_to(
        &[0x8b, 0x04, 0x25, 0x00, 0x40, 0x40, 0x00], // mov eax, dword ptr [0x404000]
        vec![IrStatement::Load {
            destination: "eax".to_string(),
            address: konst(0x404000),
            access: MemAccess::unsigned(4),
            site: 0,
        }],
    );
    // Shift counts are masked to 5 bits (6 for 64-bit operands).
    assert_lifts_to(
        &[0xd3, 0xe0], // shl eax, cl
        vec![assign(
            "eax",
            bin(
                IrBinOp::Shl,
                reg("eax"),
                bin(IrBinOp::And, reg("cl"), konst(0x1f)),
            ),
        )],
    );
    assert_lifts_to(
        &[0xc1, 0xe8, 0x21], // shr eax, 33
        vec![assign("eax", bin(IrBinOp::Shr, reg("eax"), konst(1)))],
    );

    // Positive controls: exact lifts that stay.
    assert_lifts_to(
        &[0x66, 0x0f, 0x6f, 0xc1], // movdqa xmm0, xmm1
        vec![assign("xmm0", reg("xmm1"))],
    );
    assert_lifts_to(
        &[0x66, 0x0f, 0x6e, 0xc0], // movd xmm0, eax
        vec![assign("xmm0", reg("eax"))],
    );
    assert_lifts_to(
        &[0x48, 0x8d, 0x05, 0x00, 0x01, 0x00, 0x00], // lea rax, [rip + 0x100]
        vec![assign("rax", konst(BASE + 7 + 0x100))],
    );
}

#[test]
fn notrack_jmp_terminates_block() {
    // notrack jmp rax; nop: the indirect jump ends the block, the nop does
    // not run after it.
    let function = lift(&[0x3e, 0xff, 0xe0, 0x90]);
    assert_eq!(function.blocks.len(), 2, "{:?}", function.blocks);
    assert!(function.blocks[0].statements.is_empty(), "{:?}", function.blocks);
    assert_eq!(
        function.blocks[0].terminator,
        IrTerminator::Unknown {
            mnemonic: "notrack jmp".to_string()
        }
    );
    assert_eq!(function.blocks[1].start_address, BASE + 3);

    // bnd jmp +0 (f2 eb 00): a direct jump with a bnd prefix.
    let function = lift(&[0xf2, 0xeb, 0x00, 0x90]);
    assert_eq!(function.blocks[0].terminator, IrTerminator::Branch(BASE + 3));
    assert!(function.blocks[0].statements.is_empty(), "{:?}", function.blocks);

    // notrack call rax: a call, not an unknown statement.
    let function = lift(&[0x3e, 0xff, 0xd0]);
    assert_eq!(
        statements(&function),
        vec![IrStatement::Call {
            target: damsel_decomp::IrCallTarget::Unknown("rax".to_string()),
            site: BASE,
        }]
    );
    assert_eq!(function.unknown_count, 0);
}

#[test]
fn push_pop_adjust_rsp() {
    // push rbp; push rbx; pop rbx; pop rbp: two distinct slots, and the
    // stack pointer moves by 8 with each instruction. The IR names the x86
    // stack pointer `sp` everywhere (the renderer prints `rsp` as `sp`).
    assert_lifts_to(
        &[0x55, 0x53, 0x5b, 0x5d],
        vec![
            IrStatement::Store {
                address: stack_slot(-8),
                value: reg("rbp"),
                access: MemAccess::unsigned(8),
                site: 0,
            },
            assign("sp", bin(IrBinOp::Sub, reg("sp"), konst(8))),
            IrStatement::Store {
                address: stack_slot(-8),
                value: reg("rbx"),
                access: MemAccess::unsigned(8),
                site: 0,
            },
            assign("sp", bin(IrBinOp::Sub, reg("sp"), konst(8))),
            IrStatement::Load {
                destination: "rbx".to_string(),
                address: stack_slot(0),
                access: MemAccess::unsigned(8),
                site: 0,
            },
            assign("sp", bin(IrBinOp::Add, reg("sp"), konst(8))),
            IrStatement::Load {
                destination: "rbp".to_string(),
                address: stack_slot(0),
                access: MemAccess::unsigned(8),
                site: 0,
            },
            assign("sp", bin(IrBinOp::Add, reg("sp"), konst(8))),
        ],
    );
    // sub rsp, 0x10
    assert_lifts_to(
        &[0x48, 0x83, 0xec, 0x10],
        vec![assign("sp", bin(IrBinOp::Sub, reg("sp"), konst(0x10)))],
    );
    // leave = mov rsp, rbp; pop rbp
    assert_lifts_to(
        &[0xc9],
        vec![
            assign("sp", reg("rbp")),
            IrStatement::Load {
                destination: "rbp".to_string(),
                address: stack_slot(0),
                access: MemAccess::unsigned(8),
                site: 0,
            },
            assign("sp", bin(IrBinOp::Add, reg("sp"), konst(8))),
        ],
    );
    // push ax moves the stack pointer by 2.
    assert_lifts_to(
        &[0x66, 0x50],
        vec![
            IrStatement::Store {
                address: stack_slot(-2),
                value: reg("ax"),
                access: MemAccess::unsigned(2),
                site: 0,
            },
            assign("sp", bin(IrBinOp::Sub, reg("sp"), konst(2))),
        ],
    );
    // push rsp stores the old value; pop rsp loads the new one and does not
    // add 8 afterwards.
    assert_lifts_to(
        &[0x54, 0x5c],
        vec![
            IrStatement::Store {
                address: stack_slot(-8),
                value: reg("sp"),
                access: MemAccess::unsigned(8),
                site: 0,
            },
            assign("sp", bin(IrBinOp::Sub, reg("sp"), konst(8))),
            IrStatement::Load {
                destination: "sp".to_string(),
                address: stack_slot(0),
                access: MemAccess::unsigned(8),
                site: 0,
            },
        ],
    );
    // The 16-bit register `sp` is the low half of the stack pointer, not
    // the stack pointer: mov sp, ax changes the stack pointer to a value the
    // lift does not compute; mov ax, sp reads part of it.
    assert_unknown_with_kills(&[0x66, 0x89, 0xc4], &["sp"]);
    assert_unknown_with_kills(&[0x66, 0x89, 0xe0], &["ax"]);

    // push rbp; mov rbp, rsp; sub rsp, 0x10: one stack pointer name.
    let lines = texts(&lift(&[0x55, 0x48, 0x89, 0xe5, 0x48, 0x83, 0xec, 0x10]));
    assert!(
        !lines.iter().any(|line| line.contains("rsp")),
        "{lines:?}"
    );
}

#[test]
fn unknown_op_kills_its_destination() {
    // mov eax, 7; bswap eax; add ecx, eax: the add reads the swapped value,
    // so eax is redefined between the constant and the add.
    let function = lift(&[0xb8, 0x07, 0x00, 0x00, 0x00, 0x0f, 0xc8, 0x01, 0xc1]);
    let lines = texts(&function);
    let position = |predicate: &dyn Fn(&str) -> bool| {
        lines
            .iter()
            .position(|line| predicate(line))
            .unwrap_or_else(|| panic!("line missing in {lines:?}"))
    };
    let constant = position(&|line| line == "eax = 0x7;");
    let kill = position(&|line| line.starts_with("eax = unknown("));
    let add = position(&|line| line == "ecx = (ecx + eax);");
    assert!(constant < kill && kill < add, "{lines:?}");
    assert_eq!(build_ssa(&function).defs.get("eax"), Some(&2), "{lines:?}");

    // mov eax, 7; cpuid; add ecx, eax: cpuid writes eax, ebx, ecx and edx
    // without naming them as operands.
    let function = lift(&[0xb8, 0x07, 0x00, 0x00, 0x00, 0x0f, 0xa2, 0x01, 0xc1]);
    let lines = texts(&function);
    for register in ["eax", "ebx", "ecx", "edx"] {
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with(&format!("{register} = unknown("))),
            "{register} in {lines:?}"
        );
    }
    assert_unknown_with_kills(&[0x0f, 0xa2], &["eax", "ebx", "ecx", "edx"]);
    // div ecx writes eax and edx; rep stosq advances rdi and counts rcx down.
    assert_unknown_with_kills(&[0xf7, 0xf1], &["eax", "edx"]);
    assert_unknown_with_kills(&[0xf3, 0x48, 0xab], &["rcx", "rdi"]);
    // Positive control: bt eax, ecx only reads eax.
    assert_unknown_with_kills(&[0x0f, 0xa3, 0xc8], &[]);
}

#[test]
fn x86_sub_then_je_renders_relation() {
    // After sub, add, inc, dec or neg, ZF is the zero test of the result.
    assert!(condition_line(&[0x83, 0xe8, 0x05, 0x74, 0x00]).starts_with("if (eax == 0) ")); // sub eax, 5; je
    assert!(condition_line(&[0x01, 0xc8, 0x74, 0x00]).starts_with("if (eax == 0) ")); // add eax, ecx; je
    assert!(condition_line(&[0xff, 0xc9, 0x75, 0x00]).starts_with("if (ecx != 0) ")); // dec ecx; jne
    // and, or and xor leave the same flags as `cmp result, 0`.
    assert!(condition_line(&[0x31, 0xc0, 0x74, 0x00]).starts_with("if (eax == 0x0) ")); // xor eax, eax; je
    assert!(condition_line(&[0x21, 0xc8, 0x7c, 0x00]).starts_with("if (eax < 0x0) ")); // and eax, ecx; jl

    // Conditions that read CF or OF after an arithmetic writer stay raw.
    assert!(condition_line(&[0x83, 0xe8, 0x05, 0x7c, 0x00]).starts_with("if (flags:jl) ")); // sub eax, 5; jl
    assert!(condition_line(&[0x83, 0xe8, 0x05, 0x72, 0x00]).starts_with("if (flags:jb) ")); // sub eax, 5; jb
    assert!(condition_line(&[0xff, 0xc9, 0x72, 0x00]).starts_with("if (flags:jb) ")); // dec ecx; jb
    // A later flag writer replaces the cmp: no stale relation.
    // cmp eax, 1; sub ecx, 1; jl
    assert!(
        condition_line(&[0x83, 0xf8, 0x01, 0x83, 0xe9, 0x01, 0x7c, 0x00])
            .starts_with("if (flags:jl) ")
    );
    // cmp eax, 1; shl ecx, 1; je
    assert!(
        condition_line(&[0x83, 0xf8, 0x01, 0xd1, 0xe1, 0x74, 0x00]).starts_with("if (ecx == 0) ")
    );
    // xor eax, eax; mov eax, 5; je: the zero test is of the old eax.
    assert!(
        condition_line(&[0x31, 0xc0, 0xb8, 0x05, 0x00, 0x00, 0x00, 0x74, 0x00])
            .starts_with("if (flags:je) ")
    );
    // A write to a wider or narrower name of the same register also
    // replaces the tested value: sub eax, 5; mov rax, rcx; je and
    // sub eax, 5; mov al, 1; je.
    assert!(
        condition_line(&[0x83, 0xe8, 0x05, 0x48, 0x89, 0xc8, 0x74, 0x00])
            .starts_with("if (flags:je) ")
    );
    assert!(
        condition_line(&[0x83, 0xe8, 0x05, 0xb0, 0x01, 0x74, 0x00]).starts_with("if (flags:je) ")
    );
    // xor r8d, r8d; mov r8b, 1; jl
    assert!(
        condition_line(&[0x45, 0x31, 0xc0, 0x41, 0xb0, 0x01, 0x7c, 0x00])
            .starts_with("if (flags:jl) ")
    );
    // cmp eax, 1; imul ecx, edx, 3; je: imul leaves ZF undefined.
    assert!(
        condition_line(&[0x83, 0xf8, 0x01, 0x6b, 0xca, 0x03, 0x74, 0x00])
            .starts_with("if (flags:je) ")
    );
}

/// The last definition of `register` before the final read is an unknown
/// value: the unmodelled op killed it under the name the read uses, so the
/// read does not see an earlier constant.
fn assert_redefined(bytes: &[u8], register: &str) {
    let function = lift(bytes);
    let lines = texts(&function);
    let last = statements(&function).into_iter().rev().find_map(|statement| match statement {
        IrStatement::Assign {
            destination,
            expression,
            ..
        } if destination == register => Some(expression),
        _ => None,
    });
    assert!(
        matches!(last, Some(IrExpr::Value(IrValue::Unknown(_)))),
        "{register} must be killed before the read: {lines:?}"
    );
}

#[test]
fn lock_prefixed_ops_kill_their_destinations() {
    // Bytes assembled with GNU as (Intel syntax) and checked with objdump.
    // lock xadd dword ptr [rdi], eax: eax receives the old memory value.
    assert_unknown_with_kills(&[0xf0, 0x0f, 0xc1, 0x07], &["eax"]);
    // xacquire lock xadd dword ptr [rdi], eax.
    assert_unknown_with_kills(&[0xf2, 0xf0, 0x0f, 0xc1, 0x07], &["eax"]);
    // lock cmpxchg qword ptr [rdi], rcx: rax receives the old value on failure.
    assert_unknown_with_kills(&[0xf0, 0x48, 0x0f, 0xb1, 0x0f], &["rax"]);
    // lock cmpxchg16b xmmword ptr [rdi]: rdx:rax on failure.
    assert_unknown_with_kills(&[0xf0, 0x48, 0x0f, 0xc7, 0x0f], &["rax", "rdx"]);
    // mov eax, 1; lock xadd dword ptr [rdi], eax; add ecx, eax.
    assert_redefined(
        &[0xb8, 0x01, 0x00, 0x00, 0x00, 0xf0, 0x0f, 0xc1, 0x07, 0x01, 0xc1],
        "eax",
    );
}

#[test]
fn accumulator_ops_kill_every_name_the_function_reads() {
    // mov eax, 7; mul dword ptr [rcx]; add esi, eax: the memory operand
    // gives no width, and the read uses the 32-bit name.
    assert_redefined(&[0xb8, 0x07, 0x00, 0x00, 0x00, 0xf7, 0x21, 0x01, 0xc6], "eax");
    // mov eax, 7; div dword ptr [rcx]; add esi, edx.
    assert_redefined(&[0xb8, 0x07, 0x00, 0x00, 0x00, 0xf7, 0x31, 0x01, 0xd6], "edx");
    // mov al, 7; mul cl; add sil, al: the product lands in ax, the read is al.
    assert_redefined(&[0xb0, 0x07, 0xf6, 0xe1, 0x40, 0x00, 0xc6], "al");
    // mov al, 7; div byte ptr [rcx]; add sil, al.
    assert_redefined(&[0xb0, 0x07, 0xf6, 0x31, 0x40, 0x00, 0xc6], "al");
}

#[test]
fn mulx_kills_both_destinations() {
    // mulx r8, r9, rax: r8 = high half, r9 = low half of rdx * rax.
    assert_unknown_with_kills(&[0xc4, 0x62, 0xb3, 0xf6, 0xc0], &["r8", "r9"]);
}

#[test]
fn undecodable_byte_ends_the_block() {
    // nop; (0x06, invalid in 64-bit mode); nop: the data byte ends the block
    // with an unknown terminator; nothing after it falls through silently.
    let instructions = decode_x86_64(&[0x90, 0x06, 0x90], BASE, None).expect("x86_64 decode");
    let function = lift_x86_64(&instructions);
    assert_eq!(function.blocks.len(), 2, "{:?}", function.blocks);
    assert_eq!(
        function.blocks[0].terminator,
        IrTerminator::Unknown {
            mnemonic: ".byte".to_string()
        }
    );
    assert_eq!(function.blocks[1].start_address, BASE + 2);
}
