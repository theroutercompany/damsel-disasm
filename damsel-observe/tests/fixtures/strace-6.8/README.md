# strace 6.8 logs

Recorded on Ubuntu 24.04, x86_64, strace 6.8 (`Optional features enabled:
stack-trace=libunwind stack-demangle`), gcc 13, glibc 2.39. The directory the
programs ran in is replaced by `/work`; nothing else is edited.

`flip/`: one file per thread, from

    cc -O1 -g0 -pthread flip.c -o flip
    strace -ff -ttt -T -yy -k --seccomp-bpf \
      -e trace=%memory,%process,openat,connect,socket -o flip/t ./flip

`anon/`: one thread, from

    cc -O1 anon.c -o anon
    strace -ff -ttt -T -yy -k -e trace=%memory,getpid,memfd_create -o anon/trace ./anon

Static addresses (`nm`): `flip`: `unpack_and_run` 0x130b, `main` 0x137c,
`worker` 0x12a9; segments at file offset = address (0x0, 0x1000, 0x2000,
0x2d60 -> 0x3d60). `anon`: `main` 0x1189.

## flip.c

```c
#define _GNU_SOURCE
#include <sys/mman.h>
#include <string.h>
#include <stdio.h>
#include <fcntl.h>
#include <unistd.h>
#include <pthread.h>
#include <sys/socket.h>
#include <netinet/in.h>
#include <arpa/inet.h>
static unsigned char code[] = {0xb8,0x2a,0,0,0,0xc3}; /* mov eax,42; ret */
__attribute__((noinline)) int unpack_and_run(void) {
  unsigned char *p = mmap(0, 4096, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0);
  memcpy(p, code, sizeof code);
  mprotect(p, 4096, PROT_READ|PROT_EXEC);
  int r = ((int(*)(void))p)();
  munmap(p, 4096);
  return r;
}
static void *worker(void *a) { int fd = open("/etc/hostname", O_RDONLY); char b[64]; read(fd,b,sizeof b); close(fd); return 0; }
int main(void) {
  pthread_t t; pthread_create(&t, 0, worker, 0); pthread_join(t, 0);
  int s = socket(AF_INET, SOCK_STREAM, 0);
  struct sockaddr_in a = {.sin_family=AF_INET,.sin_port=htons(9),.sin_addr.s_addr=htonl(0x7f000001)};
  connect(s, (void*)&a, sizeof a); close(s);
  printf("%d\n", unpack_and_run());
  return 0;
}
```

## anon.c

```c
#include <sys/mman.h>
#include <string.h>
#include <fcntl.h>
#include <unistd.h>
#include <sys/syscall.h>
/* code: mov eax,39 (getpid); syscall; ret */
static unsigned char code[] = {0xb8,39,0,0,0,0x0f,0x05,0xc3};
int main(void){
  unsigned char *p = mmap(0,4096,PROT_READ|PROT_WRITE|PROT_EXEC,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
  memcpy(p,code,sizeof code); ((int(*)(void))p)();
  int m = memfd_create("stage2", 0); write(m, code, sizeof code);
  void *q = mmap(0,4096,PROT_READ|PROT_EXEC,MAP_PRIVATE,m,0); ((int(*)(void))q)();
  return 0; }
```

## libdw

`libdw/`: `flip` linked at 0x400000 (`-no-pie`, so the address of its text
differs from its file offset by 0x400000), recorded with a strace 6.8 built
from the release source with libdw instead of libunwind (`strace -V`:
`stack-trace=libdw`):

    sudo apt install libdw-dev libelf-dev
    ./configure --with-libdw --without-libunwind --enable-mpers=no && make
    cc -O1 -g0 -no-pie -pthread flip.c -o flipnp      # in /work
    strace -ff -ttt -T -yy -k --seccomp-bpf \
      -e trace=%memory,%process,openat,connect,socket -o rec/t ./flipnp

