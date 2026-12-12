//! `GET /api/images/{id}/exports` (#526): the exported symbols of an image,
//! for the exports half of the imports panel. Like the imports route it is
//! paged and filtered by the server, which answers one request at a time.
//!
//! Exported means defined, with external (Mach-O) or global/weak (ELF)
//! binding. A Mach-O says so in `Symbol::global`; an ELF symbol says it in
//! the binding, visibility and type the loader keeps (see `elf_exported`).

use super::image::ServedImage;
use super::imports::{DEFAULT_LIMIT, MAX_LIMIT, paging_value};
use super::{ApiError, AppState, lookup_image};
use axum::Json;
use axum::extract::{Path, Query, State};
use damsel_core::SymbolKind;
use damsel_elf::{ElfBinding, ElfSymbol, ElfSymbolType, ElfVisibility};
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

/// Whether an ELF symbol is an export: defined, of binding GLOBAL, WEAK or
/// GNU_UNIQUE, visible outside (default or protected visibility), and of a
/// type other than SECTION and FILE.
///
/// The symbol that GNU ld and lld write for each version definition (ABS,
/// OBJECT, size 0, value 0; its name is the version, such as `VERS_1`) says
/// which versions the file defines and is not a symbol of the program, so
/// it is no export either.
fn elf_exported(symbol: &ElfSymbol) -> bool {
    symbol.defined
        && !symbol.name.is_empty()
        && matches!(
            symbol.binding,
            ElfBinding::Global | ElfBinding::Weak | ElfBinding::Unique
        )
        && matches!(
            symbol.visibility,
            ElfVisibility::Default | ElfVisibility::Protected
        )
        && !matches!(symbol.kind, ElfSymbolType::Section | ElfSymbolType::File)
        && !(symbol.absolute
            && symbol.kind == ElfSymbolType::Object
            && symbol.size == 0
            && symbol.address == 0)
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
            // A `name@VER` or `name@@VER` of `.symtab` is the versioned
            // spelling of `name`: left out where the bare name is exported
            // at the same address.
            let exported: Vec<&ElfSymbol> = image
                .symbols
                .iter()
                .filter(|symbol| elf_exported(symbol))
                .collect();
            let bare: HashSet<(&str, u64)> = exported
                .iter()
                .map(|symbol| (symbol.name.as_str(), symbol.address))
                .collect();
            let mut seen = HashSet::new();
            exported
                .into_iter()
                .filter(|symbol| {
                    symbol.name.split_once('@').is_none_or(|(bare_name, _)| {
                        bare_name.is_empty() || !bare.contains(&(bare_name, symbol.address))
                    })
                })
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

    fn symbol(binding: ElfBinding, visibility: ElfVisibility, kind: ElfSymbolType) -> ElfSymbol {
        ElfSymbol {
            name: "s".to_string(),
            address: 0x10,
            size: 4,
            defined: true,
            is_text: false,
            dynamic: false,
            is_import: false,
            version: None,
            binding,
            visibility,
            kind,
            absolute: false,
        }
    }

    #[test]
    fn exported_is_defined_global_visible_and_not_a_section_or_file() {
        use ElfBinding::{Global, Local, Unique, Weak};
        use ElfSymbolType::{File, Func, Object, Section};
        use ElfVisibility::{Default, Hidden, Internal, Protected};
        assert!(elf_exported(&symbol(Global, Default, Func)));
        assert!(elf_exported(&symbol(Weak, Protected, Object)));
        assert!(elf_exported(&symbol(Unique, Default, Object)));
        assert!(!elf_exported(&symbol(Local, Default, Func)));
        assert!(!elf_exported(&symbol(Global, Hidden, Func)));
        assert!(!elf_exported(&symbol(Global, Internal, Func)));
        assert!(!elf_exported(&symbol(Global, Default, Section)));
        assert!(!elf_exported(&symbol(Global, Default, File)));
        assert!(!elf_exported(&symbol(ElfBinding::Other(7), Default, Func)));
        let mut undefined = symbol(Global, Default, Func);
        undefined.defined = false;
        assert!(!elf_exported(&undefined));
        let mut version = symbol(Global, Default, Object);
        (version.absolute, version.size, version.address) = (true, 0, 0);
        assert!(!elf_exported(&version));
        // An absolute symbol with a value is an export.
        version.address = 0x1234;
        assert!(elf_exported(&version));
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
