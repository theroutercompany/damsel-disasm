//! Adapter for `damsel-elf`: segment table and code symbols of an image.

use crate::resolve::{LoadSegment, ModuleLayout};
use damsel_elf::ElfImage;
use object::Endianness;
use object::elf::{FileHeader64, PF_X, PT_LOAD};
use object::read::elf::{FileHeader, ProgramHeader};
use serde::Serialize;

/// The `PT_LOAD` segments of an ELF image, read from its program
/// header table.
///
/// `ElfImage::segments` is not used: its `size` is the size in memory
/// for a file with section headers, and the resolver needs the size in
/// the file. An image whose program headers do not parse gives an empty
/// table.
pub fn module_layout(image: &ElfImage) -> ModuleLayout {
    ModuleLayout {
        segments: load_segments(image.slice_bytes()).unwrap_or_default(),
    }
}

fn load_segments(data: &[u8]) -> Option<Vec<LoadSegment>> {
    let header = FileHeader64::<Endianness>::parse(data).ok()?;
    let endian = header.endian().ok()?;
    let segments = header
        .program_headers(endian, data)
        .ok()?
        .iter()
        .filter(|program| program.p_type(endian) == PT_LOAD)
        .map(|program| LoadSegment {
            address: program.p_vaddr(endian),
            file_offset: program.p_offset(endian),
            file_size: program.p_filesz(endian),
            executable: program.p_flags(endian) & PF_X != 0,
        })
        .collect();
    Some(segments)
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
