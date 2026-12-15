#!/usr/bin/env bash
# Release gate: the fallback version literal in config/internal.go must
# match the release tag, so a plain build can never report a stale
# version again (v0.14.0 shipped reporting v0.13.0). Usage:
#   bash scripts/check-version.sh [vX.Y.Z]
# Without an argument only the format is checked (CI on every PR).
set -euo pipefail
cd "$(dirname "$0")/.."
fallback="$(sed -n 's/^var Version = "\(v[0-9][^"]*\)"$/\1/p' config/internal.go)"
if [ -z "$fallback" ]; then
  echo "check-version: no Version literal found in config/internal.go" >&2
  exit 1
fi
if ! printf '%s' "$fallback" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+$'; then
  echo "check-version: fallback version '$fallback' is not vX.Y.Z" >&2
  exit 1
fi
tag="${1:-}"
if [ -n "$tag" ] && [ "$tag" != "$fallback" ]; then
  echo "check-version: release tag $tag != fallback $fallback in config/internal.go" >&2
  echo "Bump config.Version in the release-prep commit before tagging." >&2
  exit 1
fi
echo "check-version: OK ($fallback${tag:+ == $tag})"
