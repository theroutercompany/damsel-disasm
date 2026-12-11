//! The dyld info ranges and the bind opcode streams they name.
//!
//! The ranges come from the file, so each is checked against it when its
//! stream is read; a stream that fails is skipped and named in a load
//! diagnostic, and the other tables still load. The bind streams are read here, with every length,
//! index and sum checked, because the parsing dependency's interpreter
//! indexes its library and segment tables with values from the stream and
//! pushes one import per described bind without a limit.

use crate::dyld::{FLAT_LOOKUP_DYLIB, MAIN_EXECUTABLE_DYLIB, SELF_DYLIB, WEAK_LOOKUP_DYLIB};
use crate::errors::{MachoError, Result};
use damsel_core::{LoadDiagnostic, LoadTable};
use goblin::mach::load_command::{CommandVariant, DyldInfoCommand, LoadCommand};

const BIND_OPCODE_MASK: u8 = 0xf0;
const BIND_IMMEDIATE_MASK: u8 = 0x0f;
const BIND_OPCODE_DONE: u8 = 0x00;
const BIND_OPCODE_SET_DYLIB_ORDINAL_IMM: u8 = 0x10;
const BIND_OPCODE_SET_DYLIB_ORDINAL_ULEB: u8 = 0x20;
const BIND_OPCODE_SET_DYLIB_SPECIAL_IMM: u8 = 0x30;
const BIND_OPCODE_SET_SYMBOL_TRAILING_FLAGS_IMM: u8 = 0x40;
const BIND_OPCODE_SET_ADDEND_SLEB: u8 = 0x60;
const BIND_OPCODE_SET_SEGMENT_AND_OFFSET_ULEB: u8 = 0x70;
const BIND_OPCODE_ADD_ADDR_ULEB: u8 = 0x80;
const BIND_OPCODE_DO_BIND: u8 = 0x90;
const BIND_OPCODE_DO_BIND_ADD_ADDR_ULEB: u8 = 0xa0;
const BIND_OPCODE_DO_BIND_ADD_ADDR_IMM_SCALED: u8 = 0xb0;
const BIND_OPCODE_DO_BIND_ULEB_TIMES_SKIPPING_ULEB: u8 = 0xc0;
const BIND_OPCODE_THREADED: u8 = 0xd0;
const BIND_SUBOPCODE_THREADED_SET_BIND_ORDINAL_TABLE_SIZE_ULEB: u8 = 0x00;
const BIND_SYMBOL_FLAGS_WEAK_IMPORT: u8 = 0x1;

/// The absolute ceiling on the binds read from one file.
///
/// The limit for a file is `min(MAX_BINDS, slice_len / pointer_size)`, see
/// [`bind_limit`]. A bind fills one pointer-sized slot of initialised
/// data, so a file cannot hold more binds than it has pointer-sized
/// slots, and a repeat opcode that describes more is malformed. This
/// keeps the cost of a load growing with the size of the file, and a 50 KB
/// file to about 6,000 binds. The ceiling covers the largest files.
///
/// Residual: at the ceiling (a file of 8 MiB or more) a load can cost
/// about 0.5 KiB per bind, roughly 500 MiB, because the loader's import
/// type owns its strings. Lowering that needs a change to the import
/// type.
pub(crate) const MAX_BINDS: usize = 1 << 20;

/// The most binds read from the streams of a file of `slice_len` bytes.
fn bind_limit(slice_len: usize, pointer_size: u64) -> usize {
    MAX_BINDS.min(slice_len / (pointer_size as usize).max(1))
}

/// The floor of the budget for symbol and library names, counted once per
/// bind, in the binds of one file; see [`name_limit`]. Each import owns a
/// copy of its names, so a short stream that binds many slots of a very
/// long name would otherwise cost the count times the name length.
pub(crate) const MAX_NAME_BYTES: usize = 32 << 20;

/// The most bytes of names, counted once per bind, for a file of
/// `slice_len` bytes: `max(MAX_NAME_BYTES, 4 * slice_len)`. A fixed budget
/// would refuse a large real file (300,000 binds of 100-byte names are
/// over 32 MiB), so above the floor the budget follows the size of the
/// file, as the bind limit does.
pub(crate) fn name_limit(slice_len: usize) -> usize {
    MAX_NAME_BYTES.max(slice_len.saturating_mul(4))
}

