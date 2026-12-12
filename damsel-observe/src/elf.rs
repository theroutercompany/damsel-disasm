//! Segment table and code symbols of an ELF file: from an image the
//! analysis loader (`damsel-elf`) read, and from the bytes of a file
//! that an observed process chose.

use crate::resolve::{LoadSegment, ModuleLayout};
use damsel_elf::ElfImage;
use object::read::elf::{
    ElfFile64, FileHeader, NoteIterator, ProgramHeader, SectionHeader, Sym as _,
};
use object::{Endianness, Object, ObjectSection, ObjectSymbol, SectionFlags, elf};
use serde::Serialize;

/// The `PT_LOAD` segments of an ELF image, with their sizes in the
/// file.
pub fn module_layout(image: &ElfImage) -> ModuleLayout {
    ModuleLayout {
        segments: image
            .segments
            .iter()
            .filter(|segment| segment.kind == "load")
            .map(|segment| LoadSegment {
                address: segment.address,
                file_offset: segment.file_offset,
                file_size: segment.file_size,
                executable: segment.executable,
            })
            .collect(),
    }
}

/// What the file of a module holds for placing addresses.
pub(crate) struct ModuleParts {
    pub(crate) layout: ModuleLayout,
    pub(crate) symbols: SymbolIndex,
    pub(crate) build_id: Option<String>,
    /// Why the file gave no symbols, when it has some that were left
    /// out.
    pub(crate) note: Option<String>,
    /// Bytes the symbol index takes.
    pub(crate) index_bytes: u64,
}

/// Bytes one entry of the symbol index takes besides its name.
const INDEX_ENTRY_BYTES: u64 = 48;

/// The longest build id that is taken for one. The linkers write 8 to
/// 32 bytes.
const MAX_BUILD_ID_BYTES: usize = 64;

/// How many notes are looked at for the build id. A file has a handful.
const MAX_NOTES: usize = 4096;

/// How many executable sections a file may have and still give
/// symbols. A linked file has a handful.
const MAX_CODE_SECTIONS: usize = 4096;

/// Read the segment table, the build id and the code symbols from the
/// bytes of a file that the observed process chose.
///
/// This is not the analysis loader (`damsel_elf::load_bytes`). That one
/// builds the whole model of a file for analysis, with a string of its
/// own for every symbol name, version and relocation: what it builds
/// is not bounded by the size of the file. Here the file comes from
/// another user and is read with the rights of this one, so everything
/// that is kept is counted:
///
/// - The names that are looked at are at most as long together as the
///   file. Many symbols can name one long string, and the names of an
///   honest file cannot be longer than the string tables they sit in.
/// - The symbol index, 48 bytes for an entry and its name, takes at
///   most `index_budget` bytes.
/// - A file past either limit gives no symbols at all. Part of an
///   index would name the wrong function for an address.
///
/// A file without section headers gives its segments and no symbols.
pub(crate) fn read_module(bytes: &[u8], index_budget: u64) -> Result<ModuleParts, String> {
    // Object 0.41 reads the section names and the symbol tables' names while it
    // parses, and a dynamic section's names when that section is read. The parser gets
    // a copy in which a string table past the end of the file keeps its names
    // unreadable, as it did under object 0.39.
    let tolerant = damsel_elf::tolerate_string_tables(bytes);
    let file =
        ElfFile64::<Endianness>::parse(tolerant.as_ref()).map_err(|error| error.to_string())?;
    let endian = file.endian();
    if endian != Endianness::Little {
        return Err("only little-endian ELF64 is supported".to_string());
    }
    let machine = file.elf_header().e_machine(endian);
    if machine != elf::EM_X86_64 && machine != elf::EM_AARCH64 {
        return Err(format!("unsupported ELF machine type {machine}"));
    }

    let layout = ModuleLayout {
        segments: file
            .elf_program_headers()
            .iter()
            .filter(|segment| segment.p_type(endian) == elf::PT_LOAD)
            .map(|segment| LoadSegment {
                address: segment.p_vaddr(endian),
                file_offset: segment.p_offset(endian),
                file_size: segment.p_filesz(endian),
                executable: segment.p_flags(endian).0 & elf::PF_X.0 != 0,
            })
            .collect(),
    };
    let (symbols, note, index_bytes) = match code_symbols(&file, bytes.len() as u64, index_budget) {
        Ok((symbols, index_bytes)) => (symbols, None, index_bytes),
        Err(why) => (
            SymbolIndex::default(),
            Some(format!("no function names from this file: {why}")),
            0,
        ),
    };
    Ok(ModuleParts {
        layout,
        symbols,
        build_id: build_id(&file, bytes),
        note,
        index_bytes,
    })
}

