//! Readable names for the listing commands, demangled in process.
//!
//! Swift names (`_$s…`, `$s…`) go through the in-tree Swift demangler and
//! Itanium C++ names (`_Z…`, `__Z…`) through the in-tree Itanium one. Every
//! other name stays as it is. A name longer than `MAX_RENDER_NAME_BYTES` is
//! not parsed and stays as it is. Nothing here fails or prints.

use damsel_project::nav::MAX_RENDER_NAME_BYTES;

/// The readable form of each name: the demangled text when the demangler
/// reads it, else the name itself; `None` for a row without a name.
pub(crate) fn display_names(names: &[Option<&str>]) -> Vec<Option<String>> {
    names.iter().map(|name| name.map(display_name)).collect()
}

/// The readable form of one name, or the name itself.
pub(crate) fn display_name(name: &str) -> String {
    render(name).unwrap_or_else(|| name.to_string())
}

/// The readable form of a name, or `None` when it has none: a name over
/// `MAX_RENDER_NAME_BYTES`, one no demangler reads, one that is neither
/// Swift nor Itanium C++, or one whose readable form is the name itself.
pub(crate) fn render(name: &str) -> Option<String> {
    if name.len() > MAX_RENDER_NAME_BYTES {
        return None;
    }
    let readable = if is_swift(name) {
        damsel_recon_catalog::swift::demangle(name).map(|demangled| demangled.display)
    } else if is_cpp(name) {
        damsel_recon_catalog::itanium::demangle(name)
    } else {
        None
    };
    readable.filter(|text| text != name)
}

fn is_cpp(name: &str) -> bool {
    name.starts_with("_Z") || name.starts_with("__Z")
}

fn is_swift(name: &str) -> bool {
    name.starts_with("_$s") || name.starts_with("$s")
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUBLIC_ADD: &str = "_$s17DamselSwiftSample9publicAddyS2iF";

    #[test]
    fn swift_names_demangle() {
        assert_eq!(display_name(PUBLIC_ADD), "DamselSwiftSample.publicAdd");
        assert_eq!(
            display_name(&PUBLIC_ADD[1..]),
            "DamselSwiftSample.publicAdd"
        );
    }

    #[test]
    fn other_names_stay_as_they_are() {
        // A plain C name and a name no demangler reads stay as they are.
        for name in ["_main", "_Zinvalid", "_$", ""] {
            assert_eq!(display_name(name), name, "{name:?}");
        }
        // A C++ name, in the ELF and the Mach-O spelling, becomes readable.
        assert_eq!(display_name("_Z3fooi"), "foo(int)");
        assert_eq!(display_name("__ZN3foo3barEv"), "foo::bar()");
    }

    #[test]
    fn a_cpp_name_over_the_cap_is_not_parsed() {
        let name = |len: usize| format!("_Z{len}{}v", "a".repeat(len));
        let fits = name(4000);
        assert!(fits.len() <= damsel_project::nav::MAX_RENDER_NAME_BYTES);
        assert_eq!(display_name(&fits), format!("{}()", "a".repeat(4000)));
        let over = name(4100);
        assert!(over.len() > damsel_project::nav::MAX_RENDER_NAME_BYTES);
        assert_eq!(display_name(&over), over);
    }

    /// 300,000 names through `display_names`: every row comes back, the
    /// C++ ones readable, within a stated time in an unoptimised build.
    #[test]
    fn three_hundred_thousand_names_stay_within_the_time() {
        const COUNT: usize = 300_000;
        let names: Vec<String> = (0..COUNT)
            .map(|n| {
                // A number inside a valid, length-prefixed component.
                let id = format!("m{n}");
                let len = id.len();
                match n % 8 {
                    0 => format!("_Z{len}{id}PKci"),
                    1 => format!("_ZN4llvm{len}{id}C1Ev"),
                    2 => format!("_ZN{len}{id}4nextEv"),
                    3 => format!("_ZNK2ns{len}{id}3getEv"),
                    4 => format!("_ZTV{len}{id}"),
                    5 => format!("__Z{len}{id}ILi4EEvv"),
                    6 => format!("_ZN2ns{len}{id}D2Ev"),
                    _ => format!("_Z4swapI{len}{id}EvRT_S1_"),
                }
            })
            .collect();
        let refs: Vec<Option<&str>> = names.iter().map(|name| Some(name.as_str())).collect();
        let started = std::time::Instant::now();
        let shown = display_names(&refs);
        let elapsed = started.elapsed();
        eprintln!("display_names of {COUNT} names: {elapsed:?}");
        assert_eq!(shown.len(), COUNT);
        for (name, shown) in names.iter().zip(&shown) {
            let shown = shown.as_deref().expect("every row has a name");
            assert_ne!(shown, name, "{name} stays raw");
        }
        assert!(elapsed < std::time::Duration::from_secs(60), "{elapsed:?}");
    }

    #[test]
    fn a_name_over_the_cap_is_not_parsed() {
        // The same shape demangles under the cap and stays raw over it.
        let name =
            |length: usize| format!("_$s17DamselSwiftSample{length}{}yS2iF", "a".repeat(length));
        let fits = name(4000);
        assert!(fits.len() <= damsel_project::nav::MAX_RENDER_NAME_BYTES);
        assert_eq!(
            display_name(&fits),
            format!("DamselSwiftSample.{}", "a".repeat(4000))
        );
        let over = name(4100);
        assert!(over.len() > damsel_project::nav::MAX_RENDER_NAME_BYTES);
        assert_eq!(display_name(&over), over);
    }

    #[test]
    fn display_names_keeps_rows_and_missing_names() {
        let names = [Some("_main"), None, Some(PUBLIC_ADD), Some("__Z3fooi")];
        let shown = display_names(&names);
        assert_eq!(shown[0].as_deref(), Some("_main"));
        assert_eq!(shown[1], None);
        assert_eq!(shown[2].as_deref(), Some("DamselSwiftSample.publicAdd"));
        assert_eq!(shown[3].as_deref(), Some("foo(int)"));
    }
}
