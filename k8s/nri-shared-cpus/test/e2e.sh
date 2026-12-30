#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# End-to-end test for k8s/nri-shared-cpus on kind.
#
# Everything runs in Docker containers: nothing is installed on the host.
# Every container, cluster, image and volume this script creates is deleted in
# the trap on exit, error or interrupt, then listed again to prove it. Images
# and containers that existed before the run are kept (other workflows use
# them). No cloud.
#
#   test/e2e.sh
#
# Needs: docker, bash. Fails (does not skip) if the Docker daemon has fewer
# than 8 CPUs (12 where a core has two threads, see TPC below). 8: two are
# reserved, kube-system and the plugin request just under one, step 10 asks for
# 5 CPUs of pods at once and step 12 for 4.8.
#
# Note on errexit: bash turns -e off for the body of a function invoked as an
# `if` condition, so step functions must not rely on it. They use `must` for
# commands that have to work and `check` for assertions, and end with
# `return $step_failed`.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
E2E="$ROOT/test/e2e"
MANIFESTS="$E2E/manifests"

# SMT. The plugin refuses an exclusive core that is not wholly the container's
# (CheckCoreLayout), so a one-CPU opt-in pod cannot run where a core has two
# threads. On such a host step 0 writes a kind config and manifests into GEN:
# the kubelet reserves whole cores and allocates whole cores only
# (full-pcpus-only), and every `cpu: "1"` becomes TPC CPUs, one core. Where a
# core has one thread GEN is a plain copy and nothing changes.
GEN=""
TPC=1
RESERVED="0,1"

CLUSTER=ergon-nri-e2e
NODE=${CLUSTER}-control-plane
GO_IMAGE=golang:1.27-trixie
PLUGIN_IMAGE=ergon-shared-cpus:dev
TEST_IMAGE=ergon-nri-pin-test:e2e
GOMOD_VOL=ergon-nri-gomod
TOOLS_VOL=ergon-nri-tools
KIND_VERSION=v0.33.0
HELM_IMAGE=alpine/helm:3.17.3
NS=ergon-e2e
# vm.nr_hugepages before step 22 changed it (a setting of the Docker host's
# kernel, so it is put back on every exit).
HUGE_ORIG=""

say() { printf '%s\n' "$*"; }

# ---------------------------------------------------------------- tools

# kind runs in a container with the Docker socket. It shells out to the docker
# CLI for `docker info`, so the image must have one: docker:cli. Nothing is
# installed on the host.
KIND_RUN_IMAGE=docker:cli
kind() {
    docker run --rm --name "ergon-nri-kind-$$" \
        -v /var/run/docker.sock:/var/run/docker.sock \
        -v "$TOOLS_VOL":/tools:ro \
        -v "$GEN":/gen:ro \
        -w /tmp \
        --entrypoint /tools/kind \
        "$KIND_RUN_IMAGE" "$@"
}

kube() {
    docker exec "$NODE" kubectl --kubeconfig /etc/kubernetes/admin.conf "$@"
}

node_exec() { docker exec "$NODE" "$@"; }

plugin_logs() {
    kube logs -n ergon-system -l app=ergon-shared-cpus --tail=-1 2>/dev/null || true
}

pod_phase() {
    kube get pod "$1" -n "$2" -o jsonpath='{.status.phase}' 2>/dev/null || echo Missing
}

probe() { kube exec "$1" -n "$NS" -- pin-test probe 2>/dev/null; }

kv() { # kv <key>  (stdin: probe output)
    awk -F= -v k="$1" '$1==k{print substr($0, length(k)+2); exit}'
}

# Expand a kernel cpulist ("0-1,5") or comma list to sorted numbers, one/line.
cpus_of() {
    awk -F',' '{
        for (i=1;i<=NF;i++) {
            n=$i
            gsub(/^[ \t]+|[ \t]+$/, "", n)
            if (n=="") continue
            if (index(n,"-")) { split(n,a,"-"); for(c=a[1]+0;c<=a[2]+0;c++) print c }
            else print n+0
        }
    }' | sort -n
}

need_layout() {
    # Step 4 writes /tmp/e.txt and friends. Later steps read them; without
    # them the run would only produce cascading "No such file" noise.
    if [[ -f /tmp/e.txt && -f /tmp/s.txt && -f /tmp/eu.txt ]]; then
        return 0
    fi
    say "  FAIL: no layout files from step 4 (pod A never came up)"
    step_failed=1
    return 1
}

qty() { # Kubernetes prints 4k for 4000 and 100k for 100000. Plain decimal out.
    local v=${1:-0}
    case $v in
    *M) echo $(( ${v%M} * 1000000 )) ;;
    *k) echo $(( ${v%k} * 1000 )) ;;
    *) echo "$v" ;;
    esac
}

drop_pods() { # free CPU: delete pods this run created and no longer needs
    local p
    for p in "$@"; do
        kube delete pod "$p" -n "$NS" --ignore-not-found --wait=true >/dev/null 2>&1 || true
    done
}

alloc_val() { # node allocatable for our resource, as a plain decimal
    qty "$(kube get node "$NODE" -o go-template='{{index .status.allocatable "ergon.io/shared-millicpus"}}' 2>/dev/null || echo 0)"
}

alloc_is() { test "$(alloc_val)" = "$1"; }

alloc_res() { # node allocatable of any extended resource, as a plain decimal
    qty "$(kube get node "$NODE" -o go-template="{{index .status.allocatable \"$1\"}}" 2>/dev/null || echo 0)"
}
burst_alloc_is() { test "$(alloc_res ergon.io/shared-burst-cpus)" = "$1"; }

plugin_ip() { kube get pods -n ergon-system -l app=ergon-shared-cpus -o jsonpath='{.items[0].status.podIP}' 2>/dev/null; }

# plugin_metrics: the plugin's /metrics, fetched on the node (the image has no shell).
plugin_metrics() { node_exec curl -s -m 3 "http://$(plugin_ip):9466/metrics" 2>/dev/null; }

# plugin_mem: working set and peak of the plugin container in bytes, "ws=N peak=N".
# The peak is cgroup v2 memory.peak where the kernel has it.
plugin_mem() {
    local cid ws peak dir
    cid=$(node_exec crictl ps --name '^plugin$' -q 2>/dev/null | head -1)
    [[ -n "$cid" ]] || { echo "ws=0 peak=0"; return 1; }
    ws=$(node_exec crictl stats --id "$cid" -o json 2>/dev/null | tr -d '\n ' | grep -o '"workingSetBytes":{[^}]*}' | grep -o '"value":"[0-9]*"' | grep -o '[0-9][0-9]*' | head -1)
    dir=$(node_exec sh -c "find /sys/fs/cgroup -type d -name '*$cid*' 2>/dev/null | head -1")
    peak=$(node_exec sh -c "cat '$dir/memory.peak' 2>/dev/null" || true)
    echo "ws=${ws:-0} peak=${peak:-0}"
}

evcount() { # evcount <pod> <reason>: Events of that reason on that pod
    kube get events -n "$NS" --field-selector "involvedObject.name=$1,reason=$2" -o name 2>/dev/null | grep -c . || true
}
ev_ge() { test "$(evcount "$1" "$2")" -ge "$3"; }

wait_allocatable() { # wait_allocatable <want> <seconds> <what>
    local want=$1 t=$2 what=$3 now
    wait_for "$t" "$what (want $want, now $(alloc_val))" alloc_is "$want"
    now=$(alloc_val)
    say "  allocatable $what = $now"
    check "$what" test "$now" = "$want"
}

wait_container_reason() { # wait_container_reason <pod> <ns> <reason> <seconds>
    local p=$1 n=$2 want=$3 t=$4
    wait_for "$t" "pod $n/$p container -> $want (now $(kube get pod "$p" -n "$n" -o jsonpath='{.status.containerStatuses[0].state.waiting.reason}' 2>/dev/null || echo none))" \
        bash -c "test \"\$(docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf get pod $p -n $n -o jsonpath='{.status.containerStatuses[0].state.waiting.reason}' 2>/dev/null)\" = $want"
}

wait_for() { # wait_for <seconds> <description> <command...>
    local t=$1 desc=$2 i=0
    shift 2
    while (( i < t * 2 )); do
        if "$@" >/dev/null 2>&1; then return 0; fi
        sleep 0.5
        i=$((i + 1))
    done
    say "  TIMEOUT after ${t}s: $desc"
    return 1
}

wait_phase() { # wait_phase <pod> <ns> <phase> <seconds>
    local p=$1 n=$2 want=$3 t=$4
    wait_for "$t" "pod $n/$p -> $want (now $(pod_phase "$p" "$n"))" \
        bash -c "test \"\$(docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf get pod $p -n $n -o jsonpath='{.status.phase}' 2>/dev/null)\" = $want"
}

restart_kubelet() {
    if node_exec systemctl restart kubelet >/dev/null 2>&1; then
        say "  kubelet restarted (systemctl)"
    else
        node_exec sh -c 'kill $(pidof kubelet) 2>/dev/null' || true
        say "  kubelet killed (kill)"
    fi
}

# Park the DaemonSet on a nodeSelector that matches nothing, or put it back.
# The node label stays on, so the test pods still schedule; only the plugin
# goes away. (Removing the node label would unschedule every pod that
# carries nodeSelector ergon.io/shared-cpus=true.)
set_plugin_selector() {
    kube -n ergon-system patch ds ergon-shared-cpus --type=json \
        -p "[{\"op\":\"replace\",\"path\":\"/spec/template/spec/nodeSelector\",\"value\":{\"ergon.io/shared-cpus\":\"$1\"}}]" >/dev/null
}
plugin_gone() {
    local names
    names=$(kube -n ergon-system get pods -l app=ergon-shared-cpus -o name 2>/dev/null) || return 0
    ! grep -q . <<<"$names"
}
plugin_ready() {
    local ready
    ready=$(kube -n ergon-system get pods -l app=ergon-shared-cpus \
        -o jsonpath='{.items[0].status.containerStatuses[0].ready}' 2>/dev/null) || return 1
    grep -q true <<<"$ready"
}

pod_ready() { # the pod's Ready condition: True, False or empty
    kube get pod "$1" -n "$NS" -o jsonpath='{.status.conditions[?(@.type=="Ready")].status}' 2>/dev/null
}
ready_is() { test "$(pod_ready "$1")" = "$2"; }

# placement <pod>: the body of the pod's ergon-cpus --ready-addr endpoint,
# then its HTTP code as the last word. Fetched on the node, so it reaches the
# pod IP the way the kubelet's probe does and runs nothing inside the pod.
placement() {
    local ip
    ip=$(kube get pod "$1" -n "$NS" -o jsonpath='{.status.podIP}' 2>/dev/null)
    node_exec curl -s -m 2 -w ' %{http_code}' "http://$ip:8086/placement" 2>/dev/null || echo "unreachable 000"
}

logged_since() { # logged_since <pod> <since RFC3339> <pattern>
    local logs
    logs=$(kube logs "$1" -n "$NS" --since-time="$2" --tail=-1 2>/dev/null) || return 1
    grep -q -- "$3" <<<"$logs"
}

ts_ns() { node_exec date -u -d "$1" +%s%N; } # RFC3339 -> ns since the epoch (GNU date on the node)

# ---------------------------------------------------------------- checks

step_failed=0

# must: run a command that has to work. On failure record it and return 1 so
# the step can stop with `|| return 1`.
must() {
    if "$@"; then return 0; fi
    say "  FAIL: $*"
    step_failed=1
    return 1
}

# check: assert something. Records a failure and keeps going.
check() {
    local desc=$1
    shift
    if "$@"; then
        say "  ok:   $desc"
    else
        say "  FAIL: $desc"
        step_failed=1
    fi
}

# ---------------------------------------------------------------- teardown

pre_images=""
pre_containers=""
pre_volumes=""

cleanup() {
    local rc=$?
    set +e
    say ""
    say "########## cleanup ##########"
    say "deleting everything this run created (script exit rc=$rc)..."

    restore_hugepages

    if docker volume inspect "$TOOLS_VOL" >/dev/null 2>&1; then
        kind delete cluster --name "$CLUSTER" >/dev/null 2>&1
        kind delete cluster --name "$CLUSTER" >/dev/null 2>&1
    fi
    docker rm -f "$NODE" >/dev/null 2>&1

    local c
    while read -r c; do
        [[ -z "$c" ]] && continue
        if ! grep -qxF "$c" <<<"$pre_containers"; then
            case "$c" in
            "ergon-nri-kind-$$" | ergon-nri-check-e2e | ergon-nri-kindbuild | "$CLUSTER" | "$NODE")
                say "  rm container $c"
                docker rm -f "$c" >/dev/null 2>&1
                ;;
            esac
        fi
    done < <(docker ps -a --format '{{.Names}}')

    local v
    while read -r v; do
        [[ -z "$v" ]] && continue
        # Only this run's volumes: the kind tools volume always, the Go
        # module cache when this run created it. Any other volume, new or
        # not, belongs to another job on the same Docker.
        if [[ "$v" == "$TOOLS_VOL" ]] || { [[ "$v" == "$GOMOD_VOL" ]] && ! grep -qxF "$v" <<<"$pre_volumes"; }; then
            say "  rm volume $v"
            docker volume rm -f "$v" >/dev/null 2>&1
        fi
    done < <(docker volume ls --format '{{.Name}}')

    local img
    while read -r img; do
        [[ -z "$img" || "$img" == "<none>:<none>" ]] && continue
        # Only the two images this run builds. Never "anything new since the
        # start" or a name pattern: another job building on the same Docker
        # meanwhile (e.g. a cloud lab's ergon-nri/* images) owns its images.
        if [[ "$img" == "$PLUGIN_IMAGE" || "$img" == "$TEST_IMAGE" ]]; then
            say "  rmi $img"
            docker rmi -f "$img" >/dev/null 2>&1
        fi
    done < <(docker images --format '{{.Repository}}:{{.Tag}}')

    # The directory step 0 made with mktemp, nothing else.
    if [[ -n "$GEN" && "$GEN" == /tmp/ergon-nri-e2e.* && -d "$GEN" ]]; then
        say "  rm dir $GEN"
        rm -r "$GEN"
    fi

    say ""
    say "=== what is left ==="
    say "--- kind clusters ---"
    if docker volume inspect "$TOOLS_VOL" >/dev/null 2>&1; then
        kind get clusters 2>/dev/null || echo "(none)"
    else
        echo "(kind tools volume gone)"
    fi
    say "--- docker ps -a ---"
    docker ps -a --format '{{.Names}}\t{{.Image}}\t{{.Status}}'
    say "--- docker images ---"
    docker images --format '{{.Repository}}:{{.Tag}}\t{{.Size}}'
    say "--- docker volume ls ---"
    docker volume ls --format '{{.Name}}'
    say ""
    say "--- pre-run snapshot (kept) ---"
    say "images:"
    printf '%s\n' "$pre_images" | sed '/^$/d' | sed 's/^/  /'
    say "containers:"
    printf '%s\n' "$pre_containers" | sed '/^$/d' | sed 's/^/  /'
    say "volumes:"
    printf '%s\n' "$pre_volumes" | sed '/^$/d' | sed 's/^/  /'
    exit $rc
}
trap cleanup EXIT
trap 'exit 130' INT TERM # through cleanup, never as a pass

