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
 *   growone FILE, growtwo FILE
 *                         a thread makes the top page of the main stack (and,
 *                         with PROT_GROWSDOWN, the stack from the start of its
 *                         mapping up to it) R+X in one call (growone) or R and
 *                         then a page far below R+X (growtwo); the address of
 *                         the page with the code goes to FILE
 *   alias, aliasrw        a shared mapping that mremap with an old size of 0
 *                         maps a second time: the second mapping is made R+X
 *                         after the first was RW (alias: made R first)
 *   shm, shmrwx           a SysV segment attached RW and then R+X (SHM_EXEC);
 *                         one attached RWX
 *   shmro2, shmrev, shmdt
 *                         a SysV segment attached RW and written, then
 *                         attached R only and made R+X (shmro2); attached
 *                         R+X first and RW after (shmrev); attached RW,
 *                         detached, and a read-only file page mapped at
 *                         its address made RX (shmdt: not a flip)
 *   dtdrop                an anonymous page over the first page of a two-page
 *                         attachment, written, R; shmdt of the address leaves
 *                         the page; made RX (a flip)
 *   dtsplit               a two-page attachment written in page two, page one
 *                         made R, all detached, a file page at page two made RX
 *                         (not a flip)
 *   dthole                a three-page attachment with no mapping at its
 *                         address (page one unmapped), page three written, R;
 *                         all detached, a file page at page three made RX
 *                         (not a flip)
 *   shmagain              attached RW and R, the second made R+X three times
 *   shmreattach           attached RW and R, the second made R+X, both detached,
 *                         attached again at the same two addresses, the second
 *                         made R+X again
 *   shmrev2, shmro2late   attached R and made R+X, then attached RW; attached
 *                         RW and R, the second made R+X by mprotect
 *   shmcapdt N, shmheld N N segments attached and detached before one that is
 *                         written and attached RX; N segments held attached
 *                         before the shmrev case
 *   shmrev0               shmrev in a fresh IPC namespace, where the segment has
 *                         id 0 (and so inode 0 in the memory map); exit 77 when
 *                         the program may not make one
 *   wlate                 attached RW and written, made R, attached R+X, the
 *                         first made RW again by mprotect and other code
 *                         written (43): the capture holds the first code
 *   capro N               N segments attached RW and detached before one that
 *                         is written, detached, attached R only and made R+X
 *   execold, execnew     RW page made R at an address, execve of itself; the
 *                         new program maps a read-only file page at the same
 *                         address and makes it RX (not a flip)
 *   shrinktail            RW, mremap shrinks in place, a read-only file page
 *                         at the cut-off tail made RX (not a flip)
 *   mremapfixed           RW page replaced by mremap with MREMAP_FIXED from a
 *                         read-only file page, made RX (not a flip)
 *   killgdb FILE          a child (its pid to FILE) kills gdb, the parent of
 *                         the program, and sleeps 30 s
 *   tagged                (arm64) mprotect with a tag in the top byte of the
 *                         address; ends with 77 where the kernel has no
 *                         tagged address ABI
 *   none                  do nothing out of the ordinary
 */
#define _GNU_SOURCE
#include <fcntl.h>
#include <pthread.h>
#include <sched.h>
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <sys/personality.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/shm.h>
#include <unistd.h>

extern char **environ;

#if defined(__x86_64__)
/* mov eax, 42 ; ret */
static const unsigned char CODE[] = {0xb8, 0x2a, 0x00, 0x00, 0x00, 0xc3};
/* mov eax, 43 ; ret */
static const unsigned char CODE43[] = {0xb8, 0x2b, 0x00, 0x00, 0x00, 0xc3};
#elif defined(__aarch64__)
/* mov w0, #42 ; ret */
static const unsigned char CODE[] = {0x40, 0x05, 0x80, 0x52, 0xc0, 0x03, 0x5f, 0xd6};
/* mov w0, #43 ; ret */
static const unsigned char CODE43[] = {0x60, 0x05, 0x80, 0x52, 0xc0, 0x03, 0x5f, 0xd6};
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

#define HINT ((void *)0x2000000000UL)

static int grow_two;
static char *grow_low;
static int grow_result = 1;
static pid_t grow_main_tid;

