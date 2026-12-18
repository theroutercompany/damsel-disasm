use crate::bind::{BindRecord, read_binds};
use crate::dyld::{
    DyldAnalysis, FLAT_LOOKUP_DYLIB, MAIN_EXECUTABLE_DYLIB, SELF_DYLIB, collect_dyld_metadata,
    detect_platform,
};
use crate::errors::{MachoError, Result};
use crate::objc::collect_objc_metadata;
use crate::object_compat;
use damsel_core::{
    Architecture, BinaryFormat, BinaryImage, BinarySource, DyldMetadata, Endianness, Import,
    ImportBindingKind, ImportBindingRecord, ImportBindingSource, LoadDiagnostic, LoadTable,
    Platform, Relocation, Section, Segment, SliceDescriptor, SliceInfo, StubEntry, StubHelperEntry,
    StubKind, Symbol, SymbolKind,
};
use goblin::mach::Mach;
use object::macho::{
    CPU_SUBTYPE_ARM64_ALL, CPU_SUBTYPE_ARM64E, CPU_SUBTYPE_MASK, INDIRECT_SYMBOL_ABS,
    INDIRECT_SYMBOL_LOCAL, S_ATTR_PURE_INSTRUCTIONS, S_ATTR_SOME_INSTRUCTIONS,
    S_LAZY_DYLIB_SYMBOL_POINTERS, S_LAZY_SYMBOL_POINTERS, S_NON_LAZY_SYMBOL_POINTERS,
    S_SYMBOL_STUBS,
};
use object::read::macho::{
    FatArch, MachHeader, MachOFatFile32, MachOFatFile64, MachOFile64, Section as RawMachOSection,
};
use object::{
    Object, ObjectSection, ObjectSegment, ObjectSymbol, RelocationTarget, SectionFlags,
    SymbolFlags, SymbolIndex,
};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub fn load<P: AsRef<Path>>(path: P) -> Result<BinaryImage> {
    let path = path.as_ref().to_path_buf();
    let source = BinarySource::File(path.clone());
    let bytes_arc: Arc<[u8]> = std::fs::read(&path)?.into();
    load_from_source(source, path, bytes_arc)
}

pub fn load_bytes(label: Option<String>, bytes: Vec<u8>) -> Result<BinaryImage> {
    let source = BinarySource::Memory { label };
    let path = source.default_path();
    let bytes_arc: Arc<[u8]> = bytes.into();
    load_from_source(source, path, bytes_arc)
}

fn load_from_source(
    source: BinarySource,
    path: PathBuf,
    bytes_arc: Arc<[u8]>,
) -> Result<BinaryImage> {
    let bytes: &[u8] = bytes_arc.as_ref();
    let (slice, mut available_slices) = select_slice(bytes)?;
    let slice_range = checked_range(slice.offset, slice.size, bytes.len() as u64)?;
    let slice_bytes = &bytes[slice_range];
    // Object 0.41 reads a symbol table's strings while it parses the slice, so a table past
    // the end fails the parse. The parser gets a copy in which such a table is empty, which
    // keeps its names unreadable as object 0.39 did.
    let symbol_strings = crate::symbol_strings::tolerate_symbol_strings(slice_bytes);
    let object_file = object::File::parse(symbol_strings.as_ref()).map_err(|error| {
        if slice.is_universal {
            MachoError::MalformedFatBinary(format!(
                "selected arm64 slice object parse error: {error}"
            ))
        } else {
            MachoError::MalformedFatBinary(format!("thin Mach-O object parse error: {error}"))
        }
    })?;
    let goblin_mach = match parse_mach(slice_bytes).map_err(|error| {
        if slice.is_universal {
            MachoError::MalformedFatBinary(format!(
                "selected arm64 slice mach-o parse error: {error}"
            ))
        } else {
            MachoError::MalformedFatBinary(format!("thin Mach-O parse error: {error}"))
        }
    })? {
        Mach::Binary(binary) => binary,
        Mach::Fat(_) => {
            return Err(MachoError::UnsupportedFileKind(
                "unexpected nested fat Mach-O".to_string(),
            ));
        }
    };

    let architecture =
        map_selected_architecture(goblin_mach.header.cputype, goblin_mach.header.cpusubtype)?;
    // A universal-file table can label a slice with another arm64 subtype
    // than the slice's own header. The header describes the code, so the
    // selected descriptor takes the architecture read from it.
    for descriptor in &mut available_slices {
        if descriptor.selected {
            descriptor.architecture = architecture;
        }
    }
    let endianness = if goblin_mach.little_endian {
        Endianness::Little
    } else {
        Endianness::Big
    };
    let slice_len = slice_bytes.len() as u64;
    let segments = collect_segments(&object_file, slice_len);
    let sections = collect_sections(&object_file, slice_len, &segments);
    let symbols = collect_symbols(&object_file);
    // The bind streams are read once, here, with their own bounds. A stream
    // that is malformed is skipped and named; the optional tables below
    // degrade the same way, and none of them stops the load.
    let (binds, mut diagnostics) = read_binds(
        slice_bytes,
        &goblin_mach.load_commands,
        &goblin_mach.libs,
        &goblin_mach.segments,
        if goblin_mach.is_64 { 8 } else { 4 },
    );
    // The dyld tables are named after the import table in the diagnostics,
    // so theirs are kept apart until the imports are read.
    let mut dyld_diagnostics = Vec::new();
    let mut dyld =
        collect_dyld_metadata(&goblin_mach, slice_bytes, &segments, &mut dyld_diagnostics)?;
    // The bind rows and the chained imports both say whether a symbol is
    // looked up dynamically; the ambiguous ordinal 0xfe is decided by them.
    let flat_lookup_names = flat_lookup_only_names(&binds, &dyld);
    let mut imports = collect_imports(
        &object_file,
        &goblin_mach,
        &binds,
        &flat_lookup_names,
        &mut diagnostics,
    )?;
    diagnostics.append(&mut dyld_diagnostics);
    let relocations = collect_relocations(&object_file)?;
    let objc = collect_objc_metadata(slice_bytes, &sections, &symbols);
    // The indirect symbol table and the stub helpers add to the metadata a
    // piece at a time, so a failure puts back what the step started with.
    let before = (
        dyld.metadata.import_bindings.clone(),
        dyld.metadata.stubs.clone(),
    );
    // This reads object's view of the slice, so it takes the same copy as the parse above.
    if let Err(error) = augment_dysymtab_bindings_and_stubs(
        symbol_strings.as_ref(),
        &goblin_mach,
        &binds,
        &imports,
        &flat_lookup_names,
        &mut dyld.metadata,
        &mut diagnostics,
    ) {
        // A fault of the table itself degrades. Only a symbol the table
        // names, with a name that cannot be read, is a symbol table fault.
        if !indirect_symbol_names_readable(&object_file, symbol_strings.as_ref()) {
            return Err(error);
        }
        (dyld.metadata.import_bindings, dyld.metadata.stubs) = before;
        dyld.metadata.stub_helpers.clear();
        diagnostics.push(LoadDiagnostic {
            table: LoadTable::IndirectSymbols,
            message: format!("indirect symbol table skipped: {error}"),
        });
    }
    merge_import_hints(&mut imports, &dyld);
    let platform = detect_platform(&goblin_mach.load_commands)
        .as_deref()
        .map(map_platform);

    Ok(BinaryImage::new(
        source,
        path,
        BinaryFormat::MachO,
        architecture,
        endianness,
        declared_entry_point(&goblin_mach),
        platform,
        slice,
        available_slices,
        segments,
        sections,
        symbols,
        imports,
        relocations,
        objc,
        dyld.metadata,
        bytes_arc,
    )
    .with_diagnostics(diagnostics))
}

/// The entry point, when the file declares one. goblin reports 0 for a
/// file with neither `LC_MAIN` nor `LC_UNIXTHREAD` (a dylib, a bundle, an
/// object file); that is not an entry point.
fn declared_entry_point(macho: &goblin::mach::MachO<'_>) -> Option<u64> {
    use goblin::mach::load_command::CommandVariant;
    macho
        .load_commands
        .iter()
        .any(|command| {
            matches!(
                command.command,
                CommandVariant::Main(_) | CommandVariant::Unixthread(_)
            )
        })
        .then_some(macho.entry)
}

fn select_slice(bytes: &[u8]) -> Result<(SliceInfo, Vec<SliceDescriptor>)> {
    let kind = match object::FileKind::parse(bytes) {
        Ok(kind) => kind,
        Err(_error) if !has_macho_magic(bytes) => {
            return Err(MachoError::UnsupportedInputKind(
                "unrecognized Mach-O magic".to_string(),
            ));
        }
        Err(error) if has_fat_magic(bytes) => {
            return Err(MachoError::MalformedFatBinary(format!(
                "fat header parse error: {error}"
            )));
        }
        Err(error) => {
            return Err(MachoError::MalformedFatBinary(format!(
                "thin Mach-O header parse error: {error}"
            )));
        }
    };
    match kind {
        object::FileKind::MachO64 => {
            let mach = match parse_mach(bytes).map_err(|error| {
                MachoError::MalformedFatBinary(format!("thin Mach-O parse error: {error}"))
            })? {
                Mach::Binary(binary) => binary,
                Mach::Fat(_) => {
                    return Err(MachoError::UnsupportedFileKind(
                        "unexpected fat parse for thin Mach-O".to_string(),
                    ));
                }
            };

            let slice = SliceInfo {
                offset: 0,
                size: bytes.len() as u64,
                is_universal: false,
                cpu_subtype: mach.header.cpusubtype & !CPU_SUBTYPE_MASK,
            };
            let architecture =
                map_selected_architecture(mach.header.cputype, mach.header.cpusubtype)?;
            Ok((
                slice.clone(),
                vec![SliceDescriptor::from_selected_slice(&slice, architecture)],
            ))
        }
        object::FileKind::MachOFat32 => {
            let fat = MachOFatFile32::parse(bytes).map_err(|error| {
                MachoError::MalformedFatBinary(format!("fat32 header/table parse error: {error}"))
            })?;
            let slice = choose_fat_arch(fat.arches(), bytes)?;
            let available_slices =
                collect_fat_slice_descriptors(fat.arches(), bytes.len() as u64, &slice);
            Ok((slice, available_slices))
        }
        object::FileKind::MachOFat64 => {
            let fat = MachOFatFile64::parse(bytes).map_err(|error| {
                MachoError::MalformedFatBinary(format!("fat64 header/table parse error: {error}"))
            })?;
            let slice = choose_fat_arch(fat.arches(), bytes)?;
            let available_slices =
                collect_fat_slice_descriptors(fat.arches(), bytes.len() as u64, &slice);
            Ok((slice, available_slices))
        }
        other => Err(MachoError::UnsupportedInputKind(format!("{other:?}"))),
    }
}

