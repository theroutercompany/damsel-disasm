/* Test program for `damsel observe capture` (damsel-cli/tests/cli_observe_capture.rs).
 *
 * It writes a few bytes of machine code into an anonymous mapping, makes
 * the mapping executable (the writable-to-executable flip) and calls it.
 * The code only loads 42 into the return register and returns. Benign.
 *
 *   flip [FLIPS [PAGES]]  do the flip FLIPS times (default 1) on a mapping of
 *                         PAGES pages (default 1)
 *   wx                    map memory writable and executable at once, write
 *                         the code there and call it: no flip
 *   hang                  flip once, then sleep for a minute
 *   env                   print how many variables of its environment start
 *                         with DAMSEL_CAPTURE_ (the settings of the capture
 *                         script, which the program must not see)
 *   none                  do nothing out of the ordinary
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

extern char **environ;

#if defined(__x86_64__)
/* mov eax, 42 ; ret */
static const unsigned char CODE[] = {0xb8, 0x2a, 0x00, 0x00, 0x00, 0xc3};
#elif defined(__aarch64__)
/* mov w0, #42 ; ret */
static const unsigned char CODE[] = {0x40, 0x05, 0x80, 0x52, 0xc0, 0x03, 0x5f, 0xd6};
#else
#error "unsupported architecture"
#endif

static int call(void *region) {
    __builtin___clear_cache((char *)region, (char *)region + sizeof CODE);
    int (*entry)(void) = (int (*)(void))region;
    return entry();
}

__attribute__((noinline)) static int unpack_and_run(long pages) {
    long size = sysconf(_SC_PAGESIZE) * pages;
    void *region = mmap(NULL, size, PROT_READ | PROT_WRITE,
                        MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (region == MAP_FAILED) return 1;
    memcpy(region, CODE, sizeof CODE);
    if (mprotect(region, size, PROT_READ | PROT_EXEC) != 0) return 2;
    return call(region);
}

static int write_and_run(void) {
    long size = sysconf(_SC_PAGESIZE);
    void *region = mmap(NULL, size, PROT_READ | PROT_WRITE | PROT_EXEC,
                        MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (region == MAP_FAILED) return 1;
    memcpy(region, CODE, sizeof CODE);
    return call(region);
}



int main(int argc, char **argv) {
    const char *mode = argc > 1 ? argv[1] : "flip";
    if (strcmp(mode, "flip") == 0 || strcmp(mode, "hang") == 0) {
        int flips = argc > 2 ? atoi(argv[2]) : 1;
        long pages = argc > 3 ? atol(argv[3]) : 1;
        for (int i = 0; i < flips; i++) {
            int result = unpack_and_run(pages);
            printf("flip %d: code returned %d\n", i, result);
        }
        fflush(stdout);
        if (strcmp(mode, "hang") == 0) sleep(60);
        return 0;
    }
    if (strcmp(mode, "wx") == 0) {
        printf("wx: code returned %d\n", write_and_run());
        return 0;
    }
    if (strcmp(mode, "env") == 0) {
        int count = 0;
        for (char **entry = environ; *entry; entry++)
            if (strncmp(*entry, "DAMSEL_CAPTURE_", 15) == 0) count++;
        printf("env: %d\n", count);
    }
    return 0;
}
