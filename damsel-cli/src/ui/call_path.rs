//! `GET /api/images/{id}/call-path?from=0x..|entry&to=0x..&max_paths=5&reverse=0`
//! (WEB-F40): the shortest call paths between two functions of an image,
//! each a chain of functions with the call site of every hop.
//!
//! An image served by the page has no call facts (those belong to a
//! project, WEB-F26), so the route builds its own call graph from the code:
//!
//! - the **edges** are the direct calls, `bl` on arm64 and `call` on x86-64
//!   with a target in the instruction, decoded in the executable sections
//!   (the decoder of the instruction search; a linear sweep, so data in
//!   code may be read as a call). Indirect calls (`blr`, `call rax`), tail
//!   calls (`b`, `jmp`) and calls through a stub or PLT entry beyond the
//!   stub's own address are not followed; the answer says so
//!   (`indirect_calls: "not_followed"`). A stub or PLT entry is a step
//!   named by its import (`puts@plt`, `_puts`);
//! - the **functions** are the code symbols, the targets of the direct
//!   calls, the entry points, the exported functions and, in an ELF, the
//!   starts of the `.eh_frame` FDEs (so that a stripped image has the
//!   functions nothing calls). A call site belongs to the nearest function
//!   at or below it in its section; this is a heuristic where the image has
//!   neither a symbol nor an FDE for a function that nothing calls (a
//!   Mach-O with no symbols, or an ELF with no `.eh_frame`), and a
//!   constructor there may take in the unnamed functions after it;
//! - the **entry points** are, nearest to the loader first: the entry point
//!   of the image; `main` (`_main`) where the image has it and the
//!   constructors of its `.init_array` (ELF); and, only where nothing from
//!   those reaches the target, the dynamic exports (ELF `.dynsym`, and the
//!   defined global code symbols of a Mach-O that has no entry point, a dylib
//!   or bundle: the exports of the exports route, at their real addresses;
//!   the dyld listing is not used, as it shifts a dylib's addresses by the
//!   image base it guesses). A global symbol of an ELF `.symtab` is no
//!   export. The constructors are the slots of `.preinit_array` and
//!   `.init_array`, each as a `R_*_RELATIVE` relocation fills it (its addend:
//!   `lld` and Rust PIEs leave the file's slot zero) or else as the file
//!   holds it.
//!
//! The graph is built once per stored image and kept with it, in steps:
//! each request decodes at most [`STEP_INSTRUCTIONS`] instructions (or runs
//! for [`STEP_MILLIS`], whichever ends first) and, until the graph is
//! complete, answers `index.complete: false` and `stopped:
//! "index_building"` with the progress (`index.done` of `index.total` bytes
//! of code, `index.decoded` instructions) and no search; the page asks again.
//! The server answers one request at a time, so no request holds it for
//! more than a step. A graph that reached [`MAX_INDEX_INSTRUCTIONS`]
//! instructions or [`MAX_CALLS`] recorded calls stops there; it says so
//! (`index.complete: false`, `stopped: "index_budget"`) and so does every
//! answer made from it. `index.stage` says where the build is: `"decode"`
//! (the steps over the code), `"resolve"` (the answer of the request that
//! resolved the functions), `"link"` (reserved: the request after it links
//! the edges and answers the search) and `"done"` (the answer of a finished
//! graph, including one that stopped at the budget); the page counts an
//! answer that moved to a later stage as progress.
//!
//! A search visits at most [`EDGE_BUDGET`] edges (steps of the walk back
//! over the paths found count too). A search that ran out says so
//! (`complete: false`, `stopped: "budget"`). The search is a breadth-first
//! walk; it stops as soon as the target is reached, because the shortest
//! paths are then known: they are found again from the target, back over
//! the callers that are one level nearer, the first `max_paths` of them in
//! address order. `more` is true when there are more of them than that.
//!
//! `reverse=1` asks who reaches the target: the walk goes over the callers
//! of the target, and the origins are the entry points above and the
//! functions nothing calls, nearest first, one shortest path for each, up
//! to `max_paths` of them. `from` is not read.
//!
//! The answer:
//!
//! ```json
//! { "from": "entry" | "0x..", "to": "0x..", "reverse": false,
//!   "found": true,
//!   "paths": [{ "length": 2, "origin": "entry" | "main" | "init" | "export" | "root" | "from",
//!               "steps": [{ "address": "0x..", "name": "_main", "site": "0x.." },
//!                         { "address": "0x..", "name": null, "site": null }],
//!               "elided": 0 }],
//!   "more": false, "target_is": null | "entry" | "export",
//!   "complete": true, "stopped": null, "edges_visited": 12,
//!   "index": { "functions": 3, "edges": 2, "decoded": 40, "complete": true,
//!              "done": 160, "total": 160, "stage": "done",
//!              "unwind": "none" | "read" | "partial" | "skipped" },
//!   "indirect_calls": "not_followed" }
//! ```
//!
//! A step is a function; `site` is the address of the call in it that
//! reaches the next step (the lowest of its calls to that function), null
//! on the last step. `name` is null for a function with no symbol. A path
//! of over 200 steps sends its first 100 and last 100, and `elided` counts
//! the steps between (`length` is the whole path's). `index.unwind` says
//! what was made of `.eh_frame` (the function starts of a stripped image):
//! `"partial"` when the table was cut at its FDE (or CIE) cap and
//! `"skipped"` when none of its FDEs could be read (each points at no CIE of
//! the table, or at one with no readable encoding): the nearest-symbol
//! start is used for what was not read.
//! `target_is` says the target is itself an entry point (`"entry"`: the
//! entry, `main` or a constructor) or a dynamic export (`"export"`); with
//! `from=entry` such a target is a path of no calls only when it is the
//! entry point of the image, and otherwise has no path from itself.

use super::image::ServedImage;
use super::find_bytes::disjoint_pieces;
use super::find_instructions::{DECODE_CHUNK, architecture_of, code_sections, decode};
use super::{ApiError, AppState, StoredImageHandle, lookup_image};
use crate::{CliRunError, parse_address};
use axum::Json;
use axum::extract::{Path, Query, State};
use damsel_core::{Architecture, DecodedInstruction, Operand, SymbolKind};
use damsel_elf::{ElfBinding, ElfVisibility};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// The most instructions one request decodes while the graph is built.
/// Measured in a release build: 0.8 microseconds an instruction, so a step
/// takes about 0.2 s.
const STEP_INSTRUCTIONS: u64 = 250_000;
/// The longest a request keeps decoding (checked every [`DECODE_CHUNK`]
/// instructions), for a machine slower than the one above.
const STEP_MILLIS: u64 = 150;
/// The most instructions decoded for the graph of an image, over all the
/// requests that build it (about 26 s of decoding in all in a release
/// build). The code beyond is not read; the graph says so.
const MAX_INDEX_INSTRUCTIONS: u64 = 32_000_000;
/// The most direct calls recorded for the graph (16 bytes each while it is
/// built, 20 bytes an edge once it is). The code beyond is not read.
const MAX_CALLS: usize = 4_000_000;
/// The most edges one search visits (see the module). A search that
/// visits them all takes about 4 ms in a release build.
const EDGE_BUDGET: u64 = 2_000_000;
/// Paths in an answer when the request names no `max_paths`, and the most it
/// may name.
const DEFAULT_PATHS: usize = 5;
const MAX_PATHS: usize = 10;

/// What a function is to the image. `ENTRY`, `MAIN` and `INIT` are the
/// entry points the loader or the runtime starts; `EXPORT` is a dynamic
/// export, tried after those.
const ENTRY: u8 = 1;
const EXPORT: u8 = 2;
const MAIN: u8 = 4;
const INIT: u8 = 8;
const STARTS: u8 = ENTRY | MAIN | INIT;

