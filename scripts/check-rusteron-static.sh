#!/usr/bin/env bash
# Every binary and test of the repository links Aeron's C statically by default,
# so it runs outside cargo with no libaeron beside it. rusteron's `static`
# feature does that. This check reads `cargo metadata --no-deps` of the root
# workspace and of every standalone workspace (each tracked Cargo.toml that
# names rusteron or a crate forwarding `static`, and that no earlier workspace
# contains; a standalone crate forwarding `static` joins them, so the scan
# repeats until it finds no new one) and fails when
# * a package declares a rusteron-client, rusteron-archive or
#   rusteron-media-driver dependency that neither has `static` itself nor is
#   forwarded `static` by a feature of the package that its `default` feature
#   enables (directly or through other features): opting out then takes
#   `default-features = false`, and `cargo build -p <package>` stays static;
# * a package depends, with `default-features = false`, on a crate whose
#   `default` feature forwards `static` to rusteron, and neither names a
#   feature of that crate that forwards it too (`features = ["static"]`) nor
#   declares the rusteron dependency static itself (a package's dev-dependency
#   on its own directory is exempt: it only adds features to its own build):
#   Aeron would link dynamically though the package names no rusteron crate;
# * the root workspace declares no rusteron dependency at all (a check that saw
#   nothing proves nothing);
# * `git ls-files` or `cargo metadata` fails, or a tracked manifest cannot be
#   read (a check that listed nothing proves nothing).
# Only the crates the normal build links count: a dev-dependency, a
# build-dependency or a target-specific one is not part of it, so it cannot
# keep Aeron static; and only rusteron crates and the crates forwarding
# `static` to them forward it at all.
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
# JSON map package -> its features and dependency names, so a standalone
# workspace sees the crates of the workspaces read before it). Prints
# "pkg <manifest>" per package, "fwd <name>"
# per package whose `default` forwards `static` to rusteron, "seen" per rusteron
# dependency, "bad <package> <dependency>" per one that is not static and
# "nodef <package> <dependency>" per default-features = false dependency on a
# forwarding crate that leaves Aeron dynamic.
report() {
    # shellcheck disable=SC2016  # the Python program is single-quoted on purpose
    python3 -I -c '
import json, os, re, sys
names = ("rusteron-client", "rusteron-archive", "rusteron-media-driver")
state = json.load(open(sys.argv[1]))

def dep_names(package):
    # The real package name behind every dependency name the package spells
    # (a rename counts), so a feature that forwards `static` to a renamed
    # dependency is read as the crate it really is.
    return {d.get("rename") or d["name"]: d["name"] for d in package["dependencies"]}

def forwards(features, deps, start, suppliers):
    # The real package names whose `static` feature the features `start`
    # reach. Only rusteron crates and known forwarders count: a crate that
    # forwards `static` to an unrelated crate leaves Aeron dynamic.
    out, todo, done = set(), list(start), set()
    while todo:
        feature = todo.pop()
        if feature in done or feature not in features:
            continue
        done.add(feature)
        for entry in features[feature]:
            match = re.fullmatch(r"([^/]+?)\??/static", entry)
            if match:
                spelled = match.group(1)
                real = deps.get(spelled, spelled)
                if real in names or real in suppliers:
                    out.add(real)
            else:
                todo.append(entry)
    return out

def self_dev(package, dep, root):
    # A dev-dependency on the directory of the package itself only adds
    # features to its own build, which its own dependencies already decide.
    # Any other dependency with the package name is another crate and stays
    # checked.
    if dep.get("kind") != "dev" or dep.get("source") is not None:
        return False
    path = dep.get("path")
    manifest = package.get("manifest_path")
    if not path or not manifest:
        return False
    if not os.path.isabs(path):
        path = os.path.join(root, path)
    return os.path.realpath(path) == os.path.realpath(os.path.dirname(manifest))

def suppliers_of(state):
    # The packages whose `default` reaches the `static` feature of a rusteron
    # crate, directly or through another supplier.
    out = set()
    changed = True
    while changed:
        changed = False
        for name, package in state.items():
            if name in out:
                continue
            if forwards(package["features"], package["deps"], ["default"], out):
                out.add(name)
                changed = True
    return out

metadata = json.load(sys.stdin)
root = metadata.get("workspace_root") or ""
packages = metadata["packages"]
for package in packages:
    state[package["name"]] = {"features": package["features"], "deps": dep_names(package)}
suppliers = suppliers_of(state)
for package in packages:
    print("pkg " + package["manifest_path"])
    features = package["features"]
    deps = dep_names(package)
    own = forwards(features, deps, ["default"], suppliers)
    if own:
        print("fwd " + package["name"])
    # Rusteron dependencies that are static whenever the package builds. An
    # optional one is not (its feature may be off), and neither is a
    # dev-dependency, a build-dependency or a target-specific one: they are not
    # part of the normal build, so they cannot keep Aeron static there.
    has_static = set()
    for dep in package["dependencies"]:
        if dep["kind"] is not None or dep["target"] is not None or dep["optional"]:
            continue
        if dep["name"] in names:
            if "static" in dep["features"] or dep["name"] in own:
                has_static.add(dep["name"])
    for dep in package["dependencies"]:
        if dep["name"] in names:
            print("seen")
            if "static" not in dep["features"] and dep["name"] not in own:
                print("bad " + package["name"] + " " + dep["name"])
        elif dep["name"] == package["name"] and self_dev(package, dep, root):
            # A dev-dependency on the directory of the package itself only
            # adds features to its own build, which its own dependencies
            # decide.
            continue
        elif not dep["uses_default_features"] and dep["name"] in state:
            other = state[dep["name"]]
            # rusteron crates (by real name) the dependency forwards static to.
            need = forwards(other["features"], other["deps"], ["default"], suppliers)
            have = forwards(other["features"], other["deps"], dep["features"], suppliers)
            if need and not need <= have and not need <= has_static:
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
        if [ "$word" = fwd ]; then
            needles+=(-e "$name")
        fi
    done <<<"$lines"
    # Standalone workspaces: tracked manifests that mention one of the needles and
    # that no workspace read so far holds. The scan repeats until it adds no
    # needle: a standalone workspace that forwards `static` joins the needles, so
    # a standalone crate that depends on it by path (naming no rusteron crate) is
    # read too.
    while :; do
        added=0
        while IFS= read -r manifest; do
            if [ "$manifest" = Cargo.toml ]; then
                continue
            fi
            if grep -q -F -x "pkg $root/$manifest" <<<"$known"; then
                continue
            fi
            status=0
            grep -q -F "${needles[@]}" -- "$manifest" || status=$?
            if [ "$status" -ne 0 ]; then
                if [ "$status" -eq 2 ]; then
                    echo "check-rusteron-static: FAIL: cannot read $manifest" >&2
                    exit 2
                fi
                continue
            fi
            metadata=$(cargo metadata --no-deps --format-version 1 --manifest-path "$manifest") || {
                echo "check-rusteron-static: FAIL: cargo metadata failed for $manifest" >&2
                exit 2
            }
            lines=$(report "$metadata")
            known+=$'\n'$(grep '^pkg ' <<<"$lines" || true)
            while read -r word name; do
                if [ "$word" = fwd ]; then
                    case " ${needles[*]} " in
                    *" $name "*) ;;
                    *)
                        needles+=(-e "$name")
                        added=1
                        ;;
                    esac
                fi
            done <<<"$lines"
            scan "$manifest" "$lines"
        done <<<"$listing"
        if [ "$added" -eq 0 ]; then
            break
        fi
    done
fi

[ "$failed" -eq 0 ] || exit 1
echo "check-rusteron-static: PASS"
