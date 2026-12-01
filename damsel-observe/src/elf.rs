//! Adapter for `damsel-elf`: segment table and code symbols of an image.

use crate::resolve::{LoadSegment, ModuleLayout};
use damsel_elf::ElfImage;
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

/// Read the segment table, the build id and the code symbols from the
/// bytes of a file that the observed process chose.
///
/// `index_budget` is the most the symbol index may take, in bytes.
pub(crate) fn read_module(bytes: &[u8], index_budget: u64) -> Result<ModuleParts, String> {
    let _ = index_budget;
    let image = damsel_elf::load_bytes(None, bytes.to_vec()).map_err(|error| error.to_string())?;
    Ok(ModuleParts {
        layout: module_layout(&image),
        symbols: SymbolIndex::from_elf(&image),
        build_id: image.build_id.clone(),
        note: None,
        index_bytes: 0,
    })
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
    /// (start, end) of the ranges that hold code, sorted by start.
    code_ranges: Vec<(u64, u64)>,
}

/// How many symbols below an address are searched for one that is wide
/// enough to hold it. Symbols nest rarely and not deeply.
const NESTING_SEARCH: usize = 32;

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
                .map(|section| (section.address, section.address.saturating_add(section.size))),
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
        symbols.dedup_by_key(|symbol| symbol.0);
        let mut code_ranges: Vec<(u64, u64)> = code_ranges.into_iter().collect();
        code_ranges.sort_unstable();
        Self {
            symbols,
            code_ranges,
        }
    }

    pub fn len(&self) -> usize {
        self.symbols.len()
    }

    pub fn is_empty(&self) -> bool {
        self.symbols.is_empty()
    }

    /// The symbol that holds `static_address`.
    ///
    /// A symbol with a size holds the addresses inside that size; where
    /// symbols nest, the innermost one that holds the address wins. A
    /// symbol of unknown size holds the addresses up to the next symbol,
    /// inside its own code range only.
    pub fn lookup(&self, static_address: u64) -> Option<SymbolHit> {
        let nearest = self
            .symbols
            .partition_point(|symbol| symbol.0 <= static_address)
            .checked_sub(1)?;
        let hit = |index: usize| {
            let (address, _, name) = &self.symbols[index];
            SymbolHit {
                name: name.clone(),
                address: *address,
                offset: static_address - address,
            }
        };
        let (address, size, _) = &self.symbols[nearest];
        if *size == 0 && self.in_one_code_range(*address, static_address) {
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

    fn in_one_code_range(&self, symbol: u64, address: u64) -> bool {
        self.code_ranges
            .iter()
            .any(|(start, end)| symbol >= *start && address >= *start && address < *end)
    }
}

/// ELF files written by the tests.
#[cfg(test)]
pub(crate) mod test_files {
    /// One symbol: offset of its name in the string table, address,
    /// size.
    pub(crate) type Symbol = (u32, u64, u64);

    pub(crate) const CODE_ADDRESS: u64 = 0x1000;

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
        // name, type, flags, address, offset, size, link, info, align,
        // entry size
        let table: [(u32, u32, u64, u64, usize, usize, u32, u32, u64, u64); 5] = [
            (0, 0, 0, 0, 0, 0, 0, 0, 0, 0),
            (1, 1, 6, CODE_ADDRESS, code_offset, code_size as usize, 0, 0, 16, 0),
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
        let symbols: Vec<Symbol> = (0..count).map(|index| (1, CODE_ADDRESS + index, 1)).collect();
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
            (segment.address, segment.file_offset, segment.file_size, segment.executable),
            (CODE_ADDRESS, 0x1000, 100, true)
        );
        assert_eq!(parts.symbols.len(), 100);
        assert_eq!(parts.symbols.lookup(CODE_ADDRESS + 42).expect("a symbol").name, "f42");
        assert_eq!(parts.note, None);
        // 40 bytes for each entry, and its name.
        assert_eq!(parts.index_bytes, 100 * 40 + names);
    }

    #[test]
    fn symbols_that_take_more_than_the_budget_are_left_out_whole() {
        let (file, names) = with_functions(100);
        let cost = 100 * 40 + names;
        assert_eq!(read_module(&file, cost).expect("an image").symbols.len(), 100);

        // Half an index would name the wrong function for an address:
        // there is none then.
        let parts = read_module(&file, cost - 1).expect("an image");
        assert!(parts.symbols.is_empty());
        assert_eq!(parts.index_bytes, 0);
        assert_eq!(parts.layout.segments.len(), 1, "the segment table is still read");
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

    /// The reader agrees with the analysis loader on a real file: this
    /// test program.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_real_file_reads_as_the_analysis_loader_reads_it() {
        let path = std::env::current_exe().expect("test program");
        let bytes = std::fs::read(&path).expect("read");
        let parts = read_module(&bytes, u64::MAX).expect("an image");
        let image = damsel_elf::load(path.to_str().expect("utf-8 path")).expect("loads");

        assert_eq!(parts.layout, module_layout(&image));
        assert_eq!(parts.build_id, image.build_id);
        let index = SymbolIndex::from_elf(&image);
        assert_eq!(parts.symbols.len(), index.len());
        assert!(parts.symbols.len() > 1000, "{}", parts.symbols.len());
        for symbol in image.text_symbols() {
            for address in [symbol.address, symbol.address + symbol.size.saturating_sub(1)] {
                assert_eq!(
                    parts.symbols.lookup(address),
                    index.lookup(address),
                    "{address:#x}"
                );
            }
        }
    }
}
