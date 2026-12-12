//! Segment-only dynamic walker (Wave 5B.3): resolves dynamic symbols and
//! dynamic entries from `PT_DYNAMIC` + `PT_LOAD` when section headers are
//! absent or zeroed — the hard-stripped case both `object` and `goblin`
//! punt on (`object`'s own source carries the TODO; Research Sources §0
//! Round 3).
//!
//! Symbol count resolution order:
//! 1. `DT_HASH` — `nchain` equals the dynamic symbol count.
//! 2. GNU hash walk — highest bucket, then chain until the end marker.
//! 3. Layout — linkers place another dynamic table (`.gnu.hash`, `.hash`,
//!    `.dynstr`, …) right after `.dynsym`, so the nearest table address
//!    above `DT_SYMTAB` bounds the table.
//!
//! A count from 1 or 2 is file data: it is clamped to the layout bound and
//! to end of file, and a larger declared count is recorded as a problem.

use crate::image::{ElfDynamicEntry, ElfSymbol};
use damsel_core::Architecture;

/// A raw `Elf64_Phdr` view (little-endian, ELF64).
#[derive(Debug, Clone, Copy)]
pub struct RawSegment {
    pub p_type: object::elf::ProgramType,
    pub p_flags: u32,
    pub p_offset: u64,
    pub p_vaddr: u64,
    pub p_filesz: u64,
    pub p_memsz: u64,
}

/// Parse all program headers.
pub fn parse_segments(bytes: &[u8], phoff: u64, phnum: u16) -> Option<Vec<RawSegment>> {
    let mut out = Vec::new();
    for index in 0..phnum as u64 {
        let base = phoff.checked_add(index * 56)? as usize;
        if base.checked_add(56)? > bytes.len() {
            return None;
        }
        let read_u16 = |off: usize| u16::from_le_bytes([bytes[off], bytes[off + 1]]);
        let read_u32 = |off: usize| {
            u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
        };
        let read_u64 = |off: usize| {
            let mut buf = [0u8; 8];
            buf.copy_from_slice(&bytes[off..off + 8]);
            u64::from_le_bytes(buf)
        };
        out.push(RawSegment {
            p_type: object::elf::ProgramType(read_u32(base)),
            p_flags: read_u32(base + 4),
            p_offset: read_u64(base + 8),
            p_vaddr: read_u64(base + 16),
            p_filesz: read_u64(base + 32),
            p_memsz: read_u64(base + 40),
        });
        let _ = read_u16; // reserved for future PT_NOTE walking
    }
    Some(out)
}

/// Translate a virtual address to a file offset via PT_LOAD coverage.
pub fn vaddr_to_offset(segments: &[RawSegment], vaddr: u64) -> Option<u64> {
    segments
        .iter()
        .filter(|s| s.p_type == object::elf::PT_LOAD)
        .find(|s| {
            s.p_vaddr
                .checked_add(s.p_filesz)
                .is_some_and(|end| vaddr >= s.p_vaddr && vaddr < end)
        })
        .and_then(|s| s.p_offset.checked_add(vaddr - s.p_vaddr))
}

/// `len` bytes at `offset`, or `None` when the range overflows or leaves the file.
fn bytes_at(bytes: &[u8], offset: usize, len: usize) -> Option<&[u8]> {
    bytes.get(offset..offset.checked_add(len)?)
}

struct RawDynamic {
    tag: u64,
    value: u64,
}

fn parse_dynamic_entries(bytes: &[u8], segments: &[RawSegment]) -> Option<Vec<RawDynamic>> {
    let dynamic = segments.iter().find(|s| s.p_type == object::elf::PT_DYNAMIC)?;
    let start = dynamic.p_offset as usize;
    let end = start.checked_add(dynamic.p_filesz as usize)?;
    if end > bytes.len() {
        return None;
    }
    let mut out = Vec::new();
    for chunk in bytes[start..end].chunks_exact(16) {
        let mut tag = [0u8; 8];
        let mut value = [0u8; 8];
        tag.copy_from_slice(&chunk[0..8]);
        value.copy_from_slice(&chunk[8..16]);
        let tag = u64::from_le_bytes(tag);
        let value = u64::from_le_bytes(value);
        out.push(RawDynamic { tag, value });
        if tag == object::elf::DT_NULL.0 as u64 {
            break;
        }
    }
    Some(out)
}

