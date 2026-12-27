#!/usr/bin/env sh
set -eu

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
  printf 'Usage: %s <version|Unreleased> [changelog_path]\n' "$0" >&2
  exit 1
fi

RAW_VERSION="$1"
CHANGELOG="${2:-CHANGELOG.md}"
VERSION="${RAW_VERSION#v}"
VERSION="${VERSION#V}"

if [ ! -f "$CHANGELOG" ]; then
  printf 'ERROR: Changelog file not found: %s\n' "$CHANGELOG" >&2
  exit 1
fi

EXTRACTED="$(awk -v ver="$VERSION" '
  BEGIN {
    in_section = 0
    found = 0
    prefix = "## [" ver "]"
  }
  {
    if (index($0, "## [") == 1) {
      if (in_section) {
        exit
      }
      if (index($0, prefix) == 1) {
        next_ch = substr($0, length(prefix) + 1, 1)
        if (next_ch == "" || next_ch == " " || next_ch == "\t" || next_ch == "\r") {
          in_section = 1
          found = 1
          next
        }
      }
    }
    if (in_section) {
      if ($0 ~ /^\[[^]]+\]:[[:space:]]+https?:\/\//) {
        next
      }
      print $0
    }
  }
  END {
    if (!found) {
      exit 2
    }
  }
' "$CHANGELOG" | sed -e :a -e '/^[[:space:]]*$/{$d;N;ba' -e '}' | awk 'NF { seen = 1 } seen { print }')" || {
  rc=$?
  if [ "$rc" -eq 2 ]; then
    printf 'ERROR: Section "## [%s]" not found in %s\n' "$VERSION" "$CHANGELOG" >&2
  else
    printf 'ERROR: Failed to parse %s for version %s\n' "$CHANGELOG" "$VERSION" >&2
  fi
  exit 1
}

if [ -z "$(printf '%s' "$EXTRACTED" | tr -d '[:space:]')" ]; then
  printf 'ERROR: Section "## [%s]" in %s is missing or empty\n' "$VERSION" "$CHANGELOG" >&2
  exit 1
fi

printf '%s\n' "$EXTRACTED"
