#!/usr/bin/env bash
# check-release-on-main.sh must pass only on local `main`, at most one commit
# (the squash) ahead of `origin/main`, and `just _tag` and `just _release-pre`
# must run it before they tag or gate: v0.1.45 was tagged on a feature-branch
# commit because nothing checked. Uses scratch repositories under target/tmp.
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/../.." && pwd)
checker="$repo_root/scripts/check-release-on-main.sh"
mkdir -p "$repo_root/target/tmp"
fixture=$(mktemp -d "$repo_root/target/tmp/release-on-main.XXXXXX")
trap 'rm -rf "$fixture"' EXIT

# A repository must not inherit the outer checkout's git environment.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE

git_in() { git -C "$fixture/work" -c user.name=t -c user.email=t@example.invalid "$@"; }
commit() { git_in commit -q --allow-empty -m "$1"; }

expect_pass() {
    if ! output=$(cd "$fixture/work" && "$@" 2>&1); then
        echo "expected the release-on-main check to pass: $*" >&2
        echo "$output" >&2
        exit 1
    fi
}

expect_refusal() {
    local expected=$1
    shift
    if output=$(cd "$fixture/work" && "$@" 2>&1); then
        echo "expected a refusal containing: $expected" >&2
        exit 1
    fi
    if [[ "$output" != *"$expected"* ]]; then
        echo "wrong refusal; expected '$expected', got:" >&2
        echo "$output" >&2
        exit 1
    fi
}

git init -q --bare -b main "$fixture/origin.git"
git init -q -b main "$fixture/work"
git_in remote add origin "$fixture/origin.git"
commit "Release 0.1.1"
git_in push -q origin main
git_in fetch -q origin

# main at origin/main: the release was pushed first, or nothing is new.
expect_pass bash "$checker"

# main one squash commit ahead of origin/main: the normal release.
commit "Release 0.1.2"
expect_pass bash "$checker"

# main several commits ahead: branch commits fast-forwarded onto main.
commit "branch commit"
expect_refusal "ahead of origin/main" bash "$checker"

# A feature branch, even one cut from main.
git_in reset -q --hard origin/main
git_in switch -q -c feat/0.1.3
commit "feature work"
expect_refusal "not main" bash "$checker"
git_in switch -q main

# Detached HEAD on main's tip.
git_in switch -q --detach
expect_refusal "not main" bash "$checker"
git_in switch -q main

# A local main that is not built on origin/main.
git_in switch -q --orphan stray
commit "unrelated root"
git_in branch -q -M main
expect_refusal "not built on origin/main" bash "$checker"
git_in update-ref -d refs/remotes/origin/main
expect_refusal "no origin/main" bash "$checker"

# `just _tag` runs the check before it tags. It runs in the scratch repository
# (--working-directory: otherwise just runs it in the justfile's directory, the
# real checkout) against a stub cargo that reports version 9.9.9, and the scratch
# repository's origin is a local bare repository, so no real remote or tag can
# be touched.
[[ "$(git_in remote get-url origin)" == "$fixture/origin.git" ]] || {
    echo "scratch repository's origin is not the scratch bare repository" >&2
    exit 1
}
real_tags=$(git -C "$repo_root" tag -l)
mkdir "$fixture/bin"
printf '%s\n' '#!/usr/bin/env bash' \
    "echo '{\"packages\":[{\"name\":\"ergo-sbe\",\"version\":\"9.9.9\"}]}'" \
    >"$fixture/bin/cargo"
chmod +x "$fixture/bin/cargo"
run_tag_recipe() {
    (cd "$fixture/work" && PATH="$fixture/bin:$PATH" \
        just --justfile "$repo_root/justfile" --working-directory "$fixture/work" _tag 2>&1)
}

git_in fetch -q origin
git_in checkout -q -B main origin/main
commit "Release 9.9.9"
git_in switch -q -c feat/9.9.10
if output=$(run_tag_recipe); then
    echo "just _tag must refuse on a feature branch" >&2
    exit 1
fi
[[ "$output" == *"not main"* ]] || {
    echo "just _tag did not fail on the main check; got:" >&2
    echo "$output" >&2
    exit 1
}
[[ -z "$(git_in tag -l)" ]] || {
    echo "just _tag created a tag on a feature branch" >&2
    exit 1
}

# On main it tags and pushes: this proves the recipe ran in the scratch
# repository, so the refusal above came from the check and not from elsewhere.
git_in switch -q main
if ! output=$(run_tag_recipe); then
    echo "just _tag failed on main:" >&2
    echo "$output" >&2
    exit 1
fi
[[ "$(git_in tag -l)" == v9.9.9 ]] || {
    echo "just _tag did not tag main in the scratch repository" >&2
    exit 1
}
[[ "$(git --git-dir="$fixture/origin.git" tag -l)" == v9.9.9 ]] || {
    echo "just _tag did not push the tag to the scratch origin" >&2
    exit 1
}
[[ "$(git -C "$repo_root" tag -l)" == "$real_tags" ]] || {
    echo "the real checkout's tags changed" >&2
    exit 1
}

# The shared release gate runs the check first, before any slow step. The
# first line is taken after the pipeline: `grep -m1` stopped reading early, so
# `sed` sometimes died of SIGPIPE and pipefail failed the test (exit 141).
body=$(just --justfile "$repo_root/justfile" --show _release-pre |
    sed -n '/^_release-pre:/,$p' | sed 1d |
    grep -v -e '^ *#' -e '^ *$')
first=${body%%$'\n'*}
[[ "$first" == *check-release-on-main.sh* ]] || {
    echo "_release-pre must start with check-release-on-main.sh; starts with: $first" >&2
    exit 1
}