Static addresses (`nm -S`): `_start` 0x4011b0, `worker` 0x401296,
`unpack_and_run` 0x4012f8, `main` 0x401369. Segments (`readelf -l`): file
offset 0x0, 0x1000, 0x2000, 0x2df8 at addresses 0x400000, 0x401000, 0x402000,
0x403df8. libdw prints the static address in the brackets (`main+0x33`
`[0x40139c]`), where libunwind prints the file offset (`main+0x34` `[0x139d]`
for the same call): the frame is the call, one byte before the return. It ends
the stack of a call whose next frame is in no module with the line
` > no matching address range`. `/work` is the directory the program ran in.

## Logs for the reader tests (`tests/strace_reader.rs`)

Recorded on the same machine as the others; the directory the programs ran
in is `/work`, and the absolute path of the program in a stack line was
replaced by `/work/...`.

`mmap-variants/`: three `mmap` calls and the file they map, cut out of one
thread log of a program that maps `PROT_READ|PROT_WRITE|PROT_EXEC` in three
ordinary variations (a `MAP_HUGE_SHIFT` bit without `MAP_HUGETLB`, an
unknown protection bit `0x100`, and a file named `lib-`), from

    cc -O1 e1.c -o e1bin
    strace -ff -ttt -T -yy -k -o rec/t ./e1bin

`net/`: one thread, a TCP socket pair on loopback and a `socketpair`, so that
the decorations carry arrows (`TCP:[a->b]`, `UNIX-STREAM:[1->2]`), from

    cc -O1 net.c -o net
    strace -ff -ttt -T -yy -o rec/t -e trace=socket,connect,accept4,write,socketpair ./net

`exec-thread/`: a thread of a static program that is not the leader calls
`execv`; strace writes the first half in the file of the thread
(`<pid changed to 32684 ...>`) and the second half in the file of the
leader, after `+++ superseded by execve in pid 32685 +++`. Recorded without
`-k`, because strace 6.8 with `-k` ends on this case. `stage1` maps one page
at 0x401000 and starts the thread, `stage2` is linked at 0x401000:

    cc -O1 -static -no-pie -pthread -Wl,-Ttext-segment=0x20000000 stage1.c -o stage1
    cc -O1 -static -no-pie -pthread -Wl,-Ttext-segment=0x401000 stage2.c -o stage2
    strace -ff -ttt -T -yy --seccomp-bpf -e trace=%memory,%process -o rec/t ./stage1

`stage1.c` and `stage2.c` (the two programs of `exec-thread/`):

```c
#define _GNU_SOURCE
#include <pthread.h>
#include <unistd.h>
#include <sys/mman.h>
static void *worker(void *a) { char *argv[] = {"./stage2", 0}; execv("./stage2", argv); return 0; }
int main(void) {
  char *p = mmap((void*)0x401000, 4096, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS|MAP_FIXED, -1, 0);
  p[0] = 1;
  pthread_t t; pthread_create(&t, 0, worker, 0); pthread_join(t, 0);
  return 0;
}
```

```c
#include <sys/mman.h>
#include <stdio.h>
int main(void) {
  int rc = mprotect((void*)0x401000, 4096, PROT_READ|PROT_EXEC);
  printf("stage2 mprotect of own text: %d\n", rc);
  return 0;
}
```

## Logs for the kernel-rule tests (`tests/trace_kernel_rules.rs`)

Recorded on the same machine as the others, one thread each, with the
call that shows the memory changes; the directory the programs ran in is
`/work` (in the stack lines and in the path of `filemap.bin`). Each
program writes `mov eax,42; ret` into a page, makes the page executable
and calls it, and each ran and printed `ran 42`. Every recording:

    cc -O1 PROGRAM.c -o PROGRAM
    strace -ff -ttt -T -yy -k --seccomp-bpf -e trace=%memory -o DIR/t ./PROGRAM

