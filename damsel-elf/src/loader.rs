//! ELF64 loader (Wave 5B.1): `object` crate typed ELF backend, own model
//! types. Typed failure taxonomy mirrors the Mach-O loader discipline.
//!
//! v1 scope: ELF64 little-endian (ELFDATA2LSB), ET_EXEC/ET_DYN, and
//! ET_REL object files. Big-endian and ELF32 are typed rejections. The
//! segment-only `PT_DYNAMIC` walker for section-header-stripped binaries
//! lands with the `elf-nosections` fixture unit (Research Sources §0
//! Round 3).
//!
//! An object file (ET_REL) is not linked, so its sections have no
//! addresses: the loader lays them out one after another from 0x1000 as a
//! linker would, gives the undefined symbols its relocations name a slot
//! after them, and applies the call and PC-relative relocations to the
//! bytes the analysis reads. `crate::object_file` has the rules.

use crate::image::{
    ElfBinding, ElfDynamicEntry, ElfExternal, ElfImage, ElfSection, ElfSegment, ElfSymbol,
    ElfSymbolType, ElfVisibility,
};
use crate::object_file::ObjectLayout;
use damsel_core::Architecture;
use object::elf::FileHeader64;
use object::read::elf::{ElfFile, FileHeader, ProgramHeader, Sym as _};
use object::{Endianness, Object, ObjectSection, ObjectSymbol};
use std::path::Path;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, ElfError>;