/// The GNU build id as hexadecimal text: from the note sections, and
/// from the note segments of a file that has it in neither a section.
fn build_id(file: &ElfFile64<'_, Endianness>, bytes: &[u8]) -> Option<String> {
    let endian = file.endian();
    let mut left = MAX_NOTES;
    let mut find = |mut notes: NoteIterator<'_, elf::FileHeader64<Endianness>>| {
        while left > 0 {
            left -= 1;
            let note = notes.next().ok()??;
            if note.name() == elf::ELF_NOTE_GNU && note.n_type(endian) == elf::NT_GNU_BUILD_ID {
                return Some(note.desc().to_vec());
            }
        }
        None
    };
    let mut id = None;
    for section in file.elf_section_table().iter() {
        if id.is_none()
            && let Ok(Some(notes)) = section.notes(endian, bytes)
        {
            id = find(notes);
        }
    }
    for segment in file.elf_program_headers() {
        if id.is_none()
            && let Ok(Some(notes)) = segment.notes(endian, bytes)
        {
            id = find(notes);
        }
    }
    id.filter(|id| id.len() <= MAX_BUILD_ID_BYTES)
        .map(|id| id.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Toolchain symbols that label a position, not a function: the arm64
/// mapping symbols `$x` and `$d`, with or without a suffix. The same
/// rule as the analysis loader's.
fn is_marker(name: &[u8]) -> bool {
    [b"$x", b"$d"].iter().any(|prefix| {
        name.strip_prefix(prefix.as_slice())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(b"."))
    })
}

/// The index of the defined symbols inside executable sections, and
/// the bytes it takes. `Err` says why the file gives none.
fn code_symbols(
    file: &ElfFile64<'_, Endianness>,
    file_size: u64,
    budget: u64,
) -> Result<(SymbolIndex, u64), String> {
    let mut code_ranges = Vec::new();
    for section in file.sections() {
        let SectionFlags::Elf { sh_flags, .. } = section.flags() else {
            continue;
        };
        if sh_flags.0 & elf::SHF_EXECINSTR.0 == 0 {
            continue;
        }
        if code_ranges.len() == MAX_CODE_SECTIONS {
            return Err(format!(
                "it has more than {MAX_CODE_SECTIONS} executable sections"
            ));
        }
        let start = section.address();
        code_ranges.push((start, start.saturating_add(section.size())));
    }
    // The same ranges without overlap, to search for an address.
    let mut code: Vec<(u64, u64)> = Vec::new();
    let mut sorted = code_ranges.clone();
    sorted.sort_unstable();
    for (start, end) in sorted {
        match code.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => code.push((start, end)),
        }
    }
    let in_code = |address: u64| {
        code.partition_point(|range| range.0 <= address)
            .checked_sub(1)
            .is_some_and(|index| address < code[index].1)
    };

    let mut scanned = 0_u64;
    let mut kept = 0_u64;
    let mut entries = Vec::new();
    for symbol in file.dynamic_symbols().chain(file.symbols()) {
        let Ok(name) = symbol.name_bytes() else {
            continue;
        };
        scanned = scanned.saturating_add(name.len() as u64);
        if scanned > file_size {
            return Err("its symbol names are longer together than the file".to_string());
        }
        // A linked file's symbol keeps its value, as object 0.39 gave it, even for SHN_COMMON.
        let address = symbol.elf_symbol().st_value(file.endian());
        if name.is_empty() || symbol.is_undefined() || !in_code(address) {
            continue;
        }
        if symbol.elf_symbol().st_type() == elf::STT_NOTYPE && is_marker(name) {
            continue;
        }
        // Bytes that are not UTF-8 are replaced by a character of three
        // bytes each.
        let text_bytes = match std::str::from_utf8(name) {
            Ok(_) => name.len() as u64,
            Err(_) => (name.len() as u64).saturating_mul(3),
        };
        if kept
            .saturating_add(INDEX_ENTRY_BYTES)
            .saturating_add(text_bytes)
            > budget
        {
            return Err(
                "its symbol index takes more than is left of what one snapshot keeps".to_string(),
            );
        }
        let name = String::from_utf8_lossy(name).into_owned();
        kept += INDEX_ENTRY_BYTES + name.len() as u64;
        entries.push((address, symbol.size(), name));
    }
    Ok((SymbolIndex::from_entries(entries, code_ranges), kept))
}

