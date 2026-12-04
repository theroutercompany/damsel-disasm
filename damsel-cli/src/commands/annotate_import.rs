//! Export and import of annotations (`annotate --export`, `annotate
//! --import`) and names from another tool (`import-symbols`).
//!
//! The export is one JSON object per line: `address` (hex with `0x`),
//! `kind`, `value`, `actor`, and `source` (the number of the source in the
//! project) when the project has more than one source. The import ignores
//! members it does not know. Both readers take untrusted input: they read
//! within the limits of `annotate_bulk`, refuse a bad line with its number,
//! and never write before everything is read and checked.

use super::annotate::{annotation_actor, open_annotation_store};
use super::annotate_bulk::{
    DEFAULT_MAX_CHANGES, MAX_SKIPPED_SHOWN, MAX_VALUE_BYTES, check_change_count,
    check_unique_names, for_each_line, function_object, hex, limit_error, name_problem,
    parse_max_changes, write_all,
};
use super::callgraph::line_text;
use super::common::{CliRunError, map_store_error, project_json};
use crate::output;
use clap::{Args, ValueEnum};
use damsel_project::{AnnotationKind, ProjectStore, StoreHandle};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

/// A number: hex with `0x`, or decimal.
fn parse_number(text: &str) -> Option<u64> {
    let text = text.trim();
    if let Some(digits) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return u64::from_str_radix(digits, 16).ok();
    }
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The address of a `function:0x..` object key.
fn function_address(object: &damsel_project::ObjectId) -> Option<u64> {
    if object.kind() != "function" {
        return None;
    }
    u64::from_str_radix(object.key().strip_prefix("0x")?, 16).ok()
}

// ---------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------