pub(crate) fn has_macho_magic(bytes: &[u8]) -> bool {
    const KNOWN_MAGICS: [[u8; 4]; 8] = [
        [0xfe, 0xed, 0xfa, 0xce],
        [0xce, 0xfa, 0xed, 0xfe],
        [0xfe, 0xed, 0xfa, 0xcf],
        [0xcf, 0xfa, 0xed, 0xfe],
        [0xca, 0xfe, 0xba, 0xbe],
        [0xbe, 0xba, 0xfe, 0xca],
        [0xca, 0xfe, 0xba, 0xbf],
        [0xbf, 0xba, 0xfe, 0xca],
    ];

    bytes
        .get(..4)
        .and_then(|magic| <&[u8; 4]>::try_from(magic).ok())
        .is_some_and(|magic| KNOWN_MAGICS.iter().any(|known| known == magic))
}

fn has_fat_magic(bytes: &[u8]) -> bool {
    matches!(
        bytes.get(..4),
        Some(
            [0xca, 0xfe, 0xba, 0xbe]
                | [0xbe, 0xba, 0xfe, 0xca]
                | [0xca, 0xfe, 0xba, 0xbf]
                | [0xbf, 0xba, 0xfe, 0xca]
        )
    )
}

/// The arm64 entries of a fat table in preference order: higher subtype
/// rank first, then table order, as `(rank, index, subtype, (offset,
/// size))`.
pub(crate) fn arm64_candidates<Fat: FatArch>(arches: &[Fat]) -> Vec<(u8, usize, u32, (u64, u64))> {
    let mut candidates = arches
        .iter()
        .enumerate()
        .filter(|(_, arch)| arch.architecture() == object::Architecture::Aarch64)
        .map(|(index, arch)| {
            let subtype = arch.cpusubtype().0 & !CPU_SUBTYPE_MASK;
            (
                arm64_subtype_rank(subtype),
                index,
                subtype,
                arch.file_range(),
            )
        })
        .collect::<Vec<_>>();
    candidates.sort_by_key(|(rank, index, _, _)| (std::cmp::Reverse(*rank), *index));
    candidates
}

fn choose_fat_arch<Fat: FatArch>(arches: &[Fat], bytes: &[u8]) -> Result<SliceInfo> {
    let file_len = bytes.len() as u64;
    if arches.is_empty() {
        return Err(MachoError::MalformedFatBinary(
            "fat binary declares zero architecture entries".to_string(),
        ));
    }

    let candidates = arm64_candidates(arches);
    if candidates.is_empty() {
        return Err(MachoError::MissingArm64SliceInUniversal);
    }

    // The first candidate that validates is the selection, and a (offset,
    // size) range that failed is not parsed again, so the full check runs
    // at most once for each distinct slice.

    let mut first_error: Option<MachoError> = None;
    let mut rejected_ranges = BTreeSet::<(u64, u64)>::new();
    for (_rank, _index, subtype, (offset, size)) in candidates {
        if rejected_ranges.contains(&(offset, size)) {
            continue;
        }
        let slice = SliceInfo {
            offset,
            size,
            is_universal: true,
            cpu_subtype: subtype,
        };
        let checked = validate_fat_slice_range(offset, size, file_len)
            .and_then(|()| validate_arm64_slice_parseability(bytes, &slice));
        match checked {
            Ok(()) => return Ok(slice),
            Err(error) => {
                rejected_ranges.insert((offset, size));
                first_error.get_or_insert(error);
            }
        }
    }

    Err(first_error.unwrap_or_else(|| {
        MachoError::MalformedFatBinary(
            "universal binary contains no usable arm64/arm64e slices".to_string(),
        )
    }))
}

fn validate_arm64_slice_parseability(bytes: &[u8], slice: &SliceInfo) -> Result<()> {
    let slice_range = checked_range(slice.offset, slice.size, bytes.len() as u64)?;
    let slice_bytes = &bytes[slice_range];
    let kind = object::FileKind::parse(slice_bytes).map_err(|error| {
        MachoError::MalformedFatBinary(format!("arm64 slice parse error: {error}"))
    })?;
    if kind != object::FileKind::MachO64 {
        return Err(MachoError::MalformedFatBinary(format!(
            "arm64 slice has unexpected file kind: {kind:?}"
        )));
    }
    let mach = parse_mach(slice_bytes).map_err(|error| {
        MachoError::MalformedFatBinary(format!("arm64 slice parse error: {error}"))
    })?;
    let header = match mach {
        Mach::Binary(binary) => binary.header,
        Mach::Fat(_) => {
            return Err(MachoError::MalformedFatBinary(
                "arm64 slice unexpectedly parsed as universal".to_string(),
            ));
        }
    };
    map_selected_architecture(header.cputype, header.cpusubtype)
        .map(|_| ())
        .map_err(|error| {
            MachoError::MalformedFatBinary(format!(
                "arm64 slice has unsupported architecture: {error}"
            ))
        })
}

/// `Mach::parse` with its `LC_MAIN` entry arithmetic checked first. goblin
/// computes `__TEXT.vmaddr - __TEXT.fileoff + entryoff` unchecked, which
/// panics in debug builds and wraps in release builds on crafted values.
fn parse_mach(bytes: &[u8]) -> std::result::Result<Mach<'_>, String> {
    check_entry_point_arithmetic(bytes)?;
    Mach::parse(bytes).map_err(|error| error.to_string())
}

/// Walks the load commands the way goblin does (first `__TEXT` segment,
/// first `LC_MAIN`). Anything goblin itself rejects before the entry
/// computation is left for goblin to report.
pub(crate) fn check_entry_point_arithmetic(bytes: &[u8]) -> std::result::Result<(), String> {
    const LC_SEGMENT: u32 = 0x1;
    const LC_SEGMENT_64: u32 = 0x19;
    const LC_MAIN: u32 = 0x8000_0028;
    const MACH_HEADER_64_SIZE: usize = 32;

    let little_endian = match bytes.get(..4) {
        Some([0xcf, 0xfa, 0xed, 0xfe]) => true,
        Some([0xfe, 0xed, 0xfa, 0xcf]) => false,
        _ => return Ok(()),
    };
    let field = |offset: usize, width: usize| -> Option<u64> {
        let raw = bytes.get(offset..offset.checked_add(width)?)?;
        let mut value = [0u8; 8];
        if little_endian {
            value[..width].copy_from_slice(raw);
            Some(u64::from_le_bytes(value))
        } else {
            value[8 - width..].copy_from_slice(raw);
            Some(u64::from_be_bytes(value))
        }
    };

    let (Some(ncmds), Some(sizeofcmds)) = (field(16, 4), field(20, 4)) else {
        return Ok(());
    };
    // goblin's own precheck. It also bounds this walk by the file size: a
    // command with cmdsize below 8 does not move `offset` past the table.
    if ncmds > sizeofcmds / 8 || sizeofcmds > bytes.len() as u64 {
        return Ok(());
    }
    let mut text = None;
    let mut entryoff = None;
    let mut offset = MACH_HEADER_64_SIZE;
    for _ in 0..ncmds {
        let (Some(cmd), Some(cmdsize)) = (field(offset, 4), field(offset + 4, 4)) else {
            return Ok(());
        };
        let is_text = bytes.get(offset + 8..offset + 15) == Some(b"__TEXT\0".as_slice());
        match cmd as u32 {
            LC_SEGMENT_64 if text.is_none() && is_text => {
                text = field(offset + 24, 8).zip(field(offset + 40, 8));
            }
            LC_SEGMENT if text.is_none() && is_text => {
                text = field(offset + 24, 4).zip(field(offset + 32, 4));
            }
            LC_MAIN if entryoff.is_none() => entryoff = field(offset + 8, 8),
            _ => {}
        }
        offset = match offset.checked_add(cmdsize as usize) {
            Some(next) => next,
            None => return Ok(()),
        };
    }

    let (Some((vmaddr, fileoff)), Some(entryoff)) = (text, entryoff) else {
        return Ok(());
    };
    vmaddr
        .checked_sub(fileoff)
        .and_then(|base| base.checked_add(entryoff))
        .map(|_| ())
        .ok_or_else(|| {
            format!(
                "LC_MAIN entry overflows: __TEXT vmaddr {vmaddr:#x}, fileoff {fileoff:#x}, \
                 entryoff {entryoff:#x}"
            )
        })
}

pub(crate) fn validate_fat_slice_range(offset: u64, size: u64, file_len: u64) -> Result<()> {
    if size == 0 {
        return Err(MachoError::MalformedFatBinary(
            "selected arm64 slice has zero size".to_string(),
        ));
    }
    let end = offset
        .checked_add(size)
        .ok_or(MachoError::SliceOutOfBounds {
            offset,
            size,
            file_len,
        })?;
    if end > file_len {
        return Err(MachoError::SliceOutOfBounds {
            offset,
            size,
            file_len,
        });
    }
    Ok(())
}

fn checked_range(offset: u64, size: u64, file_len: u64) -> Result<std::ops::Range<usize>> {
    let end = offset
        .checked_add(size)
        .ok_or(MachoError::SliceOutOfBounds {
            offset,
            size,
            file_len,
        })?;
    if end > file_len {
        return Err(MachoError::SliceOutOfBounds {
            offset,
            size,
            file_len,
        });
    }

    let start = usize::try_from(offset).map_err(|_| MachoError::SliceOutOfBounds {
        offset,
        size,
        file_len,
    })?;
    let end = usize::try_from(end).map_err(|_| MachoError::SliceOutOfBounds {
        offset,
        size,
        file_len,
    })?;
    Ok(start..end)
}

fn arm64_subtype_rank(subtype: u32) -> u8 {
    match object::macho::CpuSubtypeId(subtype) {
        CPU_SUBTYPE_ARM64E => 2,
        CPU_SUBTYPE_ARM64_ALL => 1,
        _ => 0,
    }
}

pub(crate) fn map_selected_architecture(cputype: u32, cpusubtype: u32) -> Result<Architecture> {
    let subtype = cpusubtype & !CPU_SUBTYPE_MASK;
    match (
        object::macho::CpuType(cputype),
        object::macho::CpuSubtypeId(subtype),
    ) {
        (object::macho::CPU_TYPE_ARM64, CPU_SUBTYPE_ARM64E) => Ok(Architecture::Arm64e),
        (object::macho::CPU_TYPE_ARM64, _) => Ok(Architecture::Arm64),
        _ => Err(MachoError::UnsupportedThinArchitecture {
            cputype,
            cpusubtype: subtype,
        }),
    }
}

fn map_slice_architecture(kind: object::Architecture, cpusubtype: u32) -> Option<Architecture> {
    let subtype = cpusubtype & !CPU_SUBTYPE_MASK;
    match kind {
        object::Architecture::Aarch64 => Some(if subtype == CPU_SUBTYPE_ARM64E.0 {
            Architecture::Arm64e
        } else {
            Architecture::Arm64
        }),
        object::Architecture::X86_64 => Some(Architecture::X86_64),
        _ => None,
    }
}

