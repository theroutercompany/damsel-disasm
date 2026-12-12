This directory contains the small fixture corpus used by loader, CLI, and
benchmark coverage.

Fixture inventory (checked in under `fixtures/bin`):
- `arm64-symbolized`: baseline arm64 Mach-O with symbols.
- `arm64-stripped`: stripped variant of `arm64-symbolized`.
- `universal-hello`: universal Mach-O (`arm64` + `x86_64` slices).
- `arm64e-sample`: arm64e Mach-O sample used for slice-selection and arm64e parsing.
- `x86_64-only-hello`: thin x86_64 Mach-O used for unsupported-arch rejection.
- `duplicate-symbol-ordinal`: two-dylib duplicate-symbol fixture used to prove ordinal-backed attribution.
- `swift-sample`: Swift executable with stable mangled function symbols used for Swift entrypoint tests.
- `import-lazy`: helper-bearing lazy-binding fixture used for stub/helper linkage and helper-target disassembly.
- `import-rich`: arm64 Mach-O with multiple external imports/stubs.
- `export-kinds`: arm64 export-bearing fixture used for regular, weak, absolute, and thread-local export truth.
- `indirect-dispatch`: arm64 dispatch fixture used for alias-aware value-flow, table-backed function-pointer recovery, and exported-target recovery.
- `relative-dispatch`: arm64 companion dispatch fixture with 32-bit relative slot tables for relative-slot recovery into function and export targets.
- `objc-sample`: Objective-C sample used for ObjC metadata tests.
- `malformed-objc-protocol-list`: Objective-C sample variant with an inconsistent category protocol-list count for bounded parser coverage.
- `semantic-switch`: arm64 semantic-analysis fixture with literal loads, `adrp` addressing, and switch-style setup.
- `malformed-dysymtab-indirect`: intentionally broken indirect-symbol metadata fixture.
- `malformed-stub-helper-size`: malformed stub metadata fixture with invalid helper/stub sizing.
- `malformed-stub-reserved2`: malformed stub metadata fixture with broken `reserved2`/helper opcode expectations.
- `malformed-truncated`: intentionally truncated Mach-O for failure-path tests.
- `elf-object-x86_64.o`: x86_64 ELF relocatable object (ET_REL, `gcc -c`
  output, never linked) used for object-file layout and call relocations.
- `elf-object-arm64.o`: the same source as an arm64 ELF relocatable object.
- `elf-plt-x86_64`, `elf-plt-x86_64-ibt`, `elf-plt-aarch64`: dynamically
  linked ELF64 PIE executables whose calls go through a PLT (lazy `.plt`;
  `.plt` plus `.plt.sec` with IBT), used for PLT import names.
- `elf-x86_64-versioned`: x86_64 ELF64 shared object (`src/elf-versioned.c`,
  `src/elf-versioned.map`) that defines `foo` as `foo@V1` (hidden) and
  `foo@@V2` (default) and `plain@@V1`, used for default symbol versions.
  Built by `fixtures/build-fixtures.sh --elf` with the pinned toolchain.
- `dynamic-lookup-classic`, `dynamic-lookup-chained`: arm64 Mach-O linked
  with `-undefined dynamic_lookup`, so their undefined symbols carry the
  two-level library ordinal 0xfe (`DYNAMIC_LOOKUP_ORDINAL`); the first
  uses classic bind opcodes, the second chained fixups.
- `bundle-loader-plugin`: arm64 bundle linked with `-bundle_loader`, so its
  undefined symbol carries ordinal 0xff (`EXECUTABLE_ORDINAL`).
- `dual-slot-lookup`, `dual-slot-plugin`: arm64 images with classic bind
  opcodes in which each imported symbol has two bind slots (a call and its
  address stored in data). `dual-slot-lookup` is linked with
  `-undefined dynamic_lookup` (ordinal 0xfe); `dual-slot-plugin` is a
  bundle linked with `-bundle_loader` (ordinal 0xff for the host symbols,
  0xfe for `dyld_stub_binder`).
- `dual-slot-flat`: the `dual-slot-lookup` source linked with
  `-flat_namespace -undefined suppress`: a flat-namespace image (no
  `MH_TWOLEVEL`), so its symbols carry no library ordinal.
- `chained-many-libs`: arm64 executable with chained fixups linked against
  200 dylibs (`-undefined dynamic_lookup`), importing from libraries 1,
  130 and 200 and one symbol by flat lookup: the library ordinals of its
  chained imports pass 127.
- `classic-many-libs`: arm64 executable with classic bind opcodes linked
  against 254 dylibs (`-undefined dynamic_lookup`): `_ml_f254` is bound
  from library 254 and `_ml_missing` by dynamic lookup, and both carry
  ordinal 0xfe in the symbol table, so the byte alone is ambiguous.
- `chained-many-libs-254`: the same source and 254 dylibs linked with
  `-fixup_chains`, so there are no bind opcodes. ld64.lld writes the chained
  ordinal -2 (flat lookup) for both `_ml_missing` and `_ml_f254` (254
  truncated to 8 bits); the symbol table carries 0xfe for both.
