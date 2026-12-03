#!/usr/bin/env bash
# Prove check-aeron-version.sh fails, naming the culprit, when any one Aeron
# source drifts: a rusteron crate bundling another Aeron (in Cargo.lock or in
# a sample's own lock), a cached jar whose bytes are not the pinned ones or
# that has no pin, and the fail-closed cases (.upstream-pins missing, with no
# or two aeron= lines, a malformed or repeated line, or a missing jar pin; a
# Cargo.lock missing or unreadable; a rusteron crate without aeron/version.txt;
# no Aeron-bundling rusteron; a rusteron crate cargo cannot locate offline or
# does not resolve from its lock). A consistent fixture passes, with and
# without cached jars, so each failure comes from its one mutation.
# The fixture is a throwaway git repo whose rusteron crates are path crates,
# so cargo metadata runs offline.
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/../.." && pwd)
checker="$repo_root/scripts/check-aeron-version.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

jars=(aeron-all-1.53.3.jar aeron-all-1.53.3-sources.jar aeron-cluster-1.53.3.jar aeron-archive-1.53.3.jar aeron-samples-1.53.3.jar)

crate() { # dir name version [aeron-version]
    mkdir -p "$1/crates/$2/src"
    printf '[package]\nname = "%s"\nversion = "%s"\nedition = "2021"\npublish = false\n' "$2" "$3" >"$1/crates/$2/Cargo.toml"
    : >"$1/crates/$2/src/lib.rs"
    if [[ -n ${4:-} ]]; then
        mkdir -p "$1/crates/$2/aeron"
        printf '%s\n' "$4" >"$1/crates/$2/aeron/version.txt"
    fi
}

base="$work/base"
mkdir -p "$base/app/src" "$base/scripts"
printf '[workspace]\nmembers = ["app"]\nresolver = "2"\n' >"$base/Cargo.toml"
cat >"$base/app/Cargo.toml" <<'EOF'
[package]
name = "app"
version = "0.1.0"
edition = "2021"
publish = false

[dependencies]
rusteron-client = { path = "../crates/rusteron-client" }
rusteron-media-driver = { path = "../crates/rusteron-media-driver" }
rusteron-code-gen = { path = "../crates/rusteron-code-gen" }
EOF
: >"$base/app/src/lib.rs"
crate "$base" rusteron-client 0.2.11 1.53.3
crate "$base" rusteron-media-driver 0.2.11 1.53.3
crate "$base" rusteron-code-gen 0.2.11 # bundles no Aeron, so it is not a source
cargo generate-lockfile --offline --quiet --manifest-path "$base/Cargo.toml"
pins() { # dir -> a consistent .upstream-pins: every jar's bytes are its name
    printf '# fixture\naeron=1.53.3\n' >"$1/.upstream-pins"
    local jar
    for jar in "${jars[@]}"; do
        printf '%s=%s\n' "$jar" "$(printf '%s' "$jar" | shasum -a 256 | cut -d' ' -f1)" >>"$1/.upstream-pins"
    done
}
pins "$base"
git -C "$base" init -q

fixture() { # name -> fresh copy of the consistent fixture
    rm -rf "${work:?}/$1"
    cp -R "$base" "$work/$1"
    echo "$work/$1"
}

expect_pass() { # label dir
    if ! out=$(AERON_VERSION_ROOT="$2" "$checker" 2>&1); then
        echo "$1: expected PASS, got:" >&2
        echo "$out" >&2
        exit 1
    fi
}

expect_fail() { # label dir needle...
    local label=$1 dir=$2
    shift 2
    if out=$(AERON_VERSION_ROOT="$dir" "$checker" 2>&1); then
        echo "$label: expected FAIL, got:" >&2
        echo "$out" >&2
        exit 1
    fi
    for needle in "$@"; do
        if ! grep -F -q -- "$needle" <<<"$out"; then
            echo "$label: failure does not name '$needle':" >&2
            echo "$out" >&2
            exit 1
        fi
    done
    echo "caught $label:"
    grep -E '^  - |version (1\.52|1\.54)' <<<"$out" | sed 's/^/    /'
}

# Positive control: consistent, nothing fetched.
dir=$(fixture pass)
expect_pass "consistent fixture" "$dir"

# The upstream watch's other keys may share the file.
printf 'sbe=1.41.0\nrusteron_aeron=1.53.3\n' >>"$dir/.upstream-pins"
expect_pass "other upstream keys in the pin file" "$dir"

