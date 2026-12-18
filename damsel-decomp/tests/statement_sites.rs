//! Every pseudocode line names the instructions it comes from, and has a
//! stable id.
//!
//! The decompiler fixtures (Mach-O and ELF, arm64 and x86_64) go through
//! the real loader, decoder, lift and renderer. For every function:
//!
//! - each decoded instruction address is on some line or in `elided`,
//! - no line names an address that is not an instruction of the function,
//! - line ids are unique within the function and equal across renders.
//!
//! Known functions are also pinned line by line to the exact addresses of
//! the instructions they stand for, and IR written before the sites
//! existed still reads.

mod support;

use std::collections::BTreeSet;

use damsel_core::{
    DecodedInstruction, DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2,
    DisassemblyTarget,
};
use damsel_decomp::{IrFunction, Pseudocode, lift_arm64, lift_x86_64, render_pseudocode};

#[derive(Clone, Copy, PartialEq)]
enum Arch {
    Arm64,
    X86_64,
}

struct Function {
    label: String,
    arch: Arch,
    instructions: Vec<DecodedInstruction>,
}

fn lift(function: &Function) -> IrFunction {
    match function.arch {
        Arch::Arm64 => lift_arm64(&function.instructions),
        Arch::X86_64 => lift_x86_64(&function.instructions),
    }
}

fn render(function: &Function) -> Pseudocode {
    render_pseudocode(&lift(function), Some(&function.label))
}

