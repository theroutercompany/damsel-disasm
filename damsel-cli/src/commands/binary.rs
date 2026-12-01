use super::common::{CliRunError, load_image, map_cache_error, project_json};
use crate::output;
use clap::Args;
use std::path::PathBuf;

#[derive(Debug, Args)]
#[group(id = "Kernelcache")]
#[command(
    about = "Kernelcache (MH_FILESET) inventory and entry projection",
    long_about = "Kernelcache (MH_FILESET) inventory and entry projection.\n\nLists the LC_FILESET_ENTRY images (kernel + KEXTs) of an Apple kernel collection, or with --entry projects one embedded image through the full analysis pipeline (sections, symbols, imports, ObjC). KEXT typing (OSMetaClass, kalloc_type) builds on this in later units."
)]
pub(crate) struct KernelcacheArgs {
    pub(crate) path: PathBuf,
    #[arg(long, help = "Project one entry (exact id, or unique substring)")]
    pub(crate) entry: Option<String>,
}

pub(crate) fn handle_kernelcache(
    path: PathBuf,
    entry: Option<&str>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let inventory = damsel_macho::inspect_kernelcache(&path).map_err(map_cache_error)?;
    if let Some(selector) = entry {
        let image = damsel_macho::project_entry(&inventory, selector).map_err(map_cache_error)?;
        let resolved =
            damsel_macho::resolve_entry(&inventory, selector).map_err(map_cache_error)?;
        if output_settings.format == output::OutputFormat::Json {
            let value = serde_json::json!({
                "command": "kernelcache",
                "action": "entry",
                "entry": {
                    "id": resolved.entry_id,
                    "vmaddr": format!("{:#x}", resolved.vmaddr),
                    "fileoff": format!("{:#x}", resolved.fileoff),
                },
                "counts": {
                    "sections": image.sections().len(),
                    "symbols": image.symbols().len(),
                    "imports": image.imports().len(),
                    "objc_classes": image.objc().classes.len(),
                },
            });
            println!("{}", project_json(value));
            return Ok(());
        }
        println!("entry   : {}", resolved.entry_id);
        println!("vmaddr  : {:#x}", resolved.vmaddr);
        println!("fileoff : {:#x}", resolved.fileoff);
        println!(
            "image   : sections={} symbols={} imports={} objc_classes={}",
            image.sections().len(),
            image.symbols().len(),
            image.imports().len(),
            image.objc().classes.len()
        );
        return Ok(());
    }
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "kernelcache",
            "action": "list",
            "count": inventory.entries.len(),
            "entries": inventory.entries.iter().map(|entry| serde_json::json!({
                "id": entry.entry_id,
                "vmaddr": format!("{:#x}", entry.vmaddr),
                "fileoff": format!("{:#x}", entry.fileoff),
            })).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    println!("kernelcache: {}", inventory.path.display());
    println!("entries: {}", inventory.entries.len());
    for entry in &inventory.entries {
        println!(
            "  {:#018x} {:#010x}  {}",
            entry.vmaddr, entry.fileoff, entry.entry_id
        );
    }
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Codesign")]
#[command(
    about = "Inspect the code signature: entitlements, TeamID, hardened runtime",
    long_about = "Inspect LC_CODE_SIGNATURE.\n\nReconstructs the signing summary codesign(1) gives: identifier, TeamID, entitlements (XML plist decoded), hardened-runtime and library-validation flags, adhoc detection, CMS presence. Read-only; flag decoding names only well-attested bits and always ships the raw word."
)]
pub(crate) struct CodesignArgs {
    pub(crate) path: PathBuf,
}

