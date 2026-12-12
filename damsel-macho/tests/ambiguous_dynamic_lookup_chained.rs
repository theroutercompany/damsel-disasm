//! The ambiguous symbol-table ordinal 0xfe (254 or more libraries) with
//! chained fixups. `chained-many-libs-254` links 254 dylibs with
//! `-fixup_chains`: `_ml_missing` is looked up dynamically, and ld64.lld
//! truncates the ordinal of `_ml_f254` (library 254) to the 8-bit chained
//! ordinal -2, so the chained import table names flat lookup for both. There
//! are no bind opcodes. The chained imports decide, as the bind rows do for
//! `classic-many-libs`; the 254th library is not invented for either symbol.

use damsel_core::BinaryImage;
use damsel_macho::load_bytes;
use std::path::{Path, PathBuf};

fn load() -> BinaryImage {
    let path: PathBuf =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/chained-many-libs-254");
    load_bytes(None, std::fs::read(path).expect("read fixture"))
        .expect("chained-many-libs-254 must load")
}

fn dylibs_of(image: &BinaryImage, name: &str) -> Vec<String> {
    let mut dylibs = image
        .imports()
        .iter()
        .filter(|import| import.name == name)
        .map(|import| import.dylib.clone())
        .collect::<Vec<_>>();
    dylibs.sort();
    dylibs
}

#[test]
fn chained_imports_decide_the_ambiguous_ordinal() {
    let image = load();
    assert!(image.diagnostics().is_empty(), "{:?}", image.diagnostics());
    for name in ["_ml_missing", "_ml_f254"] {
        let dylibs = dylibs_of(&image, name);
        assert!(!dylibs.is_empty(), "no import row for {name}");
        assert!(
            dylibs.iter().all(|dylib| dylib == "flat-lookup"),
            "{name}: {dylibs:?}"
        );
    }
    assert!(
        image
            .imports()
            .iter()
            .all(|import| !import.dylib.contains("libml254")),
        "phantom 254th-library row: {:?}",
        image.imports()
    );
}

#[test]
fn chained_imports_name_the_stubs_and_do_not_split_the_bindings() {
    let image = load();
    for name in ["_ml_missing", "_ml_f254"] {
        let stub = image
            .dyld()
            .stubs
            .iter()
            .find(|stub| stub.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("no stub for {name}"));
        assert_eq!(stub.dylib.as_deref(), Some("flat-lookup"), "{name}");
        let bound = image
            .dyld()
            .import_bindings
            .iter()
            .filter(|binding| binding.name == name)
            .map(|binding| binding.dylib.as_str())
            .collect::<Vec<_>>();
        assert!(!bound.is_empty(), "no bind for {name}");
        assert!(
            bound.iter().all(|found| *found == "flat-lookup"),
            "{name}: {bound:?}"
        );
    }
}