pub(crate) fn handle_export(
    store: &StoreHandle,
    file: &str,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let records = damsel_project::list_annotations(store).map_err(map_store_error)?;
    let several_sources = store.sources().map_err(map_store_error)?.len() > 1;
    let mut lines = Vec::with_capacity(records.len());
    let mut skipped = 0usize;
    for record in &records {
        let Some(address) = function_address(&record.object_id) else {
            skipped += 1;
            continue;
        };
        let mut line = json!({
            "address": hex(address),
            "kind": record.kind.as_str(),
            "value": record.value,
            "actor": record.actor,
        });
        if several_sources {
            line["source"] = json!(record.source_id);
        }
        lines.push(line.to_string());
    }
    let write_error = |error: std::io::Error| {
        CliRunError::command(
            "write_failed",
            format!("cannot write the export: {}", line_text(&error.to_string())),
        )
    };
    if file == "-" {
        let mut out = std::io::stdout().lock();
        for line in &lines {
            writeln!(out, "{line}").map_err(write_error)?;
        }
        out.flush().map_err(write_error)?;
        eprintln!("exported {} annotations ({skipped} skipped)", lines.len());
        return Ok(());
    }
    let created = std::fs::File::create(file).map_err(|error| {
        CliRunError::command(
            "write_failed",
            format!(
                "cannot create `{}`: {}",
                line_text(file),
                line_text(&error.to_string())
            ),
        )
    })?;
    let mut out = std::io::BufWriter::new(created);
    for line in &lines {
        writeln!(out, "{line}").map_err(write_error)?;
    }
    out.flush().map_err(write_error)?;
    if output_settings.format == output::OutputFormat::Json {
        println!(
            "{}",
            project_json(json!({
                "command": "annotate",
                "action": "export",
                "file": file,
                "count": lines.len(),
                "skipped": skipped,
            }))
        );
    } else {
        println!(
            "exported {} annotations to {} ({skipped} skipped)",
            lines.len(),
            line_text(file)
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Import
// ---------------------------------------------------------------------

struct Entry {
    line: usize,
    address: u64,
    kind: AnnotationKind,
    value: String,
    actor: String,
}

struct Skipped {
    line: usize,
    address: u64,
    reason: String,
}

fn bad_line(line: usize, message: impl std::fmt::Display) -> CliRunError {
    CliRunError::invalid_args(format!("line {line}: {message}"))
}

fn member<'a>(
    object: &'a serde_json::Map<String, Value>,
    line: usize,
    name: &str,
) -> Result<&'a str, CliRunError> {
    match object.get(name) {
        None => Err(bad_line(line, format!("missing member `{name}`"))),
        Some(Value::String(text)) => Ok(text),
        Some(_) => Err(bad_line(line, format!("member `{name}` is not a string"))),
    }
}

fn parse_entry(line: usize, bytes: &[u8]) -> Result<Entry, CliRunError> {
    let value: Value = serde_json::from_slice(bytes).map_err(|error| {
        bad_line(
            line,
            format!("not valid JSON ({})", line_text(&error.to_string())),
        )
    })?;
    let Value::Object(object) = value else {
        return Err(bad_line(line, "not an object"));
    };
    let address_text = member(&object, line, "address")?;
    let address = parse_number(address_text).ok_or_else(|| {
        bad_line(
            line,
            format!(
                "member `address` is not an address (`{}`)",
                line_text(address_text)
            ),
        )
    })?;
    let kind_text = member(&object, line, "kind")?;
    let kind = AnnotationKind::from_str(kind_text).ok_or_else(|| {
        bad_line(
            line,
            format!(
                "member `kind` is not rename, comment or tag (`{}`)",
                line_text(kind_text)
            ),
        )
    })?;
    let value = member(&object, line, "value")?;
    let actor = member(&object, line, "actor")?;
    if value.len() > MAX_VALUE_BYTES || actor.len() > MAX_VALUE_BYTES {
        return Err(limit_error(format!(
            "line {line}: a value is longer than {MAX_VALUE_BYTES} bytes"
        )));
    }
    if actor.is_empty() {
        return Err(bad_line(line, "member `actor` is empty"));
    }
    if kind == AnnotationKind::Rename
        && let Some(problem) = name_problem(value)
    {
        return Err(bad_line(line, format!("a rename value {problem}")));
    }
    Ok(Entry {
        line,
        address,
        kind,
        value: value.to_string(),
        actor: actor.to_string(),
    })
}

/// The first rows of `skipped` as text lines, and the count of the rest.
fn print_skipped(skipped: &[Skipped]) {
    for row in skipped.iter().take(MAX_SKIPPED_SHOWN) {
        println!("  skipped line {}: {}", row.line, line_text(&row.reason));
    }
    if skipped.len() > MAX_SKIPPED_SHOWN {
        println!(
            "  ... and {} more skipped",
            skipped.len() - MAX_SKIPPED_SHOWN
        );
    }
}

fn skipped_json(skipped: &[Skipped]) -> Value {
    json!({
        "count": skipped.len(),
        "rows": skipped.iter().take(MAX_SKIPPED_SHOWN).map(|row| json!({
            "line": row.line,
            "address": hex(row.address),
            "reason": row.reason,
        })).collect::<Vec<_>>(),
    })
}

/// The start addresses of the functions of the project.
fn function_starts(store: &StoreHandle) -> Result<BTreeSet<u64>, CliRunError> {
    Ok(damsel_project::function_summaries(store)
        .map_err(map_store_error)?
        .iter()
        .map(|summary| summary.address)
        .collect())
}

pub(crate) fn handle_import(
    store: &mut StoreHandle,
    file: &Path,
    apply: bool,
    max_changes: usize,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let mut entries = Vec::new();
    for_each_line(file, |number, bytes| {
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(());
        }
        entries.push(parse_entry(number, bytes)?);
        Ok(())
    })?;

    let existing = damsel_project::list_annotations(store).map_err(map_store_error)?;
    let mut held: HashSet<(u64, &'static str, String, String)> = HashSet::new();
    let mut renames: HashMap<u64, String> = HashMap::new();
    for record in &existing {
        let Some(address) = function_address(&record.object_id) else {
            continue;
        };
        if record.kind == AnnotationKind::Rename {
            renames.insert(address, record.value.clone());
        }
        held.insert((
            address,
            record.kind.as_str(),
            record.value.clone(),
            record.actor.clone(),
        ));
    }
    let starts = if entries
        .iter()
        .any(|entry| entry.kind == AnnotationKind::Rename)
    {
        function_starts(store)?
    } else {
        BTreeSet::new()
    };

    let read = entries.len();
    let mut to_add: Vec<Entry> = Vec::new();
    let mut skipped: Vec<Skipped> = Vec::new();
    let mut already = 0usize;
    for entry in entries {
        if entry.kind == AnnotationKind::Rename {
            if !starts.contains(&entry.address) {
                skipped.push(Skipped {
                    line: entry.line,
                    address: entry.address,
                    reason: format!("{} is not the start of a function", hex(entry.address)),
                });
            } else if renames.get(&entry.address) == Some(&entry.value) {
                already += 1;
            } else {
                renames.insert(entry.address, entry.value.clone());
                to_add.push(entry);
            }
            continue;
        }
        let key = (
            entry.address,
            entry.kind.as_str(),
            entry.value.clone(),
            entry.actor.clone(),
        );
        if held.insert(key) {
            to_add.push(entry);
        } else {
            already += 1;
        }
    }
    check_change_count(to_add.len(), max_changes)?;

    let written = if apply {
        write_all(&to_add, |entry| {
            damsel_project::put_annotation(
                store,
                &function_object(entry.address),
                entry.kind,
                &entry.value,
                &entry.actor,
            )
            .map(|_| ())
            .map_err(|error| map_store_error(error).to_string())
        })?
    } else {
        0
    };

    if output_settings.format == output::OutputFormat::Json {
        println!(
            "{}",
            project_json(json!({
                "command": "annotate",
                "action": "import",
                "dry_run": !apply,
                "read": read,
                "to_add": to_add.len(),
                "already_present": already,
                "skipped": skipped_json(&skipped),
                "written": written,
                "max_changes": max_changes,
                "rows": to_add.iter().map(|entry| json!({
                    "line": entry.line,
                    "address": hex(entry.address),
                    "kind": entry.kind.as_str(),
                    "value": entry.value,
                    "actor": entry.actor,
                })).collect::<Vec<_>>(),
            }))
        );
    } else {
        println!(
            "import: {read} annotations read, {} to add, {already} already present, {} skipped",
            to_add.len(),
            skipped.len()
        );
        print_skipped(&skipped);
        if apply {
            println!("written: {written} annotations");
        } else {
            println!(
                "dry run: nothing written; run again with --apply to write {} annotations",
                to_add.len()
            );
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// import-symbols
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum SymbolFormat {
    Csv,
    Idc,
}

#[derive(Debug, Args)]
#[group(id = "ImportSymbols")]
#[command(
    about = "Rename functions from a symbol list of another tool (CSV or IDC)",
    long_about = "Rename functions from a symbol list of another tool.\n\n--from csv: rows of `address,name`, an optional header line (`address,name`), addresses in hex (0x1f00) or decimal, fields in double quotes when they hold a comma (a quote inside is written twice).\n--from idc: the lines `MakeName(0x1f00, \"name\");` and `set_name(0x1f00, \"name\", flags);`, with optional spaces, single or double quotes, and backslash escapes (\\\\ \\\" \\' \\n \\t \\r \\xHH). Every other line is counted as ignored.\n\nA row whose address is the start of a function becomes a rename of that function. Any other row is reported as skipped (the first 20 are listed) and creates nothing. A name that the function already has is counted as unchanged. The command refuses, before it writes, a malformed CSV row, one address with two names, and two functions that would get one name. Nothing is written unless --apply is passed; the last line of a dry run says so.\n\nLimits: an input file is at most 64 MiB, a line at most 64 KiB (65536 bytes), a name, comment, tag or actor at most 4096 bytes; a change set is at most --max-changes (default 10000, at most 1000000). Over a limit the command stops before it writes anything."
)]
pub(crate) struct ImportSymbolsArgs {
    #[arg(help = "Project directory or analyzed binary")]
    pub(crate) project: PathBuf,
    #[arg(help = "The symbol file")]
    pub(crate) file: PathBuf,
    #[arg(long = "from", value_enum, help = "Format of the symbol file")]
    pub(crate) from: SymbolFormat,
    #[arg(long, help = "Write the renames (without it nothing is written)")]
    pub(crate) apply: bool,
    #[arg(
        long,
        value_name = "N",
        default_value_t = DEFAULT_MAX_CHANGES,
        value_parser = parse_max_changes,
        help = "Refuse a change of more than N renames (1 to 1000000)"
    )]
    pub(crate) max_changes: usize,
}

