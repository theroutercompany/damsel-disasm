//! `GET /api/images/{id}/exports` (#526): the exported symbols of an image,
//! for the exports half of the imports panel. Like the imports route it is
//! paged and filtered by the server, which answers one request at a time.
//!
//! Exported means defined, with external (Mach-O) or global/weak (ELF)
//! binding. A Mach-O says so in `Symbol::global`; an ELF symbol says it in
//! the binding, visibility and type the loader keeps (see `elf_exported`).
//!
//! The rows are built once per stored image (the first request that asks
//! for them) and kept, sorted by name and address, for as long as the image
//! is stored: a page or a filter only reads them. Building a row finds the
//! section of an address in a table of disjoint ranges ([`SectionIndex`]),
//! so it costs a binary search and not a walk over the sections.

use super::image::ServedImage;
use super::imports::{DEFAULT_LIMIT, MAX_LIMIT, paging_value};
use super::{ApiError, AppState, lookup_image};
use axum::Json;
use axum::extract::{Path, Query, State};
use damsel_core::SymbolKind;
use damsel_elf::{ElfBinding, ElfSymbol, ElfSymbolType, ElfVisibility};
use serde_json::json;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// One export as the page lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ExportRow {
    name: String,
    address: u64,
    /// `code` or `data`, where the section (or the symbol) says.
    kind: Option<&'static str>,
    /// The section's name. One allocation per section, shared by its rows.
    section: Option<Arc<str>>,
    /// The version of a versioned ELF symbol (`.gnu.version`), if any.
    version: Option<String>,
    /// `version` is the default one (`foo@@V2`), not a hidden one (`foo@V1`).
    version_default: bool,
}

/// The exports of an image, sorted by name and then by address.
pub(super) type ExportRows = Vec<ExportRow>;

