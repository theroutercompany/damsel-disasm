//! The functions route of the `ui` server: `GET /api/projects/{id}/functions`
//! pages the functions of a project by key (`after`) or by position
//! (`offset`), in address or name order, with the number of functions
//! that match the filter.
//!
//! The helpers are those of `ui_coverage.rs` that these tests need.

use reqwest::StatusCode;
use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn fixture(name: &str) -> PathBuf {
    repo_root().join("fixtures/bin").join(name)
}

struct UiServer {
    child: Child,
    base_url: String,
    token: String,
}

impl Drop for UiServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl UiServer {
    fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
            .args(["ui", "--no-open", "--port", "0"])
            .env_remove("DAMSEL_ACTOR")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ui server");
        let stdout = child.stdout.take().expect("stdout pipe");
        let mut stdout = BufReader::new(stdout);
        let mut line = String::new();
        stdout.read_line(&mut line).expect("read ui server line");
        let printed = line.split_whitespace().last().expect("ui server url");
        let (base_url, token) = printed.split_once("/#token=").expect("token in ui url");
        let server = Self {
            child,
            base_url: base_url.to_string(),
            token: token.to_string(),
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !server
            .client()
            .get(&server.base_url)
            .send()
            .is_ok_and(|response| response.status().is_success())
        {
            assert!(Instant::now() < deadline, "ui server did not become ready");
            std::thread::sleep(Duration::from_millis(50));
        }
        server
    }

    /// A client that sends the session token like the real UI clients.
    fn client(&self) -> Client {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "x-damsel-token",
            reqwest::header::HeaderValue::from_str(&self.token).expect("token header"),
        );
        Client::builder()
            .timeout(Duration::from_secs(30))
            .default_headers(headers)
            .build()
            .expect("http client")
    }
}

