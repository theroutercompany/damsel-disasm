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
