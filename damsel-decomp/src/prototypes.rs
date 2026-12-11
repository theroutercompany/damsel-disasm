//! Facts about well-known functions, matched by exact name. This module
//! holds the table of functions that never return; a call to one ends the
//! path in the lift. Nothing is inferred: a name that is not in the table
//! is an ordinary function.

/// Functions that never return, by their C (or runtime) name.
///
/// Swift: only runtime entry points with an exact C name are listed. The
/// mangled stdlib fatal-error functions (`$ss17_assertionFailure...`) are
/// not matched: their mangled spellings vary with the signature and none
/// is confirmed against a real binary.
const NORETURN: &[&str] = &[
    "abort",
    "exit",
    "_exit",
    "_Exit",
    "quick_exit",
    "__stack_chk_fail",
    "__assert_rtn",
    "__assert_fail",
    "__cxa_throw",
    "__cxa_rethrow",
    "_Unwind_Resume",
    "objc_terminate",
    "objc_exception_throw",
    "__builtin_trap",
    "pthread_exit",
    "longjmp",
    "siglongjmp",
    "err",
    "errx",
    "verr",
    "verrx",
    "swift_unexpectedError",
];

/// The name without a symbol-version or PLT suffix: `abort@plt` and
/// `abort@@GLIBC_2.2.5` are `abort`.
fn strip_suffix(name: &str) -> &str {
    name.split_once('@').map_or(name, |(base, _)| base)
}

/// Whether a call to the function `name` never returns. `name` is the
/// callee as the disassembly spells it: with or without the Mach-O
/// leading underscore, with or without an ELF `@plt` or `@@VERSION`
/// suffix. Exact names only.
pub fn is_noreturn_function(name: &str) -> bool {
    let name = strip_suffix(name);
    if NORETURN.contains(&name) {
        return true;
    }
    // The Mach-O spelling of any C name has one more underscore.
    name.strip_prefix('_')
        .is_some_and(|c_name| NORETURN.contains(&c_name))
}

#[cfg(test)]
mod tests {
    use super::is_noreturn_function;

    #[test]
    fn every_spelling_of_a_noreturn_name_matches() {
        for name in [
            "abort",
            "_abort",
            "abort@plt",
            "abort@@GLIBC_2.2.5",
            "abort@GLIBC_2.2.5",
            "__stack_chk_fail",
            "___stack_chk_fail",
            "__stack_chk_fail@plt",
            "__stack_chk_fail@@GLIBC_2.4",
            "_exit",
            "__exit",
            "_Exit",
            "__Exit",
            "_Exit@plt",
            "___assert_rtn",
            "__assert_fail@@GLIBC_2.2.5",
            "__cxa_throw@plt",
            "___cxa_rethrow",
            "_Unwind_Resume@plt",
            "__Unwind_Resume",
            "_objc_terminate",
            "_objc_exception_throw",
            "_pthread_exit",
            "_longjmp",
            "siglongjmp@@GLIBC_2.2.5",
            "_err",
            "errx@plt",
            "_verr",
            "_verrx",
            "quick_exit@@GLIBC_2.10",
            "_swift_unexpectedError",
        ] {
            assert!(is_noreturn_function(name), "{name}");
        }
    }

    #[test]
    fn other_names_do_not_match() {
        for name in [
            "",
            "@plt",
            "printf",
            "_printf",
            "printf@plt",
            "abort2",
            "my_abort",
            "aborted",
            "abort_handler",
            "exit_handler",
            "_exitx",
            "error",
            "warn",
            "setjmp",
            "__cxa_throw_bad_array_length",
            "Abort",
            "__abort",
            "$ss17_assertionFailure__file_line_flagsys",
            "_$ss17_assertionFailure_",
        ] {
            assert!(!is_noreturn_function(name), "{name}");
        }
    }
}