`mprotect-fails-midway/` (`e4.c`): two pages read-write, the second
unmapped, then one `mprotect` over both. The kernel changes the first page
and returns `-1 ENOMEM` at the hole. strace prints it as
`= -1 ENOMEM (Cannot allocate memory)`. The first page is 0x7f54d28fb000.

`mremap-dontunmap/` (`e2a.c`): `MREMAP_DONTUNMAP` leaves the old page mapped
and writable (0x7ff7c52ca000; the new one is 0x7ff7c52c9000); the old
address is then made executable.

`mremap-old-size-zero/` (`e2b.c`): an old size of 0 on a shared anonymous
mapping makes a second mapping of the same pages and leaves the first
(0x7fad19221000; the new one is 0x7fad19220000); the old address is then
made executable. strace prints the old size as `0`.

`mremap-two-pages/` (`e6.c`, run in a directory with an 8,192-byte file
`filemap.bin`, made with `head -c 8192 /dev/zero > filemap.bin`): two pages
of that file; the second is made writable, written, and read-only again;
one `mremap` with `MREMAP_MAYMOVE|MREMAP_FIXED` moves both to a
`PROT_NONE` room (0x7fd74e52d000); the second page at its new address
(0x7fd74e52e000) is made executable.

```c
/* e4.c */
#define _GNU_SOURCE
#include <sys/mman.h>
#include <stdio.h>
#include <string.h>
#include <errno.h>
static const unsigned char code[] = {0xb8,0x2a,0,0,0,0xc3};
int main(void) {
  char *p = mmap(0, 8192, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0);
  munmap(p + 4096, 4096);            /* a hole after the first page */
  memcpy(p, code, sizeof code);
  int rc = mprotect(p, 8192, PROT_READ|PROT_EXEC);   /* fails at the hole, after the first page was changed */
  fprintf(stderr, "mprotect=%d errno=%d\n", rc, errno);
  fprintf(stderr, "ran %d\n", ((int(*)(void))p)());
  return 0;
}
```

```c
/* e2a.c */
#define _GNU_SOURCE
#include <sys/mman.h>
#include <stdio.h>
#include <string.h>
#include <errno.h>
#ifndef MREMAP_DONTUNMAP
#define MREMAP_DONTUNMAP 4
#endif
static const unsigned char code[] = {0xb8,0x2a,0,0,0,0xc3}; /* mov eax,42; ret */
int main(void) {
  /* the old range stays mapped after the move */
  char *p = mmap(0, 4096, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0);
  char *q = mremap(p, 4096, 4096, MREMAP_MAYMOVE|MREMAP_DONTUNMAP);
  fprintf(stderr, "p=%p q=%p errno=%d\n", p, q, q==MAP_FAILED?errno:0);
  memcpy(p, code, sizeof code);
  int rc = mprotect(p, 4096, PROT_READ|PROT_EXEC);
  fprintf(stderr, "mprotect=%d ran %d\n", rc, ((int(*)(void))p)());
  return 0;
}
```

```c
/* e2b.c */
#define _GNU_SOURCE
#include <sys/mman.h>
#include <stdio.h>
#include <string.h>
#include <errno.h>
static const unsigned char code[] = {0xb8,0x2a,0,0,0,0xc3}; /* mov eax,42; ret */
int main(void) {
  /* a second mapping of the same shared pages (old size 0) */
  char *s = mmap(0, 4096, PROT_READ|PROT_WRITE, MAP_SHARED|MAP_ANONYMOUS, -1, 0);
  char *t = mremap(s, 0, 4096, MREMAP_MAYMOVE);
  fprintf(stderr, "s=%p t=%p errno=%d\n", s, t, t==MAP_FAILED?errno:0);
  memcpy(t, code, sizeof code);
  int rc = mprotect(s, 4096, PROT_READ|PROT_EXEC);
  fprintf(stderr, "mprotect=%d ran %d\n", rc, ((int(*)(void))s)());
  return 0;
}
```

