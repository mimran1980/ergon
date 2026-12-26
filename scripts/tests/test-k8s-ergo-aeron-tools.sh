#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# k8s/ergo-aeron-tools without a cluster, on fake docker, kind and kubectl:
# e2e.sh deletes only what it created, kubectl-aeron picks pods and exits as
# documented, and its overview and picker run on a fake pod's directories.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin"
export LOG=$tmp/log
unset ERGO_AERON_SAFE ERGO_AERON_PROD ERGO_AERON_PROD_PATTERNS ERGO_AERON_TIMEOUT ERGO_AERON_NAMESPACE NO_COLOR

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
    *) echo "$CLUSTER/ergo-aeron-tools:e2e 1MB" ;;
    esac
    ;;
'buildx build') exit "${BUILD_RC:-0}" ;;
esac
FAKE
cat >"$tmp/bin/kubectl" <<'FAKE'
#!/usr/bin/env bash
echo "kubectl $*" >>"$LOG"
{ printf 'kubectl-argv:'; printf ' <%s>' "$@"; echo; } >>"$LOG.argv"
case " $* " in
*' config current-context '*) # CTX=FAIL: it cannot be read
    [ "${CTX-dev}" != FAIL ] || exit 1
    echo "${CTX-dev}"
    ;;
*' config view '*) # the context in use, a tab, the server; SERVERS: one per call
    [ "${SERVER-}" != FAIL ] || exit 1
    c=
    for a; do case $a in --context=*) c=${a#--context=} ;; esac; done
    n=$(($(cat "$LOG.views" 2>/dev/null || echo 0) + 1))
    echo "$n" >"$LOG.views"
    read -ra s <<<"${SERVERS:-${SERVER-https://127.0.0.1:6443}}"
    server=
    if [ ${#s[@]} -gt 0 ]; then
        i=$((n - 1))
        [ "$i" -lt ${#s[@]} ] || i=$((${#s[@]} - 1))
        server=${s[i]}
    fi
    printf '%s\t%s\n' "${VIEWCTX-$c}" "$server"
    ;;
*' get pods '*) printf '%s\n' "${PODS:-}" ;;
*' exec '*) # run what was sent, in the "pod": its own environment
    [ -z "${CUT:-}" ] || [[ " $* " != *' bash -c '* ]] || { printf '%b' "$CUT"; exit 124; }
    while [ "$1" != -- ]; do pod=$1; shift; done
    shift
    for v in $(compgen -v ERGO_AERON_); do unset "$v"; done
    AERON_DIR=${PODFS:-/nonexistent}/$pod/driver exec "$@"
    ;;
esac
FAKE
# The pod's `timeout` (and the local one): record the bound, run the command.
cat >"$tmp/bin/timeout" <<'FAKE'
#!/usr/bin/env bash
echo "timeout $*" >>"$LOG"
[ -z "${NO_FOREGROUND:-}" ] || [[ " $* " != *' --foreground 1 true '* ]] || { echo "timeout: unrecognized option '--foreground'" >&2; exit 125; }
while [[ $1 == -* ]]; do if [ "$1" = -k ]; then shift 2; else shift; fi; done
shift
exec "$@"
FAKE
# A driver is a directory: fake/<subcommand> holds that read's output.
cat >"$tmp/bin/ergo-aeron-tools" <<'FAKE'
#!/usr/bin/env bash
echo "ergo-aeron-tools $*" >>"$LOG"
{
    printf 'ergo-argv:'
    printf ' <%s>' "$@"
    echo
    for v in $(compgen -v ERGO_AERON_); do printf 'ergo-env: %s=%s\n' "$v" "${!v}"; done
} >>"$LOG.argv"
# Not one of the overview's reads: `health`, `streams` and the rest as typed.
[ "$1 $2 $4 $5" = "--no-history --aeron-dir --format json" ] || exit "${EXEC_RC:-0}"
fake=$3/fake
sub=$6
[ ! -e "$fake/slow" ] || sleep 2
if [ ! -d "$fake" ]; then
    echo "ergo-aeron-tools: cannot read the Aeron driver at $3" >&2
    exit 2
fi
[ ! -e "$fake/$sub" ] || cat "$fake/$sub"
if [ -e "$fake/$sub.rc" ]; then exit "$(cat "$fake/$sub.rc")"; fi
FAKE
chmod +x "$tmp/bin/"*
export PATH=$tmp/bin:$PATH

reset_log() {
    : >"$LOG"
    : >"$LOG.argv"
    rm -f "$LOG.views"
}
# KEEP_GOING=1 runs on after a failure, to list them all; it still fails.
failures=0
fail() {
    echo "test-k8s-ergo-aeron-tools: FAIL: $*" >&2
    [ -n "${KEEP_GOING:-}" ] || { cat "$LOG" >&2; exit 1; }
    failures=$((failures + 1))
}
logged() { grep -F -- "$1" "$LOG" >/dev/null; }
# argv_has TEXT: in the exact argument lists the fakes were given.
argv_has() { grep -F -- "$1" "$LOG.argv" >/dev/null; }
# tui_argv_has TEXT: in the call that opened the terminal UI (`-it`).
tui_argv_has() { grep -F -- '<-it>' "$LOG.argv" | grep -F -- "$1" >/dev/null; }

# e2e CASE=VALUE...: run e2e.sh to its (always unsuccessful) end.
e2e() {
    reset_log
    rc=0
    env CLUSTER=mine "$@" "$root/k8s/ergo-aeron-tools/e2e.sh" >"$tmp/out" 2>&1 || rc=$?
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
logged 'image rm mine/ergo-aeron-tools:e2e' || fail "failed create: left its image"
# A name is not a pattern: `a.c` is not the existing `abc`. And the positive
# control: what this run created, it deletes.
e2e CLUSTER=a.c CLUSTERS=abc
logged 'kind delete cluster --name a.c' || fail "did not delete its own cluster"
logged 'image rm a.c/ergo-aeron-tools:e2e' || fail "did not remove its own image"
logged 'image rm a.c/fixture:e2e' || fail "did not remove its own fixture image"

# plugin EXPECTED-RC ARGS...
plugin() {
    local want=$1 rc=0
    shift
    reset_log
    "$root/k8s/ergo-aeron-tools/kubectl-aeron" "$@" </dev/null >"$tmp/out" 2>&1 || rc=$?
    [ "$rc" = "$want" ] || fail "kubectl-aeron $*: exit $rc, not $want: $(cat "$tmp/out")"
}
execs() { grep -c ' exec ' "$LOG" || true; }

export PODS='old,n1,Running,2026-01-01T00:00:00Z
evicted,n1,Failed,
live,n1,Running,
second,n1,Running,'
plugin 0 streams n1
logged 'exec -c ergo-aeron-tools live -- timeout --foreground -k 5 600 ergo-aeron-tools' || fail "wrong pod, container or limit"
plugin 0 health
[ "$(execs)" = 1 ] || fail "health: not one run per node"
for status in 0:0 1:1 2:2 124:2 137:2; do
    EXEC_RC=${status%:*} plugin "${status#*:}" health
    EXEC_RC=${status%:*} plugin "${status#*:}" health n1
done
for bad in 0 -1 10m x 1000000 9223372036854775808; do
    ERGO_AERON_TIMEOUT=$bad plugin 2 health
    [ "$(execs)" = 0 ] || fail "ran with ERGO_AERON_TIMEOUT=$bad"
done

# The plugin reads the production list as ergo-aeron-tools does: one table for both.
while IFS=$'\t' read -r list name want mark; do
    case $mark in
    '') unset ERGO_AERON_PROD ;;
    '""') export ERGO_AERON_PROD= ;;
    *) export ERGO_AERON_PROD="$mark" ;;
    esac
    case $list in
    '#'*) continue ;;
    -) unset ERGO_AERON_PROD_PATTERNS ;;
    '""') export ERGO_AERON_PROD_PATTERNS= ;;
    *)
        printf -v value '%b' "$list"
        export ERGO_AERON_PROD_PATTERNS="$value"
        ;;
    esac
    PODS="p,$name,Running," plugin 0 streams "$name"
    got=no
    ! LC_ALL=C argv_has '<ERGO_AERON_SAFE=1>' || got=yes # the line holds the list's bytes
    [ "$got" = "$want" ] || fail "list '$list', name $name: production $got, not $want"
