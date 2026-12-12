#!/bin/sh
set -eu

ROOT="$(CDPATH= cd -- "$(dirname "$0")" && pwd)"
SRC="$ROOT/src"
BIN="$ROOT/bin"
HOST_OS="$(uname -s 2>/dev/null || echo unknown)"
HOST_ARCH="$(uname -m 2>/dev/null || echo unknown)"
HASH_TOOL=""
HASH_TOOL_PATH=""
SDKROOT=""
CLANG=""
STRIP=""
PYTHON3_BIN=""
NM_BIN=""
SWIFTC=""

warn() {
  echo "warning: $*" >&2
}

die() {
  echo "error: $*" >&2
  exit 2
}

mktemp_file() {
  prefix="$1"
  if command -v mktemp >/dev/null 2>&1; then
    mktemp "${TMPDIR:-/tmp}/damsel-${prefix}.XXXXXX"
    return
  fi

  warn "mktemp not found; using pid-scoped temporary file fallback"
  fallback="${TMPDIR:-/tmp}/damsel-${prefix}.$$"
  : > "$fallback"
  chmod 600 "$fallback" 2>/dev/null || true
  echo "$fallback"
}

mktemp_dir() {
  prefix="$1"
  if command -v mktemp >/dev/null 2>&1; then
    mktemp -d "${TMPDIR:-/tmp}/damsel-${prefix}.XXXXXX"
    return
  fi

  warn "mktemp not found; using pid-scoped temporary directory fallback"
  fallback="${TMPDIR:-/tmp}/damsel-${prefix}.$$"
  mkdir -p "$fallback"
  echo "$fallback"
}

print_manifest() {
  cat <<'EOF'
f1550c7234dbef3fb1218e3b3edbf8b8d9f17c9d742109463f8517569f1530c9 arm64-symbolized
037a16d7b82f24dd0ce4dffae59a374ab7e5ca826d5660cd3fd131c0ff932ca7 arm64-stripped
d02c320d54e579378b3781c73f0322605873f0c9d681371fe635691cd1199c87 universal-hello
7aae1dd9625bba604dbd81aabd1e1fa442bc98bf01e1e3de43279804f3a9080d objc-sample
94436763cc1a25e64a6f2358936ea9046b608a370bd20d01b992635c9a7a2ae4 arm64e-sample
b200d6d6587af820c258aad12eed1b482d335a8f92f44972e08b0c4f1277d072 x86_64-only-hello
bec5bb22e25742ac9368876de4a94575d14e91232fbdd3a1ba655d29cb9b550b import-rich
b34622e74db24f3829cb2bda8040e80c02eff8fe479339bd654be438a7a701bc import-lazy
4cece37e15eaed6ebbc8a8961f8d2e000e0eadf3aa43fc5c9b6ebf3aad259f7f semantic-switch
c1a8b6ac3a6cdb4991aa0b57370d638618786657b250538f0f993d61c75a895a bss-flat-sample
6a7a9c21ccb7d9e98cb95bdf7b84211b983f9c6c88ad6e1f06edd96eb7b1175f lazy-got-sample
d6ba5e205c017acef04a888ad14fc5abdaacf3b30b10ee56adfcf7f19c8c827f entitled-sample
678eb57e8b45c8be5904a2c1301fa2b6315252e68a7fe579ada23ffcfdb0ec1e export-kinds
5c459bac25fae382836bee6ff5a0ecde1de8f9594dc7fa7d7be65cef3ff58fc8 indirect-dispatch
06664157d92032c782a70335800dd6bdf49d9919b05696538eebd95b36b03ffb relative-dispatch
3ad866e5b98bbaebee790d46d1963319f38d6cc96aeda4e1e3f2f305abb2736c malformed-objc-protocol-list
5d46560896550803303f6f92027d1c8e622c18761e20cc1b39d7a64b57e2b5dc malformed-dysymtab-indirect
fd33e4f22bf94f6f75b9bb33e2b99d5c3888a1a7fdc907dd13638f2aba816b66 malformed-truncated
61ac976ddaf21d6d427c202dfab484a9557ebe7fbb04509443726abc9e95de8d malformed-stub-helper-size
18ccbc63820072b0572926d566e99a375f2671685f2a7bfcaedf2457c8d42952 malformed-stub-reserved2
39449cc22b5b090af7abd3b0b811e299827bc36bf4267ca8f32472616291d6a4 duplicate-symbol-ordinal
30f9ba60c8f2cc7730d7ed6c2f919eca0496a06f052f305cb314a6effbfb5f46 swift-sample
a738740a3f13cccc376c0136e45685868e9fa05a0d013a0cd706d55f739b7332 elf-object-x86_64.o
7523917bb59792e7fb652684e9c3c3113f0468ce15ec8a99b20e135f7f051db0 elf-object-arm64.o
9a1d33c320a81b62e23708a1ae7dc26f941493dec342fc5117e5d7e6ae7d31b1 elf-aarch64-sample
ae7b29c6035ef0e71741c0bd651126f68a5e950467c6fc3960e3b1e84e29aa60 elf-x86_64-sample
89bd4867bfc8c69ecc05a398ba4aba4b1768bdde496a0e402ed5599743c38a27 elf-x86_64-strings
6c0e8d00fee8768e010400b833cc9f6d012ab52184eceb19fa6a2cc4cd2d8bad elf-plt-x86_64
52317ffc403aea3f44e0c45a933f27d26bd1454eb0f6e6c794506e9614224469 elf-plt-x86_64-ibt
3f036ace4b60ced4aac46844b6533950df544d0f99d260004097d7b7366ce49b elf-plt-aarch64
7d78d86c9dc72ab74b4bb8583a472df782e0819df37b300151a9da5aea02d0de elf-x86_64-versioned
31323e18fe9a84d9470d218c18d6f1a7d97f46d529c3f071d9f1b7478a8b9247 dynamic-lookup-classic
8c0520d61fdbf262b83ada25ce2aaf7cc82d7fe478d1245972cfb7037b3f304b dynamic-lookup-chained
66a098071f1273b5361f875570ca154cc9fb1bece6e700406092f843f6c01e31 bundle-loader-plugin
958806d709a1b550b953885a30faa4185fee5c90d07fa2edf74c7075faf94c1e dual-slot-lookup
021aaeec691319623c6a260fe5bddaf4d0f624c91eb1c70cda2e93e7bf662e20 dual-slot-plugin
248ef0618ac40bb06916889c63c0e845b74d79fdbc10ee0bb8a6e73af2ea5bbe chained-many-libs
65bbbdba21454f748cff40637e4bc0180391e5fe9dbe07900f88d15f6a961611 dual-slot-flat
155b3a9a1e3eccce85fcd38a6405ef41446ed8e6a31cd57102b6c040a2d340c8 classic-many-libs
c371dfdffe5d714632e7169b6b8271944b5ff020a3d86ea5c5938255473ae8d9 chained-many-libs-254
ce5b2f81883f62975662d390133ee80ed628f4e1e76d327bd3058f61245a511f classic-many-libs-fold
782115bd295f33fe4979bf68758b27a19647034cc20d52f9b3f10c8dec2f3fc6 same-lib-fold-classic
9c7cf6080a72bd3181684e2236f86abf51f6d1716b8d3012dda8325775c9e1b6 same-lib-fold-chained
cc0e8ac9aa579cc55065cd167b397244e011c949e31c74bcc7beb02e1fba5907 dynamic-lookup-fold-classic
a78615959f33f56a0652a0ab3ae4b2298961517533e546d4f1c0e79c963dbcd9 dynamic-lookup-fold-chained
7a2f68be56cae20e1194d51aa3ff31d4ecd1c50712f72b7dd2839dfa013cd579 same-lib-fold-flat-classic
8fff3889576909679bdcc3ec8e8003926ad902268e2efb84942f5986169aba26 same-lib-fold-flat-chained
a702d7a4ad21acb847e0ba7f3b32b46ce0b72839b616c4eb837baee328e6d8c2 same-lib-fold.o
EOF
}

