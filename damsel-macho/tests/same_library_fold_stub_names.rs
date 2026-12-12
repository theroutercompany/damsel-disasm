//! Three imports of one library whose names differ only in case and in
//! leading underscores (`_exit_like`, `__exit_like`, `_Exit_like`; real
//! pairs are `_exit` and `__exit` of libSystem). The import rows keep the
//! exact names; the stubs and the indirect-symbol bindings must do too, and
//! must not take the name of the first of the three. Fixtures:
//! `same-lib-fold-classic` (bind opcodes) and `same-lib-fold-chained`
//! (chained fixups), built from `fixtures/src/same-lib-fold.c`. The same
//! three names with no library (`same-lib-fold-flat-*`, `-flat_namespace`)
//! and two names that fold together and are looked up dynamically, `_F9` and
//! `__f9` (`dynamic-lookup-fold-*`, from `fixtures/src/dynamic-lookup-fold.c`),
//! are pinned too. Every stub address and every indirect-symbol binding
//! address is compared with the name `llvm-objdump --macho
//! --indirect-symbols` gives for it.

use damsel_core::{BinaryImage, ImportBindingSource};
use damsel_macho::load_bytes;
use std::path::{Path, PathBuf};

const LIBRARY: &str = "@rpath/libslf.dylib";
const FLAT: &str = "flat-lookup";

/// What a fixture must show: its stubs (address, exact name) and the
/// pointers (address, exact name) of its `IndirectSymbol` bindings.
struct Expect {
    fixture: &'static str,
    /// The library of every import row, stub and binding named here.
    dylib: &'static str,
    stubs: &'static [(u64, &'static str)],
    pointers: &'static [(u64, &'static str)],
}

fn load(fixture: &str) -> BinaryImage {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(fixture);
    load_bytes(None, std::fs::read(path).expect("read fixture"))
        .unwrap_or_else(|error| panic!("{fixture} must load: {error}"))
}

fn check(expect: &Expect) {
    let Expect {
        fixture,
        dylib,
        stubs,
        pointers,
    } = *expect;
    let image = load(fixture);
    assert!(
        image.diagnostics().is_empty(),
        "{fixture}: {:?}",
        image.diagnostics()
    );
    // The import rows keep the exact names, one library each.
    for (_, name) in stubs {
        let rows = image
            .imports()
            .iter()
            .filter(|import| import.name == *name)
            .collect::<Vec<_>>();
        assert!(!rows.is_empty(), "{fixture}: no import row for {name}");
        assert!(
            rows.iter().all(|import| import.dylib == dylib),
            "{fixture}: {name}: {rows:?}"
        );
    }
    // Each stub address has its own exact name.
    assert_eq!(
        image.dyld().stubs.len(),
        stubs.len(),
        "{fixture}: {:?}",
        image.dyld().stubs
    );
    for (address, name) in stubs {
        let stub = image
            .dyld()
            .stubs
            .iter()
            .find(|stub| stub.stub_address == *address)
            .unwrap_or_else(|| panic!("{fixture}: no stub at {address:#x}"));
        assert_eq!(
            stub.name.as_deref(),
            Some(*name),
            "{fixture}: stub at {address:#x}"
        );
        assert_eq!(stub.dylib.as_deref(), Some(dylib), "{fixture}: {name}");
    }
    // Each pointer address has its own exact name in its indirect-symbol
    // binding (and in its chained-fixup binding, when there is one).
    for (address, name) in pointers {
        let bindings = image
            .dyld()
            .import_bindings
            .iter()
            .filter(|binding| binding.address == Some(*address))
            .collect::<Vec<_>>();
        assert!(
            bindings
                .iter()
                .any(|binding| binding.source == ImportBindingSource::IndirectSymbol),
            "{fixture}: no indirect-symbol binding at {address:#x}: {bindings:?}"
        );
        for binding in bindings {
            assert_eq!(
                binding.name, *name,
                "{fixture}: binding at {address:#x}: {binding:?}"
            );
            assert_eq!(binding.dylib, dylib, "{fixture}: {name}");
        }
    }
    // A stub points at the pointer the binding of its name sits at.
    for stub in &image.dyld().stubs {
        let name = stub.name.as_deref().expect("stub name");
        let expected = pointers
            .iter()
            .find(|(_, pointer_name)| *pointer_name == name)
            .map(|(address, _)| *address);
        assert_eq!(stub.pointer_address, expected, "{fixture}: {name}");
    }
}

