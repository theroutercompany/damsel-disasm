//! ELF image model (Wave 5B): format-neutral vocabulary mirroring
//! `BinaryImage`'s role. No Mach-O types cross this boundary.

use damsel_core::{
    Architecture, ControlFlowClass, DecodeError, DecodedInstruction, DisassemblyLimit,
    DisassemblyOptions,
};

/// A loaded ELF64 image. Owns its bytes (mirroring `BinaryImage`) so
/// analysis passes can decode windows and read strings.
#[derive(Clone)]
pub struct ElfImage {
    pub(crate) label: Option<String>,
    pub(crate) data: std::sync::Arc<[u8]>,
    /// PT_LOAD mapping for vaddr→file-offset reads.
    pub(crate) loads: Vec<(u64, u64, u64)>, // (vaddr, filesz, offset)
    /// ELF class/machine identity summary.
    pub architecture: Architecture,
    /// `ET_EXEC` (static-position) or `ET_DYN` (PIE / shared object).
    pub is_position_independent: bool,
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

    /// Raw file bytes (analysis use: decode windows, strings).
    pub fn slice_bytes(&self) -> &[u8] {
        &self.data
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
        self.data.get(offset..offset.checked_add(len)?)
    }

    /// File offset of `vaddr` and the file bytes left in its PT_LOAD from
    /// there. A segment whose end overflows the address space maps nothing.
    fn load_span(&self, vaddr: u64) -> Option<(u64, u64)> {
        let &(base, size, offset) = self.loads.iter().find(|(base, size, _)| {
            base.checked_add(*size)
                .is_some_and(|end| vaddr >= *base && vaddr < end)
        })?;
        Some((offset.checked_add(vaddr - base)?, size - (vaddr - base)))
    }

    /// Decode `bytes` at `address` with the decoder for this image's
    /// architecture, which the loader takes from `e_machine`. Every ELF
    /// consumer that decodes code goes through here.
    pub fn decode(&self, bytes: &[u8], address: u64) -> Result<Vec<DecodedInstruction>, DecodeError> {
        let decode = match self.architecture {
            Architecture::Arm64 | Architecture::Arm64e => damsel_core::decode_aarch64_with_limit,
            Architecture::X86_64 => damsel_core::decode_x86_64_with_limit,
        };
        decode(bytes, address, DisassemblyLimit::Unlimited, DisassemblyOptions::default())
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
    pub allocated: bool,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElfDynamicEntry {
    Needed(String),
    Soname(String),
    Rpath(String),
    Runpath(String),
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
            && self.entry_address == other.entry_address
            && self.build_id == other.build_id
            && self.soname == other.soname
            && self.segments == other.segments
            && self.sections == other.sections
            && self.symbols == other.symbols
            && self.dynamic == other.dynamic
    }
}

impl Eq for ElfImage {}