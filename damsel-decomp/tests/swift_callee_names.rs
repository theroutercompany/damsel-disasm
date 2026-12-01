//! A call to a Swift name prints the readable name only when the
//! demangler reads the whole entity. Shapes it reads only in part keep
//! the mangled name, so the pseudocode never names a different function.

use damsel_decomp::{lift_arm64, render_pseudocode};

#[rustfmt::skip]
const CALL: [u32; 2] = [
    0x94000003, // 1000: bl 0x100c
    0xd65f03c0, // 1004: ret
];

/// The pseudocode lines of a function at 0x1000 whose `bl` goes to a
/// symbol named `callee`.
fn lines(callee: &str) -> Vec<String> {
    let bytes: Vec<u8> = CALL.iter().flat_map(|word| word.to_le_bytes()).collect();
    let mut instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    let call = &mut instructions[0];
    let target = call
        .references
        .iter()
        .find_map(|reference| match reference {
            damsel_core::Reference::Call { target } => Some(*target),
            _ => None,
        })
        .unwrap();
    call.annotations
        .push(damsel_core::Annotation::TargetSymbol {
            address: target,
            name: callee.to_string(),
        });
    render_pseudocode(&lift_arm64(&instructions), Some("f"))
        .lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .collect()
}

fn call_line(callee: &str) -> String {
    lines(callee)
        .into_iter()
        .find(|line| line.ends_with("();"))
        .unwrap_or_else(|| panic!("no call line for {callee}"))
}

#[test]
fn functions_methods_and_accessors_are_readable() {
    for (mangled, readable) in [
        ("_$s4main3fooyyF", "main.foo();"),
        ("_$s4main4RectV8describeSSyF", "main.Rect.describe();"),
        ("_$s4main4RectV5widthSivg", "main.Rect.width.getter();"),
        ("_$s4main4RectV5widthSivs", "main.Rect.width.setter();"),
        (
            "_$ss11CommandLineO9argumentsSaySSGvgZ",
            "Swift.CommandLine.arguments.getter();",
        ),
        ("_$s4main3FooCACycfC", "main.Foo(init)();"),
        // Private type `Helper`: the discriminator follows its name.
        (
            "_$s4main6Helper33_0123456789ABCDEF0123456789ABCDEFLLV3runyyF",
            "main.Helper.run();",
        ),
        (
            "_$s4main6Helper33_0123456789ABCDEF0123456789ABCDEFLLV5valueSivg",
            "main.Helper.value.getter();",
        ),
    ] {
        assert_eq!(call_line(mangled), readable, "{mangled}");
    }
}

#[test]
fn partly_read_shapes_keep_the_mangled_name() {
    for mangled in [
        // Default-argument thunk of `print`.
        "_$ss5print_9separator10terminatoryypd_S2StFfA0_",
        // Outlined destroy of a value type, metadata accessor of a class.
        "_$ss26DefaultStringInterpolationVWOh",
        "_$s4main3FooCMa",
        // Method `foo` of the nested type `Outer.Inner`.
        "_$s4main5OuterV5InnerV3fooyyF",
        // `appendInterpolation`, spelled with a word substitution.
        "_$ss26DefaultStringInterpolationV06appendC0yyxs06CustomB11ConvertibleRzlF",
        // Local function `bar` inside `foo`.
        "_$s4main3fooyyF3barL_yyF",
        // Method `foo` in an extension of `Array` declared in `main`.
        "_$sSa4mainE3fooyyF",
        // Operators `==` and `+` of `Vec`.
        "_$s4main3VecV2eeoiySbAC_ACtFZ",
        "_$s4main3VecV1poiyA2C_ACtFZ",
        // Method `write` of `LoginProvider.Log`: `3Log` also occurs inside
        // the identifier `LoginProvider`.
        "_$s3App13LoginProviderV3LogV5writeyyF",
        // Method `fetch` in an extension declared in module `Net`.
        "_$s4Base13NetworkClientV3NetE5fetchyyF",
        // Initializer of a type nested in `Outer`, through a substitution.
        "_$s4main5OuterVAAVADycfC",
    ] {
        assert_eq!(call_line(mangled), format!("{mangled}();"), "{mangled}");
    }
}

#[test]
fn other_names_are_unchanged() {
    for name in ["_main", "swift_bridgeObjectRelease", "__Z3fooi", "_$s"] {
        assert_eq!(call_line(name), format!("{name}();"), "{name}");
    }
}

#[test]
fn header_prints_the_readable_name() {
    let bytes: Vec<u8> = [0xd65f03c0u32]
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
    let instructions = damsel_core::decode_aarch64(&bytes, 0x1000, None).unwrap();
    let pseudocode = render_pseudocode(&lift_arm64(&instructions), Some("_$s4main3fooyyF"));
    assert_eq!(pseudocode.lines[0].text, "fn main.foo() {");
    assert_eq!(pseudocode.name.as_deref(), Some("_$s4main3fooyyF"));
}
