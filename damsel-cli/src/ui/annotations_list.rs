//! `GET /api/images/{id}/annotations` (WEB-F39): the renames, comments and
//! tags of the bound project as the annotations panel lists them, a page at
//! a time, filtered and sorted by address, each with the function that holds
//! it.
//!
//! ```json
//! { "annotations": [{ "object": "function:0x1000004b8", "address": "0x1000004b8",
//!                     "kind": "comment", "value": "parses the arguments",
//!                     "actor": "ui", "deletable": true,
//!                     "functionAddress": "0x1000004b8", "functionName": "_main",
//!                     "symbolName": "_main" }],
//!   "total": 1, "offset": 0, "limit": 100 }
//! ```
//!
//! Annotations live in the project, not in the image: the route is the
//! image's only so that it is checked like the image routes (the image must
//! be stored, and a file opened by path must still be that file). Only the
//! image of the project the server is bound to has annotations; any other
//! image is a 404 `annotations_need_project`.
//!
//! The server answers one request at a time, so the work is kept off the
//! request. The sorted rows with their holders are built once per state of
//! the project and kept ([`LISTING`]); a request after that filters the kept
//! rows and answers a page of at most [`MAX_LIMIT`], or every match for
//! `limit=all` (an export reads the list in one request). The state is the
//! key of the project's navigation index, which moves with every write to
//! the annotations; a project without a fresh index is read on every request.
//! At most [`MAX_ANNOTATIONS`] are kept, by object; `truncated` says so.
//! The holders come from one sorted table of the function starts, a binary
//! search for each note and one lookup for each distinct function.
//!
//! `q` keeps the annotations whose text, function name, symbol name or
//! address contains it without regard to case; `kind` keeps one kind;
//! `object` keeps the annotations of one object exactly (`function:0x..`).
//! Memory: a project lists at most 200,000 annotations (`truncated` says
//! when it holds more), counted in notes, not bytes; `limit=all`, the
//! export, also stops at 64 MiB of annotation text and says `truncated`, so
//! an export is never larger than that plus its framing.
//! `deletable` is true for what the server's own actor wrote that the add
//! route writes again exactly (the panel's undo of a delete is that route);
//! any other row says why in `blocked`.

use super::imports::{DEFAULT_LIMIT, MAX_LIMIT, paging_value};
use super::{
    ApiError, AppState, annotation_actor, canonical_address, check_annotation_value, lookup_image,
    project_store, store_failure,
};
use crate::CliRunError;
use axum::Json;
use axum::extract::{Path, Query, State};
use damsel_project::{AnnotationKind, FunctionBounds, FunctionLookup, StoreHandle};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// The most annotations of a project one listing keeps. A project that
/// holds more lists the first of them by object, and says so.
const MAX_ANNOTATIONS: usize = 200_000;

/// The most bytes of annotation text one `limit=all` answer holds: an
/// export of a project of 200,000 notes of 4096 bytes would otherwise be
/// 800 MB of text in memory, in the answer and in the browser. The answer
/// stops before the note that would pass it and says `truncated`.
const MAX_EXPORT_BYTES: usize = 64 * 1024 * 1024;

/// The cap, or in a debug build the one `DAMSEL_DEBUG_UI_ANNOTATIONS_CAP`
/// names: a hook for the tests, which cannot write 200,000 notes. Release
/// builds do not read the environment.
fn max_annotations() -> usize {
    debug_override("DAMSEL_DEBUG_UI_ANNOTATIONS_CAP").unwrap_or(MAX_ANNOTATIONS)
}

/// The byte budget of an export, or the debug build's
/// `DAMSEL_DEBUG_UI_ANNOTATIONS_BYTES`.
fn max_export_bytes() -> usize {
    debug_override("DAMSEL_DEBUG_UI_ANNOTATIONS_BYTES").unwrap_or(MAX_EXPORT_BYTES)
}

/// A positive number a debug build reads from the environment variable.
#[cfg(debug_assertions)]
fn debug_override(name: &str) -> Option<usize> {
    std::env::var(name)
        .ok()
        .and_then(|text| text.parse::<usize>().ok())
        .filter(|value| *value > 0)
}

