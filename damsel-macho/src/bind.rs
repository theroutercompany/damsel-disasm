//! The dyld info ranges and the bind opcode streams they name.
//!
//! The ranges come from the file, so they are checked against it before
//! anything reads them. The bind streams are read here, with every length,
//! index and sum checked, because the parsing dependency's interpreter
//! indexes its library and segment tables with values from the stream and
//! pushes one import per described bind without a limit.

use crate::errors::{MachoError, Result};
use goblin::mach::load_command::{CommandVariant, DyldInfoCommand, LoadCommand};

const BIND_OPCODE_MASK: u8 = 0xf0;
const BIND_IMMEDIATE_MASK: u8 = 0x0f;
const BIND_OPCODE_DONE: u8 = 0x00;
const BIND_OPCODE_SET_DYLIB_ORDINAL_IMM: u8 = 0x10;
const BIND_OPCODE_SET_DYLIB_ORDINAL_ULEB: u8 = 0x20;
const BIND_OPCODE_SET_SYMBOL_TRAILING_FLAGS_IMM: u8 = 0x40;
const BIND_OPCODE_SET_ADDEND_SLEB: u8 = 0x60;
const BIND_OPCODE_SET_SEGMENT_AND_OFFSET_ULEB: u8 = 0x70;
const BIND_OPCODE_ADD_ADDR_ULEB: u8 = 0x80;
const BIND_OPCODE_DO_BIND: u8 = 0x90;
const BIND_OPCODE_DO_BIND_ADD_ADDR_ULEB: u8 = 0xa0;
const BIND_OPCODE_DO_BIND_ADD_ADDR_IMM_SCALED: u8 = 0xb0;
const BIND_OPCODE_DO_BIND_ULEB_TIMES_SKIPPING_ULEB: u8 = 0xc0;
const BIND_SYMBOL_FLAGS_WEAK_IMPORT: u8 = 0x1;

/// The most binds read from the bind and lazy bind streams of one file.
///
/// A bind fills one pointer-sized slot of a data segment, and the largest
/// real binaries have a few hundred thousand of them. A repeat opcode can
/// describe any number of binds in a few bytes, so the stream length does
/// not bound the count; this limit does. 2^20 slots are 8 MiB of pointers
/// and keep the imports built from them to a few hundred MiB.
pub(crate) const MAX_BINDS: usize = 1 << 20;

/// One bind of the bind or lazy bind stream.
#[derive(Debug)]
pub(crate) struct BindRecord<'a> {
    pub name: &'a str,
    pub dylib: &'a str,
    pub is_lazy: bool,
    pub offset: u64,
    pub address: u64,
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

/// Checks that each of the five ranges of every dyld info command
/// (rebase, bind, weak bind, lazy bind, export) lies inside the file. A
/// range of size 0 names nothing and is not checked.
pub(crate) fn validate_dyld_info_ranges(bytes: &[u8], commands: &[LoadCommand]) -> Result<()> {
    let file_len = bytes.len() as u64;
    for info in dyld_info(commands) {
        let ranges = [
            ("rebase", info.rebase_off, info.rebase_size),
            ("bind", info.bind_off, info.bind_size),
            ("weak bind", info.weak_bind_off, info.weak_bind_size),
            ("lazy bind", info.lazy_bind_off, info.lazy_bind_size),
            ("export", info.export_off, info.export_size),
        ];
        for (name, offset, size) in ranges {
            let end = u64::from(offset) + u64::from(size);
            if size > 0 && end > file_len {
                return Err(MachoError::MalformedDyldPayload(format!(
                    "LC_DYLD_INFO {name} range is outside the file \
                     (offset={offset:#x}, size={size:#x}, file_len={file_len:#x})"
                )));
            }
        }
    }
    Ok(())
}

fn malformed(stream: &str, what: &str) -> MachoError {
    MachoError::MalformedDyldPayload(format!("{stream} bind stream: {what}"))
}

/// A cursor over one stream. Every read stays inside the stream.
struct Cursor<'a> {
    stream: &'a [u8],
    position: usize,
    name: &'static str,
}

