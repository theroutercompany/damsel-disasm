//! ELF image model (Wave 5B): format-neutral vocabulary mirroring
//! `BinaryImage`'s role. No Mach-O types cross this boundary.

use damsel_core::{
    Annotation, Architecture, ControlFlowClass, DecodeError, DecodedInstruction,
    DisassemblyLimit, DisassemblyOptions, ImportBindingSource, Reference, StubKind,
};

/// A loaded ELF64 image. Owns its bytes (mirroring `BinaryImage`) so
/// analysis passes can decode windows and read strings.
#[derive(Clone)]
pub struct ElfImage {
    pub(crate) label: Option<String>,
    /// The file's bytes as they are on disk (identity, content hash).
    pub(crate) data: std::sync::Arc<[u8]>,
    /// PT_LOAD mapping for vaddr→file-offset reads; for an object file,
    /// its laid-out sections with file bytes.
    pub(crate) loads: LoadMap, // (vaddr, filesz, offset)
    /// Object file: the file's bytes with the applied relocations written
    /// in, which `loads` maps. `None` for a linked file, whose mapped
    /// bytes are `data`.
    pub(crate) relocated: Option<std::sync::Arc<[u8]>>,
    /// Object file: `[start, end)` of each relocation field of a mapped
    /// section that was left as the file has it, sorted.
    pub(crate) unapplied: Vec<(u64, u64)>,
    /// Object file: no relocation was applied at all (see
    /// `object_file`), so every instruction holds the file's fields.
    pub(crate) unrelocated: bool,
    /// The dynamic section binds every slot at load (`-z now`).
    pub(crate) bind_now: bool,
    /// The named PLT entries, found on first use (`crate::plt`).
    pub(crate) plt: std::sync::Arc<std::sync::OnceLock<Vec<crate::plt::PltEntry>>>,
    /// Bytes of PLT code decoded by the scan so far (`crate::plt`).
    pub(crate) plt_decoded: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// ELF class/machine identity summary.
    pub architecture: Architecture,
    /// `ET_EXEC` (static-position) or `ET_DYN` (PIE / shared object).
    pub is_position_independent: bool,
    /// `ET_REL`: an object file that is not linked (`cc -c` output). The
    /// loader lays its sections out from 0x1000 and applies its call and
    /// PC-relative relocations (`crate::object_file` has the rules).
    pub is_relocatable: bool,
    /// Object file: the undefined symbols that its relocations name, each
    /// at its slot after the laid-out sections. Empty for a linked file.
    pub externals: Vec<ElfExternal>,
    /// Entry point (`e_entry`); 0 when the file has none.
    pub entry_address: u64,
    /// `.note.gnu.build-id` hex string when present (diffing identity).
    pub build_id: Option<String>,
    /// SONAME (`DT_SONAME`) when present.
    pub soname: Option<String>,
    pub segments: Vec<ElfSegment>,
    pub sections: Vec<ElfSection>,
    /// dynsym + symtab symbols (dynsym first).
    pub symbols: Vec<ElfSymbol>,
    /// Dynamic entries of interest (needed libraries, rpath, soname).
    pub dynamic: Vec<ElfDynamicEntry>,
    /// Dynamic relocations (PLT/GOT bindings; Wave 5B.6).
    pub relocations: Vec<ElfRelocation>,
    /// Problems found in well-formed-looking but inconsistent tables,
    /// recorded instead of guessed around (`dynsym_count|declared=..`).
    /// Ingest stores each as a `project_note` fact `load_problem|<text>`.
    pub problems: Vec<String>,
}

/// A dynamic relocation (Elf64_Rela resolved onto the model).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfRelocation {
    /// Place being relocated (GOT slot / pointer address).
    pub offset: u64,
    /// Resolved kind name: `jump_slot`, `glob_dat`, `relative`,
    /// `irelative`, or `other(<raw>)`.
    pub kind: String,
    /// Bound symbol (name + version) for symbol relocations.
    pub symbol: Option<ElfRelocationSymbol>,
    pub addend: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfRelocationSymbol {
    pub name: String,
    pub version: Option<String>,
}

