#!/usr/bin/env bash
# REF-AUDIT-001 acceptance (c): every reference file cited in docs/REF-AUDIT.md exists, and every
# cited line number is within that file. Cites look like `src/settings.rs:47` or `settings.rs:47`,
# relative to references/laravel-rust-tenancy (bare names are looked up under its src/).
# Exit 0 when all cites resolve, 1 when any does not, 2 when the audit or reference is missing.
set -u
doc="docs/REF-AUDIT.md"
ref="references/laravel-rust-tenancy"
[ -f "$doc" ] || { echo "missing $doc"; exit 2; }
[ -d "$ref/src" ] || { echo "missing $ref/src"; exit 2; }

checked=0
bad=0
# file.rs:LINE or file.rs:LINE-LINE, optionally with a path; one per match.
while IFS= read -r cite; do
    file="${cite%%:*}"
    line="${cite#*:}"
    line="${line%%-*}"
    case "$file" in
        */*) candidates=("$ref/$file" "$ref/src/$file") ;;
        *) candidates=("$ref/src/$file") ;;
    esac
    found=""
    for c in "${candidates[@]}"; do
        if [ -f "$c" ]; then found="$c"; break; fi
    done
    if [ -z "$found" ]; then
        # A bare name may live in a subfolder of src/.
        found="$(find "$ref/src" -name "$(basename "$file")" -type f | head -n 1)"
    fi
    checked=$((checked + 1))
    if [ -z "$found" ]; then
        echo "missing file: $cite"
        bad=$((bad + 1))
        continue
    fi
    total=$(wc -l < "$found")
    if [ "$line" -lt 1 ] || [ "$line" -gt "$total" ]; then
        echo "line out of range: $cite ($found has $total lines)"
        bad=$((bad + 1))
    fi
done < <(grep -oE '[A-Za-z0-9_./-]+\.rs:[0-9]+(-[0-9]+)?' "$doc" | grep -v '^src/' | sort -u)

# Cites that start with src/ name this crate's files only when the doc says so; reference cites
# in the audit are written relative to the reference crate, so check them there as well.
while IFS= read -r cite; do
    file="${cite%%:*}"
    line="${cite#*:}"
    line="${line%%-*}"
    checked=$((checked + 1))
    if [ -f "$ref/$file" ]; then
        total=$(wc -l < "$ref/$file")
    elif [ -f "$file" ]; then
        total=$(wc -l < "$file")
    else
        echo "missing file: $cite"
        bad=$((bad + 1))
        continue
    fi
    if [ "$line" -lt 1 ] || [ "$line" -gt "$total" ]; then
        echo "line out of range: $cite"
        bad=$((bad + 1))
    fi
done < <(grep -oE '\bsrc/[A-Za-z0-9_./-]+\.rs:[0-9]+(-[0-9]+)?' "$doc" | sort -u)

echo "checked $checked cites, $bad unresolved"
[ "$bad" -eq 0 ]
