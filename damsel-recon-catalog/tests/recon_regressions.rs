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

/// Standard substitutions from the Swift mangling document
/// (`docs/ABI/Mangling.rst`, KNOWN-TYPE-KIND). The symbols are exported
/// by libswiftCore (SDK `usr/lib/swift/libswiftCore.tbd`). The expected
/// module is the context that `xcrun swift-demangle --compact <symbol>`
/// prints:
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
        ("$sSD5countSivg", "Swift.Dictionary", "count"),
        ("$sSR5countSivg", "Swift.UnsafeBufferPointer", "count"),
        ("$sSe4fromxs7Decoder_p_tKcfCTj", "Swift.Decodable", "from"),
        ("$sSY8rawValue03RawB0QzvgTj", "Swift.RawRepresentable", "rawValue"),
        ("$sSE6encode2toys7Encoder_p_tKFTj", "Swift.Encodable", "encode"),
        ("$sSH4hash4intoys6HasherVz_tFTj", "Swift.Hashable", "hash"),
    ];
    for (symbol, module, name) in cases {
        let demangled =
            swift::demangle(symbol).unwrap_or_else(|| panic!("{symbol} did not demangle"));
        assert_eq!(demangled.module, module, "{symbol}");
        assert_eq!(demangled.name, name, "{symbol}");
    }

    let count = swift::demangle("$sSD5countSivg").unwrap();
    assert_eq!(count.display, "Swift.Dictionary.count.getter");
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
    assert!(line.starts_with("- (void)copyName:(const char *)"), "{line}");
    assert!(!line.contains("// enc:"), "{line}");
}
