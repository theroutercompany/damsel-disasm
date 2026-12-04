//! ELF string harvesting (`strings_v1`, Wave 5B.4b): zero-terminated
//! runs of text (`damsel_core::reader_string`) over read-only data
//! sections, same fact vocabulary as the Mach-O pass. Values stay out
//! of the project (privacy design).

use crate::image::ElfImage;
use damsel_project::{AnalysisFact, Confidence, FactKind, FactProvenance, ObjectId, TypedStore};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ElfStringsError {
    #[error("project store error during ELF string harvest: {0}")]
    Store(#[from] damsel_project::StoreError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElfStringsOutcome {
    pub strings: usize,
}

const PASS: &str = "strings_v1";
const MIN_LEN: usize = 4;

pub fn harvest_elf_strings(
    store: &mut impl TypedStore,
    image: &ElfImage,
    source_id: i64,
    analyzer_version: &str,
) -> Result<ElfStringsOutcome, ElfStringsError> {
    let provenance = FactProvenance::analyzer(PASS, analyzer_version);
    let mut count = 0usize;

    for section in &image.sections {
        let lower = section.name.to_ascii_lowercase();
        let is_rodata = lower.contains("rodata") || lower.contains("str");
        if !is_rodata || !section.allocated || section.size == 0 {
            continue;
        }
        let Some(bytes) = image.read_at_vaddr(section.address, section.size as usize) else {
            continue;
        };
        let mut cursor = 0usize;
        while cursor < bytes.len() {
            let start = cursor;
            let end = bytes[start..]
                .iter()
                .position(|b| *b == 0)
                .map(|p| start + p)
                .unwrap_or(bytes.len());
            let run = &bytes[start..end];
            cursor = (end + 1).min(bytes.len());
            // The minimum counts characters, as the Mach-O pass does; a
            // string is at least as many bytes as characters.
            if run.len() < MIN_LEN {
                continue;
            }
            let Some(value) = damsel_core::reader_string(run) else {
                continue;
            };
            if value.chars().count() < MIN_LEN {
                continue;
            }
            let address = section.address + start as u64;
            let object = ObjectId::new("string", format!("{address:#x}"));
            store.put_fact(AnalysisFact {
                source_id,
                object_id: Some(object),
                kind: FactKind::new("string"),
                payload: format!("utf8|len={}", value.len()),
                confidence: Confidence::Exact,
                provenance: provenance.clone(),
            })?;
            count += 1;
        }
    }
    Ok(ElfStringsOutcome { strings: count })
}

/// Read a zero-terminated string a reader wants at a virtual address
/// (bounded); CLI display mirror of `read_c_string_at_address`.
pub fn read_elf_c_string(image: &ElfImage, vaddr: u64, max_len: usize) -> Option<String> {
    c_string_of(image.read_at_vaddr(vaddr, max_len)?)
}

/// The printable string that `bytes` starts with, up to its first zero
/// byte or, without one, its end.
pub(crate) fn c_string_of(bytes: &[u8]) -> Option<String> {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    if end == 0 {
        return None;
    }
    // A string cut off by `max_len` can end inside a character.
    damsel_core::reader_string_cut(&bytes[..end], end == bytes.len()).map(str::to_string)
}
