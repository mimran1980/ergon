#!/usr/bin/env bash
# fetch-aeron-jars.sh must install only bytes that match the pinned sha256, and
# fail, naming the jar, on a wrong or truncated download, a missing one, a wrong
# or missing Maven sidecar, a corrupted cached jar or an unusable pin file.
# Offline: the "repository" is a directory served as file:// URLs.
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

jar=aeron-all-9.9.9.jar
art=io/aeron/aeron-all/9.9.9
mkdir -p "$work/repo/$art"
printf 'the pinned jar bytes\n' >"$work/repo/$art/$jar"
sha256=$(shasum -a 256 "$work/repo/$art/$jar" | cut -d' ' -f1)
shasum -a 1 "$work/repo/$art/$jar" | cut -d' ' -f1 >"$work/repo/$art/$jar.sha1"
cp -R "$work/repo" "$work/good-repo"
printf '# fixture\naeron=9.9.9\n%s=%s\n' "$jar" "$sha256" >"$work/pins"

repos="file://$work/repo"
pins="$work/pins"
n=0
fetch() { # dest-name [version]
    local dest=$1
    shift
    AERON_PINS_FILE="$pins" AERON_JARS_DEST="$work/$dest" AERON_MAVEN_REPOS="$repos" \
        "$repo_root/scripts/fetch-aeron-jars.sh" "$@" 2>&1
}
expect_pass() { # label dest-name [version]
    local label=$1
    shift
    out=$(fetch "$@") || { echo "$label: expected PASS, got: $out" >&2; exit 1; }
    cmp -s "$work/good-repo/$art/$jar" "$work/$1/9.9.9/$jar" || { echo "$label: installed jar is wrong" >&2; exit 1; }
    n=$((n + 1))
}
expect_fail() { # label needle dest-name [version]
    local label=$1 needle=$2
    shift 2
    if out=$(fetch "$@"); then echo "$label: expected FAIL, got: $out" >&2; exit 1; fi
    [[ "$out" == *"$needle"* ]] || { echo "$label: failure does not name '$needle': $out" >&2; exit 1; }
    n=$((n + 1))
}
nothing_left() { # label dest-name
    [[ -z $(find "$work/$2" -type f 2>/dev/null) ]] || { echo "$1: left files: $(find "$work/$2" -type f)" >&2; exit 1; }
}
reset_repo() { rm -rf "${work:?}/repo" && cp -R "$work/good-repo" "$work/repo"; }

expect_pass "cold cache" ok
repos="file://$work/nowhere"
expect_pass "warm cache, repository gone" ok
expect_fail "cold cache, repository gone" "cannot download $jar" cold
nothing_left "cold cache, repository gone" cold
repos="file://$work/nowhere file://$work/repo"
expect_pass "mirror fallback" mirror
repos="file://$work/repo"

printf 'other bytes\n' >"$work/repo/$art/$jar"
shasum -a 1 "$work/repo/$art/$jar" | cut -d' ' -f1 >"$work/repo/$art/$jar.sha1"
expect_fail "wrong bytes" "sha256 mismatch for $jar" wrong
nothing_left "wrong bytes" wrong
reset_repo
printf 'the pinned' >"$work/repo/$art/$jar"
expect_fail "truncated download" "sha256 mismatch for $jar" short
nothing_left "truncated download" short
reset_repo
printf '%040d\n' 0 >"$work/repo/$art/$jar.sha1"
expect_fail "wrong sidecar" "sha1 sidecar mismatch for $jar" sidecar
nothing_left "wrong sidecar" sidecar
reset_repo
rm "$work/repo/$art/$jar.sha1"
expect_fail "missing sidecar" "cannot download $jar" nosidecar
nothing_left "missing sidecar" nosidecar
reset_repo
rm "$work/repo/$art/$jar"
expect_fail "missing jar" "cannot download $jar" missing
nothing_left "missing jar" missing
reset_repo

printf 'tampered\n' >"$work/ok/9.9.9/$jar"
expect_fail "corrupted cached jar" "sha256 mismatch for $work/ok/9.9.9/$jar" ok
[[ $(cat "$work/ok/9.9.9/$jar") == tampered ]] || { echo "the corrupted jar was overwritten" >&2; exit 1; }

expect_fail "unpinned version" "no jar pinned for Aeron 1.0.0" unpinned 1.0.0
pins="$work/bad-pins"
printf 'aeron=9.9.9\n%s=%s\n' "$jar" "${sha256:0:12}" >"$pins"
expect_fail "short hash" "malformed pin" badhash
printf '%s=%s\n' "$jar" "$sha256" >"$pins"
expect_fail "no aeron= line" "no aeron= version" nover
pins="$work/absent"
expect_fail "no pin file" "absent" nopin

echo "test-fetch-aeron-jars: PASS ($n cases)"
