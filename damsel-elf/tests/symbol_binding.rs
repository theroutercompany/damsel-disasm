//! The loader keeps each symbol's binding, visibility and type.

use damsel_elf::{ElfBinding, ElfSymbolType, ElfVisibility, load_bytes};

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .join("fixtures/bin")
            .join(name),
    )
    .expect("fixture")
}

#[test]
fn binding_visibility_and_type_are_read_from_the_symbol_table() {
    let image = load_bytes(None, fixture("elf-x86_64-strings")).expect("elf image");
    let find = |name: &str| {
        image
            .symbols
            .iter()
            .find(|symbol| symbol.name == name)
            .unwrap_or_else(|| panic!("no symbol {name}"))
    };

    let keep = find("keep");
    assert_eq!(keep.binding, ElfBinding::Global);
    assert_eq!(keep.visibility, ElfVisibility::Default);
    assert_eq!(keep.kind, ElfSymbolType::Func);
    assert!(!keep.absolute);

    let sink = find("strings_sink");
    assert_eq!(sink.binding, ElfBinding::Global);
    assert_eq!(sink.kind, ElfSymbolType::Object);

    // A static of the same file.
    assert_eq!(find("usage_text").binding, ElfBinding::Local);
    assert!(
        image
            .symbols
            .iter()
            .any(|symbol| symbol.binding == ElfBinding::Local)
            && image
                .symbols
                .iter()
                .any(|symbol| symbol.binding == ElfBinding::Global)
    );
}
