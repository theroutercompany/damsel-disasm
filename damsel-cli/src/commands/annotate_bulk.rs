//! What the bulk annotation commands share: the limits, the checks on a new
//! name, bounded reading of an input file, the report of a write that stops
//! part way, and rename by pattern (`annotate --rename-regex`).
//!
//! A bulk command reads and checks everything first and writes only then.
//! Without `--apply` it writes nothing.

use super::annotate::annotation_actor;
use super::callgraph::line_text;
use super::common::{CliRunError, map_store_error, project_json};
use super::name_filter::compile_regex;
use crate::output;
use damsel_project::{AnnotationKind, FunctionSummary, NewAnnotation, ObjectId, StoreHandle};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, Read};
use std::path::Path;

pub(crate) const DEFAULT_MAX_CHANGES: usize = 10_000;
pub(crate) const MAX_CHANGES_LIMIT: usize = 1_000_000;
/// The largest input file.
pub(crate) const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// The longest line of an input file, without its line end.
pub(crate) const MAX_LINE_BYTES: usize = 64 * 1024;
/// The longest name, comment, tag or actor of an input file.
pub(crate) const MAX_VALUE_BYTES: usize = 4096;
/// How many skipped rows a report lists.
pub(crate) const MAX_SKIPPED_SHOWN: usize = 20;

pub(crate) fn parse_max_changes(text: &str) -> Result<usize, String> {
    let value: usize = text
        .parse()
        .map_err(|_| format!("`{text}` is not a number"))?;
    if (1..=MAX_CHANGES_LIMIT).contains(&value) {
        Ok(value)
    } else {
        Err(format!("must be from 1 to {MAX_CHANGES_LIMIT}"))
    }
}

pub(crate) fn limit_error(message: impl Into<String>) -> CliRunError {
    CliRunError::command("limit_exceeded", message)
}

pub(crate) fn hex(address: u64) -> String {
    format!("{address:#x}")
}

pub(crate) fn function_object(address: u64) -> ObjectId {
    ObjectId::new("function", hex(address))
}

/// Why `name` cannot be a function name, when it cannot.
pub(crate) fn name_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("is empty")
    } else if name.chars().any(char::is_control) {
        Some("holds a control character")
    } else {
        None
    }
}

/// Text for a line of terminal output with the control characters
/// escaped and the line breaks kept: for a message of several lines.
pub(crate) fn escape_controls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch != '\n' && ch.is_control() {
            out.push_str(&format!("\\u{{{:x}}}", ch as u32));
        } else {
            out.push(ch);
        }
    }
    out
}

/// `error` with its message and details escaped by [`escape_controls`]:
/// for an error whose text holds what the user typed.
pub(crate) fn escape_error(mut error: CliRunError) -> CliRunError {
    error.message = escape_controls(&error.message);
    error.details = error.details.map(|details| escape_controls(&details));
    error
}

/// One function per address, the first source that has it, and how many
/// functions that leaves out: the bulk commands name a function by its
/// address, and a project of several sources can hold two at one address.
pub(crate) fn first_per_address(
    summaries: &[FunctionSummary],
) -> (BTreeMap<u64, &FunctionSummary>, usize) {
    use std::collections::btree_map::Entry;
    let mut by_address: BTreeMap<u64, &FunctionSummary> = BTreeMap::new();
    let mut left_out = 0usize;
    for summary in summaries {
        match by_address.entry(summary.address) {
            Entry::Vacant(slot) => {
                slot.insert(summary);
            }
            Entry::Occupied(_) => left_out += 1,
        }
    }
    (by_address, left_out)
}

pub(crate) fn left_out_note(left_out: usize) -> String {
    format!(
        "note: {left_out} functions share an address with a function of another source and are left out (one function per address)"
    )
}

/// A change that gives a function a name that another function has.
pub(crate) struct Dropped {
    /// Index into the changes.
    pub(crate) index: usize,
    /// The other function with that name.
    pub(crate) other: u64,
}

