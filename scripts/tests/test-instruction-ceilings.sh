#!/usr/bin/env bash
# Prove the instruction-ceiling gate fails when it must, on saved counts (no build, no Valgrind).
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
gate="$root/scripts/check-instruction-ceilings.py"
fixture=$(mktemp -d)
trap 'rm -rf "$fixture"' EXIT

ceilings() {
    printf '# note\narm\taarch64-lto\taarch64-no-lto\tx86_64-lto\tx86_64-no-lto\n' >"$fixture/ceilings.tsv"
    printf 'g/add\t%s\t110\t90\t95\ng/handwritten\t50\t50\t40\t40\n' "$1" >>"$fixture/ceilings.tsv"
}
judge() {
    python3 -I "$gate" --ceilings "$fixture/ceilings.tsv" --measured "$fixture/measured.tsv" "$@" 2>&1
}
expect_failure() {
    local expected=$1 output
    shift
    if output=$(judge "$@"); then
        echo "the gate passed, expected: $expected" >&2
        exit 1
    fi
    if [[ "$output" != *"$expected"* ]]; then
        printf 'wrong failure, expected "%s", got:\n%s\n' "$expected" "$output" >&2
        exit 1
    fi
}

ceilings 100
good=$'lto\tg/add\t100\nno-lto\tg/add\t110\nlto\tg/handwritten\t50\nno-lto\tg/handwritten\t50'
echo "$good" >"$fixture/measured.tsv"
judge --arch aarch64 >/dev/null

# One instruction more, in either profile.
echo "${good/g\/add$'\t'100/g/add$'\t'101}" >"$fixture/measured.tsv"
expect_failure "FAIL: 1 over" --arch aarch64
echo "${good/110/111}" >"$fixture/measured.tsv"
expect_failure "FAIL: 1 over" --arch aarch64

# `--tighten` never raises a ceiling.
expect_failure "FAIL: 1 over" --arch aarch64 --tighten
grep -q $'^g/add\t100\t110\t90\t95$' "$fixture/ceilings.tsv"

# An arm that was not measured, an arm with no ceiling, an architecture with no ceilings.
grep -v $'^lto\tg/add' <<<"$good" >"$fixture/measured.tsv"
expect_failure "has a ceiling but was not measured" --arch aarch64
printf '%s\nlto\tg/new\t5\n' "$good" >"$fixture/measured.tsv"
expect_failure "no ceiling" --arch aarch64
expect_failure "no ceilings for riscv64" --arch riscv64

# `--tighten` records a lower count and a new arm, and keeps the other architecture and the notes.
printf '%s\nlto\tg/new\t5\nno-lto\tg/new\t6\n' "${good/100/98}" >"$fixture/measured.tsv"
judge --arch aarch64 --tighten >/dev/null
diff - "$fixture/ceilings.tsv" <<'EOF'
# note
arm	aarch64-lto	aarch64-no-lto	x86_64-lto	x86_64-no-lto
g/add	98	110	90	95
g/handwritten	50	50	40	40
g/new	5	6	-	-
EOF

# The checked-in table covers both architectures and both profiles, with no gap.
if grep -v '^#' "$root/sbe/benchmarks/instruction-ceilings.tsv" | awk -F'\t' 'NF != 5 || /\t-/ {bad = 1; print} END {exit !(bad || NR < 2)}'; then
    echo "sbe/benchmarks/instruction-ceilings.tsv: a row has no ceiling for some architecture or profile" >&2
    exit 1
fi
echo "instruction-ceiling gate self-test: ok"
