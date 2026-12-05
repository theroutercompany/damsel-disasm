use super::common::{
    AnalysisProjectMetaShim, CliRunError, OrphanIndexCleanup, analyzer_version, holds_no_store,
    map_store_error, project_json, resolve_project_dir,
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
    long_about = "Bring a project's navigation index up to date.\n\nThe index (`nav.db` beside `project.db`) is derived from the project store. `analyze` builds it; a missing, stale or damaged index is built again here. Reports `fresh` when the index already matched the project and `rebuilt` otherwise.\n\nWaits for another build of the same index, up to the index's lock timeout. Run while `analyze --refresh` or `batch` replaces the same project, it can fail or index the state before the analysis."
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
    // An `analyze --refresh` or `batch` beside this command can delete the
    // store once it is open here. The index would then be built into a
    // directory that holds no project, where it has no store to belong to.
    // Declared before the store and the index, so it runs after both are
    // closed, on every way out: it removes the index files if the store is
    // gone or empty by then, and nothing otherwise. Armed only once the
    // store has opened: before that, this command has written nothing.
    let mut cleanup = OrphanIndexCleanup::idle(&project_dir);
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    cleanup.arm();

    // Rows of the index's function table. They are counted as rows: a
    // layout that keys functions by source may hold one per source.
    let counts = |index: &nav::Nav| -> Result<(u64, u64), damsel_project::StoreError> {
        Ok((index.function_count(None)?, index.string_count(None)?))
    };
    let started = Instant::now();
    let (index, mut status) = if force {
        (
            super::demangle::rebuild_index(&store).map_err(map_store_error)?,
            NavStatus::Rebuilt,
        )
    } else {
        super::demangle::open_index(&store).map_err(map_store_error)?
    };
    // Freshness is read from the index's meta table only. An index that
    // opens as fresh but cannot be read is damaged: build it once more.
    let (function_rows, strings) = match counts(&index) {
        Ok(values) => values,
        Err(_) if status == NavStatus::Fresh => {
            drop(index);
            let index = super::demangle::rebuild_index(&store).map_err(map_store_error)?;
            status = NavStatus::Rebuilt;
            counts(&index).map_err(map_store_error)?
        }
        Err(error) => return Err(map_store_error(error)),
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;

    // Spelled from the project directory as given, like `project_path`.
    let nav_file = project_dir.join(nav::NAV_FILE);
    let bytes = ["", "-wal"]
        .iter()
        .map(|suffix| {
            let mut name = nav_file.as_os_str().to_owned();
            name.push(suffix);
            std::fs::metadata(name).map_or(0, |meta| meta.len())
        })
        .sum::<u64>();
    if holds_no_store(&project_dir) {
        // The same answer as for a project that was gone at the start.
        return Err(CliRunError::command(
            "project_not_found",
            format!("no project database found for `{}`", project.display()),
        ));
    }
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