impl ElfImage {
    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    /// The file's bytes as they are on disk. Code and data are read by
    /// address ([`Self::read_at_vaddr`]), which in an object file has the
    /// relocations applied.
    pub fn slice_bytes(&self) -> &[u8] {
        &self.data
    }

    /// The bytes that `loads` maps: the file's, or an object file's with
    /// its relocations applied.
    fn mapped(&self) -> &[u8] {
        self.relocated.as_deref().unwrap_or(&self.data)
    }

    /// Translate a virtual address to a file offset via PT_LOAD.
    pub fn vaddr_to_offset(&self, vaddr: u64) -> Option<u64> {
        self.load_span(vaddr).map(|(offset, _)| offset)
    }

    /// Read `len` bytes at a virtual address. `None` when the range runs
    /// past the end of the PT_LOAD's file bytes.
    pub fn read_at_vaddr(&self, vaddr: u64, len: usize) -> Option<&[u8]> {
        let (offset, remaining) = self.load_span(vaddr)?;
        if len as u64 > remaining {
            return None;
        }
        let offset = usize::try_from(offset).ok()?;
        self.mapped().get(offset..offset.checked_add(len)?)
    }

    /// The bytes at a virtual address, at most `len` of them: fewer where
    /// the file bytes of the PT_LOAD (or of an object file's section) or
    /// the file itself end first, and none where nothing maps the address.
    pub fn bytes_from_vaddr(&self, vaddr: u64, len: usize) -> &[u8] {
        let Some((offset, remaining)) = self.load_span(vaddr) else {
            return &[];
        };
        let bytes = self.mapped();
        let Ok(offset) = usize::try_from(offset) else {
            return &[];
        };
        let available = bytes
            .len()
            .saturating_sub(offset)
            .min(usize::try_from(remaining).unwrap_or(usize::MAX));
        bytes.get(offset..offset + len.min(available)).unwrap_or(&[])
    }

    /// True when address lookups search the load table by address, not by
    /// scanning it: the table has no overlapping entries. For tests of the
    /// lookup's cost, which should not depend on the clock.
    #[doc(hidden)]
    pub fn load_lookup_is_indexed(&self) -> bool {
        self.loads.by_address.is_some()
    }

    /// File offset of `vaddr` and the file bytes left in its PT_LOAD from
    /// there. A segment whose end overflows the address space maps nothing.
    fn load_span(&self, vaddr: u64) -> Option<(u64, u64)> {
        let (base, size, offset) = self.loads.find(vaddr)?;
        Some((offset.checked_add(vaddr - base)?, size - (vaddr - base)))
    }

    /// Decode `bytes` at `address` with the decoder for this image's
    /// architecture, which the loader takes from `e_machine`. Every ELF
    /// consumer that decodes code goes through here.
    ///
    /// In an object file, an instruction that holds a relocation field the
    /// loader left as the file has it gets no call, branch or data
    /// reference: the field holds a placeholder, not the place. It gets a
    /// `Relocation` annotation of kind [`damsel_core::UNAPPLIED_RELOCATION`]
    /// at the field instead, so that a consumer does not read the operand
    /// as a value.
    pub fn decode(&self, bytes: &[u8], address: u64) -> Result<Vec<DecodedInstruction>, DecodeError> {
        let decode = match self.architecture {
            Architecture::Arm64 | Architecture::Arm64e => damsel_core::decode_aarch64_with_limit,
            Architecture::X86_64 => damsel_core::decode_x86_64_with_limit,
        };
        let mut instructions =
            decode(bytes, address, DisassemblyLimit::Unlimited, DisassemblyOptions::default())?;
        if self.unrelocated || !self.unapplied.is_empty() {
            for instruction in &mut instructions {
                let end = instruction.address.saturating_add(u64::from(instruction.size));
                let field = if self.unrelocated {
                    Some(instruction.address)
                } else {
                    self.unapplied_field(instruction.address, end)
                };
                if let Some(field) = field {
                    instruction.references.retain(|reference| {
                        !matches!(
                            reference,
                            Reference::Call { .. }
                                | Reference::Branch { .. }
                                | Reference::Data { .. }
                                | Reference::Page { .. }
                        )
                    });
                    instruction.annotations.push(Annotation::Relocation {
                        address: field,
                        kind: damsel_core::UNAPPLIED_RELOCATION.to_string(),
                        encoding: String::new(),
                        target: String::new(),
                        addend: 0,
                    });
                }
            }
        }
        Ok(instructions)
    }

