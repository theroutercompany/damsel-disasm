//! ELF64 loader (Wave 5B.1): `object` crate typed ELF backend, own model
//! types. Typed failure taxonomy mirrors the Mach-O loader discipline.
//!
//! v1 scope: ELF64 little-endian (ELFDATA2LSB), ET_EXEC/ET_DYN. Big-endian
//! and ELF32 are typed rejections. The segment-only `PT_DYNAMIC` walker
//! for section-header-stripped binaries lands with the `elf-nosections`
//! fixture unit (Research Sources §0 Round 3).

use crate::image::{ElfDynamicEntry, ElfImage, ElfSection, ElfSegment, ElfSymbol};
use damsel_core::Architecture;
use object::elf::FileHeader64;
use object::read::elf::{ElfFile, FileHeader, ProgramHeader};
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

type Header = FileHeader64<Endianness>;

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

    let file = ElfFile::<Header, _>::parse(bytes.as_slice())
        .map_err(|e| ElfError::Malformed(e.to_string()))?;

    let mut problems = Vec::new();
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
            object::SectionFlags::Elf { sh_flags } => sh_flags,
            _ => 0,
        };
        let executable = sh_flags & u64::from(object::elf::SHF_EXECINSTR) != 0;
        let allocated = sh_flags & u64::from(object::elf::SHF_ALLOC) != 0;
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
            address: section.address(),
            size: section.size(),
            kind: kind.to_string(),
            executable,
            allocated,
        });
    }

    // Executable section ranges, computed once: symbols are many, sections
    // few (unnamed sections included, as before).
    let exec_ranges: Vec<(u64, u64)> = file
        .sections()
        .filter(|s| match s.flags() {
            object::SectionFlags::Elf { sh_flags } => {
                sh_flags & u64::from(object::elf::SHF_EXECINSTR) != 0
            }
            _ => false,
        })
        .map(|s| (s.address(), s.address().saturating_add(s.size())))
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
            // A dynamic symbol's name is kept twice (the by-index table).
            let copies = 1 + usize::from(dynamic);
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
            let defined = !symbol.is_undefined();
            let address = symbol.address();
            let exec = exec_ranges
                .iter()
                .any(|&(start, end)| start <= address && address < end);
            let version = if dynamic {
                version_table.as_ref().and_then(|table| {
                    let index = table.version_index(endian, object::SymbolIndex(symbol_index));
                    table
                        .version(index)
                        .ok()
                        .flatten()
                        .and_then(|v| std::str::from_utf8(v.name()).ok())
                        .filter(|name| budget.take(name.len().saturating_mul(2)))
                        .map(str::to_string)
                })
            } else {
                None
            };
            if dynamic {
                dynsym_by_index[symbol_index] = (name.clone(), version.clone());
            }
            // A defined symbol inside an executable section seeds a function,
            // STT_NOTYPE included (assembly exports), except marker symbols.
            let marker = symbol.elf_symbol().st_type() == object::elf::STT_NOTYPE
                && is_marker_symbol(&name);
            symbols.push(ElfSymbol {
                name,
                address,
                size: symbol.size(),
                defined,
                is_text: defined && exec && !marker,
                dynamic,
                is_import: !defined,
                version,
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
    let raw_segments = crate::walker::parse_segments(
        bytes.as_slice(),
        header.e_phoff(endian),
        header.e_phnum(endian),
    )
    .unwrap_or_default();
    // The segment list reads the table through `object`, which resolves
    // an extended header count (PN_XNUM) and a missing table (e_phoff 0).
    let table: Vec<crate::walker::RawSegment> = header
        .program_headers(endian, bytes.as_slice())
        .map_err(|e| ElfError::Malformed(e.to_string()))?
        .iter()
        .map(|ph| crate::walker::RawSegment {
            p_type: ph.p_type(endian),
            p_flags: ph.p_flags(endian),
            p_offset: ph.p_offset(endian),
            p_vaddr: ph.p_vaddr(endian),
            p_filesz: ph.p_filesz(endian),
            p_memsz: ph.p_memsz(endian),
        })
        .collect();
    let segments = segments_from_program_headers(&table);
    let relocations = crate::walker::walk_relocations(
        bytes.as_slice(),
        &raw_segments,
        architecture,
        &dynsym_by_index,
        &mut problems,
    );

    // Build-id: section notes first, PT_NOTE fallback (object skips
    // segment notes when sections exist).
    let build_id = file
        .build_id()
        .ok()
        .flatten()
        .map(|desc| desc.iter().map(|b| format!("{b:02x}")).collect())
        .or_else(|| crate::walker::walk_build_id(bytes.as_slice(), &raw_segments));

    // PT_LOAD mapping via raw program headers (single source with the
    // segment-only path).
    let raw_loads = raw_segments.clone();
    let loads: Vec<(u64, u64, u64)> = raw_loads
        .iter()
        .filter(|s| s.p_type == object::elf::PT_LOAD)
        .map(|s| (s.p_vaddr, s.p_filesz, s.p_offset))
        .collect();
    Ok(ElfImage {
        label,
        data: std::sync::Arc::from(bytes.into_boxed_slice()),
        loads,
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

fn build_segment_only(
    label: Option<String>,
    architecture: Architecture,
    is_position_independent: bool,
    entry_address: u64,
    bytes: &[u8],
    header: &Header,
    endian: <Header as FileHeader>::Endian,
) -> Result<ElfImage> {
    let phoff = header.e_phoff(endian);
    let phnum = header.e_phnum(endian);
    let raw = crate::walker::parse_segments(bytes, phoff, phnum)
        .ok_or_else(|| ElfError::Malformed("program headers out of range".to_string()))?;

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
        loads,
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

fn map_architecture(machine: u16) -> Result<Architecture> {
    match machine {
        object::elf::EM_X86_64 => Ok(Architecture::X86_64),
        object::elf::EM_AARCH64 => Ok(Architecture::Arm64),
        other => Err(ElfError::UnsupportedLayout(format!(
            "unsupported ELF machine type {other}"
        ))),
    }
}
