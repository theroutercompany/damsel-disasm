//! Two symbols whose names differ only in case, with 254 libraries: `_ml_F7`
//! is looked up dynamically (symbol-table ordinal 0xfe) and `_ml_f7` is bound
//! from library 7. `classic-many-libs-fold` has classic binds. The exact name
//! decides the ambiguous ordinal; the other symbol that folds to the same name
//! must not make the whole indirect symbol table ambiguous.

use damsel_core::BinaryImage;
use damsel_macho::load_bytes;
use std::path::{Path, PathBuf};

fn load() -> BinaryImage {
    let path: PathBuf =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bin/classic-many-libs-fold");
    load_bytes(None, std::fs::read(path).expect("read fixture"))
        .expect("classic-many-libs-fold must load")
}

#[test]
fn a_folded_name_collision_does_not_skip_the_indirect_symbol_table() {
    let image = load();
    assert!(image.diagnostics().is_empty(), "{:?}", image.diagnostics());
}

#[test]
fn the_exact_name_decides_the_stub_libraries() {
    let image = load();
    for (name, dylib) in [("_ml_F7", "flat-lookup"), ("_ml_f7", "@rpath/libml7.dylib")] {
        let stub = image
            .dyld()
            .stubs
            .iter()
            .find(|stub| stub.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("no stub for {name}"));
        assert_eq!(stub.dylib.as_deref(), Some(dylib), "{name}");
        let rows = image
            .imports()
            .iter()
            .filter(|import| import.name == name)
            .map(|import| import.dylib.as_str())
            .collect::<Vec<_>>();
        assert!(!rows.is_empty(), "no import row for {name}");
        assert!(rows.iter().all(|found| *found == dylib), "{name}: {rows:?}");
    }
}
