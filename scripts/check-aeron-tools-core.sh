#!/usr/bin/env bash
# The ergo-aeron-tools core holds no front end (spec T20): with no features,
# its normal and build dependency tree has no terminal, command-line or
# window crate, so a desktop front end can share the core unchanged.
# Usage: check-aeron-tools-core.sh [--tree FILE]   (FILE: `cargo tree` output
# with `--prefix none --format '{p}'`, for the self-test)
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
tree=""
case "${1:-}" in
    --tree) tree="$2" ;;
    "") ;;
    *) echo "usage: $0 [--tree FILE]" >&2; exit 2 ;;
esac

if [[ -z "$tree" ]]; then
    tree=$(mktemp)
    trap 'rm -f "$tree"' EXIT
    (cd "$root" && cargo tree -p ergo-aeron-tools --no-default-features \
        -e normal,build --prefix none --format '{p}') > "$tree"
fi

grep -E -q '^ergo-aeron-tools ' "$tree" || {
    echo "check-aeron-tools-core: FAIL: no ergo-aeron-tools in the tree" >&2
    exit 1
}

# Front-end crates of spec 5.1 and 8.6.
banned='^(ratatui|ratatui-[a-z-]+|crossterm|clap|clap_[a-z_]+|gpui|gpui-[a-z-]+|tui-input|tui-textarea|edtui|insta|termion|termwiz) '
if found=$(grep -E "$banned" "$tree" | sort -u) && [[ -n "$found" ]]; then
    echo "check-aeron-tools-core: FAIL: the core (no features) depends on front-end crates:" >&2
    echo "$found" >&2
    exit 1
fi
echo "check-aeron-tools-core: PASS"
