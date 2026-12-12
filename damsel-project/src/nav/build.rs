//! Fills `nav.db` from the project's facts, and patches it after an
//! annotation change.

use super::{key_of, parse_address};
use crate::annotations::{ANNOTATION_FACT_KIND, ANNOTATION_PASS, AnnotationKind, parse_payload};
use crate::object::ObjectId;
use crate::store::StoreError;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, HashMap};

const SCHEMA: &str = r#"
    DROP TABLE IF EXISTS name_fts;
    DROP TABLE IF EXISTS nav_meta;
    DROP TABLE IF EXISTS nav_kind;
    DROP TABLE IF EXISTS nav_function;
    DROP TABLE IF EXISTS nav_bound;
    DROP TABLE IF EXISTS nav_bound_start;
    DROP TABLE IF EXISTS nav_xref;
    DROP TABLE IF EXISTS nav_string;
    DROP TABLE IF EXISTS nav_annotation;
    DROP TABLE IF EXISTS nav_name;

    CREATE TABLE nav_meta (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) WITHOUT ROWID;
    -- Interned xref kinds and xref target kinds.
    CREATE TABLE nav_kind (
        id   INTEGER PRIMARY KEY,
        name TEXT NOT NULL UNIQUE
    );
    -- One row per source and `function:` object with a seed fact. `addr`
    -- and every other address column hold `address xor 2^63`.
    CREATE TABLE nav_function (
        addr      INTEGER NOT NULL,
        source_id INTEGER NOT NULL,
        name    TEXT,
        name_id INTEGER,
        seeds   TEXT NOT NULL,
        bound   TEXT,
        size    INTEGER,
        callers INTEGER NOT NULL DEFAULT 0,
        callees INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (addr, source_id)
    ) WITHOUT ROWID;
    -- Recovered bounds, for the function that contains an address.
    -- `reach` is the highest `stop` among the bounds up to this one: a
    -- walk back over nested bounds ends where `reach` no longer covers
    -- the address.
    CREATE TABLE nav_bound (
        start INTEGER PRIMARY KEY,
        stop  INTEGER NOT NULL,
        reach INTEGER NOT NULL
    ) WITHOUT ROWID;
    -- The address of every `function:` object, in the usual spelling, that
    -- has a `function_bound` fact in any source, whatever the fact says.
    CREATE TABLE nav_bound_start (
        addr INTEGER PRIMARY KEY
    ) WITHOUT ROWID;
    -- `n` orders the references of one instruction by kind, then target.
    -- `dst` is set when the target key is an address; `dst_obj` holds a
    -- target key that is not a plain address (an import, a register).
    -- `func` is the start of the bound that contains `src`.
    CREATE TABLE nav_xref (
        src     INTEGER NOT NULL,
        n       INTEGER NOT NULL,
        kind    INTEGER NOT NULL,
        tkind   INTEGER NOT NULL,
        dst     INTEGER,
        dst_obj TEXT,
        func    INTEGER,
        PRIMARY KEY (src, n)
    ) WITHOUT ROWID;
    CREATE TABLE nav_string (
        addr     INTEGER PRIMARY KEY,
        encoding TEXT NOT NULL,
        len      INTEGER NOT NULL,
        class    TEXT
    ) WITHOUT ROWID;
    CREATE TABLE nav_annotation (
        object    TEXT NOT NULL,
        kind      TEXT NOT NULL,
        value     TEXT NOT NULL,
        actor     TEXT NOT NULL,
        source_id INTEGER NOT NULL,
        PRIMARY KEY (object, kind, value, actor, source_id)
    ) WITHOUT ROWID;
    -- Searchable names. kind: 0 function, 1 symbol, 2 import, 3 section.
    CREATE TABLE nav_name (
        id   INTEGER PRIMARY KEY,
        kind INTEGER NOT NULL,
        name TEXT NOT NULL,
        addr INTEGER,
        -- A readable form of the name, where the builder was given a
        -- function for it and it differs from the name.
        display TEXT
    );
    CREATE VIRTUAL TABLE name_fts USING fts5 (
        name, display, content = 'nav_name', content_rowid = 'id', tokenize = 'trigram'
    );