impl ExportRow {
    fn to_json(&self) -> serde_json::Value {
        json!({
            "name": self.name,
            "address": format!("{:#x}", self.address),
            "kind": self.kind,
            "section": self.section.as_deref(),
            "version": self.version,
            "versionDefault": self.version_default,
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

/// The section that holds an address, by binary search.
///
/// Sections may overlap (`.tbss` lies over the sections after it). The
/// table cuts the address space at every start and end of a section into
/// disjoint ranges, each naming the first section (in file order) that
/// covers it, which is the section a walk over the sections in order would
/// find. Building it costs a sort; a lookup costs a binary search.
struct SectionIndex {
    /// `(start, end, section)`, sorted, not overlapping; `end` is exclusive.
    ranges: Vec<(u128, u128, usize)>,
}

impl SectionIndex {
    /// From `(address, size)` of each section, in order; a section of size
    /// 0 holds no address. A section is named by its position in `sections`.
    fn new(sections: impl Iterator<Item = (u64, u64)>) -> Self {
        let sections: Vec<(u128, u128)> = sections
            .map(|(address, size)| {
                let start = u128::from(address);
                (
                    start,
                    if size == 0 {
                        start
                    } else {
                        start + u128::from(size)
                    },
                )
            })
            .collect();
        let mut starts: Vec<(u128, usize)> = Vec::new();
        let mut ends: Vec<(u128, usize)> = Vec::new();
        for (index, &(start, end)) in sections.iter().enumerate() {
            if end > start {
                starts.push((start, index));
                ends.push((end, index));
            }
        }
        starts.sort_unstable();
        ends.sort_unstable();
        let mut cuts: Vec<u128> = starts.iter().chain(&ends).map(|&(at, _)| at).collect();
        cuts.sort_unstable();
        cuts.dedup();
        let (mut next_start, mut next_end) = (0, 0);
        let mut active = BTreeSet::new();
        let mut ranges = Vec::new();
        for (position, &cut) in cuts.iter().enumerate() {
            while next_end < ends.len() && ends[next_end].0 <= cut {
                active.remove(&ends[next_end].1);
                next_end += 1;
            }
            while next_start < starts.len() && starts[next_start].0 <= cut {
                active.insert(starts[next_start].1);
                next_start += 1;
            }
            if let (Some(&first), Some(&upto)) = (active.first(), cuts.get(position + 1)) {
                ranges.push((cut, upto, first));
            }
        }
        Self { ranges }
    }

    /// The position of the first section that holds `address`.
    fn find(&self, address: u64) -> Option<usize> {
        let address = u128::from(address);
        let after = self
            .ranges
            .partition_point(|&(start, _, _)| start <= address);
        let &(_, end, section) = self.ranges.get(after.checked_sub(1)?)?;
        (address < end).then_some(section)
    }
}

/// One shared name per section.
fn shared_names<'a>(names: impl Iterator<Item = &'a str>) -> HashMap<&'a str, Arc<str>> {
    let mut shared = HashMap::new();
    for name in names {
        shared.entry(name).or_insert_with(|| Arc::from(name));
    }
    shared
}

/// Every export of the image, once per name and address, sorted by name
/// and then by address.
pub(super) fn image_exports(image: &ServedImage) -> ExportRows {
    let mut rows = match image {
        ServedImage::MachO(image) => {
            let sections = image.sections();
            let index = SectionIndex::new(
                sections
                    .iter()
                    .map(|section| (section.address, section.size)),
            );
            let names = shared_names(
                image
                    .symbols()
                    .iter()
                    .filter_map(|symbol| symbol.section.as_deref()),
            );
            let mut seen = HashSet::new();
            image
                .symbols()
                .iter()
                .filter(|symbol| symbol.defined && symbol.global && !symbol.name.is_empty())
                .filter(|symbol| seen.insert((symbol.name.as_str(), symbol.address)))
                .map(|symbol| {
                    let in_section = index.find(symbol.address).map(|at| &sections[at]);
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
                        section: symbol
                            .section
                            .as_deref()
                            .and_then(|name| names.get(name).cloned()),
                        version: None,
                        version_default: false,
                    }
                })
                .collect::<Vec<_>>()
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
            let allocated = |section: &&damsel_elf::ElfSection| section.allocated;
            let sections: Vec<_> = image.sections.iter().filter(allocated).collect();
            let index = SectionIndex::new(
                sections
                    .iter()
                    .map(|section| (section.address, section.size)),
            );
            let names = shared_names(sections.iter().map(|section| section.name.as_str()));
            // The loader gives a version to `.dynsym` symbols only: the
            // `.symtab` copy of a versioned export has none, and goes
            // wherever it comes in the order.
            let versioned: HashSet<(&str, u64)> = exported
                .iter()
                .filter(|symbol| symbol.version.is_some())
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
                .filter(|symbol| {
                    symbol.version.is_some()
                        || !versioned.contains(&(symbol.name.as_str(), symbol.address))
                })
                .filter(|symbol| {
                    seen.insert((
                        symbol.name.as_str(),
                        symbol.address,
                        symbol.version.as_deref(),
                    ))
                })
                .map(|symbol| {
                    let section = index.find(symbol.address).map(|at| sections[at]);
                    ExportRow {
                        name: symbol.name.clone(),
                        address: symbol.address,
                        kind: if symbol.is_text {
                            Some("code")
                        } else {
                            section.map(|section| kind_of(section.executable))
                        },
                        section: section
                            .and_then(|section| names.get(section.name.as_str()).cloned()),
                        version: symbol.version.clone(),
                        version_default: symbol.version.is_some() && symbol.version_default,
                    }
                })
                .collect()
        }
    };
    rows.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.address.cmp(&right.address))
            .then_with(|| left.version.cmp(&right.version))
    });
    rows
}

/// Whether `name` contains `needle`, which is already in lower case.
fn name_matches(name: &str, needle: &str) -> bool {
    if name.is_ascii() && needle.is_ascii() {
        let (name, needle) = (name.as_bytes(), needle.as_bytes());
        needle.is_empty()
            || name
                .windows(needle.len())
                .any(|window| window.eq_ignore_ascii_case(needle))
    } else {
        name.to_lowercase().contains(needle)
    }
}

/// Whether `row` shows `needle` (in lower case): in its name, or in
/// `name@version` (`name@@version` for a default version), the text the page
/// displays for a versioned export.
fn row_matches(row: &ExportRow, needle: &str) -> bool {
    name_matches(&row.name, needle)
        || row.version.as_deref().is_some_and(|version| {
            name_matches(&format!("{}@{version}", row.name), needle)
                || (row.version_default
                    && name_matches(&format!("{}@@{version}", row.name), needle))
        })
}

