//! Reads on the navigation index that a coverage overview needs: the
//! function starts of an address range, and the strings and the
//! reference targets of a range counted per bucket in the index itself.

use damsel_project::nav;
use damsel_project::{
    AddressSpaceId, AnalysisFact, AnalysisProjectMeta, AnalysisSourceKind, Confidence, Create,
    FactKind, FactProvenance, ObjectId, ProjectId, SourceRecord, StoreHandle, TypedStore,
    open_store,
};
use std::collections::BTreeSet;

const HIGH: u64 = 0xffff_fe00_0700_0000;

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

/// Functions with a seed and a bound (0x1000), with a seed only (0x1100),
/// with a bound only (0x1200) and with two bounds (0x1300, the longer
/// one counts); the same function seeded by a second source; strings and
/// references with targets that are addresses, and some that are not.
fn project(dir: &std::path::Path) -> StoreHandle {
    let db = dir.join("p.damsel").join("project.db");
    let meta = AnalysisProjectMeta {
        project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bc9"),
        name: "nav-coverage-fixture".to_string(),
        analyzer_version: "0.1.0".to_string(),
    };
    let mut store = open_store(&db, Create::New, &meta).unwrap();
    let first = source(&mut store, "first");
    let second = source(&mut store, "second");
    store.begin_batch().unwrap();
    put(
        &mut store,
        first,
        "function:0x1000",
        "seed",
        "function_starts",
    );
    put(
        &mut store,
        first,
        "function:0x1000",
        "function_bound",
        "0x1000-0x1040|stop=return",
    );
    put(
        &mut store,
        second,
        "function:0x1000",
        "seed",
        "function_starts",
    );
    put(
        &mut store,
        first,
        "function:0x1100",
        "seed",
        "symbol_table|name=_seeded|size=0",
    );
    put(
        &mut store,
        first,
        "function:0x1200",
        "function_bound",
        "0x1200-0x1210|stop=return",
    );
    put(
        &mut store,
        first,
        "function:0x1300",
        "seed",
        "function_starts",
    );
    put(
        &mut store,
        first,
        "function:0x1300",
        "function_bound",
        "0x1300-0x1310|stop=return",
    );
    put(
        &mut store,
        first,
        "function:0x1300",
        "function_bound",
        "0x1300-0x1330|stop=jump",
    );
    // An empty bound is no bound.
    put(
        &mut store,
        first,
        "function:0x1400",
        "seed",
        "function_starts",
    );
    put(
        &mut store,
        first,
        "function:0x1400",
        "function_bound",
        "0x1400-0x1400|stop=return",
    );
    // Above 2^63.
    put(
        &mut store,
        first,
        &format!("function:{HIGH:#x}"),
        "seed",
        "function_starts",
    );
    put(
        &mut store,
        first,
        &format!("function:{HIGH:#x}"),
        "function_bound",
        &format!("{HIGH:#x}-{:#x}|stop=return", HIGH + 0x20),
    );

    for address in [0x2000u64, 0x2004, 0x2010, 0x2fff, 0x3000, HIGH + 8] {
        put(
            &mut store,
            first,
            &format!("string:{address:#x}"),
            "string",
            "utf8|len=3",
        );
    }
    // The same string from a second source is one string.
    put(&mut store, second, "string:0x2004", "string", "utf8|len=3");

    // Targets: 0x1100 twice (two instructions), 0x2004 and 0x2010 once,
    // a target that is not an address, and one above 2^63.
    put(
        &mut store,
        first,
        "instruction:0x1010",
        "xref",
        "call|to=function:0x1100",
    );
    put(
        &mut store,
        first,
        "instruction:0x1020",
        "xref",
        "call|to=function:0x1100",
    );
    put(
        &mut store,
        first,
        "instruction:0x1030",
        "xref",
        "data|to=data:0x2004",
    );
    put(
        &mut store,
        first,
        "instruction:0x1034",
        "xref",
        "data|to=data:0x2010",
    );
    put(
        &mut store,
        first,
        "instruction:0x1038",
        "xref",
        "call|to=import:_malloc",
    );
    put(
        &mut store,
        first,
        "instruction:0x103c",
        "xref",
        "branch|to=register:x8",
    );
    put(
        &mut store,
        first,
        "instruction:0x1040",
        "xref",
        &format!("data|to=data:{:#x}", HIGH + 8),
    );
    store.commit_batch().unwrap();
    store
}