/// The call graph of an image: functions by address and the direct calls
/// between them, in both directions (compressed rows: the edges of function
/// `n` are `start[n]..start[n + 1]`).
#[derive(Debug, Default)]
pub(super) struct CallIndex {
    /// The functions, sorted by address, none twice.
    nodes: Vec<u64>,
    /// `ENTRY`, `EXPORT`, `MAIN` and `INIT` of each function.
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
    /// Instructions decoded, the bytes of code they cover and the bytes of
    /// code there are, and whether that was all the code.
    decoded: u64,
    done: u64,
    total: u64,
    complete: bool,
    /// What was made of the unwind table of the image.
    unwind: Unwind,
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

/// The dynamic exports of the image that are code: an ELF's `.dynsym` (not
/// the global symbols of `.symtab`) and, of a Mach-O that has no entry
/// point (a dylib or a bundle), its export trie. An executable's exports are
/// not entry points.
fn dynamic_exports(image: &ServedImage) -> Vec<u64> {
    match image {
        // The defined global symbols that are code, as the exports route
        // lists them. The dyld listing is not used: it shifts the addresses
        // of a dylib whose `__TEXT` is at 0 by the base it guesses.
        ServedImage::MachO(image) if image.entry_point().is_none() => image
            .symbols()
            .iter()
            .filter(|symbol| symbol.defined && symbol.global && !symbol.name.is_empty())
            .filter(|symbol| match image.containing_section(symbol.address) {
                Some(section) => section.executable,
                None => symbol.kind == SymbolKind::Text,
            })
            .map(|symbol| symbol.address)
            .collect(),
        ServedImage::MachO(_) => Vec::new(),
        ServedImage::Elf(image) => image
            .symbols
            .iter()
            .filter(|symbol| {
                symbol.dynamic
                    && symbol.defined
                    && symbol.is_text
                    && !symbol.name.is_empty()
                    && matches!(
                        symbol.binding,
                        ElfBinding::Global | ElfBinding::Weak | ElfBinding::Unique
                    )
                    && matches!(
                        symbol.visibility,
                        ElfVisibility::Default | ElfVisibility::Protected
                    )
            })
            .map(|symbol| symbol.address)
            .collect(),
    }
}

/// The constructors an ELF lists in `.preinit_array` and `.init_array`. A
/// slot that a `R_*_RELATIVE` relocation fills holds the relocation's addend
/// (the address, in an image loaded at 0): `lld` and Rust position-independent
/// executables leave the file's slot zero. A slot with no such relocation
/// holds the file's own value (`ld` writes the link-time one as well). A
/// table that neither fills gives none.
fn constructors(image: &ServedImage) -> Vec<u64> {
    let ServedImage::Elf(elf) = image else {
        return Vec::new();
    };
    let relative: HashMap<u64, u64> = elf
        .relocations
        .iter()
        .filter(|relocation| relocation.kind == "relative")
        .map(|relocation| (relocation.offset, relocation.addend as u64))
        .collect();
    elf.sections
        .iter()
        .filter(|section| {
            section.allocated && matches!(section.name.as_str(), ".preinit_array" | ".init_array")
        })
        .flat_map(|section| {
            let size = usize::try_from(section.size).unwrap_or(0).min(1 << 20);
            let bytes = image.bytes_at(section.address, size);
            (0..size / 8)
                .map(|slot| {
                    let at = section.address.wrapping_add(slot as u64 * 8);
                    relative.get(&at).copied().unwrap_or_else(|| {
                        bytes.get(slot * 8..slot * 8 + 8).map_or(0, |word| {
                            u64::from_le_bytes(word.try_into().expect("8 bytes"))
                        })
                    })
                })
                .collect::<Vec<_>>()
        })
        .filter(|address| *address != 0)
        .collect()
}

/// What was made of the unwind table of an image.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Unwind {
    /// The image has none (or is not an ELF).
    #[default]
    None,
    /// Every record was read.
    Read,
    /// The table was cut: only the first [`UNWIND_MAX_FDES`] FDEs (or
    /// [`UNWIND_MAX_CIES`] CIEs) were read.
    Partial,
    /// None of its FDEs could be read: each points at a record that is not
    /// a CIE of the table, or at a CIE with no readable encoding.
    Skipped,
}

impl Unwind {
    fn name(self) -> &'static str {
        match self {
            Unwind::None => "none",
            Unwind::Read => "read",
            Unwind::Partial => "partial",
            Unwind::Skipped => "skipped",
        }
    }
}

/// The most FDEs read.
const UNWIND_MAX_FDES: usize = 1 << 21;
/// The most CIEs kept (real tables have a handful).
const UNWIND_MAX_CIES: usize = 1 << 16;
/// The longest augmentation string of a CIE read (real ones are `zR`,
/// `zPLR` and the like).
const UNWIND_MAX_AUGMENTATION: usize = 64;
/// The pointer encoding of an FDE whose CIE has no `z` augmentation:
/// `DW_EH_PE_pcrel | DW_EH_PE_sdata4`, which GCC and Clang emit (the same
/// the parser of `damsel_elf` assumes).
const UNWIND_DEFAULT_ENCODING: u8 = 0x1b;

/// The size of the LEB128 at `cursor`, which is passed (at most 10 bytes).
fn skip_leb128(body: &[u8], cursor: &mut usize) -> Option<()> {
    let bytes = body.get(*cursor..)?;
    let length = bytes.iter().take(10).position(|byte| byte & 0x80 == 0)?;
    *cursor += length + 1;
    Some(())
}

/// The size in bytes of a fixed-size `DW_EH_PE` format (`None` for the
/// others: the LEB128 ones, which no FDE of a real toolchain uses).
fn encoded_size(format: u8) -> Option<usize> {
    match format {
        0x00 | 0x04 | 0x0c => Some(8),
        0x03 | 0x0b => Some(4),
        0x02 | 0x0a => Some(2),
        _ => None,
    }
}

/// The FDE pointer encoding of the CIE whose bytes after its id are `body`:
/// the `R` of its augmentation, `absptr` for a `z` augmentation without
/// `R`, [`UNWIND_DEFAULT_ENCODING`] with no `z`. `None` when the CIE has no
/// readable encoding (an augmentation that is too long or not ended, a
/// letter that is not known, a field that runs out). The work is bounded
/// by the constants above, not by the length of the CIE.
fn cie_encoding(body: &[u8]) -> Option<u8> {
    let version = *body.first()?;
    let rest = body.get(1..)?;
    let length = rest
        .iter()
        .take(UNWIND_MAX_AUGMENTATION + 1)
        .position(|byte| *byte == 0)?;
    let Some(letters) = rest[..length].strip_prefix(b"z") else {
        return Some(UNWIND_DEFAULT_ENCODING);
    };
    let mut cursor = 1 + length + 1;
    skip_leb128(body, &mut cursor)?; // code alignment factor
    skip_leb128(body, &mut cursor)?; // data alignment factor
    if version == 1 {
        cursor += 1; // return address register (u8)
    } else {
        skip_leb128(body, &mut cursor)?;
    }
    skip_leb128(body, &mut cursor)?; // augmentation data length
    for letter in letters {
        match letter {
            b'R' => return body.get(cursor).copied(),
            b'L' => cursor += 1,
            b'P' => {
                let encoding = *body.get(cursor)?;
                cursor += 1 + encoded_size(encoding & 0x0f)?;
            }
            b'S' | b'B' => {}
            _ => return None,
        }
    }
    Some(0) // `z` without `R`: absptr
}

/// One fixed-size `DW_EH_PE` value of `format` at the start of `bytes`.
fn read_encoded(bytes: &[u8], format: u8) -> Option<i128> {
    let size = encoded_size(format)?;
    let bytes = bytes.get(..size)?;
    let mut word = [0u8; 8];
    word[..size].copy_from_slice(bytes);
    let value = u64::from_le_bytes(word);
    Some(match format {
        0x00 | 0x04 | 0x02 | 0x03 => i128::from(value),
        0x0a => i128::from(value as u16 as i16),
        0x0b => i128::from(value as u32 as i32),
        _ => i128::from(value as i64),
    })
}

