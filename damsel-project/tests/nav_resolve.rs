//! The resolver over a project store, and the two index reads it added:
//! the same answers from the navigation index and from the facts.

use damsel_project::nav::resolve::{
    Candidate, Form, Kind, NameSpace, ResolveError, Resolver, candidates_text,
};
use damsel_project::nav::{self, NotReady};
use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, AnnotationKind,
    Confidence, Create, FactKind, FactProvenance, ObjectId, ProjectId, SourceRecord, StoreHandle,
    TypedStore, open_store, put_annotation,
};
use std::path::Path;

fn put(store: &mut StoreHandle, source_id: i64, object: &str, kind: &str, payload: &str) {
    store
        .put_fact(AnalysisFact {
            source_id,
            object_id: Some(ObjectId::parse(object).unwrap()),
            kind: FactKind::new(kind),
            payload: payload.to_string(),
            confidence: Confidence::Exact,
            provenance: FactProvenance::analyzer("ingest_v1", "0.1.0"),
        })
        .unwrap();
}

fn source(store: &mut StoreHandle, label: &str) -> i64 {
    store
        .add_source(SourceRecord {
            source_id: 0,
            kind: AnalysisSourceKind::MachOImage,
            label: Some(label.to_string()),
            content_hash: Some(label.to_string()),
            parent_source_id: None,
            address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
        })
        .unwrap()
}

/// Two sources. The first has `_f0` to `_f7` at 0x1000 + i * 0x100 (every
/// function `0x80` bytes by its bound, no symbol size), `sized` at 0x3000
/// with a symbol size of 0x10, the data symbol `_table` at 0x9000, the
/// import `_malloc`, strings at 0x8000 (5 bytes) and 0x8010 (3 bytes,
/// class `format`) and one above 2^63. The second has `_other` at 0x1000
/// and `_dup` at 0x1100; the first has a `_dup` too, at 0x2800.
fn project(dir: &Path) -> StoreHandle {
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc9"),
        name: "resolve-fixture".to_string(),
        analyzer_version: "0.1.0".to_string(),
    };
    let mut store = open_store(&dir.join("p.damsel/project.db"), Create::New, &meta).unwrap();
    let first = source(&mut store, "first");
    let second = source(&mut store, "second");
    store.begin_batch().unwrap();
    for (key, range) in [
        ("__TEXT,__text", "0x1000-0x4000"),
        ("__TEXT,__cstring", "0x8000-0x9000"),
        ("__DATA,__data", "0x9000-0xa000"),
        ("__TEXT,__const", "0xa000-0xa100"),
        ("__DATA,__const", "0xb000-0xb100"),
    ] {
        let payload = format!("Text|{range}|exec=1");
        put(
            &mut store,
            first,
            &format!("section:{key}"),
            "byte_class",
            &payload,
        );
    }
    let function = |store: &mut StoreHandle, source: i64, start: u64, name: &str, size: u64| {
        let object = format!("function:{start:#x}");
        put(store, source, &object, "seed", "function_starts");
        let seed = format!("symbol_table|name={name}|size={size}");
        put(store, source, &object, "seed", &seed);
        let bound = format!("{start:#x}-{:#x}|stop=return", start + 0x80);
        put(store, source, &object, "function_bound", &bound);
    };
    for i in 0..8u64 {
        function(&mut store, first, 0x1000 + i * 0x100, &format!("_f{i}"), 0);
    }
    function(&mut store, first, 0x2800, "_dup", 0);
    function(&mut store, first, 0x3000, "sized", 0x10);
    function(&mut store, second, 0x1000, "_other", 0);
    function(&mut store, second, 0x1100, "_dup", 0);
    put(
        &mut store,
        first,
        "symbol:_table",
        "symbol",
        "Data|0x9000|size=0",
    );
    put(
        &mut store,
        first,
        "import:_malloc",
        "import",
        "dylib=/usr/lib/libSystem.B.dylib|lazy=0|weak=0",
    );
    put(&mut store, first, "string:0x8000", "string", "utf8|len=5");
    put(&mut store, first, "string:0x8010", "string", "utf8|len=3");
    put(&mut store, first, "string:0x8010", "string_class", "format");
    put(
        &mut store,
        first,
        "string:0xffff000000000000",
        "string",
        "utf8|len=4",
    );
    store.commit_batch().unwrap();
    store
}

