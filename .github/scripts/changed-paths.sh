#!/usr/bin/env bash
# Decides which macOS jobs of verify.yml a run needs. Called from the
# `changes` job. Inputs come from the environment: EVENT_NAME, BASE_SHA,
# HEAD_SHA. Writes `macos_rust` and `swift_app` (true or false) to
# GITHUB_OUTPUT, and the decision to the job summary.
#
# Every doubt resolves to true: an event other than pull_request, a diff
# that git cannot compute, or an empty diff runs every job.
#
#   macos_rust  false only when every changed path is one that cannot change
#               how the Rust workspace builds or behaves on macOS: the Swift
#               app, documentation, Markdown, issue templates, release-note
#               templates, the PR-link and fixture-build workflows, and the
#               Node tests of the web UI (run on Linux by `web-ui`).
#   swift_app   true when a changed path is the app, one of the two CLI
#               files that build the JSON the app parses (ui.rs, output.rs),
#               the fixtures its end-to-end test uploads, the Cargo manifests
#               and config, or verify.yml and its scripts. Other Rust code
#               does not request the Swift job: a queued Swift job does not
#               hold a pull request that has no Swift and changes no output
#               the app parses (owner ruling, 2026-11-30). The push to main
#               runs it for every merge. Known gap: the `ui` flags the app
#               launches the CLI with are parsed in damsel-cli/src/main.rs,
#               and library crates supply values the server serializes; a
#               break there shows in the Swift job on main, not on the pull
#               request. Renames count as a delete plus an add, so the old
#               path is classified too.
#
# core.quotepath is off so a non-ASCII path is matched as written.
#
# Local check: .github/scripts/changed-paths.sh --classify < list-of-paths
# Tests:       .github/scripts/changed-paths.test.sh
set -euo pipefail

macos_rust_neutral() {
  case "$1" in
    # Fixture Markdown is hashed by the fixture manifest.
    fixtures/*) return 1 ;;
    damsel-app/*) return 0 ;;
    docs/*) return 0 ;;
    *.md) return 0 ;;
    .github/ISSUE_TEMPLATE/*) return 0 ;;
    .github/release-notes/*) return 0 ;;
    .github/workflows/pr-issue-link.yml) return 0 ;;
    .github/workflows/fixture-build.yml) return 0 ;;
    damsel-cli/ui/test/*) return 0 ;;
    *) return 1 ;;
  esac
}

swift_app_relevant() {
  case "$1" in
    damsel-app/*) return 0 ;;
    # The server routes and the JSON the app decodes.
    damsel-cli/src/ui.rs | damsel-cli/src/output.rs) return 0 ;;
    Cargo.toml | */Cargo.toml | Cargo.lock | .cargo/*) return 0 ;;
    # The end-to-end test uploads a fixture binary.
    fixtures/*) return 0 ;;
    .github/workflows/verify.yml | .github/scripts/*) return 0 ;;
    *) return 1 ;;
  esac
}

# Reads paths on stdin, prints "macos_rust=<bool>" and "swift_app=<bool>".
classify_paths() {
  local macos_rust=false swift_app=false any=false path
  while IFS= read -r path; do
    [ -n "${path}" ] || continue
    any=true
    if ! macos_rust_neutral "${path}"; then
      macos_rust=true
    fi
    if swift_app_relevant "${path}"; then
      swift_app=true
    fi
  done
  if [ "${any}" = false ]; then
    macos_rust=true
    swift_app=true
  fi
  echo "macos_rust=${macos_rust}"
  echo "swift_app=${swift_app}"
}

main() {
  local decision paths
  if [ "${EVENT_NAME:-}" != "pull_request" ] || [ -z "${BASE_SHA:-}" ] || [ -z "${HEAD_SHA:-}" ]; then
    decision=$'macos_rust=true\nswift_app=true'
    paths="(not a pull request: every job runs)"
  elif paths="$(git -c core.quotepath=off diff --name-only --no-renames "${BASE_SHA}...${HEAD_SHA}" 2>/dev/null)"; then
    decision="$(classify_paths <<<"${paths}")"
  else
    decision=$'macos_rust=true\nswift_app=true'
    paths="(git could not diff ${BASE_SHA}...${HEAD_SHA}: every job runs)"
  fi

  echo "${decision}"
  echo "${decision}" >>"${GITHUB_OUTPUT:-/dev/null}"
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    {
      echo "## macOS jobs for this run"
      echo
      echo '```'
      echo "${decision}"
      echo '```'
      echo
      echo "<details><summary>changed paths</summary>"
      echo
      echo '```'
      echo "${paths}"
      echo '```'
      echo "</details>"
    } >>"${GITHUB_STEP_SUMMARY}"
  fi
}

if [ "${1:-}" = "--classify" ]; then
  classify_paths
else
  main
fi
