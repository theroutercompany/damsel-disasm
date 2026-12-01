//! Mach-O loader regressions. Every test loads real bytes through the
//! public loader: a fixture from `fixtures/bin`, or a fixture with a few
//! header bytes changed (the change is described next to each case).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use damsel_core::StubKind;
use damsel_macho::{load, load_bytes, read_codesign_path};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(name)
}

fn read_fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).expect("read fixture")
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

/// Offsets of the load commands of a thin 64-bit little-endian Mach-O.
fn load_commands(bytes: &[u8]) -> Vec<(u32, usize)> {
    let ncmds = u32_at(bytes, 16) as usize;
    let mut offset = 32;
    let mut commands = Vec::with_capacity(ncmds);
    for _ in 0..ncmds {
        commands.push((u32_at(bytes, offset), offset));
        offset += u32_at(bytes, offset + 4) as usize;
    }
    commands
}

/// A universal file whose table has `entries` arm64 entries, all naming
/// the same slice (the bytes of `thin`). The first entry has the CPU
/// subtype `first_subtype` and the others `other_subtype`.
fn universal_with_repeated_entries(
    thin: &[u8],
    entries: u32,
    first_subtype: u32,
    other_subtype: u32,
) -> Vec<u8> {
    const FAT_MAGIC: u32 = 0xcafe_babe;
    const CPU_TYPE_ARM64: u32 = 0x0100_000c;
    let table_end = 8 + 20 * entries as usize;
    let slice_offset = table_end.next_multiple_of(0x4000);
    let mut out = Vec::with_capacity(slice_offset + thin.len());
    out.extend_from_slice(&FAT_MAGIC.to_be_bytes());
    out.extend_from_slice(&entries.to_be_bytes());
    for index in 0..entries {
        let subtype = if index == 0 {
            first_subtype
        } else {
            other_subtype
        };
        out.extend_from_slice(&CPU_TYPE_ARM64.to_be_bytes());
        out.extend_from_slice(&subtype.to_be_bytes());
        out.extend_from_slice(&(slice_offset as u32).to_be_bytes());
        out.extend_from_slice(&(thin.len() as u32).to_be_bytes());
        out.extend_from_slice(&14u32.to_be_bytes());
    }
    out.resize(slice_offset, 0);
    out.extend_from_slice(thin);
    out
}

fn fastest_load(bytes: &[u8], runs: usize) -> Duration {
    (0..runs)
        .map(|_| {
            let started = Instant::now();
            load_bytes(None, bytes.to_vec()).expect("load universal file");
            started.elapsed()
        })
        .min()
        .unwrap()
}

#[test]
fn repeated_fat_entries_validate_once() {
    // Slice selection must do its full check once for each distinct
    // slice. The load time of a table that repeats one slice many times
    // then stays near the load time of a table that names it once.
    let thin = read_fixture("arm64-symbolized");
    // The first entry is `arm64` (subtype 0) and is the one selected; the
    // others carry subtype 1.
    let once = universal_with_repeated_entries(&thin, 1, 0, 1);
    let repeated = universal_with_repeated_entries(&thin, 20_000, 0, 1);
    let single = load_bytes(None, once.clone()).expect("load single entry");
    let image = load_bytes(None, repeated.clone()).expect("load repeated table");
    assert_eq!(image.selected_slice().size, thin.len() as u64);
    assert_eq!(image.symbols(), single.symbols());

    let baseline = fastest_load(&once, 5);
    let measured = fastest_load(&repeated, 3);
    eprintln!("baseline {baseline:?} measured {measured:?}");
    assert!(
        measured < baseline * 50 + Duration::from_millis(100),
        "20000 entries for one slice took {measured:?}; one entry took {baseline:?}"
    );
}

#[test]
fn identical_fat_entries_load_as_one_slice() {
    // Two table entries with the same CPU type, subtype, offset and size
    // describe one slice. The load must succeed and select it once.
    let thin = read_fixture("arm64-symbolized");
    let bytes = universal_with_repeated_entries(&thin, 2, 0, 0);
    let image = load_bytes(None, bytes).expect("load file with a repeated entry");
    let selected = image
        .available_slices()
        .iter()
        .filter(|descriptor| descriptor.selected)
        .count();
    assert_eq!(selected, 1);
    assert_eq!(image.selected_slice().size, thin.len() as u64);
}

