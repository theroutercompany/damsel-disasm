use super::annotate::annotation_actor;
use super::common::{
    AnalysisProjectMetaShim, CliRunError, ProjectImageSource, analyzer_version, map_store_error,
    project_image_source, project_json, resolve_project_dir,
};
use crate::output;
use clap::Args;
use std::path::{Path, PathBuf};

/// Resolve a DWARF source for a project target: its own `__DWARF`
/// segment when present, else a sibling `.dSYM` bundle.
fn dwarf_source_for(project_dir: &Path) -> Option<PathBuf> {
    let target = match project_image_source(project_dir).ok()? {
        Some(ProjectImageSource::File(path)) => path,
        _ => return None,
    };
    // Own debug sections?
    if let Ok(bytes) = std::fs::read(&target) {
        if bytes.windows(10).any(|w| w == b"__debug_in".as_ref()) {
            return Some(target);
        }
    }
    // Sibling dSYM bundle.
    let name = target.file_name()?.to_string_lossy().into_owned();
    let dsym = target
        .parent()?
        .join(format!("{name}.dSYM/Contents/Resources/DWARF/{name}"));
    dsym.is_file().then_some(dsym)
}

#[derive(Debug, Args)]
#[group(id = "Type")]
#[command(
    about = "Declare and list user struct types (applied in pseudocode)",
    long_about = "User type declarations (plan feature 7).\n\n`--struct NAME --field 0x10:char*:name ...` declares a struct (repeatable --field); persisted through the annotation layer (provenance, undoable); `--list` shows declared types. Decompile applies declared offsets: `&x1[0x10]` under a typed pointer renders the field name."
)]
pub(crate) struct TypeArgs {
    pub(crate) project: PathBuf,
    #[arg(long, help = "Declare a struct with this name (requires --field)")]
    pub(crate) r#struct: Option<String>,
    #[arg(long = "field", help = "Field: 0xOFFSET:TYPE:NAME (repeatable)")]
    pub(crate) fields: Vec<String>,
    #[arg(
        long,
        value_name = "REG=STRUCT",
        help = "Bind a pointer base to a struct (repeatable; applied in decompile)"
    )]
    pub(crate) bind: Vec<String>,
    #[arg(long, help = "List declared types")]
    pub(crate) list: bool,
    #[arg(
        long,
        help = "Import struct declarations from the target's DWARF (own __DWARF or sibling .dSYM)"
    )]
    pub(crate) import_dwarf: bool,
}

