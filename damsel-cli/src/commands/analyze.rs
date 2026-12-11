use super::common::{
    AnalysisProjectMetaShim, CliRunError, OrphanIndexCleanup, analyzer_version, load_image,
    looks_like_shared_cache, map_cache_error, map_store_error, project_dir_for, project_json,
    rebuild_nav_index, remove_project_dir, resolve_project_dir,
};
use crate::output;
use clap::{Args, Subcommand};
use damsel_macho::{ingest_binary_image, ingest_projected_cache_image};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn fresh_project_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("{nanos:016x}-{}", std::process::id())
}

fn map_ingest_error(error: damsel_macho::IngestError) -> CliRunError {
    CliRunError::command("ingest_error", error.to_string())
}

#[derive(Debug, Args)]
#[group(id = "Analyze")]
#[command(
    about = "Analyze a binary into a persistent project database (RE Power Wave 4)",
    long_about = "Analyze a binary into a persistent project database.\n\nCreates `<target>.damsel/` next to the target with a SQLite store, ingests sections/symbols/imports/ObjC as seed facts, and prints a summary. Existing projects require `--refresh` to rebuild.\n\nWith `--image <selector>`, `path` is a dyld shared cache root and the selected projected image is analyzed instead (`<cache>.<image>.damsel/`)."
)]
pub(crate) struct AnalyzeArgs {
    pub(crate) path: PathBuf,
    #[arg(
        long,
        value_name = "SELECTOR",
        help = "Analyze an image projected from a dyld shared cache (path is the cache root)"
    )]
    pub(crate) image: Option<String>,
    #[arg(long, help = "Delete and rebuild an existing project directory")]
    pub(crate) refresh: bool,
}

/// The error of the combined code passes, under the code of the pass
/// that failed.
fn code_pass_error(error: damsel_macho::CodePassError) -> CliRunError {
    match error {
        damsel_macho::CodePassError::Xref(error) => {
            CliRunError::command("xref_error", error.to_string())
        }
        damsel_macho::CodePassError::Recovery(error) => {
            CliRunError::command("recovery_error", error.to_string())
        }
    }
}

