//! Facts about well-known functions, matched by exact name. This module
//! holds the table of functions that never return; a call to one ends the
//! path in the lift, when the callee is an import. Nothing is inferred: a
//! name that is not in the table is an ordinary function.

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
    "__chk_fail",
    "__fortify_fail",
    "__longjmp_chk",
    "__cxa_pure_virtual",
    "_ZSt9terminatev",
    "__assert_rtn",
    "__assert_fail",
    "__cxa_throw",
    "__cxa_rethrow",
    "_Unwind_Resume",
    "objc_terminate",
    "objc_exception_throw",
    "pthread_exit",
    "longjmp",
    "siglongjmp",
    "err",
    "errx",
    "verr",
    "verrx",
    "swift_unexpectedError",
];

/// Whether a call to the C name `name` never returns. The caller strips
/// the Mach-O underscore (exactly one, Mach-O only); the name is matched
/// as it is, with nothing else removed.
pub fn is_noreturn_function(name: &str) -> bool {
    NORETURN.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::is_noreturn_function;

    #[test]
    fn c_names_match() {
        for name in [
            "abort",
            "exit",
            "_exit",
            "_Exit",
            "quick_exit",
            "__stack_chk_fail",
            "__chk_fail",
            "__fortify_fail",
            "__longjmp_chk",
            "__cxa_pure_virtual",
            "_ZSt9terminatev",
            "__assert_rtn",
            "__assert_fail",
            "__cxa_throw",
            "__cxa_rethrow",
            "_Unwind_Resume",
            "objc_terminate",
            "objc_exception_throw",
            "pthread_exit",
            "longjmp",
            "siglongjmp",
            "err",
            "errx",
            "verr",
            "verrx",
            "swift_unexpectedError",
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
            "abort@plt",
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
            "_abort",
            "__abort",
            "_err",
            "__builtin_trap",
            "$ss17_assertionFailure__file_line_flagsys",
            "_$ss17_assertionFailure_",
        ] {
            assert!(!is_noreturn_function(name), "{name}");
        }
    }
}
