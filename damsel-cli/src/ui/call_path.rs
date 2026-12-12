//! `GET /api/images/{id}/call-path?from=0x..|entry&to=0x..&max_paths=5&reverse=0`
//! (WEB-F40): the shortest call paths between two functions of an image,
//! each a chain of functions with the call site of every hop.
//!
//! An image served by the page has no call facts (those belong to a
//! project, WEB-F26), so the route builds its own call graph from the code:
//!
//! - the **edges** are the direct calls, `bl` on arm64 and `call` on x86-64
//!   with a target in the instruction, decoded in the executable sections
//!   (the decoder of the instruction search). Indirect calls (`blr`,
//!   `call rax`), tail calls (`b`, `jmp`) and calls through a stub or PLT
//!   entry beyond the stub's own address are not followed; the answer says
//!   so (`indirect_calls: "not_followed"`);
//! - the **functions** are the code symbols, the targets of the direct
//!   calls, the entry point and the exported functions. A call site belongs
//!   to the nearest function at or below it in its section; this is a
//!   heuristic where the image has no symbols for a function that nothing
//!   calls;
//! - **entries** are the image's entry point and its exported functions.
//!
//! The graph is built once per stored image, by the first request, and
//! kept with the image (`StoredImageHandle::call_index`). That request
//! decodes at most [`MAX_INDEX_INSTRUCTIONS`] instructions; an index that
//! stopped there says so (`index.complete: false`) and so does every answer
//! made from it.
//!
//! The server answers one request at a time, so a search visits at most
//! [`EDGE_BUDGET`] edges (steps of the walk back over the paths found
//! count too). A search that ran out says so (`complete: false`,
//! `stopped: "budget"`). The search is a breadth-first walk; it stops as
//! soon as the target is reached, because the shortest paths are then
//! known: they are found again from the target, back over the callers that
//! are one level nearer, the first `max_paths` of them in address order.
//!
//! `reverse=1` asks who reaches the target: the walk goes over the callers
//! of the target, and the origins are the entries and the functions
//! nothing calls, nearest first, one shortest path for each, up to
//! `max_paths` of them. `from` is not read.
//!
//! The answer:
//!
//! ```json
//! { "from": "entry" | "0x..", "to": "0x..", "reverse": false,
//!   "found": true,
//!   "paths": [{ "length": 2, "origin": "entry" | "export" | "root" | "from",
//!               "steps": [{ "address": "0x..", "name": "_main", "site": "0x.." },
//!                         { "address": "0x..", "name": null, "site": null }] }],
//!   "complete": true, "stopped": null, "edges_visited": 12,
//!   "index": { "functions": 3, "edges": 2, "decoded": 40, "complete": true },
//!   "indirect_calls": "not_followed" }
//! ```
//!
//! A step is a function; `site` is the address of the call in it that
//! reaches the next step (the lowest of its calls to that function), null
//! on the last step. `name` is null for a function with no symbol.

use super::exports::ExportRows;
use super::find_bytes::disjoint_pieces;
use super::find_instructions::{DECODE_CHUNK, architecture_of, code_sections, decode};
use super::image::ServedImage;
use super::{ApiError, AppState, StoredImageHandle, lookup_image};
use crate::{CliRunError, parse_address};
use axum::Json;
use axum::extract::{Path, Query, State};
use damsel_core::{Architecture, DecodedInstruction, Operand};
use serde_json::json;
use std::collections::HashMap;

/// The most instructions the first request decodes to build the graph of
/// an image. Measured in a release build on the 16 MiB `.text` of this
/// program (3.85 million instructions, 24,000 functions): 3.1 s for the
/// first request, 1 ms for the next; 0.8 microseconds an instruction, so
/// the most a first request takes is about 5 s.
const MAX_INDEX_INSTRUCTIONS: u64 = 6_000_000;
/// The most edges one search visits (see the module). A search that
/// visits them all takes about 4 ms in a release build.
const EDGE_BUDGET: u64 = 2_000_000;
/// Paths in an answer when the request names no `max_paths`, and the most it
/// may name.
const DEFAULT_PATHS: usize = 5;
const MAX_PATHS: usize = 10;

/// What a function is to the image.
const ENTRY: u8 = 1;
const EXPORT: u8 = 2;

