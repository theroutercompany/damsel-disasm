//! With 254 or more linked libraries the symbol-table ordinal 0xfe is
//! ambiguous: it is the 254th library or dynamic lookup. The bind row of the
//! symbol decides. `classic-many-libs` links 254 dylibs with classic binds:
//! `_ml_f254` is bound from library 254 and `_ml_missing` by dynamic lookup,
//! and both carry 0xfe in the symbol table.

use damsel_core::BinaryImage;
use damsel_macho::load_bytes;
use std::path::{Path, PathBuf};

const LIB254: &str = "@rpath/libml254.dylib";

fn load() -> BinaryImage {
    let path: PathBuf =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/classic-many-libs");
    load_bytes(None, std::fs::read(path).expect("read fixture"))
        .expect("classic-many-libs must load")
}

fn dylibs_of(image: &BinaryImage, name: &str) -> Vec<String> {
    let mut dylibs = image
        .imports()
        .iter()
        .filter(|import| import.name == name)
        .map(|import| import.dylib.clone())
        .collect::<Vec<_>>();
    dylibs.sort();
    dylibs.dedup();
    dylibs
}

#[test]
fn ambiguous_ordinal_is_decided_by_the_bind_rows() {
    let image = load();
    assert!(image.diagnostics().is_empty(), "{:?}", image.diagnostics());
    assert_eq!(dylibs_of(&image, "_ml_f254"), vec![LIB254.to_string()]);
    assert_eq!(
        dylibs_of(&image, "_ml_missing"),
        vec!["flat-lookup".to_string()]
    );
    assert_eq!(
        dylibs_of(&image, "dyld_stub_binder"),
        vec!["flat-lookup".to_string()]
    );
}

#[test]
fn ambiguous_ordinal_names_the_stubs_and_bindings_by_the_bind_rows() {
    let image = load();
    let stub_dylib = |name: &str| {
        image
            .dyld()
            .stubs
            .iter()
            .find(|stub| stub.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("no stub for {name}"))
            .dylib
            .clone()
    };
    assert_eq!(stub_dylib("_ml_f254").as_deref(), Some(LIB254));
    assert_eq!(stub_dylib("_ml_missing").as_deref(), Some("flat-lookup"));
    for (name, dylib) in [
        ("_ml_f254", LIB254),
        ("_ml_missing", "flat-lookup"),
        ("dyld_stub_binder", "flat-lookup"),
    ] {
        let bound = image
            .dyld()
            .import_bindings
            .iter()
            .filter(|binding| binding.name == name)
            .map(|binding| binding.dylib.as_str())
            .collect::<Vec<_>>();
        assert!(!bound.is_empty(), "no bind for {name}");
        assert!(
            bound.iter().all(|found| *found == dylib),
            "{name}: {bound:?}"
        );
    }
}
