#!/usr/bin/env bash
# Negative proof for check-rusteron-static.sh. The real tree passes. Then, one
# seeded mistake at a time, the check must fail when
# * a crate's rusteron dependency lost `static` (1);
# * a crate's `default` feature set no longer enables the `static` feature that
#   forwards to it (2), or that feature no longer forwards (3);
# * no rusteron dependency is left (4);
# and, on a throwaway git repository with a root workspace, a sample and a
# standalone workspace elsewhere, when a dependency there lacks `static` (5-7),
# when a crate naming no rusteron dependency turns off the default features of a
# forwarding crate (9; 10 and 11 pass with its `static` feature or its own static
# dependency), for a renamed dependency (12), and when `git ls-files` fails (13).
# Cases 1-4 edit `cargo metadata --no-deps` of the real tree, which reads
# manifests only and needs no build.
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/../.." && pwd -P)
checker="$repo_root/scripts/check-rusteron-static.sh"
real_git=$(command -v git)

"$checker" "$repo_root" >/dev/null

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
metadata="$work/metadata.json"

# seed <python statements over the metadata dict m>: write the real root
# workspace's metadata, changed by the statements, for the checker to read.
seed() {
    (cd "$repo_root" && cargo metadata --no-deps --format-version 1) |
        python3 -I -c '
import json, sys
m = json.load(sys.stdin)
'"$1"'
json.dump(m, sys.stdout)
' >"$metadata"
}

# expect_failure <message>: the check on the seeded metadata must fail, naming <message>.
expect_failure() {
    local out
    if out=$(RUSTERON_STATIC_METADATA="$metadata" "$checker" "$repo_root" 2>&1); then
        echo "expected failure containing: $1" >&2
        echo "$out" >&2
        exit 1
    fi
    grep -F -q "$1" <<<"$out" || { echo "$out" >&2; exit 1; }
}

# 1. A member's dependency without `static`: the harness's own, direct.
seed '
for p in m["packages"]:
    for d in p["dependencies"]:
        if p["name"] == "ergo-aeron-cluster-test-harness" and d["name"] == "rusteron-client":
            d["features"] = [f for f in d["features"] if f != "static"]
'
expect_failure 'ergo-aeron-cluster-test-harness depends on rusteron-client without the static feature'

# 2. The published crate's `default` no longer enables `static`.
seed '
for p in m["packages"]:
    if p["name"] == "ergo-aeron-cluster":
        p["features"]["default"] = []
'
expect_failure 'ergo-aeron-cluster depends on rusteron-client without the static feature'

# 3. Its `static` feature no longer forwards to rusteron.
seed '
for p in m["packages"]:
    if p["name"] == "ergo-aeron-cluster":
        p["features"]["static"] = []
'
expect_failure 'ergo-aeron-cluster depends on rusteron-client without the static feature'

# 4. Not vacuous: no rusteron dependency at all.
seed '
for p in m["packages"]:
    p["dependencies"] = [d for d in p["dependencies"] if not d["name"].startswith("rusteron-")]
'
expect_failure 'no rusteron dependency in the root workspace'

