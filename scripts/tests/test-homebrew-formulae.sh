#!/usr/bin/env bash
# Fills the Homebrew formulae from a directory of fake release assets, and
# checks that a missing or altered asset fails.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
fill() { bash "$root/scripts/fill-homebrew-formulae.sh" "$tmp/assets" "$1" "$tmp/out" >/dev/null 2>&1; }
fail() { echo "test-homebrew-formulae: FAIL: $1" >&2; exit 1; }

mkdir "$tmp/assets"
for tool in ergo-aeron-tools sbe-inspect; do
    for triple in aarch64-apple-darwin aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu; do
        file=$tool-$triple.tar.gz
        echo "$file" >"$tmp/assets/$file"
        (cd "$tmp/assets" && sha256sum "$file" >"$file.sha256")
    done
done

fill 1.2.3 || fail "a complete asset directory was refused"
for tool in ergo-aeron-tools sbe-inspect; do
    grep -qF 'version "1.2.3"' "$tmp/out/$tool.rb" || fail "$tool: version not filled"
    for triple in aarch64-apple-darwin aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu; do
        sum=$(cut -d' ' -f1 "$tmp/assets/$tool-$triple.tar.gz.sha256")
        # The hash sits on the line after its own archive's url.
        grep -A1 -F "/v1.2.3/$tool-$triple.tar.gz\"" "$tmp/out/$tool.rb" |
            grep -F "sha256 \"$sum\"" >/dev/null || fail "$tool: wrong sha256 for $triple"
    done
    ruby -c "$tmp/out/$tool.rb" >/dev/null || fail "$tool: not valid Ruby"
done

if fill v1.2.3; then fail "a v-prefixed version was accepted"; fi
echo altered >>"$tmp/assets/sbe-inspect-x86_64-unknown-linux-gnu.tar.gz"
if fill 1.2.3; then fail "an altered archive was accepted"; fi
rm "$tmp/assets/sbe-inspect-x86_64-unknown-linux-gnu.tar.gz"
if fill 1.2.3; then fail "a missing archive was accepted"; fi
echo "test-homebrew-formulae: PASS"
