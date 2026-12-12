//! Neighbourhoods of the call graph: the callers or callees of a function
//! to a depth, as a tree (`query --callers-of/--callees-of --depth`) or as
//! a graph (`callgraph`), and the callers of `summary`.
//!
//! One walk serves all of them. It goes breadth first from the root, level
//! by level, with an explicit queue (no recursion on the input), expands
//! each function once (a second sighting is a leaf marked repeated), lists
//! the children of a function in address order, and stops at the depth and
//! at the node bound. The edges come from the navigation index (one query
//! per expanded function) or from the stored facts, chosen as the listings
//! choose (`DAMSEL_NAV_INDEX`, 250 ms of waiting for a locked index); the
//! facts are not loaded when the index answers, and the index is not built
//! when the facts are chosen.

use super::common::{
    AnalysisProjectMetaShim, CliRunError, IndexGuard, analyzer_version, map_store_error,
    project_json, resolve_project_dir, resolve_query_target,
};
use super::listing_source::IndexMode;
use crate::output;
use clap::{Args, ValueEnum};
use damsel_project::nav::{self, Nav};
use damsel_project::{CallGraph, StoreError, StoreHandle, function_summaries};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

/// The deepest walk.
pub(crate) const MAX_DEPTH: usize = 32;
/// Nodes in an answer unless `--max-nodes` says otherwise.
pub(crate) const DEFAULT_MAX_NODES: usize = 10_000;
/// The most nodes `--max-nodes` allows.
pub(crate) const MAX_NODES_LIMIT: usize = 1_000_000;
/// How long to wait for another process that holds the index (the wait of
/// the listings).
const INDEX_WAIT: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Direction {
    /// The functions a function calls.
    Callees,
    /// The functions that call a function.
    Callers,
}

impl Direction {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Callees => "callees",
            Self::Callers => "callers",
        }
    }
}

/// The depth and the node bound of a request, checked. With
/// `open_at_depth_one`, an answer of depth 1 that did not ask for a bound
/// has none (`usize::MAX`): the default bound applies above depth 1 only.
pub(crate) fn check_bounds(
    depth: Option<usize>,
    max_nodes: Option<usize>,
    default_depth: usize,
    open_at_depth_one: bool,
) -> Result<(usize, usize), CliRunError> {
    let depth = depth.unwrap_or(default_depth);
    if !(1..=MAX_DEPTH).contains(&depth) {
        return Err(CliRunError::invalid_args(format!(
            "--depth must be between 1 and {MAX_DEPTH}, got {depth}"
        )));
    }
    let Some(max_nodes) = max_nodes else {
        let unbounded = open_at_depth_one && depth == 1;
        return Ok((
            depth,
            if unbounded {
                usize::MAX
            } else {
                DEFAULT_MAX_NODES
            },
        ));
    };
    if !(1..=MAX_NODES_LIMIT).contains(&max_nodes) {
        return Err(CliRunError::invalid_args(format!(
            "--max-nodes must be between 1 and {MAX_NODES_LIMIT}, got {max_nodes}"
        )));
    }
    Ok((depth, max_nodes))
}

/// One sighting of a function in a walk.
#[derive(Debug)]
pub(crate) struct Node {
    pub(crate) address: u64,
    pub(crate) depth: usize,
    /// The function was seen before: this node is a leaf.
    pub(crate) repeated: bool,
    /// Indexes into [`Walk::nodes`], in address order.
    pub(crate) children: Vec<usize>,
}

/// What a walk found: the nodes in the order of discovery (the root
/// first; a parent before its children).
#[derive(Debug)]
pub(crate) struct Walk {
    pub(crate) nodes: Vec<Node>,
    /// The node bound stopped the walk before it was done.
    pub(crate) truncated: bool,
}

