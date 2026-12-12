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
 *   forkhang FILE         fork a child that sleeps for 30 seconds (its pid is
 *                         written to FILE), flip once in the parent, then
 *                         sleep for a minute
 *   forkflip              the child flips, the parent waits for it
 *   twostep               RW -> R -> RX
 *   nonerwx               RW -> NONE -> RWX
 *   shortfile             a one-page file mapped for two pages, code in the
 *                         first, both pages made RX (the second is unreadable)
 *   race ROUNDS FILE      a second thread counts in the page while the main
 *                         thread flips it; the value the page holds after
 *                         each flip is written to FILE, one per line
 *   badcall               an mprotect that fails, then a real flip
 *   memfd                 two mappings of one memory file, RW and RX
 *   rie                   personality(READ_IMPLIES_EXEC)
 *   wxfile                a file with code mapped RWX
 *   brk, data, bss, stack RW -> R -> RX of a page of the heap (brk), of
 *                         .data, of .bss and of the stack
 *   moved                 RW mmap, R, mremap to another address, RX there
 *   movedrw               RW mmap, mremap to another address, then R, RX
 *   failw                 a read-only file page: a failing mprotect that asks
 *                         for write, then a real RX (not a flip)
 *   unmapped              RW page, munmap, a read-only file page at the same
 *                         address, made RX (not a flip)
 *   doublefork FILE       a child forks a grandchild (its pid goes to FILE; it
 *                         sleeps 30 s) and exits; flip once; sleep a minute
 *   forkexit FILE         fork a child that sleeps 30 s (pid to FILE), flip
 *                         once, and exit by itself
 *   killed                flip once, then end by SIGABRT
 *   none                  do nothing out of the ordinary
 */
#define _GNU_SOURCE
#include <fcntl.h>
#include <pthread.h>
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <sys/personality.h>
#include <sys/wait.h>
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


static long page_size(void) { return sysconf(_SC_PAGESIZE); }