```c
/* e6.c */
#define _GNU_SOURCE
#include <sys/mman.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <errno.h>
static const unsigned char code[] = {0xb8,0x2a,0,0,0,0xc3};
int main(void) {
  int fd = open("filemap.bin", O_RDONLY);
  char *p = mmap(0, 8192, PROT_READ, MAP_PRIVATE, fd, 0);       /* two pages of a file, never writable */
  mprotect(p + 4096, 4096, PROT_READ|PROT_WRITE);                /* the second page: writable */
  memcpy(p + 4096, code, sizeof code);
  mprotect(p + 4096, 4096, PROT_READ);                           /* and read-only again */
  char *room = mmap(0, 8192, PROT_NONE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0);
  char *q = mremap(p, 8192, 8192, MREMAP_MAYMOVE|MREMAP_FIXED, room);   /* both pages move as one mapping */
  fprintf(stderr, "p=%p q=%p errno=%d\n", p, q, q==MAP_FAILED?errno:0);
  if (q == MAP_FAILED) return 1;
  int rc = mprotect(q + 4096, 4096, PROT_READ|PROT_EXEC);
  fprintf(stderr, "mprotect=%d ran %d\n", rc, ((int(*)(void))(q + 4096))());
  return 0;
}
```

## Logs for the follow-up tests (`tests/trace_replay_followups.rs`)

`over-midnight-tt/` and `over-midnight-ttt/`: one program (`mid.c`) that
makes a page writable, executable and runs it in the parent, in a child that
ends before midnight, in a child that runs after midnight only, and in the
parent again after a 5 s sleep. The `-ttt` recording is plain. The `-tt`
recording was made with the time zone set so that the local time at the
start was 3 s before midnight (`TZ` is a POSIX string with an offset of
`XXX-H:M:S`, computed from `date -u +%s`), so the parent's log passes
midnight (`23:59:59` to `00:00:02`) and the log of the second child has times
after it only. Both:

    cc -O1 mid.c -o mid
    strace -ff -tt  -T -yy --seccomp-bpf -e trace=%memory,%process -o over-midnight-tt/t ./mid
    strace -ff -ttt -T -yy --seccomp-bpf -e trace=%memory,%process -o over-midnight-ttt/t ./mid

```c
/* mid.c */
#define _GNU_SOURCE
#include <sys/mman.h>
#include <sys/wait.h>
#include <string.h>
#include <unistd.h>
#include <stdio.h>
static const unsigned char code[] = {0xb8,0x2a,0,0,0,0xc3};
static void stage(void) {
  unsigned char *p = mmap(0, 4096, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0);
  memcpy(p, code, sizeof code);
  mprotect(p, 4096, PROT_READ|PROT_EXEC);
  fprintf(stderr, "ran %d\n", ((int(*)(void))p)());
}
int main(void) {
  stage();
  pid_t early = fork();
  if (early == 0) { stage(); _exit(0); }
  waitpid(early, 0, 0);
  sleep(5);
  pid_t late = fork();
  if (late == 0) { stage(); _exit(0); }
  waitpid(late, 0, 0);
  stage();
  return 0;
}
```

`shared-other-page/`, `shared-mprotect-other-page/`, `mprotect-eacces/`,
`private-runs-written-file/` (`p8a.c`, `p8b.c`, `p9.c`, `p11.c`, run in a
directory with an 8,192-byte file `filemap.bin`, made with
`head -c 8192 /dev/zero > filemap.bin`; the directory is `/work` in the logs).
Each program ends by running the page it names, and each ran and printed
`ran 42`. Every recording:

    cc -O1 PROGRAM.c -o PROGRAM
    strace -ff -ttt -T -yy -k --seccomp-bpf -e trace=%memory,openat -o DIR/t ./PROGRAM

- `p8a.c`: page 0 of the file is written through a shared mapping; page 1 is
  mapped executable (shared), then page 0.
- `p8b.c`: a shared mapping of both pages, and a second one of page 0 that
  writes; page 1 of the first is made executable by `mprotect`, then page 0.