/// Breadth first from `root`. `next` gives the direct neighbours of a
/// function. At most `max_nodes` nodes, the root included.
fn walk<E>(
    root: u64,
    depth: usize,
    max_nodes: usize,
    mut next: impl FnMut(u64) -> Result<Vec<u64>, E>,
) -> Result<Walk, E> {
    let mut nodes = vec![Node {
        address: root,
        depth: 0,
        repeated: false,
        children: Vec::new(),
    }];
    let mut seen = BTreeSet::from([root]);
    let mut queue = VecDeque::from([0_usize]);
    let mut truncated = false;
    'levels: while let Some(parent) = queue.pop_front() {
        let level = nodes[parent].depth;
        if level >= depth {
            continue;
        }
        let mut neighbours = next(nodes[parent].address)?;
        neighbours.sort_unstable();
        neighbours.dedup();
        for address in neighbours {
            if nodes.len() >= max_nodes {
                truncated = true;
                break 'levels;
            }
            let repeated = !seen.insert(address);
            let index = nodes.len();
            nodes.push(Node {
                address,
                depth: level + 1,
                repeated,
                children: Vec::new(),
            });
            nodes[parent].children.push(index);
            if !repeated {
                queue.push_back(index);
            }
        }
    }
    Ok(Walk { nodes, truncated })
}

/// A walk and the names of its functions.
pub(crate) struct Neighbourhood {
    pub(crate) walk: Walk,
    names: BTreeMap<u64, String>,
}

impl Neighbourhood {
    /// The name a function prints under: its current name, else
    /// `sub_<hex>`.
    pub(crate) fn label(&self, address: u64) -> String {
        self.names
            .get(&address)
            .cloned()
            .unwrap_or_else(|| format!("sub_{address:x}"))
    }

    /// The label as one line of text output.
    pub(crate) fn shown(&self, address: u64) -> String {
        line_text(&self.label(address))
    }

    /// The edges as `(caller, callee)` pairs, in the order of the walk.
    pub(crate) fn edges(&self, direction: Direction) -> Vec<(u64, u64)> {
        let mut edges = Vec::new();
        for node in &self.walk.nodes {
            for &child in &node.children {
                let child = self.walk.nodes[child].address;
                edges.push(match direction {
                    Direction::Callees => (node.address, child),
                    Direction::Callers => (child, node.address),
                });
            }
        }
        edges
    }

    /// The addresses of the children of the root.
    pub(crate) fn direct(&self) -> Vec<u64> {
        self.walk.nodes[0]
            .children
            .iter()
            .map(|&child| self.walk.nodes[child].address)
            .collect()
    }
}

/// A name from a binary for one line of text output: the rule of the
/// other listings (`damsel_core::escape_string_line`), and every other
/// control character, which a terminal would act on, as `\u{..}` too.
pub(crate) fn line_text(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_control() && !matches!(ch, '\n' | '\t' | '\r') {
            out.push_str(&format!("\\u{{{:x}}}", ch as u32));
        } else {
            out.push_str(&damsel_core::escape_string_line(
                ch.encode_utf8(&mut [0; 4]),
            ));
        }
    }
    out
}

/// The `store_error` for an index that another process held after the
/// wait.
fn busy_error(reason: nav::NotReady) -> CliRunError {
    CliRunError {
        code: "store_error",
        message: format!(
            "the navigation index is not ready ({reason:?}): another process holds it"
        ),
        details: None,
    }
}

/// The neighbourhood of `root` from the source `mode` picks: the index
/// when there is one (a failed read of it falls back to the facts unless
/// `mode` is `require`), else the facts.
pub(crate) fn neighbourhood(
    store: &StoreHandle,
    mode: IndexMode,
    root: u64,
    direction: Direction,
    depth: usize,
    max_nodes: usize,
) -> Result<Neighbourhood, CliRunError> {
    let index = match mode {
        IndexMode::Off => None,
        IndexMode::Auto => match super::demangle::open_index_within(store, INDEX_WAIT) {
            Ok(Ok(index)) => Some(index),
            Ok(Err(_)) | Err(_) => None,
        },
        IndexMode::Require => {
            match super::demangle::open_index_within(store, INDEX_WAIT).map_err(map_store_error)? {
                Ok(index) => Some(index),
                Err(reason) => return Err(busy_error(reason)),
            }
        }
    };
    if let Some(index) = &index {
        match from_index(index, root, direction, depth, max_nodes) {
            Ok(found) => return Ok(found),
            Err(error) if mode == IndexMode::Require => return Err(map_store_error(error)),
            Err(_) => {}
        }
    }
    from_facts(store, root, direction, depth, max_nodes)
}

