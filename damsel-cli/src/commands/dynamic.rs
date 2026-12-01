use super::common::{
    AnalysisProjectMetaShim, CliRunError, ProjectImageSource, analyzer_version, is_elf_file,
    load_project_image, map_macho_error, map_store_error, project_image_source, project_json,
    resolve_project_dir,
};
use super::decompile::decompile_project_function;
use crate::output;
use clap::Args;
use damsel_macho::disassemble_v2;
use std::path::PathBuf;

#[derive(Debug, Args)]
#[group(id = "Trace")]
#[command(
    about = "Time-travel debugging: deterministic trace with write queries",
    long_about = "Time-travel debugging on the IR emulator (plan feature 13).\n\nRuns a function under the emulator, records every step (pc, statement, registers written, memory writes), and answers queries: --writes-to 0xADDR shows every write to an address with its step; --register-at reg:N replays deterministically to step N. The trace is pure — no hardware counters needed on macOS."
)]
pub(crate) struct TraceArgs {
    pub(crate) project: PathBuf,
    #[arg(long, help = "Function name or 0x address")]
    pub(crate) function: String,
    #[arg(long, value_name = "REG=VALUE", help = "Seed a register (repeatable)")]
    pub(crate) set: Vec<String>,
    #[arg(long, value_name = "ADDR", help = "Show all writes to this address")]
    pub(crate) writes_to: Option<String>,
    #[arg(long, value_name = "REG:STEP", help = "Register value at step N")]
    pub(crate) register_at: Option<String>,
    #[arg(long, default_value_t = 10_000, help = "Step budget")]
    pub(crate) budget: usize,
}

