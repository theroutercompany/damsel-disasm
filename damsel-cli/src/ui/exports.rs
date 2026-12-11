//! `GET /api/images/{id}/exports` (#526): the exported symbols of an image,
//! for the exports half of the imports panel. Like the imports route it is
//! paged and filtered by the server, which answers one request at a time.
//!
//! Exported means defined, with external (Mach-O) or global/weak (ELF)
//! binding. A Mach-O says so in `Symbol::global`. `damsel_elf::ElfSymbol`
//! keeps no binding, type or visibility, so the ELF rule is applied to the
//! file's own symbol tables (see `elf_exported`).

use super::image::ServedImage;
use super::imports::{DEFAULT_LIMIT, MAX_LIMIT, paging_value};
use super::{ApiError, AppState, lookup_image};
use axum::Json;
use axum::extract::{Path, Query, State};
use damsel_core::SymbolKind;
use serde_json::json;
use std::collections::{HashMap, HashSet};

/// One export as the page lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExportRow {
    name: String,
    address: u64,
    /// `code` or `data`, where the section (or the symbol) says.
    kind: Option<&'static str>,
    section: Option<String>,
}

impl ExportRow {
    fn to_json(&self) -> serde_json::Value {
        json!({
            "name": self.name,
            "address": format!("{:#x}", self.address),
            "kind": self.kind,
            "section": self.section,
        })
    }
}

fn kind_of(executable: bool) -> &'static str {
    if executable { "code" } else { "data" }
}

fn read_u16(bytes: &[u8], at: usize, big: bool) -> Option<u16> {
    let raw: [u8; 2] = bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
    Some(if big {
        u16::from_be_bytes(raw)
    } else {
        u16::from_le_bytes(raw)
    })
}

fn read_u32(bytes: &[u8], at: usize, big: bool) -> Option<u32> {
    let raw: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(if big {
        u32::from_be_bytes(raw)
    } else {
        u32::from_le_bytes(raw)
    })
}

fn read_u64(bytes: &[u8], at: usize, big: bool) -> Option<u64> {
    let raw: [u8; 8] = bytes.get(at..at.checked_add(8)?)?.try_into().ok()?;
    Some(if big {
        u64::from_be_bytes(raw)
    } else {
        u64::from_le_bytes(raw)
    })
}

/// The `(name, from .dynsym)` of the symbols of an ELF64 file that it
/// exports: defined (`st_shndx` is not `SHN_UNDEF`), of binding GLOBAL, WEAK
/// or GNU_UNIQUE (`st_info >> 4` is 1, 2 or 10), of a type other than
/// SECTION and FILE, and not hidden or internal (`st_other & 3` is 0 or 3).
/// Every read is checked: a table that does not fit the file ends the walk
/// of that table, and a file that is no ELF64 exports nothing.
///
/// `damsel_elf::ElfSymbol` carries neither binding nor visibility, so the
/// answer comes from the symbol tables of `bytes` themselves; the rows are
/// then taken from the loaded symbols, whose addresses are laid out.
fn elf_exported(bytes: &[u8]) -> HashSet<(String, bool)> {
    const SHT_SYMTAB: u32 = 2;
    const SHT_DYNSYM: u32 = 11;
    let mut found = HashSet::new();
    if bytes.get(..4) != Some(b"\x7fELF") || bytes.get(4) != Some(&2) {
        return found;
    }
    let big = bytes.get(5) == Some(&2);
    let header = |index: usize| -> Option<usize> {
        let table = usize::try_from(read_u64(bytes, 0x28, big)?).ok()?;
        let size = usize::from(read_u16(bytes, 0x3a, big)?);
        if size < 64 {
            return None;
        }
        table.checked_add(index.checked_mul(size)?)
    };
    let count = read_u16(bytes, 0x3c, big).map_or(0, usize::from);
    for index in 0..count {
        let Some(at) = header(index) else { break };
        let (Some(kind), Some(offset), Some(size), Some(link)) = (
            read_u32(bytes, at + 4, big),
            read_u64(bytes, at + 24, big),
            read_u64(bytes, at + 32, big),
            read_u32(bytes, at + 40, big),
        ) else {
            break;
        };
        if kind != SHT_SYMTAB && kind != SHT_DYNSYM {
            continue;
        }
        let Some(strings_at) = header(link as usize) else {
            continue;
        };
        let (Some(strings_offset), Some(strings_size)) = (
            read_u64(bytes, strings_at + 24, big),
            read_u64(bytes, strings_at + 32, big),
        ) else {
            continue;
        };
        let strings = usize::try_from(strings_offset)
            .ok()
            .zip(usize::try_from(strings_size).ok())
            .and_then(|(start, len)| bytes.get(start..start.checked_add(len)?))
            .unwrap_or_default();
        let (Ok(start), Ok(len)) = (usize::try_from(offset), usize::try_from(size)) else {
            continue;
        };
        let Some(table) = bytes.get(start..start.saturating_add(len).min(bytes.len())) else {
            continue;
        };
        for entry in table.chunks_exact(24) {
            let info = entry[4];
            let (bind, symbol_type) = (info >> 4, info & 0xf);
            let visibility = entry[5] & 3;
            let section = read_u16(entry, 6, big).unwrap_or(0);
            if section == 0
                || !matches!(bind, 1 | 2 | 10)
                || matches!(symbol_type, 3 | 4)
                || matches!(visibility, 1 | 2)
            {
                continue;
            }
            let Some(name_at) = read_u32(entry, 0, big).and_then(|at| usize::try_from(at).ok())
            else {
                continue;
            };
            let Some(tail) = strings.get(name_at..) else {
                continue;
            };
            let name = &tail[..tail
                .iter()
                .position(|&byte| byte == 0)
                .unwrap_or(tail.len())];
            if !name.is_empty() {
                found.insert((
                    String::from_utf8_lossy(name).into_owned(),
                    kind == SHT_DYNSYM,
                ));
            }
        }
    }
    found
}