"#;

const INDEXES: &str = r#"
    CREATE INDEX nav_function_name ON nav_function (name, addr, source_id) WHERE name IS NOT NULL;
    CREATE INDEX nav_xref_dst ON nav_xref (dst, src, n) WHERE dst IS NOT NULL;
    CREATE INDEX nav_xref_obj ON nav_xref (dst_obj, src, n) WHERE dst_obj IS NOT NULL;
"#;

/// The Swift names (`$s` or `_$s` first), with every column a search
/// reads: [`super::Nav::swift_names`] reads these rows and no other. The
/// condition is the text of [`super::query::SWIFT_NAME`], so that the
/// planner takes this index for it.
fn swift_name_index() -> String {
    format!(
        "CREATE INDEX nav_name_swift ON nav_name (name, kind, addr, display) WHERE {};",
        super::query::SWIFT_NAME
    )
}

#[derive(Default)]
struct Function {
    /// Smallest `symbol_table` seed name.
    seed_name: Option<String>,
    rename: Option<String>,
    seeds: Vec<String>,
    bound: Option<String>,
}

struct Xref {
    src: u64,
    kind: u32,
    tkind: u32,
    dst: Option<u64>,
    /// Index into the interned target keys, plus one; 0 is none.
    obj: u32,
}

#[derive(Default)]
struct Interner {
    ids: HashMap<String, u32>,
    names: Vec<String>,
}

impl Interner {
    fn id(&mut self, name: &str) -> u32 {
        if let Some(id) = self.ids.get(name) {
            return *id;
        }
        let id = self.names.len() as u32;
        self.names.push(name.to_string());
        self.ids.insert(name.to_string(), id);
        id
    }
}

fn seed_name(payload: &str) -> Option<&str> {
    payload
        .split('|')
        .find_map(|part| part.strip_prefix("name="))
}

/// `(start, end)` of a `function_bound` payload with a non-empty range.
fn bound_range(payload: &str) -> Option<(u64, u64)> {
    crate::FunctionBounds::parse_payload(payload).filter(|(start, end)| end > start)
}

/// The target of an xref payload as `(kind, address, key)`. `key` is kept
/// only when the address alone cannot spell it again.
fn xref_target(target: &str) -> (&str, Option<u64>, Option<&str>) {
    let (tkind, key) = target.split_once(':').unwrap_or(("", target));
    let address = key
        .strip_prefix("0x")
        .and_then(|hex| u64::from_str_radix(hex, 16).ok());
    match address {
        Some(a) if format!("{a:#x}") == key => (tkind, Some(a), None),
        other => (tkind, other, Some(key)),
    }
}

fn is_user_annotation(kind: &str, confidence: &str, pass: &str) -> bool {
    kind == ANNOTATION_FACT_KIND && confidence == "user_asserted" && pass == ANNOTATION_PASS
}

/// True for a name a compiler may have mangled (Itanium C++, Swift,
/// Rust), by its prefix alone: plain names pass too, and the display
/// function answers `None` for those.
/// Only such names are handed to a display function, and only such a
/// name can be missing its display after a patch.
pub(super) fn maybe_mangled(name: &str) -> bool {
    [
        "_Z", "__Z", "___Z", "$s", "_$s", "$S", "_$S", "_T", "__T", "_R", "__R",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}

/// True for a name a build gives to its display function: one that may
/// be mangled and is within the length bound.
fn wants_display(name: &str) -> bool {
    maybe_mangled(name) && name.len() <= super::MAX_RENDER_NAME_BYTES
}

/// A value no other build has: the time, the process and a count.
fn build_token() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static BUILDS: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!(
        "{nanos:x}-{:x}-{:x}",
        std::process::id(),
        BUILDS.fetch_add(1, Ordering::Relaxed)
    )
}

/// The FTS5 `automerge` setting the name index keeps (FTS5's default).
/// The build turns merging off while it fills the index in one pass and
/// sets this back afterwards, so later patches merge as usual.
const FTS_AUTOMERGE: i64 = 4;