pub(crate) fn handle_type(
    project: PathBuf,
    struct_name: Option<String>,
    fields: &[String],
    binds: &[String],
    list: bool,
    import_dwarf: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{Create, open_store};
    use damsel_recon_catalog::types::{StructDecl, StructField, TypeTable};

    let project_dir = resolve_project_dir(&project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let mut store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;

    if import_dwarf {
        let Some(source) = dwarf_source_for(&project_dir) else {
            return Err(CliRunError::command(
                "dwarf_unavailable",
                "no DWARF in the target and no sibling .dSYM bundle",
            ));
        };
        let imported = damsel_macho::import_structs(&source)
            .map_err(|e| CliRunError::command("type_error", e.to_string()))?;
        if imported.is_empty() {
            return Err(CliRunError::command(
                "dwarf_unavailable",
                format!("{} carried no named struct declarations", source.display()),
            ));
        }
        let actor = "dwarf-import";
        let mut declared = 0;
        let total_fields = imported.iter().map(|s| s.fields.len()).sum::<usize>();
        for dwarf_struct in &imported {
            let decl = StructDecl {
                name: dwarf_struct.name.clone(),
                fields: dwarf_struct
                    .fields
                    .iter()
                    .map(|field| StructField {
                        offset: field.offset,
                        type_name: field.type_name.clone(),
                        field_name: field.field_name.clone(),
                    })
                    .collect(),
            };
            TypeTable::declare(&mut store, &decl, actor)
                .map_err(|e| CliRunError::command("type_error", e))?;
            declared += 1;
        }
        if output_settings.format == output::OutputFormat::Json {
            println!(
                "{}",
                project_json(serde_json::json!({
                    "command": "type",
                    "action": "import_dwarf",
                    "source": source.display().to_string(),
                    "structs": declared,
                    "fields": total_fields,
                    "actor": actor,
                }))
            );
        } else {
            println!(
                "imported {declared} structs ({total_fields} fields) from {} (actor {actor})",
                source.display()
            );
        }
        return Ok(());
    }

    if list {
        let table =
            TypeTable::from_store(&store).map_err(|e| CliRunError::command("type_error", e))?;
        if output_settings.format == output::OutputFormat::Json {
            let value = serde_json::json!({
                "command": "type",
                "action": "list",
                "count": table.structs.len(),
                "structs": table.structs.values().collect::<Vec<_>>(),
            });
            println!("{}", project_json(value));
        } else {
            println!("types: {}", table.structs.len());
            for decl in table.structs.values() {
                println!("struct {} {{", decl.name);
                for field in &decl.fields {
                    println!(
                        "    +{:#06x} {} {};",
                        field.offset, field.type_name, field.field_name
                    );
                }
                println!("}}");
            }
        }
        return Ok(());
    }

    // Bindings: --bind REG=STRUCT (works with or without a --struct in
    // the same invocation).
    if !binds.is_empty() {
        for raw in binds {
            let (register, target_struct) = raw.split_once('=').ok_or_else(|| {
                CliRunError::invalid_args(format!("bad --bind (want REG=STRUCT): {raw}"))
            })?;
            if register.is_empty() || target_struct.is_empty() {
                return Err(CliRunError::invalid_args(format!("bad --bind: {raw}")));
            }
            let table =
                TypeTable::from_store(&store).map_err(|e| CliRunError::command("type_error", e))?;
            if !table.structs.contains_key(target_struct) {
                return Err(CliRunError::command(
                    "type_error",
                    format!("cannot bind {register} to undeclared struct `{target_struct}`"),
                ));
            }
            let actor = annotation_actor();
            TypeTable::bind(&mut store, register, target_struct, &actor)
                .map_err(|e| CliRunError::command("type_error", e))?;
            if output_settings.format == output::OutputFormat::Json {
                println!(
                    "{}",
                    project_json(serde_json::json!({
                        "command": "type",
                        "action": "bind",
                        "register": register,
                        "struct": target_struct,
                        "actor": actor,
                    }))
                );
            } else {
                println!("bound {register} -> {target_struct} (actor {actor})");
            }
        }
        if struct_name.is_none() {
            return Ok(());
        }
    }

    let Some(name) = struct_name else {
        return Err(CliRunError::invalid_args(
            "pass --struct NAME --field 0xOFF:TYPE:NAME (repeatable), --bind REG=STRUCT, or --list",
        ));
    };
    if fields.is_empty() {
        return Err(CliRunError::invalid_args(
            "--struct requires at least one --field",
        ));
    }
    let mut parsed = Vec::new();
    for field in fields {
        let mut segments = field.splitn(3, ':');
        let offset = segments
            .next()
            .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
            .ok_or_else(|| {
                CliRunError::invalid_args(format!("bad --field (want 0xOFF:TYPE:NAME): {field}"))
            })?;
        let type_name = segments
            .next()
            .ok_or_else(|| CliRunError::invalid_args(format!("bad --field type: {field}")))?
            .to_string();
        let field_name = segments
            .next()
            .ok_or_else(|| CliRunError::invalid_args(format!("bad --field name: {field}")))?
            .to_string();
        parsed.push(StructField {
            offset,
            type_name,
            field_name,
        });
    }
    let decl = StructDecl {
        name: name.clone(),
        fields: parsed,
    };
    let actor = annotation_actor();
    TypeTable::declare(&mut store, &decl, &actor)
        .map_err(|e| CliRunError::command("type_error", e))?;
    if output_settings.format == output::OutputFormat::Json {
        println!(
            "{}",
            project_json(serde_json::json!({
                "command": "type",
                "action": "declare",
                "struct": decl,
                "actor": actor,
            }))
        );
    } else {
        println!(
            "declared struct {} ({} fields, actor {actor})",
            decl.name,
            decl.fields.len()
        );
    }
    Ok(())
}
