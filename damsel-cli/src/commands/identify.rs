use super::common::{
    AnalysisProjectMetaShim, CliRunError, analyzer_version, is_utf16le, load_image,
    map_store_error, project_json, resolve_project_dir, utf16le_text,
};
use crate::output;
use clap::Args;
use std::path::PathBuf;

#[derive(Debug, Args)]
#[group(id = "Recon")]
#[command(about = "First-touch triage: stripped-ness, entropy, packers, anti-analysis ")]
pub(crate) struct ReconArgs {
    pub(crate) path: PathBuf,
}

pub(crate) fn handle_recon(
    path: PathBuf,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_decomp::{Verdict, assess};

    let is_elf = std::fs::read(&path)
        .map(|bytes| bytes.len() >= 4 && bytes[0..4] == *b"\x7fELF")
        .unwrap_or(false);

    let (symbol_count, sections, imports, strings) = if is_elf {
        let image = damsel_elf::load(&path)
            .map_err(|e| CliRunError::command("unsupported_input", e.to_string()))?;
        let sections: Vec<(String, Vec<u8>)> = image
            .sections
            .iter()
            .filter_map(|s| {
                image
                    .read_at_vaddr(s.address, s.size.min(4096) as usize)
                    .map(|b| (s.name.clone(), b.to_vec()))
            })
            .collect();
        let imports: Vec<String> = image
            .symbols
            .iter()
            .filter(|s| s.is_import)
            .map(|s| s.name.clone())
            .collect();
        let strings: Vec<String> = Vec::new(); // string harvest needs a project
        (image.symbols.len(), sections, imports, strings)
    } else {
        let image = load_image(path)?;
        let sections: Vec<(String, Vec<u8>)> = image
            .sections()
            .iter()
            .filter_map(|s| {
                image
                    .bytes_for_file_range(s.file_offset?, s.file_size.min(4096))
                    .map(|b| (s.name.clone(), b.to_vec()))
            })
            .collect();
        let imports: Vec<String> = image.imports().iter().map(|i| i.name.clone()).collect();
        let strings: Vec<String> = Vec::new();
        (image.symbols().len(), sections, imports, strings)
    };

    let report = assess(symbol_count, &sections, &imports, &strings);

    // Wave 8.4: catalog detections (typed severity/confidence/remediation)
    let mut catalog_detections = {
        let mut dets = damsel_recon_catalog::scan_imports(&imports);
        dets.extend(damsel_recon_catalog::scan_strings(&strings));
        dets
    };

    // Wave 8.3: Swift section inventory
    let swift_secs: Vec<(String, usize)> = sections
        .iter()
        .map(|(name, data)| (name.clone(), data.len()))
        .collect();
    let swift_sections = damsel_recon_catalog::swift::swift_sections(&swift_secs);

    // Wave 8.4: XOR-decode-loop scan on code section bytes
    {
        let text_bytes: Vec<u8> = sections
            .iter()
            .filter(|(name, _)| name == "__text" || name == ".text")
            .flat_map(|(_, data)| data.iter().copied())
            .collect();
        catalog_detections.extend(damsel_recon_catalog::scan_code_bytes_for_xor_loop(
            &text_bytes,
        ));
    }

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "recon",
            "report": serde_json::to_value(&report).unwrap_or_default(),
            "catalog_detections": serde_json::to_value(&catalog_detections).unwrap_or_default(),
        });
        println!("{}", project_json(value));
    } else {
        let verdict = match report.verdict {
            Verdict::Clean => "clean",
            Verdict::LikelyPacked => "LIKELY PACKED",
            Verdict::LikelyObfuscated => "LIKELY OBFUSCATED",
            Verdict::NeedsManualReview => "needs manual review",
        };
        println!("recon: {verdict}");
        println!(
            "  symbols        {symbol_count}{}",
            if report.stripped { " (stripped)" } else { "" }
        );
        println!(
            "  note           for CFG-flattening and opaque-predicate detection, run `damsel analyze` + `damsel decompile`"
        );
        for se in &report.section_entropies {
            let bar = "█".repeat((se.entropy * 8.0) as usize);
            println!("  {:<16} {:.2} {}", se.section, se.entropy, bar);
        }
        for packer in &report.packer_signatures {
            println!("  packer: {} ({})", packer.name, packer.evidence);
        }
        for indicator in &report.anti_analysis_indicators {
            println!("  indicator: {} — {}", indicator.name, indicator.evidence);
        }
        for det in &catalog_detections {
            let sev = format!("{:?}", det.severity).to_lowercase();
            let conf = format!("{:?}", det.confidence).to_lowercase();
            println!(
                "  catalog: {} [{}/{}] {} — {}",
                det.code, sev, conf, det.evidence, det.location
            );
            if let Some(entry) = damsel_recon_catalog::lookup(det.code) {
                println!("    → {}", entry.remediation);
            }
        }
        for sec in &swift_sections {
            println!("  swift: {} ({} bytes)", sec.name, sec.size);
        }
    }
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Identify")]
#[command(about = "Name the functions of a project that match a known library corpus")]
pub(crate) struct IdentifyArgs {
    pub(crate) project: PathBuf,
    #[arg(long, help = "Minimum match score (0.0-1.0)")]
    pub(crate) threshold: Option<f64>,
    #[arg(long, help = "Corpus file (JSON) to match against")]
    pub(crate) corpus: Option<PathBuf>,
}

