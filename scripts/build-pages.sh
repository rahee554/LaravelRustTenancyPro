#!/usr/bin/env bash
# Build the website from site/ into _site/ and check every link in it.
#
#   bash scripts/build-pages.sh
#   python -m http.server 8080 --directory _site     then open http://localhost:8080
#
# SITE_URL overrides the published address, which is made from "repository" in Cargo.toml.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

# On Windows, python3 can be a stub that only opens the Store, so try to run it.
for python in python3 python; do
  if "$python" -c 'import sys; sys.exit(sys.version_info < (3, 9))' >/dev/null 2>&1; then
    exec "$python" site/build.py _site
  fi
done
echo "Python 3.9 or later is needed to build the site." >&2
exit 1