print_export_trie_corpus_manifest() {
  cat <<'EOF'
b7560027a023611dcff9b535e8cb0ddf498cc48a4403922f76ae5ba98d0b8d80 README.md
103280ecc521fe027b8302b4ce490cf845e598208981deeafdf6634dd94b025a reexport-same-name.toml
e4592ad7d2b9a314ef355d6616725fe3a8adfe648bf07b46f2bf440dc7f634d9 reexport-renamed-symbol.toml
7904829ae379cf1aaf4bbfd1487bf1745a4db1ac91b89c230b5db81481fb9ef1 resolver-only.toml
47603b12003ef5de1456da025a1d1eec2c4326a3730a4fa51e5e836de8968f3c stub-and-resolver.toml
24607c88435b123c540dd6287f2fe709ef1c1d37146ba7f74ba503115b27826f malformed-reexport-ordinal.toml
5f26b0fc7bc466d7c9c90aa44fc889f8840e549fbbb1c0a5d327f0ba14717ae5 malformed-stub-resolver-offsets.toml
03a07548d5878513a7ee4ca6e6e88d81fa43f1d4823a4fc0a9a105f34e108e2b unknown-flag-bits-regular.toml
EOF
}

print_shared_cache_corpus_manifest() {
  cat <<'EOF'
a3c85aec8135f5b0bcbc3a78ba6d270cb9acd38b188138384774d02e77ddbc73 README.md
1b8f4745575efd6164349ff56f6722f7e0e34ac77c285e748408957676130187 ambiguous-basename.cache
352b26ed4747ad9062256c660776dbc2b2f7f3b518e11e07988e5343591f5159 internal-linkage-arm64.cache
0f1abed4fd9d73934535aa5ff46b330f5f3da9c89834f587b1f6134fdf8c0eb6 local-symbols-absent-arm64.cache
b099169bec9009f5effc98339606ef99eeed54d16852f671b59760a31139886d local-symbols-present-arm64.cache
5dc62097cab55db3033b2057abed437e241bddb12d50da9d53e6915da7f6feb0 local-symbols-present-arm64.cache.symbols
0baa242bbb59a099c9cd6ceb302ef0e1f6d4503527bd2337f5c939722ca90df3 malformed-header.cache
2e370aa160f7cf7d9f124c03a78395d60ae0a473dae852b5120880c3243713f4 malformed-image-table.cache
dea31163b2ad476af61ce0383af69a0c2aed67e5f98ab5fc5767ee66a1e70990 malformed-mapping-table.cache
a0a6d12c0a1f7719c5affee35b511333e27b5e24067ef6d47838a9ae22451d6f missing-subcache-root.cache
69c51b37dcb26f6d7e615314eeba27951ebc58f6e9d294ed70a72eb63e986d1d reexport-linkage-arm64.cache
35cbda813773abdfd05934e52a1d89d2a099cf21a8cfb9741fb0c312080222b1 unsupported-arch-x86_64.cache
7ba332f329067576994b71d4cf88fc354510ce7a16e181be693162ab8cc351a2 valid-single-arm64.cache
dd7d161534aecc8170619246f43aa631183bbc6d70394c7e571c27c7bef772a2 valid-split-arm64.cache
1df0402588ffe1576a8be45d70c16bf0760040e08a1777c2b86975f5862ffd37 valid-split-arm64.cache.1
63185628385887601fdbfc25decc84e0fa9fe6a97deeb1a96b8d4b22238f4c73 valid-split-arm64.cache.symbols
EOF
}

sha256_file() {
  file="$1"
  if [ -z "$HASH_TOOL" ]; then
    for candidate in sha256sum shasum openssl; do
      if hash_tool_usable "$candidate"; then
        HASH_TOOL="$candidate"
        HASH_TOOL_PATH="$(command -v "$candidate")"
        break
      fi
    done
    if [ -z "$HASH_TOOL" ]; then
      die "missing usable hash tool for drift checks (need one of: sha256sum, shasum, openssl)"
    fi
  fi

  if [ "$HASH_TOOL" = "sha256sum" ]; then
    "$HASH_TOOL_PATH" "$file" | awk '{print $1}'
  elif [ "$HASH_TOOL" = "shasum" ]; then
    "$HASH_TOOL_PATH" -a 256 "$file" | awk '{print $1}'
  elif [ "$HASH_TOOL" = "openssl" ]; then
    "$HASH_TOOL_PATH" dgst -sha256 "$file" | awk '{print $NF}'
  else
    die "unknown hash tool selection: $HASH_TOOL"
  fi
}

hash_tool_usable() {
  tool="$1"
  if ! tool_path="$(command -v "$tool" 2>/dev/null)"; then
    return 1
  fi
  if [ ! -x "$tool_path" ]; then
    return 1
  fi

  null_path="/dev/null"
  case "$tool" in
    sha256sum)
      "$tool_path" "$null_path" >/dev/null 2>&1
      ;;
    shasum)
      "$tool_path" -a 256 "$null_path" >/dev/null 2>&1
      ;;
    openssl)
      "$tool_path" dgst -sha256 "$null_path" >/dev/null 2>&1
      ;;
    *)
      return 1
      ;;
  esac
}