pub(crate) fn handle_identify(
    project: PathBuf,
    threshold: Option<f64>,
    corpus_path: Option<PathBuf>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, function_summaries, open_store};

    let threshold = threshold.unwrap_or(0.7);
    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;

    let summaries = function_summaries(&store).map_err(map_store_error)?;
    let corpus = if let Some(path) = &corpus_path {
        // Load an exported corpus (JSON array of KnownFunction).
        let text = std::fs::read_to_string(path).map_err(|e| {
            CliRunError::command("corpus_read_error", format!("{}: {e}", path.display()))
        })?;
        serde_json::from_str(&text).map_err(|e| {
            CliRunError::command("corpus_parse_error", format!("{}: {e}", path.display()))
        })?
    } else {
        damsel_recon_catalog::reuse::glibc_minimal_corpus()
    };

    // Load the source image for decode-level fingerprinting.
    let target_path = project_dir
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".damsel"))
        .map(|stem| project_dir.with_file_name(stem));
    let elf_image = target_path
        .filter(|p| p.is_file())
        .and_then(|p| damsel_elf::load(&p).ok());

    // Read function bounds (start, end) for decode-based fingerprinting.
    let bounds: std::collections::BTreeMap<u64, (u64, u64)> = store
        .facts()
        .map_err(map_store_error)?
        .iter()
        .filter_map(|fact| {
            if fact.kind.as_str() != "function_bound" {
                return None;
            }
            let object = fact.object_id.as_ref()?;
            let address = u64::from_str_radix(object.key().trim_start_matches("0x"), 16).ok()?;
            let payload = &fact.payload;
            let start = payload.split('-').next()?.trim_start_matches("0x");
            let end = payload
                .split('-')
                .nth(1)?
                .split('|')
                .next()?
                .trim_start_matches("0x");
            let s = u64::from_str_radix(start, 16).ok()?;
            let e = u64::from_str_radix(end, 16).ok()?;
            Some((address, (s, e)))
        })
        .collect();

    // Join strings to functions via xrefs (strongest signal).
    let string_map = elf_image
        .as_ref()
        .map(|img| strings_per_function(&store, img))
        .unwrap_or_default();

    let mut results: Vec<(
        u64,
        Option<String>,
        damsel_recon_catalog::reuse::ReuseReport,
    )> = Vec::new();
    for summary in &summaries {
        // Only identify functions without names (stripped) or with
        // generic sub_ names.
        let is_unnamed = summary
            .name
            .as_deref()
            .is_none_or(|n| n.is_empty() || n.starts_with("sub_") || n.starts_with("func_"));
        if !is_unnamed {
            continue;
        }

        // Decode-based fingerprint + string references.
        let mut fingerprint = bounds
            .get(&summary.address)
            .and_then(|(s, e)| {
                elf_image.as_ref().and_then(|img| {
                    decode_for_fingerprint(img, *s, *e).map(|insts| {
                        damsel_recon_catalog::reuse::fingerprint_from_instructions(&insts)
                    })
                })
            })
            .unwrap_or(damsel_recon_catalog::reuse::FunctionFingerprint {
                strings: vec![],
                constants: vec![],
                call_count: 0,
                instruction_count: 0,
            });
        fingerprint.strings = string_map
            .get(&summary.address)
            .cloned()
            .unwrap_or_default();
        let report =
            damsel_recon_catalog::reuse::find_reuse_report(&fingerprint, &corpus, threshold);
        if !report.matches.is_empty() || !report.candidates.is_empty() {
            results.push((summary.address, summary.name.clone(), report));
        }
    }

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "identify",
            "corpus": "glibc-minimal",
            "threshold": threshold,
            "identified": results.iter().map(|(addr, name, report)| serde_json::json!({
                "address": format!("{addr:#x}"),
                "original_name": name,
                "matches": report.matches,
                "candidates": report.candidates,
            })).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
    } else {
        println!(
            "identify: {results_len} function(s) matched (corpus: glibc-minimal, threshold: {threshold})",
            results_len = results.len()
        );
        for (addr, name, report) in &results {
            println!(
                "  {addr:#010x}  {}",
                name.as_deref().unwrap_or("(stripped)")
            );
            for m in &report.matches {
                println!(
                    "    → {}::{}  score={:.2}  [{}]",
                    m.library,
                    m.name,
                    m.score,
                    m.evidence.join("; ")
                );
            }
            for c in &report.candidates {
                println!(
                    "    ? {}::{}  score={:.2} < {:.2} (candidate)  [{}]",
                    c.library,
                    c.name,
                    c.score,
                    c.threshold,
                    c.evidence.join("; ")
                );
            }
        }
    }
    Ok(())
}

