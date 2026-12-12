use super::callgraph::{
    Direction, check_bounds, function_json, neighbourhood, tree_json, tree_lines, truncated_line,
};
use super::common::{
    AnalysisProjectMetaShim, CliRunError, IndexGuard, analyzer_version, map_store_error,
    project_json, resolve_project_dir, resolve_query_target,
};
use super::listing_source::IndexMode;
use crate::output;
use clap::Args;
use std::collections::BTreeMap;
use std::path::PathBuf;

fn handle_taint_query(
    project_dir: PathBuf,
    source_target: &str,
    sink_target: Option<&str>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let engine = crate::taint::engine_for(&project_dir)
        .map_err(|e| CliRunError::command("taint_error", e))?;
    let meta = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = damsel_project::open_store(
        &project_dir.join("project.db"),
        damsel_project::Create::Existing,
        &meta,
    )
    .map_err(map_store_error)?;

    let label = |address: u64| -> String {
        engine
            .names
            .get(&address)
            .cloned()
            .unwrap_or_else(|| format!("sub_{address:x}"))
    };

    if let Some(sink) = sink_target {
        let source = resolve_query_target(&store, source_target)?;
        let sink = resolve_query_target(&store, sink)?;
        match engine.path(source, sink) {
            Some(hops) => {
                if output_settings.format == output::OutputFormat::Json {
                    let value = serde_json::json!({
                        "command": "query",
                        "action": "taint",
                        "from": label(source),
                        "to": label(sink),
                        "reachable": true,
                        "hops": hops.iter().map(|hop| serde_json::json!({
                            "from": label(hop.from_function),
                            "to": label(hop.to_function),
                            "via": hop.via,
                            "site": format!("{:#x}", hop.site),
                        })).collect::<Vec<_>>(),
                    });
                    println!("{}", project_json(value));
                } else {
                    println!(
                        "taint: parameters of {} reach parameters of {} via:",
                        label(source),
                        label(sink)
                    );
                    for hop in &hops {
                        println!(
                            "  {} -> {} ({} at {:#x})",
                            label(hop.from_function),
                            label(hop.to_function),
                            hop.via,
                            hop.site
                        );
                    }
                }
            }
            None => {
                if output_settings.format == output::OutputFormat::Json {
                    println!(
                        "{}",
                        project_json(serde_json::json!({
                            "command": "query",
                            "action": "taint",
                            "from": label(source),
                            "to": label(sink),
                            "reachable": false,
                        }))
                    );
                } else {
                    println!(
                        "taint: parameters of {} do NOT reach parameters of {}",
                        label(source),
                        label(sink)
                    );
                }
            }
        }
        return Ok(());
    }

    // No sink: report everything the source reaches, plus its own
    // escape facts (return/memory).
    let source = resolve_query_target(&store, source_target)?;
    let reachable = engine.reachable_from(source);
    let Some(summary) = engine.summaries.get(&source) else {
        return Err(CliRunError::command(
            "function_not_found",
            format!("no summary for `{source_target}` (bounded functions only)"),
        ));
    };
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "query",
            "action": "taint",
            "from": label(source),
            "returns_taint_slots": summary.returns_taint.count_ones(),
            "stores_taint_slots": summary.stores_taint.count_ones(),
            "indirect_calls": summary.indirect_calls.len(),
            "reachable": reachable.keys().map(|address| serde_json::json!({
                "function": label(*address),
                "hops": reachable[address].iter().map(|hop| serde_json::json!({
                    "from": label(hop.from_function),
                    "to": label(hop.to_function),
                    "via": hop.via,
                    "site": format!("{:#x}", hop.site),
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
    } else {
        println!(
            "taint from {} ({}): returns={} slots, memory={} slots, indirect calls={}",
            label(source),
            format!("{source:#x}"),
            summary.returns_taint.count_ones(),
            summary.stores_taint.count_ones(),
            summary.indirect_calls.len()
        );
        for (address, hops) in &reachable {
            println!("  reaches {} via {} hop(s)", label(*address), hops.len());
        }
    }
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Query")]
#[command(
    about = "Query the call graph: paths, reachability, callers/callees",
    long_about = "Query the call graph derived from stored xref facts.\n\n--from/--to resolve names (renames included) or 0xADDR and report the shortest call path; --from alone lists reachable functions; --callers-of and --callees-of list the direct callers or callees, and with --depth N the callers of the callers (or the callees of the callees) as a tree, to N levels. A function that was already listed is shown again as a leaf marked repeated and is not expanded twice; a tree holds at most --max-nodes functions (default 10000, but no bound at depth 1 unless you pass it) and says when it was cut. Every edge is a stored fact — paths carry provenance by construction. --callers-of and --callees-of read the navigation index when they can and the stored facts otherwise, with the same output (DAMSEL_NAV_INDEX=auto|off|require).\n\nExample: damsel query app.damsel --callers-of _helper --depth 3"
)]
pub(crate) struct QueryArgs {
    pub(crate) project: PathBuf,
    #[arg(long, value_name = "TARGET", help = "Source function (0xADDR or name)")]
    pub(crate) from: Option<String>,
    #[arg(long, value_name = "TARGET", help = "Sink function (0xADDR or name)")]
    pub(crate) to: Option<String>,
    #[arg(
        long,
        value_name = "TARGET",
        help = "List the callers of a function (with --depth, a tree of callers)"
    )]
    pub(crate) callers_of: Option<String>,
    #[arg(
        long,
        value_name = "TARGET",
        help = "List the callees of a function (with --depth, a tree of callees)"
    )]
    pub(crate) callees_of: Option<String>,
    #[arg(
        long,
        value_name = "N",
        help = "Levels of --callers-of/--callees-of to follow, 1 to 32 [default: 1]"
    )]
    pub(crate) depth: Option<usize>,
    #[arg(
        long,
        value_name = "N",
        help = "Most functions in a --callers-of/--callees-of answer, 1 to 1000000; without it, depth 1 lists every function and deeper answers stop at 10000"
    )]
    pub(crate) max_nodes: Option<usize>,
    #[arg(
        long,
        value_name = "TARGET",
        help = "Taint source: the function whose parameters are the taint source"
    )]
    pub(crate) taint_from: Option<String>,
    #[arg(
        long,
        value_name = "TARGET",
        help = "Taint sink: does the source reach this function's parameters?"
    )]
    pub(crate) taint_to: Option<String>,
}

