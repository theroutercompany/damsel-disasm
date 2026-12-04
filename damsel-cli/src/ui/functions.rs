//! The functions route (`GET /api/projects/{id}/functions`): the functions
//! of a project a page at a time, filtered by name and in address or name
//! order, with the number of functions that match.
//!
//! The answer, whichever way the rows were read:
//!
//! ```json
//! { "functions": [{ "address": "0x..", "name": "_main", "seeds": ["symbol_table"] }],
//!   "count": 1, "total": 87650, "sort": "address", "next": "a.1000004b8.1" }
//! ```
//!
//! `count` is the number of rows in the answer. `total` is the number of
//! rows the listing has end to end for this `name` and `sort`; with
//! `from` and `to` it is the number of rows of the window. It is in the
//! answer of a paged request unless `total=0`, and in the answer of any
//! other request only with `total=1`. `next` is the key to pass as `after`
//! for the page after this one; it is absent on the last page and always
//! for a window and for a request of the old style. `name` is null for a
//! function the analysis could not name.
//!
//! Request parameters (all optional):
//!
//! - `name`: keeps the functions whose name contains the text, as a
//!   substring and case-sensitive. A function without a name never
//!   matches, not even an empty text.
//! - `sort`: `address` (the default; by address, then source) or `name`.
//!   Name order is by the bytes of the name, then address, then source,
//!   as the navigation index orders them, and lists the functions that
//!   have a name only: an unnamed function is a row of the address order
//!   alone, and `total` counts the rows of the order asked for.
//! - `limit`: rows in the page (default 100). Once `after`, `sort` or
//!   `offset` is given, a page is 1 to [`MAX_PAGE`] rows and any other
//!   value is a 400. A request with none of them keeps the limit of the
//!   old route, which has no upper bound and reads a value that is no
//!   number as the default.
//! - `after`: the `next` of the page before, for the same `sort`. The key
//!   is opaque to a client. A key of the other order, or one the route did
//!   not give, is a 400.
//! - `offset`: starts the page at that row of the listing (0 is the
//!   first). It is the way to a page that no key leads to, a jump into the
//!   list; it costs a scan of the index up to the row (about 10 ms for
//!   half a million functions) where a key costs nothing. The page it
//!   answers goes on by its `next`. Not with `after`.
//! - `total`: `0` or `false` leaves `total` out of the answer, for a reader
//!   that has the count already. Under a filter the count is the most of
//!   what a page costs (tens of milliseconds for half a million functions);
//!   `1` or `true`, the default, answers it.
//! - `from` and `to`: the address window of the old route (the functions
//!   that start in it and the one that starts at or before `from`), cut at
//!   `limit`; not with `after`, `sort` or `offset`.
//!
//! A request with none of `sort`, `after`, `offset` and `total` is of the
//! old style, which a reader of the old route (the Mac app asks for a
//! function by `from` and `limit=1`) depends on for its cost: the rows it
//! answers are all it reads and nothing is counted.
//!
//! The navigation index answers when it matches the project (the route
//! never builds or rebuilds it); the facts give the same rows, keys and
//! total without it.

use super::{bad_request, internal_error, open_meta, project_db, unknown_project};
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use damsel_project::nav::{FunctionCursor, FunctionOrder, Nav};
use serde_json::json;
use std::collections::HashMap;
use std::ops::RangeInclusive;

/// The most rows of a page of the paged listing.
pub(super) const MAX_PAGE: usize = 1000;
/// Rows of an answer when the request has no `limit`.
const DEFAULT_LIMIT: usize = 100;

/// One function of the listing, from the index or from the facts.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    address: u64,
    source_id: i64,
    name: Option<String>,
    seeds: Vec<String>,
}

/// The place of a row in a listing: what the page after it is read from.
/// The name is part of it in name order, where rows are ordered by it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    address: u64,
    source_id: i64,
    name: Option<String>,
}

impl Key {
    fn of(row: &Row, order: FunctionOrder) -> Self {
        Self {
            address: row.address,
            source_id: row.source_id,
            name: match order {
                FunctionOrder::Address => None,
                FunctionOrder::Name => row.name.clone(),
            },
        }
    }