/// One bind of the bind or lazy bind stream.
#[derive(Debug)]
pub(crate) struct BindRecord<'a> {
    pub name: &'a str,
    pub dylib: &'a str,
    pub is_lazy: bool,
    /// File offset and address of the slot. A threaded bind has no slot of
    /// its own, so both are `None`.
    pub offset: Option<u64>,
    pub address: Option<u64>,
    pub addend: i64,
    pub is_weak: bool,
    /// Offset in the stream of the `BIND_OPCODE_DONE` that ended the
    /// previous sequence; what a stub helper's lazy bind offset names.
    pub start_of_sequence_offset: u64,
}

fn dyld_info(commands: &[LoadCommand]) -> impl Iterator<Item = &DyldInfoCommand> {
    commands
        .iter()
        .filter_map(|command| match &command.command {
            CommandVariant::DyldInfo(info) | CommandVariant::DyldInfoOnly(info) => Some(info),
            _ => None,
        })
}

pub(crate) fn malformed(stream: &str, what: &str) -> MachoError {
    MachoError::MalformedDyldPayload(format!("{stream} stream: {what}"))
}

/// A cursor over one stream. Every read stays inside the stream.
pub(crate) struct Cursor<'a> {
    pub(crate) stream: &'a [u8],
    pub(crate) position: usize,
    pub(crate) name: &'static str,
}

impl<'a> Cursor<'a> {
    pub(crate) fn byte(&mut self) -> Result<u8> {
        let byte = *self
            .stream
            .get(self.position)
            .ok_or_else(|| malformed(self.name, "an operand runs past the end of the stream"))?;
        self.position += 1;
        Ok(byte)
    }

    pub(crate) fn uleb(&mut self) -> Result<u64> {
        let mut value = 0u64;
        let mut shift = 0u32;
        loop {
            let byte = self.byte()?;
            let bits = u64::from(byte & 0x7f);
            if shift >= 64 || (shift > 0 && bits >> (64 - shift) != 0) {
                return Err(malformed(
                    self.name,
                    "a ULEB128 operand does not fit 64 bits",
                ));
            }
            value |= bits << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
    }

    fn sleb(&mut self) -> Result<i64> {
        let mut value = 0i64;
        let mut shift = 0u32;
        loop {
            let byte = self.byte()?;
            if shift >= 64 {
                return Err(malformed(
                    self.name,
                    "an SLEB128 operand does not fit 64 bits",
                ));
            }
            value |= i64::from(byte & 0x7f) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                if shift < 64 && byte & 0x40 != 0 {
                    value |= -1i64 << shift;
                }
                return Ok(value);
            }
        }
    }

    pub(crate) fn symbol(&mut self) -> Result<&'a str> {
        let rest = &self.stream[self.position.min(self.stream.len())..];
        let length = rest
            .iter()
            .position(|byte| *byte == 0)
            .ok_or_else(|| malformed(self.name, "a symbol name is not terminated"))?;
        let name = std::str::from_utf8(&rest[..length])
            .map_err(|_| malformed(self.name, "a symbol name is not UTF-8"))?;
        self.position += length + 1;
        Ok(name)
    }
}

/// The state of one bind sequence, as the opcodes build it.
struct State<'a> {
    segment: usize,
    segment_offset: u64,
    ordinal: usize,
    /// The special ordinal (0, -1, -2, -3) set last, as its immediate.
    special: Option<u8>,
    symbol: &'a str,
    flags: u8,
    addend: i64,
}

impl State<'_> {
    fn new() -> Self {
        State {
            segment: 0,
            segment_offset: 0,
            ordinal: 0,
            special: None,
            symbol: "",
            flags: 0,
            addend: 0,
        }
    }
}

/// What `push` needs to turn a state into a record.
struct Place<'a, 'b> {
    is_lazy: bool,
    name: &'static str,
    sequence: u64,
    pointer_size: u64,
    /// The most binds for this file.
    limit: usize,
    /// Bytes of names in the records so far.
    name_bytes: usize,
    /// The most bytes of names for this file.
    name_limit: usize,
    libs: &'b [&'a str],
    segments: &'b [goblin::mach::segment::Segment<'b>],
}

