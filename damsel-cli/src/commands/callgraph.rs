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
//! choose (`DAMSEL_NAV_INDEX`; a locked index is waited for as
//! `DAMSEL_NAV_WAIT_MS` or 600 s allow); the
//! facts are not loaded when the index answers, and the index is not built
//! when the facts are chosen.

use super::common::{
    AnalysisProjectMetaShim, CliRunError, IndexGuard, analyzer_version, map_store_error,
    resolve_project_dir, resolve_query_target_with, unique_indexed_name,
};
use super::listing_source::{IndexMode, index_error, open_index};
use crate::output;
use clap::{Args, ValueEnum};
use damsel_project::nav::Nav;
use damsel_project::{CallGraph, StoreError, StoreHandle, function_summaries};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Write;
use std::path::PathBuf;

/// The deepest walk.
pub(crate) const MAX_DEPTH: usize = 32;
/// Nodes in an answer unless `--max-nodes` says otherwise.
pub(crate) const DEFAULT_MAX_NODES: usize = 10_000;
/// The most nodes `--max-nodes` allows.
pub(crate) const MAX_NODES_LIMIT: usize = 1_000_000;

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
    pub(crate) fn edges(&self, direction: Direction) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.walk.nodes.iter().flat_map(move |node| {
            node.children.iter().map(move |&child| {
                let child = self.walk.nodes[child].address;
                match direction {
                    Direction::Callees => (node.address, child),
                    Direction::Callers => (child, node.address),
                }
            })
        })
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

/// The target of a neighbourhood and the index that answers it: a name is
/// looked up in the index when there is one (see
/// [`resolve_query_target_with`]), and the walk then reads the same index.
/// An address is not looked up, so a bad address is reported before the
/// index is opened.
pub(crate) fn resolve_with_index(
    store: &StoreHandle,
    mode: IndexMode,
    target: &str,
) -> Result<(u64, Option<Nav>), CliRunError> {
    if target.starts_with("0x") {
        let root = resolve_query_target_with(store, None, target)?;
        return Ok((root, open_index(store, mode)?));
    }
    let mut index = open_index(store, mode)?;
    // A name lookup that finds the index damaged invalidates it; the index
    // is opened again (which builds it) and the name looked up once more.
    let named = |index: &Nav| unique_indexed_name(index, target).map_err(|e| index.report(e));
    let mut found = index.as_ref().map(named).transpose();
    if matches!(found, Err(StoreError::IndexDamaged(_))) {
        drop(index);
        index = open_index(store, mode)?;
        found = index.as_ref().map(named).transpose();
    }
    let found = found.map_err(|error| index_error(&map_store_error(error).message))?;
    if let Some(address) = found.flatten() {
        return Ok((address, index));
    }
    let root = resolve_query_target_with(store, None, target)?;
    Ok((root, index))
}

/// The neighbourhood of `root` from the source `mode` picks: the index,
/// else (for `off` only) the facts. An index that cannot be had or read is
/// an error, not a reason to read the facts.
pub(crate) fn neighbourhood(
    store: &StoreHandle,
    mode: IndexMode,
    root: u64,
    direction: Direction,
    depth: usize,
    max_nodes: usize,
) -> Result<Neighbourhood, CliRunError> {
    let index = open_index(store, mode)?;
    neighbourhood_on(store, mode, index, root, direction, depth, max_nodes)
}

/// [`neighbourhood`] on an index that is already open (`None` for the
/// facts). An index that proves damaged on the read is invalidated, opened
/// again (which builds it) and read once more.
pub(crate) fn neighbourhood_on(
    store: &StoreHandle,
    mode: IndexMode,
    index: Option<Nav>,
    root: u64,
    direction: Direction,
    depth: usize,
    max_nodes: usize,
) -> Result<Neighbourhood, CliRunError> {
    let Some(mut index) = index else {
        return from_facts(store, root, direction, depth, max_nodes);
    };
    let mut tried = 0;
    loop {
        let found = from_index(&index, root, direction, depth, max_nodes)
            .map_err(|error| index.report(error));
        match found {
            Err(StoreError::IndexDamaged(_)) if tried == 0 => {
                tried += 1;
                drop(index);
                let Some(fresh) = open_index(store, mode)? else {
                    return from_facts(store, root, direction, depth, max_nodes);
                };
                index = fresh;
            }
            other => {
                return other.map_err(|error| index_error(&map_store_error(error).message));
            }
        }
    }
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

/// Writes `value` to stdout as one line of compact JSON, in pieces as it is
/// serialized, so the answer is never held whole: the memory it takes is the
/// walk and not the text. The bytes are those of the same value built as a
/// `serde_json::Value` (members in key order), which is how the answers
/// were written before.
pub(crate) fn print_json(value: &impl Serialize) -> Result<(), CliRunError> {
    let failed = |error: &dyn std::fmt::Display| {
        CliRunError::command("write_failed", format!("cannot write the answer: {error}"))
    };
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::with_capacity(64 * 1024, stdout.lock());
    serde_json::to_writer(&mut out, value).map_err(|error| failed(&error))?;
    out.write_all(b"\n").map_err(|error| failed(&error))?;
    out.flush().map_err(|error| failed(&error))
}

/// `{address, name}` of a function.
struct FunctionJson<'a> {
    found: &'a Neighbourhood,
    address: u64,
}