#[cfg(not(debug_assertions))]
fn debug_override(_name: &str) -> Option<usize> {
    None
}

/// One annotation as the page lists it.
struct Row {
    object: String,
    /// The address the object names, if it names one.
    address: Option<u64>,
    kind: AnnotationKind,
    value: String,
    actor: String,
    function: Option<Holder>,
    /// Why the add route would not write this note again, if it would not.
    unwritable: Option<String>,
    /// What `q` looks in, lower case.
    search: String,
}

/// The function that holds an address.
#[derive(Clone)]
struct Holder {
    address: u64,
    name: Option<String>,
    symbol_name: Option<String>,
    /// The end of the code of the function, where the project knows it.
    end: Option<u64>,
}

fn hex(address: u64) -> String {
    format!("{address:#x}")
}

impl Row {
    fn to_json(&self, own_actor: &str) -> serde_json::Value {
        let blocked = if self.actor != own_actor {
            Some(format!(
                "written by {}; this page deletes only what it wrote (as {own_actor})",
                self.actor
            ))
        } else {
            self.unwritable.clone()
        };
        json!({
            "object": self.object,
            "address": self.address.map(hex),
            "kind": self.kind.as_str(),
            "value": self.value,
            "actor": self.actor,
            "deletable": blocked.is_none(),
            "blocked": blocked,
            "functionAddress": self.function.as_ref().map(|holder| hex(holder.address)),
            "functionName": self.function.as_ref().and_then(|holder| holder.name.as_deref()),
            "symbolName": self.function.as_ref().and_then(|holder| holder.symbol_name.as_deref()),
        })
    }

    /// Whether the lower-case `needle` is in the text, the name of the
    /// function, its symbol name or an address of the row.
    fn matches(&self, needle: &str) -> bool {
        self.search.contains(needle)
    }
}

/// The address an object names: `function:0x..` with the address spelled
/// as the server writes it. No other object, no other spelling.
fn object_address(kind: &str, key: &str) -> Option<u64> {
    if kind == "function" {
        canonical_address(key)
    } else {
        None
    }
}

/// Why the add route would not write a note again, or None when it would:
/// it must be at the start of a function the project knows, and the text
/// must be one the route accepts (the route's own check).
fn unwritable(
    address: Option<u64>,
    starts: &[u64],
    kind: AnnotationKind,
    value: &str,
) -> Option<String> {
    let Some(address) = address else {
        return Some("it names no function address, so it cannot be written again".to_string());
    };
    if starts.binary_search(&address).is_err() {
        return Some(
            "it is not at the start of a function, and a deleted note is written again only \
             at a function start"
                .to_string(),
        );
    }
    check_annotation_value(kind, value).err().map(|_| {
        "its text is one this page does not write (1 to 4096 bytes of visible text with no \
         white space around it), so it could not be written again"
            .to_string()
    })
}

/// The sorted starts of the functions of the project, of any source.
fn function_starts(store: &StoreHandle, nav: Option<&damsel_project::nav::Nav>) -> Result<Vec<u64>, ApiError> {
    let mut starts: Vec<u64> = match nav {
        Some(nav) => nav
            .scan_functions(0..=u64::MAX, usize::MAX, |_| true)
            .map_err(store_failure)?
            .into_iter()
            .map(|row| row.address)
            .collect(),
        None => damsel_project::function_summaries(store)
            .map_err(store_failure)?
            .into_iter()
            .map(|summary| summary.address)
            .collect(),
    };
    starts.sort_unstable();
    starts.dedup();
    Ok(starts)
}