done <"$root/aeron-tools/tests/fixtures/production-names.tsv"
unset ERGO_AERON_PROD_PATTERNS ERGO_AERON_PROD

PODS='a,n1,Running,
b,n2,Running,'
plugin 0 health --between 5
[ "$(grep -c '^kubectl .* get pods ' "$LOG")" = 1 ] || fail "health: the pods were listed more than once"
plugin 0 health n2 --between 5
[ "$(execs)" = 1 ] || fail "health NODE visited another node"
logged 'health --between 5' || fail "health NODE lost its arguments"
logged ' b -- ' || fail "health NODE: wrong pod"
plugin 0 health --between 5
[ "$(execs)" = 2 ] || fail "health did not visit both nodes"

# Only a terminating pod that is not scheduled leaves nothing to
# read: that is not a pass.
PODS='p1,,Pending,2026-01-01T00:00:00Z' plugin 2 health
[ "$(execs)" = 0 ] || fail "health ran with no pod to read"
# A name is a word, never a pattern for the files here.
mkdir "$tmp/glob" && touch "$tmp/glob/zzfile"
PODS='p1,*,Running,' plugin 0 health 2>&1 || true
(cd "$tmp/glob" && PODS='p1,*,Running,' "$root/k8s/ergo-aeron-tools/kubectl-aeron" health >"$tmp/out" 2>&1 </dev/null) || true
grep -F '== *' "$tmp/out" >/dev/null || fail "a node named * was not visited as it is: $(cat "$tmp/out")"
! grep -F 'zzfile' "$tmp/out" >/dev/null || fail "a node name was expanded to files"