struct SymbolRow {
    line: usize,
    address: u64,
    name: String,
}

/// The fields of one CSV line; a field in double quotes may hold commas
/// and `""` for a quote. Unquoted fields lose their outer blanks.
fn csv_fields(line: &str) -> Result<Vec<String>, &'static str> {
    let mut fields = Vec::new();
    let mut chars = line.chars().peekable();
    loop {
        while matches!(chars.peek(), Some(' ' | '\t')) {
            chars.next();
        }
        if chars.peek() == Some(&'"') {
            chars.next();
            let mut field = String::new();
            loop {
                match chars.next() {
                    None => return Err("a quoted field is not closed"),
                    Some('"') => {
                        if chars.peek() == Some(&'"') {
                            chars.next();
                            field.push('"');
                        } else {
                            break;
                        }
                    }
                    Some(ch) => field.push(ch),
                }
            }
            while matches!(chars.peek(), Some(' ' | '\t')) {
                chars.next();
            }
            fields.push(field);
            match chars.next() {
                None => return Ok(fields),
                Some(',') => {}
                Some(_) => return Err("text after the closing quote of a field"),
            }
        } else {
            let mut field = String::new();
            loop {
                match chars.next() {
                    None => {
                        fields.push(field.trim_end().to_string());
                        return Ok(fields);
                    }
                    Some(',') => {
                        fields.push(field.trim_end().to_string());
                        break;
                    }
                    Some('"') => return Err("a quote inside an unquoted field"),
                    Some(ch) => field.push(ch),
                }
            }
        }
    }
}

