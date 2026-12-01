//! A readable Swift name names the same entity as the mangled one, or
//! there is no readable name. The reading is the Swift project's own
//! demangler: a plain declaration reads `Module.Type.member`, anything
//! else reads as Swift prints it (`closure #1 in foo`), so it never
//! passes for the declaration it belongs to.

use damsel_recon_catalog::swift;

fn display(mangled: &str) -> Option<String> {
    swift::demangle(mangled).map(|demangled| demangled.display)
}

fn check(cases: &[(&str, Option<&str>)]) {
    for (mangled, readable) in cases {
        assert_eq!(display(mangled).as_deref(), *readable, "{mangled}");
    }
}

/// `06appendC0` spells `appendInterpolation` with a word substitution;
/// read as six bytes it is `append`, another method.
#[test]
fn word_substituted_identifier_is_read_whole() {
    check(&[(
        "_$ss26DefaultStringInterpolationV06appendC0yyxs06CustomB11ConvertibleRzlF",
        Some("Swift.DefaultStringInterpolation.appendInterpolation<A>"),
    )]);
}

/// Something the compiler made for a type is not the type.
#[test]
fn type_operations_and_metadata_are_not_the_type() {
    check(&[
        (
            "_$ss26DefaultStringInterpolationVWOh",
            Some("outlined destroy of DefaultStringInterpolation"),
        ),
        ("_$s4main3FooCMa", Some("type metadata accessor for Foo")),
        ("_$s4main4RectVN", Some("type metadata for Rect")),
        (
            "_$s5MyApp11ContentViewV7SwiftUI0D0AAMc",
            Some("protocol conformance descriptor for ContentView"),
        ),
    ]);
}

/// Members of nested types and extensions, local functions and
/// closures are read as what they are.
#[test]
fn nested_extension_local_and_closure_members() {
    check(&[
        (
            "_$s4main5OuterV5InnerV3fooyyF",
            Some("main.Outer.Inner.foo"),
        ),
        (
            "_$s3App13LoginProviderV3LogV5writeyyF",
            Some("App.LoginProvider.Log.write"),
        ),
        // Declared in `main`, not in `Swift`.
        (
            "_$sSa4mainE3fooyyF",
            Some("(extension in main):Swift.Array.foo() -> ()"),
        ),
        (
            "_$s4main5ShapePAAE8describeSSyF",
            Some("main.Shape.describe"),
        ),
        ("_$s4main3fooyyF3barL_yyF", Some("bar #1  in foo")),
        ("_$s4main3fooyyFyycfU_", Some("closure #1 in foo")),
    ]);
}

/// A thunk or specialization is not the function it belongs to, and a
/// function whose name merely contains thunk-like letters is not a thunk.
#[test]
fn thunks_say_what_they_are() {
    check(&[
        (
            "_$ss5print_9separator10terminatoryypd_S2StFfA0_",
            Some("default argument 1 of print"),
        ),
        (
            "$sSE6encode2toys7Encoder_p_tKFTj",
            Some("dispatch thunk of Encodable.encode"),
        ),
        (
            "_$s10swift_rich5ColorO8rawValueACSgSS_tcfCTf4nd_n",
            Some("specialized Color.init"),
        ),
        ("_$s4main3foo1tyAA9TWTRTweetC_tF", Some("main.foo")),
    ]);
}

/// Accessors, static members, operators, initializers and private
/// declarations.
#[test]
fn accessors_initializers_operators_and_private_declarations() {
    check(&[
        (
            "_$ss11CommandLineO9argumentsSaySSGvgZ",
            Some("Swift.CommandLine.arguments.getter"),
        ),
        ("_$s4main3FooVyS2icig", Some("main.Foo.subscript.getter")),
        ("_$s4main3VecV2eeoiySbAC_ACtFZ", Some("static Vec.== infix")),
        ("_$s4main3FooCACycfC", Some("main.Foo.init")),
        ("_$s4main3FooV3barACSi_tcfC", Some("main.Foo.init")),
        (
            "_$sSa9repeating5countSayxGx_SitcfC",
            Some("Swift.Array.init"),
        ),
        (
            "_$sSD17dictionaryLiteralSDyxq_Gx_q_td_tcfC",
            Some("Swift.Dictionary.init"),
        ),
        ("_$s4main5OuterVAAVADycfC", Some("main.Outer.main.init")),
        (
            "_$s4main6Helper33_0123456789ABCDEF0123456789ABCDEFLLV3runyyF",
            Some("main.Helper.run"),
        ),
    ]);
}