check_fixtures() {
  mkdir -p "$BIN"
  manifest_file="$(mktemp_file fixture-manifest)"
  corpus_manifest_file="$(mktemp_file export-trie-corpus-manifest)"
  shared_cache_manifest_file="$(mktemp_file shared-cache-corpus-manifest)"
  shared_cache_expected_list="$(mktemp_file shared-cache-corpus-expected)"
  shared_cache_actual_list="$(mktemp_file shared-cache-corpus-actual)"
  trap 'rm -f "$manifest_file" "$corpus_manifest_file" "$shared_cache_manifest_file" "$shared_cache_expected_list" "$shared_cache_actual_list"' EXIT INT TERM
  print_manifest > "$manifest_file"
  print_export_trie_corpus_manifest > "$corpus_manifest_file"
  print_shared_cache_corpus_manifest > "$shared_cache_manifest_file"

  status=0
  while read -r expected_hash fixture_name; do
    [ -n "$expected_hash" ] || continue
    fixture_path="$BIN/$fixture_name"
    if [ ! -f "$fixture_path" ]; then
      echo "missing fixture: $fixture_name" >&2
      status=1
      continue
    fi
    actual_hash="$(sha256_file "$fixture_path")"
    if [ "$actual_hash" != "$expected_hash" ]; then
      echo "hash mismatch: $fixture_name" >&2
      echo "  expected: $expected_hash" >&2
      echo "  actual:   $actual_hash" >&2
      status=1
    fi
  done < "$manifest_file"

  corpus_root="$ROOT/export-trie-corpus"
  while read -r expected_hash corpus_name; do
    [ -n "$expected_hash" ] || continue
    corpus_path="$corpus_root/$corpus_name"
    if [ ! -f "$corpus_path" ]; then
      echo "missing export-trie corpus file: $corpus_name" >&2
      status=1
      continue
    fi
    actual_hash="$(sha256_file "$corpus_path")"
    if [ "$actual_hash" != "$expected_hash" ]; then
      echo "hash mismatch: export-trie-corpus/$corpus_name" >&2
      echo "  expected: $expected_hash" >&2
      echo "  actual:   $actual_hash" >&2
      status=1
    fi
  done < "$corpus_manifest_file"

  shared_cache_root="$ROOT/shared-cache-corpus"
  while read -r expected_hash corpus_name; do
    [ -n "$expected_hash" ] || continue
    corpus_path="$shared_cache_root/$corpus_name"
    if [ ! -f "$corpus_path" ]; then
      echo "missing shared-cache corpus file: $corpus_name" >&2
      status=1
      continue
    fi
    actual_hash="$(sha256_file "$corpus_path")"
    if [ "$actual_hash" != "$expected_hash" ]; then
      echo "hash mismatch: shared-cache-corpus/$corpus_name" >&2
      echo "  expected: $expected_hash" >&2
      echo "  actual:   $actual_hash" >&2
      status=1
    fi
  done < "$shared_cache_manifest_file"

  awk 'NF >= 2 { print $2 }' "$shared_cache_manifest_file" | LC_ALL=C sort > "$shared_cache_expected_list"
  find "$shared_cache_root" -maxdepth 1 -type f -print | while read -r shared_cache_file; do
    basename "$shared_cache_file"
  done | LC_ALL=C sort > "$shared_cache_actual_list"
  if ! diff -u "$shared_cache_expected_list" "$shared_cache_actual_list" >/dev/null 2>&1; then
    echo "shared-cache corpus inventory drift detected" >&2
    echo "expected files:" >&2
    cat "$shared_cache_expected_list" >&2
    echo "actual files:" >&2
    cat "$shared_cache_actual_list" >&2
    status=1
  fi

  rm -f "$manifest_file"
  rm -f "$corpus_manifest_file"
  rm -f "$shared_cache_manifest_file"
  rm -f "$shared_cache_expected_list"
  rm -f "$shared_cache_actual_list"
  trap - EXIT INT TERM
  exit "$status"
}

# ELF64 fixtures (elf-aarch64-sample, elf-x86_64-sample) from
# src/elf-sample.c, and elf-x86_64-strings from src/elf-strings.c:
# freestanding, no C library, statically linked by lld, no build id,
# no compiler ident, frame information (.eh_frame) kept.
# The source is compiled from inside src/ so the symbol table names the
# file without a directory.
#
# The manifest hashes were produced with clang 18.1.3 and LLD 18.1.3.
# Code generation and the linker's `.comment` depend on the toolchain
# version: with another clang or lld version the fixtures are built but
# not installed, with a notice, so the checked-in files stay as they
# are. A host where clang cannot link ELF (no ld.lld, as with Xcode's
# clang) skips this part with a notice.
ELF_PINNED_CLANG="18.1.3"
ELF_PINNED_LLD="18.1.3"

elf_tool_version() {
  "$1" --version 2>/dev/null | head -n 1 \
    | sed -n -e 's/.*clang version \([0-9][0-9.]*\).*/\1/p' -e 's/.*LLD \([0-9][0-9.]*\).*/\1/p'
}

