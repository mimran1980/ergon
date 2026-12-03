#!/usr/bin/env bash
# A gitignored Cargo.lock (samples/*, sbe/fuzz, sbe/miri-fixtures) that lags
# the committed root Cargo.lock must fail the check with the lock's path and
# the fix command; a freshly resolved one must pass.
#
# The fixtures also pin the checker's edges: SemVer pre-release ordering, the
# subset rule for dependency lines, the printed semver line of a 0.0.z crate,
# the manifest filter, the quoted fix command, --help, and the clean failure
# on a missing root lock or on a git failure.
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/../.." && pwd)
checker="$repo_root/scripts/check-ignored-locks.sh"
fixture=$(mktemp -d)
nogit=$(mktemp -d)
trap 'rm -rf "$fixture" "$nogit"' EXIT

reg='source = "registry+https://github.com/rust-lang/crates.io-index"'
pkg() { # name version [deps as name or name@version...]
    local name=$1 version=$2
    shift 2
    printf '\n[[package]]\nname = "%s"\nversion = "%s"\n%s\n' "$name" "$version" "$reg"
    if (($#)); then
        printf 'dependencies = [\n'
        printf ' "%s",\n' "${@//@/ }"
        printf ']\n'
    fi
}

cd "$fixture"
git init -q .
printf '[workspace]\n' > Cargo.toml
root_lock() { # package specs, one per package
    {
        printf 'version = 4\n'
        for spec in "$@"; do
            # shellcheck disable=SC2086 # each spec is "name version deps..."
            pkg $spec
        done
    } > Cargo.lock
}
root_lock "bindgen 0.73.2 prettyplease syn@3.0.10" "prettyplease 0.3.0 syn@3.0.10" \
    "syn 2.0.119" "syn 3.0.10"
mkdir -p samples/demo
printf '[package]\nname = "demo"\nversion = "0.0.0"\n' > samples/demo/Cargo.toml
git add -f Cargo.toml Cargo.lock samples/demo/Cargo.toml

write_lock() { # path, then package specs
    local path=$1
    shift
    {
        printf 'version = 4\n\n[[package]]\nname = "demo"\nversion = "0.0.0"\n'
        for spec in "$@"; do
            # shellcheck disable=SC2086 # each spec is "name version deps..."
            pkg $spec
        done
    } > "$path"
}

sample_lock() {
    write_lock samples/demo/Cargo.lock "$@"
}

expect_failure() {
    if "$checker" "$fixture" > out 2> err; then
        echo "expected a stale-lock failure containing: $*" >&2
        cat out err >&2
        exit 1
    fi
    for expected in "$@"; do
        grep -qF -- "$expected" out || { echo "missing: $expected" >&2; cat out err >&2; exit 1; }
    done
}

expect_pass() {
    "$checker" "$fixture" > out 2> err || { echo "expected pass:" >&2; cat out err >&2; exit 1; }
}

# expect_exit <code> [args...]: run the checker and require that exit code.
expect_exit() {
    local expected=$1
    shift
    local status=0
    "$checker" "$@" > out 2> err || status=$?
    if [[ $status -ne $expected ]]; then
        echo "expected exit $expected, got $status" >&2
        cat out err >&2
        exit 1
    fi
}

# expect_stderr <text>: the last run's stderr must contain <text>.
expect_stderr() {
    for text in "$@"; do
        grep -qF -- "$text" err || { echo "missing on stderr: $text" >&2; cat err >&2; exit 1; }
    done
}

# expect_absent <text>: the last run's output must not contain <text>.
expect_absent() {
    for text in "$@"; do
        if grep -qF -- "$text" out err; then
            echo "unexpected output: $text" >&2
            cat out err >&2
            exit 1
        fi
    done
}

fix='fix: cargo update --manifest-path samples/demo/Cargo.toml'

# No ignored lock yet (a clean clone): nothing to check.
expect_pass

# The 0.1.42 fuzz failure: syn 3.0.3 locked while the root lock has 3.0.10.
sample_lock "syn 3.0.3"
expect_failure 'stale lock samples/demo/Cargo.lock' 'syn 3.0.3 is older than 3.0.10' "$fix"

# The 0.1.42 sample failure: same versions, but bindgen resolved to syn 2.
sample_lock "bindgen 0.73.2 prettyplease syn@2.0.119" "prettyplease 0.3.0 syn@3.0.10" \
    "syn 2.0.119" "syn 3.0.10"
expect_failure 'stale lock samples/demo/Cargo.lock' 'bindgen 0.73.2 depends on syn 2.x' "$fix"

# Freshly resolved: same or newer versions, extra crates, other semver lines.
sample_lock "bindgen 0.73.2 prettyplease syn@3.0.11" "prettyplease 0.3.0 syn@3.0.11" \
    "syn 3.0.11" "syn 1.0.109" "extra 0.1.0"
expect_pass

# SemVer 2.0.0 section 11: pre-release identifiers compare numerically, so
# 1.0.0-rc.10 is newer than 1.0.0-rc.2 (a raw string compare says otherwise).
root_lock "bindgen 0.73.2 prettyplease syn@3.0.10" "prettyplease 0.3.0 syn@3.0.10" \
    "syn 2.0.119" "syn 3.0.10" "pre 1.0.0-rc.10"
sample_lock "pre 1.0.0-rc.2"
expect_failure 'stale lock samples/demo/Cargo.lock' 'pre 1.0.0-rc.2 is older than 1.0.0-rc.10' "$fix"

# The other way round: the nested rc.10 is newer than the root's rc.2.
root_lock "bindgen 0.73.2 prettyplease syn@3.0.10" "prettyplease 0.3.0 syn@3.0.10" \
    "syn 2.0.119" "syn 3.0.10" "pre 1.0.0-rc.2"
sample_lock "pre 1.0.0-rc.10"
expect_pass

# A version without a pre-release outranks any pre-release of the same core
# version, so the root's 1.0.0 leaves the nested 1.0.0-rc.2 behind.
root_lock "bindgen 0.73.2 prettyplease syn@3.0.10" "prettyplease 0.3.0 syn@3.0.10" \
    "syn 2.0.119" "syn 3.0.10" "pre 1.0.0"
sample_lock "pre 1.0.0-rc.2"
expect_failure 'stale lock samples/demo/Cargo.lock' 'pre 1.0.0-rc.2 is older than 1.0.0 in Cargo.lock'

# A numeric pre-release identifier ranks below an alphanumeric one.
root_lock "bindgen 0.73.2 prettyplease syn@3.0.10" "prettyplease 0.3.0 syn@3.0.10" \
    "syn 2.0.119" "syn 3.0.10" "pre 1.0.0-rc.beta"
sample_lock "pre 1.0.0-rc.1"
expect_failure 'stale lock samples/demo/Cargo.lock' 'pre 1.0.0-rc.1 is older than 1.0.0-rc.beta in Cargo.lock'

# A longer pre-release identifier list wins when the preceding ones are equal.
root_lock "bindgen 0.73.2 prettyplease syn@3.0.10" "prettyplease 0.3.0 syn@3.0.10" \
    "syn 2.0.119" "syn 3.0.10" "pre 1.0.0-rc.1"
sample_lock "pre 1.0.0-rc"
expect_failure 'stale lock samples/demo/Cargo.lock' 'pre 1.0.0-rc is older than 1.0.0-rc.1 in Cargo.lock'

# A nested lock that resolves fewer dependency lines than the root lock is not
# stale: the root's optional feature pulls a second syn line, and the nested
# lock resolves only the first.
root_lock "bindgen 0.73.2 prettyplease syn@3.0.10 syn@2.0.119" "prettyplease 0.3.0 syn@3.0.10" \
    "syn 2.0.119" "syn 3.0.10"
sample_lock "bindgen 0.73.2 prettyplease syn@3.0.10" "prettyplease 0.3.0 syn@3.0.10" \
    "syn 3.0.10"
expect_pass

# A 0.0.z crate is its own semver line: it prints as 0.0.5, not 0.0.5.x.
root_lock "bindgen 0.73.2 prettyplease tiny@0.0.5" "prettyplease 0.3.0 syn@3.0.10" \
    "syn 2.0.119" "syn 3.0.10" "tiny 0.0.5"
sample_lock "bindgen 0.73.2 prettyplease tiny@0.0.6" "prettyplease 0.3.0 syn@3.0.10" \
    "syn 3.0.10" "tiny 0.0.6"
expect_failure 'bindgen 0.73.2 depends on tiny 0.0.6,' 'in Cargo.lock on tiny 0.0.5'
expect_absent '0.0.5.x' '0.0.6.x'

# Only a file named exactly Cargo.toml is a manifest: docs/example-Cargo.toml
# is not one, and the lock beside it is not checked.
root_lock "bindgen 0.73.2 prettyplease syn@3.0.10" "prettyplease 0.3.0 syn@3.0.10" \
    "syn 2.0.119" "syn 3.0.10"
sample_lock "bindgen 0.73.2 prettyplease syn@3.0.10" "prettyplease 0.3.0 syn@3.0.10" \
    "syn 3.0.10"
mkdir -p docs
printf 'an example, not a manifest\n' > docs/example-Cargo.toml
printf 'version = 4\n\n[[package]]\nname = "syn"\nversion = "3.0.3"\n%s\n' "$reg" \
    > docs/example-Cargo.lock
git add -f docs/example-Cargo.toml
expect_pass

# The fix command quotes a manifest path that needs quoting.
mkdir -p 'samples/my demo'
printf '[package]\nname = "demo"\nversion = "0.0.0"\n' > 'samples/my demo/Cargo.toml'
git add -f 'samples/my demo/Cargo.toml'
write_lock 'samples/my demo/Cargo.lock' "syn 3.0.3"
expect_failure 'stale lock samples/my demo/Cargo.lock' \
    "fix: cargo update --manifest-path 'samples/my demo/Cargo.toml'"

# That lock is fixed, so the fixtures after it start from a clean run.
write_lock 'samples/my demo/Cargo.lock' "syn 3.0.10"

# A tracked nested lock is the repository's, not a stale local one.
sample_lock "syn 3.0.3"
git add -f samples/demo/Cargo.lock
expect_pass

# --help prints the usage and exits 0.
expect_exit 0 --help
grep -q 'usage: check-ignored-locks.sh' out ||
    { echo "missing usage" >&2; cat out err >&2; exit 1; }

# A missing root Cargo.lock fails cleanly, with no Python traceback.
git init -q "$fixture/no-lock"
expect_exit 2 "$fixture/no-lock"
expect_stderr 'check-ignored-locks:' 'Cargo.lock'
expect_absent 'Traceback'

# A git failure fails cleanly too, with no Python traceback.
cp Cargo.lock "$nogit/Cargo.lock"
expect_exit 2 "$nogit"
expect_stderr 'check-ignored-locks:' 'git'
expect_absent 'Traceback'

echo "test-ignored-locks: PASS"