# A node whose viewer is not running, or an unscheduled one, is unreadable.
PODS='a,n1,Running,
b,n2,Pending,'
plugin 2 health
[ "$(execs)" = 1 ] || fail "ran in a pod that is not Running"
PODS='a,n1,Running,
b,,Pending,'
plugin 2 health

export PODFS=$tmp/pods
repeat() { local i; for ((i = 0; i < $1; i++)); do echo "$2"; done; }
# driver POD DIR VERDICT STREAMS CLIENTS ERRORS LOSS BEHIND
driver() {
    local f=$PODFS/$1/$2/fake
    mkdir -p "$f"
    printf '{"verdict":"%s","reasons":[]}\n' "$3" >"$f/health"
    [ "$3" != ALARM ] || echo 1 >"$f/health.rc"
    # One stream BEHIND bytes behind, one with no subscriber, the rest at 0.
    # Written whole, then cut: a pipe into head kills the writer with SIGPIPE
    # (exit 141 under pipefail) whenever head has its lines first.
    {
        echo "{\"stream_id\":1,\"slowest_backlog\":$8}"
        echo '{"stream_id":2,"slowest_backlog":null}'
        repeat "$(($4 - 2))" '{"stream_id":3,"slowest_backlog":0}'
    } >"$tmp/streams.full"
    head -n "$4" "$tmp/streams.full" >"$f/streams"
    repeat "$5" '{"type_id":11}' >"$f/counters"
    repeat "$6" '{"count":9}' >"$f/errors"
    repeat "$7" '{"count":9}' >"$f/loss"
}
driver a driver OK 12 5 0 0 0
driver b driver WARN 8 3 2 0 4194304
driver b driver2 OK 1 1 0 0 0
# table EXPECTED: stdout is exactly that, whatever stderr said.
overview() {
    local want=$1 rc=0
    shift
    reset_log
    "$root/k8s/ergo-aeron-tools/kubectl-aeron" "$@" </dev/null >"$tmp/out" 2>"$tmp/err" || rc=$?
    [ "$rc" = "$want" ] || fail "kubectl-aeron $*: exit $rc, not $want: $(cat "$tmp/out" "$tmp/err")"
}
table() { diff <(printf '%s\n' "$1") "$tmp/out" || fail "table differs: $(cat "$tmp/err")"; }
out_has() { grep -F -- "$1" "$tmp/out" >/dev/null || fail "output lacks '$1': $(cat "$tmp/out" "$tmp/err")"; }
err_has() { grep -F -- "$1" "$tmp/err" >/dev/null || fail "stderr lacks '$1': $(cat "$tmp/err")"; }