/* True once thread `tid` of this process is blocked in a futex wait (the
 * first field of /proc/self/task/TID/syscall is the call it is in). Bounded
 * to about 20 s; a thread that never gets there gives false. */
static int blocked_in_futex(pid_t tid) {
    char path[64];
    snprintf(path, sizeof path, "/proc/self/task/%d/syscall", (int)tid);
    for (int tries = 0; tries < 20000; tries++) {
        FILE *file = fopen(path, "r");
        long number = -1;
        if (file) {
            if (fscanf(file, "%ld", &number) != 1) number = -1;
            fclose(file);
        }
        if (number == SYS_futex) return 1;
        usleep(1000);
    }
    return 0;
}

static void *grow_thread(void *unused) {
    (void)unused;
    /* The main thread is to be blocked in pthread_join when the stack is
     * made R+X: a main thread that is still on its way there writes to the
     * stack (a changed capture, then SIGSEGV; seen on a slow arm64 runner
     * where gdb's stops delay it). Wait until it is in its futex wait. */
    if (!blocked_in_futex(grow_main_tid)) _exit(4);
    long size = page_size();
    uintptr_t low = (uintptr_t)grow_low;
    uintptr_t top = low + 16 * size;
    memcpy((void *)low, CODE, sizeof CODE);
    if (grow_two) {
        if (mprotect((void *)top, size, PROT_READ | PROT_GROWSDOWN) != 0) return NULL;
        if (mprotect((void *)low, size, PROT_READ | PROT_EXEC) != 0) return NULL;
    } else {
        if (mprotect((void *)top, size, PROT_READ | PROT_EXEC | PROT_GROWSDOWN) != 0) return NULL;
    }
    grow_result = call((void *)low);
    /* The main thread's stack below the page with the code is not writable
     * now and cannot be made so without knowing where its mapping starts: the
     * process ends here. */
    _exit(grow_result == 42 ? 0 : 3);
}

/* The thread works on the main stack, which this thread leaves alone while
 * it waits. */
__attribute__((noinline)) static int grow_flip(int two, const char *file) {
    long size = page_size();
    char buffer[20 * BIG_ALIGN];
    memset(buffer, 0, sizeof buffer);
    grow_low = (char *)(((uintptr_t)buffer + size - 1) & ~(uintptr_t)(size - 1));
    grow_two = two;
    FILE *out = fopen(file, "w");
    if (!out) return 1;
    fprintf(out, "%lx\n", (unsigned long)(uintptr_t)grow_low);
    fclose(out);
    pthread_t thread;
    grow_main_tid = (pid_t)syscall(SYS_gettid);
    if (pthread_create(&thread, NULL, grow_thread, NULL) != 0) return 2;
    pthread_join(thread, NULL);
    return grow_result == 42 ? 0 : 3;
}

static int alias(int write_after_alias) {
    long size = page_size();
    char *first = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    if (first == MAP_FAILED) return 1;
    if (!write_after_alias) memcpy(first, CODE, sizeof CODE);
    if (!write_after_alias && mprotect(first, size, PROT_READ) != 0) return 2;
    char *second = mremap(first, 0, size, MREMAP_MAYMOVE);
    if (second == MAP_FAILED || second == first) return 3;
    if (write_after_alias) {
        if (mprotect(second, size, PROT_READ) != 0) return 4;
        memcpy(first, CODE, sizeof CODE);
    }
    if (mprotect(second, size, PROT_READ | PROT_EXEC) != 0) return 5;
    return call(second);
}

static int shared_segment(int both_write_and_exec) {
    long size = page_size();
    int id = shmget(IPC_PRIVATE, size, IPC_CREAT | 0700);
    if (id < 0) return 1;
    char *first = shmat(id, NULL, both_write_and_exec ? SHM_EXEC : 0);
    if (first == (void *)-1) return 2;
    memcpy(first, CODE, sizeof CODE);
    char *run = first;
    if (!both_write_and_exec) {
        run = shmat(id, NULL, SHM_RDONLY | SHM_EXEC);
        if (run == (void *)-1) return 3;
    }
    shmctl(id, IPC_RMID, NULL);
    return call(run);
}

/* Attached RW and written, then attached read-only (no exec) and made R+X
 * by mprotect: the second attachment is a flip of memory that was written. */