    /// The start of the first unapplied relocation field that `[start,
    /// end)` overlaps.
    fn unapplied_field(&self, start: u64, end: u64) -> Option<u64> {
        // No field is wider than 8 bytes, so one that starts 8 or more
        // bytes before `start` ends at or before it.
        let first = self
            .unapplied
            .partition_point(|(field, _)| *field < start.saturating_sub(8));
        self.unapplied[first..]
            .iter()
            .take_while(|(field, _)| *field < end)
            .find(|(_, field_end)| *field_end > start)
            .map(|(field, _)| *field)
    }

    /// How many bytes of PLT code the name scan has decoded so far: none
    /// before the first name lookup, and no more after later ones (the
    /// scan is cached). For tests of the scan's bounds.
    #[doc(hidden)]
    pub fn plt_decoded_bytes(&self) -> u64 {
        self.plt_decoded.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The names of the places that direct calls and branches go to; see
    /// [`ElfTargetNames`].
    pub fn target_names(&self) -> ElfTargetNames<'_> {
        let plt = self.plt_entries();
        let mut stubs: Vec<ElfStub> = plt
            .iter()
            .map(|entry| ElfStub {
                address: entry.address,
                name: entry.name.clone(),
                section: Some(entry.section.clone()),
                pointer: Some((
                    entry.slot,
                    self.sections
                        .iter()
                        .find(|s| {
                            s.allocated
                                && entry.slot >= s.address
                                && entry.slot - s.address < s.size
                        })
                        .map(|s| s.name.clone()),
                )),
                kind: if entry.lazy && !self.bind_now {
                    StubKind::Lazy
                } else {
                    StubKind::NonLazy
                },
            })
            .chain(self.externals.iter().map(|external| ElfStub {
                address: external.address,
                name: external.name.clone(),
                section: None,
                pointer: None,
                kind: StubKind::NonLazy,
            }))
            .collect();
        stubs.sort_by_key(|stub| stub.address);
        stubs.dedup_by_key(|stub| stub.address);
        let mut by_address: Vec<(u64, &str)> = self
            .symbols
            .iter()
            .filter(|symbol| symbol.defined && symbol.is_text && !symbol.name.is_empty())
            .map(|symbol| (symbol.address, symbol.name.as_str()))
            .chain(
                self.externals
                    .iter()
                    .map(|external| (external.address, external.name.as_str())),
            )
            .collect();
        // The sort is stable: of several names at one address, the first
        // in table order stays.
        by_address.sort_by_key(|(address, _)| *address);
        by_address.dedup_by_key(|(address, _)| *address);
        ElfTargetNames { by_address, stubs }
    }

    /// Control-flow class of a lower-case mnemonic from [`Self::decode`].
    pub fn control_flow(&self, mnemonic: &str) -> ControlFlowClass {
        match self.architecture {
            Architecture::Arm64 | Architecture::Arm64e => damsel_core::semantics_arm64::classify(mnemonic),
            Architecture::X86_64 => damsel_core::semantics_x86_64::classify(
                mnemonic,
                damsel_core::semantics_x86_64::Transfer::Direct,
            ),
        }
    }

    /// Address ranges that hold code: the executable sections, or the
    /// file bytes of the executable load segments when the file has no
    /// section header table.
    pub fn executable_ranges(&self) -> Vec<(u64, u64)> {
        if !self.sections.is_empty() {
            return self
                .sections
                .iter()
                .filter(|s| s.executable && s.size > 0)
                .map(|s| (s.address, s.address.saturating_add(s.size)))
                .collect();
        }
        self.segments
            .iter()
            .filter(|s| s.kind == "load" && s.executable && s.file_size > 0)
            .map(|s| (s.address, s.address.saturating_add(s.file_size)))
            .collect()
    }

    pub fn executable_sections(&self) -> Vec<&ElfSection> {
        self.sections
            .iter()
            .filter(|s| s.executable && s.size > 0)
            .collect()
    }

