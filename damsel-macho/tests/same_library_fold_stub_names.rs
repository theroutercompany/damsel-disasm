//! Three imports of one library whose names differ only in case and in
//! leading underscores (`_exit_like`, `__exit_like`, `_Exit_like`; real
//! pairs are `_exit` and `__exit` of libSystem). The import rows keep the
//! exact names; the stubs and the indirect-symbol bindings must do too, and
//! must not take the name of the first of the three. Fixtures:
//! `same-lib-fold-classic` (bind opcodes) and `same-lib-fold-chained`
//! (chained fixups), built from `fixtures/src/same-lib-fold.c`.

use damsel_core::BinaryImage;
use damsel_macho::load_bytes;
use std::path::{Path, PathBuf};

const LIBRARY: &str = "@rpath/libslf.dylib";
const NAMES: [&str; 3] = ["_exit_like", "__exit_like", "_Exit_like"];

fn load(fixture: &str) -> BinaryImage {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(fixture);
    load_bytes(None, std::fs::read(path).expect("read fixture"))
        .unwrap_or_else(|error| panic!("{fixture} must load: {error}"))
}

fn check(fixture: &str) {
    let image = load(fixture);
    assert!(
        image.diagnostics().is_empty(),
        "{fixture}: {:?}",
        image.diagnostics()
    );
    for name in NAMES {
        let rows = image
            .imports()
            .iter()
            .filter(|import| import.name == name)
            .collect::<Vec<_>>();
        assert!(!rows.is_empty(), "{fixture}: no import row for {name}");
        assert!(
            rows.iter().all(|import| import.dylib == LIBRARY),
            "{fixture}: {name}: {rows:?}"
        );
        let stubs = image
            .dyld()
            .stubs
            .iter()
            .filter(|stub| stub.name.as_deref() == Some(name))
            .collect::<Vec<_>>();
        assert_eq!(
            stubs.len(),
            1,
            "{fixture}: expected one stub named {name}: {:?}",
            image.dyld().stubs
        );
        assert_eq!(
            stubs[0].dylib.as_deref(),
            Some(LIBRARY),
            "{fixture}: {name}"
        );
    }
    assert_eq!(
        image.dyld().stubs.len(),
        NAMES.len(),
        "{fixture}: {:?}",
        image.dyld().stubs
    );
}

#[test]
fn classic_stubs_carry_their_exact_names() {
    check("same-lib-fold-classic");
}

#[test]
fn chained_stubs_carry_their_exact_names() {
    check("same-lib-fold-chained");
}