pub(crate) fn handle_trace(
    project: PathBuf,
    selector: &str,
    seeds: &[String],
    writes_to: Option<&str>,
    register_at: Option<&str>,
    budget: usize,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_decomp::record_trace;

    let project_dir = resolve_project_dir(&project)?;
    if let Some(ProjectImageSource::File(target)) = project_image_source(&project_dir)? {
        if is_elf_file(&target) {
            return Err(CliRunError::command(
                "trace_unsupported",
                "trace v1 supports Mach-O arm64 projects",
            ));
        }
    }
    let image = load_project_image(&project_dir)?;
    let request = damsel_core::DisassemblyRequestV2 {
        target: if let Some(hex) = selector.strip_prefix("0x") {
            damsel_core::DisassemblyTarget::Address(
                u64::from_str_radix(hex, 16)
                    .map_err(|_| CliRunError::invalid_args("bad address"))?,
            )
        } else {
            damsel_core::DisassemblyTarget::Symbol(selector.to_string())
        },
        range: None,
        limit: damsel_core::DisassemblyLimit::Unlimited,
        options: damsel_core::DisassemblyOptions {
            include_annotations: true,
            include_value_flow: false,
        },
    };
    let result = disassemble_v2(&image, &request).map_err(map_macho_error)?;
    if result.instructions.is_empty() {
        return Err(CliRunError::command(
            "function_not_found",
            selector.to_string(),
        ));
    }
    let lifted = damsel_decomp::lift_arm64(&result.instructions);

    let mut initial = std::collections::BTreeMap::new();
    for seed in seeds {
        let (register, value) = seed.split_once('=').ok_or_else(|| {
            CliRunError::invalid_args(format!("bad --set (want REG=VALUE): {seed}"))
        })?;
        let value = u64::from_str_radix(value.trim_start_matches("0x"), 16)
            .map_err(|_| CliRunError::invalid_args(format!("bad --set value: {seed}")))?;
        initial.insert(register.to_ascii_lowercase(), value);
    }

    let (trace, _outcome) = record_trace(&lifted, &initial, budget);

    if let Some(address_raw) = writes_to {
        let address =
            u64::from_str_radix(address_raw.trim_start_matches("0x"), 16).map_err(|_| {
                CliRunError::invalid_args(format!("bad --writes-to address: {address_raw}"))
            })?;
        let writes = trace.writes_to(address);
        if output_settings.format == output::OutputFormat::Json {
            let value = serde_json::json!({
                "command": "trace",
                "action": "writes_to",
                "address": format!("{address:#x}"),
                "writes": writes.iter().map(|(step, bytes)| serde_json::json!({
                    "step": step,
                    "bytes": bytes.iter().map(|b| format!("{b:02x}")).collect::<String>(),
                })).collect::<Vec<_>>(),
            });
            println!("{}", project_json(value));
        } else {
            println!("writes to {address:#x}: {}", writes.len());
            for (step, bytes) in &writes {
                let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                println!("  step {step}: {hex}");
            }
        }
        return Ok(());
    }

    if let Some(query) = register_at {
        let (register, step_raw) = query.split_once(':').ok_or_else(|| {
            CliRunError::invalid_args(format!("bad --register-at (want REG:STEP): {query}"))
        })?;
        let step: usize = step_raw
            .parse()
            .map_err(|_| CliRunError::invalid_args(format!("bad step: {step_raw}")))?;
        let value = trace.register_at(register, step);
        if output_settings.format == output::OutputFormat::Json {
            let value = serde_json::json!({
                "command": "trace",
                "action": "register_at",
                "register": register,
                "step": step,
                "value": value.map(|v| format!("{v:#x}")),
            });
            println!("{}", project_json(value));
        } else if let Some(value) = value {
            println!("{register} at step {step} = {value:#x}");
        } else {
            println!("{register} not written by step {step}");
        }
        return Ok(());
    }

    // Default: timeline report.
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "trace",
            "function": selector,
            "budget": budget,
            "outcome": trace.outcome,
            "steps": trace.steps.len(),
            "total_writes": trace.total_writes,
            "timeline": trace.steps.iter().map(|step| serde_json::json!({
                "step": step.step,
                "pc": format!("{:#x}", step.pc),
                "statement": step.statement,
                "registers": step.registers_written.iter().map(|(k, v)| format!("{k}={v:#x}")).collect::<Vec<_>>(),
                "writes": step.memory_writes.keys().map(|a| format!("{a:#x}")).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    println!(
        "trace: {} ({} steps, outcome {}, {} writes)",
        selector,
        trace.steps.len(),
        trace.outcome,
        trace.total_writes
    );
    for step in trace.steps.iter().take(20) {
        let registers: Vec<String> = step
            .registers_written
            .iter()
            .map(|(k, v)| format!("{k}={v:#x}"))
            .collect();
        println!(
            "  {:>3} {:#010x}  {:<30} {} {}",
            step.step,
            step.pc,
            step.statement,
            registers.join(" "),
            if step.memory_writes.is_empty() {
                String::new()
            } else {
                format!(
                    "[writes: {:?}]",
                    step.memory_writes.keys().collect::<Vec<_>>()
                )
            }
        );
    }
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Frida")]
#[command(
    about = "Frida bridge: spawn under Frida with ObjC method tracing",
    long_about = "Frida bridge (plan feature 12).\n\nGenerates a Frida agent script, spawns the target under frida, captures ObjC method-call events, and reports them (class, method, +/-, arguments). Requires frida on PATH — typed error when absent."
)]
pub(crate) struct FridaArgs {
    pub(crate) project: PathBuf,
    #[arg(long, help = "Classes to trace (default: first 50 loaded)")]
    pub(crate) class: Vec<String>,
    #[arg(long, default_value_t = 10, help = "Trace duration in seconds")]
    pub(crate) duration: u64,
    #[arg(long, default_value_t = 100, help = "Maximum captured calls")]
    pub(crate) max_calls: usize,
}

pub(crate) fn handle_frida(
    project: PathBuf,
    classes: &[String],
    duration: u64,
    max_calls: usize,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let project_dir = resolve_project_dir(&project)?;
    let binary_path = project_image_source(&project_dir)?
        .map(|source| match source {
            ProjectImageSource::File(path) => path,
            ProjectImageSource::SharedCache { .. } => PathBuf::new(),
        })
        .unwrap_or_default();
    if binary_path.as_os_str().is_empty() || !binary_path.is_file() {
        return Err(CliRunError::command(
            "frida_unsupported",
            "frida bridge requires a standalone executable target",
        ));
    }

    let class_refs: Vec<&str> = classes.iter().map(|s| s.as_str()).collect();
    let report =
        crate::frida_bridge::trace_method_calls(&binary_path, &class_refs, duration, max_calls)
            .map_err(|e| CliRunError::command("frida_error", e))?;

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "frida",
            "target": report.target,
            "calls": report.calls,
            "modules": report.modules,
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    println!(
        "frida: {} ({} calls, {} modules)",
        report.target,
        report.calls.len(),
        report.modules.len()
    );
    for call in report.calls.iter().take(20) {
        println!(
            "  {} {}{} ({})",
            call.class_name,
            if call.is_class_method { "+" } else { "-" },
            call.method_name,
            call.args.join(", ")
        );
    }
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Debug")]
#[command(
    about = "Debug under lldb: breakpoint from bounds, registers as facts",
    long_about = "LLDB debug workbench (plan feature 14).\n\nRuns the target under batch-mode lldb with a breakpoint at the named function (resolved from the project), reads registers and backtrace at the stop, and persists every register observation as a provenance-carrying fact (pass lldb_v1).\n\nRequires lldb; typed error when absent."
)]
pub(crate) struct DebugArgs {
    pub(crate) project: PathBuf,
    #[arg(long, help = "Function name (project-resolved, renames included)")]
    pub(crate) function: String,
    #[arg(long, help = "Registers to read (default: x0-x3 sp pc lr)")]
    pub(crate) registers: Vec<String>,
    #[arg(
        long,
        help = "Persist register observations as facts (default: report only)"
    )]
    pub(crate) persist: bool,
}

