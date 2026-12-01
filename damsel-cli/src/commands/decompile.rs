use super::annotate::annotation_actor;
use super::common::{
    AnalysisProjectMetaShim, CliRunError, ProjectImageSource, analyzer_version, is_elf_file,
    load_project_image, map_macho_error, map_store_error, project_image_source, project_json,
    resolve_project_dir,
};
use crate::output;
use clap::Args;
use damsel_core::BinaryImage;
use damsel_macho::disassemble_v2;
use std::path::PathBuf;

/// Convert a project's type table into renderer hints (plan feature 7,
/// slice 2): bindings whose struct is declared survive; dangling ones
/// are dropped, never guessed.
fn project_type_hints(
    store: &damsel_project::StoreHandle,
) -> Result<damsel_decomp::TypeHints, CliRunError> {
    use damsel_recon_catalog::types::TypeTable;
    let table = TypeTable::from_store(store).map_err(|e| CliRunError::command("type_error", e))?;
    let mut hints = damsel_decomp::TypeHints::new();
    for (base, struct_name) in &table.bindings {
        let Some(decl) = table.structs.get(struct_name) else {
            continue;
        };
        hints.bind(
            base,
            decl.fields
                .iter()
                .map(|field| damsel_decomp::StructFieldHint {
                    offset: field.offset,
                    field_name: field.field_name.clone(),
                })
                .collect(),
        );
    }
    Ok(hints)
}

/// Lifted result shared by the CLI renderer and the MCP in-process tool.
pub(crate) struct DecompiledFunction {
    pub pseudocode: damsel_decomp::Pseudocode,
    pub frame: serde_json::Value,
    pub unknown_count: usize,
}

/// Decompile one function from an already-materialized image (the CLI
/// loads the image fresh; the MCP server keeps it cached across calls).
/// Decompile with user type hints applied to the rendering (plan
/// feature 7, slice 2).
pub(crate) fn decompile_project_function_with_types(
    image: &BinaryImage,
    selector: &str,
    hints: &damsel_decomp::TypeHints,
) -> Result<DecompiledFunction, CliRunError> {
    // v1: apply hints by re-rendering through the typed entry point —
    // lift once, render twice (typed wins).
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
    let result = disassemble_v2(image, &request).map_err(map_macho_error)?;
    if result.instructions.is_empty() {
        return Err(CliRunError::command(
            "function_not_found",
            selector.to_string(),
        ));
    }
    let function = damsel_decomp::lift_arm64(&result.instructions);
    let pseudocode = damsel_decomp::render_pseudocode_with_types(&function, Some(selector), hints);
    Ok(DecompiledFunction {
        frame: serde_json::to_value(damsel_decomp::analyze_stack_frame(&function))
            .unwrap_or_default(),
        pseudocode,
        unknown_count: function.unknown_count,
    })
}

pub(crate) fn decompile_project_function(
    image: &BinaryImage,
    selector: &str,
) -> Result<DecompiledFunction, CliRunError> {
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
    let result = disassemble_v2(image, &request).map_err(map_macho_error)?;
    if result.instructions.is_empty() {
        return Err(CliRunError::command(
            "function_not_found",
            selector.to_string(),
        ));
    }
    let function = damsel_decomp::lift_arm64(&result.instructions);
    let pseudocode = damsel_decomp::render_pseudocode(&function, Some(selector));
    Ok(DecompiledFunction {
        frame: serde_json::to_value(damsel_decomp::analyze_stack_frame(&function))
            .unwrap_or_default(),
        unknown_count: function.unknown_count,
        pseudocode,
    })
}

/// A parsed steering assertion: register = value, optionally pinned at
/// an instruction site (`x8@0x1004=0x1000`). Site-less assertions apply
/// at the function entry.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SteeringAssertion {
    register: String,
    value: u64,
    site: Option<u64>,
}

fn parse_assertion(raw: &str) -> Result<SteeringAssertion, CliRunError> {
    let (target, value) = raw.split_once('=').ok_or_else(|| {
        CliRunError::invalid_args(format!(
            "bad --assert (want REG=VALUE or REG@0xSITE=VALUE): {raw}"
        ))
    })?;
    let value = u64::from_str_radix(value.trim_start_matches("0x"), 16)
        .map_err(|_| CliRunError::invalid_args(format!("bad --assert value: {raw}")))?;
    let (register, site) = match target.split_once('@') {
        Some((register, site)) => (
            register.to_ascii_lowercase(),
            Some(
                u64::from_str_radix(site.trim_start_matches("0x"), 16)
                    .map_err(|_| CliRunError::invalid_args(format!("bad --assert site: {raw}")))?,
            ),
        ),
        None => (target.to_ascii_lowercase(), None),
    };
    if register.is_empty() || !register.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(CliRunError::invalid_args(format!(
            "bad --assert register: {raw}"
        )));
    }
    Ok(SteeringAssertion {
        register,
        value,
        site,
    })
}