/// What one expression resolves to, as text, for comparing two sources.
fn answer(resolver: &Resolver<'_>, expr: &str, space: NameSpace) -> String {
    match resolver.resolve(expr, space) {
        Ok(resolved) => format!("{resolved:?}"),
        Err(ResolveError::Ambiguous {
            name,
            total,
            candidates,
        }) => format!("ambiguous {name}: {}", candidates_text(&candidates, total)),
        Err(ResolveError::Store(error)) => panic!("{expr}: {error}"),
        Err(error) => format!("{error:?}"),
    }
}

#[test]
fn the_two_index_reads() {
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    let (index, _) = nav::open(&store).unwrap();

    let start = |address: u64| {
        index
            .function_at_or_before(address)
            .unwrap()
            .map(|function| (function.address, function.source_id, function.name))
    };
    assert_eq!(start(0xfff), None);
    assert_eq!(start(0), None);
    // Of two sources with a function at one address, the lowest.
    assert_eq!(start(0x1000), Some((0x1000, 1, Some("_f0".to_string()))));
    assert_eq!(start(0x10ff), Some((0x1000, 1, Some("_f0".to_string()))));
    assert_eq!(start(0x1100), Some((0x1100, 1, Some("_f1".to_string()))));
    assert_eq!(
        start(u64::MAX),
        Some((0x3000, 1, Some("sized".to_string())))
    );

    let string = |address: u64| {
        index
            .string_at_or_before(address)
            .unwrap()
            .map(|string| (string.address, string.len, string.class))
    };
    assert_eq!(string(0x7fff), None);
    assert_eq!(string(0x8000), Some((0x8000, 5, None)));
    assert_eq!(string(0x800f), Some((0x8000, 5, None)));
    assert_eq!(
        string(0x8010),
        Some((0x8010, 3, Some("format".to_string())))
    );
    // Addresses above 2^63 order as addresses.
    assert_eq!(
        string(0xfffe_ffff_ffff_ffff),
        Some((0x8010, 3, Some("format".to_string())))
    );
    assert_eq!(string(u64::MAX), Some((0xffff_0000_0000_0000, 4, None)));
}

