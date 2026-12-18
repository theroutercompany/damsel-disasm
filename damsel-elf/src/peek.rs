//! Answers about an ELF file that do not need the whole file: is it an
//! ELF at all, and what C string sits at an address.
//!
//! [`crate::load`] reads and parses the whole file. A command that prints
//! a page of string values needs the `PT_LOAD` table and the bytes at a
//! few file offsets, so [`ElfStringReader`] reads the ELF header and the
//! program header table (at most [`MAX_HEADER_PREFIX`] bytes) and then
//! only the bytes it is asked for.

use std::cell::Cell;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::marker::PhantomData;
use std::path::Path;

use object::read::elf::FileHeader;

use crate::image::ElfImage;
use crate::loader::Result;

/// Bytes [`ElfStringReader::open`] reads of a file it serves from its
/// headers: the ELF header and the program header table must end within
/// this prefix. A file whose table lies further in is loaded in full.
pub const MAX_HEADER_PREFIX: u64 = 64 * 1024;

const ELF_HEADER_LEN: usize = 64;
const PROGRAM_HEADER_LEN: u64 = 56;

/// True when the file starts with the ELF magic. Reads 4 bytes.
pub fn looks_like_elf<P: AsRef<Path>>(path: P) -> std::io::Result<bool> {
    let mut magic = [0u8; 4];
    let read = read_prefix(&mut File::open(path)?, &mut magic)?;
    Ok(read == 4 && &magic == b"\x7fELF")
}

/// Fills `buffer` from the start of `file` as far as the file goes and
/// returns the count.
fn read_prefix(file: &mut File, buffer: &mut [u8]) -> std::io::Result<usize> {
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

/// Reads C strings at virtual addresses of an ELF file, with the results
/// [`crate::read_elf_c_string`] gives on the loaded image.
///
/// A linked little-endian ELF64 file (`ET_EXEC` or `ET_DYN`) is served
/// from its program headers: opening reads at most [`MAX_HEADER_PREFIX`]
/// bytes and each string read reads the bytes asked for. Any other file
/// (an object file, whose bytes are read with relocations applied, or a
/// header this reader does not take) is loaded in full with
/// [`crate::load`], and its error is returned when that fails.
///
/// What a header-served file does not get is the full loader's checks of
/// anything outside the program header table: a file that is cut short,
/// or whose section header table is malformed, opens here and fails in
/// [`crate::load`]. Reads go to the file as it is when they are made; a
/// file changed after `open` answers with its new bytes.
pub struct ElfStringReader {
    source: Source,
    /// The file position is shared state: one thread at a time.
    _single_thread: PhantomData<Cell<()>>,
}

enum Source {
    /// The file and its `PT_LOAD` spans `(address, file size, offset)`,
    /// as `ElfImage` keeps them.
    Headers {
        file: File,
        loads: Vec<(u64, u64, u64)>,
    },
    Loaded(Box<ElfImage>),
}

impl ElfStringReader {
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

    /// The `PT_LOAD` table of a file this reader serves from its headers,
    /// or `None` for a file that goes to the full loader, which also
    /// reports what is wrong with it.
    fn from_headers(path: &Path) -> Result<Option<Source>> {
        let mut file = File::open(path)?;
        let mut header_bytes = [0u8; ELF_HEADER_LEN];
        if read_prefix(&mut file, &mut header_bytes)? < ELF_HEADER_LEN {
            return Ok(None);
        }
        // The loader's own conditions, in its order; a file that fails
        // one gets the loader's error.
        if &header_bytes[0..4] != b"\x7fELF" || header_bytes[4] != 2 || header_bytes[5] != 1 {
            return Ok(None);
        }
        let Ok(header) = object::elf::FileHeader64::<object::Endianness>::parse(&header_bytes[..])
        else {
            return Ok(None);
        };
        let Ok(endian) = header.endian() else {
            return Ok(None);
        };
        let linked = matches!(
            header.e_type(endian),
            object::elf::ET_EXEC | object::elf::ET_DYN
        );
        let known_machine = matches!(
            header.e_machine(endian),
            object::elf::EM_X86_64 | object::elf::EM_AARCH64
        );
        let count = header.e_phnum(endian);
        let offset: u64 = header.e_phoff(endian);
        // An extended count (PN_XNUM) and other entry sizes are the full
        // loader's business.
        if !linked
            || !known_machine
            || count == object::elf::PN_XNUM
            // No table whatever the count says: the loader maps nothing,
            // and the bytes at 0 are the ELF header.
            || (offset == 0 && count > 0)
            || u64::from(header.e_phentsize(endian)) != PROGRAM_HEADER_LEN
        {
            return Ok(None);
        }
        let Some(table_end) = offset.checked_add(u64::from(count) * PROGRAM_HEADER_LEN) else {
            return Ok(None);
        };
        if table_end > MAX_HEADER_PREFIX {
            return Ok(None);
        }
        // The header is in hand; the file position is just after it.
        let mut prefix = vec![0u8; table_end.max(ELF_HEADER_LEN as u64) as usize];
        prefix[..ELF_HEADER_LEN].copy_from_slice(&header_bytes);
        let rest = &mut prefix[ELF_HEADER_LEN..];
        if read_prefix(&mut file, rest)? < rest.len() {
            // The table runs past the end of the file.
            return Ok(None);
        }
        // The loader's table (an extended count and `e_phoff` 0 went to it
        // above) and its filter.
        let Some(segments) = crate::walker::parse_segments(&prefix, offset, count) else {
            return Ok(None);
        };
        let loads = segments
            .iter()
            .filter(|segment| segment.p_type == object::elf::PT_LOAD)
            .map(|segment| (segment.p_vaddr, segment.p_filesz, segment.p_offset))
            .collect();
        Ok(Some(Source::Headers { file, loads }))
    }

    /// The zero-terminated printable string at `vaddr`, looking at
    /// `max_len` bytes: what [`crate::read_elf_c_string`] returns for the
    /// loaded image.
    pub fn read_c_string(&self, vaddr: u64, max_len: usize) -> Option<String> {
        match &self.source {
            Source::Loaded(image) => crate::read_elf_c_string(image, vaddr, max_len),
            Source::Headers { file, loads } => {
                let bytes = read_at_vaddr(file, loads, vaddr, max_len)?;
                crate::strings::c_string_of(&bytes)
            }
        }
    }
}

/// `ElfImage::read_at_vaddr` on the file: `len` bytes at `vaddr`, or
/// `None` when no `PT_LOAD` holds the address, the span ends first, or
/// the file does.
fn read_at_vaddr(
    mut file: &File,
    loads: &[(u64, u64, u64)],
    vaddr: u64,
    len: usize,
) -> Option<Vec<u8>> {
    let &(base, size, offset) = loads.iter().find(|(base, size, _)| {
        base.checked_add(*size)
            .is_some_and(|end| vaddr >= *base && vaddr < end)
    })?;
    let offset = offset.checked_add(vaddr - base)?;
    let remaining = size - (vaddr - base);
    if len as u64 > remaining {
        return None;
    }
    // The loaded image indexes a slice, so its offsets fit `usize`.
    usize::try_from(offset).ok()?.checked_add(len)?;
    // A span can claim more than the file holds, and the length asked
    // for is the caller's: nothing is allocated for bytes that are not
    // there.
    if offset.checked_add(len as u64)? > file.metadata().ok()?.len() {
        return None;
    }
    let mut bytes = vec![0u8; len];
    file.seek(SeekFrom::Start(offset)).ok()?;
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}