/// Persist assertions as user_asserted facts and render them in the
/// pseudocode preamble (steering v1: visible, provenance-carrying pins;
/// D4-feeding structuring arrives with the SSA steering pass).
fn steering_facts(
    store: &mut damsel_project::StoreHandle,
    source_id: i64,
    function_address: u64,
    assertions: &[SteeringAssertion],
    actor: &str,
) -> Result<usize, CliRunError> {
    use damsel_project::{
        AnalysisFact, Confidence, FactKind, FactProvenance, ObjectId, TypedStore,
    };
    let mut written = 0;
    for assertion in assertions {
        let site = assertion.site.unwrap_or(function_address);
        store
            .put_fact(AnalysisFact {
                source_id,
                object_id: Some(ObjectId::new("instruction", format!("{site:#x}"))),
                kind: FactKind::new("value_assert"),
                payload: format!(
                    "{}={:#x}|function={:#x}|register={}",
                    assertion.register, assertion.value, function_address, assertion.register
                ),
                confidence: Confidence::UserAsserted,
                provenance: FactProvenance::analyzer("steer_v1", actor),
            })
            .map_err(map_store_error)?;
        written += 1;
    }
    Ok(written)
}

#[derive(Debug, Args)]
#[group(id = "Decompile")]
#[command(about = "Decompile a function to provenance-carrying pseudocode (Wave 6 D5)")]
pub(crate) struct DecompileArgs {
    pub(crate) project: PathBuf,
    #[arg(long, help = "Function name or 0x address")]
    pub(crate) function: Option<String>,
    #[arg(long, help = "Decompile all functions (batch mode)")]
    pub(crate) all: bool,
    #[arg(
        long,
        help = "Output directory for --all (one .pseudo file per function)"
    )]
    pub(crate) out: Option<PathBuf>,
    #[arg(
        long,
        value_name = "REG=VALUE",
        help = "Value assertion (steering): pin a register at a site, e.g. x8=0x1000 or x8@0x1004=0x1000; persisted as user_asserted facts"
    )]
    pub(crate) r#assert: Vec<String>,
}

pub(crate) fn handle_decompile(
    project: PathBuf,
    selector: &str,
    assertions: &[String],
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    // v1 lift path: Mach-O arm64 via the engine's symbol/addr windows.
    // Full project-fact-driven lifting (both formats) follows with D2/D4.
    let project_dir = resolve_project_dir(&project)?;
    // ELF path (Wave 6.5): decode with the image's machine inside the
    // function's recovered bound; Mach-O keeps the engine path. ELF
    // projects never carry a cache descriptor.
    if let Some(ProjectImageSource::File(target)) = project_image_source(&project_dir)? {
        if is_elf_file(&target) {
            return handle_decompile_elf(project, selector, output_settings);
        }
    }

    let image = load_project_image(&project_dir)?;

    // User types (plan feature 7, slice 2): declared structs bound to
    // pointer bases refine the pseudocode rendering — `&sp[0x10]`
    // becomes `sp->field` when a field is declared at that offset.
    let type_hints = {
        use damsel_project::{Create, open_store};
        let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
        let store = open_store(
            &project_dir.join("project.db"),
            Create::Existing,
            &meta_for_open,
        )
        .map_err(map_store_error)?;
        project_type_hints(&store)?
    };
    let typed_decompile = !type_hints.is_empty();

    // Steering (plan feature 9): parse, persist as user_asserted facts
    // (provenance steer_v1 + actor), and surface the pins in the output.
    let mut parsed_assertions = Vec::new();
    for raw in assertions {
        parsed_assertions.push(parse_assertion(raw)?);
    }
    let mut steer_note = String::new();
    if !parsed_assertions.is_empty() {
        use damsel_project::{Create, ProjectStore, open_store};
        let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
        let mut store = open_store(
            &project_dir.join("project.db"),
            Create::Existing,
            &meta_for_open,
        )
        .map_err(map_store_error)?;
        let source_id = store
            .sources()
            .map_err(map_store_error)?
            .first()
            .map(|record| record.source_id)
            .ok_or_else(|| CliRunError::command("project_not_found", "project has no sources"))?;
        let function_address = if let Some(hex) = selector.strip_prefix("0x") {
            u64::from_str_radix(hex, 16).unwrap_or_default()
        } else {
            damsel_project::function_summaries(&store)
                .map_err(map_store_error)?
                .into_iter()
                .find(|summary| summary.name.as_deref() == Some(selector))
                .map(|summary| summary.address)
                .unwrap_or_default()
        };
        let actor = annotation_actor();
        let written = steering_facts(
            &mut store,
            source_id,
            function_address,
            &parsed_assertions,
            &actor,
        )?;
        steer_note =
            format!(" // steered: {written} assertion(s) persisted (pass steer_v1, actor {actor})");
        drop(store);
    }

    let decompiled = if typed_decompile {
        decompile_project_function_with_types(&image, selector, &type_hints)?
    } else {
        decompile_project_function(&image, selector)?
    };
    let DecompiledFunction {
        pseudocode,
        frame,
        unknown_count,
    } = decompiled;

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "decompile",
            "typed": typed_decompile,
            "steered": !steer_note.is_empty(),
            "steer_note": if steer_note.is_empty() { serde_json::Value::Null } else { serde_json::json!(steer_note.trim()) },
            "pseudocode": serde_json::to_value(&pseudocode).unwrap_or_default(),
            "frame": frame,
            "unknown_count": unknown_count,
        });
        println!("{}", project_json(value));
    } else {
        if typed_decompile {
            println!(" // types applied: {} binding(s)", type_hints.len());
        }
        if !steer_note.is_empty() {
            println!("{steer_note}");
        }
        for line in &pseudocode.lines {
            let addresses = line
                .source_addresses
                .iter()
                .map(|a| format!("{a:#x}"))
                .collect::<Vec<_>>()
                .join(",");
            println!(
                "{:>10}  {}",
                if addresses.is_empty() {
                    String::new()
                } else {
                    addresses
                },
                line.text
            );
        }
    }
    Ok(())
}

