//! Readable Itanium C++ names: the text, what stays raw, and the bounds
//! on the work for one name.
//!
//! The text follows LLVM 20.1.2 byte for byte. `data/itanium_names.tsv`
//! holds names of open-source libraries with that release's text; the
//! tables here cover the constructs one by one.
//!
//! The bounds are counts (steps, depth, output bytes), so every test of
//! them is deterministic: no test here measures time.

use damsel_recon_catalog::itanium::{
    self, DEFAULT_LIMITS, Limits, Stats, Stop, demangle, demangle_with, demangle_with_stats,
};

const FIXTURE: &str = include_str!("data/itanium_names.tsv");

/// `(mangled, text)` rows of the fixture.
fn fixture() -> Vec<(&'static str, &'static str)> {
    FIXTURE
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            line.split_once('\t')
                .unwrap_or_else(|| panic!("fixture row without a tab: {line}"))
        })
        .collect()
}

fn check(cases: &[(&str, &str)]) {
    for (mangled, text) in cases {
        assert_eq!(demangle(mangled).as_deref(), Some(*text), "{mangled}");
    }
}

// ------------------------------------------------------------ 1: the text

#[test]
fn functions_methods_and_qualifiers() {
    check(&[
        ("_Z3foov", "foo()"),
        ("_Z3fooi", "foo(int)"),
        ("_Z3fooPKc", "foo(char const*)"),
        ("_Z3fooiz", "foo(int, ...)"),
        ("_Z3var", "var"),
        ("_ZN2ns3varE", "ns::var"),
        ("_ZL6helperv", "helper()"),
        ("_ZN2nsL6helperEv", "ns::helper()"),
        ("_ZN2ns5Klass6methodEi", "ns::Klass::method(int)"),
        ("_ZNK2ns5Klass3getEv", "ns::Klass::get() const"),
        ("_ZNV2ns5Klass3getEv", "ns::Klass::get() volatile"),
        ("_ZNR2ns5Klass3getEv", "ns::Klass::get() &"),
        ("_ZNKO2ns5Klass3getEv", "ns::Klass::get() const &&"),
        ("_ZN12_GLOBAL__N_13fooEv", "(anonymous namespace)::foo()"),
        (
            "_ZN2ns12_GLOBAL__N_15KlassC2Ev",
            "ns::(anonymous namespace)::Klass::Klass()",
        ),
    ]);
}

#[test]
fn constructors_and_destructors() {
    check(&[
        ("_ZN2ns5KlassC1Ev", "ns::Klass::Klass()"),
        ("_ZN2ns5KlassC2ERKS0_", "ns::Klass::Klass(ns::Klass const&)"),
        ("_ZN2ns5KlassD0Ev", "ns::Klass::~Klass()"),
        ("_ZN2ns5KlassD1Ev", "ns::Klass::~Klass()"),
        ("_ZN2ns5KlassD2Ev", "ns::Klass::~Klass()"),
        ("_ZN2ns5KlassCI1NS_4BaseEEi", "ns::Klass::Klass(int)"),
        ("_ZN2ns5KlassCI2NS_4BaseEEi", "ns::Klass::Klass(int)"),
        (
            "_ZN2ns5KlassIiEC1ERKS1_",
            "ns::Klass<int>::Klass(ns::Klass<int> const&)",
        ),
    ]);
}

#[test]
fn operators() {
    check(&[
        (
            "_ZN2ns5KlassaSERKS0_",
            "ns::Klass::operator=(ns::Klass const&)",
        ),
        (
            "_ZN2ns5KlasseqERKS0_",
            "ns::Klass::operator==(ns::Klass const&)",
        ),
        ("_ZN2ns5KlassixEm", "ns::Klass::operator[](unsigned long)"),
        ("_ZN2ns5KlassclEv", "ns::Klass::operator()()"),
        ("_ZN2ns5KlassptEv", "ns::Klass::operator->()"),
        ("_ZN2ns5KlassppEv", "ns::Klass::operator++()"),
        ("_ZN2ns5KlassppEi", "ns::Klass::operator++(int)"),
        ("_ZN2ns5KlasscvbEv", "ns::Klass::operator bool()"),
        (
            "_ZNK2ns5KlasscvPKcEv",
            "ns::Klass::operator char const*() const",
        ),
        (
            "_ZN2nsanERKNS_5KlassES2_",
            "ns::operator&(ns::Klass const&, ns::Klass const&)",
        ),
        (
            "_ZN2nsaaERKNS_5KlassES2_",
            "ns::operator&&(ns::Klass const&, ns::Klass const&)",
        ),
        (
            "_ZN2nsooERKNS_5KlassES2_",
            "ns::operator||(ns::Klass const&, ns::Klass const&)",
        ),
        ("_ZN2nscoERKNS_5KlassE", "ns::operator~(ns::Klass const&)"),
        (
            "_ZN2nseoERKNS_5KlassES2_",
            "ns::operator^(ns::Klass const&, ns::Klass const&)",
        ),
        (
            "_ZN2nscmERKNS_5KlassES2_",
            "ns::operator,(ns::Klass const&, ns::Klass const&)",
        ),
        (
            "_ZN2nsssERKNS_5KlassES2_",
            "ns::operator<=>(ns::Klass const&, ns::Klass const&)",
        ),
        (
            "_ZN2nslsERSoRKNS_5KlassE",
            "ns::operator<<(std::ostream&, ns::Klass const&)",
        ),
        (
            "_ZN2nsawERKNS_5KlassE",
            "ns::operator co_await(ns::Klass const&)",
        ),
        ("_ZN2nsli2kmEe", "ns::operator\"\" km(long double)"),
        ("_Znwm", "operator new(unsigned long)"),
        ("_Znam", "operator new[](unsigned long)"),
        ("_ZdlPv", "operator delete(void*)"),
        ("_ZdaPvm", "operator delete[](void*, unsigned long)"),
    ]);
}