/// Every function symbol of a Mach-O fixture, plus the whole `__text`
/// section as one window (the only window of a stripped binary).
fn macho_functions(fixture: &str) -> Vec<Function> {
    let image = damsel_macho::load(support::fixture(fixture)).unwrap();
    let request = |target| DisassemblyRequestV2 {
        target,
        range: None,
        limit: DisassemblyLimit::Unlimited,
        options: DisassemblyOptions {
            include_annotations: true,
            include_value_flow: false,
        },
    };
    let mut functions = Vec::new();
    let mut names: Vec<&str> = image
        .symbols()
        .iter()
        .filter(|symbol| {
            symbol.defined
                && symbol.kind == damsel_core::SymbolKind::Text
                && symbol
                    .section
                    .as_deref()
                    .is_some_and(|section| section.ends_with("__text"))
        })
        .map(|symbol| symbol.name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    for name in names {
        let target = DisassemblyTarget::Symbol(name.to_string());
        if let Ok(result) = damsel_macho::disassemble_v2(&image, &request(target)) {
            functions.push(Function {
                label: format!("{fixture}:{name}"),
                arch: Arch::Arm64,
                instructions: result.instructions,
            });
        }
    }
    let result = damsel_macho::disassemble_v2(
        &image,
        &request(DisassemblyTarget::Section("__text".to_string())),
    )
    .unwrap();
    functions.push(Function {
        label: format!("{fixture}:__text"),
        arch: Arch::Arm64,
        instructions: result.instructions,
    });
    functions
}

/// Every sized function symbol of an ELF fixture.
fn elf_functions(fixture: &str) -> Vec<Function> {
    let image = damsel_elf::load(support::fixture(fixture)).unwrap();
    let arch = if fixture.contains("aarch64") || fixture.contains("arm64") {
        Arch::Arm64
    } else {
        Arch::X86_64
    };
    let mut symbols = image.text_symbols();
    symbols.sort_by_key(|symbol| (symbol.address, symbol.name.clone()));
    symbols.dedup_by_key(|symbol| symbol.address);
    symbols
        .into_iter()
        .filter(|symbol| symbol.size > 0)
        .filter_map(|symbol| {
            let bytes = image.read_at_vaddr(symbol.address, symbol.size as usize)?;
            let instructions = match arch {
                Arch::Arm64 => damsel_core::decode_aarch64(bytes, symbol.address, None),
                Arch::X86_64 => damsel_core::decode_x86_64(bytes, symbol.address, None),
            }
            .ok()?;
            Some(Function {
                label: format!("{fixture}:{}", symbol.name),
                arch,
                instructions,
            })
        })
        .collect()
}

fn fixture_functions() -> Vec<Function> {
    let mut functions = Vec::new();
    for fixture in [
        "arm64-symbolized",
        "arm64-stripped",
        "semantic-switch",
        "objc-sample",
        "swift-sample",
        "adversarial/swift-rich-arm64",
    ] {
        functions.extend(macho_functions(fixture));
    }
    for fixture in ["elf-aarch64-sample", "elf-x86_64-sample"] {
        functions.extend(elf_functions(fixture));
    }
    functions
}

fn bytes_function(label: &str, arch: Arch, bytes: &[u8], start: u64) -> Function {
    let instructions = match arch {
        Arch::Arm64 => damsel_core::decode_aarch64(bytes, start, None),
        Arch::X86_64 => damsel_core::decode_x86_64(bytes, start, None),
    }
    .unwrap();
    Function {
        label: label.to_string(),
        arch,
        instructions,
    }
}

/// The addresses of the lines whose text, trimmed, is `text`; one entry
/// per such line.
fn addresses_of(pseudocode: &Pseudocode, text: &str) -> Vec<Vec<u64>> {
    pseudocode
        .lines
        .iter()
        .filter(|line| line.text.trim() == text)
        .map(|line| line.source_addresses.clone())
        .collect()
}

fn only_line(pseudocode: &Pseudocode, text: &str) -> Vec<u64> {
    let found = addresses_of(pseudocode, text);
    assert_eq!(
        found.len(),
        1,
        "one line `{text}` in {:#?}",
        listing(pseudocode)
    );
    found.into_iter().next().unwrap()
}

fn listing(pseudocode: &Pseudocode) -> Vec<String> {
    pseudocode
        .lines
        .iter()
        .map(|line| format!("{:x?} {}", line.source_addresses, line.text))
        .collect()
}

#[test]
fn fixtures_are_not_empty() {
    // The coverage tests below are only as good as the set they walk.
    let functions = fixture_functions();
    assert!(functions.len() > 30, "{}", functions.len());
    assert!(functions.iter().any(|f| f.arch == Arch::X86_64));
    assert!(functions.iter().any(|f| f.arch == Arch::Arm64));
}

#[test]
fn every_instruction_is_on_a_line_or_elided() {
    let mut failures = Vec::new();
    for function in fixture_functions() {
        let pseudocode = render(&function);
        let named: BTreeSet<u64> = pseudocode
            .lines
            .iter()
            .flat_map(|line| line.source_addresses.iter().copied())
            .chain(pseudocode.elided.iter().map(|entry| entry.address))
            .collect();
        let missing: Vec<String> = function
            .instructions
            .iter()
            .filter(|instruction| !named.contains(&instruction.address))
            .map(|instruction| format!("{:#x} {}", instruction.address, instruction.render()))
            .collect();
        if !missing.is_empty() {
            failures.push(format!("{}: {missing:?}", function.label));
        }
    }
    assert!(
        failures.is_empty(),
        "instructions on no line and not elided:\n{}",
        failures.join("\n")
    );
}

#[test]
fn no_line_names_an_address_outside_the_function() {
    for function in fixture_functions() {
        let own: BTreeSet<u64> = function
            .instructions
            .iter()
            .map(|instruction| instruction.address)
            .collect();
        let pseudocode = render(&function);
        for line in &pseudocode.lines {
            for address in &line.source_addresses {
                assert!(
                    own.contains(address),
                    "{}: line `{}` names {address:#x}, which is no instruction of the function",
                    function.label,
                    line.text
                );
            }
        }
        for entry in &pseudocode.elided {
            assert!(
                own.contains(&entry.address),
                "{}: {entry:?}",
                function.label
            );
        }
    }
}

#[test]
fn source_addresses_are_sorted_and_without_repeats() {
    for function in fixture_functions() {
        for line in &render(&function).lines {
            let mut sorted = line.source_addresses.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(
                line.source_addresses, sorted,
                "{}: `{}`",
                function.label, line.text
            );
        }
    }
}

#[test]
fn line_ids_are_unique_and_stable() {
    for function in fixture_functions() {
        let first = render(&function);
        let second = render(&function);
        let ids: Vec<&str> = first.lines.iter().map(|line| line.id.as_str()).collect();
        let unique: BTreeSet<&str> = ids.iter().copied().collect();
        assert!(
            ids.iter().all(|id| !id.is_empty()),
            "{}: a line has no id",
            function.label
        );
        assert_eq!(
            unique.len(),
            ids.len(),
            "{}: ids repeat: {ids:?}",
            function.label
        );
        let again: Vec<&str> = second.lines.iter().map(|line| line.id.as_str()).collect();
        assert_eq!(ids, again, "{}", function.label);
    }
}

// ---------------------------------------------------------------------------
// Known functions, line by line
// ---------------------------------------------------------------------------

fn elf_function(fixture: &str, name: &str) -> Function {
    let label = format!("{fixture}:{name}");
    elf_functions(fixture)
        .into_iter()
        .find(|function| function.label == label)
        .unwrap_or_else(|| panic!("{label} is in the fixture"))
}

#[test]
fn x86_64_statement_lines_name_their_instructions() {
    // sum_to (0x2012d0): pushes, a test and `jle`, a loop with a call.
    let pseudocode = render(&elf_function("elf-x86_64-sample", "sum_to"));
    // push rbp: the store and the stack pointer update are one instruction.
    assert_eq!(
        addresses_of(&pseudocode, "*(uint64_t *)(sp - 0x8) = fp;"),
        [[0x2012d0]]
    );
    assert_eq!(
        addresses_of(&pseudocode, "sp = (sp - 0x8);"),
        [[0x2012d0], [0x2012d1], [0x2012d3]]
    );
    // The compare, and the branch that uses it: two instructions, two lines.
    assert_eq!(only_line(&pseudocode, "flags = (edi & edi);"), [0x2012d4]);
    assert_eq!(
        only_line(
            &pseudocode,
            "if (flags:jle) { goto L_2012f4; } else { goto L_2012d8; }"
        ),
        [0x2012d6]
    );
    // The call.
    assert_eq!(only_line(&pseudocode, "sub_2012c0(rdi /* inferred: 1 args */);"), [0x2012e3]);
    // The loop test and its branch.
    assert_eq!(only_line(&pseudocode, "flags = (ebx - r14d);"), [0x2012ed]);
    assert_eq!(
        only_line(
            &pseudocode,
            "if (ebx != r14d) { goto sub_2012e0; } else { goto L_2012f2; }"
        ),
        [0x2012f0]
    );
    // The `nop` has no line.
    assert!(
        pseudocode
            .elided
            .iter()
            .any(|entry| entry.address == 0x2012df)
    );
    // The jump that ends a block.
    assert_eq!(only_line(&pseudocode, "goto sub_2012f6;"), [0x2012f2]);
    assert_eq!(only_line(&pseudocode, "return eax;"), [0x2012fc]);

    // sample_main (0x201310): a load, a store and two calls.
    let pseudocode = render(&elf_function("elf-x86_64-sample", "sample_main"));
    assert_eq!(
        only_line(&pseudocode, "edi = *(uint32_t *)(0x2023e0);"),
        [0x201311]
    );
    assert_eq!(
        only_line(&pseudocode, "*(uint32_t *)(0x2023e0) = eax;"),
        [0x201326]
    );
    assert_eq!(only_line(&pseudocode, "sub_2012d0(rdi /* inferred: 1 args */);"), [0x20131a]);
    assert_eq!(only_line(&pseudocode, "sub_201300(rdi /* inferred: 1 args */);"), [0x201321]);
    assert_eq!(only_line(&pseudocode, "edi = eax;"), [0x20131f]);

    // checked_div: `test; je` then an unsupported `cdq`, and a trap.
    let pseudocode = render(&elf_function("elf-x86_64-sample", "checked_div"));
    assert_eq!(only_line(&pseudocode, "flags = (esi & esi);"), [0x201390]);
    assert_eq!(
        only_line(
            &pseudocode,
            "if ((esi & esi) == 0) { goto L_20139a; } else { goto L_201394; }"
        ),
        [0x201392]
    );
    assert_eq!(only_line(&pseudocode, "/* unknown: cdq */"), [0x201396]);
    assert_eq!(only_line(&pseudocode, "trap;"), [0x20139a]);
}

#[test]
fn arm64_statement_lines_name_their_instructions() {
    // sum_to (0x2102dc): `stp` with write-back, `cmp`, `b.lt`, a loop.
    let pseudocode = render(&elf_function("elf-aarch64-sample", "sum_to"));
    // One instruction, three statements.
    assert_eq!(only_line(&pseudocode, "sp = (sp - 0x30);"), [0x2102dc]);
    assert_eq!(
        only_line(&pseudocode, "*(uint64_t *)(sp) = fp;"),
        [0x2102dc]
    );
    assert_eq!(
        only_line(&pseudocode, "*(uint64_t *)(sp + 0x8) = lr;"),
        [0x2102dc]
    );
    assert_eq!(
        only_line(&pseudocode, "*(uint64_t *)(sp + 0x10) = x21;"),
        [0x2102e0]
    );
    assert_eq!(only_line(&pseudocode, "flags = (w0 - 0x1);"), [0x2102ec]);
    assert_eq!(
        only_line(
            &pseudocode,
            "if (w0 < 0x1) { goto L_21031c; } else { goto L_2102f4; }"
        ),
        [0x2102f0]
    );
    assert_eq!(only_line(&pseudocode, "sub_2102d4(x0 /* inferred: 1 args */);"), [0x210304]);
    assert_eq!(only_line(&pseudocode, "w21 = (w21 + 0x1);"), [0x210308]);
    assert_eq!(only_line(&pseudocode, "goto sub_210320;"), [0x210318]);
    assert_eq!(only_line(&pseudocode, "return w0;"), [0x210330]);
    // Both loads of one `ldp` come from it.
    assert_eq!(
        only_line(&pseudocode, "x20 = *(uint64_t *)(sp + 0x20);"),
        [0x210324]
    );
    assert_eq!(
        only_line(&pseudocode, "x19 = *(uint64_t *)(sp + 0x28);"),
        [0x210324]
    );

    // sample_main (0x210344): a load, a store and two calls.
    let pseudocode = render(&elf_function("elf-aarch64-sample", "sample_main"));
    assert_eq!(
        only_line(&pseudocode, "w8 = *(uint32_t *)(0x22043c);"),
        [0x210354]
    );
    assert_eq!(
        only_line(&pseudocode, "*(uint32_t *)(x19 + 0x43c) = w0;"),
        [0x210364]
    );
    assert_eq!(only_line(&pseudocode, "sub_2102dc(x0 /* inferred: 1 args */);"), [0x21035c]);
    assert_eq!(only_line(&pseudocode, "sub_210334();"), [0x210360]);

    // early_return: compare-and-branch instructions are the branch line.
    let pseudocode = render(&elf_function("elf-aarch64-sample", "early_return"));
    assert_eq!(
        only_line(
            &pseudocode,
            "if ((w0 & 0x80000000) != 0) { goto L_2103b8; } else { goto L_210394; }"
        ),
        [0x210390]
    );
    assert_eq!(
        only_line(
            &pseudocode,
            "if (w0 == 0) { goto L_2103c0; } else { goto L_210398; }"
        ),
        [0x210394]
    );
}

#[test]
fn arm64_macho_function_names_its_instructions() {
    let functions = macho_functions("arm64-symbolized");
    let main = functions
        .iter()
        .find(|function| function.label == "arm64-symbolized:_main")
        .expect("_main");
    let pseudocode = render(main);
    // `subs w8, w0, #0xb` sets the flags and writes w8: two lines, one
    // instruction.
    assert_eq!(
        only_line(&pseudocode, "flags = (w0 - 0xb);"),
        [0x1_0000_04e0]
    );
    assert_eq!(only_line(&pseudocode, "w8 = (w0 - 0xb);"), [0x1_0000_04e0]);
    assert_eq!(only_line(&pseudocode, "puts(0x100000500);"), [0x1_0000_04d0]);
    assert_eq!(only_line(&pseudocode, "_exported_sum(0x2, 0x3 /* inferred: 2 args */);"), [0x1_0000_04dc]);
    assert_eq!(only_line(&pseudocode, "w0 = 0x2;"), [0x1_0000_04d4]);
    assert_eq!(only_line(&pseudocode, "w1 = 0x3;"), [0x1_0000_04d8]);
    // The signature line stands for the entry.
    assert_eq!(pseudocode.lines[0].source_addresses, [0x1_0000_04b8]);
}

// ---------------------------------------------------------------------------
// Structure: arms of an if/else, loops
// ---------------------------------------------------------------------------

/// `cmp edi, 1; je T; mov eax, 2; jmp M; T: mov eax, 3; jmp M; M: ret`
fn x86_diamond() -> Function {
    bytes_function(
        "diamond",
        Arch::X86_64,
        &[
            0x83, 0xff, 0x01, // 0x1000 cmp edi, 1
            0x74, 0x07, // 0x1003 je 0x100c
            0xb8, 0x02, 0x00, 0x00, 0x00, // 0x1005 mov eax, 2
            0xeb, 0x07, // 0x100a jmp 0x1013
            0xb8, 0x03, 0x00, 0x00, 0x00, // 0x100c mov eax, 3
            0xeb, 0x00, // 0x1011 jmp 0x1013
            0xc3, // 0x1013 ret
        ],
        0x1000,
    )
}

/// `cmp w0, #1; b.eq T; mov w0, #2; b M; T: mov w0, #3; b M; M: ret`
fn arm64_diamond() -> Function {
    bytes_function(
        "diamond",
        Arch::Arm64,
        &[
            [0x1f, 0x04, 0x00, 0x71], // 0x1000 cmp w0, #1
            [0x60, 0x00, 0x00, 0x54], // 0x1004 b.eq 0x1010
            [0x40, 0x00, 0x80, 0x52], // 0x1008 mov w0, #2
            [0x03, 0x00, 0x00, 0x14], // 0x100c b 0x1018
            [0x60, 0x00, 0x80, 0x52], // 0x1010 mov w0, #3
            [0x01, 0x00, 0x00, 0x14], // 0x1014 b 0x1018
            [0xc0, 0x03, 0x5f, 0xd6], // 0x1018 ret
        ]
        .concat(),
        0x1000,
    )
}

#[test]
fn if_else_lines_stand_for_their_branches() {
    for (function, compare, branch, then_jump, else_jump, first, second, end) in [
        (
            x86_diamond(),
            0x1000,
            0x1003,
            0x1011,
            0x100a,
            ("eax = 0x3;", 0x100c),
            ("eax = 0x2;", 0x1005),
            0x1013,
        ),
        (
            arm64_diamond(),
            0x1000,
            0x1004,
            0x1014,
            0x100c,
            ("w0 = 0x3;", 0x1010),
            ("w0 = 0x2;", 0x1008),
            0x1018,
        ),
    ] {
        let pseudocode = render(&function);
        let text = listing(&pseudocode);
        let at = |needle: &str| -> Vec<u64> {
            let found: Vec<&Vec<u64>> = pseudocode
                .lines
                .iter()
                .filter(|line| {
                    let text = line.text.trim();
                    line.indent > 0
                        && (text == needle || (needle != "}" && text.starts_with(needle)))
                })
                .map(|line| &line.source_addresses)
                .collect();
            assert_eq!(found.len(), 1, "`{needle}` in {text:#?}");
            found[0].clone()
        };
        assert!(
            text.iter().any(|line| line.contains("} else {")),
            "{text:#?}"
        );
        // The compare has its own line; the `if` is the branch.
        assert_eq!(at("flags ="), [compare], "{text:#?}");
        assert_eq!(at("if ("), [branch], "{text:#?}");
        // Each arm's closing jump is on the line that closes the arm.
        assert_eq!(at("} else {"), [then_jump], "{text:#?}");
        assert_eq!(at("}"), [else_jump], "{text:#?}");
        assert_eq!(at(first.0), [first.1], "{text:#?}");
        assert_eq!(at(second.0), [second.1], "{text:#?}");
        assert_eq!(at("return;"), [end], "{text:#?}");
        // Every instruction is on a line.
        let named: BTreeSet<u64> = pseudocode
            .lines
            .iter()
            .flat_map(|line| line.source_addresses.iter().copied())
            .collect();
        for instruction in &function.instructions {
            assert!(named.contains(&instruction.address), "{text:#?}");
        }
    }
}

/// `L: add eax, 1; cmp eax, 9; jne L; ret` (a do-while)
fn x86_do_while() -> Function {
    bytes_function(
        "do_while",
        Arch::X86_64,
        &[
            0x83, 0xc0, 0x01, // 0x1000 add eax, 1
            0x83, 0xf8, 0x09, // 0x1003 cmp eax, 9
            0x75, 0xf8, // 0x1006 jne 0x1000
            0xc3, // 0x1008 ret
        ],
        0x1000,
    )
}

#[test]
fn do_while_lines_stand_for_their_instructions() {
    let pseudocode = render(&x86_do_while());
    let text = listing(&pseudocode);
    assert_eq!(
        only_line(&pseudocode, "eax = (eax + 0x1);"),
        [0x1000],
        "{text:#?}"
    );
    assert_eq!(
        only_line(&pseudocode, "flags = (eax - 0x9);"),
        [0x1003],
        "{text:#?}"
    );
    assert_eq!(
        only_line(&pseudocode, "} while (eax != 0x9);"),
        [0x1006],
        "{text:#?}"
    );
    assert_eq!(only_line(&pseudocode, "return; /* rax not set in this block */"), [0x1008], "{text:#?}");
    // `do {` belongs to the branch that closes the loop.
    assert_eq!(only_line(&pseudocode, "do {"), [0x1006], "{text:#?}");
}

// ---------------------------------------------------------------------------
// IR and pseudocode written before this change
// ---------------------------------------------------------------------------

/// Remove the keys that did not exist before sites and ids.
fn strip(value: &mut serde_json::Value, keys: &[&str]) {
    match value {
        serde_json::Value::Object(map) => {
            for key in keys {
                map.remove(*key);
            }
            for child in map.values_mut() {
                strip(child, keys);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                strip(item, keys);
            }
        }
        _ => {}
    }
}

#[test]
fn ir_written_before_sites_still_reads() {
    let function = lift(&elf_function("elf-x86_64-sample", "sum_to"));
    let mut json = serde_json::to_value(&function).unwrap();
    // Calls and unknown statements always had a site; the rest did not.
    let before = json.to_string();
    assert!(before.contains("terminator_site"), "{before}");
    strip(&mut json, &["terminator_site"]);
    for block in json["blocks"].as_array_mut().unwrap() {
        for statement in block["statements"].as_array_mut().unwrap() {
            for kind in ["Assign", "Load", "Store"] {
                if let Some(body) = statement.get_mut(kind) {
                    body.as_object_mut().unwrap().remove("site");
                }
            }
        }
    }
    let old: IrFunction = serde_json::from_value(json).unwrap();
    assert_eq!(old.blocks.len(), function.blocks.len());
    for (old, new) in old.blocks.iter().zip(&function.blocks) {
        assert_eq!(old.terminator_site, None);
        assert_eq!(old.terminator, new.terminator);
        assert_eq!(old.statements.len(), new.statements.len());
    }
    // It renders, with the block start for every statement it has no site
    // for, and without panicking.
    let pseudocode = render_pseudocode(&old, Some("f"));
    assert!(pseudocode.lines.len() > 4);
    for line in &pseudocode.lines {
        assert!(
            !line.source_addresses.is_empty() || line.text == "}",
            "{line:?}"
        );
    }
}

#[test]
fn ir_json_from_before_sites_is_read_from_text() {
    let json = r#"{
        "entry_address": 4096,
        "blocks": [{
            "id": 0,
            "start_address": 4096,
            "statements": [
                {"Assign": {"destination": "x0", "expression": {"Value": {"Const": 1}}}},
                {"Load": {"destination": "x1", "address": {"AddrOf": {"base": "sp", "displacement": 8}}}},
                {"Store": {"address": {"AddrOf": {"base": "sp", "displacement": 8}}, "value": {"Value": {"Register": "x0"}}}}
            ],
            "terminator": "Return"
        }],
        "instruction_count": 4,
        "unknown_count": 0
    }"#;
    let function: IrFunction = serde_json::from_str(json).unwrap();
    assert_eq!(function.blocks[0].terminator_site, None);
    let pseudocode = render_pseudocode(&function, Some("f"));
    let body: Vec<&str> = pseudocode
        .lines
        .iter()
        .map(|line| line.text.trim())
        .collect();
    assert_eq!(
        body,
        [
            "fn f() {",
            "x0 = 0x1;",
            "x1 = *(&sp[0x8]);",
            "*(&sp[0x8]) = x0;",
            // No site for the `ret`: it may be an entry, so the value is marked.
            "return x0; /* x0 may differ by path */",
            "}"
        ]
    );
    // Without sites, a line names the block it is in.
    for line in &pseudocode.lines[1..5] {
        assert_eq!(line.source_addresses, [4096], "{line:?}");
    }
}