export PODS='a,node-a,Running,
b,node-b,Running,'
overview 0 overview
table 'NODE     DRIVER   HEALTH STREAMS CLIENTS ERRORS LOSS BEHIND
node-a   driver   OK          12       5      0    0    0 B
node-b   driver   WARN         8       3      2    0   4 MB
node-b   driver2  OK           1       1      0    0    0 B'
[ "$(grep -c '^kubectl .* exec ' "$LOG")" = 2 ] || fail "overview: not one exec per node"
[ "$(grep -c '^kubectl .* get pods ' "$LOG")" = 1 ] || fail "overview: the pods were listed more than once"
! grep '^kubectl .* get pods ' "$LOG" | grep -v -- '--request-timeout=30s' >/dev/null || fail "overview: a pod listing has no request timeout"
! logged ' -it ' || fail "overview asked for a terminal"
logged 'timeout -k 5 75 bash -c' || fail "overview: the node's script has no time limit"
# A `timeout` without --foreground (BusyBox, old coreutils) still bounds it.
NO_FOREGROUND=1 overview 0 overview
logged 'timeout -k 5 85 ' || fail "no --foreground: the overview has no local bound"
! logged 'timeout --foreground -k 5 85' || fail "no --foreground: it was still asked for"
overview 0 overview
logged 'timeout --foreground -k 5 85 ' || fail "the local bound lost --foreground"
logged "timeout --foreground -k 2 10 ergo-aeron-tools --no-history --aeron-dir $PODFS/b/driver2" || fail "overview: a read has no time limit"
[ "$(grep -c '^ergo-aeron-tools ' "$LOG")" = "$(grep -c '^timeout --foreground -k 2 10 ergo-aeron-tools ' "$LOG")" ] || fail "overview: not every read is bounded"
! grep '^ergo-aeron-tools ' "$LOG" | grep -vE ' --format json (health|streams|counters --type 11|errors|loss)$' >/dev/null || fail "overview ran something else"
ERGO_AERON_TIMEOUT=7 overview 0 overview
logged 'timeout -k 5 22 bash -c' || fail "ERGO_AERON_TIMEOUT does not shorten the node's limit"
logged 'timeout --foreground -k 2 7 ergo-aeron-tools' || fail "ERGO_AERON_TIMEOUT does not shorten a read's limit"
# The script keeps the node's deadline itself: killed from outside it would
# leave zombies. Out of time, the rest are rows and are not read.
touch "$PODFS/b/driver/fake/slow"
ERGO_AERON_TIMEOUT=1 overview 2 overview
out_has 'node-b   driver2  UNREADABLE'
err_has "node-b driver2: no answer in the node's 1 seconds"
! grep '^ergo-aeron-tools .*/b/driver2 ' "$LOG" >/dev/null || fail "read a driver after the node's time ran out"
rm "$PODFS/b/driver/fake/slow"
# With no terminal, `kubectl aeron` is the overview and reads no stdin.
overview 0
out_has 'node-b   driver2'
! grep -F 'pick a driver' "$tmp/out" >/dev/null || fail "picker without a terminal"
overview 2 overview extra

# Exit status as `health`: worst of OK/WARN 0, ALARM 1, unreadable 2.
driver a driver ALARM 2 1 0 0 0
overview 1 overview
out_has 'node-a   driver   ALARM'
# Exit status 1 with no verdict is not an ALARM.
: >"$PODFS/a/driver/fake/health"
overview 2 overview
out_has 'node-a   driver   UNREADABLE'
driver a driver OK 2 1 0 0 0
rm "$PODFS/a/driver/fake/health.rc"
# A health that runs out of time, and a directory that is no driver.
echo 124 >"$PODFS/a/driver/fake/health.rc"
mkdir "$PODFS/a/empty" "$PODFS/a/bad name" "$PODFS/a/bad?name"
overview 2 overview
out_has 'node-a   driver   UNREADABLE       -       -      -    -      -'
out_has 'node-a   empty    UNREADABLE'
out_has 'node-a   bad?name UNREADABLE'
out_has 'node-b   driver2  OK'
err_has 'node-a driver: no answer in 10 seconds'
err_has 'node-a empty: ergo-aeron-tools: cannot read the Aeron driver'
err_has 'node-a bad?name: not read'
# A literal `?` is an odd name as well, and is never read.
[ "$(grep -c 'node-a   bad?name UNREADABLE' "$tmp/out")" = 2 ] || fail "bad?name and bad name are not both rows"
! grep '^ergo-aeron-tools .*bad?name' "$LOG" >/dev/null || fail "read a name with a ?"
! grep -F 'bad name' "$LOG" | grep '^ergo-aeron-tools' >/dev/null || fail "read an odd name"
rm -r "$PODFS/a/empty" "$PODFS/a/bad name" "$PODFS/a/bad?name" "$PODFS/a/driver/fake/health.rc"
# One column that cannot be read, and logs `health` says it could not read.
echo 2 >"$PODFS/a/driver/fake/streams.rc"
echo '{"verdict":"WARN","reasons":["cannot read the error log: x","cannot read the loss report: y"]}' >"$PODFS/a/driver/fake/health"
overview 0 overview
out_has 'node-a   driver   WARN         ?       1      ?    ?      ?'
rm "$PODFS/a/driver/fake/streams.rc"
driver a driver OK 2 1 0 0 0