#[test]
fn templates_and_substitutions() {
    check(&[
        ("_Z4swapIiEvRT_S1_", "void swap<int>(int&, int&)"),
        (
            "_ZNK2ns5Klass3getIiEET_v",
            "int ns::Klass::get<int>() const",
        ),
        ("_ZN2ns5KlassIiE6methodEv", "ns::Klass<int>::method()"),
        (
            "_Z3fooIN2ns5KlassEET_RKS2_S4_",
            "ns::Klass foo<ns::Klass>(ns::Klass const&, ns::Klass const&)",
        ),
        (
            "_Z3fooSt6vectorIiSaIiEES1_S1_",
            "foo(std::vector<int, std::allocator<int>>, std::vector<int, std::allocator<int>>, \
             std::vector<int, std::allocator<int>>)",
        ),
        (
            "_Z3fooIJidcEEvDpT_",
            "void foo<int, double, char>(int, double, char)",
        ),
        ("_Z3fooIJEEvDpT_", "void foo<>()"),
        (
            "_Z3fooIiJcdEEvT_DpT0_",
            "void foo<int, char, double>(int, char, double)",
        ),
        (
            "_Z1fIJFvvEiEEvDpPT_",
            "void f<void (), int>(void (*)(), int*)",
        ),
        ("_Z3fooIDaEvv", "void foo<auto>()"),
        ("_Z3fooIDcEvv", "void foo<decltype(auto)>()"),
        ("_Z3fooIiEDav", "auto foo<int>()"),
        ("_Z3fooIiEDcv", "decltype(auto) foo<int>()"),
    ]);
}

#[test]
fn literal_template_arguments() {
    check(&[
        ("_Z3fooILi5EEvv", "void foo<5>()"),
        ("_Z3fooILin5EEvv", "void foo<-5>()"),
        ("_Z3fooILm5EEvv", "void foo<5ul>()"),
        ("_Z3fooILb1EEvv", "void foo<true>()"),
        ("_Z3fooILc65EEvv", "void foo<(char)65>()"),
        ("_Z3fooILDnEEvv", "void foo<nullptr>()"),
        ("_Z3fooILN2ns5ColorE2EEvv", "void foo<(ns::Color)2>()"),
        ("_Z3fooIL_Z3barvEEvv", "void foo<bar()>()"),
        ("_Z3fooITsN2ns5KlassEEvv", "void foo<struct ns::Klass>()"),
        ("_Z3fooITeN2ns5ColorEEvv", "void foo<enum ns::Color>()"),
    ]);
}

#[test]
fn std_abbreviations() {
    check(&[
        ("_Z3barRKSsOSs", "bar(std::string const&, std::string&&)"),
        (
            "_ZNSt6vectorIiSaIiEE9push_backERKi",
            "std::vector<int, std::allocator<int>>::push_back(int const&)",
        ),
        (
            "_ZNSt3mapISsiSt4lessISsESaISt4pairIKSsiEEEixERS3_",
            "std::map<std::string, int, std::less<std::string>, \
             std::allocator<std::pair<std::string const, int>>>::operator[](std::string const&)",
        ),
        // A constructor or destructor names the class in its long form.
        (
            "_ZNSsC1EPKcRKSaIcE",
            "std::basic_string<char, std::char_traits<char>, std::allocator<char>>::\
             basic_string(char const*, std::allocator<char> const&)",
        ),
        (
            "_ZNSsD1Ev",
            "std::basic_string<char, std::char_traits<char>, std::allocator<char>>::~basic_string()",
        ),
        ("_ZNSs6appendEPKc", "std::string::append(char const*)"),
        ("_ZNSaIcEC1Ev", "std::allocator<char>::allocator()"),
        (
            "_ZNSdD0Ev",
            "std::basic_iostream<char, std::char_traits<char>>::~basic_iostream()",
        ),
        ("_ZNSolsEi", "std::ostream::operator<<(int)"),
        ("_ZNSirsERi", "std::istream::operator>>(int&)"),
        (
            "_ZStlsISt11char_traitsIcEERSt13basic_ostreamIcT_ES5_PKc",
            "std::basic_ostream<char, std::char_traits<char>>& \
             std::operator<<<std::char_traits<char>>(\
             std::basic_ostream<char, std::char_traits<char>>&, char const*)",
        ),
        (
            "_ZNSt7__cxx1112basic_stringIcSt11char_traitsIcESaIcEE6appendEPKc",
            "std::__cxx11::basic_string<char, std::char_traits<char>, std::allocator<char>>::\
             append(char const*)",
        ),
        (
            "_ZNSt3__16vectorIiNS_9allocatorIiEEE9push_backEOi",
            "std::__1::vector<int, std::__1::allocator<int>>::push_back(int&&)",
        ),
    ]);
}

#[test]
fn abi_tags() {
    check(&[
        ("_Z3getB5cxx11v", "get[abi:cxx11]()"),
        (
            "_ZNKSt7__cxx1112basic_stringIcSt11char_traitsIcESaIcEE5c_strB5cxx11Ev",
            "std::__cxx11::basic_string<char, std::char_traits<char>, std::allocator<char>>::\
             c_str[abi:cxx11]() const",
        ),
        (
            "_ZNSt3__112basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEEC1B8ne180100EPKc",
            "std::__1::basic_string<char, std::__1::char_traits<char>, \
             std::__1::allocator<char>>::basic_string[abi:ne180100](char const*)",
        ),
    ]);
}

#[test]
fn lambdas_unnamed_types_and_local_names() {
    check(&[
        (
            "_ZZ4mainENKUlvE_clEv",
            "main::'lambda'()::operator()() const",
        ),
        (
            "_ZZ4mainENKUliE0_clEi",
            "main::'lambda0'(int)::operator()(int) const",
        ),
        (
            "_ZZN2ns5Klass6methodEiENKUlT_E_clIiEEDaS2_",
            "auto ns::Klass::method(int)::'lambda'(auto)::operator()<int>('lambda'(auto)) const",
        ),
        ("_ZN2ns5Klass5innerMUlvE_E", "ns::Klass::inner::'lambda'()"),
        ("_ZN2nsUt_C1Ev", "ns::'unnamed'::()"),
        (
            "_ZNSt8functionIFivEEC1IZ4mainEUlvE_vEET_",
            "std::function<int ()>::function<main::'lambda'(), void>(main::'lambda'())",
        ),
        ("_ZZ3foovE1x", "foo()::x"),
        ("_ZZ3foovE1x_0", "foo()::x"),
        ("_ZZ3foovE1x__10_", "foo()::x"),
        ("_ZZ3foovE1x12", "foo()::x"),
        ("_ZZ3foovEs", "foo()::string literal"),
        ("_ZZ3foovEN5Local3runEv", "foo()::Local::run()"),
        (
            "_ZZN2ns5Klass6methodEiE5count",
            "ns::Klass::method(int)::count",
        ),
    ]);
}

