#!/usr/bin/env bash
# Called from .github/workflows/verify.yml. Inputs come from the environment:
# EXPECTED_HOST_OS, EXPECTED_BENCH_RUNTIME_STATUS, CHECK_FIXTURE_REBUILD,
# EXPECT_STRICT_BENCH_RUNTIME_FAILURE.

set -euo pipefail
tmpdir="$(mktemp -d)"
trap 'rm -rf "${tmpdir}"' EXIT

# Build once: the empty-stderr contracts below assert on doctor
# output only, and a fresh `cargo run` emits compile warnings on
# stderr that would violate them.
cargo build -q -p damsel-cli
damsel_bin="target/debug/damsel-cli"

expect_threshold_failure() {
  local label="$1"
  shift
  local stdout_file="${tmpdir}/${label}.stdout"
  local stderr_file="${tmpdir}/${label}.stderr"
  set +e
  "$@" >"${stdout_file}" 2>"${stderr_file}"
  local status=$?
  set -e
  if [[ "${status}" -ne 2 ]]; then
    echo "expected exit code 2 for ${label}, got ${status}" >&2
    cat "${stdout_file}" >&2 || true
    cat "${stderr_file}" >&2 || true
    exit 1
  fi
  grep -Eq "^(host_os:|Host:)" "${stdout_file}" || {
    echo "expected doctor report on stdout for ${label}" >&2
    cat "${stdout_file}" >&2 || true
    exit 1
  }
  if [[ -s "${stderr_file}" ]]; then
    echo "expected empty stderr for ${label} threshold failure" >&2
    cat "${stderr_file}" >&2 || true
    exit 1
  fi
}

help_text="$("${damsel_bin}" doctor --help)"
grep -q -- "--check" <<<"${help_text}"
grep -q -- "macho-analysis" <<<"${help_text}"
grep -q -- "fixture-rebuild" <<<"${help_text}"
grep -q -- "fixture-drift-check" <<<"${help_text}"
grep -q -- "bench-compile" <<<"${help_text}"
grep -q -- "bench-runtime" <<<"${help_text}"

"${damsel_bin}" doctor --check "macho-analysis" --require-status "supported"
"${damsel_bin}" doctor --check "fixture-drift-check" --require-status "supported"
"${damsel_bin}" doctor --check "bench-compile" --require-status "supported"
if [[ "${CHECK_FIXTURE_REBUILD}" == "true" ]]; then
  "${damsel_bin}" doctor --check "fixture-rebuild" --require-status "supported"
else
  expect_threshold_failure "fixture_rebuild_strict" \
    "${damsel_bin}" doctor --check "fixture-rebuild" --require-status "supported"
fi
"${damsel_bin}" doctor --check "bench-runtime" --require-status "${EXPECTED_BENCH_RUNTIME_STATUS}"
if [[ "${EXPECT_STRICT_BENCH_RUNTIME_FAILURE}" == "true" ]]; then
  expect_threshold_failure "bench_runtime_strict" \
    "${damsel_bin}" doctor --check "bench-runtime" --require-status "supported"
fi
