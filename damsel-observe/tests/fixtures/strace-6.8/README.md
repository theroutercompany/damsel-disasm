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
