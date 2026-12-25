#!/usr/bin/env bash
# Runs the test suite in small pieces instead of one `cargo test` over everything.
#
# Why: one `cargo test` links every integration-test binary at once (24 of them, tens of MB each
# with debug info). On Windows that starts a linker per binary and can sit in the link phase for
# half an hour. Here each piece builds and links one binary, incrementally, with debug info off,
# and writes its own log, so a failure points at one area.
#
# Usage (from the repo root; set the build env first, e.g. `. ./scripts/cargo-env.ps1` on Windows):
#   scripts/test-pieces.sh                 # lib unit tests (reported per module), then every tests/*.rs
#   scripts/test-pieces.sh lib             # lib unit tests only
#   scripts/test-pieces.sh mail_isolation sqlite_isolation   # chosen integration tests only
#   FEATURES=postgres scripts/test-pieces.sh lib            # another feature set (default: mysql)
#   FEATURES= scripts/test-pieces.sh lib                    # default features (no framework)
#
# A test file gated on another feature (e.g. `#![cfg(feature = "sqlite")]`) builds and runs 0 tests
# under FEATURES=mysql; run it with its own feature.
#
# Environment: FEATURES (default mysql), TEST_LOG_DIR (default: $CARGO_TARGET_DIR/test-pieces, or
# target/test-pieces), CARGO_PROFILE_DEV_DEBUG (default 0 here: debug info off for faster links).
# Exit status: 0 when every piece passed, 1 otherwise.
set -u

FEATURES="${FEATURES-mysql}"
export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-1}"
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}"
LOG_DIR="${TEST_LOG_DIR:-${CARGO_TARGET_DIR:-target}/test-pieces}"
mkdir -p "$LOG_DIR"

feature_args=()
if [ -n "$FEATURES" ]; then feature_args=(--features "$FEATURES"); fi
tag="${FEATURES:-default}"

pieces=("$@")
if [ ${#pieces[@]} -eq 0 ]; then
    pieces=(lib)
    for f in tests/*.rs; do pieces+=("$(basename "$f" .rs)"); done
fi

failed=0
summary=()

# Prints "passed P, failed F, ignored I" summed over every `test result:` line of a log.
counts() {
    awk '/^test result:/ { for (i = 1; i <= NF; i++) { if ($(i+1) ~ /^passed/) p += $i; if ($(i+1) ~ /^failed/) f += $i; if ($(i+1) ~ /^ignored/) g += $i } }
         END { printf "passed %d, failed %d, ignored %d", p, f, g }' "$1"
}

for piece in "${pieces[@]}"; do
    log="$LOG_DIR/$tag-$piece.log"
    if [ "$piece" = lib ]; then
        target=(--lib)
    else
        target=(--test "$piece")
    fi
    start=$(date +%s)
    cargo test "${feature_args[@]}" "${target[@]}" -- --test-threads=4 >"$log" 2>&1
    code=$?
    secs=$(( $(date +%s) - start ))
    if [ $code -eq 0 ]; then status=ok; else status=FAIL; failed=1; fi
    line="$(printf '%-34s %-4s %4ss  %s' "$piece" "$status" "$secs" "$(counts "$log")")"
    echo "$line"
    summary+=("$line")
    if [ "$piece" = lib ]; then
        # Per-module breakdown of the lib unit tests: first path segment of each test name.
        awk '/^test .* \.\.\. (ok|FAILED|ignored)$/ { split($2, p, "::"); m = p[1]; n[m]++; if ($NF == "FAILED") f[m]++ }
             END { for (m in n) printf "    %-30s %4d tests%s\n", m, n[m], (f[m] ? sprintf(", %d FAILED", f[m]) : "") }' "$log" | sort
    fi
    if [ $code -ne 0 ]; then
        grep -E "^error(\[|:)|panicked at|^---- |FAILED" "$log" | head -20 | sed 's/^/    /'
    fi
done

echo "logs: $LOG_DIR"
exit $failed
