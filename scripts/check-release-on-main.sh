#!/usr/bin/env bash
# A release is published, tagged and announced from `main`, never from a
# feature branch: a tag on a branch commit makes the branch's history public
# (v0.1.45). Run in the repository to be released. Passes only when HEAD is
# the local `main` branch and is at most one commit (the squash) ahead of
# `origin/main`: equal when `main` was pushed first, one ahead when the
# release runs before the push. `origin/main` is the local remote-tracking
# ref; fetch first to refresh it.
set -euo pipefail

fail() {
    echo "release refused: $1" >&2
    exit 1
}

branch=$(git symbolic-ref --quiet --short HEAD || true)
[[ "$branch" == main ]] ||
    fail "HEAD is on '${branch:-a detached commit}', not main; squash the feature branch onto main and release from that commit"

git rev-parse --verify --quiet refs/remotes/origin/main >/dev/null ||
    fail "no origin/main to compare main with; run: git fetch origin main"

git merge-base --is-ancestor origin/main HEAD ||
    fail "main is not built on origin/main; merge or rebase onto it first"

ahead=$(git rev-list --count origin/main..HEAD)
((ahead <= 1)) ||
    fail "main is $ahead commits ahead of origin/main; release from one squash commit (git merge --squash)"