- `classic-many-libs-fold`: arm64 executable with classic bind opcodes linked
  against the same 254 dylibs: `_ml_F7` is looked up dynamically (0xfe) and
  `_ml_f7` is bound from library 7. The names differ only in case.
- `same-lib-fold-classic`, `same-lib-fold-chained`: arm64 executables linked
  against one dylib (`@rpath/libslf.dylib`, not checked in) that exports
  `_exit_like`, `__exit_like` and `_Exit_like`; the executable calls all
  three. The names fold to one name but are three imports of one library.
  Classic binds (with `-undefined dynamic_lookup` for `dyld_stub_binder`) and
  chained fixups.
- `same-lib-fold-flat-classic`, `same-lib-fold-flat-chained`: the same
  executable object linked `-flat_namespace -undefined suppress`, with no
  library, so the three names are flat-lookup imports. Classic binds and
  chained fixups.
- `same-lib-fold.o`: the arm64 object file of `src/same-lib-fold.c`, with
  `_exit_like`, `__exit_like` and `_Exit_like` undefined and called by three
  `bl` instructions (relocations, no stubs).
- `dynamic-lookup-fold-classic`, `dynamic-lookup-fold-chained`: arm64
  executables that call `_F9` and `__f9`, both looked up dynamically
  (`-undefined dynamic_lookup`). Classic binds and chained fixups.

Sources:
- `src/hello.c` builds the symbolized/stripped/universal C fixtures.
- `src/import-rich.c` and `src/import-lazy.c` build the import/stub-heavy fixtures.
- `src/export-kinds.c` builds the export-kind fixture.
- `src/export-absolute.s` provides the absolute export companion used by `export-kinds`.
- `src/indirect-dispatch.c` builds the function-pointer and exported-target dispatch fixture.
- `src/relative-dispatch.s` builds the relative-slot dispatch fixture.
- `src/objc-sample.m` builds the Objective-C metadata fixture.
- `src/semantic-switch.c` builds the semantic-analysis fixture.
- `src/dup-alpha.c`, `src/dup-beta.c`, and `src/duplicate-symbol-main.c` build the duplicate-symbol fixture.
- `src/swift-sample.swift` builds the Swift symbol-entrypoint fixture.
- `src/dynamic-lookup.c`, `src/bundle-host.c` and `src/bundle-plugin.c`
  build the three special-ordinal fixtures above, with clang 18.1.3 and
  `ld64.lld` 18.1.3 on any host (`fixtures/build-fixtures.sh --elf` runs
  this too; it needs no SDK). Compile with `--target=arm64-apple-macos13.0
  -c`, link with `ld64.lld -arch arm64 -platform_version macos 13.0 13.0`
  and: `-undefined dynamic_lookup -no_fixup_chains -e _main` (classic),
  `-undefined dynamic_lookup -fixup_chains -e _main` (chained), and for
  the plugin `-bundle -bundle_loader <host> -fixup_chains`, where `<host>`
  is `bundle-host.c` linked with `-undefined dynamic_lookup
  -export_dynamic -no_fixup_chains -e _main` (not checked in).
  `src/dual-slot-lookup.c`, `src/dual-slot-host.c` and
  `src/dual-slot-plugin.c` build the two dual-slot fixtures the same way:
  `-undefined dynamic_lookup -no_fixup_chains -e _main`, and for the
  plugin `-bundle -bundle_loader <host> -undefined dynamic_lookup
  -no_fixup_chains`, where `<host>` is `dual-slot-host.c` linked like the
  executable with `-export_dynamic` (not checked in).
  `src/many-libs.c` and `src/many-libs-lib.c` build `chained-many-libs`:
  200 dylibs `libmlN.dylib` (`-dylib -install_name @rpath/libmlN.dylib`,
  compiled with `-DNAME=ml_fN`, not checked in), then `-fixup_chains
  -undefined dynamic_lookup -e _main` against them. `src/many-libs-254.c`
  builds `classic-many-libs` against all 254 dylibs with
  `-no_fixup_chains`, and `chained-many-libs-254` with `-fixup_chains`.
  `src/many-libs-fold.c` builds `classic-many-libs-fold` the same way.
  `src/same-lib-fold-lib.c` builds `libslf.dylib` (`-dylib -install_name
  @rpath/libslf.dylib`) and `src/same-lib-fold.c` the two `same-lib-fold-*`
  executables against it (`-no_fixup_chains` / `-fixup_chains`). The two
  `same-lib-fold-flat-*` executables link `same-lib-fold.c` alone with
  `-flat_namespace -undefined suppress`, and `src/dynamic-lookup-fold.c`
  builds the two `dynamic-lookup-fold-*` executables with
  `-undefined dynamic_lookup` (`-no_fixup_chains` / `-fixup_chains`).