fn from_index(
    index: &Nav,
    root: u64,
    direction: Direction,
    depth: usize,
    max_nodes: usize,
) -> Result<Neighbourhood, StoreError> {
    let walk = walk(root, depth, max_nodes, |function| match direction {
        Direction::Callers => index.callers(function),
        Direction::Callees => index.callees(function),
    })?;
    let mut names = BTreeMap::new();
    for node in &walk.nodes {
        if names.contains_key(&node.address) {
            continue;
        }
        if let Some(name) = index
            .function_at(node.address)?
            .and_then(|function| function.name)
        {
            names.insert(node.address, name);
        }
    }
    Ok(Neighbourhood { walk, names })
}

fn from_facts(
    store: &StoreHandle,
    root: u64,
    direction: Direction,
    depth: usize,
    max_nodes: usize,
) -> Result<Neighbourhood, CliRunError> {
    let graph = CallGraph::from_store(store).map_err(map_store_error)?;
    // One pass over the edges for the callers of every function, in
    // address order, instead of one pass per function.
    let mut callers: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    if direction == Direction::Callers {
        for &function in graph.nodes() {
            for &callee in graph.callees(function).into_iter().flatten() {
                callers.entry(callee).or_default().push(function);
            }
        }
    }
    let walk = walk(root, depth, max_nodes, |function| {
        Ok::<_, CliRunError>(match direction {
            Direction::Callers => callers.get(&function).cloned().unwrap_or_default(),
            Direction::Callees => graph
                .callees(function)
                .map(|callees| callees.iter().copied().collect())
                .unwrap_or_default(),
        })
    })?;
    let wanted: BTreeSet<u64> = walk.nodes.iter().map(|node| node.address).collect();
    let names = function_summaries(store)
        .map_err(map_store_error)?
        .into_iter()
        .filter(|summary| wanted.contains(&summary.address))
        .filter_map(|summary| summary.name.map(|name| (summary.address, name)))
        .collect();
    Ok(Neighbourhood { walk, names })
}

/// The marker after an answer that the node bound cut.
pub(crate) fn truncated_line(max_nodes: usize) -> String {
    format!("truncated: stopped at {max_nodes} nodes; raise --max-nodes to see more")
}

fn address_json(address: u64) -> String {
    format!("{address:#x}")
}

/// `{address, name}` of a function.
pub(crate) fn function_json(found: &Neighbourhood, address: u64) -> Value {
    json!({ "address": address_json(address), "name": found.label(address) })
}

/// The tree of a walk as nested `{address, name, depth, children}`.
pub(crate) fn tree_json(found: &Neighbourhood) -> Value {
    let nodes = &found.walk.nodes;
    let mut built: Vec<Option<Value>> = vec![None; nodes.len()];
    // Children come after their parents, so the last node is a leaf and
    // every child is built before its parent.
    for (index, node) in nodes.iter().enumerate().rev() {
        let children: Vec<Value> = node
            .children
            .iter()
            .filter_map(|&child| built[child].take())
            .collect();
        let mut value = json!({
            "address": address_json(node.address),
            "name": found.label(node.address),
            "depth": node.depth,
            "children": children,
        });
        if node.repeated {
            value["repeated"] = Value::Bool(true);
        }
        built[index] = Some(value);
    }
    built[0].take().unwrap_or(Value::Null)
}

/// The rows of a tree, one function per line, indented by level.
pub(crate) fn tree_lines(found: &Neighbourhood) -> Vec<String> {
    let nodes = &found.walk.nodes;
    let mut lines = Vec::with_capacity(nodes.len());
    let mut stack: Vec<usize> = nodes[0].children.iter().rev().copied().collect();
    while let Some(index) = stack.pop() {
        let node = &nodes[index];
        lines.push(format!(
            "{}{:#010x}  {}{}",
            "  ".repeat(node.depth),
            node.address,
            found.shown(node.address),
            if node.repeated { " (repeated)" } else { "" }
        ));
        stack.extend(node.children.iter().rev().copied());
    }
    lines
}

