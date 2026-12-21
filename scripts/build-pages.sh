#!/usr/bin/env bash
# Assemble the GitHub Pages site into _site/.
#
# The docs pages link to files outside docs/ (CONTRIBUTING.md, SECURITY.md and
# assets/brand/), so those are copied in with the same relative layout. Pages then
# serves _site/ with every relative link intact.
#
# Run from anywhere: bash scripts/build-pages.sh
# Preview locally:   python -m http.server 8080 --directory _site
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out="$root/_site"

rm -rf "$out"
mkdir -p "$out"

cp -r "$root/docs" "$out/docs"
cp -r "$root/assets" "$out/assets"
cp "$root/CONTRIBUTING.md" "$root/SECURITY.md" "$root/llms.txt" "$out/"

# The site's favicon folder is a copy of the brand kit's, so regenerated icons are never stale.
cp "$root/assets/brand-kit/favicon/"* "$out/docs/site/favicon/"

# Pages runs Jekyll by default, which would skip files starting with an underscore
# and rewrite paths. The site is plain static HTML, so turn it off.
touch "$out/.nojekyll"

# Site root: send visitors to the docs landing page.
cat > "$out/index.html" <<'EOF'
<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta http-equiv="refresh" content="0; url=docs/index.html">
  <link rel="canonical" href="docs/index.html">
  <title>TenancyPro docs</title>
</head>
<body>
  <p>Redirecting to <a href="docs/index.html">the docs</a>.</p>
</body>
</html>
EOF

# Every in-page #anchor on the docs site must have a matching id.
site_page="$out/docs/site/index.html"
while IFS= read -r anchor; do
  if ! grep -q "id=\"$anchor\"" "$site_page"; then
    echo "broken anchor in docs/site/index.html: #$anchor" >&2
    exit 1
  fi
done < <(grep -oE 'href="#[^"]+' "$site_page" | sed 's/^href="#//' | sort -u)

# Manifest icons must resolve too.
for icon in $(grep -oE '"src": *"[^"]+' "$out/docs/site/favicon/site.webmanifest" | sed -E 's/.*"//'); do
  [ -e "$out/docs/site/favicon/$icon" ] || { echo "manifest icon missing: $icon" >&2; exit 1; }
done

# Fail the build if any local link or asset does not resolve inside _site.
missing=0
while IFS= read -r page; do
  dir="$(dirname "$page")"
  # A page with no href or src makes grep exit 1, which pipefail would treat as a broken link.
  { grep -ohE '(href|src)="[^"#?]+' "$page" || true; } | sed -E 's/^(href|src)="//' | sort -u | while IFS= read -r ref; do
    case "$ref" in http*|mailto*|//*) continue ;; esac
    if [ ! -e "$dir/$ref" ]; then
      echo "broken link in ${page#"$out"/}: $ref" >&2
      exit 1
    fi
  done || missing=1
done < <(find "$out" -name '*.html')

if [ "$missing" -ne 0 ]; then
  echo "Pages build failed: broken local links." >&2
  exit 1
fi

echo "Built $out ($(find "$out" -type f | wc -l) files)"