/// The code symbol a static address falls in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SymbolHit {
    pub name: String,
    /// Static address of the symbol.
    pub address: u64,
    /// Distance of the looked-up address from the symbol's start.
    pub offset: u64,
}

/// Code symbols of one image, ordered for address lookup.
#[derive(Debug, Clone, Default)]
pub struct SymbolIndex {
    /// (address, size, name), sorted by address, one per address.
    symbols: Vec<(u64, u64, String)>,
    /// (address, name) of the other names at an address that `symbols`
    /// holds under one name: a function often has several (`mprotect`
    /// and `__mprotect`). Looked up by name only.
    aliases: Vec<(u64, String)>,
    /// For each of `symbols` of unknown size, the largest end of the
    /// code ranges that start at or below it: the symbol holds the
    /// addresses below it. Worked out when the index is made, with a
    /// search over the ranges, so that a lookup does not go over the
    /// ranges of a file that has thousands. 0 for a symbol with a size.
    reach: Vec<u64>,
    /// The symbols by name, made when a name is first asked for.
    by_name: std::sync::OnceLock<ByName>,
}

/// The names of an index in order of a hash: 16 bytes for each name
/// and no copy of one, however long the names are.
#[derive(Debug, Clone, Default)]
struct ByName {
    hasher: std::collections::hash_map::RandomState,
    /// (hash of the name, position), sorted. A position below the
    /// length of `symbols` is one of them; the others count on into
    /// `aliases`.
    order: Vec<(u64, u32)>,
}

/// How many symbols below an address are searched for one that is wide
/// enough to hold it. Symbols nest rarely and not deeply.
const NESTING_SEARCH: usize = 32;

/// How many entries with the hash of a name are looked at for one of
/// that name, when none of that name is at the address asked for.
const NAME_SEARCH: usize = 32;

impl SymbolIndex {
    /// Index the defined code symbols of `image`.
    pub fn from_elf(image: &ElfImage) -> Self {
        Self::from_entries(
            image
                .text_symbols()
                .into_iter()
                .filter(|symbol| !symbol.name.is_empty())
                .map(|symbol| (symbol.address, symbol.size, symbol.name.clone())),
            image
                .sections
                .iter()
                .filter(|section| section.executable)
                .map(|section| {
                    (
                        section.address,
                        section.address.saturating_add(section.size),
                    )
                }),
        )
    }

    /// Index named address ranges from any source. `entries` are
    /// (address, size, name), size 0 for a symbol of unknown size.
    /// `code_ranges` are the (start, end) ranges that hold code: a
    /// symbol of unknown size is not followed out of its range.
    pub fn from_entries(
        entries: impl IntoIterator<Item = (u64, u64, String)>,
        code_ranges: impl IntoIterator<Item = (u64, u64)>,
    ) -> Self {
        let mut symbols: Vec<(u64, u64, String)> = entries.into_iter().collect();
        // One entry per address: the widest symbol, then the first name.
        symbols.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
        let mut aliases: Vec<(u64, String)> = Vec::new();
        let mut kept: Vec<(u64, u64, String)> = Vec::with_capacity(symbols.len());
        for symbol in symbols {
            match kept.last() {
                Some(last) if last.0 == symbol.0 => {
                    if last.2 != symbol.2 {
                        aliases.push((symbol.0, symbol.2));
                    }
                }
                _ => kept.push(symbol),
            }
        }
        // A file lists a symbol in its dynamic table and in its full
        // table: the same name at the same address is one name.
        aliases.sort();
        aliases.dedup();
        aliases.shrink_to_fit();
        kept.shrink_to_fit();
        let mut code_ranges: Vec<(u64, u64)> = code_ranges.into_iter().collect();
        code_ranges.sort_unstable();
        // The largest end among each range and the ranges before it.
        let mut largest = 0;
        let ends: Vec<u64> = code_ranges
            .iter()
            .map(|(_, end)| {
                largest = largest.max(*end);
                largest
            })
            .collect();
        let reach = kept
            .iter()
            .map(|(address, size, _)| {
                if *size != 0 {
                    return 0;
                }
                code_ranges
                    .partition_point(|range| range.0 <= *address)
                    .checked_sub(1)
                    .map_or(0, |last| ends[last])
            })
            .collect();
        Self {
            symbols: kept,
            aliases,
            reach,
            by_name: std::sync::OnceLock::new(),
        }
    }

