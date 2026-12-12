//! Facts about well-known functions, matched by exact name: the table of
//! functions that never return (a call to one ends the path in the lift,
//! when the callee is an import) and the table of prototypes (how many
//! arguments a call passes). Nothing is inferred: a name that is not in a
//! table is an ordinary function.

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

/// How a function takes the arguments after its fixed ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Variadic {
    /// No more arguments than the fixed ones.
    No,
    /// A C `...` list: in registers on System V and on AAPCS64 (ELF), on
    /// the stack on Apple arm64.
    C,
    /// Declared without parameters and called through a cast, as
    /// `objc_msgSend` is: the extra arguments sit in the argument
    /// registers on every platform.
    Cast,
}

/// What a function returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // read when return values are rendered
pub(crate) enum Returns {
    Void,
    /// A value of this many bits (`int` 32; a pointer, `size_t`, `long`
    /// and `id` 64).
    Bits(u8),
}

/// The C prototype of a well-known function: the number of fixed
/// parameters, how the rest are passed, what it returns. Parameters that
/// are floating point do not occur in the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Prototype {
    pub fixed: u8,
    pub variadic: Variadic,
    #[allow(dead_code)] // read when return values are rendered
    pub returns: Returns,
}

const fn proto(fixed: u8, variadic: Variadic, returns: Returns) -> Prototype {
    Prototype {
        fixed,
        variadic,
        returns,
    }
}

const INT: Returns = Returns::Bits(32);
const WORD: Returns = Returns::Bits(64);
const VOID: Returns = Returns::Void;

