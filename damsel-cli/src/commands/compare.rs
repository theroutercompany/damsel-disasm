use super::common::{
    AnalysisProjectMetaShim, CliRunError, analyzer_version, load_project_image, map_store_error,
    project_json, resolve_project_dir,
};
use crate::output;
use std::path::PathBuf;

pub(crate) fn handle_match(
    left: PathBuf,
    right: PathBuf,
    transfer: bool,
    fuzzy: bool,
    threshold: f64,
    actor: Option<&str>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let left_dir = resolve_project_dir(&left)?;
    let right_dir = resolve_project_dir(&right)?;
    let left_store = damsel_recon_catalog::matching::open_project(&left_dir)
        .map_err(|e| CliRunError::command("store_error", e))?;
    let mut right_store = damsel_recon_catalog::matching::open_project(&right_dir)
        .map_err(|e| CliRunError::command("store_error", e))?;
    let left_image = load_project_image(&left_dir)?;
    let right_image = load_project_image(&right_dir)?;

    let (matches, fuzzy_matches) = damsel_recon_catalog::matching::match_projects_tiered(
        &left_store,
        &right_store,
        &left_image,
        &right_image,
        if fuzzy { threshold } else { 1.1 }, // disabled without --fuzzy
    )
    .map_err(|e| CliRunError::command("match_error", e))?;

    let transfers = if transfer {
        damsel_recon_catalog::matching::transfer_renames(
            &matches,
            &left_store,
            &mut right_store,
            actor.unwrap_or("match"),
        )
        .map_err(|e| CliRunError::command("match_error", e))?
    } else {
        Vec::new()
    };

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "match",
            "matches": matches.len(),
            "fuzzy_matches": fuzzy_matches.iter().map(|m| serde_json::json!({
                "left": format!("{:#x}", m.left_address),
                "right": format!("{:#x}", m.right_address),
                "right_name": m.right_name,
                "score": m.score,
                "instructions": m.instruction_count,
            })).collect::<Vec<_>>(),
            "pairs": matches.iter().map(|m| serde_json::json!({
                "left": format!("{:#x}", m.left_address),
                "right": format!("{:#x}", m.right_address),
                "right_name": m.right_name,
                "instructions": m.instruction_count,
                "tier": m.tier,
            })).collect::<Vec<_>>(),
            "transferred": transfers.len(),
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    println!("matches: {} (tier: shape-exact)", matches.len());
    if fuzzy {
        println!(
            "fuzzy matches: {} (threshold {threshold})",
            fuzzy_matches.len()
        );
        for m in fuzzy_matches.iter().take(20) {
            println!(
                "  {:#010x} ~ {:#010x}  {}  (score {:.2})",
                m.left_address,
                m.right_address,
                m.right_name.as_deref().unwrap_or("(stripped)"),
                m.score
            );
        }
    }
    for m in matches.iter().take(20) {
        println!(
            "  {:#010x} -> {:#010x}  {}",
            m.left_address,
            m.right_address,
            m.right_name.as_deref().unwrap_or("(stripped)")
        );
    }
    if transfer {
        println!("transferred renames: {}", transfers.len());
        for (address, name) in transfers.iter().take(10) {
            println!("  {address:#010x} -> {name}");
        }
    }
    Ok(())
}