#[test]
fn index_and_facts_resolve_alike() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = project(dir.path());
    // `_f2` is renamed, and `_f3` gets the name `_f4` has.
    for (address, name) in [("0x1200", "renamed"), ("0x1300", "_f4")] {
        put_annotation(
            &mut store,
            &ObjectId::new("function", address),
            AnnotationKind::Rename,
            name,
            "tester",
        )
        .unwrap();
    }
    assert_eq!(
        nav::open_fresh(&store).unwrap().unwrap_err(),
        NotReady::Missing
    );
    let on_facts = Resolver::open(&store).unwrap();
    assert!(on_facts.index().is_none());
    // Opening a resolver builds nothing.
    assert_eq!(
        nav::open_fresh(&store).unwrap().unwrap_err(),
        NotReady::Missing
    );
    drop(nav::open(&store).unwrap());
    let on_index = Resolver::open(&store).unwrap();
    assert!(on_index.index().is_some());
    assert!(Resolver::open_on_facts(&store).unwrap().index().is_none());

    let exprs = [
        "0x1000",
        "0x1040",
        "0x10ff",
        "4096",
        "1000h",
        "_f0",
        "_f0+0x40",
        "_f1-4",
        "sub_1100",
        "renamed",
        "renamed+4",
        "_f2",
        "_f3",
        "_f4",
        "_f4+4",
        "_dup",
        "_other",
        "sized",
        "sized+0xf",
        "sized+0x10",
        "0x3010",
        "_table",
        "_table+8",
        "0x9000",
        "import:_malloc",
        "import:_mallok",
        "__text:0x100",
        "__TEXT:__text:0x100",
        "__TEXT,__text:0x100",
        "__data:0",
        "__const:0",
        "__DATA:__const:4",
        "__nope:0",
        "__text:0x3000",
        "0x0",
        "0xfff",
        "0x8002",
        "0xffffffffffffffff",
        "_f9",
        "_tabel",
        "_mallok",
        "",
        "_f0+",
        "_f0+4+4",
    ];
    for space in [NameSpace::All, NameSpace::Functions] {
        for expr in exprs {
            assert_eq!(
                answer(&on_index, expr, space),
                answer(&on_facts, expr, space),
                "{expr}"
            );
        }
    }
    for address in [
        0u64,
        0x8000,
        0x8004,
        0x8005,
        0x8010,
        0x8012,
        0x8013,
        u64::MAX,
    ] {
        assert_eq!(
            on_index.string_at(address).unwrap(),
            on_facts.string_at(address).unwrap(),
            "{address:#x}"
        );
    }
    for address in [0x1000u64, 0x1200, 0x1234, 0x9000] {
        assert_eq!(
            on_index.function_name(address).unwrap(),
            on_facts.function_name(address).unwrap()
        );
    }

    // The answers themselves, from either.
    let resolver = on_index;
    let resolved = |expr: &str| resolver.resolve(expr, NameSpace::All).unwrap();
    let inside = resolved("_f0+0x40");
    assert_eq!(
        (inside.address, inside.form, inside.kind),
        (Some(0x1040), Form::Name, Kind::InFunction)
    );
    let function = inside.function.unwrap();
    assert_eq!(
        (function.address, function.source_id, function.offset),
        (0x1000, 1, 0x40)
    );
    assert_eq!(
        (function.name.as_deref(), function.rename),
        (Some("_f0"), None)
    );
    let section = inside.section.unwrap();
    assert_eq!(
        (
            section.name.as_str(),
            section.segment.as_deref(),
            section.offset
        ),
        ("__TEXT:__text", Some("__TEXT"), 0x40)
    );

    // A rename and the symbol name of the renamed function.
    for expr in ["renamed", "_f2"] {
        let function = resolved(expr).function.unwrap();
        assert_eq!(function.address, 0x1200, "{expr}");
        assert_eq!(
            (function.name.as_deref(), function.rename.as_deref()),
            (Some("_f2"), Some("renamed"))
        );
        assert_eq!(function.current_name(), Some("renamed"));
    }
    assert_eq!(
        resolver.function_name(0x1200).unwrap().as_deref(),
        Some("renamed")
    );
    assert_eq!(resolver.function_name(0x1234).unwrap(), None);

    // A symbol size ends its function; without one the section does.
    assert_eq!(resolved("sized+0xf").kind, Kind::InFunction);
    assert_eq!(resolved("sized+0x10").kind, Kind::Section);
    assert_eq!(resolved("_f7+0xff").function.unwrap().address, 0x1700);

    // A data symbol, until an offset moves off it.
    assert_eq!(resolved("_table").kind, Kind::Symbol);
    assert_eq!(resolved("_table+8").kind, Kind::Section);
    assert_eq!(resolved("0x0").kind, Kind::Unmapped);
    let import = resolved("import:_malloc");
    assert_eq!((import.kind, import.address), (Kind::Import, None));
    assert_eq!(
        import.import.unwrap().library.as_deref(),
        Some("/usr/lib/libSystem.B.dylib")
    );

    // A name two addresses share: every candidate with its source.
    for (name, expected) in [
        ("_f4", vec![(0x1300, 1), (0x1400, 1)]),
        ("_dup", vec![(0x1100, 2), (0x2800, 1)]),
    ] {
        match resolver.resolve(name, NameSpace::All) {
            Err(ResolveError::Ambiguous {
                total, candidates, ..
            }) => {
                assert_eq!(total, expected.len());
                let expected: Vec<Candidate> = expected
                    .into_iter()
                    .map(|(address, source_id)| Candidate { address, source_id })
                    .collect();
                assert_eq!(candidates, expected, "{name}");
            }
            other => panic!("{name}: {other:?}"),
        }
    }
    // `_f3` is the symbol name of a function renamed to `_f4`: one place.
    assert_eq!(resolved("_f3").address, Some(0x1300));

    // Sections: full names, a short name, a short name two segments have.
    assert_eq!(resolved("__data:0").address, Some(0x9000));
    assert_eq!(resolved("__DATA:__const:4").address, Some(0xb004));
    assert!(matches!(
        resolver.resolve("__const:0", NameSpace::All),
        Err(ResolveError::AmbiguousSection { candidates, .. })
            if candidates == ["__DATA,__const", "__TEXT,__const"]
    ));

    // Suggestions by name space.
    let suggestions = |expr: &str, space| match resolver.resolve(expr, space) {
        Err(
            ResolveError::UnknownName { suggestions, .. }
            | ResolveError::UnknownImport { suggestions, .. }
            | ResolveError::UnknownSection { suggestions, .. },
        ) => suggestions,
        other => panic!("{expr}: {other:?}"),
    };
    assert_eq!(suggestions("_tabel", NameSpace::All), ["_table"]);
    assert!(suggestions("_tabel", NameSpace::Functions).is_empty());
    assert_eq!(suggestions("import:_mallok", NameSpace::All), ["import:_malloc"]);
    assert_eq!(suggestions("__txt:0", NameSpace::All), ["__TEXT,__text"]);
    assert_eq!(
        suggestions("_f9", NameSpace::Functions),
        ["_f0", "_f1", "_f4", "_f5", "_f6"]
    );

    // Strings.
    let string = resolver.string_at(0x8012).unwrap().unwrap();
    assert_eq!((string.string.address, string.offset), (0x8010, 2));
    assert_eq!(resolver.string_at(0x8013).unwrap(), None);
    assert_eq!(resolver.string_at(0x8005).unwrap(), None);

    // Seeds and bounds by object.
    let seeds = resolver.seeds(0x3000, 1).unwrap();
    assert_eq!(
        (seeds.symbol_name.as_deref(), seeds.symbol_size),
        (Some("sized"), 0x10)
    );
    assert_eq!(seeds.tags, ["function_starts", "symbol_table"]);
    assert_eq!(
        resolver.seeds(0x1000, 2).unwrap().symbol_name.as_deref(),
        Some("_other")
    );
    assert_eq!(
        resolver.bound(0x1000, 1).unwrap().as_deref(),
        Some("0x1000-0x1080|stop=return")
    );
    assert_eq!(resolver.bound(0x9000, 1).unwrap(), None);
}