pub(crate) fn handle_analyze(
    path: PathBuf,
    refresh: bool,
    image_selector: Option<&str>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_macho::{harvest_strings, harvest_xrefs_and_recover};
    use damsel_project::{AnalysisProjectMeta, ProjectId, ProjectStore, open_store};

    if let Some(selector) = image_selector {
        return handle_analyze_cache_image(path, selector, refresh, output_settings);
    }

    if looks_like_shared_cache(&path) {
        return Err(CliRunError::command(
            "unsupported_input",
            "input is a dyld shared cache root; pass `--image <selector>` to analyze one projected image",
        ));
    }

    // Format branch (Wave 5B.2): ELF ingests seeds only — engine passes
    // (xrefs/recovery/strings) wait on the x86_64 decode mapper.
    let is_elf = std::fs::read(&path)
        .map(|bytes| bytes.len() >= 4 && bytes[0..4] == *b"\x7fELF")
        .unwrap_or(false);
    if is_elf {
        return handle_analyze_elf(path, refresh, output_settings);
    }

    let image = load_image(path.clone())?;
    let project_dir = project_dir_for(&path);
    if project_dir.exists() && !refresh {
        return Err(CliRunError::command(
            "project_exists",
            format!(
                "project already exists at `{}`; pass --refresh to rebuild",
                project_dir.display()
            ),
        ));
    }
    if refresh && project_dir.exists() {
        remove_project_dir(&project_dir)?;
    }
    let name = path
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_string());
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new(fresh_project_id()),
        name,
        analyzer_version: analyzer_version().to_string(),
    };
    let db_path = project_dir.join("project.db");
    let mut cleanup = OrphanIndexCleanup::new(&project_dir);
    let mut store =
        open_store(&db_path, damsel_project::Create::New, &meta).map_err(map_store_error)?;
    // One transaction per analysis (see the cache handler for rationale).
    store.begin_batch().map_err(map_store_error)?;
    let analysis = (|| {
        let outcome = ingest_binary_image(&mut store, &image, analyzer_version())
            .map_err(map_ingest_error)?;
        // Xref pass over seeded function windows (Wave 4 §4 pass 4–5).
        let function_addresses: Vec<u64> = damsel_project::function_summaries(&store)
            .map_err(map_store_error)?
            .iter()
            .map(|f| f.address)
            .collect();
        let (xref_outcome, recovery_outcome) = harvest_xrefs_and_recover(
            &mut store,
            &image,
            outcome.source_id,
            &function_addresses,
            analyzer_version(),
        )
        .map_err(code_pass_error)?;
        let strings_outcome =
            harvest_strings(&mut store, &image, outcome.source_id, analyzer_version())
                .map_err(|e| CliRunError::command("strings_error", e.to_string()))?;
        Ok::<_, CliRunError>((outcome, xref_outcome, recovery_outcome, strings_outcome))
    })();
    let (outcome, xref_outcome, recovery_outcome, strings_outcome) = match analysis {
        Ok(values) => {
            store.commit_batch().map_err(map_store_error)?;
            cleanup.committed();
            rebuild_nav_index(&store, &project_dir);
            values
        }
        Err(error) => {
            let _ = store.rollback_batch();
            return Err(error);
        }
    };
    let source_count = store.sources().map_err(map_store_error)?.len();
    let store_meta = store.meta().map_err(map_store_error)?;
    drop(store);

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "analyze",
            "project": store_meta,
            "project_path": project_dir.display().to_string(),
            "sources": source_count,
            "objects": outcome.object_count,
            "facts": outcome.fact_count,
            "function_windows": xref_outcome.function_windows,
            "xrefs": xref_outcome.xref_count,
            "function_bounds": recovery_outcome.bounds,
            "rank6_seeded": recovery_outcome.rank6_seeded,
            "recovery_problems": recovery_outcome.problems,
            "strings": strings_outcome.strings,
        });
        println!("{}", project_json(value));
    } else {
        println!("analyzed -> {}", project_dir.display());
        println!("  project_id  = {}", store_meta.project_id);
        println!("  sources     = {source_count}");
        println!("  objects     = {}", outcome.object_count);
        println!("  facts       = {}", outcome.fact_count);
        println!(
            "  xrefs       = {} ({} function windows)",
            xref_outcome.xref_count, xref_outcome.function_windows
        );
        println!(
            "  bounds      = {} ({} rank-6, {} problems)",
            recovery_outcome.bounds, recovery_outcome.rank6_seeded, recovery_outcome.problems
        );
        println!("  strings     = {}", strings_outcome.strings);
    }
    Ok(())
}

