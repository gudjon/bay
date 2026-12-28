#!/bin/sh
# Runs one built test binary for scripts/gate.sh, and a failed test once more, alone.
#
#   scripts/gate/run-tests.sh BINARY [TEST_THREADS]
#
# A test that fails beside a thousand others and passes alone is mostly a fault of the test (a
# lease shorter than a slow push, a program run while a sibling's fork still holds it open), and a
# whole gate for it costs half an hour. So a failed test runs again, once, alone:
#   it passes  the run passes, and a line "gate: FLAKY <test>" names it, to be mended
#   it fails   the run fails
# More than three failed tests are no flake, and a binary that ended without naming its failed
# tests (a crash, a signal) says nothing of the rest: both fail with no second run.
set -u

binary=$1
threads=${2:-}
most=3
out=$(mktemp) || exit 1
trap 'rm -f "$out"' EXIT

# G1189: each test's line names its time (libtest's --report-time, which a stable toolchain's
# harness takes under RUSTC_BOOTSTRAP=1, set on this run alone), so the slowest tests can be named.
# The test box clears it from every command it runs.
env RUSTC_BOOTSTRAP=1 "$binary" -Z unstable-options --report-time \
    ${threads:+--test-threads="$threads"} >"$out" 2>&1
code=$?
cat "$out"
[ "$code" -ne 0 ] || exit 0

# libtest ends a failed run with exit 101 and, last, the names of the failed tests, one a line.
[ "$code" -eq 101 ] || { echo "gate: the tests ended with exit $code: not run again"; exit 1; }
failed=$(awk '/^failures:$/ { names = ""; on = 1; next }
    on && /^    [^ ]+$/ { names = names $1 "\n"; next }
    on && NF { on = 0 }
    END { printf "%s", names }' "$out")
count=$(printf '%s' "$failed" | grep -c .)
[ "$count" -gt 0 ] || { echo "gate: no failed test was named: not run again"; exit 1; }
[ "$count" -le "$most" ] || { echo "gate: $count tests failed: not run again"; exit 1; }

red=0
for test in $failed; do
    echo "gate: $test failed; it runs once more, alone"
    "$binary" --exact "$test" --test-threads=1 >"$out" 2>&1
    code=$?
    cat "$out"
    # A run of no test passes too, so the one pass is read from the summary.
    if [ "$code" -eq 0 ] && grep -q '^test result: ok\. 1 passed;' "$out"; then
        echo "gate: FLAKY $test: it failed beside the others and passed alone; mend it"
    else
        echo "gate: RED $test: it failed twice"
        red=1
    fi
done
exit "$red"