pub(crate) fn handle_debug(
    project: PathBuf,
    selector: &str,
    registers: &[String],
    persist: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let project_dir = resolve_project_dir(&project)?;

    // Resolve the function (renames included) for the report; the
    // breakpoint uses the name directly.
    let store_meta = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = damsel_project::open_store(
        &project_dir.join("project.db"),
        damsel_project::Create::Existing,
        &store_meta,
    )
    .map_err(map_store_error)?;
    let summaries = damsel_project::function_summaries(&store).map_err(map_store_error)?;
    let resolved = summaries
        .iter()
        .find(|s| s.name.as_deref() == Some(selector))
        .ok_or_else(|| {
            CliRunError::command(
                "function_not_found",
                format!("no function named `{selector}`"),
            )
        })?;

    let binary_path = project_image_source(&project_dir)?
        .map(|source| match source {
            ProjectImageSource::File(path) => path,
            ProjectImageSource::SharedCache { cache, selector } => {
                // Cache-backed targets cannot run standalone; note honestly.
                let _ = (cache, selector);
                PathBuf::new()
            }
        })
        .unwrap_or_default();
    if binary_path.as_os_str().is_empty() || !binary_path.is_file() {
        return Err(CliRunError::command(
            "debug_unsupported",
            "debugging requires a standalone executable target (cache images are not runnable)",
        ));
    }

    let register_refs: Vec<&str> = registers.iter().map(|s| s.as_str()).collect();
    let report = crate::debug::debug_function(&binary_path, selector, &register_refs)
        .map_err(|e| CliRunError::command("debug_error", e))?;

    // Persist register observations as facts when asked.
    let mut persisted = 0;
    if persist && !report.stops.is_empty() {
        use damsel_project::{
            AnalysisFact, Confidence, FactKind, FactProvenance, ObjectId, ProjectStore as _,
            TypedStore as _,
        };
        let mut store = damsel_project::open_store(
            &project_dir.join("project.db"),
            damsel_project::Create::Existing,
            &store_meta,
        )
        .map_err(map_store_error)?;
        let source_id = store
            .sources()
            .map_err(map_store_error)?
            .first()
            .map(|r| r.source_id)
            .ok_or_else(|| CliRunError::command("project_not_found", "no sources"))?;
        for stop in &report.stops {
            for observation in &stop.registers {
                store
                    .put_fact(AnalysisFact {
                        source_id,
                        object_id: Some(ObjectId::new("instruction", format!("{:#x}", stop.pc))),
                        kind: FactKind::new("runtime_register"),
                        payload: format!(
                            "{}={:#x}|function={}|stop={}",
                            observation.register,
                            observation.value,
                            stop.function,
                            stop.stop_reason
                        ),
                        confidence: Confidence::Strong,
                        provenance: FactProvenance::analyzer("lldb_v1", "debugger"),
                    })
                    .map_err(map_store_error)?;
                persisted += 1;
            }
        }
    }

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "debug",
            "function": selector,
            "address": format!("{:#x}", resolved.address),
            "target": report.target,
            "stops": report.stops,
            "persisted_facts": persisted,
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    println!("debug: {} ({:#x}) under lldb", selector, resolved.address);
    for stop in &report.stops {
        println!(
            "  stopped at {:#x} in {} ({})",
            stop.pc, stop.function, stop.stop_reason
        );
        for observation in &stop.registers {
            println!("    {:<6} = {:#x}", observation.register, observation.value);
        }
        for frame in stop.backtrace.iter().take(5) {
            println!("    {frame}");
        }
    }
    if persisted > 0 {
        println!("persisted: {persisted} runtime_register facts (pass lldb_v1)");
    }
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Emulate")]
#[command(
    about = "Emulate a function's IR in a bounded sandbox",
    long_about = "Emulate a function's lifted IR in a bounded sandbox (plan feature 11).\n\n--set reg=value seeds registers; the run interprets arithmetic, loads, and stores over a sparse memory (image-backed reads), reports steps, final registers, memory writes, and an honest stop reason on anything unsupported (calls, unresolved selects, unknown statements)."
)]
pub(crate) struct EmulateArgs {
    pub(crate) project: PathBuf,
    #[arg(long, help = "Function name or 0x address")]
    pub(crate) function: String,
    #[arg(long, value_name = "REG=VALUE", help = "Seed a register (repeatable)")]
    pub(crate) set: Vec<String>,
    #[arg(long, default_value_t = 10_000, help = "Step budget")]
    pub(crate) budget: usize,
}

