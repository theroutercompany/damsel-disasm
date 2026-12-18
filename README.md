# damsel

`damsel` is a cross-platform binary analysis and reverse-engineering CLI
for macOS (Mach-O) and Linux (ELF) binaries.

Current analysis scope:
- **Mach-O**: standalone parsing plus dyld shared-cache inventory, symbolication,
  projected-image analysis, and cache-native linkage exploration (Waves 1–3).
- **ELF**: typed ELF64-LE loading, dynamic linkage (versioned symbols, PLT/GOT,
  IFUNC), relocations, build-id, and segment-only parsing for hard-stripped
  binaries (Waves 4–5).
- **ISAs**: arm64/arm64e and x86_64 with a shared analysis pipeline.
- **Decompiler**: D0–D5 pipeline (summaries, IR, SSA, stack frames,
  structuring, pseudocode renderer) with provenance-carrying output.
- **Automation**: batch analysis, binary diffing, recon triage, symbol-reuse
  identification, user annotations (renames, comments, undo), and an
  MCP server (13 tools) for AI agents.

## Commands

### Analysis
```sh
damsel analyze <binary>           # Create a project database
damsel analyze <cache> --image Foundation  # Analyze one dyld shared-cache image
damsel index <project>            # Bring the navigation index up to date
damsel functions <project>        # List discovered functions
damsel xrefs <project> --to 0x…   # Cross-references (both directions)
damsel strings <project>          # Harvested strings
damsel search <project> <query>   # Unified search (functions/symbols/imports/strings)
damsel query <project> --callers-of _f --depth 3   # Callers of callers, as a tree (--callees-of: downwards; depth 1 has no default bound, deeper answers stop at 10000 nodes)
damsel callgraph <project> --root _main --depth 2 --dot | dot -Tsvg > g.svg  # A neighbourhood as a Graphviz graph
DAMSEL_NAV_INDEX=off damsel functions <project>  # Readers use nav.db, built first if missing, stale or damaged, else an error; off (listings, callgraph, resolve/at/inspect, explain, summary only): read the facts
DAMSEL_NAV_WAIT_MS=5000 damsel functions <project>  # Wait at most 5 s for another process that builds nav.db (default and most 600 s), then fail
```

### Decompiler
```sh
damsel summary <project> --function _main          # D0 function summary (calls, callers)
damsel summary <project> --function _main --markdown # Markdown report
damsel decompile <project> --function _main        # Pseudocode with provenance
```

### Triage & Automation
```sh
damsel recon <binary>             # Entropy, packers, anti-analysis catalog
                                  #   with severity/confidence/remediation
damsel identify <project>         # Symbol reuse: fingerprint matching on
                                  #   stripped functions (glibc corpus)
damsel batch --inputs list.txt --out results/  # Corpus sweep (JSONL)
damsel diff <left> <right>        # Function-level binary comparison
                                  #   (includes defense_added findings)
damsel diff <left> <right> --markdown  # Markdown report
damsel diff <left> <right> --html      # Self-contained HTML report
damsel serve                      # MCP server over stdio (13 tools)
```

### Project Management
```sh
damsel project show <project>     # Metadata, sources, fact counts
damsel project export <project>   # Canonical deterministic export
```

### Annotations
```sh
damsel annotate <project> --function _main --rename main_entry
                                   # User rename (comment/tag too)
damsel annotate <project> --list   # List annotations
damsel annotate <project> --undo   # Undo newest (set DAMSEL_ACTOR)
damsel annotate <project> --at _main+0x10 --comment "loads the key"
                                   # Comment or tag on any address
damsel annotate <project> --list --kind comment --function _main
                                   # Filter: --kind --value --actor --function
damsel annotate <project> --rename-regex '^_(.*)' --to 'fn_$1' [--apply]
                                   # Rename by pattern (dry run without --apply)
damsel annotate <project> --export notes.jsonl
damsel annotate <project> --import notes.jsonl [--apply]
                                   # Move annotations between projects
damsel import-symbols <project> names.csv --from csv [--apply]
                                   # Names from CSV or IDC (--from idc)
```

Bulk commands (`--rename-regex`, `--import`, `import-symbols`) write
nothing unless `--apply` is passed, read and check everything before the
first write, and refuse input over their limits: a file of at most 64 MiB,
a line of at most 64 KiB, a name or value of at most 4096 bytes, and at
most `--max-changes` changes (default 10,000, at most 1,000,000). Each
annotation is written on its own, so a large `--apply` takes time (see the
change log). After a bulk change no two functions have the same name,
the functions the command leaves as they are included: the command is
refused and lists the first 20 collisions, or, with `--skip-duplicates`
(`--import`, `import-symbols`), leaves those rows out, counts them and
writes the rest. In a `--to` template a group number followed by a letter,
a digit or an underscore needs braces: `${1}_x`, because `$1_x` names the
group `1_`, and a template that names a group the pattern lacks is refused.
`--at` refuses an address that no section of the project holds. Bare digits
in a symbol file are decimal (`4096` is 0x1000).

### Running Processes (Linux)
```sh
damsel observe snapshot <pid>     # Modules, threads and memory of a running
                                  #   process; each waiting thread placed in
                                  #   a function (project names, else ELF symbols)
damsel observe check              # Tracing tools installed, kernel settings,
                                  #   and what they allow this user to observe
damsel observe trace -- <program> # Run under strace: calls with their calling
                                  #   functions, files, endpoints, and alarms
                                  #   when written memory is made executable
```