/// The function that starts at `start`, with the end of its code where the
/// seeds or a stored bound say it.
fn holder_at(lookup: &FunctionLookup<'_>, start: u64) -> Result<Option<Holder>, ApiError> {
    let Some(found) = lookup.at_or_before(start).map_err(store_failure)? else {
        return Ok(None);
    };
    let seeded = lookup.seed_extent_end(found.address).map_err(store_failure)?;
    let bound = lookup
        .entry_at(found.address)
        .map_err(store_failure)?
        .and_then(|entry| entry.bound)
        .and_then(|payload| FunctionBounds::parse_payload(&payload))
        .map(|(_, end)| end);
    Ok(Some(Holder {
        address: found.address,
        name: found.name,
        symbol_name: found.symbol_name,
        end: seeded.into_iter().chain(bound).max(),
    }))
}

/// The annotations of the project, sorted by address (an object with none
/// last), then by kind and text, with the function that holds each. The
/// second value is true when the project holds more than were kept.
fn read_rows(
    store: &StoreHandle,
    nav: Option<&damsel_project::nav::Nav>,
) -> Result<(Vec<Row>, bool), ApiError> {
    let cap = max_annotations();
    let records = damsel_project::list_annotations(store).map_err(store_failure)?;
    let truncated = records.len() > cap;
    let starts = function_starts(store, nav)?;
    let lookup = FunctionLookup::open(store).map_err(store_failure)?;
    let mut holders: HashMap<u64, Option<Holder>> = HashMap::new();
    let mut rows = Vec::with_capacity(records.len().min(cap));
    for record in records.into_iter().take(cap) {
        let address = object_address(record.object_id.kind(), record.object_id.key());
        let start = address.and_then(|address| {
            starts
                .partition_point(|start| *start <= address)
                .checked_sub(1)
                .map(|index| starts[index])
        });
        let function = match start {
            Some(start) => {
                if let std::collections::hash_map::Entry::Vacant(slot) = holders.entry(start) {
                    slot.insert(holder_at(&lookup, start)?);
                }
                holders[&start]
                    .clone()
                    // An address past the end of the function before it is
                    // in none, where the project knows where it ends.
                    .filter(|holder| {
                        address.is_none_or(|address| holder.end.is_none_or(|end| address < end))
                    })
            }
            None => None,
        };
        let mut search = vec![record.value.to_lowercase()];
        search.extend(address.map(hex));
        if let Some(holder) = &function {
            search.extend(holder.name.as_deref().map(str::to_lowercase));
            search.extend(holder.symbol_name.as_deref().map(str::to_lowercase));
            search.push(hex(holder.address));
        }
        rows.push(Row {
            object: record.object_id.as_str().to_string(),
            address,
            kind: record.kind,
            unwritable: unwritable(address, &starts, record.kind, &record.value),
            value: record.value,
            actor: record.actor,
            function,
            search: search.join("\u{0}"),
        });
    }
    rows.sort_by(|left, right| {
        // `None` sorts first as an `Option`; objects without an address go
        // last.
        let place = |row: &Row| (row.address.is_none(), row.address);
        place(left)
            .cmp(&place(right))
            .then_with(|| left.kind.as_str().cmp(right.kind.as_str()))
            .then_with(|| left.value.cmp(&right.value))
            .then_with(|| left.actor.cmp(&right.actor))
    });
    Ok((rows, truncated))
}

/// The rows kept for one state of one project.
struct Listing {
    project: String,
    key: String,
    rows: Arc<Vec<Row>>,
    truncated: bool,
}

/// The listing of the project last asked for.
static LISTING: Mutex<Option<Listing>> = Mutex::new(None);

/// The rows of the project, from the kept listing while the project is in
/// the state it was built for. The state is the key of the navigation
/// index, which every write to the annotations moves; a project without a
/// fresh index has no key, and its rows are built every time.
fn listing(project_id: &str) -> Result<(Arc<Vec<Row>>, bool), ApiError> {
    let store = project_store(project_id)?;
    let nav = damsel_project::nav::open_fresh(&store)
        .ok()
        .and_then(Result::ok);
    let key = nav.as_ref().and_then(|nav| nav.state_key().ok());
    let mut kept = LISTING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let (Some(key), Some(listing)) = (&key, kept.as_ref())
        && listing.project == project_id
        && &listing.key == key
    {
        return Ok((Arc::clone(&listing.rows), listing.truncated));
    }
    let (rows, truncated) = read_rows(&store, nav.as_ref())?;
    let rows = Arc::new(rows);
    *kept = key.map(|key| Listing {
        project: project_id.to_string(),
        key,
        rows: Arc::clone(&rows),
        truncated,
    });
    Ok((rows, truncated))
}