/// Adds the bind the state describes, within the limit and with its
/// indexes and sums checked. A threaded bind only names a symbol: the
/// chains that give it slots are not walked, so it has no slot.
fn push<'a>(
    records: &mut Vec<BindRecord<'a>>,
    state: &State<'a>,
    place: &mut Place<'a, '_>,
    threaded: bool,
) -> Result<()> {
    let name = place.name;
    if records.len() >= place.limit {
        return Err(malformed(
            name,
            &format!(
                "more than {} binds, which is more than the file has room for",
                place.limit
            ),
        ));
    }
    let dylib = match state.special {
        Some(0x0) => SELF_DYLIB,
        Some(0xf) => MAIN_EXECUTABLE_DYLIB,
        Some(0xe) => FLAT_LOOKUP_DYLIB,
        Some(0xd) => WEAK_LOOKUP_DYLIB,
        Some(_) => return Err(malformed(name, "an unknown special library ordinal")),
        None => place
            .libs
            .get(state.ordinal)
            .copied()
            .ok_or_else(|| malformed(name, "a bind names a library the file does not have"))?,
    };
    place.name_bytes = place
        .name_bytes
        .saturating_add(state.symbol.len() + dylib.len());
    if place.name_bytes > place.name_limit {
        return Err(malformed(
            name,
            &format!(
                "the binds name more than {} bytes of symbols",
                place.name_limit
            ),
        ));
    }
    let (offset, address) = if threaded {
        (None, None)
    } else {
        let segment = place
            .segments
            .get(state.segment)
            .ok_or_else(|| malformed(name, "a bind names a segment the file does not have"))?;
        // As in dyld, the slot lies inside its segment.
        if state
            .segment_offset
            .checked_add(place.pointer_size)
            .is_none_or(|end| end > segment.vmsize)
        {
            return Err(malformed(name, "a bind slot lies outside its segment"));
        }
        let sum = |base: u64| {
            base.checked_add(state.segment_offset)
                .ok_or_else(|| malformed(name, "a bind address overflows"))
        };
        (Some(sum(segment.fileoff)?), Some(sum(segment.vmaddr)?))
    };
    records.push(BindRecord {
        name: state.symbol,
        dylib,
        is_lazy: place.is_lazy,
        offset,
        address,
        addend: state.addend,
        is_weak: state.flags & BIND_SYMBOL_FLAGS_WEAK_IMPORT != 0,
        start_of_sequence_offset: place.sequence,
    });
    Ok(())
}