# ---------------------------------------------------------------- diagnostics

# diag <step>: what the node and every test pod look like, printed when a step
# fails: the thread siblings of every CPU, the kubelet's CPU manager state, each
# pod's cpuset and ergon env, any refusal text, and the plugin's recent log.
diag() {
    local p out
    say "---- diag after step $1 ----"
    say "thread siblings per CPU:"
    node_exec sh -c 'for c in /sys/devices/system/cpu/cpu[0-9]*; do echo "${c##*/}: $(cat "$c/topology/thread_siblings_list")"; done' 2>&1 | sed 's/^/  /' || true
    say "kubelet cpu_manager_state:"
    node_exec cat /var/lib/kubelet/cpu_manager_state 2>&1 | sed 's/^/  /' || true
    kube get pods -n "$NS" -o wide 2>&1 | sed 's/^/  /' || true
    for p in $(kube get pods -n "$NS" -o jsonpath='{.items[*].metadata.name}' 2>/dev/null); do
        say "  pod $p: phase=$(pod_phase "$p" "$NS") cpu=$(kube get pod "$p" -n "$NS" -o jsonpath='{.spec.containers[0].resources.requests.cpu}' 2>/dev/null)"
        kube get pod "$p" -n "$NS" -o jsonpath='{.status.containerStatuses[0].state.waiting.message}' 2>/dev/null | sed 's/^/    waiting: /' || true
        out=$(probe "$p" 2>/dev/null) || continue
        say "    cpuset.cpus.effective=$(printf '%s\n' "$out" | kv cpuset.cpus.effective) E=$(printf '%s\n' "$out" | kv ERGON_ISOLATED_CPUS) S=$(printf '%s\n' "$out" | kv ERGON_SHARED_CPUS) cores=$(printf '%s\n' "$out" | kv ERGON_ISOLATED_CORES)"
    done
    say "plugin log (last 80 lines):"
    plugin_logs | tail -80 | sed 's/^/  | /' || true
    say "---- end diag ----"
}

# ---------------------------------------------------------------- results

results=()
fails=0

run_step() {
    local n=$1 name=$2 rc=0
    shift 2
    say ""
    say "########## step $n: $name ##########"
    set +e
    "$@"
    rc=$?
    set -e
    if (( rc == 0 )); then
        results+=("step $n: PASS  $name")
        say "step $n: PASS"
    else
        results+=("step $n: FAIL  $name")
        say "step $n: FAIL"
        fails=$((fails + 1))
        diag "$n" || true
    fi
}

# ================================================================ steps

# daemon_siblings <cpu>: the thread_siblings_list of a CPU as the Docker daemon's kernel sees it.
daemon_siblings() {
    docker run --rm --entrypoint cat "$KIND_RUN_IMAGE" "/sys/devices/system/cpu/cpu$1/topology/thread_siblings_list" 2>/dev/null | tr -d '\r\n'
}

# write_generated: fill GEN with the kind config and the manifests for this
# host's topology (see TPC above). Needs TPC and RESERVED.
write_generated() {
    local f line
    mkdir -p "$GEN/manifests"
    cp "$MANIFESTS"/* "$GEN/manifests/"
    if (( TPC == 1 )); then
        cp "$E2E/kind.yaml" "$GEN/kind.yaml"
    else
        while IFS= read -r line; do
            case $line in
            *"reservedSystemCPUs:"*) printf '        reservedSystemCPUs: "%s"\n' "$RESERVED" ;;
            *"cpuManagerPolicy: static"*) printf '%s\n        cpuManagerPolicyOptions:\n          full-pcpus-only: "true"\n' "$line" ;;
            *) printf '%s\n' "$line" ;;
            esac
        done <"$E2E/kind.yaml" >"$GEN/kind.yaml"
        for f in "$GEN"/manifests/*; do
            sed -i.orig "s/cpu: \"1\"\$/cpu: \"$TPC\"/" "$f"
            rm -f "$f.orig"
        done
    fi
    MANIFESTS="$GEN/manifests"
}

step_preflight() {
    step_failed=0
    local ncpu sib0 sib1
    ncpu=$(docker info --format '{{.NCPU}}' 2>/dev/null || echo 0)
    say "docker daemon CPUs: $ncpu"
    check "at least 8 CPUs in the Docker daemon" test "$ncpu" -ge 8
    docker version --format 'docker server {{.Server.Version}}' || step_failed=1

    sib0=$(daemon_siblings 0)
    sib1=$(daemon_siblings 1)
    TPC=$(printf '%s\n' "${sib0:-0}" | cpus_of | wc -l | tr -d ' ')
    say "threads per core: $TPC (cpu0 siblings: ${sib0:-unreadable}, cpu1 siblings: ${sib1:-unreadable})"
    check "1 or 2 threads per core (the pod sizes below are written for those)" test "$TPC" -le 2
    if (( TPC > 1 )); then
        RESERVED=$(printf '%s,%s\n' "$sib0" "${sib1:-1}" | cpus_of | uniq | paste -sd, -)
        say "SMT: the kubelet reserves whole cores ($RESERVED), allocates whole cores only, and one-CPU pods ask for $TPC"
        check "at least 12 CPUs in the Docker daemon on SMT (4 reserved, 8 for pods)" test "$ncpu" -ge 12
    fi
    GEN=$(mktemp -d /tmp/ergon-nri-e2e.XXXXXX) || return 1
    write_generated || return 1
    return $step_failed
}

step1_build_load() {
    step_failed=0
    say "== unit tests, vet, gofmt, static build =="
    # --cap-add=SYS_NICE: SetTimerSlack writes another task's
    # /proc/PID/timerslack_ns, which the kernel refuses without CAP_SYS_NICE.
    # The OCI hook has the capability; the tests run where the write can work.
    # The admission policy the unit tests read lives in the sibling
    # nri-latency-pods module, mounted where scripts/check.sh mounts it.
    must docker run --rm --name "ergon-nri-check-e2e" --cap-add=SYS_NICE \
        -v "$ROOT":/src -v "$ROOT/../nri-latency-pods/admission":/admission:ro -w /src \
        -v "$GOMOD_VOL":/go/pkg/mod \
        "$GO_IMAGE" bash scripts/check.sh --local || return 1

    say "== build images =="
    must docker build -t "$PLUGIN_IMAGE" "$ROOT" || return 1
    must docker build -f "$E2E/Dockerfile" -t "$TEST_IMAGE" "$ROOT" || return 1
    say "plugin image size: $(docker image inspect "$PLUGIN_IMAGE" --format '{{.Size}}') bytes"
    say "test image size:   $(docker image inspect "$TEST_IMAGE" --format '{{.Size}}') bytes"

    say "== build kind $KIND_VERSION =="
    must docker volume create "$TOOLS_VOL" || return 1
    must docker run --rm --name "ergon-nri-kindbuild" \
        -v "$TOOLS_VOL":/out \
        -v "$GOMOD_VOL":/go/pkg/mod \
        "$GO_IMAGE" bash -c "CGO_ENABLED=0 GOBIN=/out go install sigs.k8s.io/kind@$KIND_VERSION" || return 1

    say "== kind create cluster =="
    must kind create cluster \
        --name "$CLUSTER" \
        --config /gen/kind.yaml \
        --wait 180s || return 1

    say "== kind load images =="
    must kind load docker-image "$PLUGIN_IMAGE" "$TEST_IMAGE" --name "$CLUSTER" || return 1

    say "== node =="
    node_exec uname -r || step_failed=1
    node_exec containerd --version || step_failed=1
    node_exec runc --version || step_failed=1
    kube get nodes -o wide || step_failed=1
    return $step_failed
}

step2_deploy() {
    step_failed=0
    must docker cp "$ROOT/deploy/namespace.yaml" "$NODE:/root/namespace.yaml" || return 1
    must docker cp "$ROOT/deploy/daemonset.yaml" "$NODE:/root/daemonset.yaml" || return 1
    must docker cp "$MANIFESTS/configmap-e2e.yaml" "$NODE:/root/configmap.yaml" || return 1
    must docker cp "$MANIFESTS/ns.yaml" "$NODE:/root/ns.yaml" || return 1

    must kube label node "$NODE" ergon.io/shared-cpus=true --overwrite || return 1
    must kube apply -f /root/namespace.yaml || return 1
    must kube apply -f /root/ns.yaml || return 1
    must kube apply -f /root/configmap.yaml || return 1
    must kube apply -f /root/daemonset.yaml || return 1

    must wait_for 120 "DaemonSet pod Ready" \
        bash -c "docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf -n ergon-system get pods -l app=ergon-shared-cpus -o jsonpath='{.items[0].status.containerStatuses[0].ready}' | grep -q true" || return 1

    say "== plugin pod =="
    kube get pods -n ergon-system -o wide
    check "plugin container is ready" bash -c \
        "docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf -n ergon-system get pods -l app=ergon-shared-cpus -o jsonpath='{.items[0].status.containerStatuses[0].ready}' | grep -q true"

    say "== containerd NRI config =="
    local dump
    dump=$(node_exec containerd config dump) || return 1
    printf '%s\n' "$dump" | awk '/io.containerd.nri.v1.nri/,/^$/' | head -20 | sed 's/^/  | /'
    check "containerd NRI is enabled" bash -c "grep -q 'disable = false' <<<\"$dump\""
    check "containerd default_validator section present" bash -c "grep -q 'default_validator' <<<\"$dump\""
    return $step_failed
}

step3_allocatable() {
    step_failed=0
    # The device plugin can be registered while the kubelet has not yet
    # published the new extended resource on the node. Poll.
    wait_allocatable 4000 60 "allocatable = 4000 (sharedCpus 2 x oversubscription 2 x 1000)"
    return $step_failed
}

step4_pod_a() {
    step_failed=0
    must docker cp "$MANIFESTS/pod-a.yaml" "$NODE:/root/pod-a.yaml" || return 1
    must kube apply -f /root/pod-a.yaml || return 1
    must wait_phase a "$NS" Running 90 || return 1
    sleep 1

    local out
    must wait_for 30 "pod A Ready" ready_is a True || return 1
    out=$(placement a)
    say "  placement endpoint: $out"
    check "pod A is Ready: ergon-cpus --ready-addr answers 200 placement verified" \
        bash -c '[[ $1 == "placement verified"*" 200" ]]' _ "$out"

    out=$(probe a) || { say "  FAIL: pin-test probe did not run"; return 1; }
    printf '%s\n' "$out" | sed 's/^/  | /'
    printf '%s\n' "$out" >/tmp/ergon-nri-probe-a.txt

    local iso shared milli helper ois osh cores eff qmax
    iso=$(printf '%s\n' "$out" | kv ERGON_ISOLATED_CPUS)
    shared=$(printf '%s\n' "$out" | kv ERGON_SHARED_CPUS)
    cores=$(printf '%s\n' "$out" | kv ERGON_ISOLATED_CORES)
    milli=$(printf '%s\n' "$out" | kv ERGON_SHARED_MILLICPUS)
    helper=$(printf '%s\n' "$out" | kv ERGON_HELPER_CPUS)
    ois=$(printf '%s\n' "$out" | kv OPENSHIFT_ISOLATED_CPUS)
    osh=$(printf '%s\n' "$out" | kv OPENSHIFT_SHARED_CPUS)
    eff=$(printf '%s\n' "$out" | kv cpuset.cpus.effective)
    qmax=$(printf '%s\n' "$out" | kv cpu.max)
    say "  E=$iso  S=$shared  cores=$cores  M=$milli  eff=$eff"

    printf '%s\n' "$iso" >/tmp/e.txt
    printf '%s\n' "$shared" >/tmp/s.txt
    printf '%s\n' "$eff" >/tmp/eff.txt
    cat /tmp/e.txt /tmp/s.txt | cpus_of >/tmp/eu.txt

    check "cpuset.cpus.effective == E union S" \
        cmp -s <(cpus_of </tmp/eff.txt) /tmp/eu.txt
    check "|E| = 2 (cpu: 2)" test "$(cpus_of </tmp/e.txt | wc -l)" -eq 2
    check "|S| = 1 (250 millicpus)" test "$(cpus_of </tmp/s.txt | wc -l)" -eq 1
    check "E and S are disjoint" \
        test "$(comm -12 <(cpus_of </tmp/e.txt) <(cpus_of </tmp/s.txt) | wc -l)" -eq 0

    check "ERGON_SHARED_MILLICPUS = 250" test "$milli" = "250"
    check "ERGON_HELPER_CPUS = ERGON_SHARED_CPUS" test "$helper" = "$shared"
    check "OPENSHIFT_ISOLATED_CPUS is E as a cpulist" \
        cmp -s <(printf '%s\n' "$ois" | cpus_of) <(cpus_of </tmp/e.txt)
    check "OPENSHIFT_SHARED_CPUS is S as a cpulist" \
        cmp -s <(printf '%s\n' "$osh" | cpus_of) <(cpus_of </tmp/s.txt)
    check "ERGON_ISOLATED_CPUS is a comma list (no ranges)" bash -c "! grep -q -- '-' <<<\"$iso\""
    check "ERGON_SHARED_CPUS is a comma list (no ranges)" bash -c "! grep -q -- '-' <<<\"$shared\""

    printf '%s\n' "$cores" >/tmp/cores.txt
    tr ';' '\n' </tmp/cores.txt | tr ',' '\n' | cpus_of >/tmp/core-cpus.txt
    check "ERGON_ISOLATED_CORES groups partition E" \
        cmp -s /tmp/core-cpus.txt <(cpus_of </tmp/e.txt)

    local g ok=1 first sibs
    while IFS= read -r g; do
        [[ -z "$g" ]] && continue
        first=$(printf '%s\n' "$g" | cpus_of | head -1)
        sibs=$(kube exec a -n "$NS" -- cat "/sys/devices/system/cpu/cpu${first}/topology/thread_siblings_list" | tr -d '\r\n') || { ok=0; continue; }
        if ! cmp -s <(printf '%s\n' "$g" | cpus_of) \
            <(printf '%s\n' "$sibs" | cpus_of | comm -12 - <(cpus_of </tmp/e.txt)); then
            say "  FAIL: core group $g is not the sysfs siblings of cpu $first ($sibs) intersected with E"
            ok=0
        else
            say "  ok:   core group $g matches sysfs siblings of cpu $first ($sibs)"
        fi
    done < <(tr ';' '\n' </tmp/cores.txt)
    [[ $ok -eq 1 ]] || step_failed=1

    check "cpu.max = max 100000 (no CFS quota)" test "$qmax" = "max 100000"

    # The ready child must run on S only, whatever --affinity says: it has to
    # keep answering while the exclusive CPUs are busy, and it must not
    # compete with the hot thread. Found by argv in /proc (the image has sh
    # and grep, no ps); the [r] keeps this script's own argv from matching.
    local rmask
    rmask=$(kube exec a -n "$NS" -- sh -c 'for p in /proc/[0-9]*; do
        if tr "\0" " " <"$p/cmdline" 2>/dev/null | grep -q "ergon-cpus ready --add[r]"; then
            sed -n "s/^Cpus_allowed_list:[[:space:]]*//p" "$p/status"; break
        fi; done' | tr -d '\r')
    say "  ergon-cpus ready child Cpus_allowed_list: ${rmask:-not found}"
    check "the ergon-cpus ready child's Cpus_allowed_list == S" \
        cmp -s <(printf '%s\n' "$rmask" | cpus_of) <(cpus_of </tmp/s.txt)
    return $step_failed
}

