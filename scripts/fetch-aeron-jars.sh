#!/usr/bin/env bash
# Download the Aeron release jars pinned in .upstream-pins from Maven Central
# into target/aeron-jars/<version>/. Usage: fetch-aeron-jars.sh [VERSION]
# (default: the aeron= pin). A jar is installed only if it matches its pinned
# sha256 and Central's .sha1 sidecar; a cached jar is re-hashed and never
# overwritten. With every jar cached, no network is used.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
pins=${AERON_PINS_FILE:-$root/.upstream-pins}
# Space-separated Maven repositories, tried in order.
repos=${AERON_MAVEN_REPOS:-"https://repo1.maven.org/maven2 https://maven-central.storage-download.googleapis.com/maven2"}

die() { echo "fetch-aeron-jars: $*" >&2; exit 1; }
hash_of() { shasum -a "$1" "$2" | cut -d' ' -f1; }

[[ -f $pins ]] || die "$pins is missing"
version=${1:-$(sed -n 's/^aeron=//p' "$pins")}
[[ $version =~ ^[0-9]+(\.[0-9]+)+$ ]] || die "no aeron= version in $pins (or bad version '$version')"
dest=${AERON_JARS_DEST:-$root/target/aeron-jars}/$version
lines=$(grep -E "^aeron-[a-z]+-${version//./\\.}(-sources)?\.jar=" "$pins") || die "no jar pinned for Aeron $version in $pins"

tmp=
trap '[[ -z $tmp ]] || rm -f "$tmp" "$tmp.sha1"' EXIT
mkdir -p "$dest"
while IFS='=' read -r jar sha256; do
    [[ $sha256 =~ ^[0-9a-f]{64}$ ]] || die "malformed pin for $jar in $pins: want 64 hex digits"
    out=$dest/$jar
    if [[ -f $out ]]; then
        [[ $(hash_of 256 "$out") == "$sha256" ]] || die "sha256 mismatch for $out; delete it and fetch again"
        continue
    fi
    artifact=${jar%-"$version"*}
    tmp=$dest/.$jar.$$
    got=
    for repo in $repos; do
        url=$repo/io/aeron/$artifact/$version/$jar
        # The -f tests: macOS curl 8.14.1 exits 0 when a file:// URL fails under --retry.
        if curl -fsSL --retry 3 -o "$tmp" "$url" && curl -fsSL --retry 3 -o "$tmp.sha1" "$url.sha1" &&
            [[ -f $tmp && -f $tmp.sha1 ]]; then
            got=$url
            break
        fi
    done
    [[ -n $got ]] || die "cannot download $jar from: $repos"
    [[ $(hash_of 256 "$tmp") == "$sha256" ]] || die "sha256 mismatch for $jar from $got"
    [[ $(hash_of 1 "$tmp") == "$(head -c 40 "$tmp.sha1")" ]] || die "sha1 sidecar mismatch for $jar from $got"
    mv "$tmp" "$out"
    rm -f "$tmp.sha1"
    echo "fetch-aeron-jars: $out"
done <<<"$lines"