/// A file that is no index, and an index of an older state, are read
/// around, not repaired and not reported.
#[test]
fn an_unusable_index_is_read_around() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = project(dir.path());
    let file = nav::nav_path(&store).unwrap();
    std::fs::write(&file, b"not a database").unwrap();
    let resolver = Resolver::open(&store).unwrap();
    assert!(resolver.index().is_none());
    assert_eq!(
        resolver.resolve("_f1", NameSpace::All).unwrap().address,
        Some(0x1100)
    );
    drop(resolver);
    assert_eq!(std::fs::read(&file).unwrap(), b"not a database");
    std::fs::remove_file(&file).unwrap();

    drop(nav::open(&store).unwrap());
    // A rename logs an event and patches the index: it stays fresh.
    put_annotation(
        &mut store,
        &ObjectId::new("function", "0x1100"),
        AnnotationKind::Rename,
        "patched",
        "tester",
    )
    .unwrap();
    let resolver = Resolver::open(&store).unwrap();
    assert!(
        resolver.index().is_some(),
        "an annotation patches the index"
    );
    assert_eq!(
        resolver.resolve("patched", NameSpace::All).unwrap().address,
        Some(0x1100)
    );
    assert_eq!(
        resolver.resolve("_f1", NameSpace::All).unwrap().address,
        Some(0x1100)
    );
}