fn collect_fat_slice_descriptors<Fat: FatArch>(
    arches: &[Fat],
    file_len: u64,
    selected: &SliceInfo,
) -> Vec<SliceDescriptor> {
    let mut descriptors = arches
        .iter()
        .filter_map(|arch| {
            let architecture = map_slice_architecture(arch.architecture(), arch.cpusubtype().0)?;
            let (offset, size) = arch.file_range();
            if checked_range(offset, size, file_len).is_err() {
                return None;
            }
            Some(SliceDescriptor {
                offset,
                size,
                is_universal: true,
                cpu_subtype: arch.cpusubtype().0 & !CPU_SUBTYPE_MASK,
                architecture,
                // Only an arm64 entry can be the selection; an entry of
                // another CPU type may name the same range and subtype.
                selected: arch.architecture() == object::Architecture::Aarch64
                    && offset == selected.offset
                    && size == selected.size
                    && (arch.cpusubtype().0 & !CPU_SUBTYPE_MASK) == selected.cpu_subtype,
            })
        })
        .collect::<Vec<_>>();

    descriptors.sort_by_key(|descriptor| {
        (
            !descriptor.selected,
            descriptor.offset,
            descriptor.size,
            descriptor.cpu_subtype,
        )
    });
    // Table entries that repeat one slice exactly are one slice.
    descriptors.dedup();
    descriptors
}

fn map_platform(platform: &str) -> Platform {
    match platform {
        "macos" => Platform::MacOS,
        "ios" => Platform::IOS,
        "tvos" => Platform::TVOS,
        "watchos" => Platform::WatchOS,
        "maccatalyst" => Platform::MacCatalyst,
        "driverkit" => Platform::DriverKit,
        "visionos" => Platform::VisionOS,
        "visionos-simulator" => Platform::VisionOSSimulator,
        _ => Platform::Unknown(platform.to_string()),
    }
}

fn collect_segments<'a>(file: &object::File<'a, &'a [u8]>, file_len: u64) -> Vec<Segment> {
    file.segments()
        .map(|segment| {
            let (file_offset, raw_file_size) = segment.file_range();
            let file_size = clamped_file_size(file_offset, raw_file_size, file_len);
            let permissions = segment.permissions();
            Segment {
                name: segment
                    .name()
                    .ok()
                    .flatten()
                    .unwrap_or_default()
                    .to_string(),
                address: segment.address(),
                size: segment.size(),
                file_offset,
                file_size,
                readable: permissions.readable(),
                writable: permissions.writable(),
                executable: permissions.executable(),
            }
        })
        .collect()
}

fn collect_sections<'a>(
    file: &object::File<'a, &'a [u8]>,
    file_len: u64,
    segments: &[Segment],
) -> Vec<Section> {
    let index = SegmentIndex::new(segments);
    file.sections()
        .map(|section| {
            let segment_name = section
                .segment_name()
                .ok()
                .flatten()
                .unwrap_or_default()
                .to_string();
            // A section whose segment holds no file bytes (the program's
            // `__TEXT` in a dSYM) has none either, whatever offset its
            // header gives.
            let in_empty_segment = index.without_file_bytes(&segment_name, section.address());
            let file_range = section.file_range().filter(|_| !in_empty_segment);
            let (raw_file_offset, raw_file_size) = file_range.unwrap_or((0, 0));
            let file_size = clamped_file_size(raw_file_offset, raw_file_size, file_len);
            let file_offset = if file_size == 0 {
                None
            } else {
                Some(raw_file_offset)
            };
            // A zerofill section (`__bss`, `__common`, thread-local bss)
            // has no file bytes. It is never code, whatever its attribute
            // bits say.
            let zerofill = file_range.is_none();
            let section_kind = object_compat::section_kind(&section);
            let executable = !zerofill
                && (section_kind == object_compat::SectionKind::Text
                    || matches!(
                        section.flags(),
                        SectionFlags::MachO { flags, .. }
                            if flags.0 & (S_ATTR_PURE_INSTRUCTIONS.0 | S_ATTR_SOME_INSTRUCTIONS.0) != 0
                    ));

            Section {
                segment_name,
                name: section.name().unwrap_or_default().to_string(),
                address: section.address(),
                // A zerofill section keeps its VM size, up to the end of
                // the segment that holds its address. Any other section
                // is clamped to the bytes the file holds.
                size: if zerofill {
                    index.zerofill_size(section.address(), section.size())
                } else {
                    section.size().min(file_size)
                },
                file_offset,
                file_size,
                kind: format!("{:?}", section_kind),
                executable,
            }
        })
        .collect()
}

thread_local! {
    // Per thread: the loader does not fan out, so a load counts on the thread
    // that called it, and tests in one binary do not see each other's probes.
    static SEGMENT_INDEX_PROBES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many searches of a [`SegmentIndex`] the calling thread has made. For
/// tests of the open's cost, which should not depend on the clock.
#[doc(hidden)]
pub fn segment_index_probes() -> u64 {
    SEGMENT_INDEX_PROBES.with(std::cell::Cell::get)
}

/// The segments of a file by address, for the questions each section asks
/// of them. A scan of the segment list per section makes a file with many
/// segments quadratic to open.
pub(crate) struct SegmentIndex {
    /// Per segment name, the segments with no file bytes and a size, by
    /// address.
    empty: std::collections::HashMap<String, Cover>,
    /// Every segment whose end fits the address space.
    all: Cover,
}

/// Ranges ordered by start, with the largest end so far: the largest end of
/// the ranges that hold an address is found by one search.
#[derive(Default)]
struct Cover {
    starts: Vec<u64>,
    max_ends: Vec<u128>,
}

impl Cover {
    fn new(mut ranges: Vec<(u64, u128)>) -> Self {
        ranges.sort_unstable();
        let mut max_end = 0u128;
        let max_ends = ranges
            .iter()
            .map(|&(_, end)| {
                max_end = max_end.max(end);
                max_end
            })
            .collect();
        Self {
            starts: ranges.iter().map(|&(start, _)| start).collect(),
            max_ends,
        }
    }

    /// The largest end of the ranges that hold `address`.
    fn end_holding(&self, address: u64) -> Option<u128> {
        SEGMENT_INDEX_PROBES.with(|probes| probes.set(probes.get() + 1));
        let at = self.starts.partition_point(|&start| start <= address);
        let end = *self.max_ends.get(at.checked_sub(1)?)?;
        (end > u128::from(address)).then_some(end)
    }
}

impl SegmentIndex {
    pub(crate) fn new(segments: &[Segment]) -> Self {
        let mut empty: std::collections::HashMap<String, Vec<(u64, u128)>> = Default::default();
        let mut all = Vec::new();
        for segment in segments {
            if segment.file_size == 0 && segment.size > 0 {
                empty.entry(segment.name.clone()).or_default().push((
                    segment.address,
                    u128::from(segment.address) + u128::from(segment.size),
                ));
            }
            if let Some(end) = segment.address.checked_add(segment.size) {
                all.push((segment.address, u128::from(end)));
            }
        }
        Self {
            empty: empty
                .into_iter()
                .map(|(name, ranges)| (name, Cover::new(ranges)))
                .collect(),
            all: Cover::new(all),
        }
    }

    /// True when the segment named `segment_name` that holds `address` has
    /// no file bytes. A section whose segment is not found (an object file's
    /// one unnamed segment) is not judged here.
    pub(crate) fn without_file_bytes(&self, segment_name: &str, address: u64) -> bool {
        self.empty
            .get(segment_name)
            .is_some_and(|cover| cover.end_holding(address).is_some())
    }

    /// VM size of a zerofill section at `address`: its declared size, cut at
    /// the end of the segment that holds `address`, and 0 outside every
    /// segment.
    pub(crate) fn zerofill_size(&self, address: u64, size: u64) -> u64 {
        self.all.end_holding(address).map_or(0, |end| {
            // `end` is above `address` and within the address space.
            size.min((end - u128::from(address)) as u64)
        })
    }
}

pub(crate) fn clamped_file_size(file_offset: u64, file_size: u64, file_len: u64) -> u64 {
    if file_offset >= file_len {
        return 0;
    }
    let remaining = file_len.saturating_sub(file_offset);
    file_size.min(remaining)
}

fn collect_symbols<'a>(file: &object::File<'a, &'a [u8]>) -> Vec<Symbol> {
    let mut seen = BTreeSet::new();
    let mut collected = Vec::new();

    for symbol in file.symbols().chain(file.dynamic_symbols()) {
        let name = symbol.name().unwrap_or_default().to_string();
        let section = symbol
            .section_index()
            .and_then(|index| file.section_by_index(index).ok())
            .and_then(|section| section.name().ok().map(str::to_string));
        // Address, definition and scope follow object 0.39 (see `object_compat`).
        let address = object_compat::address(&symbol);
        let undefined = object_compat::is_undefined(&symbol);
        let fingerprint = (name.clone(), address, undefined);
        if !seen.insert(fingerprint) {
            continue;
        }

        collected.push(Symbol {
            name,
            address,
            // object 0.39 gave a Mach-O symbol no size.
            size: 0,
            kind: map_symbol_kind(object_compat::symbol_kind(file, &symbol)),
            defined: !undefined,
            global: object_compat::is_global(&symbol),
            weak: symbol.is_weak()
                || matches!(symbol.flags(), SymbolFlags::MachO { n_desc, .. } if n_desc.0 & 0x40 != 0),
            section,
        });
    }

    collected.sort_by_key(|symbol| (symbol.address, symbol.name.clone()));
    collected
}

fn map_symbol_kind(kind: object::SymbolKind) -> SymbolKind {
    match kind {
        object::SymbolKind::Text => SymbolKind::Text,
        object::SymbolKind::Data => SymbolKind::Data,
        object::SymbolKind::Section => SymbolKind::Section,
        object::SymbolKind::File => SymbolKind::File,
        object::SymbolKind::Label => SymbolKind::Label,
        other => SymbolKind::Unknown(format!("{other:?}")),
    }
}

/// True when every symbol name of the file can be read. The optional
/// tables that resolve names degrade; a symbol table that cannot be read
/// is a load error.
fn symbol_names_readable<'a>(file: &object::File<'a, &'a [u8]>) -> bool {
    file.symbols().all(|symbol| symbol.name_bytes().is_ok())
}

/// True when the name of every symbol that the indirect symbol table
/// points at can be read. A table that cannot be read, or an entry past the
/// symbol table, names no symbol: that is a fault of the table, and the
/// names of the symbols it does not use do not matter.
fn indirect_symbol_names_readable<'a>(file: &object::File<'a, &'a [u8]>, bytes: &[u8]) -> bool {
    let Ok(macho_file) = MachOFile64::<object::Endianness, &[u8]>::parse(bytes) else {
        return true;
    };
    let Ok(endian) = macho_file.macho_header().endian() else {
        return true;
    };
    let Ok(mut commands) = macho_file.macho_load_commands() else {
        return true;
    };
    let mut table = None;
    while let Ok(Some(command)) = commands.next() {
        if let Ok(Some(dysymtab)) = command.dysymtab() {
            table = dysymtab.indirect_symbols(endian, bytes).ok();
            break;
        }
    }
    let Some(table) = table else {
        return true;
    };
    table.iter().all(|entry| {
        let index = entry.get(endian).0;
        is_special_indirect_symbol(index)
            || file
                .symbol_by_index(SymbolIndex(index as usize))
                .map_or(true, |symbol| symbol.name_bytes().is_ok())
    })
}