/// `name` as the inside of a DOT string: a quote is `\"` and a backslash
/// `\\`; a newline, a tab and every other control or invisible character
/// is spelled out (`\\n`, `\\t`, `\\x1b`, `\\u{202e}`) so the label is one
/// line and nothing in it can end the string.
fn dot_string(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\\\n"),
            '\r' => out.push_str("\\\\r"),
            '\t' => out.push_str("\\\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\\\x{:02x}", ch as u32)),
            ch => {
                let shown = damsel_core::escape_string_line(&ch.to_string());
                if shown.chars().count() == 1 {
                    out.push(ch);
                } else {
                    // An invisible format character: `\u{..}` with its
                    // backslash doubled.
                    out.push('\\');
                    out.push_str(&shown);
                }
            }
        }
    }
    out
}

fn dot_graph(found: &Neighbourhood, direction: Direction, max_nodes: usize) -> String {
    let mut out = String::from("digraph callgraph {\n  node [shape=box];\n");
    for node in found.walk.nodes.iter().filter(|node| !node.repeated) {
        out.push_str(&format!(
            "  \"{:#x}\" [label=\"{}\"];\n",
            node.address,
            dot_string(&found.label(node.address))
        ));
    }
    for (from, to) in found.edges(direction) {
        out.push_str(&format!("  \"{from:#x}\" -> \"{to:#x}\";\n"));
    }
    if found.walk.truncated {
        out.push_str(&format!("  // {}\n", truncated_line(max_nodes)));
    }
    out.push_str("}\n");
    out
}

#[derive(Debug, Args)]
#[group(id = "Callgraph")]
#[command(
    about = "Export the neighbourhood of a function in the call graph (edges, JSON, DOT)",
    long_about = "Export the callees or the callers of a function, to a depth, as a graph.\n\nText prints one `caller -> callee` edge per line with addresses and names; --format json prints `nodes` and `edges`; --dot prints a Graphviz digraph (one node per function: the address is the id and the name the label) for `dot -Tsvg`. The walk goes level by level, a function is expanded once, and an answer holds at most --max-nodes functions; a graph that was cut says so. Reads the navigation index when it can and the stored facts otherwise, with the same output (DAMSEL_NAV_INDEX=auto|off|require).\n\nExample: damsel callgraph app.damsel --root _main --depth 3 --dot | dot -Tsvg > main.svg"
)]
pub(crate) struct CallgraphArgs {
    #[arg(help = "Project directory or analyzed binary")]
    pub(crate) project: PathBuf,
    #[arg(
        long,
        value_name = "TARGET",
        help = "Function to start from (0xADDR or name)"
    )]
    pub(crate) root: String,
    #[arg(
        long,
        value_name = "N",
        help = "Levels to follow, 1 to 32 [default: 2]"
    )]
    pub(crate) depth: Option<usize>,
    #[arg(
        long,
        value_enum,
        default_value_t = Direction::Callees,
        help = "Follow the callees or the callers of the root"
    )]
    pub(crate) direction: Direction,
    #[arg(
        long,
        value_name = "N",
        help = "Most functions in the answer, 1 to 1000000 [default: 10000]"
    )]
    pub(crate) max_nodes: Option<usize>,
    #[arg(long, help = "Print a Graphviz digraph (text format only)")]
    pub(crate) dot: bool,
}

