#!/usr/bin/env bash
# regenerate-sbe-inspect-json-reference.sh --check must pass the checked-in
# constants case copied into a fixture, and fail, naming the file, once that
# reference is stale. Needs what the script needs: Java 17+ and the submodule.
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/../.." && pwd)
checker="$repo_root/scripts/regenerate-sbe-inspect-json-reference.sh"
fixture=$(mktemp -d)
trap 'rm -rf "$fixture"' EXIT
cases=sbe/inspect/tests/sbe_tool_json
reference="$cases/constants.json"

mkdir -p "$fixture/$cases"
cp "$repo_root/$cases"/constants.{xml,sbe,json} "$fixture/$cases/"
grep '^constants' "$repo_root/$cases/cases.tsv" >"$fixture/$cases/cases.tsv"

bash "$checker" --check "$fixture" >"$fixture/good.out"
grep -F -q 'ok: 1 JsonPrinter references' "$fixture/good.out"

printf ' ' >>"$fixture/$reference"
if bash "$checker" --check "$fixture" >"$fixture/stale.out" 2>&1; then
    echo "expected the stale reference to fail" >&2
    cat "$fixture/stale.out" >&2
    exit 1
fi
if ! grep -F -q "difference: $reference" "$fixture/stale.out"; then
    echo "the stale reference failed without naming it:" >&2
    cat "$fixture/stale.out" >&2
    exit 1
fi
echo "test-sbe-inspect-json-reference: PASS"