step5_hook_effect() {
    step_failed=0
    need_layout || return 1
    must wait_for 30 "hold startup lines" \
        bash -c "docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf logs a -n $NS --tail=-1 | grep -q '^hotchild.affinity='" || return 1
    local logs init pthread samples s
    logs=$(kube logs a -n "$NS" --tail=-1) || return 1
    printf '%s\n' "$logs" | sed 's/^/  | /'
    init=$(printf '%s\n' "$logs" | awk -F= '/^init\.affinity=/{print $2; exit}')
    pthread=$(printf '%s\n' "$logs" | awk -F= '/^pthread\.affinity=/{print $2; exit}')
    samples=$(printf '%s\n' "$logs" | awk '/^samples=/{print; exit}')
    s=$(cpus_of </tmp/s.txt | paste -sd, -)
    say "  S=$s  init.affinity=$init  pthread.affinity=$pthread  $samples"
    check "PID 1 affinity = S ($s)" test "$init" = "$s"
    check "new pthread affinity = S" test "$pthread" = "$s"
    check "1000 sched_getcpu() samples all on S" bash -c "grep -q 'off_shared=0' <<<\"$samples\""

    local helper_aff hotchild e0
    helper_aff=$(printf '%s\n' "$logs" | awk -F= '/^helper.affinity=/{print $2; exit}')
    hotchild=$(printf '%s\n' "$logs" | awk -F= '/^hotchild.affinity=/{print $2; exit}')
    e0=$(cpus_of </tmp/e.txt | sed -n 1p)
    say "  helper.affinity=$helper_aff  hotchild.affinity=$hotchild  hot=$e0"
    check "helper created before the hot pin keeps S" test "$helper_aff" = "$s"
    check "helper created by the pinned hot thread inherits the hot mask" test "$hotchild" = "$e0"

    local tself tpthread
    tself=$(printf '%s\n' "$logs" | awk -F= '/^timerslack\.self=/{print $2; exit}')
    tpthread=$(printf '%s\n' "$logs" | awk -F= '/^timerslack\.pthread=/{print $2; exit}')
    say "  timerslack.self=$tself  timerslack.pthread=$tpthread"
    check "timer slack = 1 ns on PID 1" test "$tself" = "1"
    check "timer slack = 1 ns on a new pthread (inherited)" test "$tpthread" = "1"
    return $step_failed
}

step6_pin_by_index() {
    step_failed=0
    need_layout || return 1
    local e0 e1 out
    e0=$(cpus_of </tmp/e.txt | sed -n 1p)
    e1=$(cpus_of </tmp/e.txt | sed -n 2p)
    say "  E[0]=$e0 E[1]=$e1"

    out=$(kube exec a -n "$NS" -- pin-test sample 0 2) || return 1
    say "  | $out"
    check "isolated:0 held 2 s on cpu $e0" bash -c "grep -q 'cpu=$e0' <<<\"$out\" && grep -q 'bad=0' <<<\"$out\""

    out=$(kube exec a -n "$NS" -- pin-test sample 1 2) || return 1
    say "  | $out"
    check "isolated:1 held 2 s on cpu $e1" bash -c "grep -q 'cpu=$e1' <<<\"$out\" && grep -q 'bad=0' <<<\"$out\""

    out=$(kube exec a -n "$NS" -- pin) || return 1
    printf '%s\n' "$out" | sed 's/^/  | pin: /'
    check "examples/pin.c pins index 0 to cpu $e0" bash -c "grep -q 'isolated index 0 = cpu $e0' <<<\"$out\""
    check "examples/pin.c pins index 1 to cpu $e1" bash -c "grep -q 'isolated index 1 = cpu $e1' <<<\"$out\""

    out=$(kube exec a -n "$NS" -- pin-rs) || return 1
    printf '%s\n' "$out" | sed 's/^/  | pin-rs: /'
    check "examples/pin.rs pins index 0 to cpu $e0" bash -c "grep -q 'isolated index 0 = cpu $e0' <<<\"$out\""
    check "examples/pin.rs pins index 1 to cpu $e1" bash -c "grep -q 'isolated index 1 = cpu $e1' <<<\"$out\""
    return $step_failed
}

step7_ergon_cpus() {
    step_failed=0
    need_layout || return 1
    local e0 e1 s0 out rc
    e0=$(cpus_of </tmp/e.txt | sed -n 1p)
    e1=$(cpus_of </tmp/e.txt | sed -n 2p)
    s0=$(cpus_of </tmp/s.txt | sed -n 1p)

    out=$(kube exec a -n "$NS" -- ergon-cpus \
        --env AERON_RECEIVER_CPU_AFFINITY=isolated:0 \
        --env AERON_SENDER_CPU_AFFINITY=isolated:1 \
        --env AERON_CONDUCTOR_CPU_AFFINITY=shared:0 \
        -- sh -c 'echo RECV=$AERON_RECEIVER_CPU_AFFINITY SEND=$AERON_SENDER_CPU_AFFINITY COND=$AERON_CONDUCTOR_CPU_AFFINITY') || return 1
    say "  | $out"
    check "Aeron vars become real CPUs RECV=$e0 SEND=$e1 COND=$s0" \
        bash -c "grep -q 'RECV=$e0 SEND=$e1 COND=$s0' <<<\"$out\""

    rc=0
    out=$(kube exec a -n "$NS" -- ergon-cpus --env AERON_RECEIVER_CPU_AFFINITY=isolated:2 -- true 2>&1) || rc=$?
    say "  | isolated:2 -> rc=$rc  $out"
    check "isolated:2 exits 1" test "$rc" -eq 1
    check "isolated:2 says out of range" bash -c "grep -q 'out of range' <<<\"$out\""

    rc=0
    out=$(kube exec a -n "$NS" -- ergon-cpus --env AERON_RECEIVER_CPU_AFFINITY=bad:0 -- true 2>&1) || rc=$?
    say "  | bad:0 -> rc=$rc  $out"
    check "bad:0 exits 1" test "$rc" -eq 1
    check "bad:0 says unknown spec kind" bash -c "grep -q 'unknown spec kind' <<<\"$out\""

    rc=0
    out=$(kube exec a -n "$NS" -- sh -c 'AERON_THREAD_AFFINITY_USE_CPUSET_OFFSETS=true ergon-cpus --env AERON_RECEIVER_CPU_AFFINITY=isolated:0 -- true' 2>&1) || rc=$?
    say "  | AERON_THREAD_AFFINITY_USE_CPUSET_OFFSETS=true -> rc=$rc  $out"
    check "cpuset-offsets mode exits 1" test "$rc" -eq 1
    check "cpuset-offsets mode names the variable" \
        bash -c "grep -q 'AERON_THREAD_AFFINITY_USE_CPUSET_OFFSETS' <<<\"$out\""
    return $step_failed
}

step8_kubelet_restart() {
    step_failed=0
    need_layout || return 1
    local before after out eff
    before=$(plugin_logs | grep -c 'ergon-e2e/a' || true)
    restart_kubelet
    say "waiting 30 s for the kubelet to re-write cpusets..."
    sleep 30
    must wait_for 60 "node Ready after kubelet restart" \
        bash -c "docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf get node $NODE -o jsonpath='{.status.conditions[?(@.type==\"Ready\")].status}' | grep -q True" || return 1

    after=$(plugin_logs | grep -c 'ergon-e2e/a' || true)
    say "  log lines naming ergon-e2e/a: $before -> $after"
    check "plugin logged an update for A" test "$after" -gt "$before"
    plugin_logs | grep 'ergon-e2e/a' | tail -3 | sed 's/^/  | /'

    out=$(probe a) || true
    eff=$(printf '%s\n' "$out" | kv cpuset.cpus.effective)
    say "  cpuset.cpus.effective after restart = $eff"
    check "cpuset still E union S" cmp -s <(printf '%s\n' "$eff" | cpus_of) /tmp/eu.txt

    # A kubelet restart resets its probe results, so Ready alone could flip
    # for that reason. The probe's own log says whether placement broke.
    must wait_for 60 "pod A Ready after the restart" ready_is a True || true
    out=$(placement a)
    check "placement still 200 with the plugin up" bash -c '[[ $1 == *" 200" ]]' _ "$out"
    check "the probe never saw placement broken" bash -c \
        "! docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf logs a -n $NS --tail=-1 | grep -q 'placement broken'"

    check "no VIOLATION lines so far" bash -c \
        "! docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf logs a -n $NS --tail=-1 | grep -q VIOLATION"
    return $step_failed
}