    /// The name at `position` of the by-name order, and its address.
    fn named(&self, position: u32) -> Option<(u64, &str)> {
        let position = position as usize;
        match self.symbols.get(position) {
            Some((address, _, name)) => Some((*address, name.as_str())),
            None => self
                .aliases
                .get(position - self.symbols.len())
                .map(|(address, name)| (*address, name.as_str())),
        }
    }

    /// Whether a symbol called `name` starts at `start`: `None` when
    /// the index has no symbol of that name at all, `Some(false)` when
    /// it has one or more and none of them starts there. Every name of
    /// an address counts, not only the one `lookup` gives.
    pub fn name_starts_at(&self, name: &str, start: u64) -> Option<bool> {
        use std::hash::BuildHasher;
        let by_name = self.by_name.get_or_init(|| {
            let hasher = std::collections::hash_map::RandomState::new();
            let names = self
                .symbols
                .iter()
                .map(|(_, _, name)| name.as_str())
                .chain(self.aliases.iter().map(|(_, name)| name.as_str()));
            let mut order: Vec<(u64, u32)> = names
                .take(u32::MAX as usize)
                .enumerate()
                .map(|(position, name)| (hasher.hash_one(name), position as u32))
                .collect();
            order.sort_unstable();
            ByName { hasher, order }
        });
        let hash = by_name.hasher.hash_one(name);
        let first = by_name.order.partition_point(|(other, _)| *other < hash);
        let run = &by_name.order[first..];
        let run = &run[..run.partition_point(|(other, _)| *other == hash)];
        // A file can give one name to every symbol it has, so the
        // entries of one name are not walked. They are in order of
        // position, which is the order of address among `symbols` and
        // again among `aliases`: the address is searched in each.
        let aliases =
            run.partition_point(|(_, position)| (*position as usize) < self.symbols.len());
        for part in [&run[..aliases], &run[aliases..]] {
            let at = part.partition_point(|(_, position)| {
                self.named(*position)
                    .is_some_and(|(address, _)| address < start)
            });
            // More than one entry at an address has this hash only when
            // two names have the same hash.
            for (_, position) in &part[at..] {
                match self.named(*position) {
                    Some((address, other)) if address == start => {
                        if other == name {
                            return Some(true);
                        }
                    }
                    _ => break,
                }
            }
        }
        // Not at `start`: whether the name is there at all. Entries of
        // another name with the same hash come first only by chance,
        // and a few are looked at.
        run.iter()
            .take(NAME_SEARCH)
            .any(|(_, position)| {
                self.named(*position)
                    .is_some_and(|(_, other)| other == name)
            })
            .then_some(false)
    }

    pub fn len(&self) -> usize {
        self.symbols.len()
    }

    pub fn is_empty(&self) -> bool {
        self.symbols.is_empty()
    }