# (a) rusteron bumped to a release bundling another Aeron.
dir=$(fixture rusteron)
crate "$dir" rusteron-media-driver 0.2.12 1.54.0
cargo generate-lockfile --offline --quiet --manifest-path "$dir/Cargo.toml"
expect_fail "rusteron bundling another Aeron" "$dir" \
    'version 1.54.0     rusteron-media-driver 0.2.12' 'version 1.53.3     rusteron-client 0.2.11' \
    'version 1.53.3     .upstream-pins' 'Aeron versions disagree: 1.53.3, 1.54.0'

# (b) cached jars: the pinned bytes pass; changed bytes, or a jar with no pin
# (an earlier release's included), fail.
dir=$(fixture cached)
libs="$dir/target/aeron-jars/1.53.3"
mkdir -p "$libs"
for jar in "${jars[@]}"; do printf '%s' "$jar" >"$libs/$jar"; done
expect_pass "cached jars with the pinned bytes" "$dir"
grep -F -q '5 cached jars match' <<<"$out" || { echo "pass output does not count the cached jars: $out" >&2; exit 1; }
printf 'x' >>"$libs/aeron-all-1.53.3.jar"
expect_fail "cached jar with other bytes" "$dir" 'target/aeron-jars/1.53.3/aeron-all-1.53.3.jar does not match its sha256 in .upstream-pins'
printf '%s' aeron-all-1.53.3.jar >"$libs/aeron-all-1.53.3.jar"
mkdir -p "$dir/target/aeron-jars/1.52.2"
: >"$dir/target/aeron-jars/1.52.2/aeron-all-1.52.2.jar"
expect_fail "cached jar with no pin" "$dir" 'target/aeron-jars/1.52.2/aeron-all-1.52.2.jar has no sha256 in .upstream-pins'

# Fail closed: a bundling crate without aeron/version.txt.
dir=$(fixture no-stamp)
rm "$dir/crates/rusteron-client/aeron/version.txt"
expect_fail "rusteron crate without aeron/version.txt" "$dir" \
    'rusteron-client 0.2.11 has no' 'aeron/version.txt to read its Aeron version from'

# Fail closed when cargo cannot locate a rusteron crate offline: CI and a fresh
# machine have no registry until something is fetched. A registry dependency
# and an empty CARGO_HOME reproduce that without the network.
dir=$(fixture no-registry)
printf '[package]\nname = "app"\nversion = "0.1.0"\nedition = "2021"\npublish = false\n\n[dependencies]\nrusteron-client = "=0.2.11"\n' >"$dir/app/Cargo.toml"
cat >"$dir/Cargo.lock" <<'EOF'
version = 4

[[package]]
name = "app"
version = "0.1.0"
dependencies = [
 "rusteron-client",
]

[[package]]
name = "rusteron-client"
version = "0.2.11"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "64491b3f092615e98d365c2398bd466aeba527e096bb8714545dc6d223d7eb06"
EOF
mkdir -p "$work/empty-cargo-home"
(
    export CARGO_HOME="$work/empty-cargo-home"
    expect_fail "rusteron crate not downloaded (no registry)" "$dir" \
        'cargo metadata --locked --offline failed for Cargo.lock' 'rusteron-client'
)

# Fail closed when cargo succeeds but does not resolve a lock's rusteron: a
# Cargo.lock left in a workspace member is ignored by cargo, which resolves
# the member from the workspace's lock, so the Aeron of the rusteron it lists
# cannot be read.
dir=$(fixture stranded-lock)
printf 'version = 4\n\n[[package]]\nname = "app"\nversion = "0.1.0"\ndependencies = [\n "rusteron-client",\n]\n\n[[package]]\nname = "rusteron-client"\nversion = "0.2.10"\n' >"$dir/app/Cargo.lock"
expect_fail "lock cargo does not resolve from (stranded in a workspace member)" "$dir" \
    'cargo metadata did not resolve rusteron-client 0.2.10 from app/Cargo.lock'