/// The dynamic section asks for every slot to be bound at load:
/// `DT_BIND_NOW`, `DF_BIND_NOW` in `DT_FLAGS` or `DF_1_NOW` in `DT_FLAGS_1`
/// (what `-z now` sets).
pub fn dynamic_binds_now(bytes: &[u8], segments: &[RawSegment]) -> bool {
    const DF_BIND_NOW: u64 = 0x8;
    const DF_1_NOW: u64 = 0x1;
    parse_dynamic_entries(bytes, segments)
        .unwrap_or_default()
        .iter()
        .any(|entry| match entry.tag {
            t if t == object::elf::DT_BIND_NOW.0 as u64 => true,
            t if t == object::elf::DT_FLAGS.0 as u64 => entry.value & DF_BIND_NOW != 0,
            t if t == object::elf::DT_FLAGS_1.0 as u64 => entry.value & DF_1_NOW != 0,
            _ => false,
        })
}

fn read_strtab_bytes<'a>(bytes: &'a [u8], segments: &[RawSegment], strtab: u64, strsz: u64) -> Option<&'a [u8]> {
    let offset = vaddr_to_offset(segments, strtab)? as usize;
    let end = offset.checked_add(strsz as usize)?;
    if end > bytes.len() {
        return None;
    }
    Some(&bytes[offset..end])
}

/// Stands in the by-index table for a dynamic symbol whose name was
/// left out. No name read from a file holds a NUL, so it cannot clash.
pub(crate) const NAME_LEFT_OUT: &str = "\0";

/// How many bytes of strings of one kind (symbol names with their
/// versions, relocation names, dynamic strings, section names) a loader
/// may copy out of one file, and how many bytes it may read to find
/// where those strings end. Many entries can name one long string, so
/// the copies and the reading can cost far more than the file holds;
/// honest files stay well below the file's own size.
pub(crate) struct NameBudget {
    kind: &'static str,
    limit: usize,
    left: usize,
    scan_left: usize,
    skipped: usize,
}

impl NameBudget {
    /// Twice the file for the copies: room for the second copy a dynamic
    /// symbol's name gets in the by-index table. Eight times the file
    /// for the reading.
    pub(crate) fn for_file(kind: &'static str, file_len: usize) -> Self {
        let limit = file_len.saturating_mul(2);
        Self {
            kind,
            limit,
            left: limit,
            scan_left: file_len.saturating_mul(8),
            skipped: 0,
        }
    }

    /// Take `bytes` from the budget. False when they do not fit; the
    /// caller then leaves the string out.
    pub(crate) fn take(&mut self, bytes: usize) -> bool {
        match self.left.checked_sub(bytes) {
            Some(left) => {
                self.left = left;
                true
            }
            None => {
                self.skipped += 1;
                false
            }
        }
    }

    /// Count a string that was left out without being measured.
    pub(crate) fn skip(&mut self) {
        self.skipped += 1;
    }

    /// Record that `bytes` were read to find the end of a string.
    pub(crate) fn scanned(&mut self, bytes: usize) {
        self.scan_left = self.scan_left.saturating_sub(bytes);
    }

    /// Record a read that failed. How far it ran is not known (it may
    /// have run to the end of its table), so each one is charged a fixed
    /// share of the allowance.
    pub(crate) fn scan_failed(&mut self) {
        self.scanned(self.limit / 32 + 1);
    }

    /// True when no more strings may be read.
    pub(crate) fn scan_spent(&self) -> bool {
        self.scan_left == 0
    }