pub(crate) fn handle_codesign(
    path: PathBuf,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let image = load_image(path)?;
    let info = damsel_macho::read_codesign(&image).map_err(map_cache_error)?;
    let Some(info) = info else {
        if output_settings.format == output::OutputFormat::Json {
            println!(
                "{}",
                project_json(serde_json::json!({
                    "command": "codesign",
                    "signed": false,
                }))
            );
        } else {
            println!("unsigned (no LC_CODE_SIGNATURE)");
        }
        return Ok(());
    };
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "codesign",
            "signed": true,
            "info": info,
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    println!("identifier : {}", info.identifier.as_deref().unwrap_or("?"));
    println!(
        "team       : {}",
        info.team_id
            .as_deref()
            .unwrap_or(if info.adhoc { "(adhoc)" } else { "?" })
    );
    println!(
        "flags      : {:#010x}{}{}{}",
        info.flags,
        if info.hardened_runtime {
            " hardened-runtime"
        } else {
            ""
        },
        if info.library_validation {
            " library-validation"
        } else {
            ""
        },
        if info.adhoc { " adhoc" } else { "" },
    );
    println!(
        "cms        : {}",
        if info.has_cms {
            "present (signed)"
        } else {
            "absent"
        }
    );
    println!(
        "code       : limit={:#x} hash_type={} page={}",
        info.code_limit, info.hash_type, info.page_size
    );
    println!("entitlements: {}", info.entitlements.len());
    for entitlement in &info.entitlements {
        println!("  {} = {}", entitlement.key, entitlement.value);
    }
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Headers")]
#[command(
    about = "Reconstruct interface headers from runtime metadata",
    long_about = "Reconstruct interface headers from runtime metadata.\n\nObjective-C today (classes with superclasses, adopted protocols, method signatures decoded from type encodings, properties, ivars, categories, protocols — the class-dump successor, provenance-carrying). Swift interface output arrives with the Swift type layer."
)]
pub(crate) struct HeadersArgs {
    pub(crate) path: PathBuf,
}

pub(crate) fn handle_headers(
    path: PathBuf,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let image = load_image(path)?;
    let header =
        damsel_recon_catalog::objc_headers::render_headers(image.objc(), env!("CARGO_PKG_VERSION"));
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "headers",
            "classes": image.objc().classes.len(),
            "protocols": image.objc().protocols.len(),
            "categories": image.objc().categories.len(),
            "header": header,
        });
        println!("{}", project_json(value));
        return Ok(());
    }
    print!("{header}");
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Swift")]
#[command(
    about = "Swift semantic surface: symbols, protocols, types, conformances, fields",
    long_about = "Swift semantic surface.\n\nDemangles Swift symbols and reconstructs the reflection metadata: protocols (__swift5_protocols/__swift5_protos), type descriptors (__swift5_types), protocol conformances (__swift5_proto) with names resolved through descriptor joins, and field descriptors (__swift5_fieldmd + __swift5_reflstr)."
)]
pub(crate) struct SwiftArgs {
    pub(crate) path: PathBuf,
    #[arg(long, help = "Filter symbols/protocols/types by name substring")]
    pub(crate) name: Option<String>,
}