pub(crate) fn handle_timeline(
    projects: Vec<PathBuf>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_decomp::{IntervalInput, build_timeline};
    use damsel_project::ProjectStore as _;

    if projects.len() < 2 {
        return Err(CliRunError::invalid_args(
            "timeline needs at least two analyzed projects, oldest first",
        ));
    }

    // Resolve and open every project once; pair the consecutive ones.
    let mut dirs = Vec::new();
    for project in &projects {
        dirs.push(resolve_project_dir(project)?);
    }

    let mut intervals: Vec<IntervalInput> = Vec::new();
    let mut version_names: Vec<String> = Vec::new();
    for pair in dirs.windows(2) {
        let (left_dir, right_dir) = (&pair[0], &pair[1]);
        let meta = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
        let left_store = damsel_project::open_store(
            &left_dir.join("project.db"),
            damsel_project::Create::Existing,
            &meta,
        )
        .map_err(map_store_error)?;
        let right_store = damsel_project::open_store(
            &right_dir.join("project.db"),
            damsel_project::Create::Existing,
            &meta,
        )
        .map_err(map_store_error)?;
        let left_name = left_store.meta().map_err(map_store_error)?.name;
        let right_name = right_store.meta().map_err(map_store_error)?.name;
        if intervals.is_empty() {
            version_names.push(left_name.clone());
        }
        version_names.push(right_name.clone());

        let left_image = load_project_image(left_dir)?;
        let right_image = load_project_image(right_dir)?;
        let left_shapes = damsel_recon_catalog::matching::shape_map(&left_store, &left_image).ok();
        let right_shapes =
            damsel_recon_catalog::matching::shape_map(&right_store, &right_image).ok();
        let report = damsel_decomp::diff_functions_with_shapes(
            &left_store,
            &right_store,
            &left_name,
            &right_name,
            left_shapes.as_ref(),
            right_shapes.as_ref(),
        )
        .map_err(|e| CliRunError::command("diff_error", e.to_string()))?;

        // Pseudocode deltas per matched pair (changed intervals).
        let left_functions = crate::taint::lifted_functions(left_dir)
            .map_err(|e| CliRunError::command("diff_error", e))?
            .0;
        let right_functions = crate::taint::lifted_functions(right_dir)
            .map_err(|e| CliRunError::command("diff_error", e))?
            .0;
        let mut changed_pairs = std::collections::BTreeSet::new();
        for matched in &report.matched {
            if let (Some(left_fn), Some(right_fn)) = (
                left_functions.get(&matched.left_address),
                right_functions.get(&matched.right_address),
            ) {
                let name = matched
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("sub_{:x}", matched.left_address));
                let diff = damsel_decomp::diff_pseudocode(&name, left_fn, right_fn);
                if diff.added + diff.removed > 0 {
                    changed_pairs.insert((matched.left_address, matched.right_address));
                }
            }
        }

        intervals.push(IntervalInput {
            report,
            changed_pairs,
        });
    }

    let timeline = build_timeline(&intervals);

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "timeline",
            "versions": version_names,
            "functions": timeline,
        });
        println!("{}", project_json(value));
        return Ok(());
    }

    println!(
        "timeline: {} versions ({})",
        version_names.len(),
        version_names.join(" -> ")
    );
    println!("  legend: + born  c changed this interval  · stable  x died  - absent");
    println!();
    for history in &timeline {
        let name = history.name.as_deref().unwrap_or("(stripped)");
        println!("  {}  {}", history.timeline_text(), name);
    }
    Ok(())
}

