/*
 * Freestanding sample for the ELF64 fixture elf-x86_64-strings. No C
 * library: `_start` is the entry point and never returns. It holds
 * strings a reader looks for: a format string ending in a newline, one
 * with a tab, one with non-ASCII UTF-8 text, a plain one, and bytes
 * that are not text (a control byte, bytes that are not UTF-8).
 * Built by fixtures/build-fixtures.sh (see build_elf_fixtures).
 */

volatile const char *strings_sink;

static const char usage_text[] = "usage: %s\n";
static const char column_text[] = "name\tvalue";
static const char accent_text[] = "caf\xc3\xa9 ouvert";
static const char plain_text[] = "plain text";
static const char bell_text[] = "ring\ax-bell";
static const char broken_text[] = "bad\xff\xfe" "bytes";

__attribute__((noinline)) void keep(const char *text) {
    strings_sink = text;
}

void _start(void) {
    keep(usage_text);
    keep(column_text);
    keep(accent_text);
    keep(plain_text);
    keep(bell_text);
    keep(broken_text);
    for (;;) {
    }
}
