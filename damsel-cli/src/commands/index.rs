use super::common::{
    AnalysisProjectMetaShim, CliRunError, analyzer_version, map_store_error, project_json,
    resolve_project_dir,
};
use crate::output;
use clap::Args;
use damsel_project::nav::{self, NavStatus};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Debug, Args)]
#[group(id = "Index")]
#[command(
    about = "Bring a project's navigation index up to date",
    long_about = "Bring a project's navigation index up to date.\n\nThe index (`nav.db` beside `project.db`) is derived from the project store. `analyze` builds it; a missing, stale or damaged index is built again here. Reports `fresh` when the index already matched the project and `rebuilt` otherwise.\n\nWaits for a running writer of the same project instead of failing."
)]
pub(crate) struct IndexArgs {
    #[arg(help = "Project directory or analyzed binary")]
    pub(crate) project: PathBuf,
    #[arg(long, help = "Rebuild the index even when it is fresh")]
    pub(crate) force: bool,
}

pub(crate) fn handle_index(
    args: IndexArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, open_store};

    let IndexArgs { project, force } = args;
    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;

    let started = Instant::now();
    let (index, status) = if force {
        (
            nav::rebuild(&store).map_err(map_store_error)?,
            NavStatus::Rebuilt,
        )
    } else {
        nav::open(&store).map_err(map_store_error)?
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    // Rows of the index's function table, not distinct addresses: a
    // project with several sources may hold one row per source.
    let function_rows = index.function_count(None).map_err(map_store_error)?;
    let strings = index.string_count(None).map_err(map_store_error)?;
    drop(index);

    let nav_file = nav::nav_path(&store).unwrap_or_else(|| project_dir.join(nav::NAV_FILE));
    let bytes = ["", "-wal"]
        .iter()
        .map(|suffix| {
            let mut name = nav_file.as_os_str().to_owned();
            name.push(suffix);
            std::fs::metadata(name).map_or(0, |meta| meta.len())
        })
        .sum::<u64>();
    let status = match status {
        NavStatus::Fresh => "fresh",
        NavStatus::Rebuilt => "rebuilt",
    };

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "index",
            "project_path": project_dir.display().to_string(),
            "index_path": nav_file.display().to_string(),
            "status": status,
            "function_rows": function_rows,
            "strings": strings,
            "bytes": bytes,
            "elapsed_ms": elapsed_ms,
        });
        println!("{}", project_json(value));
    } else {
        println!("index {status} -> {}", nav_file.display());
        println!("  function_rows = {function_rows}");
        println!("  strings       = {strings}");
        println!("  bytes         = {bytes}");
        println!("  elapsed_ms    = {elapsed_ms}");
    }
    Ok(())
}
