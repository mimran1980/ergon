#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# End-to-end proof of k8s/ergo-aeron on a throwaway kind cluster: a real media
# driver and publisher in one pod, ergo-aeron in others. Needs Linux, docker,
# buildx, kind, kubectl and script(1). It keeps its own kubeconfig, refuses a
# cluster or image tag that already exists, and on every exit deletes only the
# cluster it created and the images it built.
#
#   k8s/ergo-aeron/e2e.sh            BUILDER=<buildx builder> to choose one
# No pipefail: `... | head` would end the run on the writer's SIGPIPE.
set -eu

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
CLUSTER=${CLUSTER:-ergon-k8sdebug}
IMG=$CLUSTER/ergo-aeron:e2e
FIXTURE=$CLUSTER/fixture:e2e
TMP=$(mktemp -d)
export KUBECONFIG=$TMP/kubeconfig
NS=ergo-aeron
failed=0
created=0
built=()

cleanup() {
    local rc=$? img
    set +e
    if [ "$created" = 1 ]; then
        kind delete cluster --name "$CLUSTER" || { echo "kind cluster $CLUSTER NOT deleted" >&2; rc=1; }
    fi
    for img in ${built[@]+"${built[@]}"}; do
        docker image rm "$img" >/dev/null || { echo "image $img NOT removed" >&2; rc=1; }
    done
    rm -r "$TMP"
    exit "$rc"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# Never take over a cluster or an image tag: cleanup would delete it. A listing
# that fails ends the run.
no_cluster() {
    local all
    all=$(kind get clusters)
    if grep -Fqx -- "$CLUSTER" <<<"$all"; then
        echo "kind cluster $CLUSTER already exists; set CLUSTER=<new name>" >&2
        exit 2
    fi
}
no_image() {
    local id
    id=$(docker image ls -q "$1")
    if [ -n "$id" ]; then
        echo "image $1 already exists; set CLUSTER=<new name>" >&2
        exit 2
    fi
}
no_cluster
no_image "$IMG"
no_image "$FIXTURE"

say() { printf '\n### %s\n' "$*"; }
check() { # check "what" command...
    local what=$1
    shift
    if "$@"; then echo "PASS: $what"; else echo "FAIL: $what"; failed=1; fi
}
has() { grep -q -e "$1" <<<"$2"; }

say "build"
printf '%s\n' "$(cat "$HERE/Dockerfile")" '
FROM build AS fixture-build
RUN cargo build --release --locked -p ergo-aeron-tools --no-default-features --features cli,tui,static --example fixture_driver
FROM debian:trixie-slim AS fixture
COPY --from=fixture-build /src/target/release/examples/fixture_driver /usr/local/bin/' >"$TMP/Dockerfile"
cp "$HERE/Dockerfile.dockerignore" "$TMP/Dockerfile.dockerignore"
build() { docker buildx build ${BUILDER:+--builder "$BUILDER"} --load --progress=plain "$@" "$ROOT"; }
build -f "$HERE/Dockerfile" -t "$IMG"
built+=("$IMG")
build -f "$TMP/Dockerfile" --target fixture -t "$FIXTURE"
built+=("$FIXTURE")
docker run --rm "$IMG" sh -c 'ldd /usr/local/bin/ergo-aeron; ergo-aeron --version'
docker image ls --format '{{.Repository}}:{{.Tag}} {{.Size}}' | grep "^$CLUSTER/"

say "cluster"
printf '%s\n' 'kind: Cluster' 'apiVersion: kind.x-k8s.io/v1alpha4' 'nodes:' \
    '  - role: control-plane' '  - role: worker' '  - role: worker' >"$TMP/kind.yaml"
no_cluster # again: the build took minutes
# A failed `kind create` removes its own nodes, so the cluster is ours to delete
# only once it succeeds.
# shortcut: an interrupt during the create can leave it; delete it by name.
kind create cluster --name "$CLUSTER" --config "$TMP/kind.yaml" --kubeconfig "$KUBECONFIG" --wait 180s
created=1
kind load docker-image --name "$CLUSTER" "$IMG" "$FIXTURE"
kubectl version
W1=$CLUSTER-worker
W2=$CLUSTER-worker2
# A kind node's /dev/shm is Docker's 64 MB; a driver and its logs need more.
for n in "$W1" "$W2"; do docker exec "$n" sh -c 'mount -o remount,size=512m /dev/shm && mkdir -p /dev/shm/aeron && chmod 1777 /dev/shm/aeron; df -h /dev/shm | tail -1'; done
cp "$HERE/kubectl-aeron" "$TMP/kubectl-aeron"
export PATH=$TMP:$PATH

say "DaemonSet first, no driver yet"
kubectl create namespace $NS
kubectl -n $NS create configmap ergo-aeron-schemas --from-file="$ROOT/sbe/tests/fixtures/schemas/car.xml"
sed "s|image: ergo-aeron:local|image: $IMG|" "$HERE/daemonset.yaml" | kubectl apply -f -
rollout() { kubectl -n $NS rollout status ds/ergo-aeron --timeout=120s; }
rollout
qos=$(kubectl -n $NS get pods -o 'jsonpath={.items[*].status.qosClass}')
check "QoS is Burstable ($qos)" [ "$qos" = "Burstable Burstable" ]
kubectl aeron nodes
set +e
out=$(kubectl aeron health 2>&1); rc=$?
set -e
echo "$out"
check "health with no driver exits 2 ($rc) and visits both nodes" test "$rc" = 2 -a "$(grep -c '^== ' <<<"$out")" = 2

driver() { # driver UMASK [VOLUME]: (re)start the driver pod, uid and gid 1500, on W1
    local volume=${2:-'hostPath: {path: /dev/shm/aeron, type: Directory}'}
    kubectl delete pod driver --ignore-not-found --wait >/dev/null
    docker exec "$W1" sh -c 'rm -rf /dev/shm/aeron/driver'
    kubectl apply -f - >/dev/null <<YAML
apiVersion: v1
kind: Pod
metadata: {name: driver}
spec:
  nodeName: $W1
  terminationGracePeriodSeconds: 1
  securityContext: {runAsUser: 1500, runAsGroup: 1500, fsGroup: 1500}
  containers:
    - name: driver
      image: $FIXTURE
      command: [sh, -c, "umask $1; exec fixture_driver /dev/shm/aeron/driver"]
      volumeMounts: [{name: aeron, mountPath: /dev/shm/aeron}]
  volumes: [{name: aeron, $volume}]
YAML
    kubectl wait pod/driver --for=condition=Ready --timeout=120s >/dev/null
    for _ in $(seq 30); do
        has '^driver in' "$(kubectl logs driver 2>/dev/null)" && return 0
        sleep 1
    done
    kubectl logs driver
    return 1
}
show_modes() {
    kubectl exec driver -- sh -c 'cd /dev/shm/aeron && stat -c "%A %u:%g %n" driver driver/cnc.dat driver/loss-report.dat driver/publications driver/publications/*'
}
viewer() { kubectl -n $NS get pod -l app=ergo-aeron --field-selector "spec.nodeName=$W1" -o 'jsonpath={.items[0].metadata.name}'; }
reads() { has '"stream_id":1002' "$(kubectl aeron streams "$W1" --format json 2>&1)"; }
decodes() { # decodes SCHEMA: three live messages through --follow
    local out
    out=$(ERGO_AERON_TIMEOUT=10 timeout 30 kubectl aeron messages "$W1" --stream 1002 --schema "$1" --follow --format compact 2>&1 | head -n 3)
    echo "$out" | cut -c1-200
    [ "$(grep -c serialNumber <<<"$out")" = 3 ]
}

say "driver starts (umask 022), read-only viewer, another uid"
driver 022
show_modes
kubectl -n $NS exec "$(viewer)" -- sh -c 'id; grep " /aeron " /proc/mounts'
set +e
out=$(kubectl aeron health 2>&1); rc=$?
set -e
echo "$out" | cut -c1-200
echo "kubectl aeron health exit: $rc"
check "health of the driver's node is OK" has '"verdict":"OK"' "$out"
health() { # health EXPECTED "what" [ENV=VALUE...] -- ARGS...
    local want=$1 what=$2 vars=() rc=0
    shift 2
    while [ "$1" != -- ]; do
        vars+=("$1")
        shift
    done
    shift
    out=$(env ${vars[@]+"${vars[@]}"} kubectl-aeron health "$@" 2>&1) || rc=$?
    echo "$out" | cut -c1-200
    check "$what: exit $want (got $rc)" [ "$rc" = "$want" ]
}
health 0 "health NODE of a running driver" -- "$W1"
check "and visits only that node" [ "$(grep -c '^== ' <<<"$out")" = 0 ]
health 2 "health cut off by ERGO_AERON_TIMEOUT" ERGO_AERON_TIMEOUT=1 -- "$W1" --between 5000
out=$(ERGO_AERON_NAMESPACE=nowhere kubectl aeron streams "$W1" 2>&1 || true)
check "ERGO_AERON_NAMESPACE is used" has 'no running ergo-aeron pod' "$out"
signal_driver() {
    docker exec "$W1" sh -c "for p in /proc/[0-9]*; do [ \"\$(cat \$p/comm 2>/dev/null)\" != fixture_driver ] || kill -$1 \${p#/proc/}; done"
}
signal_driver STOP
sleep 15 # past the driver's 10 s liveness timeout
health 1 "health of a stopped driver" -- "$W1"
check "and says ALARM" has '"verdict":"ALARM"' "$out"
signal_driver CONT
kubectl aeron streams "$W1" --format table
kubectl aeron counters "$W1" --format table | head -n 12
kubectl aeron errors "$W1" --format table | cut -c1-200 | head -n 6
kubectl aeron driver "$W1" --format table | head -n 12
check "loss reads" kubectl aeron loss "$W1" --format table
kubectl aeron log "$W1" --stream 1002 --dump 64 --format table | head -n 8 | cut -c1-200
check "streams read" reads
check "counters read" has 'Bytes sent' "$(kubectl aeron counters "$W1" --format table)"
check "messages --follow, schema from the ConfigMap" decodes /schemas/car.xml
kubectl cp "$ROOT/sbe/tests/fixtures/schemas/car.xml" "$NS/$(viewer):/tmp/copied.xml"
check "messages --follow, schema copied with kubectl cp" decodes /tmp/copied.xml
check "messages --follow, the ConfigMap directory as --schema" decodes /schemas

say "a followed stream with no terminal does not stay in the pod"
running() { kubectl -n $NS exec "$(viewer)" -- sh -c 'cat /proc/[0-9]*/comm | grep -c ^ergo-aeron$ || true'; }
sleep 12 # the runs above end
decodes /schemas/car.xml >/dev/null
left=$(running)
check "a pipe that closed left the follow running in the pod ($left)" [ "$left" -gt 0 ]
sleep 12
left=$(running)
check "nothing left after ERGO_AERON_TIMEOUT ($left running)" [ "$left" = 0 ]
(sleep 6; printf '\003') | timeout 30 script -qfec "TERM=xterm kubectl aeron messages $W1 --stream 1002 --follow" "$TMP/follow.log" >/dev/null || true
sleep 2
left=$(running)
check "Ctrl-C at a terminal stops a --follow in the pod ($left running)" [ "$left" = 0 ]
check "and it had been following" [ "$(wc -l <"$TMP/follow.log")" -gt 20 ]

say "tui under a pty"
(sleep 6; printf q) | timeout 30 script -qfec "stty rows 30 cols 150; TERM=xterm kubectl aeron tui $W1" "$TMP/tui.log" >/dev/null || echo "script exit $?"
check "tui drew the stream table" grep -a -q 'Streams' "$TMP/tui.log"
check "tui shows the read-only mark" grep -a -q 'READ' "$TMP/tui.log"

say "driver restarts"
before=$(kubectl aeron driver "$W1" --format json | grep -o '"start_ms":[0-9]*' | head -n 1)
driver 022
after=$(kubectl aeron driver "$W1" --format json | grep -o '"start_ms":[0-9]*' | head -n 1)
check "the same viewer pod sees the new driver ($before -> $after)" [ "$before" != "$after" ]

patch() { kubectl -n $NS patch ds ergo-aeron --type=merge -p "{\"spec\":{\"template\":{\"spec\":{\"securityContext\":$1}}}}" >/dev/null && rollout >/dev/null; }

say "umask 027: group only"
driver 027
show_modes
out=$(kubectl aeron streams "$W1" 2>&1 || true); echo "$out" | cut -c1-200
check "uid 65534 cannot read" has 'cannot read the Aeron driver' "$out"
check "and is told of a CnC timeout, not a permission" has 'Timed out waiting for CnC file' "$out"
patch '{"supplementalGroups":[1500]}'
check "supplementalGroups: [driver gid] reads" reads
check "and decodes" decodes /schemas/car.xml
patch '{"supplementalGroups":null}'

say "umask 077: owner only"
driver 077
show_modes
out=$(kubectl aeron streams "$W1" 2>&1 || true); echo "$out" | cut -c1-200
check "uid 65534 cannot read" has 'cannot read the Aeron driver' "$out"
patch '{"supplementalGroups":[1500]}'
out=$(kubectl aeron streams "$W1" 2>&1 || true)
check "the group is not enough" has 'cannot read the Aeron driver' "$out"
patch '{"supplementalGroups":null,"runAsUser":1500,"runAsGroup":1500}'
check "runAsUser: driver uid reads" reads
check "and decodes" decodes /schemas/car.xml

say "writes fail, even as the owner of the files"
out=$(kubectl -n $NS exec "$(viewer)" -- sh -c 'id; touch /aeron/driver/x; echo x >>/aeron/driver/cnc.dat; rm /aeron/driver/loss-report.dat' 2>&1 || true)
echo "$out"
check "three writes refused as read-only file system" [ "$(grep -c 'Read-only file system' <<<"$out")" = 3 ]
start() { kubectl aeron driver "$W1" --format json | grep -o '"start_ms":[0-9]*' | head -n 1 | cut -d: -f2; }
before=$(start)
set +e
out=$(kubectl -n $NS exec "$(viewer)" -- env XDG_STATE_HOME=/tmp ergo-aeron --no-history driver terminate --write --confirm "1@$before" 2>&1); rc=$?
set -e
echo "$out" | cut -c1-250
check "driver terminate is refused (exit $rc), the driver runs on" test "$rc" != 0 -a "$(start)" = "$before"
check "because the mount is read-only" has 'Read-only file system' "$out"
patch '{"runAsUser":65534,"runAsGroup":65534}'

say "why the parent is mounted: a mount of the driver directory itself"
driver 022
kubectl apply -f - >/dev/null <<YAML
apiVersion: v1
kind: Pod
metadata: {name: direct}
spec:
  nodeName: $W1
  terminationGracePeriodSeconds: 1
  containers:
    - name: c
      image: $IMG
      volumeMounts: [{name: d, mountPath: /d, readOnly: true}]
  volumes: [{name: d, hostPath: {path: /dev/shm/aeron/driver, type: Directory}}]
YAML
kubectl wait pod/direct --for=condition=Ready --timeout=120s >/dev/null
kubectl exec direct -- ergo-aeron --no-history --aeron-dir /d streams --format table | head -n 3
driver 022
out=$(kubectl exec direct -- ergo-aeron --no-history --aeron-dir /d health 2>&1 || true); echo "$out" | head -n 5
check "a direct mount is stale after a driver restart" has 'cannot read the Aeron driver\|driver gone' "$out"
check "the parent mount still reads" reads
kubectl delete pod direct --wait >/dev/null

say "emptyDir driver: kubectl debug node/"
debug_start() {
    kubectl debug "node/$W1" --image="$IMG" --image-pull-policy=IfNotPresent --profile=general -- sleep 600 2>&1 | grep -o 'node-debugger-[a-z0-9-]*' | head -n 1
}
empty='emptyDir: {medium: Memory}'
driver 022 "$empty"
uid=$(kubectl get pod driver -o 'jsonpath={.metadata.uid}')
dir="/host/var/lib/kubelet/pods/$uid/volumes/kubernetes.io~empty-dir/aeron/driver"
dbg=$(debug_start)
kubectl wait "pod/$dbg" --for=condition=Ready --timeout=120s >/dev/null
echo "$dir"
kubectl cp "$ROOT/sbe/tests/fixtures/schemas/car.xml" "$dbg:/tmp/car.xml"
kubectl exec "$dbg" -- ergo-aeron --no-history --aeron-dir "$dir" streams --format table
out=$(timeout 30 kubectl exec "$dbg" -- ergo-aeron --no-history --aeron-dir "$dir" messages --stream 1002 --schema /tmp/car.xml --follow --format compact 2>&1 | head -n 3)
echo "$out" | cut -c1-200
check "kubectl debug node/ reads and decodes an emptyDir driver" [ "$(grep -c serialNumber <<<"$out")" = 3 ]
out=$(kubectl exec "$dbg" -- sh -c 'grep " /host " /proc/mounts')
check "/host is mounted writable" has ' /host [a-z0-9]* rw,' "$out"
# The book's own command: no subcommand opens the terminal UI.
(sleep 6; printf q) | timeout 30 script -qfec "stty rows 30 cols 150; kubectl exec -it $dbg -- env TERM=xterm ergo-aeron --aeron-dir '$dir'" "$TMP/debug-tui.log" >/dev/null || echo "script exit $?"
check "the debug pod's tui draws the stream table" grep -a -q 'Streams' "$TMP/debug-tui.log"
driver 022 "$empty" # a new pod, after the debug pod started
uid=$(kubectl get pod driver -o 'jsonpath={.metadata.uid}')
dir="/host/var/lib/kubelet/pods/$uid/volumes/kubernetes.io~empty-dir/aeron/driver"
out=$(kubectl exec "$dbg" -- ergo-aeron --no-history --aeron-dir "$dir" streams --format table 2>&1 || true)
echo "$out" | head -n 3 | cut -c1-200
check "a driver pod newer than the debug pod is not seen" has 'cannot read the Aeron driver' "$out"
kubectl delete pod "$dbg" --wait >/dev/null

say "result"
[ "$failed" = 0 ] && echo "ALL PASS" || echo "FAILURES"
exit "$failed"