#[test]
fn pseudocode_written_before_ids_still_reads() {
    let pseudocode = render(&elf_function("elf-x86_64-sample", "add_bias"));
    let mut json = serde_json::to_value(&pseudocode).unwrap();
    assert!(json["lines"][0]["id"].is_string());
    strip(&mut json, &["id"]);
    let old: Pseudocode = serde_json::from_value(json).unwrap();
    assert_eq!(old.lines.len(), pseudocode.lines.len());
    assert!(old.lines.iter().all(|line| line.id.is_empty()));
}

// ---------------------------------------------------------------------------
// Instructions with no statement of their own
// ---------------------------------------------------------------------------

#[test]
fn sme_moves_and_loads_without_a_register_destination_are_elided() {
    // mov za0h.s[w12, 0], p0/m, z0.s ; ldr za[w12, 0], [x13] ; ret
    let function = bytes_function(
        "sme",
        Arch::Arm64,
        &[
            [0x00, 0x00, 0x80, 0xc0],
            [0xa0, 0x01, 0x00, 0xe1],
            [0xc0, 0x03, 0x5f, 0xd6],
        ]
        .concat(),
        0x1000,
    );
    let pseudocode = render(&function);
    let elided: Vec<(u64, &str, &str)> = pseudocode
        .elided
        .iter()
        .map(|entry| {
            (
                entry.address,
                entry.mnemonic.as_str(),
                entry.reason.as_str(),
            )
        })
        .collect();
    assert_eq!(
        elided,
        [
            (0x1000, "mov", "no modelled effect"),
            (0x1004, "ldr", "no modelled effect")
        ]
    );
    assert_eq!(only_line(&pseudocode, "return;"), [0x1008]);
}