build_elf_fixtures() {
  elf_clang="${ELF_CLANG:-$(command -v clang 2>/dev/null || true)}"
  elf_lld="$(command -v ld.lld 2>/dev/null || true)"
  if [ -z "$elf_clang" ] || [ -z "$elf_lld" ]; then
    echo "notice: ELF fixtures skipped (need clang and ld.lld on PATH)" >&2
    return 0
  fi
  elf_tmp="$(mktemp_dir elf-build)"
  for elf_pair in aarch64-linux-gnu:elf-aarch64-sample:elf-sample.c \
    x86_64-linux-gnu:elf-x86_64-sample:elf-sample.c \
    x86_64-linux-gnu:elf-x86_64-strings:elf-strings.c; do
    elf_triple="${elf_pair%%:*}"
    elf_rest="${elf_pair#*:}"
    elf_name="${elf_rest%%:*}"
    elf_source="${elf_rest#*:}"
    if ! (cd "$SRC" && "$elf_clang" \
      --target="$elf_triple" \
      -O1 \
      -ffreestanding \
      -fno-builtin \
      -fno-stack-protector \
      -fno-pic \
      -fno-ident \
      -fasynchronous-unwind-tables \
      -nostdlib \
      -static \
      -fuse-ld=lld \
      -Wl,--build-id=none \
      "$elf_source" \
      -o "$elf_tmp/$elf_name")
    then
      echo "notice: ELF fixtures skipped ($elf_clang cannot link $elf_triple)" >&2
      rm -rf "$elf_tmp"
      return 0
    fi
  done
  # The PLT fixtures link against a throwaway libstub.so (not installed).
  for elf_arch in x86_64 x86_64-ibt aarch64; do
    elf_triple="${elf_arch%-ibt}-linux-gnu"
    elf_extra=""
    if [ "$elf_arch" = "x86_64-ibt" ]; then
      elf_extra="-fcf-protection=full"
    fi
    if ! (cd "$SRC" && "$elf_clang" --target="$elf_triple" -O1 -fno-builtin \
        -fno-stack-protector -fPIC -fno-ident -nostdlib -fuse-ld=lld -shared \
        -Wl,--build-id=none -Wl,-soname,libstub.so elf-plt-stub.c \
        -o "$elf_tmp/libstub-$elf_arch.so" \
      && cd "$elf_tmp" && cp "libstub-$elf_arch.so" libstub.so \
      && "$elf_clang" --target="$elf_triple" -O1 -fno-builtin \
        -fno-stack-protector -fPIE -fno-ident -nostdlib -fuse-ld=lld \
        -Wl,--build-id=none -pie $elf_extra "$SRC/elf-plt.c" libstub.so \
        -o "$elf_tmp/elf-plt-$elf_arch")
    then
      echo "notice: ELF fixtures skipped ($elf_clang cannot link the PLT fixture for $elf_triple)" >&2
      rm -rf "$elf_tmp"
      return 0
    fi
  done
  # A shared object with two versions of one symbol (`foo@V1`, `foo@@V2`).
  if ! (cd "$SRC" && "$elf_clang" --target=x86_64-linux-gnu -O1 -fno-builtin \
      -fno-stack-protector -fPIC -fno-ident -nostdlib -fuse-ld=lld -shared \
      -Wl,--build-id=none -Wl,--version-script=elf-versioned.map \
      -Wl,-soname,libversioned.so elf-versioned.c \
      -o "$elf_tmp/elf-x86_64-versioned")
  then
    echo "notice: ELF fixtures skipped ($elf_clang cannot link the versioned fixture)" >&2
    rm -rf "$elf_tmp"
    return 0
  fi
  elf_clang_version="$(elf_tool_version "$elf_clang")"
  elf_lld_version="$(elf_tool_version "$elf_lld")"
  if [ "$elf_clang_version" != "$ELF_PINNED_CLANG" ] || [ "$elf_lld_version" != "$ELF_PINNED_LLD" ]; then
    echo "notice: ELF fixtures not installed: built with clang ${elf_clang_version:-unknown} and lld ${elf_lld_version:-unknown}, but the manifest pins clang $ELF_PINNED_CLANG and lld $ELF_PINNED_LLD" >&2
    rm -rf "$elf_tmp"
    return 0
  fi
  for elf_name in elf-aarch64-sample elf-x86_64-sample elf-x86_64-strings elf-plt-x86_64 elf-plt-x86_64-ibt elf-plt-aarch64 elf-x86_64-versioned; do
    mv "$elf_tmp/$elf_name" "$BIN/$elf_name"
  done
  rm -rf "$elf_tmp"
  elf_status=0
  for elf_name in elf-aarch64-sample elf-x86_64-sample elf-x86_64-strings elf-plt-x86_64 elf-plt-x86_64-ibt elf-plt-aarch64 elf-x86_64-versioned; do
    expected_hash="$(print_manifest | awk -v n="$elf_name" '$2 == n { print $1 }')"
    actual_hash="$(sha256_file "$BIN/$elf_name")"
    if [ "$actual_hash" != "$expected_hash" ]; then
      echo "hash mismatch: $elf_name" >&2
      echo "  expected: $expected_hash" >&2
      echo "  actual:   $actual_hash" >&2
      elf_status=1
    fi
  done
  return "$elf_status"
}

