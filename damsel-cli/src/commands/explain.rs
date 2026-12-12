//! `explain`: one instruction of a project, in parts. Everything comes
//! from what the decoders give (`DecodedInstruction`: operands,
//! references, annotations) and from what the project records (names,
//! the function that holds the address, cross references). Where the
//! decoder does not know something, the output says nothing about it.

use super::common::{CliRunError, IndexGuard, map_store_error, project_json, resolve_project_dir};
use super::disasm::project::{FunctionNames, Target, apply_names, check_code, load_target};
use super::disasm::{DisasmFlagArgs, execute_disassembly};
use super::hexdump::hex_string;
use super::listing_source::{IndexMode, open_index};
use super::resolve::{open_in, resolve_error};
use crate::output::{self, line_safe};
use clap::Args;
use damsel_core::{
    Annotation, Architecture, ControlFlowClass, DecodedInstruction, Operand, Reference,
    semantics_arm64, semantics_x86_64,
};
use damsel_project::nav::XrefTarget;
use damsel_project::nav::resolve::{NameSpace, Resolved, Resolver, bound_range};
use damsel_project::{ProjectStore, StoreHandle};
use serde_json::{Value, json};
use std::path::PathBuf;

/// The most references of each direction that are listed.
const MAX_REFERENCES: usize = 50;
/// The most bytes of one instruction.
const MAX_INSTRUCTION_BYTES: usize = 15;

#[derive(Debug, Args)]
#[group(id = "Explain")]
#[command(
    about = "Explain one instruction: operands, class, target, function, references",
    long_about = "Explain one instruction of a project: its address and bytes, mnemonic and operands; its class (call, branch, conditional branch, return) as far as the decoder knows it; each operand with its parts (register; immediate in hex and decimal; memory operand with base, index, scale and displacement); for a call, a branch or a PC-relative reference, the computed target and the name there; the function that holds the instruction and the offset in it; and the cross references from and to this address that the project records.\n\nThe place is anything `damsel resolve` takes. The instruction is decoded from the analyzed binary as it is on disk now. An address in data is a `decode_error`; an address that is not mapped is an `address_not_mapped` error. Where the decoder does not give a class, none is printed.\n\nExamples:\n  damsel explain app.damsel 0x100003f58\n  damsel explain app.damsel main_entry+0x14 --format json"
)]
pub(crate) struct ExplainArgs {
    #[arg(help = "Project directory or analyzed binary")]
    pub(crate) project: PathBuf,
    #[arg(
        allow_hyphen_values = true,
        help = "Address or expression: 0x1f00, a function or symbol name, name+0x10, SECTION:offset"
    )]
    pub(crate) place: String,
}

fn hex(value: u64) -> String {
    format!("{value:#x}")
}

fn signed_hex(value: i64) -> String {
    if value < 0 {
        format!("-{:#x}", value.unsigned_abs())
    } else {
        format!("{value:#x}")
    }
}

/// The note the decoder puts on the first instruction of the window it is
/// given says nothing about the instruction.
fn without_range_note(mut instruction: DecodedInstruction) -> DecodedInstruction {
    instruction.annotations.retain(
        |annotation| !matches!(annotation, Annotation::Note(note) if note == "range start"),
    );
    instruction
}