/// Decode a function range and extract (mnemonic, [immediates]) pairs
/// for fingerprinting.
fn decode_for_fingerprint(
    image: &damsel_elf::ElfImage,
    start: u64,
    end: u64,
) -> Option<Vec<(String, Vec<u64>)>> {
    let length = usize::try_from(end.checked_sub(start)?).ok()?;
    let bytes = image.read_at_vaddr(start, length)?;
    // The image picks the decoder of the file's architecture.
    let instructions = image.decode(bytes, start).ok()?;
    Some(fingerprint_instructions(image.architecture, &instructions))
}

/// The (mnemonic, [immediates]) pairs of decoded instructions.
///
/// arm64 builds a wide constant from 16-bit pieces: `mov`/`movz`/`movn`
/// on a register, then `movk` on the same register. The pieces count as
/// the one constant they build, at the first instruction, so that it
/// compares with the single immediate of other code. Several registers
/// can be built at once. A `movk` whose register has no such start in
/// the run of moves right before it gives the bits it writes.
fn fingerprint_instructions(
    architecture: damsel_core::Architecture,
    instructions: &[damsel_core::DecodedInstruction],
) -> Vec<(String, Vec<u64>)> {
    let arm64 = matches!(
        architecture,
        damsel_core::Architecture::Arm64 | damsel_core::Architecture::Arm64e
    );
    let mut out: Vec<(String, Vec<u64>)> = Vec::with_capacity(instructions.len());
    // Per register number, the place in `out` of the constant being built.
    let mut building: [Option<usize>; 32] = [None; 32];
    for inst in instructions {
        if arm64 && let Some(wide) = arm64_wide_move(inst) {
            let piece = |value: u64| value.checked_shl(wide.shift).unwrap_or(0);
            let immediates = match wide.kind {
                WideMove::Set => vec![piece(wide.value) & wide.mask],
                WideMove::SetInverted => vec![!piece(wide.value) & wide.mask],
                WideMove::Keep => match building[usize::from(wide.register)] {
                    Some(at) => {
                        let built = &mut out[at].1[0];
                        *built =
                            ((*built & !piece(0xffff)) | piece(wide.value & 0xffff)) & wide.mask;
                        Vec::new()
                    }
                    None => vec![piece(wide.value & 0xffff) & wide.mask],
                },
            };
            if !matches!(wide.kind, WideMove::Keep) {
                building[usize::from(wide.register)] = Some(out.len());
            }
            out.push((inst.mnemonic.to_string(), immediates));
            continue;
        }
        building = [None; 32];
        let immediates: Vec<u64> = inst
            .operands
            .iter()
            .filter_map(|op| match op {
                damsel_core::Operand::ImmediateUnsigned(v) => Some(*v),
                damsel_core::Operand::ImmediateSigned(v) => Some(v.unsigned_abs()),
                _ => None,
            })
            .collect();
        out.push((inst.mnemonic.to_string(), immediates));
    }
    out
}

enum WideMove {
    /// `mov`/`movz` of an immediate: the register is the value.
    Set,
    /// `movn`: the register is the inverted value.
    SetInverted,
    /// `movk`: 16 bits of the register are replaced.
    Keep,
}

/// An arm64 move of an immediate into a general register.
struct Arm64WideMove {
    kind: WideMove,
    register: u8,
    /// All ones in the width of the register.
    mask: u64,
    value: u64,
    shift: u32,
}