/// GET /api/images/{id}/annotations?q=&kind=&object=&offset=&limit=
pub(super) async fn image_annotations(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let _stored = lookup_image(&state, &image_id)?;
    let offset = paging_value(&query, "offset")?.unwrap_or(0);
    // `limit=all`: every match, for an export.
    let all = query.get("limit").map(String::as_str) == Some("all");
    let limit = if all {
        usize::MAX
    } else {
        paging_value(&query, "limit")?
            .unwrap_or(DEFAULT_LIMIT)
            .clamp(1, MAX_LIMIT)
    };
    let kind = match query.get("kind").map(String::as_str) {
        None | Some("") => None,
        Some(text) => Some(AnnotationKind::from_str(text).ok_or_else(|| {
            ApiError::from(CliRunError::invalid_args(
                "`kind` must be rename, comment or tag",
            ))
        })?),
    };
    let object = query.get("object").map(String::as_str).filter(|text| !text.is_empty());
    let needle = query
        .get("q")
        .map_or_else(String::new, |text| text.trim().to_lowercase());
    // The project the server is bound to, if this is its image.
    let project_id = (state.project["image"]["imageId"].as_str() == Some(image_id.as_str()))
        .then(|| state.project["id"].as_str())
        .flatten()
        .ok_or_else(|| {
            ApiError::not_found(
                "annotations_need_project",
                "annotations are kept in a project; start the server with --project",
            )
        })?;
    let (rows, truncated) = listing(project_id)?;
    let own = annotation_actor();
    let budget = max_export_bytes();
    let mut bytes = 0usize;
    let mut cut = false;
    let mut total = 0usize;
    let mut page = Vec::new();
    for row in rows
        .iter()
        .filter(|row| kind.is_none_or(|kind| row.kind == kind))
        .filter(|row| object.is_none_or(|object| row.object == object))
        .filter(|row| needle.is_empty() || row.matches(&needle))
    {
        if total >= offset && page.len() < limit && !cut {
            if all && bytes + row.value.len() > budget {
                cut = true;
            } else {
                bytes += row.value.len();
                page.push(row.to_json(&own));
            }
        }
        total += 1;
    }
    Ok(Json(json!({
        "annotations": page,
        "total": total,
        "offset": offset,
        "limit": if all { json!("all") } else { json!(limit) },
        "truncated": truncated || cut,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(address: Option<u64>, kind: AnnotationKind, value: &str) -> Row {
        Row {
            object: String::new(),
            address,
            kind,
            value: value.to_string(),
            actor: "ui".to_string(),
            function: Some(Holder {
                address: 0x1000,
                name: Some("Entry".to_string()),
                symbol_name: Some("_main".to_string()),
                end: Some(0x1100),
            }),
            unwritable: None,
            search: format!("{}\0{}\0entry\0_main\0{:#x}", value.to_lowercase(), "0x1004", 0x1000),
        }
    }

    #[test]
    fn a_row_matches_text_names_and_addresses_in_any_case() {
        let row = row(Some(0x1004), AnnotationKind::Comment, "Parses ARGS");
        for needle in ["args", "entry", "_main", "0x1004", "0x1000"] {
            assert!(row.matches(needle), "{needle}");
        }
        assert!(!row.matches("zzz"));
    }

    #[test]
    fn an_object_names_an_address_only_by_its_hex_key() {
        assert_eq!(object_address("function", "0x1000004b8"), Some(0x1_0000_04b8));
        assert_eq!(object_address("function", "main"), None);
        assert_eq!(object_address("function", "0x"), None);
        assert_eq!(object_address("function", "0x+1"), None);
        assert_eq!(object_address("function", "0x0001000"), None);
        assert_eq!(object_address("function", "0X1000"), None);
        assert_eq!(object_address("section", "0x1000"), None);
    }
}
