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
use object::{Object, ObjectSection, ObjectSymbol, SymbolFlags, SymbolKind};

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
    if let Ok(name) = symbol.name_bytes() {
        if symbol.is_local()
            && name.len() > 4
            && name.starts_with(b"ltmp")
            && name[4..].iter().all(|byte| byte.is_ascii_digit())
            && symbol.address() == section.address()
        {
            return SymbolKind::Section;
        }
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
