use super::common::{
    AnalysisProjectMetaShim, CliRunError, analyzer_version, load_project_image, map_store_error,
    project_json, resolve_project_dir,
};
use crate::output;
use damsel_macho::disassemble_v2;
use std::path::PathBuf;

pub(crate) fn handle_decompile_all(
    project: PathBuf,
    out_dir: Option<PathBuf>,
    _output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, open_store};

    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;

    let summaries = damsel_project::function_summaries(&store).map_err(map_store_error)?;
    // Materialize the analyzed image once (cache projections are not free).
    let image = load_project_image(&project_dir).ok();

    let Some(out) = out_dir else {
        // Print all to stdout (JSONL)
        let Some(image) = &image else { return Ok(()) };
        for summary in &summaries {
            if let Some(name) = &summary.name {
                let request = damsel_core::DisassemblyRequestV2 {
                    target: damsel_core::DisassemblyTarget::Symbol(name.clone()),
                    range: None,
                    limit: damsel_core::DisassemblyLimit::Unlimited,
                    options: damsel_core::DisassemblyOptions {
                        include_annotations: true,
                        include_value_flow: false,
                    },
                };
                if let Ok(result) = disassemble_v2(image, &request) {
                    let function = damsel_decomp::lift_arm64(&result.instructions);
                    let pseudocode = damsel_decomp::render_pseudocode(&function, Some(name));
                    let value = serde_json::json!({
                        "function": name,
                        "address": format!("{:#x}", summary.address),
                        "unknown_count": function.unknown_count,
                        "line_count": pseudocode.lines.len(),
                        "lines": pseudocode.lines.iter().map(|l| &l.text).collect::<Vec<_>>(),
                    });
                    println!("{}", project_json(value));
                }
            }
        }
        return Ok(());
    };

    // Write one .pseudo file per function
    std::fs::create_dir_all(&out)
        .map_err(|e| CliRunError::command("store_error", format!("{}: {e}", out.display())))?;
    let Some(image) = &image else {
        println!(
            "decompiled 0 functions -> {} (no resolvable target)",
            out.display()
        );
        return Ok(());
    };
    let mut count = 0;
    for summary in &summaries {
        let Some(name) = &summary.name else { continue };
        let request = damsel_core::DisassemblyRequestV2 {
            target: damsel_core::DisassemblyTarget::Symbol(name.clone()),
            range: None,
            limit: damsel_core::DisassemblyLimit::Unlimited,
            options: damsel_core::DisassemblyOptions {
                include_annotations: true,
                include_value_flow: false,
            },
        };
        let Ok(result) = disassemble_v2(image, &request) else {
            continue;
        };
        let function = damsel_decomp::lift_arm64(&result.instructions);
        let pseudocode = damsel_decomp::render_pseudocode(&function, Some(name));
        let safe_name = name.replace(char::from(47), "_");
        let file_path = out.join(format!("{safe_name}.pseudo"));
        let text: Vec<&str> = pseudocode.lines.iter().map(|l| l.text.as_str()).collect();
        std::fs::write(&file_path, text.join("\n")).map_err(|e| {
            CliRunError::command("store_error", format!("{}: {e}", file_path.display()))
        })?;
        count += 1;
    }
    println!("decompiled {count} functions -> {}", out.display());
    Ok(())
}