/// The instruction at `address`, its bytes, and the section it is in.
fn decode_one(
    target: &Target,
    address: u64,
) -> Result<(DecodedInstruction, Vec<u8>, Architecture), CliRunError> {
    let data = |section: &str| {
        CliRunError::command(
            "decode_error",
            format!("address {address:#x} holds data (section {section}), not an instruction"),
        )
    };
    match target {
        Target::MachO(image) => {
            let section = image.containing_section(address).ok_or_else(|| {
                CliRunError::command(
                    "address_not_mapped",
                    format!("address {address:#x} is not mapped"),
                )
            })?;
            if !section.executable {
                return Err(data(&section.full_name()));
            }
            let mut execution = execute_disassembly(
                image,
                DisasmFlagArgs {
                    symbol: None,
                    swift_symbol: None,
                    addr: Some(address),
                    section: None,
                    objc_owner: None,
                    objc_selector: None,
                    objc_method_kind: None,
                    count: Some(1),
                    limit: None,
                    bytes: None,
                    from: None,
                    to: None,
                },
                true,
                false,
            )?;
            let instruction = execution
                .instructions
                .drain(..)
                .next()
                .map(without_range_note)
                .ok_or_else(|| {
                    CliRunError::command("decode_error", format!("no instruction at {address:#x}"))
                })?;
            let bytes = image
                .bytes_for_virtual_range(address, usize::from(instruction.size))
                .map(|(_, bytes)| bytes.to_vec())
                .unwrap_or_default();
            Ok((instruction, bytes, image.architecture()))
        }
        Target::Elf(image) => {
            let executable = image
                .executable_ranges()
                .into_iter()
                .any(|(from, end)| (from..end).contains(&address));
            if !executable {
                let section = image.sections.iter().find(|section| {
                    section.allocated
                        && (section.address..section.address.saturating_add(section.size))
                            .contains(&address)
                });
                return match section {
                    Some(section) => Err(data(&section.name)),
                    None if !image.bytes_from_vaddr(address, 1).is_empty() => Err(data("-")),
                    None => Err(CliRunError::command(
                        "address_not_mapped",
                        format!("address {address:#x} is not mapped"),
                    )),
                };
            }
            let bytes = image.bytes_from_vaddr(address, MAX_INSTRUCTION_BYTES);
            let mut instructions = image.decode(bytes, address).map_err(|error| {
                CliRunError::command("decode_error", format!("decode error: {error}"))
            })?;
            image.target_names().annotate(&mut instructions);
            let instruction = instructions
                .into_iter()
                .next()
                .map(without_range_note)
                .ok_or_else(|| {
                    CliRunError::command("decode_error", format!("no instruction at {address:#x}"))
                })?;
            let size = usize::from(instruction.size);
            Ok((
                instruction,
                bytes[..size.min(bytes.len())].to_vec(),
                image.architecture,
            ))
        }
    }
}

/// Whether `address` is where an instruction starts. arm64 instructions are
/// four bytes, so a misaligned address is refused. On x86_64 the starts
/// are found by decoding from the start of the function that holds the
/// address; an address inside an instruction is refused. Where no function
/// is known the answer is `false`: the address is explained, unchecked.
fn check_start(
    target: &Target,
    resolver: &Resolver<'_>,
    place: &Resolved,
    address: u64,
) -> Result<bool, CliRunError> {
    let architecture = match target {
        Target::MachO(image) => image.architecture(),
        Target::Elf(image) => image.architecture,
    };
    if architecture != Architecture::X86_64 {
        if !address.is_multiple_of(4) {
            return Err(CliRunError::command(
                "decode_error",
                format!(
                    "address {address:#x} is not aligned to an instruction (arm64 instructions are 4 bytes); the nearest start below is {:#x}",
                    address & !3
                ),
            ));
        }
        return Ok(true);
    }
    let (Target::Elf(image), Some(function)) = (target, place.function.as_ref()) else {
        return Ok(false);
    };
    let bound = resolver
        .bound(function.address, function.source_id)
        .map_err(map_store_error)?;
    let Some((from, end)) = bound.as_deref().and_then(bound_range) else {
        return Ok(false);
    };
    if !(from..end).contains(&address) {
        return Ok(false);
    }
    let len = usize::try_from(end.min(address + MAX_INSTRUCTION_BYTES as u64) - from).unwrap_or(0);
    let bytes = image.bytes_from_vaddr(from, len);
    let Ok(instructions) = image.decode(bytes, from) else {
        return Ok(false);
    };
    for instruction in &instructions {
        if instruction.address == address {
            return Ok(true);
        }
        let next = instruction.address + u64::from(instruction.size);
        if instruction.address < address && address < next {
            return Err(CliRunError::command(
                "decode_error",
                format!(
                    "address {address:#x} is inside the instruction at {:#x} ({} bytes)",
                    instruction.address, instruction.size
                ),
            ));
        }
    }
    Ok(false)
}

