//! Adapter for `damsel-elf`: segment table and code symbols of an image.

use crate::resolve::ModuleLayout;
use damsel_elf::ElfImage;
use serde::Serialize;

/// The `PT_LOAD` segments of an ELF image.
pub fn module_layout(image: &ElfImage) -> ModuleLayout {
    let _ = image;
    unimplemented!("module_layout")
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
        let _ = image;
        unimplemented!("SymbolIndex::from_elf")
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
        let _ = static_address;
        unimplemented!("SymbolIndex::lookup")
    }
}