    fn cursor(&self) -> FunctionCursor {
        FunctionCursor {
            address: self.address,
            source_id: self.source_id,
        }
    }

    /// `a.<address>.<source>` in address order, `n.<address>.<source>.<name>`
    /// in name order: lower-case hex digits for the address and for the
    /// bytes of the name, so that a name of any characters is a key made
    /// of `[0-9a-f.-]`.
    fn encode(&self, order: FunctionOrder) -> String {
        match order {
            FunctionOrder::Address => format!("a.{:x}.{}", self.address, self.source_id),
            FunctionOrder::Name => format!(
                "n.{:x}.{}.{}",
                self.address,
                self.source_id,
                hex(self.name.as_deref().unwrap_or_default().as_bytes())
            ),
        }
    }

    /// The key `text` spells for `order`, or `None` for anything the route
    /// would not have written.
    fn decode(text: &str, order: FunctionOrder) -> Option<Self> {
        let mut parts = text.split('.');
        let (kind, address, source) = (parts.next()?, parts.next()?, parts.next()?);
        let name = match (order, kind) {
            (FunctionOrder::Address, "a") => None,
            (FunctionOrder::Name, "n") => Some(String::from_utf8(unhex(parts.next()?)?).ok()?),
            _ => return None,
        };
        let key = Self {
            address: u64::from_str_radix(address, 16).ok()?,
            source_id: source.parse().ok()?,
            name,
        };
        // Only the spelling the route writes: one key for one row.
        (key.encode(order) == text).then_some(key)
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() & 1 == 1 || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok())
        .collect()
}

/// Where a page starts.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Start {
    First,
    After(Key),
    Offset(u64),
}

/// What a request asks for.
struct Request {
    order: FunctionOrder,
    filter: Option<String>,
    limit: usize,
    start: Start,
    window: Option<RangeInclusive<u64>>,
    /// Whether the answer counts the rows of the listing.
    count: bool,
    /// A request of the old route's style: none of `sort`, `after`,
    /// `offset` and `total`. It costs what it cost then.
    legacy: bool,
}

impl Request {
    /// The request as the query spells it, or the 400 to answer.
    fn parse(query: &HashMap<String, String>) -> Result<Self, String> {
        let order = match query.get("sort").map(String::as_str) {
            None | Some("address") => FunctionOrder::Address,
            Some("name") => FunctionOrder::Name,
            Some(_) => {
                return Err("invalid `sort`: expected `address` or `name`".to_string());
            }
        };
        let paged = ["sort", "after", "offset"]
            .iter()
            .any(|name| query.contains_key(*name));
        // The old route took a limit it could not read as the default;
        // a paged request is strict about it.
        let limit = match (query.get("limit"), paged) {
            (None, _) => DEFAULT_LIMIT,
            (Some(text), false) => text.parse::<usize>().unwrap_or(DEFAULT_LIMIT),
            (Some(text), true) => match text.parse::<usize>() {
                Ok(limit) if (1..=MAX_PAGE).contains(&limit) => limit,
                Ok(_) => {
                    return Err(format!("invalid `limit`: a page is 1 to {MAX_PAGE} rows"));
                }
                Err(_) => {
                    return Err("invalid `limit`: expected a number of rows".to_string());
                }
            },
        };
        let start = match (query.get("after"), query.get("offset")) {
            (Some(_), Some(_)) => {
                return Err("`after` and `offset` cannot be combined".to_string());
            }
            (Some(text), None) => match Key::decode(text, order) {
                Some(key) => Start::After(key),
                None => {
                    return Err("invalid `after`: not a key of this listing; pass the `next` of the page before, with the same `sort`".to_string());
                }
            },
            (None, Some(text)) => match text.parse::<u64>() {
                Ok(offset) => Start::Offset(offset),
                Err(_) => {
                    return Err("invalid `offset`: expected a row number".to_string());
                }
            },
            (None, None) => Start::First,
        };
        let count = match query.get("total").map(String::as_str) {
            // Only a request of the paged listing counts unasked.
            None => paged,
            Some("1" | "true") => true,
            Some("0" | "false") => false,
            Some(_) => {
                return Err("invalid `total`: expected `0` or `1`".to_string());
            }
        };
        // `from` and `to` ask for the functions of an address window: those
        // that start in it, and the one that starts at or before `from`,
        // which is the function `from` itself is in.
        let window = match (query.get("from"), query.get("to")) {
            (None, None) => None,
            (from, to) => {
                if paged {
                    return Err(
                        "`from` and `to` cannot be combined with `after`, `sort` or `offset`"
                            .to_string(),
                    );
                }
                let parsed = |value: Option<&String>, default: u64| match value {
                    Some(text) => crate::parse_address(text).ok(),
                    None => Some(default),
                };
                let (Some(from), Some(to)) = (parsed(from, 0), parsed(to, u64::MAX)) else {
                    return Err("invalid `from` or `to` address".to_string());
                };
                Some(from..=to)
            }
        };
        Ok(Self {
            order,
            filter: query.get("name").cloned(),
            limit,
            start,
            window,
            count,
            legacy: !paged && !query.contains_key("total"),
        })
    }
}