/// Analyze one image projected from a dyld shared cache (Wave 1 cache ingest
/// mapping): the project is anchored in the cache vmaddr space and carries
/// a `target.json` so later commands can re-project the same image.
fn handle_analyze_cache_image(
    cache_path: PathBuf,
    selector: &str,
    refresh: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_macho::{harvest_strings, harvest_xrefs_and_recover, inspect_shared_cache};
    use damsel_project::{
        AnalysisProjectMeta, Create, ProjectId, ProjectStore, ProjectTarget, open_store,
        write_project_target,
    };

    let session = inspect_shared_cache(&cache_path).map_err(map_cache_error)?;
    let projected = session.project_image(selector).map_err(map_cache_error)?;
    let provenance = &projected.provenance;

    let cache_file_name = cache_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "dyld_shared_cache".to_string());
    let mut image_component = sanitize_project_component(&provenance.basename);
    // Caches ship images that share a basename (`/usr/lib/libz.1.dylib` and
    // its iOSSupport twin). Only those get the image index in the name, so
    // every other project keeps its directory.
    let same_basename = session.cache().images_by_basename(&provenance.basename);
    if same_basename.len() > 1 {
        image_component = format!("{image_component}.{}", provenance.image_id.image_index());
    }
    let project_dir = cache_project_dir(&cache_path, &cache_file_name, &image_component);

    if project_dir.exists() && !refresh {
        return Err(CliRunError::command(
            "project_exists",
            format!(
                "project already exists at `{}`; pass --refresh to rebuild",
                project_dir.display()
            ),
        ));
    }
    if refresh && project_dir.exists() {
        remove_project_dir(&project_dir)?;
    }

    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new(fresh_project_id()),
        name: format!("{cache_file_name}.{}", provenance.basename),
        analyzer_version: analyzer_version().to_string(),
    };
    let db_path = project_dir.join("project.db");
    let mut cleanup = OrphanIndexCleanup::new(&project_dir);
    let mut store = open_store(&db_path, Create::New, &meta).map_err(map_store_error)?;
    // One transaction for the whole analysis: WAL commits once instead of
    // once per fact. Large cache images emit >10^5 facts, and autocommit
    // fsync-per-fact turns a seconds-long ingest into minutes.
    store.begin_batch().map_err(map_store_error)?;
    let analysis = (|| {
        let outcome = ingest_projected_cache_image(&mut store, &projected, analyzer_version())
            .map_err(map_ingest_error)?;
        let function_addresses: Vec<u64> = damsel_project::function_summaries(&store)
            .map_err(map_store_error)?
            .iter()
            .map(|f| f.address)
            .collect();
        let (xref_outcome, recovery_outcome) = harvest_xrefs_and_recover(
            &mut store,
            &projected.image,
            outcome.source_id,
            &function_addresses,
            analyzer_version(),
        )
        .map_err(code_pass_error)?;
        let strings_outcome = harvest_strings(
            &mut store,
            &projected.image,
            outcome.source_id,
            analyzer_version(),
        )
        .map_err(|e| CliRunError::command("strings_error", e.to_string()))?;
        Ok::<_, CliRunError>((outcome, xref_outcome, recovery_outcome, strings_outcome))
    })();
    let (outcome, xref_outcome, recovery_outcome, strings_outcome) = match analysis {
        Ok(values) => {
            store.commit_batch().map_err(map_store_error)?;
            cleanup.committed();
            values
        }
        Err(error) => {
            let _ = store.rollback_batch();
            return Err(error);
        }
    };

    let source_count = store.sources().map_err(map_store_error)?.len();
    let store_meta = store.meta().map_err(map_store_error)?;

    // Descriptor after the commit: a failed analysis leaves no promise of a
    // usable target. Before the index: an index build that fails or is
    // stopped must not leave committed facts without their target.
    let descriptor_cache_path =
        std::fs::canonicalize(&cache_path).unwrap_or_else(|_| cache_path.clone());
    write_project_target(
        &project_dir,
        &ProjectTarget::shared_cache_image(
            descriptor_cache_path.display().to_string(),
            selector,
            provenance.install_name.clone(),
            provenance.cache_uuid.clone(),
            provenance.image_id.image_index(),
        ),
    )
    .map_err(|e| CliRunError::command("target_write_error", e.to_string()))?;
    rebuild_nav_index(&store, &project_dir);
    drop(store);

    let image_json = serde_json::json!({
        "install_name": provenance.install_name,
        "basename": provenance.basename,
        "cache_uuid": provenance.cache_uuid,
        "image_index": provenance.image_id.image_index(),
        "member": provenance.member_name,
        "image_base": format!("{:#x}", provenance.image_base_vmaddr),
    });
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "analyze",
            "project": store_meta,
            "project_path": project_dir.display().to_string(),
            "source_kind": "shared_cache_projected_image",
            "image": image_json,
            "sources": source_count,
            "objects": outcome.object_count,
            "facts": outcome.fact_count,
            "function_windows": xref_outcome.function_windows,
            "xrefs": xref_outcome.xref_count,
            "function_bounds": recovery_outcome.bounds,
            "rank6_seeded": recovery_outcome.rank6_seeded,
            "recovery_problems": recovery_outcome.problems,
            "strings": strings_outcome.strings,
        });
        println!("{}", project_json(value));
    } else {
        println!("analyzed -> {}", project_dir.display());
        println!("  project_id  = {}", store_meta.project_id);
        println!("  source      = shared_cache_projected_image");
        println!(
            "  image       = {} (cache {} #{}, member {})",
            provenance.install_name,
            provenance.cache_uuid,
            provenance.image_id.image_index(),
            provenance.member_name
        );
        println!("  sources     = {source_count}");
        println!("  objects     = {}", outcome.object_count);
        println!("  facts       = {}", outcome.fact_count);
        println!(
            "  xrefs       = {} ({} function windows)",
            xref_outcome.xref_count, xref_outcome.function_windows
        );
        println!(
            "  bounds      = {} ({} rank-6, {} problems)",
            recovery_outcome.bounds, recovery_outcome.rank6_seeded, recovery_outcome.problems
        );
        println!("  strings     = {}", strings_outcome.strings);
    }
    Ok(())
}