fn arm64_wide_move(inst: &damsel_core::DecodedInstruction) -> Option<Arm64WideMove> {
    use damsel_core::Operand;
    let kind = match inst.mnemonic.to_ascii_lowercase().as_str() {
        "mov" | "movz" => WideMove::Set,
        "movn" => WideMove::SetInverted,
        "movk" => WideMove::Keep,
        _ => return None,
    };
    let (register, mask) = match inst.operands.first()? {
        // The decoder names `x29` and `x30` as `fp` and `lr`.
        Operand::Register(name) => match name.as_ref() {
            "fp" => (29, u64::MAX),
            "lr" => (30, u64::MAX),
            name => {
                let mask = match name.as_bytes().first()? {
                    b'w' => 0xffff_ffff,
                    b'x' => u64::MAX,
                    _ => return None,
                };
                let number = name[1..].parse::<u8>().ok()?;
                if number > 30 {
                    return None;
                }
                (number, mask)
            }
        },
        _ => return None,
    };
    // The decoder gives the `mov` alias of `movn` its value as a signed
    // number: its bits are the register's.
    let value = match inst.operands.get(1)? {
        Operand::ImmediateUnsigned(value) => *value,
        Operand::ImmediateSigned(value) => *value as u64,
        _ => return None,
    };
    let shift = match inst.operands.get(2) {
        None => 0,
        Some(Operand::Other(text)) => text.strip_prefix("lsl #")?.parse().ok()?,
        Some(_) => return None,
    };
    if inst.operands.len() > 3 {
        return None;
    }
    Some(Arm64WideMove {
        kind,
        register,
        mask,
        value,
        shift,
    })
}

/// Join string facts to functions: for each xref whose target is a
/// string address, find the containing function and read the string
/// text from the image. Returns function_address → [string texts].
fn strings_per_function(
    store: &damsel_project::StoreHandle,
    image: &damsel_elf::ElfImage,
) -> std::collections::BTreeMap<u64, Vec<String>> {
    use damsel_project::ProjectStore;

    let facts = match store.facts() {
        Ok(facts) => facts,
        Err(_) => return Default::default(),
    };

    // String addresses (object key) → length.
    let mut string_addrs: std::collections::BTreeMap<u64, (bool, usize)> = Default::default();
    // Xref: instruction address → data target address.
    let mut data_xrefs: Vec<(u64, u64)> = Vec::new();
    // Function bounds: address → (start, end).
    let mut fn_bounds: Vec<(u64, u64, u64)> = Vec::new(); // (fn_addr, start, end)

    for fact in &facts {
        let key = fact.object_id.as_ref().map(|o| o.key().to_string());
        match fact.kind.as_str() {
            "string" => {
                if let Some(key) = &key {
                    if let Ok(addr) = u64::from_str_radix(key.trim_start_matches("0x"), 16) {
                        let (encoding, len) =
                            fact.payload.split_once("|len=").unwrap_or(("utf8", "0"));
                        let len = len.parse::<usize>().unwrap_or(0);
                        string_addrs.insert(addr, (is_utf16le(encoding), len));
                    }
                }
            }
            "xref" => {
                // payload: "data|to=data:0x..." or "call|to=function:0x..."
                if fact.payload.starts_with("data|to=data:") {
                    let source = key
                        .as_deref()
                        .and_then(|k| u64::from_str_radix(k.trim_start_matches("0x"), 16).ok());
                    let target = fact
                        .payload
                        .strip_prefix("data|to=data:")
                        .and_then(|t| u64::from_str_radix(t.trim_start_matches("0x"), 16).ok());
                    if let (Some(src), Some(dst)) = (source, target) {
                        data_xrefs.push((src, dst));
                    }
                }
            }
            "function_bound" => {
                let fn_addr = key
                    .as_deref()
                    .and_then(|k| u64::from_str_radix(k.trim_start_matches("0x"), 16).ok());
                let start = fact
                    .payload
                    .split('-')
                    .next()
                    .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok());
                let end = fact.payload.split('-').nth(1).and_then(|e| {
                    e.split('|')
                        .next()
                        .and_then(|e| u64::from_str_radix(e.trim_start_matches("0x"), 16).ok())
                });
                if let (Some(f), Some(s), Some(e)) = (fn_addr, start, end) {
                    fn_bounds.push((f, s, e));
                }
            }
            _ => {}
        }
    }

    fn_bounds.sort_by_key(|(_, start, _)| *start);

    let mut result: std::collections::BTreeMap<u64, Vec<String>> = Default::default();
    for (src_addr, dst_addr) in &data_xrefs {
        // Is the target a string?
        let Some(&(utf16, len)) = string_addrs.get(dst_addr) else {
            continue;
        };
        if len == 0 || len > 256 {
            continue;
        }
        // Which function contains the referencing instruction?
        let containing = fn_bounds
            .iter()
            .find(|(_, start, end)| src_addr >= start && src_addr < end);
        let Some((fn_addr, _, _)) = containing else {
            continue;
        };
        // Read the string text from the image.
        // A UTF-16 string's length counts 16-bit units.
        let wanted = if utf16 { len * 2 } else { len };
        if let Some(bytes) = image.read_at_vaddr(*dst_addr, wanted) {
            let text = if utf16 {
                utf16le_text(bytes)
            } else {
                String::from_utf8_lossy(bytes).into_owned()
            };
            let text = text.trim_end_matches('\0').to_string();
            if text.len() >= 4 && text.chars().all(|c| c.is_ascii_graphic() || c == ' ') {
                result.entry(*fn_addr).or_default().push(text);
            }
        }
    }

    // Dedup each function's strings.
    for strings in result.values_mut() {
        strings.sort();
        strings.dedup();
    }
    result
}