# A node with no running viewer, an unscheduled pod, no driver directory, no
# AERON_DIR parent, and an exec that fails or is cut off, are rows.
mkdir -p "$PODFS/d"
PODS='a,node-a,Running,
c,node-c,Pending,
d,node-d,Running,
e,node-e,Running,
f,,Pending,' overview 2 overview
out_has 'node-a   driver   OK'
out_has 'node-c   -        UNREADABLE'
out_has 'node-d   -        UNREADABLE'
out_has 'node-e   -        UNREADABLE'
err_has 'node-c -: no running ergo-aeron-tools pod'
err_has 'node-d -: no driver directory'
err_has 'node-e -: cannot list'
err_has 'pod f is not scheduled'
CUT=$'error: unable to upgrade\tdetail after a tab\n' overview 2 overview
err_has 'detail after a tab'
CUT='error: unable to upgrade connection\n' overview 2 overview
out_has 'node-a   -        UNREADABLE'
err_has 'node-a -: error: unable to upgrade connection'
CUT='DIR\t/aeron/one\nDIR\t/aeron/two\nROW\t/aeron/one\tOK\t1\t1\t0\t0\t0\t-\n' overview 2 overview
out_has 'node-a   one      OK'
out_has 'node-a   two      UNREADABLE'
PODS='' overview 2 overview
PODS='p1,,Pending,2026-01-01T00:00:00Z' overview 2 overview
err_has 'no ergo-aeron-tools pod to read'

# The picker, on a pseudo-terminal.
# picker KEYS: it must exit 0.
picker() {
    reset_log
    python3 -I - "$1" "$tmp/out" "$root/k8s/ergo-aeron-tools/kubectl-aeron" <<'PY' || fail "picker $1 did not exit 0: $(cat "$tmp/out")"
import os, pty, select, sys
keys, out, plugin = sys.argv[1:]
pid, fd = pty.fork()
if pid == 0:
    os.environ["TERM"] = "xterm"
    os.execv(plugin, [plugin])
os.write(fd, keys.encode())
seen = b""
while True:
    if not select.select([fd], [], [], 30)[0]:
        os.kill(pid, 9)
        break
    try:
        chunk = os.read(fd, 4096)
    except OSError:
        break
    if not chunk:
        break
    seen += chunk
open(out, "wb").write(seen.replace(b"\r", b""))
sys.exit(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]) != 0)
PY
}
tuis() { grep -c ' exec .* -it ' "$LOG" || true; }
PODS='a,node-a,Running,
b,node-b,Running,
c,node-c,Pending,'
picker $'q\n'
out_has '#   NODE     DRIVER   HEALTH'
out_has '3   node-b   driver2  OK'
out_has 'pick a driver [1-4], Enter opens, q quits'
[ "$(tuis)" = 0 ] || fail "q opened something"
# Choose, come back to the list, quit.
picker $'3\nq\n'
[ "$(tuis)" = 1 ] || fail "choosing 3 did not open one terminal UI"
logged "-it b -- env" || fail "picker: wrong pod"
logged "ergo-aeron-tools --no-history --aeron-dir $PODFS/b/driver2" || fail "picker: wrong driver"
[ "$(grep -c 'pick a driver' "$tmp/out")" = 2 ] || fail "quitting the driver did not return to the list"
# Invalid input asks again; a row with no driver says so; end of input quits.
picker $'0\n5\nx\n01\n99999999999999999999\n4\nq\n'
[ "$(grep -c 'not a number from 1 to 4' "$tmp/out")" = 5 ] || fail "picker: invalid input"
out_has 'row 4 has no driver to open'
[ "$(tuis)" = 0 ] || fail "picker opened on invalid input"
picker $'\x04'

