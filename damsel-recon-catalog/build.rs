//! Says whether the vendored Swift demangler (C++, built by
//! `symbolic-demangle` with the `cc` crate) was compiled with asserts
//! off. It ends the process on a failed `assert`, and a malformed name
//! can fail one, so `swift::demangle` calls it only when this build
//! script saw `-DNDEBUG` among the C++ flags `cc` uses.

use std::env;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(swift_demangler_asserts_off)");
    let target = env::var("TARGET").unwrap_or_default();
    let host = env::var("HOST").unwrap_or_default();
    let kind = if host == target { "HOST" } else { "TARGET" };
    // The names `cc` reads its C++ flags from, first match wins.
    let names = [
        format!("CXXFLAGS_{target}"),
        format!("CXXFLAGS_{}", target.replace(['-', '.'], "_")),
        format!("{kind}_CXXFLAGS"),
        "CXXFLAGS".to_string(),
    ];
    for name in &names {
        println!("cargo:rerun-if-env-changed={name}");
    }
    let flags = names.iter().find_map(|name| env::var(name).ok());
    let asserts_off = flags
        .as_deref()
        .is_some_and(|flags| flags.split_whitespace().any(|flag| flag == "-DNDEBUG"));
    if asserts_off {
        println!("cargo:rustc-cfg=swift_demangler_asserts_off");
    } else {
        println!(
            "cargo:warning=Swift names stay mangled: the C++ flags of this build lack -DNDEBUG \
             (see .cargo/config.toml)"
        );
    }
}
