/*
 * Loader fixture: one import bound through two pointer slots.
 *
 * `puts` is called directly (a stub with a lazy pointer) and its address
 * is taken (a non-lazy GOT entry). Several other imports come from the
 * same library. The link uses `-no_fixup_chains` to keep lazy binding.
 */
#include <stdio.h>
#include <string.h>

typedef int (*put_fn)(const char *);

int main(int argc, char **argv) {
    put_fn indirect = argc > 1 ? puts : 0;
    puts("direct");
    if (indirect) {
        indirect(argv[1]);
    }
    printf("%zu\n", strlen(argv[0]));
    return 0;
}