fn collect_imports<'a>(
    file: &object::File<'a, &'a [u8]>,
    macho: &goblin::mach::MachO<'_>,
    binds: &[BindRecord<'_>],
    flat_lookup_names: &HashSet<String>,
    diagnostics: &mut Vec<LoadDiagnostic>,
) -> Result<Vec<Import>> {
    // An import without a library ordinal: in a linked flat-namespace
    // image (`MH_DYLDLINK` without `MH_TWOLEVEL`) it names no library, so
    // it gets the flat-lookup name and not the first linked library. An
    // object file is not linked and keeps the old fallback.
    let flags = macho.header.flags;
    let flat_namespace = flags & goblin::mach::header::MH_DYLDLINK != 0
        && flags & goblin::mach::header::MH_TWOLEVEL == 0;
    let dylib_fallback = if flat_namespace {
        FLAT_LOOKUP_DYLIB
    } else {
        macho.libs.iter().skip(1).next().copied().unwrap_or("")
    };
    // Keyed by (library, name, address). The keys of the binds borrow from
    // the records, so a repeat that binds a million slots of one symbol
    // copies the names once per import it keeps, not once more per key.
    let mut imports = BTreeMap::<(Cow<str>, Cow<str>, Option<u64>), Import>::new();
    // The (library, name) pairs that have a slot, built once.
    let mut resolved = HashSet::<(&str, &str)>::new();

    for import in binds {
        if import.address.is_some() {
            resolved.insert((import.dylib, import.name));
        }
        let key = (
            Cow::Borrowed(import.dylib),
            Cow::Borrowed(import.name),
            import.address,
        );
        imports.insert(
            key,
            Import {
                name: import.name.to_string(),
                dylib: import.dylib.to_string(),
                address: import.address,
                offset: import.offset,
                addend: import.addend,
                is_lazy: import.is_lazy,
                is_weak: import.is_weak,
            },
        );
    }

    // The dependency lists the imports of the symbol table: the dysymtab
    // undefined range, the symbol names and the library ordinal of each
    // symbol. It does not read the bind streams, so a fault here is not a
    // bind fault and is named as its own table, whatever the bind reader
    // found. The binds read above are then all the image has.
    //
    // A bad library ordinal degrades like a bad range and does not fail the
    // load. The dependency rejects any ordinal past the linked libraries
    // (the reserved self, dynamic lookup and executable ordinals are named
    // and never reach this), so a hard error would refuse an image over one
    // bad symbol. The symbol names stay a hard error.
    let file_imports = match crate::dysymtab_symbols::imports_of_file(file) {
        Ok(file_imports) => file_imports,
        Err(error) => {
            // An unreadable symbol table is not an optional table: it is
            // a load error, as it always was.
            if !symbol_names_readable(file) {
                return Err(MachoError::MalformedDyldPayload(format!(
                    "import table parse error: {error}"
                )));
            }
            diagnostics.push(LoadDiagnostic {
                table: LoadTable::Imports,
                message: format!("import table skipped: malformed symbol table imports: {error}"),
            });
            Vec::new()
        }
    };
    for import in file_imports {
        let dylib = if import.library().is_empty() {
            Cow::Borrowed(dylib_fallback)
        } else if import.ambiguous_lookup()
            && flat_lookup_names.contains(String::from_utf8_lossy(import.name()).as_ref())
        {
            Cow::Borrowed(FLAT_LOOKUP_DYLIB)
        } else {
            String::from_utf8_lossy(import.library())
        };
        let name = String::from_utf8_lossy(import.name());
        if resolved.contains(&(dylib.as_ref(), name.as_ref())) {
            continue;
        }
        imports
            .entry((dylib.clone(), name.clone(), None))
            .or_insert_with(|| Import {
                name: name.into_owned(),
                dylib: dylib.into_owned(),
                address: None,
                offset: None,
                addend: 0,
                is_lazy: false,
                is_weak: false,
            });
    }

    let mut imports = imports.into_values().collect::<Vec<_>>();
    imports.sort_by(|left, right| {
        (left.address.unwrap_or_default(), &left.dylib, &left.name).cmp(&(
            right.address.unwrap_or_default(),
            &right.dylib,
            &right.name,
        ))
    });
    Ok(imports)
}

/// The names that, for an ambiguous ordinal 0xfe (254 or more libraries),
/// stand for dynamic lookup and not for the 254th library: every bind row
/// and every chained import of the exact name says flat lookup, and none
/// names a library. A symbol with neither keeps the legacy reading (the
/// 254th library).
fn flat_lookup_only_names(binds: &[BindRecord<'_>], dyld: &DyldAnalysis) -> HashSet<String> {
    flat_lookup_only(
        binds.iter().map(|bind| (bind.name, bind.dylib)).chain(
            dyld.import_hints
                .iter()
                .map(|hint| (hint.name.as_str(), hint.dylib.as_str())),
        ),
    )
}

/// The names are compared as they are: `_Foo`, `__foo` and `foo` are three
/// symbols.
fn flat_lookup_only<'a>(rows: impl Iterator<Item = (&'a str, &'a str)>) -> HashSet<String> {
    let mut flat = HashSet::new();
    let mut library = HashSet::new();
    for (name, dylib) in rows {
        if dylib == FLAT_LOOKUP_DYLIB {
            flat.insert(name);
        } else {
            library.insert(name);
        }
    }
    flat.difference(&library)
        .map(|name| (*name).to_string())
        .collect()
}

fn merge_import_hints(imports: &mut Vec<Import>, dyld: &DyldAnalysis) {
    for hint in &dyld.import_hints {
        if let Some(existing) = imports.iter_mut().find(|import| {
            import.name == hint.name
                && import.dylib == hint.dylib
                && import.address == Some(hint.address)
        }) {
            existing.offset = existing.offset.or(hint.offset);
            existing.addend = hint.addend;
            existing.is_weak |= hint.is_weak;
            continue;
        }

        if let Some(existing) = imports.iter_mut().find(|import| {
            import.name == hint.name && import.dylib == hint.dylib && import.address.is_none()
        }) {
            existing.address = Some(hint.address);
            existing.offset = hint.offset;
            existing.addend = hint.addend;
            existing.is_weak |= hint.is_weak;
            continue;
        }

        imports.push(Import {
            name: hint.name.clone(),
            dylib: hint.dylib.clone(),
            address: Some(hint.address),
            offset: hint.offset,
            addend: hint.addend,
            is_lazy: false,
            is_weak: hint.is_weak,
        });
    }

    let keep = {
        let resolved_names = imports
            .iter()
            .filter(|import| import.address.is_some())
            .map(|import| (import.dylib.as_str(), import.name.as_str()))
            .collect::<HashSet<_>>();
        imports
            .iter()
            .map(|import| {
                import.address.is_some()
                    || !resolved_names.contains(&(import.dylib.as_str(), import.name.as_str()))
            })
            .collect::<Vec<_>>()
    };
    let mut keep = keep.into_iter();
    imports.retain(|_| keep.next().unwrap_or(true));

    imports.sort_by(|left, right| {
        (left.address.unwrap_or_default(), &left.dylib, &left.name).cmp(&(
            right.address.unwrap_or_default(),
            &right.dylib,
            &right.name,
        ))
    });
    imports.dedup_by(|left, right| {
        left.address == right.address && left.dylib == right.dylib && left.name == right.name
    });
}