/// The call graph of an image: functions by address and the direct calls
/// between them, in both directions (compressed rows: the edges of function
/// `n` are `start[n]..start[n + 1]`).
#[derive(Debug, Default)]
pub(super) struct CallIndex {
    /// The functions, sorted by address, none twice.
    nodes: Vec<u64>,
    /// `ENTRY` and `EXPORT` of each function.
    flags: Vec<u8>,
    /// The calls of each function, by callee: the callee and the lowest
    /// address of a call to it.
    out_start: Vec<u32>,
    out_node: Vec<u32>,
    out_site: Vec<u64>,
    /// The callers of each function, by caller: the caller and the position
    /// of the call among the calls of all functions (`out_site`).
    in_start: Vec<u32>,
    in_node: Vec<u32>,
    in_edge: Vec<u32>,
    /// The code of the image as `(start, end, section start)`, sorted and
    /// disjoint; a function lies in the section of the code it starts in.
    code: Vec<(u64, u64, u64)>,
    /// Instructions decoded, and whether that was all the code.
    decoded: u64,
    complete: bool,
}

/// A direct call as the decoder shows it: its target.
fn direct_call_target(architecture: Architecture, instruction: &DecodedInstruction) -> Option<u64> {
    let mnemonic = instruction.mnemonic.as_str();
    let is_call = match architecture {
        Architecture::X86_64 => mnemonic == "call" || mnemonic.ends_with(" call"),
        Architecture::Arm64 | Architecture::Arm64e => mnemonic == "bl",
    };
    match instruction.operands.as_slice() {
        [Operand::Label(target)] if is_call => Some(*target),
        _ => None,
    }
}

/// The entry point of the image, if it has one.
fn entry_of(image: &ServedImage) -> Option<u64> {
    match image {
        ServedImage::MachO(image) => image.entry_point(),
        ServedImage::Elf(image) => {
            (!image.is_relocatable && image.entry_address != 0).then_some(image.entry_address)
        }
    }
}

impl CallIndex {
    /// Builds the graph of `image`: the direct calls of its code, with at
    /// most `budget` instructions decoded.
    pub(super) fn build(image: &ServedImage, exports: &ExportRows, budget: u64) -> Self {
        let architecture = architecture_of(image);
        let listed = code_sections(image);
        let ranges: Vec<(String, u64, usize)> = listed
            .iter()
            .map(|(name, address, size, _)| (name.clone(), *address, *size))
            .collect();
        let mut pieces: Vec<(usize, u64, usize)> = disjoint_pieces(&ranges)
            .into_iter()
            .filter(|(index, _, _)| listed[*index].3)
            .collect();
        pieces.sort_by_key(|(_, address, _)| *address);
        let code: Vec<(u64, u64, u64)> = pieces
            .iter()
            .map(|(index, address, size)| {
                (
                    *address,
                    address.saturating_add(*size as u64),
                    listed[*index].1,
                )
            })
            .collect();

        let mut index = Self {
            code,
            complete: true,
            ..Self::default()
        };
        // The unit an undecodable position is skipped by.
        let unit = match architecture {
            Architecture::X86_64 => 1,
            Architecture::Arm64 | Architecture::Arm64e => 4,
        };
        let mut calls: Vec<(u64, u64)> = Vec::new();
        'pieces: for (_, address, size) in &pieces {
            let bytes = image.bytes_at(*address, *size);
            let mut offset = 0usize;
            while offset < bytes.len() {
                if index.decoded >= budget {
                    index.complete = false;
                    break 'pieces;
                }
                let want =
                    DECODE_CHUNK.min(usize::try_from(budget - index.decoded).unwrap_or(usize::MAX));
                let Ok(instructions) = decode(
                    architecture,
                    &bytes[offset..],
                    address + offset as u64,
                    want,
                ) else {
                    offset += unit;
                    continue;
                };
                let Some(last) = instructions.last() else {
                    break;
                };
                offset = (last.address + u64::from(last.size) - address) as usize;
                index.decoded += instructions.len() as u64;
                for instruction in &instructions {
                    if let Some(target) = direct_call_target(architecture, instruction) {
                        calls.push((instruction.address, target));
                    }
                }
            }
        }

