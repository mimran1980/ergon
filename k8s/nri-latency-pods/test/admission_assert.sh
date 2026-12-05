#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# The admission checks in e2e.sh must not treat a connection failure as
# success, or an unrelated validation error as the intended rejection.
# Sources the helpers and stops before any cluster.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
E2E_LIB_ONLY=1
# shellcheck disable=SC1091
source "$HERE/e2e.sh"

fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

fake=$(mktemp -d)
log=$fake/docker.log

# Each host helper is found again by its label. A fixed name would collide with
# one an interrupt left behind, and the restore in the trap would not run.
docker() { echo "$*" >>"$log"; }
host_cgroup 'true'
grep -q -- "--label ergon-latency-pods-cgroup=$$ " "$log" || fail "the host helper carries no label"
if grep -q -- "--name" "$log"; then fail "the host helper takes a name"; fi

# The trap removes a leftover helper before it restores the host, and removes
# the node image by digest only when this run pulled it: a digest pull lists
# with no tag, so the listing never matches the tagged name.
run_cleanup() { # node_image_kept
    : >"$log"
    (
        docker() {
            echo "$*" >>"$log"
            case "$*" in
            "ps -aq --filter label=ergon-latency-pods-cgroup=$$") echo leftover ;;
            "volume ls "*) echo "$TOOLS_VOL" ;;
            esac
        }
        restore_hugepages() { echo restore >>"$log"; }
        remove_cgroup_parent() { :; }
        pre_containers='' pre_volumes='' pre_images='' node_image_kept=$1
        cleanup
    ) >/dev/null
}
run_cleanup 0
removed=$(grep -nx 'rm -f leftover' "$log" | cut -d: -f1 || true)
[[ -n "$removed" && "$removed" -lt "$(grep -nx restore "$log" | cut -d: -f1)" ]] \
    || fail "a leftover helper was not removed before the restore"
grep -qx "rmi kindest/node@${KIND_NODE_IMAGE#*@}" "$log" || fail "the node image this run pulled was not removed"
# kind mounts the tools volume, so running it after the removal creates the
# volume again and leaves it behind.
gone=$(grep -nx "volume rm -f $TOOLS_VOL" "$log" | cut -d: -f1 || true)
[[ -n "$gone" ]] || fail "the tools volume was not removed"
after=$(tail -n "+$gone" "$log")
if grep -q "^run .*$TOOLS_VOL:" <<<"$after"; then fail "the tools volume is mounted again after its removal"; fi
run_cleanup 1
if grep -q '^rmi.*kindest' "$log"; then fail "a node image that was there before was removed"; fi
unset -f docker

# Error words and empty reads are not CPU lists, and never compare equal.
for word in MISSING EXECFAIL UNSET "2,x" ""; do
    [[ -z "$(cpus_of <<<"$word" 2>/dev/null | grep -x 0)" ]] || fail "'$word' became CPU 0"
done
(
    copy_apply() { :; }
    kube() { [[ "$1" != exec ]]; }
    node() { return 1; }
    sleep() { :; }
    pod_events() { :; }
    pod_phase() { [[ "$1" == partition-yes ]] && echo Running || echo Pending; }
    wait_phase() { :; }
    reserve_node_cpus() { :; }
    container_env() { echo EXECFAIL; }
    step_failed=0
    step4_partition
) >"$fake/step4" 2>&1 || true
for desc in "ERGON_ISOLATED_CPUS is set" "child cpuset.cpus is exactly" "parent keeps the exclusive CPUs" \
    "parent is not an isolated partition"; do
    grep -q "FAIL: $desc" "$fake/step4" || fail "with every read failing, '$desc' did not fail"
done