/// The page of the rows whose name contains `needle` (any case; all rows
/// for an empty one), and the number of those rows. The rows are sorted.
fn page_of<'a>(
    rows: &'a [ExportRow],
    needle: &str,
    offset: usize,
    limit: usize,
) -> (Vec<&'a ExportRow>, usize) {
    let needle = needle.trim().to_lowercase();
    if needle.is_empty() {
        let page = rows.iter().skip(offset).take(limit).collect();
        return (page, rows.len());
    }
    let mut total = 0;
    let mut page = Vec::new();
    for row in rows.iter().filter(|row| row_matches(row, &needle)) {
        if total >= offset && page.len() < limit {
            page.push(row);
        }
        total += 1;
    }
    (page, total)
}

/// GET /api/images/{id}/exports?q=&offset=&limit= — the image's exports.
///
/// Paged and filtered like the imports route (`q` keeps the names that
/// contain it, or `name@version` as the page shows it, without regard to
/// case, sorted by name; `offset` 0 and
/// `limit` 100 by default, at most 1000; a malformed value is a 400
/// `invalid_args`). The answer:
///
/// ```json
/// { "exports": [{ "name": "_main", "address": "0x1000004b8",
///                 "kind": "code", "section": "__text", "version": null,
///                 "versionDefault": false }],
///   "total": 3, "offset": 0, "limit": 100 }
/// ```
///
/// `kind` and `section` are `null` where the image does not say (an
/// absolute symbol has no section). `version` is the ELF symbol version
/// (`foo@VERS_1` and `foo@@VERS_2` are two rows of the name `foo` at
/// different addresses), `null` for an unversioned symbol and in Mach-O.
/// `versionDefault` is true for the default version of a symbol the image
/// defines (`foo@@VERS_2`, which the page shows with two `@`), false for a
/// hidden one (`foo@VERS_1`), an unversioned symbol and a file without
/// section headers.
///
/// What counts as an export (see `elf_exported`): a defined symbol of
/// external (Mach-O) or global, weak or unique (ELF) binding and default or
/// protected visibility, that is not a section or file symbol. The symbol
/// GNU ld and lld write for each version definition (ABS, OBJECT, size 0,
/// value 0, named like the version, such as `VERS_1`) is not an export. A
/// `name@VER` of `.symtab` is left out where the bare `name` is exported at
/// the same address.
///
/// The rows are built by the first request on an image and kept with it;
/// every later page and filter reads them (`StoredImageHandle::exports`).
pub(super) async fn image_exports_page(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let stored = lookup_image(&state, &image_id)?;
    let offset = paging_value(&query, "offset")?.unwrap_or(0);
    let limit = paging_value(&query, "limit")?;
    let limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let (page, total) = page_of(
        stored.exports(),
        query.get("q").map_or("", String::as_str),
        offset,
        limit,
    );
    let page: Vec<_> = page.into_iter().map(ExportRow::to_json).collect();
    Ok(Json(json!({
        "exports": page,
        "total": total,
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
            version_default: false,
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
            version: None,
            version_default: false,
        };
        let rows = vec![row("_A", 9), row("_b", 1), row("_b", 2)];
        let (all, total) = page_of(&rows, " ", 1, 5);
        assert_eq!((all.len(), total), (2, 3));
        assert_eq!(all[0].address, 1);
        let (found, total) = page_of(&rows, "A", 0, 5);
        assert_eq!((found.len(), total), (1, 1));
        let (second, total) = page_of(&rows, "B", 1, 1);
        assert_eq!((second.len(), total, second[0].address), (1, 2, 2));
        assert_eq!(page_of(&rows, "é", 0, 5).1, 0);
    }

    #[test]
    fn the_section_index_finds_the_first_section_that_holds_an_address() {
        // .text 0x1000..0x1010, a zero-size one, an overlapping one
        // (.tbss-like) 0x1008..0x1020, then 0x2000..0x2004.
        let index = SectionIndex::new(
            [(0x1000, 0x10), (0x1004, 0), (0x1008, 0x18), (0x2000, 4)].into_iter(),
        );
        assert_eq!(index.find(0x0fff), None);
        assert_eq!(index.find(0x1000), Some(0));
        assert_eq!(index.find(0x100f), Some(0));
        assert_eq!(index.find(0x1010), Some(2));
        assert_eq!(index.find(0x101f), Some(2));
        assert_eq!(index.find(0x1020), None);
        assert_eq!(index.find(0x2003), Some(3));
        assert_eq!(index.find(0x2004), None);
        assert_eq!(index.find(u64::MAX), None);
        assert_eq!(SectionIndex::new(std::iter::empty()).find(0), None);
    }
}