fn sanitize_project_component(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "image".to_string()
    } else {
        cleaned
    }
}

/// Cache projects default to the cache's directory. System caches live on
/// read-only volumes, so fall back to a per-user projects root
/// (`DAMSEL_PROJECTS_DIR`, else `~/Library/Application Support/damsel/projects`).
fn cache_project_dir(cache_path: &Path, cache_file_name: &str, image_component: &str) -> PathBuf {
    let dir_name = format!("{cache_file_name}.{image_component}.damsel");
    let writable_parent = cache_path.parent().filter(|parent| dir_is_writable(parent));
    match writable_parent {
        Some(parent) => parent.join(dir_name),
        None => projects_root().join(dir_name),
    }
}

fn projects_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("DAMSEL_PROJECTS_DIR") {
        return PathBuf::from(dir);
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("Library/Application Support/damsel/projects");
    }
    std::env::temp_dir().join("damsel-projects")
}

fn dir_is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".damsel-write-probe-{}", std::process::id()));
    match std::fs::write(&probe, b"") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[derive(Debug, Args)]
#[group(id = "Batch")]
#[command(about = "Batch-analyze a list of binaries, writing JSONL results (Wave 7)")]
pub(crate) struct BatchArgs {
    #[arg(long, help = "File with one binary path per line")]
    pub(crate) inputs: PathBuf,
    #[arg(long, help = "Output directory for per-target results")]
    pub(crate) out: PathBuf,
    #[arg(long, help = "Continue on per-target failures (default) or stop")]
    pub(crate) fail_fast: bool,
}

pub(crate) fn handle_batch(
    inputs: PathBuf,
    out_dir: PathBuf,
    fail_fast: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let list = std::fs::read_to_string(&inputs)
        .map_err(|e| CliRunError::command("invalid_args", format!("{}: {e}", inputs.display())))?;
    std::fs::create_dir_all(&out_dir)
        .map_err(|e| CliRunError::command("store_error", format!("{}: {e}", out_dir.display())))?;
    let results_path = out_dir.join("batch.jsonl");
    let mut results = std::fs::File::create(&results_path).map_err(|e| {
        CliRunError::command("store_error", format!("{}: {e}", results_path.display()))
    })?;

    let write_error = |e: std::io::Error| {
        CliRunError::command("store_error", format!("{}: {e}", results_path.display()))
    };

    use std::io::Write;
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut used_dirs = BTreeSet::new();
    for line in list.lines().filter(|l| !l.trim().is_empty()) {
        let path = std::path::PathBuf::from(line.trim());
        let entry = match run_batch_target(&path, &out_dir, &mut used_dirs) {
            Ok(entry) => {
                passed += 1;
                entry
            }
            Err(entry) => {
                failed += 1;
                if fail_fast {
                    writeln!(
                        results,
                        "{}",
                        serde_json::to_string(&entry).unwrap_or_default()
                    )
                    .map_err(write_error)?;
                    return Err(CliRunError::command(
                        "batch_failed",
                        format!("{} failed (fail-fast)", path.display()),
                    ));
                }
                entry
            }
        };
        writeln!(
            results,
            "{}",
            serde_json::to_string(&entry).unwrap_or_default()
        )
        .map_err(write_error)?;
    }

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "batch",
            "passed": passed,
            "failed": failed,
            "results": results_path.display().to_string(),
        });
        println!("{}", project_json(value));
    } else {
        println!(
            "batch: {passed} passed, {failed} failed -> {}",
            results_path.display()
        );
    }
    if failed > 0 {
        return Err(CliRunError::command(
            "batch_failed",
            format!(
                "{failed} of {} targets failed; see {}",
                passed + failed,
                results_path.display()
            ),
        ));
    }
    Ok(())
}

