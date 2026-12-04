#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# k8s/ergo-aeron without a cluster, on fake docker, kind and kubectl:
# e2e.sh deletes only what it created, and kubectl-aeron picks pods and exits
# as documented.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin"
export LOG=$tmp/log

cat >"$tmp/bin/kind" <<'FAKE'
#!/usr/bin/env bash
echo "kind $*" >>"$LOG"
case "$1 $2" in
'get clusters')
    [ -z "${LIST_FAILS:-}" ] || exit 1
    echo "${CLUSTERS:-}"
    ;;
'create cluster') exit "${CREATE_RC:-0}" ;;
'load docker-image') exit 1 ;; # ends a run that got this far
esac
FAKE
cat >"$tmp/bin/docker" <<'FAKE'
#!/usr/bin/env bash
echo "docker $*" >>"$LOG"
case "$1 $2" in
'image ls')
    case " $* " in
    *' -q '*) [ "${4:-}" != "${TAKEN:-}" ] || echo 0123abcd ;;
    *) echo "$CLUSTER/ergo-aeron:e2e 1MB" ;;
    esac
    ;;
'buildx build') exit "${BUILD_RC:-0}" ;;
esac
FAKE
cat >"$tmp/bin/kubectl" <<'FAKE'
#!/usr/bin/env bash
echo "kubectl $*" >>"$LOG"
case " $* " in
*' get pods '*) printf '%s\n' "${PODS:-}" ;;
*' exec '*) exit "${EXEC_RC:-0}" ;;
esac
FAKE
chmod +x "$tmp/bin/"*
export PATH=$tmp/bin:$PATH

fail() {
    echo "test-k8s-ergo-aeron: FAIL: $*" >&2
    cat "$LOG" >&2
    exit 1
}
logged() { grep -F -- "$1" "$LOG" >/dev/null; }

# e2e CASE=VALUE...: run e2e.sh to its (always unsuccessful) end.
e2e() {
    : >"$LOG"
    rc=0
    env CLUSTER=mine "$@" "$root/k8s/ergo-aeron/e2e.sh" >"$tmp/out" 2>&1 || rc=$?
    [ "$rc" != 0 ] || fail "e2e.sh $* exited 0"
}
deletes_nothing() {
    ! logged 'kind delete' || fail "$1: deleted a cluster"
    ! logged 'image rm' || fail "$1: removed an image"
}
e2e CLUSTERS=mine
deletes_nothing "existing cluster"
! logged 'buildx build' || fail "existing cluster: built anyway"
e2e LIST_FAILS=1
deletes_nothing "cluster listing failed"
! logged 'buildx build' || fail "cluster listing failed: built anyway"
e2e TAKEN=mine/fixture:e2e
deletes_nothing "existing image"
e2e BUILD_RC=1
deletes_nothing "failed build"
e2e CREATE_RC=1
! logged 'kind delete' || fail "failed create: deleted a cluster"
logged 'image rm mine/ergo-aeron:e2e' || fail "failed create: left its image"
# A name is not a pattern: `a.c` is not the existing `abc`. And the positive
# control: what this run created, it deletes.
e2e CLUSTER=a.c CLUSTERS=abc
logged 'kind delete cluster --name a.c' || fail "did not delete its own cluster"
logged 'image rm a.c/ergo-aeron:e2e' || fail "did not remove its own image"
logged 'image rm a.c/fixture:e2e' || fail "did not remove its own fixture image"

# plugin EXPECTED-RC ARGS...
plugin() {
    local want=$1 rc=0
    shift
    : >"$LOG"
    "$root/k8s/ergo-aeron/kubectl-aeron" "$@" </dev/null >"$tmp/out" 2>&1 || rc=$?
    [ "$rc" = "$want" ] || fail "kubectl-aeron $*: exit $rc, not $want: $(cat "$tmp/out")"
}
execs() { grep -c ' exec ' "$LOG" || true; }

export PODS='old,n1,Running,2026-01-01T00:00:00Z
evicted,n1,Failed,
live,n1,Running,
second,n1,Running,'
plugin 0 streams n1
logged 'exec -c ergo-aeron live -- timeout 600 ergo-aeron' || fail "wrong pod, container or limit"
plugin 0 health
[ "$(execs)" = 1 ] || fail "health: not one run per node"
for status in 0:0 1:1 2:2 124:2 137:2; do
    EXEC_RC=${status%:*} plugin "${status#*:}" health
    EXEC_RC=${status%:*} plugin "${status#*:}" health n1
done
for bad in 0 -1 10m x; do
    ERGO_AERON_TIMEOUT=$bad plugin 2 health
    [ "$(execs)" = 0 ] || fail "ran with ERGO_AERON_TIMEOUT=$bad"
done

PODS='a,n1,Running,
b,n2,Running,'
plugin 0 health n2 --between 5
[ "$(execs)" = 1 ] || fail "health NODE visited another node"
logged 'health --between 5' || fail "health NODE lost its arguments"
logged ' b -- ' || fail "health NODE: wrong pod"
plugin 0 health --between 5
[ "$(execs)" = 2 ] || fail "health did not visit both nodes"

# A node whose viewer is not running, or an unscheduled one, is unreadable.
PODS='a,n1,Running,
b,n2,Pending,'
plugin 2 health
[ "$(execs)" = 1 ] || fail "ran in a pod that is not Running"
PODS='a,n1,Running,
b,,Pending,'
plugin 2 health

echo "test-k8s-ergo-aeron: PASS"
