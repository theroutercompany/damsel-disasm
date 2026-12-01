//! Adapter for `damsel-elf`: segment table and code symbols of an image.

use crate::resolve::{LoadSegment, ModuleLayout};
use damsel_elf::ElfImage;
use serde::Serialize;

/// The `PT_LOAD` segments of an ELF image.
pub fn module_layout(image: &ElfImage) -> ModuleLayout {
    ModuleLayout {
        segments: image
            .segments
            .iter()
            .filter(|segment| segment.kind == "load")
            .map(|segment| LoadSegment {
                address: segment.address,
                file_offset: segment.file_offset,
                file_size: segment.size,
                executable: segment.executable,
            })
            .collect(),
    }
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
    /// (address, size, name), sorted by address.
    symbols: Vec<(u64, u64, String)>,
}

impl SymbolIndex {
    /// Index the defined code symbols of `image`.
    pub fn from_elf(image: &ElfImage) -> Self {
        let mut symbols: Vec<(u64, u64, String)> = image
            .text_symbols()
            .into_iter()
            .filter(|symbol| !symbol.name.is_empty())
            .map(|symbol| (symbol.address, symbol.size, symbol.name.clone()))
            .collect();
        // One entry per address: the widest symbol, then the first name.
        symbols.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
        symbols.dedup_by_key(|symbol| symbol.0);
        Self { symbols }
    }

    /// Index named address ranges from any source. `entries` are
    /// (address, size, name), size 0 for a symbol of unknown size.
    /// `code_ranges` are the (start, end) ranges that hold code.
    pub fn from_entries(
        entries: impl IntoIterator<Item = (u64, u64, String)>,
        code_ranges: impl IntoIterator<Item = (u64, u64)>,
    ) -> Self {
        let _ = code_ranges.into_iter().count();
        let mut symbols: Vec<(u64, u64, String)> = entries.into_iter().collect();
        symbols.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
        symbols.dedup_by_key(|symbol| symbol.0);
        Self { symbols }
    }

    pub fn len(&self) -> usize {
        self.symbols.len()
    }

    pub fn is_empty(&self) -> bool {
        self.symbols.is_empty()
    }

    /// The symbol that holds `static_address`: the nearest symbol at or
    /// below it, unless that symbol has a size and the address lies
    /// past its end.
    pub fn lookup(&self, static_address: u64) -> Option<SymbolHit> {
        let index = self
            .symbols
            .partition_point(|symbol| symbol.0 <= static_address)
            .checked_sub(1)?;
        let (address, size, name) = &self.symbols[index];
        let offset = static_address - address;
        if *size > 0 && offset >= *size {
            return None;
        }
        Some(SymbolHit {
            name: name.clone(),
            address: *address,
            offset,
        })
    }
}