/// Prototypes by C name, from the C standard, POSIX and the Objective-C
/// runtime headers (`objc/message.h`, `objc/runtime.h`, `dispatch/once.h`).
/// A comment names the parameters that `fixed` counts.
const PROTOTYPES: &[(&str, Prototype)] = &[
    // int printf(const char *fmt, ...)
    ("printf", proto(1, Variadic::C, INT)),
    // int fprintf(FILE *stream, const char *fmt, ...)
    ("fprintf", proto(2, Variadic::C, INT)),
    // int sprintf(char *buf, const char *fmt, ...)
    ("sprintf", proto(2, Variadic::C, INT)),
    // int snprintf(char *buf, size_t size, const char *fmt, ...)
    ("snprintf", proto(3, Variadic::C, INT)),
    // int scanf(const char *fmt, ...)
    ("scanf", proto(1, Variadic::C, INT)),
    // int sscanf(const char *s, const char *fmt, ...)
    ("sscanf", proto(2, Variadic::C, INT)),
    // int fscanf(FILE *stream, const char *fmt, ...)
    ("fscanf", proto(2, Variadic::C, INT)),
    // int puts(const char *s)
    ("puts", proto(1, Variadic::No, INT)),
    // int putchar(int c)
    ("putchar", proto(1, Variadic::No, INT)),
    // int getchar(void)
    ("getchar", proto(0, Variadic::No, INT)),
    // void perror(const char *s)
    ("perror", proto(1, Variadic::No, VOID)),
    // void *malloc(size_t size)
    ("malloc", proto(1, Variadic::No, WORD)),
    // void *calloc(size_t count, size_t size)
    ("calloc", proto(2, Variadic::No, WORD)),
    // void *realloc(void *ptr, size_t size)
    ("realloc", proto(2, Variadic::No, WORD)),
    // void free(void *ptr)
    ("free", proto(1, Variadic::No, VOID)),
    // void *memcpy(void *dst, const void *src, size_t n)
    ("memcpy", proto(3, Variadic::No, WORD)),
    // void *memmove(void *dst, const void *src, size_t n)
    ("memmove", proto(3, Variadic::No, WORD)),
    // void *memset(void *s, int c, size_t n)
    ("memset", proto(3, Variadic::No, WORD)),
    // int memcmp(const void *a, const void *b, size_t n)
    ("memcmp", proto(3, Variadic::No, INT)),
    // void *memchr(const void *s, int c, size_t n)
    ("memchr", proto(3, Variadic::No, WORD)),
    // size_t strlen(const char *s)
    ("strlen", proto(1, Variadic::No, WORD)),
    // int strcmp(const char *a, const char *b)
    ("strcmp", proto(2, Variadic::No, INT)),
    // int strncmp(const char *a, const char *b, size_t n)
    ("strncmp", proto(3, Variadic::No, INT)),
    // char *strcpy(char *dst, const char *src)
    ("strcpy", proto(2, Variadic::No, WORD)),
    // char *strncpy(char *dst, const char *src, size_t n)
    ("strncpy", proto(3, Variadic::No, WORD)),
    // char *strcat(char *dst, const char *src)
    ("strcat", proto(2, Variadic::No, WORD)),
    // char *strncat(char *dst, const char *src, size_t n)
    ("strncat", proto(3, Variadic::No, WORD)),
    // char *strchr(const char *s, int c)
    ("strchr", proto(2, Variadic::No, WORD)),
    // char *strrchr(const char *s, int c)
    ("strrchr", proto(2, Variadic::No, WORD)),
    // char *strstr(const char *haystack, const char *needle)
    ("strstr", proto(2, Variadic::No, WORD)),
    // char *strdup(const char *s)
    ("strdup", proto(1, Variadic::No, WORD)),
    // int atoi(const char *s)
    ("atoi", proto(1, Variadic::No, INT)),
    // long atol(const char *s)
    ("atol", proto(1, Variadic::No, WORD)),
    // long strtol(const char *s, char **end, int base)
    ("strtol", proto(3, Variadic::No, WORD)),
    // unsigned long strtoul(const char *s, char **end, int base)
    ("strtoul", proto(3, Variadic::No, WORD)),
    // int open(const char *path, int flags, ...)  (the optional mode)
    ("open", proto(2, Variadic::C, INT)),
    // int close(int fd)
    ("close", proto(1, Variadic::No, INT)),
    // ssize_t read(int fd, void *buf, size_t n)
    ("read", proto(3, Variadic::No, WORD)),
    // ssize_t write(int fd, const void *buf, size_t n)
    ("write", proto(3, Variadic::No, WORD)),
    // off_t lseek(int fd, off_t offset, int whence)
    ("lseek", proto(3, Variadic::No, WORD)),
    // void *mmap(void *addr, size_t len, int prot, int flags, int fd, off_t off)
    ("mmap", proto(6, Variadic::No, WORD)),
    // int munmap(void *addr, size_t len)
    ("munmap", proto(2, Variadic::No, INT)),
    // FILE *fopen(const char *path, const char *mode)
    ("fopen", proto(2, Variadic::No, WORD)),
    // int fclose(FILE *stream)
    ("fclose", proto(1, Variadic::No, INT)),
    // size_t fread(void *ptr, size_t size, size_t count, FILE *stream)
    ("fread", proto(4, Variadic::No, WORD)),
    // size_t fwrite(const void *ptr, size_t size, size_t count, FILE *stream)
    ("fwrite", proto(4, Variadic::No, WORD)),
    // char *fgets(char *s, int size, FILE *stream)
    ("fgets", proto(3, Variadic::No, WORD)),
    // int fputs(const char *s, FILE *stream)
    ("fputs", proto(2, Variadic::No, INT)),
    // int fputc(int c, FILE *stream)
    ("fputc", proto(2, Variadic::No, INT)),
    // int fflush(FILE *stream)
    ("fflush", proto(1, Variadic::No, INT)),
    // void exit(int status)
    ("exit", proto(1, Variadic::No, VOID)),
    // void abort(void)
    ("abort", proto(0, Variadic::No, VOID)),
    // char *getenv(const char *name)
    ("getenv", proto(1, Variadic::No, WORD)),
    // time_t time(time_t *t)
    ("time", proto(1, Variadic::No, WORD)),
    // int usleep(useconds_t usec)
    ("usleep", proto(1, Variadic::No, INT)),
    // pid_t getpid(void)
    ("getpid", proto(0, Variadic::No, INT)),
    // int rand(void)
    ("rand", proto(0, Variadic::No, INT)),
    // void srand(unsigned seed)
    ("srand", proto(1, Variadic::No, VOID)),
    // void qsort(void *base, size_t n, size_t size, int (*cmp)(const void *, const void *))
    ("qsort", proto(4, Variadic::No, VOID)),
    // id objc_msgSend(id self, SEL op, ...)  (called through a cast)
    // Applies on x86_64 only: the arm64 lift turns every `objc_msgSend`
    // call into an `objc:` message statement before a call is printed.
    ("objc_msgSend", proto(2, Variadic::Cast, WORD)),
    // id objc_retain(id obj)
    ("objc_retain", proto(1, Variadic::No, WORD)),
    // void objc_release(id obj)
    ("objc_release", proto(1, Variadic::No, VOID)),
    // id objc_autorelease(id obj)
    ("objc_autorelease", proto(1, Variadic::No, WORD)),
    // id objc_retainAutoreleasedReturnValue(id obj)
    (
        "objc_retainAutoreleasedReturnValue",
        proto(1, Variadic::No, WORD),
    ),
    // id objc_alloc(Class cls)
    ("objc_alloc", proto(1, Variadic::No, WORD)),
    // id objc_alloc_init(Class cls)
    ("objc_alloc_init", proto(1, Variadic::No, WORD)),
    // void dispatch_once(dispatch_once_t *predicate, dispatch_block_t block)
    ("dispatch_once", proto(2, Variadic::No, VOID)),
    // int pthread_create(pthread_t *t, const pthread_attr_t *attr,
    //                    void *(*start)(void *), void *arg)
    ("pthread_create", proto(4, Variadic::No, INT)),
    // int pthread_join(pthread_t t, void **value)
    ("pthread_join", proto(2, Variadic::No, INT)),
    // int pthread_mutex_init(pthread_mutex_t *m, const pthread_mutexattr_t *attr)
    ("pthread_mutex_init", proto(2, Variadic::No, INT)),
    // int pthread_mutex_lock(pthread_mutex_t *m)
    ("pthread_mutex_lock", proto(1, Variadic::No, INT)),
    // int pthread_mutex_unlock(pthread_mutex_t *m)
    ("pthread_mutex_unlock", proto(1, Variadic::No, INT)),
];