# safe EXPECTED-RC ARGS...: stdout in $tmp/out, stderr in $tmp/err.
safe() { overview "$@"; }
is_safe() {
    err_has 'SAFE MODE (context '
    argv_has 'ergo-env: ERGO_AERON_SAFE=1' || fail "$1: not run in safe mode"
}
# prod_told WHY: the pod is also told that this is production, and why.
prod_told() {
    logged "ERGO_AERON_SAFE=1 ERGO_AERON_PROD=$1 ergo-aeron-tools --no-history" || fail "the pod was not told: $1"
}
# ERGO_AERON_SAFE=1 alone does not make it production.
not_prod() { ! logged 'ERGO_AERON_PROD=' || fail "$1: the pod was told it is production"; }
not_safe() {
    ! grep -F 'SAFE MODE' "$tmp/err" >/dev/null || fail "$1: says SAFE MODE: $(cat "$tmp/err")"
    ! logged 'ERGO_AERON_SAFE' || fail "$1: safe mode in the pod"
    not_prod "$1"
    logged '-- timeout --foreground -k 5 600 ergo-aeron-tools --no-history' || fail "$1: did not run"
}
export PODS='live,n1,Running,'
for ctx in prod PROD my-prod-eu non-prod; do
    CTX=$ctx safe 0 streams n1
    is_safe "$ctx"
    err_has "SAFE MODE (context $ctx): context name matches \"prod\""
    prod_told 'context name matches "prod"'
    # Nothing but another pattern list turns a match off.
    CTX=$ctx ERGO_AERON_SAFE=0 safe 0 streams n1
    is_safe "$ctx with ERGO_AERON_SAFE=0"
done
for ctx in dev staging kind-pr-od; do
    CTX=$ctx safe 0 streams n1
    not_safe "$ctx"
done
! grep "$(printf '\033')" "$tmp/err" >/dev/null || fail "colour without a terminal"
# The context that was judged is the one every later call uses.
CTX=dev safe 0 streams n1
logged 'kubectl --context=dev -n ergo-aeron-tools exec' || fail "context not pinned"
ERGO_AERON_SAFE=1 safe 0 streams n1
is_safe "ERGO_AERON_SAFE=1"
err_has 'ERGO_AERON_SAFE=1'
not_prod "ERGO_AERON_SAFE=1"
CTX=prod ERGO_AERON_SAFE=1 safe 0 streams n1
prod_told 'context name matches "prod"'
CTX=eu-LIVE-1 ERGO_AERON_PROD_PATTERNS='blue, live' safe 0 streams n1
err_has 'context name matches "live"'
logged "env ERGO_AERON_PROD_PATTERNS=blue, live ERGO_AERON_SAFE=1 ERGO_AERON_PROD=context name matches \"live\" ergo-aeron-tools" || fail "patterns not passed to the pod"
CTX=prod ERGO_AERON_PROD_PATTERNS=live safe 0 streams n1
! grep -F 'SAFE MODE' "$tmp/err" >/dev/null || fail "patterns do not replace the default"
logged '-- timeout --foreground -k 5 600 env ERGO_AERON_PROD_PATTERNS=live ergo-aeron-tools' || fail "patterns not passed when no match"
CTX=prod ERGO_AERON_PROD_PATTERNS='' safe 0 streams n1
! grep -F 'SAFE MODE' "$tmp/err" >/dev/null || fail "empty patterns do not turn detection off"
CTX=dev ERGO_AERON_PROD_PATTERNS='' ERGO_AERON_SAFE=1 safe 0 streams n1
logged 'ERGO_AERON_SAFE=1 ergo-aeron-tools' || fail "ERGO_AERON_SAFE=1 with detection off"
not_prod "ERGO_AERON_SAFE=1 with detection off"
# Fail closed.
for ctx in FAIL ''; do
    CTX=$ctx safe 0 streams n1
    is_safe "unreadable context '$ctx'"
    err_has 'SAFE MODE (context unknown): the context cannot be read'
    prod_told 'the context cannot be read'