pub(crate) fn handle_emulate(
    project: PathBuf,
    selector: &str,
    seeds: &[String],
    budget: usize,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_decomp::{EmulationOutcome, Emulator};

    let project_dir = resolve_project_dir(&project)?;
    if let Some(ProjectImageSource::File(target)) = project_image_source(&project_dir)? {
        if is_elf_file(&target) {
            return Err(CliRunError::command(
                "emulate_unsupported",
                "emulation v1 supports Mach-O arm64 projects",
            ));
        }
    }
    let image = load_project_image(&project_dir)?;
    let decompiled = decompile_project_function(&image, selector)
        .map_err(|e| CliRunError::command("function_not_found", e.to_string()))?;

    // Re-lift through the IR (the decompile core renders; emulate needs
    // the IR function itself).
    let request = damsel_core::DisassemblyRequestV2 {
        target: if let Some(hex) = selector.strip_prefix("0x") {
            damsel_core::DisassemblyTarget::Address(
                u64::from_str_radix(hex, 16)
                    .map_err(|_| CliRunError::invalid_args("bad address"))?,
            )
        } else {
            damsel_core::DisassemblyTarget::Symbol(selector.to_string())
        },
        range: None,
        limit: damsel_core::DisassemblyLimit::Unlimited,
        options: damsel_core::DisassemblyOptions {
            include_annotations: true,
            include_value_flow: false,
        },
    };
    let result = disassemble_v2(&image, &request).map_err(map_macho_error)?;
    if result.instructions.is_empty() {
        return Err(CliRunError::command(
            "function_not_found",
            selector.to_string(),
        ));
    }
    let lifted = damsel_decomp::lift_arm64(&result.instructions);
    let _ = decompiled;

    let mut emulator = Emulator::with_image(&image, budget);
    for seed in seeds {
        let (register, value) = seed.split_once('=').ok_or_else(|| {
            CliRunError::invalid_args(format!("bad --set (want REG=VALUE): {seed}"))
        })?;
        let value = u64::from_str_radix(value.trim_start_matches("0x"), 16)
            .map_err(|_| CliRunError::invalid_args(format!("bad --set value: {seed}")))?;
        emulator.set_register(&register.to_ascii_lowercase(), value);
    }
    let outcome = emulator.run(&lifted);

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "emulate",
            "function": selector,
            "budget": budget,
            "outcome": match &outcome {
                EmulationOutcome::Returned { steps, registers } => serde_json::json!({
                    "kind": "returned", "steps": steps,
                    "registers": registers.iter().map(|(k, v)| serde_json::json!({
                        "register": k, "value": format!("{v:#x}"),
                    })).collect::<Vec<_>>(),
                }),
                EmulationOutcome::Branched { target, steps } => serde_json::json!({
                    "kind": "branched", "target": format!("{target:#x}"), "steps": steps,
                }),
                EmulationOutcome::BudgetExhausted { steps, pc } => serde_json::json!({
                    "kind": "budget_exhausted", "steps": steps, "pc": format!("{pc:#x}"),
                }),
                EmulationOutcome::Unsupported { at_step, what } => serde_json::json!({
                    "kind": "unsupported", "step": at_step, "what": what,
                }),
            },
            "memory_writes": emulator.memory.writes().len(),
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    match &outcome {
        EmulationOutcome::Returned { steps, registers } => {
            println!("returned after {steps} steps; registers:");
            for (register, value) in registers {
                println!("  {register:<6} = {value:#x}");
            }
        }
        EmulationOutcome::Branched { target, steps } => {
            println!("branched to {target:#x} after {steps} steps (outside window)");
        }
        EmulationOutcome::BudgetExhausted { steps, pc } => {
            println!("budget exhausted after {steps} steps near {pc:#x}");
        }
        EmulationOutcome::Unsupported { at_step, what } => {
            println!("unsupported at step {at_step}: {what}");
        }
    }
    println!("memory writes: {}", emulator.memory.writes().len());
    Ok(())
}