impl Request {
    /// How many rows are asked of the listing: the rows of the answer for
    /// the old route's requests and for a window, and one more than the
    /// page for the paged listing, so that the caller sees whether a page
    /// follows.
    fn reads(&self) -> usize {
        if self.legacy || self.window.is_some() {
            self.limit
        } else {
            self.limit.saturating_add(1)
        }
    }
}

/// `limit + 1` rows at most, so that the caller sees whether a page
/// follows, and the number of rows of the whole listing (`None` when the
/// request left it out).
type Found = (Vec<Row>, Option<u64>);

pub(super) async fn project_functions(
    State(_state): State<super::AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let db = match project_db(&project_id) {
        Ok(db) => db,
        Err(error) => return error.into_response(),
    };
    let Ok(store) = damsel_project::open_store(&db, damsel_project::Create::Existing, &open_meta())
    else {
        return unknown_project().into_response();
    };
    let request = match Request::parse(&query) {
        Ok(request) => request,
        Err(message) => return bad_request("invalid_args", &message),
    };
    let found = if request.window.is_some() || request.legacy {
        // The old route's requests are read as the old route read them.
        windowed(&store, &request)
    } else {
        // From the navigation index when the project has a fresh one,
        // else from the facts, with the same rows.
        let indexed = match damsel_project::nav::open_fresh(&store) {
            Ok(Ok(nav)) => indexed_page(&nav, &request).ok(),
            Ok(Err(_)) | Err(_) => None,
        };
        match indexed {
            Some(found) => Ok(found),
            None => scanned_page(&store, &request),
        }
    };
    let (mut rows, total) = match found {
        Ok(found) => found,
        Err(_) => return internal_error("store_error", "failed to list functions"),
    };
    // The row after the page tells that another page follows.
    let next = (request.window.is_none() && rows.len() > request.limit)
        .then(|| request.limit.checked_sub(1).and_then(|last| rows.get(last)))
        .flatten()
        .map(|last| Key::of(last, request.order).encode(request.order));
    rows.truncate(request.limit);
    let functions: Vec<_> = rows
        .iter()
        .map(|row| {
            json!({
                "address": format!("{:#x}", row.address),
                "name": row.name,
                "seeds": row.seeds,
            })
        })
        .collect();
    let mut answer = json!({
        "functions": functions,
        "count": functions.len(),
        "sort": match request.order {
            FunctionOrder::Address => "address",
            FunctionOrder::Name => "name",
        },
    });
    if let Some(total) = total {
        answer["total"] = json!(total);
    }
    if let Some(next) = next {
        answer["next"] = json!(next);
    }
    axum::Json(answer).into_response()
}

