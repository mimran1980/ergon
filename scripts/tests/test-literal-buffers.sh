#!/usr/bin/env bash
# The literal-buffers check must fail on a zeroed heap buffer with a guessed
# integer-literal size (`vec![0u8; 64]` or `vec![0_u8; 64]`) and name its
# file:line, and must pass a buffer sized by a non-literal (`vec![0u8; len]`,
# `vec![0u8; Self::N]`). An allow-listed site passes; an allow entry whose
# site is gone (stale) fails; an allow entry with no reason fails.
set -euo pipefail

checker=$(cd "$(dirname "$0")/.." && pwd)/check-literal-buffers.sh
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
repo="$tmp/repo"

fresh() {
    rm -rf "$repo"
    mkdir -p "$repo/sbe/src" "$repo/sbe/tests" "$repo/scripts"
    : > "$repo/scripts/literal-buffers-allow.txt"
}
pass() { "$checker" "$repo" >"$tmp/out" 2>&1; }
fail() { ! "$checker" "$repo" >"$tmp/out" 2>&1; }

fails=0
expect_fail() {
    if fail; then echo "ok: $1"; else echo "FAIL: $1: wanted failure, got pass"; sed 's/^/    /' "$tmp/out"; fails=$((fails + 1)); fi
}
expect_pass() {
    if pass; then echo "ok: $1"; else echo "FAIL: $1: wanted pass, got failure"; sed 's/^/    /' "$tmp/out"; fails=$((fails + 1)); fi
}

# A planted literal-sized zeroed buffer fails and names file:line, both the
# 0u8 and 0_u8 forms.
fresh
printf 'let mut a = vec![0u8; 64];\nlet mut b = vec![0_u8; 128];\n' > "$repo/sbe/src/example.rs"
expect_fail "planted literal zeroed buffers"
grep -F -q 'sbe/src/example.rs:1' "$tmp/out" || { echo "FAIL: finding did not name example.rs:1"; fails=$((fails + 1)); }
grep -F -q 'sbe/src/example.rs:2' "$tmp/out" || { echo "FAIL: finding did not name example.rs:2"; fails=$((fails + 1)); }

# Non-literal lengths pass (runtime length, associated const).
fresh
printf 'let a = vec![0u8; len];\nlet b = vec![0u8; Self::N];\n' > "$repo/sbe/tests/example.rs"
expect_pass "non-literal lengths (len, Self::N)"

# An allow-listed site passes.
fresh
printf 'let mut buf = vec![0u8; 64];\n' > "$repo/sbe/src/example.rs"
printf 'sbe/src/example.rs:1  parity fixture: fixed-size buffer\n' > "$repo/scripts/literal-buffers-allow.txt"
expect_pass "allow-listed site"

# A stale allow entry (no longer matching a site) fails.
fresh
printf 'sbe/src/gone.rs:1  parity fixture: fixed-size buffer\n' > "$repo/scripts/literal-buffers-allow.txt"
expect_fail "stale allow entry"

# An allow entry with no reason fails: never silence without a reason.
fresh
printf 'let mut buf = vec![0u8; 64];\n' > "$repo/sbe/src/example.rs"
printf 'sbe/src/example.rs:1\n' > "$repo/scripts/literal-buffers-allow.txt"
expect_fail "allow entry without a reason"

# `rg` missing from PATH: the gate must fail loudly, not pass silently.
fresh
mkdir -p "$tmp/bin-no-rg"
for tool in bash mktemp rm cut sort comm sed wc tr; do
    ln -s "$(command -v "$tool")" "$tmp/bin-no-rg/$tool"
done
PATH="$tmp/bin-no-rg" expect_fail "rg missing from PATH"

# `rg` exiting with an error (>= 2) must fail, not be read as "no match".
fresh
mkdir -p "$tmp/bin-fake-rg"
printf '#!/bin/bash\nexit 2\n' > "$tmp/bin-fake-rg/rg"
chmod +x "$tmp/bin-fake-rg/rg"
PATH="$tmp/bin-fake-rg:$PATH" expect_fail "rg exiting 2 (error)"

if ((fails)); then echo "test-literal-buffers: $fails failed"; exit 1; fi
echo "test-literal-buffers: all passed"