- `p9.c`: a file opened read-only, a shared mapping of page 0, a `mprotect`
  to writable that fails with EACCES, then page 0 mapped executable; then a
  descriptor that can write, the same steps for page 1, which succeed.
- `p11.c`: page 0 written through a shared mapping; private mappings of
  page 1 and of page 0 made executable at the `mmap`, and a private read-only
  mapping of page 0 made executable by `mprotect`.

The relevant lines of each program (`code` is `mov eax,42; ret`, as above):

```c
/* p8a.c */
int fd = open("filemap.bin", O_RDWR);
unsigned char *w = mmap(0, 4096, PROT_READ|PROT_WRITE, MAP_SHARED, fd, 0);
memcpy(w, code, sizeof code);
unsigned char *x = mmap(0, 4096, PROT_READ|PROT_EXEC, MAP_SHARED, fd, 4096);
unsigned char *y = mmap(0, 4096, PROT_READ|PROT_EXEC, MAP_SHARED, fd, 0);
((int(*)(void))y)();
```

```c
/* p8b.c */
int fd = open("filemap.bin", O_RDWR);
unsigned char *m = mmap(0, 8192, PROT_READ, MAP_SHARED, fd, 0);
unsigned char *w = mmap(0, 4096, PROT_READ|PROT_WRITE, MAP_SHARED, fd, 0);
memcpy(w, code, sizeof code);
mprotect(m + 4096, 4096, PROT_READ|PROT_EXEC);
mprotect(m, 4096, PROT_READ|PROT_EXEC);
((int(*)(void))m)();
```

```c
/* p9.c */
int ro = open("filemap.bin", O_RDONLY);
unsigned char *p = mmap(0, 4096, PROT_READ, MAP_SHARED, ro, 0);
mprotect(p, 4096, PROT_READ|PROT_WRITE);                       /* EACCES */
unsigned char *q = mmap(0, 4096, PROT_READ|PROT_EXEC, MAP_SHARED, ro, 0);
int rw = open("filemap.bin", O_RDWR);
unsigned char *r = mmap(0, 4096, PROT_READ, MAP_SHARED, rw, 4096);
mprotect(r, 4096, PROT_READ|PROT_WRITE);
memcpy(r, code, sizeof code);
unsigned char *s = mmap(0, 4096, PROT_READ|PROT_EXEC, MAP_SHARED, rw, 4096);
((int(*)(void))s)();
```

```c
/* p11.c */
int fd = open("filemap.bin", O_RDWR);
unsigned char *w = mmap(0, 4096, PROT_READ|PROT_WRITE, MAP_SHARED, fd, 0);
memcpy(w, code, sizeof code);
unsigned char *a = mmap(0, 4096, PROT_READ|PROT_EXEC, MAP_PRIVATE, fd, 4096);
unsigned char *b = mmap(0, 4096, PROT_READ|PROT_EXEC, MAP_PRIVATE, fd, 0);
((int(*)(void))b)();
unsigned char *c = mmap(0, 4096, PROT_READ, MAP_PRIVATE, fd, 0);
mprotect(c, 4096, PROT_READ|PROT_EXEC);
((int(*)(void))c)();
```

## Logs added for the review of the follow-ups (`tests/trace_replay_followups.rs`)

Recorded here with strace 6.8 on Linux 6.18 (the review of the follow-ups
recorded them first; the sources are below, their directory is replaced by
`/work`, and the working files were in a scratch directory). Each is one run of

    cc -O1 -g0 NAME.c -o NAME
    strace -ff -ttt -T -yy -e trace=memory,process -o DIR/t ./NAME