/// The class the decoder's classification gives, and whether the transfer
/// is indirect. `None` where the classification knows nothing.
fn class_of(
    instruction: &DecodedInstruction,
    architecture: Architecture,
) -> Option<(&'static str, Option<bool>)> {
    let lower = instruction.mnemonic.to_ascii_lowercase();
    let class = match architecture {
        Architecture::Arm64 | Architecture::Arm64e => semantics_arm64::classify(&lower),
        Architecture::X86_64 => {
            let indirect = instruction.references.iter().any(|reference| {
                matches!(
                    reference,
                    Reference::IndirectCall { .. } | Reference::IndirectBranch { .. }
                )
            });
            semantics_x86_64::classify(
                &lower,
                if indirect {
                    semantics_x86_64::Transfer::Indirect
                } else {
                    semantics_x86_64::Transfer::Direct
                },
            )
        }
    };
    Some(match class {
        ControlFlowClass::DirectCall => ("call", Some(false)),
        ControlFlowClass::IndirectCall => ("call", Some(true)),
        ControlFlowClass::DirectBranch => ("branch", Some(false)),
        ControlFlowClass::IndirectBranch => ("branch", Some(true)),
        ControlFlowClass::ConditionalBranch => ("conditional_branch", Some(false)),
        ControlFlowClass::Return => ("return", None),
        ControlFlowClass::Trap => ("trap", None),
        ControlFlowClass::Other => return None,
    })
}

/// One operand with its parts.
fn operand_json(index: usize, operand: &Operand, architecture: Architecture) -> Value {
    let mut value = match operand {
        Operand::Register(register) => json!({"kind": "register", "register": register}),
        Operand::ImmediateSigned(number) => json!({
            "kind": "immediate",
            "hex": signed_hex(*number),
            "decimal": number.to_string(),
        }),
        Operand::ImmediateUnsigned(number) => json!({
            "kind": "immediate",
            "hex": hex(*number),
            "decimal": number.to_string(),
        }),
        Operand::FloatingImmediate(bits) => {
            json!({"kind": "floating_immediate", "bits": hex(u64::from(*bits))})
        }
        Operand::Label(address) => json!({"kind": "label", "address": hex(*address)}),
        Operand::Memory {
            base,
            index,
            index_modifier,
            displacement,
            writeback,
        } => {
            // The x86 decoder writes the scale as `*N`.
            let scale = match architecture {
                Architecture::X86_64 if index.is_some() => Some(
                    index_modifier
                        .as_deref()
                        .and_then(|text| text.strip_prefix('*'))
                        .and_then(|text| text.parse::<u32>().ok())
                        .unwrap_or(1),
                ),
                _ => None,
            };
            json!({
                "kind": "memory",
                "base": base,
                "index": index,
                "index_modifier": index_modifier,
                "scale": scale,
                "displacement": displacement,
                "displacement_hex": signed_hex(*displacement),
                "writeback": writeback,
            })
        }
        Operand::ShiftedRegister { register, shift } => {
            json!({"kind": "shifted_register", "register": register, "shift": shift})
        }
        Operand::QualifiedRegister {
            register,
            qualifier,
        } => json!({
            "kind": "qualified_register",
            "register": register,
            "qualifier": qualifier.to_string(),
        }),
        Operand::MultiRegister(registers) => {
            json!({"kind": "register_list", "registers": registers})
        }
        Operand::SystemRegister(register) => {
            json!({"kind": "system_register", "register": register})
        }
        Operand::Condition(condition) => json!({"kind": "condition", "condition": condition}),
        Operand::Name(name) => json!({"kind": "name", "name": name}),
        Operand::Other(text) => json!({"kind": "other", "text": text}),
    };
    value["position"] = json!(index);
    value["text"] = json!(operand.to_string());
    value
}

