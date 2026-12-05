//! The export trie, read with every step bounded.
//!
//! The trie comes from the file. The parsing dependency's walk recurses
//! once per level with no visited set, no depth limit and no check of the
//! library ordinal of a re-export. A trie whose edge leads back to a node
//! on its own path makes that walk recurse until the stack overflows,
//! which aborts the process, and an ordinal past the library list panics.
//! The walk here uses an explicit stack, reads only inside the export
//! range, and reports a malformed trie as a load error.
//!
//! Reading one node and the dispatch on its flags follow the dependency,
//! and the terminal information is built by its `ExportInfo::parse` once
//! this module has checked that every read it makes stays inside the
//! terminal information and that the ordinal names a library. The output
//! is the dependency's `Export` type, so a valid trie gives what the
//! dependency gave.

use crate::bind::{Cursor, malformed, name_limit};
use crate::errors::Result;
use goblin::mach::exports::{
    EXPORT_SYMBOL_FLAGS_KIND_MASK, EXPORT_SYMBOL_FLAGS_REEXPORT,
    EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER, Export, ExportInfo,
};
use goblin::mach::load_command::{CommandVariant, LoadCommand};

const STREAM: &str = "export trie";

/// The most nodes on one path from the root, the root included.
///
/// Edges lead from a node to a longer name, and a label of a real trie is
/// not empty, so the depth of a node is at most the length of its name.
/// The trie shares prefixes, which makes a path far shorter than its
/// name. 4,096 is above the longest symbol name in use, and 4,096 frames
/// of the explicit stack are a few kilobytes. The limit stops a crafted
/// chain early; it does not protect the stack, which does not grow with
/// the depth.
pub(crate) const MAX_DEPTH: usize = 4096;

/// The exports of the trie that the load commands name, in the order of
/// the walk. The last command that names a trie is the one that counts,
/// as in the dependency. A range of size 0 is an empty trie.
///
/// The range has been checked against the file by the caller; a range
/// outside the file is an error here too.
pub(crate) fn exports<'a>(
    bytes: &'a [u8],
    commands: &[LoadCommand],
    libs: &[&'a str],
) -> Result<Vec<Export<'a>>> {
    let mut range = None;
    for command in commands {
        match &command.command {
            CommandVariant::DyldInfo(info) | CommandVariant::DyldInfoOnly(info) => {
                range = Some((info.export_off as usize, info.export_size as usize));
            }
            CommandVariant::DyldExportsTrie(linkedit) => {
                range = Some((linkedit.dataoff as usize, linkedit.datasize as usize));
            }
            _ => {}
        }
    }
    let Some((start, size)) = range.filter(|(_, size)| *size > 0) else {
        return Ok(Vec::new());
    };
    let trie = start
        .checked_add(size)
        .and_then(|end| bytes.get(start..end))
        .ok_or_else(|| malformed(STREAM, "the range is outside the file"))?;
    walk(trie, libs, name_limit(bytes.len()))
}

/// A node whose children are being read: the position of the next edge,
/// the edges left, and the length of the name at the node.
struct Frame {
    next: usize,
    remaining: u64,
    name_len: usize,
}

struct Walker<'a, 'l> {
    cursor: Cursor<'a>,
    libs: &'l [&'a str],
    /// One bit per byte of the trie: a node starts there and was read.
    visited: Vec<u64>,
    frames: Vec<Frame>,
    name: String,
    /// Bytes of names of the exports so far, against `name_budget`.
    name_bytes: usize,
    name_budget: usize,
    exports: Vec<Export<'a>>,
}