#[derive(Debug, Args)]
#[group(id = "CorpusExport")]
#[command(about = "Write the functions of a project as a library corpus for `identify`")]
pub(crate) struct CorpusExportArgs {
    pub(crate) project: PathBuf,
    #[arg(long, help = "Output corpus file (JSON)")]
    pub(crate) out: PathBuf,
    #[arg(long, help = "Library label for the corpus (e.g. glibc)")]
    pub(crate) library: String,
}

pub(crate) fn handle_corpus_export(
    project: PathBuf,
    out: PathBuf,
    library: String,
    _output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, ProjectStore, function_summaries, open_store};

    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;

    let summaries = function_summaries(&store).map_err(map_store_error)?;

    // Load the source image for decode-level fingerprinting.
    let target_path = project_dir
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".damsel"))
        .map(|stem| project_dir.with_file_name(stem));
    let elf_image = target_path
        .filter(|p| p.is_file())
        .and_then(|p| damsel_elf::load(&p).ok());

    // Join strings to functions via xrefs (strongest fingerprint signal).
    let string_map = elf_image
        .as_ref()
        .map(|img| strings_per_function(&store, img))
        .unwrap_or_default();

    // Collect function bounds for instruction counts (approximate:
    // (end - start) / 4 for arm64, / variable for x86 — use the bound
    // size as a proxy).
    let bounds: std::collections::BTreeMap<u64, (u64, u64)> = store
        .facts()
        .map_err(map_store_error)?
        .iter()
        .filter_map(|fact| {
            if fact.kind.as_str() != "function_bound" {
                return None;
            }
            let object = fact.object_id.as_ref()?;
            let address = u64::from_str_radix(object.key().trim_start_matches("0x"), 16).ok()?;
            // Payload format: "0xSTART-0xEND|stop=..."
            let payload = &fact.payload;
            let start = payload.split('-').next()?.trim_start_matches("0x");
            let end = payload
                .split('-')
                .nth(1)?
                .split('|')
                .next()?
                .trim_start_matches("0x");
            let s = u64::from_str_radix(start, 16).ok()?;
            let e = u64::from_str_radix(end, 16).ok()?;
            Some((address, (s, e)))
        })
        .collect();

    let mut corpus: Vec<damsel_recon_catalog::reuse::KnownFunction> = Vec::new();
    for summary in &summaries {
        // Only export named functions (they're the ground truth).
        let Some(name) = &summary.name else { continue };
        if name.starts_with("sub_") || name.is_empty() {
            continue;
        }

        let (constants, call_count, instruction_count) = bounds
            .get(&summary.address)
            .and_then(|(s, e)| {
                elf_image.as_ref().and_then(|img| {
                    decode_for_fingerprint(img, *s, *e).map(|insts| {
                        let fp = damsel_recon_catalog::reuse::fingerprint_from_instructions(&insts);
                        (fp.constants, fp.call_count, fp.instruction_count)
                    })
                })
            })
            .unwrap_or((vec![], 0, 0));

        let strings = string_map
            .get(&summary.address)
            .cloned()
            .unwrap_or_default();

        corpus.push(damsel_recon_catalog::reuse::KnownFunction {
            library: library.clone(),
            name: name.clone(),
            fingerprint: damsel_recon_catalog::reuse::FunctionFingerprint {
                strings,
                constants,
                call_count,
                instruction_count,
            },
        });
    }

    let json = serde_json::to_string_pretty(&corpus)
        .map_err(|e| CliRunError::command("corpus_write_error", e.to_string()))?;
    std::fs::write(&out, json).map_err(|e| {
        CliRunError::command("corpus_write_error", format!("{}: {e}", out.display()))
    })?;
    println!(
        "corpus: exported {} functions from {} -> {}",
        corpus.len(),
        project.display(),
        out.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use damsel_core::{Architecture, DisassemblyLimit, DisassemblyOptions};

    /// The immediates of arm64 instruction words, in order.
    fn arm64_immediates(words: &[u32]) -> Vec<u64> {
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        let instructions = damsel_core::decode_aarch64_with_limit(
            &bytes,
            0x1000,
            DisassemblyLimit::Unlimited,
            DisassemblyOptions::default(),
        )
        .expect("arm64 words decode");
        assert_eq!(instructions.len(), words.len());
        super::fingerprint_instructions(Architecture::Arm64, &instructions)
            .into_iter()
            .flat_map(|(_, immediates)| immediates)
            .collect()
    }

    /// `mov w0, #0xbeef; movk w0, #0xdead, lsl #16` builds one constant.
    #[test]
    fn arm64_wide_move_pair_is_one_constant() {
        assert_eq!(arm64_immediates(&[0x5297_dde0, 0x72bb_d5a0]), [0xdead_beef]);
    }

    /// `mov w0, #-1` and `mov x0, #-1` (both `movn`) are all ones in the
    /// width of the register.
    #[test]
    fn arm64_inverted_move_is_all_ones_of_its_width() {
        assert_eq!(arm64_immediates(&[0x1280_0000]), [0xffff_ffff]);
        assert_eq!(arm64_immediates(&[0x9280_0000]), [u64::MAX]);
    }

    /// A `movk` on another register starts nothing and joins nothing: it
    /// gives the bits it writes.
    #[test]
    fn arm64_keep_move_on_another_register_stands_alone() {
        // mov w0, #0xbeef; movk w1, #0xdead, lsl #16
        assert_eq!(
            arm64_immediates(&[0x5297_dde0, 0x72bb_d5a1]),
            [0xbeef, 0xdead_0000]
        );
    }

    /// The decoder names `x29` and `x30` as `fp` and `lr`; a constant
    /// built in one of them is still one constant.
    #[test]
    fn arm64_wide_move_pair_in_frame_or_link_register_is_one_constant() {
        // mov x30, #0xbeef; movk x30, #0xdead, lsl #16
        assert_eq!(arm64_immediates(&[0xd297_ddfe, 0xf2bb_d5be]), [0xdead_beef]);
        // mov x29, #0xbeef; movk x29, #0xdead, lsl #16
        assert_eq!(arm64_immediates(&[0xd297_ddfd, 0xf2bb_d5bd]), [0xdead_beef]);
    }

    /// Two constants built in turn on two registers are two constants.
    #[test]
    fn arm64_wide_moves_in_turn_on_two_registers_are_two_constants() {
        // mov x0, #0xbeef; mov x1, #0xbeef;
        // movk x0, #0xdead, lsl #16; movk x1, #0xdead, lsl #16
        assert_eq!(
            arm64_immediates(&[0xd297_dde0, 0xd297_dde1, 0xf2bb_d5a0, 0xf2bb_d5a1]),
            [0xdead_beef, 0xdead_beef]
        );
    }

    /// A 64-bit constant in four pieces is one constant.
    #[test]
    fn arm64_four_piece_constant_is_one_constant() {
        // mov x0, #0x1111; movk x0, #0x2222, lsl #16;
        // movk x0, #0x3333, lsl #32; movk x0, #0x4444, lsl #48
        assert_eq!(
            arm64_immediates(&[0xd282_2220, 0xf2a4_4440, 0xf2c6_6660, 0xf2e8_8880]),
            [0x4444_3333_2222_1111]
        );
    }

    /// Another instruction between the start and the `movk` ends the
    /// constant: the `movk` gives the bits it writes.
    #[test]
    fn arm64_keep_move_after_a_gap_stands_alone() {
        // mov w0, #0xbeef; nop; movk w0, #0xdead, lsl #16
        assert_eq!(
            arm64_immediates(&[0x5297_dde0, 0xd503_201f, 0x72bb_d5a0]),
            [0xbeef, 0xdead_0000]
        );
    }
}
