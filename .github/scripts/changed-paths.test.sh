#!/usr/bin/env bash
# Checks the path rules of changed-paths.sh. Each case is a list of changed
# paths and the expected "macos_rust swift_app" pair.
set -euo pipefail

script="$(dirname "$0")/changed-paths.sh"
failures=0

check() {
  local expected="$1" actual
  shift
  actual="$(printf '%s\n' "$@" | bash "${script}" --classify | cut -d= -f2 | paste -sd' ' -)"
  if [ "${actual}" != "${expected}" ]; then
    echo "FAIL: $*"
    echo "  expected: ${expected}"
    echo "  actual:   ${actual}"
    failures=$((failures + 1))
  fi
}

# No paths at all: every job runs.
check "true true" ""

# The app alone needs only the Swift job.
check "false true" damsel-app/Sources/DamselAppCore/Stores/WorkbenchStore.swift
check "false false" docs/adr/ADR-0003-cross-platform-re-scope.md README.md
check "false false" damsel-cli/ui/test/format.test.mjs

# Output the app parses comes from these two files.
check "true true" damsel-cli/src/ui.rs
check "true true" damsel-cli/src/output.rs

# Rust that the app does not parse: the macOS checks run, Swift does not.
check "true false" damsel-cli/src/main.rs
check "true false" damsel-cli/src/mcp.rs damsel-cli/tests/ui_limits.rs
check "true false" damsel-core/src/model.rs
check "true false" damsel-macho/src/lib.rs damsel-elf/src/lib.rs
check "true false" damsel-decomp/src/lib.rs damsel-project/src/lib.rs
check "true false" damsel-recon-catalog/src/lib.rs
check "true false" damsel-cli/ui/app.js

# One relevant path is enough.
check "true true" damsel-core/src/model.rs damsel-cli/src/ui.rs
check "true true" damsel-decomp/src/lib.rs damsel-app/Package.swift

# Manifests, fixtures and the workflow itself keep both jobs.
check "true true" Cargo.lock
check "true true" Cargo.toml
check "true true" damsel-cli/Cargo.toml
check "true true" .cargo/config.toml
check "true true" fixtures/bin/arm64-symbolized
check "true true" fixtures/README.md
check "true true" .github/workflows/verify.yml
check "true true" .github/scripts/changed-paths.sh
check "false false" .github/workflows/fixture-build.yml
check "false false" .github/workflows/pr-issue-link.yml
check "false false" .github/ISSUE_TEMPLATE/change.md

# Every crate manifest counts, since a feature change there rebuilds the CLI.
check "true true" damsel-core/Cargo.toml

# Near misses stay out of the Swift rule.
check "true false" damsel-cli/tests/ui_api.rs
check "true false" damsel-cli/build.rs

if [ "${failures}" -ne 0 ]; then
  echo "${failures} case(s) failed"
  exit 1
fi
echo "all path rule cases passed"
