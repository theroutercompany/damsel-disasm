//! Readable names for the listing commands, demangled in process.
//!
//! Swift names (`_$s…`, `$s…`) go through the in-tree demangler. Every other
//! name, C++ included, stays as it is. A name longer than `MAX_NAME_BYTES` is
//! not parsed and stays as it is. Nothing here fails or prints.

/// Names longer than this many bytes are not parsed. Real names are far
/// shorter; the cap keeps the work for one name small.
const MAX_NAME_BYTES: usize = 4096;

/// The readable form of each name: the demangled text when the demangler
/// reads it, else the name itself; `None` for a row without a name.
pub(crate) fn display_names(names: &[Option<&str>]) -> Vec<Option<String>> {
    names.iter().map(|name| name.map(display_name)).collect()
}

/// The readable form of one name, or the name itself.
pub(crate) fn display_name(name: &str) -> String {
    if name.len() > MAX_NAME_BYTES || !is_swift(name) {
        return name.to_string();
    }
    damsel_recon_catalog::swift::demangle(name)
        .map(|demangled| demangled.display)
        .unwrap_or_else(|| name.to_string())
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
        for name in ["_main", "_Z3fooi", "__ZN3foo3barEv", "_Zinvalid", "_$", ""] {
            assert_eq!(display_name(name), name, "{name:?}");
        }
    }

    #[test]
    fn a_name_over_the_cap_is_not_parsed() {
        // The same shape demangles under the cap and stays raw over it.
        let name = |length: usize| {
            format!(
                "_$s17DamselSwiftSample{length}{}yS2iF",
                "a".repeat(length)
            )
        };
        let fits = name(4000);
        assert!(fits.len() <= MAX_NAME_BYTES);
        assert_eq!(
            display_name(&fits),
            format!("DamselSwiftSample.{}", "a".repeat(4000))
        );
        let over = name(4100);
        assert!(over.len() > MAX_NAME_BYTES);
        assert_eq!(display_name(&over), over);
    }

    #[test]
    fn display_names_keeps_rows_and_missing_names() {
        let names = [Some("_main"), None, Some(PUBLIC_ADD), Some("__Z3fooi")];
        let shown = display_names(&names);
        assert_eq!(shown[0].as_deref(), Some("_main"));
        assert_eq!(shown[1], None);
        assert_eq!(shown[2].as_deref(), Some("DamselSwiftSample.publicAdd"));
        assert_eq!(shown[3].as_deref(), Some("__Z3fooi"));
    }
}
