# Changelog

GitHub prerelease conventions:
- `nightly` is a mutable private prerelease lane used for continuous internal validation.
- `beta` releases are semver-tagged private prereleases such as `v0.1.0-beta.1`.
- stable releases are tagged `vX.Y.Z`; the `## [X.Y.Z]` section below is their release notes.
- This changelog tracks user-visible changes that should survive beyond a single nightly.

## [Unreleased]

### Changed
- `query --callers-of/--callees-of` and `callgraph --root` find a function
  given by name through the navigation index when it answers, as fast as by
  address (0.3 s to 4 ms on a project with 100,000 functions); the errors
  (unknown, ambiguous, with their suggestions) are unchanged. `summary` already
  did this and is not changed. Effects on the index: with `auto` or
  `require`, a busy or unopenable index is now reported (`store_error`)
  before an unknown or ambiguous name (`function_not_found`,
  `ambiguous_function`), because the index is opened and read first; a
  damaged index is rebuilt and the name looked up once more, as other
  readers do; with `auto`, an unknown name now builds a missing index, as
  any successful query does.
  The JSON of `query` trees and `callgraph` is written as it is produced with
  the same bytes: a 1,000,000-node answer peaks at 80 MB, not 1.8 GB.
  The MCP tool `damsel_query` takes `callees_of`, `depth` (1 to 32) and
  `max_nodes` (1 to 1000000). For depth above 1 it stops the walk at the
  nodes its `max_bytes` can show, so a request for 1,000,000 nodes no longer
  makes the server hold 1 GB; a depth-1 list is not cut, so its
  `omitted_rows` stays exact. A tree over `max_bytes` keeps its first nodes
  level by level (`truncated: true`, `omitted_rows` under `/tree`) instead of
  only its root.

### Fixed
- Web panels use the loader facts of #590 (#564). The overview says
  `PIE executable` for an ELF with `DF_1_PIE` in `DT_FLAGS_1`, a static PIE
  included; it said `shared object or PIE`. The exports route sends
  `versionDefault`, and the page shows `foo@@V2` for a default version and
  `foo@V1` for a hidden one (both showed one `@`); the filter finds
  `foo@@V2`. A `PROGBITS` section of an object file whose offset is past the
  end of the file is `unreadable` in the sections route, not `zero-fill`;
  only `SHT_NOBITS` is zero-fill (`ElfSection::sh_type` is new). A Mach-O
  dylib command whose name offset lies inside the command header is no
  longer dropped silently: the overview sets `librariesTruncated`, and the
  page says `unknown (list incomplete)` for an empty list that is
  incomplete, not `none`. `DF_1_PIE` wins over a SONAME in the file type: a
  PIE with a SONAME is a `PIE executable`, not a `shared object`. The time
  of the sections route for 60,000 sections is tracked in #607.
- The decompiler no longer prints `return;` at every `ret` (DEC-F14). A `ret`
  prints `return <value>;` when the block sets the return register (`x0`/`w0`,
  `rax`/`eax`) since its start or the previous call, `return x0;` / `return rax;`
  after a call (with a marker when the callee has no prototype), and `return;`
  when the block sets nothing (with a marker when the function returns a value
  elsewhere). A `ret` that a branch or call can enter (or any `ret` when an
  indirect branch hides the entries) never prints a constant or a call-result
  claim: it prints `return x0; /* x0 may differ by path */` (`rax` on x86_64)
  when the function writes the register anywhere. A write before an unknown
  instruction or a mid-block entry now carries that marker instead of a bare
  `return;`, an unhandled instruction that writes all of `rax` names `rax` and
  not `eax`, and a call to a function with a 32-bit prototype returns `w0` /
  `eax`. The check for an entry uses the segment starts of the simplifier, so a
  join at an instruction that is folded into a later one (`mov`+`movk`,
  `adrp`+`ldr`) or between a call and the `ret` is marked too, and a block that
  writes the register itself reads `may differ by path`, not `not set in this
  block`. A write in a block that ends in an indirect jump counts as a write
  elsewhere. A call whose
  prototype is not void (or unknown) counts as a write too, so a `ret` after an
  unhandled instruction or a join that follows a call is marked, not a bare
  `return;`.