/// Reads the bind and the lazy bind stream of the file's dyld info
/// command, the way dyld's opcode interpreter does and the way the parsing
/// dependency does for a stream that is well formed: the same binds, in
/// the same order, with the same fields. A bind that names a library or a
/// segment the file does not have, an address sum that overflows, an operand
/// past the end of the stream, or more binds than [`bind_limit`] allows is an
/// error.
pub(crate) fn read_binds<'a>(
    bytes: &'a [u8],
    commands: &[LoadCommand],
    libs: &[&'a str],
    segments: &[goblin::mach::segment::Segment<'_>],
    pointer_size: u64,
) -> (Vec<BindRecord<'a>>, Vec<LoadDiagnostic>) {
    let mut records = Vec::new();
    let mut diagnostics = Vec::new();
    // The last command wins, as it does in the parsing dependency.
    let Some(info) = dyld_info(commands).last() else {
        return (records, diagnostics);
    };
    let mut name_bytes = 0;
    let limit = bind_limit(bytes.len(), pointer_size);
    for (is_lazy, name, offset, size) in [
        (false, "bind", info.bind_off, info.bind_size),
        (true, "lazy bind", info.lazy_bind_off, info.lazy_bind_size),
    ] {
        if size == 0 {
            continue;
        }
        let table = if is_lazy {
            LoadTable::LazyBind
        } else {
            LoadTable::Bind
        };
        let kept = records.len();
        let result = read_stream(
            bytes,
            &mut records,
            &mut name_bytes,
            (is_lazy, name, offset, size),
            limit,
            libs,
            segments,
            pointer_size,
        );
        if let Err(error) = result {
            // A stream that fails keeps none of its binds: what it gave
            // before the fault is not known to be right.
            records.truncate(kept);
            diagnostics.push(LoadDiagnostic {
                table,
                message: format!("{name} stream skipped: {error}"),
            });
        }
    }
    (records, diagnostics)
}

/// Reads one bind stream onto `records`.
#[allow(clippy::too_many_arguments)]
fn read_stream<'a>(
    bytes: &'a [u8],
    records: &mut Vec<BindRecord<'a>>,
    name_bytes_total: &mut usize,
    (is_lazy, name, offset, size): (bool, &'static str, u32, u32),
    limit: usize,
    libs: &[&'a str],
    segments: &[goblin::mach::segment::Segment<'_>],
    pointer_size: u64,
) -> Result<()> {
    {
        let name_bytes = *name_bytes_total;
        let start = offset as usize;
        let stream = bytes
            .get(start..start.saturating_add(size as usize))
            .ok_or_else(|| malformed(name, "the range is outside the file"))?;
        let mut cursor = Cursor {
            stream,
            position: 0,
            name,
        };
        let mut state = State::new();
        let mut threaded = false;
        let mut place = Place {
            is_lazy,
            name,
            sequence: 0,
            pointer_size,
            limit,
            name_bytes,
            name_limit: name_limit(bytes.len()),
            libs,
            segments,
        };
        while cursor.position < stream.len() {
            let opcode = cursor.byte()?;
            let immediate = opcode & BIND_IMMEDIATE_MASK;
            match opcode & BIND_OPCODE_MASK {
                BIND_OPCODE_DONE => {
                    state = State::new();
                    place.sequence = cursor.position as u64;
                }
                BIND_OPCODE_SET_DYLIB_ORDINAL_IMM => {
                    state.ordinal = usize::from(immediate);
                    state.special = None;
                }
                BIND_OPCODE_SET_DYLIB_ORDINAL_ULEB => {
                    // The whole value: one past the library list is an
                    // error when a bind uses it.
                    state.ordinal = usize::try_from(cursor.uleb()?).unwrap_or(usize::MAX);
                    state.special = None;
                }
                BIND_OPCODE_SET_DYLIB_SPECIAL_IMM => state.special = Some(immediate),
                BIND_OPCODE_SET_SYMBOL_TRAILING_FLAGS_IMM => {
                    state.flags = immediate;
                    state.symbol = cursor.symbol()?;
                }
                BIND_OPCODE_SET_ADDEND_SLEB => state.addend = cursor.sleb()?,
                BIND_OPCODE_SET_SEGMENT_AND_OFFSET_ULEB => {
                    state.segment = usize::from(immediate);
                    state.segment_offset = cursor.uleb()?;
                }
                BIND_OPCODE_ADD_ADDR_ULEB => {
                    state.segment_offset = state.segment_offset.wrapping_add(cursor.uleb()?);
                }
                BIND_OPCODE_DO_BIND => {
                    push(records, &state, &mut place, threaded)?;
                    state.segment_offset = state.segment_offset.wrapping_add(pointer_size);
                }
                BIND_OPCODE_DO_BIND_ADD_ADDR_ULEB => {
                    push(records, &state, &mut place, threaded)?;
                    let skip = cursor.uleb()?;
                    state.segment_offset = state
                        .segment_offset
                        .wrapping_add(skip)
                        .wrapping_add(pointer_size);
                }
                BIND_OPCODE_DO_BIND_ADD_ADDR_IMM_SCALED => {
                    push(records, &state, &mut place, threaded)?;
                    state.segment_offset = state
                        .segment_offset
                        .wrapping_add(u64::from(immediate) * pointer_size)
                        .wrapping_add(pointer_size);
                }
                BIND_OPCODE_THREADED => {
                    // Sub-opcode 0 gives the size of the ordinal table and
                    // turns threaded mode on: a bind then adds a name to
                    // the table and has no slot. The chains that the apply
                    // sub-opcode walks are not interpreted, so a threaded
                    // bind lists its symbol and its slots stay unresolved.
                    if immediate == BIND_SUBOPCODE_THREADED_SET_BIND_ORDINAL_TABLE_SIZE_ULEB {
                        let size = cursor.uleb()?;
                        if size > limit as u64 {
                            return Err(malformed(
                                name,
                                &format!(
                                    "a threaded ordinal table of {size} entries is more than the file has room for"
                                ),
                            ));
                        }
                        threaded = true;
                    }
                }
                BIND_OPCODE_DO_BIND_ULEB_TIMES_SKIPPING_ULEB => {
                    let count = cursor.uleb()?;
                    let skip = cursor.uleb()?;
                    let step = skip.wrapping_add(pointer_size);
                    // Stops at the limit and does not loop `count` times.
                    if count > limit.saturating_sub(records.len()) as u64 {
                        return Err(malformed(
                            name,
                            &format!(
                                "a repeat describes {count} binds, which is more than the file has room for"
                            ),
                        ));
                    }
                    for _ in 0..count {
                        push(records, &state, &mut place, threaded)?;
                        state.segment_offset = state.segment_offset.wrapping_add(step);
                    }
                }
                _ => {}
            }
        }
        *name_bytes_total = place.name_bytes;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_budget_follows_the_size_of_the_file() {
        // Small files keep the floor.
        assert_eq!(name_limit(0), MAX_NAME_BYTES);
        assert_eq!(name_limit(50 << 10), MAX_NAME_BYTES);
        assert_eq!(name_limit(8 << 20), MAX_NAME_BYTES);
        // 300,000 binds of 126 bytes of names in a 66 MB file fit.
        assert!(name_limit(66_000_000) >= 300_000 * 126);
        // 500,000 binds of one 43-byte name and a 26-byte library in a
        // 100 MB file fit.
        assert!(name_limit(100_000_000) >= 500_000 * (43 + 26));
        assert_eq!(name_limit(usize::MAX), usize::MAX);
    }
}
