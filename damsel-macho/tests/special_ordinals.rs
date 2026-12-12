//! Two-level images whose undefined symbols use the special library
//! ordinals must load, and their imports must name the same libraries as
//! the bind streams do.
//!
//! The fixtures are built by `fixtures/build-fixtures.sh` (see the README):
//! `-undefined dynamic_lookup` gives ordinal 0xfe, `-bundle_loader` gives
//! ordinal 0xff. Ordinal 0 (SELF_LIBRARY_ORDINAL) has no linker switch, so
//! that test rewrites the ordinal of one symbol in a copy of a
//! fixture, in the symbol table and in the chained imports.

use damsel_macho::load_bytes;
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(name)
}

fn bytes(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap_or_else(|error| panic!("read fixture {name}: {error}"))
}

fn dylib_of(image: &damsel_core::BinaryImage, name: &str) -> Vec<String> {
    image
        .imports()
        .iter()
        .filter(|import| import.name == name)
        .map(|import| import.dylib.clone())
        .collect()
}

fn assert_dynamic_lookup(fixture_name: &str) {
    let image = load_bytes(Some(fixture_name.to_string()), bytes(fixture_name))
        .unwrap_or_else(|error| panic!("{fixture_name} must load: {error}"));
    for symbol in ["_dl_missing_a", "_dl_missing_b"] {
        assert_eq!(
            dylib_of(&image, symbol),
            ["flat-lookup"],
            "{fixture_name}: {symbol}"
        );
    }
    assert_bindings_agree(&image);
}

/// Every named bind of the bind-stream view is an import with the same
/// library name.
fn assert_bindings_agree(image: &damsel_core::BinaryImage) {
    for binding in &image.dyld().import_bindings {
        if binding.name.is_empty() {
            continue;
        }
        assert!(
            image
                .imports()
                .iter()
                .any(|import| import.name == binding.name && import.dylib == binding.dylib),
            "bind {} from {} is not among the imports",
            binding.name,
            binding.dylib
        );
    }
}

#[test]
fn dynamic_lookup_ordinal_loads_with_classic_binds() {
    assert_dynamic_lookup("dynamic-lookup-classic");
}

#[test]
fn dynamic_lookup_ordinal_loads_with_chained_fixups() {
    assert_dynamic_lookup("dynamic-lookup-chained");
    let image = load_bytes(None, bytes("dynamic-lookup-chained")).unwrap();
    assert!(image.dyld().has_chained_fixups);
    assert!(
        image
            .dyld()
            .import_bindings
            .iter()
            .any(|binding| binding.name == "_dl_missing_a" && binding.dylib == "flat-lookup"),
        "the chained fixups name the symbol with the flat-lookup library"
    );
}

#[test]
fn bundle_loader_ordinal_loads_as_main_executable() {
    let image = load_bytes(None, bytes("bundle-loader-plugin"))
        .unwrap_or_else(|error| panic!("a bundle with a bundle loader must load: {error}"));
    assert_eq!(dylib_of(&image, "_host_symbol"), ["main-executable"]);
    assert_bindings_agree(&image);
}

/// Sets the library ordinal of the named symbol of a 64-bit little-endian
/// Mach-O image with chained fixups, in both places that hold it: the high
/// byte of `n_desc` in the symbol table, and the low byte of the entry in
/// the chained imports table (format 1, `DYLD_CHAINED_IMPORT`).
fn set_ordinal(image: &mut [u8], symbol: &str, ordinal: u8) {
    fn u32_at(image: &[u8], at: usize) -> usize {
        u32::from_le_bytes(image[at..at + 4].try_into().unwrap()) as usize
    }
    fn name_at(image: &[u8], at: usize) -> &[u8] {
        let end = image[at..].iter().position(|byte| *byte == 0).unwrap();
        &image[at..at + end]
    }
    let (mut at, mut found) = (32, 0);
    for _ in 0..u32_at(image, 16) {
        let (cmd, size) = (u32_at(image, at), u32_at(image, at + 4));
        if cmd == 0x2 {
            let (symoff, nsyms, stroff) = (
                u32_at(image, at + 8),
                u32_at(image, at + 12),
                u32_at(image, at + 16),
            );
            for i in 0..nsyms {
                let entry = symoff + i * 16;
                if name_at(image, stroff + u32_at(image, entry)) == symbol.as_bytes() {
                    image[entry + 7] = ordinal;
                    found += 1;
                }
            }
        } else if cmd == 0x8000_0034 {
            let base = u32_at(image, at + 8);
            let (imports, symbols, count) = (
                base + u32_at(image, base + 8),
                base + u32_at(image, base + 12),
                u32_at(image, base + 16),
            );
            assert_eq!(u32_at(image, base + 20), 1, "DYLD_CHAINED_IMPORT");
            for i in 0..count {
                let entry = imports + i * 4;
                let name = symbols + (u32_at(image, entry) >> 9);
                if name_at(image, name) == symbol.as_bytes() {
                    image[entry] = ordinal;
                    found += 1;
                }
            }
        }
        at += size;
    }
    assert_eq!(
        found, 2,
        "symbol {symbol} in the symbol table and the imports"
    );
}

#[test]
fn self_library_ordinal_loads_as_self() {
    let mut data = bytes("dynamic-lookup-chained");
    set_ordinal(&mut data, "_dl_missing_b", 0);
    let image = load_bytes(None, data).expect("an undefined symbol with ordinal 0 must load");
    assert_eq!(dylib_of(&image, "_dl_missing_b"), ["self"]);
    assert_bindings_agree(&image);
    assert_eq!(dylib_of(&image, "_dl_missing_a"), ["flat-lookup"]);
}