#[test]
fn function_starts_are_seeds_and_bounds_with_the_widest_bound() {
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    let (index, _) = nav::open(&store).unwrap();

    let below = vec![
        (0x1000, Some(0x1040)),
        (0x1100, None),
        (0x1200, Some(0x1210)),
        (0x1300, Some(0x1330)),
        (0x1400, None),
    ];
    assert_eq!(index.function_starts_in(0, 0x2000).unwrap(), below);
    assert_eq!(
        index.function_starts_in(HIGH, HIGH + 0x40).unwrap(),
        vec![(HIGH, Some(HIGH + 0x20))]
    );
    // A range wider than 2^63 - 1 bytes is cut to that width.
    assert_eq!(index.function_starts_in(0, u64::MAX).unwrap(), below);
    // The start is in the range, the end is not.
    let starts = |start, end| -> Vec<u64> {
        index
            .function_starts_in(start, end)
            .unwrap()
            .into_iter()
            .map(|(address, _)| address)
            .collect()
    };
    assert_eq!(starts(0x1000, 0x1100), vec![0x1000]);
    assert_eq!(starts(0x1001, 0x1101), vec![0x1100]);
    assert_eq!(starts(0x1100, 0x1300), vec![0x1100, 0x1200]);
    assert_eq!(starts(HIGH - 1, HIGH + 1), vec![HIGH]);
    assert_eq!(starts(HIGH + 1, HIGH + 0x100), Vec::<u64>::new());
    assert_eq!(starts(0x1000, 0x1000), Vec::<u64>::new());
    assert_eq!(starts(0x2000, 0x1000), Vec::<u64>::new());
}

#[test]
fn strings_are_counted_per_bucket() {
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    let (index, _) = nav::open(&store).unwrap();

    // 0x2000..0x3000 in buckets of 0x400: 0x2000, 0x2004 and 0x2010 in
    // the first, 0x2fff in the last; 0x3000 is past the end.
    assert_eq!(
        index.string_buckets(0x2000, 0x3000, 0x400, 4).unwrap(),
        vec![3, 0, 0, 1]
    );
    // One bucket: the total.
    assert_eq!(
        index.string_buckets(0x2000, 0x3000, 0x1000, 1).unwrap(),
        vec![4]
    );
    assert_eq!(
        index.string_buckets(0x2000, 0x3001, 0x1001, 1).unwrap(),
        vec![5]
    );
    // A bucket of one byte; the last bucket is shorter.
    assert_eq!(
        index.string_buckets(0x2000, 0x2007, 3, 3).unwrap(),
        vec![1, 1, 0]
    );
    // Above 2^63, and across it.
    assert_eq!(
        index.string_buckets(HIGH, HIGH + 0x10, 8, 2).unwrap(),
        vec![0, 1]
    );
    assert_eq!(
        index
            .string_buckets(0x7fff_ffff_ffff_fff0, 0x8000_0000_0000_0010, 0x10, 2)
            .unwrap(),
        vec![0, 0]
    );
    // An empty range has no buckets to fill.
    assert_eq!(
        index.string_buckets(0x2000, 0x2000, 1, 0).unwrap(),
        Vec::<u64>::new()
    );
}

#[test]
fn reference_targets_are_distinct_addresses_per_bucket() {
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    let (index, _) = nav::open(&store).unwrap();

    // 0x1100 is the target of two instructions and counts once.
    assert_eq!(
        index.xref_target_buckets(0x1000, 0x1200, 0x100, 2).unwrap(),
        vec![0, 1]
    );
    assert_eq!(
        index.xref_target_buckets(0x1000, 0x1200, 0x200, 1).unwrap(),
        vec![1]
    );
    // 0x2004 and 0x2010, in the first and the last of three buckets.
    assert_eq!(
        index.xref_target_buckets(0x2000, 0x2018, 8, 3).unwrap(),
        vec![1, 0, 1]
    );
    // A target that is not an address (an import, a register) is in no
    // bucket; one above 2^63 is.
    assert_eq!(
        index.xref_target_buckets(HIGH, HIGH + 0x10, 8, 2).unwrap(),
        vec![0, 1]
    );
    // Every address target below 2^62 is one of the three.
    assert_eq!(
        index
            .xref_target_buckets(0, 0x4000_0000_0000_0000, 0x4000_0000_0000_0000, 1)
            .unwrap(),
        vec![3]
    );
}

#[test]
fn buckets_agree_with_a_scan_of_the_rows() {
    let dir = tempfile::tempdir().unwrap();
    let store = project(dir.path());
    let (index, _) = nav::open(&store).unwrap();

    let strings: BTreeSet<u64> = index
        .strings(None, None, usize::MAX)
        .unwrap()
        .into_iter()
        .map(|string| string.address)
        .collect();
    for (start, end) in [
        (0x2000u64, 0x3001u64),
        (0x1fff, 0x2005),
        (HIGH, HIGH + 0x10),
    ] {
        for bucket_bytes in [1u64, 2, 3, 7, 0x100, 0x1001] {
            let buckets = ((end - start).div_ceil(bucket_bytes)) as usize;
            let mut expected = vec![0u64; buckets];
            for address in strings.range(start..end) {
                expected[((address - start) / bucket_bytes) as usize] += 1;
            }
            assert_eq!(
                index
                    .string_buckets(start, end, bucket_bytes, buckets)
                    .unwrap(),
                expected,
                "{start:#x}..{end:#x} by {bucket_bytes:#x}"
            );
        }
    }
}