pub(crate) fn handle_callgraph(
    args: CallgraphArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, open_store};

    let json_format = output_settings.format == output::OutputFormat::Json;
    if args.dot && json_format {
        return Err(CliRunError::invalid_args(
            "--dot prints Graphviz text; it cannot be combined with --format json",
        ));
    }
    let (depth, max_nodes) = check_bounds(args.depth, args.max_nodes, 2, false)?;
    let mode = IndexMode::from_env()?;
    let project_dir = resolve_project_dir(&args.project)?;
    // See `IndexGuard`: declared before the store.
    let mut guard = IndexGuard::new(&project_dir, &args.project);
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;
    guard.arm();
    let root = resolve_query_target(&store, &args.root)?;
    let found = neighbourhood(&store, mode, root, args.direction, depth, max_nodes)?;
    guard.check()?;
    let edges = found.edges(args.direction);

    if args.dot {
        print!("{}", dot_graph(&found, args.direction, max_nodes));
    } else if json_format {
        let nodes: Vec<Value> = found
            .walk
            .nodes
            .iter()
            .filter(|node| !node.repeated)
            .map(|node| {
                json!({
                    "address": address_json(node.address),
                    "name": found.label(node.address),
                    "depth": node.depth,
                })
            })
            .collect();
        let edges: Vec<Value> = edges
            .iter()
            .map(|(from, to)| json!({ "from": address_json(*from), "to": address_json(*to) }))
            .collect();
        let mut value = json!({
            "command": "callgraph",
            "root": address_json(root),
            "direction": args.direction.word(),
            "depth": depth,
            "nodes": nodes,
            "edges": edges,
        });
        if found.walk.truncated {
            value["truncated"] = Value::Bool(true);
        }
        println!("{}", project_json(value));
    } else {
        if edges.is_empty() {
            println!(
                "no {} of {} ({root:#x})",
                args.direction.word(),
                found.shown(root)
            );
        }
        for (from, to) in &edges {
            println!(
                "{from:#010x}  {} -> {to:#010x}  {}",
                found.shown(*from),
                found.shown(*to)
            );
        }
        if found.walk.truncated {
            println!("{}", truncated_line(max_nodes));
        }
    }
    Ok(())
}

/// The direct callers of the function at `address`, at most
/// [`DEFAULT_MAX_NODES`] of them: `(address, name)` and whether the list
/// was cut.
pub(crate) fn direct_callers(
    store: &StoreHandle,
    mode: IndexMode,
    address: u64,
) -> Result<(Vec<(u64, String)>, bool), CliRunError> {
    let found = neighbourhood(
        store,
        mode,
        address,
        Direction::Callers,
        1,
        DEFAULT_MAX_NODES,
    )?;
    let callers = found
        .direct()
        .into_iter()
        .map(|caller| (caller, found.label(caller)))
        .collect();
    Ok((callers, found.walk.truncated))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edges_of<'a>(list: &'a [(u64, &'a [u64])]) -> impl FnMut(u64) -> Result<Vec<u64>, ()> + 'a {
        move |function| {
            Ok(list
                .iter()
                .find(|(from, _)| *from == function)
                .map(|(_, to)| to.to_vec())
                .unwrap_or_default())
        }
    }

    #[test]
    fn dot_strings_cannot_end_the_string_or_the_line() {
        assert_eq!(dot_string("plain"), "plain");
        assert_eq!(dot_string("a\"b"), "a\\\"b");
        assert_eq!(dot_string("a\\b"), "a\\\\b");
        assert_eq!(dot_string("a\nb\tc\r"), "a\\\\nb\\\\tc\\\\r");
        assert_eq!(dot_string("\u{1b}[0m"), "\\\\x1b[0m");
        assert_eq!(dot_string("\u{202e}"), "\\\\u{202e}");
        assert_eq!(dot_string("a->b;}"), "a->b;}");
    }

    #[test]
    fn a_cycle_is_walked_once() {
        let list: [(u64, &[u64]); 2] = [(1, &[2, 1]), (2, &[1])];
        let found = walk(1, 32, 100, edges_of(&list)).unwrap();
        assert!(!found.truncated);
        let seen: Vec<(u64, bool)> = found
            .nodes
            .iter()
            .map(|node| (node.address, node.repeated))
            .collect();
        assert_eq!(seen, [(1, false), (1, true), (2, false), (1, true)]);
    }

    #[test]
    fn the_bound_counts_the_root_and_marks_the_cut() {
        let list: [(u64, &[u64]); 1] = [(1, &[2, 3, 4])];
        let found = walk(1, 5, 3, edges_of(&list)).unwrap();
        assert_eq!(found.nodes.len(), 3);
        assert!(found.truncated);
        let found = walk(1, 5, 4, edges_of(&list)).unwrap();
        assert_eq!(found.nodes.len(), 4);
        assert!(!found.truncated);
    }

    #[test]
    fn the_depth_stops_the_walk() {
        let list: [(u64, &[u64]); 3] = [(1, &[2]), (2, &[3]), (3, &[4])];
        let found = walk(1, 2, 100, edges_of(&list)).unwrap();
        let seen: Vec<u64> = found.nodes.iter().map(|node| node.address).collect();
        assert_eq!(seen, [1, 2, 3]);
    }
}