    /// The copy of `bytes` as text, charged `copies` times. `None` when
    /// it does not fit. Invalid UTF-8 grows when it is replaced, so the
    /// text is charged at its final length.
    pub(crate) fn text(&mut self, bytes: &[u8], copies: usize) -> Option<String> {
        if !self.take(bytes.len().saturating_mul(copies)) {
            return None;
        }
        let text = String::from_utf8_lossy(bytes).into_owned();
        let growth = text.len().saturating_sub(bytes.len());
        if growth > 0 && !self.take(growth.saturating_mul(copies)) {
            return None;
        }
        Some(text)
    }

    /// The string at `offset` of `strtab`, charged `copies` times.
    /// `None` when there is no terminated string there, or when it does
    /// not fit (counted). The search for its end stops where the string
    /// could no longer fit.
    pub(crate) fn string_at(&mut self, strtab: &[u8], offset: u64, copies: usize) -> Option<String> {
        let start = usize::try_from(offset).ok()?;
        if start >= strtab.len() {
            return None;
        }
        if self.scan_spent() {
            self.skip();
            return None;
        }
        let rest = &strtab[start..];
        let fits = (self.left / copies.max(1)).min(self.scan_left);
        let window = &rest[..rest.len().min(fits.saturating_add(1))];
        match window.iter().position(|b| *b == 0) {
            Some(len) => {
                self.scanned(len + 1);
                self.text(&window[..len], copies)
            }
            None => {
                self.scanned(window.len());
                // The window ended before the table did: too long.
                if window.len() < rest.len() {
                    self.skip();
                }
                None
            }
        }
    }

    /// The problem to record when strings were left out.
    pub(crate) fn problem(&self) -> Option<String> {
        (self.skipped > 0).then(|| {
            format!(
                "{}_over_budget|budget_bytes={}|names_skipped={}",
                self.kind, self.limit, self.skipped
            )
        })
    }
}

/// The symbol count a hash table declares (steps 1 and 2 in the module docs).
fn declared_symbol_count(
    bytes: &[u8],
    segments: &[RawSegment],
    entries: &[RawDynamic],
) -> Option<usize> {
    let get = |tag: u64| entries.iter().find(|e| e.tag == tag).map(|e| e.value);

    // 1. SysV hash: nbucket, nchain, … — nchain == symbol count.
    if let Some(hash) = get(object::elf::DT_HASH.0 as u64)
        && let Some(offset) = vaddr_to_offset(segments, hash)
        && let Some(header) = bytes_at(bytes, offset as usize, 8)
    {
        let mut buf = [0u8; 4];
        buf.copy_from_slice(&header[4..8]);
        return Some(u32::from_le_bytes(buf) as usize);
    }

    // 2. GNU hash walk.
    let gnu_hash = get(object::elf::DT_GNU_HASH.0 as u64)?;
    gnu_hash_symbol_count(bytes, segments, gnu_hash)
}

/// Step 3 in the module docs: the entries between `DT_SYMTAB` and the
/// nearest dynamic table above it, or `None` when no table follows.
fn layout_symbol_count(symtab: u64, entries: &[RawDynamic]) -> Option<usize> {
    const FOLLOWING_TABLES: [object::elf::DynamicTag; 9] = [
        object::elf::DT_STRTAB,
        object::elf::DT_HASH,
        object::elf::DT_GNU_HASH,
        object::elf::DT_VERSYM,
        object::elf::DT_VERDEF,
        object::elf::DT_VERNEED,
        object::elf::DT_RELA,
        object::elf::DT_REL,
        object::elf::DT_JMPREL,
    ];
    let next = entries
        .iter()
        .filter(|e| FOLLOWING_TABLES.iter().any(|tag| tag.0 as u64 == e.tag))
        .map(|e| e.value)
        .filter(|address| *address > symtab)
        .min()?;
    Some(usize::try_from((next - symtab) / 24).unwrap_or(usize::MAX))
}