/// Which changes give a name that another function has once the changes
/// are made: functions the command does not touch count. `current` holds
/// every function's name; `changes` are `(address, new name)`; `alive`
/// says which changes are still made.
fn name_collisions(
    current: &BTreeMap<u64, Option<&str>>,
    changes: &[(u64, &str)],
    alive: &[bool],
) -> Vec<Dropped> {
    let overlay: HashMap<u64, &str> = changes
        .iter()
        .zip(alive)
        .filter(|(_, alive)| **alive)
        .map(|(&(address, new), _)| (address, new))
        .collect();
    let mut owners: HashMap<&str, Vec<u64>> = HashMap::new();
    for (&address, name) in current {
        if let Some(name) = overlay.get(&address).copied().or(*name) {
            owners.entry(name).or_default().push(address);
        }
    }
    let mut found = Vec::new();
    for (index, &(address, new)) in changes.iter().enumerate() {
        if !alive[index] {
            continue;
        }
        let other = owners
            .get(new)
            .and_then(|list| list.iter().find(|other| **other != address));
        if let Some(&other) = other {
            found.push(Dropped { index, other });
        }
    }
    found
}

/// The one name check of the bulk commands: after the changes no two
/// functions have the same name. A change that would break that is left
/// out, and so is every change that its leaving out makes collide in turn.
/// With `skip` the left-out changes are returned; without it the command
/// is refused and the first 20 are listed. The result says which changes
/// stay.
pub(crate) fn settle_names(
    current: &BTreeMap<u64, Option<&str>>,
    changes: &[(u64, &str)],
    skip: bool,
) -> Result<(Vec<bool>, Vec<Dropped>), CliRunError> {
    let mut alive = vec![true; changes.len()];
    let mut dropped: Vec<Dropped> = Vec::new();
    loop {
        let found = name_collisions(current, changes, &alive);
        if found.is_empty() {
            break;
        }
        for item in found {
            alive[item.index] = false;
            dropped.push(item);
        }
    }
    if dropped.is_empty() || skip {
        return Ok((alive, dropped));
    }
    let mut lines: Vec<String> = dropped
        .iter()
        .take(MAX_SKIPPED_SHOWN)
        .map(|item| {
            let (address, new) = changes[item.index];
            format!(
                "`{}` for {}: the name of the function at {}",
                line_text(new),
                hex(address),
                hex(item.other)
            )
        })
        .collect();
    if dropped.len() > MAX_SKIPPED_SHOWN {
        lines.push(format!(
            "... and {} more",
            dropped.len() - MAX_SKIPPED_SHOWN
        ));
    }
    Err(CliRunError {
        code: "invalid_args",
        message: format!(
            "{} new names would be used by more than one function",
            dropped.len()
        ),
        details: Some(lines.join("\n")),
    })
}

/// A change left out for its name, for the report.
pub(crate) struct DuplicateRow {
    pub(crate) line: Option<usize>,
    pub(crate) address: u64,
    pub(crate) name: String,
    pub(crate) other: u64,
}

pub(crate) fn duplicates_json(rows: &[DuplicateRow]) -> Value {
    json!({
        "count": rows.len(),
        "rows": rows.iter().take(MAX_SKIPPED_SHOWN).map(|row| json!({
            "line": row.line,
            "address": hex(row.address),
            "name": row.name,
            "other_address": hex(row.other),
        })).collect::<Vec<_>>(),
    })
}

pub(crate) fn print_duplicates(rows: &[DuplicateRow]) {
    for row in rows.iter().take(MAX_SKIPPED_SHOWN) {
        let place = row
            .line
            .map_or_else(|| hex(row.address), |line| format!("line {line}"));
        println!(
            "  left out {place}: `{}` is the name of the function at {}",
            line_text(&row.name),
            hex(row.other)
        );
    }
    if rows.len() > MAX_SKIPPED_SHOWN {
        println!("  ... and {} more left out", rows.len() - MAX_SKIPPED_SHOWN);
    }
}

/// The last line of a dry run.
pub(crate) fn dry_run_line(count: usize, what: &str) -> String {
    if count == 0 {
        "dry run: nothing to write".to_string()
    } else {
        format!("dry run: nothing written; run again with --apply to write {count} {what}")
    }
}

