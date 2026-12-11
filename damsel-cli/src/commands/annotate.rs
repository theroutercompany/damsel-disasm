use super::annotate_bulk::{
    DEFAULT_MAX_CHANGES, RenameRegex, function_object, handle_rename_regex, parse_max_changes,
};
use super::annotate_import::{handle_export, handle_import};
use super::callgraph::line_text;
use super::common::{
    AnalysisProjectMetaShim, CliRunError, analyzer_version, annotation_json, map_store_error,
    project_json, resolve_function_object, resolve_project_dir,
};
use crate::output;
use clap::{ArgGroup, Args, ValueEnum};
use damsel_project::nav::resolve::{
    Kind, NameSpace, ResolveError, Resolver, bound_range, candidates_text, suggestions_text,
};
use damsel_project::{AnnotationKind, AnnotationRecord, ObjectId, StoreHandle};
use std::borrow::Cow;
use std::path::{Path, PathBuf};

pub(crate) fn annotation_actor() -> String {
    std::env::var("DAMSEL_ACTOR").unwrap_or_else(|_| "cli".to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum KindArg {
    Rename,
    Comment,
    Tag,
}

impl KindArg {
    fn kind(self) -> AnnotationKind {
        match self {
            Self::Rename => AnnotationKind::Rename,
            Self::Comment => AnnotationKind::Comment,
            Self::Tag => AnnotationKind::Tag,
        }
    }
}

#[derive(Debug, Args)]
#[group(id = "Annotate")]
#[command(
    group(ArgGroup::new("bulk").args(["rename_regex", "import"])),
    about = "Add, list, or undo user annotations (renames, comments, tags); bulk rename, export, import",
    long_about = "Add, list, or undo user annotations.\n\nAnnotations are user_asserted facts with a full audit trail and appear in canonical exports. Renames immediately replace the displayed function name in `functions`, `search`, and exports. Undo pops the newest annotation for the acting user (set DAMSEL_ACTOR to attribute writes).\n\nA comment or tag goes on any address inside the image: --function takes 0xADDR or a function name, --at takes any place inside the image that `damsel resolve` accepts (0x1f00, _main+0x10, sub_1f00). A rename needs the start of a function.\n\n--list prints every annotation; --kind (repeatable), --value (contains the text), --actor (is the name) and --function (addresses inside that function) narrow it.\n\nBulk changes: --rename-regex PATTERN --to TEMPLATE renames every function whose current name matches the pattern (the regex of `search --regex`; the first match is replaced, and the template may use $1 or ${name}; a group number followed by a letter, a digit or an underscore needs braces, so write ${1}_x, not $1_x, which names the group `1_`; a template that names a group the pattern lacks is refused). --export FILE (`-` for stdout) writes every annotation as one JSON object per line: address, kind, value, actor, and source (the source number) when the project has more than one source. --import FILE reads that format and adds what the project does not hold yet; a rename replaces the function's rename. Names stay unique: no name the command writes is held by another function, counting the functions the command leaves as they are; --import (and `import-symbols`) take --skip-duplicates to leave out the rows that would break that, count them and list the first 20, and write the rest. Rename by pattern and import write nothing unless --apply is passed; everything is read and checked before the first write, and a write that fails part way says how many were written. For names from another tool, see `import-symbols`.\n\nLimits: an input file is at most 64 MiB, a line at most 64 KiB (65536 bytes), a name, comment, tag or actor at most 4096 bytes; a change set is at most --max-changes (default 10000, at most 1000000). Over a limit the command stops before it writes anything."
)]
pub(crate) struct AnnotateArgs {
    pub(crate) project: PathBuf,
    #[arg(
        long,
        value_name = "TARGET",
        help = "Target function (0xADDR or current name); with --list, only annotations inside it"
    )]
    pub(crate) function: Option<String>,
    #[arg(
        long,
        value_name = "PLACE",
        conflicts_with_all = ["function", "list", "undo"],
        allow_hyphen_values = true,
        help = "Target place inside the image: an address or name that `resolve` accepts (a rename needs a function start)"
    )]
    pub(crate) at: Option<String>,
    #[arg(long, help = "Rename the target function (replaces any prior rename)")]
    pub(crate) rename: Option<String>,
    #[arg(long, help = "Attach a comment to the target")]
    pub(crate) comment: Option<String>,
    #[arg(long, help = "Attach a tag to the target")]
    pub(crate) tag: Option<String>,
    #[arg(long, help = "List all annotations")]
    pub(crate) list: bool,
    #[arg(
        long,
        conflicts_with_all = ["function", "rename", "comment", "tag", "list"],
        help = "Undo the newest annotation for the acting user"
    )]
    pub(crate) undo: bool,
    #[arg(
        long,
        value_enum,
        requires = "list",
        help = "With --list: only this kind (repeat for several)"
    )]
    pub(crate) kind: Vec<KindArg>,
    #[arg(
        long,
        value_name = "TEXT",
        requires = "list",
        help = "With --list: only values that contain TEXT"
    )]
    pub(crate) value: Option<String>,
    #[arg(
        long,
        value_name = "NAME",
        requires = "list",
        help = "With --list: only annotations of this actor"
    )]
    pub(crate) actor: Option<String>,
    #[arg(
        long = "rename-regex",
        value_name = "PATTERN",
        requires = "to",
        conflicts_with_all = ["function", "at", "rename", "comment", "tag", "list", "undo", "export", "import"],
        help = "Rename every function whose name matches PATTERN (dry run unless --apply)"
    )]
    pub(crate) rename_regex: Option<String>,
    #[arg(
        long,
        value_name = "TEMPLATE",
        requires = "rename_regex",
        allow_hyphen_values = true,
        help = "With --rename-regex: the new name, with $1 or ${name} for groups"
    )]
    pub(crate) to: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with_all = ["function", "at", "rename", "comment", "tag", "list", "undo", "import"],
        allow_hyphen_values = true,
        help = "Write every annotation as one JSON object per line (`-` for stdout)"
    )]
    pub(crate) export: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with_all = ["function", "at", "rename", "comment", "tag", "list", "undo", "export"],
        help = "Add the annotations of an --export file that the project lacks, each under the actor of its own line, not the acting user (dry run unless --apply)"
    )]
    pub(crate) import: Option<PathBuf>,
    #[arg(
        long = "skip-duplicates",
        requires = "import",
        conflicts_with_all = ["rename_regex", "list"],
        help = "With --import: leave out the renames whose new name another function has, instead of refusing"
    )]
    pub(crate) skip_duplicates: bool,
    #[arg(
        long,
        requires = "bulk",
        help = "Write the changes of --rename-regex or --import (without it nothing is written)"
    )]
    pub(crate) apply: bool,
    #[arg(
        long,
        value_name = "N",
        default_value_t = DEFAULT_MAX_CHANGES,
        value_parser = parse_max_changes,
        requires = "bulk",
        help = "Refuse a bulk change of more than N annotations (1 to 1000000)"
    )]
    pub(crate) max_changes: usize,
}

