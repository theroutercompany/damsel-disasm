/*
 * Freestanding sample for the ELF64 fixtures (elf-aarch64-sample,
 * elf-x86_64-sample). No C library: `_start` is the entry point and
 * never returns. A few small functions with calls, a loop and a branch.
 * Built by fixtures/build-fixtures.sh (see build_elf_fixtures).
 */

volatile int sample_sink;

__attribute__((noinline)) int add_bias(int value) {
    return value + 5;
}

__attribute__((noinline)) int sum_to(int limit) {
    int total = 0;
    for (int index = 0; index < limit; index++) {
        total += add_bias(index);
    }
    return total;
}

__attribute__((noinline)) int classify(int value) {
    if (value > 12) {
        return 1;
    }
    return -1;
}

__attribute__((noinline)) int sample_main(void) {
    int total = sum_to(sample_sink + 4);
    sample_sink = classify(total);
    return sample_sink;
}

__attribute__((noreturn)) void _start(void) {
    sample_main();
    for (;;) {
        sample_sink = 0;
    }
}

/* Not called: shapes whose code continues after the first return. */

__attribute__((noinline)) int early_return(int value) {
    if (value < 0) {
        return -1;
    }
    int total = 0;
    for (int index = 0; index < value; index++) {
        total += index * 3;
    }
    sample_sink = total;
    return total + 1;
}

__attribute__((noinline)) int checked_div(int dividend, int divisor) {
    if (divisor == 0) {
        __builtin_trap();
    }
    return dividend / divisor;
}

__attribute__((noinline)) int several_returns(int value) {
    if (value == 1) {
        return 10;
    }
    if (value == 2) {
        sample_sink = value;
        return 20;
    }
    if (value > 100) {
        return value - 100;
    }
    sample_sink = value * 7;
    return 0;
}