#[derive(Debug, Error)]
pub enum ElfError {
    #[error("input is not an ELF file (magic mismatch): {0}")]
    NotAnElf(String),
    #[error("unsupported ELF layout: {0}")]
    UnsupportedLayout(String),
    #[error("malformed ELF payload: {0}")]
    Malformed(String),
    #[error("io error reading ELF: {0}")]
    Io(#[from] std::io::Error),
}

pub(crate) type Header = FileHeader64<Endianness>;

pub fn load<P: AsRef<Path>>(path: P) -> Result<ElfImage> {
    let bytes = std::fs::read(path.as_ref())?;
    let label = path
        .as_ref()
        .file_name()
        .map(|n| n.to_string_lossy().into_owned());
    load_bytes(label, bytes)
}

pub fn load_bytes(label: Option<String>, bytes: Vec<u8>) -> Result<ElfImage> {
    if bytes.len() < 16 || &bytes[0..4] != b"\x7fELF" {
        return Err(ElfError::NotAnElf(
            label.unwrap_or_else(|| "<memory>".to_string()),
        ));
    }
    if bytes.get(4) != Some(&2) {
        return Err(ElfError::UnsupportedLayout(format!(
            "ELF class {} (only ELF64 is supported)",
            bytes.get(4).copied().unwrap_or(0)
        )));
    }
    if bytes.get(5) != Some(&1) {
        return Err(ElfError::UnsupportedLayout(
            "only little-endian ELF64 is supported (ELFDATA2LSB)".to_string(),
        ));
    }

    let header = Header::parse(bytes.as_slice())
        .map_err(|e| ElfError::Malformed(format!("header: {e}")))?;
    let endian = header.endian().map_err(|e| ElfError::Malformed(e.to_string()))?;

    let architecture = map_architecture(header.e_machine(endian))?;
    let is_position_independent = header.e_type(endian) == object::elf::ET_DYN;
    let entry_address = header.e_entry(endian);

    // Hard-stripped binaries (no section headers) take the segment-only
    // PT_DYNAMIC walker (Wave 5B.3) — sections/dynsym tables are absent
    // and `object` cannot fill them (Research Sources §0 Round 3).
    let sectionless = header.e_shoff(endian) == 0 || header.e_shnum(endian) == 0;
    if sectionless {
        let result = build_segment_only(
            label,
            architecture,
            is_position_independent,
            entry_address,
            bytes.as_slice(),
            header,
            endian,
        );
        return result;
    }

    // Object 0.41 reads the section names and the symbol tables' names while it
    // parses, and a dynamic section's names when that section is read. The parser gets
    // a copy in which a string table past the end of the file keeps its names
    // unreadable, as it did under object 0.39.
    let tolerant = crate::string_tables::tolerate_string_tables(bytes.as_slice());
    let file = ElfFile::<Header, _>::parse(tolerant.as_ref())
        .map_err(|e| ElfError::Malformed(e.to_string()))?;

    let mut problems = Vec::new();
    // An object file's sections are laid out here; a linked file's keep
    // the addresses in their headers.
    let relocatable = header.e_type(endian) == object::elf::ET_REL;
    let layout = relocatable.then(|| ObjectLayout::new(&file, &mut problems));
    let section_address = |index: object::SectionIndex, address: u64| match &layout {
        Some(layout) => layout.section_address(index),
        None => address,
    };
    let mut sections = Vec::new();
    let mut section_budget = crate::walker::NameBudget::for_file("section_names", bytes.len());
    for section in file.sections() {
        if section_budget.scan_spent() {
            section_budget.skip();
            continue;
        }
        let Ok(name_bytes) = section.name_bytes() else {
            section_budget.scan_failed();
            continue;
        };
        section_budget.scanned(name_bytes.len() + 1);
        if name_bytes.is_empty() || std::str::from_utf8(name_bytes).is_err() {
            continue;
        }
        let Some(name) = section_budget.text(name_bytes, 1) else { continue };
        let sh_flags = match section.flags() {
            object::SectionFlags::Elf { sh_flags, .. } => sh_flags.0,
            _ => 0,
        };
        let executable = sh_flags & object::elf::SHF_EXECINSTR.0 != 0;
        let allocated = sh_flags & object::elf::SHF_ALLOC.0 != 0;
        let kind = match section.kind() {
            object::SectionKind::Text => "text",
            object::SectionKind::Data => "data",
            object::SectionKind::ReadOnlyData => "rodata",
            object::SectionKind::ReadOnlyDataWithRel => "data_rel_ro",
            object::SectionKind::Debug => "debug",
            _ => "other",
        };
        sections.push(ElfSection {
            name,
            address: section_address(section.index(), section.address()),
            size: section.size(),
            kind: kind.to_string(),
            executable,
            allocated,
            sh_type: file
                .elf_section_table()
                .section(section.index())
                .map_or(0, |header| header.sh_type.get(endian).0),
        });
    }

    // Executable section ranges, computed once: symbols are many, sections
    // few (unnamed sections included, as before).
    let exec_ranges: Vec<(u64, u64)> = file
        .sections()
        .filter(|s| match s.flags() {
            object::SectionFlags::Elf { sh_flags, .. } => {
                sh_flags.0 & object::elf::SHF_EXECINSTR.0 != 0
            }
            _ => false,
        })
        .map(|s| {
            let address = section_address(s.index(), s.address());
            (address, address.saturating_add(s.size()))
        })
        .collect();

    // Symbols: dynamic first (linkage truth), then static symtab.
    // `.gnu.version` names resolve via object's VersionTable when the
    // version sections exist.
    let version_table = file
        .elf_section_table()
        .versions(endian, file.data())
        .ok()
        .flatten();
    let mut symbols = Vec::new();
    // `(name, version)` by `.dynsym` index for relocations; the null symbol
    // and entries that are not listed keep their index with an empty name.
    let mut dynsym_by_index: Vec<(String, Option<String>)> = vec![(String::new(), None)];
    // The undefined symbols of an object file that have a slot.
    let mut externals = Vec::new();
    problems.extend(section_budget.problem());
    let mut budget = crate::walker::NameBudget::for_file("symbol_names", bytes.len());
    for (table, dynamic) in [(file.dynamic_symbols(), true), (file.symbols(), false)] {
        // ObjectSymbol iterators skip the null symbol at table index 0;
        // version indices are table-relative, so shift by one.
        for (symbol_position, symbol) in table.enumerate() {
            let symbol_index = symbol_position + usize::from(dynamic);
            if dynamic {
                dynsym_by_index.push((String::new(), None));
            }
            let defined = !symbol.is_undefined();
            // A symbol of an object file with no place in the layout has
            // address 0: one in a section that is not laid out, and an
            // absolute symbol, whose value is a number and no address.
            // A linked file's symbol keeps its value. Object gives 0 for SHN_COMMON, whose
            // value an object file reads as an alignment, so the raw value is read here.
            let address = match &layout {
                Some(layout) => layout.symbol_address(&symbol, !dynamic).unwrap_or(0),
                None => symbol.elf_symbol().st_value(endian),
            };
            // An undefined symbol of an object file with a slot is an
            // import of the file.
            let external = layout.is_some() && !dynamic && !defined && address != 0;
            // A dynamic symbol's name is kept twice (the by-index table),
            // an external's twice (the list of externals).
            let copies = 1 + usize::from(dynamic) + usize::from(external);
            // Relocations against a symbol left out are left out too.
            let left_out = |table: &mut Vec<(String, Option<String>)>| {
                if dynamic {
                    table[symbol_index].0 = crate::walker::NAME_LEFT_OUT.to_string();
                }
            };
            if budget.scan_spent() {
                budget.skip();
                left_out(&mut dynsym_by_index);
                continue;
            }
            let Ok(name_bytes) = symbol.name_bytes() else {
                budget.scan_failed();
                left_out(&mut dynsym_by_index);
                continue;
            };
            budget.scanned(name_bytes.len() + 1);
            if name_bytes.is_empty() {
                continue;
            }
            let Some(name) = budget.text(name_bytes, copies) else {
                left_out(&mut dynsym_by_index);
                continue;
            };
            let exec = exec_ranges
                .iter()
                .any(|&(start, end)| start <= address && address < end);
            // The default version is a defined symbol's, from a version
            // definition (not a need), with `.gnu.version` bit 15 clear.
            let (version, version_default) = if dynamic {
                version_table
                    .as_ref()
                    .and_then(|table| {
                        let index = table
                            .version_index(endian, object::SymbolIndex(symbol_index));
                        let version = table.version(index.index()).ok().flatten()?;
                        let text = std::str::from_utf8(version.name())
                            .ok()
                            .filter(|name| budget.take(name.len().saturating_mul(2)))?;
                        let default = defined && version.file().is_none() && !index.is_hidden();
                        Some((Some(text.to_string()), default))
                    })
                    .unwrap_or((None, false))
            } else {
                (None, false)
            };
            if dynamic {
                dynsym_by_index[symbol_index] = (name.clone(), version.clone());
            }
            // A defined symbol inside an executable section seeds a function,
            // STT_NOTYPE included (assembly exports), except marker symbols.
            let marker = symbol.elf_symbol().st_type() == object::elf::STT_NOTYPE
                && is_marker_symbol(&name);
            if external {
                externals.push(ElfExternal {
                    name: name.clone(),
                    address,
                    weak: symbol.is_weak(),
                });
            }
            let raw = symbol.elf_symbol();
            symbols.push(ElfSymbol {
                binding: ElfBinding::from_raw(raw.st_bind().0),
                visibility: ElfVisibility::from_raw(raw.st_other().0),
                kind: ElfSymbolType::from_raw(raw.st_type().0),
                absolute: raw.st_shndx(endian) == object::elf::SHN_ABS,
                name,
                address,
                size: symbol.size(),
                defined,
                is_text: defined && exec && !marker,
                dynamic,
                is_import: !defined,
                version,
                version_default,
            });
        }
    }

    // Dynamic entries of interest (typed DynamicTable).
    problems.extend(budget.problem());
    let mut dynamic = Vec::new();
    let mut dynamic_budget = crate::walker::NameBudget::for_file("dynamic_strings", bytes.len());
    let dynamic_table = file
        .elf_dynamic_table()
        .map_err(|e| ElfError::Malformed(format!("dynamic table: {e}")))?;
    for entry in dynamic_table.iter() {
        if entry.tag == object::elf::DT_FLAGS_1 {
            if let Some(text) = crate::walker::flags_1_text(entry.val)
                && let Some(text) = dynamic_budget.text(text.as_bytes(), 1)
            {
                dynamic.push(ElfDynamicEntry::Flags(text));
            }
            continue;
        }
        let wanted = matches!(
            entry.tag,
            object::elf::DT_NEEDED
                | object::elf::DT_SONAME
                | object::elf::DT_RPATH
                | object::elf::DT_RUNPATH
        );
        if !wanted || !entry.is_string() {
            continue;
        }
        if dynamic_budget.scan_spent() {
            dynamic_budget.skip();
            continue;
        }
        let Ok(value_bytes) = entry.string(dynamic_table.strings()) else {
            dynamic_budget.scan_failed();
            continue;
        };
        dynamic_budget.scanned(value_bytes.len() + 1);
        if std::str::from_utf8(value_bytes).is_err() {
            continue;
        }
        let Some(value) = dynamic_budget.text(value_bytes, 1) else { continue };
        match entry.tag {
            object::elf::DT_NEEDED => dynamic.push(ElfDynamicEntry::Needed(value)),
            object::elf::DT_SONAME => dynamic.push(ElfDynamicEntry::Soname(value)),
            object::elf::DT_RPATH => dynamic.push(ElfDynamicEntry::Rpath(value)),
            object::elf::DT_RUNPATH => dynamic.push(ElfDynamicEntry::Runpath(value)),
            _ => {}
        }
    }
    problems.extend(dynamic_budget.problem());
    let soname = dynamic.iter().find_map(|e| match e {
        ElfDynamicEntry::Soname(s) => Some(s.clone()),
        _ => None,
    });

    // Build-id via the Object trait (sections, PT_NOTE fallback).
    // Dynamic relocations: one raw Rela walker for both paths (DT_JMPREL
    // + DT_RELA; exact r_type values, symbol names by table index).
    // One table feeds the segment list, the address map and the dynamic
    // walks. `object` resolves an extended header count (PN_XNUM, the real
    // count in `sh_info` of section 0) and a missing table (`e_phoff` 0).
    let raw_segments = raw_program_headers(header, endian, bytes.as_slice())?;
    let bind_now = crate::walker::dynamic_binds_now(bytes.as_slice(), &raw_segments);
    let segments = segments_from_program_headers(&raw_segments);
    let relocations = crate::walker::walk_relocations(
        bytes.as_slice(),
        &raw_segments,
        architecture,
        &dynsym_by_index,
        &mut problems,
    );
    if !relocatable && let Some(note) = crate::plt::ceiling_problem(&relocations, &sections) {
        problems.push(note);
    }

    // Build-id: section notes first, PT_NOTE fallback (object skips
    // segment notes when sections exist).
    let build_id = file
        .build_id()
        .ok()
        .flatten()
        .map(|desc| desc.iter().map(|b| format!("{b:02x}")).collect())
        .or_else(|| crate::walker::walk_build_id(bytes.as_slice(), &raw_segments));

    // PT_LOAD mapping via raw program headers (single source with the
    // segment-only path); an object file maps its laid-out sections, and
    // the analysis reads its bytes with the relocations applied.
    let (loads, relocated, unapplied, unrelocated) = match &layout {
        Some(layout) => {
            let relocated = layout.relocate(&file, architecture, bytes.as_slice());
            if !relocated.unapplied.is_empty() {
                problems.push(format!(
                    "relocations_unapplied|count={}",
                    relocated.unapplied.len()
                ));
            }
            (
                layout.loads.clone(),
                Some(std::sync::Arc::from(relocated.bytes.into_boxed_slice())),
                relocated.unapplied,
                relocated.none_applied,
            )
        }
        None => {
            let loads = raw_segments
                .iter()
                .filter(|s| s.p_type == object::elf::PT_LOAD)
                .map(|s| (s.p_vaddr, s.p_filesz, s.p_offset))
                .collect();
            (loads, None, Vec::new(), false)
        }
    };
    Ok(ElfImage {
        label,
        data: std::sync::Arc::from(bytes.into_boxed_slice()),
        loads: crate::image::LoadMap::new(loads),
        relocated,
        unapplied,
        unrelocated,
        bind_now,
        plt: Default::default(),
        plt_decoded: Default::default(),
        is_relocatable: relocatable,
        externals,
        architecture,
        is_position_independent,
        entry_address,
        build_id,
        soname,
        segments,
        sections,
        symbols,
        dynamic,
        relocations,
        problems,
    })
}

/// The segment list of an image: one entry per program header, in table
/// order. Both loader paths use it, so the list does not depend on
/// whether the file has section headers.
fn segments_from_program_headers(raw: &[crate::walker::RawSegment]) -> Vec<ElfSegment> {
    raw.iter()
        .map(|segment| {
            let kind = match segment.p_type {
                object::elf::PT_LOAD => "load",
                object::elf::PT_DYNAMIC => "dynamic",
                object::elf::PT_NOTE => "note",
                object::elf::PT_INTERP => "interp",
                object::elf::PT_GNU_EH_FRAME => "eh_frame_hdr",
                object::elf::PT_PHDR => "phdr",
                object::elf::PT_TLS => "tls",
                object::elf::PT_GNU_STACK => "gnu_stack",
                object::elf::PT_GNU_RELRO => "gnu_relro",
                _ => "other",
            };
            ElfSegment {
                kind: kind.to_string(),
                executable: segment.p_flags & 1 != 0,
                writable: segment.p_flags & 2 != 0,
                address: segment.p_vaddr,
                size: segment.p_memsz,
                file_size: segment.p_filesz,
                file_offset: segment.p_offset,
            }
        })
        .collect()
}

/// The program header table, with an extended count (PN_XNUM, the real count
/// in `sh_info` of section 0) resolved and an empty table for `e_phoff` 0.
fn raw_program_headers(
    header: &Header,
    endian: <Header as FileHeader>::Endian,
    bytes: &[u8],
) -> Result<Vec<crate::walker::RawSegment>> {
    Ok(header
        .program_headers(endian, bytes)
        .map_err(|e| ElfError::Malformed(e.to_string()))?
        .iter()
        .map(|ph| crate::walker::RawSegment {
            p_type: ph.p_type(endian),
            p_flags: ph.p_flags(endian).0,
            p_offset: ph.p_offset(endian),
            p_vaddr: ph.p_vaddr(endian),
            p_filesz: ph.p_filesz(endian),
            p_memsz: ph.p_memsz(endian),
        })
        .collect())
}

fn build_segment_only(
    label: Option<String>,
    architecture: Architecture,
    is_position_independent: bool,
    entry_address: u64,
    bytes: &[u8],
    header: &Header,
    endian: <Header as FileHeader>::Endian,
) -> Result<ElfImage> {
    let raw = raw_program_headers(header, endian, bytes)?;

    let segments = segments_from_program_headers(&raw);

    let walked = crate::walker::walk_dynamic(bytes, &raw);
    let (symbols, dynsym_by_index, dynamic, problems) = match walked {
        Some(crate::walker::SegmentOnlyDynamic {
            symbols,
            dynsym_by_index,
            entries,
            problems,
        }) => (symbols, dynsym_by_index, entries, problems),
        None => Default::default(),
    };
    let soname = dynamic.iter().find_map(|e| match e {
        ElfDynamicEntry::Soname(s) => Some(s.clone()),
        _ => None,
    });

    let loads: Vec<(u64, u64, u64)> = raw
        .iter()
        .filter(|s| s.p_type == object::elf::PT_LOAD)
        .map(|s| (s.p_vaddr, s.p_filesz, s.p_offset))
        .collect();
    let mut problems = problems;
    let relocations =
        crate::walker::walk_relocations(bytes, &raw, architecture, &dynsym_by_index, &mut problems);
    Ok(ElfImage {
        label,
        data: std::sync::Arc::from(bytes.to_vec().into_boxed_slice()),
        loads: crate::image::LoadMap::new(loads),
        relocated: None,
        unapplied: Vec::new(),
        unrelocated: false,
        bind_now: crate::walker::dynamic_binds_now(bytes, &raw),
        plt: Default::default(),
        plt_decoded: Default::default(),
        is_relocatable: header.e_type(endian) == object::elf::ET_REL,
        externals: Vec::new(),
        architecture,
        is_position_independent,
        entry_address,
        build_id: crate::walker::walk_build_id(bytes, &raw),
        soname,
        segments,
        sections: Vec::new(),
        symbols,
        dynamic,
        relocations,
        problems,
    })
}

/// Toolchain symbols that label a position, not a function: the AArch64
/// mapping symbols (`$x` code, `$d` data, optionally `$x.<suffix>`).
// ponytail: GNU ld markers (`_end`, `__bss_start`) normally sit outside
// executable sections, so they never reach this check; add them here if a
// binary shows one inside code.
fn is_marker_symbol(name: &str) -> bool {
    let mapping = |prefix: &str| {
        name.strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    };
    mapping("$x") || mapping("$d")
}

fn map_architecture(machine: object::elf::Machine) -> Result<Architecture> {
    match machine {
        object::elf::EM_X86_64 => Ok(Architecture::X86_64),
        object::elf::EM_AARCH64 => Ok(Architecture::Arm64),
        other => Err(ElfError::UnsupportedLayout(format!(
            "unsupported ELF machine type {}",
            other.0
        ))),
    }
}
