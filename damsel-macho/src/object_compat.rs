//! Mach-O values as object 0.39 reported them.
//!
//! Object 0.40 and 0.41 derive some Mach-O values differently. A section's
//! kind follows its flags, not its segment and section names. A common
//! symbol has address 0, its value is its size, and it is no longer
//! undefined. Object 0.41 also has no `Common` section kind. The output that
//! damsel records follows 0.39's rules, so the functions here compute those
//! rules from the raw data that 0.41 still exposes. Moving one of them to the
//! 0.41 rules changes output, and that belongs in a change of its own.

use object::macho;
use object::{
    Architecture, Object, ObjectSection, ObjectSymbol, Relocation, RelocationEncoding,
    RelocationFlags, RelocationKind, RelocationTarget, SectionIndex, SymbolFlags, SymbolKind,
};

/// A section's kind as object 0.39 named it. The variant names are the ones
/// that `sections` prints, so they must not change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SectionKind {
    Text,
    ReadOnlyData,
    ReadOnlyString,
    Data,
    UninitializedData,
    Common,
    Tls,
    UninitializedTls,
    TlsVariables,
    Debug,
    Unknown,
}

/// The kind of `section`, by its segment and section names, as object 0.39
/// assigned it. A section whose names are not listed is `Unknown`, whatever
/// its flags say.
pub(crate) fn section_kind<'data, S: ObjectSection<'data>>(section: &S) -> SectionKind {
    let segment = section.segment_name().ok().flatten().unwrap_or_default();
    let name = section.name().unwrap_or_default();
    match (segment, name) {
        ("__TEXT", "__text") => SectionKind::Text,
        ("__TEXT", "__const") => SectionKind::ReadOnlyData,
        ("__TEXT", "__cstring") => SectionKind::ReadOnlyString,
        ("__TEXT", "__literal4" | "__literal8" | "__literal16") => SectionKind::ReadOnlyData,
        ("__TEXT", "__eh_frame" | "__gcc_except_tab") => SectionKind::ReadOnlyData,
        ("__DATA", "__data") => SectionKind::Data,
        ("__DATA", "__const") => SectionKind::ReadOnlyData,
        ("__DATA", "__bss") => SectionKind::UninitializedData,
        ("__DATA", "__common") => SectionKind::Common,
        ("__DATA", "__thread_data") => SectionKind::Tls,
        ("__DATA", "__thread_bss") => SectionKind::UninitializedTls,
        ("__DATA", "__thread_vars") => SectionKind::TlsVariables,
        ("__DWARF", _) => SectionKind::Debug,
        _ => SectionKind::Unknown,
    }
}

/// Whether `symbol` is undefined by its type field alone, as object 0.39
/// read it. Object 0.41 also requires a zero value, so a common symbol,
/// whose value is its size, is undefined here and a definition there.
pub(crate) fn is_undefined<'data, S: ObjectSymbol<'data>>(symbol: &S) -> bool {
    match symbol.flags() {
        SymbolFlags::MachO { n_type, .. } => n_type.0 & macho::N_TYPE == macho::N_UNDF.0,
        _ => symbol.is_undefined(),
    }
}

/// The address of `symbol` as object 0.39 reported it: the symbol's value.
/// Object 0.41 reports a common symbol at address 0 and gives its value as
/// its size, so the value is read back from the size here.
pub(crate) fn address<'data, S: ObjectSymbol<'data>>(symbol: &S) -> u64 {
    if symbol.is_common() {
        symbol.size()
    } else {
        symbol.address()
    }
}

/// Whether `symbol` is global, as object 0.39 read it. Object 0.39 scoped
/// every undefined symbol as unknown, which made it global. Object 0.41
/// scopes a common symbol that is not external as local.
pub(crate) fn is_global<'data, S: ObjectSymbol<'data>>(symbol: &S) -> bool {
    is_undefined(symbol) || symbol.is_global()
}