/// Windows of random instruction words and bytes, from a fixed seed.
fn random_windows() -> Vec<Function> {
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut windows = Vec::new();
    for window in 0..400 {
        let arm_bytes: Vec<u8> = (0..48)
            .flat_map(|_| (next() as u32).to_le_bytes())
            .collect();
        let x86_bytes: Vec<u8> = (0..160).map(|_| next() as u8).collect();
        for (arch, bytes) in [(Arch::Arm64, arm_bytes), (Arch::X86_64, x86_bytes)] {
            let decoded = match arch {
                Arch::Arm64 => damsel_core::decode_aarch64(&bytes, 0x1000, None),
                Arch::X86_64 => damsel_core::decode_x86_64(&bytes, 0x1000, None),
            };
            if let Ok(instructions) = decoded {
                windows.push(Function {
                    label: format!("window {window}"),
                    arch,
                    instructions,
                });
            }
        }
    }
    windows
}

/// Whatever the decoder makes of random windows, every instruction is on a
/// line or elided, no line names a foreign address, and the ids are unique.
#[test]
fn random_instruction_streams_are_covered() {
    let mut covered = 0usize;
    for function in random_windows() {
        let label = &function.label;
        let pseudocode = render(&function);
        let own: BTreeSet<u64> = function.instructions.iter().map(|i| i.address).collect();
        let named: BTreeSet<u64> = pseudocode
            .lines
            .iter()
            .flat_map(|line| line.source_addresses.iter().copied())
            .chain(pseudocode.elided.iter().map(|entry| entry.address))
            .collect();
        for instruction in &function.instructions {
            assert!(
                named.contains(&instruction.address),
                "{label}: {:#x} {} is on no line: {:#?}",
                instruction.address,
                instruction.render(),
                listing(&pseudocode)
            );
        }
        assert!(named.is_subset(&own), "{label}: {named:x?}");
        let ids: BTreeSet<&str> = pseudocode
            .lines
            .iter()
            .map(|line| line.id.as_str())
            .collect();
        assert_eq!(ids.len(), pseudocode.lines.len(), "{label}");
        covered += function.instructions.len();
    }
    assert!(covered > 10_000, "{covered}");
}

