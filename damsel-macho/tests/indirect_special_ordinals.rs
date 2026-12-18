//! A symbol with two bind slots (called, and its address stored in data) in
//! a two-level image with classic binds and special library ordinals must
//! load cleanly: no load diagnostic, named stubs, and imports that agree
//! with the bind streams.
//!
//! The fixtures are built by `fixtures/build-fixtures.sh` (see the README).

use damsel_core::BinaryImage;
use damsel_macho::load_bytes;
use std::path::{Path, PathBuf};

fn load(name: &str) -> BinaryImage {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(name);
    let bytes = std::fs::read(path).unwrap_or_else(|error| panic!("read fixture {name}: {error}"));
    load_bytes(Some(name.to_string()), bytes)
        .unwrap_or_else(|error| panic!("{name} must load: {error}"))
}

fn assert_clean(image: &BinaryImage, name: &str, symbol: &str, dylib: &str) {
    assert!(
        image.diagnostics().is_empty(),
        "{name}: unexpected load diagnostics {:?}",
        image.diagnostics()
    );
    // The symbol has several import rows, the shape that made the
    // indirect symbol lookup ambiguous.
    let rows = image
        .imports()
        .iter()
        .filter(|import| import.name == symbol)
        .count();
    assert!(rows >= 2, "{name}: {symbol} must have two import rows");
    // Every named bind is an import of the same library.
    for binding in image
        .dyld()
        .import_bindings
        .iter()
        .filter(|binding| !binding.name.is_empty())
    {
        assert!(
            image
                .imports()
                .iter()
                .any(|import| import.name == binding.name && import.dylib == binding.dylib),
            "{name}: bind {} from {} is not among the imports",
            binding.name,
            binding.dylib
        );
    }
    assert!(
        image
            .imports()
            .iter()
            .any(|import| import.name == symbol && import.dylib == dylib),
        "{name}: {symbol} must import from {dylib}"
    );
    // The stubs keep their names.
    let stubs = &image.dyld().stubs;
    assert!(!stubs.is_empty(), "{name}: stubs are expected");
    assert!(
        stubs.iter().any(
            |stub| stub.name.as_deref() == Some(symbol) && stub.dylib.as_deref() == Some(dylib)
        ),
        "{name}: a stub must be named {symbol} in {dylib}: {stubs:?}"
    );
}

#[test]
fn dynamic_lookup_symbol_with_two_slots_loads_cleanly() {
    let image = load("dual-slot-lookup");
    assert_clean(&image, "dual-slot-lookup", "_dual_fn", "flat-lookup");
    assert!(
        image
            .imports()
            .iter()
            .any(|import| import.name == "_dual_var" && import.dylib == "flat-lookup")
    );
}

#[test]
fn bundle_loader_symbol_with_two_slots_loads_cleanly() {
    let image = load("dual-slot-plugin");
    assert_clean(
        &image,
        "dual-slot-plugin",
        "_dual_host_fn",
        "main-executable",
    );
    assert!(
        image
            .imports()
            .iter()
            .any(|import| import.name == "_dual_host_var" && import.dylib == "main-executable")
    );
}

#[test]
fn flat_namespace_symbol_with_two_slots_loads_cleanly() {
    // No MH_TWOLEVEL: the symbols carry no library ordinal, so the indirect
    // symbol lookup has no library to match and collapses the rows of one
    // library. Before the change this image was rejected as ambiguous.
    let image = load("dual-slot-flat");
    assert_clean(&image, "dual-slot-flat", "_dual_fn", "flat-lookup");
    assert!(
        image
            .imports()
            .iter()
            .any(|import| import.name == "_dual_var" && import.dylib == "flat-lookup")
    );
}

/// Turns every dynamic-lookup symbol of a 64-bit little-endian image with
/// classic binds into a symbol of the image itself (ordinal 0), in both
/// places that hold it: the high byte of `n_desc` of the undefined symbols
/// (0xfe to 0) and the special-ordinal bind opcode of the bind and lazy
/// bind streams (`BIND_OPCODE_SET_DYLIB_SPECIAL_IMM` -2 to 0). The scan
/// rewrites every byte 0x3e it finds in the streams, and it is only safe
/// for the fixture it is used on, `dual-slot-lookup`, where the test
/// asserts the result; it does not parse the opcodes.
/// Returns the number of patched symbols and opcodes.
fn make_lookups_self(image: &mut [u8]) -> (usize, usize) {
    fn u32_at(image: &[u8], at: usize) -> usize {
        u32::from_le_bytes(image[at..at + 4].try_into().unwrap()) as usize
    }
    let (mut at, mut symbols, mut opcodes) = (32, 0, 0);
    let mut streams = Vec::new();
    let mut undefined = (0, 0);
    let mut symtab = (0, 0);
    for _ in 0..u32_at(image, 16) {
        let (cmd, size) = (u32_at(image, at), u32_at(image, at + 4));
        match cmd {
            0x2 => symtab = (u32_at(image, at + 8), u32_at(image, at + 12)),
            0xb => undefined = (u32_at(image, at + 24), u32_at(image, at + 28)),
            0x22 | 0x8000_0022 => {
                streams.push((u32_at(image, at + 16), u32_at(image, at + 20)));
                streams.push((u32_at(image, at + 32), u32_at(image, at + 36)));
            }
            _ => {}
        }
        at += size;
    }
    for i in undefined.0..undefined.0 + undefined.1 {
        let entry = symtab.0 + i * 16;
        if image[entry + 7] == 0xfe {
            image[entry + 7] = 0;
            symbols += 1;
        }
    }
    for (offset, size) in streams {
        for byte in &mut image[offset..offset + size] {
            if *byte == 0x3e {
                *byte = 0x30;
                opcodes += 1;
            }
        }
    }
    (symbols, opcodes)
}

#[test]
fn self_ordinal_symbol_with_two_slots_loads_cleanly() {
    // Ordinal 0 on the indirect symbol path: a classic image with a symbol
    // of two slots, whose ordinal and bind opcodes are patched to `self`.
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/dual-slot-lookup");
    let mut data = std::fs::read(path).expect("read fixture");
    let (symbols, opcodes) = make_lookups_self(&mut data);
    assert!(
        symbols >= 1 && opcodes >= 2,
        "{symbols} symbols, {opcodes} opcodes"
    );
    let image = load_bytes(None, data).expect("ordinal 0 must load");
    assert_clean(&image, "dual-slot-lookup (self)", "_dual_fn", "self");
}