# Mach-O fixtures that the LLVM linker (ld64.lld) can build on any host,
# with the special two-level library ordinals: dynamic-lookup-classic and
# dynamic-lookup-chained (`-undefined dynamic_lookup`, ordinal 0xfe, with
# classic bind opcodes and with chained fixups) and bundle-loader-plugin
# (`-bundle -bundle_loader`, ordinal 0xff, chained fixups), plus
# dual-slot-lookup and dual-slot-plugin (classic binds; one symbol is both
# called and stored in data, so it has two bind slots; dual-slot-flat is the
# same source linked `-flat_namespace`), chained-many-libs
# (200 libraries, chained fixups) and classic-many-libs (254 libraries,
# classic binds), and classic-many-libs-fold (254 libraries; `_ml_F7` is looked
# up dynamically, `_ml_f7` is bound from library 7), and same-lib-fold-classic
# and same-lib-fold-chained (one library exports `_exit_like`, `__exit_like` and
# `_Exit_like`; the executable calls all three), dynamic-lookup-fold-classic
# and dynamic-lookup-fold-chained (`_F9` and `__f9` looked up dynamically) and
# same-lib-fold-flat-classic and same-lib-fold-flat-chained (the three names
# above, linked `-flat_namespace` with no library), and same-lib-fold.o (the
# object file of the executable source, with the three names undefined). No SDK is
# needed: the sources name no library. Like the ELF fixtures they are
# installed only when clang and ld64.lld have the pinned versions.
build_lld_macho_fixtures() {
  lm_clang="${ELF_CLANG:-$(command -v clang 2>/dev/null || true)}"
  lm_lld="${LD64_LLD:-$(command -v ld64.lld 2>/dev/null || command -v ld64.lld-18 2>/dev/null || true)}"
  if [ -z "$lm_clang" ] || [ -z "$lm_lld" ]; then
    echo "notice: lld Mach-O fixtures skipped (need clang and ld64.lld on PATH)" >&2
    return 0
  fi
  lm_tmp="$(mktemp_dir lld-macho-build)"
  lm_triple="arm64-apple-macos13.0"
  lm_link() { "$lm_lld" -arch arm64 -platform_version macos 13.0 13.0 "$@"; }
  # 254 dylibs. The first 200 make the chained import library ordinals reach
  # past 127 (chained-many-libs); all 254 make the dynamic lookup ordinal
  # 0xfe ambiguous (classic-many-libs: `_ml_f254` is bound from library 254,
  # `_ml_missing` by dynamic lookup).
  lm_build_many_libs() {
    lm_libs=""
    lm_libs200=""
    lm_i=1
    while [ "$lm_i" -le 254 ]; do
      "$lm_clang" --target="$lm_triple" -DNAME="ml_f$lm_i" -c many-libs-lib.c -o "$lm_tmp/ml$lm_i.o" \
        && lm_link -dylib -install_name "@rpath/libml$lm_i.dylib" -undefined dynamic_lookup -o "$lm_tmp/libml$lm_i.dylib" "$lm_tmp/ml$lm_i.o" \
        || return 1
      lm_libs="$lm_libs -lml$lm_i"
      if [ "$lm_i" -le 200 ]; then
        lm_libs200="$lm_libs"
      fi
      lm_i=$((lm_i + 1))
    done
    "$lm_clang" --target="$lm_triple" -c many-libs.c -o "$lm_tmp/ml.o" \
      && lm_link -fixup_chains -undefined dynamic_lookup -e _main -L"$lm_tmp" $lm_libs200 -o "$lm_tmp/chained-many-libs" "$lm_tmp/ml.o" \
      && "$lm_clang" --target="$lm_triple" -c many-libs-254.c -o "$lm_tmp/ml254.o" \
      && lm_link -no_fixup_chains -undefined dynamic_lookup -e _main -L"$lm_tmp" $lm_libs -o "$lm_tmp/classic-many-libs" "$lm_tmp/ml254.o" \
      && lm_link -fixup_chains -undefined dynamic_lookup -e _main -L"$lm_tmp" $lm_libs -o "$lm_tmp/chained-many-libs-254" "$lm_tmp/ml254.o" \
      && "$lm_clang" --target="$lm_triple" -c many-libs-fold.c -o "$lm_tmp/mlfold.o" \
      && lm_link -no_fixup_chains -undefined dynamic_lookup -e _main -L"$lm_tmp" $lm_libs -o "$lm_tmp/classic-many-libs-fold" "$lm_tmp/mlfold.o"
  }
  # One library, three names of it that fold to one name (same-lib-fold-*).
  lm_build_same_lib_fold() {
    "$lm_clang" --target="$lm_triple" -c same-lib-fold-lib.c -o "$lm_tmp/slfl.o" \
      && lm_link -dylib -install_name "@rpath/libslf.dylib" -o "$lm_tmp/libslf.dylib" "$lm_tmp/slfl.o" \
      && "$lm_clang" --target="$lm_triple" -c same-lib-fold.c -o "$lm_tmp/slf.o" \
      && cp "$lm_tmp/slf.o" "$lm_tmp/same-lib-fold.o" \
      && lm_link -no_fixup_chains -undefined dynamic_lookup -e _main -L"$lm_tmp" -lslf -o "$lm_tmp/same-lib-fold-classic" "$lm_tmp/slf.o" \
      && lm_link -fixup_chains -e _main -L"$lm_tmp" -lslf -o "$lm_tmp/same-lib-fold-chained" "$lm_tmp/slf.o" \
      && lm_link -flat_namespace -undefined suppress -no_fixup_chains -e _main -o "$lm_tmp/same-lib-fold-flat-classic" "$lm_tmp/slf.o" \
      && lm_link -flat_namespace -undefined suppress -fixup_chains -e _main -o "$lm_tmp/same-lib-fold-flat-chained" "$lm_tmp/slf.o" \
      && "$lm_clang" --target="$lm_triple" -c dynamic-lookup-fold.c -o "$lm_tmp/dlf.o" \
      && lm_link -undefined dynamic_lookup -no_fixup_chains -e _main -o "$lm_tmp/dynamic-lookup-fold-classic" "$lm_tmp/dlf.o" \
      && lm_link -undefined dynamic_lookup -fixup_chains -e _main -o "$lm_tmp/dynamic-lookup-fold-chained" "$lm_tmp/dlf.o"
  }
  if ! ( cd "$SRC" \
    && "$lm_clang" --target="$lm_triple" -c dynamic-lookup.c -o "$lm_tmp/dl.o" \
    && lm_link -undefined dynamic_lookup -no_fixup_chains -e _main -o "$lm_tmp/dynamic-lookup-classic" "$lm_tmp/dl.o" \
    && lm_link -undefined dynamic_lookup -fixup_chains -e _main -o "$lm_tmp/dynamic-lookup-chained" "$lm_tmp/dl.o" \
    && "$lm_clang" --target="$lm_triple" -c bundle-host.c -o "$lm_tmp/host.o" \
    && lm_link -undefined dynamic_lookup -export_dynamic -no_fixup_chains -e _main -o "$lm_tmp/host" "$lm_tmp/host.o" \
    && "$lm_clang" --target="$lm_triple" -c bundle-plugin.c -o "$lm_tmp/plugin.o" \
    && lm_link -bundle -bundle_loader "$lm_tmp/host" -fixup_chains -o "$lm_tmp/bundle-loader-plugin" "$lm_tmp/plugin.o" \
    && "$lm_clang" --target="$lm_triple" -c dual-slot-lookup.c -o "$lm_tmp/ds.o" \
    && lm_link -undefined dynamic_lookup -no_fixup_chains -e _main -o "$lm_tmp/dual-slot-lookup" "$lm_tmp/ds.o" \
    && lm_link -flat_namespace -undefined suppress -no_fixup_chains -e _main -o "$lm_tmp/dual-slot-flat" "$lm_tmp/ds.o" \
    && "$lm_clang" --target="$lm_triple" -c dual-slot-host.c -o "$lm_tmp/dsh.o" \
    && lm_link -undefined dynamic_lookup -export_dynamic -no_fixup_chains -e _main -o "$lm_tmp/dual-slot-host" "$lm_tmp/dsh.o" \
    && "$lm_clang" --target="$lm_triple" -c dual-slot-plugin.c -o "$lm_tmp/dsp.o" \
    && lm_link -bundle -bundle_loader "$lm_tmp/dual-slot-host" -undefined dynamic_lookup -no_fixup_chains -o "$lm_tmp/dual-slot-plugin" "$lm_tmp/dsp.o" \
    && lm_build_many_libs \
    && lm_build_same_lib_fold )
  then
    echo "notice: lld Mach-O fixtures skipped (the build failed)" >&2
    rm -rf "$lm_tmp"
    return 0
  fi
  lm_clang_version="$(elf_tool_version "$lm_clang")"
  lm_lld_version="$(elf_tool_version "$lm_lld")"
  if [ "$lm_clang_version" != "$ELF_PINNED_CLANG" ] || [ "$lm_lld_version" != "$ELF_PINNED_LLD" ]; then
    echo "notice: lld Mach-O fixtures not installed: built with clang ${lm_clang_version:-unknown} and lld ${lm_lld_version:-unknown}, but the manifest pins clang $ELF_PINNED_CLANG and lld $ELF_PINNED_LLD" >&2
    rm -rf "$lm_tmp"
    return 0
  fi
  lm_status=0
  for lm_name in dynamic-lookup-classic dynamic-lookup-chained bundle-loader-plugin dual-slot-lookup dual-slot-plugin dual-slot-flat chained-many-libs classic-many-libs chained-many-libs-254 classic-many-libs-fold same-lib-fold-classic same-lib-fold-chained same-lib-fold-flat-classic same-lib-fold-flat-chained same-lib-fold.o dynamic-lookup-fold-classic dynamic-lookup-fold-chained; do
    mv "$lm_tmp/$lm_name" "$BIN/$lm_name"
    expected_hash="$(print_manifest | awk -v n="$lm_name" '$2 == n { print $1 }')"
    actual_hash="$(sha256_file "$BIN/$lm_name")"
    if [ "$actual_hash" != "$expected_hash" ]; then
      echo "hash mismatch: $lm_name" >&2
      echo "  expected: $expected_hash" >&2
      echo "  actual:   $actual_hash" >&2
      lm_status=1
    fi
  done
  rm -rf "$lm_tmp"
  return "$lm_status"
}