#[test]
fn dylib_has_no_entry() {
    // A relocatable object has neither LC_MAIN nor LC_UNIXTHREAD.
    let image = load(fixture("hello-dwarf.o")).expect("load object file");
    assert_eq!(image.entry_point(), None);
    // An executable keeps its entry point.
    let executable = load(fixture("arm64-symbolized")).expect("load executable");
    assert!(executable.entry_point().is_some_and(|entry| entry != 0));
}

#[test]
fn simulator_platforms_named() {
    // LC_BUILD_VERSION of the fixture, with the platform field set to the
    // iOS (7), tvOS (8) and watchOS (9) simulator values.
    const LC_BUILD_VERSION: u32 = 0x32;
    let original = read_fixture("arm64-symbolized");
    let (_, offset) = load_commands(&original)
        .into_iter()
        .find(|(cmd, _)| *cmd == LC_BUILD_VERSION)
        .expect("fixture has LC_BUILD_VERSION");
    for (value, name) in [
        (7u32, "ios-simulator"),
        (8, "tvos-simulator"),
        (9, "watchos-simulator"),
    ] {
        let mut bytes = original.clone();
        bytes[offset + 8..offset + 12].copy_from_slice(&value.to_le_bytes());
        let image = load_bytes(None, bytes).expect("load patched fixture");
        let platform = image.platform().map(|platform| platform.to_string());
        assert_eq!(platform.as_deref(), Some(name), "platform value {value}");
    }
}

#[test]
fn bss_keeps_vm_size() {
    // `__bss` holds a 4096-byte array and `__common` one `int`. Neither
    // has file bytes; both occupy address space.
    let image = load(fixture("bss-flat-sample")).expect("load fixture");
    let section = |name: &str| {
        image
            .sections()
            .iter()
            .find(|section| section.segment_name == "__DATA" && section.name == name)
            .unwrap_or_else(|| panic!("no section {name}"))
    };
    for (name, size) in [("__bss", 0x1000), ("__common", 4)] {
        let section = section(name);
        assert_eq!(section.size, size, "{name} VM size");
        assert_eq!(section.file_size, 0, "{name} has no file bytes");
        assert_eq!(section.file_offset, None, "{name} has no file offset");
    }
}

#[test]
fn flat_namespace_import_has_sentinel() {
    // The fixture is linked with `-flat_namespace`: its imports name no
    // library. Each import appears once, under the flat-lookup name, and
    // none is attributed to the first linked library.
    let image = load(fixture("bss-flat-sample")).expect("load fixture");
    let imports: Vec<(&str, &str, bool)> = image
        .imports()
        .iter()
        .map(|import| {
            (
                import.name.as_str(),
                import.dylib.as_str(),
                import.address.is_some(),
            )
        })
        .collect();
    assert_eq!(
        imports,
        vec![
            ("_getchar", "flat-lookup", true),
            ("_printf", "flat-lookup", true),
        ]
    );
}

#[test]
fn nested_entitlements_skipped() {
    // The fixture is signed with an entitlements file whose values
    // include a dictionary and an array that holds a dictionary. Keys
    // inside those values are not entitlements of the binary.
    let info = read_codesign_path(&fixture("entitled-sample"))
        .expect("read signature")
        .expect("fixture is signed");
    let pairs: Vec<(&str, &str)> = info
        .entitlements
        .iter()
        .map(|entry| (entry.key.as_str(), entry.value.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("com.apple.security.app-sandbox", "true"),
            ("com.example.damsel.nested", "(value)"),
            ("com.apple.security.cs.allow-jit", "false"),
            ("com.example.damsel.groups", "(value)"),
            ("com.example.damsel.last", "after-nested"),
        ]
    );
}

