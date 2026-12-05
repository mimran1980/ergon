#!/usr/bin/env bash
# Regenerate (or --check) the sbe-tool JsonPrinter references that
# sbe/inspect/tests/sbe_tool_json.rs compares ergo-sbe-inspect's `json` output
# with (spec test T2). The cases are sbe/inspect/tests/sbe_tool_json/cases.tsv.
#
# Requires: Java 17+ and the Gradle wrapper in the pinned simple-binary-encoding
# submodule, which is never modified (the classpath comes from an init script).
# Writes nothing outside sbe/inspect/tests/sbe_tool_json/, and nothing in --check.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SBE_UPSTREAM="$ROOT/simple-binary-encoding"
DIR="$ROOT/sbe/inspect/tests/sbe_tool_json"
mode=()

usage="usage: $0 [--check [ROOT]]"
# The tree whose cases are checked; the self-test passes a fixture.
cases_root="$ROOT"

case "${1:-}" in
  "")
    ;;
  --check)
    mode=(--check)
    cases_root="${2:-$ROOT}"
    ;;
  -h|--help)
    echo "$usage"
    echo "  --check  print with sbe-tool again and fail on any difference"
    exit 0
    ;;
  *)
    echo "error: unknown argument: $1" >&2
    echo "$usage" >&2
    exit 2
    ;;
esac

if [[ "$#" -gt 2 ]]; then
  echo "error: expected at most two arguments" >&2
  exit 2
fi

if [[ ! -d "$SBE_UPSTREAM/sbe-tool" ]]; then
  echo "error: simple-binary-encoding submodule missing at $SBE_UPSTREAM" >&2
  exit 1
fi

gradle_out="$(cd "$SBE_UPSTREAM" && ./gradlew -q -I "$DIR/classpath.gradle" printSbeToolClasspath)"
classpath="$(printf '%s\n' "$gradle_out" | sed -n 's/^SBE_TOOL_CLASSPATH=//p')"
if [[ -z "$classpath" ]]; then
  echo "error: Gradle printed no sbe-tool classpath:" >&2
  printf '%s\n' "$gradle_out" >&2
  exit 1
fi

java --add-opens java.base/jdk.internal.misc=ALL-UNNAMED -cp "$classpath" \
  "$DIR/JsonReference.java" ${mode[@]+"${mode[@]}"} "$cases_root"
echo "sbe-tool $(git -C "$SBE_UPSTREAM" rev-parse HEAD)"