/// `(address, name)` of one IDC line of the form
/// `MakeName(0xADDR, "name");` or `set_name(0xADDR, "name", ...);`.
fn idc_line(line: &str) -> Option<(u64, String)> {
    let text = line.trim();
    let (rest, is_set_name) = match text.strip_prefix("MakeName") {
        Some(rest) => (rest, false),
        None => (text.strip_prefix("set_name")?, true),
    };
    let rest = rest.trim_start().strip_prefix('(')?.trim_start();
    let rest = rest
        .strip_prefix("0x")
        .or_else(|| rest.strip_prefix("0X"))?;
    let digits = rest
        .find(|ch: char| !ch.is_ascii_hexdigit())
        .unwrap_or(rest.len());
    if digits == 0 {
        return None;
    }
    let address = u64::from_str_radix(&rest[..digits], 16).ok()?;
    let rest = rest[digits..].trim_start().strip_prefix(',')?.trim_start();
    let mut chars = rest.char_indices();
    let (_, quote) = chars.next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut name = String::new();
    let end = loop {
        let (index, ch) = chars.next()?;
        if ch == quote {
            break index + 1;
        }
        if ch != '\\' {
            name.push(ch);
            continue;
        }
        match chars.next()?.1 {
            '\\' => name.push('\\'),
            '"' => name.push('"'),
            '\'' => name.push('\''),
            'n' => name.push('\n'),
            't' => name.push('\t'),
            'r' => name.push('\r'),
            'x' => {
                let high = chars.next()?.1.to_digit(16)?;
                let low = chars.next()?.1.to_digit(16)?;
                let code = high * 16 + low;
                if code > 0x7f {
                    return None;
                }
                name.push(char::from_u32(code)?);
            }
            _ => return None,
        }
    };
    let rest = rest[end..].trim_start();
    let tail = if is_set_name {
        match rest.strip_prefix(',') {
            Some(after) => &after[after.rfind(')')? + 1..],
            None => rest.strip_prefix(')')?,
        }
    } else {
        rest.strip_prefix(')')?
    };
    let tail = tail.trim();
    (tail.is_empty() || tail == ";").then_some((address, name))
}