// ---------------------------------------------------------------------------
// The IR itself: sites
// ---------------------------------------------------------------------------

fn statement_site(statement: &damsel_decomp::IrStatement) -> u64 {
    use damsel_decomp::IrStatement::*;
    match statement {
        Assign { site, .. }
        | Load { site, .. }
        | Store { site, .. }
        | Call { site, .. }
        | Unknown { site, .. } => *site,
    }
}

/// Every statement site is the address of an instruction of its own block,
/// and the terminator site is the last instruction of a block that ends in
/// an instruction.
fn check_ir_sites(function: &Function) {
    let ir = lift(function);
    let label = &function.label;
    for (position, block) in ir.blocks.iter().enumerate() {
        let end = ir.blocks.get(position + 1).map(|next| next.start_address);
        let own: Vec<u64> = function
            .instructions
            .iter()
            .map(|instruction| instruction.address)
            .filter(|address| {
                *address >= block.start_address && end.is_none_or(|end| *address < end)
            })
            .collect();
        for statement in &block.statements {
            let site = statement_site(statement);
            assert!(
                site != 0 && own.contains(&site),
                "{label}: block {:#x}: {statement:?} has site {site:#x}",
                block.start_address
            );
        }
        match block.terminator {
            damsel_decomp::IrTerminator::WindowEnd => {
                assert_eq!(
                    block.terminator_site, None,
                    "{label}: {:#x}",
                    block.start_address
                )
            }
            _ => assert_eq!(
                block.terminator_site,
                own.last().copied(),
                "{label}: block {:#x}",
                block.start_address
            ),
        }
    }
}

