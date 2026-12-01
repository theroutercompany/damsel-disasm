# ADR-0004: Live Process Observation

- Status: Accepted 2026-12-01 (first slice in progress)
- Date: 2026-12-01
- Amends: the "static-first" wording of
  [ADR-0003: Cross-Platform RE Scope](ADR-0003-cross-platform-re-scope.md).
  Static analysis stays the core. This record adds a second, optional
  source of facts: a running process.

## Context

`damsel` analyzes a binary at rest. It cannot show what that binary does
when it runs: which memory it maps, which system calls it makes, what its
threads are doing. The dynamic features that exist today do not observe a
process:

- the emulator and the trace recorder in `damsel-decomp` interpret the
  lifted code of one function and stop at the first call;
- the `debug` and `frida` commands run an external tool and parse its
  text, for Mach-O projects only.

Mature tools already observe processes well: `strace`, `ltrace`, `perf`,
`bpftrace`, the `/proc` tools, and viewers such as Perfetto. What none of
them has is this project's static analysis. They name an address by the
nearest exported symbol, which is wrong for every internal function of a
stripped binary, and they know nothing of recovered function bounds,
analyst names, cross-references or pseudocode.

## Decision

`damsel` gains live observation of a running process, Linux first, as an
optional layer over the static model.

1. **The value to build is the link, then the view.** Every runtime
   address that `damsel` shows resolves to a module and a static address,
   and from there to the function, name and annotations of the static
   analysis. The views are built on that link.
2. **Collection is reused before it is built.** See the next section.
3. **The model is platform-neutral.** Regions, threads, events and
   recordings do not name an operating system. Only collectors are
   platform-specific, as ADR-0003 rule 3 requires. A platform without a
   collector returns a typed error and can still read a recording made
   elsewhere.
4. **No answer is better than a wrong one.** A static address is
   returned only when the mapping's own file offset confirms it. Memory
   with no file behind it, a deleted file and a file that does not match
   its mapping are reported as such.
5. **Starting or attaching is a command-line action.** The local web
   server may serve the data of a session the command line started. It
   gets no route that makes it attach to a process.
6. **The code lives in a new crate, `damsel-observe`.** The static crates
   do not depend on it.

## Build versus reuse

The rule: use an existing tool, or its output, wherever it does the job.
Build natively only where a concrete gain can be stated.

| Need | Choice | Reason |
|---|---|---|
| Memory map and thread state | Read `/proc` directly | It is the kernel's own interface: three small text formats. Any tool would be a wrapper around the same text. No new dependency |
| System calls, with the caller's stack | Run the target under `strace` and read its output, when `strace` is installed | `strace` decodes every call and argument, and with `-k` prints a caller stack with module-relative addresses. That replaces a tracer, a decoder table per architecture and a stack unwinder. With a kernel-side filter it stops the target only on the selected calls |
| CPU samples, scheduler events, the full low-overhead system call stream | Decide per slice between reading `perf` output and calling `perf_event_open` | `perf` does all of it, but it is often not installed or does not match the running kernel. The native call needs no installed tool. The choice is made with a measurement when that slice starts |
| A timeline of threads and events | Export to a format that Perfetto opens | A mature viewer at the cost of one exporter |
| Runtime address to static address, to function, name and annotation | Build | This is what no other tool has |
| Views for reverse engineering: memory that turns from writable to executable, executable memory with no file, coverage of the static listing by real execution, the address space drawn as a map | Build | No existing viewer shows these against a static analysis |

Measured for the `strace` row (strace 6.8, a directory listing that
makes about 60,000 system calls, 0.08 to 0.18 s untraced): with
`--seccomp-bpf` and four selected calls, 1,545 stops cost about 0.1 s in
total, so about 70 microseconds per traced call and nothing for the
others; adding `-k` raised that to about 0.4 milliseconds per traced
call; with only the memory-mapping calls selected (25 stops) the run was
as fast as untraced. The filtered mode is therefore no reason to write a
tracer.

A native collector is justified only by one of these, and only when a
feature needs it:

1. **Acting at the stop.** A logger records the call. It cannot read the
   target's memory at that instant, for example to save a region at the
   moment it turns from writable to executable. A process can have only
   one `ptrace` tracer, so a session that needs this cannot also run
   `strace`.
2. **The full-rate stream at low overhead** on a machine where `perf` or
   `bpftrace` is not installed or does not match the kernel.
3. **Rates at which per-call text and per-call stacks cost too much**,
   shown by a measurement.

Costs accepted with reuse: the output of `strace` is text that changes a
little between versions, so the importer states which versions it was
tested with and fails with a typed error on text it does not understand;
and an external tool that is missing is a typed error with the install
hint, as it already is for `lldb` and `frida`.

## Privilege

Measured on Linux 6.18, x86_64, in a virtual machine:

- tracing every system call through `ptrace` slowed a loop of one
  million system calls about 400 times and a recursive directory listing
  about 60 times;
- the same tracer with a kernel-side filter for a handful of calls cost
  nothing measurable;
- collecting every system call inside the kernel (tracepoints into a
  ring buffer) cost a factor of 1.3 to 1.8 on the same two workloads, and
  an unprivileged user receives no events from it.

Two tiers follow:

- **Without privilege**, for a program that `damsel` starts: memory map,
  thread state, a filtered set of system calls, and CPU samples where
  the system's `perf_event_paranoid` setting allows them.
- **With root, or the `CAP_PERFMON` and `CAP_SYS_PTRACE` capabilities**:
  the full system call stream at low overhead, scheduler events, page
  faults, and attaching to a process that is already running.

A check command reports which tier the machine allows and the command
that unlocks the next one. A tracer based on `ptrace` can be detected by
the target, and the output says so.

## Consequences

- A new crate and, later, a new command. The static commands and their
  output do not change.
- A recording is a file in a documented format. It is the interchange
  between a headless machine that records and any machine that views.
- macOS collectors come later. They are limited by System Integrity
  Protection and by code-signing entitlements for any binary that the
  user did not build or re-sign.
- Tests of the privileged tier need a privileged CI step or skip with a
  stated reason.

## Out of scope

- Modifying a running process: breakpoints, memory writes, code injection.
- Kernel tracing as a goal in itself.
- Windows.