fn gnu_hash_symbol_count(bytes: &[u8], segments: &[RawSegment], gnu_hash: u64) -> Option<usize> {
    let base = vaddr_to_offset(segments, gnu_hash)? as usize;
    // With `base` inside the file, the offset sums below are at most the
    // file length plus a few multiples of u32::MAX: no usize overflow.
    if base > bytes.len() {
        return None;
    }
    let read_u32 = |off: usize| -> Option<u32> {
        let mut buf = [0u8; 4];
        buf.copy_from_slice(bytes_at(bytes, off, 4)?);
        Some(u32::from_le_bytes(buf))
    };
    let nbuckets = read_u32(base)? as usize;
    let symoffset = read_u32(base + 4)? as usize;
    let bloom_size = read_u32(base + 8)? as usize;
    let bloom_shift = read_u32(base + 12)? as usize;
    let buckets_off = base + 16 + bloom_size * 8;
    let chain_off = buckets_off + nbuckets * 4;

    let mut highest = 0usize;
    for index in 0..nbuckets {
        let bucket = read_u32(buckets_off + index * 4)? as usize;
        if bucket > highest {
            highest = bucket;
        }
    }
    if highest < symoffset {
        return None;
    }
    let mut last = highest;
    loop {
        let value = read_u32(chain_off + (last - symoffset) * 4)?;
        if value & 1 == 1 {
            break;
        }
        last += 1;
    }
    let _ = bloom_shift;
    Some(last + 1)
}

/// Segment-only dynamic info: symbols + entries of interest.
pub struct SegmentOnlyDynamic {
    /// Named dynamic symbols (the null symbol and nameless entries are not
    /// listed, matching the section path).
    pub symbols: Vec<ElfSymbol>,
    /// `(name, version)` for every `.dynsym` index, the null symbol and
    /// nameless entries included as `("", None)`: relocations name their
    /// symbol by table index.
    pub dynsym_by_index: Vec<(String, Option<String>)>,
    pub entries: Vec<ElfDynamicEntry>,
    /// Inconsistencies found while walking (see `ElfImage::problems`).
    pub problems: Vec<String>,
}