pub(crate) fn check_change_count(count: usize, max: usize) -> Result<(), CliRunError> {
    if count > max {
        return Err(limit_error(format!(
            "{count} annotations would change; the limit is {max} (--max-changes)"
        )));
    }
    Ok(())
}

/// The annotations of `items` in batches: one batch for each actor, in the
/// order each actor first appears, each batch in input order.
pub(crate) fn batches_by_actor(
    items: &[(String, NewAnnotation)],
) -> Vec<(&str, Vec<NewAnnotation>)> {
    let mut batches: Vec<(&str, Vec<NewAnnotation>)> = Vec::new();
    for (actor, item) in items {
        let actor = actor.as_str();
        if let Some(batch) = batches.iter_mut().find(|batch| batch.0 == actor) {
            batch.1.push(item.clone());
        } else {
            batches.push((actor, vec![item.clone()]));
        }
    }
    batches
}

/// Stores `items`, one batch per actor: the batch write of the project crate,
/// all of a batch or none. Returns how many were stored. A failure says how
/// many were stored before the batch that failed.
pub(crate) fn write_batches(
    store: &mut StoreHandle,
    items: &[(String, NewAnnotation)],
) -> Result<usize, CliRunError> {
    let mut done = 0;
    for (actor, batch) in batches_by_actor(items) {
        if let Err(error) = damsel_project::put_annotations(store, &batch, actor) {
            let error = map_store_error(error).to_string();
            return Err(partial_write(done, items.len(), &error));
        }
        done += batch.len();
    }
    Ok(done)
}

/// The error of a bulk write that failed: how many annotations were stored
/// before it, and the failure, escaped for one line.
pub(crate) fn partial_write(done: usize, total: usize, error: &str) -> CliRunError {
    CliRunError::command(
        "write_failed",
        format!(
            "wrote {done} of {total} annotations before a write failed: {}",
            line_text(error)
        ),
    )
}

/// Read `path` line by line within the limits; `each` gets the 1-based line
/// number and the line without its line end.
pub(crate) fn for_each_line(
    path: &Path,
    mut each: impl FnMut(usize, &[u8]) -> Result<(), CliRunError>,
) -> Result<(), CliRunError> {
    let file = std::fs::File::open(path).map_err(|error| {
        CliRunError::invalid_args(format!(
            "cannot read `{}`: {}",
            line_text(&path.display().to_string()),
            line_text(&error.to_string())
        ))
    })?;
    if file
        .metadata()
        .is_ok_and(|meta| meta.len() > MAX_FILE_BYTES)
    {
        return Err(limit_error("the file is larger than 64 MiB"));
    }
    let mut reader = std::io::BufReader::new(file.take(MAX_FILE_BYTES + 1));
    let mut buffer = Vec::new();
    let mut total = 0u64;
    let mut number = 0usize;
    loop {
        buffer.clear();
        let read = (&mut reader)
            .take(MAX_LINE_BYTES as u64 + 2)
            .read_until(b'\n', &mut buffer)
            .map_err(|error| {
                CliRunError::invalid_args(format!(
                    "cannot read the file: {}",
                    line_text(&error.to_string())
                ))
            })?;
        if read == 0 {
            return Ok(());
        }
        number += 1;
        total += read as u64;
        if total > MAX_FILE_BYTES {
            return Err(limit_error("the file is larger than 64 MiB"));
        }
        if buffer.last() == Some(&b'\n') {
            buffer.pop();
            if buffer.last() == Some(&b'\r') {
                buffer.pop();
            }
        }
        if buffer.len() > MAX_LINE_BYTES {
            return Err(limit_error(format!(
                "line {number} is longer than 64 KiB (65536 bytes)"
            )));
        }
        each(number, &buffer)?;
    }
}

/// The arguments of rename by pattern.
pub(crate) struct RenameRegex<'a> {
    pub(crate) pattern: &'a str,
    pub(crate) template: &'a str,
    pub(crate) apply: bool,
    pub(crate) max_changes: usize,
}

struct Row {
    address: u64,
    old: String,
    new: String,
}