fn run_batch_target(
    path: &std::path::Path,
    out_dir: &std::path::Path,
    used_dirs: &mut BTreeSet<String>,
) -> Result<serde_json::Value, serde_json::Value> {
    let name = path
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "target".into());

    let is_elf = std::fs::read(path)
        .map(|bytes| bytes.len() >= 4 && bytes[0..4] == *b"\x7fELF")
        .unwrap_or(false);

    // A later input with the same stem (`libfoo.dylib` from two SDKs) gets a
    // numbered directory instead of replacing a project made in this run.
    // Stems compare without case: `Foo` and `foo` share a directory on a
    // case-insensitive volume.
    let mut dir_name = format!("{name}.damsel");
    let mut copy = 1;
    while !used_dirs.insert(dir_name.to_lowercase()) {
        copy += 1;
        dir_name = format!("{name}-{copy}.damsel");
    }
    let project_dir = out_dir.join(dir_name);
    if project_dir.exists()
        && let Err(error) = remove_project_dir(&project_dir)
    {
        return Err(serde_json::json!({
            "input": line_of(path),
            "status": "error",
            "error": error.code,
            "message": error.message,
        }));
    }
    let meta = damsel_project::AnalysisProjectMeta {
        project_id: damsel_project::ProjectId::new(format!("batch-{name}")),
        name: name.clone(),
        analyzer_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    let db_path = project_dir.join("project.db");
    let mut cleanup = OrphanIndexCleanup::new(&project_dir);
    let Ok(mut store) = damsel_project::open_store(&db_path, damsel_project::Create::New, &meta)
    else {
        return Err(
            serde_json::json!({"input": line_of(path), "status": "error", "error": "store_create_failed"}),
        );
    };

    // One transaction per target: one fsync instead of one per fact.
    if let Err(error) = store.begin_batch() {
        return Err(
            serde_json::json!({"input": line_of(path), "status": "error", "error": error.to_string()}),
        );
    }
    let mut diagnostics: Vec<serde_json::Value> = Vec::new();
    let outcome = if is_elf {
        match damsel_elf::load(path) {
            Ok(image) => {
                damsel_elf::ingest_elf_image(&mut store, &image, env!("CARGO_PKG_VERSION"))
                    .map(|o| (o.source_id, o.fact_count))
                    .map_err(|e| e.to_string())
            }
            Err(e) => Err(e.to_string()),
        }
    } else {
        match damsel_macho::load(path) {
            Ok(image) => {
                diagnostics = image
                    .diagnostics()
                    .iter()
                    .map(|d| {
                        serde_json::json!({"table": d.table.as_str(), "message": d.message})
                    })
                    .collect();
                crate::commands::common::warn_load_diagnostics(&image);
                damsel_macho::ingest_binary_image(&mut store, &image, env!("CARGO_PKG_VERSION"))
                    .map(|o| (o.source_id, o.fact_count))
                    .map_err(|e| e.to_string())
            }
            Err(e) => Err(e.to_string()),
        }
    };
    let outcome = match outcome {
        Ok(counts) => store
            .commit_batch()
            .map(|()| {
                cleanup.committed();
                rebuild_nav_index(&store, &project_dir);
                counts
            })
            .map_err(|e| e.to_string()),
        Err(error) => {
            let _ = store.rollback_batch();
            Err(error)
        }
    };

    match outcome {
        Ok((_source_id, fact_count)) => {
            let mut entry = serde_json::json!({
                "input": line_of(path),
                "status": "ok",
                "project": project_dir.display().to_string(),
                "target": name,
                "format": if is_elf { "elf" } else { "macho" },
                "facts": fact_count,
            });
            // The tables the loader skipped, so a result line does not
            // look cleaner than the file was.
            if !diagnostics.is_empty() {
                entry["diagnostics"] = serde_json::Value::Array(diagnostics);
            }
            Ok(entry)
        }
        Err(error) => Err(serde_json::json!({
            "input": line_of(path),
            "status": "error",
            "error": error,
        })),
    }
}