step9_plugin_down() {
    step_failed=0
    need_layout || return 1
    # Demonstrated limitation, not a passing isolation claim. While the
    # plugin is down the kubelet rewrites the cpuset to the exclusive CPUs
    # and helpers run there. Recovery does not prove the contract held
    # during the outage. required-plugins protects creation, not a pod that
    # is already running. What a running pod gets is detection: its
    # ergon-cpus --ready-addr probe fails and the pod leaves Ready.
    must set_plugin_selector off || return 1
    say "DaemonSet parked; waiting for the plugin pod to go away"
    must wait_for 60 "plugin pod gone" plugin_gone || return 1

    restart_kubelet
    say "waiting 30 s for the kubelet to re-write cpusets without the plugin..."
    sleep 30

    local out eff logs
    out=$(probe a) || true
    eff=$(printf '%s\n' "$out" | kv cpuset.cpus.effective)
    say "  cpuset.cpus.effective while down = $eff"
    check "cpuset shrank to E" cmp -s <(printf '%s\n' "$eff" | cpus_of) <(cpus_of </tmp/e.txt)

    logs=$(kube logs a -n "$NS" --tail=-1 || true)
    check "helper reported violations (the documented harm)" \
        bash -c "grep -q 'VIOLATION helper' <<<\"$logs\""
    check "hot thread did not move" \
        bash -c "! grep -q 'VIOLATION hot' <<<\"$logs\""
    say "  VIOLATION lines so far: $(printf '%s\n' "$logs" | grep -c VIOLATION || true)"
    printf '%s\n' "$logs" | grep VIOLATION | head -3 | sed 's/^/  | /'

    local pl
    pl=$(placement a)
    say "  placement endpoint: $pl"
    check "placement endpoint is 503 while the shared CPU is missing" bash -c '[[ $1 == *" 503" ]]' _ "$pl"
    check "it names the missing shared CPU" bash -c '[[ $1 == *"ERGON_SHARED_CPUS is "*", which is not in "* ]]' _ "$pl"
    must wait_for 30 "pod A NotReady" ready_is a False || true
    check "pod A is NotReady" ready_is a False
    check "the probe logged placement broken" bash -c \
        "docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf logs a -n $NS --tail=-1 | grep -q 'ergon-cpus ready: placement broken'"

    must docker cp "$MANIFESTS/pod-b.yaml" "$NODE:/root/pod-b.yaml" || return 1
    must docker cp "$MANIFESTS/pod-c.yaml" "$NODE:/root/pod-c.yaml" || return 1
    must docker cp "$MANIFESTS/pod-d.yaml" "$NODE:/root/pod-d.yaml" || return 1
    kube apply -f /root/pod-b.yaml >/dev/null || true
    kube apply -f /root/pod-c.yaml >/dev/null || true
    kube apply -f /root/pod-d.yaml >/dev/null || true
    # After two kubelet restarts these take a while to settle. Wait for the
    # state instead of sleeping: B is refused by containerd's default
    # validator, C is plain and must start.
    must wait_for 90 "pod B is CreateContainerError" \
        bash -c "test \"\$(docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf get pod b -n $NS -o jsonpath='{.status.containerStatuses[0].state.waiting.reason}' 2>/dev/null)\" = CreateContainerError" || return 1
    must wait_phase c "$NS" Running 90 || return 1

    local breason bmsg
    breason=$(kube get pod b -n "$NS" -o jsonpath='{.status.containerStatuses[0].state.waiting.reason}' 2>/dev/null || echo Missing)
    bmsg=$(kube get pod b -n "$NS" -o jsonpath='{.status.containerStatuses[0].state.waiting.message}' 2>/dev/null || true)
    say "  pod B: reason=$breason"
    say "    message: $bmsg"
    check "pod B is CreateContainerError" test "$breason" = "CreateContainerError"
    check "pod B message names the missing plugin" bash -c "grep -qi 'ergon-shared-cpus' <<<\"$bmsg\""

    say "  pod C: phase=$(pod_phase c "$NS")"
    check "pod C (plain) starts" test "$(pod_phase c "$NS")" = "Running"

    say "  pod D (asks the resource): phase=$(pod_phase d "$NS")"
    kube describe pod d -n "$NS" 2>/dev/null | tail -15 | sed 's/^/  | /'
    kube get events -n "$NS" --field-selector involvedObject.name=d 2>/dev/null | tail -8 | sed 's/^/  | /' || true
    check "pod D is not Running (the resource cannot allocate)" \
        bash -c "! test \"\$(docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf get pod d -n $NS -o jsonpath='{.status.phase}' 2>/dev/null)\" = Running"
    check "pod D event says Insufficient ergon.io/shared-millicpus" \
        bash -c "docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf get events -n $NS --field-selector involvedObject.name=d 2>/dev/null | grep -qi 'Insufficient ergon.io/shared-millicpus'"

    # Forge pods: a pod author can write env and the opt-in annotation. They
    # must never make the plugin widen a cpuset onto another pod's exclusive
    # CPUs. Created here, while the plugin is down, and checked in step 10.
    local e0
    e0=$(cpus_of </tmp/e.txt | sed -n 1p)
    say "  forging pods that claim pod A's exclusive CPU $e0"
    must sed "s/@@E0@@/$e0/g" "$MANIFESTS/forge-env.yaml.tmpl" >"$GEN/forge-env.yaml" || return 1
    must sed "s/@@E0@@/$e0/g" "$MANIFESTS/forge-annotation.yaml.tmpl" >"$GEN/forge-annotation.yaml" || return 1
    must docker cp "$GEN/forge-env.yaml" "$NODE:/root/forge-env.yaml" || return 1
    must docker cp "$GEN/forge-annotation.yaml" "$NODE:/root/forge-annotation.yaml" || return 1
    kube apply -f /root/forge-env.yaml >/dev/null || true
    kube apply -f /root/forge-annotation.yaml >/dev/null || true
    must wait_phase forge-env "$NS" Running 90 || return 1
    must wait_phase forge-annotation "$NS" Running 90 || return 1
    say "  forge pods: phase=$(pod_phase forge-env "$NS") / $(pod_phase forge-annotation "$NS") (plain Guaranteed pods; each took one exclusive CPU)"
    return $step_failed
}

step10_plugin_back() {
    step_failed=0
    need_layout || return 1
    must set_plugin_selector true || return 1
    say "DaemonSet restored; waiting for the plugin"
    must wait_for 120 "plugin pod Ready" plugin_ready || return 1
    sleep 8

    local out eff logs v1 v2
    out=$(probe a) || true
    eff=$(printf '%s\n' "$out" | kv cpuset.cpus.effective)
    say "  cpuset.cpus.effective after restore = $eff"
    check "Synchronize re-widened A to E union S" cmp -s <(printf '%s\n' "$eff" | cpus_of) /tmp/eu.txt

    # Readiness resumes only after placement is verified: the probe's first
    # "verified" line after it broke comes after the plugin's re-widen.
    must wait_for 60 "pod A Ready again" ready_is a True || true
    check "pod A is Ready again" ready_is a True
    local t_rw t_ok
    t_rw=$(kube logs -n ergon-system -l app=ergon-shared-cpus --tail=-1 --timestamps 2>/dev/null |
        grep 'sync: re-widen' | grep 'ergon-e2e/a' | tail -1 | awk '{print $1}')
    t_ok=$(kube logs a -n "$NS" --tail=-1 --timestamps 2>/dev/null |
        awk '/placement broken/{b=1} b && /placement verified/{print $1; exit}')
    say "  plugin re-widen at $t_rw; probe verified at $t_ok"
    check "the probe verified placement only after the re-widen" \
        test -n "$t_rw" -a -n "$t_ok" -a "$(ts_ns "${t_ok:-0}")" -ge "$(ts_ns "${t_rw:-0}")"

    logs=$(kube logs a -n "$NS" --tail=-1 || true)
    # Piped, not passed to bash -c: a slow host's helper log outgrows ARG_MAX.
    check "hot thread never moved" bash -c "! grep -q 'VIOLATION hot'" <<<"$logs"
    v1=$(printf '%s\n' "$logs" | grep -c VIOLATION || true)
    sleep 3
    logs=$(kube logs a -n "$NS" --tail=-1 || true)
    v2=$(printf '%s\n' "$logs" | grep -c VIOLATION || true)
    say "  VIOLATION count after restore: $v1 -> $v2"
    check "helper is back on S (no new violations)" test "$v2" -eq "$v1"

    must wait_phase b "$NS" Running 90 || return 1
    check "pod B starts once the plugin is back" test "$(pod_phase b "$NS")" = "Running"

    # The forge pods from step 9 claimed pod A's exclusive CPU through env (and
    # one of them through the opt-in annotation too). Synchronize must not have
    # widened either of them: the union only ever adds CPUs from sharedCpus.
    local e0
    e0=$(cpus_of </tmp/e.txt | sed -n 1p)
    for f in forge-env forge-annotation; do
        eff=$(probe "$f" | kv cpuset.cpus.effective)
        say "  $f: cpuset.cpus.effective=$eff (claimed $e0)"
        # cpus_of is a shell function, so these must not go through `bash -c`
        # (a subshell cannot see it and the check would pass without testing).
        check "$f keeps only its own exclusive CPUs ($TPC)" \
            test "$(printf '%s\n' "$eff" | cpus_of | wc -l)" -eq "$TPC"
        check "$f was not widened onto pod A's CPU $e0" \
            test "$(printf '%s\n' "$eff" | cpus_of | grep -cx "$e0")" -eq 0
        check "$f holds no shared CPU" \
            test "$(printf '%s\n' "$eff" | cpus_of | grep -cxE '0|1')" -eq 0
    done
    plugin_logs | grep -iE 'forge|not re-widen|unhandled|outside sharedCpus' | tail -6 | sed 's/^/  | /' || true

    plugin_logs | grep -E 'sync|update' | tail -5 | sed 's/^/  | /'
    return $step_failed
}

step11_balance() {
    step_failed=0
    need_layout || return 1
    # Only A may hold shared CPUs here. D asked for 250 millicpus while the
    # plugin was down and took a shared CPU when it came back; drop it and C,
    # and the forge pods from step 9 (each holds one exclusive CPU).
    drop_pods c d forge-env forge-annotation
    must docker cp "$MANIFESTS/balance-e.yaml" "$NODE:/root/e.yaml" || return 1
    must docker cp "$MANIFESTS/balance-f.yaml" "$NODE:/root/f.yaml" || return 1
    must kube apply -f /root/e.yaml || return 1
    must kube apply -f /root/f.yaml || return 1
    must wait_phase e "$NS" Running 90 || return 1
    must wait_phase f "$NS" Running 90 || return 1
    sleep 1

    local se sf
    se=$(probe e | kv ERGON_SHARED_CPUS)
    sf=$(probe f | kv ERGON_SHARED_CPUS)
    say "  A holds S=$(cpus_of </tmp/s.txt | paste -sd, -); E -> S=$se; F -> S=$sf"
    # The plugin balances over sharedCpus: each pod gets exactly one shared
    # CPU, both from sharedCpus, and the two land on different ones (the
    # less-loaded CPU is chosen first). Which pod gets which CPU is the
    # container create order, which is not the plugin's to fix.
    check "E got exactly one shared CPU" test "$(printf '%s\n' "$se" | cpus_of | wc -l)" -eq 1
    check "F got exactly one shared CPU" test "$(printf '%s\n' "$sf" | cpus_of | wc -l)" -eq 1
    check "E's shared CPU is in sharedCpus (0,1)" test "$(printf '%s\n' "$se" | cpus_of | grep -cxE '0|1')" -eq 1
    check "F's shared CPU is in sharedCpus (0,1)" test "$(printf '%s\n' "$sf" | cpus_of | grep -cxE '0|1')" -eq 1
    check "E and F landed on different shared CPUs (balanced)" test "$se" != "$sf"
    return $step_failed
}

step12_refusals() {
    step_failed=0
    local f ns got msg
    # A holds two CPUs and B finished its job in step 10. Drop everything this
    # step does not need: the refusal pods must be scheduled to reach the
    # plugin, and one node is tight. refuse-too-many is created first and alone
    # because it is the one that has to get a node before the plugin can say no;
    # the other four ask for little.
    drop_pods b e f
    # refuse-too-many first and alone: it needs a whole CPU and has to reach
    # the plugin before the other four take the rest of the node.
    must docker cp "$MANIFESTS/refuse-too-many.yaml" "$NODE:/root/refuse-too-many.yaml" || return 1
    must kube apply -f /root/refuse-too-many.yaml || return 1
    wait_container_reason refuse-too-many "$NS" CreateContainerError 60 || true
    for f in refuse-burstable refuse-frac refuse-ns refuse-env; do
        must docker cp "$MANIFESTS/$f.yaml" "$NODE:/root/$f.yaml" || return 1
        must kube apply -f "/root/$f.yaml" || return 1
    done

    for f in refuse-too-many refuse-burstable refuse-frac refuse-ns refuse-env; do
        ns=$NS
        [[ $f == refuse-ns ]] && ns=default
        # Five pods at once: the last one can still be waiting for the
        # scheduler or for Allocate when the first ones are already refused.
        wait_container_reason "$f" "$ns" CreateContainerError 60 || true
        got=$(kube get pod "$f" -n "$ns" -o jsonpath='{.status.containerStatuses[0].state.waiting.reason}' 2>/dev/null || echo Missing)
        msg=$(kube get pod "$f" -n "$ns" -o jsonpath='{.status.containerStatuses[0].state.waiting.message}' 2>/dev/null || true)
        say "  $f: reason=$got"
        say "    message: $msg"
        if [[ "$got" != "CreateContainerError" ]]; then
            say "  $f: phase=$(pod_phase "$f" "$ns") (expected a refusal)"
            kube get pod "$f" -n "$ns" -o yaml 2>/dev/null | sed -n '/status:/,$p' | head -40 | sed 's/^/  | /' || true
        fi
        check "$f is CreateContainerError" test "$got" = "CreateContainerError"
        [[ "$got" == "CreateContainerError" ]] || continue
        check "$f message comes from the plugin" bash -c "grep -q 'ergon-shared-cpus:' <<<\"$msg\""
        case $f in
        refuse-ns)
            check "$f rule 1 text" bash -c "grep -q 'namespace default may not use shared CPUs' <<<\"$msg\"" ;;
        refuse-too-many)
            check "$f rule 6 text" bash -c "grep -q 'millicpus need' <<<\"$msg\"" ;;
        refuse-env)
            check "$f rule 7 text" bash -c "grep -q 'is set by hand' <<<\"$msg\"" ;;
        refuse-burstable | refuse-frac)
            check "$f is a 4.3 rule text" bash -c \
                "grep -qE 'no cpuset from the kubelet|CPU quota is set|cpuset is not exclusive' <<<\"$msg\"" ;;
        esac
    done
    return $step_failed
}

step13_scheduler() {
    step_failed=0
    must docker cp "$MANIFESTS/sched-too-big.yaml" "$NODE:/root/sched.yaml" || return 1
    must kube apply -f /root/sched.yaml || return 1
    sleep 10
    local phase ev
    phase=$(pod_phase sched-too-big "$NS")
    say "  phase = $phase"
    check "pod is Pending" test "$phase" = "Pending"
    ev=$(kube describe pod sched-too-big -n "$NS" | grep -iE 'Insufficient|FailedScheduling' || true)
    say "  | $ev"
    check "event says Insufficient ergon.io/shared-millicpus" \
        bash -c "grep -qi 'Insufficient ergon.io/shared-millicpus' <<<\"$ev\""
    return $step_failed
}

