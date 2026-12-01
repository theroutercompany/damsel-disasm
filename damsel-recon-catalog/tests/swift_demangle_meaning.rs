//! A readable Swift name names the same entity as the mangled one, or
//! there is no readable name. Shapes the demangler reads only in part
//! give `None`; thunks and what the compiler made for a type say what
//! they are.

use damsel_recon_catalog::swift;

fn display(mangled: &str) -> Option<String> {
    swift::demangle(mangled).map(|demangled| demangled.display)
}

/// `06appendC0` spells `appendInterpolation` with a word substitution;
/// read as six bytes it is `append`, another method.
#[test]
fn word_substituted_identifier_is_not_shortened() {
    let mangled = "_$ss26DefaultStringInterpolationV06appendC0yyxs06CustomB11ConvertibleRzlF";
    assert_eq!(display(mangled), None);
}

/// A type marker with no member after it: the entity is something the
/// compiler made for the type (an operation on it or its metadata), not
/// the type, and the display says so.
#[test]
fn type_operations_and_metadata_are_not_the_type() {
    for (mangled, readable) in [
        (
            "_$ss26DefaultStringInterpolationVWOh",
            "Swift.DefaultStringInterpolation (outlined copy or destroy)",
        ),
        ("_$s4main3FooCMa", "main.Foo (metadata accessor)"),
        ("_$s4main4RectVN", "main.Rect (type metadata)"),
        ("_$s4main4RectVMn", "main.Rect (type descriptor)"),
        ("_$s4main3FooCfD", "main.Foo (deallocating deinit)"),
        ("_$s4main4RectVMf", "main.Rect (compiler-generated)"),
    ] {
        assert_eq!(display(mangled).as_deref(), Some(readable), "{mangled}");
    }
}

/// Members of nested types and of extensions, and local functions, are
/// not the outer entity the demangler reads first.
#[test]
fn nested_extension_and_local_members_are_not_their_context() {
    for mangled in [
        "_$s4main5OuterV5InnerV3fooyyF",
        "_$sSa4mainE3fooyyF",
        "_$s4main3fooyyF3barL_yyF",
    ] {
        assert_eq!(display(mangled), None, "{mangled}");
    }
}

/// A thunk is not the function it belongs to; its display says so.
#[test]
fn thunks_say_what_they_are() {
    assert_eq!(
        display("_$ss5print_9separator10terminatoryypd_S2StFfA0_").as_deref(),
        Some("Swift.print (default argument 1)")
    );
    assert_eq!(
        display("_$ss5print_9separator10terminatoryypd_S2StFfA1_").as_deref(),
        Some("Swift.print (default argument 2)")
    );
    assert_eq!(
        display("$sSE6encode2toys7Encoder_p_tKFTj").as_deref(),
        Some("Swift.Encodable.encode (dispatch thunk)")
    );
}

/// A static accessor keeps its kind.
#[test]
fn static_getter_is_a_getter() {
    assert_eq!(
        display("_$ss11CommandLineO9argumentsSaySSGvgZ").as_deref(),
        Some("Swift.CommandLine.arguments.getter")
    );
}

/// The shapes it reads completely keep their readable names.
#[test]
fn complete_readings_are_unchanged() {
    for (mangled, readable) in [
        (
            "_$s17DamselSwiftSample9publicAddyS2iF",
            "DamselSwiftSample.publicAdd",
        ),
        ("_$s17DamselSwiftSample4seedSivp", "DamselSwiftSample.seed"),
        ("_$sSa5countSivg", "Swift.Array.count.getter"),
        ("_$s4main4RectV8describeSSyF", "main.Rect.describe"),
        ("_$s4main3FooCACycfC", "main.Foo(init)"),
        ("_$s4main5OuterV5InnerVACycfC", "main.Outer.Inner(init)"),
        (
            "_$ss26DefaultStringInterpolationV13appendLiteralyySSF",
            "Swift.DefaultStringInterpolation.appendLiteral",
        ),
    ] {
        assert_eq!(display(mangled).as_deref(), Some(readable), "{mangled}");
    }
}

/// A private declaration carries a discriminator (`33_<hash>LL`) after
/// its identifier; the entity is what follows it, not the identifier.
#[test]
fn private_discriminator_is_skipped() {
    for (mangled, readable) in [
        (
            "_$s4main6Helper33_0123456789ABCDEF0123456789ABCDEFLLV3runyyF",
            Some("main.Helper.run"),
        ),
        (
            "_$s4main6Helper33_0123456789ABCDEF0123456789ABCDEFLLV5valueSivg",
            Some("main.Helper.value.getter"),
        ),
        (
            "_$s4main3foo33_0123456789ABCDEF0123456789ABCDEFLLyyF",
            Some("main.foo"),
        ),
    ] {
        assert_eq!(display(mangled).as_deref(), readable, "{mangled}");
    }
}

/// Operators spell their characters as letters (`ee` is `==`, `p` is
/// `+`); read as a name they would name a method that may not exist.
#[test]
fn operators_have_no_readable_name() {
    for mangled in [
        "_$s4main3VecV2eeoiySbAC_ACtFZ",
        "_$s4main3VecV1poiyA2C_ACtFZ",
    ] {
        assert_eq!(display(mangled), None, "{mangled}");
    }
}

/// An initializer's first identifier after the type is an argument
/// label, not a member; an initializer of a type nested through a
/// substitution is not the outer type's.
#[test]
fn initializer_names_its_own_type() {
    assert_eq!(
        display("_$s4main3FooV3barACSi_tcfC").as_deref(),
        Some("main.Foo(init)")
    );
    assert_eq!(display("_$s4main5OuterVAAVADycfC"), None);
}