impl Serialize for FunctionJson<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("address", &address_json(self.address))?;
        map.serialize_entry("name", &self.found.label(self.address))?;
        map.end()
    }
}

/// A list of `{address, name}`.
struct FunctionsJson<'a> {
    found: &'a Neighbourhood,
    addresses: &'a [u64],
}

impl Serialize for FunctionsJson<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.addresses.len()))?;
        for &address in self.addresses {
            seq.serialize_element(&FunctionJson {
                found: self.found,
                address,
            })?;
        }
        seq.end()
    }
}

/// One node of a tree as `{address, children, depth, name[, repeated]}`;
/// the children follow. The depth of a tree is at most [`MAX_DEPTH`], so the
/// recursion is as deep as that and no deeper.
struct TreeJson<'a> {
    found: &'a Neighbourhood,
    node: usize,
}

impl Serialize for TreeJson<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let node = &self.found.walk.nodes[self.node];
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("address", &address_json(node.address))?;
        map.serialize_entry("children", &ChildrenJson(self))?;
        map.serialize_entry("depth", &node.depth)?;
        map.serialize_entry("name", &self.found.label(node.address))?;
        if node.repeated {
            map.serialize_entry("repeated", &true)?;
        }
        map.end()
    }
}

struct ChildrenJson<'a, 'b>(&'a TreeJson<'b>);

impl Serialize for ChildrenJson<'_, '_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let children = &self.0.found.walk.nodes[self.0.node].children;
        let mut seq = serializer.serialize_seq(Some(children.len()))?;
        for &node in children {
            seq.serialize_element(&TreeJson {
                found: self.0.found,
                node,
            })?;
        }
        seq.end()
    }
}

/// The answer of `query --callers-of/--callees-of` in JSON.
pub(crate) struct QueryJson<'a> {
    pub(crate) found: &'a Neighbourhood,
    pub(crate) address: u64,
    pub(crate) direction: Direction,
    /// The depth of a tree; `None` for the direct list.
    pub(crate) tree_depth: Option<usize>,
}

impl Serialize for QueryJson<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let word = self.direction.word();
        let direct = self.found.direct();
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("action", word)?;
        map.serialize_entry("address", &address_json(self.address))?;
        map.serialize_entry(
            word,
            &FunctionsJson {
                found: self.found,
                addresses: &direct,
            },
        )?;
        map.serialize_entry("command", "query")?;
        if let Some(depth) = self.tree_depth {
            map.serialize_entry("depth", &depth)?;
        }
        map.serialize_entry("function", &self.found.label(self.address))?;
        if self.tree_depth.is_some() {
            map.serialize_entry(
                "tree",
                &TreeJson {
                    found: self.found,
                    node: 0,
                },
            )?;
        }
        if self.found.walk.truncated {
            map.serialize_entry("truncated", &true)?;
        }
        map.end()
    }
}

/// The answer of `callgraph` in JSON.
struct CallgraphJson<'a> {
    found: &'a Neighbourhood,
    root: u64,
    direction: Direction,
    depth: usize,
}

impl Serialize for CallgraphJson<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        /// `{address, depth, name}` of a node.
        struct NodeJson<'a>(&'a Neighbourhood, &'a Node);
        impl Serialize for NodeJson<'_> {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("address", &address_json(self.1.address))?;
                map.serialize_entry("depth", &self.1.depth)?;
                map.serialize_entry("name", &self.0.label(self.1.address))?;
                map.end()
            }
        }
        struct Nodes<'a>(&'a Neighbourhood);
        impl Serialize for Nodes<'_> {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut seq = serializer.serialize_seq(None)?;
                for node in self.0.walk.nodes.iter().filter(|node| !node.repeated) {
                    seq.serialize_element(&NodeJson(self.0, node))?;
                }
                seq.end()
            }
        }
        struct Edges<'a>(&'a Neighbourhood, Direction);
        impl Serialize for Edges<'_> {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut seq = serializer.serialize_seq(None)?;
                for (from, to) in self.0.edges(self.1) {
                    seq.serialize_element(&serde_json::json!({
                        "from": address_json(from),
                        "to": address_json(to),
                    }))?;
                }
                seq.end()
            }
        }
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("command", "callgraph")?;
        map.serialize_entry("depth", &self.depth)?;
        map.serialize_entry("direction", self.direction.word())?;
        map.serialize_entry("edges", &Edges(self.found, self.direction))?;
        map.serialize_entry("nodes", &Nodes(self.found))?;
        map.serialize_entry("root", &address_json(self.root))?;
        if self.found.walk.truncated {
            map.serialize_entry("truncated", &true)?;
        }
        map.end()
    }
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
    let (root, index) = resolve_with_index(&store, mode, &args.root)?;
    let found = neighbourhood_on(
        &store,
        mode,
        index,
        root,
        args.direction,
        depth,
        max_nodes,
    )?;
    guard.check()?;
    if args.dot {
        print!("{}", dot_graph(&found, args.direction, max_nodes));
    } else if json_format {
        print_json(&CallgraphJson {
            found: &found,
            root,
            direction: args.direction,
            depth,
        })?;
    } else {
        let mut edges = found.edges(args.direction).peekable();
        if edges.peek().is_none() {
            println!(
                "no {} of {} ({root:#x})",
                args.direction.word(),
                found.shown(root)
            );
        }
        for (from, to) in edges {
            println!(
                "{from:#010x}  {} -> {to:#010x}  {}",
                found.shown(from),
                found.shown(to)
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