step14_api_integer() {
    step_failed=0
    must docker cp "$MANIFESTS/api-fractional.yaml" "$NODE:/root/api.yaml" || return 1
    local out rc=0
    out=$(kube_in "$MANIFESTS/api-fractional.yaml" apply -f - 2>&1) || rc=$?
    say "  rc=$rc"
    printf '%s\n' "$out" | sed 's/^/  | /'
    check "apply fails" test "$rc" -ne 0
    check "error says must be an integer" bash -c "grep -qi 'must be an integer' <<<\"$out\""
    return $step_failed
}

step15_opt_out() {
    step_failed=0
    drop_pods refuse-burstable refuse-frac refuse-ns refuse-env refuse-too-many
    must docker cp "$MANIFESTS/pod-optout.yaml" "$NODE:/root/optout.yaml" || return 1
    must kube apply -f /root/optout.yaml || return 1
    must wait_phase optout "$NS" Running 90 || return 1
    must wait_for 30 "optout startup lines" \
        bash -c "docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf logs optout -n $NS --tail=-1 | grep -q '^init.affinity='" || return 1
    local out init eff
    out=$(kube logs optout -n "$NS" --tail=-1) || return 1
    printf '%s\n' "$out" | head -5 | sed 's/^/  | /'
    init=$(printf '%s\n' "$out" | awk -F= '/^init\.affinity=/{print $2; exit}')
    eff=$(probe optout | kv cpuset.cpus.effective)
    say "  init.affinity=$init  cpuset.cpus.effective=$eff"
    check "PID 1 affinity is the whole cpuset" \
        cmp -s <(printf '%s\n' "$init" | cpus_of) <(printf '%s\n' "$eff" | cpus_of)
    return $step_failed
}

step16_fallback() {
    step_failed=0
    drop_pods optout
    must docker cp "$MANIFESTS/pod-fallback.yaml" "$NODE:/root/fallback.yaml" || return 1
    must kube apply -f /root/fallback.yaml || return 1
    must wait_phase fallback "$NS" Running 90 || return 1
    sleep 1
    local out iso shared eff milli
    out=$(probe fallback) || true
    printf '%s\n' "$out" | sed 's/^/  | /'
    iso=$(printf '%s\n' "$out" | kv ERGON_ISOLATED_CPUS)
    shared=$(printf '%s\n' "$out" | kv ERGON_SHARED_CPUS)
    eff=$(printf '%s\n' "$out" | kv cpuset.cpus.effective)
    milli=$(printf '%s\n' "$out" | kv ERGON_SHARED_MILLICPUS)
    printf '%s\n' "$iso" >/tmp/e2.txt
    printf '%s\n' "$shared" >/tmp/s2.txt
    check "|E| = 2" test "$(cpus_of </tmp/e2.txt | wc -l)" -eq 2
    check "|S| = 1" test "$(cpus_of </tmp/s2.txt | wc -l)" -eq 1
    check "cpuset.cpus.effective = E union S" \
        cmp -s <(printf '%s\n' "$eff" | cpus_of) <(cat /tmp/e2.txt /tmp/s2.txt | cpus_of)
    check "ERGON_SHARED_MILLICPUS = 250 from the annotation" test "$milli" = "250"
    return $step_failed
}

step17_capacity() {
    step_failed=0
    drop_pods fallback
    must docker cp "$MANIFESTS/configmap-cap50.yaml" "$NODE:/root/configmap-cap50.yaml" || return 1
    must kube apply -f /root/configmap-cap50.yaml || return 1
    must kube rollout restart ds/ergon-shared-cpus -n ergon-system || return 1
    must kube rollout status ds/ergon-shared-cpus -n ergon-system --timeout=120s || return 1
    # The new plugin registers a different device count for the same resource
    # name; the kubelet publishes that on the node in its own time.
    wait_allocatable 100000 90 "allocatable with oversubscription 50"

    must docker cp "$MANIFESTS/cap-check.yaml" "$NODE:/root/cap.yaml" || return 1
    must kube apply -f /root/cap.yaml || return 1
    must wait_phase cap-check "$NS" Running 90 || return 1
    check "a 250-millicpus pod runs at 100000 capacity" test "$(pod_phase cap-check "$NS")" = "Running"

    must kube apply -f /root/configmap.yaml || return 1
    must kube rollout restart ds/ergon-shared-cpus -n ergon-system || return 1
    must kube rollout status ds/ergon-shared-cpus -n ergon-system --timeout=120s || return 1
    wait_allocatable 4000 90 "allocatable back to 4000"
    return $step_failed
}

# dist <label>: n, min, p50, p99, p99.99 and max (nearest rank) of the numbers
# on stdin. At small n the high percentiles are the max.
dist() {
    sort -n | awk -v l="$1" '
        function r(p,  k) { k = int(p * n); if (k < p * n) k++; if (k < 1) k = 1; return k }
        { v[NR] = $1 }
        END {
            n = NR
            if (n == 0) { printf "  %-28s %4d\n", l, 0; exit }
            printf "  %-28s %4d %9.1f %9.1f %9.1f %9.1f %9.1f\n", l, n, v[1], v[r(0.5)], v[r(0.99)], v[r(0.9999)], v[n]
        }'
}

# One outage of the plugin with pod A running: park the plugin, restart the
# kubelet (it rewrites A's cpuset to the exclusive CPUs), hold the outage,
# bring the plugin back. Appends one row of timings in ms to /tmp/ergon-nri-outage.tsv.
outage_cycle() {
    local i=$1 dir=$2 hold=$3 eu=$4
    local since trace="/tmp/ergon-nri-cpuset-trace-$i.txt" stop="/tmp/ergon-e2e-trace-stop-$i" tpid
    local iso0 iso1 t_unpark
    since=$(node_exec date -u +%Y-%m-%dT%H:%M:%SZ)
    iso0=$(kube logs a -n "$NS" --tail=-1 2>/dev/null | awk -F'isolated_ns=' '/VIOLATION helper/{v=$2} END{print v+0}')
    # Ground truth: the node's own view of the container's cpuset, read every
    # 20 ms, one timestamped line per change. It stops on a marker file (a
    # killed docker exec client would leave the loop running in the node).
    docker exec "$NODE" bash -c "p=; end=\$((SECONDS + 900)); while [ ! -e $stop ] && [ \$SECONDS -lt \$end ]; do v=\$(cat '$dir/cpuset.cpus.effective' 2>/dev/null); if [ \"\$v\" != \"\$p\" ]; then echo \"\$(date +%s%N) \$v\"; p=\$v; fi; sleep 0.02; done" >"$trace" 2>/dev/null &
    tpid=$!

    must set_plugin_selector off || return 1
    must wait_for 60 "cycle $i: plugin pod gone" plugin_gone || return 1
    restart_kubelet
    must wait_for 120 "cycle $i: the probe says placement broken" logged_since a "$since" 'placement broken' || true
    must wait_for 60 "cycle $i: pod A NotReady" ready_is a False || true
    sleep "$hold"
    t_unpark=$(node_exec date +%s%N)
    must set_plugin_selector true || return 1
    must wait_for 120 "cycle $i: plugin pod Ready" plugin_ready || return 1
    must wait_for 120 "cycle $i: pod A Ready" ready_is a True || true
    sleep 2 # the helper's last 10 ms rounds and the trace's last read
    node_exec touch "$stop"
    wait "$tpid" 2>/dev/null || true

    local logs t_shrink t_widen t_detect t_ok n_viol t_last
    t_shrink=$(while read -r ts v; do
        [[ -n "$v" && "$(printf '%s\n' "$v" | cpus_of | paste -sd, -)" != "$eu" ]] && { echo "$ts"; break; }
    done <"$trace")
    t_widen=$(awk -v s="${t_shrink:-0}" '$1 > s' "$trace" | while read -r ts v; do
        [[ "$(printf '%s\n' "$v" | cpus_of | paste -sd, -)" == "$eu" ]] && { echo "$ts"; break; }
    done)
    logs=$(kube logs a -n "$NS" --since-time="$since" --tail=-1 --timestamps 2>/dev/null)
    t_detect=$(printf '%s\n' "$logs" | awk '/placement broken/{print $1; exit}')
    t_ok=$(printf '%s\n' "$logs" | awk '/placement broken/{b=1} b && /placement verified/{print $1; exit}')
    t_last=$(printf '%s\n' "$logs" | awk '/VIOLATION helper/{t=$1} END{print t}')
    n_viol=$(printf '%s\n' "$logs" | grep -c 'VIOLATION helper' || true)
    iso1=$(kube logs a -n "$NS" --tail=-1 2>/dev/null | awk -F'isolated_ns=' '/VIOLATION helper/{v=$2} END{print v+0}')
    if [[ -z "$t_shrink" || -z "$t_widen" || -z "$t_detect" || -z "$t_ok" ]]; then
        say "  FAIL: cycle $i: missing a mark (shrink=$t_shrink widen=$t_widen detect=$t_detect verified=$t_ok)"
        step_failed=1
        return 1
    fi
    t_detect=$(ts_ns "$t_detect")
    t_ok=$(ts_ns "$t_ok")
    t_last=$([[ -n "$t_last" ]] && ts_ns "$t_last" || echo "$t_widen")
    # t_widen comes from the node's 20 ms poll, so it can lag the real re-widen by up to 20 ms.
    check "cycle $i: the probe verified placement only after the cpuset was whole again" test "$t_ok" -ge "$((t_widen - 20000000))"
    check "cycle $i: the helper ran on an exclusive CPU (the harm is real)" test "$n_viol" -gt 0
    awk -v i="$i" -v sh="$t_shrink" -v wd="$t_widen" -v dt="$t_detect" -v ok="$t_ok" -v un="$t_unpark" \
        -v la="$t_last" -v nv="$n_viol" -v i0="$iso0" -v i1="$iso1" 'BEGIN {
        printf "%d\t%.1f\t%.1f\t%.1f\t%.1f\t%.1f\t%.1f\t%d\n", i, (dt-sh)/1e6, (wd-sh)/1e6, (wd-un)/1e6,
            (ok-wd)/1e6, (la-wd)/1e6, (i1-i0)/1e6, nv }' >>"/tmp/ergon-nri-outage.tsv"
    tail -1 "/tmp/ergon-nri-outage.tsv" | sed 's/^/  row: /'
}

step18_outage_cycles() {
    step_failed=0
    need_layout || return 1
    local cycles=${E2E_OUTAGE_CYCLES:-2} hold=${E2E_OUTAGE_HOLD_S:-5} id dir eu i c
    id=$(kube get pod a -n "$NS" -o jsonpath='{.status.containerStatuses[0].containerID}' | sed 's|.*://||')
    dir=$(node_exec sh -c "find /sys/fs/cgroup -type d -name '*$id*' 2>/dev/null | head -1")
    say "  pod A container cgroup on the node: ${dir:-not found}"
    must test -n "$dir" || return 1
    eu=$(paste -sd, - </tmp/eu.txt)
    : >"/tmp/ergon-nri-outage.tsv"
    say "  uptime: $(uptime)"
    say "  $cycles cycles; outage held ${hold} s after detection; probe periodSeconds 1; helper burns 5 ms per 10 ms round"
    for ((i = 1; i <= cycles; i++)); do
        outage_cycle "$i" "$dir" "$hold" "$eu" || step_failed=1
    done
    say "  uptime: $(uptime)"
    say ""
    say "  functional timings on kind (not a latency platform), ms; p99.99 is the max at this n"
    printf '  %-28s %4s %9s %9s %9s %9s %9s\n' metric n min p50 p99 p99.99 max
    c=2
    for m in "detect: shrink -> probe 503" "harm: shrink -> whole" "recover: plugin -> whole" \
        "verify: whole -> probe 200" "helper back: whole -> last" "helper CPU on exclusive"; do
        cut -f"$c" "/tmp/ergon-nri-outage.tsv" | dist "$m"
        c=$((c + 1))
    done
    cut -f8 "/tmp/ergon-nri-outage.tsv" | dist "helper rounds off S (count)"
    return $step_failed
}