/// `--callers-of` and `--callees-of`: the direct list (the format of
/// `--callers-of` before `--depth` existed) or, above depth 1 or for
/// callees below depth 2, a tree.
fn handle_neighbours(
    store: &damsel_project::StoreHandle,
    target: &str,
    direction: Direction,
    depth: usize,
    max_nodes: usize,
    guard: &IndexGuard,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let mode = IndexMode::from_env()?;
    let address = resolve_query_target(store, target)?;
    let found = neighbourhood(store, mode, address, direction, depth, max_nodes)?;
    guard.check()?;
    let json_format = output_settings.format == output::OutputFormat::Json;
    let word = direction.word();
    let direct = found.direct();
    let name_of = |a: u64| found.shown(a);
    let tree = depth > 1;

    if json_format {
        let mut value = serde_json::json!({
            "command": "query",
            "action": word,
            "function": found.label(address),
            "address": format!("{address:#x}"),
            word: direct.iter().map(|a| function_json(&found, *a)).collect::<Vec<_>>(),
        });
        if tree {
            value["depth"] = serde_json::json!(depth);
            value["tree"] = tree_json(&found);
        }
        if found.walk.truncated {
            value["truncated"] = serde_json::Value::Bool(true);
        }
        println!("{}", project_json(value));
        return Ok(());
    }
    if tree {
        println!(
            "{word} of {} ({address:#x}) to depth {depth}: {}",
            found.shown(address),
            found.walk.nodes.len() - 1
        );
        for line in tree_lines(&found) {
            println!("{line}");
        }
    } else {
        println!(
            "{word} of {} ({address:#x}): {}",
            name_of(address),
            direct.len()
        );
        for a in direct {
            println!("  {a:#010x}  {}", name_of(a));
        }
    }
    if found.walk.truncated {
        println!("{}", truncated_line(max_nodes));
    }
    Ok(())
}