fn augment_dysymtab_bindings_and_stubs(
    bytes: &[u8],
    macho: &goblin::mach::MachO<'_>,
    binds: &[BindRecord<'_>],
    imports: &[Import],
    flat_lookup_names: &HashSet<String>,
    dyld: &mut DyldMetadata,
    diagnostics: &mut Vec<LoadDiagnostic>,
) -> Result<()> {
    let macho_file = MachOFile64::<object::Endianness, &[u8]>::parse(bytes)?;
    let endian = macho_file.macho_header().endian()?;
    let mut commands = macho_file.macho_load_commands()?;
    let mut indirect_symbols = None;
    while let Some(command) = commands.next()? {
        if let Some(dysymtab) = command.dysymtab()? {
            indirect_symbols = Some(dysymtab.indirect_symbols(endian, bytes)?);
            break;
        }
    }
    let Some(indirect_symbols) = indirect_symbols else {
        return Ok(());
    };

    let imports_by_name = imports.iter().fold(
        BTreeMap::<String, Vec<&Import>>::new(),
        |mut acc, import| {
            acc.entry(normalize_import_name(&import.name))
                .or_default()
                .push(import);
            acc
        },
    );
    let imports_by_dylib_and_name = imports.iter().fold(
        BTreeMap::<(String, String), &Import>::new(),
        |mut acc, import| {
            acc.entry((normalize_import_name(&import.name), import.dylib.clone()))
                .or_insert(import);
            acc
        },
    );
    let imports_by_dylib_and_exact_name = imports.iter().fold(
        BTreeMap::<(String, String), &Import>::new(),
        |mut acc, import| {
            acc.entry((import.name.clone(), import.dylib.clone()))
                .or_insert(import);
            acc
        },
    );
    let lazy_bindings_by_sequence = binds
        .iter()
        .filter(|import| import.is_lazy)
        .filter_map(|import| {
            Some((
                u32::try_from(import.start_of_sequence_offset).unwrap_or(u32::MAX),
                LazyBindMetadata {
                    address: import.address?,
                    name: import.name,
                    dylib: import.dylib,
                },
            ))
        })
        .collect::<BTreeMap<_, _>>();
    let indirect_symbol_metadata = build_indirect_symbol_metadata(macho, flat_lookup_names);

    let mut pointer_slots_by_symbol_index = BTreeMap::<u32, Vec<PointerSlotMetadata>>::new();
    for section in macho_file.sections() {
        let raw = section.macho_section();
        let section_type = raw.section_type(endian);
        if !matches!(
            section_type,
            S_NON_LAZY_SYMBOL_POINTERS | S_LAZY_SYMBOL_POINTERS | S_LAZY_DYLIB_SYMBOL_POINTERS
        ) {
            continue;
        }
        let section_name = section.name().unwrap_or_default().to_string();
        let segment_name = section
            .segment_name()
            .ok()
            .flatten()
            .unwrap_or_default()
            .to_string();
        let full_name = format!("{segment_name}:{section_name}");
        let binding_kind = match section_type {
            S_NON_LAZY_SYMBOL_POINTERS => PointerBindingKind::NonLazy,
            S_LAZY_SYMBOL_POINTERS | S_LAZY_DYLIB_SYMBOL_POINTERS => PointerBindingKind::Lazy,
            _ => continue,
        };
        let entries = raw.indirect_symbols(endian, indirect_symbols)?;
        let (file_offset, _) = section.file_range().unwrap_or((0, 0));
        for (index, raw_symbol) in entries.iter().enumerate() {
            let symbol_index = raw_symbol.get(endian).0;
            if is_special_indirect_symbol(symbol_index) {
                continue;
            }
            if macho_file
                .symbol_by_index(SymbolIndex(symbol_index as usize))
                .is_err()
            {
                return Err(MachoError::MalformedDyldPayload(format!(
                    "indirect symbol index out of range: {symbol_index}"
                )));
            }
            let Some(resolution) = resolve_indirect_symbol(
                &macho_file,
                SymbolIndex(symbol_index as usize),
                &indirect_symbol_metadata,
                &imports_by_name,
                &imports_by_dylib_and_name,
                &imports_by_dylib_and_exact_name,
            )?
            else {
                continue;
            };
            let pointer_address = section.address().saturating_add((index as u64) * 8);
            let pointer_offset = Some(file_offset.saturating_add((index as u64) * 8));
            dyld.import_bindings.push(ImportBindingRecord {
                dylib: resolution.import.dylib.clone(),
                name: resolution.import.name.clone(),
                address: Some(pointer_address),
                offset: pointer_offset,
                addend: resolution.import.addend,
                ordinal: resolution.ordinal,
                symbol_index: Some(symbol_index),
                binding_kind: match binding_kind {
                    PointerBindingKind::Lazy => ImportBindingKind::Lazy,
                    PointerBindingKind::NonLazy => ImportBindingKind::NonLazy,
                },
                source: ImportBindingSource::IndirectSymbol,
                is_weak: resolution.import.is_weak,
            });
            pointer_slots_by_symbol_index
                .entry(symbol_index)
                .or_default()
                .push(PointerSlotMetadata {
                    pointer_address,
                    section_name: full_name.clone(),
                    binding_kind,
                    ordinal: resolution.ordinal,
                    dylib: resolution.import.dylib.clone(),
                    name: resolution.import.name.clone(),
                });
        }
    }

    for section in macho_file.sections() {
        let raw = section.macho_section();
        if raw.section_type(endian) != S_SYMBOL_STUBS {
            continue;
        }
        let section_name = section.name().unwrap_or_default().to_string();
        let segment_name = section
            .segment_name()
            .ok()
            .flatten()
            .unwrap_or_default()
            .to_string();
        let full_name = format!("{segment_name}:{section_name}");
        let stub_size = u64::from(raw.symbol_stub_size(endian));
        if stub_size == 0 {
            continue;
        }
        if stub_size < 4 || stub_size % 4 != 0 {
            return Err(MachoError::MalformedDyldPayload(format!(
                "invalid symbol stub size {stub_size} for section {full_name}"
            )));
        }
        let entries = raw.indirect_symbols(endian, indirect_symbols)?;
        for (index, raw_symbol) in entries.iter().enumerate() {
            let symbol_index = raw_symbol.get(endian).0;
            if is_special_indirect_symbol(symbol_index) {
                continue;
            }
            if macho_file
                .symbol_by_index(SymbolIndex(symbol_index as usize))
                .is_err()
            {
                return Err(MachoError::MalformedDyldPayload(format!(
                    "indirect symbol index out of range: {symbol_index}"
                )));
            }
            let Some(resolution) = resolve_indirect_symbol(
                &macho_file,
                SymbolIndex(symbol_index as usize),
                &indirect_symbol_metadata,
                &imports_by_name,
                &imports_by_dylib_and_name,
                &imports_by_dylib_and_exact_name,
            )?
            else {
                continue;
            };
            let stub_address = section.address().saturating_add((index as u64) * stub_size);
            let pointer_slot = pointer_slots_by_symbol_index
                .get(&symbol_index)
                .map(|values| select_pointer_slot_for_stub(values, &resolution, symbol_index))
                .transpose()?
                .flatten()
                .cloned();
            let pointer_address = pointer_slot
                .as_ref()
                .map(|slot| slot.pointer_address)
                .filter(|value| *value != 0);
            dyld.stubs.push(StubEntry {
                stub_address,
                section: Some(full_name.clone()),
                pointer_section: pointer_slot.as_ref().map(|slot| slot.section_name.clone()),
                pointer_address,
                helper_address: None,
                binding_ordinal: resolution.ordinal,
                stub_kind: match pointer_slot
                    .as_ref()
                    .map(|slot| slot.binding_kind)
                    .unwrap_or(PointerBindingKind::NonLazy)
                {
                    PointerBindingKind::Lazy => StubKind::Lazy,
                    PointerBindingKind::NonLazy => StubKind::NonLazy,
                },
                dylib: Some(resolution.import.dylib.clone()),
                name: Some(resolution.import.name.clone()),
                source: ImportBindingSource::Stub,
            });
        }
    }

    let stubs_before = dyld.stubs.clone();
    let lazy_bind_skipped = diagnostics
        .iter()
        .any(|diagnostic| diagnostic.table == LoadTable::LazyBind);
    if let Err(error) = populate_stub_helpers(
        &macho_file,
        &lazy_bindings_by_sequence,
        lazy_bind_skipped,
        dyld,
    ) {
        // The helpers and the helper address of each stub go together.
        dyld.stubs = stubs_before;
        dyld.stub_helpers.clear();
        // Helpers that find no lazy bind record, because the stream was
        // skipped, are a consequence of that diagnostic and not another.
        if let StubHelperError::Fault(error) = error {
            diagnostics.push(LoadDiagnostic {
                table: LoadTable::StubHelpers,
                message: format!("stub helpers skipped: {error}"),
            });
        }
    }

    dyld.import_bindings.sort_by_key(|binding| {
        (
            binding.address.unwrap_or_default(),
            binding.offset.unwrap_or_default(),
            match binding.binding_kind {
                ImportBindingKind::ChainedFixup => 0u8,
                ImportBindingKind::NonLazy => 1u8,
                ImportBindingKind::Lazy => 2u8,
            },
            binding.dylib.clone(),
            binding.name.clone(),
            binding_source_rank(binding.source),
            binding.ordinal.unwrap_or_default(),
            binding.symbol_index.unwrap_or_default(),
            binding.is_weak,
        )
    });
    dyld.import_bindings.dedup_by(|left, right| {
        left.address == right.address
            && left.offset == right.offset
            && left.dylib == right.dylib
            && left.name == right.name
            && left.addend == right.addend
            && left.binding_kind == right.binding_kind
            && left.source == right.source
            && left.ordinal == right.ordinal
            && left.symbol_index == right.symbol_index
            && left.is_weak == right.is_weak
    });

    if dyld.stubs.iter().any(|stub| stub.section.is_some()) {
        dyld.stubs.retain(|stub| stub.section.is_some());
    }

    dyld.stubs.sort_by_key(|stub| {
        (
            stub.stub_address,
            stub.pointer_address.unwrap_or_default(),
            stub.binding_ordinal.unwrap_or_default(),
            stub_kind_rank(&stub.stub_kind),
            binding_source_rank(stub.source),
            stub.dylib.clone().unwrap_or_default(),
            stub.name.clone().unwrap_or_default(),
        )
    });
    dyld.stubs.dedup_by(|left, right| {
        left.stub_address == right.stub_address
            && left.section == right.section
            && left.pointer_section == right.pointer_section
            && left.pointer_address == right.pointer_address
            && left.helper_address == right.helper_address
            && left.binding_ordinal == right.binding_ordinal
            && left.stub_kind == right.stub_kind
            && left.dylib == right.dylib
            && left.name == right.name
            && left.source == right.source
    });
    Ok(())
}

fn is_special_indirect_symbol(symbol_index: u32) -> bool {
    symbol_index == INDIRECT_SYMBOL_LOCAL.0
        || symbol_index == (INDIRECT_SYMBOL_LOCAL.0 | INDIRECT_SYMBOL_ABS.0)
}

fn binding_source_rank(source: ImportBindingSource) -> u8 {
    match source {
        ImportBindingSource::IndirectSymbol => 0,
        ImportBindingSource::ChainedFixup => 1,
        ImportBindingSource::Stub => 2,
        ImportBindingSource::Other => 3,
    }
}

fn stub_kind_rank(kind: &StubKind) -> u8 {
    match kind {
        StubKind::Lazy => 0,
        StubKind::NonLazy => 1,
    }
}

/// Why the stub helpers were not read.
enum StubHelperError {
    /// The helper section or its entries are bad.
    Fault(MachoError),
    /// The lazy bind stream was skipped, so a helper has no record to match;
    /// the skipped stream has its own diagnostic.
    LazyBindSkipped,
}

impl From<MachoError> for StubHelperError {
    fn from(error: MachoError) -> Self {
        Self::Fault(error)
    }
}

fn populate_stub_helpers(
    macho_file: &MachOFile64<'_, object::Endianness>,
    lazy_bindings_by_sequence: &BTreeMap<u32, LazyBindMetadata<'_>>,
    lazy_bind_skipped: bool,
    dyld: &mut DyldMetadata,
) -> std::result::Result<(), StubHelperError> {
    let Some(helper_section) = macho_file
        .sections()
        .find(|section| section.name().unwrap_or_default() == "__stub_helper")
    else {
        return Ok(());
    };

    let mut lazy_stubs_by_pointer = dyld
        .stubs
        .iter_mut()
        .filter(|stub| stub.stub_kind == StubKind::Lazy)
        .filter_map(|stub| {
            stub.pointer_address
                .map(|pointer_address| (pointer_address, stub))
        })
        .collect::<BTreeMap<_, _>>();
    if lazy_stubs_by_pointer.is_empty() {
        return Ok(());
    }

    let (file_offset, file_size) = helper_section.file_range().unwrap_or((0, 0));
    let start = usize::try_from(file_offset).map_err(|_| {
        MachoError::MalformedDyldPayload("invalid __stub_helper file offset".to_string())
    })?;
    let size = usize::try_from(file_size).map_err(|_| {
        MachoError::MalformedDyldPayload("invalid __stub_helper file size".to_string())
    })?;
    let end = start.checked_add(size).ok_or_else(|| {
        MachoError::MalformedDyldPayload("invalid __stub_helper file range".to_string())
    })?;
    let helper_bytes = bytes_slice(macho_file, start, end).ok_or_else(|| {
        MachoError::MalformedDyldPayload("truncated __stub_helper section".to_string())
    })?;

    let helper_entries = decode_stub_helper_entries(helper_section.address(), helper_bytes)?;
    if helper_entries.is_empty() {
        return Err(MachoError::MalformedDyldPayload(
            "__stub_helper section did not contain any decodable helper entries".to_string(),
        )
        .into());
    }

    for helper_entry in helper_entries {
        let Some(lazy_binding) = lazy_bindings_by_sequence.get(&helper_entry.lazy_bind_offset)
        else {
            if lazy_bind_skipped {
                return Err(StubHelperError::LazyBindSkipped);
            }
            return Err(MachoError::MalformedDyldPayload(format!(
                "missing lazy bind sequence for helper offset {:#x}",
                helper_entry.lazy_bind_offset
            ))
            .into());
        };
        let stub = lazy_stubs_by_pointer
            .get_mut(&lazy_binding.address)
            .ok_or_else(|| {
                MachoError::MalformedDyldPayload(format!(
                    "missing lazy stub for helper offset {:#x} at pointer {:#x}",
                    helper_entry.lazy_bind_offset, lazy_binding.address
                ))
            })?;
        stub.helper_address = Some(helper_entry.helper_address);
        dyld.stub_helpers.push(StubHelperEntry {
            helper_address: helper_entry.helper_address,
            target_stub: Some(stub.stub_address),
            stub_section: stub.section.clone(),
            pointer_address: stub.pointer_address,
            pointer_section: stub.pointer_section.clone(),
            binding_ordinal: stub.binding_ordinal,
            dylib: Some(lazy_binding.dylib.to_string()),
            name: Some(lazy_binding.name.to_string()),
        });
    }

    dyld.stub_helpers.sort_by_key(|entry| {
        (
            entry.helper_address,
            entry.target_stub.unwrap_or_default(),
            entry.stub_section.clone().unwrap_or_default(),
            entry.pointer_address.unwrap_or_default(),
            entry.pointer_section.clone().unwrap_or_default(),
            entry.binding_ordinal.unwrap_or_default(),
            entry.dylib.clone().unwrap_or_default(),
            entry.name.clone().unwrap_or_default(),
        )
    });
    dyld.stub_helpers.dedup_by(|left, right| {
        left.helper_address == right.helper_address
            && left.target_stub == right.target_stub
            && left.stub_section == right.stub_section
            && left.pointer_address == right.pointer_address
            && left.pointer_section == right.pointer_section
            && left.binding_ordinal == right.binding_ordinal
            && left.dylib == right.dylib
            && left.name == right.name
    });
    Ok(())
}

fn normalize_import_name(name: &str) -> String {
    name.trim_start_matches('_').to_ascii_lowercase()
}

#[derive(Debug, Clone)]
struct IndirectSymbolMetadata {
    /// The symbol name as the symbol table spells it.
    raw_name: String,
    normalized_name: String,
    ordinal: Option<u32>,
    dylib: Option<String>,
}

#[derive(Debug)]
struct ResolvedIndirectSymbol<'a> {
    ordinal: Option<u32>,
    import: &'a Import,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PointerBindingKind {
    Lazy,
    NonLazy,
}