    /// Defined text symbols inside executable sections — the Wave 4
    /// rank-1 function-seed truth (mirrors the Mach-O audit ground truth).
    pub fn text_symbols(&self) -> Vec<&ElfSymbol> {
        let exec: Vec<(u64, u64)> = self
            .sections
            .iter()
            .filter(|s| s.executable)
            .map(|s| (s.address, s.address.saturating_add(s.size)))
            .collect();
        self.symbols
            .iter()
            .filter(|s| {
                s.defined
                    && s.is_text
                    && exec.iter().any(|(a, b)| s.address >= *a && s.address < *b)
            })
            .collect()
    }
}

/// The names of the places of an image that direct calls and branches go
/// to: each function symbol (a defined symbol in code) at its address, the
/// first in table order where several share one, and each external slot
/// of an object file. Build it once per image; looking a name up is a
/// binary search.
#[derive(Debug, Clone)]
pub struct ElfTargetNames<'a> {
    /// Sorted by address; one name per address.
    by_address: Vec<(u64, &'a str)>,
    /// The imports that calls reach through the PLT or an object file's
    /// external slot; sorted by address.
    stubs: Vec<ElfStub>,
}

/// An import's place that calls go to: a PLT entry of a linked image, or
/// the external slot of an object file.
#[derive(Debug, Clone)]
struct ElfStub {
    address: u64,
    name: String,
    /// The section of a PLT entry.
    section: Option<String>,
    /// The GOT slot of a PLT entry and its section.
    pointer: Option<(u64, Option<String>)>,
    kind: StubKind,
}

impl ElfTargetNames<'_> {
    /// The name of the function or external at `address`.
    pub fn name_at(&self, address: u64) -> Option<&str> {
        // An import's name comes first at its address, so that a stub
        // reference and the target symbol of the same call agree.
        if let Some(stub) = self.stub_at(address) {
            return Some(&stub.name);
        }
        let at = self
            .by_address
            .binary_search_by_key(&address, |(address, _)| *address)
            .ok()?;
        Some(self.by_address[at].1)
    }

    fn stub_at(&self, address: u64) -> Option<&ElfStub> {
        let at = self
            .stubs
            .binary_search_by_key(&address, |stub| stub.address)
            .ok()?;
        Some(&self.stubs[at])
    }

    /// Give each instruction a target-symbol annotation for every call or
    /// branch target that has a name, as a Mach-O disassembly has: the
    /// pseudocode names a callee from it. A target that is an import (a
    /// PLT entry, an object file's external) also gets a stub reference
    /// with the import's name, as a call into a Mach-O stub has.
    pub fn annotate(&self, instructions: &mut [DecodedInstruction]) {
        for instruction in instructions {
            let targets: Vec<u64> = instruction
                .references
                .iter()
                .filter_map(|reference| match reference {
                    Reference::Call { target } | Reference::Branch { target } => Some(*target),
                    _ => None,
                })
                .collect();
            for target in targets {
                let Some(name) = self.name_at(target) else {
                    continue;
                };
                if let Some(stub) = self.stub_at(target) {
                    let reference = Reference::Stub {
                        stub_address: target,
                        section: stub.section.clone(),
                        pointer_section: stub.pointer.as_ref().and_then(|(_, s)| s.clone()),
                        pointer_address: stub.pointer.as_ref().map(|(slot, _)| *slot),
                        helper_address: None,
                        binding_ordinal: None,
                        stub_kind: stub.kind.clone(),
                        dylib: None,
                        name: Some(stub.name.clone()),
                        source: ImportBindingSource::Stub,
                    };
                    if !instruction.references.contains(&reference) {
                        instruction.references.push(reference);
                    }
                }
                let annotation = Annotation::TargetSymbol {
                    address: target,
                    name: name.to_string(),
                };
                if !instruction.annotations.contains(&annotation) {
                    instruction.annotations.push(annotation);
                }
            }
        }
    }
}