/// The regex of `search --regex`, case-sensitive, with its errors escaped
/// for a terminal.
fn build_regex(pattern: &str) -> Result<Regex, CliRunError> {
    compile_regex(pattern, pattern, false).map_err(escape_error)
}

/// The groups that `template` names, by the rules of the regex crate:
/// `$name` takes the longest run of letters, digits and underscores,
/// `${name}` takes what is inside the braces, `$$` is a dollar sign, and a
/// `$` that starts neither is text.
fn template_groups(template: &str) -> Vec<String> {
    let bytes = template.as_bytes();
    let is_name = |byte: u8| byte == b'_' || byte.is_ascii_alphanumeric();
    let mut groups = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'$' {
            at += 1;
            continue;
        }
        match bytes.get(at + 1) {
            Some(b'$') => at += 2,
            Some(b'{') => {
                let inner = &bytes[at + 2..];
                match inner.iter().position(|byte| *byte == b'}') {
                    Some(end) if end > 0 && inner[..end].iter().all(|b| is_name(*b)) => {
                        groups.push(template[at + 2..at + 2 + end].to_string());
                        at += 3 + end;
                    }
                    _ => at += 1,
                }
            }
            _ => {
                let end = bytes[at + 1..]
                    .iter()
                    .position(|byte| !is_name(*byte))
                    .unwrap_or(bytes.len() - at - 1);
                if end == 0 {
                    at += 1;
                } else {
                    groups.push(template[at + 1..at + 1 + end].to_string());
                    at += 1 + end;
                }
            }
        }
    }
    groups
}

/// Refuse a template that names a group the pattern does not have.
fn check_template(regex: &Regex, template: &str) -> Result<(), CliRunError> {
    for group in template_groups(template) {
        let known = match group.parse::<usize>() {
            Ok(index) => index < regex.captures_len(),
            Err(_) => regex.capture_names().flatten().any(|name| name == group),
        };
        if !known {
            return Err(CliRunError::invalid_args(format!(
                "the template names the group `{}`, which the pattern does not have; a group name takes every letter, digit and underscore after the $, so write ${{1}}_x for a number followed by text",
                line_text(&group)
            )));
        }
    }
    Ok(())
}