detect_macos_build_tools() {
  if [ "$HOST_OS" != "Darwin" ]; then
    die "fixture rebuild is macOS-only (host: ${HOST_OS}/${HOST_ARCH}); use '--check' or '--manifest' on this host"
  fi

  if ! command -v xcrun >/dev/null 2>&1; then
    die "fixture rebuild requires 'xcrun' (install Xcode Command Line Tools)"
  fi

  if ! SDKROOT="$(xcrun --show-sdk-path 2>/dev/null)"; then
    die "unable to resolve macOS SDK path via 'xcrun --show-sdk-path'"
  fi
  if [ -z "$SDKROOT" ]; then
    die "xcrun reported an empty SDK path via 'xcrun --show-sdk-path'"
  fi

  if ! CLANG="$(xcrun --find clang 2>/dev/null)"; then
    if command -v clang >/dev/null 2>&1; then
      CLANG="$(command -v clang)"
      warn "xcrun could not locate clang; falling back to PATH clang: $CLANG"
    else
      die "unable to locate clang via xcrun or PATH"
    fi
  fi

  if ! STRIP="$(xcrun --find strip 2>/dev/null)"; then
    if command -v strip >/dev/null 2>&1; then
      STRIP="$(command -v strip)"
      warn "xcrun could not locate strip; falling back to PATH strip: $STRIP"
    else
      die "unable to locate strip via xcrun or PATH"
    fi
  fi

  if [ ! -x "$CLANG" ]; then
    die "resolved clang is not executable: $CLANG"
  fi

  if [ ! -x "$STRIP" ]; then
    die "resolved strip is not executable: $STRIP"
  fi

  if ! PYTHON3_BIN="$(command -v python3 2>/dev/null)"; then
    die "fixture rebuild requires python3"
  fi

  if ! "$PYTHON3_BIN" -c 'import sys; sys.exit(0)' >/dev/null 2>&1; then
    die "fixture rebuild requires invocable python3 (python3 -c 'import sys; sys.exit(0)' failed)"
  fi

  if ! NM_BIN="$(command -v nm 2>/dev/null)"; then
    die "fixture rebuild requires nm"
  fi

  if [ ! -x "$NM_BIN" ]; then
    die "resolved nm is not executable: $NM_BIN"
  fi

  if ! SWIFTC="$(xcrun --find swiftc 2>/dev/null)"; then
    if command -v swiftc >/dev/null 2>&1; then
      SWIFTC="$(command -v swiftc)"
      warn "xcrun could not locate swiftc; falling back to PATH swiftc: $SWIFTC"
    else
      die "unable to locate swiftc via xcrun or PATH"
    fi
  fi

  if [ ! -x "$SWIFTC" ]; then
    die "resolved swiftc is not executable: $SWIFTC"
  fi
}

