#!/usr/bin/env bash
# Called from .github/workflows/verify.yml. Inputs come from the environment:
# EXPECTED_HOST_OS, EXPECTED_BENCH_RUNTIME_STATUS.

set -euo pipefail
case "$(uname -m)" in
  aarch64|arm64)
    export EXPECTED_HOST_ARCH="arm64"
    ;;
  x86_64|amd64)
    export EXPECTED_HOST_ARCH="x86_64"
    ;;
  *)
    echo "unexpected host architecture: $(uname -m)" >&2
    exit 1
    ;;
esac

status_rank() {
  case "$1" in
    supported)
      echo 0
      ;;
    supported-with-degraded-features)
      echo 1
      ;;
    unsupported)
      echo 2
      ;;
    *)
      echo "unexpected status: $1" >&2
      exit 1
      ;;
  esac
}

max_status() {
  local left="$1"
  local right="$2"
  if [[ "$(status_rank "${left}")" -ge "$(status_rank "${right}")" ]]; then
    echo "${left}"
  else
    echo "${right}"
  fi
}

hash_tool_usable() {
  local tool="$1"
  local path
  path="$(command -v "${tool}" 2>/dev/null || true)"
  if [[ -z "${path}" || ! -x "${path}" ]]; then
    return 1
  fi
  case "${tool}" in
    sha256sum)
      "${path}" /dev/null >/dev/null 2>&1
      ;;
    shasum)
      "${path}" -a 256 /dev/null >/dev/null 2>&1
      ;;
    openssl)
      "${path}" dgst -sha256 /dev/null >/dev/null 2>&1
      ;;
    *)
      return 1
      ;;
  esac
}

select_hash_tool() {
  local tool
  for tool in sha256sum shasum openssl; do
    if hash_tool_usable "${tool}"; then
      echo "${tool}"
      return 0
    fi
  done
  return 1
}

resolve_xcrun_or_path_tool() {
  local tool="$1"
  local candidate=""
  if command -v xcrun >/dev/null 2>&1; then
    candidate="$(xcrun --find "${tool}" 2>/dev/null || true)"
    if [[ -n "${candidate}" && -x "${candidate}" ]]; then
      echo "${candidate}"
      return 0
    fi
  fi
  candidate="$(command -v "${tool}" 2>/dev/null || true)"
  if [[ -n "${candidate}" && -x "${candidate}" ]]; then
    echo "${candidate}"
    return 0
  fi
  return 1
}

oracle_fixture_rebuild_status() {
  if [[ "${EXPECTED_HOST_OS}" != "macos" ]]; then
    echo "unsupported"
    return 0
  fi

  if ! command -v xcrun >/dev/null 2>&1; then
    echo "unsupported"
    return 0
  fi

  local sdkroot
  if ! sdkroot="$(xcrun --show-sdk-path 2>/dev/null)"; then
    echo "unsupported"
    return 0
  fi
  if [[ -z "${sdkroot}" ]]; then
    echo "unsupported"
    return 0
  fi

  if ! resolve_xcrun_or_path_tool clang >/dev/null; then
    echo "unsupported"
    return 0
  fi
  if ! resolve_xcrun_or_path_tool strip >/dev/null; then
    echo "unsupported"
    return 0
  fi

  if ! command -v python3 >/dev/null 2>&1; then
    echo "unsupported"
    return 0
  fi
  if ! python3 -c 'import sys; sys.exit(0)' >/dev/null 2>&1; then
    echo "unsupported"
    return 0
  fi

  local nm_path
  nm_path="$(command -v nm 2>/dev/null || true)"
  if [[ -z "${nm_path}" || ! -x "${nm_path}" ]]; then
    echo "unsupported"
    return 0
  fi

  echo "supported"
}

if [[ "${EXPECTED_HOST_OS}" == "macos" ]] || [[ "${EXPECTED_HOST_OS}" == "linux" && "${EXPECTED_HOST_ARCH}" =~ ^(x86_64|arm64)$ ]]; then
  export ORACLE_MACHO_ANALYSIS_STATUS="supported"
  export ORACLE_BENCH_COMPILE_STATUS="supported"
else
  export ORACLE_MACHO_ANALYSIS_STATUS="supported-with-degraded-features"
  export ORACLE_BENCH_COMPILE_STATUS="supported-with-degraded-features"
fi

export ORACLE_BENCH_RUNTIME_STATUS="${EXPECTED_BENCH_RUNTIME_STATUS}"
export ORACLE_BENCHMARK_STATUS="$(max_status "${ORACLE_BENCH_COMPILE_STATUS}" "${ORACLE_BENCH_RUNTIME_STATUS}")"

if ORACLE_SELECTED_HASH_TOOL="$(select_hash_tool 2>/dev/null)"; then
  export ORACLE_SELECTED_HASH_TOOL
  export ORACLE_FIXTURE_DRIFT_STATUS="supported"
else
  export ORACLE_SELECTED_HASH_TOOL=""
  export ORACLE_FIXTURE_DRIFT_STATUS="unsupported"
fi

export ORACLE_FIXTURE_REBUILD_STATUS="$(oracle_fixture_rebuild_status)"
export ORACLE_POLICY_CHECK_ALL="macho_analysis,fixture_rebuild,fixture_drift_check,bench_compile,bench_runtime"