- A navigation index that opens but has a damaged page or a missing table
  is built again when a read finds it, and the same call reads once more
  from the new index (listings, `explain`, `inspect`, the comments of
  `disasm` and the other readers of the resolver), instead of failing on
  every read until someone ran `damsel index --force` (#580). Where a read
  cannot be repeated (`observe` names, a resolver that is already open),
  the error names the navigation index and `damsel index --force`, and the
  next call builds the index. Marking the index stale deletes only the key
  of the build the reader saw, waits at most half a second for a busy
  index and never removes the file under another process, so a reader does
  not undo an index that another process has just built. A quick check of
  the index that fails to run (for example because the file is busy) is
  not taken for damage. Errors of `project.db` do not carry that hint.
- A command or web UI request that starts while another process builds the
  navigation index waits for that build and answers from the index it
  makes, as `damsel index` does (up to 600 s), instead of failing after
  250 ms with `the navigation index is not ready (Busy)`. Before the readers
  stopped reading the facts this wait ended in a facts read; since then it
  failed ordinary concurrent first use (#593). `DAMSEL_NAV_WAIT_MS` bounds
  the wait in milliseconds, up to 600000; any other value is an error.
- Mach-O load: a skipped lazy bind stream is one `lazy_bind` load diagnostic.
  The loader also added a `stub_helpers` diagnostic about a missing lazy bind
  sequence, a consequence of the first fault. Other faults of the stub helper
  section are still reported (#601).
- Mach-O load: a fault of the indirect symbol table always degrades to an
  `indirect_symbols` load diagnostic. It was a load error when the name of an
  unrelated local symbol could not be read. An unreadable name of a symbol the
  table names is still a load error (#600).
- Mach-O disassembly: the `import` annotation and import reference of a call
  to an imported symbol name the import with the exact name of the call target.
  Imports whose names differ only in case or leading underscores (`_exit_like`,
  `__exit_like`, `_Exit_like`) were all annotated with the first of them. The
  folded name is used only when no import has the exact name (#596).

## [1.0.0] - 2026-12-12

First stable release. damsel analyzes Mach-O (including dyld shared caches)
and ELF64 binaries on arm64, arm64e and x86_64: a CLI, a web interface
(`damsel ui`), an MCP server (`damsel serve`), a decompiler with
address-carrying pseudocode, persistent analysis projects with renames,
comments and undo, and live process observation on Linux
(`damsel observe`). The macOS app in `damsel-app` builds from source.

The workspace is `UNLICENSED`: this release grants no license beyond what
the owner states.

### Known issues

- A listing command (`functions`, `xrefs`, `search`, `strings`) run while
  another process builds a project's navigation index for the first time
  can exit with `the navigation index is not ready (Busy)`. Run it again,
  or set `DAMSEL_NAV_INDEX=off` to read the facts directly. A fix is in
  progress.
- On macOS, two CLI tests can collide on a scratch directory when run in
  parallel (test-only; the tool is not affected).
- The newest macOS app panes (Bytes, Imports, Sections, Inspector data,
  the export sheet) and the dyld shared cache path on a real Apple cache
  have automated tests but have not yet been checked by hand on a Mac.
- The commands that read a file directly (`info`, `sections`, `symbols`,
  `imports`, `relocs`, `dyld`, `slices`, `objc`, plain `disasm`) are
  Mach-O only. For an ELF file, run `damsel analyze` and use the project
  commands.
- The release binary is macOS arm64 only and unsigned unless signing is
  configured. On Linux, build from source with
  `cargo build -p damsel-cli --release --locked`.
- Many command flags have no help text yet.

### Added
- `damsel --version` (and `-V`). Every command and `cache` subcommand has
  a one-line description in `--help`, and a Mach-O-only command given an
  ELF file says to run `damsel analyze` (#588).
- Stable releases: a `vX.Y.Z` tag publishes a release whose notes are this
  changelog's section for that version (#583).
- Decompiler: a direct call prints its arguments. The integer argument
  registers (arm64 `x0`-`x7`, System V x86_64 `rdi`, `rsi`, `rdx`, `rcx`,
  `r8`, `r9`) written in the same block since the previous call give the
  arguments, in order up to the first register not written, marked
  `/* inferred: N args */`; a constant shows as the constant and any other
  value as the register. An import with a prototype in the new table of
  about 60 libc, libSystem and Objective-C runtime functions (`printf`,
  `puts`, `malloc`, `memcpy`, `strlen`, `fopen`, `objc_retain`,
  `pthread_create`, ...; matched by exact C name, imports only) shows
  exactly its fixed arity. A variadic call shows its fixed arguments and the
  extra registers it sets (`/* + N variadic inferred */`); on Apple arm64
  variadic arguments are on the stack, so the call shows the fixed ones and
  `/* variadic args on stack not shown */` (the stores are not tracked, so
  it does not say whether there are any). Registers written in another
  block, or above a point where the code can be entered, are not used.
  Floating-point and stack arguments are not shown. `IrFunction` gains
  `architecture` (recorded by the lifter; stored IR without it reads as
  arm64) and `IrCallTarget::Named` gains `origin` (symbol, Mach-O import,
  ELF import; stored IR without it reads as symbol).
- `decompile` folds the exact prologue and epilogue boilerplate into one
  line under the signature, `// elided: <reasons> (<N> instructions)`: the
  save and restore of callee-saved registers (arm64 `x19` to `x30`; x86_64
  `rbx`, `rbp`, `r12` to `r15`), the `sp` adjustments around them (`stp ...,
  [sp, #-N]!`, `sub sp, sp, #N`, `push`, `pop`, `leave`) and the frame
  pointer setup. A pair folds only when it is exact: the register is not
  read or written before its save, every return restores it from the same
  slot, and nothing else reads or writes that slot (a read through a copy
  of `sp` counts); otherwise the lines stay. The `sp` adjustments fold only
  when every visible line that names `sp` sees the same `sp`; the frame
  pointer setup stays (`fp = (sp + 0x10);`) while a visible line names the
  frame pointer. The rule for the addresses: a folded instruction's address
  is on the fold line (its `source_addresses`, kind `elided`) and in the
  `elided` array with its real mnemonic and a reason (`callee-saved
  register save`, `callee-saved register restore`, `stack frame setup`,
  `stack frame teardown`, `frame pointer setup`), and never on a body line.
  `<N>` counts the instructions the fold line names, which are the `elided`
  entries with those reasons; pointer authentication and other entries
  without a line are in `elided` but not in `<N>`. `--addresses` shows the
  first folded address on the fold line.
- ELF: the PLT entries of a linked x86_64 or aarch64 image are named from
  their imports. Each entry (`.plt`, `.plt.sec`, `.plt.got`) is matched to
  the dynamic relocation (`JUMP_SLOT`, `GLOB_DAT`) of the GOT slot its code
  jumps through, so a call into the PLT carries a stub reference with the
  import's name (no version), and the pseudocode shows `abort()` and
  `printf(...)` instead of `sub_10d0()`. An entry with no matching
  relocation stays unnamed. The undefined symbols of an object file are
  reported as stub references the same way. The scan decodes at most
  `(relocations + 4) * 32` bytes of PLT code (at most 8 MiB, plus 32 bytes of
  overlap per step) once per image, whatever the section headers claim; pointer-authenticated aarch64
  entries are named; the stub kind is non-lazy when the image binds at load (`DT_BIND_NOW`,
  `DF_BIND_NOW`, `DF_1_NOW`); one slot bound twice to one name keeps it. When
  the 8 MiB ceiling will cut the scan, the load records a
  `plt_scan_ceiling` note.
- Decompiler: a direct call to an imported function that never returns
  (`abort`, `exit`, `_exit`, `_Exit`, `quick_exit`, `__stack_chk_fail`,
  `__chk_fail`, `__fortify_fail`, `__longjmp_chk`, `__assert_rtn`,
  `__assert_fail`, `__cxa_throw`, `__cxa_rethrow`, `__cxa_pure_virtual`,
  `_Unwind_Resume`, `objc_terminate`, `objc_exception_throw`,
  `pthread_exit`, `longjmp`, `siglongjmp`, `err`, `errx`, `verr`, `verrx`,
  `swift_unexpectedError`, `std::terminate`) now ends its block, on arm64
  and x86_64. The call still renders, followed by `// does not return`;
  the bytes after it start a block of their own instead of reading as
  running after the call. Only an import counts, matched by exact C name
  (one Mach-O leading underscore removed); a function defined in the image
  or a name the user gave never ends a path. That covers the Mach-O stub
  imports and, with the ELF PLT names (#515), the ELF PLT calls.
- Annotations in bulk. `annotate <project> --at <place> --comment|--tag`
  puts a comment or tag on any address inside the image that the place
  resolver accepts
  (`_main+0x10`, `0x1f04`); `--rename` with `--at` needs the start of a
  function. `annotate --list` takes `--kind` (repeatable), `--value`,
  `--actor` and `--function` (annotations on addresses inside that
  function); with `--list`, `--function` is a filter and was ignored
  before. `--rename-regex PATTERN --to TEMPLATE` renames every function
  whose name matches (the first match is replaced; `$1` and `${name}` work)
  and, like `--import FILE` and the new
  `import-symbols <project> <file> --from csv|idc`, writes nothing unless
  `--apply` is passed. They refuse, before any write, duplicate new names,
  empty names, names with control characters, files over 64 MiB, lines
  over 64 KiB, values over 4096 bytes and more than `--max-changes`
  changes (default 10,000, at most 1,000,000). `--export FILE` (`-` for
  stdout) writes one JSON object per annotation (`address`, `kind`,
  `value`, `actor`, and `source` when the project has several sources);
  `--import` adds what the project lacks and adds nothing the second time.
  Measured on a project of 13,146 functions (x86_64 Linux container,
  debug build): 1,000 renames applied in about 9 s and 10,000 in about
  280 s, because each annotation was a transaction of its own. The bulk
  commands now store all their annotations, of every actor, in one
  transaction through `put_annotations_of_actors`; a write that fails
  stores nothing and says so (`write_failed`: "nothing was written"). On a project of 128,686 functions (debug build), 1,000
  renames took 9.9 s with one write at a time and 3.4 s with the batch;
  10,000 took 6.7 s with the batch.
  A bulk change never gives a name that another function holds, counting
  the functions it leaves as they are; the command is refused with the
  first 20 collisions listed, or with `--skip-duplicates` (`--import`,
  `import-symbols`) the rows that collide are left out and counted. A
  `--to` template that names a group the pattern lacks is refused (write
  `${1}_x`, not `$1_x`). `--at` refuses an address that no section holds,
  and conflicts with `--list`. `--undo` conflicts with `--at`, `--function`,
  `--rename`, `--comment`, `--tag` and `--list`, which it ignored before. An
  `--import` dry run shows `old -> new` for renames (JSON rows carry
  `previous`); of several renames for one address the last counts; a rename
  to the name the function has is already present and not written; a byte
  order mark is accepted; rows at an address no section holds are skipped.
  `--export` writes a temporary file and renames
  it over the target. `import-symbols` says when no line was recognised
  (wrong `--from`). A bulk command counts the functions it leaves out
  because another source has a function at the same address.
  `search --regex` and the name filters (`--name --regex`) of `functions`,
  `strings` and `symbols` escape control characters in the text error of a
  bad pattern.
- The terminal navigator has a session state and an update function (no
  command uses them yet).
- `damsel_project::put_annotations` writes many annotations of one actor in
  one transaction (all or none), with the same facts, audit events,
  retirements and navigation index as the same annotations written one by
  one; the index is patched once per batch. Replacing a rename no longer
  reads every annotation event of the project: the audit log gains a
  `subject` column and an index on `(kind, subject)` (project schema
  version 3; existing projects are migrated on open, and older builds
  refuse a migrated project). The same upgrade adds a partial index on
  the annotation facts, so `list_annotations` (and so `annotate --list`)
  finds them by that index and its cost no longer grows with the number of
  other facts. After the upgrade the navigation index of each project is
  rebuilt once, on its next use. A project whose file is read-only has to
  be opened once with write access to be upgraded; the error says so.
- `damsel disasm <project>` lists a function (`--function <place>`) or
  instructions from an address (`--at <place> --count N`) of a project,
  on Mach-O and on ELF (x86_64, arm64). A renamed function shows its new
  name as the label and as the target of calls and branches; a comment
  on an address is printed before its instruction and is `comment` in
  the JSON rows, with `label`. `--no-annotations` gives the plain
  listing. `disasm <file>` is unchanged. `--at` without `--count` lists
  to the end of the function that holds the place, else 256
  instructions, and says why it stopped (a last `; stopped ...` line;
  `stopped` in JSON); `--count` takes 1 to 1000000. On x86_64 the
  encoding column and the JSON `bytes` give the instruction's bytes.
  `explain` shows renamed names, and refuses an address that is not the
  start of an instruction.
- `damsel hexdump <project> <place> [--len N]`: rows of 16 bytes (address,
  hex, text) read through the target's sections or segments; `--len`
  defaults to 256 and is at most 65,536; a run past the end of its
  section is cut and marked as truncated; an address that is not mapped
  is `address_not_mapped`.
- `damsel explain <project> <place>`: one instruction in parts: bytes,
  operands with their parts, the class where the decoder gives one
  (call, branch, conditional branch, return), the target of a call, a
  branch or a PC-relative reference with the name there, the function
  and offset, and the references from and to the address that the
  project records.
- Call graph views. `query --callers-of F --depth N` lists the callers
  of the callers to N levels (1 to 32), and the new
  `query --callees-of F [--depth N]` goes downwards, as an indented tree
  (JSON: a `tree` beside the direct `callers`/`callees`). A function
  seen before is a leaf marked `repeated` and is not expanded twice, and
  an answer holds at most `--max-nodes` functions, the root included
  (at most 1,000,000), and says when it was cut. The default bound is
  10,000 above depth 1 and in `callgraph`; at depth 1 of `query` there
  is no default bound, so every direct caller or callee is listed unless
  `--max-nodes` is passed. Without `--depth`, `--callers-of` prints what
  it printed before. The new
  `damsel callgraph <project> --root F [--depth N] [--direction
  callees|callers] [--max-nodes N] [--dot]` prints the neighbourhood as
  `caller -> callee` edges, as `nodes` and `edges` in JSON, or as a
  Graphviz digraph with escaped names. `summary` lists the callers of
  the function (a `callers` array in JSON; at most 9,999 of them, then
  a marker row and `callers_truncated`). These read the navigation
  index when it is usable and the stored facts otherwise, with the same
  output (`DAMSEL_NAV_INDEX`: `query --callers-of` and `summary` now
  follow it too, so a value that is not `auto`, `off` or `require` is
  an error there); `query --callers-of` no longer loads every call edge
  of the project when the index answers. `summary --markdown` is
  unchanged and does not read the index.
- `damsel_recon_catalog::bounds` holds `Limits`, `Stop` and `Usage`, which
  the Itanium and the Swift name readers now share. `itanium::Limits` and
  `swift_reader::Limits` are the same type, and so are the two `Stop`s;
  every existing path still compiles. `itanium::demangle_with_usage`
  reports the steps and the bytes written by one call. No readable name
  and no default limit changes.
- Itanium C++ names (`_Z…`, and `__Z…` on Mach-O) are shown in their
  readable form in the `functions` table and as `display_name` in the
  JSON of `functions`, `search` and `symbols`, as Swift names are. A
  search matches the readable or the raw form. `--raw-names` keeps the
  raw output byte for byte. A name the demangler does not read, or one
  over 4096 bytes, keeps its raw name. `inspect` shows the readable form
  of a C++ function name too: a `readable:` line in the text output, and
  `display_name` in the JSON.
- The navigation index stores the readable form of C++ names, made when
  the index is built (`index`, the rebuild after `analyze`, and the
  listings, `callgraph` and `observe` when they build it). `search` matches
  and shows the stored form and makes no C++ name readable per search, so
  a default `search` costs about what `--raw-names` costs and a query with
  no match pays nothing for readable names. An index built before this
  change, or by another version of the C++ reader, is built again by the
  next command that builds one; the commands that only read it (`resolve`,
  `at`, `inspect`, `hexdump`, `explain`, `disasm` on a project) leave it as
  it is. The output of every listing is unchanged.
- One index build, and one listing command, spend a bounded amount on
  readable C++ names in all: 1 MiB of text and 1,048,576 steps, plus 1,536
  bytes and 1,024 steps for every C++ name offered so far. A system LLVM
  library of 49,626 names needs 6.3 MB and 3.6 million steps, so real
  binaries stay far below it. Past the budget the remaining names have no
  readable form (they are shown and found raw), the command still
  succeeds, and it prints one line on stderr saying so. The index marks
  each such name, so a later search that shows one of them prints the same
  line once. The same budget applies to the listings with
  `DAMSEL_NAV_INDEX=off`.
- Pseudocode prints an Objective-C message send in bracket form:
  `[x0 title];`, `[x0 setName:x2 age:x3]; /* arguments as integer
  registers */`. It used to print the stub name with two fixed
  registers (`objc:_objc_msgSend$title(x0, x1);`). The receiver is `x0`
  and each colon of the selector takes the next integer register from
  `x2`; a floating-point or struct argument is passed elsewhere, so a
  send with arguments carries that comment. arm64 selector stubs only.
- Pseudocode lines name the instructions they come from. A statement
  line lists the address of its instruction (`source_addresses` used to
  hold the block start); a `goto`, `if`, `return` or `trap` line lists the
  instruction that ends its block; in an if/else, `} else {` and `}` list
  the jumps that close the two arms; `do {` lists the branch of its
  `} while`. Every instruction of a function is on a line or in `elided`.
  Each line has an `id` (`<entry>.<first address>.<kind>.<n>`, for example
  `2012d0.2012d4.stmt.0`; `<entry>.end` for the closing brace), a `kind`
  and `block_address`, the start of its block. They are the same on every
  render of the same bytes, and ids are unique within the function. The
  web route sends `id` and `block` for each line, and the pseudocode pane
  marks the lines that stand for the selected instruction and the other
  lines of its block. The IR records the site of every statement and of
  every block end; IR stored before this change reads with the block start
  in their place. Pseudocode text is unchanged except in one case: an
  arm64 instruction with no modelled effect (an SME `mov` or `ldr` that
  writes a tile and not a register) is now listed as elided, with the
  reason `no modelled effect`, where it used to leave no trace; when it
  was alone in a trailing block, that block, which used to be dropped, now
  shows, so a `goto sub_<address>` can become `goto L_<address>` with its
  label, or a loop can show as `do { } while`.
- Readable Swift names in pseudocode: a call to a Swift function,
  method, getter, setter or initializer prints its demangled name
  (`Swift.print();`, `Swift.Array.count.getter();`, `main.Foo.init();`),
  and so does the `fn` header line. JSON keeps the mangled name in
  `name`. Names that are not a plain declaration in Swift's own reading
  (thunks, specializations, value operations, metadata, closures, local
  functions, members of extensions in another module) stay mangled.
- ELF function recovery from the entry point: the entry point of an
  ELF file is a function seed (`entry_point`) when no symbol or
  `.eh_frame` entry names it, and the target of a direct call from a
  recovered function is a function seed (`call_target`) when nothing
  else covers it. A program with no symbol table and no `.eh_frame`,
  with or without section headers, now gets functions and bounds.
- Pseudocode labels: a `goto` that stays inside the function reads
  `goto L_<address>;` and the listing has one `L_<address>:` line where
  that block starts. A `goto` that still reads `sub_<address>` goes to
  an address that is not the start of a block in the listing: out of
  the function, or into the middle of one of its blocks.
- A project records which bytes it was made from: `analyze` of an ELF
  file or a Mach-O file stores `sha256:<hex>` in the source's
  `content_hash` (the whole ELF file; the analyzed slice of a Mach-O
  file, which is the whole file when it is thin). It shows in
  canonical exports (`project export`).
  `damsel_elf::elf_content_identity` and
  `damsel_macho::macho_content_identity` compute the same string for a
  loaded image, so a reader can check a file against a project. Stores
  made earlier have no identity and count as unknown.
- Live observation, first commands (Linux): `damsel observe snapshot <pid>`
  lists the modules, threads and memory of a running process and places
  every waiting thread in a module and a function, named by the project
  beside the module (`<file>.damsel`, or `--project`) and otherwise by the
  file's ELF symbols. A file that was deleted or replaced on disk is
  reported and nothing is placed in it; a module file over 1 GiB (or past
  4 GiB for one snapshot) is reported as over the limit and not read,
  and the symbol tables kept for one snapshot stay within 1 GiB, the
  function names shown within 64 MiB.
  `damsel observe check` reports the tracing tools on `PATH`, the kernel
  settings that limit an unprivileged user, and what they allow; inside a
  user namespace it counts capabilities for that namespace only.
- Live observation over time (Linux): `damsel observe trace -- PROGRAM`
  runs a program under `strace` (`--import PATH` reads saved logs) and
  shows what it did in the terms of the static analysis: every stack
  frame placed at a static address and named by the project or the
  file's ELF symbols, the files opened and network endpoints, and the
  memory changes replayed, with an alarm when memory the program wrote
  is made executable (`writable_to_executable`), naming the function
  that made the call. The traced program and its logs are treated as
  hostile: what is read and replayed is bounded (256 MiB of logs, up to
  about 2.1 GiB of memory for a trace at every limit, besides the names
  of its functions and the symbol indexes of its files) and a note says when a bound was met; files are
  taken by the path strace printed and marked `identity: unverified`;
  `--help` lists what raises no alarm.
- MCP server-side caches (stores, project images, shared-cache sessions)
  and in-process `damsel_decompile` that resolves project names — renames
  included — to addresses; repeated agent decompiles on a cache project
  drop from one projection each (~20s) to a cached lift.
- User annotations: `damsel annotate` adds renames/comments/tags as
  `user_asserted` facts with a full audit trail (`--list`, `--undo`,
  `DAMSEL_ACTOR` attribution). Renames immediately override function names
  in `functions`, `search`, and canonical exports; renames are
  replace-semantics so the read model stays deterministic. MCP gained
  `damsel_annotate` and `damsel_annotate_undo` (11 tools total).
- Shared-cache project ingest: `damsel analyze <cache> --image <selector>`
  registers a projected dyld shared-cache image as a
  `shared_cache_projected_image` source in the `cache_vmaddr` space and
  writes a `target.json` descriptor, so `decompile`, string values, and
  other byte-reading commands re-project the exact image without
  extraction.
- MCP `damsel_analyze` accepts an optional `image` selector for
  shared-cache targets.
- Cross-platform analysis: ELF64 loading (Linux) alongside Mach-O (macOS).
- x86_64 disassembly and analysis with a shared pipeline for both ISAs.
- Project database (`damsel-project`): SQLite-backed analysis persistence
  with byte-deterministic canonical exports.
- Whole-image function recovery with provenance-ranked seeds and bounds.
- Cross-reference index queryable from both directions (`xrefs --to/--from`).
- String inventory with xref joins and classification heuristics.
- Unified search across functions, symbols, imports, and strings.
- Decompiler pipeline: D0 summaries, D1 IR (arm64+x86_64), D2 SSA,
  D3 stack frames, D4 structuring (diamonds, loops), D5 pseudocode.
- `damsel summary` and `damsel decompile` commands with Markdown export.
- Binary recon triage: entropy profiles, packer signatures, anti-analysis
  indicators, CFG-flattening detection, opaque-predicate detection.
- Binary diffing with function-level matching (symbol + address strategies).
- Batch analysis with JSONL output and per-target typed failures.
- MCP server (`damsel serve`) with 7 typed tools for AI agents.
- Web UI project functions panel and pseudocode viewer.
- Evidence packaging (`bin/elf-evidence-package.sh`) with self-verification.
- Function recovery audit gate (`bin/function-recovery-audit.sh`).
- Versioned symbols (.gnu.version) on both section-ful and segment-only paths.
- Dynamic relocations (PLT/GOT) as typed binding facts.
- Segment-only PT_DYNAMIC walker for hard-stripped ELF binaries.
- Build-id resolution on both parsing paths.
- ARM64 semantics module shared between the engine and the decompiler.
- ABI type seeds (arm64 AAPCS64 + x86_64 SysV argument/return roles).
- Cross-block phi-SSA register merging.
- Stack-frame recovery (frame size, saved registers, local slots).
- Indexed-memory modeling (base + index * scale + displacement).
- Segment-register TLS access (fs:/gs:).
- Memory-destination arithmetic as read-modify-write.
- xchg, imul, movzx/movsx, cdq, leave, movs, stos instruction modeling.
- GitHub release pipeline with nightly and beta channels.
- Release validation, packaging, checksum, and notes-generation helpers.
- Disassembler validation harnesses for LLVM fixture comparison and local
  real-cache smoke coverage.
- One-command disassembler v2 alpha validation sweep for local operators.
- The alpha validator can write a real-cache evidence archive with
  `--real-cache-archive`.
- Manual GitHub-hosted macOS real-cache evidence collection workflow for
  producing downloadable beta evidence archives.
- Manual Blacksmith macOS real-cache evidence workflow for independent hosted
  Apple Silicon macOS 15/26 evidence collection.
- Public-beta evidence package auditing is integrated into the alpha validation
  sweep via repeatable `--beta-evidence` inputs.
- Portable self-test for the disassembler v2 alpha validation sweep.
- Machine-readable JSON Lines reporting for real-cache smoke evidence.
- Real-cache evidence audit helper for public-beta breadth checks.
- Evidence packaging and verification helper for moving real-cache smoke reports
  between hosts.
- Evidence packages now self-verify after creation and can emit a transfer
  archive with `--archive`.
- Real-cache evidence verification and audit accept verified package archives,
  package directories, raw JSONL reports, and downloaded GitHub artifact zip
  wrappers.
- Portable self-tests for the real-cache evidence packaging and audit gates.

### Changed
- A Mach-O file with a malformed optional dyld table now loads. The bind
  and lazy bind streams, the export trie, the chained fixups, the indirect
  symbol table and the stub helpers are skipped when they cannot be read,
  and the image lists what was skipped and why in `diagnostics()` (a
  `LoadDiagnostic` with a table and a message). Before, the whole load
  failed. Malformed headers, load commands, segments and symbol tables are
  still load errors. `info` prints a `diagnostics:` section when there is
  one and has an always-present `diagnostics` array in its JSON. Every other
  command that loads a file prints `warning: <table>: <message>` on stderr;
  with `--format json` stderr stays one JSON value instead: the diagnostics
  are in a `diagnostics` array of the error envelope when the command fails,
  and in a `load_diagnostics` envelope when it succeeds. `batch` adds a
  `diagnostics` array to the result line of a target that skipped a table.
  A fault in the imports of the symbol table (the undefined range of the
  dysymtab or a library ordinal) is its own table, `imports`. The web UI
  server still does not report them. The `peek` string reader no longer
  refuses a file for these tables.
- A `nundefsym` or `nindirectsyms` far past the symbol table no longer keeps
  the Mach-O loader busy: the walk ends at the end of the symbol table.
- The server builds the lookup tables of a Mach-O image (its symbols,
  imports and stubs) once for each image it holds, on the first request
  that disassembles a function, and not on every request. The tables are
  counted with the image against the cache's byte bound, and are dropped
  with it. A request on a function of a synthetic 79 MB arm64 image of one
  million symbols went from about 1 s to about 1.3 ms for the pseudocode and
  the control-flow graph of a project function, and from 0.3 to 1 s to
  about 1 ms or less for an uploaded image's disassembly, decompilation
  and control-flow graph (median of five requests after the first). The
  first request on an image pays for the tables, about 0.1 s here. The
  tables of that image take about 32 MB. No response changes.
- Pseudocode shows the value, not the machine's steps. Within a run of
  instructions that no branch enters (the lifted blocks are cut at
  branches, not at the places a branch goes to, so a branch target can
  lie inside one), an expression of constants is folded, a register that
  holds a constant (or a copy of another register) reads as that value,
  and an assignment that the same run overwrites before anything reads
  it is left out. Every place a branch of the function enters starts a
  new run with nothing known; in a function with an indirect branch
  (`br`, a jump through a register or memory, a jump table) any
  instruction may be entered, so only the statements of one instruction
  are folded together. `x9 = 0x100004000;` then `x9 = (x9 + 0x48);` is
  one line, `x9 = 0x100004048;`, whose `source_addresses` list both
  instructions; a line that took the value of an instruction without a
  line of its own names that instruction too, and its `id` is made from
  the first of the addresses, as for any line. The text of many lines
  therefore changes (a constant address in a load or store, `wzr` and
  `xzr` read as `0x0`, a `movz` and `movk` sequence as one constant), in
  every consumer of the pseudocode: `decompile` (also `--all`), the
  compare and the UI. A call, an unlifted instruction and a write of 16
  or 8 bits end what is known about the registers they may change; the
  flags statements, the conditions of `if` and `while`, loads and calls
  are not rewritten or moved; a register that a type binding names is
  not replaced in an address, and no constant or copy is put into the
  operands of `asr` and `sdiv`, or into the register that a shift reads
  its width from. Only the pseudocode lines come from the simplified
  blocks: the lifted IR is what SSA, taint, trace, summary, the
  control-flow views and the structure passes read.
- `emulate` and `trace` model register aliasing and width: a write of
  `w0` or `eax` clears the upper half of `x0` or `rax`, a write of `ax`,
  `al` or `ah` keeps the rest, a result is cut to the width of its
  destination, a `w` write is seen through `x` and the reverse, and
  `xzr` and `wzr` read as zero; before, each name was a register of its
  own. A run that used to stop on "uninitialized register" because only
  the other name of the register was set now goes further, and a
  trace step lists each name that holds the written register (for
  example `w0=0x500, x0=0x100000500`).
- A shift of a 32-bit register (arm64 `lsl`/`lsr` by a register on a `w`
  register) takes its count modulo 32, in the emulator and in the
  pseudocode, as the machine does; it took it modulo 64 before.
- x86_64 `lea` with a 32-bit address size (the 0x67 prefix) is shown as an
  unlifted instruction: the 64-bit sum was not what the machine computes.
- `query --callers-of` prints function names for a line of text, as the
  other listings do: a control or invisible character or a backslash in
  a name is written as an escape (JSON keeps the name as it is).
- The summary of one function (`damsel summary`, the server's summary
  routes and the MCP summary tool) is read from the navigation index
  when the project has a fresh one and a single source, instead of from
  every fact of the project. The report is the same; without a fresh
  index it is read from the facts as before.
- `search` and `strings` read only the part of the target file they
  use: nothing when no string value is printed, the load commands or the
  program headers and the bytes of the printed strings otherwise. On a
  124 MB ELF library a selective `search` went from about 155 ms to
  10 ms. One visible difference: for an ELF file whose section table
  cannot be read any more (changed or cut after analysis), `strings`
  now prints the values it finds through the program headers, where it
  printed rows without values before.
- The Swift name reader (`swift_reader`) spends one step budget per call:
  the parse and every print of `read` or `read_both` share
  `Limits::steps`, which used to be given to each of the three phases
  anew, so one `read_both` could spend three times the limit. The new
  `read_with_usage` and `read_both_with_usage` return the steps and the
  output bytes a call used, on success and on a stop, so a caller that
  reads many names can keep a running total. No reading changes: the
  corpus needs at most 628 steps for both styles, against a limit of
  400,000.
- `damsel decompile --all` follows `--format`: the default text format
  prints pseudocode, and JSON lines need `--format json` (before, stdout
  was always JSON lines). It covers functions without a name and ELF
  projects, fails when the target cannot be loaded, names `--out` files
  `<addr>_<name>.pseudo`, and adds a `stats` object to each JSON record.
- Analysis writes are batched into one SQLite transaction per run instead
  of one autocommit per fact (real macOS Foundation ingest: 16.3s → 1.4s).
- Xref and recovery passes decode merged ≤256 KiB windows and reuse a
  prebuilt annotation index instead of rebuilding symbol/stub/binding
  lookups per function window (real Foundation analyze: >15 min → 21s).
- Release/operator documentation was added at the repo root.
- Real shared-cache smoke validation now samples multiple projected images per
  unique cache UUID instead of only the first image.
- Readable Swift names are now read by a bounded reader written in safe
  Rust (`damsel_recon_catalog::swift_reader`), a port of the Swift
  project's own demangler. It replaces the C++ demangler of the
  `symbolic-demangle` crate, which a crafted name could stop the whole
  process with (an assertion or an `abort()` that no build flag
  removes). Its readings, in the short form and the full form, are
  compared with the Swift demangler snapshot it was ported from
  (`symbolic-demangle` 12.18.3), not with newer Swift versions. Where
  that snapshot is known to print a wrong reading (an unmangled suffix
  after function attributes)
  the reader gives no reading, and it gives no reading for a name it
  does not carry. Time, stack, memory and output are bounded per name: a
  name over 4,096 bytes (a name inside another one too), the text of one
  node over 4,096 bytes, nesting over 64 levels, more than 400,000 steps
  or a reading of 4,096 bytes or more ends in a stop (`Malformed`,
  `Unsupported`, `Steps`, `Depth`, `Output`) and not in a crash. It runs
  on a 256 KB thread stack. `symbolic-common` and `symbolic-demangle` are
  no longer dependencies. A name that used to stop the process is read
  or has no reading. A mangling in the old `_T0` spelling inside a
  specialization is `Unsupported`.
- The Swift name reader reads a function type that has `async`, `throws`,
  `@Sendable` or an isolation attribute next to a `sending` result
  (`() async throws -> sending Swift.Int`), which it gave no reading for.
  It takes the function-type annotations in the order the parser adds
  them, as newer Swift does, and prints `@Sendable` or the isolation
  before the parameters, then `async`, `throws`, ` -> ` and `sending`.
  A function type with two isolation attributes at once still has no
  reading, and one with an isolation attribute and a `sending` result
  reads only when the mangled name puts the `sending` result first;
  the order current Swift writes is not read yet. `swift::VERSION` is
  2 (#407).

### Fixed
- Loader gaps (#564, #590). The ELF loader looks an address up in its load table
  by search, not by scan: reading every section of an object file with
  65,000 sections by address took 19 s in a debug build. A file whose
  `e_phnum` is `PN_XNUM` (0xffff, the count in `sh_info` of section 0) has
  an address map from the same program header table as its segment list; it
  was empty. `DT_FLAGS_1` is read into `ElfDynamicEntry::Flags` (`NOW PIE`),
  and `ElfSymbol::version_default` tells `foo@@V2` from `foo@V1`. The Mach-O
  loader places each section against an index of the segments: opening a
  file with 60,000 segments took 78 s in a debug build and now takes under
  a second. The web panels do not use the new ELF facts yet. An ELF file
  without section headers is now refused as malformed when its `e_phentsize`
  is not 56; it used to load with a 56-byte stride (the same file with
  section headers was already refused).
- Commands and web UI routes no longer answer from a scan of the project
  facts when the navigation index (`nav.db`) is missing, stale or damaged.
  They build the index first and answer from it, or fail with an error
  that names the index (the web UI answers 503 `index_busy` while another
  process builds it). The scan could give other answers than the index
  (a call graph `fn=` name held only by a second source was not found,
  cross-references were listed twice, a string at an address was the
  other source's) and used about 2.5 GB instead of 0.7 GB on a large
  project. `DAMSEL_NAV_INDEX=auto` (the default) no longer falls back to
  the facts. `DAMSEL_NAV_INDEX=off` reads the facts, and only the listings,
  the call graph, `resolve`, `at`, `inspect`, `explain` and `summary`
  honour it; `decompile`, `hexdump`, `disasm`, `annotate` and the web UI
  never read the facts when the index is unusable and do not take `off`.

- Mach-O stubs and indirect-symbol bindings keep the exact name of their
  symbol when several imports of one library fold to the same name (`_exit`,
  `__exit`, `_Exit`, or `_F9` and `__f9` from dynamic lookup). They took the
  name of the first of them, so `decompile` showed one callee for different
  functions; the import rows were right (#586).
- Every command that builds or reads the navigation index now checks, before
  it returns, that the project store it read is still there. A project that
  is deleted (or emptied) while a command runs makes the command fail with
  `project_not_found` and leaves no `nav.db` behind, instead of exiting 0 with
  an index for a project that no longer exists (#398). The project store is
  opened without creating it, and a path that is not a plain file (a `file:`
  name, a trailing slash, a directory) is refused (#399). A refresh also
  takes the transient `nav.db-shm` sizes SQLite itself leaves (3 bytes, or a
  multiple of 4096), and `StoreError::ProjectNotFound` now displays its
  message as it is.
- Mach-O: an image whose undefined symbols use the special two-level
  library ordinals (`-undefined dynamic_lookup`, a bundle linked with
  `-bundle_loader`, or ordinal 0) now loads. Its imports name the library
  `flat-lookup`, `main-executable` or `self`, the same names the bind
  streams use, instead of failing the load with `import table parse error`
  (#535).
- Mach-O: an image with classic binds and special library ordinals, in
  which one symbol is both called and has its address stored in data, now
  loads without an `indirect_symbols` diagnostic and keeps its stub names.
  The symbol-table readers also agree that ordinal 0xfe names the 254th
  library when that many are linked, unless the bind rows and chained
  imports of the symbol name dynamic lookup. A flat-namespace image with
  two slots per symbol now loads too, where it was rejected as ambiguous
  (#550).
- Mach-O: an import of an image with chained fixups from linked
  libraries 128 to 240 is named after the library, not `ordinal(-N)` or
  `weak-lookup`; only the values above 0xf0 are special ordinals, as in
  dyld (#551).
- Undoing a rename of a C++ function, or renaming a function to a C++
  name, keeps the navigation index fresh with the readable name. Before,
  it left the index stale, and the web UI and single-function lookups
  read the whole project on every request until the next index build
  (on a large binary, a UI search went from 4 ms to 0.4 s).
- Lifting arm64 or x86_64 code that ends at the top of the address space
  (the last instruction ends at 2^64) no longer panics in a debug build
  or wraps to address 0 in a release build. The last block ends there
  and a conditional branch with no address after it is shown as unknown.
- The decompiler's emulator no longer panics (debug build) or wraps
  without notice (release build) on a multi-byte load or store within a
  few bytes of the top of the address space. An access whose bytes would
  run past the top is refused, not continued at address 0: a store
  writes nothing, and the run ends as unsupported.
- `damsel identify` and `damsel corpus-export` on arm64: an indirect
  call (`blr` and its authenticated forms) counts as a call, and a
  constant built with `mov`/`movk` pieces counts as the one value it
  builds (`0xdeadbeef`, where it gave `0xbeef` and `0xdead`). `mov w0,
  #-1` gives `0xffffffff`; it gave 1. A corpus exported from an arm64
  file before this change should be exported again.
- `damsel identify` and `damsel corpus-export` fingerprint the functions
  of an arm64 ELF from arm64 instructions. They decoded every ELF
  function as x86_64, so the instruction count, call count and
  constants of an arm64 function were noise.
- ELF object files (ET_REL, the output of `cc -c`, not linked) give a
  usable project: every defined function is a function, and its code
  lists, decompiles and serves. The loader lays the allocated sections
  out as a linker would: one after another in section header order,
  each aligned to its `sh_addralign`, from 0x1000 (a `.bss` gets
  addresses and no bytes; a section that is not allocated keeps address
  0). A defined symbol is at its section's address plus its value. Each
  undefined symbol that a relocation names gets an 8-byte slot after the
  last section (from the next multiple of 16) and is an import
  (`dylib=<external>|...|address=<slot>`); a common symbol gets a slot
  of its size. The call, branch and PC-relative relocations
  (`R_X86_64_PC32`, `R_X86_64_PLT32`, `R_AARCH64_PREL32`,
  `R_AARCH64_CALL26`, `R_AARCH64_JUMP26`, `R_AARCH64_CONDBR19`,
  `R_AARCH64_TSTBR14`) are applied to the bytes the analysis reads, so a
  call goes to its callee or to its external slot and `.eh_frame`
  describes the real functions; the file on disk and its content hash
  are unchanged. Other relocations leave their placeholder field, and
  an instruction that holds one has no call, branch or data reference
  (a load problem `relocations_unapplied|count=<n>` says how many): a
  call there names no callee, never the instruction its placeholder
  points at, and the pseudocode (x86_64 and arm64) prints the
  instruction as `/* unknown: <mnemonic> */` and no value read from the
  placeholder (the instruction carries a `relocation` annotation of kind
  `unapplied`). An absolute symbol has no place in the layout (address
  0 in the symbol list): it is no function, no label and no call
  target. A file with more relocation entries than its size holds
  (`relocations_over_budget|budget_entries=<n>`) or with two
  laid-out sections over the same file bytes
  (`object_sections_share_bytes`) has no relocation applied, and every
  instruction of it counts as holding a placeholder.
  `analyze` prints `(ELF, object file)` for one.
- ELF pseudocode (`decompile`, `decompile --all`, the server's
  decompile route) names a callee that is a function symbol of the file
  or an object file's external, as `f();`, where it printed
  `sub_<address>();`. `decompile` of a function of an arm64 ELF lifts
  arm64 code; it lifted the bytes as x86_64.
- Readable Swift names (the `swift` command, the `functions` listing)
  are now read by the Swift project's own demangler (vendored by the
  `symbolic-demangle` crate) and no longer name a different entity. The
  in-tree reader misread word substitutions (`appendInterpolation` as
  `append`), nested types, extensions, local functions, operators,
  metadata and value witnesses (read as the type itself) and private
  declarations. A plain declaration still reads `Module.Type.member`
  (`Swift.Array.count.getter`, `main.Foo.init`, generic functions end
  in `<A>`), but only when Swift's full reading starts with that
  module; anything else reads as Swift prints it
  (`type metadata for Rect`, `default argument 1 of print`,
  `closure #1 in foo`, `merged main.foo() -> ()`,
  `(extension in MyApp):__C.UIView.shake() -> ()`). A name the
  demangler cannot read stays mangled.
- Mach-O loader: a section whose segment holds no file bytes has no
  file data. A dSYM keeps the program's `__TEXT` and `__DATA` section
  headers with offset 0, so those sections read the dSYM's own header
  and load commands as their contents, and `__text` counted as code.
- Mach-O string pass: a string it does not keep (an empty string, one
  with a newline or tab, one that is not ASCII) no longer ends the
  section; the strings after it are harvested. Before, everything after
  the first such string in `__cstring` (or `__ustring`) was missing
  from `strings`, the strings route and the navigation index. A last
  string with no terminator before the section end is left out; it was
  stored cut short.
- ELF loader: the strings copied out of a file (symbol names with
  their versions, relocation names, dynamic strings, section names) are
  each bounded by twice the file size, and the reading to find their
  ends by eight times. A small file whose entries all name one long
  string no longer costs gigabytes; what is past the bound is left out
  and counted in a load problem such as `symbol_names_over_budget`.
- Pseudocode rendering time now grows about linearly with the number
  of basic blocks. A function of 32,000 one-instruction blocks renders
  in under 0.1 s where it took 3 to 5 s; the text is unchanged.
- Pseudocode names an argument register `argN` only while it still
  holds the incoming argument. After a write to it, or after a call,
  it is printed under its machine name (`x0`, `rdi`), so a value
  computed in the function no longer reads as a parameter.
- Pseudocode bit tests print the mask as a constant
  (`(x0 & 0x10000000000) == 0`); `1 << 40` and `1 << 31` shift an `int`
  too far when read as C.
- Pseudocode loops: a block that loops on itself is printed as
  `do {` ... `} while (cond);` with the opening line (it was missing),
  the body indented, and the register test of a compare-and-branch as
  the condition (it read `flags:compare-branch`). A loop that is
  entered by a jump is a do-while too, with its label before the `do`.
  A forward jump to a loop is no longer marked `/* loop back */`.
- Pseudocode if/else on a compare-and-branch (arm64 `cbz`, `cbnz`,
  `tbz`, `tbnz`; x86_64 `jrcxz`, `jecxz`, `loop`, and `dec` followed by
  `jne`): the condition shows the register test (`w0 == 0`,
  `(w0 & 0x8) != 0`, `rcx == 0`); it read `flags:compare-branch`.
- Pseudocode if/else: the statements of the block that holds the
  condition are printed before the `if`, in the order the code runs
  (they were printed after the closing brace). When the two arms meet
  at a block that is not the next one in the listing, a `goto` to that
  block follows the if/else.
- Pseudocode: a conditional branch whose two targets are the same
  block is no longer printed as an if/else with two `else` parts; the
  block is printed once.
- Mach-O indirect-symbol attribution now treats library ordinals as one-based,
  handles self-prefixed library lists, and tolerates duplicate same-dylib import
  rows in projected dyld-cache images.
- Strings with a newline, a tab or non-ASCII UTF-8 text (format
  strings, messages such as `usage: %s\n` or `café ouvert`) are now
  listed for Mach-O and ELF files; they were dropped as not printable.
  Text output of `strings` and `search` escapes `\n`, `\t`, `\r` and
  backslash, so each string stays on one line, and line and paragraph
  separators, bidirectional controls and zero-width characters are
  written as `\u{202e}`-style escapes so a row shows what the bytes
  are; JSON keeps the raw value. Control bytes and invalid UTF-8 are
  still rejected, and a string of whitespace only is no longer listed.
  The minimum length counts characters in ELF files too, as in Mach-O,
  and the length of a UTF-16 string is in 16-bit units.
- Loading a Mach-O file whose dyld info (`LC_DYLD_INFO`,
  `LC_DYLD_INFO_ONLY`) is malformed no longer panics or runs for a very
  long time or with a lot of memory. The loader checks the bind, lazy
  bind and export ranges against the file (a range of size 0 is not
  read, whatever its offset) and returns an error that names the range.
  It reads the bind and lazy bind streams itself and returns an error
  for a bind that names a library or segment the file does not have, for
  a slot outside its segment, for an operand past the end of the
  stream, for more binds than the file has pointer-sized slots for
  (never more than 1,048,576), and for more names than 32 MiB or four
  times the size of the file, whichever is larger. A
  library ordinal keeps its full value, and the special ordinals (self, main
  executable, flat lookup, weak lookup) name what they stand for, as in
  chained fixups. Threaded binds (`BIND_OPCODE_THREADED`, older arm64e
  files) list their symbol names as imports without a slot address; the
  chains that give them slots are not walked. Imports of well-formed
  files are unchanged (#436).
- Loading a Mach-O file whose export trie is malformed no longer aborts
  the process (a trie in which an edge leads back to a node on its own
  path made the parsing dependency recurse until the stack overflowed)
  or panics (a re-export that names a library past the list). The
  loader reads the trie itself, inside the export range, with no
  recursion, and returns an error for a node reached twice, a path of
  more than 4,096 nodes, an edge or terminal information outside the
  range, a label or re-export name that is not terminated or not UTF-8,
  a re-export library ordinal past the library list, and names of the
  exports that together are longer than 32 MiB or four times the size of
  the file, whichever is larger. Unknown flag bits are kept, as before.
  The exports of well-formed files are unchanged (#448).
- Pseudocode no longer folds a value into an instruction that a direct
  call of the same function goes to (arm64 `bl`, x86_64 `call`): the code
  there runs with the registers as the caller left them, so it starts a
  new run with nothing known, as a branch target does. At 0x1000,
  `bl 0x1008; mov w0, #5; add w1, w0, #1` showed `w1 = 0x6;` for the
  `add`; it shows `w1 = (w0 + 0x1);`. A call through a register or
  memory is still taken to go to another function (#469).
- x86_64 code in the upper half of the address space (a kernel image at
  0xffffffff81000000, for example) keeps the target of each direct
  `call`, `jmp` and conditional jump: the call names its callee, the
  branch ends its block with its target, and the operand is shown as a
  label, as on arm64. The decoder dropped every target at or above
  0x8000000000000000, so such a call was an unlifted instruction and such
  a branch an unknown terminator (#475).

## Beta and Nightly Notes Policy

- Beta releases should summarize user-visible behavior changes since the previous beta.
- Nightly releases are intentionally mutable and should point readers back to the current commit SHA and this changelog.
- Stable version sections sit below `Unreleased`; a stable tag publishes its section as the release notes.