#[test]
fn ir_sites_are_instructions_of_their_own_block() {
    for function in fixture_functions() {
        check_ir_sites(&function);
    }
    for function in random_windows() {
        check_ir_sites(&function);
    }
}

#[test]
fn writeback_statements_take_the_site_of_their_instruction() {
    // ldr x0, [x1, #8]! ; ldr x2, [x3], #16 ; ret
    let function = bytes_function(
        "writeback",
        Arch::Arm64,
        &[
            [0x20, 0x8c, 0x40, 0xf8],
            [0x62, 0x04, 0x41, 0xf8],
            [0xc0, 0x03, 0x5f, 0xd6],
        ]
        .concat(),
        0x1000,
    );
    let ir = lift(&function);
    let sites: Vec<u64> = ir.blocks[0].statements.iter().map(statement_site).collect();
    assert_eq!(
        sites,
        [0x1000, 0x1000, 0x1004, 0x1004],
        "{:#?}",
        ir.blocks[0]
    );
    let pseudocode = render(&function);
    let lines: Vec<(String, Vec<u64>)> = pseudocode
        .lines
        .iter()
        .filter(|line| line.indent > 0)
        .map(|line| (line.text.clone(), line.source_addresses.clone()))
        .collect();
    assert_eq!(
        lines,
        [
            ("x1 = (arg1 + 0x8);".to_string(), vec![0x1000]),
            ("x0 = *(uint64_t *)(x1);".to_string(), vec![0x1000]),
            ("x2 = *(uint64_t *)(x3);".to_string(), vec![0x1004]),
            ("x3 = (arg3 + 0x10);".to_string(), vec![0x1004]),
            ("return x0;".to_string(), vec![0x1008]),
        ]
    );
}