fn line_of(path: &std::path::Path) -> String {
    path.display().to_string()
}

fn handle_analyze_elf(
    path: PathBuf,
    refresh: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{AnalysisProjectMeta, ProjectId, ProjectStore, open_store};

    let image = damsel_elf::load(&path)
        .map_err(|e| CliRunError::command("unsupported_input", e.to_string()))?;
    let project_dir = project_dir_for(&path);
    if project_dir.exists() && !refresh {
        return Err(CliRunError::command(
            "project_exists",
            format!(
                "project already exists at `{}`; pass --refresh to rebuild",
                project_dir.display()
            ),
        ));
    }
    if refresh && project_dir.exists() {
        remove_project_dir(&project_dir)?;
    }
    let name = path
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_string());
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new(fresh_project_id()),
        name,
        analyzer_version: analyzer_version().to_string(),
    };
    let mut cleanup = OrphanIndexCleanup::new(&project_dir);
    let mut store = open_store(
        &project_dir.join("project.db"),
        damsel_project::Create::New,
        &meta,
    )
    .map_err(map_store_error)?;
    // One transaction per analysis, as in `handle_analyze`.
    store.begin_batch().map_err(map_store_error)?;
    let analysis = (|| {
        let outcome = damsel_elf::ingest_elf_image(&mut store, &image, analyzer_version())
            .map_err(|e| CliRunError::command("ingest_error", e.to_string()))?;
        // Engine passes for ELF (xrefs + bounds via the x86_64 decoder).
        let seed_addresses: Vec<u64> = damsel_project::function_summaries(&store)
            .map_err(map_store_error)?
            .iter()
            .map(|f| f.address)
            .collect();
        let engine = damsel_elf::harvest_elf_xrefs(
            &mut store,
            &image,
            outcome.source_id,
            &seed_addresses,
            analyzer_version(),
        )
        .map_err(|e| CliRunError::command("engine_error", e.to_string()))?;
        let strings_outcome = damsel_elf::harvest_elf_strings(
            &mut store,
            &image,
            outcome.source_id,
            analyzer_version(),
        )
        .map_err(|e| CliRunError::command("strings_error", e.to_string()))?;
        Ok::<_, CliRunError>((outcome, engine, strings_outcome))
    })();
    let (outcome, engine, strings_outcome) = match analysis {
        Ok(values) => {
            store.commit_batch().map_err(map_store_error)?;
            cleanup.committed();
            rebuild_nav_index(&store, &project_dir);
            values
        }
        Err(error) => {
            let _ = store.rollback_batch();
            return Err(error);
        }
    };
    let source_count = store.sources().map_err(map_store_error)?.len();
    drop(store);
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "analyze",
            "project": meta,
            "project_path": project_dir.display().to_string(),
            "sources": source_count,
            "objects": outcome.object_count,
            "facts": outcome.fact_count,
            "xrefs": engine.xref_count,
            "function_bounds": engine.bounds,
            "strings": strings_outcome.strings,
        });
        println!("{}", project_json(value));
    } else {
        println!("analyzed -> {}", project_dir.display());
        println!("  project_id  = {}", meta.project_id);
        println!(
            "  arch        = {} (ELF, {})",
            image.architecture,
            if image.is_relocatable {
                "object file"
            } else if image.is_position_independent {
                "PIE"
            } else {
                "static"
            }
        );
        if let Some(soname) = &image.soname {
            println!("  soname      = {soname}");
        }
        println!("  objects     = {}", outcome.object_count);
        println!("  facts       = {}", outcome.fact_count);
        println!(
            "  xrefs       = {} ({} function bounds)",
            engine.xref_count, engine.bounds
        );
        println!("  strings     = {}", strings_outcome.strings);
    }
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Project")]
#[command(about = "Inspect or export an analysis project database")]
pub(crate) struct ProjectArgs {
    #[command(subcommand)]
    pub(crate) command: ProjectCommand,
}

