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
