//! String harvesting pass (`strings_v1`, Wave 4 spec §6): extract
//! zero-terminated strings from string-classified sections into
//! `string:<0xADDR>` objects with canonical facts.
//!
//! Payload format (`strings_v1`): `utf8|len=<n>` or `utf16le|len=<n>`
//! (length excluding the terminator: bytes of UTF-8, 16-bit
//! code units of UTF-16). Strings are facts, not
//! payloads: the string bytes stay in the source binary; the project
//! stores address, encoding, length, and classification (`class` fact:
//! `url|path|format|selector_like|literal` — cheap heuristics,
//! provenance-tagged inferred).

use crate::MachoError;
use damsel_project::{AnalysisFact, Confidence, FactKind, FactProvenance, ObjectId, TypedStore};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StringsError {
    #[error("project store error during string harvest: {0}")]
    Store(#[from] damsel_project::StoreError),
    #[error("analysis error during string harvest: {0}")]
    Macho(#[from] MachoError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StringsOutcome {
    pub strings: usize,
    pub classified: usize,
}

const PASS: &str = "strings_v1";
const MIN_LEN: usize = 4;

pub fn harvest_strings(
    store: &mut impl TypedStore,
    image: &damsel_core::BinaryImage,
    source_id: i64,
    analyzer_version: &str,
) -> Result<StringsOutcome, StringsError> {
    let provenance = FactProvenance::analyzer(PASS, analyzer_version);
    let mut outcome = StringsOutcome {
        strings: 0,
        classified: 0,
    };

    for section in image.sections() {
        let lower = section.name.to_ascii_lowercase();
        let is_utf16 = lower.contains("ustring");
        let is_string_section = lower.contains("string") || lower.contains("os_log");
        if !is_string_section || section.size == 0 {
            continue;
        }
        // Only sections that hold C strings, as the address reader takes
        // them: `__cfstring` holds CFString objects, not text.
        let holds_c_strings = section.kind.to_ascii_lowercase().contains("string")
            || section.name.contains("cstring")
            || section.name.contains("objc");
        if !is_utf16 && !holds_c_strings {
            continue;
        }
        let start = section.address;
        let end = section.address.saturating_add(section.size);
        let mut cursor = start;
        while cursor < end {
            let address = cursor;
            // A string that is not kept (empty, not text) is skipped
            // past its terminator; only a missing terminator ends the
            // section.
            let Some(run) = read_string(image, cursor, end, is_utf16) else {
                break;
            };
            if run.consumed == 0 {
                break;
            }
            cursor = cursor.saturating_add(run.consumed);
            let length = run.length;
            let Some((encoding, value)) = run.value else {
                continue;
            };
            if value.chars().count() < MIN_LEN {
                continue;
            }
            let object = ObjectId::new("string", format!("{address:#x}"));
            store.put_fact(AnalysisFact {
                source_id,
                object_id: Some(object.clone()),
                kind: FactKind::new("string"),
                payload: format!("{encoding}|len={length}"),
                confidence: Confidence::Exact,
                provenance: provenance.clone(),
            })?;
            outcome.strings += 1;
            if let Some(class) = classify(&value) {
                store.put_fact(AnalysisFact {
                    source_id,
                    object_id: Some(object),
                    kind: FactKind::new("string_class"),
                    payload: class.to_string(),
                    confidence: Confidence::Inferred,
                    provenance: provenance.clone(),
                })?;
                outcome.classified += 1;
            }
        }
    }
    Ok(outcome)
}

/// One zero-terminated run of a string section: how many bytes it
/// takes with its terminator, its length (bytes of UTF-8, 16-bit units
/// of UTF-16, without the terminator), and its text when it is a string
/// a reader wants (`damsel_core::is_reader_string`).
struct StringRun {
    consumed: u64,
    length: u64,
    value: Option<(&'static str, String)>,
}

/// The run at `address`, or `None` when no terminator is left before
/// `end` (or the bytes cannot be read).
fn read_string(
    image: &damsel_core::BinaryImage,
    address: u64,
    end: u64,
    utf16: bool,
) -> Option<StringRun> {
    let section = image
        .sections()
        .iter()
        .find(|s| address >= s.address && address < s.address.saturating_add(s.size))?;
    // Only bytes the file holds: a section larger than its file data
    // ends where the data ends.
    let readable_end = end.min(section.address.saturating_add(section.file_size));
    let file_offset = section
        .file_offset?
        .checked_add(address - section.address)?;
    let bytes = image.bytes_for_file_range(file_offset, readable_end.checked_sub(address)?)?;
    if !utf16 {
        let length = bytes.iter().position(|&byte| byte == 0)?;
        let value = std::str::from_utf8(&bytes[..length])
            .ok()
            .filter(|value| damsel_core::is_reader_string(value))
            .map(|value| ("utf8", value.to_string()));
        Some(StringRun {
            consumed: length as u64 + 1,
            length: length as u64,
            value,
        })
    } else {
        // UTF-16LE: zero-terminated 16-bit units (Mach-O __ustring).
        let mut units: Vec<u16> = Vec::new();
        let mut index = 0usize;
        while index + 1 < bytes.len() {
            let unit = u16::from_le_bytes([bytes[index], bytes[index + 1]]);
            index += 2;
            if unit == 0 {
                let value = String::from_utf16(&units)
                    .ok()
                    .filter(|value| damsel_core::is_reader_string(value))
                    .map(|value| ("utf16le", value));
                return Some(StringRun {
                    consumed: index as u64,
                    length: units.len() as u64,
                    value,
                });
            }
            units.push(unit);
        }
        None
    }
}

/// Cheap first-pass classification (display/filter metadata only; never
/// renames anything). Values mirror the spec's `StringClass` set.
fn classify(value: &str) -> Option<&'static str> {
    if value.starts_with("http://") || value.starts_with("https://") {
        return Some("url");
    }
    if value.contains('/') && !value.contains(' ') {
        return Some("path");
    }
    if value.contains("%s") || value.contains("%d") || value.contains("%@") {
        return Some("format");
    }
    if value.ends_with(':') && value.chars().all(|c| c.is_ascii_lowercase() || c == ':') {
        return Some("selector_like");
    }
    None
}