/// A text for one line of terminal output. Text without a control or
/// invisible format character is shown as it is (a backslash too), so that
/// today's output does not change for ordinary text.
fn shown(text: &str) -> Cow<'_, str> {
    let plain = text
        .chars()
        .all(|ch| ch == '\\' || line_text(ch.encode_utf8(&mut [0; 4])) == ch.to_string());
    if plain {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(line_text(text))
    }
}

pub(crate) fn open_annotation_store(project: &Path) -> Result<StoreHandle, CliRunError> {
    use damsel_project::{Create, open_store};
    let project_dir = resolve_project_dir(project)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)
}

/// The error of a place that does not resolve.
fn place_error(error: ResolveError) -> CliRunError {
    match error {
        ResolveError::Invalid(message) => CliRunError::invalid_args(message),
        ResolveError::UnknownName { name, suggestions } => CliRunError {
            code: "symbol_not_found",
            message: format!("no name `{}` in the project", line_text(&name)),
            details: suggestions_text(&suggestions),
        },
        ResolveError::UnknownImport { name, suggestions } => CliRunError {
            code: "symbol_not_found",
            message: format!("no import named `{}`", line_text(&name)),
            details: suggestions_text(&suggestions),
        },
        ResolveError::Ambiguous {
            name,
            total,
            candidates,
        } => CliRunError {
            code: "ambiguous_function",
            message: format!(
                "`{}` is at {total} addresses; pass one of them",
                line_text(&name)
            ),
            details: Some(candidates_text(&candidates, total)),
        },
        ResolveError::UnknownSection { name, suggestions } => CliRunError {
            code: "section_not_found",
            message: format!("no section named `{}`", line_text(&name)),
            details: suggestions_text(&suggestions),
        },
        ResolveError::AmbiguousSection { name, candidates } => CliRunError {
            code: "ambiguous_section",
            message: format!(
                "`{}` names {} sections; pass the segment too",
                line_text(&name),
                candidates.len()
            ),
            details: Some(candidates.join(", ")),
        },
        ResolveError::Store(error) => map_store_error(error),
    }
}

/// The object a comment or tag on a place goes on. A rename is accepted
/// only at the start of a function. The object is the one `--function`
/// gives for the same address: `function:0xADDR`.
fn object_at(store: &StoreHandle, place: &str, renames: bool) -> Result<ObjectId, CliRunError> {
    let resolver = Resolver::open(store).map_err(map_store_error)?;
    let resolved = resolver
        .resolve(place, NameSpace::All)
        .map_err(place_error)?;
    let Some(address) = resolved.address else {
        return Err(CliRunError::invalid_args(
            "an import has no address; pass an address or a function",
        ));
    };
    if resolved.kind == Kind::Unmapped {
        return Err(CliRunError::invalid_args(format!(
            "{address:#x} is not in the image; no section of the project holds it"
        )));
    }
    if renames && resolved.kind != Kind::Function {
        return Err(CliRunError::invalid_args(format!(
            "{address:#x} is not the start of a function; --rename needs the start of a function"
        )));
    }
    Ok(function_object(address))
}

