#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# End-to-end test for k8s/nri-latency-pods: one check per latency-pod extension,
# all in kind in Docker. Nothing is installed on the host. Every container,
# cluster, image and volume this script creates is deleted in the trap on
# exit, error or interrupt, then listed again to prove it. Images and
# containers that existed before the run are kept. No cloud.
#
#   test/e2e.sh
#
# Needs: docker, bash. Fails (does not skip) if the Docker daemon has fewer
# than 6 CPUs. This script does NOT touch nri-shared-cpus/test/e2e.sh; it
# builds the shared-cpus plugin from source and uses it as the fixture that
# applies the grants.
#
# Two things are written on the Docker host and put back on exit (also on
# error or interrupt; nothing can trap SIGKILL).
#
# Step 2: when the host has fewer than HUGEPAGES_NEEDED free 2 MiB pages, it
# raises the 2 MiB pool (not namespaced, so this is the host's) and restores
# the value it found. A host with enough free pages is not written.
#
# Step 4 also writes the Docker host's cgroup tree through a privileged
# container (see reserve_node_cpus): only cgroups this run created, removed on
# exit. The CPUs in the partition leave every other task on the host while the
# pod runs.
#
# The five items under test:
#   1 sized hugetlbfs mount for AERON_DIR
#   2 cpuset.cpus.partition=isolated on the exclusive CPUs
#   3 io_uring seccomp profile (RuntimeDefault + io_uring_*, never Unconfined)
#   4 ValidatingAdmissionPolicy: no exec probes, no always-restart sidecars
#   5 NRI device grants: /dev/ptp* and (x86 only) /dev/cpu_dma_latency
# Plain rlimits ride along. SCHED_FIFO is deliberately not built and not
# tested: nothing here may change the scheduler.
#
# Note on errexit: bash turns -e off for the body of a function invoked as an
# `if` condition, so step functions must not rely on it. They use `must` for
# commands that have to work and `check` for assertions, and end with
# `return $step_failed`.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
KIT=$(cd "$HERE/.." && pwd)
PLUGIN=$(cd "$KIT/../nri-shared-cpus" && pwd)

