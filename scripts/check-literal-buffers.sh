#!/usr/bin/env bash
# Enforce that ergo-sbe codec sources and tests never allocate a zeroed heap
# buffer with a guessed integer-literal size: `vec![0u8; 4096]` (or `0_u8`).
# Buffer sizes must come from EncodedLength, not a literal. Every remaining
# site must be allow-listed in scripts/literal-buffers-allow.txt with a reason
# (e.g. a parity fixture or a fixed wire size); an allow entry whose site is
# gone, or one with no reason, fails too.
#   check-literal-buffers.sh [repo dir]     default: this repository
set -euo pipefail

repo=${1:-$(cd "$(dirname "$0")/.." && pwd)}
allow="$repo/scripts/literal-buffers-allow.txt"

pattern='vec!\s*\[\s*0_?u8\s*;\s*[0-9][0-9_]*\s*\]'

[[ -d $repo/sbe/src && -d $repo/sbe/tests ]] || {
    echo "check-literal-buffers: sbe/src or sbe/tests missing under $repo" >&2
    exit 1
}

sites=$(mktemp)
keys=$(mktemp)
trap 'rm -f "$sites" "$keys"' EXIT

# Sites as "relpath:line" (rg exits 1 on no match; that is not an error here).
# Known limits (shortcut: single-line `vec![0u8; N]` only): a `vec![` split over
# lines, an untyped `vec![0; N]` and `[0u8; N].to_vec()` are not seen.
command -v rg >/dev/null || { echo "check-literal-buffers: rg is required" >&2; exit 1; }
rc=0
raw=$(cd "$repo" && rg --pcre2 -n --no-heading --glob '*.rs' "$pattern" sbe/src sbe/tests) || rc=$?
((rc <= 1)) || { echo "check-literal-buffers: rg failed (exit $rc)" >&2; exit 1; }
if [[ -n $raw ]]; then cut -d: -f1,2 <<< "$raw" | sort > "$sites"; fi

bad=0
if [[ ! -r $allow ]]; then
    echo "check-literal-buffers: missing $allow" >&2
    bad=1
else
    while IFS= read -r line; do
        line=${line#"${line%%[![:space:]]*}"}
        [[ -z $line || $line == \#* ]] && continue
        key=${line%%[[:space:]]*}
        rest=${line#"$key"}
        reason=${rest#"${rest%%[![:space:]]*}"}
        if [[ -z $reason ]]; then
            echo "check-literal-buffers: allow entry has no reason: $line" >&2
            bad=1
            continue
        fi
        printf '%s\n' "$key" >> "$keys"
    done < "$allow"
    sort -o "$keys" "$keys"
fi

findings=$(comm -23 "$sites" "$keys")
stale=$(comm -13 "$sites" "$keys")

if [[ -n $findings ]]; then
    echo "check-literal-buffers: literal-sized zeroed buffers without an allow entry:" >&2
    sed 's/^/  /' <<< "$findings" >&2
    echo "Add each to scripts/literal-buffers-allow.txt with a reason." >&2
    bad=1
fi
if [[ -n $stale ]]; then
    echo "check-literal-buffers: allow entries that no longer match a site (stale):" >&2
    sed 's/^/  /' <<< "$stale" >&2
    bad=1
fi

if ((bad)); then exit 1; fi
echo "check-literal-buffers: PASS ($(wc -l < "$sites" | tr -d ' ') sites, all allow-listed)"
