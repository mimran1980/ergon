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
# A static rusteron that is only a dev-dependency, a build-dependency or
# target-specific does not make the normal build static (14-16; 11 passes with a
# normal one). A standalone crate that depends on another standalone forwarding
# crate is reached (17), and a tracked manifest that cannot be read is an error
# (18). A crate whose `default` forwards `static` to a crate that is not
# rusteron leaves Aeron dynamic, so turning off its default features is
# harmless (19).
# A crate's dev-dependency on its own directory passes (20), but the same
# dependency in `[dependencies]` (21), a dev-dependency aliased to another crate
# with the same package name (22), a dev-dependency on a differently named
# forwarding crate (23) and a dev-dependency on another copy of the same package
# name (24) fail.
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
# <app dependency options> [<app extra dependency>] [<forwarder extra dependency>]
# [<app name>] [<app dependency section>] [<app own block>]: a git repository
# whose root workspace holds `forwarder` (whose `default` may forward `static`
# to rusteron) and, in its own workspace under samples/, an app that depends on
# the forwarder by path and may name no rusteron crate at all.
forwarder_fixture() {
    local dir=$1 dep=$2 features=$3 options=$4 extra=${5:-} more=${6:-} app=${7:-app} section=${8:-[dependencies]} own=${9:-}
    mkdir -p "$dir/forwarder/src" "$dir/samples/$app/src"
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
$more

$features
EOF
    cat >"$dir/samples/$app/Cargo.toml" <<EOF
[package]
name = "$app"
version = "0.1.0"
edition = "2024"

[workspace]

$own
$section
forwarder = { path = "../../forwarder", $options }
$extra
EOF
    : >"$dir/forwarder/src/lib.rs"
    : >"$dir/samples/$app/src/lib.rs"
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

# 14. A dev-dependency's static rusteron does not make the normal build static:
# the app's own dependency still needs the forwarder's `static`.
forwarder_fixture "$work/dev-static" "$fixture_dep" "$fixture_feat" 'default-features = false' \
    '' '' 'app' '[dependencies]' '[dev-dependencies]
rusteron-client = { version = "=0.3.3", features = ["static"] }'
expect_fixture_failure "$work/dev-static" 'app depends on forwarder with default-features = false'

# 15. A build-dependency's static rusteron does not either.
forwarder_fixture "$work/build-static" "$fixture_dep" "$fixture_feat" 'default-features = false' \
    '' '' 'app' '[dependencies]' '[build-dependencies]
rusteron-client = { version = "=0.3.3", features = ["static"] }'
expect_fixture_failure "$work/build-static" 'app depends on forwarder with default-features = false'

# 16. A target-specific static rusteron does not either.
target_static="[target.'cfg(windows)'.dependencies]
rusteron-client = { version = \"=0.3.3\", features = [\"static\"] }"
forwarder_fixture "$work/target-static" "$fixture_dep" "$fixture_feat" 'default-features = false' \
    '' '' 'app' '[dependencies]' "$target_static"
expect_fixture_failure "$work/target-static" 'app depends on forwarder with default-features = false'

# The normal, unconditional static dependency of case 11 still satisfies it.

# chain_fixture <dir>: a git repository whose root workspace holds `member` (a
# rusteron dependency) and whose standalone workspaces hold `mid` (a crate whose
# `default` forwards `static` to rusteron) and `app` (which depends on `mid` by
# path with `default-features = false`, naming neither rusteron nor a crate of
# the root workspace).
chain_fixture() {
    local dir=$1
    mkdir -p "$dir/member/src" "$dir/mid/src" "$dir/app/src"
    "$real_git" -C "$dir" init -q
    cat >"$dir/Cargo.toml" <<EOF
[workspace]
members = ["member"]
resolver = "3"
EOF
    cat >"$dir/member/Cargo.toml" <<EOF
[package]
name = "member"
version = "0.1.0"
edition = "2024"

[dependencies]
rusteron-client = { version = "=0.3.3", features = ["static"] }
EOF
    cat >"$dir/mid/Cargo.toml" <<EOF
[package]
name = "mid"
version = "0.1.0"
edition = "2024"

[workspace]

[dependencies]
rusteron-client = { version = "=0.3.3" }

[features]
default = ["static"]
static = ["rusteron-client/static"]
EOF
    cat >"$dir/app/Cargo.toml" <<EOF
[package]
name = "app"
version = "0.1.0"
edition = "2024"

[workspace]

[dependencies]
mid = { path = "../mid", default-features = false }
EOF
    : >"$dir/member/src/lib.rs"
    : >"$dir/mid/src/lib.rs"
    : >"$dir/app/src/lib.rs"
    "$real_git" -C "$dir" add -A
}

# 17. A standalone crate that depends on another standalone forwarding crate:
# the discovery must reach it, or the violation goes unnoticed.
chain_fixture "$work/chain"
expect_fixture_failure "$work/chain" 'app depends on mid with default-features = false'

# 18. A tracked manifest that cannot be read: the check must say so, not skip it.
fixture "$work/unreadable" "$forwarded" "$static_dep" "$static_dep"
mkdir -p "$work/unreadable/locked"
ln -s nowhere "$work/unreadable/locked/Cargo.toml"
"$real_git" -C "$work/unreadable" add -A
status=0
out=$(run_fixture "$work/unreadable") || status=$?
if [ "$status" -eq 0 ]; then
    echo "expected failure when a tracked manifest cannot be read" >&2
    echo "$out" >&2
    exit 1
fi
if [ "$status" -ne 2 ]; then
    echo "expected exit status 2 when a tracked manifest cannot be read, got $status" >&2
    echo "$out" >&2
    exit 1
fi
grep -F -q 'cannot read' <<<"$out" || { echo "$out" >&2; exit 1; }

# members_fixture <dir> <member rusteron dependency> <forwarder dependency>
# <forwarder features> <app dependency options>: a git repository whose root
# workspace holds three members: `member` (a rusteron dependency, so the
# workspace is not vacuous), `forwarder` (whose `default` may forward `static`)
# and `app` (which depends on the forwarder by path).
members_fixture() {
    local dir=$1 member_dep=$2 fwd_dep=$3 fwd_features=$4 options=$5
    mkdir -p "$dir/member/src" "$dir/forwarder/src" "$dir/app/src"
    "$real_git" -C "$dir" init -q
    cat >"$dir/Cargo.toml" <<EOF
[workspace]
members = ["member", "forwarder", "app"]
resolver = "3"
EOF
    cat >"$dir/member/Cargo.toml" <<EOF
[package]
name = "member"
version = "0.1.0"
edition = "2024"

[dependencies]
$member_dep
EOF
    cat >"$dir/forwarder/Cargo.toml" <<EOF
[package]
name = "forwarder"
version = "0.1.0"
edition = "2024"

[dependencies]
$fwd_dep

$fwd_features
EOF
    cat >"$dir/app/Cargo.toml" <<EOF
[package]
name = "app"
version = "0.1.0"
edition = "2024"

[dependencies]
forwarder = { path = "../forwarder", $options }
EOF
    : >"$dir/member/src/lib.rs"
    : >"$dir/forwarder/src/lib.rs"
    : >"$dir/app/src/lib.rs"
    "$real_git" -C "$dir" add -A
}

# 19. A crate whose `default` forwards `static` to a crate that is not rusteron
# does not make Aeron dynamic: turning off its default features is harmless.
members_fixture "$work/unrelated" \
    'rusteron-client = { version = "=0.3.3", features = ["static"] }' \
    'bar = "1"' \
    '[features]
default = ["bar/static"]' \
    'default-features = false'
expect_fixture_pass "$work/unrelated"

# 20. A crate's dev-dependency on itself with `default-features = false` (it only
# turns on a test feature of its own build) passes, though its rusteron
# dependency is optional; the same dev-dependency on another forwarding crate
# is case 23, and on another copy of the same package name case 24.
forwarder_fixture "$work/self" 'rusteron-client = { version = "=0.3.3", optional = true }' '[features]
default = ["static"]
static = ["dep:rusteron-client", "rusteron-client/static"]
test-seams = []

[dev-dependencies]
forwarder = { path = ".", default-features = false, features = ["test-seams"] }' 'default-features = true'
expect_fixture_pass "$work/self"

# 21. The same dependency in `[dependencies]`: it is not a dev-dependency on
# its own directory, so it names another crate and stays checked.
forwarder_fixture "$work/self-normal" 'rusteron-client = { version = "=0.3.3", optional = true }' '[features]
default = ["static"]
static = ["dep:rusteron-client", "rusteron-client/static"]' 'default-features = true' '' \
    'forwarder = { path = ".", default-features = false }'
expect_fixture_failure "$work/self-normal" 'forwarder depends on forwarder with default-features = false'

# 22. A dev-dependency aliased to another crate with the same package name: it
# is another copy of the crate, so it stays checked.
forwarder_fixture "$work/self-alias" 'rusteron-client = { version = "=0.3.3", optional = true }' '[features]
default = ["static"]
static = ["dep:rusteron-client", "rusteron-client/static"]

[dev-dependencies]
prev = { package = "forwarder", version = "0.1.0", default-features = false }' 'default-features = true'
expect_fixture_failure "$work/self-alias" 'forwarder depends on forwarder with default-features = false'

# 23. A dev-dependency on another forwarding crate, whose name starts with the
# dependent's: another crate, so it stays checked.
forwarder_fixture "$work/app-dev" 'rusteron-client = { version = "=0.3.3", optional = true }' '[features]
default = ["static"]
static = ["dep:rusteron-client", "rusteron-client/static"]' 'default-features = false' '' '' \
    'forwarder-app' '[dev-dependencies]'
expect_fixture_failure "$work/app-dev" 'forwarder-app depends on forwarder with default-features = false'

# 24. A dev-dependency on another copy of the same package name, in another
# directory: the package name matches, but the path does not name its own
# directory, so it is another crate and stays checked.
forwarder_fixture "$work/self-copy" 'rusteron-client = { version = "=0.3.3", optional = true }' '[features]
default = ["static"]
static = ["dep:rusteron-client", "rusteron-client/static"]' 'default-features = false' '' '' \
    'forwarder' '[dev-dependencies]' '[dependencies]
rusteron-client = { version = "=0.3.3", optional = true }

[features]
default = ["static"]
static = ["dep:rusteron-client", "rusteron-client/static"]'
expect_fixture_failure "$work/self-copy" 'forwarder depends on forwarder with default-features = false'

echo "test-rusteron-static: PASS"