static void *rw_page(long pages) {
    void *region = mmap(NULL, page_size() * pages, PROT_READ | PROT_WRITE,
                        MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (region == MAP_FAILED) exit(1);
    memcpy(region, CODE, sizeof CODE);
    return region;
}

static int two_step(int middle, int last) {
    void *region = rw_page(1);
    if (mprotect(region, page_size(), middle) != 0) return 2;
    if (mprotect(region, page_size(), last) != 0) return 3;
    return call(region);
}

/* Code in a page that is writable now: RW -> R -> RX, call, RW again. */
__attribute__((noinline)) static int flip_in_place(void *page) {
    long size = page_size();
    memcpy(page, CODE, sizeof CODE);
    if (mprotect(page, size, PROT_READ) != 0) return 2;
    if (mprotect(page, size, PROT_READ | PROT_EXEC) != 0) return 3;
    int result = call(page);
    mprotect(page, size, PROT_READ | PROT_WRITE);
    return result;
}

#define BIG_ALIGN 65536
static unsigned char data_page[BIG_ALIGN] __attribute__((aligned(BIG_ALIGN))) = {1};
static unsigned char bss_page[BIG_ALIGN] __attribute__((aligned(BIG_ALIGN)));

static int heap_flip(void) {
    long size = page_size();
    uintptr_t now = (uintptr_t)sbrk(0);
    uintptr_t page = (now + size - 1) & ~(uintptr_t)(size - 1);
    if (sbrk((intptr_t)(page - now) + 2 * size) == (void *)-1) return 1;
    return flip_in_place((void *)page);
}

__attribute__((noinline)) static int stack_flip(void) {
    long size = page_size();
    char buffer[2 * BIG_ALIGN];
    uintptr_t page = ((uintptr_t)buffer + size - 1) & ~(uintptr_t)(size - 1);
    return flip_in_place((void *)page);
}

static int moved(int move_while_writable) {
    long size = page_size();
    void *region = rw_page(1);
    void *target = mmap(NULL, size, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (target == MAP_FAILED) return 1;
    if (!move_while_writable && mprotect(region, size, PROT_READ) != 0) return 2;
    void *now = mremap(region, size, size, MREMAP_MAYMOVE | MREMAP_FIXED, target);
    if (now == MAP_FAILED) return 3;
    if (move_while_writable && mprotect(now, size, PROT_READ) != 0) return 4;
    if (mprotect(now, size, PROT_READ | PROT_EXEC) != 0) return 5;
    return call(now);
}

static int file_with_code(long length);

/* A read-only mapping of a file that holds the code, at `hint` when given. */
static void *read_only_file_page(void *hint) {
    long size = page_size();
    int fd = file_with_code(size);
    void *page = mmap(hint, size, PROT_READ, MAP_PRIVATE | (hint ? MAP_FIXED : 0), fd, 0);
    if (page == MAP_FAILED) exit(1);
    return page;
}

static int failed_write_request(void) {
    long size = page_size();
    void *page = read_only_file_page(NULL);
    if (mprotect(page, size, PROT_READ | PROT_WRITE | 0x40000000) == 0) return 1;
    if (mprotect(page, size, PROT_READ | PROT_EXEC) != 0) return 2;
    return call(page);
}

static int unmapped_history(void) {
    long size = page_size();
    void *old = rw_page(1);
    if (munmap(old, size) != 0) return 1;
    void *page = read_only_file_page(old);
    if (mprotect(page, size, PROT_READ | PROT_EXEC) != 0) return 2;
    return call(page);
}

static void write_pid(const char *file) {
    char temporary[4096];
    snprintf(temporary, sizeof temporary, "%s.tmp", file);
    FILE *out = fopen(temporary, "w");
    if (!out) return;
    fprintf(out, "%d\n", (int)getpid());
    fclose(out);
    rename(temporary, file);
}

static void wait_for(const char *file) {
    for (int i = 0; i < 500 && access(file, F_OK) != 0; i++) usleep(10000);
}

static int file_with_code(long length) {
    char name[] = "/tmp/damsel-flip-XXXXXX";
    int fd = mkstemp(name);
    if (fd < 0) exit(1);
    unlink(name);
    if (ftruncate(fd, length) != 0) exit(1);
    if (pwrite(fd, CODE, sizeof CODE, 0) != (ssize_t)sizeof CODE) exit(1);
    return fd;
}

static int short_file(void) {
    long size = page_size();
    int fd = file_with_code(size);
    void *region = mmap(NULL, 2 * size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (region == MAP_FAILED) return 1;
    memcpy(region, CODE, sizeof CODE);
    if (mprotect(region, 2 * size, PROT_READ | PROT_EXEC) != 0) return 2;
    return call(region);
}

static int wx_file(void) {
    long size = page_size();
    int fd = file_with_code(size);
    void *region = mmap(NULL, size, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE, fd, 0);
    if (region == MAP_FAILED) return 1;
    return call(region);
}

static int memory_file(void) {
    long size = page_size();
    int fd = memfd_create("damsel-flip", 0);
    if (fd < 0 || ftruncate(fd, size) != 0) return 1;
    void *rw = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    void *rx = mmap(NULL, size, PROT_READ | PROT_EXEC, MAP_SHARED, fd, 0);
    if (rw == MAP_FAILED || rx == MAP_FAILED) return 2;
    memcpy(rw, CODE, sizeof CODE);
    return call(rx);
}

static int failing_call(void) {
    void *region = rw_page(1);
    /* A protection bit the kernel does not know: fails with EINVAL and
     * changes nothing. */
    if (mprotect(region, page_size(), PROT_READ | PROT_EXEC | 0x40000000) == 0) return 1;
    return unpack_and_run(1);
}

static __thread sigjmp_buf writer_escape;
static void writer_fault(int signal) { (void)signal; siglongjmp(writer_escape, 1); }
static volatile uint64_t *counted;

static void *count_in_page(void *unused) {
    (void)unused;
    struct sigaction action;
    memset(&action, 0, sizeof action);
    action.sa_handler = writer_fault;
    sigaction(SIGSEGV, &action, NULL);
    if (sigsetjmp(writer_escape, 1) == 0)
        for (;;) (*counted)++;
    return NULL;
}

#define WRITERS 4

static int race(int rounds, const char *file) {
    FILE *out = fopen(file, "w");
    if (!out) return 1;
    for (int i = 0; i < rounds; i++) {
        void *region = rw_page(1);
        counted = (volatile uint64_t *)region;
        pthread_t writers[WRITERS];
        for (int w = 0; w < WRITERS; w++)
            if (pthread_create(&writers[w], NULL, count_in_page, NULL) != 0) return 2;
        if (mprotect(region, page_size(), PROT_READ | PROT_EXEC) != 0) return 3;
        for (int w = 0; w < WRITERS; w++) pthread_join(writers[w], NULL);
        fprintf(out, "%llu\n", (unsigned long long)*counted);
        munmap(region, page_size());
    }
    fclose(out);
    return 0;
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
    if (strcmp(mode, "forkhang") == 0 && argc > 2) {
        pid_t child = fork();
        if (child == 0) {
            sleep(30);
            _exit(0);
        }
        FILE *file = fopen(argv[2], "w");
        if (file) {
            fprintf(file, "%d\n", (int)child);
            fclose(file);
        }
        unpack_and_run(1);
        sleep(60);
        return 0;
    }
    if (strcmp(mode, "forkflip") == 0) {
        pid_t child = fork();
        if (child == 0) _exit(unpack_and_run(1) == 42 ? 0 : 1);
        int status = 0;
        waitpid(child, &status, 0);
        return WIFEXITED(status) ? WEXITSTATUS(status) : 1;
    }
    if (strcmp(mode, "doublefork") == 0 && argc > 2) {
        pid_t child = fork();
        if (child == 0) {
            if (fork() == 0) {
                write_pid(argv[2]);
                sleep(30);
                _exit(0);
            }
            _exit(0);
        }
        waitpid(child, NULL, 0);
        wait_for(argv[2]);
        unpack_and_run(1);
        sleep(60);
        return 0;
    }
    if (strcmp(mode, "forkexit") == 0 && argc > 2) {
        if (fork() == 0) {
            write_pid(argv[2]);
            sleep(30);
            _exit(0);
        }
        wait_for(argv[2]);
        unpack_and_run(1);
        return 0;
    }
    if (strcmp(mode, "killed") == 0) {
        unpack_and_run(1);
        signal(SIGABRT, SIG_DFL);
        raise(SIGABRT);
        return 0;
    }
    if (strcmp(mode, "brk") == 0) return heap_flip() == 42 ? 0 : 1;
    if (strcmp(mode, "data") == 0) return flip_in_place(data_page) == 42 ? 0 : 1;
    if (strcmp(mode, "bss") == 0) return flip_in_place(bss_page) == 42 ? 0 : 1;
    if (strcmp(mode, "stack") == 0) return stack_flip() == 42 ? 0 : 1;
    if (strcmp(mode, "moved") == 0) return moved(0) == 42 ? 0 : 1;
    if (strcmp(mode, "movedrw") == 0) return moved(1) == 42 ? 0 : 1;
    if (strcmp(mode, "failw") == 0) return failed_write_request() == 42 ? 0 : 1;
    if (strcmp(mode, "unmapped") == 0) return unmapped_history() == 42 ? 0 : 1;
    if (strcmp(mode, "twostep") == 0) return two_step(PROT_READ, PROT_READ | PROT_EXEC) == 42 ? 0 : 1;
    if (strcmp(mode, "nonerwx") == 0)
        return two_step(PROT_NONE, PROT_READ | PROT_WRITE | PROT_EXEC) == 42 ? 0 : 1;
    if (strcmp(mode, "shortfile") == 0) return short_file() == 42 ? 0 : 1;
    if (strcmp(mode, "wxfile") == 0) return wx_file() == 42 ? 0 : 1;
    if (strcmp(mode, "memfd") == 0) return memory_file() == 42 ? 0 : 1;
    if (strcmp(mode, "badcall") == 0) return failing_call() == 42 ? 0 : 1;
    if (strcmp(mode, "race") == 0 && argc > 3) return race(atoi(argv[2]), argv[3]);
    if (strcmp(mode, "rie") == 0) {
        personality(READ_IMPLIES_EXEC);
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