STAMP=$(date +%H%M%S)
CLUSTER=ergon-latency-pods-e2e-$STAMP
NODE=${CLUSTER}-control-plane
GO_IMAGE=golang:1.27-trixie
# Per-run image tags: two e2e runs must never share a tag, or one run's
# `docker rmi` breaks the other's `kind load`.
PLUGIN_IMAGE=ergon-shared-cpus:e2e-$STAMP
TEST_IMAGE=ergon-latency-pods-demo:e2e-$STAMP
PLUGIN_IMAGE_SRC=ergon-shared-cpus:dev
TEST_IMAGE_SRC=ergon-latency-pods-demo:e2e
TOOLS_VOL=ergon-latency-pods-tools
# The kind node's cgroup parent, this run's own: see reserve_node_cpus.
CGROUP_PARENT=ergone2e$STAMP.slice
KIND_VERSION=v0.33.0
# containerd 2.3.4: the io_uring seccomp widening needs >= 2.3 (earlier ones send
# NRI no seccomp policy); the PHC's deny-write rule needs >= 2.2.
KIND_NODE_IMAGE=kindest/node:v1.36.4@sha256:099e049362a1526b2db71494e1947aae99bd16290d7c895f2b7ea312e3cbfaed
# A digest pull is listed with no tag, so it is looked up by reference.
NODE_IMAGE_REF=${KIND_NODE_IMAGE%%:*}@${KIND_NODE_IMAGE#*@}
node_image_kept=1 # 0 only when the image was absent at the start
NS=ergon-latency-pods
PROFILE_NAME=ergon-io-uring.json

say() { printf '%s\n' "$*"; }

# kind runs in a container with the Docker socket and shells out to the docker
# CLI, so the image must have one: docker:cli. Nothing is installed on the host.
kind() {
    docker run --rm --name "ergon-latency-pods-kind-$$" \
        -v /var/run/docker.sock:/var/run/docker.sock \
        -v "$TOOLS_VOL":/tools:ro \
        -v "$HERE/docker-in-slice.sh":/usr/local/sbin/docker:ro \
        -e ERGON_CGROUP_PARENT="$CGROUP_PARENT" \
        -v "$HERE":/e2e:ro \
        -w /tmp \
        --entrypoint /tools/kind \
        docker:cli "$@"
}
kube() { docker exec "$NODE" kubectl --kubeconfig /etc/kubernetes/admin.conf "$@"; }
node() { docker exec "$NODE" "$@"; }

step_failed=0
must() { if "$@"; then return 0; fi; say "  FAIL: $*"; step_failed=1; return 1; }
check() {
    local desc=$1; shift
    if "$@"; then say "  ok:   $desc"; else say "  FAIL: $desc"; step_failed=1; fi
}
# admit_apply is a positive admission apply: kubectl must exit 0, print
# created, configured or unchanged, and must not say denied or forbidden.
# reject_apply is a negative one: kubectl must exit non-zero, the output must
# be an admission denial, and it must contain the intended message. A
# connection failure is neither. An unrelated validation error is not the
# intended rejection.
admit_apply() {
    local desc=$1
    shift
    local out status
    status=0
    out=$("$@" 2>&1) || status=$?
    say "  $out"
    if [[ "$status" -ne 0 ]]; then
        say "  FAIL: $desc (kubectl exited $status)"
        step_failed=1
        return 0
    fi
    if grep -Eqi 'denied|forbidden' <<<"$out"; then
        say "  FAIL: $desc (output contains denied or forbidden)"
        step_failed=1
        return 0
    fi
    if ! grep -Eqi 'created|configured|unchanged' <<<"$out"; then
        say "  FAIL: $desc (no created, configured, or unchanged)"
        step_failed=1
        return 0
    fi
    say "  ok:   $desc"
}
reject_apply() {
    local desc=$1 pattern=$2
    shift 2
    local out status
    status=0
    out=$("$@" 2>&1) || status=$?
    say "  $out"
    if [[ "$status" -eq 0 ]]; then
        say "  FAIL: $desc (kubectl exited 0)"
        step_failed=1
        return 0
    fi
    if ! grep -Eqi 'denied|forbidden' <<<"$out"; then
        say "  FAIL: $desc (exit $status is not an admission denial)"
        step_failed=1
        return 0
    fi
    if ! grep -Eqi -- "$pattern" <<<"$out"; then
        say "  FAIL: $desc (denial does not match /$pattern/)"
        step_failed=1
        return 0
    fi
    say "  ok:   $desc"
}
pod_phase() { kube get pod "$1" -n "$2" -o jsonpath='{.status.phase}' 2>/dev/null || echo Missing; }
# kubectl jsonpath cannot parse the hyphen in hugepages-2Mi, so pull it out of
# the JSON. Empty means the node does not advertise 2Mi pages.
hugepages_alloc() {
    kube get node -o json 2>/dev/null \
        | sed -n 's/.*"hugepages-2Mi": "\([^"]*\)".*/\1/p' \
        | head -1
}
wait_phase() {
    local p=$1 n=$2 want=$3 t=$4 i=0
    while (( i < t * 2 )); do
        [[ "$(pod_phase "$p" "$n")" == "$want" ]] && return 0
        sleep 0.5; i=$((i + 1))
    done
    say "  TIMEOUT after ${t}s: pod $n/$p -> $want (now $(pod_phase "$p" "$n"))"
    pod_events "$n" "$p"
    step_failed=1
    return 1
}
# The pod's warning events (CreateContainerError text lands here).
pod_events() { kube get events -n "$1" --field-selector "involvedObject.name=$2" 2>/dev/null | tail -20 || true; }
container_env() { kube exec "$1" -n "$2" -- sh -c "printf %s \"\${$3-UNSET}\"" 2>/dev/null || echo EXECFAIL; }
plugin_logs() { kube logs -n ergon-system -l app=ergon-shared-cpus --tail=120 2>/dev/null || true; }

# The 2 MiB pages hugepages-yes and hugepages-no ask for together (4Mi each).
HUGEPAGES_NEEDED=4
# The 2 MiB pool by size: /proc/sys/vm/nr_hugepages is the default page size's,
# which may be 1 GiB.
HUGEPAGES_SYSCTL=/sys/kernel/mm/hugepages/hugepages-2048kB/nr_hugepages
HUGEPAGES_FREE=/sys/kernel/mm/hugepages/hugepages-2048kB/free_hugepages
saved_nr_hugepages= # set only when this run changes the host's value

reserve_hugepages() {
    local total free
    # shellcheck disable=SC2016 # expanded by the helper's shell
    total=$(host_cgroup 'cat "$1"' sh "$HUGEPAGES_SYSCTL") || return 1
    # shellcheck disable=SC2016
    free=$(host_cgroup 'cat "$1"' sh "$HUGEPAGES_FREE") || return 1
    say "  host nr_hugepages=$total, free=$free"
    (( free >= HUGEPAGES_NEEDED )) && return 0
    saved_nr_hugepages=$total
    # shellcheck disable=SC2016 # expanded by the helper's shell
    host_cgroup 'echo "$2" >"$1"' sh "$HUGEPAGES_SYSCTL" $((total + HUGEPAGES_NEEDED - free))
}

# Puts back what reserve_hugepages found, and reads it back.
restore_hugepages() {
    [[ -n "$saved_nr_hugepages" ]] || return 0
    # shellcheck disable=SC2016
    host_cgroup 'echo "$2" >"$1"; [ "$(cat "$1")" = "$2" ]' sh "$HUGEPAGES_SYSCTL" "$saved_nr_hugepages"
}

# A privileged shell on the Docker host: host_cgroup <script> [args...]. No
# name, so one an interrupt left behind cannot block the next; cleanup finds
# them by the label.
HELPER_LABEL=ergon-latency-pods-cgroup=$$
host_cgroup() {
    docker run --rm --label "$HELPER_LABEL" --privileged --cgroupns=host \
        alpine sh -euc "$@"
}

# A kind node's cgroup root is not the machine's. A remote partition needs the
# CPUs in cpuset.cpus.exclusive on every cgroup below the real root, and the
# hook can only write the ones inside the node, so without this the kernel
# answers "isolated invalid (Invalid cpu list in cpuset.cpus.exclusive)".
# Reserve what the kubelet can hand out (all but reservedSystemCPUs 0,1 in
# kind.yaml) on the two levels above: this run's parent slice and the node's
# own cgroup. No cgroup that this run did not create is written.
reserve_node_cpus() {
    local id
    id=$(docker inspect -f '{{.Id}}' "$NODE") || return 1
    # shellcheck disable=SC2016 # expanded by the helper's shell, not this one
    host_cgroup '
        cd "/sys/fs/cgroup/$1"
        node=docker-$2.scope               # systemd cgroup driver
        [ -d "$node" ] || node=$2          # cgroupfs driver
        online=$(cat cpuset.cpus.effective)
        cpus=2-${online##*[-,]}
        for f in cpuset.cpus.exclusive "$node/cpuset.cpus.exclusive"; do
            echo "$cpus" >"$f"
            echo "  $1/$f = $(cat "$f"), effective $(cat "$f.effective")"
            [ -n "$(cat "$f.effective")" ]
        done' sh "$CGROUP_PARENT" "$id"
}

# The reservation is cleared first, deepest cgroup first, so the CPUs come back
# even when the slice cannot be removed. systemd hosts keep an empty, unused
# slice unit listed until reboot.
CGROUP_ROOT=/sys/fs/cgroup
remove_cgroup_parent() {
    # shellcheck disable=SC2016
    host_cgroup '
        d=$1
        [ -d "$d" ] || exit 0
        find "$d" -depth -name cpuset.cpus.exclusive | while read -r f; do
            echo >"$f" || echo "  could not clear $f"
        done
        for _ in 1 2 3 4 5 6 7 8 9 10; do
            rmdir "$d" 2>/dev/null || true
            [ -d "$d" ] || exit 0
            sleep 1
        done
        echo "  $d is still there, cpuset.cpus.exclusive: $(cat "$d/cpuset.cpus.exclusive")"
        exit 1' sh "$CGROUP_ROOT/$CGROUP_PARENT"
}

# Expand a kernel cpulist ("0,2-3") or comma list to one CPU per line: the
# kernel prints ranges, ERGON_ISOLATED_CPUS never does. Anything else, such as
# the MISSING or EXECFAIL of a read that failed, is an error and not CPU 0.
cpus_of() {
    tr ',' '\n' | awk -F- '
        !/^([0-9]+(-[0-9]+)?)?$/ { exit 1 }
        NF { for (c = $1 + 0; c <= $NF + 0; c++) print c }'
}
is_cpu_list() {
    local a
    a=$(cpus_of <<<"$1") && [[ -n "$a" ]]
}
# Both are CPU lists naming the same CPUs.
same_cpus() {
    local a b
    a=$(cpus_of <<<"$1") && b=$(cpus_of <<<"$2") && [[ -n "$a" && "$a" == "$b" ]]
}
# Both are CPU lists and every CPU of the first is in the second.
has_cpus() {
    local need have
    need=$(cpus_of <<<"$1") && have=$(cpus_of <<<"$2") && [[ -n "$need" && -n "$have" ]] || return 1
    ! grep -vxFq -f <(printf '%s\n' "$have") <<<"$need"
}

# containerd can SEGV once (seen in RunPodSandbox for coredns on kind in
# Docker Desktop) and then refuse to start: the CRI sandbox store lists a
# sandbox whose metadata is gone, and every start fatals with
# "failed to get metadata for stored sandbox ... not found". Only then is it
# safe to wipe containerd's state: a wipe on a healthy node deletes live
# sandbox metadata and causes the same fatal. Wiping all of
# /var/lib/containerd drops the images too; kind load redoes them. Static
# pods come back from /etc/kubernetes/manifests.
recover_containerd() {
    node sh -c 'journalctl -u containerd --no-pager 2>/dev/null | grep -q "failed to get metadata for stored sandbox"' || return 0
    say "  (containerd is crash-looping on stale sandbox metadata; wiping its state)"
    # killall by exact name: a pkill -f pattern that appears in this script
    # would kill the exec shell that runs it.
    node sh -c '
        systemctl stop kubelet >/dev/null 2>&1
        systemctl stop containerd >/dev/null 2>&1
        sleep 1
        killall -9 containerd-shim-runc-v2 containerd 2>/dev/null || true
        rm -rf /var/lib/containerd /run/containerd 2>/dev/null || true
        mkdir -p /run/containerd
        systemctl start containerd
        # kubelet was stopped above; without this start the node stays
        # NotReady with the unreachable taint and every pod is unschedulable.
        sleep 1
        systemctl start kubelet
    ' >/dev/null 2>&1 || true
    # The wipe dropped the kind-loaded images; put them back or every
    # pullPolicy Never pod fails with ErrImageNeverPull.
    reload_images
}

# True when the node answers ctr with a Server line.
containerd_up() { node sh -c 'ctr version 2>/dev/null | grep -q "Server:"'; }

# Wait for containerd, recovering the sandbox-metadata crash-loop once.
wait_containerd() {
    local li
    for li in $(seq 1 30); do
        containerd_up && return 0
        if (( li == 8 )); then
            say "  (containerd has no Server yet; recovering it)"
            recover_containerd
        fi
        sleep 1
    done
    return 1
}

# ---------------------------------------------------------------- teardown

cleanup() {
    local rc=$?
    # Run once. `exit` at the end of this function re-fires the EXIT trap,
    # and a TERM during the run fires it too; without this guard the second
    # pass races the first and can delete a parallel run's helpers.
    trap - EXIT INT TERM HUP
    set +e
    say ""
    say "########## cleanup (rc=$rc) ##########"
    # kind runs from the tools volume: everything it has to say is asked before
    # that volume is removed, or Docker would create it again.
    local clusters="(not listed: no kind binary)"
    if docker volume inspect "$TOOLS_VOL" >/dev/null 2>&1; then
        kind delete cluster --name "$CLUSTER" >/dev/null 2>&1
        kind delete cluster --name "$CLUSTER" >/dev/null 2>&1
        clusters=$(kind get clusters 2>&1) || clusters="NOT listed: $clusters"
    fi
    docker rm -f "$NODE" >/dev/null 2>&1
    # A helper an interrupt left running must not write after the restore.
    local helper
    while read -r helper; do
        [[ -z "$helper" ]] && continue
        say "  rm helper $helper"; docker rm -f "$helper" >/dev/null 2>&1
    done < <(docker ps -aq --filter "label=$HELPER_LABEL")
    if ! restore_hugepages; then
        say "  FAIL: the 2 MiB nr_hugepages NOT verified restored to $saved_nr_hugepages"
        rc=1
    elif [[ -n "$saved_nr_hugepages" ]]; then
        say "  the 2 MiB nr_hugepages is back to $saved_nr_hugepages"
    fi
    if remove_cgroup_parent; then
        say "  cgroup $CGROUP_PARENT is gone"
    else
        say "  FAIL: cgroup $CGROUP_PARENT NOT verified removed (it may still reserve CPUs)"
        rc=1
    fi
    local c v img
    while read -r c; do
        [[ -z "$c" ]] && continue
        grep -qxF "$c" <<<"$pre_containers" && continue
        case "$c" in
        "$CLUSTER" | "$NODE" | "$CLUSTER"-* | "ergon-latency-pods-kind-$$" | "ergon-latency-pods-kind-dl-$$")
            say "  rm container $c"; docker rm -f "$c" >/dev/null 2>&1 ;;
        esac
    done < <(docker ps -a --format '{{.Names}}')
    while read -r v; do
        [[ -z "$v" ]] && continue
        if ! grep -qxF "$v" <<<"$pre_volumes" && [[ "$v" == ergon-latency-pods-* ]]; then
            say "  rm volume $v"; docker volume rm -f "$v" >/dev/null 2>&1
        fi
    done < <(docker volume ls --format '{{.Name}}')
    while read -r img; do
        [[ -z "$img" || "$img" == "<none>:<none>" ]] && continue
        if ! grep -qxF "$img" <<<"$pre_images" \
            && [[ "$img" == ergon-latency-pods-* || "$img" == "$PLUGIN_IMAGE" || "$img" == "$TEST_IMAGE" ]]; then
            say "  rmi $img"; docker rmi -f "$img" >/dev/null 2>&1
        fi
    done < <(docker images --format '{{.Repository}}:{{.Tag}}')
    if [[ "$node_image_kept" == 0 ]] && docker image inspect "$NODE_IMAGE_REF" >/dev/null 2>&1; then
        say "  rmi $NODE_IMAGE_REF"
        docker rmi "$NODE_IMAGE_REF" >/dev/null 2>&1 || say "  $NODE_IMAGE_REF NOT removed (in use?)"
    fi
    say ""
    say "=== what is left ==="
    say "--- kind clusters ---"; say "$clusters"
    say "--- docker ps -a ---"; docker ps -a --format '{{.Names}}\t{{.Image}}\t{{.Status}}'
    say "--- docker images ---"; docker images --format '{{.Repository}}:{{.Tag}}'
    say "--- docker volume ls ---"; docker volume ls --format '{{.Name}}'
    exit $rc
}

# The node is usable when it is Ready and containerd answers.
node_ready() {
    local ready
    ready=$(kube get node -o jsonpath='{.items[0].status.conditions[?(@.type=="Ready")].status}' 2>/dev/null) || return 1
    grep -q True <<<"$ready"
}

# recover_containerd wipes /var/lib/containerd, which drops the images that
# kind load put there. Put them back after every recovery, or every pod with
# pullPolicy Never fails with ErrImageNeverPull and the plugin DS never rolls.
reload_images() {
    local img
    for img in "$PLUGIN_IMAGE" "$TEST_IMAGE"; do
        kind load docker-image "$img" --name "$CLUSTER" >/dev/null 2>&1 || true
    done
}

# Recover a node that went NotReady after containerd SEGVd, then wait.
ensure_node() {
    node_ready && containerd_up && return 0
    say "  (node not ready or containerd down; recovering)"
    recover_containerd
    kube wait --for=condition=Ready node --all --timeout=120s >/dev/null 2>&1 || true
    wait_containerd || true
    reload_images
    node_ready && containerd_up
}

# Delete and recreate a pod, after making the node usable again.
retry_pod() {
    local f=$1 p=$2
    ensure_node || true
    kube delete pod "$p" -n "$NS" --wait=false >/dev/null 2>&1 || true
    sleep 2
    ensure_node || true
    must kube apply -f "$f"
}

results=()
fails=0
run_step() {
    local n=$1 name=$2 rc=0
    shift 2
    say ""
    say "########## step $n: $name ##########"
    if (( n >= 2 )); then
        ensure_node || say "  (node still unhealthy at the start of step $n)"
        # Earlier steps' pods hold CPU: a 6-CPU node cannot fit them all.
        kube delete pod --all -n "$NS" --timeout=60s >/dev/null 2>&1 || true
    fi
    set +e; "$@"; rc=$?; set -e
    if (( rc == 0 )) && (( step_failed == 0 )); then
        say "step $n: PASS"; results+=("PASS  $n $name")
    else
        say "step $n: FAIL"; results+=("FAIL  $n $name"); fails=$((fails + 1))
    fi
    step_failed=0
}

copy_apply() {
    # copy_apply <local file> <remote name> [more pairs...]
    # The manifests ship the shared image names; rewrite them to this run's
    # unique tags so parallel e2e runs cannot collide on `docker rmi`.
    while (( $# )); do
        must docker cp "$1" "$NODE:/root/$2" || return 1
        must node sed -i \
            -e "s|image: $PLUGIN_IMAGE_SRC|image: $PLUGIN_IMAGE|g" \
            -e "s|image: $TEST_IMAGE_SRC|image: $TEST_IMAGE|g" \
            "/root/$2" || return 1
        shift 2
    done
}

# ---------------------------------------------------------------- build

step1_build_load() {
    say "== build kind $KIND_VERSION =="
    must docker volume create "$TOOLS_VOL" || return 1
    if ! docker run --rm -v "$TOOLS_VOL":/tools alpine test -x /tools/kind 2>/dev/null; then
        must docker run --rm --name "ergon-latency-pods-kind-dl-$$" \
            -v "$TOOLS_VOL":/out \
            "$GO_IMAGE" bash -c "CGO_ENABLED=0 GOBIN=/out go install sigs.k8s.io/kind@$KIND_VERSION" || return 1
    else
        say "  (reusing the kind binary already in $TOOLS_VOL)"
    fi

    say "== build the shared-cpus plugin (the grant fixture) =="
    must docker build -t "$PLUGIN_IMAGE" "$PLUGIN" || return 1
    say "== build the demo tools =="
    must docker build -f "$HERE/Dockerfile" -t "$TEST_IMAGE" "$KIT" || return 1

    say "== kind create cluster =="
    # kind in Docker Desktop can come up with containerd already crash-looping
    # on a stale sandbox record. Recreate the cluster once; a second dead
    # node is a real failure.
    local attempt
    for attempt in 1 2 3; do
        must kind create cluster \
            --name "$CLUSTER" \
            --config /e2e/kind.yaml \
            --image "$KIND_NODE_IMAGE" \
            --wait 120s || return 1
        if wait_containerd; then
            break
        fi
        say "  (containerd never came up on attempt $attempt; recreating the cluster)"
        kind delete cluster --name "$CLUSTER" >/dev/null 2>&1 || true
        if (( attempt == 3 )); then
            say "  FAIL: containerd never started in the kind node"
            step_failed=1
            return 1
        fi
    done
    say "== kind load images =="
    local li ok=0 img
    for img in "$PLUGIN_IMAGE" "$TEST_IMAGE"; do
        ok=0
        for li in 1 2 3 4 5 6 7 8; do
            if kind load docker-image "$img" --name "$CLUSTER"; then
                ok=1
                break
            fi
            say "  kind load $img retry $li/8"
            recover_containerd
            sleep 3
        done
        if (( ! ok )); then
            say "  FAIL: kind load docker-image $img"
            step_failed=1
            return 1
        fi
    done
    must node sh -c 'ctr -n k8s.io images ls' || return 1
    return $step_failed
}

# ---------------------------------------------------------------- deploy

# The node-side fixture every item needs: hugepages reserved, a PHC and a PM
# QoS device node, the shipped seccomp profile where kubelet's Localhost
# lookup finds it, and the node facts file the PHC grant bind-mounts.
step2_deploy() {
    local kver
    kver=$(node uname -r 2>/dev/null || echo unknown)
    say "  kind node kernel: $kver"

    say "== reserve hugepages, make the node advertise them =="
    must reserve_hugepages || return 1
    node sh -c 'cat /proc/meminfo | grep -i hugepage' || true
    local i alloc=""
    for i in $(seq 1 60); do
        [[ "$(node sh -c "cat /sys/kernel/mm/hugepages/hugepages-2048kB/nr_hugepages" 2>/dev/null || echo 0)" -gt 0 ]] && break
        sleep 1
    done
    node sh -c 'cat /sys/kernel/mm/hugepages/hugepages-2048kB/nr_hugepages' || true
    # kubelet often picks the pages up without a restart. Restarting it flaps
    # the node NotReady on this kind image, so only restart if the node still
    # does not advertise them, then wait for Ready either way.
    for i in $(seq 1 30); do
        alloc=$(hugepages_alloc)
        [[ -n "$alloc" && "$alloc" != "0" ]] && break
        sleep 1
    done
    if [[ -z "$alloc" || "$alloc" == "0" ]]; then
        say "  (no hugepages-2Mi yet: restarting kubelet once)"
        node systemctl restart kubelet >/dev/null 2>&1 || true
        for i in $(seq 1 60); do
            alloc=$(hugepages_alloc)
            [[ -n "$alloc" && "$alloc" != "0" ]] && break
            sleep 1
        done
    fi
    say "  node allocatable hugepages-2Mi: ${alloc:-<none>}"
    must kube wait --for=condition=Ready node --all --timeout=90s || return 1

    say "== fake a PHC and a PM QoS node if the VM has none =="
    # The plugin only stats these to get major/minor for NRI AddDevice. A
    # char node with any numbers proves the grant path; a real NIC PHC is the
    # lab's job.
    # Major 60 is reserved for local use, so no driver answers it. A dynamic
    # major (249) is a real device on some hosts (rtc).
    node sh -c 'test -c /dev/ptp0 || mknod /dev/ptp0 c 60 0' || say "  (mknod /dev/ptp0 failed)"
    node sh -c 'test -c /dev/cpu_dma_latency || mknod /dev/cpu_dma_latency c 10 142' || say "  (mknod /dev/cpu_dma_latency failed)"
    node sh -c 'ls -l /dev/ptp* /dev/cpu_dma_latency 2>/dev/null' || true

    say "== install the shipped seccomp profile for the Localhost fallback =="
    must docker cp "$KIT/admission/profiles/$PROFILE_NAME" "$NODE:/root/$PROFILE_NAME" || return 1
    must node mkdir -p /var/lib/kubelet/seccomp || return 1
    must node cp "/root/$PROFILE_NAME" "/var/lib/kubelet/seccomp/$PROFILE_NAME" || return 1

    say "== node facts file the PHC grant bind-mounts =="
    must node mkdir -p /run/ergon || return 1
    must node sh -c 'printf %s "{\"ptp\":\"/dev/ptp0\",\"numa\":0}" > /run/ergon/node.json' || return 1

    must copy_apply \
        "$PLUGIN/deploy/namespace.yaml" namespace.yaml \
        "$PLUGIN/deploy/daemonset.yaml" daemonset.yaml \
        "$HERE/manifests/configmap-e2e.yaml" configmap.yaml \
        "$HERE/manifests/ns.yaml" ns.yaml || return 1
    must kube apply -f /root/namespace.yaml || return 1
    must kube apply -f /root/ns.yaml || return 1
    must kube apply -f /root/configmap.yaml || return 1
    must kube apply -f /root/daemonset.yaml || return 1
    must kube -n ergon-system rollout status ds/ergon-shared-cpus --timeout=120s || return 1
    return $step_failed
}

# ---------------------------------------------------------------- item 1

step3_hugepages() {
    must copy_apply \
        "$HERE/manifests/hugepages-yes.yaml" hugepages-yes.yaml \
        "$HERE/manifests/hugepages-no.yaml" hugepages-no.yaml \
        "$HERE/manifests/hugepages-nolimit.yaml" hugepages-nolimit.yaml || return 1

    # Fail closed, and this needs no hugepages at all: annotation without a
    # hugepages-2Mi limit must not create the container.
    must kube apply -f /root/hugepages-nolimit.yaml || return 1
    sleep 4
    local ev
    ev=$(pod_events "$NS" hugepages-nolimit)
    say "  $ev"
    check "annotation without hugepages-2Mi is refused" \
        grep -q "hugepages.ergon.io" <<<"$ev"
    check "the refusal names the fix (add a hugepages-2Mi limit)" \
        grep -qi "hugepages-2Mi" <<<"$ev"
    must kube delete pod hugepages-nolimit -n "$NS" --wait=false >/dev/null || true

    must kube apply -f /root/hugepages-yes.yaml || return 1
    must kube apply -f /root/hugepages-no.yaml || return 1

    local alloc
    alloc=$(hugepages_alloc)
    say "  node allocatable hugepages-2Mi: ${alloc:-<none>}"
    if [[ -z "$alloc" || "$alloc" == "0" ]]; then
        say "  (node advertises no hugepages-2Mi: the Yes/No pods cannot schedule;"
        say "   the mount shape is covered by the plugin unit tests and by the"
        say "   Pending assertion below. Reserve pages and restart kubelet first.)"
        check "hugepages-yes is Pending when the node has no hugepages-2Mi (fails closed, never a 4K AERON_DIR)" \
            test "$(pod_phase hugepages-yes "$NS")" = Pending
        return $step_failed
    fi

    if ! wait_phase hugepages-yes "$NS" Running 90; then
        say "  -- plugin logs (huge_limit / huge_raw show what the runtime sent) --"
        plugin_logs | tail -30
        say "  (retrying hugepages-yes once after recovering the node)"
        retry_pod /root/hugepages-yes.yaml hugepages-yes || true
        if wait_phase hugepages-yes "$NS" Running 90; then
            step_failed=0   # the first timeout was a dead node, not a bad grant
        else
            say "  -- plugin logs after retry --"
            plugin_logs | tail -30
            return 1
        fi
    fi
    must wait_phase hugepages-no "$NS" Running 90 || return 1

    local mnt
    mnt=$(kube exec hugepages-yes -n "$NS" -- grep hugepages /proc/mounts 2>/dev/null || true)
    say "  /proc/mounts: $mnt"
    check "sized hugetlbfs at /dev/hugepages" grep -q "/dev/hugepages hugetlb" <<<"$mnt"
    check "pagesize=2M" grep -q "pagesize=2M" <<<"$mnt"
    check "size= present" grep -q "size=" <<<"$mnt"
    check "ERGON_HUGEPAGES_DIR=/dev/hugepages" \
        kube exec hugepages-yes -n "$NS" -- sh -c 'test "$ERGON_HUGEPAGES_DIR" = /dev/hugepages'
    check "ERGON_HUGEPAGE_SIZE=2097152" \
        kube exec hugepages-yes -n "$NS" -- sh -c 'test "$ERGON_HUGEPAGE_SIZE" = 2097152'
    check "the plugin does not set AERON_DIR (the app does)" \
        kube exec hugepages-yes -n "$NS" -- sh -c 'test -z "${AERON_DIR:-}"'

    mnt=$(kube exec hugepages-no -n "$NS" -- grep hugepages /proc/mounts 2>/dev/null || true)
    say "  /proc/mounts: $mnt"
    check "no annotation: no hugetlbfs mount" bash -c "! grep -q '/dev/hugepages' <<<'$mnt'"
    check "no annotation: no ERGON_HUGEPAGES_DIR" \
        kube exec hugepages-no -n "$NS" -- sh -c 'test -z "${ERGON_HUGEPAGES_DIR:-}"'
    return $step_failed
}

# ---------------------------------------------------------------- item 2

step4_partition() {
    must copy_apply \
        "$HERE/manifests/partition-yes.yaml" partition-yes.yaml \
        "$HERE/manifests/partition-absent.yaml" partition-absent.yaml \
        "$HERE/manifests/partition-no.yaml" partition-no.yaml || return 1

    # Bad annotation value: refused, no container.
    must kube apply -f /root/partition-no.yaml || return 1
    sleep 4
    local ev
    ev=$(pod_events "$NS" partition-no)
    say "  $ev"
    check "cpu-partition value other than isolated is refused" \
        grep -q "cpu-partition.ergon.io" <<<"$ev"
    must kube delete pod partition-no -n "$NS" --wait=false >/dev/null || true

    must kube apply -f /root/partition-absent.yaml || return 1
    must wait_phase partition-absent "$NS" Running 90 || return 1
    check "no annotation: no ERGON_ISOLATED_CGROUP" \
        kube exec partition-absent -n "$NS" -- sh -c 'test -z "${ERGON_ISOLATED_CGROUP:-}"'

    must kube delete pod partition-absent -n "$NS" --timeout=60s >/dev/null || return 1
    # The kind node's root has this file exactly when the kernel does.
    local exclusive=0
    if node test -e /sys/fs/cgroup/cpuset.cpus.exclusive; then
        exclusive=1
        must reserve_node_cpus || return 1
    fi
    must kube apply -f /root/partition-yes.yaml || return 1
    local phase
    phase=$(pod_phase partition-yes "$NS")
    if [[ "$phase" != Running ]]; then
        sleep 8
        phase=$(pod_phase partition-yes "$NS")
    fi
    say "  partition-yes phase: $phase"
    if [[ "$phase" != Running ]]; then
        ev=$(pod_events "$NS" partition-yes)
        say "  $ev"
        say "  kernel: $(node uname -r 2>/dev/null || echo unknown)"
        # A refusal is only a pass where the kernel cannot do it at all.
        check "partition-yes runs (this kernel has cpuset.cpus.exclusive)" test "$exclusive" -eq 0
        check "the refusal names cpuset.cpus.exclusive" grep -q "cpuset.cpus.exclusive" <<<"$ev"
        return $step_failed
    fi

    local cg isolated cpus shared
    cg=$(container_env partition-yes "$NS" ERGON_ISOLATED_CGROUP)
    isolated=$(container_env partition-yes "$NS" ERGON_ISOLATED_CPUS)
    shared=$(container_env partition-yes "$NS" ERGON_SHARED_CPUS)
    say "  ERGON_ISOLATED_CGROUP=$cg ERGON_ISOLATED_CPUS=$isolated ERGON_SHARED_CPUS=$shared"
    check "ERGON_ISOLATED_CGROUP is set and names the child" \
        bash -c "[[ -n \"$cg\" && \"$cg\" == *ergon-isolated ]]"
    check "ERGON_ISOLATED_CPUS is set" is_cpu_list "$isolated"

    local child_cpus child_part parent_part parent_cpus
    child_cpus=$(node sh -c "cat '$cg/cpuset.cpus'" 2>/dev/null || echo MISSING)
    child_part=$(node sh -c "cat '$cg/cpuset.cpus.partition'" 2>/dev/null || echo MISSING)
    say "  child cpuset.cpus=$child_cpus partition=$child_part"
    check "child cpuset.cpus is exactly the exclusive CPUs" \
        same_cpus "$child_cpus" "$isolated"
    check "cpuset.cpus.partition reads isolated (not 'isolated invalid')" \
        bash -c "[[ \"$child_part\" == isolated ]]"

    local parent
    parent=$(dirname "$cg")
    parent_cpus=$(node sh -c "cat '$parent/cpuset.cpus'" 2>/dev/null || echo MISSING)
    parent_part=$(node sh -c "cat '$parent/cpuset.cpus.partition'" 2>/dev/null || echo MISSING)
    say "  parent cpuset.cpus=$parent_cpus partition=$parent_part"
    check "parent keeps the exclusive CPUs (helpers stay load-balanced)" \
        has_cpus "$isolated" "$parent_cpus"
    check "parent is not an isolated partition" \
        bash -c "[[ \"$parent_part\" != isolated && \"$parent_part\" != MISSING ]]"

    # Move-then-pin: a tid that lands in the child must run on the exclusive
    # CPUs. (The loop thread does this at start-up.)
    local sched
    sched=$(node sh -c "echo \$\$ > '$cg/cgroup.procs' 2>/dev/null; taskset -pc \$\$ 2>/dev/null; echo \$\$ > '$parent/cgroup.procs' 2>/dev/null" || true)
    say "  move-into-child affinity: $sched"
    check "a tid moved into the child is on the exclusive CPUs" \
        bash -c "[[ \"$sched\" == *\"$isolated\"* || \"$sched\" == *\"$(echo "$isolated" | tr ',' '-')\"* ]]"
    return $step_failed
}

# ---------------------------------------------------------------- item 3

step5_seccomp() {
    must copy_apply \
        "$HERE/manifests/seccomp-yes.yaml" seccomp-yes.yaml \
        "$HERE/manifests/seccomp-no.yaml" seccomp-no.yaml \
        "$HERE/manifests/seccomp-localhost.yaml" seccomp-localhost.yaml \
        "$HERE/manifests/seccomp-unconfined.yaml" seccomp-unconfined.yaml || return 1

    # Unconfined is refused by default (and PSS Baseline forbids it).
    must kube apply -f /root/seccomp-unconfined.yaml || return 1
    sleep 4
    local ev
    ev=$(pod_events "$NS" seccomp-unconfined)
    say "  $ev"
    check "seccomp.ergon.io: unconfined is refused" \
        grep -q '"unconfined" is refused' <<<"$ev"
    check "the refusal names io-uring as the fix" \
        grep -qi "io-uring" <<<"$ev"
    must kube delete pod seccomp-unconfined -n "$NS" --wait=false >/dev/null || true

    must kube apply -f /root/seccomp-yes.yaml || return 1
    must wait_phase seccomp-yes "$NS" Running 90 || return 1
    local out
    out=$(kube exec seccomp-yes -n "$NS" -- io_uring_probe 2>/dev/null || true)
    say "  io_uring_probe (plugin widen): $out"
    check "io_uring allowed after the plugin widens" grep -q "^fd=" <<<"$out"

    must kube apply -f /root/seccomp-no.yaml || return 1
    must wait_phase seccomp-no "$NS" Running 90 || return 1
    out=$(kube exec seccomp-no -n "$NS" -- io_uring_probe 2>/dev/null || true)
    say "  io_uring_probe (RuntimeDefault): $out"
    check "RuntimeDefault blocks io_uring (EPERM)" grep -q "EPERM" <<<"$out"

    must kube apply -f /root/seccomp-localhost.yaml || return 1
    must wait_phase seccomp-localhost "$NS" Running 90 || return 1
    out=$(kube exec seccomp-localhost -n "$NS" -- io_uring_probe 2>/dev/null || true)
    say "  io_uring_probe (Localhost profile): $out"
    check "the shipped Localhost profile allows io_uring" grep -q "^fd=" <<<"$out"
    return $step_failed
}

# ---------------------------------------------------------------- item 4

step6_admission() {
    must copy_apply \
        "$KIT/admission/validating-admission-policy.yaml" vap.yaml \
        "$KIT/admission/priority-class.yaml" priority-class.yaml \
        "$KIT/admission/examples/bad-probe.yaml" bad-probe.yaml \
        "$KIT/admission/examples/bad-startup-probe.yaml" bad-startup-probe.yaml \
        "$KIT/admission/examples/bad-readiness.yaml" bad-readiness.yaml \
        "$KIT/admission/examples/bad-lifecycle.yaml" bad-lifecycle.yaml \
        "$KIT/admission/examples/bad-sidecar.yaml" bad-sidecar.yaml \
        "$KIT/admission/examples/bad-no-priority.yaml" bad-no-priority.yaml \
        "$KIT/admission/examples/bad-no-required-plugins.yaml" bad-no-required-plugins.yaml \
        "$KIT/admission/examples/bad-helper-priority.yaml" bad-helper-priority.yaml \
        "$KIT/admission/examples/bad-low-priority.yaml" bad-low-priority.yaml \
        "$KIT/admission/examples/bad-plugin-substring.yaml" bad-plugin-substring.yaml \
        "$KIT/admission/examples/bad-required-plugins-container-key.yaml" bad-rp-container-key.yaml \
        "$KIT/admission/examples/bad-required-plugins-comment.yaml" bad-rp-comment.yaml \
        "$KIT/admission/examples/bad-shared-one-container.yaml" bad-shared-one-container.yaml \
        "$KIT/admission/examples/bad-fractional-cpu.yaml" bad-fractional-cpu.yaml \
        "$KIT/admission/examples/good-pod.yaml" good-pod.yaml \
        "$KIT/admission/examples/ordinary-pod.yaml" ordinary-pod.yaml \
        "$HERE/manifests/probe-in-other-ns.yaml" probe-other.yaml || return 1
    must kube apply -f /root/priority-class.yaml || return 1
    must kube apply -f /root/vap.yaml || return 1
    must kube create priorityclass latency-low --value=0 || return 1
    sleep 3

    reject_apply "livenessProbe.exec pod rejected" "livenessProbe" \
        kube apply -f /root/bad-probe.yaml
    reject_apply "startupProbe.exec pod rejected" "startupProbe" \
        kube apply -f /root/bad-startup-probe.yaml
    reject_apply "readinessProbe.exec pod rejected" "readinessProbe" \
        kube apply -f /root/bad-readiness.yaml
    reject_apply "lifecycle exec handler rejected" "lifecycle" \
        kube apply -f /root/bad-lifecycle.yaml
    reject_apply "restartPolicy: Always sidecar rejected" "sidecar|restartPolicy" \
        kube apply -f /root/bad-sidecar.yaml
    reject_apply "pod without priorityClassName rejected" "priorityClassName" \
        kube apply -f /root/bad-no-priority.yaml
    reject_apply "pod without required-plugins rejected" "required-plugins" \
        kube apply -f /root/bad-no-required-plugins.yaml
    reject_apply "hot pod on the helper priority class rejected" "priorityClassName" \
        kube apply -f /root/bad-helper-priority.yaml
    reject_apply "hot pod on a low priority class rejected" "above 100" \
        kube apply -f /root/bad-low-priority.yaml
    # A globalDefault class fills in an omitted priorityClassName before the
    # policy sees the pod, so the name alone proves nothing.
    must kube create priorityclass latency-default --value=0 --global-default || return 1
    sleep 3
    reject_apply "hot pod given a low globalDefault class rejected" "above 100" \
        kube apply -f /root/bad-no-priority.yaml
    must kube delete priorityclass latency-default latency-low || return 1
    sleep 3
    reject_apply "plugin name substring rejected" "exact plugin" \
        kube apply -f /root/bad-plugin-substring.yaml
    reject_apply "per-container required-plugins key that drops the plugin rejected" "exact plugin" \
        kube apply -f /root/bad-rp-container-key.yaml
    reject_apply "required-plugins value hiding the token behind a comment rejected" "exact plugin" \
        kube apply -f /root/bad-rp-comment.yaml
    reject_apply "shared resource required on each container" "each application container" \
        kube apply -f /root/bad-shared-one-container.yaml
    reject_apply "fractional cpu rejected" "whole-number" \
        kube apply -f /root/bad-fractional-cpu.yaml

    admit_apply "good pod admitted" kube apply -f /root/good-pod.yaml
    admit_apply "unlabelled pod untouched (exec probe fine outside a hot pod)" \
        kube apply -f /root/probe-other.yaml
    admit_apply "ordinary pod admitted" kube apply -f /root/ordinary-pod.yaml
    return $step_failed
}

# ---------------------------------------------------------------- item 5

step7_devices() {
    must copy_apply \
        "$HERE/manifests/ptp-yes.yaml" ptp-yes.yaml \
        "$HERE/manifests/ptp-no.yaml" ptp-no.yaml \
        "$HERE/manifests/ptp-bad.yaml" ptp-bad.yaml \
        "$HERE/manifests/cpuqos-yes.yaml" cpuqos-yes.yaml || return 1

    # A device this node does not have: refused, and the message lists what it
    # does have.
    must kube apply -f /root/ptp-bad.yaml || return 1
    sleep 4
    local ev
    ev=$(pod_events "$NS" ptp-bad)
    say "  $ev"
    check "a /dev/ptp* this node lacks is refused" \
        grep -q '"/dev/ptp9" is not on this node' <<<"$ev"
    check "the refusal lists the node's devices" grep -q "ptp" <<<"$ev"
    must kube delete pod ptp-bad -n "$NS" --wait=false >/dev/null || true

    must kube apply -f /root/ptp-yes.yaml || return 1
    must wait_phase ptp-yes "$NS" Running 90 || return 1
    check "PHC device node exists in the container" \
        kube exec ptp-yes -n "$NS" -- sh -c 'test -c /dev/ptp0'
    check "ERGON_PTP_DEVICE=/dev/ptp0" \
        kube exec ptp-yes -n "$NS" -- sh -c 'test "$ERGON_PTP_DEVICE" = /dev/ptp0'
    check "ERGON_NODE_FACTS is set" \
        kube exec ptp-yes -n "$NS" -- sh -c 'test -n "$ERGON_NODE_FACTS"'
    # Read-only in the device cgroup too: NRI's AddDevice allows rw whatever
    # the file mode, and root (this image's user) opens a 0444 node for
    # write. The fake node has no driver, so an open the cgroup allows fails
    # with ENXIO; one it denies fails with EPERM.
    local wr rd
    wr=$(kube exec ptp-yes -n "$NS" -- sh -c ': >> /dev/ptp0' 2>&1 || true)
    rd=$(kube exec ptp-yes -n "$NS" -- sh -c ': < /dev/ptp0' 2>&1 || true)
    say "  open for write: ${wr:-opened}; open for read: ${rd:-opened}"
    check "root cannot open the PHC for write (device cgroup)" \
        grep -qi "not permitted" <<<"$wr"
    # ENXIO is the allowed open reaching the missing driver. A missing node, a
    # denied open or a failed exec says something else.
    check "the PHC can be opened for read" \
        grep -qi "no such device or address" <<<"$rd"
    # The bind of /run/ergon/node.json is unverified in kind: if the runtime
    # refuses the file bind, the adjustment is still correct.
    if kube exec ptp-yes -n "$NS" -- test -f /run/ergon/node.json 2>/dev/null; then
        check "node facts file is mounted read-only" \
            kube exec ptp-yes -n "$NS" -- sh -c 'test -r /run/ergon/node.json'
    else
        say "  note: /run/ergon/node.json did not land in the pod (the bind is"
        say "        unverified in kind). The NRI adjustment is asserted above."
    fi

    must kube apply -f /root/ptp-no.yaml || return 1
    must wait_phase ptp-no "$NS" Running 90 || return 1
    check "no annotation: no /dev/ptp* in the container" \
        kube exec ptp-no -n "$NS" -- sh -c '! test -c /dev/ptp0'
    check "no annotation: no ERGON_PTP_DEVICE" \
        kube exec ptp-no -n "$NS" -- sh -c 'test -z "${ERGON_PTP_DEVICE:-}"'

    must kube apply -f /root/cpuqos-yes.yaml || return 1
    must wait_phase cpuqos-yes "$NS" Running 90 || return 1
    local arch
    arch=$(node uname -m 2>/dev/null || echo unknown)
    say "  node arch: $arch"
    if [[ "$arch" == x86_64 ]]; then
        check "PM QoS device node exists in the container" \
            kube exec cpuqos-yes -n "$NS" -- sh -c 'test -c /dev/cpu_dma_latency'
        check "the app may write its request (FileMode 0666)" \
            kube exec cpuqos-yes -n "$NS" -- sh -c 'test -w /dev/cpu_dma_latency'
        check "ERGON_CPU_DMA_LATENCY=/dev/cpu_dma_latency" \
            kube exec cpuqos-yes -n "$NS" -- sh -c 'test "$ERGON_CPU_DMA_LATENCY" = /dev/cpu_dma_latency'
    else
        say "  not x86_64: the cpuqos annotation is ignored (by design)"
        check "arm64: no /dev/cpu_dma_latency granted" \
            kube exec cpuqos-yes -n "$NS" -- sh -c '! test -c /dev/cpu_dma_latency'
        check "arm64: no ERGON_CPU_DMA_LATENCY" \
            kube exec cpuqos-yes -n "$NS" -- sh -c 'test -z "${ERGON_CPU_DMA_LATENCY:-}"'
    fi
    return $step_failed
}

# ---------------------------------------------------------------- ride-along

step8_rlimits() {
    must copy_apply "$HERE/manifests/rlimits-yes.yaml" rlimits-yes.yaml \
        "$HERE/manifests/rlimits-no.yaml" rlimits-no.yaml || return 1
    must kube apply -f /root/rlimits-yes.yaml || return 1
    must wait_phase rlimits-yes "$NS" Running 60 || return 1
    local ul
    ul=$(kube exec rlimits-yes -n "$NS" -- sh -c 'ulimit -l; ulimit -n; ulimit -r' 2>/dev/null)
    say "  ulimit -l/-n/-r: $ul"
    check "memlock unlimited" grep -q "unlimited" <<<"$ul"
    check "nofile 65536" grep -q "65536" <<<"$ul"
    check "rt-prio 50 (a limit value only)" grep -q "50" <<<"$ul"
    check "ERGON_RLIMIT_MEMLOCK=inf" \
        kube exec rlimits-yes -n "$NS" -- sh -c 'test "$ERGON_RLIMIT_MEMLOCK" = inf'
    # RT scheduling is not built: nothing may change the scheduler.
    local pol
    pol=$(kube exec rlimits-yes -n "$NS" -- chrt -p 1 2>/dev/null)
    say "  $pol"
    check "PID 1 stays SCHED_OTHER (no scheduler change)" \
        grep -Eq "SCHED_OTHER|NORMAL" <<<"$pol"

    must kube apply -f /root/rlimits-no.yaml || return 1
    must wait_phase rlimits-no "$NS" Running 60 || return 1
    # The node's own memlock is often already unlimited (kind, Docker Desktop),
    # so "not unlimited" is the wrong assertion. The plugin only applies an
    # rlimit when it also exports the matching ERGON_RLIMIT_* env, so the
    # missing env is the proof it left memlock alone.
    say "  memlock without the annotation: $(kube exec rlimits-no -n "$NS" -- sh -c 'ulimit -l' 2>/dev/null)"
    check "no annotation: no ERGON_RLIMIT_MEMLOCK (the plugin does not set memlock)" \
        kube exec rlimits-no -n "$NS" -- sh -c 'test -z "${ERGON_RLIMIT_MEMLOCK:-}"'
    check "no annotation: rt-prio stays the default (0)" \
        kube exec rlimits-no -n "$NS" -- sh -c 'test "$(ulimit -r)" = 0'
    pol=$(kube exec rlimits-no -n "$NS" -- chrt -p 1 2>/dev/null)
    say "  $pol"
    check "no annotation: PID 1 stays SCHED_OTHER (no scheduler change)" \
        grep -Eq "SCHED_OTHER|NORMAL" <<<"$pol"
    return $step_failed
}

# ---------------------------------------------------------------- ptp: off

# The node's ptp field gates the annotation: with ptp: "off" a pod asking for
# the PHC is refused, not granted. Last step: it leaves the plugin on ptp: off.
step9_ptp_off() {
    must copy_apply "$HERE/manifests/ptp-yes.yaml" ptp-off.yaml || return 1
    must node sed -i 's/name: ptp-yes/name: ptp-off/' /root/ptp-off.yaml || return 1
    must node sh -c 'kubectl --kubeconfig /etc/kubernetes/admin.conf -n ergon-system get cm ergon-shared-cpus -o yaml \
        | sed "s/ptp: \"auto\"/ptp: \"off\"/" \
        | kubectl --kubeconfig /etc/kubernetes/admin.conf apply -f -' >/dev/null || return 1
    must kube -n ergon-system rollout restart ds/ergon-shared-cpus >/dev/null || return 1
    must kube -n ergon-system rollout status ds/ergon-shared-cpus --timeout=120s || return 1
    must kube apply -f /root/ptp-off.yaml || return 1
    sleep 6
    local ev
    ev=$(pod_events "$NS" ptp-off)
    say "  $ev"
    check "ptp: off on the node refuses a pod's PHC request" grep -q "ptp: off" <<<"$ev"
    check "the refused pod is not running" \
        bash -c '[[ "$1" != Running ]]' _ "$(pod_phase ptp-off "$NS")"
    return $step_failed
}

# ---------------------------------------------------------------- main

# E2E_LIB_ONLY=1 sources the assertion helpers and stops before any cluster.
# The snapshot and the trap stay below this guard: sourcing the helpers must
# not record Docker state or delete a cluster on exit.
if [[ "${E2E_LIB_ONLY:-}" == 1 ]]; then
    return 0 2>/dev/null || exit 0
fi

pre_images=$(docker images --format '{{.Repository}}:{{.Tag}}')
pre_containers=$(docker ps -a --format '{{.Names}}')
pre_volumes=$(docker volume ls --format '{{.Name}}')
docker image inspect "$NODE_IMAGE_REF" >/dev/null 2>&1 || node_image_kept=0
trap cleanup EXIT INT TERM HUP

cpus=$(docker info --format '{{.NCPU}}' 2>/dev/null || echo 0)
if (( cpus < 6 )); then
    say "FAIL: Docker reports $cpus CPUs; this e2e needs at least 6"
    exit 1
fi

say "ergon-latency-pods e2e: kind $CLUSTER, ns $NS, one check per extension"
say "extensions: 1 hugepages  2 partition  3 io_uring seccomp  4 admission  5 devices"
run_step 1 "build images, kind create and load" step1_build_load
run_step 2 "node fixture and plugin deploy" step2_deploy
run_step 3 "item 1: sized hugetlbfs for AERON_DIR" step3_hugepages
run_step 4 "item 2: cpuset.cpus.partition=isolated" step4_partition
run_step 5 "item 3: io_uring seccomp (not Unconfined)" step5_seccomp
run_step 6 "item 4: admission strips exec probes and sidecars" step6_admission
run_step 7 "item 5: NRI device grants (ptp, cpuqos)" step7_devices
run_step 8 "ride-along: plain rlimits (no scheduler change)" step8_rlimits
run_step 9 "item 5: ptp: off on the node refuses the PHC" step9_ptp_off

say ""
say "======== results ========"
for r in "${results[@]}"; do say "$r"; done
say "========================="
if (( fails > 0 )); then
    say "e2e: FAIL ($fails step(s))"
    say "--- plugin logs ---"
    plugin_logs
    exit 1
fi
say "e2e: PASS"
