//! Readable names for the listing commands, demangled in process.
//!
//! Swift names (`_$s…`, `$s…`) go through the in-tree demangler. Itanium C++
//! names (`_Z…`, and the Mach-O form `__Z…` with one more underscore) go
//! through the `cpp_demangle` crate, with its default recursion limits (96
//! when parsing, 128 when writing the readable form). A name that does not
//! parse, or whose readable form would be longer than `MAX_READABLE_BYTES`,
//! stays as it is. Nothing here fails or prints.

use std::fmt;

/// Bound on one readable C++ name, in bytes. Real names are far shorter,
/// while the readable form of a crafted name can be far larger than the name
/// itself. Writing stops at the bound and the name stays raw.
const MAX_READABLE_BYTES: usize = 4096;

/// The readable form of each name: the demangled text when a demangler
/// reads it, else the name itself; `None` for a row without a name.
pub(crate) fn display_names(names: &[Option<&str>]) -> Vec<Option<String>> {
    names.iter().map(|name| name.map(display_name)).collect()
}

/// The readable form of one name, or the name itself.
pub(crate) fn display_name(name: &str) -> String {
    if is_swift(name) {
        return damsel_recon_catalog::swift::demangle(name)
            .map(|demangled| demangled.display)
            .unwrap_or_else(|| name.to_string());
    }
    demangle_cxx(name).unwrap_or_else(|| name.to_string())
}

fn is_swift(name: &str) -> bool {
    name.starts_with("_$s") || name.starts_with("$s")
}

/// The readable form of an Itanium C++ name, or `None` when the name is not
/// one, does not parse, or reads back as itself. `cpp_demangle` takes the
/// Mach-O form with its extra underscore as it is.
fn demangle_cxx(name: &str) -> Option<String> {
    if !(name.starts_with("_Z") || name.starts_with("__Z")) {
        return None;
    }
    let symbol = cpp_demangle::Symbol::new(name.as_bytes()).ok()?;
    let mut out = BoundedText::default();
    symbol
        .structured_demangle(&mut out, &cpp_demangle::DemangleOptions::new())
        .ok()?;
    (!out.text.is_empty() && out.text != name).then_some(out.text)
}

/// A text sink that refuses to grow past `MAX_READABLE_BYTES`.
#[derive(Default)]
struct BoundedText {
    text: String,
}

impl fmt::Write for BoundedText {
    fn write_str(&mut self, piece: &str) -> fmt::Result {
        if self.text.len() + piece.len() > MAX_READABLE_BYTES {
            return Err(fmt::Error);
        }
        self.text.push_str(piece);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cxx_names_demangle_in_both_forms() {
        assert_eq!(display_name("_Z3fooi"), "foo(int)");
        assert_eq!(display_name("__Z3fooi"), "foo(int)");
        assert_eq!(
            display_name("_ZN5space3fooEibc"),
            "space::foo(int, bool, char)"
        );
    }

    #[test]
    fn other_names_stay_as_they_are() {
        for name in [
            "_main",
            "_Zinvalid",
            "_Z3fooiXYZ",
            "_Z3foo i",
            "___Z3fooi",
            "_Z",
            "",
        ] {
            assert_eq!(display_name(name), name, "{name:?}");
        }
    }

    #[test]
    fn a_readable_form_over_the_bound_stays_raw() {
        let fits = format!("_Z4000{}v", "a".repeat(4000));
        assert_eq!(display_name(&fits), format!("{}()", "a".repeat(4000)));
        let over = format!("_Z5000{}v", "a".repeat(5000));
        assert_eq!(display_name(&over), over);
    }

    #[test]
    fn display_names_keeps_rows_and_missing_names() {
        let names = [
            Some("_main"),
            None,
            Some("_$s17DamselSwiftSample9publicAddyS2iF"),
            Some("__Z3fooi"),
        ];
        let shown = display_names(&names);
        assert_eq!(shown[0].as_deref(), Some("_main"));
        assert_eq!(shown[1], None);
        assert_eq!(shown[2].as_deref(), Some("DamselSwiftSample.publicAdd"));
        assert_eq!(shown[3].as_deref(), Some("foo(int)"));
    }
}
