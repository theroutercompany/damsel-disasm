//! The `import` annotation of a call to an imported symbol names the import
//! the call targets. The object file of `fixtures/src/same-lib-fold.c`
//! (`fixtures/bin/same-lib-fold.o`) calls `_exit_like`, `__exit_like` and
//! `_Exit_like`, three names that differ only in leading underscores and
//! case. Each `bl` carries a relocation to one of them; the annotation of
//! each call must be the import of that exact name, not the first import of
//! the folded name.

use damsel_core::{
    Annotation, DisassemblyLimit, DisassemblyOptions, DisassemblyRequestV2, DisassemblyTarget,
    Reference,
};
use damsel_macho::{disassemble_v2, load};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(name)
}

#[test]
fn call_import_annotation_is_the_exact_relocation_target() {
    let image = load(fixture("same-lib-fold.o")).expect("load fixture");
    let result = disassemble_v2(
        &image,
        &DisassemblyRequestV2 {
            target: DisassemblyTarget::Symbol("_main".to_string()),
            range: None,
            limit: DisassemblyLimit::Unlimited,
            options: DisassemblyOptions {
                include_annotations: true,
                include_value_flow: false,
            },
        },
    )
    .expect("disassemble _main");

    let mut calls = Vec::new();
    for instruction in result.instructions.iter().filter(|i| i.mnemonic == "bl") {
        let targets = instruction
            .annotations
            .iter()
            .filter_map(|a| match a {
                Annotation::Relocation { target, .. } => Some(target.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        let imports = instruction
            .annotations
            .iter()
            .filter_map(|a| match a {
                Annotation::Import { name, .. } => Some(name.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        let import_refs = instruction
            .references
            .iter()
            .filter_map(|r| match r {
                Reference::Import { name, .. } => Some(name.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        calls.push((targets, imports, import_refs));
    }

    let exact = |name: &str| vec![name.to_string()];
    let expected = [
        (exact("_exit_like"), exact("_exit_like"), exact("_exit_like")),
        (
            exact("__exit_like"),
            exact("__exit_like"),
            exact("__exit_like"),
        ),
        (exact("_Exit_like"), exact("_Exit_like"), exact("_Exit_like")),
    ];
    assert_eq!(
        calls, expected,
        "each call: (relocation targets, import annotations, import references)"
    );
}