    /// (address, name) of every symbol, by address.
    pub fn entries(&self) -> impl Iterator<Item = (u64, &str)> + '_ {
        self.symbols
            .iter()
            .map(|(address, _, name)| (*address, name.as_str()))
    }

    /// The symbol that holds `static_address`.
    ///
    /// A symbol with a size holds the addresses inside that size; where
    /// symbols nest, the innermost one that holds the address wins. A
    /// symbol of unknown size holds the addresses up to the next symbol,
    /// inside its own code range only.
    pub fn lookup(&self, static_address: u64) -> Option<SymbolHit> {
        self.lookup_name(static_address)
            .map(|(name, address, offset)| SymbolHit {
                name: name.to_string(),
                address,
                offset,
            })
    }

    /// As `lookup`, without copying the name: (name, address, offset).
    pub fn lookup_name(&self, static_address: u64) -> Option<(&str, u64, u64)> {
        let nearest = self
            .symbols
            .partition_point(|symbol| symbol.0 <= static_address)
            .checked_sub(1)?;
        let hit = |index: usize| {
            let (address, _, name) = &self.symbols[index];
            (name.as_str(), *address, static_address - address)
        };
        let (_, size, _) = &self.symbols[nearest];
        if *size == 0 && static_address < self.reach[nearest] {
            return Some(hit(nearest));
        }
        let lowest = nearest.saturating_sub(NESTING_SEARCH);
        (lowest..=nearest)
            .rev()
            .find(|index| {
                let (address, size, _) = &self.symbols[*index];
                static_address - address < *size
            })
            .map(hit)
    }
}

/// ELF files written by the tests.
#[cfg(test)]
pub(crate) mod test_files {
    /// One symbol: offset of its name in the string table, address,
    /// size.
    pub(crate) type Symbol = (u32, u64, u64);

    pub(crate) const CODE_ADDRESS: u64 = 0x1000;

    /// One section header: name, type, flags, address, offset, size,
    /// link, info, alignment, entry size.
    type SectionRow = (u32, u32, u64, u64, usize, usize, u32, u32, u64, u64);

    /// A little-endian ELF64 shared object for x86_64 with one
    /// executable segment of `code_size` bytes at `CODE_ADDRESS`, and,
    /// with `sections`, a `.text` section over it and a symbol table of
    /// function symbols in it.
    pub(crate) fn shared_object(
        code_size: u64,
        strings: &[u8],
        symbols: &[Symbol],
        sections: bool,
    ) -> Vec<u8> {
        let code_offset = 0x1000_usize;
        let mut file = vec![0_u8; code_offset];
        file.extend(std::iter::repeat_n(0xcc_u8, code_size as usize));

        let symbols_offset = file.len();
        file.extend([0_u8; 24]);
        for (name, address, size) in symbols {
            file.extend(name.to_le_bytes());
            // A global function in section 1.
            file.extend([0x12, 0]);
            file.extend(1_u16.to_le_bytes());
            file.extend(address.to_le_bytes());
            file.extend(size.to_le_bytes());
        }
        let symbols_size = file.len() - symbols_offset;
        let strings_offset = file.len();
        file.extend(strings);
        let names = b"\0.text\0.symtab\0.strtab\0.shstrtab\0";
        let names_offset = file.len();
        file.extend(names);
        while !file.len().is_multiple_of(8) {
            file.push(0);
        }

        let headers_offset = file.len();
        let table: [SectionRow; 5] = [
            (0, 0, 0, 0, 0, 0, 0, 0, 0, 0),
            (
                1,
                1,
                6,
                CODE_ADDRESS,
                code_offset,
                code_size as usize,
                0,
                0,
                16,
                0,
            ),
            (7, 2, 0, 0, symbols_offset, symbols_size, 3, 1, 8, 24),
            (15, 3, 0, 0, strings_offset, strings.len(), 0, 0, 1, 0),
            (23, 3, 0, 0, names_offset, names.len(), 0, 0, 1, 0),
        ];
        if sections {
            for (name, kind, flags, address, offset, size, link, info, align, entry) in table {
                file.extend(name.to_le_bytes());
                file.extend(kind.to_le_bytes());
                file.extend(flags.to_le_bytes());
                file.extend(address.to_le_bytes());
                file.extend((offset as u64).to_le_bytes());
                file.extend((size as u64).to_le_bytes());
                file.extend(link.to_le_bytes());
                file.extend(info.to_le_bytes());
                file.extend(align.to_le_bytes());
                file.extend(entry.to_le_bytes());
            }
        }

        let mut header = Vec::new();
        header.extend(b"\x7fELF");
        // 64-bit, little-endian, version 1.
        header.extend([2, 1, 1, 0]);
        header.extend([0_u8; 8]);
        header.extend(3_u16.to_le_bytes()); // a shared object
        header.extend(62_u16.to_le_bytes()); // x86_64
        header.extend(1_u32.to_le_bytes());
        header.extend(CODE_ADDRESS.to_le_bytes()); // entry point
        header.extend(64_u64.to_le_bytes()); // program headers
        header.extend((if sections { headers_offset as u64 } else { 0 }).to_le_bytes());
        header.extend(0_u32.to_le_bytes());
        header.extend(64_u16.to_le_bytes());
        header.extend(56_u16.to_le_bytes());
        header.extend(1_u16.to_le_bytes());
        header.extend((if sections { 64_u16 } else { 0 }).to_le_bytes());
        header.extend((if sections { 5_u16 } else { 0 }).to_le_bytes());
        header.extend((if sections { 4_u16 } else { 0 }).to_le_bytes());
        // One loadable segment, readable and executable.
        header.extend(1_u32.to_le_bytes());
        header.extend(5_u32.to_le_bytes());
        header.extend((code_offset as u64).to_le_bytes());
        header.extend(CODE_ADDRESS.to_le_bytes());
        header.extend(CODE_ADDRESS.to_le_bytes());
        header.extend(code_size.to_le_bytes());
        header.extend(code_size.to_le_bytes());
        header.extend(0x1000_u64.to_le_bytes());
        file[..header.len()].copy_from_slice(&header);
        file
    }

