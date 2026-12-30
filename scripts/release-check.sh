#!/usr/bin/env bash
# Release guard: tag == workspace version == CHANGELOG section,
# plus the docs size guard. Run before tagging; CI/release confirm.
# Usage: scripts/release-check.sh [vX.Y.Z]
#   With a tag argument (or GITHUB_REF_NAME set to one) the tag must
#   match workspace.package.version and a "## X.Y.Z" CHANGELOG
#   section must exist and be non-empty (the release workflow
#   extracts exactly that section as the notes).
#   Without one, checks version/changelog consistency only and
#   reports whether the changelog is still Unreleased.
set -euo pipefail
cd "$(dirname "$0")/.."

fail() { echo "release-check: $*" >&2; exit 1; }

version="$(awk '
  /^\[workspace\.package\]/ { in_pkg = 1; next }
  /^\[/ { in_pkg = 0 }
  in_pkg && /^version = / { gsub(/"/, "", $3); print $3; exit }
' Cargo.toml)"
[ -n "$version" ] || fail "workspace.package.version not found in Cargo.toml"

tag="${1:-${GITHUB_REF_NAME:-}}"
if [ -n "$tag" ]; then
  [ "$tag" = "v$version" ] ||
    fail "tag $tag != workspace version v$version (bump Cargo.toml or retag)"
  notes="$(awk -v v="$version" '
    $0 ~ "^## " v { on = 1; next }
    on && /^## / { exit }
    on { print }
  ' CHANGELOG.md)"
  [ -n "$(printf '%s' "$notes" | tr -d '[:space:]')" ] ||
    fail "no non-empty '## $version' section in CHANGELOG.md (roll Unreleased first)"
  echo "release-check: tag $tag == version $version == CHANGELOG section"
else
  if grep -q '^## Unreleased' CHANGELOG.md; then
    echo "release-check: version $version, CHANGELOG still Unreleased (roll it before tagging)"
  else
    grep -q "^## $version" CHANGELOG.md ||
      fail "CHANGELOG has neither Unreleased nor a '## $version' section"
    echo "release-check: version $version == CHANGELOG section (no tag given)"
  fi
fi

# Docs size guard: PORTING/CHANGELOG are final-state documents, not
# diaries. Raise a limit deliberately in the same change that needs
# it (e.g. CHANGELOG as released sections accumulate).
check_lines() { # file limit
  lines="$(wc -l < "$1")"
  [ "$lines" -le "$2" ] ||
    fail "$1 is $lines lines (limit $2) — condense to final state, do not diary"
}
check_lines docs/PORTING.md 260
check_lines CHANGELOG.md 400
check_lines docs/rtk/README.md 160
check_lines README.md 220
echo "release-check: docs within size limits"
echo "release-check: ok"