        // The functions: what the image names, what is called, and the
        // entries; only code can be a function.
        let entry = entry_of(image);
        let mut nodes: Vec<u64> = image
            .function_starts()
            .into_iter()
            .map(|(address, _, _)| address)
            .chain(calls.iter().map(|(_, target)| *target))
            .chain(entry)
            .chain(exports.iter().filter_map(|row| row.code_address()))
            .filter(|address| index.in_code(*address).is_some())
            .collect();
        nodes.sort_unstable();
        nodes.dedup();
        index.flags = vec![0; nodes.len()];
        index.nodes = nodes;
        if let Some(node) = entry.and_then(|address| index.locate(address)) {
            index.flags[node as usize] |= ENTRY;
        }
        for address in exports.iter().filter_map(|row| row.code_address()) {
            if let Some(node) = index.locate(address) {
                index.flags[node as usize] |= EXPORT;
            }
        }
        let edges: Vec<(u32, u32, u64)> = calls
            .into_iter()
            .filter_map(|(site, target)| {
                let caller = index.locate(site)?;
                let callee = index.nodes.binary_search(&target).ok()? as u32;
                (caller != callee).then_some((caller, callee, site))
            })
            .collect();
        index.link(edges);
        index
    }

    /// Sets the edges `(caller, callee, site)`: one for each pair, at the
    /// lowest site.
    fn link(&mut self, mut edges: Vec<(u32, u32, u64)>) {
        edges.sort_unstable();
        edges.dedup_by_key(|(caller, callee, _)| (*caller, *callee));
        let count = self.nodes.len();
        self.out_start = vec![0; count + 1];
        for (caller, _, _) in &edges {
            self.out_start[*caller as usize + 1] += 1;
        }
        for at in 0..count {
            self.out_start[at + 1] += self.out_start[at];
        }
        self.out_node = edges.iter().map(|(_, callee, _)| *callee).collect();
        self.out_site = edges.iter().map(|(_, _, site)| *site).collect();
        // The callers of a function, in the order of their addresses.
        let mut back: Vec<(u32, u32, u32)> = edges
            .iter()
            .enumerate()
            .map(|(at, (caller, callee, _))| (*callee, *caller, at as u32))
            .collect();
        drop(edges);
        back.sort_unstable();
        self.in_start = vec![0; count + 1];
        for (callee, _, _) in &back {
            self.in_start[*callee as usize + 1] += 1;
        }
        for at in 0..count {
            self.in_start[at + 1] += self.in_start[at];
        }
        self.in_node = back.iter().map(|(_, caller, _)| *caller).collect();
        self.in_edge = back.iter().map(|(_, _, at)| *at).collect();
    }

    /// The end of the code range that holds `address`, with its section.
    fn in_code(&self, address: u64) -> Option<u64> {
        let after = self.code.partition_point(|(start, _, _)| *start <= address);
        let (_, end, section) = self.code.get(after.checked_sub(1)?)?;
        (address < *end).then_some(*section)
    }

    /// The function that holds `address`: the nearest at or below it in its
    /// section.
    fn locate(&self, address: u64) -> Option<u32> {
        let section = self.in_code(address)?;
        let below = self.nodes.partition_point(|node| *node <= address);
        let node = below.checked_sub(1)?;
        (self.nodes[node] >= section).then_some(node as u32)
    }

    fn calls(&self, node: u32) -> std::ops::Range<usize> {
        self.out_start[node as usize] as usize..self.out_start[node as usize + 1] as usize
    }

    fn callers(&self, node: u32) -> std::ops::Range<usize> {
        self.in_start[node as usize] as usize..self.in_start[node as usize + 1] as usize
    }

    /// Bytes held by the graph.
    #[cfg(test)]
    fn edges(&self) -> usize {
        self.out_node.len()
    }
}

/// One path: the functions from the origin to the target, and the call site
/// in each function but the last.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CallChain {
    nodes: Vec<u32>,
    sites: Vec<u64>,
}

/// What a search found.
#[derive(Debug, Default, PartialEq, Eq)]
struct Found {
    paths: Vec<CallChain>,
    /// The search ran out of budget before it was done.
    cut: bool,
    visited: u64,
}

/// What a search is asked.
#[derive(Debug, Clone, Copy)]
enum Ask<'a> {
    /// The shortest paths from any of `sources` to `target`.
    From { sources: &'a [u32], target: u32 },
    /// The nearest origins that reach `target`, one path each.
    Reaching { target: u32 },
}

