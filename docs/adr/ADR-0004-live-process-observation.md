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
   returned only when the process's mappings hold the first and the
   last byte of every segment of the file where one load bias puts
   them, each at its own file offset and the start of the code on a
   mapping that can be executed, and the address holds a byte that a
   segment loads from the file. Memory with no file behind
   it, a deleted file, page padding, zero-filled memory, the usual
   mapping of a file as data and a file that does not match its
   mappings are reported as such. An answer always means that the byte
   at the address is the byte the file has at the static address. What
   the memory map alone cannot prove is that the loader made the
   mappings: other mappings of the file that hold every segment's bytes
   at the right spacing, with the code executable, read like a loaded
   image.
5. **Starting or attaching is a command-line action.** The local web
   server may serve the data of a session the command line started. It
   gets no route that makes it attach to a process.
6. **The code lives in a new crate, `damsel-observe`.** The static crates
   do not depend on it.

## Build versus reuse

The test is the same in both directions: every component records a
concrete reason for its choice.

- **Reuse** when an existing tool does the job. Decades of work are in
  these tools, and `damsel` does not assume that something written from
  scratch beats them.
- **Build** when the thing is new, promising and likely to pay back as
  a base for later features, and the record says concretely why.

Neither is the default answer, and neither is forbidden. Two reasons do
not count on their own: "it removes a dependency" and "the tool may not
be installed". A missing tool is a typed error with the install hint.

The work that most clearly belongs to `damsel` is what makes a program
easier to understand: joining what happens at run time to the static
analysis, and the views on that join.

| Need | Choice | Reason |
|---|---|---|
| Memory map and thread state | Read `/proc` directly | It is the kernel's own interface: four small text files (`maps`, and per thread `stat`, `status` and `syscall`). Any tool would be a wrapper around the same text |
| System calls, with the caller's stack | Run the target under `strace` and read its output, when `strace` is installed | `strace` decodes every call and argument, and with `-k` prints a caller stack with module-relative addresses. That replaces a tracer, a decoder table per architecture and a stack unwinder. With a kernel-side filter it stops the target only on the selected calls |
| CPU samples, scheduler events, the full low-overhead system call stream | Read the output of `perf` (and `bpftrace` where it fits) | They do all of it, with the kernel's own maintainers behind them. A missing or mismatched tool is a typed error with the install hint |
| Acting at the moment of an event, for example saving a memory region when it turns from writable to executable | First through the tools that can already stop a process and read it: the existing `frida` bridge, or `lldb` and `gdb` scripting | They attach, intercept and read memory today. See the conditions below for when that is not enough |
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

Building a collector in `damsel` is open under the same test. The
concrete cases known today, none of which has been met yet:

1. **Acting at the stop, where the scripting route falls short.** A
   logger such as `strace` records a call but cannot read the target's
   memory at that instant. `frida`, `lldb` and `gdb` can, and are tried
   first. A hook in a library wrapper does not see a system call made
   directly, and a process can have only one `ptrace` tracer, so a
   debugger and `strace` cannot share a session. A feature that runs
   into those limits has its reason.
2. **Rates at which per-call text and per-call stacks cost too much**,
   shown by a measurement.
3. **Something no tool offers** that later features would build on. It
   is recorded here, with its reason, when it is proposed.

Costs accepted with reuse: the output of `strace` is text that changes a
little between versions, so the importer states which versions it was
tested with and fails with a typed error on text it does not understand;
and an external tool that is missing is a typed error with the install
hint, as it already is for `lldb` and `frida`.

Capture at the writable-to-executable flip (`observe capture`) is the
first use of the "acting at the stop" row. It runs the program under
gdb with a generated, versioned Python script rather than building a
tracer, for the reason in case 1 above: `strace` cannot read memory at
the stop, and a process has one tracer, so it cannot be a flag of
`observe trace`. gdb's script API stops at the call, reads the pages
before the call runs and names the stack, which is all the feature
needs. What `damsel` writes is the part no tool has: the saved region
becomes a one-segment ELF64 image at the address it had, so the ELF
loader and every analysis already in the tree read it, and no loader for
raw bytes is added. Tested with gdb 15.1 (Ubuntu 24.04, x86-64); the
command says so when it finds another version. Frida is the second route
named in the plan and is not built.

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

- **Without privilege**: memory map and thread state of any process of
  the same user, running already or not, since both are read from
  `/proc`. For a program that `damsel` starts, also a filtered set of
  system calls, and CPU samples where the system's
  `perf_event_paranoid` setting allows them.
- **With root, or the `CAP_PERFMON` and `CAP_SYS_PTRACE` capabilities**:
  the full system call stream at low overhead, scheduler events and
  page faults. Attaching a tracer to a process that is already running
  belongs here only where the system's Yama `ptrace_scope` setting
  forbids it to an unprivileged user; with the setting at 0 a user may
  attach to their own processes.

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
