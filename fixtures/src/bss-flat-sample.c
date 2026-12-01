/*
 * Loader fixture: zero-initialised globals and a flat-namespace link.
 *
 * `scratch` lands in `__DATA,__bss` and `tally` in `__DATA,__common`; both
 * sections occupy address space and no file bytes. The link uses
 * `-flat_namespace`, so the imports name no library.
 */
#include <stdio.h>

static char scratch[4096];
int tally;

int main(void) {
    int c = getchar();
    scratch[c & 0xfff] = (char)c;
    tally += scratch[c & 0xfff];
    printf("%d\n", tally);
    return 0;
}