#[test]
fn a_flags_statement_made_at_a_branch_takes_the_site_of_the_flag_writer() {
    // add eax, 1 ; mov ecx, edx ; jl +0 ; ret
    let function = bytes_function(
        "writer",
        Arch::X86_64,
        &[0x83, 0xc0, 0x01, 0x89, 0xd1, 0x7c, 0x00, 0xc3],
        0x1000,
    );
    let ir = lift(&function);
    let flags = ir.blocks[0]
        .statements
        .iter()
        .find(|statement| {
            matches!(statement, damsel_decomp::IrStatement::Assign { destination, .. } if destination == "flags")
        })
        .expect("a flags statement");
    // The `add` at 0x1000 wrote the flags; the `jl` at 0x1005 reads them.
    assert_eq!(statement_site(flags), 0x1000, "{:#?}", ir.blocks[0]);
    assert_eq!(ir.blocks[0].terminator_site, Some(0x1005));
    let pseudocode = render(&function);
    let flags_lines: Vec<&Vec<u64>> = pseudocode
        .lines
        .iter()
        .filter(|line| line.text.trim().starts_with("flags ="))
        .map(|line| &line.source_addresses)
        .collect();
    assert_eq!(flags_lines, [&vec![0x1000]], "{:#?}", listing(&pseudocode));
}

// ---------------------------------------------------------------------------
// Instructions whose destination is no register
// ---------------------------------------------------------------------------

/// The instruction at `index` with its first operand replaced by an
/// immediate, the way an operand the lift does not model looks.
fn without_register_destination(mut function: Function, index: usize, operands: usize) -> Function {
    for operand in function.instructions[index]
        .operands
        .iter_mut()
        .take(operands)
    {
        *operand = damsel_core::Operand::ImmediateUnsigned(0);
    }
    function
}

#[test]
fn arm64_instructions_with_no_register_destination_are_not_dropped() {
    // madd w0, w1, w2, w3 ; stp x0, x1, [sp] ; ldp x0, x1, [sp] ; ret
    let base = bytes_function(
        "no-destination",
        Arch::Arm64,
        &[
            [0x20, 0x0c, 0x02, 0x1b],
            [0xe0, 0x07, 0x00, 0xa9],
            [0xe0, 0x07, 0x40, 0xa9],
            [0xc0, 0x03, 0x5f, 0xd6],
        ]
        .concat(),
        0x1000,
    );
    let with = |index: usize, operands: usize| {
        without_register_destination(
            Function {
                label: base.label.clone(),
                arch: base.arch,
                instructions: base.instructions.clone(),
            },
            index,
            operands,
        )
    };
    // A `madd` with no register to write has no effect at all: elided.
    let pseudocode = render(&with(0, 1));
    assert!(
        pseudocode
            .elided
            .iter()
            .any(|entry| entry.address == 0x1000 && entry.reason == "no modelled effect"),
        "{:#?} {:#?}",
        pseudocode.elided,
        listing(&pseudocode)
    );
    // A pair store or load with no register operands still writes memory
    // or registers: it shows as an unknown, and counts as one.
    for (index, operands, text) in [(1, 2, "/* unknown: stp */"), (2, 2, "/* unknown: ldp */")] {
        let function = with(index, operands);
        let address = function.instructions[index].address;
        let pseudocode = render(&function);
        assert_eq!(
            only_line(&pseudocode, text),
            [address],
            "{:#?}",
            listing(&pseudocode)
        );
        assert!(
            pseudocode
                .elided
                .iter()
                .all(|entry| entry.address != address)
        );
        assert_eq!(lift(&function).unknown_count, 1);
    }
}