done
CTX=FAIL ERGO_AERON_PROD_PATTERNS='' safe 0 streams n1
err_has 'the context cannot be read'
SERVER=FAIL safe 0 streams n1
is_safe "unreadable server"
prod_told 'the context cannot be read: no API server'
SERVER='' safe 0 streams n1
is_safe "no server"
# The API server's host, and no other part of its address; never printed.
SERVER=https://api.Prod.example.test:6443 safe 0 streams n1
is_safe "server host"
err_has 'API server host matches "prod"'
prod_told 'API server host matches "prod"'
! grep -i 'example' "$tmp/out" "$tmp/err" >/dev/null || fail "printed the server"
SERVER=https://127.0.0.1:6443/clusters/prod safe 0 streams n1
not_safe "server path"
# The node addressed.
PODS='a,n1,Running,
b,prod-n2,Running,'
safe 0 streams prod-n2
is_safe "node name"
err_has 'node prod-n2 matches "prod"'
prod_told 'node prod-n2 matches "prod"'
safe 0 streams n1
not_safe "another node"
safe 0 health
logged 'b -- timeout --foreground -k 5 600 env ERGO_AERON_SAFE=1 ERGO_AERON_PROD=node prod-n2 matches "prod" ergo-aeron-tools' || fail "health: the production node not safe"
logged 'a -- timeout --foreground -k 5 600 ergo-aeron-tools' || fail "health: the other node in safe mode"
[ "$(grep -c 'SAFE MODE' "$tmp/err")" = 1 ] || fail "health: not one SAFE MODE line"
safe 2 health --embedded
[ "$(execs)" = 1 ] || fail "health --embedded reached the production node"

# A pattern list is read to its end, and an empty one
# never skips the unreadable-address check.
export PODS='live,n1,Running,'
CTX=prod ERGO_AERON_PROD_PATTERNS=$'staging\nprod' safe 2 driver n1 terminate --write --confirm 1@2
[ "$(execs)" = 0 ] || fail "a pattern after a newline was ignored"
err_has 'SAFE MODE refuses terminate'
CTX=prod ERGO_AERON_PROD_PATTERNS=$'staging\r\n  prod  ,x' safe 0 streams n1
is_safe "patterns with CR, LF and spaces"
for empty in '' ', ' $',\n\t'; do
    for server in FAIL ''; do
        CTX=dev SERVER=$server ERGO_AERON_PROD_PATTERNS=$empty safe 2 driver n1 terminate --write
        [ "$(execs)" = 0 ] || fail "empty pattern list '$empty', server '$server': ran"
        err_has 'the context cannot be read: no API server'
        CTX=dev SERVER=$server ERGO_AERON_PROD_PATTERNS=$empty safe 0 streams n1
        is_safe "empty pattern list '$empty', server '$server'"
    done
    CTX=prod ERGO_AERON_PROD_PATTERNS=$empty safe 0 streams n1
    ! grep -F 'SAFE MODE' "$tmp/err" >/dev/null || fail "an empty list '$empty' still matched"
done

# What was judged is what is used. The server of the context is
# read again at every refresh and before a driver is opened; every call names
# the context in the `--context=NAME` form; and a kubectl that is made to use
# another context than the one judged is safe mode.
safe 0 nodes
! grep '^kubectl ' "$LOG" | grep -v 'config current-context' | grep -v -- '--context=dev' >/dev/null || fail "a kubectl call without the context"
VIEWCTX=prod safe 0 streams n1
is_safe "a kubectl that uses another context"
err_has 'the context in use is not the one judged'
export PODS='a,node-a,Running,'
SERVERS='https://dev.example.test:6443 https://api.prod.example.test:6443' picker $'1\nq\n'
out_has 'API server host matches "prod"'
tui_argv_has '<ERGO_AERON_SAFE=1> <ERGO_AERON_PROD=API server host matches "prod">' || fail "picker: the server that changed was not judged again"
SERVERS='https://dev.example.test:6443 https://dev.example.test:6443 https://api.prod.example.test:6443' picker $'\n1\nq\n'
tui_argv_has '<ERGO_AERON_SAFE=1> <ERGO_AERON_PROD=API server host matches "prod">' || fail "picker: a refresh did not judge again"
export PODS='live,n1,Running,'