/// Plain declarations keep the readable form the listings already show.
#[test]
fn plain_declarations_are_unchanged() {
    check(&[
        (
            "_$s17DamselSwiftSample9publicAddyS2iF",
            Some("DamselSwiftSample.publicAdd"),
        ),
        (
            "_$s17DamselSwiftSample4seedSivp",
            Some("DamselSwiftSample.seed"),
        ),
        ("_$sSa5countSivg", Some("Swift.Array.count.getter")),
        ("_$s4main4RectV8describeSSyF", Some("main.Rect.describe")),
        (
            "_$ss26DefaultStringInterpolationV13appendLiteralyySSF",
            Some("Swift.DefaultStringInterpolation.appendLiteral"),
        ),
        // Two generic parameters: the space in `<A, B>` is no label.
        ("$s6Review3fooyyx_q_tr0_lF", Some("Review.foo<A, B>")),
    ]);
    let generic = swift::demangle("$s6Review3fooyyx_q_tr0_lF").unwrap();
    assert!(!generic.is_thunk);
    assert_eq!(generic.module, "Review");
    assert_eq!(generic.name, "foo");
}

/// A method whose name is also an accessor name is still the method.
#[test]
fn method_named_like_an_accessor_keeps_its_name() {
    let method = swift::demangle("$s6Review6ReaderV4readyyF").unwrap();
    assert_eq!(method.display, "Review.Reader.read");
    assert_eq!(method.name, "read");
    let getter = swift::demangle("_$sSa5countSivg").unwrap();
    assert_eq!(getter.name, "count");
}

/// Text that is not a Swift mangling has no reading.
#[test]
fn non_manglings_have_no_reading() {
    check(&[
        ("_$s999xyz", None),
        ("_$s4ma!n3foo", None),
        ("$s2a\u{e9}4main", None),
        ("$sSCTMn", None),
        ("_$s", None),
        ("_main", None),
        // Cut-off manglings that the demangler reads as a bare word.
        ("_$s4main3foo", None),
        ("_$s4main", None),
    ]);
}

/// An extension member is declared in the extending module, not in the
/// module of the type it extends (`So` is the Objective-C import module
/// `__C`, never `Swift`). The reading says so as Swift prints it.
#[test]
fn extension_members_name_their_module() {
    check(&[
        (
            "_$sSo6UIViewC5MyAppE5shakeyyF",
            Some("(extension in MyApp):__C.UIView.shake() -> ()"),
        ),
        (
            "_$sSi4mainE3fooyyF",
            Some("(extension in main):Swift.Int.foo() -> ()"),
        ),
    ]);
    let read = swift::demangle("_$sSo6UIViewC5MyAppE5shakeyyF").unwrap();
    assert_ne!(read.module, "Swift");
    assert!(read.is_thunk, "not a plain declaration of UIView");
}

/// Async resume partials and merged functions are not the function they
/// come from, though Swift's short form prints only its name.
#[test]
fn hidden_markers_are_not_plain_declarations() {
    for mangled in [
        "_$s4main3fooyyYaFTQ0_",
        "_$s4main3fooyyYaFTY0_",
        "_$s4main3fooyyFTm",
    ] {
        let read = swift::demangle(mangled).unwrap();
        assert!(read.is_thunk, "{mangled}");
        assert_ne!(read.display, "main.foo", "{mangled}");
    }
    check(&[("_$s4main3fooyyFTm", Some("merged main.foo() -> ()"))]);
}

/// Operators whose names hold `<` are read, and stay labelled.
#[test]
fn angle_bracket_operators_are_read_and_labelled() {
    for mangled in ["$s6Review2lloiyS2i_SitF", "$s4main3VecV1loiySbAC_ACtFZ"] {
        let read = swift::demangle(mangled).unwrap_or_else(|| panic!("{mangled}"));
        assert!(read.is_thunk, "{mangled}: {}", read.display);
        assert!(read.display.contains('<'), "{mangled}: {}", read.display);
    }
}