build_fixtures() {
  DSYMUTIL="${DSYMUTIL:-$(xcrun --find dsymutil 2>/dev/null || echo dsymutil)}"
  detect_macos_build_tools

  mkdir -p "$BIN"
  dup_tmp="$(mktemp_dir dup-build)"
  arm64e_tmp="$(mktemp_file arm64e-sample)"
  trap 'rm -rf "$dup_tmp"; rm -f "$arm64e_tmp" "$BIN/duplicate-symbol-ordinal.base"' EXIT INT TERM

  "$CLANG" \
    -arch arm64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    "$SRC/hello.c" \
    -o "$BIN/arm64-symbolized"

  # v2: the same program one revision later (helper +7, helper(2),
  # compares against 12) — the pseudocode-diff fixture pair.
  "$CLANG" \
    -arch arm64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    "$SRC/hello-v2.c" \
    -o "$BIN/arm64-symbolized-v2"

  # v3: helper restructured (multiply added) — the fuzzy-matching
  # fixture pair (shape-exact fails, n-gram similarity holds).
  "$CLANG" \
    -arch arm64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    "$SRC/hello-v3.c" \
    -o "$BIN/arm64-symbolized-v3"

  # DWARF fixture: -g object linked explicitly (dsymutil needs the
  # .o to survive) plus its dSYM bundle — Apple's linked executables
  # drop __DWARF, the bundle carries it.
  "$CLANG" \
    -arch arm64 -g \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    -c "$SRC/hello-dwarf.c" \
    -o "$BIN/hello-dwarf.o"
  "$CLANG" \
    -arch arm64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    "$BIN/hello-dwarf.o" \
    -o "$BIN/arm64-symbolized-dwarf"
  "$DSYMUTIL" "$BIN/arm64-symbolized-dwarf" -o "$BIN/arm64-symbolized-dwarf.dSYM"

  cp "$BIN/arm64-symbolized" "$BIN/arm64-stripped"
  "$STRIP" -S -x "$BIN/arm64-stripped"

  "$CLANG" \
    -arch arm64 \
    -arch x86_64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    "$SRC/hello.c" \
    -o "$BIN/universal-hello"

  if "$CLANG" \
    -arch arm64e \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    "$SRC/hello.c" \
    -o "$arm64e_tmp"
  then
    mv "$arm64e_tmp" "$BIN/arm64e-sample"
  else
    rm -f "$arm64e_tmp"
    if [ -f "$BIN/arm64e-sample" ]; then
      echo "warning: arm64e build unavailable; preserving existing fixture" >&2
    else
      echo "warning: arm64e build unavailable and no existing fixture is present" >&2
    fi
  fi

  "$CLANG" \
    -arch x86_64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    "$SRC/hello.c" \
    -o "$BIN/x86_64-only-hello"

  "$CLANG" \
    -arch arm64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    "$SRC/import-rich.c" \
    -o "$BIN/import-rich"

  "$CLANG" \
    -arch arm64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    -Wl,-no_fixup_chains \
    "$SRC/import-rich.c" \
    -o "$BIN/import-lazy"

  "$CLANG" \
    -arch arm64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    -O2 \
    "$SRC/semantic-switch.c" \
    -o "$BIN/semantic-switch"

  "$CLANG" \
    -arch arm64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    -fcommon \
    -Wl,-flat_namespace \
    "$SRC/bss-flat-sample.c" \
    -o "$BIN/bss-flat-sample"

  "$CLANG" \
    -arch arm64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    -Wl,-no_fixup_chains \
    "$SRC/lazy-got-sample.c" \
    -o "$BIN/lazy-got-sample"

  # Ad-hoc signed with an entitlements file that nests a dictionary and an
  # array, for the entitlement reader.
  "$CLANG" \
    -arch arm64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    "$SRC/hello.c" \
    -o "$BIN/entitled-sample"
  /usr/bin/codesign --force --sign - \
    --entitlements "$SRC/entitled-sample.entitlements" \
    "$BIN/entitled-sample"

  "$CLANG" \
    -arch arm64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    -O2 \
    "$SRC/export-kinds.c" \
    "$SRC/export-absolute.s" \
    -Wl,-exported_symbol,_exported_regular \
    -Wl,-exported_symbol,_exported_weak \
    -Wl,-exported_symbol,_exported_tls \
    -Wl,-exported_symbol,_exported_absolute \
    -o "$BIN/export-kinds"

  "$CLANG" \
    -arch arm64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    -O2 \
    -Wl,-no_fixup_chains \
    -Wl,-exported_symbol,_exported_gamma \
    "$SRC/indirect-dispatch.c" \
    -o "$BIN/indirect-dispatch"

  "$CLANG" \
    -arch arm64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    -O2 \
    -Wl,-no_fixup_chains \
    -Wl,-exported_symbol,_relative_exported_gamma \
    "$SRC/relative-dispatch.s" \
    -o "$BIN/relative-dispatch"

  "$CLANG" \
    -arch arm64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    -framework Foundation \
    "$SRC/objc-sample.m" \
    -o "$BIN/objc-sample"

  "$SWIFTC" \
    -target arm64-apple-macosx13.0 \
    -sdk "$SDKROOT" \
    -module-name DamselSwiftSample \
    "$SRC/swift-sample.swift" \
    -o "$BIN/swift-sample"

  ROOT_BIN="$BIN" NM_BIN="$NM_BIN" "$PYTHON3_BIN" - <<'PY'
from pathlib import Path
import os
import struct
import subprocess

MH_MAGIC_64 = 0xfeedfacf
LC_SEGMENT_64 = 0x19

root = Path(os.environ["ROOT_BIN"])
src = root / "objc-sample"
out = root / "malformed-objc-protocol-list"
data = bytearray(src.read_bytes())

def find_symbol_address(path: Path, name: str) -> int:
    nm_bin = os.environ.get("NM_BIN", "nm")
    output = subprocess.check_output([nm_bin, "-a", str(path)], text=True)
    for line in output.splitlines():
        parts = line.split()
        if len(parts) >= 3 and parts[-1] == name:
            return int(parts[0], 16)
    raise SystemExit(f"missing symbol: {name}")

def va_to_file_offset(buf: bytearray, address: int) -> int:
    magic, = struct.unpack_from("<I", buf, 0)
    if magic != MH_MAGIC_64:
        raise SystemExit("unexpected Mach-O magic")
    ncmds, = struct.unpack_from("<I", buf, 16)
    offset = 32
    for _ in range(ncmds):
        cmd, cmdsize = struct.unpack_from("<II", buf, offset)
        if cmd == LC_SEGMENT_64:
            nsects, = struct.unpack_from("<I", buf, offset + 64)
            section_offset = offset + 72
            for _ in range(nsects):
                addr, size = struct.unpack_from("<QQ", buf, section_offset + 32)
                file_offset, = struct.unpack_from("<I", buf, section_offset + 48)
                if addr <= address < addr + size:
                    return file_offset + (address - addr)
                section_offset += 80
        offset += cmdsize
    raise SystemExit(f"address not mapped: {address:#x}")

symbol = "__OBJC_CLASS_PROTOCOLS_$_Speaker(Diagnostics)"
symbol_address = find_symbol_address(src, symbol)
protocol_list_offset = va_to_file_offset(data, symbol_address)
struct.pack_into("<Q", data, protocol_list_offset, 0x200)
out.write_bytes(data)
PY

  "$CLANG" \
    -arch arm64 \
    -dynamiclib \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    -Wl,-install_name,@rpath/libdupalpha.dylib \
    "$SRC/dup-alpha.c" \
    -o "$dup_tmp/libdupalpha.dylib"

  "$CLANG" \
    -arch arm64 \
    -dynamiclib \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    -Wl,-install_name,@rpath/libdupbeta.dylib \
    "$SRC/dup-beta.c" \
    -o "$dup_tmp/libdupbeta.dylib"

  "$CLANG" \
    -arch arm64 \
    -isysroot "$SDKROOT" \
    -mmacosx-version-min=13.0 \
    "$SRC/duplicate-symbol-main.c" \
    -L"$dup_tmp" \
    -ldupalpha \
    -ldupbeta \
    -Wl,-rpath,@loader_path \
    -o "$BIN/duplicate-symbol-ordinal.base"

  head -c 256 "$BIN/arm64-symbolized" > "$BIN/malformed-truncated"

  ROOT_BIN="$BIN" "$PYTHON3_BIN" - <<'PY'
from pathlib import Path
import struct
import os

root = Path(os.environ["ROOT_BIN"])
src = root / "import-lazy"
base = bytearray(src.read_bytes())

MH_MAGIC_64 = 0xfeedfacf
LC_SEGMENT_64 = 0x19
LC_DYSYMTAB = 0xB

def parse_layout(buf):
    magic, = struct.unpack_from("<I", buf, 0)
    if magic != MH_MAGIC_64:
        raise SystemExit("unexpected Mach-O magic")

    ncmds, = struct.unpack_from("<I", buf, 16)
    offset = 32
    dysymtab = None
    sections = {}
    for _ in range(ncmds):
        cmd, cmdsize = struct.unpack_from("<II", buf, offset)
        if cmd == LC_DYSYMTAB:
            indirectsymoff = struct.unpack_from("<I", buf, offset + 56)[0]
            dysymtab = {"offset": offset, "indirectsymoff": indirectsymoff}
        elif cmd == LC_SEGMENT_64:
            segname = bytes(buf[offset + 8:offset + 24]).split(b"\x00", 1)[0].decode("ascii", "ignore")
            nsects, = struct.unpack_from("<I", buf, offset + 64)
            section_offset = offset + 72
            for _ in range(nsects):
                sectname = bytes(buf[section_offset:section_offset + 16]).split(b"\x00", 1)[0].decode("ascii", "ignore")
                size, = struct.unpack_from("<Q", buf, section_offset + 40)
                sections[(segname, sectname)] = {"offset": section_offset, "size": size}
                section_offset += 80
        offset += cmdsize
    if dysymtab is None:
        raise SystemExit("LC_DYSYMTAB not found")
    return dysymtab, sections

dysymtab, sections = parse_layout(base)

broken_indirect = bytearray(base)
struct.pack_into("<I", broken_indirect, dysymtab["indirectsymoff"], 0xFFFFFFFE)
(root / "malformed-dysymtab-indirect").write_bytes(broken_indirect)

helper_key = ("__TEXT", "__stub_helper")
if helper_key not in sections:
    raise SystemExit("missing __TEXT,__stub_helper section")
helper = sections[helper_key]
broken_helper = bytearray(base)
struct.pack_into("<Q", broken_helper, helper["offset"] + 40, 8)
(root / "malformed-stub-helper-size").write_bytes(broken_helper)

stub_key = ("__TEXT", "__stubs")
if stub_key not in sections:
    raise SystemExit("missing __TEXT,__stubs section")
stub = sections[stub_key]
broken_stub = bytearray(base)
struct.pack_into("<I", broken_stub, stub["offset"] + 68, 1)
(root / "malformed-stub-reserved2").write_bytes(broken_stub)
PY

  ROOT_BIN="$BIN" "$PYTHON3_BIN" - <<'PY'
from pathlib import Path
import struct
import os

root = Path(os.environ["ROOT_BIN"])
base_path = root / "duplicate-symbol-ordinal.base"
out_path = root / "duplicate-symbol-ordinal"
data = bytearray(base_path.read_bytes())

MH_MAGIC_64 = 0xfeedfacf
LC_SYMTAB = 0x2
N_UNDF = 0x0
N_EXT = 0x1

magic, = struct.unpack_from("<I", data, 0)
if magic != MH_MAGIC_64:
    raise SystemExit("unexpected Mach-O magic")

ncmds, = struct.unpack_from("<I", data, 16)
offset = 32
symtab = None
for _ in range(ncmds):
    cmd, cmdsize = struct.unpack_from("<II", data, offset)
    if cmd == LC_SYMTAB:
        symoff, nsyms, stroff, strsize = struct.unpack_from("<IIII", data, offset + 8)
        symtab = (symoff, nsyms, stroff, strsize)
        break
    offset += cmdsize

if symtab is None:
    raise SystemExit("LC_SYMTAB not found")

symoff, nsyms, stroff, strsize = symtab

def symbol_name(n_strx):
    if n_strx >= strsize:
        return ""
    start = stroff + n_strx
    end = data.find(b"\x00", start, stroff + strsize)
    if end < 0:
        end = stroff + strsize
    return data[start:end].decode("utf-8", "ignore")

alpha = None
beta = None
for index in range(nsyms):
    entry = symoff + index * 16
    n_strx, n_type = struct.unpack_from("<IB", data, entry)
    n_type_bits = n_type & 0x0E
    is_external = (n_type & N_EXT) != 0
    if not is_external or n_type_bits != N_UNDF:
        continue
    name = symbol_name(n_strx)
    if name == "_dup_shared_alpha":
        alpha = (entry, n_strx)
    elif name == "_dup_shared_beta":
        beta = (entry, n_strx)

if alpha is None or beta is None:
    raise SystemExit("expected undefined symbols not found")

struct.pack_into("<I", data, beta[0], alpha[1])
out_path.write_bytes(data)
PY

  rm -f "$BIN/duplicate-symbol-ordinal.base"
  rm -f "$arm64e_tmp"
  rm -rf "$dup_tmp"
  trap - EXIT INT TERM

  build_elf_fixtures
  build_lld_macho_fixtures
}