/// Fill `nav` from `project`. Runs inside the caller's transaction on
/// `nav`; the caller holds one read snapshot of `project`.
pub(super) fn build(
    project: &Connection,
    nav: &Connection,
    key: &str,
    display: Option<&super::NameDisplay<'_>>,
) -> Result<(), StoreError> {
    nav.execute_batch(SCHEMA)?;

    let mut functions: BTreeMap<(u64, i64), Function> = BTreeMap::new();
    // (function, (source, object key, payload, actor), name).
    #[allow(clippy::type_complexity)]
    let mut renames: Vec<((u64, i64), (i64, String, String, String), String)> = Vec::new();
    let mut bounds: Vec<(u64, u64)> = Vec::new();
    let mut bound_starts: std::collections::BTreeSet<u64> = Default::default();
    let mut bound_text: HashMap<(u64, i64), (u64, String)> = HashMap::new();
    let mut spellings = false;
    let mut strings: BTreeMap<u64, (String, u64)> = BTreeMap::new();
    let mut string_class: HashMap<u64, String> = HashMap::new();
    let mut xrefs: Vec<Xref> = Vec::new();
    let mut kinds = Interner::default();
    let mut objs = Interner::default();

    let mut insert_annotation = nav.prepare(
        "INSERT OR IGNORE INTO nav_annotation (object, kind, value, actor, source_id)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut insert_name =
        nav.prepare("INSERT INTO nav_name (kind, name, addr, display) VALUES (?1, ?2, ?3, ?4)")?;
    let shown = |name: &str| -> Option<String> {
        let display = display?;
        if !wants_display(name) {
            return None;
        }
        (display.render)(name).filter(|text| text != name)
    };
    // Symbols, imports and sections are named by their object key; one
    // row per object.
    let mut named: std::collections::BTreeSet<(u8, String)> = Default::default();

    let mut read = project.prepare(
        "SELECT o.kind, o.key, f.kind, f.payload, f.source_id, f.confidence,
                f.provenance_pass, f.analyzer_version
         FROM facts f JOIN objects o ON o.object_id = f.object_id
         ORDER BY f.fact_id",
    )?;
    let mut rows = read.query([])?;
    while let Some(row) = rows.next()? {
        let object_kind = row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
        let object_key = row.get_ref(1)?.as_str().map_err(rusqlite::Error::from)?;
        let kind = row.get_ref(2)?.as_str().map_err(rusqlite::Error::from)?;
        let payload = row.get_ref(3)?.as_str().map_err(rusqlite::Error::from)?;
        if object_kind == "function" && !is_usual_spelling(object_key) {
            spellings = true;
        }
        match (kind, object_kind) {
            ("xref", "instruction") => {
                let Some(src) = parse_address(object_key) else {
                    continue;
                };
                let Some((xref_kind, target)) = payload.split_once("|to=") else {
                    continue;
                };
                let (tkind, dst, obj) = xref_target(target);
                xrefs.push(Xref {
                    src,
                    kind: kinds.id(xref_kind),
                    tkind: kinds.id(tkind),
                    dst,
                    obj: obj.map_or(0, |key| objs.id(key) + 1),
                });
            }
            ("seed", "function") => {
                let Some(address) = parse_address(object_key) else {
                    continue;
                };
                let function = functions.entry((address, row.get(4)?)).or_default();
                let tag = payload.split('|').next().unwrap_or(payload);
                if !function.seeds.iter().any(|seed| seed == tag) {
                    function.seeds.push(tag.to_string());
                }
                if tag == crate::functions::SEED_SYMBOL_TABLE {
                    if let Some(name) = seed_name(payload) {
                        if function.seed_name.as_deref().is_none_or(|old| name < old) {
                            function.seed_name = Some(name.to_string());
                        }
                    }
                }
            }
            ("function_bound", _) => {
                if object_kind == "function" && is_usual_spelling(object_key) {
                    bound_starts.extend(parse_address(object_key));
                }
                if let Some(range) = bound_range(payload) {
                    bounds.push(range);
                }
                // Of several bounds for one function in one source the
                // widest is shown, the first one written among equals.
                let source: i64 = row.get(4)?;
                if let (Some(address), Some((start, end))) =
                    (parse_address(object_key), bound_range(payload))
                {
                    let width = end - start;
                    let wider = bound_text
                        .get(&(address, source))
                        .is_none_or(|(old, _)| width > *old);
                    if wider {
                        bound_text.insert((address, source), (width, payload.to_string()));
                    }
                } else if let Some(address) = parse_address(object_key) {
                    bound_text
                        .entry((address, source))
                        .or_insert_with(|| (0, payload.to_string()));
                }
            }
            ("string", _) => {
                let Some(address) = parse_address(object_key) else {
                    continue;
                };
                let (encoding, len) = payload.split_once("|len=").unwrap_or(("utf8", "0"));
                strings.insert(address, (encoding.to_string(), len.parse().unwrap_or(0)));
            }
            ("string_class", _) => {
                if let Some(address) = parse_address(object_key) {
                    string_class.insert(address, payload.to_string());
                }
            }
            ("symbol", "symbol") => {
                named.insert((1, object_key.to_string()));
            }
            ("import", "import") => {
                named.insert((2, object_key.to_string()));
            }
            ("byte_class", "section") => {
                named.insert((3, object_key.to_string()));
            }
            (ANNOTATION_FACT_KIND, _) => {
                let confidence = row.get_ref(5)?.as_str().map_err(rusqlite::Error::from)?;
                let pass = row.get_ref(6)?.as_str().map_err(rusqlite::Error::from)?;
                if !is_user_annotation(kind, confidence, pass) {
                    continue;
                }
                let Some((annotation, value)) = parse_payload(payload) else {
                    continue;
                };
                let actor = row.get_ref(7)?.as_str().map_err(rusqlite::Error::from)?;
                let source_id: i64 = row.get(4)?;
                insert_annotation.execute(params![
                    format!("{object_kind}:{object_key}"),
                    annotation.as_str(),
                    value,
                    actor,
                    source_id
                ])?;
                if annotation == AnnotationKind::Rename && object_kind == "function" {
                    if let Some(address) = parse_address(object_key) {
                        renames.push((
                            (address, source_id),
                            (
                                source_id,
                                object_key.to_string(),
                                payload.to_string(),
                                actor.to_string(),
                            ),
                            value.to_string(),
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    drop(rows);
    drop(read);

    // A rename overrides the seed name of a function that has a seed. Of
    // several renames for one function (other spellings of its address)
    // the last in the store's canonical fact order wins, the rule
    // `function_summaries` follows; the order facts were written in does
    // not count.
    // A rename stored on a source that has no function at the address
    // names every function there that has no rename of its own.
    renames.sort_by(|a, b| a.1.cmp(&b.1));
    let mut elsewhere: HashMap<u64, String> = HashMap::new();
    for (key, _, name) in renames {
        match functions.get_mut(&key) {
            Some(function) => function.rename = Some(name),
            None => {
                elsewhere.insert(key.0, name);
            }
        }
    }
    for ((address, _), function) in functions.iter_mut() {
        if function.rename.is_none() {
            function.rename = elsewhere.get(address).cloned();
        }
    }
    for (address, (_, text)) in bound_text {
        if let Some(function) = functions.get_mut(&address) {
            function.bound = Some(text);
        }
    }
    let bounds = crate::FunctionBounds::new(bounds);
    let containing = |address: u64| bounds.containing(address);

    // References: ordered by instruction, kind, target; duplicates (the
    // same reference from two sources) are dropped.
    let call = kinds.ids.get("call").copied();
    let function_kind = kinds.ids.get("function").copied();
    let target_text = |xref: &Xref| -> String {
        let tkind = kinds.names[xref.tkind as usize].as_str();
        let key = match (xref.obj, xref.dst) {
            (0, Some(dst)) => format!("{dst:#x}"),
            (0, None) => String::new(),
            (obj, _) => objs.names[obj as usize - 1].clone(),
        };
        if tkind.is_empty() {
            key
        } else {
            format!("{tkind}:{key}")
        }
    };
    xrefs.sort_by(|a, b| {
        a.src
            .cmp(&b.src)
            .then_with(|| kinds.names[a.kind as usize].cmp(&kinds.names[b.kind as usize]))
            .then_with(|| {
                if (a.tkind, a.dst, a.obj) == (b.tkind, b.dst, b.obj) {
                    std::cmp::Ordering::Equal
                } else {
                    target_text(a).cmp(&target_text(b))
                }
            })
    });
    xrefs.dedup_by(|b, a| {
        (a.src, a.kind, a.tkind, a.dst, a.obj) == (b.src, b.kind, b.tkind, b.dst, b.obj)
    });

    let mut edges: Vec<(u64, u64)> = Vec::new();
    {
        let mut insert = nav.prepare(
            "INSERT INTO nav_xref (src, n, kind, tkind, dst, dst_obj, func)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        let mut previous = None;
        let mut n = 0i64;
        for xref in &xrefs {
            n = if previous == Some(xref.src) { n + 1 } else { 0 };
            previous = Some(xref.src);
            let func = containing(xref.src);
            if let (Some(caller), Some(callee)) = (func, xref.dst) {
                if Some(xref.kind) == call && Some(xref.tkind) == function_kind {
                    edges.push((caller, callee));
                }
            }
            insert.execute(params![
                key_of(xref.src),
                n,
                xref.kind,
                xref.tkind,
                xref.dst.map(key_of),
                (xref.obj != 0).then(|| objs.names[xref.obj as usize - 1].as_str()),
                func.map(key_of),
            ])?;
        }
    }
    drop(xrefs);
    {
        let mut insert = nav.prepare("INSERT INTO nav_kind (id, name) VALUES (?1, ?2)")?;
        for (id, name) in kinds.names.iter().enumerate() {
            insert.execute(params![id as i64, name])?;
        }
    }

    // Distinct callers per callee and callees per caller.
    edges.sort_unstable();
    edges.dedup();
    let mut callees: HashMap<u64, u64> = HashMap::new();
    let mut callers: HashMap<u64, u64> = HashMap::new();
    for (caller, callee) in &edges {
        *callees.entry(*caller).or_default() += 1;
        *callers.entry(*callee).or_default() += 1;
    }
    drop(edges);

    {
        let mut insert = nav.prepare(
            "INSERT INTO nav_function
                 (addr, name, name_id, seeds, bound, size, callers, callees, source_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        for ((address, source_id), mut function) in functions {
            function.seeds.sort();
            let name = function.rename.or(function.seed_name);
            let name_id = match &name {
                Some(name) => {
                    insert_name.execute(params![0, name, key_of(address), shown(name)])?;
                    Some(nav.last_insert_rowid())
                }
                None => None,
            };
            let size = function
                .bound
                .as_deref()
                .and_then(bound_range)
                .map(|(start, end)| (end - start) as i64);
            insert.execute(params![
                key_of(address),
                name,
                name_id,
                super::join_seeds(&function.seeds),
                function.bound,
                size,
                callers.get(&address).copied().unwrap_or(0) as i64,
                callees.get(&address).copied().unwrap_or(0) as i64,
                source_id,
            ])?;
        }
    }
    for (kind, name) in named {
        insert_name.execute(params![kind, name, Option::<i64>::None, shown(&name)])?;
    }
    {
        let mut insert =
            nav.prepare("INSERT INTO nav_bound (start, stop, reach) VALUES (?1, ?2, ?3)")?;
        for (start, end, reach) in bounds.iter() {
            insert.execute(params![key_of(start), key_of(end), key_of(reach)])?;
        }
        let mut insert = nav.prepare("INSERT INTO nav_bound_start (addr) VALUES (?1)")?;
        for address in &bound_starts {
            insert.execute(params![key_of(*address)])?;
        }
        let mut insert = nav.prepare(
            "INSERT INTO nav_string (addr, encoding, len, class) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for (address, (encoding, len)) in &strings {
            insert.execute(params![
                key_of(*address),
                encoding,
                *len as i64,
                string_class.get(address)
            ])?;
        }
    }
    drop(insert_annotation);
    drop(insert_name);
    nav.execute_batch(INDEXES)?;
    // A rebuild reads every name in one pass. Incremental merges during
    // it only rewrite segments the pass is still adding to.
    nav.execute(
        "INSERT INTO name_fts (name_fts, rank) VALUES ('automerge', 0)",
        [],
    )?;
    nav.execute("INSERT INTO name_fts (name_fts) VALUES ('rebuild')", [])?;
    nav.execute(
        "INSERT INTO name_fts (name_fts, rank) VALUES ('automerge', ?1)",
        [FTS_AUTOMERGE],
    )?;
    nav.execute_batch(&swift_name_index())?;
    nav.execute(
        "INSERT INTO nav_meta (key, value) VALUES ('key', ?1)",
        [key],
    )?;
    nav.execute(
        "INSERT INTO nav_meta (key, value) VALUES ('display', ?1)",
        [display.map_or("", |display| display.id)],
    )?;
    // Row ids and their order belong to one build: a rebuild of the same
    // project state may number the names differently.
    nav.execute(
        "INSERT INTO nav_meta (key, value) VALUES ('built', ?1)",
        [build_token()],
    )?;
    // A build joins every spelling of a function's address; a patch reads
    // one object. With another spelling in the project, patches are off.
    nav.execute(
        "INSERT INTO nav_meta (key, value) VALUES ('patch', ?1)",
        [if spellings { "off" } else { "on" }],
    )?;
    Ok(())
}

/// True when `key` is the address as every producer writes it (`{:#x}`).
pub(super) fn is_usual_spelling(key: &str) -> bool {
    parse_address(key).is_some_and(|address| format!("{address:#x}") == key)
}

/// Read `object`'s annotations and, for a function, its name again from
/// `project`, and replace what `nav` holds for it.
pub(super) fn patch_object(
    project: &Connection,
    nav: &Connection,
    object: &ObjectId,
) -> Result<(), StoreError> {
    nav.execute(
        "DELETE FROM nav_annotation WHERE object = ?1",
        [object.as_str()],
    )?;
    // Per source: (smallest symbol-table seed name, rename).
    let mut names: BTreeMap<i64, (Option<String>, Option<String>)> = BTreeMap::new();
    // The two join terms follow the `facts_identity` index.
    let mut read = project.prepare(
        "SELECT f.kind, f.payload, f.confidence, f.provenance_pass, f.analyzer_version, f.source_id
         FROM objects o JOIN facts f
           ON f.source_id = o.source_id AND f.object_id = o.object_id
         WHERE o.kind = ?1 AND o.key = ?2 AND f.kind IN ('seed', 'annotation')
         ORDER BY f.source_id, f.payload, f.analyzer_version",
    )?;
    let mut rows = read.query(params![object.kind(), object.key()])?;
    while let Some(row) = rows.next()? {
        let kind: String = row.get(0)?;
        let payload: String = row.get(1)?;
        let source_id: i64 = row.get(5)?;
        let (seed, rename) = names.entry(source_id).or_default();
        if kind == "seed" {
            if payload.split('|').next() == Some(crate::functions::SEED_SYMBOL_TABLE) {
                if let Some(name) = seed_name(&payload) {
                    if seed.as_deref().is_none_or(|old| name < old) {
                        *seed = Some(name.to_string());
                    }
                }
            }
            continue;
        }
        let confidence: String = row.get(2)?;
        let pass: String = row.get(3)?;
        if !is_user_annotation(&kind, &confidence, &pass) {
            continue;
        }
        let Some((annotation, value)) = parse_payload(&payload) else {
            continue;
        };
        nav.execute(
            "INSERT OR IGNORE INTO nav_annotation (object, kind, value, actor, source_id)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                object.as_str(),
                annotation.as_str(),
                value,
                row.get::<_, String>(4)?,
                source_id
            ],
        )?;
        if annotation == AnnotationKind::Rename {
            *rename = Some(value.to_string());
        }
    }
    if object.kind() != "function" {
        return Ok(());
    }
    let Some(address) = parse_address(object.key()) else {
        return Ok(());
    };
    let addr = key_of(address);
    let rows: Vec<i64> = nav
        .prepare("SELECT source_id FROM nav_function WHERE addr = ?1")?
        .query_map([addr], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    // As in a build: a rename on a source without the function names
    // every function at the address that has no rename of its own; the
    // highest such source wins.
    let elsewhere = names
        .iter()
        .filter(|(source_id, _)| !rows.contains(source_id))
        .filter_map(|(_, (_, rename))| rename.clone())
        .next_back();
    for source_id in rows {
        let (seed, rename) = names.remove(&source_id).unwrap_or_default();
        patch_name(nav, addr, source_id, rename.or(elsewhere.clone()).or(seed))?;
    }
    Ok(())
}

/// Set the name of one function row and its name-index row.
fn patch_name(
    nav: &Connection,
    addr: i64,
    source_id: i64,
    name: Option<String>,
) -> Result<(), StoreError> {
    let Some((old_name, name_id)) = nav
        .query_row(
            "SELECT name, name_id FROM nav_function WHERE addr = ?1 AND source_id = ?2",
            params![addr, source_id],
            |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<i64>>(1)?)),
        )
        .optional()?
    else {
        return Ok(());
    };
    if name == old_name {
        return Ok(());
    }
    // In an index that holds readable names, a name that may be mangled
    // gets its readable form from the process's patch display when that
    // agrees with the index's builds. Without one it would go without:
    // leave the index stale, the next build with the function sets it.
    let shows: Option<String> = nav
        .query_row(
            "SELECT value FROM nav_meta WHERE key = 'display'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let display = match (shows.filter(|id| !id.is_empty()), name.as_deref()) {
        (Some(id), Some(new)) if wants_display(new) => {
            let Some(patch) = super::patch_display().filter(|patch| patch.id == id) else {
                return Err(StoreError::Io(std::io::Error::other(
                    "a patched name would need a display",
                )));
            };
            (patch.render)(new).filter(|text| text != new)
        }
        _ => None,
    };
    // The name index row is addressed by rowid, old text first.
    if let (Some(id), Some(old)) = (name_id, &old_name) {
        let old_display: Option<String> =
            nav.query_row("SELECT display FROM nav_name WHERE id = ?1", [id], |r| {
                r.get(0)
            })?;
        nav.execute(
            "INSERT INTO name_fts (name_fts, rowid, name, display) VALUES ('delete', ?1, ?2, ?3)",
            params![id, old, old_display],
        )?;
    }
    let name_id = match (&name, name_id) {
        (Some(new), Some(id)) => {
            nav.execute(
                "UPDATE nav_name SET name = ?1, display = ?2 WHERE id = ?3",
                params![new, display, id],
            )?;
            Some(id)
        }
        (Some(new), None) => {
            nav.execute(
                "INSERT INTO nav_name (kind, name, addr, display) VALUES (0, ?1, ?2, ?3)",
                params![new, addr, display],
            )?;
            Some(nav.last_insert_rowid())
        }
        (None, Some(id)) => {
            nav.execute("DELETE FROM nav_name WHERE id = ?1", [id])?;
            None
        }
        (None, None) => None,
    };
    if let (Some(id), Some(new)) = (name_id, &name) {
        nav.execute(
            "INSERT INTO name_fts (rowid, name, display) VALUES (?1, ?2, ?3)",
            params![id, new, display],
        )?;
    }
    nav.execute(
        "UPDATE nav_function SET name = ?1, name_id = ?2 WHERE addr = ?3 AND source_id = ?4",
        params![name, name_id, addr, source_id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::maybe_mangled;

    #[test]
    fn mangled_prefixes() {
        for name in [
            "_ZN3fooE",
            "__ZN3fooE",
            "___ZN3foo3barEv_block_invoke",
            "$s4main3fooyyF",
            "_$s4main3fooyyF",
            "$S4main3fooyyF",
            "_$S4main3fooyyF",
            "_T04main3fooyyF",
            "__T04main3fooyyF",
            "_RNvC4main3foo",
            "__RNvC4main3foo",
        ] {
            assert!(maybe_mangled(name), "{name}");
        }
        for name in ["main", "_main", "sub_1000", "foo(int)", "R", "", "Zed"] {
            assert!(!maybe_mangled(name), "{name}");
        }
    }
}
