#!/usr/bin/env bash
# Print the body of the `## [VERSION]` section of a changelog: the lines
# after that heading up to the next `## [` heading or a link reference
# definition. Fails when the section is missing or has no non-blank line.
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "Usage: bin/changelog-section.sh <CHANGELOG.md> <version>" >&2
  exit 1
fi

body="$(awk -v head="## [$2]" '
  index($0, head) == 1 && (length($0) == length(head) || substr($0, length(head) + 1, 1) == " ") { on = 1; next }
  on && /^## \[/ { exit }
  on && /^\[[^]]+\]: / { exit }
  on { print }
' "$1")"

if ! grep -q '[^[:space:]]' <<<"$body"; then
  echo "$1 has no non-empty '## [$2]' section" >&2
  exit 1
fi
printf '%s\n' "$body"