    /// A file with `count` functions, one byte each, named `f0`, `f1`
    /// and so on. Returns the file and the bytes its names take.
    pub(crate) fn with_functions(count: u64) -> (Vec<u8>, u64) {
        let mut strings = vec![0_u8];
        let mut symbols = Vec::new();
        for index in 0..count {
            symbols.push((strings.len() as u32, CODE_ADDRESS + index, 1));
            strings.extend(format!("f{index}").bytes());
            strings.push(0);
        }
        let names = strings.len() as u64 - 1 - count;
        (shared_object(count, &strings, &symbols, true), names)
    }

    /// A small file whose symbol table costs far more than the file:
    /// `count` functions that all take one name of `name_size` bytes.
    pub(crate) fn with_one_name_for_all(count: u64, name_size: usize) -> Vec<u8> {
        let mut strings = vec![0_u8];
        strings.extend(std::iter::repeat_n(b'a', name_size));
        strings.push(0);
        let symbols: Vec<Symbol> = (0..count)
            .map(|index| (1, CODE_ADDRESS + index, 1))
            .collect();
        shared_object(count, &strings, &symbols, true)
    }
}

#[cfg(test)]
mod tests {
    use super::test_files::{CODE_ADDRESS, shared_object, with_functions, with_one_name_for_all};
    use super::{SymbolIndex, module_layout, read_module};

    #[test]
    fn the_functions_of_a_file_are_read_with_what_their_index_takes() {
        let (file, names) = with_functions(100);
        let parts = read_module(&file, u64::MAX).expect("an image");
        assert_eq!(parts.layout.segments.len(), 1);
        let segment = parts.layout.segments[0];
        assert_eq!(
            (
                segment.address,
                segment.file_offset,
                segment.file_size,
                segment.executable
            ),
            (CODE_ADDRESS, 0x1000, 100, true)
        );
        assert_eq!(parts.symbols.len(), 100);
        assert_eq!(
            parts
                .symbols
                .lookup(CODE_ADDRESS + 42)
                .expect("a symbol")
                .name,
            "f42"
        );
        assert_eq!(parts.note, None);
        // 48 bytes for each entry, and its name.
        assert_eq!(parts.index_bytes, 100 * 48 + names);
    }