pub(crate) fn handle_rename_regex(
    store: &mut StoreHandle,
    args: &RenameRegex<'_>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let regex = build_regex(args.pattern)?;
    check_template(&regex, args.template)?;
    let summaries = damsel_project::function_summaries(store).map_err(map_store_error)?;
    let (by_address, left_out) = first_per_address(&summaries);
    let (mut matched, mut unchanged) = (0usize, 0usize);
    let mut rows: Vec<Row> = Vec::new();
    let mut current: BTreeMap<u64, Option<&str>> = BTreeMap::new();
    for (&address, summary) in &by_address {
        current.insert(address, summary.name.as_deref());
        let Some(name) = summary.name.as_deref() else {
            continue;
        };
        if !regex.is_match(name) {
            continue;
        }
        matched += 1;
        let new = regex.replace(name, args.template).into_owned();
        if new == name {
            unchanged += 1;
        } else {
            rows.push(Row {
                address,
                old: name.to_string(),
                new,
            });
        }
    }
    check_change_count(rows.len(), args.max_changes)?;
    for row in &rows {
        if let Some(problem) = name_problem(&row.new) {
            return Err(CliRunError::invalid_args(format!(
                "the new name of `{}` ({}) {problem}",
                line_text(&row.old),
                hex(row.address)
            )));
        }
        if row.new.len() > MAX_VALUE_BYTES {
            return Err(limit_error(format!(
                "the new name of `{}` ({}) is longer than {MAX_VALUE_BYTES} bytes",
                line_text(&row.old),
                hex(row.address)
            )));
        }
    }
    let changes: Vec<(u64, &str)> = rows
        .iter()
        .map(|row| (row.address, row.new.as_str()))
        .collect();
    settle_names(&current, &changes, false)?;

    let actor = annotation_actor();
    let written = if args.apply {
        let items: Vec<(String, NewAnnotation)> = rows
            .iter()
            .map(|row| {
                let item = NewAnnotation {
                    object_id: function_object(row.address),
                    kind: AnnotationKind::Rename,
                    value: row.new.clone(),
                };
                (actor.clone(), item)
            })
            .collect();
        write_batches(store, &items)?
    } else {
        0
    };

    if output_settings.format == output::OutputFormat::Json {
        let value = json!({
            "command": "annotate",
            "action": "rename_regex",
            "dry_run": !args.apply,
            "pattern": args.pattern,
            "to": args.template,
            "matched": matched,
            "unchanged": unchanged,
            "changes": rows.len(),
            "written": written,
            "left_out": left_out,
            "max_changes": args.max_changes,
            "rows": rows.iter().map(|row| json!({
                "address": hex(row.address),
                "old": row.old,
                "new": row.new,
            })).collect::<Vec<_>>(),
        });
        println!("{}", project_json(value));
    } else {
        for row in &rows {
            println!("  {} -> {}", line_text(&row.old), line_text(&row.new));
        }
        println!(
            "changes: {} (matched {matched}, unchanged {unchanged})",
            rows.len()
        );
        if left_out > 0 {
            println!("{}", left_out_note(left_out));
        }
        if args.apply {
            println!("written: {written} annotations");
        } else {
            println!("{}", dry_run_line(rows.len(), "annotations"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_bulk_write_says_how_many_were_stored() {
        let error = partial_write(2, 4, "disk full\u{7}");
        assert_eq!(error.code, "write_failed");
        assert!(
            error
                .message
                .starts_with("wrote 2 of 4 annotations before a write failed:"),
            "{}",
            error.message
        );
        assert!(error.message.contains("disk full"), "{}", error.message);
        assert!(!error.message.contains('\u{7}'), "{:?}", error.message);
    }

    #[test]
    fn batches_keep_each_actors_order_and_first_appearance() {
        let item = |actor: &str, value: &str| {
            (
                actor.to_string(),
                NewAnnotation {
                    object_id: function_object(0x1000),
                    kind: AnnotationKind::Rename,
                    value: value.to_string(),
                },
            )
        };
        let items = [item("b", "1"), item("a", "2"), item("b", "3")];
        let shape: Vec<(String, Vec<String>)> = batches_by_actor(&items)
            .into_iter()
            .map(|(actor, batch)| {
                (
                    actor.to_string(),
                    batch.into_iter().map(|item| item.value).collect(),
                )
            })
            .collect();
        let expect = vec![
            ("b".to_string(), vec!["1".to_string(), "3".to_string()]),
            ("a".to_string(), vec!["2".to_string()]),
        ];
        assert_eq!(shape, expect);
        assert!(batches_by_actor(&[]).is_empty());
    }

    #[test]
    fn max_changes_is_one_to_a_million() {
        assert_eq!(parse_max_changes("1"), Ok(1));
        assert_eq!(parse_max_changes("1000000"), Ok(1_000_000));
        assert!(parse_max_changes("0").is_err());
        assert!(parse_max_changes("1000001").is_err());
        assert!(parse_max_changes("-3").is_err());
        assert!(parse_max_changes("x").is_err());
    }

    #[test]
    fn names_are_checked_for_emptiness_and_control_characters() {
        assert_eq!(name_problem(""), Some("is empty"));
        assert!(name_problem("a\nb").is_some());
        assert!(name_problem("a\u{1b}b").is_some());
        assert!(name_problem("a\u{7f}b").is_some());
        assert_eq!(name_problem("caf\u{e9} \u{202e}"), None);
    }

    fn current(names: &[(u64, &'static str)]) -> BTreeMap<u64, Option<&'static str>> {
        names
            .iter()
            .map(|&(address, name)| (address, Some(name)))
            .collect()
    }

    #[test]
    fn a_name_that_another_function_has_is_refused_untouched_or_changed() {
        let now = current(&[(1, "a"), (2, "b"), (3, "c")]);
        // Two changes with one name.
        let error = settle_names(&now, &[(1, "x"), (2, "x")], false)
            .err()
            .unwrap();
        assert!(error.details.unwrap().contains("`x`"));
        // A change to the name of an untouched function.
        assert!(settle_names(&now, &[(1, "c")], false).is_err());
        // A swap, and a name that another change frees, are fine.
        assert!(settle_names(&now, &[(1, "b"), (2, "a")], false).is_ok());
        assert!(settle_names(&now, &[(1, "b"), (2, "z")], false).is_ok());
        // A function that keeps its name is no collision.
        assert!(settle_names(&now, &[(1, "a")], false).is_ok());
    }

    #[test]
    fn skipping_drops_the_colliding_changes_and_what_that_makes_collide() {
        let now = current(&[(1, "a"), (2, "b"), (3, "c")]);
        // 1 and 2 both want `x`; both stay, so 3 cannot take `a`.
        let changes = [(1, "x"), (2, "x"), (3, "a")];
        let (alive, dropped) = settle_names(&now, &changes, true).unwrap();
        assert_eq!(alive, vec![false, false, false]);
        assert_eq!(dropped.len(), 3);
        let error = settle_names(&now, &changes, false).err().unwrap();
        assert!(
            error.message.starts_with("3 new names"),
            "{}",
            error.message
        );
    }

    #[test]
    fn at_most_twenty_collisions_are_listed() {
        let names: Vec<(u64, &'static str)> = (0..30).map(|n| (n, "same")).collect();
        let changes: Vec<(u64, &str)> = (0..30).map(|n| (n + 100, "same")).collect();
        let mut now = current(&names);
        for n in 0..30 {
            now.insert(n + 100, Some("other"));
        }
        let error = settle_names(&now, &changes, false).err().unwrap();
        let details = error.details.unwrap();
        assert_eq!(details.lines().count(), 21, "{details}");
        assert!(details.ends_with("... and 10 more"));
    }

    #[test]
    fn functions_at_one_address_of_two_sources_are_counted() {
        let summary = |address, source_id, name: &str| FunctionSummary {
            address,
            source_id,
            name: Some(name.to_string()),
            symbol_name: None,
            seeds: Vec::new(),
        };
        let all = [summary(1, 1, "a"), summary(1, 2, "b"), summary(2, 2, "c")];
        let (by_address, left_out) = first_per_address(&all);
        assert_eq!(left_out, 1);
        assert_eq!(by_address[&1].name.as_deref(), Some("a"));
        assert_eq!(by_address.len(), 2);
    }

    #[test]
    fn a_template_names_its_groups_by_the_rules_of_the_regex_crate() {
        assert_eq!(template_groups("$1_$name${x}"), vec!["1_", "name", "x"]);
        assert_eq!(template_groups("${1}_x"), vec!["1"]);
        assert!(template_groups("$$1 a$ ${ ${} ${a b} $").is_empty());
        let regex = Regex::new("^(a)(?<n>b)$").unwrap();
        assert!(check_template(&regex, "${1}${2}$n${n}").is_ok());
        assert!(check_template(&regex, "$3").is_err());
        assert!(check_template(&regex, "$1_").is_err());
    }

    #[test]
    fn lines_are_read_within_the_limits() {
        let dir = std::env::temp_dir().join(format!("damsel-bulk-lines-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("f.txt");
        let collect = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            let mut lines = Vec::new();
            for_each_line(&path, |number, line| {
                lines.push((number, line.to_vec()));
                Ok(())
            })
            .map(|()| lines)
        };
        assert_eq!(
            collect(b"a\r\nb\n\nc").unwrap(),
            vec![
                (1, b"a".to_vec()),
                (2, b"b".to_vec()),
                (3, Vec::new()),
                (4, b"c".to_vec())
            ]
        );
        let mut exact = vec![b'x'; MAX_LINE_BYTES];
        exact.push(b'\n');
        assert!(collect(&exact).is_ok());
        let mut over = vec![b'x'; MAX_LINE_BYTES + 1];
        assert_eq!(collect(&over).unwrap_err().code, "limit_exceeded");
        over.push(b'\n');
        assert_eq!(collect(&over).unwrap_err().code, "limit_exceeded");
        std::fs::remove_dir_all(&dir).ok();
    }
}