#[derive(Debug, Clone)]
struct PointerSlotMetadata {
    pointer_address: u64,
    section_name: String,
    binding_kind: PointerBindingKind,
    ordinal: Option<u32>,
    dylib: String,
    name: String,
}

fn select_pointer_slot_for_stub<'a>(
    slots: &'a [PointerSlotMetadata],
    resolution: &ResolvedIndirectSymbol<'_>,
    _symbol_index: u32,
) -> Result<Option<&'a PointerSlotMetadata>> {
    if slots.is_empty() {
        return Ok(None);
    }

    // Many binaries import dozens of symbols from one dylib, so several
    // slots legitimately share an ordinal — refine by dylib+name before
    // declaring anything ambiguous.
    let mut candidates: Vec<&PointerSlotMetadata> = Vec::new();
    if let Some(ordinal) = resolution.ordinal {
        candidates = slots
            .iter()
            .filter(|slot| slot.ordinal == Some(ordinal))
            .collect();
    }
    if candidates.is_empty() {
        candidates = slots.iter().collect();
    }

    let dylib_name_matches = candidates
        .iter()
        .copied()
        .filter(|slot| {
            slot.dylib == resolution.import.dylib
                && normalize_import_name(&slot.name)
                    == normalize_import_name(&resolution.import.name)
        })
        .collect::<Vec<_>>();
    if !dylib_name_matches.is_empty() {
        // Real binaries legitimately bind one symbol through several
        // pointer slots (a lazy arm plus a non-lazy GOT entry). Stub
        // annotations prefer the lazy arm; otherwise the first slot
        // (slots are collected in section order) — deterministic, never
        // an error.
        return Ok(dylib_name_matches
            .iter()
            .copied()
            .find(|slot| slot.binding_kind == PointerBindingKind::Lazy)
            .or_else(|| dylib_name_matches.first().copied()));
    }

    // Name-based refinement found nothing (stripped ordinal, unusual
    // naming): fall back to lazy slots, then a single remaining candidate.
    let lazy_matches = candidates
        .iter()
        .copied()
        .filter(|slot| slot.binding_kind == PointerBindingKind::Lazy)
        .collect::<Vec<_>>();
    if lazy_matches.len() == 1 {
        return Ok(lazy_matches.first().copied());
    }
    if candidates.len() == 1 {
        return Ok(candidates.first().copied());
    }
    // Several same-ordinal slots with no name agreement: still no reason
    // to fail the whole load — pick deterministically and continue.
    if !lazy_matches.is_empty() {
        return Ok(lazy_matches.first().copied());
    }
    Ok(candidates.first().copied())
}

#[derive(Debug, Clone)]
struct LazyBindMetadata<'a> {
    address: u64,
    name: &'a str,
    dylib: &'a str,
}

#[derive(Debug, Clone, Copy)]
struct StubHelperDecodeEntry {
    helper_address: u64,
    lazy_bind_offset: u32,
}

fn bytes_slice<'data>(
    macho_file: &MachOFile64<'data, object::Endianness>,
    start: usize,
    end: usize,
) -> Option<&'data [u8]> {
    let bytes = macho_file.data();
    bytes.get(start..end)
}

fn decode_stub_helper_entries(
    section_address: u64,
    helper_bytes: &[u8],
) -> Result<Vec<StubHelperDecodeEntry>> {
    let Some(entry_start) = find_stub_helper_entry_start(section_address, helper_bytes) else {
        return Err(MachoError::MalformedDyldPayload(format!(
            "__stub_helper section at {section_address:#x} (size={:#x}) did not contain a decodable helper trampoline",
            helper_bytes.len()
        )));
    };
    validate_stub_helper_trampoline(section_address, helper_bytes, entry_start)?;

    let mut entries = Vec::new();
    let mut cursor = entry_start;
    let remaining_table = helper_bytes.len().saturating_sub(entry_start);
    if remaining_table % 12 != 0 {
        return Err(MachoError::MalformedDyldPayload(
            "__stub_helper table is not a multiple of 12-byte entries".to_string(),
        ));
    }
    let section_end = section_address.saturating_add(helper_bytes.len() as u64);
    while cursor < helper_bytes.len() {
        let remaining = helper_bytes.len().saturating_sub(cursor);
        if remaining < 12 {
            return Err(MachoError::MalformedDyldPayload(
                "truncated __stub_helper entry".to_string(),
            ));
        }
        let ldr = read_u32_le(&helper_bytes[cursor..cursor + 4]);
        let branch = read_u32_le(&helper_bytes[cursor + 4..cursor + 8]);
        let helper_address = section_address.saturating_add(cursor as u64);
        if !is_stub_helper_literal_load(ldr) {
            return Err(MachoError::MalformedDyldPayload(format!(
                "unexpected __stub_helper literal-load instruction {ldr:#010x} at {helper_address:#x}"
            )));
        }
        let branch_target =
            decode_unconditional_branch_target(helper_address.saturating_add(4), branch)
                .ok_or_else(|| {
                    MachoError::MalformedDyldPayload(format!(
                        "unexpected __stub_helper branch instruction {branch:#010x} at {:#x}",
                        helper_address.saturating_add(4),
                    ))
                })?;
        if branch_target != section_address {
            return Err(MachoError::MalformedDyldPayload(format!(
                "__stub_helper branch target {branch_target:#x} did not point at trampoline base {section_address:#x}"
            )));
        }
        let literal_target = decode_literal_load_target(helper_address, ldr).ok_or_else(|| {
            MachoError::MalformedDyldPayload(format!(
                "failed to decode __stub_helper literal-load target at {helper_address:#x}"
            ))
        })?;
        if !(section_address..section_end).contains(&literal_target) {
            return Err(MachoError::MalformedDyldPayload(format!(
                "__stub_helper literal target {literal_target:#x} is out of section range"
            )));
        }
        let literal_offset = literal_target.saturating_sub(section_address) as usize;
        let Some(literal_bytes) =
            helper_bytes.get(literal_offset..literal_offset.saturating_add(4))
        else {
            return Err(MachoError::MalformedDyldPayload(format!(
                "__stub_helper literal target {literal_target:#x} is truncated"
            )));
        };
        let literal = read_u32_le(literal_bytes);
        entries.push(StubHelperDecodeEntry {
            helper_address,
            lazy_bind_offset: literal,
        });
        cursor = cursor.saturating_add(12);
    }
    Ok(entries)
}

fn validate_stub_helper_trampoline(
    section_address: u64,
    helper_bytes: &[u8],
    entry_start: usize,
) -> Result<()> {
    if entry_start == 0 {
        return Ok(());
    }
    if entry_start != 24 || helper_bytes.len() < entry_start {
        return Err(MachoError::MalformedDyldPayload(format!(
            "unsupported __stub_helper trampoline size before helper entries: {entry_start}"
        )));
    }

    let words = helper_bytes[..entry_start]
        .chunks_exact(4)
        .map(read_u32_le)
        .collect::<Vec<_>>();
    let checks = [
        is_stub_helper_trampoline_adrp_x17(words[0]),
        is_stub_helper_trampoline_add_x17(words[1]),
        words[2] == 0xa9bf47f0,
        is_stub_helper_trampoline_adrp_x16(words[3]),
        is_stub_helper_trampoline_ldr_x16(words[4]),
        words[5] == 0xd61f0200,
    ];
    if let Some(index) = checks.iter().position(|value| !value) {
        let address = section_address.saturating_add((index * 4) as u64);
        return Err(MachoError::MalformedDyldPayload(format!(
            "unexpected __stub_helper literal-load instruction or trampoline opcode {:#010x} at {address:#x}",
            words[index]
        )));
    }
    Ok(())
}

fn find_stub_helper_entry_start(section_address: u64, helper_bytes: &[u8]) -> Option<usize> {
    let section_end = section_address.checked_add(helper_bytes.len() as u64)?;
    for offset in (0..helper_bytes.len().saturating_sub(11)).step_by(4) {
        let ldr = read_u32_le(&helper_bytes[offset..offset + 4]);
        let branch = read_u32_le(&helper_bytes[offset + 4..offset + 8]);
        let helper_address = section_address.saturating_add(offset as u64);
        let literal_target = decode_literal_load_target(helper_address, ldr);
        if is_stub_helper_literal_load(ldr)
            && decode_unconditional_branch_target(helper_address.saturating_add(4), branch)
                == Some(section_address)
            && literal_target.is_some_and(|target| (section_address..section_end).contains(&target))
        {
            return Some(offset);
        }
    }
    None
}

