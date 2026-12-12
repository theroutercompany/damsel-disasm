//! A versioned symbol says whether its version is the default one (#564):
//! `foo@@V2` against `foo@V1`.
//!
//! `elf-x86_64-versioned` defines `foo` twice and `plain` once
//! (`readelf -sV`: `foo@V1`, `foo@@V2`, `plain@@V1`).

use damsel_elf::load_bytes;

fn image(name: &str) -> damsel_elf::ElfImage {
    let bytes =
        std::fs::read(format!("{}/../fixtures/bin/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    load_bytes(Some(name.into()), bytes).expect("loads")
}

#[test]
fn default_and_hidden_versions_are_told_apart() {
    let image = image("elf-x86_64-versioned");
    let dynamic: Vec<_> = image.symbols.iter().filter(|s| s.dynamic && s.defined).collect();
    let mut seen: Vec<(String, String, bool)> = dynamic
        .iter()
        .map(|s| (s.name.clone(), s.version.clone().unwrap_or_default(), s.version_default))
        .collect();
    seen.sort();
    assert_eq!(
        seen,
        [
            ("foo".to_string(), "V1".to_string(), false),
            ("foo".to_string(), "V2".to_string(), true),
            ("plain".to_string(), "V1".to_string(), true),
        ]
    );
}

#[test]
fn needed_versions_and_unversioned_symbols_are_not_defaults() {
    // GLIBC_2.2.5 comes from a version need (`readelf -V`): the file imports
    // it, it does not define a default.
    let image = image("elf-x86_64-shared");
    assert!(image.symbols.iter().any(|s| s.version.is_some()));
    assert!(image.symbols.iter().all(|s| !s.version_default));
}