#[test]
fn vtables_thunks_guards_and_other_special_names() {
    check(&[
        ("_ZTVN2ns5KlassE", "vtable for ns::Klass"),
        ("_ZTTN2ns5KlassE", "VTT for ns::Klass"),
        ("_ZTIN2ns5KlassE", "typeinfo for ns::Klass"),
        ("_ZTSN2ns5KlassE", "typeinfo name for ns::Klass"),
        ("_ZTIPKc", "typeinfo for char const*"),
        (
            "_ZThn16_N2ns5KlassD1Ev",
            "non-virtual thunk to ns::Klass::~Klass()",
        ),
        (
            "_ZTv0_n24_N2ns5KlassD0Ev",
            "virtual thunk to ns::Klass::~Klass()",
        ),
        (
            "_ZTch0_h8_N2ns5Klass5cloneEv",
            "covariant return thunk to ns::Klass::clone()",
        ),
        (
            "_ZTCN2ns7DerivedE16_NS_4BaseE",
            "construction vtable for ns::Base-in-ns::Derived",
        ),
        ("_ZGVZ3foovE1x", "guard variable for foo()::x"),
        ("_ZGRN2ns3refE_", "reference temporary for ns::ref"),
        ("_ZGRN2ns3refE0_", "reference temporary for ns::ref"),
        ("_ZTWN2ns3tlsE", "thread-local wrapper routine for ns::tls"),
        (
            "_ZTHN2ns3tlsE",
            "thread-local initialization routine for ns::tls",
        ),
    ]);
}

#[test]
fn clone_suffixes() {
    check(&[
        ("_Z3foov.cold", "foo() (.cold)"),
        ("_Z3fooi.part.0", "foo(int) (.part.0)"),
        (
            "_ZN2ns5Klass6methodEi.constprop.0",
            "ns::Klass::method(int) (.constprop.0)",
        ),
        (
            "_ZN2ns5Klass6methodEi.isra.0.cold",
            "ns::Klass::method(int) (.isra.0.cold)",
        ),
    ]);
}

#[test]
fn types() {
    check(&[
        ("_Z3fooPFivE", "foo(int (*)())"),
        ("_Z3fooPFiPFvvEE", "foo(int (*)(void (*)()))"),
        ("_Z3fooPDoFvvE", "foo(void (*)() noexcept)"),
        ("_Z1fPDwiEFvvE", "f(void (*)() throw(int))"),
        ("_Z3fooRA10_i", "foo(int (&) [10])"),
        ("_Z3fooPA3_A4_i", "foo(int (*) [3][4])"),
        ("_Z3fooMN2ns5KlassEi", "foo(int ns::Klass::*)"),
        ("_Z3fooMN2ns5KlassEFivE", "foo(int (ns::Klass::*)())"),
        ("_Z3fooMN2ns5KlassEKFivE", "foo(int (ns::Klass::*)() const)"),
        ("_Z3fooPrKc", "foo(char const restrict*)"),
        ("_Z3fooPVKc", "foo(char const volatile*)"),
        ("_Z3fooCd", "foo(double complex)"),
        (
            "_Z3foonoDnDsDiDu",
            "foo(__int128, unsigned __int128, std::nullptr_t, char16_t, char32_t, char8_t)",
        ),
        (
            "_Z3fooDF16_DF128_DF16b",
            "foo(_Float16, _Float128, std::bfloat16_t)",
        ),
        ("_Z3foou6__mfp8", "foo(__mfp8)"),
    ]);
}

/// A Mach-O symbol has one more leading underscore.
#[test]
fn mach_o_names_have_one_more_underscore() {
    check(&[
        ("__Z3fooi", "foo(int)"),
        ("__ZN2ns5Klass6methodEi", "ns::Klass::method(int)"),
        (
            "__ZNSt3__16vectorIiNS_9allocatorIiEEE9push_backEOi",
            "std::__1::vector<int, std::__1::allocator<int>>::push_back(int&&)",
        ),
        ("__ZTVN2ns5KlassE", "vtable for ns::Klass"),
    ]);
}

// ------------------------------------------------------------ 2: fixture

