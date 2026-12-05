//! What kind of file a path holds, from its first bytes, and what C
//! string sits at an address of a Mach-O file. [`crate::load`] reads the
//! whole file before it looks at the magic; a caller that only chooses a
//! loader asks here. A command that prints a page of string values needs
//! the section table and the bytes at a few file offsets, so
//! [`MachoStringReader`] reads the headers (at most [`MAX_HEADER_PREFIX`]
//! bytes) and then only the bytes it is asked for.

use std::cell::Cell;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::marker::PhantomData;
use std::path::Path;

use damsel_core::{BinaryImage, Section, Segment};
use object::Endianness;
use object::macho::{
    DyldInfoCommand, DysymtabCommand, LC_DYLD_CHAINED_FIXUPS, LC_DYLD_EXPORTS_TRIE, LC_DYLD_INFO,
    LC_DYLD_INFO_ONLY, LC_DYSYMTAB, LC_MAIN, LC_SEGMENT, LC_SYMTAB, LinkeditDataCommand,
    MachHeader64, S_LAZY_DYLIB_SYMBOL_POINTERS, S_LAZY_SYMBOL_POINTERS, S_NON_LAZY_SYMBOL_POINTERS,
    S_SYMBOL_STUBS, Section64, SegmentCommand64, SymtabCommand,
};
use object::read::macho::{
    FatArch, MachHeader, MachOFatFile32, MachOFatFile64, Section as _, Segment as _,
};

use crate::errors::Result;

/// Bytes [`MachoStringReader::open`] reads of a file it serves from its
/// headers: the fat table of a universal file (when there is one), and the
/// Mach-O header with its load commands, must end within this prefix of
/// the file or of the slice. A file whose headers reach further is loaded
/// in full. Opening a universal file reads this much of the file and this
/// much of the slice; a thin file, this much once.
pub const MAX_HEADER_PREFIX: u64 = 64 * 1024;

const MACH_HEADER_64_LEN: usize = 32;
const THIN_MAGIC: [u8; 4] = [0xcf, 0xfa, 0xed, 0xfe];
/// Bytes a string scan reads at a time.
const SCAN_CHUNK: usize = 1024;

/// Fills `buffer` from the start of the file as far as the file goes and
/// returns the count.
fn read_prefix(path: &Path, buffer: &mut [u8]) -> std::io::Result<usize> {
    fill(&mut File::open(path)?, buffer)
}