/// The start of the function of the FDE whose fields (after its CIE
/// pointer) are `fields`, at the address `field_vaddr`, read with the
/// pointer `encoding`. The outer `None` is an FDE that cannot be read
/// (an encoding that is not supported, a field that runs out, an extent
/// out of the address space); the inner one is an FDE of no function (an
/// empty extent or a start of zero).
fn fde_start(fields: &[u8], encoding: u8, field_vaddr: i128) -> Option<Option<u64>> {
    let base = match encoding & 0xf0 {
        0x00 => 0,           // absolute
        0x10 => field_vaddr, // pcrel
        _ => return None,
    };
    let format = encoding & 0x0f;
    let pc_begin = read_encoded(fields, format)?;
    let pc_range = read_encoded(fields.get(encoded_size(format)?..)?, format)?;
    let start = u64::try_from(base + pc_begin).ok()?;
    let end = u64::try_from(base + pc_begin + pc_range).ok()?;
    Some((end > start && start > 0).then_some(start))
}

/// The function starts of the FDEs of `.eh_frame` (`data`, at `vaddr`), from
/// one walk over its records. The pointer encoding of each CIE at a record
/// boundary is read once, and an FDE is read only through such a CIE: an
/// FDE that points anywhere else (into the body of another record) is
/// skipped, so the work is linear in the size of the section. Reading stops
/// at [`UNWIND_MAX_FDES`] FDEs or [`UNWIND_MAX_CIES`] CIEs.
fn read_unwind(data: &[u8], vaddr: u64) -> (Vec<u64>, Unwind) {
    let mut starts = Vec::new();
    // (offset, encoding) of the CIEs walked, in the order of the offsets.
    let mut cies: Vec<(usize, Option<u8>)> = Vec::new();
    let (mut fdes, mut unreadable, mut cut) = (0usize, 0usize, false);
    let mut offset = 0usize;
    while offset + 8 <= data.len() {
        let length = u32::from_le_bytes(data[offset..offset + 4].try_into().expect("4 bytes"));
        // The end marker, or a 64-bit length (which the parser stops at too).
        if length == 0 || length == 0xffff_ffff || length < 4 {
            break;
        }
        let Some(end) = (offset + 4).checked_add(length as usize) else {
            break;
        };
        if end > data.len() {
            break;
        }
        let id = u32::from_le_bytes(data[offset + 4..offset + 8].try_into().expect("4 bytes"));
        if id == 0 {
            if cies.len() == UNWIND_MAX_CIES {
                cut = true;
                break;
            }
            cies.push((offset, cie_encoding(&data[offset + 8..end])));
        } else {
            if fdes == UNWIND_MAX_FDES {
                cut = true;
                break;
            }
            fdes += 1;
            // The CIE pointer counts back from its own field.
            let encoding = (offset + 4)
                .checked_sub(id as usize)
                .and_then(|cie| cies.binary_search_by_key(&cie, |(at, _)| *at).ok())
                .and_then(|found| cies[found].1);
            let field = offset + 8;
            let field_vaddr = i128::from(vaddr) + field as i128;
            match encoding.and_then(|encoding| fde_start(&data[field..end], encoding, field_vaddr)) {
                Some(Some(start)) => starts.push(start),
                Some(None) => {}
                None => unreadable += 1,
            }
        }
        offset = end;
    }
    let unwind = if cut {
        Unwind::Partial
    } else if unreadable > 0 && starts.is_empty() {
        Unwind::Skipped
    } else {
        Unwind::Read
    };
    (starts, unwind)
}

/// The function starts that an ELF's `.eh_frame` lists (one FDE for each
/// function that unwinds): the starts of the functions a stripped image has
/// no symbol for, which would else be read as part of the function below.
fn unwind_starts(image: &ServedImage) -> (Vec<u64>, Unwind) {
    let ServedImage::Elf(elf) = image else {
        return (Vec::new(), Unwind::None);
    };
    let Some(section) = elf
        .sections
        .iter()
        .find(|section| section.allocated && section.name == ".eh_frame")
    else {
        return (Vec::new(), Unwind::None);
    };
    let size = usize::try_from(section.size).unwrap_or(0).min(1 << 28);
    read_unwind(image.bytes_at(section.address, size), section.address)
}

/// The address of `main`, where the image has a function of that name.
fn main_of(image: &ServedImage) -> Option<u64> {
    image
        .function_starts()
        .into_iter()
        .find(|(_, _, name)| name == "main" || name == "_main")
        .map(|(address, _, _)| address)
}

/// A range of code `(start, end, section start)`.
type CodeRange = (u64, u64, u64);

/// The code ranges `(start, end, section start)` of the image, sorted and
/// disjoint, and the pieces `(address, size)` the decoder reads.
fn code_ranges(image: &ServedImage) -> (Vec<CodeRange>, Vec<(u64, usize)>) {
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
    let code = pieces
        .iter()
        .map(|(index, address, size)| {
            (
                *address,
                address.saturating_add(*size as u64),
                listed[*index].1,
            )
        })
        .collect();
    let pieces = pieces
        .into_iter()
        .map(|(_, address, size)| (address, size))
        .collect();
    (code, pieces)
}

/// The end of the code range of `code` that holds `address`, with its
/// section.
fn section_of(code: &[(u64, u64, u64)], address: u64) -> Option<u64> {
    let after = code.partition_point(|(start, _, _)| *start <= address);
    let (_, end, section) = code.get(after.checked_sub(1)?)?;
    (address < *end).then_some(*section)
}

/// The graph of an image on its way: the cursor in the code and the direct
/// calls found so far.
#[derive(Debug)]
pub(super) struct IndexBuilder {
    architecture: Architecture,
    code: Vec<(u64, u64, u64)>,
    pieces: Vec<(u64, usize)>,
    /// The piece the cursor is in and the offset in it.
    piece: usize,
    offset: usize,
    decoded: u64,
    done: u64,
    total: u64,
    /// The most instructions decoded in all, and the most calls recorded.
    budget: u64,
    max_calls: usize,
    /// The `(site, target)` of each direct call.
    calls: Vec<(u64, u64)>,
    /// Decoding is over, because the code ended or a budget did.
    decoded_all: bool,
    complete: bool,
}

/// How far a graph on its way has come.
#[derive(Debug, Clone)]
pub(super) struct Progress {
    /// Where the build is: `"decode"`, `"resolve"` or `"link"` (the last
    /// answer of a build, which is the graph itself, says `"done"`).
    stage: &'static str,
    decoded: u64,
    done: u64,
    total: u64,
    edges: usize,
    code: Vec<(u64, u64, u64)>,
}

impl IndexBuilder {
    pub(super) fn new(image: &ServedImage, budget: u64) -> Self {
        let (code, pieces) = code_ranges(image);
        let total = pieces.iter().map(|(_, size)| *size as u64).sum();
        Self {
            architecture: architecture_of(image),
            code,
            pieces,
            piece: 0,
            offset: 0,
            decoded: 0,
            done: 0,
            total,
            budget,
            max_calls: MAX_CALLS,
            calls: Vec::new(),
            decoded_all: false,
            complete: true,
        }
    }