#[test]
fn the_lines_that_close_the_arms_belong_to_the_arms() {
    for (function, then_jump, else_jump, then_arm, else_arm, condition) in [
        (x86_diamond(), 0x1011, 0x100a, 0x100c, 0x1005, 0x1000),
        (arm64_diamond(), 0x1014, 0x100c, 0x1010, 0x1008, 0x1000),
    ] {
        let pseudocode = render(&function);
        let text = listing(&pseudocode);
        let line_at = |address: u64| {
            let found: Vec<_> = pseudocode
                .lines
                .iter()
                .filter(|line| line.source_addresses == [address])
                .collect();
            assert_eq!(found.len(), 1, "{address:#x} in {text:#?}");
            found[0].clone()
        };
        // The jump that ends the then arm: `} else {`, in the then arm's
        // block, which its statement shares.
        let else_line = line_at(then_jump);
        assert_eq!(else_line.kind, "else", "{text:#?}");
        assert_eq!(else_line.block_address, Some(then_arm), "{text:#?}");
        assert_eq!(line_at(then_arm).block_address, Some(then_arm));
        let close = line_at(else_jump);
        assert_eq!(close.kind, "close", "{text:#?}");
        assert_eq!(close.block_address, Some(else_arm), "{text:#?}");
        assert_eq!(line_at(else_arm).block_address, Some(else_arm));
        // The `if` stays in the condition block; ids do not read blocks.
        let branch = pseudocode
            .lines
            .iter()
            .find(|line| line.kind == "if")
            .unwrap();
        assert_eq!(branch.block_address, Some(condition));
        assert_eq!(else_line.id, format!("1000.{then_jump:x}.else.0"));
        assert_eq!(close.id, format!("1000.{else_jump:x}.close.0"));

        // Without sites (IR from before they were recorded) the lines name
        // the condition branch and its block.
        let mut ir = lift(&function);
        for block in &mut ir.blocks {
            block.terminator_site = None;
        }
        let old = render_pseudocode(&ir, Some("f"));
        for line in old
            .lines
            .iter()
            .filter(|l| l.kind == "else" || l.kind == "close")
        {
            assert_eq!(line.block_address, Some(condition), "{:?}", listing(&old));
        }
    }
}

// ---------------------------------------------------------------------------
// Kinds and ids
// ---------------------------------------------------------------------------

#[test]
fn a_statement_whose_text_looks_like_a_keyword_keeps_its_kind() {
    // A call to a function named like a keyword prints as `return();`,
    // `goto();` and so on: still statements.
    use damsel_decomp::{IrBlock, IrCallTarget, IrFunction, IrTerminator};
    let call = |name: &str, site: u64| damsel_decomp::IrStatement::Call {
        target: IrCallTarget::Named {
            address: 0x2000,
            name: name.to_string(),
            origin: Default::default(),
        },
        site,
    };
    let function = IrFunction {
        entry_address: 0x1000,
        blocks: vec![IrBlock {
            id: 0,
            start_address: 0x1000,
            statements: vec![
                call("return", 0x1000),
                call("goto", 0x1004),
                call("L_1000:", 0x1008),
            ],
            terminator: IrTerminator::Return,
            terminator_site: Some(0x100c),
        }],
        instruction_count: 4,
        unknown_count: 0,
        mnemonics: Default::default(),
        architecture: Default::default(),
    };
    let pseudocode = render_pseudocode(&function, Some("f"));
    let kinds: Vec<(&str, &str)> = pseudocode
        .lines
        .iter()
        .map(|line| (line.text.trim(), line.kind.as_str()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("fn f() {", "signature"),
            ("return();", "stmt"),
            ("goto();", "stmt"),
            ("L_1000:();", "stmt"),
            ("return x0; /* callee result, if it returns one */", "return"),
            ("}", "end"),
        ]
    );
    assert_eq!(pseudocode.lines.last().unwrap().id, "1000.end");
    assert_eq!(pseudocode.lines[1].id, "1000.1000.stmt.0");
    assert_eq!(pseudocode.lines[4].id, "1000.100c.return.0");
    // The blocks the lines belong to.
    let blocks: Vec<Option<u64>> = pseudocode
        .lines
        .iter()
        .map(|line| line.block_address)
        .collect();
    assert_eq!(
        blocks,
        [
            None,
            Some(0x1000),
            Some(0x1000),
            Some(0x1000),
            Some(0x1000),
            None
        ]
    );
}

#[test]
fn lines_have_a_kind_and_a_block() {
    let pseudocode = render(&x86_diamond());
    let shape: Vec<(&str, Option<u64>)> = pseudocode
        .lines
        .iter()
        .map(|line| (line.kind.as_str(), line.block_address))
        .collect();
    assert_eq!(
        shape,
        [
            ("signature", None),
            ("stmt", Some(0x1000)),
            ("if", Some(0x1000)),
            ("stmt", Some(0x100c)),
            ("else", Some(0x100c)),
            ("stmt", Some(0x1005)),
            ("close", Some(0x1005)),
            ("return", Some(0x1013)),
            ("end", None),
        ],
        "{:#?}",
        listing(&pseudocode)
    );
    let pseudocode = render(&x86_do_while());
    let shape: Vec<&str> = pseudocode
        .lines
        .iter()
        .map(|line| line.kind.as_str())
        .collect();
    assert_eq!(
        shape,
        ["signature", "do", "stmt", "stmt", "while", "return", "end"]
    );
}