print_help() {
  cat <<'EOF'
Usage:
  fixtures/build-fixtures.sh                  Rebuild fixtures (macOS + Xcode only).
  fixtures/build-fixtures.sh --elf            Rebuild the ELF64 and lld Mach-O fixtures (clang + ld.lld, any host).
  fixtures/build-fixtures.sh --check          Portable drift check for fixture/corpus hashes.
  fixtures/build-fixtures.sh --manifest       Print fixture hash manifest.
  fixtures/build-fixtures.sh --manifest-corpus
                                              Print export-trie corpus hash manifest.
  fixtures/build-fixtures.sh --manifest-shared-cache
                                              Print shared-cache corpus hash manifest.
  fixtures/build-fixtures.sh --manifest-all   Print all manifests with section headers.

Modes:
  portable drift check    --check
  manifest display        --manifest | --manifest-corpus | --manifest-shared-cache | --manifest-all
  macOS-only rebuild      (no argument; includes the ELF64 rebuild)
  ELF64 rebuild           --elf
EOF
}

case "${1:-}" in
  --check)
    check_fixtures
    ;;
  --elf)
    mkdir -p "$BIN"
    build_elf_fixtures
    build_lld_macho_fixtures
    ;;
  --manifest)
    print_manifest
    ;;
  --manifest-corpus)
    print_export_trie_corpus_manifest
    ;;
  --manifest-shared-cache)
    print_shared_cache_corpus_manifest
    ;;
  --manifest-all)
    cat <<'EOF'
# fixtures
EOF
    print_manifest
    cat <<'EOF'
# export-trie-corpus
EOF
    print_export_trie_corpus_manifest
    cat <<'EOF'
# shared-cache-corpus
EOF
    print_shared_cache_corpus_manifest
    ;;
  --help|-h)
    print_help
    ;;
  "")
    build_fixtures
    ;;
  *)
    echo "unknown argument: $1" >&2
    exit 2
    ;;
esac