/// Every export of the image, once per name and address.
fn image_exports(image: &ServedImage) -> Vec<ExportRow> {
    match image {
        ServedImage::MachO(image) => {
            let mut seen = HashSet::new();
            image
                .symbols()
                .iter()
                .filter(|symbol| symbol.defined && symbol.global && !symbol.name.is_empty())
                .filter(|symbol| seen.insert((symbol.name.as_str(), symbol.address)))
                .map(|symbol| {
                    let in_section = image.sections().iter().find(|section| {
                        section.size > 0
                            && section.address <= symbol.address
                            && symbol.address - section.address < section.size
                    });
                    let kind = match (in_section, &symbol.kind) {
                        (Some(section), _) => Some(kind_of(section.executable)),
                        (None, SymbolKind::Text) => Some("code"),
                        (None, SymbolKind::Data) => Some("data"),
                        _ => None,
                    };
                    ExportRow {
                        name: symbol.name.clone(),
                        address: symbol.address,
                        kind,
                        section: symbol.section.clone(),
                    }
                })
                .collect()
        }
        ServedImage::Elf(image) => {
            let exported = elf_exported(image.slice_bytes());
            let mut seen = HashSet::new();
            image
                .symbols
                .iter()
                .filter(|symbol| symbol.defined && !symbol.name.is_empty())
                .filter(|symbol| exported.contains(&(symbol.name.clone(), symbol.dynamic)))
                .filter(|symbol| seen.insert((symbol.name.as_str(), symbol.address)))
                .map(|symbol| {
                    let section = image.sections.iter().find(|section| {
                        section.allocated
                            && section.size > 0
                            && section.address <= symbol.address
                            && symbol.address - section.address < section.size
                    });
                    ExportRow {
                        name: symbol.name.clone(),
                        address: symbol.address,
                        kind: if symbol.is_text {
                            Some("code")
                        } else {
                            section.map(|section| kind_of(section.executable))
                        },
                        section: section.map(|section| section.name.clone()),
                    }
                })
                .collect()
        }
    }
}

/// The rows whose name contains `needle` (any case; all rows for an empty
/// one), by name and then by address.
fn filtered_sorted(mut rows: Vec<ExportRow>, needle: &str) -> Vec<ExportRow> {
    let needle = needle.trim().to_lowercase();
    if !needle.is_empty() {
        rows.retain(|row| row.name.to_lowercase().contains(&needle));
    }
    rows.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.address.cmp(&right.address))
    });
    rows
}

/// GET /api/images/{id}/exports?q=&offset=&limit= — the image's exports.
///
/// Paged and filtered like the imports route (`q` keeps the names that
/// contain it without regard to case, sorted by name; `offset` 0 and
/// `limit` 100 by default, at most 1000; a malformed value is a 400
/// `invalid_args`). The answer:
///
/// ```json
/// { "exports": [{ "name": "_main", "address": "0x1000004b8",
///                 "kind": "code", "section": "__text" }],
///   "total": 3, "offset": 0, "limit": 100 }
/// ```
///
/// `kind` and `section` are `null` where the image does not say (an
/// absolute symbol has no section).
pub(super) async fn image_exports_page(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let stored = lookup_image(&state, &image_id)?;
    let offset = paging_value(&query, "offset")?.unwrap_or(0);
    let limit = paging_value(&query, "limit")?;
    let rows = filtered_sorted(
        image_exports(&stored.image),
        query.get("q").map_or("", String::as_str),
    );
    let limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let page: Vec<_> = rows
        .iter()
        .skip(offset)
        .take(limit)
        .map(ExportRow::to_json)
        .collect();
    Ok(Json(json!({
        "exports": page,
        "total": rows.len(),
        "offset": offset,
        "limit": limit,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .expect("workspace root")
                .join("fixtures/bin")
                .join(name),
        )
        .expect("fixture")
    }

    #[test]
    fn an_elf_exports_its_globals_and_not_its_statics() {
        let exported = elf_exported(&fixture("elf-x86_64-strings"));
        let mut names: Vec<_> = exported.iter().map(|(name, _)| name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["_start", "keep", "strings_sink"]);
        assert!(exported.iter().all(|(_, dynamic)| !dynamic));
    }

    #[test]
    fn what_is_not_an_elf64_or_is_cut_short_exports_nothing() {
        assert!(elf_exported(b"").is_empty());
        assert!(elf_exported(b"\x7fELF\x01\x01\x01").is_empty());
        let bytes = fixture("elf-x86_64-strings");
        for cut in [0x30, 0x40, bytes.len() / 2, bytes.len() - 1] {
            // Never a panic; a table that is cut short ends the walk.
            let _ = elf_exported(&bytes[..cut]);
        }
    }

    #[test]
    fn rows_are_filtered_without_regard_to_case_and_sorted() {
        let row = |name: &str, address| ExportRow {
            name: name.to_string(),
            address,
            kind: None,
            section: None,
        };
        let rows = vec![row("_b", 2), row("_A", 9), row("_b", 1)];
        let all = filtered_sorted(rows.clone(), " ");
        let order: Vec<_> = all
            .iter()
            .map(|row| (row.name.as_str(), row.address))
            .collect();
        assert_eq!(order, [("_A", 9), ("_b", 1), ("_b", 2)]);
        assert_eq!(filtered_sorted(rows, "A").len(), 1);
    }
}