/// Fills `buffer` from the current position of `file` as far as the file
/// goes and returns the count.
fn fill(file: &mut File, buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

/// True when the file starts with a Mach-O magic: a thin Mach-O of
/// either word size and byte order, or a fat file. Reads 4 bytes. A file
/// that fails this is refused by [`crate::load`] as
/// `UnsupportedInputKind`; one that passes can still be refused (a
/// 32-bit file is) or malformed.
pub fn looks_like_macho<P: AsRef<Path>>(path: P) -> std::io::Result<bool> {
    let mut magic = [0u8; 4];
    let read = read_prefix(path.as_ref(), &mut magic)?;
    Ok(crate::loader::has_macho_magic(&magic[..read]))
}

/// True when `bytes` start with a Mach-O magic: the check of
/// [`looks_like_macho`] on bytes already read.
pub fn has_macho_magic(bytes: &[u8]) -> bool {
    crate::loader::has_macho_magic(bytes)
}

/// True when the file starts with the dyld shared cache magic `dyld_v1`.
/// Reads 7 bytes.
pub fn looks_like_shared_cache<P: AsRef<Path>>(path: P) -> std::io::Result<bool> {
    let mut magic = [0u8; 7];
    let read = read_prefix(path.as_ref(), &mut magic)?;
    Ok(read == 7 && &magic == b"dyld_v1")
}

/// Reads C strings and raw bytes at virtual addresses of a Mach-O file,
/// with the results [`damsel_core::BinaryImage::read_c_string_at_address`]
/// and [`damsel_core::BinaryImage::bytes_for_virtual_range`] give on the
/// image [`crate::load`] returns.
///
/// A thin little-endian 64-bit arm64 or arm64e file, and a universal file
/// whose arm64 entries all name one slice that is such a file, is served
/// from its section table. The slice is the one the loader selects. Any
/// other file (another byte order or architecture, several different arm64
/// slices, whose choice depends on how each parses in full, a header that
/// reaches past the prefix, a 32-bit segment command, or anything that
/// does not parse the way the loader's own walk of the load commands does)
/// is loaded in full with [`crate::load`], and its error is returned when
/// that fails.
///
/// Opening a file served from its headers reads at most
/// [`MAX_HEADER_PREFIX`] bytes of the file (the whole of a thin file's
/// headers, or the fat table of a universal file) and, for a universal
/// file, at most [`MAX_HEADER_PREFIX`] bytes of the slice: twice the
/// prefix. A file that goes to the loader is read in full.
///
/// The results equal the image's when [`crate::load`] accepts the file.
/// For a file that is served from its headers the reader declines, so that
/// the loader's error is returned, the following refusals, which follow from
/// the load commands (the section headers among them) and the length of
/// the file (of the slice):
///
/// - a segment whose bytes end past the slice;
/// - a symbol table that ends past it, and a string table that starts
///   before the symbols;
/// - an indirect symbol table that ends past it;
/// - for each section of symbol pointers (lazy, non-lazy, lazy dylib) or
///   symbol stubs, when the file has a dynamic symbol table: the indirect
///   symbols it names (from `reserved1`, as many as `size` holds at 8 bytes
///   each, or at `reserved2` bytes each for stubs) not all being in the
///   table, and, for stubs, a `reserved2` that is not a positive multiple
///   of 4 (a `reserved2` of 0 is not judged);
/// - chained fixups that are shorter than their header or end past the
///   slice, an export trie that ends past it, and a bind or lazy bind
///   stream that starts past it;
/// - `LC_MAIN` without a segment named `__TEXT`.
///
/// Ranges the loader does not read (code signature, function starts, data
/// in code, rebase opcodes, section offsets and sizes, which it clamps,
/// relocations) are not judged.
///
/// What is not checked, because it needs bytes beyond the headers: the
/// string table (its size and the names in it), the symbol indexes in the
/// indirect symbol table (their values, not the range of the table), the
/// content of the chained fixups (the walk of their chains), of the export
/// trie and of the bind opcodes, the stubs and the stub helper code, the
/// names of the libraries and rpaths, and the Objective-C metadata. A file
/// malformed in one of those ways opens here and fails in [`crate::load`].
///
/// A string read looks for the terminator in chunks of 1024 bytes, so it
/// may read up to a chunk past the terminator (and no more than `max_len`
/// bytes, nor than the section holds), and then reads the string itself
/// once more. A read of bytes reads the bytes asked for.
///
/// Reads go to the file as it is when they are made; a file changed after
/// `open` answers with its new bytes, and a file that became too short for
/// a read answers `None`.
pub struct MachoStringReader {
    source: Source,
    /// The file position is shared state: one thread at a time.
    _single_thread: PhantomData<Cell<()>>,
}

enum Source {
    /// The file, the offset of the selected slice in it, and the sections
    /// as the loader builds them (zero-fill sizes and file sizes
    /// resolved). A section's `kind` is `ReadOnlyString` for the one kind
    /// the string read looks at and `Unknown` for every other.
    Headers {
        file: File,
        slice_offset: u64,
        sections: Vec<Section>,
    },
    Loaded(Box<BinaryImage>),
}

impl MachoStringReader {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref();
        let source = match Self::from_headers(path)? {
            Some(source) => source,
            None => Source::Loaded(Box::new(crate::load(path)?)),
        };
        Ok(Self {
            source,
            _single_thread: PhantomData,
        })
    }

    /// True when the file is served from its headers and was not loaded
    /// in full.
    pub fn reads_on_demand(&self) -> bool {
        matches!(self.source, Source::Headers { .. })
    }

    /// The section table of a file this reader serves from its headers,
    /// or `None` for a file that goes to the full loader, which also
    /// reports what is wrong with it.
    fn from_headers(path: &Path) -> Result<Option<Source>> {
        let mut file = File::open(path)?;
        let file_len = file.metadata()?.len();
        let head = read_head(&mut file, 0, file_len)?;
        let Ok(kind) = object::FileKind::parse(&head[..]) else {
            return Ok(None);
        };
        let (slice_offset, slice_len) = match kind {
            object::FileKind::MachO64 => (0, file_len),
            object::FileKind::MachOFat32 => {
                let Ok(fat) = MachOFatFile32::parse(&head[..]) else {
                    return Ok(None);
                };
                match single_arm64_slice(fat.arches(), file_len) {
                    Some(range) => range,
                    None => return Ok(None),
                }
            }
            object::FileKind::MachOFat64 => {
                let Ok(fat) = MachOFatFile64::parse(&head[..]) else {
                    return Ok(None);
                };
                match single_arm64_slice(fat.arches(), file_len) {
                    Some(range) => range,
                    None => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        let prefix = if slice_offset == 0 && slice_len == file_len {
            head
        } else {
            read_head(&mut file, slice_offset, slice_len)?
        };
        let Some(sections) = section_table(&prefix, slice_len) else {
            return Ok(None);
        };
        Ok(Some(Source::Headers {
            file,
            slice_offset,
            sections,
        }))
    }

    /// The zero-terminated printable string at `address`, looking at
    /// `max_len` bytes: what `read_c_string_at_address` returns for the
    /// loaded image.
    pub fn read_c_string(&self, address: u64, max_len: usize) -> Option<String> {
        match &self.source {
            Source::Loaded(image) => image.read_c_string_at_address(address, max_len),
            Source::Headers {
                file,
                slice_offset,
                sections,
            } => read_c_string(file, *slice_offset, sections, address, max_len),
        }
    }

    /// `len` bytes at `address` from the section that holds it: what
    /// `bytes_for_virtual_range` returns for the loaded image. `None`
    /// when no section holds the address, the span ends first, or the
    /// file does.
    pub fn read_bytes(&self, address: u64, len: usize) -> Option<Vec<u8>> {
        match &self.source {
            Source::Loaded(image) => image
                .bytes_for_virtual_range(address, len)
                .map(|(_, data)| data.to_vec()),
            Source::Headers {
                file,
                slice_offset,
                sections,
            } => {
                let start = span_start(file, *slice_offset, sections, address, len)?;
                read_exact_at(file, start, len)
            }
        }
    }
}

/// The first `min(MAX_HEADER_PREFIX, len)` bytes at `offset` of `file`;
/// shorter when the file is, so nothing is allocated for bytes that are
/// not there.
fn read_head(file: &mut File, offset: u64, len: u64) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0u8; len.min(MAX_HEADER_PREFIX) as usize];
    let filled = fill(file, &mut bytes)?;
    bytes.truncate(filled);
    Ok(bytes)
}

/// The `(offset, size)` of the arm64 slice the loader selects, when every
/// arm64 entry of the table names the same one and it lies in the file.
fn single_arm64_slice<Fat: FatArch>(arches: &[Fat], file_len: u64) -> Option<(u64, u64)> {
    let candidates = crate::loader::arm64_candidates(arches);
    let (_, _, _, range) = *candidates.first()?;
    if candidates.iter().any(|(_, _, _, other)| *other != range) {
        return None;
    }
    crate::loader::validate_fat_slice_range(range.0, range.1, file_len).ok()?;
    Some(range)
}

/// The sections the loader builds for a slice, from the slice's header
/// and load commands in `prefix`. `None` when the slice is not a
/// little-endian arm64 Mach-O, when its load commands do not end in
/// `prefix`, or when any of them is malformed: the loader decides those.
fn section_table(prefix: &[u8], slice_len: u64) -> Option<Vec<Section>> {
    if prefix.len() < MACH_HEADER_64_LEN || prefix[..4] != THIN_MAGIC {
        return None;
    }
    let header = MachHeader64::<Endianness>::parse(prefix, 0).ok()?;
    let endian = header.endian().ok()?;
    crate::loader::map_selected_architecture(
        header.cputype(endian).0,
        header.cpusubtype(endian).0,
    )
        .ok()?;
    // The loader's own check of the entry point arithmetic, which refuses
    // the file before it parses it.
    crate::loader::check_entry_point_arithmetic(prefix).ok()?;
    // The commands must lie in the prefix: a table that reaches past it
    // (or past the slice) is the loader's business. Each command takes at
    // least its 8 byte header, so the walk ends with the bytes whatever
    // `ncmds` says.
    let mut commands = header.load_commands(endian, prefix, 0).ok()?;
    let mut segment_commands: Vec<(&SegmentCommand64<Endianness>, &[Section64<Endianness>])> =
        Vec::new();
    let mut refusal = Refusals::default();
    loop {
        let command = match commands.next() {
            Ok(Some(command)) => command,
            Ok(None) => break,
            Err(_) => return None,
        };
        if let Some((segment, section_data)) = command.segment_64().ok()? {
            let sections = segment.sections(endian, section_data).ok()?;
            segment_commands.push((segment, sections));
        }
        refusal.command(&command, endian, slice_len)?;
    }
    if refusal.refused(&segment_commands, endian, slice_len) {
        return None;
    }
    // The same segment and section records as the loader's.
    let segments: Vec<Segment> = segment_commands
        .iter()
        .map(|(segment, _)| {
            let (file_offset, raw_file_size) = segment.file_range(endian);
            Segment {
                name: std::str::from_utf8(segment.name())
                    .unwrap_or_default()
                    .to_string(),
                address: segment.vmaddr(endian),
                size: segment.vmsize(endian),
                file_offset,
                file_size: crate::loader::clamped_file_size(file_offset, raw_file_size, slice_len),
                readable: false,
                writable: false,
                executable: false,
            }
        })
        .collect();
    let mut table = Vec::new();
    for (_, sections) in &segment_commands {
        for section in *sections {
            let segment_name = std::str::from_utf8(section.segment_name())
                .unwrap_or_default()
                .to_string();
            let address = section.addr(endian);
            let in_empty_segment =
                crate::loader::segment_without_file_bytes(&segment_name, address, &segments);
            let file_range = section
                .file_range(endian, u64::from(section.offset(endian)))
                .filter(|_| !in_empty_segment);
            let (raw_file_offset, raw_file_size) = file_range.unwrap_or((0, 0));
            let file_size =
                crate::loader::clamped_file_size(raw_file_offset, raw_file_size, slice_len);
            let file_offset = (file_size != 0).then_some(raw_file_offset);
            let zerofill = file_range.is_none();
            let kind = if section.segment_name() == b"__TEXT" && section.name() == b"__cstring" {
                "ReadOnlyString"
            } else {
                "Unknown"
            };
            table.push(Section {
                segment_name,
                name: std::str::from_utf8(section.name())
                    .unwrap_or_default()
                    .to_string(),
                address,
                size: if zerofill {
                    crate::loader::zerofill_size(address, section.size(endian), &segments)
                } else {
                    section.size(endian).min(file_size)
                },
                file_offset,
                file_size,
                kind: kind.to_string(),
                executable: false,
            });
        }
    }
    Some(table)
}

/// True when `count` records of `size` bytes at `offset` do not all lie in
/// `len` bytes (or the arithmetic does not fit).
fn range_past(offset: u64, count: u64, size: u64, len: u64) -> bool {
    count
        .checked_mul(size)
        .and_then(|bytes| offset.checked_add(bytes))
        .is_none_or(|end| end > len)
}

/// The refusals of [`crate::load`] that [`MachoStringReader`] lists as
/// checked, seen as the walk of the load commands goes by. Each rule is the loader's
/// (its own checks, goblin's, or the `object` crate's); a test holds each
/// to the loader. A load command this does not know about is not judged.
#[derive(Default)]
struct Refusals {
    refused: bool,
    has_main: bool,
    /// The last `LC_DYLD_CHAINED_FIXUPS`, which the loader parses.
    chained_fixups: Option<(u64, u64)>,
    /// `nindirectsyms` of the first `LC_DYSYMTAB`, the one the loader uses.
    indirect_symbols: Option<u64>,
}

impl Refusals {
    /// Looks at one load command. `None` for a command the walk cannot
    /// read the way the loader does, which sends the file to the loader.
    fn command(
        &mut self,
        command: &object::read::macho::LoadCommandData<'_, Endianness>,
        endian: Endianness,
        slice_len: u64,
    ) -> Option<()> {
        let cmd = command.cmd();
        match cmd {
            // A 32-bit segment in a 64-bit file: goblin counts it, the
            // `object` crate does not.
            LC_SEGMENT => return None,
            LC_MAIN => self.has_main = true,
            LC_SYMTAB => {
                let symtab: &SymtabCommand<Endianness> = command.data().ok()?;
                let symoff = u64::from(symtab.symoff.get(endian));
                let nsyms = u64::from(symtab.nsyms.get(endian));
                // goblin: the string table does not start before the
                // symbols; both it and `object` read all the symbols.
                self.refused |= u64::from(symtab.stroff.get(endian)) < symoff
                    || range_past(symoff, nsyms, 16, slice_len);
            }
            LC_DYSYMTAB => {
                let dysymtab: &DysymtabCommand<Endianness> = command.data().ok()?;
                let count = u64::from(dysymtab.nindirectsyms.get(endian));
                self.indirect_symbols.get_or_insert(count);
                self.refused |= range_past(
                    u64::from(dysymtab.indirectsymoff.get(endian)),
                    u64::from(dysymtab.nindirectsyms.get(endian)),
                    4,
                    slice_len,
                );
            }
            LC_DYLD_CHAINED_FIXUPS => {
                let data: &LinkeditDataCommand<Endianness> = command.data().ok()?;
                self.chained_fixups = Some((
                    u64::from(data.dataoff.get(endian)),
                    u64::from(data.datasize.get(endian)),
                ));
            }
            LC_DYLD_EXPORTS_TRIE => {
                let data: &LinkeditDataCommand<Endianness> = command.data().ok()?;
                let (offset, size) = (
                    u64::from(data.dataoff.get(endian)),
                    u64::from(data.datasize.get(endian)),
                );
                self.refused |= size > 0 && range_past(offset, size, 1, slice_len);
            }
            LC_DYLD_INFO | LC_DYLD_INFO_ONLY => {
                let info: &DyldInfoCommand<Endianness> = command.data().ok()?;
                let (export_off, export_size) = (
                    u64::from(info.export_off.get(endian)),
                    u64::from(info.export_size.get(endian)),
                );
                self.refused |=
                    export_size > 0 && range_past(export_off, export_size, 1, slice_len);
                // goblin reads the first opcode of a bind stream that is
                // not empty, so a stream that starts past the slice fails.
                for (off, size) in [
                    (info.bind_off.get(endian), info.bind_size.get(endian)),
                    (
                        info.lazy_bind_off.get(endian),
                        info.lazy_bind_size.get(endian),
                    ),
                ] {
                    self.refused |= size > 0 && u64::from(off) >= slice_len;
                }
            }
            _ => {}
        }
        Some(())
    }

    /// True when the loader refuses the file for a reason of the load
    /// commands: those seen by `command`, and the rules that need all
    /// segments.
    fn refused(
        &self,
        segments: &[(&SegmentCommand64<Endianness>, &[Section64<Endianness>])],
        endian: Endianness,
        slice_len: u64,
    ) -> bool {
        // goblin: the entry point of `LC_MAIN` is relative to `__TEXT`.
        let has_text = segments
            .iter()
            .any(|(segment, _)| segment.segname[..7] == *b"__TEXT\0");
        // goblin reads the bytes of each segment that has any.
        let segment_past = segments.iter().any(|(segment, _)| {
            let (offset, size) = segment.file_range(endian);
            size != 0 && range_past(offset, 1, size, slice_len)
        });
        // The loader parses the chained fixups header, 28 bytes, and reads
        // the whole range.
        let fixups_past = self
            .chained_fixups
            .is_some_and(|(offset, size)| size < 28 || range_past(offset, size, 1, slice_len));
        self.refused
            || (self.has_main && !has_text)
            || segment_past
            || fixups_past
            || self.indirect_symbols.is_some_and(|count| {
                segments
                    .iter()
                    .flat_map(|(_, sections)| sections.iter())
                    .any(|section| indirect_symbols_refused(section, endian, count))
            })
    }
}

/// True when the loader refuses `section` for the indirect symbols it
/// names, given the `count` entries of the (first) dysymtab: for a section
/// of lazy, non-lazy or lazy dylib symbol pointers (entries of 8 bytes) and
/// of symbol stubs (entries of `reserved2` bytes), which the loader reads
/// (`augment_dysymtab_bindings_and_stubs`).
///
/// - Stubs: a `reserved2` of 0 is skipped; one under 4 or not a multiple
///   of 4 is "invalid symbol stub size".
/// - The `object` crate's `Section::indirect_symbols`: the entries are
///   `reserved1 .. reserved1 + size / entry size`, and they must all lie in
///   the `count` entries ("Invalid Mach-O indirect symbol index or count").
fn indirect_symbols_refused(
    section: &Section64<Endianness>,
    endian: Endianness,
    count: u64,
) -> bool {
    let entry_size = match section.section_type(endian) {
        S_NON_LAZY_SYMBOL_POINTERS | S_LAZY_SYMBOL_POINTERS | S_LAZY_DYLIB_SYMBOL_POINTERS => 8,
        S_SYMBOL_STUBS => match u64::from(section.reserved2(endian)) {
            0 => return false,
            size if size < 4 || size % 4 != 0 => return true,
            size => size,
        },
        _ => return false,
    };
    let entries = section.size(endian) / entry_size;
    u64::from(section.reserved1(endian))
        .checked_add(entries)
        .is_none_or(|end| end > count)
}

/// The section that holds `address`, the first in table order as in
/// `BinaryImage::containing_section`.
fn containing_section(sections: &[Section], address: u64) -> Option<&Section> {
    sections.iter().find(|section| {
        (section.address..section.address.saturating_add(section.size)).contains(&address)
    })
}

/// The file offset of `len` bytes at `address`, as
/// `BinaryImage::bytes_for_virtual_range` places them, when the span lies
/// in the section's file bytes and in the file as it is now.
fn span_start(
    file: &File,
    slice_offset: u64,
    sections: &[Section],
    address: u64,
    len: usize,
) -> Option<u64> {
    let section = containing_section(sections, address)?;
    let file_offset = section.file_offset?;
    let readable = section.size.min(section.file_size);
    let section_end = section.address.checked_add(readable)?;
    let len = u64::try_from(len).ok()?;
    if address.checked_add(len)? > section_end {
        return None;
    }
    let start = slice_offset
        .checked_add(file_offset)?
        .checked_add(address.checked_sub(section.address)?)?;
    // The length asked for is the caller's and the section's sizes are the
    // file's claims: nothing is read, or allocated, past the file.
    (start.checked_add(len)? <= file.metadata().ok()?.len()).then_some(start)
}

fn read_exact_at(mut file: &File, offset: u64, len: usize) -> Option<Vec<u8>> {
    let mut bytes = vec![0u8; len];
    file.seek(SeekFrom::Start(offset)).ok()?;
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

/// `BinaryImage::read_c_string_at_address` on the file. The terminator is
/// looked for a chunk at a time, so a huge `max_len` reads no more than
/// the string and the section hold.
fn read_c_string(
    mut file: &File,
    slice_offset: u64,
    sections: &[Section],
    address: u64,
    max_len: usize,
) -> Option<String> {
    let section = containing_section(sections, address)?;
    let readable_end = section
        .address
        .checked_add(section.size.min(section.file_size))?;
    let remaining = usize::try_from(readable_end.saturating_sub(address)).unwrap_or(usize::MAX);
    let window = max_len.min(remaining);
    let start = span_start(file, slice_offset, sections, address, window)?;
    if !section.kind.to_ascii_lowercase().contains("string")
        && !section.name.contains("cstring")
        && !section.name.contains("objc")
    {
        return None;
    }
    // Length of the text before the terminator. A string cut off by
    // `max_len` is truncated; one cut off by the section end has no
    // terminator and is not a C string.
    let mut length = 0usize;
    let mut found = false;
    let mut chunk = [0u8; SCAN_CHUNK];
    file.seek(SeekFrom::Start(start)).ok()?;
    while length < window && !found {
        let want = (window - length).min(SCAN_CHUNK);
        file.read_exact(&mut chunk[..want]).ok()?;
        match chunk[..want].iter().position(|byte| *byte == 0) {
            Some(at) => {
                length += at;
                found = true;
            }
            None => length += want,
        }
    }
    if !found && window != max_len {
        return None;
    }
    if length == 0 {
        return None;
    }
    let bytes = read_exact_at(file, start, length)?;
    // A string cut off by `max_len` can end inside a character: the whole
    // characters before the cut are its text.
    damsel_core::reader_string_cut(&bytes, length == window).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_with(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("damsel-macho-peek-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("file");
        std::fs::write(&path, bytes).expect("write");
        path
    }

    #[test]
    fn the_magic_check_agrees_with_the_loader() {
        let cases: [(&str, &[u8]); 9] = [
            ("thin64", &[0xcf, 0xfa, 0xed, 0xfe, 0, 0, 0, 0]),
            ("thin64be", &[0xfe, 0xed, 0xfa, 0xcf, 0, 0, 0, 0]),
            ("thin32", &[0xce, 0xfa, 0xed, 0xfe, 0, 0, 0, 0]),
            ("fat", &[0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 0]),
            ("fat64", &[0xca, 0xfe, 0xba, 0xbf, 0, 0, 0, 0]),
            ("elf", b"\x7fELF\x02\x01\x01\0"),
            ("cache", b"dyld_v1  arm64e\0"),
            ("short", &[0xcf, 0xfa, 0xed]),
            ("empty", &[]),
        ];
        for (name, bytes) in cases {
            let path = file_with(name, bytes);
            let by_peek = looks_like_macho(&path).expect("read");
            // The loader refuses every file that fails the check as an
            // unsupported input kind (it names the kind when it knows
            // one, such as a shared cache), and never calls the magic of
            // a file that passes unrecognized.
            let loaded = crate::load(&path);
            if by_peek {
                assert!(
                    !matches!(
                        &loaded,
                        Err(crate::MachoError::UnsupportedInputKind(message))
                            if message == "unrecognized Mach-O magic"
                    ),
                    "{name}"
                );
            } else {
                assert!(
                    matches!(loaded, Err(crate::MachoError::UnsupportedInputKind(_))),
                    "{name}"
                );
            }
            assert_eq!(by_peek, crate::loader::has_macho_magic(bytes), "{name}");
            assert_eq!(
                looks_like_shared_cache(&path).expect("read"),
                bytes.starts_with(b"dyld_v1"),
                "{name}"
            );
            std::fs::remove_file(&path).ok();
        }
    }

    #[test]
    fn a_missing_file_is_an_error() {
        let path = std::env::temp_dir().join("damsel-macho-peek-no-such-file");
        assert!(looks_like_macho(&path).is_err());
        assert!(looks_like_shared_cache(&path).is_err());
    }
}
