//! Mach-O import and export lists read from the dynamic symbol table.
//!
//! object 0.40 moved `File::imports` to the bind tables and `File::exports` to
//! the export trie. Damsel's analysis output was built on the symbol table, so
//! these readers keep that source: the undefined symbols in the dysymtab range
//! for imports, and the external defined symbols for exports. The walk is the
//! one object 0.39 made, so the lists, and every annotation built from them,
//! stay the same.

use crate::dyld::{FLAT_LOOKUP_DYLIB, MAIN_EXECUTABLE_DYLIB, SELF_DYLIB};
use object::macho;
use object::read::macho::{MachHeader, MachOFile, Nlist};
use object::{ReadRef, SymbolIndex};

// The special two-level library ordinals of an undefined symbol (the
// reserved constants of `macho::SymbolLibrary`).
pub(crate) const SELF_LIBRARY_ORDINAL: u8 = macho::SELF_LIBRARY_ORDINAL.0;
pub(crate) const DYNAMIC_LOOKUP_ORDINAL: u8 = macho::DYNAMIC_LOOKUP_ORDINAL.0;
pub(crate) const EXECUTABLE_ORDINAL: u8 = macho::EXECUTABLE_ORDINAL.0;
/// With this many libraries linked, 0xfe is ambiguous: the 254th library or
/// dynamic lookup.
pub(crate) const AMBIGUOUS_LIBRARY_COUNT: usize = 254;

/// An import read from the symbol table.
pub(crate) struct SymbolImport<'data> {
    library: &'data [u8],
    name: &'data [u8],
    ambiguous_lookup: bool,
}

impl<'data> SymbolImport<'data> {
    pub(crate) fn library(&self) -> &'data [u8] {
        self.library
    }

    pub(crate) fn name(&self) -> &'data [u8] {
        self.name
    }

    /// True when the ordinal is 0xfe and 254 or more libraries are linked:
    /// `library` is then the 254th library, and the bind rows of the symbol
    /// may name dynamic lookup instead.
    pub(crate) fn ambiguous_lookup(&self) -> bool {
        self.ambiguous_lookup
    }
}

/// An export read from the symbol table.
pub(crate) struct SymbolExport<'data> {
    name: &'data [u8],
    address: u64,
}

impl<'data> SymbolExport<'data> {
    pub(crate) fn name(&self) -> &'data [u8] {
        self.name
    }

    pub(crate) fn address(&self) -> u64 {
        self.address
    }
}

/// Imports of a Mach-O image. Errors carry the text object gave them.
pub(crate) fn imports_of_file<'data>(
    file: &object::File<'data>,
) -> Result<Vec<SymbolImport<'data>>, String> {
    match file {
        object::File::MachO64(macho) => imports(macho),
        object::File::MachO32(macho) => imports(macho),
        _ => Err("not a Mach-O image".to_string()),
    }
}

/// Exports of a Mach-O image. Errors carry the text object gave them.
pub(crate) fn exports_of_file<'data>(
    file: &object::File<'data>,
) -> Result<Vec<SymbolExport<'data>>, String> {
    match file {
        object::File::MachO64(macho) => exports(macho),
        object::File::MachO32(macho) => exports(macho),
        _ => Err("not a Mach-O image".to_string()),
    }
}

fn imports<'data, Mach, R>(
    file: &MachOFile<'data, Mach, R>,
) -> Result<Vec<SymbolImport<'data>>, String>
where
    Mach: MachHeader,
    R: ReadRef<'data>,
{
    let endian = file.endian();
    let twolevel = file.macho_header().flags(endian).0 & macho::MH_TWOLEVEL.0 != 0;
    let mut libraries: Vec<&'data [u8]> = Vec::new();
    if twolevel {
        libraries.push(&[]);
    }
    let mut dysymtab = None;
    let mut commands = file
        .macho_load_commands()
        .map_err(|error| error.to_string())?;
    while let Some(command) = commands.next().map_err(|error| error.to_string())? {
        if let Some(command) = command.dysymtab().map_err(|error| error.to_string())? {
            dysymtab = Some(command);
        }
        let dylib = if twolevel {
            command.dylib().map_err(|error| error.to_string())?
        } else {
            None
        };
        if let Some(dylib) = dylib {
            libraries.push(
                command
                    .string(endian, dylib.dylib.name)
                    .map_err(|error| error.to_string())?,
            );
        }
    }

    let mut imports = Vec::new();
    if let Some(dysymtab) = dysymtab {
        let symbols = file.macho_symbol_table();
        let strings = symbols.strings();
        let index = dysymtab.iundefsym.get(endian) as usize;
        let number = dysymtab.nundefsym.get(endian) as usize;
        for i in index..(index.wrapping_add(number)) {
            let symbol = symbols
                .symbol(SymbolIndex(i))
                .map_err(|error| error.to_string())?;
            let name = symbol
                .name(endian, strings)
                .map_err(|error| error.to_string())?;
            let mut ambiguous_lookup = false;
            let library = if twolevel {
                // The special ordinals name no entry of `libraries`; they
                // get the names the bind readers give them.
                match symbol.library_ordinal(endian).0 {
                    SELF_LIBRARY_ORDINAL => SELF_DYLIB.as_bytes(),
                    // 0xfe is dynamic lookup, unless 254 libraries are linked
                    // (`libraries` has a leading slot): then it is read as
                    // the 254th library and flagged, and the bind rows may
                    // overrule it.
                    DYNAMIC_LOOKUP_ORDINAL if libraries.len() <= AMBIGUOUS_LIBRARY_COUNT => {
                        FLAT_LOOKUP_DYLIB.as_bytes()
                    }
                    DYNAMIC_LOOKUP_ORDINAL => {
                        ambiguous_lookup = true;
                        libraries[usize::from(DYNAMIC_LOOKUP_ORDINAL)]
                    }
                    EXECUTABLE_ORDINAL => MAIN_EXECUTABLE_DYLIB.as_bytes(),
                    ordinal => libraries
                        .get(usize::from(ordinal))
                        .copied()
                        .ok_or_else(|| "Invalid Mach-O symbol library ordinal".to_string())?,
                }
            } else {
                &[]
            };
            imports.push(SymbolImport {
                library,
                name,
                ambiguous_lookup,
            });
        }
    }
    Ok(imports)
}

fn exports<'data, Mach, R>(
    file: &MachOFile<'data, Mach, R>,
) -> Result<Vec<SymbolExport<'data>>, String>
where
    Mach: MachHeader,
    R: ReadRef<'data>,
{
    let endian = file.endian();
    let mut dysymtab = None;
    let mut commands = file
        .macho_load_commands()
        .map_err(|error| error.to_string())?;
    while let Some(command) = commands.next().map_err(|error| error.to_string())? {
        if let Some(command) = command.dysymtab().map_err(|error| error.to_string())? {
            dysymtab = Some(command);
            break;
        }
    }

    let mut exports = Vec::new();
    if let Some(dysymtab) = dysymtab {
        let symbols = file.macho_symbol_table();
        let strings = symbols.strings();
        let index = dysymtab.iextdefsym.get(endian) as usize;
        let number = dysymtab.nextdefsym.get(endian) as usize;
        for i in index..(index.wrapping_add(number)) {
            let symbol = symbols
                .symbol(SymbolIndex(i))
                .map_err(|error| error.to_string())?;
            let name = symbol
                .name(endian, strings)
                .map_err(|error| error.to_string())?;
            let address = symbol.n_value(endian).into();
            exports.push(SymbolExport { name, address });
        }
    }
    Ok(exports)
}