/// A reference that is an address: kind and target.
fn address_references(instruction: &DecodedInstruction) -> Vec<(&'static str, u64)> {
    instruction
        .references
        .iter()
        .filter_map(|reference| match reference {
            Reference::Call { target } => Some(("call", *target)),
            Reference::Branch { target } => Some(("branch", *target)),
            Reference::Data { target } => Some(("data", *target)),
            Reference::Page { target } => Some(("page", *target)),
            _ => None,
        })
        .collect()
}

/// The name at `address`: the project's function name (the user's rename
/// first), else the name the decoder put on the instruction, else a symbol
/// of the binary at exactly that address.
fn name_at(
    address: u64,
    instruction: &DecodedInstruction,
    target: &Target,
    names: &mut FunctionNames<'_>,
) -> Result<Option<String>, CliRunError> {
    if let Some(name) = names.at(address)? {
        return Ok(Some(name));
    }
    let decoded = instruction
        .annotations
        .iter()
        .find_map(|annotation| match annotation {
            Annotation::TargetSymbol {
                address: at, name, ..
            } if *at == address => Some(name.clone()),
            _ => None,
        });
    if decoded.is_some() {
        return Ok(decoded);
    }
    Ok(match target {
        Target::MachO(image) => image
            .symbols()
            .iter()
            .find(|symbol| symbol.address == address && !symbol.name.is_empty())
            .map(|symbol| symbol.name.clone()),
        Target::Elf(image) => image
            .symbols
            .iter()
            .find(|symbol| symbol.defined && symbol.address == address && !symbol.name.is_empty())
            .map(|symbol| symbol.name.clone()),
    })
}

/// A reference the project records, from or to an address.
struct Recorded {
    from: u64,
    kind: String,
    target: String,
}

struct Recordings {
    from: Vec<Recorded>,
    from_total: usize,
    to: Vec<Recorded>,
    to_total: usize,
}

/// The target of an `xref` payload that is an address.
fn target_address(target: &str) -> Option<u64> {
    let (_, digits) = target.rsplit_once(":0x")?;
    u64::from_str_radix(digits, 16).ok()
}

fn recordings(
    store: &StoreHandle,
    resolver: &Resolver<'_>,
    address: u64,
) -> Result<Recordings, CliRunError> {
    if let Some(index) = resolver.index() {
        let from = index
            .xrefs_from(address, address, None, MAX_REFERENCES)
            .map_err(map_store_error)?;
        let from_total = if from.len() < MAX_REFERENCES {
            from.len()
        } else {
            index
                .xrefs_from(address, address, None, usize::MAX >> 1)
                .map_err(map_store_error)?
                .len()
        };
        let to = index
            .xrefs_to(&XrefTarget::Address(address), None, None, MAX_REFERENCES)
            .map_err(map_store_error)?;
        let to_total = index
            .xrefs_to_count(&XrefTarget::Address(address), None)
            .map_err(map_store_error)? as usize;
        let recorded = |rows: Vec<damsel_project::nav::NavXref>| {
            rows.into_iter()
                .map(|row| Recorded {
                    from: row.from,
                    kind: row.kind,
                    target: row.target,
                })
                .collect()
        };
        return Ok(Recordings {
            from: recorded(from),
            from_total,
            to: recorded(to),
            to_total,
        });
    }
    let mut from = Vec::new();
    let mut to = Vec::new();
    for fact in store.facts_of_kinds(&["xref"]).map_err(map_store_error)? {
        let Some(site) = fact.object_id.as_ref().and_then(|object| {
            object
                .key()
                .strip_prefix("0x")
                .and_then(|digits| u64::from_str_radix(digits, 16).ok())
        }) else {
            continue;
        };
        let Some((kind, target)) = fact.payload.split_once("|to=") else {
            continue;
        };
        let row = || Recorded {
            from: site,
            kind: kind.to_string(),
            target: target.to_string(),
        };
        if site == address {
            from.push(row());
        }
        if target_address(target) == Some(address) {
            to.push(row());
        }
    }
    from.sort_by(|a, b| (&a.kind, &a.target).cmp(&(&b.kind, &b.target)));
    to.sort_by(|a, b| (a.from, &a.kind).cmp(&(b.from, &b.kind)));
    let (from_total, to_total) = (from.len(), to.len());
    from.truncate(MAX_REFERENCES);
    to.truncate(MAX_REFERENCES);
    Ok(Recordings {
        from,
        from_total,
        to,
        to_total,
    })
}