#[test]
fn classic_stubs_carry_their_exact_names() {
    check(&Expect {
        fixture: "same-lib-fold-classic",
        dylib: LIBRARY,
        stubs: &[
            (0x1_0000_0584, "_Exit_like"),
            (0x1_0000_0590, "__exit_like"),
            (0x1_0000_059c, "_exit_like"),
        ],
        pointers: &[
            (0x1_0000_8000, "_Exit_like"),
            (0x1_0000_8008, "__exit_like"),
            (0x1_0000_8010, "_exit_like"),
        ],
    });
}

#[test]
fn chained_stubs_carry_their_exact_names() {
    check(&Expect {
        fixture: "same-lib-fold-chained",
        dylib: LIBRARY,
        stubs: &[
            (0x1_0000_043c, "_Exit_like"),
            (0x1_0000_0448, "__exit_like"),
            (0x1_0000_0454, "_exit_like"),
        ],
        pointers: &[
            (0x1_0000_4000, "_Exit_like"),
            (0x1_0000_4008, "__exit_like"),
            (0x1_0000_4010, "_exit_like"),
        ],
    });
}

/// `_F9` and `__f9` are looked up dynamically (ordinal 0xfe): one library
/// name, `flat-lookup`, for both.
#[test]
fn dynamic_lookup_classic_stubs_carry_their_exact_names() {
    check(&Expect {
        fixture: "dynamic-lookup-fold-classic",
        dylib: FLAT,
        stubs: &[(0x1_0000_0544, "__f9"), (0x1_0000_0550, "_F9")],
        pointers: &[(0x1_0000_8000, "__f9"), (0x1_0000_8008, "_F9")],
    });
}

#[test]
fn dynamic_lookup_chained_stubs_carry_their_exact_names() {
    check(&Expect {
        fixture: "dynamic-lookup-fold-chained",
        dylib: FLAT,
        stubs: &[(0x1_0000_03fc, "__f9"), (0x1_0000_0408, "_F9")],
        pointers: &[(0x1_0000_4000, "__f9"), (0x1_0000_4008, "_F9")],
    });
}

/// Linked `-flat_namespace` with no library: the imports have no library to
/// pick a row by.
#[test]
fn flat_namespace_classic_stubs_carry_their_exact_names() {
    check(&Expect {
        fixture: "same-lib-fold-flat-classic",
        dylib: FLAT,
        stubs: &[
            (0x1_0000_0554, "_Exit_like"),
            (0x1_0000_0560, "__exit_like"),
            (0x1_0000_056c, "_exit_like"),
        ],
        pointers: &[
            (0x1_0000_8000, "_Exit_like"),
            (0x1_0000_8008, "__exit_like"),
            (0x1_0000_8010, "_exit_like"),
        ],
    });
}

#[test]
fn flat_namespace_chained_stubs_carry_their_exact_names() {
    check(&Expect {
        fixture: "same-lib-fold-flat-chained",
        dylib: FLAT,
        stubs: &[
            (0x1_0000_040c, "_Exit_like"),
            (0x1_0000_0418, "__exit_like"),
            (0x1_0000_0424, "_exit_like"),
        ],
        pointers: &[
            (0x1_0000_4000, "_Exit_like"),
            (0x1_0000_4008, "__exit_like"),
            (0x1_0000_4010, "_exit_like"),
        ],
    });
}
