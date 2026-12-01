use super::common::{
    AnalysisProjectMetaShim, CliRunError, analyzer_version, annotation_json, map_store_error,
    project_json, resolve_function_object, resolve_project_dir,
};
use crate::output;
use std::path::PathBuf;

pub(crate) fn annotation_actor() -> String {
    std::env::var("DAMSEL_ACTOR").unwrap_or_else(|_| "cli".to_string())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_annotate(
    project: PathBuf,
    function: Option<&str>,
    rename: Option<&str>,
    comment: Option<&str>,
    tag: Option<&str>,
    list: bool,
    undo: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_project::{AnnotationKind, Create, open_store};

    let project_dir = resolve_project_dir(&project)?;
    let actor = annotation_actor();
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let mut store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;

    if list {
        let annotations = damsel_project::list_annotations(&store).map_err(map_store_error)?;
        if output_settings.format == output::OutputFormat::Json {
            let value = serde_json::json!({
                "command": "annotate",
                "action": "list",
                "count": annotations.len(),
                "annotations": annotations.iter().map(annotation_json).collect::<Vec<_>>(),
            });
            println!("{}", project_json(value));
        } else {
            println!("annotations: {}", annotations.len());
            for record in &annotations {
                println!(
                    "  {:<16} {:<8} {}  [{}]",
                    record.object_id, record.kind, record.value, record.actor
                );
            }
        }
        return Ok(());
    }

    if undo {
        let undone =
            damsel_project::undo_last_annotation(&mut store, &actor).map_err(map_store_error)?;
        if output_settings.format == output::OutputFormat::Json {
            let value = serde_json::json!({
                "command": "annotate",
                "action": "undo",
                "actor": actor,
                "annotation": undone.as_ref().map(annotation_json),
            });
            println!("{}", project_json(value));
        } else if let Some(record) = &undone {
            println!(
                "undone: {} {} {} (actor {})",
                record.object_id, record.kind, record.value, record.actor
            );
        } else {
            println!("nothing to undo for actor {actor}");
        }
        return Ok(());
    }

    let Some(target) = function else {
        return Err(CliRunError::invalid_args(
            "pass --function <0xADDR|name> plus one of --rename/--comment/--tag, or --list/--undo",
        ));
    };
    let object = resolve_function_object(&store, target)?;
    let mut stored: Vec<(AnnotationKind, &str, i64)> = Vec::new();
    for (kind, value) in [
        (AnnotationKind::Rename, rename),
        (AnnotationKind::Comment, comment),
        (AnnotationKind::Tag, tag),
    ] {
        let Some(value) = value else { continue };
        let outcome = damsel_project::put_annotation(&mut store, &object, kind, value, &actor)
            .map_err(map_store_error)?;
        stored.push((kind, value, outcome.event_seq));
    }
    if stored.is_empty() {
        return Err(CliRunError::invalid_args(
            "nothing to annotate: pass --rename, --comment, or --tag",
        ));
    }
    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "annotate",
            "action": "added",
            "object": object.as_str(),
            "actor": actor,
            "annotations": stored.iter().map(|(kind, value, seq)| {
                serde_json::json!({
                    "kind": kind.as_str(),
                    "value": value,
                    "event_seq": seq,
                })
            }).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
    } else {
        for (kind, value, seq) in &stored {
            println!(
                "annotated {} {kind} `{value}` (actor {actor}, event {seq})",
                object.as_str()
            );
        }
    }
    Ok(())
}