fn is_stub_helper_literal_load(word: u32) -> bool {
    word & 0xff00_001f == 0x1800_0010
}

fn is_stub_helper_trampoline_adrp_x17(word: u32) -> bool {
    word & 0x9f00_001f == 0x9000_0011
}

fn is_stub_helper_trampoline_add_x17(word: u32) -> bool {
    word & 0xffc0_03ff == 0x9100_0231
}

fn is_stub_helper_trampoline_adrp_x16(word: u32) -> bool {
    word & 0x9f00_001f == 0x9000_0010
}

fn is_stub_helper_trampoline_ldr_x16(word: u32) -> bool {
    word & 0xffc0_03ff == 0xf940_0210
}

fn decode_unconditional_branch_target(instruction_address: u64, word: u32) -> Option<u64> {
    if word & 0x7c00_0000 != 0x1400_0000 {
        return None;
    }
    let imm26 = (word & 0x03ff_ffff) as i32;
    let signed = (imm26 << 6) >> 6;
    let delta = i64::from(signed) * 4;
    if delta >= 0 {
        instruction_address.checked_add(delta as u64)
    } else {
        instruction_address.checked_sub(delta.unsigned_abs())
    }
}

fn decode_literal_load_target(instruction_address: u64, word: u32) -> Option<u64> {
    if !is_stub_helper_literal_load(word) {
        return None;
    }
    let imm19 = ((word >> 5) & 0x7ffff) as i32;
    let signed = (imm19 << 13) >> 13;
    let delta = i64::from(signed) * 4;
    if delta >= 0 {
        instruction_address.checked_add(delta as u64)
    } else {
        instruction_address.checked_sub(delta.unsigned_abs())
    }
}

fn read_u32_le(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[cfg(test)]
mod tests {
    use super::{
        flat_lookup_only, normalize_import_name, resolve_dylib_name_from_ordinal,
        resolve_import_for_indirect_symbol,
    };
    use damsel_core::Import;
    use std::collections::BTreeMap;

    #[test]
    fn flat_lookup_names_are_compared_exactly() {
        let rows = [
            ("_Foo", "flat-lookup"),
            ("_foo", "@rpath/libml1.dylib"),
            ("__bar", "flat-lookup"),
            ("_bar", "@rpath/libml1.dylib"),
            ("_both", "flat-lookup"),
            ("_both", "@rpath/libml2.dylib"),
            ("_only", "flat-lookup"),
        ];
        let mut names = flat_lookup_only(rows.into_iter())
            .into_iter()
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, ["_Foo", "__bar", "_only"]);
    }

    #[test]
    fn flat_namespace_image_names_no_library_for_its_indirect_symbols() {
        // import-lazy is two-level and its undefined symbols carry library
        // ordinals. The same bytes with MH_TWOLEVEL cleared (the 32-bit flags
        // field of the header at offset 24) are a flat-namespace image: the
        // ordinals are not libraries there.
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/import-lazy");
        let mut bytes = std::fs::read(path).expect("read fixture");
        let metadata_dylibs = |bytes: &[u8]| {
            let macho = goblin::mach::MachO::parse(bytes, 0).expect("parse");
            super::build_indirect_symbol_metadata(&macho, &Default::default())
                .into_values()
                .map(|entry| (entry.ordinal, entry.dylib))
                .collect::<Vec<_>>()
        };
        let twolevel = metadata_dylibs(&bytes);
        assert!(
            twolevel
                .iter()
                .any(|(ordinal, dylib)| ordinal.is_some_and(|o| o != 0) && dylib.is_some()),
            "{twolevel:?}"
        );
        let flags = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
        assert_ne!(flags & object::macho::MH_TWOLEVEL.0, 0);
        bytes[24..28].copy_from_slice(&(flags & !object::macho::MH_TWOLEVEL.0).to_le_bytes());
        let flat = metadata_dylibs(&bytes);
        assert!(flat.iter().all(|(_, dylib)| dylib.is_none()), "{flat:?}");
    }

    #[test]
    fn dylib_ordinals_are_one_based_and_skip_special_ordinals() {
        let libs = ["/usr/lib/libA.dylib", "/usr/lib/libB.dylib"];

        assert_eq!(
            resolve_dylib_name_from_ordinal(&libs, 0x00).as_deref(),
            Some("self")
        );
        assert_eq!(
            resolve_dylib_name_from_ordinal(&libs, 0x01).as_deref(),
            Some("/usr/lib/libA.dylib")
        );
        assert_eq!(
            resolve_dylib_name_from_ordinal(&libs, 0x02).as_deref(),
            Some("/usr/lib/libB.dylib")
        );
        assert_eq!(resolve_dylib_name_from_ordinal(&libs, 0x03), None);
        assert_eq!(
            resolve_dylib_name_from_ordinal(&libs, 0xfe).as_deref(),
            Some("flat-lookup")
        );
        assert_eq!(
            resolve_dylib_name_from_ordinal(&libs, 0xff).as_deref(),
            Some("main-executable")
        );
    }

    #[test]
    fn dylib_ordinals_tolerate_goblin_self_prefixed_lib_lists() {
        let libs = [
            "self",
            "@rpath/libdupalpha.dylib",
            "@rpath/libdupbeta.dylib",
            "/usr/lib/libSystem.B.dylib",
        ];

        assert_eq!(
            resolve_dylib_name_from_ordinal(&libs, 0x00).as_deref(),
            Some("self")
        );
        assert_eq!(
            resolve_dylib_name_from_ordinal(&libs, 0x01).as_deref(),
            Some("@rpath/libdupalpha.dylib")
        );
        assert_eq!(
            resolve_dylib_name_from_ordinal(&libs, 0x02).as_deref(),
            Some("@rpath/libdupbeta.dylib")
        );
        assert_eq!(
            resolve_dylib_name_from_ordinal(&libs, 0x03).as_deref(),
            Some("/usr/lib/libSystem.B.dylib")
        );
        assert_eq!(
            resolve_dylib_name_from_ordinal(&libs, 0xff).as_deref(),
            Some("main-executable")
        );
    }

    #[test]
    fn dynamic_lookup_ordinal_can_still_name_legacy_254th_library() {
        let libs = (1..=254)
            .map(|index| format!("/usr/lib/lib{index}.dylib"))
            .collect::<Vec<_>>();
        let refs = libs.iter().map(String::as_str).collect::<Vec<_>>();

        assert_eq!(
            resolve_dylib_name_from_ordinal(&refs, 0xfe).as_deref(),
            Some("/usr/lib/lib254.dylib")
        );
        assert_eq!(
            resolve_dylib_name_from_ordinal(&refs, 0xff).as_deref(),
            Some("main-executable")
        );

        let mut self_prefixed = Vec::with_capacity(255);
        self_prefixed.push("self".to_string());
        self_prefixed.extend(libs);
        let self_prefixed_refs = self_prefixed.iter().map(String::as_str).collect::<Vec<_>>();
        assert_eq!(
            resolve_dylib_name_from_ordinal(&self_prefixed_refs, 0xfe).as_deref(),
            Some("/usr/lib/lib254.dylib")
        );
    }

    #[test]
    fn indirect_symbol_resolution_prefers_exact_ordinal_dylib_match() {
        let imports = vec![
            import("_shared", "/usr/lib/libA.dylib", Some(0x1000)),
            import("_shared", "/usr/lib/libB.dylib", Some(0x2000)),
        ];
        let (by_name, by_dylib_and_name) = import_indexes(&imports);

        let resolved = resolve_import_for_indirect_symbol(
            7,
            "shared",
            Some(2),
            Some("/usr/lib/libB.dylib"),
            &by_name,
            &by_dylib_and_name,
        )
        .expect("resolve exact ordinal dylib match")
        .expect("matched import");

        assert_eq!(resolved.dylib, "/usr/lib/libB.dylib");
        assert_eq!(resolved.address, Some(0x2000));
    }

    #[test]
    fn indirect_symbol_resolution_falls_back_to_unique_name_on_stale_cache_ordinal() {
        let imports = vec![import(
            "_block_copy",
            "/usr/lib/libSystem.B.dylib",
            Some(0x3000),
        )];
        let (by_name, by_dylib_and_name) = import_indexes(&imports);

        let resolved = resolve_import_for_indirect_symbol(
            1348,
            "block_copy",
            Some(6),
            Some("/usr/lib/libc++.1.dylib"),
            &by_name,
            &by_dylib_and_name,
        )
        .expect("resolve unique import name despite stale ordinal dylib")
        .expect("matched import");

        assert_eq!(resolved.dylib, "/usr/lib/libSystem.B.dylib");
        assert_eq!(resolved.name, "_block_copy");
    }

    #[test]
    fn indirect_symbol_resolution_collapses_duplicate_same_dylib_rows() {
        let swift_symbol = "$s19collectionsinternal9bigstringvyacsscfc";
        let imports = vec![
            import(
                swift_symbol,
                "/System/Library/PrivateFrameworks/CollectionsInternal.framework/Versions/A/CollectionsInternal",
                Some(0x4000),
            ),
            import(
                swift_symbol,
                "/System/Library/PrivateFrameworks/CollectionsInternal.framework/Versions/A/CollectionsInternal",
                Some(0x4010),
            ),
        ];
        let (by_name, by_dylib_and_name) = import_indexes(&imports);

        let resolved = resolve_import_for_indirect_symbol(
            100306,
            &normalize_import_name(swift_symbol),
            Some(20),
            Some("/System/Library/Frameworks/Combine.framework/Versions/A/Combine"),
            &by_name,
            &by_dylib_and_name,
        )
        .expect("resolve duplicate same-dylib rows deterministically")
        .expect("matched import");

        assert_eq!(
            resolved.dylib,
            "/System/Library/PrivateFrameworks/CollectionsInternal.framework/Versions/A/CollectionsInternal"
        );
        assert_eq!(resolved.address, Some(0x4000));
    }

    #[test]
    fn indirect_symbol_resolution_rejects_true_cross_dylib_ambiguity() {
        let imports = vec![
            import("_shared", "/usr/lib/libA.dylib", Some(0x1000)),
            import("_shared", "/usr/lib/libB.dylib", Some(0x2000)),
        ];
        let (by_name, by_dylib_and_name) = import_indexes(&imports);

        let error = resolve_import_for_indirect_symbol(
            42,
            "shared",
            Some(3),
            Some("/usr/lib/libC.dylib"),
            &by_name,
            &by_dylib_and_name,
        )
        .expect_err("true cross-dylib ambiguity should fail");

        assert!(
            error
                .to_string()
                .contains("ambiguous across 2 imports for ordinal Some(3)"),
            "{error}"
        );
    }

    fn import(name: &str, dylib: &str, address: Option<u64>) -> Import {
        Import {
            name: name.to_string(),
            dylib: dylib.to_string(),
            address,
            offset: None,
            addend: 0,
            is_lazy: false,
            is_weak: false,
        }
    }

    fn import_indexes<'a>(
        imports: &'a [Import],
    ) -> (
        BTreeMap<String, Vec<&'a Import>>,
        BTreeMap<(String, String), &'a Import>,
    ) {
        let mut by_name = BTreeMap::<String, Vec<&Import>>::new();
        let mut by_dylib_and_name = BTreeMap::<(String, String), &Import>::new();
        for import in imports {
            let normalized_name = normalize_import_name(&import.name);
            by_name
                .entry(normalized_name.clone())
                .or_default()
                .push(import);
            by_dylib_and_name
                .entry((normalized_name, import.dylib.clone()))
                .or_insert(import);
        }
        (by_name, by_dylib_and_name)
    }
}