- `src/elf-object.c` builds the two ELF object files. They are built on a
  Linux host (the rebuild script below is macOS-only and does not make
  them), from `fixtures/src`, and checked in as built:
  - `elf-object-x86_64.o`: `gcc -O1 -fPIE -fcf-protection=full -c
    elf-object.c -o ../bin/elf-object-x86_64.o` with GCC 13.3.0 (Ubuntu
    13.3.0-6ubuntu2~24.04.1).
  - `elf-object-arm64.o`: `clang --target=aarch64-linux-gnu -O1 -fPIE -c
    elf-object.c -o ../bin/elf-object-arm64.o` with clang 18.1.3 (Ubuntu
    1ubuntu1); no arm64 GCC cross compiler was at hand.
  Another compiler or version lays the code out differently, and the tests
  name exact addresses and bytes: rebuild only to change the fixture, and
  update the tests and the manifest hashes with it.

- `src/elf-plt.c` and `src/elf-plt-stub.c` build the three dynamically linked
  ELF64 fixtures with a PLT (`elf-plt-x86_64`, `elf-plt-x86_64-ibt`,
  `elf-plt-aarch64`). They are built on a Linux host from `fixtures/src`
  with clang 18.1.3 and LLD 18.1.3 (Ubuntu 1ubuntu1), checked in as built,
  and rebuilt by `fixtures/build-fixtures.sh --elf` with the commands below. `elf-plt-stub.c` is first linked into a throwaway shared object
  `libstub.so` (the linker needs one to bind the imports `printf`, `puts`,
  `abort` and `exit` to; it is not checked in), then, for each target:
  - `clang --target=<arch>-linux-gnu -O1 -fno-builtin -fno-stack-protector
    -fPIC -fno-ident -nostdlib -fuse-ld=lld -shared -Wl,--build-id=none
    -Wl,-soname,libstub.so elf-plt-stub.c -o libstub.so`
  - `clang --target=<arch>-linux-gnu -O1 -fno-builtin -fno-stack-protector
    -fPIE -fno-ident -nostdlib -fuse-ld=lld -Wl,--build-id=none -pie
    elf-plt.c libstub.so -o ../bin/elf-plt-<arch>`, with
    `-fcf-protection=full` added for `elf-plt-x86_64-ibt` (an IBT PLT:
    `.plt` plus `.plt.sec`).
  The tests name exact addresses: rebuild only to change the fixture, and
  update the tests and the manifest hashes with it.

Script usage:
- `fixtures/build-fixtures.sh`: rebuild fixtures (`macOS` + Xcode tooling only).
- `fixtures/build-fixtures.sh --check`: portable drift-check mode; verifies
  checked-in fixture and export-trie corpus hashes against inline manifests.
- `fixtures/build-fixtures.sh --manifest`: manifest-display mode for fixture
  hashes only.
- `fixtures/build-fixtures.sh --manifest-corpus`: manifest-display mode for
  export-trie corpus hashes only.
- `fixtures/build-fixtures.sh --manifest-all`: print both manifests with
  section headers.
- `sh fixtures/tests/build-fixtures-parity.sh`: read-only parity probes for
  `--help`, `--manifest`, `--manifest-corpus`, `--manifest-all`, `--check`,
  no-usable-hash failure, SDK probe failure, missing `clang`/`strip`,
  missing/invocation-broken `python3`, missing `nm`, and missing `swiftc`.
- `arm64e-sample` is rebuilt on a best-effort basis; if the local toolchain does
  not support `-arch arm64e`, the script preserves the checked-in binary.

Host/tool portability notes:
- Rebuild mode is intentionally macOS-only and now errors early on non-Darwin
  hosts with a clear fallback message (`--check` / manifest modes).
- Drift-check mode is host-portable and selects a SHA-256 backend from:
  `sha256sum`, `shasum`, then `openssl` (in that order), based on backend
  usability (not only command detection).
- Rebuild mode validates required tooling with a canonical probe contract:
  `xcrun` must be present, SDK resolution must succeed via
  `xcrun --show-sdk-path`, `clang`/`strip` are resolved via `xcrun --find`
  (with PATH fallback), `python3` must be invocable, `nm` must resolve to an
  executable path, and `swiftc` must resolve via `xcrun --find` or PATH.
- Temporary files/directories now use `mktemp` when available; a pid-scoped
  fallback is retained with warnings for constrained environments.

Notes:
- The checked-in binaries are parse-only artifacts used by tests and benches;
  they are never executed by the suite.
- The hash check is intended to detect fixture drift in CI and local workflows.
- CI drift and bench compatibility checks run on macOS 15, Linux x86_64, and
  Linux arm64; decode throughput runtime smoke remains Linux arm64-focused,
  while Linux x86_64 validates the explicit unsupported-host bench runtime path.
- The malformed helper fixtures are expected to fail with typed dyld metadata
  errors rather than panic or silently degrade.
- `fixtures/export-trie-corpus` contains checked-in advanced export payload
  cases (reexport/stub/malformed/unknown-bit) used for parser-proof coverage.
