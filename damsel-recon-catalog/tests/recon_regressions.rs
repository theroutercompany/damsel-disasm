//! Regression tests for recon-catalog defects on untrusted input:
//! demangler and Swift metadata crashes, Swift standard substitutions,
//! library-reuse confidence, and Objective-C header rendering.

use damsel_core::ObjcMethodRecord;
use damsel_recon_catalog::{objc_headers, reuse, swift};

// ---------------------------------------------------------------------------
// Swift
// ---------------------------------------------------------------------------

/// The identifier length counts bytes. `2` ends inside the two-byte `é`,
/// which is not a valid split point. `swift-demangle` rejects the name
/// too (`xcrun swift-demangle --compact '$s2aé4main'` echoes it back).
#[test]
fn demangle_non_ascii_no_panic() {
    assert_eq!(swift::demangle("$s2aé4main"), None);
    assert_eq!(swift::demangle("_$s2aé4main"), None);
}

/// A conformance-array entry whose relative offset resolves to an address
/// just below `u64::MAX`. Address arithmetic on it must not overflow and
/// the record must surface as unresolved.
#[test]
fn conformance_overflow_no_panic() {
    let sections = [swift::SwiftSectionBytes {
        vaddr: 0x1000,
        bytes: vec![0; 16],
    }];
    // One entry at 0x1000: 0x1000 + (-0x1008) = 0xffff_ffff_ffff_fff8.
    let conformances = (-0x1008i32).to_le_bytes();

    let records = swift::parse_conformances(&conformances, 0x1000, &sections, &[], &[]);

    assert_eq!(records.len(), 1);
    assert_eq!(records[0].type_kind, "unknown");
    assert_eq!(records[0].protocol_name, None);
    assert_eq!(records[0].type_name, None);
}

/// `SCT` is not a standard substitution (`docs/ABI/Mangling.rst`
/// defines none), so a name that uses it gives no answer, never one that
/// names `Swift.CaseIterable`. `ss` is not a spelling of the Swift module:
/// the Swift demangler reads `$sss5printyyF` as `print` in a module it
/// prints `SwiftSwift`, which is no plain declaration.
#[test]
fn nonstandard_substitutions_not_invented() {
    for mangled in ["$sSCT8allCasesSayxGvg", "_$sSCT8allCasesSayxGvg", "$sSCTMn"] {
        assert_eq!(swift::demangle(mangled), None, "{mangled}");
    }
    for mangled in ["$sss5printyyF", "_$sss5printyyF"] {
        let read = swift::demangle(mangled).unwrap();
        assert_eq!(read.display, "SwiftSwift.print() -> ()", "{mangled}");
        assert_eq!(read.module, "", "{mangled}");
        assert!(read.is_thunk, "{mangled}");
    }

    let print = swift::demangle("_$ss5print_9separator10terminatoryypd_S2StFfA0_").unwrap();
    assert!(print.is_thunk);
    assert_eq!(print.display, "default argument 1 of print");
}