impl CallIndex {
    /// Answers `ask` with at most `max_paths` paths, visiting at most
    /// `budget` edges.
    fn search(&self, ask: Ask<'_>, max_paths: usize, budget: u64) -> Found {
        match ask {
            Ask::From { sources, target } => self.paths_from(sources, target, max_paths, budget),
            Ask::Reaching { target } => self.origins_of(target, max_paths, budget),
        }
    }

    fn paths_from(&self, sources: &[u32], target: u32, max_paths: usize, budget: u64) -> Found {
        let mut found = Found::default();
        let mut distance = vec![u32::MAX; self.nodes.len()];
        let mut queue: Vec<u32> = Vec::new();
        for &source in sources {
            if distance[source as usize] == u32::MAX {
                distance[source as usize] = 0;
                queue.push(source);
            }
        }
        let mut reached = distance[target as usize] == 0;
        let mut head = 0;
        'walk: while !reached && head < queue.len() {
            let node = queue[head];
            head += 1;
            for at in self.calls(node) {
                if found.visited >= budget {
                    found.cut = true;
                    break 'walk;
                }
                found.visited += 1;
                let callee = self.out_node[at];
                if distance[callee as usize] == u32::MAX {
                    distance[callee as usize] = distance[node as usize] + 1;
                    queue.push(callee);
                    if callee == target {
                        // The levels before the target are done: every
                        // shortest path is found from the target back.
                        reached = true;
                        break;
                    }
                }
            }
        }
        if !reached {
            return found;
        }
        // Back from the target over the callers that are one level nearer.
        // `stack` holds a path from the target (first) to the node the walk
        // is at; `taken[i]` is the call from `stack[i + 1]` to `stack[i]`.
        let mut stack: Vec<(u32, usize)> = vec![(target, 0)];
        let mut taken: Vec<usize> = Vec::new();
        'back: while let Some(&(node, from)) = stack.last() {
            let level = distance[node as usize];
            if level == 0 {
                let nodes: Vec<u32> = stack.iter().rev().map(|(node, _)| *node).collect();
                let sites = taken.iter().rev().map(|at| self.out_site[*at]).collect();
                found.paths.push(CallChain { nodes, sites });
                if found.paths.len() == max_paths {
                    break;
                }
                stack.pop();
                taken.pop();
                continue;
            }
            let callers = self.callers(node);
            let mut at = from;
            while at < callers.len() {
                if found.visited >= budget {
                    found.cut = true;
                    break 'back;
                }
                found.visited += 1;
                let caller = self.in_node[callers.start + at];
                if distance[caller as usize] == level - 1 {
                    break;
                }
                at += 1;
            }
            if at == callers.len() {
                stack.pop();
                taken.pop();
                continue;
            }
            stack.last_mut().expect("a node").1 = at + 1;
            stack.push((self.in_node[callers.start + at], 0));
            taken.push(self.in_edge[callers.start + at] as usize);
        }
        found
    }

    fn origins_of(&self, target: u32, max_paths: usize, budget: u64) -> Found {
        let mut found = Found::default();
        let mut distance = vec![u32::MAX; self.nodes.len()];
        distance[target as usize] = 0;
        let mut queue = vec![target];
        let mut origins: Vec<u32> = Vec::new();
        let mut head = 0;
        'walk: while origins.len() < max_paths && head < queue.len() {
            let node = queue[head];
            head += 1;
            for at in self.callers(node) {
                if found.visited >= budget {
                    found.cut = true;
                    break 'walk;
                }
                found.visited += 1;
                let caller = self.in_node[at];
                if distance[caller as usize] != u32::MAX {
                    continue;
                }
                distance[caller as usize] = distance[node as usize] + 1;
                queue.push(caller);
                if self.flags[caller as usize] != 0 || self.callers(caller).is_empty() {
                    origins.push(caller);
                    if origins.len() == max_paths {
                        break 'walk;
                    }
                }
            }
        }
        // From each origin down to the target over the nearest callee.
        for origin in origins {
            let (mut nodes, mut sites) = (vec![origin], Vec::new());
            let mut node = origin;
            while node != target {
                let level = distance[node as usize];
                let next = self.calls(node).find(|at| {
                    found.visited += 1;
                    distance[self.out_node[*at] as usize] == level - 1
                });
                let Some(at) = next else {
                    break;
                };
                node = self.out_node[at];
                nodes.push(node);
                sites.push(self.out_site[at]);
            }
            if node == target {
                found.paths.push(CallChain { nodes, sites });
            }
            if found.visited >= budget {
                found.cut = true;
                break;
            }
        }
        found.visited = found.visited.min(budget);
        found
    }
}