/// The kind of `symbol`, as object 0.39 derived it from the kind of its
/// section. A symbol without a section is `Unknown`.
pub(crate) fn symbol_kind<'data, F, S>(file: &F, symbol: &S) -> SymbolKind
where
    F: Object<'data>,
    S: ObjectSymbol<'data>,
{
    let Some(section) = symbol
        .section_index()
        .and_then(|index| file.section_by_index(index).ok())
    else {
        return SymbolKind::Unknown;
    };
    // The label heuristic that object 0.39 applied before the section kind:
    // LLVM's local section labels are "ltmp" and digits, at the section's
    // address.
    let label = symbol.name_bytes().is_ok_and(|name| {
        name.len() > 4
            && name.starts_with(b"ltmp")
            && name[4..].iter().all(|byte| byte.is_ascii_digit())
    });
    if label && symbol.is_local() && symbol.address() == section.address() {
        return SymbolKind::Section;
    }
    match section_kind(&section) {
        SectionKind::Text => SymbolKind::Text,
        SectionKind::Data
        | SectionKind::ReadOnlyData
        | SectionKind::ReadOnlyString
        | SectionKind::UninitializedData
        | SectionKind::Common => SymbolKind::Data,
        SectionKind::Tls | SectionKind::UninitializedTls | SectionKind::TlsVariables => {
            SymbolKind::Tls
        }
        SectionKind::Debug | SectionKind::Unknown => SymbolKind::Unknown,
    }
}

/// The kind and encoding of a Mach-O relocation as object 0.39 gave them.
/// Object 0.41 also names a PC-relative `ARM64_RELOC_POINTER_TO_GOT` in an
/// arm64 file, which 0.39 left unknown.
pub(crate) fn relocation_kind_and_encoding<'data, F: Object<'data>>(
    file: &F,
    relocation: &Relocation,
) -> (RelocationKind, RelocationEncoding) {
    let pointer_to_got = file.architecture() == Architecture::Aarch64
        && matches!(
            relocation.flags(),
            RelocationFlags::MachO { r_type, r_pcrel: true, .. }
                if r_type == macho::ARM64_RELOC_POINTER_TO_GOT
        );
    if pointer_to_got {
        (RelocationKind::Unknown, RelocationEncoding::Unknown)
    } else {
        (relocation.kind(), relocation.encoding())
    }
}

