use super::common::{
    AnalysisProjectMetaShim, CliRunError, analyzer_version, map_store_error, project_json,
    resolve_project_dir, resolve_query_target,
};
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
    long_about = "Query the call graph derived from stored xref facts.\n\n--from/--to resolve names (renames included) or 0xADDR and report the shortest call path; --from alone lists reachable functions; --callers lists direct callers. Every edge is a stored fact — paths carry provenance by construction."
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
        help = "List direct callers of a function"
    )]
    pub(crate) callers_of: Option<String>,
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

pub(crate) fn handle_query(
    project: PathBuf,
    from: Option<&str>,
    to: Option<&str>,
    callers_of: Option<&str>,
    taint_from: Option<&str>,
    taint_to: Option<&str>,
    output_settings: &output::OutputSettings,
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

    if let Some(source_target) = taint_from {
        return handle_taint_query(project_dir, source_target, taint_to, output_settings);
    }

    if let Some(target) = callers_of {
        let address = resolve_query_target(&store, target)?;
        let callers = graph.callers(address);
        if output_settings.format == output::OutputFormat::Json {
            let value = serde_json::json!({
                "command": "query",
                "action": "callers",
                "function": label(address),
                "address": format!("{address:#x}"),
                "callers": callers.iter().map(|c| serde_json::json!({
                    "address": format!("{c:#x}"),
                    "name": label(*c),
                })).collect::<Vec<_>>(),
            });
            println!("{}", project_json(value));
        } else {
            println!(
                "callers of {} ({address:#x}): {}",
                label(address),
                callers.len()
            );
            for caller in callers {
                println!("  {caller:#010x}  {}", label(caller));
            }
        }
        return Ok(());
    }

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
