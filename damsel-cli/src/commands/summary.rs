use super::callgraph::{direct_callers, line_text};
use super::common::{
    AnalysisProjectMetaShim, CliRunError, IndexGuard, analyzer_version, map_store_error,
    project_json, resolve_project_dir,
};
use super::listing_source::IndexMode;
use crate::output;
use clap::Args;
use std::path::PathBuf;

#[derive(Debug, Args)]
#[group(id = "Summary")]
#[command(about = "D0 function summary: calls, imports, strings, problems (Wave 6)")]
pub(crate) struct SummaryArgs {
    pub(crate) project: PathBuf,
    #[arg(long, help = "Function name or 0x address")]
    pub(crate) function: String,
    #[arg(long, help = "Output Markdown report")]
    pub(crate) markdown: bool,
}

pub(crate) fn handle_summary(
    project: PathBuf,
    selector: &str,
    markdown: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, open_store};

    let project_dir = resolve_project_dir(&project)?;
    // See `IndexGuard`: declared before the store.
    let mut guard = IndexGuard::new(&project_dir, &project);
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    guard.arm();
    let sources = store.sources().map_err(map_store_error)?;
    let Some(source) = sources.first() else {
        return Err(CliRunError::command(
            "project_not_found",
            "project has no sources",
        ));
    };
    // `DAMSEL_NAV_INDEX=off` is the explicit way to read the facts; every
    // other mode answers from the index, built first when it is not fresh.
    let mode = IndexMode::from_env()?;
    let summary = if mode == IndexMode::Off {
        damsel_decomp::summarize_named(&store, source.source_id, selector)
    } else {
        damsel_decomp::summarize_named_indexed(&store, source.source_id, selector)
    };
    let report = summary
        .map_err(|e| match e {
            damsel_decomp::SummaryError::Store(error) => map_store_error(error),
            other => CliRunError::command("function_not_found", other.to_string()),
        })?;

    if markdown {
        print!("{}", damsel_decomp::render_summary_markdown(&report));
        return Ok(());
    }
    // The callers: the functions with a call to this one, from the index
    // or the facts as the listings choose.
    let callers = match report
        .function
        .strip_prefix("function:0x")
        .and_then(|hex| u64::from_str_radix(hex, 16).ok())
    {
        Some(address) => direct_callers(&store, mode, address)?,
        None => (Vec::new(), false),
    };
    guard.check()?;

    if output_settings.format == output::OutputFormat::Json {
        let mut summary = serde_json::to_value(&report).unwrap_or_default();
        summary["callers"] = callers
            .0
            .iter()
            .map(|(address, name)| serde_json::json!({ "address": format!("{address:#x}"), "name": name }))
            .collect();
        if callers.1 {
            summary["callers_truncated"] = serde_json::Value::Bool(true);
        }
        let value = serde_json::json!({
            "command": "summary",
            "summary": summary,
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
        for (address, name) in &callers.0 {
            println!("  caller  {address:#x}  {}", line_text(name));
        }
        if callers.1 {
            println!("  caller  ... more callers than the list holds");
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