/// The rows of an address window, at most `limit` of them, and their number
/// when the request asks for it: the route's old answer. Read from the
/// index when there is one. With no window it is the project's first rows.
fn windowed(
    store: &damsel_project::StoreHandle,
    request: &Request,
) -> Result<Found, damsel_project::StoreError> {
    let pattern = request.filter.as_deref();
    let keep = |name: Option<&str>| {
        pattern.is_none_or(|pattern| name.is_some_and(|name| name.contains(pattern)))
    };
    let window = request.window.clone();
    let rows = damsel_project::list_functions(store, window.clone(), request.reads(), keep)?;
    let total = if request.count {
        // Asked for: every row of the window is read, to count it.
        let all = damsel_project::list_functions(store, window, usize::MAX, keep)?;
        Some(all.len() as u64)
    } else {
        None
    };
    let rows: Vec<Row> = rows
        .into_iter()
        .map(|row| Row {
            address: row.address,
            source_id: row.source_id,
            name: row.name,
            seeds: row.seeds,
        })
        .collect();
    Ok((rows, total))
}

/// The page from the navigation index: keyed queries and a count, no scan
/// of all the functions (a position is a scan of the index up to it).
fn indexed_page(nav: &Nav, request: &Request) -> Result<Found, damsel_project::StoreError> {
    let filter = request.filter.as_deref();
    let after = match &request.start {
        Start::First | Start::Offset(0) => None,
        Start::After(key) => Some(key.clone()),
        Start::Offset(at) => {
            // The row before the page, and the page after it.
            match nav.function_position(request.order, filter, at - 1)? {
                Some(position) => Some(Key {
                    address: position.cursor.address,
                    source_id: position.cursor.source_id,
                    name: position.name,
                }),
                None => return Ok((Vec::new(), total_of(nav, request)?)),
            }
        }
    };
    let want = request.reads();
    let page = match request.order {
        FunctionOrder::Address => nav.functions(after.as_ref().map(Key::cursor), filter, want)?,
        FunctionOrder::Name => nav.functions_by_name_containing(
            after
                .as_ref()
                .and_then(|key| Some((key.name.as_deref()?, key.cursor()))),
            filter,
            want,
        )?,
    };
    let rows = page
        .into_iter()
        .map(|function| Row {
            address: function.address,
            source_id: function.source_id,
            name: function.name,
            seeds: function.seeds,
        })
        .collect();
    Ok((rows, total_of(nav, request)?))
}

fn total_of(nav: &Nav, request: &Request) -> Result<Option<u64>, damsel_project::StoreError> {
    if !request.count {
        return Ok(None);
    }
    let filter = request.filter.as_deref();
    Ok(Some(match request.order {
        FunctionOrder::Address => nav.function_count(filter)?,
        FunctionOrder::Name => nav.named_function_count(filter)?,
    }))
}