#[cfg(debug_assertions)]
mod probe_work {
    use super::*;

/// A project of `functions` functions `{prefix}0000000`..., `imports` imports
/// `_imp_00000`... and `symbols` data symbols `_sym_00000`..., written
/// through the store.
fn large_project(dir: &Path, prefix: &str, functions: usize, imports: usize, symbols: usize) -> StoreHandle {
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc9"),
        name: "large".to_string(),
        analyzer_version: "0.1.0".to_string(),
    };
    let mut store = open_store(&dir.join("p.damsel/project.db"), Create::New, &meta).unwrap();
    let first = source(&mut store, "large");
    store.begin_batch().unwrap();
    for i in 0..functions {
        let start = 0x1000 + 0x20 * i as u64;
        let object = format!("function:{start:#x}");
        put(&mut store, first, &object, "seed", "function_starts");
        let seed = format!("symbol_table|name={prefix}{i:07}|size=0");
        put(&mut store, first, &object, "seed", &seed);
        let bound = format!("{start:#x}-{:#x}|stop=return", start + 0x10);
        put(&mut store, first, &object, "function_bound", &bound);
    }
    for i in 0..imports {
        let payload = "dylib=/usr/lib/libSystem.B.dylib|lazy=0|weak=0";
        let object = format!("import:_imp_{i:05}");
        put(&mut store, first, &object, "import", payload);
    }
    for i in 0..symbols {
        let payload = format!("Data|{:#x}|size=0", 0x9000_0000 + 8 * i as u64);
        let object = format!("symbol:_sym_{i:05}");
        put(&mut store, first, &object, "symbol", &payload);
    }
    store.commit_batch().unwrap();
    store
}

/// What an unknown name suggests, and the steps the name probes of the
/// index took to find it.
fn suggestions_and_work(resolver: &Resolver<'_>, expr: &str) -> (Vec<String>, u64) {
    let _ = nav::take_probe_steps();
    match resolver.resolve(expr, NameSpace::All) {
        Err(ResolveError::UnknownName { suggestions, .. }) => {
            (suggestions, nav::take_probe_steps())
        }
        other => panic!("{expr}: {other:?}"),
    }
}

/// Imports and symbols past their share of a suggestion pass are probed
/// by pieces of the query, and a piece that every function contains must
/// not make that probe walk every function: the work of a pass is bounded
/// by the number of probes, not by the size of the project.
#[test]
fn more_imports_and_symbols_than_their_share_do_not_make_a_miss_dear() {
    let dir = tempfile::tempdir().unwrap();
    let store = project_sized(dir.path());
    drop(nav::open(&store).unwrap());
    let resolver = Resolver::open_indexed(&store).unwrap().unwrap();
    // The typos are of a function, a symbol and an import, each of them
    // past the share, and one is a piece nothing contains.
    let cases = [
        ("fn_0006123x", "fn_0006123"),
        ("xfn_0012499", "fn_0012499"),
        ("_sym_0300x", "_sym_03000"),
        ("xsym_03000", "_sym_03000"),
        ("_imp_0300x", "import:_imp_03000"),
        ("\"fn_0006123", "fn_0006123"),
    ];
    for (typo, expected) in cases {
        let (suggestions, steps) = suggestions_and_work(&resolver, typo);
        assert_eq!(
            suggestions.first().map(String::as_str),
            Some(expected),
            "{typo}: {suggestions:?}"
        );
        assert!(steps < STEP_BOUND, "{typo}: {steps} steps");
    }
}

/// The project of [`more_imports_and_symbols_than_their_share_do_not_make_a_miss_dear`].
fn project_sized(dir: &Path) -> StoreHandle {
    // More imports and symbols than their share (a third of 10,000, and a
    // half of the rest), and enough functions that a probe that walks
    // them is dear.
    large_project(dir, "fn_", 30_000, 4_000, 4_000)
}

/// Steps of the name probes of one pass, above which it reads more than
/// the matches it is allowed: a probe reads at most `MAX_PIECE_MATCHES`
/// matches of the trigram table, whatever their kind. A pass takes about
/// 50,000 steps in this project, and over 200,000 when a probe for imports
/// or symbols walks every function a piece names (30,000 here).
const STEP_BOUND: u64 = 100_000;