    /// Decodes at most `instructions` more instructions, and stops at
    /// `deadline` (checked before each chunk). True when all the decoding is
    /// done: the code ended, or a budget did (`complete` is then false).
    pub(super) fn advance(
        &mut self,
        image: &ServedImage,
        instructions: u64,
        deadline: Option<Instant>,
    ) -> bool {
        // The unit an undecodable position is skipped by.
        let unit = match self.architecture {
            Architecture::X86_64 => 1,
            Architecture::Arm64 | Architecture::Arm64e => 4,
        };
        let mut stepped = 0u64;
        while self.piece < self.pieces.len() {
            let (address, size) = self.pieces[self.piece];
            let bytes = image.bytes_at(address, size);
            while self.offset < bytes.len() {
                if self.decoded >= self.budget || self.calls.len() >= self.max_calls {
                    self.complete = false;
                    self.decoded_all = true;
                    return true;
                }
                if stepped >= instructions || deadline.is_some_and(|at| Instant::now() >= at) {
                    return false;
                }
                let want = DECODE_CHUNK
                    .min(usize::try_from(self.budget - self.decoded).unwrap_or(usize::MAX))
                    .min(usize::try_from(instructions - stepped).unwrap_or(usize::MAX));
                let Ok(decoded) = decode(
                    self.architecture,
                    &bytes[self.offset..],
                    address + self.offset as u64,
                    want,
                ) else {
                    self.offset += unit;
                    self.done += unit as u64;
                    continue;
                };
                let Some(last) = decoded.last() else {
                    break;
                };
                let next = (last.address + u64::from(last.size) - address) as usize;
                self.done += (next - self.offset) as u64;
                self.offset = next;
                self.decoded += decoded.len() as u64;
                stepped += decoded.len() as u64;
                for instruction in &decoded {
                    if let Some(target) = direct_call_target(self.architecture, instruction) {
                        self.calls.push((instruction.address, target));
                    }
                }
            }
            // The rest of a piece that ends in less than one instruction is
            // done too.
            self.done += (size - self.offset.min(size)) as u64;
            self.piece += 1;
            self.offset = 0;
        }
        self.decoded_all = true;
        true
    }

    pub(super) fn progress(&self) -> Progress {
        Progress {
            stage: "decode",
            decoded: self.decoded,
            done: self.done.min(self.total),
            total: self.total,
            edges: self.calls.len(),
            code: self.code.clone(),
        }
    }

    /// The functions and the entry points of the graph, from the calls
    /// found, and its edges `(caller, callee, site)`, not yet linked.
    pub(super) fn resolve(self, image: &ServedImage) -> (CallIndex, Vec<(u32, u32, u64)>) {
        let mut index = CallIndex {
            code: self.code,
            decoded: self.decoded,
            done: if self.complete { self.total } else { self.done.min(self.total) },
            total: self.total,
            complete: self.complete,
            ..CallIndex::default()
        };
        let calls = self.calls;
        let entry = entry_of(image);
        let main = main_of(image);
        let initializers = constructors(image);
        let exports = dynamic_exports(image);
        let (unwinds, unwind) = unwind_starts(image);
        index.unwind = unwind;
        let mut nodes: Vec<u64> = image
            .function_starts()
            .into_iter()
            .map(|(address, _, _)| address)
            .chain(calls.iter().map(|(_, target)| *target))
            .chain(entry)
            .chain(main)
            .chain(initializers.iter().copied())
            .chain(exports.iter().copied())
            .chain(unwinds)
            .filter(|address| index.in_code(*address).is_some())
            .collect();
        nodes.sort_unstable();
        nodes.dedup();
        index.flags = vec![0; nodes.len()];
        index.nodes = nodes;
        let mut flag = |addresses: &mut dyn Iterator<Item = u64>, bit: u8| {
            for address in addresses {
                if let Ok(node) = index.nodes.binary_search(&address) {
                    index.flags[node] |= bit;
                }
            }
        };
        flag(&mut entry.into_iter(), ENTRY);
        flag(&mut main.into_iter(), MAIN);
        flag(&mut initializers.iter().copied(), INIT);
        flag(&mut exports.iter().copied(), EXPORT);
        let edges: Vec<(u32, u32, u64)> = calls
            .into_iter()
            .filter_map(|(site, target)| {
                let caller = index.locate(site)?;
                let callee = index.nodes.binary_search(&target).ok()? as u32;
                (caller != callee).then_some((caller, callee, site))
            })
            .collect();
        (index, edges)
    }

    /// The whole graph at once.
    #[cfg(test)]
    pub(super) fn finish(self, image: &ServedImage) -> CallIndex {
        let (mut index, edges) = self.resolve(image);
        index.link(edges);
        index
    }
}

/// How far the graph of an image is, while it is not complete.
#[derive(Debug)]
pub(super) enum Stage {
    /// Decoding the code, then resolving the functions.
    Decoding(IndexBuilder),
    /// The functions are known and the edges are to be linked.
    Linking(CallIndex, Vec<(u32, u32, u64)>),
}

/// The graph of an image and the stage it is at while it is not complete.
#[derive(Debug, Default)]
pub(super) struct CallState {
    done: OnceLock<CallIndex>,
    stage: Mutex<Option<Stage>>,
}

/// What a request finds of the graph.
pub(super) enum Step<'a> {
    Ready(&'a CallIndex),
    Building(Progress),
}