/// Percent-encode a path for use as a single URL segment.
fn encode_segment(raw: &str) -> String {
    let mut out = String::new();
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// A project analyzed from a fixture into a scratch directory that is
/// removed when the test ends, with the server that reads it.
struct Project {
    root: PathBuf,
    dir: PathBuf,
    server: UiServer,
    client: Client,
    id: String,
}

impl Project {
    fn new(tag: &str, fixture_name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("damsel-ui-functions-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("temp dir");
        let target = root.join(fixture_name);
        std::fs::copy(fixture(fixture_name), &target).expect("copy fixture");
        let status = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
            .arg("analyze")
            .arg(&target)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run analyze");
        assert!(status.success(), "analyze failed for {fixture_name}");
        let dir = PathBuf::from(format!("{}.damsel", target.display()));
        let server = UiServer::spawn();
        let client = server.client();
        Self {
            id: encode_segment(&dir.display().to_string()),
            root,
            dir,
            server,
            client,
        }
    }

    fn url(&self, query: &str) -> String {
        format!(
            "{}/api/projects/{}/functions?{query}",
            self.server.base_url, self.id
        )
    }

    /// The status and the JSON of a request.
    fn ask(&self, query: &str) -> (StatusCode, Value) {
        let response = self.client.get(self.url(query)).send().expect("request");
        let status = response.status();
        (status, response.json().expect("json answer"))
    }

    /// The answer of a request that must succeed.
    fn get(&self, query: &str) -> Value {
        let (status, body) = self.ask(query);
        assert_eq!(status, StatusCode::OK, "{query}: {body}");
        body
    }

    /// Renames the function at `address`.
    fn rename(&self, address: &str, name: &str) {
        let response = self
            .client
            .post(format!(
                "{}/api/projects/{}/annotations",
                self.server.base_url, self.id
            ))
            .json(&json!({ "function": address, "kind": "rename", "value": name }))
            .send()
            .expect("rename request");
        assert!(response.status().is_success(), "rename: {response:?}");
    }

    /// Removes the navigation index, so that the facts answer.
    fn drop_index(&self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(self.dir.join(format!("nav.db{suffix}")));
        }
    }

    /// Every page of the listing, by `after`, `limit` rows at a time.
    fn walk(&self, extra: &str, limit: usize) -> Vec<Value> {
        self.walk_from(extra, limit, None)
    }

    /// The pages after the key `start`, or from the first.
    fn walk_from(&self, extra: &str, limit: usize, start: Option<String>) -> Vec<Value> {
        let mut pages: Vec<Value> = Vec::new();
        let mut after = start;
        loop {
            let mut query = format!("limit={limit}");
            if !extra.is_empty() {
                query = format!("{query}&{extra}");
            }
            if let Some(key) = &after {
                query = format!("{query}&after={}", encode_segment(key));
            }
            let page = self.get(&query);
            let next = page.get("next").map(|key| {
                key.as_str()
                    .unwrap_or_else(|| panic!("`next` is a string: {page}"))
                    .to_string()
            });
            pages.push(page);
            match next {
                Some(key) => after = Some(key),
                None => return pages,
            }
            assert!(pages.len() < 1000, "the walk does not end");
        }
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The `(address, name)` of every row of the answers, in order.
fn rows(pages: &[Value]) -> Vec<(String, Option<String>)> {
    pages
        .iter()
        .flat_map(|page| page["functions"].as_array().expect("functions"))
        .map(|row| {
            (
                row["address"].as_str().expect("address").to_string(),
                row["name"].as_str().map(str::to_string),
            )
        })
        .collect()
}

fn address_value(text: &str) -> u64 {
    u64::from_str_radix(text.strip_prefix("0x").expect("0x prefix"), 16).expect("hex")
}

/// What a listing of `sort` must hold, from an answer that has every row
/// at once: address order, or name order (named functions only, by the
/// bytes of the name, then address).
fn expected(everything: &[(String, Option<String>)], sort: &str) -> Vec<(String, Option<String>)> {
    let mut all: Vec<_> = everything.to_vec();
    if sort == "name" {
        all.retain(|row| row.1.is_some());
        all.sort_by(|a, b| {
            (a.1.as_deref().map(str::as_bytes), address_value(&a.0))
                .cmp(&(b.1.as_deref().map(str::as_bytes), address_value(&b.0)))
        });
    } else {
        all.sort_by_key(|row| address_value(&row.0));
    }
    all
}

/// The function names of an ObjC fixture: a space, brackets, a colon and
/// a plus sign in each, none of them a plain word.
const MANY: &str = "objc-sample";

/// Walking the pages by `after` visits every function once, in order, in
/// both orders; the last page has no `next` and every page the same
/// `total`.
#[test]
fn pages_by_key_visit_every_function_once_in_order() {
    let project = Project::new("walk", MANY);
    let everything = rows(&[project.get("limit=1000")]);
    assert!(everything.len() > 20, "{everything:?}");
    for sort in ["address", "name"] {
        let want = expected(&everything, sort);
        for limit in [1, 4, 7, 100] {
            let pages = project.walk(&format!("sort={sort}"), limit);
            assert_eq!(rows(&pages), want, "sort={sort} limit={limit}");
            let last = pages.len() - 1;
            for (at, page) in pages.iter().enumerate() {
                assert_eq!(page["sort"], sort);
                assert_eq!(page["total"], want.len(), "sort={sort} limit={limit}");
                let count = page["count"].as_u64().expect("count") as usize;
                assert_eq!(count, page["functions"].as_array().unwrap().len());
                assert_eq!(
                    page.get("next").is_none(),
                    at == last,
                    "page {at} of {last}"
                );
                if at < last {
                    assert_eq!(count, limit, "a page before the last is full");
                }
            }
        }
    }
}

/// `total` is the number of rows the same filter lists end to end, in
/// both orders: a substring of the name, as the route has always read it
/// (case-sensitive; an unnamed function never matches).
#[test]
fn total_counts_the_functions_that_match_the_filter() {
    let project = Project::new("total", MANY);
    let everything = rows(&[project.get("limit=1000")]);
    for filter in [
        "Speaker",
        "speaker",
        "[",
        "-[",
        "init",
        "zzz-no-such-name",
        "S",
    ] {
        let want: Vec<_> = everything
            .iter()
            .filter(|row| row.1.as_deref().is_some_and(|name| name.contains(filter)))
            .cloned()
            .collect();
        let query = format!("name={}", encode_segment(filter));
        for sort in ["address", "name"] {
            let pages = project.walk(&format!("{query}&sort={sort}"), 3);
            assert_eq!(rows(&pages), expected(&want, sort), "{filter:?} {sort}");
            assert_eq!(pages[0]["total"], want.len(), "{filter:?} {sort}");
        }
        // An answer that is not paged says the same when it is asked to.
        let all_at_once = project.get(&format!("{query}&limit=1000&total=1"));
        assert_eq!(all_at_once["total"], want.len(), "{filter:?}");
        assert_eq!(all_at_once["count"], want.len(), "{filter:?}");
    }
    // A filter that nothing matches: no rows, no `next`.
    let none = project.get("name=zzz-no-such-name&limit=5&sort=name");
    assert_eq!(none["functions"], json!([]));
    assert_eq!(none["total"], 0);
    assert!(none.get("next").is_none());
}

/// An unnamed function is a row of the address order and no row of the
/// name order, which lists the named functions only; `total` follows.
/// A name with any characters is a key that comes back whole.
#[test]
fn unnamed_functions_are_in_the_address_order_only_and_odd_names_round_trip() {
    let project = Project::new("unnamed", "arm64-stripped");
    let by_address = project.walk("sort=address", 1);
    let everything = rows(&by_address);
    assert_eq!(everything.len(), 4);
    assert_eq!(
        everything.iter().filter(|row| row.1.is_none()).count(),
        1,
        "{everything:?}"
    );
    assert_eq!(by_address[0]["total"], 4);
    let by_name = project.walk("sort=name", 1);
    assert_eq!(rows(&by_name), expected(&everything, "name"));
    assert_eq!(rows(&by_name).len(), 3);
    assert_eq!(by_name[0]["total"], 3);

    // A name with the characters a key is made of, and others.
    let odd = "w\u{e9}.ird:na/me \"q\" %41 &=?#+\u{1f600}";
    let unnamed = everything.iter().find(|row| row.1.is_none()).unwrap();
    project.rename(&unnamed.0, odd);
    let renamed = rows(&project.walk("sort=name", 1));
    assert_eq!(renamed.len(), 4);
    assert!(renamed.contains(&(unnamed.0.clone(), Some(odd.to_string()))));
    assert_eq!(
        renamed,
        expected(
            &everything
                .iter()
                .map(|row| if row.0 == unnamed.0 {
                    (row.0.clone(), Some(odd.to_string()))
                } else {
                    row.clone()
                })
                .collect::<Vec<_>>(),
            "name"
        )
    );
    // The page after the odd name, from the key the page before gave.
    let filtered = project.walk(&format!("sort=name&name={}", encode_segment("q\" %41")), 1);
    assert_eq!(
        rows(&filtered),
        vec![(unnamed.0.clone(), Some(odd.to_string()))]
    );
}

/// The same pages, keys and totals come from the facts when the project
/// has no navigation index, in both orders, with and without a filter,
/// after a rename; the route does not build the index.
#[test]
fn the_answer_without_an_index_is_the_answer_with_one() {
    let project = Project::new("noindex", MANY);
    let everything = rows(&[project.get("limit=1000")]);
    let renamed = &everything[3].0;
    project.rename(renamed, "_renamed_by_the_reader");
    let queries = [
        "sort=address",
        "sort=name",
        "sort=address&name=peaker",
        "sort=name&name=peaker",
        "sort=name&name=e",
        "sort=name&name=r",
        "sort=address&name=",
    ];
    let walk_all = |project: &Project| -> Vec<Vec<Value>> {
        queries.iter().map(|query| project.walk(query, 5)).collect()
    };
    let offsets = [
        "offset=0&limit=5",
        "offset=11&limit=5&sort=name",
        "offset=999&limit=5",
    ];
    let with_offsets = |project: &Project| -> Vec<Value> {
        offsets.iter().map(|query| project.get(query)).collect()
    };
    let indexed = walk_all(&project);
    assert!(
        indexed.iter().all(|pages| pages.len() > 1),
        "every walk takes more than one page"
    );
    let indexed_offsets = with_offsets(&project);
    assert!(
        project.dir.join("nav.db").is_file(),
        "the analysis built an index"
    );
    project.drop_index();
    assert_eq!(walk_all(&project), indexed, "walks by key");
    assert_eq!(with_offsets(&project), indexed_offsets, "pages by position");
    assert!(
        project.dir.join("nav.db").is_file(),
        "the route builds the missing index"
    );
    let names = rows(&indexed[1]);
    assert!(
        names
            .iter()
            .any(|row| row.1.as_deref() == Some("_renamed_by_the_reader"))
    );
}

/// `offset` starts a page at a position of the listing, in both orders and
/// under a filter, with or without an index; past the end it is an empty
/// page that has a total and no `next`. The page that starts there goes on
/// by `after` as any other.
#[test]
fn offset_starts_the_page_at_a_position() {
    let project = Project::new("offset", MANY);
    let everything = rows(&[project.get("limit=1000")]);
    for indexed in [true, false] {
        if !indexed {
            project.drop_index();
        }
        for (sort, filter) in [
            ("address", ""),
            ("name", ""),
            ("name", "init"),
            ("address", "-["),
        ] {
            let want: Vec<_> = expected(&everything, sort)
                .into_iter()
                .filter(|row| match (filter, &row.1) {
                    ("", _) => true,
                    (text, name) => name.as_deref().is_some_and(|name| name.contains(text)),
                })
                .collect();
            let name = encode_segment(filter);
            for offset in [0, 1, 3, want.len() - 1, want.len(), want.len() + 50] {
                let page = project.get(&format!("sort={sort}&name={name}&limit=4&offset={offset}"));
                let from = offset.min(want.len());
                let to = (offset + 4).min(want.len());
                assert_eq!(
                    rows(std::slice::from_ref(&page)),
                    want[from..to],
                    "indexed={indexed} {sort} {filter:?} offset {offset}"
                );
                assert_eq!(page["total"], want.len());
                assert_eq!(page.get("next").is_some(), to < want.len());
                // The key of that page leads to the rest.
                if let Some(key) = page["next"].as_str() {
                    let rest = project.walk_from(
                        &format!("sort={sort}&name={name}"),
                        4,
                        Some(key.to_string()),
                    );
                    assert_eq!(rows(&rest), want[to..], "{sort} {filter:?} {offset}");
                }
            }
        }
    }
}

/// What the route has always answered stays: a request with none of `sort`,
/// `after`, `offset` and `total` answers its rows, the way it did, and no
/// count and no key (the count is a scan the old readers never paid for);
/// `total=1` asks for the count.
#[test]
fn a_request_without_the_new_parameters_answers_as_before() {
    let project = Project::new("legacy", "arm64-symbolized");
    let all = project.get("limit=1000");
    assert_eq!(all["count"], 4);
    assert_eq!(
        all["functions"][0],
        json!({ "address": "0x100000000", "name": "__mh_execute_header", "seeds": ["symbol_table"] })
    );
    assert_eq!(all["sort"], "address");
    assert!(all.get("total").is_none(), "{all}");
    assert!(all.get("next").is_none());
    assert_eq!(project.get("limit=1000&total=1")["total"], 4);
    // The default limit and a limit that cuts the answer.
    assert_eq!(project.get("")["count"], 4);
    let cut = project.get("limit=2");
    assert_eq!(cut["count"], 2);
    assert!(cut.get("total").is_none(), "{cut}");
    assert!(cut.get("next").is_none(), "{cut}");
    assert_eq!(project.get("limit=2&total=1")["total"], 4);
    // A limit that is no number is the default, as it always was; the
    // largest limit of the old route stays.
    for odd in ["limit=abc", "limit=-1", "limit=", "limit=1.5"] {
        assert_eq!(project.get(odd)["count"], 4, "{odd}");
    }
    assert_eq!(project.get("limit=100000")["count"], 4);
    // A window answers the rows that start in it, at most `limit`, and no
    // key; with `total=1` it counts them all.
    let window = project.get("from=0x1000004a8&to=0x1000004b8");
    assert_eq!(window["count"], 2);
    assert_eq!(window["sort"], "address");
    assert!(window.get("total").is_none(), "{window}");
    assert!(window.get("next").is_none());
    assert_eq!(
        project.get("from=0x1000004a8&to=0x1000004b8&total=1")["total"],
        2
    );
    let cut = project.get("from=0x0&limit=1");
    assert_eq!(cut["count"], 1);
    assert!(cut.get("total").is_none(), "{cut}");
    assert!(cut.get("next").is_none());
    let counted = project.get("from=0x0&limit=1&total=1");
    assert_eq!(
        (counted["count"].clone(), counted["total"].clone()),
        (json!(1), json!(4))
    );
    assert_eq!(counted["functions"], cut["functions"]);
    // A filter keeps the rows of the page that has the same filter.
    let named = project.get("limit=100&name=e");
    let paged = project.get("limit=100&name=e&sort=address");
    assert!(named.get("total").is_none(), "{named}");
    assert_eq!(named["functions"], paged["functions"]);
}

/// A value the route cannot use is a 400 of the usual shape that says
/// which parameter.
#[test]
fn bad_values_are_refused() {
    let project = Project::new("bad", "arm64-symbolized");
    let key = project.get("limit=1&sort=address")["next"]
        .as_str()
        .unwrap()
        .to_string();
    let name_key = project.get("limit=1&sort=name")["next"]
        .as_str()
        .unwrap()
        .to_string();
    let key = encode_segment(&key);
    let name_key = encode_segment(&name_key);
    let refused = |query: &str, mentions: &str| {
        let (status, body) = project.ask(query);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {body}");
        assert_eq!(body["code"], "invalid_args", "{query}: {body}");
        let message = body["message"].as_str().expect("message");
        assert!(message.contains(mentions), "{query}: {message}");
    };
    refused("sort=size", "sort");
    refused("sort=", "sort");
    refused("sort=NAME", "sort");
    refused("after=nonsense", "after");
    refused("after=", "after");
    refused("after=0x1000", "after");
    refused(&format!("after={key}&sort=name"), "after");
    refused(&format!("after={name_key}&sort=address"), "after");
    refused(&format!("after={key}x"), "after");
    refused("limit=0&sort=address", "limit");
    refused("limit=abc&sort=address", "limit");
    refused("limit=-1&after=a.0.0", "limit");
    refused("limit=1001&sort=address", "1000");
    refused("offset=abc", "offset");
    refused("offset=-1", "offset");
    refused(&format!("offset=1&after={key}"), "offset");
    // A window is read whole and has no key, no order and no position.
    refused(&format!("from=0x0&after={key}"), "from");
    refused("from=0x0&sort=name", "from");
    refused("from=0x0&offset=1", "from");
    // The largest page is allowed.
    assert_eq!(project.get("limit=1000&sort=address")["count"], 4);
}

/// `total=0` leaves the count out, for a page whose reader has it already
/// (a count under a filter is the most of what a page costs); the rows and
/// the key are the same, with or without an index.
#[test]
fn the_total_can_be_left_out() {
    let project = Project::new("nototal", MANY);
    for indexed in [true, false] {
        if !indexed {
            project.drop_index();
        }
        for query in [
            "sort=address",
            "sort=name&name=e",
            "sort=name&offset=5",
            "sort=address&name=-[&offset=2",
        ] {
            let with = project.get(&format!("{query}&limit=4"));
            for spelling in ["total=0", "total=false"] {
                let without = project.get(&format!("{query}&limit=4&{spelling}"));
                assert!(with["total"].is_u64(), "{query}: {with}");
                assert!(
                    without.get("total").is_none(),
                    "{query} {spelling}: {without}"
                );
                assert_eq!(without["functions"], with["functions"], "{query}");
                assert_eq!(without["next"], with["next"], "{query}");
                assert_eq!(without["count"], with["count"], "{query}");
            }
            for spelling in ["total=1", "total=true"] {
                assert_eq!(project.get(&format!("{query}&limit=4&{spelling}")), with);
            }
        }
    }
    for bad in ["total=", "total=maybe", "total=2"] {
        let (status, body) = project.ask(bad);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
        assert!(
            body["message"].as_str().unwrap().contains("total"),
            "{bad}: {body}"
        );
    }
}
