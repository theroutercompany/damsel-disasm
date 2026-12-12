int printf(const char *f, ...);
int puts(const char *s);
void abort(void) __attribute__((noreturn));
void exit(int c) __attribute__((noreturn));
int plt_main(int argc) {
    if (argc > 3) { abort(); }
    printf("n=%d\n", argc);
    puts("done");
    if (argc == 2) { exit(2); }
    return argc;
}
void _start(void) { plt_main(1); exit(0); }
