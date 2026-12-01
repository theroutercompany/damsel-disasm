use super::common::{
    AnalysisProjectMetaShim, CliRunError, analyzer_version, map_store_error, project_json,
    resolve_project_dir,
};
use crate::output;
use std::path::PathBuf;

pub(crate) fn handle_summary(
    project: PathBuf,
    selector: &str,
    markdown: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, open_store};

    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    let sources = store.sources().map_err(map_store_error)?;
    let Some(source) = sources.first() else {
        return Err(CliRunError::command(
            "project_not_found",
            "project has no sources",
        ));
    };
    let report = damsel_decomp::summarize_named(&store, source.source_id, selector)
        .map_err(|e| CliRunError::command("function_not_found", e.to_string()))?;

    if markdown {
        print!("{}", damsel_decomp::render_summary_markdown(&report));
        return Ok(());
    }
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "summary",
            "summary": serde_json::to_value(&report).unwrap_or_default(),
        });
        println!("{}", project_json(value));
    } else {
        println!(
            "{} ({})",
            report.function,
            report.name.as_deref().unwrap_or("")
        );
        if let Some(bound) = &report.bound {
            println!("  bound   {bound}");
        }
        println!("  seeds   [{}]", report.seeds.join(","));
        for call in &report.calls {
            let flag = if call.unresolved { " (unresolved)" } else { "" };
            println!("  {}  {} -> {}{}", call.from, call.kind, call.target, flag);
        }
        for import in &report.imports {
            println!("  import  {import}");
        }
        for string in &report.strings {
            println!("  string  {string}");
        }
        for problem in &report.problems {
            println!("  problem {problem}");
        }
    }
    Ok(())
}