/// Names that share all the trigrams of a piece that no name contains
/// (`foo_baz` is not in `foo_bar_baz_...`, but every trigram of it is):
/// the trigram table examines every row to find that out, and the matches
/// limit of a probe does not bound that, so the steps of the virtual machine
/// do not see it. A piece is run only when one of its trigrams names few
/// rows; the statements run are the signal. Names that are near are still
/// found, by pieces with a rare trigram.
#[test]
fn a_piece_made_of_common_trigrams_is_not_looked_up() {
    let dir = tempfile::tempdir().unwrap();
    // More functions than the matches of a probe (2,048).
    let store = large_project(dir.path(), "foo_bar_baz_", 5_000, 50, 50);
    drop(nav::open(&store).unwrap());
    let resolver = Resolver::open_indexed(&store).unwrap().unwrap();
    let _ = nav::take_phrase_runs();
    for query in ["foo_baz", "foo_bar_bar_baz"] {
        let _ = nav::take_phrase_runs();
        match resolver.resolve(query, NameSpace::All) {
            Err(ResolveError::UnknownName { .. }) => {}
            other => panic!("{query}: {other:?}"),
        }
        let runs = nav::take_phrase_runs();
        assert_eq!(runs, 0, "{query}: {runs} trigram statements run");
    }
    // A typo in a name with a rare part is found; some piece is run.
    let mut runs = 0;
    for (typo, expected) in [
        ("xoo_bar_baz_0002500", "foo_bar_baz_0002500"),
        ("_imp_0003x", "import:_imp_00030"),
        ("xsym_00030", "_sym_00030"),
    ] {
        let _ = nav::take_phrase_runs();
        match resolver.resolve(typo, NameSpace::All) {
            Err(ResolveError::UnknownName { suggestions, .. }) => {
                assert_eq!(
                    suggestions.first().map(String::as_str),
                    Some(expected),
                    "{typo}: {suggestions:?}"
                );
            }
            other => panic!("{typo}: {other:?}"),
        }
        runs += nav::take_phrase_runs();
    }
    assert!(runs > 0, "no piece was run for any typo");
}

/// Readable forms of the names of [`large_project`] with the prefix
/// `_ZN3foo3bar10fn_`: `_ZN3foo3bar10fn_0001234` is shown as
/// `foo::bar::fn_0001234()`. Its trigrams `o::`, `::b` and `:fn` are in
/// the readable form of every function and in no raw name.
fn mangled_display(name: &str) -> Option<String> {
    let number = name.strip_prefix("_ZN3foo3bar10fn_")?;
    Some(format!("foo::bar::fn_{number}()"))
}

const MANGLED_SHOWN: nav::NameDisplay<'static> = nav::NameDisplay {
    id: "resolve-mangled-1",
    render: &mangled_display,
};

/// The trigrams of a piece are counted in the readable column too (so that
/// the limit of the count stops a trigram that only the readable forms
/// have, which would else be visited in every row that has it). The
/// counts are not a filter on the answer: a typo of a mangled name in a
/// project that has readable forms still suggests the near name first.
/// The cost of the count is not seen by the counters of this module; it is
/// shown by timing the CLI.
#[test]
fn a_typo_of_a_mangled_name_still_suggests_the_near_name_with_readable_forms() {
    let dir = tempfile::tempdir().unwrap();
    // More functions than the matches of a probe (2,048).
    let store = large_project(dir.path(), "_ZN3foo3bar10fn_", 5_000, 50, 50);
    drop(nav::open_with(&store, &MANGLED_SHOWN).unwrap());
    let resolver = Resolver::open_indexed(&store).unwrap().unwrap();
    let cases = [
        ("_ZN3foo3bar10fn_0001x234", "_ZN3foo3bar10fn_0001234"),
        ("xN3foo3bar10fn_0001234", "_ZN3foo3bar10fn_0001234"),
        ("_ZN3foo3bar10fn_0001234x", "_ZN3foo3bar10fn_0001234"),
    ];
    for (typo, expected) in cases {
        let (suggestions, steps) = suggestions_and_work(&resolver, typo);
        assert_eq!(
            suggestions.first().map(String::as_str),
            Some(expected),
            "{typo}: {suggestions:?}"
        );
        assert!(steps < STEP_BOUND, "{typo}: {steps} steps");
    }
}
}