/// The prototype of the C function `name`. The caller passes the C name of
/// an import (the Mach-O underscore stripped, exactly one, Mach-O only) and
/// never the name of a symbol of the image.
pub(crate) fn prototype(name: &str) -> Option<Prototype> {
    PROTOTYPES
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, prototype)| *prototype)
}

#[cfg(test)]
mod tests {
    use super::{PROTOTYPES, Returns, Variadic, is_noreturn_function, prototype};

    #[test]
    fn prototypes_are_unique_and_plentiful() {
        let mut names: Vec<&str> = PROTOTYPES.iter().map(|(name, _)| *name).collect();
        assert!(names.len() >= 60, "{}", names.len());
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), PROTOTYPES.len());
    }

    #[test]
    fn well_known_arities() {
        let arity = |name: &str| prototype(name).map(|p| (p.fixed, p.variadic));
        assert_eq!(arity("printf"), Some((1, Variadic::C)));
        assert_eq!(arity("snprintf"), Some((3, Variadic::C)));
        assert_eq!(arity("sscanf"), Some((2, Variadic::C)));
        assert_eq!(arity("open"), Some((2, Variadic::C)));
        assert_eq!(arity("puts"), Some((1, Variadic::No)));
        assert_eq!(arity("memcpy"), Some((3, Variadic::No)));
        assert_eq!(arity("fread"), Some((4, Variadic::No)));
        assert_eq!(arity("abort"), Some((0, Variadic::No)));
        assert_eq!(arity("objc_msgSend"), Some((2, Variadic::Cast)));
        assert_eq!(arity("pthread_create"), Some((4, Variadic::No)));
        assert_eq!(arity("dispatch_once"), Some((2, Variadic::No)));
    }

    #[test]
    fn returns() {
        let returns = |name: &str| prototype(name).map(|p| p.returns);
        assert_eq!(returns("free"), Some(Returns::Void));
        assert_eq!(returns("exit"), Some(Returns::Void));
        assert_eq!(returns("strlen"), Some(Returns::Bits(64)));
        assert_eq!(returns("atoi"), Some(Returns::Bits(32)));
        assert_eq!(returns("malloc"), Some(Returns::Bits(64)));
    }

    #[test]
    fn noreturn_functions_that_have_a_prototype_return_void() {
        for (name, prototype) in PROTOTYPES {
            if is_noreturn_function(name) {
                assert_eq!(prototype.returns, Returns::Void, "{name}");
            }
        }
    }

    #[test]
    fn prototypes_match_by_exact_name() {
        for name in [
            "",
            "_printf",
            "printf@plt",
            "Printf",
            "printf2",
            "puts ",
            "@plt",
        ] {
            assert!(prototype(name).is_none(), "{name}");
        }
    }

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
