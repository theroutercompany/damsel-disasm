//! `GET /api/images/{id}/imports` (#493): the imports of an image, for the
//! imports panel of the page. The server answers one request at a time, so
//! the list is paged and the page never asks for more than `MAX_LIMIT`.

use super::image::ServedImage;
use super::{ApiError, AppState, lookup_image};
use crate::CliRunError;
use axum::Json;
use axum::extract::{Path, Query, State};
use serde_json::json;
use std::collections::{HashMap, HashSet};

/// The rows of a page when the request names no `limit`.
pub(super) const DEFAULT_LIMIT: usize = 100;
/// The most rows a page has.
pub(super) const MAX_LIMIT: usize = 1000;

/// The paging value `name` of the query: `None` when absent, else a
/// non-negative integer; anything else is a 400 `invalid_args`.
pub(super) fn paging_value(query: &HashMap<String, String>, name: &str) -> Result<Option<usize>, ApiError> {
    query
        .get(name)
        .map(|text| {
            text.parse::<usize>().map_err(|_| {
                CliRunError::invalid_args(format!(
                    "invalid `{name}`: expected a non-negative integer"
                ))
                .into()
            })
        })
        .transpose()
}

/// One import as the page lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ImportRow {
    name: String,
    /// The library the name is bound to: the dylib of a Mach-O import;
    /// an ELF does not say.
    library: Option<String>,
    /// The stub or slot address, when the image has one.
    address: Option<u64>,
    /// Bound lazily, where the format says (Mach-O only).
    lazy: Option<bool>,
    /// A weak reference, where known.
    weak: Option<bool>,
}

impl ImportRow {
    fn to_json(&self) -> serde_json::Value {
        json!({
            "name": self.name,
            "library": self.library,
            "address": self.address.map(|address| format!("{address:#x}")),
            "lazy": self.lazy,
            "weak": self.weak,
        })
    }
}

/// Every import of the image. A Mach-O lists its binds as they are. An ELF
/// lists the external slots of the file and, for each name that has none,
/// the undefined symbols of its tables, which have no address of their own.
fn image_imports(image: &ServedImage) -> Vec<ImportRow> {
    match image {
        ServedImage::MachO(image) => image
            .imports()
            .iter()
            .map(|import| ImportRow {
                name: import.name.clone(),
                library: Some(import.dylib.clone()).filter(|dylib| !dylib.is_empty()),
                address: import.address,
                lazy: Some(import.is_lazy),
                weak: Some(import.is_weak),
            })
            .collect(),
        ServedImage::Elf(image) => {
            let mut rows: Vec<ImportRow> = image
                .externals
                .iter()
                .map(|external| ImportRow {
                    name: external.name.clone(),
                    library: None,
                    address: Some(external.address),
                    lazy: None,
                    weak: Some(external.weak),
                })
                .collect();
            let mut seen: HashSet<&str> = image
                .externals
                .iter()
                .map(|external| external.name.as_str())
                .collect();
            // An unstripped ELF lists `free` (.dynsym) and `free@GLIBC_2.2.5`
            // (.symtab): the versioned form goes when the bare one is listed.
            let bare: HashSet<&str> = seen
                .iter()
                .copied()
                .chain(
                    image
                        .symbols
                        .iter()
                        .filter(|symbol| !symbol.defined)
                        .map(|symbol| symbol.name.as_str()),
                )
                .filter(|name| !name.contains('@'))
                .collect();
            for symbol in &image.symbols {
                let versioned_twin = symbol
                    .name
                    .split_once('@')
                    .is_some_and(|(base, _)| bare.contains(base));
                if !symbol.defined
                    && !symbol.name.is_empty()
                    && !versioned_twin
                    && seen.insert(symbol.name.as_str())
                {
                    rows.push(ImportRow {
                        name: symbol.name.clone(),
                        library: None,
                        address: None,
                        lazy: None,
                        weak: None,
                    });
                }
            }
            rows
        }
    }
}

/// How many imports the image has: the `total` of the imports route.
pub(super) fn import_count(image: &ServedImage) -> usize {
    image_imports(image).len()
}

/// The rows whose name contains `needle` (any case; all rows for an empty
/// one), by name and then by address.
fn filtered_sorted(mut rows: Vec<ImportRow>, needle: &str) -> Vec<ImportRow> {
    let needle = needle.trim().to_lowercase();
    if !needle.is_empty() {
        rows.retain(|row| row.name.to_lowercase().contains(&needle));
    }
    rows.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.address.cmp(&right.address))
            .then_with(|| left.library.cmp(&right.library))
    });
    rows
}