/// An undefined symbol of an object file that its relocations name, at
/// its slot: an 8-byte place with no bytes in the external area after
/// the laid-out sections. A call or reference to the symbol goes there.
/// Its `ElfSymbol` (undefined) has the slot's address too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfExternal {
    pub name: String,
    pub address: u64,
    /// `STB_WEAK`: the link may leave it undefined.
    pub weak: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfSegment {
    /// Program header type name: `load`, `dynamic`, `note`, `interp`,
    /// `eh_frame_hdr`, `phdr`, `tls`, `gnu_stack`, `gnu_relro`, or `other`.
    pub kind: String,
    pub executable: bool,
    pub writable: bool,
    /// Virtual address (`p_vaddr`).
    pub address: u64,
    /// Size in memory (`p_memsz`). Larger than `file_size` when the
    /// segment has a zero-filled tail (`.bss`).
    pub size: u64,
    /// Size in the file (`p_filesz`).
    pub file_size: u64,
    /// Offset in the file (`p_offset`).
    pub file_offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfSection {
    pub name: String,
    pub address: u64,
    pub size: u64,
    /// Section type name (`text`-like exec, `data`, `rodata`, `dynsym`, …)
    /// resolved from sh_type + flags, mirroring `Section.kind` strings.
    pub kind: String,
    pub executable: bool,
    /// `SHF_ALLOC`: the section is part of the loaded image. Non-alloc
    /// sections (`.symtab`, `.strtab`, `.debug_*`) have no address (0), so
    /// reading them through `read_at_vaddr` would read unrelated bytes.
    /// In an object file an allocated section of size 0 has address 0 too.
    pub allocated: bool,
    /// `sh_type` (`SHT_NOBITS` is 8): tells a section the file holds no
    /// bytes for by design (`.bss`) from one whose bytes it lacks.
    pub sh_type: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfSymbol {
    pub name: String,
    pub address: u64,
    pub size: u64,
    pub defined: bool,
    /// Inside an executable section.
    pub is_text: bool,
    /// From `.dynsym` (dynamic linkage) vs `.symtab` (static).
    pub dynamic: bool,
    /// Undefined symbols are imports.
    pub is_import: bool,
    /// Version string (`memcpy@GLIBC_2.14` → `GLIBC_2.14`) when the
    /// backend resolves `.gnu.version`.
    pub version: Option<String>,
    /// `version` is the default version of a symbol the file defines
    /// (`foo@@V2`), against a hidden one kept for old links (`foo@V1`) or
    /// the version an import needs (`memcpy@GLIBC_2.14`). Read from the
    /// version definitions, which a file without section headers does not
    /// give: `false` there.
    pub version_default: bool,
    /// `st_info >> 4`.
    pub binding: ElfBinding,
    /// `st_other & 3`.
    pub visibility: ElfVisibility,
    /// `st_info & 0xf`.
    pub kind: ElfSymbolType,
    /// `st_shndx` is `SHN_ABS`: the value is a number, not an address.
    pub absolute: bool,
}

/// The load table of an image: `(vaddr, file size, file offset)` of each
/// mapped range, answering "which entry maps this address" in logarithmic
/// time when the ranges do not overlap, as the sections an object file is
/// laid out in and the `PT_LOAD` segments of a linked file do not. Where
/// ranges overlap, the first entry in table order that maps the address
/// answers, as a scan of the table would, and the lookup is a scan.
#[derive(Clone, Debug, Default)]
pub(crate) struct LoadMap {
    entries: Vec<(u64, u64, u64)>,
    /// Indices of the entries that map something (a size over 0 whose end
    /// fits the address space), ascending by address. `None` when two of
    /// them overlap.
    by_address: Option<Vec<usize>>,
}

impl LoadMap {
    pub(crate) fn new(entries: Vec<(u64, u64, u64)>) -> Self {
        let mut order: Vec<usize> = (0..entries.len())
            .filter(|&index| {
                let (base, size, _) = entries[index];
                size > 0 && base.checked_add(size).is_some()
            })
            .collect();
        order.sort_by_key(|&index| entries[index].0);
        let disjoint = order
            .windows(2)
            .all(|pair| entries[pair[0]].0 + entries[pair[0]].1 <= entries[pair[1]].0);
        Self {
            by_address: disjoint.then_some(order),
            entries,
        }
    }

    /// The entry that maps `vaddr`.
    pub(crate) fn find(&self, vaddr: u64) -> Option<(u64, u64, u64)> {
        let contains = |&&(base, size, _): &&(u64, u64, u64)| {
            base.checked_add(size)
                .is_some_and(|end| vaddr >= base && vaddr < end)
        };
        match &self.by_address {
            Some(order) => {
                let after = order.partition_point(|&index| self.entries[index].0 <= vaddr);
                let entry = &self.entries[*order.get(after.checked_sub(1)?)?];
                contains(&entry).then_some(*entry)
            }
            None => self.entries.iter().find(|entry| contains(entry)).copied(),
        }
    }
}

/// The binding of an ELF symbol (`STB_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElfBinding {
    Local,
    Global,
    Weak,
    /// `STB_GNU_UNIQUE`.
    Unique,
    Other(u8),
}

impl ElfBinding {
    pub fn from_raw(raw: u8) -> Self {
        match raw {
            0 /* STB_LOCAL */ => Self::Local,
            1 /* STB_GLOBAL */ => Self::Global,
            2 /* STB_WEAK */ => Self::Weak,
            10 /* STB_GNU_UNIQUE */ => Self::Unique,
            other => Self::Other(other),
        }
    }
}

/// The visibility of an ELF symbol (`STV_*`, `st_other & 3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElfVisibility {
    Default,
    Internal,
    Hidden,
    Protected,
}