/// What the request asks, read.
#[derive(Debug)]
struct Request {
    /// The source address; `None` for any entry point (and for a reverse
    /// search, which has none).
    from: Option<u64>,
    to: u64,
    max_paths: usize,
    reverse: bool,
}

fn invalid(message: String) -> ApiError {
    ApiError::from(CliRunError::invalid_args(message))
}

impl Request {
    fn read(query: &HashMap<String, String>) -> Result<Self, ApiError> {
        let reverse = match query.get("reverse").map(String::as_str) {
            None | Some("0" | "false") => false,
            Some("1" | "true") => true,
            Some(other) => {
                return Err(invalid(format!("`reverse` must be 0 or 1, got `{other}`")));
            }
        };
        let max_paths = match query.get("max_paths") {
            None => DEFAULT_PATHS,
            Some(text) => Some(text)
                .filter(|text| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
                .and_then(|text| text.parse::<usize>().ok())
                .filter(|count| (1..=MAX_PATHS).contains(count))
                .ok_or_else(|| {
                    invalid(format!(
                        "`max_paths` must be a whole number from 1 to {MAX_PATHS}"
                    ))
                })?,
        };
        let address = |name: &str, text: &str| {
            parse_address(text)
                .map_err(|error| invalid(format!("invalid `{name}` address `{text}`: {error}")))
        };
        let to = query.get("to").ok_or_else(|| {
            invalid("`to` is required: the address of the target function".into())
        })?;
        let to = address("to", to)?;
        let from = match (reverse, query.get("from").map(String::as_str)) {
            (true, _) | (false, Some("entry")) => None,
            (false, Some(text)) => Some(address("from", text)?),
            (false, None) => {
                return Err(invalid(
                    "`from` is required: an address, or `entry` for any entry point".into(),
                ));
            }
        };
        Ok(Self {
            from,
            to,
            max_paths,
            reverse,
        })
    }
}

fn function_not_found(address: u64) -> ApiError {
    ApiError::not_found(
        "function_not_found",
        format!("no function holds the address {address:#x}: it is not in the code of the image"),
    )
}

/// GET /api/images/{id}/call-path?from=0x..|entry&to=0x..&max_paths=5&reverse=0
///
/// See the module for the answer. An address names the function that holds
/// it. `from` and `to` that hold no code are a 404 `function_not_found`;
/// a request that cannot be read is a 400 `invalid_args`.
pub(super) async fn image_call_path(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let request = Request::read(&query)?;
    let stored = lookup_image(&state, &image_id)?;
    let index = stored.call_index();
    let target = index
        .locate(request.to)
        .ok_or_else(|| function_not_found(request.to))?;
    // The functions the search starts from: the one `from` names, or the
    // entries.
    let source = match request.from {
        Some(address) => Some(
            index
                .locate(address)
                .ok_or_else(|| function_not_found(address))?,
        ),
        None => None,
    };
    let sources: Vec<u32> = match source {
        Some(source) => vec![source],
        None => (0..index.nodes.len() as u32)
            .filter(|node| index.flags[*node as usize] != 0)
            .collect(),
    };
    let ask = if request.reverse {
        Ask::Reaching { target }
    } else {
        Ask::From {
            sources: &sources,
            target,
        }
    };
    let found = index.search(ask, request.max_paths, EDGE_BUDGET);
    Ok(Json(answer(
        &stored,
        index,
        Resolved {
            reverse: request.reverse,
            source,
            target,
        },
        &found,
    )))
}

/// The functions a request named, found.
#[derive(Debug, Clone, Copy)]
struct Resolved {
    reverse: bool,
    /// The function `from` named; `None` for any entry, and for a reverse
    /// search.
    source: Option<u32>,
    target: u32,
}

/// The JSON of a search.
fn answer(
    stored: &StoredImageHandle,
    index: &CallIndex,
    resolved: Resolved,
    found: &Found,
) -> serde_json::Value {
    let labels = stored.labels();
    let hex = |address: u64| format!("{address:#x}");
    let paths: Vec<serde_json::Value> = found
        .paths
        .iter()
        .map(|path| {
            let steps: Vec<serde_json::Value> = path
                .nodes
                .iter()
                .enumerate()
                .map(|(at, node)| {
                    let address = index.nodes[*node as usize];
                    json!({
                        "address": hex(address),
                        "name": labels.at(address).next(),
                        "site": path.sites.get(at).map(|site| hex(*site)),
                    })
                })
                .collect();
            let first = path.nodes[0];
            let flags = index.flags[first as usize];
            let origin = if resolved.source.is_some() {
                "from"
            } else if flags & ENTRY != 0 {
                "entry"
            } else if flags & EXPORT != 0 {
                "export"
            } else {
                "root"
            };
            json!({ "length": path.sites.len(), "origin": origin, "steps": steps })
        })
        .collect();
    let stopped = if found.cut {
        Some("budget")
    } else if !index.complete {
        Some("index_budget")
    } else {
        None
    };
    let from = match (resolved.reverse, resolved.source) {
        (true, _) => serde_json::Value::Null,
        (false, Some(source)) => json!(hex(index.nodes[source as usize])),
        (false, None) => json!("entry"),
    };
    json!({
        "from": from,
        "to": hex(index.nodes[resolved.target as usize]),
        "reverse": resolved.reverse,
        "found": !paths.is_empty(),
        "paths": paths,
        "complete": stopped.is_none(),
        "stopped": stopped,
        "edges_visited": found.visited,
        "index": {
            "functions": index.nodes.len(),
            "edges": index.out_node.len(),
            "decoded": index.decoded,
            "complete": index.complete,
        },
        "indirect_calls": "not_followed",
    })
}

impl StoredImageHandle {
    /// The call graph of the image. Built on first use and kept for as long
    /// as the image is stored.
    fn call_index(&self) -> &CallIndex {
        self.call_index
            .get_or_init(|| CallIndex::build(&self.image, self.exports(), MAX_INDEX_INSTRUCTIONS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A graph of `count` functions at 0x1000, 0x1010, ... with the calls
    /// `(caller, callee)`; the site of a call is the caller's address plus
    /// the callee number.
    fn graph(count: u32, calls: &[(u32, u32)], flags: &[(u32, u8)]) -> CallIndex {
        let mut index = CallIndex {
            nodes: (0..count)
                .map(|node| 0x1000 + u64::from(node) * 0x10)
                .collect(),
            flags: vec![0; count as usize],
            complete: true,
            ..CallIndex::default()
        };
        for (node, flag) in flags {
            index.flags[*node as usize] |= flag;
        }
        index.link(
            calls
                .iter()
                .map(|(from, to)| {
                    (
                        *from,
                        *to,
                        0x1000 + u64::from(*from) * 0x10 + u64::from(*to),
                    )
                })
                .collect(),
        );
        index
    }

    fn nodes(found: &Found) -> Vec<Vec<u32>> {
        found.paths.iter().map(|path| path.nodes.clone()).collect()
    }

    #[test]
    fn the_shortest_paths_are_all_listed_in_address_order() {
        let index = graph(
            6,
            &[(0, 1), (0, 2), (1, 3), (2, 3), (3, 4), (0, 5), (5, 4)],
            &[],
        );
        let ask = Ask::From {
            sources: &[0],
            target: 4,
        };
        // 0 -> 5 -> 4 is the only path of two calls.
        let found = index.search(ask, 5, EDGE_BUDGET);
        assert_eq!(nodes(&found), vec![vec![0, 5, 4]]);
        assert_eq!(found.paths[0].sites, vec![0x1005, 0x1054]);
        // To 3 there are two.
        let found = index.search(
            Ask::From {
                sources: &[0],
                target: 3,
            },
            5,
            EDGE_BUDGET,
        );
        assert_eq!(nodes(&found), vec![vec![0, 1, 3], vec![0, 2, 3]]);
        let capped = index.search(
            Ask::From {
                sources: &[0],
                target: 3,
            },
            1,
            EDGE_BUDGET,
        );
        assert_eq!(nodes(&capped), vec![vec![0, 1, 3]]);
        assert!(!found.cut);
    }

    #[test]
    fn a_source_that_is_the_target_is_a_path_of_no_calls() {
        let index = graph(2, &[(0, 1)], &[]);
        let found = index.search(
            Ask::From {
                sources: &[1],
                target: 1,
            },
            5,
            EDGE_BUDGET,
        );
        assert_eq!(nodes(&found), vec![vec![1]]);
        assert!(found.paths[0].sites.is_empty());
    }

    #[test]
    fn a_cycle_ends_and_no_path_is_found_and_not_cut() {
        let index = graph(4, &[(0, 1), (1, 2), (2, 0), (3, 0)], &[]);
        let found = index.search(
            Ask::From {
                sources: &[0],
                target: 3,
            },
            5,
            EDGE_BUDGET,
        );
        assert!(found.paths.is_empty());
        assert!(!found.cut);
        assert_eq!(found.visited, 3);
    }

    #[test]
    fn several_sources_give_the_nearest_paths_from_any() {
        let index = graph(5, &[(0, 1), (1, 2), (2, 4), (3, 4)], &[]);
        let found = index.search(
            Ask::From {
                sources: &[0, 3],
                target: 4,
            },
            5,
            EDGE_BUDGET,
        );
        assert_eq!(nodes(&found), vec![vec![3, 4]]);
    }

    #[test]
    fn a_search_over_the_budget_is_cut_and_says_so() {
        // 40 functions that all call each other; the target calls nothing and
        // nothing calls it.
        let mut calls = Vec::new();
        for from in 0..39 {
            for to in 0..39 {
                if from != to {
                    calls.push((from, to));
                }
            }
        }
        let index = graph(40, &calls, &[]);
        let ask = Ask::From {
            sources: &[0],
            target: 39,
        };
        let cut = index.search(ask, 5, 100);
        assert!(cut.cut);
        assert!(cut.paths.is_empty());
        assert_eq!(cut.visited, 100);
        let whole = index.search(ask, 5, EDGE_BUDGET);
        assert!(!whole.cut);
        assert_eq!(whole.visited, 39 * 38);
        // A target reached before the budget ends is answered whole.
        let near = index.search(
            Ask::From {
                sources: &[0],
                target: 1,
            },
            5,
            100,
        );
        assert!(!near.cut);
        assert_eq!(nodes(&near), vec![vec![0, 1]]);
    }

    #[test]
    fn a_long_chain_needs_no_recursion() {
        let count = 200_000u32;
        let calls: Vec<(u32, u32)> = (0..count - 1).map(|node| (node, node + 1)).collect();
        let index = graph(count, &calls, &[]);
        assert_eq!(index.edges(), calls.len());
        let found = index.search(
            Ask::From {
                sources: &[0],
                target: count - 1,
            },
            5,
            EDGE_BUDGET,
        );
        assert_eq!(found.paths.len(), 1);
        assert_eq!(found.paths[0].nodes.len(), count as usize);
        assert_eq!(found.paths[0].sites.len(), count as usize - 1);
        let back = index.search(Ask::Reaching { target: count - 1 }, 5, EDGE_BUDGET);
        assert_eq!(back.paths.len(), 1);
        assert_eq!(back.paths[0].nodes[0], 0);
    }

    #[test]
    fn reverse_gives_the_nearest_origins_one_path_each() {
        // 0 (entry) -> 1 -> 3; 2 (nothing calls it) -> 3; 4 (export) -> 0.
        let index = graph(
            5,
            &[(0, 1), (1, 3), (2, 3), (4, 0)],
            &[(0, ENTRY), (4, EXPORT)],
        );
        let found = index.search(Ask::Reaching { target: 3 }, 5, EDGE_BUDGET);
        // 2 is one call away; 0 and 4 are farther.
        assert_eq!(
            nodes(&found),
            vec![vec![2, 3], vec![0, 1, 3], vec![4, 0, 1, 3]]
        );
        assert_eq!(found.paths[1].sites, vec![0x1001, 0x1013]);
        let one = index.search(Ask::Reaching { target: 3 }, 1, EDGE_BUDGET);
        assert_eq!(nodes(&one), vec![vec![2, 3]]);
    }

    #[test]
    fn reverse_that_finished_every_path_within_the_budget_is_not_cut() {
        // 0 -> 1 -> 2: finding 0 takes 2 visits, the way down 2 more.
        let index = graph(3, &[(0, 1), (1, 2)], &[]);
        let whole = index.search(Ask::Reaching { target: 2 }, 5, EDGE_BUDGET);
        assert_eq!(whole.paths.len(), 1);
        assert_eq!(whole.visited, 4);
        let exact = index.search(Ask::Reaching { target: 2 }, 5, whole.visited);
        assert_eq!(exact.paths.len(), 1);
        assert!(!exact.cut, "every path completed");
        // One visit short, the way down is not finished.
        let short = index.search(Ask::Reaching { target: 2 }, 5, whole.visited - 1);
        assert!(short.cut);
    }

    #[test]
    fn reverse_with_no_caller_has_no_paths() {
        let index = graph(2, &[(0, 1)], &[]);
        let found = index.search(Ask::Reaching { target: 0 }, 5, EDGE_BUDGET);
        assert!(found.paths.is_empty());
        assert!(!found.cut);
    }

    #[test]
    fn a_function_is_found_by_an_address_inside_it_and_within_its_section() {
        let mut index = CallIndex {
            nodes: vec![0x1000, 0x1040, 0x2000],
            code: vec![(0x1000, 0x1100, 0x1000), (0x2000, 0x2100, 0x2000)],
            ..CallIndex::default()
        };
        index.flags = vec![0; 3];
        assert_eq!(index.locate(0x1000), Some(0));
        assert_eq!(index.locate(0x103f), Some(0));
        assert_eq!(index.locate(0x1040), Some(1));
        assert_eq!(index.locate(0x10ff), Some(1));
        assert_eq!(index.locate(0x1100), None);
        assert_eq!(index.locate(0x2050), Some(2));
        assert_eq!(index.locate(0xfff), None);
    }

    fn fixture(name: &str) -> ServedImage {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .join("fixtures/bin")
            .join(name);
        ServedImage::from_bytes(name.into(), std::fs::read(path).expect("fixture"))
            .expect("load fixture")
    }

    #[test]
    fn the_graph_of_an_image_is_built_from_its_direct_calls() {
        let image = fixture("arm64-symbolized");
        let index = CallIndex::build(&image, &Vec::new(), MAX_INDEX_INSTRUCTIONS);
        assert!(index.complete);
        assert_eq!(index.decoded, 40);
        // _exported_sum, _helper, _main and the stub _main calls.
        assert_eq!(
            index.nodes,
            [0x100000460, 0x1000004a0, 0x1000004b8, 0x1000004f4]
        );
        assert_eq!(index.edges(), 3);
        assert_eq!(index.locate(0x1000004c8), Some(2));
        // The entry is flagged; nothing else is, without exports.
        assert_eq!(index.flags.iter().filter(|flag| **flag != 0).count(), 1);
    }

    #[test]
    fn an_image_decoded_only_in_part_says_so() {
        let image = fixture("arm64-symbolized");
        let index = CallIndex::build(&image, &Vec::new(), 20);
        assert!(!index.complete);
        assert_eq!(index.decoded, 20);
        // The call at 0x100000488 is the 11th instruction: kept; those of
        // _main come after the 20th and are not.
        assert_eq!(index.edges(), 1);
    }

    #[test]
    fn the_request_is_read_with_its_defaults_and_refusals() {
        let query = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            pairs
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect()
        };
        let read = Request::read(&query(&[("from", "entry"), ("to", "0x10")])).expect("read");
        assert_eq!(
            (read.from, read.to, read.max_paths, read.reverse),
            (None, 0x10, 5, false)
        );
        let read = Request::read(&query(&[
            ("from", "0x20"),
            ("to", "0x10"),
            ("max_paths", "2"),
        ]))
        .expect("read");
        assert_eq!((read.from, read.max_paths), (Some(0x20), 2));
        let read = Request::read(&query(&[("to", "0x10"), ("reverse", "1")])).expect("read");
        assert!(read.reverse && read.from.is_none());
        for bad in [
            query(&[]),
            query(&[("to", "0x10")]),
            query(&[("from", "entry")]),
            query(&[("from", "main"), ("to", "0x10")]),
            query(&[("from", "entry"), ("to", "0x10"), ("max_paths", "0")]),
            query(&[("from", "entry"), ("to", "0x10"), ("max_paths", "11")]),
            query(&[("from", "entry"), ("to", "0x10"), ("reverse", "2")]),
        ] {
            assert!(Request::read(&bad).is_err(), "{bad:?}");
        }
    }
}