    #[test]
    fn symbols_that_take_more_than_the_budget_are_left_out_whole() {
        let (file, names) = with_functions(100);
        let cost = 100 * 48 + names;
        assert_eq!(
            read_module(&file, cost).expect("an image").symbols.len(),
            100
        );

        // Half an index would name the wrong function for an address:
        // there is none then.
        let parts = read_module(&file, cost - 1).expect("an image");
        assert!(parts.symbols.is_empty());
        assert_eq!(parts.index_bytes, 0);
        assert_eq!(
            parts.layout.segments.len(),
            1,
            "the segment table is still read"
        );
        let note = parts.note.expect("says why");
        assert!(note.contains("one snapshot"), "{note}");
    }

    #[test]
    fn names_longer_together_than_the_file_are_not_read() {
        // 2000 symbols that share one name of 64 KiB: a file of about
        // 120 KiB whose names would take 128 MiB as separate strings.
        let file = with_one_name_for_all(2000, 64 << 10);
        assert!(file.len() < 128 << 10);
        let parts = read_module(&file, u64::MAX).expect("an image");
        assert!(parts.symbols.is_empty());
        assert_eq!(parts.index_bytes, 0);
        assert_eq!(parts.layout.segments.len(), 1);
        let note = parts.note.expect("says why");
        assert!(note.contains("than the file"), "{note}");
    }

    #[test]
    fn a_file_without_section_headers_gives_its_segments() {
        let parts = read_module(&shared_object(16, b"\0", &[], false), u64::MAX).expect("an image");
        assert_eq!(parts.layout.segments.len(), 1);
        assert!(parts.symbols.is_empty());
        assert_eq!(parts.note, None);
    }

    #[test]
    fn files_this_build_does_not_read_are_refused() {
        let (file, _) = with_functions(1);
        let mut other_machine = file.clone();
        other_machine[18] = 40; // 32-bit ARM
        assert!(read_module(&other_machine, u64::MAX).is_err());
        let mut narrow = file.clone();
        narrow[4] = 1; // 32-bit
        assert!(read_module(&narrow, u64::MAX).is_err());
        let mut big_endian = file.clone();
        big_endian[5] = 2;
        assert!(read_module(&big_endian, u64::MAX).is_err());
        assert!(read_module(&file[..40], u64::MAX).is_err());
        assert!(read_module(b"\x7fELF", u64::MAX).is_err());
    }

    /// The reader agrees with the analysis loader on real files: this
    /// test program, and the C library and the loader it runs with
    /// (dynamic symbols with versions, and no other symbol table when
    /// the system strips them).
    #[cfg(target_os = "linux")]
    #[test]
    fn a_real_file_reads_as_the_analysis_loader_reads_it() {
        let own = std::env::current_exe().expect("test program");
        let own = own.to_str().expect("utf-8 path").to_string();
        let maps = std::fs::read_to_string("/proc/self/maps").expect("own memory map");
        let mut paths = vec![own.clone()];
        for line in maps.lines() {
            let Some(path) = line.split_whitespace().nth(5) else {
                continue;
            };
            let name = path.rsplit('/').next().unwrap_or(path);
            if path.starts_with('/')
                && (name.starts_with("libc.so") || name.starts_with("ld-linux"))
                && !paths.iter().any(|known| known == path)
            {
                paths.push(path.to_string());
            }
        }
        assert!(paths.len() >= 2, "no C library in {maps}");

        for path in paths {
            let bytes = std::fs::read(&path).expect("read");
            let parts =
                read_module(&bytes, u64::MAX).unwrap_or_else(|error| panic!("{path}: {error}"));
            let image = damsel_elf::load(&path).expect("loads");

            assert_eq!(parts.layout, module_layout(&image), "{path}");
            assert_eq!(parts.build_id, image.build_id, "{path}");
            assert_eq!(parts.note, None, "{path}");
            let index = SymbolIndex::from_elf(&image);
            assert_eq!(parts.symbols.len(), index.len(), "{path}");
            assert!(parts.symbols.len() > 10, "{path}: {}", parts.symbols.len());
            if path == own {
                assert!(parts.symbols.len() > 1000, "{}", parts.symbols.len());
            }
            for symbol in image.text_symbols() {
                for address in [
                    symbol.address,
                    symbol.address + symbol.size.saturating_sub(1),
                ] {
                    assert_eq!(
                        parts.symbols.lookup(address),
                        index.lookup(address),
                        "{path} at {address:#x}"
                    );
                }
            }
        }
    }
}