/// A conformance record takes its names from the first protocol and the
/// first type descriptor at the address it points to; a record that
/// points at no known descriptor has no names.
#[test]
fn conformance_names_come_from_first_descriptor_at_address() {
    // Entries at 0x1000 and 0x1004 point at records at 0x1010 and 0x101c.
    let mut conformances = Vec::new();
    conformances.extend_from_slice(&0x10i32.to_le_bytes());
    conformances.extend_from_slice(&0x18i32.to_le_bytes());
    let mut bytes = vec![0u8; 0x40];
    bytes[..8].copy_from_slice(&conformances);
    // Record at 0x1010: protocol at 0x2000, type at 0x3000, flags 0x40.
    bytes[0x10..0x14].copy_from_slice(&(0x2000i32 - 0x1010).to_le_bytes());
    bytes[0x14..0x18].copy_from_slice(&(0x3000i32 - 0x1014).to_le_bytes());
    bytes[0x18..0x1c].copy_from_slice(&0x40u32.to_le_bytes());
    // Record at 0x101c: protocol at 0x2100 and type at 0x3100, both unknown.
    bytes[0x1c..0x20].copy_from_slice(&(0x2100i32 - 0x101c).to_le_bytes());
    bytes[0x20..0x24].copy_from_slice(&(0x3100i32 - 0x1020).to_le_bytes());
    let sections = [swift::SwiftSectionBytes {
        vaddr: 0x1000,
        bytes,
    }];
    let protocol = |name: &str, descriptor_vaddr| swift::SwiftProtocol {
        name: Some(name.to_string()),
        descriptor_vaddr,
    };
    let descriptor = |kind, name: &str, descriptor_vaddr| swift::SwiftTypeDescriptor {
        kind,
        name: Some(name.to_string()),
        descriptor_vaddr,
    };
    let protocols = [
        protocol("Other", 0x2004),
        protocol("First", 0x2000),
        protocol("Second", 0x2000),
    ];
    let types = [
        descriptor("class", "Elsewhere", 0x3004),
        descriptor("struct", "FirstType", 0x3000),
        descriptor("enum", "SecondType", 0x3000),
    ];

    let records = swift::parse_conformances(&conformances, 0x1000, &sections, &protocols, &types);

    assert_eq!(records.len(), 2);
    assert_eq!(records[0].protocol_name.as_deref(), Some("First"));
    assert_eq!(records[0].type_name.as_deref(), Some("FirstType"));
    assert_eq!(records[0].type_kind, "struct");
    assert!(records[0].retroactive);
    assert_eq!(records[1].protocol_name, None);
    assert_eq!(records[1].type_name, None);
    assert_eq!(records[1].type_kind, "unknown");
}

/// Standard substitutions from the Swift mangling document
/// (`docs/ABI/Mangling.rst`, KNOWN-TYPE-KIND). The symbols are exported
/// by libswiftCore (SDK `usr/lib/swift/libswiftCore.tbd`). The expected
/// readings are what `xcrun swift-demangle --compact <symbol>` prints,
/// without the signature:
///
/// ```text
/// $sSD5countSivg                   -> Swift.Dictionary.count.getter : Swift.Int
/// $sSR5countSivg                   -> Swift.UnsafeBufferPointer.count.getter : Swift.Int
/// $sSe4fromxs7Decoder_p_tKcfCTj    -> dispatch thunk of Swift.Decodable.init(from: Swift.Decoder) throws -> A
/// $sSY8rawValue03RawB0QzvgTj       -> dispatch thunk of Swift.RawRepresentable.rawValue.getter : A.RawValue
/// $sSE6encode2toys7Encoder_p_tKFTj -> dispatch thunk of Swift.Encodable.encode(to: Swift.Encoder) throws -> ()
/// $sSH4hash4intoys6HasherVz_tFTj   -> dispatch thunk of Swift.Hashable.hash(into: inout Swift.Hasher) -> ()
/// ```
#[test]
fn standard_substitutions() {
    let cases = [
        ("$sSD5countSivg", "Swift.Dictionary.count.getter", "count"),
        (
            "$sSR5countSivg",
            "Swift.UnsafeBufferPointer.count.getter",
            "count",
        ),
        (
            "$sSe4fromxs7Decoder_p_tKcfCTj",
            "dispatch thunk of Decodable.init",
            "dispatch thunk of Decodable.init",
        ),
        (
            "$sSY8rawValue03RawB0QzvgTj",
            "dispatch thunk of RawRepresentable.rawValue.getter",
            "dispatch thunk of RawRepresentable.rawValue.getter",
        ),
        (
            "$sSE6encode2toys7Encoder_p_tKFTj",
            "dispatch thunk of Encodable.encode",
            "dispatch thunk of Encodable.encode",
        ),
        (
            "$sSH4hash4intoys6HasherVz_tFTj",
            "dispatch thunk of Hashable.hash",
            "dispatch thunk of Hashable.hash",
        ),
    ];
    for (symbol, display, name) in cases {
        let demangled =
            swift::demangle(symbol).unwrap_or_else(|| panic!("{symbol} did not demangle"));
        let plain = !display.contains(' ');
        assert_eq!(
            demangled.module,
            if plain { "Swift" } else { "" },
            "{symbol}"
        );
        assert_eq!(demangled.display, display, "{symbol}");
        assert_eq!(demangled.name, name, "{symbol}");
        assert_eq!(demangled.is_thunk, !plain, "{symbol}");
    }
}