#[test]
fn chained_fixup_stub_selects_pointer_slot() {
    // Test for current behaviour. `puts` is bound through a lazy pointer
    // and a non-lazy GOT entry, and three imports share one library
    // ordinal. The load succeeds and the stub of `puts` resolves to the
    // lazy pointer, not to the GOT entry.
    let image = load(fixture("lazy-got-sample")).expect("load fixture");
    let slots: Vec<(u64, bool)> = image
        .imports()
        .iter()
        .filter(|import| import.name == "_puts")
        .map(|import| (import.address.expect("bound"), import.is_lazy))
        .collect();
    let lazy = slots.iter().find(|(_, lazy)| *lazy).expect("lazy slot").0;
    let got = slots.iter().find(|(_, lazy)| !*lazy).expect("GOT slot").0;
    assert_ne!(lazy, got);

    let stubs = &image.dyld().stubs;
    assert_eq!(stubs.len(), 3, "{stubs:#?}");
    let stub = stubs
        .iter()
        .find(|stub| stub.name.as_deref() == Some("_puts"))
        .expect("stub of puts");
    assert_eq!(stub.stub_kind, StubKind::Lazy);
    assert_eq!(stub.pointer_address, Some(lazy));
    assert_eq!(
        stub.pointer_section.as_deref(),
        Some("__DATA:__la_symbol_ptr")
    );
    assert_eq!(stub.dylib.as_deref(), Some("/usr/lib/libSystem.B.dylib"));
}

#[test]
fn fat_entry_subtype_that_differs_from_the_slice_header_loads() {
    // The table says arm64e (subtype 2); the slice header says arm64.
    // The slice header describes the code, so the image is arm64 and the
    // load does not fail on the disagreement.
    let thin = read_fixture("arm64-symbolized");
    let bytes = universal_with_repeated_entries(&thin, 1, 2, 2);
    let image = load_bytes(None, bytes).expect("load file with a mislabelled entry");
    assert_eq!(image.architecture(), damsel_core::Architecture::Arm64);
    let selected = image
        .selected_slice_descriptor()
        .expect("selected descriptor");
    assert_eq!(selected.architecture, damsel_core::Architecture::Arm64);
}

/// File offset of the `section_64` header named `segment,section`.
fn section_header(bytes: &[u8], segment: &str, section: &str) -> usize {
    const LC_SEGMENT_64: u32 = 0x19;
    let name = |offset: usize| {
        let raw = &bytes[offset..offset + 16];
        let end = raw.iter().position(|byte| *byte == 0).unwrap_or(16);
        std::str::from_utf8(&raw[..end]).unwrap()
    };
    for (cmd, offset) in load_commands(bytes) {
        if cmd != LC_SEGMENT_64 || name(offset + 8) != segment {
            continue;
        }
        let nsects = u32_at(bytes, offset + 64) as usize;
        for index in 0..nsects {
            let header = offset + 72 + index * 80;
            if name(header) == section {
                return header;
            }
        }
    }
    panic!("no section {segment},{section}");
}

#[test]
fn zerofill_section_stays_inside_its_segment() {
    // `__bss` of the fixture with its size field set to the largest
    // value and the pure-instructions attribute added. A zerofill
    // section has no bytes: it is not code, and its size cannot pass the
    // end of its segment.
    const S_ATTR_PURE_INSTRUCTIONS: u32 = 0x8000_0000;
    let mut bytes = read_fixture("bss-flat-sample");
    let header = section_header(&bytes, "__DATA", "__bss");
    bytes[header + 40..header + 48].copy_from_slice(&u64::MAX.to_le_bytes());
    let flags = u32_at(&bytes, header + 64) | S_ATTR_PURE_INSTRUCTIONS;
    bytes[header + 64..header + 68].copy_from_slice(&flags.to_le_bytes());

    let image = load_bytes(None, bytes).expect("load patched fixture");
    let segment = image
        .segments()
        .iter()
        .find(|segment| segment.name == "__DATA")
        .expect("__DATA segment");
    let bss = image
        .sections()
        .iter()
        .find(|section| section.name == "__bss")
        .expect("__bss section");
    assert!(!bss.executable, "a zerofill section holds no code");
    assert!(bss.address >= segment.address);
    let end = bss.address.checked_add(bss.size).expect("section end");
    assert!(
        end <= segment.address + segment.size,
        "section end {end:#x} is past the segment"
    );
}