fn handle_decompile_elf(
    project: PathBuf,
    selector: &str,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, TypedStore, open_store};

    let project_dir = resolve_project_dir(&project)?;
    let target_path = project_dir
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".damsel"))
        .map(|stem| project_dir.with_file_name(stem));
    let Some(target_path) = target_path.filter(|p| p.is_file()) else {
        return Err(CliRunError::command(
            "project_not_found",
            "decompile requires the target binary next to the project",
        ));
    };
    let image = damsel_elf::load(&target_path)
        .map_err(|e| CliRunError::command("unsupported_input", e.to_string()))?;

    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    let source = store
        .sources()
        .map_err(map_store_error)?
        .first()
        .ok_or_else(|| CliRunError::command("project_not_found", "no sources"))?
        .clone();

    // Resolve the function (by name or address) and its bound.
    let summaries = damsel_project::function_summaries(&store).map_err(map_store_error)?;
    let summary = summaries
        .iter()
        .find(|f| f.name.as_deref() == Some(selector) || format!("{:#x}", f.address) == selector)
        .ok_or_else(|| CliRunError::command("function_not_found", selector.to_string()))?;

    let facts = store
        .facts_for_source(source.source_id)
        .map_err(map_store_error)?;
    let bound = facts
        .iter()
        .find(|f| {
            f.kind.as_str() == "function_bound"
                && f.object_id
                    .as_ref()
                    .is_some_and(|o| o.key() == format!("{:#x}", summary.address))
        })
        .and_then(|f| {
            let (range, _) = f.payload.split_once("|stop=")?;
            let (start, end) = range.split_once('-')?;
            Some((
                u64::from_str_radix(start.trim_start_matches("0x"), 16).ok()?,
                u64::from_str_radix(end.trim_start_matches("0x"), 16).ok()?,
            ))
        })
        .unwrap_or((summary.address, summary.address));

    let length = (bound.1 - bound.0) as usize;
    let Some(bytes) = image.read_at_vaddr(bound.0, length) else {
        return Err(CliRunError::command(
            "function_not_found",
            "function bytes unreadable",
        ));
    };
    // The decoder and lift of the image's machine; calls to a function
    // symbol, or to an object file's external slot, are named.
    let mut instructions = image
        .decode(bytes, bound.0)
        .map_err(|e| CliRunError::command("engine_error", e.to_string()))?;
    image.target_names().annotate(&mut instructions);
    let function = match image.architecture {
        damsel_core::Architecture::X86_64 => damsel_decomp::lift_x86_64(&instructions),
        damsel_core::Architecture::Arm64 | damsel_core::Architecture::Arm64e => {
            damsel_decomp::lift_arm64(&instructions)
        }
    };
    let pseudocode = damsel_decomp::render_pseudocode(&function, Some(selector));

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "decompile",
            "pseudocode": serde_json::to_value(&pseudocode).unwrap_or_default(),
            "unknown_count": function.unknown_count,
        });
        println!("{}", project_json(value));
    } else {
        for line in &pseudocode.lines {
            println!("{}", line.text);
        }
    }
    Ok(())
}