/// Check a name of a symbol file; `None` when it is fine.
fn symbol_name_error(line: usize, name: &str) -> Result<(), CliRunError> {
    if name.len() > MAX_VALUE_BYTES {
        return Err(limit_error(format!(
            "line {line}: a name is longer than {MAX_VALUE_BYTES} bytes"
        )));
    }
    if let Some(problem) = name_problem(name) {
        return Err(bad_line(line, format!("the name {problem}")));
    }
    Ok(())
}

/// The rows of a CSV file, and the number of rows read.
fn read_csv(file: &Path) -> Result<Vec<SymbolRow>, CliRunError> {
    let mut rows = Vec::new();
    for_each_line(file, |number, bytes| {
        let text = std::str::from_utf8(bytes).map_err(|_| bad_line(number, "not valid UTF-8"))?;
        let text = if number == 1 {
            text.strip_prefix('\u{feff}').unwrap_or(text)
        } else {
            text
        };
        if text.trim().is_empty() {
            return Ok(());
        }
        let fields = csv_fields(text).map_err(|reason| bad_line(number, reason))?;
        if fields.len() != 2 {
            return Err(bad_line(
                number,
                format!("expected `address,name`, found {} fields", fields.len()),
            ));
        }
        if number == 1 && fields[0].eq_ignore_ascii_case("address") {
            return Ok(());
        }
        let address = parse_number(&fields[0]).ok_or_else(|| {
            bad_line(
                number,
                format!("`{}` is not an address", line_text(&fields[0])),
            )
        })?;
        symbol_name_error(number, &fields[1])?;
        rows.push(SymbolRow {
            line: number,
            address,
            name: fields[1].clone(),
        });
        Ok(())
    })?;
    Ok(rows)
}

/// The rows of an IDC file, and the number of lines that are neither form.
fn read_idc(file: &Path) -> Result<(Vec<SymbolRow>, usize), CliRunError> {
    let mut rows = Vec::new();
    let mut ignored = 0usize;
    for_each_line(file, |number, bytes| {
        let parsed = std::str::from_utf8(bytes).ok().and_then(idc_line);
        match parsed {
            Some((address, name)) if name_problem(&name).is_none() => {
                symbol_name_error(number, &name)?;
                rows.push(SymbolRow {
                    line: number,
                    address,
                    name,
                });
            }
            _ => ignored += 1,
        }
        Ok(())
    })?;
    Ok((rows, ignored))
}

struct Rename {
    line: usize,
    address: u64,
    old: Option<String>,
    new: String,
}

