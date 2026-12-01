#!/usr/bin/env bash
# Every binary and test of the repository links Aeron's C statically by default,
# so it runs outside cargo with no libaeron beside it. rusteron's `static`
# feature does that. This check reads `cargo metadata --no-deps` of the root
# workspace and of every standalone workspace (each tracked Cargo.toml that
# names rusteron or a crate forwarding `static`, and that no earlier workspace
# contains) and fails when
# * a package declares a rusteron-client, rusteron-archive or
#   rusteron-media-driver dependency that neither has `static` itself nor is
#   forwarded `static` by a feature of the package that its `default` feature
#   enables (directly or through other features): opting out then takes
#   `default-features = false`, and `cargo build -p <package>` stays static;
# * a package depends, with `default-features = false`, on a crate whose
#   `default` feature forwards `static` to rusteron, and neither names a
#   feature of that crate that forwards it too (`features = ["static"]`) nor
#   declares the rusteron dependency static itself: Aeron would link
#   dynamically though the package names no rusteron crate;
# * the root workspace declares no rusteron dependency at all (a check that saw
#   nothing proves nothing);
# * `git ls-files` or `cargo metadata` fails (a check that listed nothing
#   proves nothing).
# RUSTERON_STATIC_METADATA names a `cargo metadata --no-deps` JSON file to read
# for the root workspace instead, and checks only it (the script's own test
# seeds one).
set -euo pipefail

cd "${1:-$(dirname "$0")/..}"
root=$(pwd -P)

# Forwarding state shared by report calls (they run in subshells).
state=$(mktemp)
trap 'rm -f "$state"' EXIT
echo '{}' >"$state"

# report <metadata json>: reads and extends the forwarding state in $state (a
# JSON map package -> features, so a standalone workspace sees the crates of the
# workspaces read before it). Prints "pkg <manifest>" per package, "fwd <name>"
# per package whose `default` forwards `static` to rusteron, "seen" per rusteron
# dependency, "bad <package> <dependency>" per one that is not static and
# "nodef <package> <dependency>" per default-features = false dependency on a
# forwarding crate that leaves Aeron dynamic.
report() {
    python3 -I -c '
import json, re, sys
names = ("rusteron-client", "rusteron-archive", "rusteron-media-driver")
state = json.load(open(sys.argv[1]))

def forwards(features, start):
    # The dependency names (as the package spells them, so a rename counts)
    # that `static` reaches from the features `start`.
    out, todo, done = set(), list(start), set()
    while todo:
        feature = todo.pop()
        if feature in done or feature not in features:
            continue
        done.add(feature)
        for entry in features[feature]:
            match = re.fullmatch(r"([^/]+?)\??/static", entry)
            if match:
                out.add(match.group(1))
            else:
                todo.append(entry)
    return out

packages = json.load(sys.stdin)["packages"]
for package in packages:
    state[package["name"]] = package["features"]
for package in packages:
    print("pkg " + package["manifest_path"])
    if forwards(package["features"], ["default"]):
        print("fwd " + package["name"])
    own = forwards(package["features"], ["default"])
    # Rusteron dependencies that are static whenever the package builds (an
    # optional one is not: its feature may be off).
    has_static = set()
    for dep in package["dependencies"]:
        if dep["name"] in names and not dep["optional"]:
            key = dep.get("rename") or dep["name"]
            if "static" in dep["features"] or key in own:
                has_static.add(dep["name"])
    for dep in package["dependencies"]:
        if dep["name"] in names:
            print("seen")
            if "static" not in dep["features"] and (dep.get("rename") or dep["name"]) not in own:
                print("bad " + package["name"] + " " + dep["name"])
        elif not dep["uses_default_features"] and dep["name"] in state:
            features = state[dep["name"]]
            # rusteron crates (by real name) the dependency forwards static to.
            need = forwards(features, ["default"])
            if need and not need <= forwards(features, dep["features"]) and not need <= has_static:
                print("nodef " + package["name"] + " " + dep["name"])
json.dump(state, open(sys.argv[1], "w"))
' "$state" <<<"$1"
}

failed=0
# scan <label> <report>: print the failures of one workspace's report.
scan() {
    local label=$1 lines=$2 word package dep
    while read -r word package dep; do
        case "$word" in
        bad)
            echo "check-rusteron-static: FAIL: $package depends on $dep without the static feature ($label)" >&2
            failed=1
            ;;
        nodef)
            echo "check-rusteron-static: FAIL: $package depends on $dep with default-features = false, without its static feature or a static rusteron dependency of its own ($label)" >&2
            failed=1
            ;;
        *) ;;
        esac
    done <<<"$lines"
}

if [ -n "${RUSTERON_STATIC_METADATA:-}" ]; then
    lines=$(report "$(cat "$RUSTERON_STATIC_METADATA")")
else
    metadata=$(cargo metadata --no-deps --format-version 1) || {
        echo "check-rusteron-static: FAIL: cargo metadata failed in the root workspace" >&2
        exit 2
    }
    lines=$(report "$metadata")
fi
if ! grep -q '^seen$' <<<"$lines"; then
    echo "check-rusteron-static: FAIL: no rusteron dependency in the root workspace" >&2
    exit 2
fi
scan "the root workspace" "$lines"

if [ -z "${RUSTERON_STATIC_METADATA:-}" ]; then
    listing=$(git ls-files '*Cargo.toml') || {
        echo "check-rusteron-static: FAIL: git ls-files failed in $root" >&2
        exit 2
    }
    if [ -z "$listing" ]; then
        echo "check-rusteron-static: FAIL: git ls-files lists no Cargo.toml in $root" >&2
        exit 2
    fi
    known=$(grep '^pkg ' <<<"$lines")
    # Names a manifest must mention to be read: rusteron, or a package whose
    # `default` forwards `static` (the crates that bring Aeron in unnamed).
    needles=(-e rusteron)
    while read -r word name; do
        [ "$word" = fwd ] && needles+=(-e "$name")
    done <<<"$lines"
    # Standalone workspaces: tracked manifests that mention one of them and that
    # no workspace read so far holds.
    while IFS= read -r manifest; do
        if [ "$manifest" = Cargo.toml ] || ! grep -q -F "${needles[@]}" "$manifest" ||
            grep -q -F -x "pkg $root/$manifest" <<<"$known"; then
            continue
        fi
        metadata=$(cargo metadata --no-deps --format-version 1 --manifest-path "$manifest") || {
            echo "check-rusteron-static: FAIL: cargo metadata failed for $manifest" >&2
            exit 2
        }
        lines=$(report "$metadata")
        known+=$'\n'$(grep '^pkg ' <<<"$lines" || true)
        scan "$manifest" "$lines"
    done <<<"$listing"
fi

[ "$failed" -eq 0 ] || exit 1
echo "check-rusteron-static: PASS"