/// GET /api/images/{id}/imports?q=&offset=&limit= — the image's imports.
///
/// `q` keeps the names that contain it without regard to case; the rows are
/// sorted by name; `offset` (0 by default) and `limit` (100 by default, at
/// most 1000) cut a page. The answer:
///
/// ```json
/// { "imports": [{ "name": "_puts", "library": "/usr/lib/libSystem.B.dylib",
///                 "address": "0x100008018", "lazy": true, "weak": false }],
///   "total": 9, "offset": 0, "limit": 100 }
/// ```
///
/// A malformed or negative `offset` or `limit` is a 400 `invalid_args`.
/// `total` counts every row that matches `q`. `library`, `address`, `lazy`
/// and `weak` are `null` where the image does not say.
pub(super) async fn image_imports_page(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let stored = lookup_image(&state, &image_id)?;
    let offset = paging_value(&query, "offset")?.unwrap_or(0);
    let limit = paging_value(&query, "limit")?;
    let rows = filtered_sorted(
        image_imports(&stored.image),
        query.get("q").map_or("", String::as_str),
    );
    let limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let page: Vec<_> = rows
        .iter()
        .skip(offset)
        .take(limit)
        .map(ImportRow::to_json)
        .collect();
    Ok(Json(json!({
        "imports": page,
        "total": rows.len(),
        "offset": offset,
        "limit": limit,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, address: Option<u64>) -> ImportRow {
        ImportRow {
            name: name.to_string(),
            library: None,
            address,
            lazy: None,
            weak: None,
        }
    }

    #[test]
    fn rows_are_filtered_without_regard_to_case_and_sorted() {
        let rows = vec![
            row("_strlen", Some(0x30)),
            row("_Puts", Some(0x20)),
            row("_puts", Some(0x10)),
            row("_puts", None),
        ];
        let all = filtered_sorted(rows.clone(), "  ");
        let names: Vec<_> = all.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["_Puts", "_puts", "_puts", "_strlen"]);
        // The same name: no address first, then by address.
        assert_eq!(all[1].address, None);
        assert_eq!(all[2].address, Some(0x10));

        let puts = filtered_sorted(rows, "PUTS");
        assert_eq!(puts.len(), 3);
    }

    #[test]
    fn an_elf_lists_its_externals_and_its_other_undefined_symbols_once() {
        let bytes = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .expect("workspace root")
                .join("fixtures/bin/elf-x86_64-sample"),
        )
        .expect("fixture");
        let mut elf = damsel_elf::load_bytes(None, bytes).expect("elf image");
        let undefined = |name: &str| damsel_elf::ElfSymbol {
            name: name.to_string(),
            address: 0,
            size: 0,
            defined: false,
            is_text: false,
            dynamic: true,
            is_import: true,
            version: None,
            version_default: false,
            binding: damsel_elf::ElfBinding::Global,
            visibility: damsel_elf::ElfVisibility::Default,
            kind: damsel_elf::ElfSymbolType::NoType,
            absolute: false,
        };
        elf.externals.push(damsel_elf::ElfExternal {
            name: "ext".to_string(),
            address: 0x2000,
            weak: true,
        });
        elf.symbols
            .extend([undefined("ext"), undefined("malloc"), undefined("malloc")]);
        let rows = filtered_sorted(image_imports(&ServedImage::Elf(Box::new(elf))), "");
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].name, "ext");
        assert_eq!(rows[0].address, Some(0x2000));
        assert_eq!(rows[0].weak, Some(true));
        assert_eq!(rows[1].name, "malloc");
        assert_eq!(rows[1].address, None);
        assert_eq!(rows[1].library, None);
    }

    #[test]
    fn an_elf_drops_a_versioned_name_when_the_bare_name_is_listed() {
        let bytes = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .expect("workspace root")
                .join("fixtures/bin/elf-x86_64-sample"),
        )
        .expect("fixture");
        let mut elf = damsel_elf::load_bytes(None, bytes).expect("elf image");
        let undefined = |name: &str, dynamic: bool| damsel_elf::ElfSymbol {
            name: name.to_string(),
            address: 0,
            size: 0,
            defined: false,
            is_text: false,
            dynamic,
            is_import: true,
            version: None,
            version_default: false,
            binding: damsel_elf::ElfBinding::Global,
            visibility: damsel_elf::ElfVisibility::Default,
            kind: damsel_elf::ElfSymbolType::NoType,
            absolute: false,
        };
        elf.symbols.extend([
            undefined("free", true),
            undefined("free@GLIBC_2.2.5", false),
            undefined("memcpy@@GLIBC_2.14", false),
            undefined("only@GLIBC_2.2.5", false),
        ]);
        let rows = filtered_sorted(image_imports(&ServedImage::Elf(Box::new(elf))), "");
        let names: Vec<_> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["free", "memcpy@@GLIBC_2.14", "only@GLIBC_2.2.5"]);
    }
}
