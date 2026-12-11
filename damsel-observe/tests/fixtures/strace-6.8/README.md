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