pub(crate) fn handle_diff(
    left: PathBuf,
    right: PathBuf,
    markdown: bool,
    html: bool,
    port: bool,
    pseudocode: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, open_store};

    let left_dir = resolve_project_dir(&left)?;
    let right_dir = resolve_project_dir(&right)?;
    let meta_l = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let meta_r = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let left_store = open_store(&left_dir.join("project.db"), Create::Existing, &meta_l)
        .map_err(map_store_error)?;
    let mut right_store = open_store(&right_dir.join("project.db"), Create::Existing, &meta_r)
        .map_err(map_store_error)?;
    let left_name = left_store.meta().map_err(map_store_error)?.name;
    let right_name = right_store.meta().map_err(map_store_error)?.name;

    // Diff v2: the shape tier pairs same-body functions across
    // address/name changes; both images materialize once for it.
    let left_image = load_project_image(&left_dir).ok();
    let right_image = load_project_image(&right_dir).ok();
    let (left_shapes, right_shapes) = match (&left_image, &right_image) {
        (Some(left_image), Some(right_image)) => (
            damsel_recon_catalog::matching::shape_map(&left_store, left_image).ok(),
            damsel_recon_catalog::matching::shape_map(&right_store, right_image).ok(),
        ),
        _ => (None, None),
    };
    let report = damsel_decomp::diff_functions_with_shapes(
        &left_store,
        &right_store,
        &left_name,
        &right_name,
        left_shapes.as_ref(),
        right_shapes.as_ref(),
    )
    .map_err(|e| CliRunError::command("diff_error", e.to_string()))?;

    // Pseudocode diff (plan feature 16, slice 2): LCS line diff over
    // the decompiled text of every matched pair.
    let pseudocode_diffs: Vec<damsel_decomp::PseudocodeDiff> = if pseudocode {
        if let (Some(left_image), Some(right_image)) = (&left_image, &right_image) {
            let left_functions = crate::taint::lifted_functions(&left_dir)
                .map_err(|e| CliRunError::command("diff_error", e))?
                .0;
            let right_functions = crate::taint::lifted_functions(&right_dir)
                .map_err(|e| CliRunError::command("diff_error", e))?
                .0;
            let _ = (left_image, right_image);
            report
                .matched
                .iter()
                .filter_map(|m| {
                    let left_fn = left_functions.get(&m.left_address)?;
                    let right_fn = right_functions.get(&m.right_address)?;
                    let name = m
                        .name
                        .clone()
                        .unwrap_or_else(|| format!("sub_{:x}", m.left_address));
                    Some(damsel_decomp::diff_pseudocode(&name, left_fn, right_fn))
                })
                .collect()
        } else {
            return Err(CliRunError::command(
                "diff_error",
                "pseudocode diff requires both project images",
            ));
        }
    } else {
        Vec::new()
    };

    if !pseudocode_diffs.is_empty()
        && output_settings.format != output::OutputFormat::Json
        && !markdown
        && !html
    {
        println!("pseudocode diffs ({} pairs):", pseudocode_diffs.len());
        for diff in &pseudocode_diffs {
            println!(
                "  {} {} lines -> {} (+{} -{})",
                diff.function, diff.left_lines, diff.right_lines, diff.added, diff.removed
            );
            for line in diff.lines.iter().filter(|l| l.kind != "same").take(8) {
                let marker = if line.kind == "add" { '+' } else { '-' };
                println!("    {marker} {}", line.text);
            }
        }
    }

    if port {
        let pairs: Vec<damsel_recon_catalog::matching::FunctionMatch> = report
            .matched
            .iter()
            .map(|m| damsel_recon_catalog::matching::FunctionMatch {
                left_address: m.left_address,
                right_address: m.right_address,
                right_name: m.name.clone(),
                instruction_count: 0,
                tier: "diff-port",
            })
            .collect();
        let applied = damsel_recon_catalog::matching::transfer_renames(
            &pairs,
            &left_store,
            &mut right_store,
            "diff-port",
        )
        .map_err(|e| CliRunError::command("diff_error", e))?;
        if output_settings.format == output::OutputFormat::Json {
            println!(
                "{}",
                project_json(serde_json::json!({ "ported": applied.len() }))
            );
        } else {
            println!("ported renames: {}", applied.len());
        }
    }

    if markdown {
        print!("{}", damsel_decomp::render_diff_markdown(&report));
        return Ok(());
    }
    if html {
        print!("{}", damsel_decomp::render_diff_html(&report));
        return Ok(());
    }

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "diff",
            "report": serde_json::to_value(&report).unwrap_or_default(),
            "pseudocode_diffs": pseudocode_diffs,
        });
        println!("{}", project_json(value));
    } else {
        println!("diff: {} -> {}", report.left_name, report.right_name);
        println!("  matched: {}", report.matched.len());
        for m in &report.matched {
            let name = m.name.as_deref().unwrap_or("?");
            let strategy = match m.strategy {
                damsel_decomp::MatchStrategy::ExactSymbol => "symbol",
                damsel_decomp::MatchStrategy::ExactAddress => "address",
                damsel_decomp::MatchStrategy::Shape => "shape",
                damsel_decomp::MatchStrategy::Structural => "structural",
            };
            println!(
                "  = {name:<32} {:#010x} -> {:#010x} ({strategy})",
                m.left_address, m.right_address
            );
        }
        println!("  added:   {}", report.added.len());
        for f in &report.added {
            let name = f.name.as_deref().unwrap_or("?");
            println!("  + {name:<32} {:#010x}", f.address);
        }
        println!("  removed: {}", report.removed.len());
        for f in &report.removed {
            let name = f.name.as_deref().unwrap_or("?");
            println!("  - {name:<32} {:#010x}", f.address);
        }
    }
    Ok(())
}