# A slice that cannot be removed still gives its CPUs back, and fails. The
# files stand in for cgroupfs, where they would not stop rmdir.
mkdir -p "$fake/cg/$CGROUP_PARENT/node.scope" "$fake/bin"
printf '#!/bin/sh\n' >"$fake/bin/sleep"
chmod +x "$fake/bin/sleep"
echo 2-5 >"$fake/cg/$CGROUP_PARENT/cpuset.cpus.exclusive"
echo 2-5 >"$fake/cg/$CGROUP_PARENT/node.scope/cpuset.cpus.exclusive"
if (
    host_cgroup() { PATH="$fake/bin:$PATH" sh -euc "$@"; }
    CGROUP_ROOT=$fake/cg
    remove_cgroup_parent
) >/dev/null 2>&1; then fail "a slice that is still there passed"; fi
for f in "$fake/cg/$CGROUP_PARENT/cpuset.cpus.exclusive" "$fake/cg/$CGROUP_PARENT/node.scope/cpuset.cpus.exclusive"; do
    [[ -z "$(tr -d '\n' <"$f")" ]] || fail "$f still reserves $(cat "$f")"
done

step_failed=0
admit_apply "good pod admitted" sh -c 'echo "The connection to the server 127.0.0.1 was refused - did you specify the right host or port?" >&2; exit 1'
[[ "$step_failed" -eq 1 ]] || fail "a connection failure counted as success"

step_failed=0
reject_apply "livenessProbe.exec pod rejected" "livenessProbe" \
    sh -c 'echo "The Pod \"x\" is invalid: spec.containers[0].livenessProbe.exec: Required value" >&2; exit 1'
[[ "$step_failed" -eq 1 ]] || fail "a schema error counted as the admission denial"

step_failed=0
reject_apply "livenessProbe.exec pod rejected" "livenessProbe" \
    sh -c 'echo "Error from server (Forbidden): pods \"trader-bad-probe\" is forbidden: ValidatingAdmissionPolicy denied request: livenessProbe must not be exec" >&2; exit 1'
[[ "$step_failed" -eq 0 ]] || fail "a real denial was not accepted"

step_failed=0
admit_apply "good pod admitted" sh -c 'echo "pod/trader created"'
[[ "$step_failed" -eq 0 ]] || fail "a created pod was not accepted"

step_failed=0
admit_apply "good pod admitted" sh -c 'echo "pod/trader configured"'
[[ "$step_failed" -eq 0 ]] || fail "a configured pod was not accepted"

step_failed=0
admit_apply "good pod admitted" sh -c 'echo "pod/trader created"; echo forbidden'
[[ "$step_failed" -eq 1 ]] || fail "forbidden in a zero-exit apply counted as success"

step_failed=0
reject_apply "livenessProbe.exec pod rejected" "livenessProbe" \
    sh -c 'echo "The connection to the server was refused" >&2; exit 1'
[[ "$step_failed" -eq 1 ]] || fail "a connection failure counted as a denial"

# The hugepage reservation is of the 2 MiB pool, whatever the host's default
# page size (vm.nr_hugepages is the default size's pool).
pool=/sys/kernel/mm/hugepages/hugepages-2048kB
[[ "$HUGEPAGES_SYSCTL" == "$pool/nr_hugepages" && "${HUGEPAGES_FREE:-}" == "$pool/free_hugepages" ]] \
    || fail "the reservation does not use the 2 MiB pool"

# Against fake files: the host is written only when it is short of free pages,
# and put back to what it was.
host_cgroup() { sh -euc "$@"; }
HUGEPAGES_SYSCTL=$fake/nr HUGEPAGES_FREE=$fake/free
echo 6 >"$HUGEPAGES_SYSCTL"
echo 6 >"$HUGEPAGES_FREE"
saved_nr_hugepages=
reserve_hugepages >/dev/null
[[ "$(cat "$HUGEPAGES_SYSCTL")" == 6 && -z "$saved_nr_hugepages" ]] || fail "a host with enough free pages was written"
echo 1 >"$HUGEPAGES_FREE"
reserve_hugepages >/dev/null
[[ "$(cat "$HUGEPAGES_SYSCTL")" == 9 ]] || fail "a short host was not raised by what is missing"
restore_hugepages
[[ "$(cat "$HUGEPAGES_SYSCTL")" == 6 ]] || fail "the host value was not restored"
HUGEPAGES_SYSCTL=$fake/gone/nr
if restore_hugepages 2>/dev/null; then fail "a restore that could not write passed"; fi
rm -r "$fake"

printf 'admission assert: PASS\n'