static int shared_read_only_then_exec(void) {
    long size = page_size();
    int id = shmget(IPC_PRIVATE, size, IPC_CREAT | 0700);
    if (id < 0) return 1;
    char *first = shmat(id, NULL, 0);
    if (first == (void *)-1) return 2;
    memcpy(first, CODE, sizeof CODE);
    char *second = shmat(id, NULL, SHM_RDONLY);
    if (second == (void *)-1) return 3;
    shmctl(id, IPC_RMID, NULL);
    if (mprotect(second, size, PROT_READ | PROT_EXEC) != 0) return 4;
    return call(second);
}

/* Attached R+X first, RW afterwards, written there, run from the first. */
static int shared_exec_then_writable(void) {
    long size = page_size();
    int id = shmget(IPC_PRIVATE, size, IPC_CREAT | 0700);
    if (id < 0) return 1;
    char *run = shmat(id, NULL, SHM_RDONLY | SHM_EXEC);
    if (run == (void *)-1) return 2;
    char *writable = shmat(id, NULL, 0);
    if (writable == (void *)-1) return 3;
    shmctl(id, IPC_RMID, NULL);
    memcpy(writable, CODE, sizeof CODE);
    return call(run);
}

static int read_only_at(void *where);

/* Attached RW, detached, then a read-only file page at the same address
 * made RX: not a flip. */
static int shared_detached(void) {
    long size = page_size();
    int id = shmget(IPC_PRIVATE, size, IPC_CREAT | 0700);
    if (id < 0) return 1;
    char *first = shmat(id, NULL, 0);
    if (first == (void *)-1) return 2;
    memcpy(first, CODE, sizeof CODE);
    shmctl(id, IPC_RMID, NULL);
    if (shmdt(first) != 0) return 3;
    return read_only_at(first);
}