/// The resolver on the source `mode` picks, as the listings pick theirs:
/// the navigation index, built first when it is missing or stale (`auto`
/// reads the facts where that fails, `require` reports the failure), or the
/// facts alone (`off`).
fn open_resolver(store: &StoreHandle, mode: IndexMode) -> Result<Resolver<'_>, CliRunError> {
    // The resolver opens the index for itself; this call makes it ready and
    // applies the wait and the failure rule of the mode.
    let ready = open_index(store, mode)?;
    if ready.is_none() {
        return Resolver::open_on_facts(store).map_err(map_store_error);
    }
    drop(ready);
    let resolver = Resolver::open(store).map_err(map_store_error)?;
    if mode == IndexMode::Require && resolver.index().is_none() {
        return Err(CliRunError {
            code: "store_error",
            message: "the navigation index could not be read".to_string(),
            details: None,
        });
    }
    Ok(resolver)
}

pub(crate) fn handle_explain(
    args: ExplainArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let mode = IndexMode::from_env()?;
    let project_dir = resolve_project_dir(&args.project)?;
    // See `IndexGuard`: declared before the store and the resolver.
    let mut guard = IndexGuard::new(&project_dir, &args.project);
    let store = open_in(&project_dir)?;
    guard.arm();
    let resolver = open_resolver(&store, mode)?;
    guard.check()?;
    let resolved = resolver
        .resolve(&args.place, NameSpace::All)
        .map_err(|error| resolve_error(error, false, &args.place))?;
    let Some(address) = resolved.address else {
        return Err(CliRunError::invalid_args(
            "an import has no address; `damsel resolve` describes it",
        ));
    };
    let target = load_target(&project_dir)?;
    let place = resolver.locate(address).map_err(map_store_error)?;
    check_code(&target, address)?;
    let start_checked = check_start(&target, &resolver, &place, address)?;
    let (mut instruction, bytes, architecture) = decode_one(&target, address)?;
    let mut project_names = FunctionNames::new(&resolver);
    apply_names(&mut instruction, &mut project_names)?;
    let class = class_of(&instruction, architecture);
    let recorded = recordings(&store, &resolver, address)?;

    let mut names = FunctionNames::new(&resolver);
    let mut targets = Vec::new();
    for (kind, at) in address_references(&instruction) {
        let name = name_at(at, &instruction, &target, &mut names)?;
        let section = resolver
            .locate(at)
            .map_err(map_store_error)?
            .section
            .map(|section| section.name);
        targets.push((kind, at, name, section));
    }
    let annotations: Vec<String> = instruction
        .annotations
        .iter()
        .map(ToString::to_string)
        .collect();
    let function = place.function.as_ref();
    let function_name = function.and_then(|function| function.current_name());
    let section = place.section.as_ref().map(|section| section.name.clone());

    if output_settings.format == output::OutputFormat::Json {
        let operands: Vec<Value> = instruction
            .operands
            .iter()
            .enumerate()
            .map(|(index, operand)| operand_json(index, operand, architecture))
            .collect();
        let value = json!({
            "command": "explain",
            "address": hex(address),
            "size": instruction.size,
            "bytes": hex_string(&bytes),
            "text": instruction.render(),
            "mnemonic": instruction.mnemonic,
            "class": class.map(|(name, _)| name),
            "indirect": class.and_then(|(_, indirect)| indirect),
            "operands": operands,
            "targets": targets.iter().map(|(kind, at, name, section)| json!({
                "kind": kind,
                "address": hex(*at),
                "name": name,
                "section": section,
            })).collect::<Vec<_>>(),
            "function": function.map(|function| json!({
                "address": hex(function.address),
                "name": function_name,
                "offset": hex(function.offset),
            })),
            "section": section,
            "start_checked": start_checked,
            "annotations": annotations,
            "references_from": {
                "total": recorded.from_total,
                "items": recorded.from.iter().map(|row| json!({
                    "kind": row.kind,
                    "target": row.target,
                })).collect::<Vec<_>>(),
            },
            "references_to": {
                "total": recorded.to_total,
                "items": recorded.to.iter().map(|row| json!({
                    "from": hex(row.from),
                    "kind": row.kind,
                })).collect::<Vec<_>>(),
            },
        });
        println!("{}", project_json(value));
        return Ok(());
    }

    println!("address:      {}", hex(address));
    let spaced: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    println!("bytes:        {}", spaced.join(" "));
    println!("instruction:  {}", line_safe(&instruction.render()));
    if let Some((name, indirect)) = class {
        match indirect {
            Some(true) => println!("class:        {name} (indirect)"),
            _ => println!("class:        {name}"),
        }
    }
    match function {
        Some(function) => {
            let label =
                function_name.map_or_else(|| format!("sub_{:x}", function.address), str::to_string);
            println!(
                "function:     {}+{:#x} ({})",
                line_safe(&label),
                function.offset,
                hex(function.address)
            );
        }
        None => println!("function:     -"),
    }
    println!(
        "section:      {}",
        section
            .as_deref()
            .map_or_else(|| "-".to_string(), line_safe)
    );
    println!("operands:");
    for (index, operand) in instruction.operands.iter().enumerate() {
        let parts = operand_json(index, operand, architecture);
        println!("  {index}  {}", operand_line(&parts));
    }
    for (kind, at, name, section) in &targets {
        let mut line = format!("target:       {kind} {}", hex(*at));
        if let Some(name) = name {
            line.push_str(&format!(" {}", line_safe(name)));
        }
        if let Some(section) = section {
            line.push_str(&format!(" ({})", line_safe(section)));
        }
        println!("{line}");
    }
    for annotation in &annotations {
        println!("note:         {}", line_safe(annotation));
    }
    if !start_checked {
        println!(
            "note:         the start of this instruction could not be checked: no known function holds the address"
        );
    }
    println!("references from: {}", recorded.from_total);
    for row in &recorded.from {
        println!("  {} -> {}", line_safe(&row.kind), line_safe(&row.target));
    }
    println!("references to: {}", recorded.to_total);
    for row in &recorded.to {
        println!("  {} <- {}", line_safe(&row.kind), hex(row.from));
    }
    Ok(())
}