/// The same page from the facts: every function is read, kept, ordered and
/// cut, which is what the index saves.
fn scanned_page(
    store: &damsel_project::StoreHandle,
    request: &Request,
) -> Result<Found, damsel_project::StoreError> {
    let mut rows: Vec<Row> = damsel_project::function_summaries(store)?
        .into_iter()
        .filter(|function| match (&request.filter, &function.name) {
            (Some(text), name) => name.as_deref().is_some_and(|name| name.contains(text)),
            (None, name) => request.order == FunctionOrder::Address || name.is_some(),
        })
        .map(|function| Row {
            address: function.address,
            source_id: function.source_id,
            name: function.name,
            seeds: function.seeds,
        })
        .collect();
    if request.order == FunctionOrder::Name {
        rows.sort_by(|a, b| {
            (&a.name, a.address, a.source_id).cmp(&(&b.name, b.address, b.source_id))
        });
    }
    let total = request.count.then_some(rows.len() as u64);
    let from = match &request.start {
        Start::First => 0,
        Start::Offset(at) => usize::try_from(*at).map_or(rows.len(), |at| at.min(rows.len())),
        Start::After(key) => rows.partition_point(|row| {
            let here = Key::of(row, request.order);
            match request.order {
                FunctionOrder::Address => {
                    (here.address, here.source_id) <= (key.address, key.source_id)
                }
                FunctionOrder::Name => {
                    (&here.name, here.address, here.source_id)
                        <= (&key.name, key.address, key.source_id)
                }
            }
        }),
    };
    let to = from.saturating_add(request.reads()).min(rows.len());
    Ok((rows[from..to].to_vec(), total))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(query: &str) -> Request {
        let query: HashMap<String, String> = query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| {
                let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
                (name.to_string(), value.to_string())
            })
            .collect();
        Request::parse(&query).expect("a request")
    }

    /// A request with none of `sort`, `after`, `offset` and `total` is the
    /// old route's: it reads the rows it answers and no more, and counts
    /// nothing. The Mac app asks `from=ADDR&limit=1` of a project of
    /// hundreds of thousands of functions, and a filter that keeps a few.
    #[test]
    fn a_request_of_the_old_style_reads_what_it_answers() {
        for (query, rows) in [
            ("limit=5&from=0x0", 5),
            ("limit=1&from=0x1000", 1),
            ("limit=201&from=0x1000", 201),
            ("limit=100&name=lloc", 100),
            ("limit=100", 100),
            ("", DEFAULT_LIMIT),
            ("from=0x10&to=0x20", DEFAULT_LIMIT),
        ] {
            let request = parsed(query);
            assert_eq!(request.reads(), rows, "{query}");
            assert!(!request.count, "{query} counts");
        }
    }

    /// The old route took a `limit` it could not read as the default.
    #[test]
    fn an_old_style_limit_that_is_no_number_is_the_default() {
        for query in ["limit=abc", "limit=-1", "limit=", "limit=1.5&from=0x0"] {
            assert_eq!(parsed(query).limit, DEFAULT_LIMIT, "{query}");
        }
    }

    /// The count is for a request that asks: the paged ones by default,
    /// any other with `total=1`, and a window then counts its own rows.
    #[test]
    fn the_count_is_for_a_request_that_asks() {
        for query in [
            "sort=address",
            "after=a.1.1",
            "offset=3",
            "total=1",
            "total=true&from=0x0",
        ] {
            assert!(parsed(query).count, "{query}");
        }
        for query in ["total=0", "sort=name&total=false", "from=0x0&total=0"] {
            assert!(!parsed(query).count, "{query}");
        }
        // A page of the paged listing reads one row more than it answers.
        assert_eq!(parsed("sort=address&limit=5").reads(), 6);
        // A window with a count reads the rows it answers.
        assert_eq!(parsed("from=0x0&limit=5&total=1").reads(), 5);
    }

    #[test]
    fn a_key_round_trips_for_any_name() {
        for name in [
            "",
            "_main",
            "a.b:c/d e",
            "caf\u{e9}",
            "\u{1f600}\n\0%41&=?#",
        ] {
            let key = Key {
                address: u64::MAX,
                source_id: -3,
                name: Some(name.to_string()),
            };
            let text = key.encode(FunctionOrder::Name);
            assert!(
                text.bytes()
                    .all(|b| b.is_ascii_hexdigit() || b == b'.' || b == b'-' || b == b'n')
            );
            assert_eq!(Key::decode(&text, FunctionOrder::Name), Some(key.clone()));
            // A key is of one order.
            assert_eq!(Key::decode(&text, FunctionOrder::Address), None);
        }
        let key = Key {
            address: 0x1000004b8,
            source_id: 1,
            name: None,
        };
        let text = key.encode(FunctionOrder::Address);
        assert_eq!(text, "a.1000004b8.1");
        assert_eq!(Key::decode(&text, FunctionOrder::Address), Some(key));
        assert_eq!(Key::decode(&text, FunctionOrder::Name), None);
    }

    #[test]
    fn a_text_the_route_does_not_write_is_no_key() {
        for text in [
            "",
            "a",
            "a.1",
            "a.1.1.",
            "a..1",
            "a.1.",
            "a.0x10.1",
            "a.10.+1",
            "a.010.1",
            "a.1.01",
            "a.FF.1",
            "a.10000000000000000.1",
            "a.1.1.extra",
            "x.1.1",
        ] {
            assert_eq!(Key::decode(text, FunctionOrder::Address), None, "{text:?}");
        }
        for text in [
            "n.1.1",
            "n.1.1.6",
            "n.1.1.zz",
            "n.1.1.ff",
            "n.1.1.4A",
            "n.1.1.61.62",
        ] {
            assert_eq!(Key::decode(text, FunctionOrder::Name), None, "{text:?}");
        }
        // Valid UTF-8 in hex is the one thing that is a name.
        assert!(Key::decode("n.1.1.6162", FunctionOrder::Name).is_some());
    }
}