/// Walks `trie`, the bytes of the export range, with a budget of
/// `name_budget` bytes for the names of the exports together.
///
/// Bounds, and why they hold:
/// - Every read goes through a cursor over `trie`, so none leaves the
///   range, and a ULEB128 over 64 bits is an error.
/// - A node is read once: a second edge to a node is an error. A trie is a
///   tree, so a valid one has no such edge, and a cycle is one. Nodes are
///   distinct offsets in the range, so there are at most `trie.len()`
///   nodes, hence at most that many exports and edges, and the work is
///   linear in the size of the range apart from the names.
/// - The depth is at most `MAX_DEPTH` and the stack is explicit.
/// - A node declares its children, and each edge takes at least two bytes
///   (a label's end and an offset), so a count above half of what is left
///   of the range is an error before any edge is read.
/// - The name at a node is the labels on its path. Each label is read from
///   the range and each edge is read once, so a name is shorter than the
///   range. A crafted chain can still make the names together (one per
///   export) quadratic in the range, so their total is limited to the
///   budget, which like the bind reader's follows the size of the file.
pub(crate) fn walk<'a>(
    trie: &'a [u8],
    libs: &[&'a str],
    name_budget: usize,
) -> Result<Vec<Export<'a>>> {
    let mut walker = Walker {
        cursor: Cursor {
            stream: trie,
            position: 0,
            name: STREAM,
        },
        libs,
        visited: vec![0; trie.len().div_ceil(64)],
        frames: Vec::new(),
        name: String::new(),
        name_bytes: 0,
        name_budget,
        exports: Vec::new(),
    };
    if trie.is_empty() {
        return Ok(walker.exports);
    }
    walker.enter(0)?;
    while let Some(frame) = walker.frames.last_mut() {
        if frame.remaining == 0 {
            walker.frames.pop();
            continue;
        }
        frame.remaining -= 1;
        let (next, name_len) = (frame.next, frame.name_len);
        walker.cursor.position = next;
        walker.name.truncate(name_len);
        let label = walker.cursor.symbol()?;
        let child = walker.cursor.uleb()?;
        let after = walker.cursor.position;
        // The frame is the last one, as it was.
        if let Some(frame) = walker.frames.last_mut() {
            frame.next = after;
        }
        let child = usize::try_from(child)
            .ok()
            .filter(|child| *child < trie.len())
            .ok_or_else(|| malformed(STREAM, "an edge leads to a node outside the trie"))?;
        walker.name.push_str(label);
        walker.enter(child)?;
    }
    Ok(walker.exports)
}