/// The text of one operand's parts.
fn operand_line(parts: &Value) -> String {
    let text = |key: &str| parts[key].as_str().map(line_safe);
    let kind = parts["kind"].as_str().unwrap_or("other");
    let detail = match kind {
        "register" | "system_register" => text("register").unwrap_or_default(),
        "immediate" => format!(
            "{} ({})",
            text("hex").unwrap_or_default(),
            text("decimal").unwrap_or_default()
        ),
        "label" => text("address").unwrap_or_default(),
        "memory" => {
            let mut line = format!("base={}", text("base").unwrap_or_default());
            if let Some(index) = text("index") {
                line.push_str(&format!(" index={index}"));
            }
            if let Some(scale) = parts["scale"].as_u64() {
                line.push_str(&format!(" scale={scale}"));
            }
            if let Some(modifier) = text("index_modifier") {
                line.push_str(&format!(" modifier={modifier}"));
            }
            line.push_str(&format!(
                " displacement={} ({})",
                text("displacement_hex").unwrap_or_default(),
                parts["displacement"]
            ));
            if let Some(writeback) = text("writeback") {
                line.push_str(&format!(" writeback={writeback}"));
            }
            line
        }
        _ => line_safe(parts["text"].as_str().unwrap_or_default()),
    };
    format!("{kind}  {detail}")
}