`eacces-two-files-shared/` and `eacces-two-files-private/` (`eacces.c`, the
mapping of `a.bin` shared in one run and, with the argument `private`, private
in the other): `mprotect`
over a mapping of a file that can be written and a shared mapping of one that
cannot fails with EACCES, and the kernel has made the first one writable.
`fork-child-mprotects-whole-range/` (`forkwx.c`): the child makes exactly the
shared mapping of its parent writable. `fork-child-mprotects-split-range/` is
not a recording: it is that log written with a mapping of 8192 bytes (one
number changed) so that the call splits the range.

```c
/* eacces.c */
// shared mapping of a file opened O_RDWR (mapped PROT_READ), then next to it a
// shared mapping of a file opened O_RDONLY. One mprotect(RW) over both is
// refused with EACCES at the second, after the first was changed.
#define _GNU_SOURCE
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <errno.h>
int main(int argc, char **argv) {
  int priv = argc > 1 && !strcmp(argv[1], "private");
  int a = open("/tmp/rv500x/a.bin", O_RDWR | O_CREAT | O_TRUNC, 0644);
  int b0 = open("/tmp/rv500x/b.bin", O_RDWR | O_CREAT | O_TRUNC, 0644);
  ftruncate(a, 4096); ftruncate(b0, 4096); close(b0);
  int b = open("/tmp/rv500x/b.bin", O_RDONLY);
  char *base = mmap(NULL, 8192, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  char *pa = mmap(base, 4096, PROT_READ, (priv ? MAP_PRIVATE : MAP_SHARED) | MAP_FIXED, a, 0);
  char *pb = mmap(base + 4096, 4096, PROT_READ, MAP_SHARED | MAP_FIXED, b, 0);
  int r = mprotect(base, 8192, PROT_READ | PROT_WRITE);
  int e = errno;
  pa[0] = (char)0xc3; // ret: faults unless the first mapping became writable
  fprintf(stderr, "mprotect=%d errno=%d wrote=%02x\n", r, e, (unsigned char)pa[0]);
  r = mprotect(pa, 4096, PROT_READ | PROT_EXEC);
  ((void (*)(void))pa)();
  fprintf(stderr, "ran written code, mprotect rx=%d\n", r);
  (void)pb;
  return 0;
}
```

```c
/* forkwx.c */
// parent holds a shared anonymous mapping r-x; the child makes exactly that
// mapping writable and writes it; the parent then runs what the child wrote.
#define _GNU_SOURCE
#include <stdio.h>
#include <fcntl.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>
int main(void) {
  int fd = open("/tmp/rv500x/code.bin", 0102 | 01000, 0644); // O_RDWR|O_CREAT|O_TRUNC
  ftruncate(fd, 4096);
  char *p = mmap(NULL, 4096, PROT_READ | PROT_EXEC, MAP_SHARED, fd, 0);
  pid_t c = fork();
  if (c == 0) {
    int r = mprotect(p, 4096, PROT_READ | PROT_WRITE);
    p[0] = (char)0xc3;
    _exit(r ? 1 : 0);
  }
  int st; waitpid(c, &st, 0);
  ((void (*)(void))p)();
  fprintf(stderr, "parent ran code the child wrote (child status %d)\n", st);
  return 0;
}
```

## Logs added for the second review of the follow-ups (`tests/trace_replay_followups.rs`)

Recorded with strace 6.8 on Linux 6.18, one run each (the directory of the
working files is replaced by `/work`):

    cc -O1 -g0 eacces2.c -o eacces2
    strace -ff -ttt -T -yy -e trace=memory,process -o eacces-twice/t ./eacces2
    cc -O1 -g0 -static eacces3.c -o eacces3
    strace -ff -ttt -T -yy -e trace=memory,process -o eacces-vvar/t ./eacces3
    strace -ff -ttt -T -yy -e trace=memory,process -o eacces-vvar-private/t ./eacces3 private

`eacces3` is linked `-static` so that the page below `[vvar]` is free.