#[test]
fn fixture_names_read_as_the_reference_prints_them() {
    let rows = fixture();
    assert!(rows.len() >= 400, "{} rows", rows.len());
    assert!(
        FIXTURE.contains("Oracle: LLVM 20.1.2"),
        "the fixture states its oracle"
    );
    // A caller keys stored text by the version and the default bounds: a
    // change of the text of any row, or of a bound, needs a new version.
    assert_eq!(itanium::VERSION, 1);
    assert_eq!(DEFAULT_LIMITS.steps, 16_384);
    assert_eq!(DEFAULT_LIMITS.depth, 256);
    assert_eq!(DEFAULT_LIMITS.output_bytes, 16_384);
    let mut wrong = Vec::new();
    for (mangled, text) in &rows {
        assert_ne!(mangled, text, "a row whose text is the name itself");
        let ours = demangle(mangled);
        if ours.as_deref() != Some(*text) {
            wrong.push(format!("{mangled}\n  ours: {ours:?}\n  want: {text}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} rows differ:\n{}",
        wrong.len(),
        rows.len(),
        wrong[..wrong.len().min(5)].join("\n")
    );
}

// ------------------------------------------------------------ 3: depth of real code

/// `B<B<…B<A, A>…, A>, A>` with `levels` levels: mangled, and as text.
fn nested_template(levels: usize) -> (String, String) {
    let mangled = format!(
        "_Z1fI{}1A{}EvT_",
        "1BI".repeat(levels),
        "1AE".repeat(levels)
    );
    let ty = format!("{}A{}", "B<".repeat(levels), ", A>".repeat(levels));
    (mangled, format!("void f<{ty}>({ty})"))
}

/// Expression templates nest one level per operand (a string builder
/// over forty parts is forty levels). Such a name needs more depth than
/// a small fixed limit such as 96 levels gives, and it has to read.
#[test]
fn a_template_forty_levels_deep_reads() {
    let (mangled, text) = nested_template(40);
    let (result, stats) = demangle_with_stats(&mangled, &DEFAULT_LIMITS);
    assert_eq!(result.as_deref(), Ok(text.as_str()));
    assert!(
        stats.max_depth > 96 && stats.max_depth <= DEFAULT_LIMITS.depth,
        "depth {}",
        stats.max_depth
    );
    let shallow = Limits {
        depth: 96,
        ..DEFAULT_LIMITS
    };
    assert_eq!(demangle_with(&mangled, &shallow), Err(Stop::Depth));
}

// ------------------------------------------------------------ 4: unsupported

/// Names with a construct outside the part of the grammar that is read.
/// The reference reads every one of them; here each stays raw, refused
/// by the parser after it has done some work, never guessed at.
const UNSUPPORTED: &[(&str, &str)] = &[
    // The first three are names of LLVM 20.
    (
        "an expression as a template argument",
        "_ZN4llvmeqIlLj4ELj4ESt4lessIlEEEbRKNS_8SmallSetIT_XT0_ET2_EERKNS3_IS4_XT1_ES5_EE",
    ),
    (
        "a template-parameter declaration in template arguments",
        "_ZN4llvm15callDefaultCtorINS_8CFIFixupETnNSt9enable_ifIXtlSt24is_default_constructibleIT_EEEbE4typeELb1EEEPNS_4PassEv",
    ),
    (
        "decltype",
        "_ZStneIN4llvm8TypeSizeENS0_5APIntEENSt9enable_ifIXsr14is_convertibleIDTneclsr3stdE7declvalIRKT_EEclsr3stdE7declvalIRKT0_EEEbEE5valueEbE4typeERKSt8optionalIS4_ES9_",
    ),
    (
        "the address of a function as a template argument",
        "_Z3fooIXadL_Z3barvEEEvv",
    ),
    ("a type template-parameter declaration", "_Z1fITyiEvv"),
    ("a decltype return type", "_Z1fIiEDTcvT_Li0EES0_"),
    ("a decltype of a parameter", "_Z1fIiEvDtfp_E"),
    ("a vector type", "_Z1fDv4_f"),
    ("_BitInt", "_Z1fDB8_"),
    ("a constrained auto", "_Z1fDk1C"),
    ("a requires clause", "_Z1fIiEvT_QLb1E"),
    (
        "an array bound that is a template parameter",
        "_Z1fIiLi3EEvRAT0__T_",
    ),
    ("a member-like friend", "_ZN1KF1fEv"),
    ("an enable_if attribute", "_Z1fUa9enable_ifIXLb1EEEv"),
    ("a template parameter object", "_ZTAXtl1KEE"),
    ("a module name", "_ZW3Mod1fv"),
    ("a module initializer", "_ZGIW3Mod"),
    ("a structured binding", "_ZDC1a1bE"),
    ("an explicit object parameter", "_ZNH1K1fES_"),
    ("a floating-point literal", "_Z1fILf3f800000EEvv"),
    ("a string literal as a template argument", "_Z1fILA4_KcEEvv"),
    ("a lambda as a template argument", "_Z1fILUlvE_EEvv"),
    (
        "a lambda with a template-parameter declaration",
        "_ZNK1KUlTyT_E_clIiEEDaS0_",
    ),
    ("a block literal", "_ZZ1fvEUb_"),
    (
        "an Objective-C protocol qualifier",
        "_Z1fPU11objcproto1P11objc_object",
    ),
    (
        "a conversion operator that names a template parameter before its argument",
        "_ZN1KcvT_IiEEv",
    ),
];

#[test]
fn unsupported_constructs_are_refused_not_guessed() {
    for (what, mangled) in UNSUPPORTED {
        let (result, stats) = demangle_with_stats(mangled, &DEFAULT_LIMITS);
        assert_eq!(result, Err(Stop::Unsupported), "{what}: {mangled}");
        assert!(
            stats.steps > 0,
            "{what}: refused without a parse: {mangled}"
        );
        assert_eq!(demangle(mangled), None, "{what}: {mangled}");
    }
}

/// A block invoke function has two more underscores before `_Z`. It
/// stays raw in this version.
#[test]
fn block_invoke_functions_stay_raw() {
    assert_eq!(demangle("__Z1fv").as_deref(), Some("f()"));
    for mangled in [
        "___Z1fv_block_invoke",
        "___Z1fv_block_invoke_2",
        "____Z1fv_block_invoke",
    ] {
        assert_eq!(
            demangle_with(mangled, &DEFAULT_LIMITS),
            Err(Stop::Unsupported),
            "{mangled}"
        );
    }
}

/// LLVM 20.1.2 does not read `operator->*` as the name of a function, so
/// there is no reference text for it and the name stays raw; its sibling
/// `operator->` reads.
#[test]
fn an_operator_the_reference_does_not_name_stays_raw() {
    assert_eq!(
        demangle("_ZN2ns5KlassptEv").as_deref(),
        Some("ns::Klass::operator->()")
    );
    assert_eq!(
        demangle_with("_ZN2nspmERKNS_5KlassEMS0_i", &DEFAULT_LIMITS),
        Err(Stop::Unsupported)
    );
}

// ------------------------------------------------------------ 5: malformed

#[test]
fn malformed_and_truncated_names_have_no_text() {
    for mangled in [
        "",
        "_",
        "Z",
        "_Z",
        "__Z",
        "_Z0",
        "_Z3",
        "_Z3fo",
        "_Z99foo",
        "_Z18446744073709551616fooi",
        "_ZN",
        "_ZNE",
        "_ZN3foo",
        "_ZNK",
        "_ZL",
        "_Z3fooI",
        "_Z3fooIi",
        "_Z3fooP",
        "_Z3fooS_",
        "_Z3fooS0_",
        "_Z3fooT_",
        "_Z3fooA_",
        "_Z3fooF",
        "_Z3fooM",
        "_Z3fooIL",
        "_Z3fooILiE",
        "_Z3fooIJ",
        "_Z3fooB",
        "_Z3fooB3",
        "_ZTV",
        "_ZTh",
        "_ZThn8_",
        "_ZGV",
        "_ZZ3foov",
        "_ZZ3foovE",
        "_ZC1v",
        "_ZSt",
        "_ZS_",
        "_ZNS_3fooE",
        "_Z4mainE",
        "_Z3foo!",
        "_Z3foo i",
        "_Z3fooi_extra",
        "_Z3fooi\n",
        "_Z3fooi\0",
        "main",
        "_main",
        "_R3foo",
        "_$s4main3fooyyF",
        "?foo@@YAXXZ",
    ] {
        assert_eq!(
            demangle_with(mangled, &DEFAULT_LIMITS),
            Err(Stop::Malformed),
            "{mangled:?}"
        );
        assert_eq!(demangle(mangled), None, "{mangled:?}");
    }
}

/// A name cut anywhere is text or a stop, and never a panic. Cut after
/// the last byte it is the name.
#[test]
fn every_prefix_of_a_name_is_handled() {
    let rows = fixture();
    let mut read = 0;
    for (mangled, text) in rows.iter().step_by(7) {
        for end in 0..=mangled.len() {
            let result = demangle_with(&mangled[..end], &DEFAULT_LIMITS);
            if end == mangled.len() {
                assert_eq!(result.as_deref(), Ok(*text), "{mangled}");
                read += 1;
            } else if let Ok(shorter) = result {
                assert!(!shorter.is_empty(), "{}", &mangled[..end]);
            }
        }
    }
    assert!(read >= 50, "{read} names");
}

// ------------------------------------------------------------ 6, 7: steps

/// A name of 200 bytes, as libstdc++ and LLVM produce by the thousand.
const ORDINARY: &str = "_ZNSt8_Rb_treeINSt7__cxx1112basic_stringIcSt11char_traitsIcESaIcEEESt4pairIKS5_N4llvm5SMLocEESt10_Select1stISA_ESt4lessIS5_ESaISA_EE29_M_get_insert_hint_unique_posESt23_Rb_tree_const_iteratorISA_ERS7_";

fn ordinary_text() -> &'static str {
    fixture()
        .iter()
        .find(|(mangled, _)| *mangled == ORDINARY)
        .expect("the ordinary name is a fixture row")
        .1
}

#[test]
fn the_step_counter_counts_an_ordinary_name() {
    assert_eq!(ORDINARY.len(), 200);
    let (result, stats) = demangle_with_stats(ORDINARY, &DEFAULT_LIMITS);
    assert_eq!(result.as_deref(), Ok(ordinary_text()));
    assert!(
        (20..=1000).contains(&stats.steps),
        "{} steps for a 200-byte name",
        stats.steps
    );
    assert!(stats.nodes > 0 && stats.nodes <= stats.steps, "{stats:?}");
    assert!(stats.max_depth > 0, "{stats:?}");
    assert_eq!(
        stats.bytes_written,
        ordinary_text().len() as u64,
        "nothing is erased in this name"
    );
}

/// The test that fails when the step bound is not enforced.
#[test]
fn the_step_bound_is_enforced() {
    let small = Limits {
        steps: 64,
        ..DEFAULT_LIMITS
    };
    let (result, stats) = demangle_with_stats(ORDINARY, &small);
    assert_eq!(result, Err(Stop::Steps));
    assert_eq!(stats.steps, 64, "stops at the bound, not after it");
    // The name needs more than 64 steps to parse, so it stops in the
    // parser: nothing was printed, and no more nodes exist than steps
    // were allowed. A bound that only the printer checks fails here.
    assert_eq!(stats.bytes_written, 0);
    assert!(stats.nodes <= 64, "{} nodes", stats.nodes);

    // The bound is exact: the steps the name needs are enough, one fewer
    // is not.
    let (_, needed) = demangle_with_stats(ORDINARY, &DEFAULT_LIMITS);
    let exact = Limits {
        steps: needed.steps,
        ..DEFAULT_LIMITS
    };
    assert_eq!(
        demangle_with(ORDINARY, &exact).as_deref(),
        Ok(ordinary_text())
    );
    let one_short = Limits {
        steps: needed.steps - 1,
        ..DEFAULT_LIMITS
    };
    assert_eq!(demangle_with(ORDINARY, &one_short), Err(Stop::Steps));
    let none = Limits {
        steps: 0,
        ..DEFAULT_LIMITS
    };
    assert_eq!(demangle_with(ORDINARY, &none), Err(Stop::Steps));
}

/// What each of these names costs. The cost of a name decides whether a
/// name near the step bound reads or stays raw, so it is part of the
/// scheme: a change to a number here can change which names read, and
/// then `VERSION` changes with it. Between them the names pass every
/// loop of the parser and of the printer, so a loop or a call that stops
/// charging changes a number here.
const CHARGES: &[(&str, u32)] = &[
    ("_Z3foov", 7),
    ("_Z3fooPKc", 16),
    ("_ZN2ns5KlassC1Ev", 19),
    ("_ZN2ns5KlassD0Ev", 19),
    ("_Z3getB5cxx11v", 10),
    ("_Z4swapIiEvRT_S1_", 35),
    ("_Z3fooIJidcEEvDpT_", 49),
    ("_Z3fooIJEEvDpT_", 23),
    ("_Z3fooIiJcdEEvT_DpT0_", 50),
    ("_Z1fIJFvvEiEEvDpPT_", 61),
    ("_ZZ4mainENKUliE0_clEi", 28),
    ("_ZN2nsUt_C1Ev", 18),
    ("_ZZ3foovE1x_0", 14),
    ("_ZZ3foovE1x__10_", 16),
    ("_ZZ3foovE1x12", 15),
    ("_ZThn16_N2ns5KlassD1Ev", 25),
    ("_ZTv0_n24_N2ns5KlassD0Ev", 26),
    ("_ZGVZ3foovE1x", 16),
    ("_ZTVN2ns5KlassE", 14),
    ("_Z3fooRA10_i", 24),
    ("_Z3fooRKA10_i", 28),
    ("_Z3fooPA3_A4_i", 23),
    ("_Z3fooPFivE", 20),
    ("_Z1fPDwiEFvvE", 25),
    ("_ZNSt8functionIFivEEC1IZ4mainEUlvE_vEET_", 64),
    (ORDINARY, 394),
    // One short name of each synthetic family.
    ("_ZN1a1a1a1a1a1a1a1aEv", 43),
    ("_Z1fPPPPPPPPi", 27),
    ("_Z1fRRRRRRRRi", 36),
    ("_Z1f1TI1TI1TI1TI1TI1TI1TI1TIiEEEEEEEE", 99),
    ("_Z1f1PIiiES_IS_S_ES_IS0_S0_ES_IS1_S1_ES_IS2_S2_E", 171),
];

#[test]
fn the_charge_for_a_name_is_fixed() {
    for (mangled, steps) in CHARGES {
        let (result, stats) = demangle_with_stats(mangled, &DEFAULT_LIMITS);
        assert!(result.is_ok(), "{mangled}: {result:?}");
        assert_eq!(stats.steps, *steps, "{mangled}");
        // The same steps are enough, one fewer is not.
        let exact = Limits {
            steps: *steps,
            ..DEFAULT_LIMITS
        };
        assert_eq!(demangle_with(mangled, &exact), result, "{mangled}");
        let one_short = Limits {
            steps: *steps - 1,
            ..DEFAULT_LIMITS
        };
        assert_eq!(
            demangle_with(mangled, &one_short),
            Err(Stop::Steps),
            "{mangled}"
        );
    }
}

/// The steps charged after the first byte of text, and the text. With no
/// output allowed the printer stops at its first byte, so the whole cost
/// less that cost was charged while printing.
fn steps_while_printing(mangled: &str) -> (usize, String) {
    let (text, whole) = demangle_with_stats(mangled, &DEFAULT_LIMITS);
    let none = Limits {
        output_bytes: 0,
        ..DEFAULT_LIMITS
    };
    let (stopped, before) = demangle_with_stats(mangled, &none);
    assert_eq!(stopped, Err(Stop::Output), "{mangled}");
    assert_eq!(before.bytes_written, 0, "{mangled}");
    assert!(before.steps <= whole.steps, "{mangled}");
    (
        (whole.steps - before.steps) as usize,
        text.unwrap_or_else(|stop| panic!("{mangled}: {stop:?}")),
    )
}

/// The printer pays for what it visits, not only for the bytes it
/// writes: a bound that charges the parser and the bytes alone fails
/// here.
#[test]
fn the_printer_is_charged_for_what_it_visits() {
    for count in [16, 64, 200] {
        // Every pointer and the pointee are printed.
        let (steps, text) = steps_while_printing(&format!("_Z1f{}i", "P".repeat(count)));
        assert!(
            steps >= count + 1 + text.len() / 32,
            "pointer chain of {count}: {steps} steps for {} bytes",
            text.len()
        );
        // Every component after the first is printed.
        let (steps, text) = steps_while_printing(&format!("_ZN{}Ev", "1a".repeat(count)));
        assert!(
            steps >= count - 1 + text.len() / 32,
            "flat nested name of {count}: {steps} steps for {} bytes",
            text.len()
        );
        // One reference is printed, and the text has seven bytes, but
        // the walk down the chain costs two steps for each reference.
        let (steps, text) = steps_while_printing(&format!("_Z1f{}i", "R".repeat(count)));
        assert_eq!(text, "f(int&)");
        assert!(
            steps >= 2 * count,
            "reference chain of {count}: {steps} steps"
        );
    }
    for count in [8, 32, 60] {
        // Each level prints a template, its name, its argument list and
        // one argument.
        let (steps, text) = steps_while_printing(&format!(
            "_Z1f{}i{}",
            "1TI".repeat(count),
            "E".repeat(count)
        ));
        assert!(
            steps >= 4 * count + text.len() / 32,
            "template nesting of {count}: {steps} steps for {} bytes",
            text.len()
        );
    }
}

// ------------------------------------------------------------ 8: families

/// Lengths, in bytes, of the synthetic names. The longest is the longest
/// name a caller hands over.
const LENGTHS: [usize; 7] = [64, 128, 256, 512, 1024, 2048, 4096];

/// A synthetic name of at most `len` bytes: the name, the count of its
/// repeated element, and its text were there no bounds.
struct Synthetic {
    name: String,
    count: usize,
    text: Option<String>,
}

/// `a::a::…::a()`: one flat nested name.
fn flat_nested_name(len: usize) -> Synthetic {
    let count = (len - 5) / 2;
    Synthetic {
        name: format!("_ZN{}Ev", "1a".repeat(count)),
        count,
        text: Some(format!("{}()", vec!["a"; count].join("::"))),
    }
}

/// `f(int****…)`.
fn pointer_chain(len: usize) -> Synthetic {
    let count = len - 5;
    Synthetic {
        name: format!("_Z1f{}i", "P".repeat(count)),
        count,
        text: Some(format!("f(int{})", "*".repeat(count))),
    }
}

/// A reference to a reference to … `int`: one reference.
fn reference_chain(len: usize) -> Synthetic {
    let count = len - 5;
    Synthetic {
        name: format!("_Z1f{}i", "R".repeat(count)),
        count,
        text: Some("f(int&)".to_string()),
    }
}

/// `f(T<T<…<int>…>>)`.
fn template_nest(len: usize) -> Synthetic {
    let count = (len - 5) / 4;
    Synthetic {
        name: format!("_Z1f{}i{}", "1TI".repeat(count), "E".repeat(count)),
        count,
        text: Some(format!("f({}int{})", "T<".repeat(count), ">".repeat(count))),
    }
}

fn base36(mut value: usize) -> String {
    let mut digits = Vec::new();
    loop {
        digits.push(b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"[value % 36]);
        value /= 36;
        if value == 0 {
            break;
        }
    }
    digits.reverse();
    String::from_utf8(digits).unwrap()
}

/// `f(P<int, int>, P<P<int, int>, P<int, int>>, …)`: each parameter
/// names the one before it twice, so the text doubles with each.
fn substitution_doubling(len: usize) -> Synthetic {
    let mut name = String::from("_Z1f1PIiiE");
    let mut count = 0;
    loop {
        let previous = base36(count);
        let next = format!("S_IS{previous}_S{previous}_E");
        if name.len() + next.len() > len {
            break;
        }
        name.push_str(&next);
        count += 1;
    }
    Synthetic {
        name,
        count,
        text: None,
    }
}

type Family = (&'static str, fn(usize) -> Synthetic, bool);

/// The families, and whether the work for one grows with its length only.
const FAMILIES: [Family; 5] = [
    ("flat nested name", flat_nested_name, true),
    ("pointer chain", pointer_chain, true),
    ("reference chain", reference_chain, true),
    ("template nesting", template_nest, true),
    ("substitution doubling", substitution_doubling, false),
];

/// What holds for every call, whatever the name and the limits.
fn assert_within(limits: &Limits, result: &Result<String, Stop>, stats: &Stats, what: &str) {
    assert!(
        stats.steps <= limits.steps,
        "{what}: {} steps over the bound {}",
        stats.steps,
        limits.steps
    );
    assert!(
        stats.max_depth <= limits.depth.saturating_add(1),
        "{what}: depth {}",
        stats.max_depth
    );
    assert!(
        stats.bytes_written <= 32 * u64::from(limits.steps),
        "{what}: {} bytes written",
        stats.bytes_written
    );
    assert!(
        u64::from(stats.nodes) <= u64::from(limits.steps) * 2,
        "{what}: {stats:?}"
    );
    match result {
        Ok(text) => assert!(
            text.len() <= limits.output_bytes,
            "{what}: {} bytes of text",
            text.len()
        ),
        // A name over the step bound used exactly the bound.
        Err(Stop::Steps) => assert_eq!(stats.steps, limits.steps, "{what}"),
        Err(_) => {}
    }
}

fn check_families(limits: &Limits) {
    for (family, generate, linear) in FAMILIES {
        for len in LENGTHS {
            let synthetic = generate(len);
            let what = format!("{family}, {len} bytes");
            assert!(
                synthetic.name.len() <= len && synthetic.name.len() + 12 > len,
                "{what}: the name has {} bytes",
                synthetic.name.len()
            );
            let (result, stats) = demangle_with_stats(&synthetic.name, limits);
            assert_within(limits, &result, &stats, &what);
            // The counter is alive: every repeated element that was read
            // cost a step.
            let read = if result.is_ok() { synthetic.count } else { 1 };
            assert!(
                stats.steps as usize >= read,
                "{what}: {} steps for {} elements",
                stats.steps,
                synthetic.count
            );
            if linear {
                assert!(
                    stats.steps as usize <= 4 * synthetic.name.len() + 64,
                    "{what}: {} steps",
                    stats.steps
                );
            }
            match (&result, &synthetic.text) {
                (Ok(text), Some(expected)) => assert_eq!(text, expected, "{what}"),
                (Ok(_), None) => {}
                (Err(stop), _) => assert!(
                    matches!(stop, Stop::Depth | Stop::Steps | Stop::Output),
                    "{what}: {stop:?}"
                ),
            }
        }
    }
}

#[test]
fn synthetic_families_stay_within_the_bounds() {
    check_families(&DEFAULT_LIMITS);

    // The shortest of each reads; the longest of each stops.
    for (family, generate, _) in FAMILIES {
        let short = generate(64);
        assert!(
            demangle_with(&short.name, &DEFAULT_LIMITS).is_ok(),
            "{family}"
        );
        let long = generate(4096);
        let stop = demangle_with(&long.name, &DEFAULT_LIMITS).unwrap_err();
        assert!(
            matches!(stop, Stop::Depth | Stop::Steps | Stop::Output),
            "{family}: {stop:?}"
        );
    }

    // Under tighter limits the same names stay within those.
    check_families(&Limits {
        steps: 500,
        depth: 24,
        output_bytes: 200,
    });
    // More steps and output, the same depth: depth is what bounds the
    // stack, so a caller that raises it has to bring the stack for it.
    check_families(&Limits {
        steps: 100_000,
        depth: DEFAULT_LIMITS.depth,
        output_bytes: 1 << 20,
    });
}

/// The caller caps the length of a name; these names are far over that
/// cap and are handed over as they are. The bounds do not depend on the
/// length: each name stops at the bound its shape meets first.
#[test]
fn names_far_longer_than_the_callers_cap_stay_within_the_bounds() {
    let stops = [
        ("flat nested name", Stop::Steps),
        ("pointer chain", Stop::Depth),
        ("reference chain", Stop::Depth),
        ("template nesting", Stop::Depth),
        ("substitution doubling", Stop::Steps),
    ];
    let tight = Limits {
        steps: 500,
        depth: 24,
        output_bytes: 200,
    };
    for len in [64 << 10, 1 << 20] {
        for ((family, generate, _), (stop_family, stop)) in FAMILIES.iter().zip(stops) {
            assert_eq!(*family, stop_family);
            let synthetic = generate(len);
            let what = format!("{family}, {len} bytes");
            assert!(
                synthetic.name.len() <= len && synthetic.name.len() + 32 > len,
                "{what}: the name has {} bytes",
                synthetic.name.len()
            );
            let (result, stats) = demangle_with_stats(&synthetic.name, &DEFAULT_LIMITS);
            assert_within(&DEFAULT_LIMITS, &result, &stats, &what);
            assert_eq!(result, Err(stop), "{what}");
            assert!(stats.nodes <= stats.steps, "{what}: {stats:?}");
            let (result, stats) = demangle_with_stats(&synthetic.name, &tight);
            assert_within(&tight, &result, &stats, &what);
            assert!(result.is_err(), "{what}");
        }

        // Runs of digits. Every digit that is read costs a step, so a
        // run stops in the parser: at the step bound exactly, with
        // nothing printed and next to no nodes.
        let digits = "7".repeat(len);
        let zeros = "0".repeat(len);
        let runs = [
            ("an array bound", format!("_Z1fA{digits}_i")),
            ("a length of zeros", format!("_Z1fB{zeros}")),
            ("digits after a local name", format!("_ZZ3foovE1x{digits}")),
            (
                "digits between underscores after a local name",
                format!("_ZZ3foovE1x__{digits}_"),
            ),
        ];
        for (what, name) in runs {
            let what = format!("{what}, {len} digits");
            let (result, stats) = demangle_with_stats(&name, &DEFAULT_LIMITS);
            assert_within(&DEFAULT_LIMITS, &result, &stats, &what);
            assert_eq!(result, Err(Stop::Steps), "{what}");
            assert_eq!(stats.steps, DEFAULT_LIMITS.steps, "{what}");
            assert_eq!(stats.bytes_written, 0, "{what}");
            assert!(stats.nodes <= 8, "{what}: {} nodes", stats.nodes);
        }

        // A length no name can have is malformed after a few digits; the
        // rest of the run is never looked at.
        let (result, stats) =
            demangle_with_stats(&format!("_Z{}", "9".repeat(len)), &DEFAULT_LIMITS);
        assert_eq!(result, Err(Stop::Malformed), "{len} nines");
        assert!(stats.steps <= 64, "{len} nines: {} steps", stats.steps);
    }
}

// ------------------------------------------------------------ 9: depth

#[test]
fn the_depth_bound_is_enforced() {
    // A chain of n pointers nests n + 2 levels: the function, each
    // pointer, the pointee.
    let chain = |pointers: u32| format!("_Z1f{}i", "P".repeat(pointers as usize));
    for depth in [8, 64, DEFAULT_LIMITS.depth] {
        let limits = Limits {
            depth,
            ..DEFAULT_LIMITS
        };
        let (fits, stats) = demangle_with_stats(&chain(depth - 2), &limits);
        assert_eq!(
            fits,
            Ok(format!("f(int{})", "*".repeat(depth as usize - 2))),
            "depth {depth}"
        );
        assert_eq!(stats.max_depth, depth);
        let (one_deeper, stats) = demangle_with_stats(&chain(depth - 1), &limits);
        assert_eq!(one_deeper, Err(Stop::Depth), "depth {depth}");
        assert_eq!(stats.max_depth, depth + 1);
    }
}

/// The deepest names the default bounds allow, and every synthetic
/// family at every length, on a thread with 1 MiB of stack, in the
/// profile this test is built with. A stack overflow ends the test
/// process.
#[test]
fn the_deepest_names_fit_a_one_megabyte_stack() {
    let worker = std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(|| {
            check_families(&DEFAULT_LIMITS);
            let mut deepest = 0;
            for (family, generate, _) in FAMILIES {
                // Every length from 8 bytes to 1100 crosses the depth
                // bound for each family that nests.
                for len in 8..1100 {
                    let synthetic = generate(len);
                    let (result, stats) = demangle_with_stats(&synthetic.name, &DEFAULT_LIMITS);
                    assert_within(&DEFAULT_LIMITS, &result, &stats, family);
                    if result.is_ok() {
                        deepest = deepest.max(stats.max_depth);
                    }
                }
            }
            let (mangled, text) = nested_template(40);
            assert_eq!(demangle(&mangled), Some(text));
            deepest
        })
        .expect("spawn");
    let deepest = worker.join().expect("the worker thread ran to its end");
    assert_eq!(
        deepest, DEFAULT_LIMITS.depth,
        "a name that reads at the depth bound itself was among them"
    );
}

// ------------------------------------------------------------ 10: output

#[test]
fn the_output_bound_is_enforced() {
    // Text that doubles with each parameter stops; it is never cut short
    // and returned.
    for len in [256, 1024, 4096] {
        let doubling = substitution_doubling(len);
        let (result, stats) = demangle_with_stats(&doubling.name, &DEFAULT_LIMITS);
        assert!(
            matches!(result, Err(Stop::Output | Stop::Steps)),
            "{len}: {result:?}"
        );
        assert_within(&DEFAULT_LIMITS, &result, &stats, "doubling");
    }
    // With steps to spare, the output bound is what stops it.
    let roomy = Limits {
        steps: 1 << 20,
        depth: 256,
        output_bytes: 1000,
    };
    let (result, stats) = demangle_with_stats(&substitution_doubling(256).name, &roomy);
    assert_eq!(result, Err(Stop::Output));
    assert!(stats.bytes_written <= 1000, "{stats:?}");

    // The bound is exact.
    let text = ordinary_text();
    let exact = Limits {
        output_bytes: text.len(),
        ..DEFAULT_LIMITS
    };
    assert_eq!(demangle_with(ORDINARY, &exact).as_deref(), Ok(text));
    let one_short = Limits {
        output_bytes: text.len() - 1,
        ..DEFAULT_LIMITS
    };
    assert_eq!(demangle_with(ORDINARY, &one_short), Err(Stop::Output));
    let none = Limits {
        output_bytes: 0,
        ..DEFAULT_LIMITS
    };
    assert_eq!(demangle_with("_Z3foov", &none), Err(Stop::Output));
}

/// Every 32 bytes written cost a step, erased bytes included, so long
/// identifiers cannot make a step expensive.
#[test]
fn written_bytes_are_charged() {
    let long = "x".repeat(3200);
    let name = format!("_Z{}{long}v", long.len());
    let (result, stats) = demangle_with_stats(&name, &DEFAULT_LIMITS);
    assert_eq!(result, Ok(format!("{long}()")));
    assert_eq!(stats.bytes_written, 3202);
    assert!(stats.steps >= 100, "{} steps", stats.steps);
    // Too few steps for the bytes: the name stops although it has few
    // nodes.
    let few = Limits {
        steps: 50,
        ..DEFAULT_LIMITS
    };
    let (result, stats) = demangle_with_stats(&name, &few);
    assert_eq!(result, Err(Stop::Steps));
    assert_within(&few, &result, &stats, "long identifier");
}

// ------------------------------------------------------------ 11: property

/// xorshift64*: a fixed sequence for a fixed seed, with no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

/// Bytes the scheme gives a meaning to, and a few it does not.
const ALPHABET: &[u8] = b"0123456789_ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz.$@ \0";

fn random_name(rng: &mut Rng) -> String {
    let len = rng.below(200);
    let mut name = String::from(if rng.below(4) == 0 { "__Z" } else { "_Z" });
    for _ in 0..len {
        name.push(ALPHABET[rng.below(ALPHABET.len())] as char);
    }
    name
}

/// A fixture name with a few edits: bytes replaced, removed or inserted,
/// a piece repeated, a cut, or a piece of another name spliced in.
fn mutated_name(rng: &mut Rng, rows: &[(&str, &str)]) -> String {
    let mut name = rows[rng.below(rows.len())].0.as_bytes().to_vec();
    for _ in 0..1 + rng.below(4) {
        let at = rng.below(name.len().max(1));
        match rng.below(6) {
            0 if !name.is_empty() => name[at] = ALPHABET[rng.below(ALPHABET.len())],
            1 if !name.is_empty() => {
                name.remove(at);
            }
            2 => name.insert(at, ALPHABET[rng.below(ALPHABET.len())]),
            3 if !name.is_empty() => {
                let end = (at + 1 + rng.below(12)).min(name.len());
                let piece = name[at..end].to_vec();
                let times = 1 + rng.below(300);
                let repeated: Vec<u8> = piece
                    .iter()
                    .copied()
                    .cycle()
                    .take(piece.len() * times)
                    .collect();
                name.splice(at..at, repeated);
            }
            4 => name.truncate(at),
            _ => {
                let other = rows[rng.below(rows.len())].0.as_bytes();
                let from = rng.below(other.len());
                let end = (from + 1 + rng.below(40)).min(other.len());
                name.splice(at..at, other[from..end].iter().copied());
            }
        }
        name.truncate(4096);
    }
    String::from_utf8(name).expect("fixture names and the alphabet are ASCII")
}

#[test]
fn random_and_mutated_names_respect_every_bound() {
    let rows = fixture();
    assert!(rows.iter().all(|(mangled, _)| mangled.is_ascii()));
    let mut rng = Rng(0x0289_0000_0000_0001);
    let (mut read, mut stopped) = (0u32, 0u32);
    let mut stops = [0u32; 5];
    for case in 0..6000 {
        let name = if case % 4 == 0 {
            random_name(&mut rng)
        } else {
            mutated_name(&mut rng, &rows)
        };
        let limits = if case % 2 == 0 {
            DEFAULT_LIMITS
        } else {
            Limits {
                steps: 1 + rng.below(2000) as u32,
                depth: 1 + rng.below(64) as u32,
                output_bytes: rng.below(512),
            }
        };
        let (result, stats) = demangle_with_stats(&name, &limits);
        assert_within(&limits, &result, &stats, &format!("case {case}: {name:?}"));
        // The same call gives the same answer.
        assert_eq!(demangle_with(&name, &limits), result, "case {case}");
        match result {
            Ok(_) => read += 1,
            Err(stop) => {
                stopped += 1;
                stops[match stop {
                    Stop::Malformed => 0,
                    Stop::Unsupported => 1,
                    Stop::Steps => 2,
                    Stop::Depth => 3,
                    Stop::Output => 4,
                }] += 1;
            }
        }
    }
    // The cases reach every outcome, so the bounds above were exercised.
    assert!(read > 100, "{read} names read");
    assert!(stopped > 100, "{stopped} names stopped");
    assert!(
        stops.iter().all(|&count| count > 0),
        "malformed, unsupported, steps, depth, output: {stops:?}"
    );
}

// ------------------------------------------------------------ 12: threads

fn assert_sync<T: Sync>(_: &T) {}

#[test]
fn demangle_is_sync_and_threads_agree() {
    assert_sync(&demangle);
    // The shape a name index asks for.
    let render: &(dyn Fn(&str) -> Option<String> + Sync) = &itanium::demangle;
    assert_eq!(render("_Z3fooi").as_deref(), Some("foo(int)"));

    let rows = fixture();
    let results: Vec<Vec<Option<String>>> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| rows.iter().map(|(mangled, _)| render(mangled)).collect()))
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().expect("worker"))
            .collect()
    });
    for result in &results {
        for ((mangled, text), ours) in rows.iter().zip(result) {
            assert_eq!(ours.as_deref(), Some(*text), "{mangled}");
        }
    }
}