pub(crate) fn handle_import_symbols(
    args: ImportSymbolsArgs,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let mut store = open_annotation_store(&args.project)?;
    let (rows, ignored) = match args.from {
        SymbolFormat::Csv => (read_csv(&args.file)?, 0),
        SymbolFormat::Idc => read_idc(&args.file)?,
    };

    // One name for one address: a second row for it must agree.
    let mut first_name: BTreeMap<u64, (usize, &str)> = BTreeMap::new();
    let mut duplicates = 0usize;
    let mut distinct: Vec<&SymbolRow> = Vec::new();
    for row in &rows {
        match first_name.get(&row.address) {
            None => {
                first_name.insert(row.address, (row.line, &row.name));
                distinct.push(row);
            }
            Some(&(_, name)) if name == row.name => duplicates += 1,
            Some(&(first_line, name)) => {
                return Err(bad_line(
                    row.line,
                    format!(
                        "{} has two names: `{}` (line {first_line}) and `{}`",
                        hex(row.address),
                        line_text(name),
                        line_text(&row.name)
                    ),
                ));
            }
        }
    }

    let summaries = damsel_project::function_summaries(&store).map_err(map_store_error)?;
    let mut current: BTreeMap<u64, Option<&str>> = BTreeMap::new();
    for summary in &summaries {
        current
            .entry(summary.address)
            .or_insert(summary.name.as_deref());
    }
    let mut renames: Vec<Rename> = Vec::new();
    let mut skipped: Vec<Skipped> = Vec::new();
    let mut unchanged = 0usize;
    for row in distinct {
        match current.get(&row.address) {
            None => skipped.push(Skipped {
                line: row.line,
                address: row.address,
                reason: format!("{} is not the start of a function", hex(row.address)),
            }),
            Some(old) if *old == Some(row.name.as_str()) => unchanged += 1,
            Some(old) => renames.push(Rename {
                line: row.line,
                address: row.address,
                old: old.map(str::to_string),
                new: row.name.clone(),
            }),
        }
    }
    check_change_count(renames.len(), args.max_changes)?;
    let labels: Vec<String> = renames
        .iter()
        .map(|rename| {
            rename
                .old
                .clone()
                .unwrap_or_else(|| format!("sub_{:x}", rename.address))
        })
        .collect();
    let names: Vec<(u64, &str, &str)> = renames
        .iter()
        .zip(&labels)
        .map(|(rename, label)| (rename.address, label.as_str(), rename.new.as_str()))
        .collect();
    check_unique_names(&names)?;

    let actor = annotation_actor();
    let written = if args.apply {
        write_all(&renames, |rename| {
            damsel_project::put_annotation(
                &mut store,
                &function_object(rename.address),
                AnnotationKind::Rename,
                &rename.new,
                &actor,
            )
            .map(|_| ())
            .map_err(|error| map_store_error(error).to_string())
        })?
    } else {
        0
    };

    let format_name = match args.from {
        SymbolFormat::Csv => "csv",
        SymbolFormat::Idc => "idc",
    };
    if output_settings.format == output::OutputFormat::Json {
        println!(
            "{}",
            project_json(json!({
                "command": "import-symbols",
                "format": format_name,
                "dry_run": !args.apply,
                "read": rows.len(),
                "renames": renames.len(),
                "unchanged": unchanged,
                "duplicates": duplicates,
                "ignored": ignored,
                "skipped": skipped_json(&skipped),
                "written": written,
                "max_changes": args.max_changes,
                "rows": renames.iter().map(|rename| json!({
                    "line": rename.line,
                    "address": hex(rename.address),
                    "old": rename.old,
                    "new": rename.new,
                })).collect::<Vec<_>>(),
            }))
        );
    } else {
        for (rename, label) in renames.iter().zip(&labels) {
            println!("  {} -> {}", line_text(label), line_text(&rename.new));
        }
        let mut summary = format!(
            "import-symbols: {} rows read, {} renames, {unchanged} unchanged, {} skipped",
            rows.len(),
            renames.len(),
            skipped.len()
        );
        if args.from == SymbolFormat::Idc {
            summary.push_str(&format!(", {ignored} ignored"));
        }
        if duplicates > 0 {
            summary.push_str(&format!(", {duplicates} repeated"));
        }
        println!("{summary}");
        print_skipped(&skipped);
        if args.apply {
            println!("written: {written} annotations");
        } else {
            println!(
                "dry run: nothing written; run again with --apply to write {} renames",
                renames.len()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_hex_with_a_prefix_or_decimal() {
        assert_eq!(parse_number("0x10"), Some(16));
        assert_eq!(parse_number(" 0X10 "), Some(16));
        assert_eq!(parse_number("16"), Some(16));
        assert_eq!(parse_number("10h"), None);
        assert_eq!(parse_number("-1"), None);
        assert_eq!(parse_number(""), None);
        assert_eq!(parse_number("0x"), None);
        assert_eq!(parse_number("0x1ffffffffffffffff"), None);
    }

    #[test]
    fn csv_fields_follow_the_quoting_rules() {
        assert_eq!(csv_fields("a,b").unwrap(), vec!["a", "b"]);
        assert_eq!(csv_fields(" a , b ").unwrap(), vec!["a", "b"]);
        assert_eq!(csv_fields("\"a,b\",c").unwrap(), vec!["a,b", "c"]);
        assert_eq!(csv_fields("\"a\"\"b\" , c").unwrap(), vec!["a\"b", "c"]);
        assert_eq!(csv_fields("\" a \",c").unwrap(), vec![" a ", "c"]);
        assert_eq!(csv_fields("a,").unwrap(), vec!["a", ""]);
        assert_eq!(csv_fields("").unwrap(), vec![""]);
        assert!(csv_fields("\"a").is_err());
        assert!(csv_fields("\"a\"b,c").is_err());
        assert!(csv_fields("a\"b,c").is_err());
    }

    #[test]
    fn idc_lines_of_the_two_forms_are_read() {
        let ok = |line: &str| idc_line(line);
        assert_eq!(ok("MakeName(0x10, \"a\");"), Some((16, "a".into())));
        assert_eq!(ok("  MakeName ( 0X1F , 'b' ) ; "), Some((31, "b".into())));
        assert_eq!(ok("MakeName(0x10,\"a\")"), Some((16, "a".into())));
        assert_eq!(
            ok("set_name(0x10, \"a\", SN_NOWARN | SN_CHECK);"),
            Some((16, "a".into()))
        );
        assert_eq!(ok("set_name(0x10, \"a\");"), Some((16, "a".into())));
        assert_eq!(
            ok(r#"MakeName(0x10, "a\"b\\c\x41\n");"#),
            Some((16, "a\"b\\cA\n".into()))
        );
        assert_eq!(ok("MakeName(0x10, 'it\\'s');"), Some((16, "it's".into())));
    }

    #[test]
    fn idc_lines_of_any_other_form_are_not_read() {
        for line in [
            "",
            "MakeName",
            "MakeName(",
            "MakeName(16, \"a\");",
            "MakeName(0x, \"a\");",
            "MakeName(0x10 \"a\");",
            "MakeName(0x10, a);",
            "MakeName(0x10, \"a);",
            "MakeName(0x10, \"a\", 1);",
            "MakeName(0x10, \"a\"); x",
            "MakeName(0x10, \"a\\q\");",
            "MakeName(0x10, \"a\\x4\");",
            "MakeName(0x10, \"a\\x80\");",
            "MakeName(0x1ffffffffffffffff, \"a\");",
            "set_name(0x10, \"a\", 1;",
            "// MakeName(0x10, \"a\");",
            "makename(0x10, \"a\");",
        ] {
            assert_eq!(idc_line(line), None, "{line:?}");
        }
    }

    /// A small generator with a fixed seed.
    struct Xorshift(u64);

    impl Xorshift {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    #[test]
    fn the_readers_take_any_bytes_without_a_panic() {
        const PIECES: [&str; 14] = [
            "MakeName(",
            "set_name(",
            "0x",
            "0X1f",
            "\"",
            "'",
            "\\",
            "\\x",
            ",",
            ")",
            ";",
            " ",
            "\u{e9}",
            "\n",
        ];
        let mut random = Xorshift(0x9e37_79b9_7f4a_7c15);
        for round in 0..20_000 {
            let mut bytes: Vec<u8> = Vec::new();
            for _ in 0..(random.next() % 24) {
                match random.next() % 3 {
                    0 => bytes.extend_from_slice(
                        PIECES[(random.next() % PIECES.len() as u64) as usize].as_bytes(),
                    ),
                    1 => bytes.push(random.next() as u8),
                    _ => bytes.extend_from_slice(b"MakeName(0x10, \"ok\");"),
                }
            }
            if let Ok(text) = std::str::from_utf8(&bytes) {
                let _ = idc_line(text);
                let _ = csv_fields(text);
                let _ = parse_number(text);
            }
            let _ = parse_entry(round, &bytes);
        }
    }

    #[test]
    fn an_import_line_needs_every_member_and_ignores_the_others() {
        let entry = parse_entry(
            3,
            br#"{"address":"0x10","kind":"tag","value":"v","actor":"a","source":2,"more":{}}"#,
        )
        .unwrap();
        assert_eq!(
            (entry.line, entry.address, entry.value.as_str()),
            (3, 16, "v")
        );
        for line in [
            &br#"[]"#[..],
            br#"3"#,
            br#"{"kind":"tag","value":"v","actor":"a"}"#,
            br#"{"address":"0x10","value":"v","actor":"a"}"#,
            br#"{"address":16,"kind":"tag","value":"v","actor":"a"}"#,
            br#"{"address":"0x10","kind":"mark","value":"v","actor":"a"}"#,
        ] {
            let error = parse_entry(7, line).err().expect("refused");
            assert!(error.message.starts_with("line 7:"), "{}", error.message);
        }
    }
}