`eacces-vvar/` and `eacces-vvar-private/` (`eacces3.c`): a mapping of `a.bin`
(opened O_RDWR, mapped PROT_READ; shared in one run, private in the other)
just below `[vvar]`. `mprotect` over the mapping and the first page of
`[vvar]` is refused with EACCES at `[vvar]`, which no traced call mapped, after
the mapping was made writable. The program writes a `ret` into the mapping,
makes it r-x and runs it.

`eacces-twice/` (`eacces2.c`): a shared mapping of `a.bin` (O_RDWR), then a
two-page shared mapping of `b.bin` (O_RDONLY) cut in two by a `mprotect` of
its second page to PROT_NONE. A `mprotect` of both pages of `b.bin` is refused
at the first page and changes nothing. A second one over the mapping of
`a.bin` and that page is refused at the same page after the mapping of `a.bin`
was made writable.

```c
/* eacces2.c */
// Round 2 probe for refused_from. A shared mapping W of a file opened O_RDWR
// (mapped PROT_READ), then a shared two-page mapping X of a file opened
// O_RDONLY, cut in two ranges by a mprotect(PROT_NONE) of its second page.
// Call 1: mprotect(X, RW) = EACCES at X0 (nothing changed).
// Call 2: mprotect(W + X0, RW) = EACCES at X0, after W was made writable.
// The program then writes a ret into W, makes it r-x and runs it.
#define _GNU_SOURCE
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <errno.h>
int main(void) {
  int a = open("/work/a.bin", O_RDWR | O_CREAT | O_TRUNC, 0644);
  int b0 = open("/work/b.bin", O_RDWR | O_CREAT | O_TRUNC, 0644);
  ftruncate(a, 4096); ftruncate(b0, 8192); close(b0);
  int b = open("/work/b.bin", O_RDONLY);
  char *base = mmap(NULL, 12288, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  char *pw = mmap(base, 4096, PROT_READ, MAP_SHARED | MAP_FIXED, a, 0);
  char *px = mmap(base + 4096, 8192, PROT_READ, MAP_SHARED | MAP_FIXED, b, 0);
  int r0 = mprotect(px + 4096, 4096, PROT_NONE);
  int r1 = mprotect(px, 8192, PROT_READ | PROT_WRITE);
  int e1 = errno;
  int r2 = mprotect(base, 8192, PROT_READ | PROT_WRITE);
  int e2 = errno;
  pw[0] = (char)0xc3; // faults unless W became writable
  fprintf(stderr, "split=%d first=%d/%d second=%d/%d wrote=%02x\n", r0, r1, e1, r2, e2, (unsigned char)pw[0]);
  int r3 = mprotect(pw, 4096, PROT_READ | PROT_EXEC);
  ((void (*)(void))pw)();
  fprintf(stderr, "ran written code, mprotect rx=%d\n", r3);
  return 0;
}
```

```c
/* eacces3.c */
// Round 2 probe for refused_from. A shared mapping W of a file opened O_RDWR
// (mapped PROT_READ) placed just below [vvar], which the kernel mapped before
// the first traced call and which may never be writable. One mprotect(RW) over
// W and the first page of [vvar] is refused with EACCES at [vvar], after W was
// made writable (W is private with the argument "private"). The program writes a ret into W, makes it r-x and runs it.
#define _GNU_SOURCE
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <errno.h>
int main(int argc, char **argv) {
  int priv = argc > 1 && !strcmp(argv[1], "private");
  unsigned long vvar = 0, lo, hi;
  char line[512];
  FILE *maps = fopen("/proc/self/maps", "r");
  while (fgets(line, sizeof line, maps))
    if (strstr(line, "[vvar]") && sscanf(line, "%lx-%lx", &lo, &hi) == 2) vvar = lo;
  fclose(maps);
  if (!vvar) return 2;
  int a = open("/work/a.bin", O_RDWR | O_CREAT | O_TRUNC, 0644);
  ftruncate(a, 4096);
  char *pw = mmap((void *)(vvar - 4096), 4096, PROT_READ, (priv ? MAP_PRIVATE : MAP_SHARED) | MAP_FIXED_NOREPLACE, a, 0);
  if (pw == MAP_FAILED) return 3;
  int r = mprotect(pw, 8192, PROT_READ | PROT_WRITE);
  int e = errno;
  pw[0] = (char)0xc3; // faults unless W became writable
  fprintf(stderr, "mprotect=%d errno=%d wrote=%02x\n", r, e, (unsigned char)pw[0]);
  int r3 = mprotect(pw, 4096, PROT_READ | PROT_EXEC);
  ((void (*)(void))pw)();
  fprintf(stderr, "ran written code, mprotect rx=%d\n", r3);
  return 0;
}
```

