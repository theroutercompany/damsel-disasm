# perf 6.8 sample text

Recorded on Ubuntu 24.04, x86_64, kernel 6.18 in a virtual machine
(software clock only: no hardware counters), `perf version 6.8.12` (the
`linux-tools-6.8.0-155-generic` binary; Ubuntu's `/usr/bin/perf` wrapper
refuses this kernel), gcc 13, glibc 2.39. The directory the programs ran
in is replaced by `/work`; nothing else is edited.

Every file is the output of

    perf record -e cpu-clock -F FREQ [-g] -o perf.data ./PROGRAM
    perf script -i perf.data -F comm,pid,tid,time,event,period,ip,dsoff

`dsoff` prints, for each address, the module's path and the offset in the
module's file (`/work/t+0x115c`): what the placing of a sample needs.
`perf data convert --to-json` was tried first and does not carry the
path or the offset (a base name only), so it cannot be placed.

- `callgraph-nopie.txt`: `perf record ... -F 499 -g ./t`. `t` is a
  position-dependent program (`cc -O0 -g0 -no-pie t.c`) with `hot`,
  `warm`, `never` and `main`; `never` is not called. 66 samples with
  frame-pointer call graphs (the first frames are `main` and the
  libc start code).
- `no-callgraph.txt`: `-F 499`, no `-g`: one frame in the line of each
  sample, whose command name is padded on the left.
- `threads-kernel-stripped-pie.txt`: `-F 99 -g ./ms`. `ms` is a stripped,
  position-independent program with two threads (one sorts with
  `qsort`, one counts in floating point), a loop of `write` calls to
  `/dev/null`, and code it writes into an anonymous mapping. 48 samples
  in two threads, a few with kernel frames (`[kernel.kallsyms]`), and
  chains that end in `0 ([unknown])`, which perf prints when the frame
  pointers run out.

## What the tests use of the programs

`nm` of `t`: `_start` 0x401050 (38 bytes), `hot` 0x401136 (73),
`warm` 0x40117f (66), `never` 0x4011c1 (15), `main` 0x4011d0 (123).
`readelf -l` of `t`: LOAD file offset 0x1000, address 0x401000, size
0x259, executable; others at 0x0 (0x500), 0x2000 (0x15c), 0x2df8 (0x228).
Of the 66 samples, 58 are in `hot` and 8 in `warm`.

`ms` (before stripping): `worker` 0x1292, `sorter` 0x12db, `io` 0x1369,
`jit` 0x1406, `main` 0x1489; LOAD at 0x0 (0x888), 0x1000 (0x505,
executable), 0x2000 (0x1d4), file 0x2d68 at address 0x3d68 (0x2b0).

## Source of `t`

```c
#include <stdio.h>
__attribute__((noinline)) long hot(long n){volatile long s=0;for(long i=0;i<n;i++)s+=i*i;return s;}
__attribute__((noinline)) long warm(long n){volatile long s=0;for(long i=0;i<n;i++)s+=i;return s;}
__attribute__((noinline)) long never(void){return 42;}
int main(int c,char**v){long r=0;for(int k=0;k<20;k++){r+=hot(3000000);r+=warm(1000000);}if(c>5)r+=never();printf("%ld\n",r);return 0;}
```

`ms` is a program of about 30 lines with a thread that counts in
floating point, a `qsort` of random numbers, a loop of `write` calls, and
a function that copies a loop into an anonymous page and calls it.

`version.txt`: `perf --version` of the same binary.

## `noreturn-call.txt`

`-F 99 -g ./noret`, a program that ends after one second (`alarm`).
`noret` is built with `gcc -Os -fno-omit-frame-pointer
-mno-omit-leaf-frame-pointer -fno-align-functions -fno-inline -no-pie`.
`caller` ends in a call to `spin`, which does not return; `victim`
follows `caller` in the file and is never called, so the return address
of the call (`0x40118e`) is the first byte of `victim`. Every sample has
`spin` as its sampled place and the chain `caller`, `main`, libc start
code, with the return address of the call in `caller` as the second
frame. About 100 samples.

`nm` of `noret`: `main` 0x401050 (44 bytes), `spin` 0x401166 (27),
`caller` 0x401181 (13), `victim` 0x40118e (12). `readelf -l`: LOAD file
offset 0x1000, address 0x401000, size 0x1a9, executable; others at 0x0
(0x500), 0x2000 (0x140), 0x2df8 (0x228).

```c
#include <unistd.h>
__attribute__((noinline, noreturn)) void spin(void) { volatile long s = 0; for (;;) s++; }
__attribute__((noinline)) void caller(void) { spin(); }
__attribute__((noinline)) long victim(long n) { return n * 3 + 1; }
int main(int c, char **v) {
  alarm(1);
  if (c > 5) return (int)victim(c);
  caller();
}
```
