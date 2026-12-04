//! What the bulk annotation commands share: the limits, the checks on a new
//! name, bounded reading of an input file, the report of a write that stops
//! part way, and rename by pattern (`annotate --rename-regex`).
//!
//! A bulk command reads and checks everything first and writes only then.
//! Without `--apply` it writes nothing.

use super::annotate::annotation_actor;
use super::callgraph::line_text;
use super::common::{CliRunError, map_store_error, project_json};
use crate::output;
use damsel_project::{AnnotationKind, ObjectId, StoreHandle};
use regex::Regex;
use serde_json::json;
use std::collections::BTreeMap;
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

/// Refuse two changes that give one name to two functions.
/// `names` are `(address, old name, new name)`.
pub(crate) fn check_unique_names(names: &[(u64, &str, &str)]) -> Result<(), CliRunError> {
    let mut seen: BTreeMap<&str, (u64, &str)> = BTreeMap::new();
    for &(address, old, new) in names {
        if let Some(&(first_address, first_old)) = seen.get(new)
            && first_address != address
        {
            return Err(CliRunError::invalid_args(format!(
                "two functions would be named `{}`: `{}` ({}) and `{}` ({})",
                line_text(new),
                line_text(first_old),
                hex(first_address),
                line_text(old),
                hex(address)
            )));
        }
        seen.insert(new, (address, old));
    }
    Ok(())
}

pub(crate) fn check_change_count(count: usize, max: usize) -> Result<(), CliRunError> {
    if count > max {
        return Err(limit_error(format!(
            "{count} annotations would change; the limit is {max} (--max-changes)"
        )));
    }
    Ok(())
}

/// Write `items` one by one. A failure part way says how many were
/// written before it.
pub(crate) fn write_all<T>(
    items: &[T],
    mut write: impl FnMut(&T) -> Result<(), String>,
) -> Result<usize, CliRunError> {
    for (done, item) in items.iter().enumerate() {
        if let Err(error) = write(item) {
            return Err(CliRunError::command(
                "write_failed",
                format!(
                    "wrote {done} of {} annotations before a write failed: {}",
                    items.len(),
                    line_text(&error)
                ),
            ));
        }
    }
    Ok(items.len())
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

/// The regex of `search --regex` (the `regex` crate with its default size
/// limits), built the way `NameFilter` builds it.
fn build_regex(pattern: &str) -> Result<Regex, CliRunError> {
    regex::RegexBuilder::new(pattern)
        .build()
        .map_err(|error| CliRunError {
            code: "invalid_args",
            message: format!("invalid regular expression `{}`", line_text(pattern)),
            details: Some(error.to_string()),
        })
}

pub(crate) fn handle_rename_regex(
    store: &mut StoreHandle,
    args: &RenameRegex<'_>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let regex = build_regex(args.pattern)?;
    let summaries = damsel_project::function_summaries(store).map_err(map_store_error)?;
    // One function per address: the first source that has it.
    let mut by_address: BTreeMap<u64, &damsel_project::FunctionSummary> = BTreeMap::new();
    for summary in &summaries {
        by_address.entry(summary.address).or_insert(summary);
    }
    let (mut matched, mut unchanged) = (0usize, 0usize);
    let mut rows: Vec<Row> = Vec::new();
    for (address, summary) in by_address {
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
    let names: Vec<(u64, &str, &str)> = rows
        .iter()
        .map(|row| (row.address, row.old.as_str(), row.new.as_str()))
        .collect();
    check_unique_names(&names)?;

    let actor = annotation_actor();
    let written = if args.apply {
        write_all(&rows, |row| {
            damsel_project::put_annotation(
                store,
                &function_object(row.address),
                AnnotationKind::Rename,
                &row.new,
                &actor,
            )
            .map(|_| ())
            .map_err(|error| map_store_error(error).to_string())
        })?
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
        if args.apply {
            println!("written: {written} annotations");
        } else {
            println!(
                "dry run: nothing written; run again with --apply to write {} annotations",
                rows.len()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_that_stops_says_how_many_were_written() {
        let items = [1, 2, 3, 4];
        let mut seen = Vec::new();
        let error = write_all(&items, |item| {
            if *item == 3 {
                return Err("disk full".to_string());
            }
            seen.push(*item);
            Ok(())
        })
        .unwrap_err();
        assert_eq!(seen, vec![1, 2]);
        assert_eq!(error.code, "write_failed");
        assert!(error.message.contains("wrote 2 of 4"), "{}", error.message);
        assert!(error.message.contains("disk full"));
        assert_eq!(write_all(&items, |_| Ok(())).unwrap(), 4);
        assert_eq!(write_all::<u8>(&[], |_| Ok(())).unwrap(), 0);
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

    #[test]
    fn one_new_name_for_two_addresses_is_refused() {
        assert!(check_unique_names(&[(1, "a", "x"), (2, "b", "y")]).is_ok());
        let error = check_unique_names(&[(1, "a", "x"), (2, "b", "x")]).unwrap_err();
        assert!(error.message.contains("`x`"), "{}", error.message);
        // The same address twice is one function.
        assert!(check_unique_names(&[(1, "a", "x"), (1, "a", "x")]).is_ok());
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