/// The target of a Mach-O relocation as object 0.39 gave it. Object 0.41 names
/// a non-extern relocation whose symbol number is `R_ABS` (zero) absolute. 0.39
/// named that section 0, and `relocs` prints the section index.
pub(crate) fn relocation_target(relocation: &Relocation) -> RelocationTarget {
    match relocation.target() {
        RelocationTarget::Absolute => RelocationTarget::Section(SectionIndex(0)),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use object::read::macho::{MachHeader as _, Section as _, Segment as _};

    /// A 64-bit arm64 relocatable object. Its first relocation entry is a
    /// PC-relative `BRANCH26` with an extern symbol.
    const OBJECT: &[u8] = include_bytes!("../../fixtures/bin/hello-dwarf.o");

    /// The file offset of the first relocation entry in `bytes`, found through
    /// the section headers, and the entry's second word (type and flag bits).
    fn first_entry(bytes: &[u8]) -> (usize, u32) {
        let object::File::MachO64(file) = object::File::parse(bytes).unwrap() else {
            panic!("the fixture is a 64-bit Mach-O file");
        };
        let endian = file.endian();
        let mut commands = file.macho_header().load_commands(endian, bytes, 0).unwrap();
        while let Some(command) = commands.next().unwrap() {
            if let Some((segment, data)) = command.segment_64().unwrap() {
                for section in segment.sections(endian, data).unwrap() {
                    if section.nreloc(endian) > 0 {
                        let offset = section.reloff(endian) as usize;
                        let word =
                            u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap());
                        return (offset, word);
                    }
                }
            }
        }
        panic!("the fixture has no relocation entry");
    }

    /// The fixture with its first relocation entry's second word rewritten.
    fn with_first_entry(edit: impl Fn(u32) -> u32) -> Vec<u8> {
        let mut bytes = OBJECT.to_vec();
        let (offset, word) = first_entry(OBJECT);
        bytes[offset + 4..offset + 8].copy_from_slice(&edit(word).to_le_bytes());
        bytes
    }

    /// The first relocation of the first section that has one.
    fn first_relocation<'data, F: Object<'data>>(file: &F) -> Relocation {
        file.sections()
            .find_map(|section| {
                section
                    .relocations()
                    .next()
                    .map(|(_, relocation)| relocation)
            })
            .unwrap()
    }

    #[test]
    fn branch26_keeps_object_0_39_kind_and_encoding() {
        // The fixture's first entry is a PC-relative BRANCH26. Object 0.39 gave it
        // a PLT-relative kind with the AArch64 call encoding, and so does this path.
        let file = object::File::parse(OBJECT).unwrap();
        let relocation = first_relocation(&file);
        assert_eq!(
            relocation_kind_and_encoding(&file, &relocation),
            (RelocationKind::PltRelative, RelocationEncoding::AArch64Call)
        );
    }

    #[test]
    fn pointer_to_got_stays_unknown_as_in_object_0_39() {
        // Type 7 is ARM64_RELOC_POINTER_TO_GOT. The entry keeps its PC-relative bit.
        let bytes = with_first_entry(|word| (word & !(0xf << 28)) | (7 << 28));
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let relocation = first_relocation(&file);
        assert_eq!(
            relocation_kind_and_encoding(&file, &relocation),
            (RelocationKind::Unknown, RelocationEncoding::Unknown)
        );
    }

    #[test]
    fn non_extern_symbol_zero_stays_section_zero_as_in_object_0_39() {
        // Clears the extern bit (27) and the symbol number (bits 0 to 23).
        let bytes = with_first_entry(|word| word & !((1 << 24) - 1) & !(1 << 27));
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let relocation = first_relocation(&file);
        assert_eq!(relocation.target(), RelocationTarget::Absolute);
        assert!(matches!(
            relocation_target(&relocation),
            RelocationTarget::Section(SectionIndex(0))
        ));
    }

    /// The fixture with the value of its first undefined external symbol set to
    /// `value`. Object 0.41 reads such a symbol as a common symbol, whose value is
    /// its size. Returns the bytes and the symbol's index.
    fn with_common_symbol(value: u64) -> (Vec<u8>, usize) {
        let file = object::File::parse(OBJECT).unwrap();
        let index = file
            .symbols()
            .find(|symbol| symbol.is_undefined() && symbol.is_global())
            .unwrap()
            .index()
            .0;
        let object::File::MachO64(macho) = &file else {
            panic!("the fixture is a 64-bit Mach-O file");
        };
        let endian = macho.endian();
        let mut commands = macho
            .macho_header()
            .load_commands(endian, OBJECT, 0)
            .unwrap();
        let symtab = loop {
            let command = commands.next().unwrap().expect("the fixture has LC_SYMTAB");
            if let Some(symtab) = command.symtab().unwrap() {
                break symtab;
            }
        };
        // A 64-bit symbol table entry is 16 bytes, and its value is at offset 8.
        let at = symtab.symoff.get(endian) as usize + index * 16 + 8;
        let mut bytes = OBJECT.to_vec();
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        (bytes, index)
    }

    #[test]
    fn common_symbol_keeps_object_0_39_address_undefined_and_global() {
        let (bytes, index) = with_common_symbol(0x10);
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let symbol = file.symbol_by_index(object::SymbolIndex(index)).unwrap();
        // Object 0.41 reports the common symbol at address 0, with its value as size.
        assert_eq!(symbol.address(), 0);
        assert_eq!(address(&symbol), 0x10);
        assert!(is_undefined(&symbol));
        assert!(is_global(&symbol));
    }
}