impl CallIndex {
    /// Builds the graph of `image` at once: the direct calls of its code,
    /// with at most `budget` instructions decoded.
    #[cfg(test)]
    pub(super) fn build(image: &ServedImage, budget: u64) -> Self {
        let mut builder = IndexBuilder::new(image, budget);
        while !builder.advance(image, u64::MAX, None) {}
        builder.finish(image)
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

    /// The section of the code range that holds `address`.
    fn in_code(&self, address: u64) -> Option<u64> {
        section_of(&self.code, address)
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

    /// The number of edges of the graph.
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
    /// There are more shortest paths (origins) than `paths` lists.
    more: bool,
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
        // One path more than `max_paths` is looked for: it says there are
        // more.
        let mut stack: Vec<(u32, usize)> = vec![(target, 0)];
        let mut taken: Vec<usize> = Vec::new();
        'back: while let Some(&(node, from)) = stack.last() {
            let level = distance[node as usize];
            if level == 0 {
                if found.paths.len() == max_paths {
                    found.more = true;
                    break;
                }
                let nodes: Vec<u32> = stack.iter().rev().map(|(node, _)| *node).collect();
                let sites = taken.iter().rev().map(|at| self.out_site[*at]).collect();
                found.paths.push(CallChain { nodes, sites });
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
        // One origin more than `max_paths` is looked for: it says there are
        // more.
        'walk: while origins.len() <= max_paths && head < queue.len() {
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
                    if origins.len() > max_paths {
                        break 'walk;
                    }
                }
            }
        }
        if origins.len() > max_paths {
            found.more = true;
            origins.truncate(max_paths);
        }
        // From each origin down to the target over the nearest callee.
        'origins: for origin in origins {
            let (mut nodes, mut sites) = (vec![origin], Vec::new());
            let mut node = origin;
            while node != target {
                let level = distance[node as usize];
                let mut next = None;
                for at in self.calls(node) {
                    if found.visited >= budget {
                        found.cut = true;
                        break 'origins;
                    }
                    found.visited += 1;
                    if distance[self.out_node[at] as usize] == level - 1 {
                        next = Some(at);
                        break;
                    }
                }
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
        }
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
/// a request that cannot be read is a 400 `invalid_args`. While the graph of
/// the image is built, one step at a time, the answer is that it is being
/// built (`stopped: "index_building"`): the request is asked again.
pub(super) async fn image_call_path(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let request = Request::read(&query)?;
    let stored = lookup_image(&state, &image_id)?;
    let index = match stored.call_index_step() {
        Step::Ready(index) => index,
        Step::Building(progress) => {
            for address in std::iter::once(request.to).chain(request.from) {
                if section_of(&progress.code, address).is_none() {
                    return Err(function_not_found(address));
                }
            }
            return Ok(Json(building(&request, &progress)));
        }
    };
    let target = index
        .locate(request.to)
        .ok_or_else(|| function_not_found(request.to))?;
    // The function `from` names, if it names one.
    let source = match request.from {
        Some(address) => Some(
            index
                .locate(address)
                .ok_or_else(|| function_not_found(address))?,
        ),
        None => None,
    };
    let found = if request.reverse {
        index.search(Ask::Reaching { target }, request.max_paths, EDGE_BUDGET)
    } else if let Some(source) = source {
        index.search(
            Ask::From {
                sources: &[source],
                target,
            },
            request.max_paths,
            EDGE_BUDGET,
        )
    } else {
        index.entry_paths(target, request.max_paths, EDGE_BUDGET)
    };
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

impl CallIndex {
    /// The shortest paths from the entry points of the image to `target`:
    /// from the entry point, `main` and the constructors; and only where
    /// those reach nothing, from the dynamic exports. The target itself is
    /// a source only when it is the entry point of the image: any other
    /// entry point has no path of no calls.
    fn entry_paths(&self, target: u32, max_paths: usize, budget: u64) -> Found {
        let nodes = || 0..self.nodes.len() as u32;
        let first: Vec<u32> = nodes()
            .filter(|node| self.flags[*node as usize] & STARTS != 0)
            .filter(|node| *node != target || self.flags[*node as usize] & ENTRY != 0)
            .collect();
        let found = self.search(Ask::From { sources: &first, target }, max_paths, budget);
        if !found.paths.is_empty() || found.cut {
            return found;
        }
        let then: Vec<u32> = nodes()
            .filter(|node| self.flags[*node as usize] & (STARTS | EXPORT) == EXPORT)
            .filter(|node| *node != target)
            .collect();
        let rest = budget.saturating_sub(found.visited);
        let mut second = self.search(Ask::From { sources: &then, target }, max_paths, rest);
        second.visited += found.visited;
        second
    }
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

/// What kind of path starts in a function with these `flags`: how the page
/// says where it comes from.
fn origin_of(flags: u8, named: bool) -> &'static str {
    if named {
        "from"
    } else if flags & ENTRY != 0 {
        "entry"
    } else if flags & MAIN != 0 {
        "main"
    } else if flags & INIT != 0 {
        "init"
    } else if flags & EXPORT != 0 {
        "export"
    } else {
        "root"
    }
}

/// The answer to a request while the graph of the image is not complete.
fn building(request: &Request, progress: &Progress) -> serde_json::Value {
    let hex = |address: u64| format!("{address:#x}");
    let from = match (request.reverse, request.from) {
        (true, _) => serde_json::Value::Null,
        (false, Some(address)) => json!(hex(address)),
        (false, None) => json!("entry"),
    };
    json!({
        "from": from,
        "to": hex(request.to),
        "reverse": request.reverse,
        "found": false,
        "paths": [],
        "more": false,
        "target_is": null,
        "complete": false,
        "stopped": "index_building",
        "edges_visited": 0,
        "index": {
            "functions": 0,
            "edges": progress.edges,
            "decoded": progress.decoded,
            "complete": false,
            "done": progress.done,
            "total": progress.total,
            "stage": progress.stage,
        },
        "indirect_calls": "not_followed",
    })
}

/// The name of the import that the stub or PLT entry at `address` is, if it
/// is one: `puts@plt` for an ELF, the import's own name for a Mach-O.
fn stub_name(image: &ServedImage, address: u64) -> Option<String> {
    match image {
        ServedImage::MachO(image) => image
            .dyld()
            .stubs
            .iter()
            .find(|stub| stub.stub_address == address)
            .and_then(|stub| stub.name.clone())
            .filter(|name| !name.is_empty()),
        ServedImage::Elf(image) => image
            .target_names()
            .name_at(address)
            .map(|name| format!("{name}@plt")),
    }
}

/// The most steps of a path sent: this many at each end.
const PATH_STEPS_EACH_END: usize = 100;

/// The steps of a path of `count` that are sent: the first and the last
/// [`PATH_STEPS_EACH_END`], and how many lie between (and are left out).
fn kept_steps(count: usize) -> (impl Fn(&usize) -> bool, usize) {
    let elided = count.saturating_sub(2 * PATH_STEPS_EACH_END);
    (
        move |at: &usize| *at < PATH_STEPS_EACH_END || *at >= count - PATH_STEPS_EACH_END.min(count),
        elided,
    )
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
    // A function with no symbol may be a stub: named by its import.
    let name_of = |address: u64| -> Option<String> {
        labels
            .at(address)
            .next()
            .map(str::to_string)
            .or_else(|| stub_name(&stored.image, address))
    };
    let paths: Vec<serde_json::Value> = found
        .paths
        .iter()
        .map(|path| {
            let (kept, elided) = kept_steps(path.nodes.len());
            let steps: Vec<serde_json::Value> = path
                .nodes
                .iter()
                .enumerate()
                .filter(|(at, _)| kept(at))
                .map(|(at, node)| {
                    let address = index.nodes[*node as usize];
                    json!({
                        "address": hex(address),
                        "name": name_of(address),
                        "site": path.sites.get(at).map(|site| hex(*site)),
                    })
                })
                .collect();
            let flags = index.flags[path.nodes[0] as usize];
            let origin = origin_of(flags, resolved.source.is_some());
            json!({
                "length": path.sites.len(),
                "origin": origin,
                "steps": steps,
                "elided": elided,
            })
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
    let flags = index.flags[resolved.target as usize];
    let target_is = if flags & STARTS != 0 {
        Some("entry")
    } else if flags & EXPORT != 0 {
        Some("export")
    } else {
        None
    };
    json!({
        "from": from,
        "to": hex(index.nodes[resolved.target as usize]),
        "reverse": resolved.reverse,
        "found": !paths.is_empty(),
        "paths": paths,
        "more": found.more,
        "target_is": target_is,
        "complete": stopped.is_none(),
        "stopped": stopped,
        "edges_visited": found.visited,
        "index": {
            "functions": index.nodes.len(),
            "edges": index.out_node.len(),
            "decoded": index.decoded,
            "complete": index.complete,
            "done": index.done,
            "total": index.total,
            "stage": "done",
            "unwind": index.unwind.name(),
        },
        "indirect_calls": "not_followed",
    })
}

impl StoredImageHandle {
    /// The call graph of the image, or how far it is: this request decodes
    /// one more step of the code (at most [`STEP_INSTRUCTIONS`]
    /// instructions or [`STEP_MILLIS`] milliseconds); the request after the
    /// last step resolves the functions and the one after that links the
    /// edges. The graph is kept for as long as the image is stored.
    fn call_index_step(&self) -> Step<'_> {
        let state = &*self.call_index;
        if let Some(index) = state.done.get() {
            return Step::Ready(index);
        }
        let mut stage = state.stage.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(index) = state.done.get() {
            return Step::Ready(index);
        }
        let at = stage.take().unwrap_or_else(|| {
            Stage::Decoding(IndexBuilder::new(&self.image, MAX_INDEX_INSTRUCTIONS))
        });
        match at {
            Stage::Decoding(mut builder) if !builder.decoded_all => {
                let deadline = Instant::now() + Duration::from_millis(STEP_MILLIS);
                builder.advance(&self.image, STEP_INSTRUCTIONS, Some(deadline));
                let progress = builder.progress();
                *stage = Some(Stage::Decoding(builder));
                Step::Building(progress)
            }
            // The decoding is over: the functions are the next request's.
            Stage::Decoding(builder) => {
                let progress = Progress {
                    stage: "resolve",
                    ..builder.progress()
                };
                let (index, edges) = builder.resolve(&self.image);
                *stage = Some(Stage::Linking(index, edges));
                Step::Building(progress)
            }
            // And the links the one after.
            Stage::Linking(mut index, edges) => {
                index.link(edges);
                Step::Ready(state.done.get_or_init(|| index))
            }
        }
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
        let index = CallIndex::build(&image, MAX_INDEX_INSTRUCTIONS);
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
        let index = CallIndex::build(&image, 20);
        assert!(!index.complete);
        assert_eq!(index.decoded, 20);
        // The call at 0x100000488 is the 11th instruction: kept; those of
        // _main come after the 20th and are not.
        assert_eq!(index.edges(), 1);
    }

    /// A graph built in steps of `step` instructions.
    fn stepped(image: &ServedImage, step: u64) -> (CallIndex, u64) {
        let mut builder = IndexBuilder::new(image, MAX_INDEX_INSTRUCTIONS);
        let mut steps = 1;
        while !builder.advance(image, step, None) {
            steps += 1;
            assert!(builder.progress().done <= builder.progress().total);
        }
        (builder.finish(image), steps)
    }

    #[test]
    fn a_graph_built_in_steps_is_the_graph_built_at_once() {
        for name in ["arm64-symbolized", "elf-x86_64-sample", "elf-plt-x86_64"] {
            let image = fixture(name);
            let whole = CallIndex::build(&image, MAX_INDEX_INSTRUCTIONS);
            for step in [1, 3, 7, 4096] {
                let (parts, steps) = stepped(&image, step);
                assert_eq!(parts.nodes, whole.nodes, "{name} by {step}");
                assert_eq!(parts.flags, whole.flags, "{name} by {step}");
                assert_eq!(parts.out_node, whole.out_node, "{name} by {step}");
                assert_eq!(parts.out_site, whole.out_site, "{name} by {step}");
                assert_eq!(parts.in_node, whole.in_node, "{name} by {step}");
                assert_eq!((parts.decoded, parts.complete), (whole.decoded, true));
                assert_eq!((parts.done, parts.total), (whole.total, whole.total));
                assert_eq!(steps, whole.decoded.div_ceil(step).max(1), "{name} by {step}");
            }
        }
    }

    #[test]
    fn a_graph_over_the_call_cap_stops_there_and_says_so() {
        let image = fixture("arm64-symbolized");
        let mut builder = IndexBuilder::new(&image, MAX_INDEX_INSTRUCTIONS);
        builder.max_calls = 2;
        assert!(builder.advance(&image, u64::MAX, None));
        let index = builder.finish(&image);
        assert!(!index.complete);
        assert!(index.done < index.total);
        // The cap is checked at each chunk of instructions.
        assert!(index.edges() >= 2);
    }

    #[test]
    fn a_step_stops_at_its_deadline() {
        let image = fixture("arm64-symbolized");
        let mut builder = IndexBuilder::new(&image, MAX_INDEX_INSTRUCTIONS);
        assert!(!builder.advance(&image, u64::MAX, Some(Instant::now())));
        assert_eq!(builder.progress().decoded, 0);
        assert!(builder.advance(&image, u64::MAX, None));
    }

    #[test]
    fn the_entry_main_and_constructors_come_before_the_dynamic_exports() {
        let image = fixture("elf-x86_64-dynamic");
        let index = CallIndex::build(&image, MAX_INDEX_INSTRUCTIONS);
        let flags = |address: u64| index.flags[index.locate(address).expect("function") as usize];
        // `_start` is the entry; `main` is MAIN and not an export, as it is
        // in `.symtab` only.
        assert_eq!(flags(0x1080), ENTRY);
        assert_eq!(flags(0x118a), MAIN);
        assert_eq!(flags(0x1169), 0);
        let shared = CallIndex::build(&fixture("elf-x86_64-shared"), MAX_INDEX_INSTRUCTIONS);
        let flags = |address: u64| shared.flags[shared.locate(address).expect("function") as usize];
        assert_eq!(flags(0x1159), EXPORT);
        assert_eq!(flags(0x117a), MAIN | EXPORT);
    }

    #[test]
    fn the_unwind_table_gives_the_functions_of_a_stripped_image_their_starts() {
        // No symbols: `main` at 0x118a is called by nothing, so only the
        // `.eh_frame` FDE says it starts there. Without it the calls of
        // `main` belong to the function below it, 0x1169.
        let image = fixture("elf-x86_64-dynamic-stripped");
        let index = CallIndex::build(&image, MAX_INDEX_INSTRUCTIONS);
        assert!(index.nodes.contains(&0x118a), "{:x?}", index.nodes);
        assert!(index.nodes.contains(&0x1169));
        // main -> the function at 0x1169.
        let main = index.nodes.binary_search(&0x118a).expect("main") as u32;
        let helper = index.nodes.binary_search(&0x1169).expect("helper") as u32;
        assert!(
            index.calls(main).any(|at| index.out_node[at] == helper),
            "main calls the function at 0x1169"
        );
    }

    /// The fixture with the file's `.init_array` zeroed, as `lld` leaves it:
    /// the constructor is in the `R_X86_64_RELATIVE` addend only.
    fn relocated_constructors() -> ServedImage {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .join("fixtures/bin/elf-x86_64-dynamic-stripped");
        let mut bytes = std::fs::read(path).expect("fixture");
        // `.init_array` is at file offset 0x2d90 and holds 0x1160.
        assert_eq!(&bytes[0x2d90..0x2d94], &[0x60, 0x11, 0, 0]);
        bytes[0x2d90..0x2d98].fill(0);
        ServedImage::from_bytes("zeroed".into(), bytes).expect("load")
    }

    #[test]
    fn a_constructor_that_is_only_in_a_relative_relocation_is_found() {
        let index = CallIndex::build(&relocated_constructors(), MAX_INDEX_INSTRUCTIONS);
        let init = |address: u64| {
            index
                .nodes
                .binary_search(&address)
                .ok()
                .is_some_and(|node| index.flags[node] & INIT != 0)
        };
        assert!(init(0x1160), "{:x?}", index.nodes);
        // `.fini_array` (0x3d98) is not a constructor table.
        assert!(!init(0x1120));
    }

    const BASE: u64 = 0x40_0000;
    const TEXT: usize = 0x100;
    const FRAME: usize = 0x200;

    /// A static x86_64 ELF with no symbols whose `.eh_frame` is one CIE of
    /// `cie` bytes (its augmentation string never ends) followed by 16-byte
    /// FDEs up to `total` bytes. The code: a function at the entry that
    /// calls a second one.
    fn crafted_unwind_image(cie: usize, total: usize) -> ServedImage {
        let mut frame = vec![0u8; total];
        frame[0..4].copy_from_slice(&((cie - 4) as u32).to_le_bytes());
        frame[8] = 1;
        frame[9] = b'z';
        frame[10..cie].fill(b'A');
        let mut at = cie;
        while at + 16 <= total {
            frame[at..at + 4].copy_from_slice(&12u32.to_le_bytes());
            frame[at + 4..at + 8].copy_from_slice(&((at + 4) as u32).to_le_bytes());
            let field = BASE as i64 + FRAME as i64 + at as i64 + 8;
            let begin = (BASE as i64 + TEXT as i64 - field) as i32;
            frame[at + 8..at + 12].copy_from_slice(&begin.to_le_bytes());
            frame[at + 12..at + 16].copy_from_slice(&0x10u32.to_le_bytes());
            at += 16;
        }
        image_with_frame(frame)
    }

    /// The same static ELF with `frame` as its `.eh_frame`.
    fn image_with_frame(frame: Vec<u8>) -> ServedImage {
        let total = frame.len();
        let names = b"\0.text\0.eh_frame\0.shstrtab\0";
        let names_at = FRAME + total;
        let headers_at = (names_at + names.len()).next_multiple_of(8);
        let mut file = vec![0u8; headers_at + 4 * 64];
        file[TEXT..TEXT + 11].copy_from_slice(&[0xe8, 5, 0, 0, 0, 0xc3, 0x90, 0x90, 0x90, 0x90, 0xc3]);
        file[FRAME..FRAME + total].copy_from_slice(&frame);
        file[names_at..names_at + names.len()].copy_from_slice(names);
        file[0..16].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let mut put = |at: usize, bytes: &[u8]| file[at..at + bytes.len()].copy_from_slice(bytes);
        put(16, &2u16.to_le_bytes());
        put(18, &62u16.to_le_bytes());
        put(20, &1u32.to_le_bytes());
        put(24, &(BASE + TEXT as u64).to_le_bytes());
        put(32, &64u64.to_le_bytes());
        put(40, &(headers_at as u64).to_le_bytes());
        put(52, &64u16.to_le_bytes());
        put(54, &56u16.to_le_bytes());
        put(56, &1u16.to_le_bytes());
        put(58, &64u16.to_le_bytes());
        put(60, &4u16.to_le_bytes());
        put(62, &3u16.to_le_bytes());
        let end = (names_at + names.len()) as u64;
        // The one PT_LOAD: the whole file, readable and executable.
        put(64, &1u32.to_le_bytes());
        put(68, &5u32.to_le_bytes());
        put(80, &BASE.to_le_bytes());
        put(88, &BASE.to_le_bytes());
        put(96, &end.to_le_bytes());
        put(104, &end.to_le_bytes());
        put(112, &0x1000u64.to_le_bytes());
        let mut section = |number: usize, name: u32, kind: u32, flags: u64, offset: usize, size: usize| {
            let at = headers_at + number * 64;
            put(at, &name.to_le_bytes());
            put(at + 4, &kind.to_le_bytes());
            put(at + 8, &flags.to_le_bytes());
            let address = if flags & 2 != 0 { BASE + offset as u64 } else { 0 };
            put(at + 16, &address.to_le_bytes());
            put(at + 24, &(offset as u64).to_le_bytes());
            put(at + 32, &(size as u64).to_le_bytes());
            put(at + 48, &1u64.to_le_bytes());
        };
        section(1, 1, 1, 6, TEXT, 0x10);
        section(2, 7, 1, 2, FRAME, total);
        section(3, 17, 3, 0, names_at, names.len());
        ServedImage::from_bytes("crafted".into(), file).expect("load crafted image")
    }

    #[test]
    fn a_crafted_unwind_table_does_not_stall_the_resolve_step() {
        // One 512 KB CIE whose augmentation never ends, then 16-byte FDEs:
        // the parser reads the CIE again for every FDE.
        let image = crafted_unwind_image(512 * 1024, 1 << 20);
        let mut builder = IndexBuilder::new(&image, MAX_INDEX_INSTRUCTIONS);
        while !builder.advance(&image, STEP_INSTRUCTIONS, None) {}
        let started = std::time::Instant::now();
        let index = builder.finish(&image);
        let took = started.elapsed();
        assert!(
            took < std::time::Duration::from_millis(300),
            "the resolve step took {took:?}"
        );
        // The paths are still answered, from the entry and the call.
        assert!(index.nodes.contains(&0x40_0100), "{:x?}", index.nodes);
        assert!(index.nodes.contains(&0x40_010a), "{:x?}", index.nodes);
        assert_eq!(index.edges(), 1);
        assert_eq!(index.unwind, Unwind::Skipped);
    }

    #[test]
    fn a_real_unwind_table_is_read_and_a_cut_one_says_so() {
        let image = fixture("elf-x86_64-dynamic-stripped");
        let index = CallIndex::build(&image, MAX_INDEX_INSTRUCTIONS);
        assert_eq!(index.unwind, Unwind::Read);
        assert_eq!(index.unwind.name(), "read");
        // Short CIEs and a few FDEs are read whole.
        let mut frame = real_cie();
        for number in 0..8 {
            frame.extend_from_slice(&small_fde(24 + 16 * number, 0));
        }
        let image = image_with_frame(frame);
        let index = CallIndex::build(&image, MAX_INDEX_INSTRUCTIONS);
        assert_eq!(index.unwind, Unwind::Read);
        assert!(index.nodes.contains(&0x40_0100));
    }

    /// A real 24-byte CIE: `zR`, code alignment 1, data alignment -8,
    /// return register 16, `R` = `pcrel | sdata4`.
    fn real_cie() -> Vec<u8> {
        let mut cie = vec![0u8; 24];
        cie[0..4].copy_from_slice(&20u32.to_le_bytes());
        cie[8] = 1;
        cie[9..12].copy_from_slice(b"zR\0");
        cie[12] = 1;
        cie[13] = 0x78;
        cie[14] = 16;
        cie[15] = 1;
        cie[16] = 0x1b;
        cie
    }

    /// A 16-byte FDE at `at` for the CIE at `cie`, of the function at TEXT.
    fn small_fde(at: usize, cie: usize) -> [u8; 16] {
        let mut fde = [0u8; 16];
        fde[0..4].copy_from_slice(&12u32.to_le_bytes());
        fde[4..8].copy_from_slice(&((at + 4 - cie) as u32).to_le_bytes());
        let field = BASE as i64 + FRAME as i64 + at as i64 + 8;
        let begin = (BASE as i64 + TEXT as i64 - field) as i32;
        fde[8..12].copy_from_slice(&begin.to_le_bytes());
        fde[12..16].copy_from_slice(&0x10u32.to_le_bytes());
        fde
    }

    #[test]
    fn a_fake_cie_inside_an_fde_is_not_read_for_the_fdes_that_point_at_it() {
        // A real CIE, one 512 KB FDE whose body holds a fake CIE (id 0, `z`
        // and an augmentation that never ends), then 16-byte FDEs that
        // point into the fake one: a walk of the record headers never sees
        // the fake CIE, so the parser must not be asked to read it for each.
        let total = 1usize << 20;
        let big = 512 * 1024;
        let fake = 24 + 64;
        let mut frame = vec![0u8; total];
        frame[..24].copy_from_slice(&real_cie());
        frame[24..28].copy_from_slice(&((big - 4) as u32).to_le_bytes());
        frame[28..32].copy_from_slice(&28u32.to_le_bytes());
        frame[fake..fake + 4].copy_from_slice(&((24 + big - fake - 4) as u32).to_le_bytes());
        frame[fake + 8] = 1;
        frame[fake + 9] = b'z';
        frame[fake + 10..24 + big].fill(b'A');
        let mut at = 24 + big;
        while at + 16 <= total {
            frame[at..at + 16].copy_from_slice(&small_fde(at, fake));
            at += 16;
        }
        let image = image_with_frame(frame);
        let mut builder = IndexBuilder::new(&image, MAX_INDEX_INSTRUCTIONS);
        while !builder.advance(&image, STEP_INSTRUCTIONS, None) {}
        let started = std::time::Instant::now();
        let index = builder.finish(&image);
        let took = started.elapsed();
        assert!(
            took < std::time::Duration::from_millis(300),
            "the resolve step took {took:?}"
        );
        // The FDEs of a CIE that is no record of the table are skipped.
        assert_eq!(index.unwind, Unwind::Skipped);
        assert_eq!(index.edges(), 1);
    }

    #[test]
    fn more_fdes_than_the_cap_with_a_long_cie_give_no_starts() {
        // A 1020-byte CIE whose augmentation never ends and 2^21 + 1 FDEs:
        // the cut at the FDE cap used to come before any other check.
        let image = crafted_unwind_image(1020, 1020 + 16 * ((1 << 21) + 1));
        let started = std::time::Instant::now();
        let (starts, unwind) = unwind_starts(&image);
        let took = started.elapsed();
        assert_eq!(unwind, Unwind::Partial);
        assert_eq!(starts.len(), 0, "the CIE has no readable encoding");
        assert!(took < std::time::Duration::from_secs(2), "took {took:?}");
    }

    #[test]
    fn the_fde_cap_cuts_a_table_of_real_fdes_and_says_so() {
        let total = 24 + 16 * ((1 << 21) + 5);
        let mut frame = vec![0u8; total];
        frame[..24].copy_from_slice(&real_cie());
        let mut at = 24;
        while at + 16 <= total {
            frame[at..at + 16].copy_from_slice(&small_fde(at, 0));
            at += 16;
        }
        let image = image_with_frame(frame);
        let (starts, unwind) = unwind_starts(&image);
        assert_eq!(unwind, Unwind::Partial);
        assert_eq!(starts.len(), 1 << 21);
        assert!(starts.iter().all(|start| *start == BASE + TEXT as u64));
    }

    /// The FDE starts of the image as `damsel_elf::parse_eh_frame` gives
    /// them, for the whole of its `.eh_frame`.
    fn parser_starts(image: &ServedImage) -> Option<Vec<u64>> {
        let ServedImage::Elf(elf) = image else {
            return None;
        };
        let section = elf
            .sections
            .iter()
            .find(|section| section.allocated && section.name == ".eh_frame")?;
        let data = image.bytes_at(section.address, usize::try_from(section.size).ok()?);
        Some(
            damsel_elf::parse_eh_frame(data, section.address)
                .into_iter()
                .map(|fde| fde.start)
                .collect(),
        )
    }

    fn assert_same_starts_as_the_parser(image: &ServedImage, name: &str) -> usize {
        let Some(expected) = parser_starts(image) else {
            return 0;
        };
        let (starts, unwind) = unwind_starts(image);
        assert_eq!(starts, expected, "{name}");
        assert_eq!(unwind, Unwind::Read, "{name}");
        starts.len()
    }

    #[test]
    fn the_fde_starts_are_those_of_the_parser_on_the_fixtures() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .join("fixtures/bin");
        let mut with_starts = 0;
        for entry in std::fs::read_dir(dir).expect("fixtures").flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(bytes) = std::fs::read(entry.path()) else {
                continue;
            };
            if let Ok(image) = ServedImage::from_bytes(name.clone(), bytes) {
                with_starts += assert_same_starts_as_the_parser(&image, &name);
            }
        }
        assert!(with_starts > 0, "no fixture has an unwind table");
    }

    #[test]
    fn the_fde_starts_are_those_of_the_parser_on_real_binaries() {
        let mut candidates = vec![std::path::PathBuf::from("/bin/bash")];
        if let Ok(exe) = std::env::current_exe() {
            candidates.push(exe);
        }
        let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(
            || {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .parent()
                    .expect("workspace root")
                    .join("target")
            },
            std::path::PathBuf::from,
        );
        candidates.push(target.join("release/damsel-cli"));
        let mut checked = 0;
        for path in candidates {
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let name = path.display().to_string();
            if let Ok(image) = ServedImage::from_bytes(name.clone(), bytes) {
                assert_same_starts_as_the_parser(&image, &name);
                checked += 1;
            }
        }
        assert!(checked > 0, "no binary to compare");
    }

    #[test]
    fn the_cie_encoding_is_read_within_bounds() {
        // zR, code 1, data -8, return register 16, 1 byte of data, R.
        let body = |aug: &[u8], rest: &[u8]| {
            let mut bytes = vec![1u8];
            bytes.extend_from_slice(aug);
            bytes.push(0);
            bytes.extend_from_slice(rest);
            bytes
        };
        assert_eq!(cie_encoding(&body(b"zR", &[1, 0x78, 16, 1, 0x1b])), Some(0x1b));
        assert_eq!(cie_encoding(&body(b"zR", &[1, 0x78, 16, 1, 0x03])), Some(0x03));
        assert_eq!(cie_encoding(&body(b"zPLR", &[1, 0x78, 16, 7, 0x03, 0, 0, 0, 0, 0x1b, 0x1b])), Some(0x1b));
        assert_eq!(cie_encoding(&body(b"z", &[1, 0x78, 16, 0])), Some(0));
        assert_eq!(cie_encoding(&body(b"", &[1, 0x78, 16])), Some(UNWIND_DEFAULT_ENCODING));
        // An unknown letter, an augmentation that does not end within 64
        // bytes, and a LEB128 that does not end within 10 are no encoding.
        assert_eq!(cie_encoding(&body(b"zX", &[1, 0x78, 16, 1, 0x1b])), None);
        assert_eq!(cie_encoding(&[1, b'z', b'A', b'A', b'A']), None);
        let mut long = vec![1u8, b'z'];
        long.extend(std::iter::repeat_n(b'A', UNWIND_MAX_AUGMENTATION + 8));
        long.push(0);
        assert_eq!(cie_encoding(&long), None);
        let mut leb = body(b"zR", &[]);
        leb.extend(std::iter::repeat_n(0x80u8, 600));
        assert_eq!(cie_encoding(&leb), None);
    }

    #[test]
    fn the_unwind_walk_stops_at_the_end_marker_and_at_a_record_that_runs_out() {
        let mut frame = real_cie();
        assert_eq!(read_unwind(&frame, 0x1000), (Vec::new(), Unwind::Read));
        // An extended length ends the walk, as it does the parser's.
        let mut long = vec![0u8; 24];
        long[0..4].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
        long[4..12].copy_from_slice(&((1u64 << 40) + 8).to_le_bytes());
        assert_eq!(read_unwind(&long, 0), (Vec::new(), Unwind::Read));
        // An FDE whose CIE pointer names no CIE (here, itself) is skipped.
        frame.extend_from_slice(&small_fde(24, 24));
        assert_eq!(read_unwind(&frame, BASE + FRAME as u64), (Vec::new(), Unwind::Skipped));
        // The same FDE of the CIE gives its start.
        frame.truncate(24);
        frame.extend_from_slice(&small_fde(24, 0));
        assert_eq!(
            read_unwind(&frame, BASE + FRAME as u64),
            (vec![BASE + TEXT as u64], Unwind::Read)
        );
    }

    #[test]
    fn a_build_in_progress_says_which_stage_each_answer_is_in() {
        let image = fixture("elf-x86_64-dynamic-stripped");
        let handle = StoredImageHandle {
            image: std::sync::Arc::new(image),
            labels: std::sync::Arc::new(std::sync::OnceLock::new()),
            exports: std::sync::Arc::new(std::sync::OnceLock::new()),
            call_index: std::sync::Arc::new(CallState::default()),
            sections: std::sync::Arc::new(std::sync::OnceLock::new()),
            overview: std::sync::Arc::new(std::sync::OnceLock::new()),
            origin: None,
        };
        let request = Request {
            from: None,
            to: 0x118a,
            max_paths: 3,
            reverse: false,
        };
        let mut stages = Vec::new();
        for _ in 0..100 {
            match handle.call_index_step() {
                Step::Building(progress) => {
                    let said = building(&request, &progress);
                    stages.push(said["index"]["stage"].as_str().map(str::to_string));
                }
                Step::Ready(_) => break,
            }
        }
        let stages: Vec<_> = stages.into_iter().map(|stage| stage.unwrap_or_default()).collect();
        assert_eq!(stages.first().map(String::as_str), Some("decode"), "{stages:?}");
        assert_eq!(stages.last().map(String::as_str), Some("resolve"), "{stages:?}");
        let rank = |stage: &String| ["decode", "resolve", "link"].iter().position(|s| s == stage);
        assert!(stages.iter().all(|stage| rank(stage).is_some()), "{stages:?}");
        assert!(stages.windows(2).all(|pair| rank(&pair[0]) <= rank(&pair[1])), "{stages:?}");
    }

    #[test]
    fn a_long_path_sends_its_two_ends_and_the_count_between() {
        let (kept, elided) = kept_steps(200_000);
        let sent: Vec<usize> = (0..200_000).filter(|at| kept(at)).collect();
        assert_eq!(elided, 199_800);
        assert_eq!(sent.len(), 200);
        assert_eq!((sent[0], sent[99], sent[100], sent[199]), (0, 99, 199_900, 199_999));
        for count in [0, 1, 5, 200] {
            let (kept, elided) = kept_steps(count);
            assert_eq!((0..count).filter(|at| kept(at)).count(), count);
            assert_eq!(elided, 0);
        }
        let (kept, elided) = kept_steps(201);
        assert_eq!((0..201).filter(|at| kept(at)).count(), 200);
        assert_eq!(elided, 1);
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
