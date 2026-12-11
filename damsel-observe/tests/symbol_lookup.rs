//! The address lookup rules of `SymbolIndex`, on a table written by
//! hand for this test (the addresses and names are invented; the same
//! rules run on a real file in `live_snapshot.rs`).

use damsel_observe::SymbolIndex;

fn index() -> SymbolIndex {
    let entries = [
        (0x1000_u64, 0x100_u64, "outer"),
        (0x1010, 0x08, "inner"), // a sized symbol that starts inside `outer`
        (0x1100, 0, "label"),    // size unknown
        (0x1200, 0x20, "last"),
        (0x1200, 0, "last_alias"),
        (0x3000, 0, "second_section_label"),
    ];
    SymbolIndex::from_entries(
        entries
            .into_iter()
            .map(|(address, size, name)| (address, size, name.to_string())),
        [(0x1000, 0x1400), (0x3000, 0x3100)],
    )
}

fn found(address: u64) -> Option<(String, u64)> {
    index().lookup(address).map(|hit| (hit.name, hit.offset))
}

fn at(name: &str, offset: u64) -> Option<(String, u64)> {
    Some((name.to_string(), offset))
}

#[test]
fn one_entry_per_address_the_sized_name_first() {
    assert_eq!(index().len(), 5);
    assert_eq!(found(0x1200), at("last", 0));
}

#[test]
fn an_address_inside_a_sized_symbol_is_found() {
    assert_eq!(found(0x1000), at("outer", 0));
    assert_eq!(found(0x100f), at("outer", 0xf));
    assert_eq!(found(0x1010), at("inner", 0));
    assert_eq!(found(0x1017), at("inner", 7));
    assert_eq!(found(0x121f), at("last", 0x1f));
    assert_eq!(found(0xfff), None);
}

#[test]
fn an_address_past_a_nested_symbol_belongs_to_the_symbol_around_it() {
    assert_eq!(found(0x1018), at("outer", 0x18));
    assert_eq!(found(0x10ff), at("outer", 0xff));
}

#[test]
fn a_symbol_of_unknown_size_reaches_to_the_next_symbol_in_its_code_range() {
    assert_eq!(found(0x1100), at("label", 0));
    assert_eq!(found(0x11ff), at("label", 0xff));
    assert_eq!(found(0x3050), at("second_section_label", 0x50));
    assert_eq!(found(0x30ff), at("second_section_label", 0xff));
}

#[test]
fn a_symbol_of_unknown_size_does_not_reach_past_its_code_range() {
    // The end of the code range, the gap after it, and data far above.
    assert_eq!(found(0x3100), None);
    assert_eq!(found(0x3101), None);
    assert_eq!(found(0x5000), None);
    assert_eq!(found(u64::MAX), None);
}

#[test]
fn an_address_past_the_end_of_a_sized_symbol_is_in_no_symbol() {
    // Past `last`, still inside the code range: `label` reaches only to
    // the next symbol, and `outer` ends at 0x1100.
    assert_eq!(found(0x1220), None);
    assert_eq!(found(0x13ff), None);
    assert_eq!(found(0x1400), None);
    assert_eq!(found(0x2000), None);
}

/// An index with `sections` code ranges of 0x800 bytes, 0x1000 apart,
/// and one symbol of unknown size at the start of the last one.
fn many_sections(sections: u64) -> (SymbolIndex, u64) {
    let last = (sections - 1) * 0x1000;
    let index = SymbolIndex::from_entries(
        [(last, 0_u64, "label".to_string())],
        (0..sections).map(|section| (section * 0x1000, section * 0x1000 + 0x800)),
    );
    (index, last)
}

fn time_of_lookups(index: &SymbolIndex, last: u64, lookups: u64) -> std::time::Duration {
    let mut best = std::time::Duration::MAX;
    for _ in 0..5 {
        let started = std::time::Instant::now();
        let mut hits = 0_u64;
        for step in 0..lookups {
            if index.lookup(last + 0x10 + step % 0x700).is_some() {
                hits += 1;
            }
        }
        assert_eq!(hits, lookups);
        best = best.min(started.elapsed());
    }
    best
}

#[test]
fn a_symbol_of_unknown_size_costs_the_same_with_4096_code_sections_as_with_one() {
    // 1,280,000 frames in the symbol of a file with 4,096 executable
    // sections take about the time of one section: the bound is 5 times
    // (best of five rounds each), far above what a busy machine adds
    // and far below the 177 times of a search over every section.
    const FRAMES: u64 = 1_280_000;
    let (one, one_last) = many_sections(1);
    let (many, many_last) = many_sections(4_096);
    let with_one = time_of_lookups(&one, one_last, FRAMES);
    let with_many = time_of_lookups(&many, many_last, FRAMES);
    assert!(
        with_many <= with_one * 5,
        "4,096 sections took {with_many:?}, one section {with_one:?}"
    );
    // The answers do not change: past the end of the section, none.
    assert!(many.lookup(many_last + 0x800).is_none());
    assert!(many.lookup(many_last + 0x7ff).is_some());
}
