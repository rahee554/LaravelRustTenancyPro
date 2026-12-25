#!/usr/bin/env bash
# Compares the laravel-rust version pinned in Cargo.toml with the newest stable release on
# crates.io. Exit codes:
#   0  pinned version is the latest stable (or newer than it)
#   1  a newer stable release exists: read its changelog before bumping the pin
#   2  the pin could not be read from the manifest
#   3  crates.io could not be queried, or returned no plain x.y.z max_stable_version (fails closed)
#   4  the pinned version is not a plain x.y.z version
set -uo pipefail

manifest="${1:-Cargo.toml}"

# grep and sed exit non-zero on no match; `|| true` keeps the empty-value checks reachable.
pinned=$(grep -E '^laravel-rust *=' "$manifest" 2>/dev/null | head -1 \
  | sed -E 's/.*version *= *"([^"]+)".*/\1/' || true)
if [ -z "$pinned" ]; then
  echo "check-framework-version: no laravel-rust version found in $manifest" >&2
  exit 2
fi
if ! printf '%s' "$pinned" | grep -qE '^[0-9]+\.[0-9]+\.[0-9]+$'; then
  echo "check-framework-version: pinned version '$pinned' is not x.y.z" >&2
  exit 4
fi

json=$(curl -fsSL --max-time 30 --retry 2 -A "laravel-rust-tenancy-pro-compat-check/1.0" https://crates.io/api/v1/crates/laravel-rust) || {
  echo "check-framework-version: could not query crates.io" >&2
  exit 3
}
# Tolerates optional whitespace around the colon in the JSON.
latest=$(printf '%s' "$json" | grep -oE '"max_stable_version" *: *"[^"]*"' | head -1 \
  | sed -E 's/.*: *"([^"]*)"/\1/' || true)
if [ -z "$latest" ]; then
  echo "check-framework-version: crates.io returned no max_stable_version" >&2
  exit 3
fi
if ! printf '%s' "$latest" | grep -qE '^[0-9]+\.[0-9]+\.[0-9]+$'; then
  echo "check-framework-version: crates.io version '$latest' is not plain x.y.z" >&2
  exit 3
fi

echo "laravel-rust pinned: $pinned"
echo "laravel-rust latest stable: $latest"

if [ "$pinned" = "$latest" ]; then
  echo "up to date"
  exit 0
fi

# Newer only when latest sorts above the pin (so a pin ahead of crates.io is not flagged).
highest=$(printf '%s\n%s\n' "$pinned" "$latest" | sort -V | tail -1)
if [ "$highest" = "$pinned" ]; then
  echo "pin is at or ahead of the latest stable release"
  exit 0
fi

echo "newer laravel-rust release available: see the upgrade procedure in docs/INSTALLATION.md, section \"Upgrading the framework\""
exit 1