impl ElfVisibility {
    pub fn from_raw(raw: u8) -> Self {
        match raw & 3 {
            0 /* STV_DEFAULT */ => Self::Default,
            1 /* STV_INTERNAL */ => Self::Internal,
            2 /* STV_HIDDEN */ => Self::Hidden,
            _ => Self::Protected,
        }
    }
}

/// The type of an ELF symbol (`STT_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElfSymbolType {
    NoType,
    Object,
    Func,
    Section,
    File,
    Common,
    Tls,
    /// `STT_GNU_IFUNC`.
    Ifunc,
    Other(u8),
}

impl ElfSymbolType {
    pub fn from_raw(raw: u8) -> Self {
        match raw {
            0 /* STT_NOTYPE */ => Self::NoType,
            1 /* STT_OBJECT */ => Self::Object,
            2 /* STT_FUNC */ => Self::Func,
            3 /* STT_SECTION */ => Self::Section,
            4 /* STT_FILE */ => Self::File,
            5 /* STT_COMMON */ => Self::Common,
            6 /* STT_TLS */ => Self::Tls,
            10 /* STT_GNU_IFUNC */ => Self::Ifunc,
            other => Self::Other(other),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElfDynamicEntry {
    Needed(String),
    Soname(String),
    Rpath(String),
    Runpath(String),
    /// The `DT_FLAGS_1` bits that are set, named as `readelf -d` names them
    /// and separated by spaces (`NOW PIE`); a bit with no name is its hex
    /// value. `PIE` (`DF_1_PIE`) marks a position-independent executable,
    /// which a static PIE shares with a shared object in `e_type`.
    Flags(String),
}

impl std::fmt::Debug for ElfImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ElfImage")
            .field("label", &self.label)
            .field("architecture", &self.architecture)
            .field("is_position_independent", &self.is_position_independent)
            .field("build_id", &self.build_id)
            .field("soname", &self.soname)
            .field("segments", &self.segments.len())
            .field("sections", &self.sections.len())
            .field("symbols", &self.symbols.len())
            .field("dynamic", &self.dynamic.len())
            .finish_non_exhaustive()
    }
}

impl PartialEq for ElfImage {
    fn eq(&self, other: &Self) -> bool {
        self.label == other.label
            && self.architecture == other.architecture
            && self.is_position_independent == other.is_position_independent
            && self.is_relocatable == other.is_relocatable
            && self.entry_address == other.entry_address
            && self.build_id == other.build_id
            && self.soname == other.soname
            && self.segments == other.segments
            && self.sections == other.sections
            && self.symbols == other.symbols
            && self.dynamic == other.dynamic
            && self.externals == other.externals
    }
}

impl Eq for ElfImage {}