pub(crate) fn handle_query(
    args: QueryArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, open_store};

    let QueryArgs {
        project,
        from,
        to,
        callers_of,
        callees_of,
        depth,
        max_nodes,
        taint_from,
        taint_to,
    } = args;
    let from = from.as_deref();
    let to = to.as_deref();

    if callers_of.is_some() && callees_of.is_some() {
        return Err(CliRunError::invalid_args(
            "pass --callers-of or --callees-of, not both",
        ));
    }
    let neighbours = callers_of.is_some() || callees_of.is_some();
    if !neighbours && (depth.is_some() || max_nodes.is_some()) {
        return Err(CliRunError::invalid_args(
            "--depth and --max-nodes belong to --callers-of and --callees-of",
        ));
    }
    let bounds = if neighbours {
        Some(check_bounds(depth, max_nodes, 1, true)?)
    } else {
        None
    };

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

    if let Some(source_target) = taint_from.as_deref() {
        return handle_taint_query(
            project_dir.clone(),
            source_target,
            taint_to.as_deref(),
            output_settings,
        );
    }

    if let Some((depth, max_nodes)) = bounds {
        let (target, direction) = match (&callers_of, &callees_of) {
            (Some(target), _) => (target, Direction::Callers),
            (_, Some(target)) => (target, Direction::Callees),
            _ => unreachable!("bounds are checked for the two flags only"),
        };
        return handle_neighbours(
            &store,
            target,
            direction,
            depth,
            max_nodes,
            &guard,
            output_settings,
        );
    }

    let graph = damsel_project::CallGraph::from_store(&store).map_err(map_store_error)?;
    let names: BTreeMap<u64, String> = damsel_project::function_summaries(&store)
        .map_err(map_store_error)?
        .into_iter()
        .filter_map(|summary| summary.name.map(|name| (summary.address, name)))
        .collect();
    let label = |address: u64| -> String {
        names
            .get(&address)
            .cloned()
            .unwrap_or_else(|| format!("sub_{address:x}"))
    };

    let Some(from_target) = from else {
        return Err(CliRunError::invalid_args(
            "pass --from <name|0xADDR> (plus optional --to), or --callers-of",
        ));
    };
    let source = resolve_query_target(&store, from_target)?;

    match to {
        Some(to_target) => {
            let sink = resolve_query_target(&store, to_target)?;
            match graph.path(source, sink) {
                Some(path) => {
                    if output_settings.format == output::OutputFormat::Json {
                        let value = serde_json::json!({
                            "command": "query",
                            "action": "path",
                            "from": label(source),
                            "to": label(sink),
                            "hops": path.len().saturating_sub(1),
                            "path": path.iter().map(|a| serde_json::json!({
                                "address": format!("{a:#x}"),
                                "name": label(*a),
                            })).collect::<Vec<_>>(),
                        });
                        println!("{}", project_json(value));
                    } else {
                        println!(
                            "path {} -> {} ({} hops):",
                            label(source),
                            label(sink),
                            path.len().saturating_sub(1)
                        );
                        for (index, address) in path.iter().enumerate() {
                            println!("  {index}: {address:#010x}  {}", label(*address));
                        }
                    }
                }
                None => {
                    if output_settings.format == output::OutputFormat::Json {
                        println!(
                            "{}",
                            project_json(serde_json::json!({
                                "command": "query", "action": "path",
                                "from": label(source), "to": label(sink), "reachable": false,
                            }))
                        );
                    } else {
                        println!("unreachable: {} -> {}", label(source), label(sink));
                    }
                }
            }
        }
        None => {
            let reachable = graph.reachable(source);
            if output_settings.format == output::OutputFormat::Json {
                let value = serde_json::json!({
                    "command": "query",
                    "action": "reachable",
                    "from": label(source),
                    "count": reachable.len(),
                    "functions": reachable.iter().map(|a| serde_json::json!({
                        "address": format!("{a:#x}"),
                        "name": label(*a),
                    })).collect::<Vec<_>>(),
                });
                println!("{}", project_json(value));
            } else {
                println!(
                    "reachable from {} ({}): {}",
                    label(source),
                    reachable.len(),
                    source
                );
                for address in reachable {
                    println!("  {address:#010x}  {}", label(address));
                }
            }
        }
    }
    Ok(())
}