# Fail closed: Cargo.lock missing, unreadable or without rusteron; the pin
# file missing or malformed.
dir=$(fixture no-lock)
rm "$dir/Cargo.lock"
expect_fail "Cargo.lock missing" "$dir" 'Cargo.lock is missing'
dir=$(fixture bad-lock)
printf 'not toml [[\n' >"$dir/Cargo.lock"
expect_fail "Cargo.lock unreadable" "$dir" 'cannot read Cargo.lock'
dir=$(fixture no-rusteron)
printf '[package]\nname = "app"\nversion = "0.1.0"\nedition = "2021"\npublish = false\n' >"$dir/app/Cargo.toml"
cargo generate-lockfile --offline --quiet --manifest-path "$dir/Cargo.toml"
expect_fail "Cargo.lock without rusteron" "$dir" 'Cargo.lock lists no rusteron crate'
dir=$(fixture code-gen-only)
printf '[package]\nname = "app"\nversion = "0.1.0"\nedition = "2021"\npublish = false\n\n[dependencies]\nrusteron-code-gen = { path = "../crates/rusteron-code-gen" }\n' >"$dir/app/Cargo.toml"
cargo generate-lockfile --offline --quiet --manifest-path "$dir/Cargo.toml"
expect_fail "Cargo.lock with no Aeron-bundling rusteron" "$dir" 'no rusteron crate in Cargo.lock bundles Aeron'
dir=$(fixture no-pin)
rm "$dir/.upstream-pins"
expect_fail "pin file missing" "$dir" '.upstream-pins is missing'
dir=$(fixture no-version)
grep -v '^aeron=' "$base/.upstream-pins" >"$dir/.upstream-pins"
expect_fail "no aeron= line" "$dir" '.upstream-pins must hold exactly one aeron=<version> line'
dir=$(fixture two-versions)
printf 'aeron=1.54.0\n' >>"$dir/.upstream-pins"
expect_fail "two aeron= lines" "$dir" '.upstream-pins must hold exactly one aeron=<version> line'
dir=$(fixture bad-hash)
printf 'aeron-driver-1.53.3.jar=0123abc\n' >>"$dir/.upstream-pins"
expect_fail "short hash" "$dir" '.upstream-pins: malformed line: aeron-driver-1.53.3.jar=0123abc'
dir=$(fixture repeated)
tail -n 1 "$base/.upstream-pins" >>"$dir/.upstream-pins"
expect_fail "repeated jar pin" "$dir" '.upstream-pins pins aeron-samples-1.53.3.jar twice'
dir=$(fixture missing-jar-pin)
grep -v '^aeron-cluster-' "$base/.upstream-pins" >"$dir/.upstream-pins"
expect_fail "missing jar pin" "$dir" '.upstream-pins has no sha256 for aeron-cluster-1.53.3.jar'

# A standalone crate's own Cargo.lock (the samples' are gitignored and resolved
# by `just build`) counts too: sharing the root's rusteron passes, resolving a
# rusteron that bundles another Aeron fails, naming that lock.
dir=$(fixture sample)
mkdir -p "$dir/samples/demo/src"
: >"$dir/samples/demo/src/lib.rs"
sample_manifest() { # dir rusteron-client-path
    printf '[package]\nname = "demo"\nversion = "0.1.0"\nedition = "2021"\npublish = false\n\n[workspace]\n\n[dependencies]\nrusteron-client = { path = "%s" }\n' "$2" >"$1/samples/demo/Cargo.toml"
    cargo generate-lockfile --offline --quiet --manifest-path "$1/samples/demo/Cargo.toml"
}
sample_manifest "$dir" ../../crates/rusteron-client
expect_pass "sample lock on the same rusteron" "$dir"
grep -F -q 'samples/demo/Cargo.lock' <<<"$out" || { echo "pass output does not list the sample's lock: $out" >&2; exit 1; }
crate "$dir/samples/demo/vendor" rusteron-client 0.2.12 1.54.0
sample_manifest "$dir" vendor/crates/rusteron-client
expect_fail "sample lock bundling another Aeron" "$dir" \
    'version 1.54.0     rusteron-client 0.2.12 (samples/demo/Cargo.lock)' 'Aeron versions disagree: 1.53.3, 1.54.0'

# A directory git ignores (scratch copies of old checkouts) is not part of the
# tree: the same stale lock inside it does not fail the check, and is not read.
dir=$(fixture ignored)
printf 'scratch/\n' >"$dir/.gitignore"
mkdir -p "$dir/scratch/old/src"
: >"$dir/scratch/old/src/lib.rs"
crate "$dir/scratch/old/vendor" rusteron-client 0.2.12 1.54.0
printf '[package]\nname = "old"\nversion = "0.1.0"\nedition = "2021"\npublish = false\n\n[workspace]\n\n[dependencies]\nrusteron-client = { path = "vendor/crates/rusteron-client" }\n' >"$dir/scratch/old/Cargo.toml"
cargo generate-lockfile --offline --quiet --manifest-path "$dir/scratch/old/Cargo.toml"
expect_pass "stale lock in a directory git ignores" "$dir"
if grep -F -q 'scratch/' <<<"$out"; then
    echo "an ignored directory's lock was read: $out" >&2
    exit 1
fi

echo "test-aeron-version: PASS (5 consistent fixtures pass; 17 drifts caught)"