// ---------------------------------------------------------------------------
// Library reuse
// ---------------------------------------------------------------------------

fn instructions(count: usize, constant: u64) -> Vec<(String, Vec<u64>)> {
    let mut window = vec![("mov".to_string(), vec![constant])];
    window.resize(count, ("nop".to_string(), Vec::new()));
    window
}

/// The built-in corpus has one 30-instruction entry (`strlen`). Equal
/// size alone is not evidence of identity.
#[test]
fn size_alone_is_not_confident() {
    let corpus = reuse::glibc_minimal_corpus();

    let unrelated = reuse::fingerprint_from_instructions(&instructions(30, 0xdead_beef));
    assert_eq!(unrelated.instruction_count, 30);
    let report = reuse::find_reuse_report(&unrelated, &corpus, 0.7);
    assert!(
        !report.matches.iter().any(|m| m.name == "strlen"),
        "size-only strlen match reported as confident: {:?}",
        report.matches
    );

    // The size still counts when content agrees.
    let related = reuse::fingerprint_from_instructions(&instructions(30, 0x7f7f_7f7f_7f7f_7f7f));
    let report = reuse::find_reuse_report(&related, &corpus, 0.7);
    assert!(
        report.matches.iter().any(|m| m.name == "strlen"),
        "content and size agree, expected strlen: {report:?}"
    );
}

// ---------------------------------------------------------------------------
// Objective-C headers
// ---------------------------------------------------------------------------

/// Render one instance method on the real `objc-sample` metadata and return
/// its header line. Selector and type encoding are the strings that clang
/// emits for the declaration (from `xcrun clang -c -arch arm64` and
/// `xcrun otool -ov` on a one-class Objective-C file).
fn render_method_line(selector: &str, type_encoding: &str) -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../fixtures/bin/objc-sample");
    let image = damsel_macho::load(path).expect("load objc-sample");
    let mut metadata = image.objc().clone();
    let class = metadata
        .classes
        .iter_mut()
        .find(|class| class.name.as_deref() == Some("Greeter"))
        .expect("Greeter class");
    let template = class.methods.first().expect("Greeter method").clone();
    class.methods = vec![ObjcMethodRecord {
        selector: Some(selector.to_string()),
        type_encoding: Some(type_encoding.to_string()),
        ..template
    }];

    let header = objc_headers::render_headers(&metadata, "test");
    let first_keyword = selector.split(':').next().unwrap_or(selector);
    header
        .lines()
        .find(|line| line.starts_with("- (") && line.contains(first_keyword))
        .unwrap_or_else(|| panic!("no line for {selector} in:\n{header}"))
        .to_string()
}

/// `- (void)doThing:(id)thing withStuff:(id)stuff;` encodes as
/// `v32@0:8@16@24`. Both keywords must appear.
#[test]
fn two_keyword_selector_renders() {
    let line = render_method_line("doThing:withStuff:", "v32@0:8@16@24");
    assert!(line.starts_with("- (void)doThing:(id)"), "{line}");
    assert!(line.contains(" withStuff:(id)"), "{line}");
    assert_eq!(line.matches(":(id)").count(), 2, "{line}");
}

/// `- (oneway void)fireAndForget;` encodes as `Vv16@0:8`. `V` is the
/// oneway qualifier, not a type.
#[test]
fn oneway_void_has_no_args() {
    let line = render_method_line("fireAndForget", "Vv16@0:8");
    assert!(line.starts_with("- (void)fireAndForget;"), "{line}");
    assert!(!line.contains("SEL"), "{line}");
    assert!(!line.contains("// enc:"), "{line}");
}

/// `- (void)copyName:(const char *)name;` encodes as `v24@0:8r*16`.
/// `r` is the const qualifier; the argument must survive.
#[test]
fn const_qualified_argument_renders() {
    let line = render_method_line("copyName:", "v24@0:8r*16");
    assert!(
        line.starts_with("- (void)copyName:(const char *)"),
        "{line}"
    );
    assert!(!line.contains("// enc:"), "{line}");
}
