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
//! The server answers one request at a time, so the work of a request is
//! bounded: one read of the annotations of the project (at most
//! [`MAX_ANNOTATIONS`] are looked at, the same read the project's own list
//! route makes), one lookup of the function per distinct address (kept for
//! the request), and a page of at most [`MAX_LIMIT`] rows. `q` keeps the
//! annotations whose text, function name, symbol name or address contains it
//! without regard to case; `kind` keeps one kind. `deletable` is true for
//! what the server's own actor wrote, which is all the delete route removes.

use super::imports::{DEFAULT_LIMIT, MAX_LIMIT, paging_value};
use super::{ApiError, AppState, annotation_actor, lookup_image, project_store, store_failure};
use crate::CliRunError;
use axum::Json;
use axum::extract::{Path, Query, State};
use damsel_project::{AnnotationKind, FunctionLookup};
use serde_json::json;
use std::collections::HashMap;

/// The most annotations of a project one request looks at. A project that
/// holds more lists the first of them by object, and says so.
const MAX_ANNOTATIONS: usize = 200_000;

/// One annotation as the page lists it.
struct Row {
    object: String,
    /// The address the object names, if it names one.
    address: Option<u64>,
    kind: AnnotationKind,
    value: String,
    actor: String,
    function: Option<Holder>,
}

/// The function that holds an address.
#[derive(Clone)]
struct Holder {
    address: u64,
    name: Option<String>,
    symbol_name: Option<String>,
}

fn hex(address: u64) -> String {
    format!("{address:#x}")
}

impl Row {
    fn to_json(&self, own_actor: &str) -> serde_json::Value {
        json!({
            "object": self.object,
            "address": self.address.map(hex),
            "kind": self.kind.as_str(),
            "value": self.value,
            "actor": self.actor,
            "deletable": self.actor == own_actor,
            "functionAddress": self.function.as_ref().map(|holder| hex(holder.address)),
            "functionName": self.function.as_ref().and_then(|holder| holder.name.as_deref()),
            "symbolName": self.function.as_ref().and_then(|holder| holder.symbol_name.as_deref()),
        })
    }

    /// Whether the lower-case `needle` is in the text, the name of the
    /// function, its symbol name or an address of the row.
    fn matches(&self, needle: &str) -> bool {
        let has = |text: &str| text.to_lowercase().contains(needle);
        has(&self.value)
            || self.address.is_some_and(|address| has(&hex(address)))
            || self.function.as_ref().is_some_and(|holder| {
                holder.name.as_deref().is_some_and(has)
                    || holder.symbol_name.as_deref().is_some_and(has)
                    || has(&hex(holder.address))
            })
    }
}

/// The address an object names: `function:0x..` and the like.
fn object_address(key: &str) -> Option<u64> {
    key.strip_prefix("0x")
        .filter(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .and_then(|digits| u64::from_str_radix(digits, 16).ok())
}

/// The annotations of the project, sorted by address (an object with none
/// last), then by kind and text, with the function that holds each. The
/// second value is true when the project holds more than were looked at.
fn read_rows(project_id: &str) -> Result<(Vec<Row>, bool), ApiError> {
    let store = project_store(project_id)?;
    let records = damsel_project::list_annotations(&store).map_err(store_failure)?;
    let truncated = records.len() > MAX_ANNOTATIONS;
    let lookup = FunctionLookup::open(&store).map_err(store_failure)?;
    let mut holders: HashMap<u64, Option<Holder>> = HashMap::new();
    let mut rows = Vec::new();
    for record in records.into_iter().take(MAX_ANNOTATIONS) {
        let address = object_address(record.object_id.key());
        let function = match address {
            Some(address) => match holders.get(&address) {
                Some(holder) => holder.clone(),
                None => {
                    let holder =
                        lookup
                            .at_or_before(address)
                            .map_err(store_failure)?
                            .map(|found| Holder {
                                address: found.address,
                                name: found.name,
                                symbol_name: found.symbol_name,
                            });
                    holders.insert(address, holder.clone());
                    holder
                }
            },
            None => None,
        };
        rows.push(Row {
            object: record.object_id.as_str().to_string(),
            address,
            kind: record.kind,
            value: record.value,
            actor: record.actor,
            function,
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

/// GET /api/images/{id}/annotations?q=&kind=&offset=&limit=
pub(super) async fn image_annotations(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let _stored = lookup_image(&state, &image_id)?;
    let offset = paging_value(&query, "offset")?.unwrap_or(0);
    let limit = paging_value(&query, "limit")?
        .unwrap_or(DEFAULT_LIMIT)
        .clamp(1, MAX_LIMIT);
    let kind = match query.get("kind").map(String::as_str) {
        None | Some("") => None,
        Some(text) => Some(AnnotationKind::from_str(text).ok_or_else(|| {
            ApiError::from(CliRunError::invalid_args(
                "`kind` must be rename, comment or tag",
            ))
        })?),
    };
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
    let (rows, truncated) = read_rows(project_id)?;
    let matching: Vec<&Row> = rows
        .iter()
        .filter(|row| kind.is_none_or(|kind| row.kind == kind))
        .filter(|row| needle.is_empty() || row.matches(&needle))
        .collect();
    let own = annotation_actor();
    let page: Vec<_> = matching
        .iter()
        .skip(offset)
        .take(limit)
        .map(|row| row.to_json(&own))
        .collect();
    Ok(Json(json!({
        "annotations": page,
        "total": matching.len(),
        "offset": offset,
        "limit": limit,
        "truncated": truncated,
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
            }),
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
        assert_eq!(object_address("0x1000004b8"), Some(0x1_0000_04b8));
        assert_eq!(object_address("main"), None);
        assert_eq!(object_address("0x"), None);
        assert_eq!(object_address("0x+1"), None);
    }
}