pub(crate) fn handle_swift(
    path: PathBuf,
    name_filter: Option<&str>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_recon_catalog::swift::{self, SwiftSectionBytes};

    let image = load_image(path)?;
    let section = |segment: &str, name: &str| -> Option<(Vec<u8>, u64)> {
        let found = image
            .sections()
            .iter()
            .find(|s| s.segment_name == segment && s.name == name)?;
        let bytes = image
            .bytes_for_file_range(found.file_offset?, found.file_size)?
            .to_vec();
        Some((bytes, found.address))
    };

    let section_inventory: Vec<(String, usize)> = image
        .sections()
        .iter()
        .map(|s| (s.name.clone(), s.file_size as usize))
        .collect();
    let swift_section_list = swift::swift_sections(&section_inventory);
    let is_swift = swift::is_swift_binary(&section_inventory);

    // Descriptor + string resolution spans several const sections.
    let resolution: Vec<SwiftSectionBytes> = [
        ("__TEXT", "__constg_swiftt"),
        ("__TEXT", "__const"),
        ("__TEXT", "__cstring"),
        ("__TEXT", "__swift5_reflstr"),
        ("__TEXT", "__swift5_typeref"),
        ("__TEXT", "__swift5_fieldmd"),
    ]
    .iter()
    .filter_map(|(segment, name)| {
        section(segment, name).map(|(bytes, vaddr)| SwiftSectionBytes { vaddr, bytes })
    })
    .collect();

    let protocols = section("__TEXT", "__swift5_protocols")
        .or_else(|| section("__TEXT", "__swift5_protos"))
        .map(|(bytes, vaddr)| swift::parse_protocols(&bytes, vaddr, &resolution))
        .unwrap_or_default();
    let types = section("__TEXT", "__swift5_types")
        .map(|(bytes, vaddr)| swift::parse_types(&bytes, vaddr, &resolution))
        .unwrap_or_default();
    let conformances = section("__TEXT", "__swift5_proto")
        .map(|(bytes, vaddr)| {
            swift::parse_conformances(&bytes, vaddr, &resolution, &protocols, &types)
        })
        .unwrap_or_default();
    let field_descriptors = section("__TEXT", "__swift5_fieldmd")
        .and_then(|(fieldmd, fieldmd_vaddr)| {
            section("__TEXT", "__swift5_reflstr").map(|(reflstr, reflstr_vaddr)| {
                swift::parse_fieldmd(&fieldmd, fieldmd_vaddr, &reflstr, reflstr_vaddr)
            })
        })
        .unwrap_or_default();

    let mut demangled: Vec<(String, String)> = image
        .symbols()
        .iter()
        .filter(|symbol| symbol.name.starts_with("_$s") || symbol.name.starts_with("$s"))
        .filter_map(|symbol| {
            swift::demangle(&symbol.name).map(|parsed| (symbol.name.clone(), parsed.display))
        })
        .collect();
    demangled.sort();
    demangled.dedup();
    let matches_filter = |value: Option<&str>| {
        name_filter.is_none_or(|needle| value.is_some_and(|text| text.contains(needle)))
    };
    let demangled: Vec<_> = demangled
        .into_iter()
        .filter(|(_, name)| matches_filter(Some(name)))
        .collect();

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "swift",
            "is_swift": is_swift,
            "sections": swift_section_list,
            "demangled_symbol_count": demangled.len(),
            "symbols": demangled.iter().map(|(mangled, name)| serde_json::json!({
                "mangled": mangled,
                "name": name,
            })).collect::<Vec<_>>(),
            "protocols": protocols.iter().filter(|p| matches_filter(p.name.as_deref())).collect::<Vec<_>>(),
            "types": types.iter().filter(|t| matches_filter(t.name.as_deref())).collect::<Vec<_>>(),
            "conformances": conformances.iter().filter(|c| {
                matches_filter(c.protocol_name.as_deref()) || matches_filter(c.type_name.as_deref())
            }).collect::<Vec<_>>(),
            "field_descriptors": field_descriptors,
        });
        println!("{}", project_json(value));
        return Ok(());
    }

    println!(
        "swift: {is_swift} ({} reflection sections)",
        swift_section_list.len()
    );
    println!("symbols: {} demangled", demangled.len());
    for (mangled, name) in demangled.iter().take(20) {
        println!("  {name}  [{mangled}]");
    }
    println!("protocols: {}", protocols.len());
    for protocol in &protocols {
        println!(
            "  {} @ {:#x}",
            protocol.name.as_deref().unwrap_or("?"),
            protocol.descriptor_vaddr
        );
    }
    println!("types: {}", types.len());
    for descriptor in &types {
        println!(
            "  {:<8} {} @ {:#x}",
            descriptor.kind,
            descriptor.name.as_deref().unwrap_or("?"),
            descriptor.descriptor_vaddr
        );
    }
    println!("conformances: {}", conformances.len());
    for conformance in &conformances {
        println!(
            "  {}: {} ({}){}",
            conformance.type_name.as_deref().unwrap_or("?"),
            conformance.protocol_name.as_deref().unwrap_or("(indirect)"),
            conformance.type_kind,
            if conformance.retroactive {
                " [retroactive]"
            } else {
                ""
            }
        );
    }
    println!("field descriptors: {}", field_descriptors.len());
    for descriptor in &field_descriptors {
        println!(
            "  kind={} fields=[{}]",
            descriptor.kind,
            descriptor.field_names.join(", ")
        );
    }
    Ok(())
}