/// What `--list` shows.
struct ListFilter {
    kinds: Vec<AnnotationKind>,
    value: Option<String>,
    actor: Option<String>,
    /// The addresses of the function: from its start, up to its end.
    range: Option<(u64, u64)>,
}

impl ListFilter {
    fn matches(&self, record: &AnnotationRecord) -> bool {
        if !self.kinds.is_empty() && !self.kinds.contains(&record.kind) {
            return false;
        }
        if let Some(text) = &self.value
            && !record.value.contains(text.as_str())
        {
            return false;
        }
        if let Some(actor) = &self.actor
            && record.actor != *actor
        {
            return false;
        }
        if let Some((start, end)) = self.range {
            let address = (record.object_id.kind() == "function")
                .then(|| {
                    record
                        .object_id
                        .key()
                        .strip_prefix("0x")
                        .and_then(|digits| u64::from_str_radix(digits, 16).ok())
                })
                .flatten();
            if !address.is_some_and(|address| (start..end).contains(&address)) {
                return false;
            }
        }
        true
    }
}

/// The addresses of the function that `target` names or lies in.
fn function_range(store: &StoreHandle, target: &str) -> Result<(u64, u64), CliRunError> {
    let object = resolve_function_object(store, target)?;
    let address = object
        .key()
        .strip_prefix("0x")
        .and_then(|digits| u64::from_str_radix(digits, 16).ok())
        .ok_or_else(|| CliRunError::invalid_args(format!("bad address: {target}")))?;
    let resolver = Resolver::open(store).map_err(map_store_error)?;
    let located = resolver.locate(address).map_err(map_store_error)?;
    let Some(function) = located.function else {
        return Ok((address, address.saturating_add(1)));
    };
    let bound = resolver
        .bound(function.address, function.source_id)
        .map_err(map_store_error)?
        .and_then(|payload| bound_range(&payload));
    Ok(bound.unwrap_or((function.address, function.address.saturating_add(1))))
}

fn handle_list(
    store: &StoreHandle,
    args: &AnnotateArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let filter = ListFilter {
        kinds: args.kind.iter().map(|kind| kind.kind()).collect(),
        value: args.value.clone(),
        actor: args.actor.clone(),
        range: match &args.function {
            Some(target) => Some(function_range(store, target)?),
            None => None,
        },
    };
    let annotations: Vec<AnnotationRecord> = damsel_project::list_annotations(store)
        .map_err(map_store_error)?
        .into_iter()
        .filter(|record| filter.matches(record))
        .collect();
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
                record.object_id,
                record.kind,
                shown(&record.value),
                shown(&record.actor)
            );
        }
    }
    Ok(())
}

pub(crate) fn handle_annotate(
    args: AnnotateArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let mut store = open_annotation_store(&args.project)?;
    let actor = annotation_actor();

    if args.list {
        return handle_list(&store, &args, output_settings);
    }

    if args.undo {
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
                record.object_id,
                record.kind,
                shown(&record.value),
                shown(&record.actor)
            );
        } else {
            println!("nothing to undo for actor {}", shown(&actor));
        }
        return Ok(());
    }

    if let Some(file) = &args.export {
        return handle_export(&store, file, output_settings);
    }
    if let Some(file) = &args.import {
        return handle_import(
            &mut store,
            file,
            args.apply,
            args.max_changes,
            args.skip_duplicates,
            output_settings,
        );
    }
    if let Some(pattern) = &args.rename_regex {
        let template = args.to.as_deref().unwrap_or_default();
        return handle_rename_regex(
            &mut store,
            &RenameRegex {
                pattern,
                template,
                apply: args.apply,
                max_changes: args.max_changes,
            },
            output_settings,
        );
    }

    let object = match (&args.at, &args.function) {
        (Some(place), _) => object_at(&store, place, args.rename.is_some())?,
        (None, Some(target)) => resolve_function_object(&store, target)?,
        (None, None) => {
            return Err(CliRunError::invalid_args(
                "pass --function <0xADDR|name> or --at <place> plus one of --rename/--comment/--tag, or --list/--undo",
            ));
        }
    };
    let mut stored: Vec<(AnnotationKind, &str, i64)> = Vec::new();
    for (kind, value) in [
        (AnnotationKind::Rename, args.rename.as_deref()),
        (AnnotationKind::Comment, args.comment.as_deref()),
        (AnnotationKind::Tag, args.tag.as_deref()),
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
                "annotated {} {kind} `{}` (actor {}, event {seq})",
                object.as_str(),
                shown(value),
                shown(&actor)
            );
        }
    }
    Ok(())
}