step19_burst() {
    step_failed=0
    local out iso shared eff burst milli msg got f
    # Start clean: every earlier pod is dropped, so the node's exclusive CPUs
    # and burst IDs are free.
    kube delete pod --all -n "$NS" --wait=true --timeout=120s >/dev/null 2>&1 || true
    kube delete pod refuse-ns -n default --ignore-not-found --wait=true >/dev/null 2>&1 || true

    # 256 IDs for each of the 2 shared CPUs (sharedCpus 0,1), not a constant.
    must wait_for 60 "burst allocatable 512" burst_alloc_is 512 || return 1
    check "ergon.io/shared-burst-cpus allocatable = 512 (256 x 2 shared CPUs)" burst_alloc_is 512

    # --- an accepted burst pod: the kubelet merges both device plugins' answers
    must docker cp "$MANIFESTS/pod-burst.yaml" "$NODE:/root/pod-burst.yaml" || return 1
    must kube apply -f /root/pod-burst.yaml || return 1
    must wait_phase pod-burst "$NS" Running 90 || return 1
    sleep 1
    out=$(probe pod-burst) || { say "  FAIL: probe did not run"; return 1; }
    printf '%s\n' "$out" | sed 's/^/  | /'
    iso=$(printf '%s\n' "$out" | kv ERGON_ISOLATED_CPUS)
    shared=$(printf '%s\n' "$out" | kv ERGON_SHARED_CPUS)
    eff=$(printf '%s\n' "$out" | kv cpuset.cpus.effective)
    milli=$(printf '%s\n' "$out" | kv ERGON_SHARED_MILLICPUS)
    burst=$(kube exec pod-burst -n "$NS" -- printenv ERGON_SHARED_BURST_CPUS 2>/dev/null | tr -d '\r\n')
    say "  E=$iso S=$shared eff=$eff milli=$milli burst=$burst"
    printf '%s\n' "$eff" >/tmp/burst-eff.txt
    check "ERGON_SHARED_MILLICPUS = 50 (the millicpu plugin's marker)" test "$milli" = "50"
    check "ERGON_SHARED_BURST_CPUS = 2 (the burst plugin's marker, merged by the kubelet)" test "$burst" = "2"
    check "ERGON_SHARED_CPUS = 0,1: as wide as the burst" test "$shared" = "0,1"
    check "cpuset.cpus.effective = E union S" \
        cmp -s <(printf '%s\n' "$eff" | cpus_of) <(printf '%s\n%s\n' "$iso" "$shared" | cpus_of)
    check "the plugin saw both container annotations (millicpus=50 burst=2)" bash -c \
        "docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf logs -n ergon-system -l app=ergon-shared-cpus --tail=-1 | grep '\"msg\":\"create\"' | grep 'ergon-e2e/pod-burst' | grep -q '\"millicpus\":50,\"burst\":2'"
    out=$(kube exec pod-burst -n "$NS" -- ergon-cpus show 2>/dev/null || true)
    check "ergon-cpus show reports shared_burst_cpus 2" grep -q '"shared_burst_cpus": 2' <<<"$out"

    # --- two refusals, with the typed text
    for f in refuse-burst-below refuse-burst-wide; do
        must docker cp "$MANIFESTS/$f.yaml" "$NODE:/root/$f.yaml" || return 1
        must kube apply -f "/root/$f.yaml" || return 1
    done
    for f in refuse-burst-below refuse-burst-wide; do
        wait_container_reason "$f" "$NS" CreateContainerError 60 || true
        got=$(kube get pod "$f" -n "$NS" -o jsonpath='{.status.containerStatuses[0].state.waiting.reason}' 2>/dev/null || echo Missing)
        msg=$(kube get pod "$f" -n "$NS" -o jsonpath='{.status.containerStatuses[0].state.waiting.message}' 2>/dev/null || true)
        say "  $f: reason=$got"
        say "    message: $msg"
        check "$f is CreateContainerError" test "$got" = "CreateContainerError"
        check "$f message comes from the plugin" bash -c "grep -q 'ergon-shared-cpus:' <<<\"$msg\""
    done
    msg=$(kube get pod refuse-burst-below -n "$NS" -o jsonpath='{.status.containerStatuses[0].state.waiting.message}' 2>/dev/null || true)
    check "refuse-burst-below rule 10 text" bash -c "grep -q 'ergon.io/shared-burst-cpus 1 is below the 2 shared CPUs' <<<\"$msg\""
    msg=$(kube get pod refuse-burst-wide -n "$NS" -o jsonpath='{.status.containerStatuses[0].state.waiting.message}' 2>/dev/null || true)
    check "refuse-burst-wide rule 10 text" bash -c "grep -q \"ergon.io/shared-burst-cpus 3 is wider than this node's 2 shared CPUs\" <<<\"$msg\""

    # --- plugin restart: Synchronize holds the burst container
    local mem0 mem1 mem2
    mem0=$(plugin_mem) || true
    say "  plugin memory before the restarts: $mem0 (limit 67108864)"
    must kube -n ergon-system delete pod -l app=ergon-shared-cpus --wait=true || return 1
    must wait_for 120 "plugin pod Ready again" plugin_ready || return 1
    sleep 8
    out=$(probe pod-burst) || true
    eff=$(printf '%s\n' "$out" | kv cpuset.cpus.effective)
    say "  cpuset.cpus.effective after the plugin restart = $eff"
    check "plugin restart: the burst container keeps its cpuset" cmp -s <(printf '%s\n' "$eff" | cpus_of) <(cpus_of </tmp/burst-eff.txt)
    plugin_logs | grep '"msg":"sync"' | tail -2 | sed 's/^/  | /'
    check "plugin restart: the sync log holds the container and leaves none unhandled" bash -c \
        "docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf logs -n ergon-system -l app=ergon-shared-cpus --tail=-1 | grep '\"msg\":\"sync\"' | grep '\"held\":1' | grep -q '\"unhandled\":0'"
    check "plugin restart: ergon_shared_cpus_unhandled_total is 0" bash -c \
        "grep -q '^ergon_shared_cpus_unhandled_total 0' <<<\"\$(docker exec $NODE curl -s -m 3 http://$(plugin_ip):9466/metrics)\""
    must wait_for 60 "burst allocatable 512 after the plugin restart" burst_alloc_is 512 || true

    # --- kubelet restart: both sockets re-register, the cpuset is re-widened
    local reg0 reg1 upd0 upd1
    reg0=$(plugin_logs | grep -c 'device plugin registered.*shared-burst-cpus' || true)
    upd0=$(plugin_logs | grep -c 'ergon-e2e/pod-burst' || true)
    restart_kubelet
    say "waiting 30 s for the kubelet to re-write cpusets..."
    sleep 30
    must wait_for 60 "node Ready after kubelet restart" \
        bash -c "docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf get node $NODE -o jsonpath='{.status.conditions[?(@.type==\"Ready\")].status}' | grep -q True" || return 1
    must wait_for 90 "burst allocatable 512 after the kubelet restart" burst_alloc_is 512 || true
    check "kubelet restart: burst allocatable is 512 again (the socket was served again)" burst_alloc_is 512
    reg1=$(plugin_logs | grep -c 'device plugin registered.*shared-burst-cpus' || true)
    upd1=$(plugin_logs | grep -c 'ergon-e2e/pod-burst' || true)
    say "  burst registrations in the log: $reg0 -> $reg1; log lines naming pod-burst: $upd0 -> $upd1"
    check "kubelet restart: the burst resource registered again" test "$reg1" -gt "$reg0"
    out=$(probe pod-burst) || true
    eff=$(printf '%s\n' "$out" | kv cpuset.cpus.effective)
    say "  cpuset.cpus.effective after the kubelet restart = $eff"
    check "kubelet restart: the cpuset is E union S (both shared CPUs)" cmp -s <(printf '%s\n' "$eff" | cpus_of) <(cpus_of </tmp/burst-eff.txt)
    mem1=$(plugin_mem) || true
    say "  plugin memory after the kubelet restart: $mem1"
    check "plugin container never restarted (no OOM at 64Mi)" test \
        "$(kube get pods -n ergon-system -l app=ergon-shared-cpus -o jsonpath='{.items[0].status.containerStatuses[0].restartCount}')" = "0"
    local ws=${mem1#ws=}
    ws=${ws%% *}
    check "plugin working set is under its 64Mi limit" test "${ws:-0}" -gt 0 -a "${ws:-0}" -lt 67108864

    # --- ID exhaustion: the next burst pod stays Pending, never refused
    drop_pods refuse-burst-below refuse-burst-wide
    must docker cp "$MANIFESTS/burst-fill.yaml" "$NODE:/root/burst-fill.yaml" || return 1
    must docker cp "$MANIFESTS/burst-next.yaml" "$NODE:/root/burst-next.yaml" || return 1
    must kube apply -f /root/burst-fill.yaml || return 1
    wait_container_reason burst-fill "$NS" CreateContainerError 60 || true
    check "burst-fill (510 burst CPUs) is refused by the plugin (too wide)" \
        test "$(kube get pod burst-fill -n "$NS" -o jsonpath='{.status.containerStatuses[0].state.waiting.reason}' 2>/dev/null)" = "CreateContainerError"
    must kube apply -f /root/burst-next.yaml || return 1
    sleep 10
    check "burst-next is Pending: 2 + 510 of the 512 IDs are requested" test "$(pod_phase burst-next "$NS")" = "Pending"
    out=$(kube describe pod burst-next -n "$NS" | grep -iE 'Insufficient|FailedScheduling' || true)
    say "  | $out"
    check "event says Insufficient ergon.io/shared-burst-cpus" bash -c "grep -qi 'Insufficient ergon.io/shared-burst-cpus' <<<\"$out\""
    check "the plugin never saw burst-next (no refusal, no create)" bash -c \
        "! docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf logs -n ergon-system -l app=ergon-shared-cpus --tail=-1 | grep -q 'ergon-e2e/burst-next'"
    drop_pods burst-fill burst-next
    mem2=$(plugin_mem) || true
    say "  plugin memory at the end of the burst step: $mem2 (limit 67108864)"
    return $step_failed
}

has_token_volume() { # has_token_volume: does the plugin pod have a service-account token volume
    local vols
    vols=$(kube get pods -n ergon-system -l app=ergon-shared-cpus -o jsonpath='{.items[0].spec.volumes[*].name}' 2>/dev/null) || return 1
    grep -q 'kube-api-access' <<<"$vols"
}

step20_events() {
    step_failed=0
    local logs n
    kube delete pod --all -n "$NS" --wait=true --timeout=120s >/dev/null 2>&1 || true
    must docker cp "$MANIFESTS/hot-enforce.yaml" "$NODE:/root/hot-enforce.yaml" || return 1
    must docker cp "$MANIFESTS/hot-warn.yaml" "$NODE:/root/hot-warn.yaml" || return 1
    must docker cp "$MANIFESTS/events-rbac.yaml" "$NODE:/root/events-rbac.yaml" || return 1
    must docker cp "$MANIFESTS/configmap-warn.yaml" "$NODE:/root/configmap-warn.yaml" || return 1

    # --- events off (the e2e DaemonSet default): no token, no Event
    if has_token_volume; then
        say "  FAIL: events off: the plugin pod has a service-account token volume"
        step_failed=1
    else
        say "  ok:   events off: the plugin pod has no service-account token volume"
    fi
    must kube apply -f /root/hot-enforce.yaml || return 1
    wait_container_reason hot-enforce "$NS" CreateContainerError 60 || true
    check "events off: the hot pod is refused" \
        test "$(kube get pod hot-enforce -n "$NS" -o jsonpath='{.status.containerStatuses[0].state.waiting.reason}' 2>/dev/null)" = "CreateContainerError"
    say "  refusal: $(kube get pod hot-enforce -n "$NS" -o jsonpath='{.status.containerStatuses[0].state.waiting.message}' 2>/dev/null | head -c 300)"
    sleep 5
    check "events off: no ErgonSharedCpusRefused Event" test "$(evcount hot-enforce ErgonSharedCpusRefused)" -eq 0
    drop_pods hot-enforce

    # --- events on: service account, role, --events
    must kube apply -f /root/events-rbac.yaml || return 1
    must kube -n ergon-system patch ds ergon-shared-cpus --type=json -p '[
      {"op":"add","path":"/spec/template/spec/serviceAccountName","value":"ergon-shared-cpus"},
      {"op":"replace","path":"/spec/template/spec/automountServiceAccountToken","value":true},
      {"op":"add","path":"/spec/template/spec/containers/0/args/-","value":"--events"},
      {"op":"add","path":"/spec/template/spec/containers/0/env","value":[{"name":"NODE_NAME","valueFrom":{"fieldRef":{"fieldPath":"spec.nodeName"}}}]}]' >/dev/null || return 1
    must kube rollout status ds/ergon-shared-cpus -n ergon-system --timeout=120s || return 1
    must wait_for 120 "plugin pod Ready" plugin_ready || return 1
    check "events on: the plugin pod has the service-account token volume" has_token_volume
    must kube apply -f /root/hot-enforce.yaml || return 1
    wait_container_reason hot-enforce "$NS" CreateContainerError 60 || true
    must wait_for 30 "an ErgonSharedCpusRefused Event" ev_ge hot-enforce ErgonSharedCpusRefused 1 || true
    sleep 8
    n=$(evcount hot-enforce ErgonSharedCpusRefused)
    say "  ErgonSharedCpusRefused Events on hot-enforce: $n"
    check "enforce: exactly one ErgonSharedCpusRefused Event (kubelet retries are rate limited)" test "$n" -eq 1
    kube get events -n "$NS" --field-selector involvedObject.name=hot-enforce,reason=ErgonSharedCpusRefused \
        -o jsonpath='{.items[0].message}' 2>/dev/null | head -c 400 | sed 's/^/  | /' || true
    echo
    check "the Event carries the node contract text" bash -c \
        "docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf get events -n $NS --field-selector involvedObject.name=hot-enforce,reason=ErgonSharedCpusRefused -o jsonpath='{.items[0].message}' | grep -q 'node contract failed'"
    drop_pods hot-enforce

    # --- warn mode: the create goes on, an Event and a counter say so
    must kube apply -f /root/configmap-warn.yaml || return 1
    must kube rollout restart ds/ergon-shared-cpus -n ergon-system || return 1
    must kube rollout status ds/ergon-shared-cpus -n ergon-system --timeout=120s || return 1
    must wait_for 120 "plugin pod Ready" plugin_ready || return 1
    must kube apply -f /root/hot-warn.yaml || return 1
    must wait_phase hot-warn "$NS" Running 90 || return 1
    check "warn: the hot pod is Running" test "$(pod_phase hot-warn "$NS")" = "Running"
    must wait_for 30 "an ErgonSharedCpusWarned Event" ev_ge hot-warn ErgonSharedCpusWarned 1 || true
    sleep 5
    n=$(evcount hot-warn ErgonSharedCpusWarned)
    say "  ErgonSharedCpusWarned Events on hot-warn: $n"
    check "warn: exactly one ErgonSharedCpusWarned Event" test "$n" -eq 1
    logs=$(plugin_metrics | grep ergon_shared_cpus_warned_total || true)
    say "  | $logs"
    check "warn: ergon_shared_cpus_warned_total{reason=node-contract} is 1" \
        grep -qF 'ergon_shared_cpus_warned_total{reason="node-contract"} 1' <<<"$logs"
    drop_pods hot-warn

    # --- events off again: the original DaemonSet and ConfigMap
    must kube delete ds ergon-shared-cpus -n ergon-system --wait=true || return 1
    must kube apply -f /root/configmap.yaml || return 1
    must kube apply -f /root/daemonset.yaml || return 1
    must wait_for 120 "plugin pod Ready" plugin_ready || return 1
    if has_token_volume; then
        say "  FAIL: events off again: the plugin pod still has a service-account token volume"
        step_failed=1
    else
        say "  ok:   events off again: the plugin pod has no service-account token volume"
    fi
    return $step_failed
}

