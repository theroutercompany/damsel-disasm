# Third-party notices

This file credits third-party material included in this repository and lists the notices that its license requires. It does not change the license of the project. The workspace `Cargo.toml` still states `license = "UNLICENSED"`.

## Swift demangler (port)

**Where:** `damsel-recon-catalog/src/swift_reader/` (`node.rs`, `parse.rs`, `print.rs`, `punycode.rs`). `mod.rs` in the same directory describes the port.

**What:** The Swift symbol reader, `damsel_recon_catalog::swift_reader`, is a Rust port of the demangler of the Swift project:

| Rust file | Upstream files |
| --- | --- |
| `parse.rs` | `lib/Demangling/Demangler.cpp` |
| `print.rs` | `lib/Demangling/NodePrinter.cpp` |
| `punycode.rs` | `lib/Demangling/Punycode.cpp` |
| `node.rs` | `include/swift/Demangling/DemangleNodes.def`, `include/swift/Demangling/Demangle.h` |

**Upstream project:** the Swift project, https://swift.org. The snapshot that the port was taken from is the one in `symbolic-demangle` 12.18.3 (see the module docs in `damsel-recon-catalog/src/swift_reader/mod.rs`). The copyright years below are the ones stated in the ported files' headers. They were not checked against that snapshot.

**Copyright:** as stated in the headers of the ported files:

- `Copyright (c) 2014 - 2017 Apple Inc. and the Swift project authors` (`parse.rs`, `print.rs`, `punycode.rs`, and the `DemangleNodes.def` part of `node.rs`)
- `Copyright (c) 2014 - 2019 Apple Inc. and the Swift project authors` (the `Demangle.h` part of `node.rs`)

**License:** Apache License, Version 2.0, with the Runtime Library Exception. The full license text is in `damsel-recon-catalog/src/swift_reader/LICENSE-SWIFT.txt`. The upstream license is at https://swift.org/LICENSE.txt.

**Changes:** The files are modified from upstream. They are rewritten in safe Rust and bounded for untrusted input. The header of each file says that it is changed from upstream.

**Test data:** `damsel-recon-catalog/tests/data/swift_reader_corpus.tsv` holds readings made by running the upstream demangler, built from the sources vendored by `symbolic-demangle` 12.18.3, on a set of names. It contains no upstream source code.