cargo run -q -p damsel-cli -- --format json doctor > doctor.json
python3 - <<'PY'
import json
import os
from pathlib import Path

payload = json.loads(Path("doctor.json").read_text())
assert payload["schema_version"] == 1
assert payload["command"] == "doctor"
data = payload["data"]

required_top = {"host", "overall_status", "capabilities", "tools", "issues"}
assert set(data.keys()) == required_top
assert set(data["host"].keys()) == {"os", "architecture", "target_triple"}
assert set(data["capabilities"].keys()) == {
    "macho_analysis",
    "fixture_rebuild",
    "fixture_drift_check",
    "bench_compile",
    "bench_runtime",
    "benchmark",
}
assert set(data["tools"].keys()) == {
    "xcrun",
    "strip",
    "clang",
    "python3",
    "nm",
    "swiftc",
    "sdk_path_probe",
    "hash_tools",
    "selected_hash_tool",
}
assert set(data["tools"]["hash_tools"].keys()) == {"sha256sum", "shasum", "openssl"}

valid = {"supported", "supported-with-degraded-features", "unsupported"}
assert data["host"]["os"] == os.environ["EXPECTED_HOST_OS"]
assert data["host"]["architecture"] == os.environ["EXPECTED_HOST_ARCH"]
assert data["overall_status"] in valid

for tool_key in ["xcrun", "strip", "clang", "python3", "nm", "swiftc", "sdk_path_probe"]:
    assert set(data["tools"][tool_key].keys()) == {"detected", "usable", "path"}
    assert isinstance(data["tools"][tool_key]["detected"], bool)
    assert isinstance(data["tools"][tool_key]["usable"], bool)
    assert isinstance(data["tools"][tool_key]["path"], (str, type(None)))

for tool_key in ["sha256sum", "shasum", "openssl"]:
    assert set(data["tools"]["hash_tools"][tool_key].keys()) == {"detected", "usable", "path"}
    assert isinstance(data["tools"]["hash_tools"][tool_key]["detected"], bool)
    assert isinstance(data["tools"]["hash_tools"][tool_key]["usable"], bool)
    assert isinstance(data["tools"]["hash_tools"][tool_key]["path"], (str, type(None)))

for key, capability in data["capabilities"].items():
    assert set(capability.keys()) == {"status", "reasons"}
    assert capability["status"] in valid
    assert isinstance(capability["reasons"], list)
    if capability["status"] != "supported":
        assert capability["reasons"], f"{key} should include reasons when status={capability['status']}"

tools = data["tools"]
capabilities = data["capabilities"]

selected_hash_tool = tools["selected_hash_tool"]
expected_selected_hash_tool = os.environ.get("ORACLE_SELECTED_HASH_TOOL") or None
assert selected_hash_tool == expected_selected_hash_tool

def severity(status: str) -> int:
    return {"supported": 0, "supported-with-degraded-features": 1, "unsupported": 2}[status]

def max_status(*statuses: str) -> str:
    return max(statuses, key=severity)

expected_policy_check_set = [
    key.strip()
    for key in os.environ["ORACLE_POLICY_CHECK_ALL"].split(",")
    if key.strip()
]

policy = payload.get("policy") if isinstance(payload, dict) else None
if isinstance(policy, dict):
    check_all = policy.get("doctor_check_all")
    if isinstance(check_all, list):
        assert check_all == expected_policy_check_set

expected_macho_analysis = os.environ["ORACLE_MACHO_ANALYSIS_STATUS"]
expected_fixture_rebuild = os.environ["ORACLE_FIXTURE_REBUILD_STATUS"]
expected_fixture_drift_check = os.environ["ORACLE_FIXTURE_DRIFT_STATUS"]
expected_bench_compile = os.environ["ORACLE_BENCH_COMPILE_STATUS"]
expected_bench_runtime = os.environ["ORACLE_BENCH_RUNTIME_STATUS"]
expected_benchmark = os.environ["ORACLE_BENCHMARK_STATUS"]

expected_by_key = {
    "macho_analysis": expected_macho_analysis,
    "fixture_rebuild": expected_fixture_rebuild,
    "fixture_drift_check": expected_fixture_drift_check,
    "bench_compile": expected_bench_compile,
    "bench_runtime": expected_bench_runtime,
    "benchmark": expected_benchmark,
}
for key, expected in expected_by_key.items():
    assert capabilities[key]["status"] == expected, (key, capabilities[key]["status"], expected)

assert capabilities["benchmark"]["status"] == max_status(
    capabilities["bench_compile"]["status"],
    capabilities["bench_runtime"]["status"],
)

expected_overall = max_status(
    *(capabilities[key]["status"] for key in expected_policy_check_set),
)
assert data["overall_status"] == expected_overall

benchmark_reason_union = []
seen = set()
for key in ["bench_compile", "bench_runtime"]:
    for reason in capabilities[key]["reasons"]:
        reason_key = (reason["code"], reason["message"])
        if reason_key not in seen:
            benchmark_reason_union.append(reason)
            seen.add(reason_key)
assert capabilities["benchmark"]["reasons"] == benchmark_reason_union

issues_union = []
issues_seen = set()
for key in expected_policy_check_set:
    for reason in capabilities[key]["reasons"]:
        reason_key = (reason["code"], reason["message"])
        if reason_key not in issues_seen:
            issues_union.append(reason)
            issues_seen.add(reason_key)
assert data["issues"] == issues_union
PY