/// `flat_lookup_names` are the exact names that stand for dynamic lookup and
/// not for the 254th library when the ordinal is the ambiguous 0xfe.
fn build_indirect_symbol_metadata(
    macho: &goblin::mach::MachO<'_>,
    flat_lookup_names: &HashSet<String>,
) -> BTreeMap<usize, IndirectSymbolMetadata> {
    let mut result = BTreeMap::new();
    let twolevel = macho.header.flags & object::macho::MH_TWOLEVEL.0 != 0;
    let Some(symbols) = macho.symbols.as_ref() else {
        return result;
    };
    let Some(dysymtab) = macho
        .load_commands
        .iter()
        .find_map(|command| match &command.command {
            goblin::mach::load_command::CommandVariant::Dysymtab(command) => Some(command),
            _ => None,
        })
    else {
        return result;
    };

    // The range is two 4-byte header fields. Past the symbol table every
    // index fails, so the walk stops at the table's end and the work is set
    // by the file, not by the header.
    let symbol_count = macho
        .load_commands
        .iter()
        .find_map(|command| match &command.command {
            goblin::mach::load_command::CommandVariant::Symtab(command) => {
                Some(command.nsyms as usize)
            }
            _ => None,
        })
        .unwrap_or(0);
    let start = dysymtab.iundefsym as usize;
    let end = start
        .saturating_add(dysymtab.nundefsym as usize)
        .min(symbol_count);
    for symbol_index in start..end {
        let Ok((name, nlist)) = symbols.get(symbol_index) else {
            continue;
        };
        let ordinal = ((nlist.n_desc >> 8) & 0xff) as u32;
        // A flat-namespace image carries no library ordinal in n_desc; the
        // symbol table reader (`dysymtab_symbols`) agrees.
        let dylib = if twolevel {
            if ordinal == crate::dysymtab_symbols::DYNAMIC_LOOKUP_ORDINAL as u32
                && flat_lookup_names.contains(name)
            {
                // The exact name decides, as it does for the import rows.
                Some(FLAT_LOOKUP_DYLIB.to_string())
            } else {
                resolve_dylib_name_from_ordinal(macho.libs.as_slice(), ordinal)
            }
        } else {
            None
        };
        result.insert(
            symbol_index,
            IndirectSymbolMetadata {
                raw_name: name.to_string(),
                normalized_name: normalize_import_name(name),
                ordinal: Some(ordinal),
                dylib,
            },
        );
    }
    result
}

fn resolve_dylib_name_from_ordinal(libs: &[&str], ordinal: u32) -> Option<String> {
    // The legacy rule shared with `dysymtab_symbols`: 0xfe names the 254th
    // library when that many are linked, and is dynamic lookup otherwise.
    // `collect_imports` lets the bind rows and chained imports overrule the
    // 254th library.
    const SELF_LIBRARY_ORDINAL: u32 = crate::dysymtab_symbols::SELF_LIBRARY_ORDINAL as u32;
    const DYNAMIC_LOOKUP_ORDINAL: u32 = crate::dysymtab_symbols::DYNAMIC_LOOKUP_ORDINAL as u32;
    const EXECUTABLE_ORDINAL: u32 = crate::dysymtab_symbols::EXECUTABLE_ORDINAL as u32;
    const LEGACY_LIBRARY_COUNT: usize = crate::dysymtab_symbols::AMBIGUOUS_LIBRARY_COUNT;

    let has_self_prefix = libs
        .first()
        .is_some_and(|name| name.is_empty() || *name == "self");
    let loaded_library_count = libs.len().saturating_sub(usize::from(has_self_prefix));
    match ordinal {
        SELF_LIBRARY_ORDINAL => return Some(SELF_DYLIB.to_string()),
        EXECUTABLE_ORDINAL => return Some(MAIN_EXECUTABLE_DYLIB.to_string()),
        DYNAMIC_LOOKUP_ORDINAL if loaded_library_count < LEGACY_LIBRARY_COUNT => {
            return Some(FLAT_LOOKUP_DYLIB.to_string());
        }
        _ => {}
    }

    let library_index = if has_self_prefix {
        ordinal as usize
    } else {
        ordinal.checked_sub(1)? as usize
    };
    libs.get(library_index)
        .copied()
        .filter(|name| !name.is_empty() && *name != "self")
        .map(ToString::to_string)
}

fn resolve_indirect_symbol<'a>(
    macho_file: &'a MachOFile64<'a, object::Endianness>,
    symbol_index: SymbolIndex,
    metadata: &BTreeMap<usize, IndirectSymbolMetadata>,
    imports_by_name: &BTreeMap<String, Vec<&'a Import>>,
    imports_by_dylib_and_name: &BTreeMap<(String, String), &'a Import>,
    imports_by_dylib_and_exact_name: &BTreeMap<(String, String), &'a Import>,
) -> Result<Option<ResolvedIndirectSymbol<'a>>> {
    let metadata_entry = metadata.get(&symbol_index.0);
    let (raw_name, normalized_name, ordinal, dylib_name) = if let Some(entry) = metadata_entry {
        (
            entry.raw_name.clone(),
            entry.normalized_name.clone(),
            entry.ordinal,
            entry.dylib.clone(),
        )
    } else {
        let symbol = macho_file.symbol_by_index(symbol_index).map_err(|error| {
            MachoError::MalformedDyldPayload(format!(
                "failed to resolve indirect symbol index {}: {error}",
                symbol_index.0
            ))
        })?;
        let raw_name = symbol.name().map_err(|error| {
            MachoError::MalformedDyldPayload(format!(
                "failed to read indirect symbol {} name: {error}",
                symbol_index.0
            ))
        })?;
        let raw_name = raw_name.to_string();
        (
            raw_name.clone(),
            normalize_import_name(&raw_name),
            None,
            None,
        )
    };

    let import = resolve_import_for_indirect_symbol(
        symbol_index.0,
        &normalized_name,
        ordinal,
        dylib_name.as_deref(),
        imports_by_name,
        imports_by_dylib_and_name,
    )?;
    // The folded name can match several imports of one library (`_foo`,
    // `__foo`, `_Foo`); the row with the exact name of the symbol is the one
    // that the symbol binds.
    let import = import.map(|found| {
        if found.name == raw_name {
            return found;
        }
        imports_by_dylib_and_exact_name
            .get(&(raw_name.clone(), found.dylib.clone()))
            .copied()
            .unwrap_or(found)
    });
    Ok(import.map(|import| ResolvedIndirectSymbol { ordinal, import }))
}

fn resolve_import_for_indirect_symbol<'a>(
    symbol_index: usize,
    normalized_name: &str,
    ordinal: Option<u32>,
    dylib_name: Option<&str>,
    imports_by_name: &BTreeMap<String, Vec<&'a Import>>,
    imports_by_dylib_and_name: &BTreeMap<(String, String), &'a Import>,
) -> Result<Option<&'a Import>> {
    if let Some(dylib) = dylib_name {
        if let Some(import) = imports_by_dylib_and_name
            .get(&(normalized_name.to_string(), dylib.to_string()))
            .copied()
        {
            return Ok(Some(import));
        }

        let name_matches = imports_by_name.get(normalized_name);
        match name_matches.map_or(0, Vec::len) {
            0 => Err(MachoError::MalformedDyldPayload(format!(
                "indirect symbol {symbol_index} ({normalized_name}) did not resolve to import {dylib}"
            ))),
            1 => {
                // Some projected dyld-cache images preserve nlist ordinals that
                // disagree with the import table. A unique import-name match is
                // still deterministic; ambiguous names remain rejected below.
                Ok(name_matches.and_then(|matches| matches.first()).copied())
            }
            count => {
                if let Some(matches) = name_matches {
                    let distinct_dylibs = matches
                        .iter()
                        .map(|import| import.dylib.as_str())
                        .collect::<BTreeSet<_>>();
                    if distinct_dylibs.len() == 1 {
                        return Ok(matches.first().copied());
                    }
                }
                let candidates = name_matches
                    .map(|matches| {
                        matches
                            .iter()
                            .map(|import| import.dylib.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                Err(MachoError::MalformedDyldPayload(format!(
                    "indirect symbol {symbol_index} ({normalized_name}) is ambiguous across {count} imports for ordinal {ordinal:?}: ordinal dylib={dylib} candidates=[{candidates}]"
                )))
            }
        }
    } else {
        match imports_by_name.get(normalized_name) {
            None => Ok(None),
            Some(matches) if matches.len() == 1 => Ok(Some(matches[0])),
            // One symbol bound at several slots (called and stored in data)
            // is several rows of one library: any of them names it.
            Some(matches)
                if matches
                    .iter()
                    .all(|import| import.dylib == matches[0].dylib) =>
            {
                Ok(Some(matches[0]))
            }
            Some(matches) => Err(MachoError::MalformedDyldPayload(format!(
                "indirect symbol {symbol_index} ({normalized_name}) is ambiguous across {} imports",
                matches.len()
            ))),
        }
    }
}

fn collect_relocations<'a>(file: &object::File<'a, &'a [u8]>) -> Result<Vec<Relocation>> {
    let mut relocations = Vec::new();

    for section in file.sections() {
        let section_name = format!(
            "{}:{}",
            section.segment_name().ok().flatten().unwrap_or_default(),
            section.name().unwrap_or_default()
        );
        for (offset, relocation) in section.relocations() {
            let (kind, encoding) = object_compat::relocation_kind_and_encoding(file, &relocation);
            let target = match object_compat::relocation_target(&relocation) {
                RelocationTarget::Symbol(index) => file
                    .symbol_by_index(index)
                    .ok()
                    .and_then(|symbol| symbol.name().ok().map(str::to_string))
                    .unwrap_or_else(|| format!("symbol#{index:?}")),
                RelocationTarget::Section(index) => file
                    .section_by_index(index)
                    .ok()
                    .and_then(|section| section.name().ok().map(str::to_string))
                    .unwrap_or_else(|| format!("section#{index:?}")),
                RelocationTarget::Absolute => "absolute".to_string(),
                other => format!("{other:?}"),
            };

            relocations.push(Relocation {
                section: section_name.clone(),
                address: section.address().saturating_add(offset),
                size: relocation.size(),
                kind: format!("{kind:?}"),
                encoding: format!("{encoding:?}"),
                target,
                addend: relocation.addend(),
            });
        }
    }

    relocations.sort_by_key(|relocation| relocation.address);
    Ok(relocations)
}