has_text() { [[ $1 == *"$2"* ]]; }
lacks_text() { [[ $1 != *"$2"* ]]; }

# hot_refusal_text: delete hot-enforce, create it again, wait for the refusal
# and print its message (the whole text the kubelet shows on the pod).
hot_refusal_text() {
    drop_pods hot-enforce
    kube apply -f /root/hot-enforce.yaml >/dev/null || return 1
    wait_container_reason hot-enforce "$NS" CreateContainerError 60 >/dev/null || return 1
    kube get pod hot-enforce -n "$NS" -o jsonpath='{.status.containerStatuses[0].state.waiting.message}' 2>/dev/null
}

# plugin_with_config <file in MANIFESTS>: apply that ConfigMap and wait for
# the restarted plugin.
plugin_with_config() {
    docker cp "$MANIFESTS/$1" "$NODE:/root/$1" || return 1
    kube apply -f "/root/$1" || return 1
    kube rollout restart ds/ergon-shared-cpus -n ergon-system || return 1
    kube rollout status ds/ergon-shared-cpus -n ergon-system --timeout=120s || return 1
    wait_for 120 "plugin pod Ready" plugin_ready
}

# step21_smt_contract: the node contract's two SMT rows. A hot-labelled pod is
# refused by the plugin and the refusal text on the pod names the failed rows.
# On SMT each row must fail when its input is wrong and pass when it is right,
# so a gate that cannot fail is caught: sharedCpus is split, then whole cores;
# full-pcpus-only is removed from the kubelet config, then put back. Last, the
# kubelet itself runs without it (split_core_refused). Without
# SMT both rows are skipped and a refusal never names them. The kubelet file is
# edited in place (cat >, same inode: the plugin pod's file mount follows the
# inode, `sed -i` would leave it on the old one) and the plugin reads it on
# every hot create, so those checks need no kubelet restart. The wrapper restores the
# kubelet file and the ConfigMap on every exit path of the body.
KUBELET_CFG=/var/lib/kubelet/config.yaml
KUBELET_CFG_ORIG=/root/kubelet-config.e2e-orig

# second_core_cpu: the first CPU that is not a thread of CPU 0's core.
second_core_cpu() {
    local sib0 c n
    sib0=$(daemon_siblings 0 | cpus_of)
    n=$(docker info --format '{{.NCPU}}' 2>/dev/null || echo 0)
    for ((c = 1; c < n; c++)); do
        grep -qx "$c" <<<"$sib0" || { echo "$c"; return 0; }
    done
    return 1
}

# explain_text: `ergon-cpus explain` run in the plugin pod, with the plugin's own sources.
explain_text() {
    local pod
    pod=$(kube -n ergon-system get pods -l app=ergon-shared-cpus -o jsonpath='{.items[0].metadata.name}' 2>/dev/null) || return 1
    kube -n ergon-system exec "$pod" -c plugin -- /ergon-cpus explain --config /etc/ergon-shared-cpus/config.yaml \
        --kubelet-config /host/kubelet-config --kubelet-config-host-path /var/lib/kubelet/config.yaml \
        --host-sys /host/sys --host-proc /host/proc 2>&1 || true
}