impl<'a> Cursor<'a> {
    fn byte(&mut self) -> Result<u8> {
        let byte = *self
            .stream
            .get(self.position)
            .ok_or_else(|| malformed(self.name, "an operand runs past the end of the stream"))?;
        self.position += 1;
        Ok(byte)
    }

    fn uleb(&mut self) -> Result<u64> {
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

    fn symbol(&mut self) -> Result<&'a str> {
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
    libs: &'b [&'a str],
    segments: &'b [goblin::mach::segment::Segment<'b>],
}

/// Adds the bind the state describes, within the limit and with its
/// indexes and sums checked.
fn push<'a>(
    records: &mut Vec<BindRecord<'a>>,
    state: &State<'a>,
    place: &Place<'a, '_>,
) -> Result<()> {
    let name = place.name;
    if records.len() >= MAX_BINDS {
        return Err(malformed(
            name,
            &format!("more than {MAX_BINDS} binds, which is more than a file holds"),
        ));
    }
    let segment = place
        .segments
        .get(state.segment)
        .ok_or_else(|| malformed(name, "a bind names a segment the file does not have"))?;
    let dylib = place
        .libs
        .get(state.ordinal)
        .ok_or_else(|| malformed(name, "a bind names a library the file does not have"))?;
    let sum = |base: u64| {
        base.checked_add(state.segment_offset)
            .ok_or_else(|| malformed(name, "a bind address overflows"))
    };
    records.push(BindRecord {
        name: state.symbol,
        dylib,
        is_lazy: place.is_lazy,
        offset: sum(segment.fileoff)?,
        address: sum(segment.vmaddr)?,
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
/// past the end of the stream, or more than [`MAX_BINDS`] binds is an
/// error.
pub(crate) fn read_binds<'a>(
    bytes: &'a [u8],
    commands: &[LoadCommand],
    libs: &[&'a str],
    segments: &[goblin::mach::segment::Segment<'_>],
    pointer_size: u64,
) -> Result<Vec<BindRecord<'a>>> {
    let mut records = Vec::new();
    // The last command wins, as it does in the parsing dependency.
    let Some(info) = dyld_info(commands).last() else {
        return Ok(records);
    };
    for (is_lazy, name, offset, size) in [
        (false, "bind", info.bind_off, info.bind_size),
        (true, "lazy bind", info.lazy_bind_off, info.lazy_bind_size),
    ] {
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
        let mut place = Place {
            is_lazy,
            name,
            sequence: 0,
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
                BIND_OPCODE_SET_DYLIB_ORDINAL_IMM => state.ordinal = usize::from(immediate),
                BIND_OPCODE_SET_DYLIB_ORDINAL_ULEB => {
                    // The parsing dependency keeps the low 8 bits.
                    state.ordinal = usize::from(cursor.uleb()? as u8);
                }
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
                    push(&mut records, &state, &place)?;
                    state.segment_offset = state.segment_offset.wrapping_add(pointer_size);
                }
                BIND_OPCODE_DO_BIND_ADD_ADDR_ULEB => {
                    push(&mut records, &state, &place)?;
                    let skip = cursor.uleb()?;
                    state.segment_offset = state
                        .segment_offset
                        .wrapping_add(skip)
                        .wrapping_add(pointer_size);
                }
                BIND_OPCODE_DO_BIND_ADD_ADDR_IMM_SCALED => {
                    push(&mut records, &state, &place)?;
                    state.segment_offset = state
                        .segment_offset
                        .wrapping_add(u64::from(immediate) * pointer_size)
                        .wrapping_add(pointer_size);
                }
                BIND_OPCODE_DO_BIND_ULEB_TIMES_SKIPPING_ULEB => {
                    let count = cursor.uleb()?;
                    let skip = cursor.uleb()?;
                    let step = skip.wrapping_add(pointer_size);
                    // Stops at the limit and does not loop `count` times.
                    if count > (MAX_BINDS - records.len()) as u64 {
                        return Err(malformed(
                            name,
                            &format!(
                                "a repeat describes {count} binds, which is more than a file holds"
                            ),
                        ));
                    }
                    for _ in 0..count {
                        push(&mut records, &state, &place)?;
                        state.segment_offset = state.segment_offset.wrapping_add(step);
                    }
                }
                _ => {}
            }
        }
    }
    Ok(records)
}
