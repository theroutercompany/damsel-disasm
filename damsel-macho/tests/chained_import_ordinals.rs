//! The 8-bit library ordinal of a chained import is a one-based library
//! index; only the values above 0xf0 are the special ordinals, as in dyld.
//! `chained-many-libs` links 200 dylibs, so its ordinals pass 127.

use damsel_macho::load_bytes;
use std::path::{Path, PathBuf};

#[test]
fn chained_import_ordinal_past_127_names_the_library() {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join("chained-many-libs");
    let image = load_bytes(None, std::fs::read(path).expect("read fixture"))
        .expect("chained-many-libs must load");
    assert!(image.dyld().has_chained_fixups);
    let dylib_of = |name: &str| {
        image
            .dyld()
            .import_bindings
            .iter()
            .find(|binding| binding.name == name)
            .unwrap_or_else(|| panic!("no bind for {name}"))
            .dylib
            .clone()
    };
    assert_eq!(dylib_of("_ml_f1"), "@rpath/libml1.dylib");
    assert_eq!(dylib_of("_ml_f130"), "@rpath/libml130.dylib");
    assert_eq!(dylib_of("_ml_f200"), "@rpath/libml200.dylib");
    assert_eq!(dylib_of("_ml_missing"), "flat-lookup");
}