kubelet_healthy() { node_exec curl -sf -m 2 http://127.0.0.1:10248/healthz; }

# split_core_refused: a kubelet running without full-pcpus-only gives a one-CPU
# pod one thread of a core. The plugin must refuse it and name the core, and the
# core it names must be the one the hardware reports for that CPU.
split_core_refused() {
    local msg cpu core
    must node_exec sh -c "cat /root/kubelet-config.e2e-new >$KUBELET_CFG" || return 1
    restart_kubelet
    must wait_for 60 "kubelet healthy" kubelet_healthy || return 1
    msg=$(pod_refusal split-core) || true
    say "  one exclusive CPU, kubelet without full-pcpus-only: $msg"
    check "SMT, one thread of a core: the pod is refused" has_text "$msg" "is not its own: CPU"
    cpu=$(sed -n 's/.*is not its own: CPU \([0-9]*\) is exclusive.*/\1/p' <<<"$msg")
    core=$(sed -n 's/.*core \([0-9,-]*\) is not its own.*/\1/p' <<<"$msg")
    say "  refused core: ${core:-none}, exclusive CPU: ${cpu:-none}, sysfs siblings: $(daemon_siblings "${cpu:-0}")"
    check "SMT, one thread of a core: the refusal names that CPU's core as sysfs has it" \
        test "$(cpus_of <<<"$core")" = "$(daemon_siblings "${cpu:-none}" | cpus_of)" -a -n "$core"
    check "SMT, one thread of a core: counted as core-layout" \
        has_text "$(plugin_metrics)" 'reason="core-layout"'
    drop_pods split-core
}

# step21_restore: put the kubelet file and the ConfigMap back, whatever the body did.
step21_restore() {
    local rc=0
    drop_pods hot-enforce split-core
    node_exec rm -rf /tmp/fakeproc >/dev/null 2>&1 || true
    if node_exec test -f "$KUBELET_CFG_ORIG"; then
        node_exec sh -c "cat $KUBELET_CFG_ORIG >$KUBELET_CFG" || rc=1
        restart_kubelet
        wait_for 60 "kubelet healthy" kubelet_healthy || rc=1
    fi
    plugin_with_config configmap-e2e.yaml || rc=1
    return $rc
}

step21_smt_contract() {
    local rc=0
    step21_body || rc=$?
    if ! step21_restore; then
        say "  FAIL: the kubelet file or the ConfigMap could not be restored"
        step_failed=1
        rc=1
    fi
    return $rc
}

step21_body() {
    step_failed=0
    local msg shared kc=$KUBELET_CFG other
    kube delete pod --all -n "$NS" --wait=true --timeout=120s >/dev/null 2>&1 || true
    must docker cp "$MANIFESTS/hot-enforce.yaml" "$NODE:/root/hot-enforce.yaml" || return 1

    if (( TPC == 1 )); then
        msg=$(hot_refusal_text) || { say "  FAIL: hot-enforce was not refused"; return 1; }
        say "  refusal: $msg"
        check "no SMT: the hot pod is refused by the node contract" has_text "$msg" "node contract failed"
        check "no SMT: the refusal still lists exclusive-isolated, the row the pod fails" has_text "$msg" "exclusive-isolated"
        check "no SMT: the refusal does not name smt-whole-cores (the row is SKIP)" lacks_text "$msg" "smt-whole-cores"
        check "no SMT: the refusal does not name smt-full-pcpus-only (the row is SKIP)" lacks_text "$msg" "smt-full-pcpus-only"
        msg=$(explain_text)
        say "  explain: $msg"
        check "no SMT: explain says SKIP smt-whole-cores" has_text "$msg" "SKIP smt-whole-cores"
        check "no SMT: explain says SKIP smt-full-pcpus-only" has_text "$msg" "SKIP smt-full-pcpus-only"
        drop_pods hot-enforce
        return $step_failed
    fi

    # Two CPUs of two different cores (not 0 and 1 on a host that numbers
    # siblings consecutively): not whole cores.
    other=$(second_core_cpu) || { say "  FAIL: no CPU outside the core of CPU 0"; return 1; }
    if [[ $other != 1 ]]; then
        local split="$GEN/manifests/configmap-smt-split.yaml" sbody
        sbody=$(<"$MANIFESTS/configmap-e2e.yaml")
        printf '%s\n' "${sbody//sharedCpus: \"0,1\"/sharedCpus: \"0,$other\"}" >"$split"
        must plugin_with_config configmap-smt-split.yaml || return 1
    fi
    msg=$(hot_refusal_text) || { say "  FAIL: hot-enforce was not refused"; return 1; }
    say "  split sharedCpus 0,$other: $msg"
    check "SMT, sharedCpus 0,$other split two cores: the refusal names smt-whole-cores" has_text "$msg" "smt-whole-cores"
    check "SMT, sharedCpus 0,$other: the refusal gives the whole-core fix" has_text "$msg" "sharedCpus (plugin config)"

    shared=$(daemon_siblings 0)
    local whole="$GEN/manifests/configmap-smt-whole.yaml" body
    body=$(<"$MANIFESTS/configmap-e2e.yaml")
    printf '%s\n' "${body//sharedCpus: \"0,1\"/sharedCpus: \"$shared\"}" >"$whole"
    must plugin_with_config configmap-smt-whole.yaml || return 1
    msg=$(hot_refusal_text) || { say "  FAIL: hot-enforce was not refused"; return 1; }
    say "  whole-core sharedCpus $shared, full-pcpus-only set: $msg"
    check "SMT, sharedCpus $shared is one whole core: the refusal does not name smt-whole-cores" lacks_text "$msg" "smt-whole-cores"
    check "SMT, full-pcpus-only set: the refusal does not name smt-full-pcpus-only" lacks_text "$msg" "smt-full-pcpus-only"
    # The refusal still has to be there and still has to reach the rows after the SMT ones.
    check "SMT, whole cores: the refusal still lists exclusive-isolated (not cut before it)" has_text "$msg" "exclusive-isolated"
    msg=$(explain_text)
    say "  explain, whole cores and full-pcpus-only set: $msg"
    check "SMT, explain says PASS smt-whole-cores" has_text "$msg" "PASS smt-whole-cores"
    check "SMT, explain says PASS smt-full-pcpus-only" has_text "$msg" "PASS smt-full-pcpus-only"
    if has_text "$msg" "the kubelet argv (pid"; then
        say "  the kubelet is visible in the plugin's host proc (explain read its argv)"
    else
        say "  the kubelet is not visible in the plugin's host proc here; the argv check below uses a fake proc tree"
    fi

    # A visible kubelet argv beats the file: explain, run on the node, reads a
    # fake host proc whose kubelet turns the option off, over the real file
    # that has it on.
    must node_exec sh -c "mkdir -p /tmp/fakeproc/4242 && echo kubelet >/tmp/fakeproc/4242/comm && printf '/usr/bin/kubelet\\0--cpu-manager-policy-options=full-pcpus-only=false\\0' >/tmp/fakeproc/4242/cmdline" || return 1
    msg=$(node_exec /opt/ergon/bin/ergon-cpus explain --shared "$shared" --kubelet-config "$kc" --host-sys /sys --host-proc /tmp/fakeproc 2>&1 || true)
    say "  explain with a kubelet argv that turns the option off: $msg"
    check "SMT, the kubelet argv beats the file: explain says FAIL smt-full-pcpus-only" has_text "$msg" "FAIL smt-full-pcpus-only"
    check "SMT, the kubelet argv beats the file: the source is named" has_text "$msg" "kubelet argv"

    must node_exec sh -c "cp $kc $KUBELET_CFG_ORIG && grep -v -e '^cpuManagerPolicyOptions:' -e 'full-pcpus-only' $KUBELET_CFG_ORIG >/root/kubelet-config.e2e-new && cat /root/kubelet-config.e2e-new >$kc" || return 1
    check "the kubelet file no longer has full-pcpus-only" bash -c "! docker exec $NODE grep -q full-pcpus-only $kc"
    msg=$(hot_refusal_text) || { say "  FAIL: hot-enforce was not refused"; return 1; }
    say "  full-pcpus-only removed: $msg"
    check "SMT, full-pcpus-only removed: the refusal names smt-full-pcpus-only" has_text "$msg" "smt-full-pcpus-only"
    check "SMT, full-pcpus-only removed: the refusal says what to set (cpuManagerPolicyOptions)" has_text "$msg" "cpuManagerPolicyOptions"
    check "SMT, full-pcpus-only removed: the refusal does not name smt-whole-cores" lacks_text "$msg" "smt-whole-cores"

    must node_exec sh -c "cat $KUBELET_CFG_ORIG >$kc" || return 1
    check "the kubelet file has full-pcpus-only again" bash -c "docker exec $NODE grep -q full-pcpus-only $kc"
    msg=$(hot_refusal_text) || { say "  FAIL: hot-enforce was not refused"; return 1; }
    say "  full-pcpus-only restored: $msg"
    check "SMT, full-pcpus-only restored: the refusal does not name smt-full-pcpus-only" lacks_text "$msg" "smt-full-pcpus-only"
    # Not vacuous: an empty or unrelated create error must not pass. The refusal
    # is still the node contract's and still lists the row the pod fails, and
    # explain shows the row passing.
    check "SMT, full-pcpus-only restored: the refusal is the node contract's" has_text "$msg" "node contract failed"
    check "SMT, full-pcpus-only restored: the refusal still lists exclusive-isolated" has_text "$msg" "exclusive-isolated"
    msg=$(explain_text)
    check "SMT, full-pcpus-only restored: explain says PASS smt-full-pcpus-only" has_text "$msg" "PASS smt-full-pcpus-only"
    drop_pods hot-enforce
    split_core_refused || return 1
    return $step_failed
}

# ---------------------------------------------------------------- step 22

restore_hugepages() {
    [[ -n "$HUGE_ORIG" ]] || return 0
    node_exec sh -c "echo $HUGE_ORIG >/proc/sys/vm/nr_hugepages" || return 1
    HUGE_ORIG=""
}

# pod_refusal <pod>: apply its manifest, wait for CreateContainerError and print
# the message; empty when the pod was not refused.
pod_refusal() {
    docker cp "$MANIFESTS/$1.yaml" "$NODE:/root/$1.yaml" >/dev/null || return 1
    kube apply -f "/root/$1.yaml" >/dev/null || return 1
    wait_container_reason "$1" "$NS" CreateContainerError 60 >&2 || true
    kube get pod "$1" -n "$NS" -o jsonpath='{.status.containerStatuses[0].state.waiting.message}' 2>/dev/null
}

# last_outside <cpulist>: the highest CPU the Docker daemon has that is not in
# it. The highest, so the kubelet (which takes the lowest free CPUs first) does
# not hand it to the pod as exclusive and trip an earlier rule.
last_outside() {
    local c n set
    set=$(printf '%s\n' "$1" | cpus_of)
    n=$(docker info --format '{{.NCPU}}' 2>/dev/null || echo 0)
    for ((c = n - 1; c >= 0; c--)); do
        grep -qx "$c" <<<"$set" || { echo "$c"; return 0; }
    done
    return 1
}

helm_template() { # helm_template <args...>: render this tree's chart
    docker run --rm -v "$ROOT/charts/ergon-shared-cpus":/chart:ro "$HELM_IMAGE" template rel /chart "$@"
}

admission_says() { # admission_says <text>: the pod's server dry-run is rejected with it
    local out
    out=$(kube apply --dry-run=server -f /root/limit-priority.yaml 2>&1) && return 1
    [[ $out == *"$1"* ]]
}

# step22_limits: one check for each thing older images did not do.
step22_limits() {
    step_failed=0
    local msg outside body cfg n out mounts
    kube delete pod --all -n "$NS" --wait=true --timeout=120s >/dev/null 2>&1 || true
    must plugin_with_config configmap-e2e.yaml || return 1

    say "== 1. ptp: off is enforced =="
    msg=$(pod_refusal limit-ptp) || true
    say "  $msg"
    check "ptp.ergon.io is refused on a ptp: off node" has_text "$msg" "this node has ptp: off"

    say "== 2. sharedCpus outside reservedSystemCPUs, pod without the hot label =="
    outside=$(last_outside "$RESERVED") || { say "  FAIL: no CPU outside $RESERVED"; return 1; }
    cfg="$GEN/manifests/configmap-outside.yaml"
    body=$(<"$MANIFESTS/configmap-e2e.yaml")
    printf '%s\n' "${body//sharedCpus: \"0,1\"/sharedCpus: \"0,$outside\"}" >"$cfg"
    must plugin_with_config configmap-outside.yaml || return 1
    msg=$(pod_refusal limit-reserved) || true
    say "  $msg"
    check "a non-hot pod is refused while sharedCpus 0,$outside leaves reservedSystemCPUs $RESERVED" \
        has_text "$msg" "reserved-set"
    drop_pods limit-reserved
    must plugin_with_config configmap-e2e.yaml || return 1

    say "== 3. --reserved-cpus is read on a node without SMT =="
    # A fake sysfs with one thread per core and a fake proc whose kubelet has
    # the flag, over the real kubelet file.
    n=$(docker info --format '{{.NCPU}}')
    must node_exec sh -c "mkdir -p /tmp/limit3/proc/4242 /tmp/limit3/sys/devices/system/cpu && cd /tmp/limit3/sys/devices/system/cpu && echo 0-$((n - 1)) >online && : >isolated && : >nohz_full && for c in \$(seq 0 $((n - 1))); do mkdir -p cpu\$c/topology && echo \$c >cpu\$c/topology/thread_siblings_list; done && echo kubelet >/tmp/limit3/proc/4242/comm" || return 1
    for body in "" "--reserved-cpus=$outside"; do
        must node_exec sh -c "printf '/usr/bin/kubelet\\0$body\\0' >/tmp/limit3/proc/4242/cmdline" || return 1
        out=$(node_exec /opt/ergon/bin/ergon-cpus explain --shared 0,1 --kubelet-config /var/lib/kubelet/config.yaml \
            --host-sys /tmp/limit3/sys --host-proc /tmp/limit3/proc 2>&1 || true)
        printf '%s\n' "$out" | grep reserved-set | sed 's/^/  | /' || true
        if [[ -z $body ]]; then
            check "without the flag the file's set passes reserved-set" has_text "$out" "PASS reserved-set"
        else
            check "the flag $body overrides the file: FAIL reserved-set" has_text "$out" "FAIL reserved-set"
        fi
    done

    say "== 4. the hugepages grant on containerd =="
    HUGE_ORIG=$(node_exec cat /proc/sys/vm/nr_hugepages | tr -d '\r')
    must node_exec sh -c 'echo 32 >/proc/sys/vm/nr_hugepages' || return 1
    restart_kubelet
    must wait_for 120 "node advertises hugepages-2Mi" bash -c \
        "test \"\$(docker exec $NODE kubectl --kubeconfig /etc/kubernetes/admin.conf get node $NODE -o jsonpath='{.status.allocatable.hugepages-2Mi}')\" = 64Mi" || return 1
    must docker cp "$MANIFESTS/limit-hugepages.yaml" "$NODE:/root/limit-hugepages.yaml" || return 1
    must kube apply -f /root/limit-hugepages.yaml || return 1
    if must wait_phase limit-hugepages "$NS" Running 90; then
        mounts=$(kube exec limit-hugepages -n "$NS" -- grep ' /dev/hugepages ' /proc/mounts || true)
        say "  | $mounts"
        check "/dev/hugepages is a 2M hugetlbfs" has_text "$mounts" "hugetlbfs"
        check "it is sized to the container's limit (32Mi)" has_text "$mounts" "size=33554432"
    else
        kube describe pod limit-hugepages -n "$NS" | tail -8 | sed 's/^/  | /'
    fi
    drop_pods limit-hugepages
    must restore_hugepages || return 1

    say "== 5. io_uring is refused where there is no policy to widen =="
    body=$(<"$MANIFESTS/configmap-e2e.yaml")
    printf '%s\n    seccomp:\n      ioUring: "allow"\n' "$body" >"$GEN/manifests/configmap-iouring.yaml"
    must plugin_with_config configmap-iouring.yaml || return 1
    msg=$(pod_refusal limit-iouring) || true
    say "  $msg"
    check "an Unconfined pod asking for io-uring is refused" has_text "$msg" "widens the container's seccomp policy"
    drop_pods limit-iouring
    must plugin_with_config configmap-e2e.yaml || return 1

    say "== 6. a node check slower than the NRI request timeout is cut off =="
    # The kubelet file is served from a directory, then replaced by a FIFO with
    # no writer, so the next read of it never returns.
    must node_exec sh -c 'mkdir -p /root/slow && cp /var/lib/kubelet/config.yaml /root/slow/config.yaml' || return 1
    must kube -n ergon-system patch ds ergon-shared-cpus --type=json -p '[
      {"op":"replace","path":"/spec/template/spec/containers/0/args/3","value":"/host/kubelet-config/config.yaml"}]' || return 1
    must kube -n ergon-system patch ds ergon-shared-cpus --type=strategic -p \
        '{"spec":{"template":{"spec":{"volumes":[{"name":"host-kubelet-config","hostPath":{"path":"/root/slow","type":"Directory"}}]}}}}' || return 1
    must kube rollout status ds/ergon-shared-cpus -n ergon-system --timeout=120s || return 1
    must wait_for 120 "plugin pod Ready" plugin_ready || return 1
    must node_exec sh -c 'mkfifo /root/slow/fifo && mv -f /root/slow/fifo /root/slow/config.yaml' || return 1
    must docker cp "$MANIFESTS/hot-enforce.yaml" "$NODE:/root/hot-enforce.yaml" || return 1
    msg=$(pod_refusal hot-enforce) || true
    say "  $msg"
    check "the hot create is refused when the check does not finish" has_text "$msg" "did not finish"
    out=$(plugin_metrics | grep '^ergon_shared_cpus_nri_connected ' || true)
    say "  | $out"
    check "containerd kept the plugin" has_text "$out" "ergon_shared_cpus_nri_connected 1"
    drop_pods hot-enforce
    must kube delete ds ergon-shared-cpus -n ergon-system --wait=true || return 1
    must kube apply -f /root/daemonset.yaml || return 1
    must wait_for 120 "plugin pod Ready" plugin_ready || return 1

    say "== 7. the chart's admission.create installs the current policy =="
    helm_template --set admission.create=true --show-only templates/admission.yaml >"$GEN/admission.yaml" || { say "  FAIL: helm template"; return 1; }
    must docker cp "$GEN/admission.yaml" "$NODE:/root/admission.yaml" || return 1
    must docker cp "$MANIFESTS/limit-priority.yaml" "$NODE:/root/limit-priority.yaml" || return 1
    must kube apply -f /root/admission.yaml || return 1
    must docker cp "$MANIFESTS/limit-priorityclass.yaml" "$NODE:/root/limit-priorityclass.yaml" || return 1
    must kube apply -f /root/limit-priorityclass.yaml || return 1
    must wait_for 60 "the policy rejects a low priorityClassName" admission_says "value is above 100" || true
    check "a hot pod with a priorityClass of value 50 is rejected" admission_says "value is above 100"
    # Not vacuous: the same pod with the chart's ergon-hot class passes.
    must node_exec sh -c 'sed s/ergon-e2e-low/ergon-hot/ /root/limit-priority.yaml >/root/limit-priority-hot.yaml' || return 1
    check "the same pod with ergon-hot is accepted" kube apply --dry-run=server -f /root/limit-priority-hot.yaml
    must kube delete -f /root/admission.yaml || return 1

    say "== 8. the chart honours extraHostPaths[].readOnly: false =="
    out=$(helm_template --show-only templates/daemonset.yaml --set 'extraHostPaths[0].name=limit' \
        --set 'extraHostPaths[0].path=/opt/limit' --set 'extraHostPaths[0].mountPath=/host/limit' \
        --set 'extraHostPaths[0].readOnly=false') || { say "  FAIL: helm template"; return 1; }
    mounts=$(printf '%s\n' "$out" | grep -A3 -- '- name: limit$' || true)
    printf '%s\n' "$mounts" | sed 's/^/  | /'
    check "the mount is rendered readOnly: false" has_text "$mounts" "readOnly: false"

    say "== 9. a hot pod's shared-pool containers start where a whole-CPU one is refused =="
    must docker cp "$MANIFESTS/limit-hot-pool.yaml" "$NODE:/root/limit-hot-pool.yaml" || return 1
    # check 7's policy stays in force for a few seconds after its deletion
    must wait_for 60 "the hot pod is admitted" kube apply -f /root/limit-hot-pool.yaml || return 1
    must wait_phase limit-hot-pool "$NS" Running 90 || true
    check "the hot pod with no whole-CPU container is Running" \
        test "$(pod_phase limit-hot-pool "$NS")" = "Running"
    msg=$(pod_refusal hot-enforce) || true
    say "  $msg"
    check "the whole-CPU hot pod is refused on the same node" has_text "$msg" "node contract failed"
    drop_pods limit-hot-pool hot-enforce

    say "== 10. cpu-partition needs ergon.io/shared-millicpus =="
    msg=$(pod_refusal limit-partition) || true
    say "  $msg"
    check "cpu-partition alone is refused" has_text "$msg" "needs ergon.io/shared-millicpus"
    drop_pods limit-partition
    return $step_failed
}

# kube_in is used by step 14: pipe a host file into kubectl on the node.
kube_in() {
    local file=$1
    shift
    docker exec -i "$NODE" kubectl --kubeconfig /etc/kubernetes/admin.conf "$@" <"$file"
}

# ================================================================ main

say "ergon-shared-cpus e2e on kind"
say "module root: $ROOT"
say "docker server: $(docker version --format '{{.Server.Version}}' 2>/dev/null || echo '?')"

pre_images=$(docker images --format '{{.Repository}}:{{.Tag}}' | sort)
pre_containers=$(docker ps -a --format '{{.Names}}' | sort)
pre_volumes=$(docker volume ls --format '{{.Name}}' | sort)

run_step 0 "preflight: at least 8 CPUs" step_preflight
run_step 1 "unit tests, build images, kind load" step1_build_load
run_step 2 "deploy namespace, ConfigMap, DaemonSet" step2_deploy
run_step 3 "node allocatable = 4000" step3_allocatable
run_step 4 "pod A layout and env" step4_pod_a
run_step 5 "hook effect: PID 1, pthread, 1000 samples" step5_hook_effect
run_step 6 "pin by index (C and Rust)" step6_pin_by_index
run_step 7 "ergon-cpus --env translation and refusals" step7_ergon_cpus
run_step 8 "kubelet restart keeps the union" step8_kubelet_restart
run_step 9 "plugin down: harm and fail closed" step9_plugin_down
run_step 10 "plugin back: Synchronize re-widens" step10_plugin_back
run_step 11 "balance over shared CPUs" step11_balance
run_step 12 "admission refusals" step12_refusals
run_step 13 "scheduler: 4001 is Pending" step13_scheduler
run_step 14 "API: 500m is not an integer" step14_api_integer
run_step 15 "opt-out keeps the whole cpuset" step15_opt_out
run_step 16 "annotation fallback" step16_fallback
run_step 17 "capacity: oversubscription 50 = 100000" step17_capacity
run_step 18 "plugin outages: detect, NotReady, recover (timed)" step18_outage_cycles
run_step 19 "burst: two device plugins, refusals, restarts, IDs, memory" step19_burst
run_step 20 "events: off, enforce, warn, token follows the setting" step20_events
run_step 21 "SMT node contract: whole cores and full-pcpus-only (SKIP without SMT)" step21_smt_contract
run_step 22 "what older images did not do" step22_limits

say ""
say "================ summary ================"
printf '%s\n' "${results[@]}"
say "fails: $fails"
say "plugin image size: $(docker image inspect "$PLUGIN_IMAGE" --format '{{.Size}}' 2>/dev/null || echo n/a) bytes"
say "test image size:   $(docker image inspect "$TEST_IMAGE" --format '{{.Size}}' 2>/dev/null || echo n/a) bytes"
if (( fails > 0 )); then
    say "e2e: FAIL"
    exit 1
fi
say "e2e: PASS"
