#!/usr/bin/env bash
# The core check fails when a front-end crate is planted in the core's tree
# and when the tree is not the core's, and passes on the real tree.
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/../.." && pwd)
checker="$repo_root/scripts/check-aeron-tools-core.sh"
fixture=$(mktemp -d)
trap 'rm -rf "$fixture"' EXIT

clean='ergo-aeron-tools v0.1.42 (/x/aeron-tools)
rusteron-client v0.3.3
serde v1.0.229'

expect_failure() {
    local expected=$1
    if "$checker" --tree "$fixture/tree" >"$fixture/out" 2>&1; then
        echo "expected failure containing: $expected" >&2
        cat "$fixture/out" >&2
        exit 1
    fi
    grep -F -q "$expected" "$fixture/out" || { cat "$fixture/out" >&2; exit 1; }
}

for planted in 'ratatui v0.30.2' 'ratatui-core v0.1.2' 'crossterm v0.29.0' \
    'clap v4.6.10' 'clap_builder v4.6.0' 'gpui v0.2.2' 'gpui-component v0.11.0' \
    'tui-input v0.15.5' 'ratatui-textarea v0.9.4'; do
    printf '%s\n%s\n' "$clean" "$planted" > "$fixture/tree"
    expect_failure "$planted"
done

printf '%s\n' 'rusteron-client v0.3.3' > "$fixture/tree"
expect_failure 'no ergo-aeron-tools in the tree'

# Names that only start like a banned crate pass.
printf '%s\n%s\n' "$clean" 'clapper v1.0.0' > "$fixture/tree"
"$checker" --tree "$fixture/tree" >/dev/null

"$checker" >/dev/null
echo "test-aeron-tools-core: PASS"