# A listing cannot hang for ever, and a `timeout` without
# --foreground (BusyBox, older coreutils) still bounds the node's exec.
safe 0 nodes
grep -F -- '<--request-timeout=30s>' "$LOG.argv" | grep -F '<get>' >/dev/null || fail "nodes: the listing has no request timeout"
# The non-terminal exec is killed 5 s after the limit.
safe 0 streams n1
logged '-- timeout --foreground -k 5 600 ergo-aeron-tools' || fail "exec: no kill after the limit, or not --foreground (without it the KILL goes to timeout's own group, timeout dies with its child and the pod's PID 1 leaves a zombie)"

# Writes and anything that touches the live system are refused before exec.
export PODS='live,n1,Running,'
refused() { # refused NAME ARGS...
    local name=$1
    shift
    CTX=prod safe 2 "$@"
    [ "$(execs)" = 0 ] || fail "safe mode ran $*"
    err_has "SAFE MODE refuses $name"
    reset_log
    safe 0 "$@" # the same in "dev" goes through
    [ "$(execs)" = 1 ] || fail "dev: did not run $*"
}
refused --write streams n1 --write
refused --write=true driver n1 --write=true
refused terminate driver n1 terminate --confirm 1@2
refused terminate driver n1 --format json terminate
refused --embedded messages n1 --embedded --channel aeron:ipc
refused --embedded-dir streams n1 --embedded-dir /tmp/d
refused --control recordings n1 --control aeron:ipc
refused --control=aeron:ipc recording n1 --control=aeron:ipc 4
refused --control-response streams n1 --control-response x
refused replay replay n1 4
refused replay tui n1 replay 4
refused --embedded tui n1 --embedded
refused --write health n1 --write
for passive in 'messages n1 --stream 7 --follow' 'driver n1' 'log n1 --stream 7' 'recording-lag n1' 'archive-dir n1' 'tui n1 --tab replay'; do
    # shellcheck disable=SC2086 # words
    CTX=prod safe 0 $passive
    is_safe "$passive"
done

# overview and picker
export PODS='a,node-a,Running,
b,node-b,Running,'
CTX=prod overview 0 overview
[ "$(grep -c '^kubectl .* exec .* -- timeout -k 5 75 env ERGO_AERON_SAFE=1 ERGO_AERON_PROD=context name matches "prod" bash -c' "$LOG")" = 2 ] || fail "overview not in safe mode"
err_has 'SAFE MODE (context prod)'
! grep "$(printf '\033')" "$tmp/out" "$tmp/err" >/dev/null || fail "overview: colour without a terminal"
red=$(printf '\033[31m')
CTX=prod picker $'1\nq\n'
out_has "${red}kubectl aeron: SAFE MODE (context prod)"
out_has "${red}1   node-a"
out_has "${red}3   node-b"
logged '-- env TERM=' || fail "picker: no terminal UI"
logged 'ERGO_AERON_SAFE=1 ERGO_AERON_PROD=context name matches "prod" ergo-aeron-tools --no-history --aeron-dir' || fail "picker: the terminal UI not in safe mode"
CTX=prod NO_COLOR=1 picker $'q\n'
out_has 'SAFE MODE'
! grep -F "$red" "$tmp/out" >/dev/null || fail "NO_COLOR ignored"
ERGO_AERON_SAFE=1 picker $'q\n'
out_has 'SAFE MODE'
! grep -F "$red" "$tmp/out" >/dev/null || fail "red without a name match"
PODS='a,node-a,Running,
b,prod-b,Running,'
picker $'q\n'
out_has "${red}3   prod-b"
! grep -F "${red}1" "$tmp/out" >/dev/null || fail "a row of another node is red"

[ "$failures" = 0 ] || { echo "test-k8s-ergo-aeron-tools: $failures FAILED" >&2; exit 1; }
echo "test-k8s-ergo-aeron-tools: PASS"