impl<'a> Walker<'a, '_> {
    /// Reads the node at `at`, records its export, and queues its children.
    fn enter(&mut self, at: usize) -> Result<()> {
        if self.frames.len() >= MAX_DEPTH {
            return Err(malformed(
                STREAM,
                &format!("a path of nodes is deeper than {MAX_DEPTH}"),
            ));
        }
        let (word, bit) = (at / 64, 1u64 << (at % 64));
        if self.visited[word] & bit != 0 {
            return Err(malformed(
                STREAM,
                "a node is reached twice (an edge leads back to a node on its path, or two edges share a node)",
            ));
        }
        self.visited[word] |= bit;

        let trie = self.cursor.stream;
        self.cursor.position = at;
        let size = self.cursor.uleb()?;
        let end = usize::try_from(size)
            .ok()
            .and_then(|size| self.cursor.position.checked_add(size))
            .filter(|end| *end <= trie.len())
            .ok_or_else(|| {
                malformed(
                    STREAM,
                    "the terminal information of a node runs past the end of the trie",
                )
            })?;
        if size > 0 {
            self.terminal(end)?;
        }
        self.cursor.position = end;
        let children = self.cursor.uleb()?;
        let room = (trie.len() - self.cursor.position) as u64 / 2;
        if children > room {
            return Err(malformed(
                STREAM,
                &format!(
                    "a node declares {children} children, more than the rest of the trie holds"
                ),
            ));
        }
        if children > 0 {
            self.frames.push(Frame {
                next: self.cursor.position,
                remaining: children,
                name_len: self.name.len(),
            });
        }
        Ok(())
    }

    /// Reads the terminal information that ends at `end` and records the
    /// export. The cursor is at its first byte.
    ///
    /// Flags: the kind (regular, thread-local, absolute) is the low two
    /// bits. Kind 3 is not defined; the dependency, and dyld, which does
    /// not check it either, read such an export as a regular one, and so
    /// does this, keeping the flags. A re-export (0x08) has a library
    /// ordinal and a name; a stub and resolver (0x10, with kind 0) has two
    /// offsets; the others have an address. Other bits (the weak
    /// definition bit and bits that mean nothing) are kept in the flags
    /// and change nothing else, so an unknown bit does not fail the file.
    fn terminal(&mut self, end: usize) -> Result<()> {
        let flags = self.cursor.uleb()?;
        let payload = self.cursor.position;
        let kind = flags & EXPORT_SYMBOL_FLAGS_KIND_MASK;
        let reexport = flags & EXPORT_SYMBOL_FLAGS_REEXPORT != 0;
        let stub = flags & EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER != 0;
        if kind != 3 && reexport {
            // Ordinal 0 names the image itself, as in the dependency's
            // list (`self` first) and in dyld, for which the ordinal of a
            // dependent library 0 is the image. One past the list is an
            // error.
            let ordinal = self.cursor.uleb()?;
            if ordinal >= self.libs.len() as u64 {
                return Err(malformed(
                    STREAM,
                    &format!(
                        "a re-export names library ordinal {ordinal}, and the file lists {}",
                        self.libs.len()
                    ),
                ));
            }
            self.cursor.symbol()?;
        } else if kind == 0 && !reexport && stub {
            self.cursor.uleb()?;
            self.cursor.uleb()?;
        } else {
            self.cursor.uleb()?;
        }
        if self.cursor.position > end {
            return Err(malformed(
                STREAM,
                "the terminal information of a node is longer than its size",
            ));
        }
        self.name_bytes = self.name_bytes.saturating_add(self.name.len());
        if self.name_bytes > self.name_budget {
            return Err(malformed(
                STREAM,
                "the names of the exports together are longer than the file has room for",
            ));
        }
        let trie = self.cursor.stream;
        let info = ExportInfo::parse(trie, self.libs, flags, payload)
            .map_err(|error| malformed(STREAM, &format!("terminal information: {error}")))?;
        self.exports.push(Export::new(self.name.clone(), info));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An offset in three bytes, so that nodes have one size.
    fn offset3(value: usize) -> [u8; 3] {
        [
            (value & 0x7f) as u8 | 0x80,
            ((value >> 7) & 0x7f) as u8 | 0x80,
            (value >> 14) as u8,
        ]
    }

    /// A chain of `nodes` nodes, each with one child, the last a terminal.
    fn chain(nodes: usize) -> Vec<u8> {
        let size = 1 + 1 + 2 + 3;
        let mut trie = Vec::new();
        for index in 0..nodes - 1 {
            trie.extend([0u8, 1, b'a', 0]);
            trie.extend(offset3((index + 1) * size));
        }
        trie.extend([2u8, 0, 1, 0]);
        trie
    }

    #[test]
    fn a_chain_of_the_limit_is_read_and_one_more_is_an_error() {
        let libs = ["self"];
        let trie = chain(MAX_DEPTH);
        let exports = walk(&trie, &libs, usize::MAX).expect("at the limit");
        assert_eq!(exports.len(), 1);
        assert_eq!(exports[0].name.len(), MAX_DEPTH - 1);
        let error = walk(&chain(MAX_DEPTH + 1), &libs, usize::MAX).expect_err("past the limit");
        assert!(error.to_string().contains("deeper than"), "{error}");
    }

    #[test]
    fn the_names_of_the_exports_together_are_limited() {
        // Every node of a chain is an export, so the names add up.
        let nodes = 50usize;
        let size = 3 + 1 + 2 + 3;
        let mut trie = Vec::new();
        for index in 0..nodes {
            trie.extend([2u8, 0, 1]);
            if index + 1 < nodes {
                trie.extend([1u8, b'a', 0]);
                trie.extend(offset3((index + 1) * size));
            } else {
                trie.push(0);
            }
        }
        let libs = ["self"];
        let all = walk(&trie, &libs, usize::MAX).expect("walks");
        assert_eq!(all.len(), nodes);
        let total: usize = all.iter().map(|export| export.name.len()).sum();
        assert!(walk(&trie, &libs, total).is_ok());
        let error = walk(&trie, &libs, total - 1).expect_err("one byte over");
        assert!(error.to_string().contains("together"), "{error}");
    }
}