#[derive(Debug, Subcommand)]
pub(crate) enum ProjectCommand {
    #[command(about = "Show project metadata, sources, and fact counts")]
    Show { project: PathBuf },
    #[command(about = "Write the canonical deterministic export")]
    Export {
        project: PathBuf,
        #[arg(long, help = "Output file (defaults to stdout, bytes verbatim)")]
        out: Option<PathBuf>,
    },
}

pub(crate) fn handle_project_command(
    command: ProjectCommand,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, open_store};

    let version = analyzer_version().to_string();
    match command {
        ProjectCommand::Show { project } => {
            let project_dir = resolve_project_dir(&project)?;
            let meta_for_open = AnalysisProjectMetaShim::meta_for_open(&version);
            let store = open_store(
                &project_dir.join("project.db"),
                Create::Existing,
                &meta_for_open,
            )
            .map_err(map_store_error)?;
            let meta = store.meta().map_err(map_store_error)?;
            let sources = store.sources().map_err(map_store_error)?;
            let facts = store.fact_count().map_err(map_store_error)?;
            if output_settings.format == output::OutputFormat::Json {
                let value = serde_json::json!({
                    "command": "project_show",
                    "project": meta,
                    "sources": sources.iter().map(|s| serde_json::json!({
                        "source_id": s.source_id,
                        "kind": s.kind.as_str(),
                        "label": s.label,
                        "address_spaces": s.address_spaces.iter().map(|a| a.as_str()).collect::<Vec<_>>(),
                    })).collect::<Vec<_>>(),
                    "facts": facts,
                });
                println!("{}", project_json(value));
            } else {
                println!("project {} ({})", meta.name, meta.project_id);
                println!("  analyzer = {}", meta.analyzer_version);
                for source in &sources {
                    println!(
                        "  source {}/{} {} {:?}",
                        source.source_id,
                        source.kind,
                        source.label.as_deref().unwrap_or(""),
                        source
                            .address_spaces
                            .iter()
                            .map(|a| a.as_str())
                            .collect::<Vec<_>>()
                    );
                }
                println!("  facts    = {facts}");
            }
        }
        ProjectCommand::Export { project, out } => {
            let project_dir = resolve_project_dir(&project)?;
            let meta_for_open = AnalysisProjectMetaShim::meta_for_open(&version);
            let store = open_store(
                &project_dir.join("project.db"),
                Create::Existing,
                &meta_for_open,
            )
            .map_err(map_store_error)?;
            let bytes = store.export_canonical().map_err(map_store_error)?;
            match out {
                Some(path) => {
                    std::fs::write(&path, &bytes).map_err(|e| {
                        CliRunError::command(
                            "store_error",
                            format!("failed to write {}: {e}", path.display()),
                        )
                    })?;
                    if output_settings.format == output::OutputFormat::Text {
                        println!("wrote {} bytes to {}", bytes.len(), path.display());
                    } else {
                        println!(
                            "{}",
                            project_json(serde_json::json!({
                                "command": "project_export",
                                "path": path.display().to_string(),
                                "bytes": bytes.len(),
                            }))
                        );
                    }
                }
                None => {
                    use std::io::Write;
                    std::io::stdout()
                        .write_all(&bytes)
                        .map_err(|e| CliRunError::command("store_error", e.to_string()))?;
                }
            }
        }
    }
    Ok(())
}