static int exec_old(void) {
    long size = page_size();
    char *page = mmap(HINT, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (page != HINT) return 5;
    memcpy(page, CODE, sizeof CODE);
    if (mprotect(page, size, PROT_READ) != 0) return 2;
    execl("/proc/self/exe", "flip", "execnew", (char *)NULL);
    return 3;
}

/* A read-only mapping of a file with the code at `where` (no MAP_FIXED, so
 * that a mapping that was there is not replaced and its history is not
 * dropped by the call): made RX. Exit 5 when the kernel put it elsewhere. */
static int read_only_at(void *where) {
    long size = page_size();
    int fd = file_with_code(size);
    void *page = mmap(where, size, PROT_READ, MAP_PRIVATE, fd, 0);
    if (page != where) return 5;
    if (mprotect(page, size, PROT_READ | PROT_EXEC) != 0) return 2;
    return call(page) == 42 ? 0 : 1;
}

/* An anonymous page over the first page of a two-page attachment, written
 * and made R; shmdt of the address succeeds (it detaches the rest of the
 * attachment) and leaves the page in place; made RX: a flip. */
static int detach_leaves_page(void) {
    long size = page_size();
    int id = shmget(IPC_PRIVATE, 2 * size, IPC_CREAT | 0700);
    if (id < 0) return 1;
    char *segment = shmat(id, NULL, 0);
    if (segment == (void *)-1) return 2;
    shmctl(id, IPC_RMID, NULL);
    char *page = mmap(segment, size, PROT_READ | PROT_WRITE,
                      MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
    if (page != segment) return 3;
    memcpy(page, CODE, sizeof CODE);
    if (mprotect(page, size, PROT_READ) != 0) return 4;
    if (shmdt(segment) != 0) return 5;
    if (mprotect(page, size, PROT_READ | PROT_EXEC) != 0) return 6;
    return call(page) == 42 ? 0 : 1;
}

/* A two-page attachment written in its second page, its first page made R
 * (the attachment is two mappings now), the whole attachment detached, and
 * a read-only file page at the second page's address made RX: not a flip. */
static int detach_split(void) {
    long size = page_size();
    int id = shmget(IPC_PRIVATE, 2 * size, IPC_CREAT | 0700);
    if (id < 0) return 1;
    char *segment = shmat(id, NULL, 0);
    if (segment == (void *)-1) return 2;
    shmctl(id, IPC_RMID, NULL);
    memcpy(segment + size, CODE, sizeof CODE);
    if (mprotect(segment, size, PROT_READ) != 0) return 3;
    if (shmdt(segment) != 0) return 4;
    return read_only_at(segment + size);
}

/* A three-page attachment whose first page is unmapped (nothing starts at
 * its address), its third page written and made R; shmdt of the address
 * detaches the pages that are left; a new read-only page at the third
 * page's address made RX: not a flip. */
static int detach_with_hole(void) {
    long size = page_size();
    int id = shmget(IPC_PRIVATE, 3 * size, IPC_CREAT | 0700);
    if (id < 0) return 1;
    char *segment = shmat(id, NULL, 0);
    if (segment == (void *)-1) return 2;
    shmctl(id, IPC_RMID, NULL);
    memcpy(segment + 2 * size, CODE, sizeof CODE);
    if (mprotect(segment + 2 * size, size, PROT_READ) != 0) return 3;
    if (munmap(segment, size) != 0) return 4;
    if (shmdt(segment) != 0) return 5;
    return read_only_at(segment + 2 * size);
}

/* Attached RW and written, attached R, the second made R+X three times
 * (the same pair of mappings each time). */
static int shared_made_exec_again(void) {
    long size = page_size();
    int id = shmget(IPC_PRIVATE, size, IPC_CREAT | 0700);
    if (id < 0) return 1;
    char *first = shmat(id, NULL, 0);
    if (first == (void *)-1) return 2;
    memcpy(first, CODE, sizeof CODE);
    char *second = shmat(id, NULL, SHM_RDONLY);
    if (second == (void *)-1) return 3;
    shmctl(id, IPC_RMID, NULL);
    for (int round = 0; round < 3; round++) {
        if (mprotect(second, size, PROT_READ | PROT_EXEC) != 0) return 4;
    }
    return call(second);
}

/* Attached RW and R, the second made R+X, both detached, attached again at
 * the same two addresses, the second made R+X again. */
static int shared_reattached(void) {
    long size = page_size();
    int id = shmget(IPC_PRIVATE, size, IPC_CREAT | 0700);
    if (id < 0) return 1;
    char *first = shmat(id, NULL, 0);
    char *second = shmat(id, NULL, SHM_RDONLY);
    if (first == (void *)-1 || second == (void *)-1) return 2;
    if (mprotect(second, size, PROT_READ | PROT_EXEC) != 0) return 3;
    if (shmdt(second) != 0 || shmdt(first) != 0) return 4;
    if (shmat(id, first, 0) != (void *)first) return 5;
    if (shmat(id, second, SHM_RDONLY) != (void *)second) return 6;
    shmctl(id, IPC_RMID, NULL);
    if (mprotect(second, size, PROT_READ | PROT_EXEC) != 0) return 7;
    return 0;
}

/* Attached R, made R+X, a second attachment RW, written: noted when the
 * second attach is made. */
static int shared_exec_by_mprotect_then_writable(void) {
    long size = page_size();
    int id = shmget(IPC_PRIVATE, size, IPC_CREAT | 0700);
    if (id < 0) return 1;
    char *run = shmat(id, NULL, SHM_RDONLY);
    if (run == (void *)-1) return 2;
    if (mprotect(run, size, PROT_READ | PROT_EXEC) != 0) return 3;
    char *writable = shmat(id, NULL, 0);
    if (writable == (void *)-1) return 4;
    shmctl(id, IPC_RMID, NULL);
    memcpy(writable, CODE, sizeof CODE);
    return call(run);
}

/* Attached RW, attached R, the second made R+X (noted at the mprotect),
 * written after, run. */
static int shared_made_exec_with_writable_other(void) {
    long size = page_size();
    int id = shmget(IPC_PRIVATE, size, IPC_CREAT | 0700);
    if (id < 0) return 1;
    char *writable = shmat(id, NULL, 0);
    char *run = shmat(id, NULL, SHM_RDONLY);
    if (writable == (void *)-1 || run == (void *)-1) return 2;
    shmctl(id, IPC_RMID, NULL);
    if (mprotect(run, size, PROT_READ | PROT_EXEC) != 0) return 3;
    memcpy(writable, CODE, sizeof CODE);
    return call(run);
}

/* COUNT segments attached RW and detached again, then one more: attached
 * RW, written, detached, attached RX. */
static int many_segments_then_one(int count) {
    long size = page_size();
    for (int i = 0; i < count; i++) {
        int id = shmget(IPC_PRIVATE, size, IPC_CREAT | 0700);
        if (id < 0) return 9;
        char *segment = shmat(id, NULL, 0);
        shmctl(id, IPC_RMID, NULL);
        if (segment == (void *)-1 || shmdt(segment) != 0) return 9;
    }
    int id = shmget(IPC_PRIVATE, size, IPC_CREAT | 0700);
    if (id < 0) return 9;
    char *segment = shmat(id, NULL, 0);
    if (segment == (void *)-1) return 2;
    memcpy(segment, CODE, sizeof CODE);
    shmdt(segment);
    char *run = shmat(id, NULL, SHM_RDONLY | SHM_EXEC);
    shmctl(id, IPC_RMID, NULL);
    if (run == (void *)-1) return 3;
    return call(run) == 42 ? 0 : 1;
}

/* COUNT segments kept attached read-only, then the shmrev case. */
static int many_attached_then_exec_and_writable(int count) {
    long size = page_size();
    for (int i = 0; i < count; i++) {
        int id = shmget(IPC_PRIVATE, size, IPC_CREAT | 0700);
        if (id < 0) return 9;
        if (shmat(id, NULL, SHM_RDONLY) == (void *)-1) return 9;
        shmctl(id, IPC_RMID, NULL);
    }
    return shared_exec_then_writable() == 42 ? 0 : 1;
}

/* shmrev in a fresh IPC namespace: its first segment has id 0, which the
 * memory map shows as inode 0. */
static int shared_exec_then_writable_in_new_namespace(void) {
    if (unshare(CLONE_NEWIPC) != 0 && unshare(CLONE_NEWUSER | CLONE_NEWIPC) != 0) return 77;
    return shared_exec_then_writable() == 42 ? 0 : 1;
}

/* Attached RW and written, made R, attached R+X (the capture), the first made
 * RW again by mprotect and other code written, run from the second. */
static int writable_again_by_mprotect(void) {
    long size = page_size();
    int id = shmget(IPC_PRIVATE, size, IPC_CREAT | 0700);
    if (id < 0) return 1;
    char *writable = shmat(id, NULL, 0);
    if (writable == (void *)-1) return 2;
    memcpy(writable, CODE, sizeof CODE);
    if (mprotect(writable, size, PROT_READ) != 0) return 3;
    char *run = shmat(id, NULL, SHM_RDONLY | SHM_EXEC);
    if (run == (void *)-1) return 4;
    shmctl(id, IPC_RMID, NULL);
    if (mprotect(writable, size, PROT_READ | PROT_WRITE) != 0) return 5;
    memcpy(writable, CODE43, sizeof CODE43);
    return call(run) == 43 ? 0 : 1;
}

/* COUNT segments attached RW and detached again, then one more: attached
 * RW, written, detached, attached R only and made R+X by mprotect. */
static int many_segments_then_read_only(int count) {
    long size = page_size();
    for (int i = 0; i < count; i++) {
        int id = shmget(IPC_PRIVATE, size, IPC_CREAT | 0700);
        if (id < 0) return 9;
        char *segment = shmat(id, NULL, 0);
        shmctl(id, IPC_RMID, NULL);
        if (segment == (void *)-1 || shmdt(segment) != 0) return 9;
    }
    int id = shmget(IPC_PRIVATE, size, IPC_CREAT | 0700);
    if (id < 0) return 9;
    char *segment = shmat(id, NULL, 0);
    if (segment == (void *)-1) return 2;
    memcpy(segment, CODE, sizeof CODE);
    shmdt(segment);
    char *run = shmat(id, NULL, SHM_RDONLY);
    shmctl(id, IPC_RMID, NULL);
    if (run == (void *)-1) return 3;
    if (mprotect(run, size, PROT_READ | PROT_EXEC) != 0) return 4;
    return call(run) == 42 ? 0 : 1;
}

static int shrink_tail(void) {
    long size = page_size();
    char *page = mmap(NULL, 2 * size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (page == MAP_FAILED) return 1;
    memcpy(page, CODE, sizeof CODE);
    if (mremap(page, 2 * size, size, 0) != (void *)page) return 2;
    return read_only_at(page + size);
}

static int mremap_fixed(void) {
    long size = page_size();
    void *target = rw_page(1);
    void *source = read_only_file_page(NULL);
    void *now = mremap(source, size, size, MREMAP_MAYMOVE | MREMAP_FIXED, target);
    if (now != target) return 1;
    if (mprotect(now, size, PROT_READ | PROT_EXEC) != 0) return 2;
    return call(now) == 42 ? 0 : 1;
}

static int tagged_call(void) {
#if defined(__aarch64__)
#ifndef PR_SET_TAGGED_ADDR_CTRL
#define PR_SET_TAGGED_ADDR_CTRL 55
#define PR_TAGGED_ADDR_ENABLE (1UL << 0)
#endif
    if (prctl(PR_SET_TAGGED_ADDR_CTRL, PR_TAGGED_ADDR_ENABLE, 0, 0, 0) != 0) return 77;
    long size = page_size();
    char *region = rw_page(1);
    if (mprotect(region, size, PROT_READ) != 0) return 2;
    char *tagged = (char *)((uintptr_t)region | (0x2aUL << 56));
    if (mprotect(tagged, size, PROT_READ | PROT_EXEC) != 0) return 3;
    return call(region) == 42 ? 0 : 1;
#else
    return 77;
#endif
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
    if (strcmp(mode, "growone") == 0 && argc > 2) return grow_flip(0, argv[2]);
    if (strcmp(mode, "growtwo") == 0 && argc > 2) return grow_flip(1, argv[2]);
    if (strcmp(mode, "alias") == 0) return alias(0) == 42 ? 0 : 1;
    if (strcmp(mode, "aliasrw") == 0) return alias(1) == 42 ? 0 : 1;
    if (strcmp(mode, "shm") == 0) return shared_segment(0) == 42 ? 0 : 1;
    if (strcmp(mode, "shmrwx") == 0) return shared_segment(1) == 42 ? 0 : 1;
    if (strcmp(mode, "shmro2") == 0) return shared_read_only_then_exec() == 42 ? 0 : 1;
    if (strcmp(mode, "shmrev") == 0) return shared_exec_then_writable() == 42 ? 0 : 1;
    if (strcmp(mode, "shmdt") == 0) return shared_detached();
    if (strcmp(mode, "dtdrop") == 0) return detach_leaves_page();
    if (strcmp(mode, "dtsplit") == 0) return detach_split();
    if (strcmp(mode, "dthole") == 0) return detach_with_hole();
    if (strcmp(mode, "shmagain") == 0) return shared_made_exec_again() == 42 ? 0 : 1;
    if (strcmp(mode, "shmreattach") == 0) return shared_reattached();
    if (strcmp(mode, "shmrev2") == 0) return shared_exec_by_mprotect_then_writable() == 42 ? 0 : 1;
    if (strcmp(mode, "shmro2late") == 0) return shared_made_exec_with_writable_other() == 42 ? 0 : 1;
    if (strcmp(mode, "shmcapdt") == 0 && argc > 2) return many_segments_then_one(atoi(argv[2]));
    if (strcmp(mode, "shmheld") == 0 && argc > 2) return many_attached_then_exec_and_writable(atoi(argv[2]));
    if (strcmp(mode, "shmrev0") == 0) return shared_exec_then_writable_in_new_namespace();
    if (strcmp(mode, "wlate") == 0) return writable_again_by_mprotect();
    if (strcmp(mode, "capro") == 0 && argc > 2) return many_segments_then_read_only(atoi(argv[2]));
    if (strcmp(mode, "execold") == 0) return exec_old();
    if (strcmp(mode, "execnew") == 0) return read_only_at(HINT);
    if (strcmp(mode, "shrinktail") == 0) return shrink_tail();
    if (strcmp(mode, "mremapfixed") == 0) return mremap_fixed();
    if (strcmp(mode, "tagged") == 0) return tagged_call();
    if (strcmp(mode, "killgdb") == 0 && argc > 2) {
        pid_t gdb = getppid();
        if (fork() == 0) {
            write_pid(argv[2]);
            usleep(300000);
            kill(gdb, SIGKILL);
            sleep(30);
            _exit(0);
        }
        sleep(60);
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
