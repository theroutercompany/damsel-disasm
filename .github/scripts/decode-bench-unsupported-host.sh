#!/usr/bin/env bash
# Called from .github/workflows/verify.yml. Inputs come from the environment:
# EXPECTED_BENCH_RUNTIME_STATUS.

set -euo pipefail
tmpdir="$(mktemp -d)"
trap 'rm -rf "${tmpdir}"' EXIT

# Build once so the empty-stderr assertion below sees doctor
# output only (fresh `cargo run` puts compile warnings on stderr).
cargo build -q -p damsel-cli
damsel_bin="target/debug/damsel-cli"

set +e
"${damsel_bin}" doctor --check "bench-runtime" --require-status "supported" >"${tmpdir}/strict.stdout" 2>"${tmpdir}/strict.stderr"
strict_status=$?
set -e
if [[ "${strict_status}" -ne 2 ]]; then
  echo "expected strict bench-runtime check to fail with exit 2 on unsupported-host smoke lane" >&2
  cat "${tmpdir}/strict.stdout" >&2 || true
  cat "${tmpdir}/strict.stderr" >&2 || true
  exit 1
fi
grep -Eq "^(host_os:|Host:)" "${tmpdir}/strict.stdout"
[[ ! -s "${tmpdir}/strict.stderr" ]]

"${damsel_bin}" doctor --check "bench-runtime" --require-status "${EXPECTED_BENCH_RUNTIME_STATUS}"

cargo bench -p damsel-macho --bench decode_bench -- compatibility::unsupported_host_runtime_skip --warm-up-time 0.01 --measurement-time 0.02 --sample-size 10 | tee bench.log
grep -Fq "compatibility::unsupported_host_runtime_skip" bench.log
if grep -Fq "arm64_symbolized::__text" bench.log; then
  echo "unexpected runtime throughput benchmark on unsupported-host smoke lane" >&2
  exit 1
fi
if grep -Fq "import_lazy::__text:value_flow_on" bench.log; then
  echo "unexpected value-flow throughput benchmark on unsupported-host smoke lane" >&2
  exit 1
fi