#[test]
fn object_file_imports_name_no_library() {
    // A relocatable object is not linked: its undefined symbols name no
    // library, and they are not flat-namespace lookups either.
    let image = load(fixture("hello-dwarf.o")).expect("load object file");
    assert!(!image.imports().is_empty());
    for import in image.imports() {
        assert_eq!(import.dylib, "", "{}", import.name);
    }
}

/// `entitled-sample` with the text of its XML entitlements replaced by
/// `plist`, padded with spaces to the same length.
fn entitled_sample_with_plist(plist: &str) -> Vec<u8> {
    let mut bytes = read_fixture("entitled-sample");
    let find = |needle: &[u8]| {
        bytes
            .windows(needle.len())
            .position(|window| window == needle)
            .expect("fixture holds an XML plist")
    };
    let start = find(b"<?xml");
    let end = find(b"</plist>") + b"</plist>".len();
    assert!(plist.len() <= end - start, "replacement is too long");
    let mut text = plist.as_bytes().to_vec();
    text.resize(end - start, b' ');
    bytes[start..end].copy_from_slice(&text);
    bytes
}

fn entitlement_pairs(bytes: Vec<u8>) -> Vec<(String, String)> {
    let image = load_bytes(None, bytes).expect("load patched fixture");
    damsel_macho::read_codesign(&image)
        .expect("read signature")
        .expect("fixture is signed")
        .entitlements
        .into_iter()
        .map(|entry| (entry.key, entry.value))
        .collect()
}

#[test]
fn entitlement_comments_and_cdata_do_not_hide_keys() {
    // Markup characters inside a comment or a CDATA section are text.
    // They must not change the nesting depth and hide later keys.
    let pairs = entitlement_pairs(entitled_sample_with_plist(
        "<plist><dict><key>first</key><dict><key>inner</key>\
         <string><![CDATA[ > <dict> ]]></string></dict>\
         <!-- > <dict> <key>commented</key> -->\
         <key>second</key><true/></dict></plist>",
    ));
    let expected = [("first", "(value)"), ("second", "true")]
        .map(|(key, value)| (key.to_string(), value.to_string()));
    assert_eq!(pairs, expected);
}

#[test]
fn entitlement_top_level_is_the_outer_dictionary() {
    // A dictionary where a key is expected: its keys are still nested.
    let pairs = entitlement_pairs(entitled_sample_with_plist(
        "<plist><dict><dict><key>nested</key><true/></dict>\
         <key>real</key><true/></dict></plist>",
    ));
    assert_eq!(pairs, [("real".to_string(), "true".to_string())]);
}

#[test]
fn entitlement_processing_instructions_and_doctype_are_not_tags() {
    // Markup characters inside a processing instruction or the internal
    // subset of a DOCTYPE are not tags either.
    let expected = [("real".to_string(), "true".to_string())];
    let pairs = entitlement_pairs(entitled_sample_with_plist(
        "<?xml version=\"1.0\"?><?pi > <dict> ?>\
         <plist><dict><key>real</key><true/></dict></plist>",
    ));
    assert_eq!(pairs, expected);
    let pairs = entitlement_pairs(entitled_sample_with_plist(
        "<!DOCTYPE plist [ <!ENTITY x \"> <dict> \"> ]>\
         <plist><dict><key>real</key><true/></dict></plist>",
    ));
    assert_eq!(pairs, expected);
    let pairs = entitlement_pairs(entitled_sample_with_plist(
        "<plist><dict><key>nested</key><dict><key>inner</key><true/>\
         <?pi > </dict> ?><key>still-inner</key><true/></dict>\
         <key>real</key><true/></dict></plist>",
    ));
    let expected = [("nested", "(value)"), ("real", "true")]
        .map(|(key, value)| (key.to_string(), value.to_string()));
    assert_eq!(pairs, expected);
}