# fixture <dir> <member features> <sample dep> <standalone dep>: a git repository
# with a root workspace holding one member (rusteron-client with the given
# [features] block), a sample and a standalone crate outside samples/, each its
# own workspace with the given dependency line. Only the index matters.
fixture() {
    local dir=$1 features=$2 sample=$3 other=$4 crate
    mkdir -p "$dir/member/src" "$dir/samples/s/src" "$dir/other/src"
    "$real_git" -C "$dir" init -q
    cat >"$dir/Cargo.toml" <<EOF
[workspace]
members = ["member"]
resolver = "3"

[workspace.dependencies]
rusteron-client = "0.3.3"
EOF
    cat >"$dir/member/Cargo.toml" <<EOF
[package]
name = "member"
version = "0.1.0"
edition = "2024"

[dependencies]
rusteron-client = { workspace = true }

$features
EOF
    for crate in samples/s:"$sample" other:"$other"; do
        cat >"$dir/${crate%%:*}/Cargo.toml" <<EOF
[package]
name = "$(basename "${crate%%:*}")"
version = "0.1.0"
edition = "2024"

[workspace]

[dependencies]
${crate#*:}
EOF
    done
    : >"$dir/member/src/lib.rs"
    : >"$dir/samples/s/src/lib.rs"
    : >"$dir/other/src/lib.rs"
    "$real_git" -C "$dir" add -A
}

static_dep='rusteron-client = { version = "=0.3.3", features = ["static"] }'
plain_dep='rusteron-client = "=0.3.3"'
forwarded='[features]
default = ["static"]
static = ["rusteron-client/static"]'
# Unforwarded: nothing in `default` enables `static`.
not_default='[features]
default = []
static = ["rusteron-client/static"]'
fixture_ok="$work/ok"
fixture "$fixture_ok" "$forwarded" "$static_dep" "$static_dep"

# run_fixture <dir>: run the checker on a fixture, printing its output.
run_fixture() { "$checker" "$1" 2>&1; }

# expect_fixture_failure <dir> <message>
expect_fixture_failure() {
    local out
    if out=$(run_fixture "$1"); then
        echo "expected failure containing: $2" >&2
        echo "$out" >&2
        exit 1
    fi
    grep -F -q "$2" <<<"$out" || { echo "$out" >&2; exit 1; }
}

# The fixture's member has no `static` on its dependency, only the default
# feature forwarding it: it passes (the shape of a crate with default = ["static"]),
# and so does the sample or standalone crate with `static` declared directly.
out=$(run_fixture "$fixture_ok") || { echo "$out" >&2; exit 1; }
grep -F -q 'PASS' <<<"$out" || { echo "$out" >&2; exit 1; }

# 5. A sample that dropped `static`.
fixture "$work/sample" "$forwarded" "$plain_dep" "$static_dep"
expect_fixture_failure "$work/sample" 's depends on rusteron-client without the static feature'

# 6. A standalone workspace outside samples/ that dropped `static`.
fixture "$work/other" "$forwarded" "$static_dep" "$plain_dep"
expect_fixture_failure "$work/other" 'other depends on rusteron-client without the static feature'

# 7. A member whose `default` does not enable the forwarding feature.
fixture "$work/default" "$not_default" "$static_dep" "$static_dep"
expect_fixture_failure "$work/default" 'member depends on rusteron-client without the static feature'

# forwarder_fixture <dir> <forwarder rusteron dependency line> <forwarder features>
# <app dependency options> [<app extra dependency>]: a git repository whose root
# workspace holds `forwarder` (whose `default` may forward `static` to rusteron)
# and, in its own workspace under samples/, an `app` that depends on the
# forwarder by path and may name no rusteron crate at all.
forwarder_fixture() {
    local dir=$1 dep=$2 features=$3 options=$4 extra=${5:-}
    mkdir -p "$dir/forwarder/src" "$dir/samples/app/src"
    "$real_git" -C "$dir" init -q
    cat >"$dir/Cargo.toml" <<EOF
[workspace]
members = ["forwarder"]
resolver = "3"
EOF
    cat >"$dir/forwarder/Cargo.toml" <<EOF
[package]
name = "forwarder"
version = "0.1.0"
edition = "2024"

[dependencies]
$dep

$features
EOF
    cat >"$dir/samples/app/Cargo.toml" <<EOF
[package]
name = "app"
version = "0.1.0"
edition = "2024"

[workspace]

[dependencies]
forwarder = { path = "../../forwarder", $options }
$extra
EOF
    : >"$dir/forwarder/src/lib.rs"
    : >"$dir/samples/app/src/lib.rs"
    "$real_git" -C "$dir" add -A
}

# expect_fixture_pass <dir>
expect_fixture_pass() {
    local out
    out=$(run_fixture "$1") || { echo "$out" >&2; exit 1; }
    grep -F -q 'PASS' <<<"$out" || { echo "$out" >&2; exit 1; }
}

# 9. A crate that names no rusteron dependency and depends on the forwarding
# crate with `default-features = false`: Aeron would link dynamically.
fixture_dep='rusteron-client = "=0.3.3"'
fixture_feat='[features]
default = ["static"]
static = ["rusteron-client/static"]'
forwarder_fixture "$work/nodefault" "$fixture_dep" "$fixture_feat" 'default-features = false'
expect_fixture_failure "$work/nodefault" 'app depends on forwarder with default-features = false'

# 10. The same, with the forwarder's `static` feature named: it passes.
forwarder_fixture "$work/explicit" "$fixture_dep" "$fixture_feat" 'default-features = false, features = ["static"]'
expect_fixture_pass "$work/explicit"

# 11. The same, but the crate declares rusteron `static` itself: it passes.
forwarder_fixture "$work/own" "$fixture_dep" "$fixture_feat" 'default-features = false' \
    'rusteron-client = { version = "=0.3.3", features = ["static"] }'
expect_fixture_pass "$work/own"

# 12. A renamed dependency (`aeron = { package = "rusteron-client" }`) forwarded
# as `aeron/static` is static; with `default` not enabling it, it is not.
renamed_dep='aeron = { package = "rusteron-client", version = "=0.3.3" }'
forwarder_fixture "$work/renamed" "$renamed_dep" '[features]
default = ["static"]
static = ["aeron/static"]' 'default-features = true'
expect_fixture_pass "$work/renamed"
forwarder_fixture "$work/renamed-off" "$renamed_dep" '[features]
default = []
static = ["aeron/static"]' 'default-features = true'
expect_fixture_failure "$work/renamed-off" 'forwarder depends on rusteron-client without the static feature'

# 13. `git ls-files` fails: a check that listed nothing proves nothing.
mkdir -p "$work/stub"
cat >"$work/stub/git" <<EOF
#!/bin/sh
[ "\$1" = ls-files ] && exit 1
exec "$real_git" "\$@"
EOF
chmod +x "$work/stub/git"
if out=$(PATH="$work/stub:$PATH" run_fixture "$fixture_ok"); then
    echo "expected failure when git ls-files fails" >&2
    echo "$out" >&2
    exit 1
fi
grep -F -q 'git ls-files failed' <<<"$out" || { echo "$out" >&2; exit 1; }

echo "test-rusteron-static: PASS"