## Round 3

    cc -O1 -g0 eacces4.c -o eacces4
    strace -ff -ttt -T -yy -e trace=memory,process -o eacces-private-btf/t ./eacces4

`eacces-private-btf/` (`eacces4.c`, recorded on Linux 6.18; the kernel must map
`/sys/kernel/btf/vmlinux`): a shared mapping of `a.bin` (opened O_RDWR, mapped
PROT_READ) and right after it a private PROT_READ mapping of
`/sys/kernel/btf/vmlinux`, which the kernel maps without the right to write.
`mprotect` over both is refused with EACCES at the second mapping, after the
first was made writable. The program writes a `ret` into the first mapping,
makes it r-x and runs it.

Written by hand (not recordings), one thread, no dates:

- `eacces-anon-between/`: a shared mapping of `a.bin`, a private anonymous page,
  a private mapping of `/dev/binder` (a driver that takes the right to write
  away; not run here). `mprotect(RW)` over all three is refused; the anonymous
  page is made r-x afterwards.
- `eacces-exec/`: two shared mappings (`a.bin`, `b.bin`); `mprotect` over both
  with PROT_READ|PROT_WRITE|PROT_EXEC is refused (a write with execute, so the
  call is judged as a call that may have changed everything), then the first
  page is made r-- and r-x.
- `eacces-nopath/`: a shared mapping of `a.bin` and one of a descriptor strace
  printed without a path; `mprotect(RW)` over both is refused, then the first
  page is made r-x.

```c
// Round 3 probe for refused_from. A shared mapping W of a file opened O_RDWR
// (mapped PROT_READ), and right after it a PRIVATE read-only mapping P of
// /sys/kernel/btf/vmlinux, which the kernel maps without VM_MAYWRITE
// (seen on Linux 6.18). One mprotect(RW) over W and P is
// refused with EACCES at P, after W was made writable. The program writes a
// ret into W, makes it r-x and runs it.
#define _GNU_SOURCE
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <errno.h>
int main(int argc, char **argv) {
  int a = open("/work/a.bin", O_RDWR | O_CREAT | O_TRUNC, 0644);
  ftruncate(a, 4096);
  int b = open("/sys/kernel/btf/vmlinux", O_RDONLY);
  if (a < 0 || b < 0) return 2;
  char *base = mmap(NULL, 8192, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  char *pw = mmap(base, 4096, PROT_READ, MAP_SHARED | MAP_FIXED, a, 0);
  char *pp = mmap(base + 4096, 4096, PROT_READ, MAP_PRIVATE | MAP_FIXED, b, 0);
  if (pw == MAP_FAILED || pp == MAP_FAILED) { perror("mmap"); return 3; }
  int r = mprotect(pw, 8192, PROT_READ | PROT_WRITE);
  int e = errno;
  if (r == 0) { fprintf(stderr, "mprotect was not refused\n"); return 4; }
  pw[0] = (char)0xc3; // faults unless W became writable
  fprintf(stderr, "mprotect=%d errno=%d wrote=%02x\n", r, e, (unsigned char)pw[0]);
  int r3 = mprotect(pw, 4096, PROT_READ | PROT_EXEC);
  ((void (*)(void))pw)();
  fprintf(stderr, "ran written code, mprotect rx=%d\n", r3);
  return 0;
}
```
