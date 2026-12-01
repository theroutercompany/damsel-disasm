use super::common::{
    AnalysisProjectMetaShim, CliRunError, analyzer_version, map_store_error, project_json,
    resolve_project_dir,
};
use crate::output;
use clap::Args;
use std::path::PathBuf;

#[derive(Debug, Args)]
#[group(id = "Refine")]
#[command(
    about = "Model-refine function names from context (provenance-tagged, undoable)",
    long_about = "Model refinement pass (plan feature 17).\n\nProposes renames for stripped functions from decompiler context (imports called, string references). Dry-run by default; --apply writes through the annotation layer with actor `model:heuristic-v1` — provenance-tagged, reviewable via `annotate --list`, undoable via `annotate --undo`."
)]
pub(crate) struct RefineArgs {
    pub(crate) project: PathBuf,
    #[arg(long, help = "Apply proposals (default: dry-run)")]
    pub(crate) apply: bool,
    #[arg(
        long,
        help = "Use the external-LLM refiner (env: DAMSEL_LLM_PROVIDER/API_KEY/MODEL/BASE_URL)"
    )]
    pub(crate) llm: bool,
}

pub(crate) fn handle_refine(
    project: PathBuf,
    apply: bool,
    llm: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, open_store};

    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let mut store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    if !damsel_recon_catalog::refine::supported(&store)
        .map_err(|e| CliRunError::command("refine_error", e))?
    {
        return Err(CliRunError::command(
            "refine_unsupported",
            "refinement v1 supports Mach-O image projects",
        ));
    }

    use damsel_recon_catalog::refine::{Refiner, apply_as, collect_contexts};

    let contexts = collect_contexts(&store).map_err(|e| CliRunError::command("refine_error", e))?;
    let proposals = if llm {
        let config = crate::llm_refiner::LlmConfig::from_env()
            .map_err(|e| CliRunError::command("refine_unconfigured", e))?;
        let refiner = crate::llm_refiner::LlmRefiner::new(config);
        refiner
            .propose(&contexts)
            .map_err(|e| CliRunError::command("refine_error", e))?
    } else {
        damsel_recon_catalog::refine::HeuristicRefiner
            .propose(&contexts)
            .map_err(|e| CliRunError::command("refine_error", e))?
    };
    let actor = if llm {
        let config = crate::llm_refiner::LlmConfig::from_env()
            .map_err(|e| CliRunError::command("refine_unconfigured", e))?;
        crate::llm_refiner::LlmRefiner::new(config).actor()
    } else {
        damsel_recon_catalog::refine::MODEL_ACTOR.to_string()
    };
    let applied = if apply {
        apply_as(&mut store, &proposals, &actor)
            .map_err(|e| CliRunError::command("refine_error", e))?
    } else {
        Vec::new()
    };

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "refine",
            "actor": actor,
            "applied": apply,
            "proposals": proposals.len(),
            "items": proposals.iter().map(|p| serde_json::json!({
                "address": format!("{:#x}", p.address),
                "current": p.current_name,
                "proposed": p.proposed_name,
                "evidence": p.evidence,
            })).collect::<Vec<_>>(),
            "applied_count": applied.len(),
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    println!(
        "refine (actor {actor}, {}):",
        if apply { "APPLY" } else { "dry-run" }
    );
    for proposal in &proposals {
        println!(
            "  {:#010x} {} -> {}  [{}]",
            proposal.address,
            proposal.current_name.as_deref().unwrap_or("(stripped)"),
            proposal.proposed_name,
            proposal.evidence
        );
    }
    if apply {
        println!("applied: {}", applied.len());
        println!(
            "review: damsel annotate {} --list   |   undo: damsel annotate {} --undo",
            project_dir.display(),
            project_dir.display()
        );
    } else {
        println!("dry-run: pass --apply to write through the annotation layer");
    }
    Ok(())
}