/// The names of the `DT_FLAGS_1` bits that are set, as `readelf -d` writes
/// them (`NOW PIE`), separated by spaces, lowest bit first. A bit with no
/// name is its number in hex (`0x80000000`; `readelf` prints the unnamed bits
/// together as one number without the prefix). `None` when no bit is set.
pub(crate) fn flags_1_text(value: u64) -> Option<String> {
    const NAMES: [(u64, &str); 31] = [
        (0x1, "NOW"),
        (0x2, "GLOBAL"),
        (0x4, "GROUP"),
        (0x8, "NODELETE"),
        (0x10, "LOADFLTR"),
        (0x20, "INITFIRST"),
        (0x40, "NOOPEN"),
        (0x80, "ORIGIN"),
        (0x100, "DIRECT"),
        (0x200, "TRANS"),
        (0x400, "INTERPOSE"),
        (0x800, "NODEFLIB"),
        (0x1000, "NODUMP"),
        (0x2000, "CONFALT"),
        (0x4000, "ENDFILTEE"),
        (0x8000, "DISPRELDNE"),
        (0x10000, "DISPRELPND"),
        (0x20000, "NODIRECT"),
        (0x40000, "IGNMULDEF"),
        (0x80000, "NOKSYMS"),
        (0x100000, "NOHDR"),
        (0x200000, "EDITED"),
        (0x400000, "NORELOC"),
        (0x800000, "SYMINTPOSE"),
        (0x1000000, "GLOBAUDIT"),
        (0x2000000, "SINGLETON"),
        (0x4000000, "STUB"),
        (0x8000000, "PIE"),
        (0x10000000, "KMOD"),
        (0x20000000, "WEAKFILTER"),
        (0x40000000, "NOCOMMON"),
    ];
    let mut parts: Vec<String> = Vec::new();
    for bit in 0..64 {
        let mask = 1u64 << bit;
        if value & mask == 0 {
            continue;
        }
        match NAMES.iter().find(|(m, _)| *m == mask) {
            Some((_, name)) => parts.push((*name).to_string()),
            None => parts.push(format!("{mask:#x}")),
        }
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Walk `PT_DYNAMIC` for symbols and entries. Returns `None` when the
/// table is absent (static binaries) rather than failing.
pub fn walk_dynamic(bytes: &[u8], segments: &[RawSegment]) -> Option<SegmentOnlyDynamic> {
    let entries = parse_dynamic_entries(bytes, segments)?;
    let get = |tag: u64| entries.iter().find(|e| e.tag == tag).map(|e| e.value);
    let strtab_addr = get(object::elf::DT_STRTAB.0 as u64)?;
    let strsz = get(object::elf::DT_STRSZ.0 as u64)?;
    let strtab = read_strtab_bytes(bytes, segments, strtab_addr, strsz)?;

    let mut problems = Vec::new();
    let mut out_entries = Vec::new();
    let mut dynamic_budget = NameBudget::for_file("dynamic_strings", bytes.len());
    for entry in &entries {
        if entry.tag == object::elf::DT_FLAGS_1.0 as u64 {
            if let Some(text) = flags_1_text(entry.value)
                && let Some(text) = dynamic_budget.text(text.as_bytes(), 1)
            {
                out_entries.push(ElfDynamicEntry::Flags(text));
            }
            continue;
        }
        let wanted = [
            object::elf::DT_NEEDED,
            object::elf::DT_SONAME,
            object::elf::DT_RPATH,
            object::elf::DT_RUNPATH,
        ]
        .iter()
        .any(|tag| tag.0 as u64 == entry.tag);
        if !wanted {
            continue;
        }
        let Some(text) = dynamic_budget.string_at(strtab, entry.value, 1) else { continue };
        match entry.tag {
            t if t == object::elf::DT_NEEDED.0 as u64 => {
                out_entries.push(ElfDynamicEntry::Needed(text))
            }
            t if t == object::elf::DT_SONAME.0 as u64 => {
                out_entries.push(ElfDynamicEntry::Soname(text))
            }
            t if t == object::elf::DT_RPATH.0 as u64 => {
                out_entries.push(ElfDynamicEntry::Rpath(text))
            }
            t if t == object::elf::DT_RUNPATH.0 as u64 => {
                out_entries.push(ElfDynamicEntry::Runpath(text))
            }
            _ => {}
        }
    }

    problems.extend(dynamic_budget.problem());

    let mut symbols = Vec::new();
    let mut dynsym_by_index = Vec::new();
    let mut budget = NameBudget::for_file("symbol_names", bytes.len());
    if let Some(symtab_addr) = get(object::elf::DT_SYMTAB.0 as u64) {
        // Every count is bounded by the entries the file holds before it
        // sizes any allocation. A declared (hash table) count is file data:
        // it is also bounded by the layout, and an excess is recorded.
        let symtab_off = vaddr_to_offset(segments, symtab_addr);
        let available = symtab_off.map_or(0, |off| bytes.len().saturating_sub(off as usize) / 24);
        let layout = layout_symbol_count(symtab_addr, &entries);
        let bound = layout.map_or(available, |layout| layout.min(available));
        let count = match declared_symbol_count(bytes, segments, &entries) {
            Some(declared) if declared > bound => {
                problems.push(format!("dynsym_count|declared={declared}|table_bound={bound}"));
                bound
            }
            Some(declared) => declared,
            None => layout.map_or(0, |layout| layout.min(available)),
        };
        let versions = resolve_versions(bytes, segments, &entries, strtab, count, &mut budget);
        if let Some(symtab_off) = symtab_off {
            for index in 0..count {
                // Holds the table index for entries that are not listed.
                dynsym_by_index.push((String::new(), None));
                let base = symtab_off as usize + index * 24;
                if base + 24 > bytes.len() {
                    break;
                }
                let read_u32 = |off: usize| {
                    let mut buf = [0u8; 4];
                    buf.copy_from_slice(&bytes[off..off + 4]);
                    u32::from_le_bytes(buf)
                };
                let read_u16 = |off: usize| {
                    u16::from_le_bytes([bytes[off], bytes[off + 1]])
                };
                let read_u64 = |off: usize| {
                    let mut buf = [0u8; 8];
                    buf.copy_from_slice(&bytes[off..off + 8]);
                    u64::from_le_bytes(buf)
                };
                let name_off = read_u32(base) as u64;
                let st_info = bytes[base + 4];
                let shndx = read_u16(base + 6);
                let value = read_u64(base + 8);
                let size = read_u64(base + 16);
                if name_off == 0 && value == 0 && size == 0 {
                    continue; // null symbol
                }
                // The name and the version are each kept twice.
                let Some(name) = budget.string_at(strtab, name_off, 2) else {
                    dynsym_by_index[index].0 = NAME_LEFT_OUT.to_string();
                    continue;
                };
                if name.is_empty() {
                    continue;
                }
                // A version that does not fit is left off; the symbol stays.
                let version = versions
                    .get(index)
                    .and_then(|version| version.as_deref())
                    .filter(|version| budget.take(version.len().saturating_mul(2)))
                    .map(str::to_string);
                dynsym_by_index[index] = (name.clone(), version.clone());
                let defined = shndx != 0; // SHN_UNDEF
                // Without sections nothing tells code from data, so only
                // STT_FUNC and STT_GNU_IFUNC seed functions; STT_NOTYPE
                // (linker markers such as `_end`) does not.
                let is_code = matches!(
                    object::elf::SymbolType(st_info & 0xf),
                    object::elf::STT_FUNC | object::elf::STT_GNU_IFUNC
                );
                symbols.push(ElfSymbol {
                    binding: crate::image::ElfBinding::from_raw(st_info >> 4),
                    visibility: crate::image::ElfVisibility::from_raw(bytes[base + 5]),
                    kind: crate::image::ElfSymbolType::from_raw(st_info & 0xf),
                    absolute: shndx == 0xfff1, // SHN_ABS
                    name,
                    address: value,
                    size,
                    defined,
                    is_text: defined && is_code,
                    dynamic: true,
                    is_import: !defined,
                    version,
                    // A version definition is not read here.
                    version_default: false,
                });
            }
        }
    }

    problems.extend(budget.problem());
    Some(SegmentOnlyDynamic {
        symbols,
        dynsym_by_index,
        entries: out_entries,
        problems,
    })
}

/// Resolve per-symbol version names from DT_VERSYM + DT_VERNEED
/// (`Elf64_Verneed`/`Elf64_Vernaux` walk; verdef handled on the
/// section-ful path by `object`'s VersionTable).
fn resolve_versions(
    bytes: &[u8],
    segments: &[RawSegment],
    entries: &[RawDynamic],
    strtab: &[u8],
    symbol_count: usize,
    budget: &mut NameBudget,
) -> Vec<Option<std::sync::Arc<str>>> {
    let mut out = vec![None; symbol_count];
    let get = |tag: u64| entries.iter().find(|e| e.tag == tag).map(|e| e.value);

    // Version-index → name map from DT_VERNEED.
    // One copy of each name; the symbols that use it share it.
    let mut by_index: std::collections::BTreeMap<u16, std::sync::Arc<str>> = Default::default();
    if let Some(verneed_addr) = get(object::elf::DT_VERNEED.0 as u64) {
        if let Some(base) = vaddr_to_offset(segments, verneed_addr) {
            let read_u16 = |off: usize| -> Option<u16> {
                let b = bytes_at(bytes, off, 2)?;
                Some(u16::from_le_bytes([b[0], b[1]]))
            };
            let read_u32 = |off: usize| -> Option<u32> {
                let b = bytes_at(bytes, off, 4)?;
                Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            };
            // Walk the Verneed chain, then each Vernaux chain. Each cursor
            // is checked against the file length before small fields are
            // added to it, so the sums cannot overflow.
            let mut need_off = base as usize;
            for _ in 0..64 {
                if need_off > bytes.len() {
                    break;
                }
                let Some(next) = read_u32(need_off + 12) else { break };
                let Some(aux_offset) = read_u32(need_off + 8) else { break };
                let mut aux_off = need_off + aux_offset as usize;
                for _ in 0..256 {
                    if aux_off > bytes.len() {
                        break;
                    }
                    let Some(aux_next) = read_u32(aux_off + 12) else { break };
                    let (Some(other), Some(name_off)) =
                        (read_u16(aux_off + 6), read_u32(aux_off + 8))
                    else {
                        break;
                    };
                    if let Some(name) = budget.string_at(strtab, u64::from(name_off), 1) {
                        by_index.insert(other, name.into());
                    }
                    if aux_next == 0 {
                        break;
                    }
                    aux_off += aux_next as usize;
                }
                if next == 0 {
                    break;
                }
                need_off += next as usize;
            }
        }
    }

    // DT_VERSYM array: one u16 per dynamic symbol (mask the hidden bit).
    if let Some(versym_addr) = get(object::elf::DT_VERSYM.0 as u64) {
        if let Some(base) = vaddr_to_offset(segments, versym_addr) {
            for (index, slot) in out.iter_mut().enumerate() {
                let Some(b) = (base as usize)
                    .checked_add(index * 2)
                    .and_then(|off| bytes_at(bytes, off, 2))
                else {
                    break;
                };
                let value = u16::from_le_bytes([b[0], b[1]]) & 0x7fff;
                if value > 1 {
                    *slot = by_index.get(&value).cloned();
                }
            }
        }
    }
    out
}

/// Kind name of a dynamic relocation type. The type numbers belong to the
/// machine: 7 is `R_X86_64_JUMP_SLOT` but `R_AARCH64_JUMP_SLOT` is 1026.
fn relocation_kind(
    architecture: Architecture,
    r_type: object::elf::RelocationType,
) -> &'static str {
    use object::elf::*;
    match architecture {
        Architecture::X86_64 => match r_type {
            R_X86_64_JUMP_SLOT => "jump_slot",
            R_X86_64_GLOB_DAT => "glob_dat",
            R_X86_64_RELATIVE => "relative",
            R_X86_64_IRELATIVE => "irelative",
            _ => "other",
        },
        Architecture::Arm64 | Architecture::Arm64e => match r_type {
            R_AARCH64_JUMP_SLOT => "jump_slot",
            R_AARCH64_GLOB_DAT => "glob_dat",
            R_AARCH64_RELATIVE => "relative",
            R_AARCH64_IRELATIVE => "irelative",
            _ => "other",
        },
    }
}

/// Walk dynamic relocations (Elf64_Rela) from DT_JMPREL (PLT) and
/// DT_RELA tables: `{r_offset, r_info = sym<<32|type, r_addend}`.
/// `dynsym` holds `(name, version)` by `.dynsym` index; an empty name
/// marks an entry with no symbol to name.
pub fn walk_relocations(
    bytes: &[u8],
    segments: &[RawSegment],
    architecture: Architecture,
    dynsym: &[(String, Option<String>)],
    problems: &mut Vec<String>,
) -> Vec<crate::image::ElfRelocation> {
    use crate::image::{ElfRelocation, ElfRelocationSymbol};
    let mut out = Vec::new();
    // Each relocation keeps its own copy of the name of its symbol.
    let mut budget = NameBudget::for_file("relocation_names", bytes.len());
    let Some(entries) = parse_dynamic_entries(bytes, segments) else {
        return out;
    };
    let get = |tag: u64| entries.iter().find(|e| e.tag == tag).map(|e| e.value);

    let mut tables: Vec<(u64, u64, bool)> = Vec::new(); // (addr, size, is_plt)
    if let (Some(addr), Some(size)) = (
        get(0x17), // DT_JMPREL
        get(0x2),  // DT_PLTRELSZ
    ) {
        tables.push((addr, size, true));
    }
    if let (Some(addr), Some(size)) = (
        get(0x7), // DT_RELA
        get(0x8), // DT_RELASZ
    ) {
        tables.push((addr, size, false));
    }
    for (addr, size, _is_plt) in tables {
        let Some(start) = vaddr_to_offset(segments, addr) else { continue };
        let start = start as usize;
        let end = match start.checked_add(size as usize) {
            Some(end) if end <= bytes.len() => end,
            _ => continue,
        };
        for chunk in bytes[start..end].chunks_exact(24) {
            let read_u64 = |off: usize| {
                let mut buf = [0u8; 8];
                buf.copy_from_slice(&chunk[off..off + 8]);
                u64::from_le_bytes(buf)
            };
            let offset = read_u64(0);
            let info = read_u64(8);
            let addend = read_u64(16) as i64;
            let r_type = (info & 0xffff_ffff) as u32;
            let sym_index = (info >> 32) as usize;
            let kind =
                relocation_kind(architecture, object::elf::RelocationType(r_type)).to_string();
            let named = (sym_index > 0)
                .then(|| dynsym.get(sym_index))
                .flatten()
                .filter(|(name, _)| !name.is_empty());
            // A relocation whose name does not fit, or whose symbol was
            // left out, is left out whole: without the name it would
            // read as one that has no symbol.
            if let Some((name, version)) = named {
                if name == NAME_LEFT_OUT {
                    budget.skip();
                    continue;
                }
                let cost = name.len() + version.as_ref().map_or(0, String::len);
                if !budget.take(cost) {
                    continue;
                }
            }
            let symbol = named.map(|(name, version)| ElfRelocationSymbol {
                name: name.clone(),
                version: version.clone(),
            });
            out.push(ElfRelocation {
                offset,
                kind,
                symbol,
                addend,
            });
        }
    }
    problems.extend(budget.problem());
    out
}

/// Walk PT_NOTE segments for the GNU build-id (NT_GNU_BUILD_ID = 3).
pub fn walk_build_id(bytes: &[u8], segments: &[RawSegment]) -> Option<String> {
    for segment in segments.iter().filter(|s| s.p_type == object::elf::PT_NOTE) {
        let start = segment.p_offset as usize;
        let end = start.checked_add(segment.p_filesz as usize)?;
        if end > bytes.len() {
            continue;
        }
        let data = &bytes[start..end];
        let mut cursor = 0usize;
        while cursor + 12 <= data.len() {
            let read_u32 = |off: usize| {
                u32::from_le_bytes([
                    data[off],
                    data[off + 1],
                    data[off + 2],
                    data[off + 3],
                ])
            };
            let namesz = read_u32(cursor) as usize;
            let descsz = read_u32(cursor + 4) as usize;
            let note_type = read_u32(cursor + 8);
            let name_start = cursor + 12;
            let align = |v: usize| (v + 3) & !3;
            let name_end = name_start.checked_add(namesz)?;
            let desc_start = align(name_end);
            let desc_end = desc_start.checked_add(descsz)?;
            if desc_end > data.len() {
                break;
            }
            if note_type == 3 && &data[name_start..name_end] == b"GNU\0" {
                return Some(
                    data[desc_start..desc_end]
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect(),
                );
            }
            cursor = align(desc_end);
        }
    }
    None
}

#[cfg(test)]
mod flags_1_tests {
    use super::flags_1_text;

    #[test]
    fn named_bits_come_lowest_first_and_unknown_bits_are_hex_each() {
        assert_eq!(flags_1_text(0), None);
        assert_eq!(flags_1_text(0x0800_0001).as_deref(), Some("NOW PIE"));
        assert_eq!(flags_1_text(0x4000_0000).as_deref(), Some("NOCOMMON"));
        // Bit 31 and bit 63 have no name.
        assert_eq!(
            flags_1_text(0x1 | 0x8000_0000).as_deref(),
            Some("NOW 0x80000000")
        );
        assert_eq!(
            flags_1_text(0x8000_0000_0000_0000 | 0x8000_0000 | 0x8000000).as_deref(),
            Some("PIE 0x80000000 0x8000000000000000")
        );
    }
}