### Mach-O Specific
```sh
damsel info|sections|symbols|imports|relocs|dyld|slices|objc <binary>
damsel disasm <binary> --symbol _main [--analysis] [--show-values]
damsel disasm <project> --function main_entry   # A project's function, with its renames and comments
damsel disasm <project> --at 0x1f00 --count 8   # Instructions from a place of a project (Mach-O and ELF); without --count: to the end of its function, else 256
damsel hexdump <project> main_entry+0x10 --len 64   # Bytes at a place: hex and text
damsel explain <project> 0x1f58   # One instruction: operands, class, target, function, references
damsel cache <subcommand> <cache> # 17 shared-cache subcommands
damsel doctor                     # Host/tool readiness
```

## Quality on Real Binaries

Decompiler coverage on production glibc (NixOS):

| Function | Lines | Unknowns |
|---|---|---|
| `_int_malloc` | 106 | **0** |
| `__GI_getenv` | 53 | **0** |
| `__GI_memcpy` | 12 | **0** |
| `__assert` | 7 | **0** |
| `_dl_start` | 6 | **0** |
| `__GI_strlen` | 14 | 1 |
| `__GI_memset` | 29 | 2 |
| `__GI___libc_malloc` | 44 | 1 |

General-purpose C functions decompile at near-zero unknown rate.
SIMD-optimized variants (SSE2/AVX) have higher rates because vector
instructions are honestly reported as unknown — nothing is fabricated.

Function recovery on real binaries: `ls` (1,798 functions, 78,142 xrefs),
`libc.so.6` (3,953 functions, 80,765 xrefs).

## MCP Server

`damsel serve` implements the Model Context Protocol over stdio with 13 tools:

## Proprietary-Target Depth (Wave 8)

**Anti-analysis catalog** — 13 named detections with severity, confidence,
and remediation hints:

```sh
damsel recon /path/to/binary
  catalog: ANTI_DEBUG_SYSCTL [medium/low] imports _sysctl — import:_sysctl
    → Hook sysctl return or patch the flag comparison
  swift: __swift5_typeref (1.2 KB)
```

**Swift demangling** — `_$s`-mangled symbols display as readable names:

```sh
damsel functions fixtures/bin/swift-sample
  0x100000840  DamselSwiftSample.publicAdd
  0x1000008b0  Swift.print
```

**C++ demangling** — Itanium C++ names (`_Z…`, and `__Z…` on Mach-O) display as readable names in the same places, and a search matches the readable or the raw form (the navigation index stores the readable form, made once when the index is built, so a search does not make names readable again). Names are made readable within a budget for one command; past it the remaining names stay raw and one line on stderr says so. `--raw-names` keeps the raw names:

```sh
damsel functions ./your-binary
  0x100001020  SkiaHelper::isVCLSkiaEnabled()
damsel functions ./your-binary --raw-names
  0x100001020  _ZN10SkiaHelper16isVCLSkiaEnabledEv
```

**Defense diffing** — newly added anti-analysis checks between versions:

```sh
damsel diff v1.damsel v2.damsel --json | jq .defense_added
```

**Symbol reuse** — fingerprint matching on stripped functions:

```sh
damsel identify <project> --threshold 0.7
  0x100001000  (stripped)
    → glibc::malloc  score=0.85  [strings: 1/1 matched; size: 106/106]
```
`damsel_analyze`, `damsel_functions`, `damsel_xrefs`, `damsel_search`,
`damsel_decompile`, `damsel_recon`, `damsel_diff`. Tools return the same
typed JSON as the CLI.

## UI Server

`damsel ui` starts a local web server with:
- Binary upload and disassembly browsing (Mach-O and ELF64)
- Project-backed analysis endpoints: functions, xrefs, decompile, search,
  strings, summary
- A native macOS Workbench app (`damsel-app/`) that wraps the same server

## Support Matrix

| Host | Analysis | Fixture rebuild | Bench |
|---|---|---|---|
| macOS (arm64/x86_64) | Supported | Supported | Supported |
| Linux x86_64 | Supported | Supported (ELF) | Supported |
| Linux arm64 | Supported | Supported (ELF) | Supported |
| Windows | Degraded | Unsupported | Degraded |

## Verification

```sh
cargo test --workspace                     # 51 suites
bin/function-recovery-audit.sh            # recall≥95%, fp≤2% gate
bin/elf-evidence-package.sh <outdir>      # self-verifying evidence package
bin/disassembler-v2-alpha-validate.sh     # full validation sweep
```

## Documentation

- [RE Power Roadmap](./docs/roadmaps/re-power-roadmap.md) — accepted program
- [RE Power Pack](./docs/re-power/README.md) — specs, audit, evidence matrix
- [Implementation Log](./docs/re-power/implementation-log.md) — live status
- [Apple Runtime Roadmap](./docs/roadmaps/apple-runtime-analysis-roadmap.md) — Waves 1–3
- [Hopper Gap Pack](./docs/hopper-gap/README.md) — Apple-track specs
- [ADR-0003](./docs/adr/ADR-0003-cross-platform-re-scope.md) — cross-platform scope

## Local Development

```sh
cargo test --workspace
nix develop                              # pinned toolchain
nix build .#default                      # build the CLI
```

## Release

Private prereleases (nightly + beta). See [RELEASE.md](./RELEASE.md).
