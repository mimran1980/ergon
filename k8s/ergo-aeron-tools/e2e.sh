#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# End-to-end proof of k8s/ergo-aeron-tools on a throwaway kind cluster: a real media
# driver and publisher in one pod, ergo-aeron-tools in others. Needs Linux, docker,
# buildx, kind, kubectl and script(1). It keeps its own kubeconfig, refuses a
# cluster or image tag that already exists, and on every exit deletes only the
# cluster it created and the images it built.
#
#   k8s/ergo-aeron-tools/e2e.sh            BUILDER=<buildx builder> to choose one
# No pipefail: `... | head` would end the run on the writer's SIGPIPE.
set -eu

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
CLUSTER=${CLUSTER:-ergon-k8sdebug}
IMG=$CLUSTER/ergo-aeron-tools:e2e
FIXTURE=$CLUSTER/fixture:e2e
TMP=$(mktemp -d)
export KUBECONFIG=$TMP/kubeconfig
NS=ergo-aeron-tools
# Linux exposes at most 15 bytes of the executable name in /proc/PID/comm.
tool_comm=$(printf '%.15s' ergo-aeron-tools)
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
# An example is built with the dev-dependencies of the crate, which turn on its
# test seams, and the lib refuses those in a release build: a debug build.
RUN cargo build --locked -p ergo-aeron-tools --no-default-features --features cli,tui --example fixture_driver
FROM debian:trixie-slim AS fixture
COPY --from=fixture-build /src/target/debug/examples/fixture_driver /usr/local/bin/' >"$TMP/Dockerfile"
cp "$HERE/Dockerfile.dockerignore" "$TMP/Dockerfile.dockerignore"
build() { docker buildx build ${BUILDER:+--builder "$BUILDER"} --load --progress=plain "$@" "$ROOT"; }
build -f "$HERE/Dockerfile" -t "$IMG"
built+=("$IMG")
build -f "$TMP/Dockerfile" --target fixture -t "$FIXTURE"
built+=("$FIXTURE")
docker run --rm "$IMG" sh -c 'ldd /usr/local/bin/ergo-aeron-tools; ergo-aeron-tools --version'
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
kubectl -n $NS create configmap ergo-aeron-tools-schemas --from-file="$ROOT/sbe/tests/fixtures/schemas/car.xml"
sed "s|image: ergo-aeron-tools:local|image: $IMG|" "$HERE/daemonset.yaml" | kubectl apply -f -
rollout() { kubectl -n $NS rollout status ds/ergo-aeron-tools --timeout=120s; }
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
    local pod=${POD:-driver} node=${NODE:-$W1} sub=${SUB:-driver}
    kubectl delete pod "$pod" --ignore-not-found --wait >/dev/null
    docker exec "$node" rm -rf "/dev/shm/aeron/$sub"
    kubectl apply -f - >/dev/null <<YAML
apiVersion: v1
kind: Pod
metadata: {name: $pod}
spec:
  nodeName: $node
  terminationGracePeriodSeconds: 1
  securityContext: {runAsUser: 1500, runAsGroup: 1500, fsGroup: 1500}
  containers:
    - name: driver
      image: $FIXTURE
      command: [sh, -c, "umask $1; exec fixture_driver /dev/shm/aeron/$sub"]
      volumeMounts: [{name: aeron, mountPath: /dev/shm/aeron}]
  volumes: [{name: aeron, $volume}]
YAML
    kubectl wait "pod/$pod" --for=condition=Ready --timeout=120s >/dev/null
    for _ in $(seq 30); do
        has '^driver in' "$(kubectl logs "$pod" 2>/dev/null)" && return 0
        sleep 1
    done
    kubectl logs "$pod"
    return 1
}
show_modes() {
    kubectl exec driver -- sh -c 'cd /dev/shm/aeron && stat -c "%A %u:%g %n" driver driver/cnc.dat driver/loss-report.dat driver/publications driver/publications/*'
}
viewer() { kubectl -n $NS get pod -l app=ergo-aeron-tools --field-selector "spec.nodeName=$W1" -o 'jsonpath={.items[0].metadata.name}'; }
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
# The fixture driver holds one subscriber back (an IPC publisher at its limit) and
# logs one refused endpoint (driver errors counter): a running one is WARN, not OK.
check "health of the driver's node is WARN" has '"verdict":"WARN"' "$out"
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
check "ERGO_AERON_NAMESPACE is used" has 'no running ergo-aeron-tools pod' "$out"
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
running() {
    kubectl -n $NS exec "$(viewer)" -- sh -c 'cat /proc/[0-9]*/comm | grep -Fxc "$1" || true' sh "$tool_comm"
}
sleep 18 # the runs above end: their 10 s, and 5 s more if stuck writing
decodes /schemas/car.xml >/dev/null
left=$(running)
check "a pipe that closed left the follow running in the pod ($left)" [ "$left" -gt 0 ]
sleep 18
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

patch() { kubectl -n $NS patch ds ergo-aeron-tools --type=merge -p "{\"spec\":{\"template\":{\"spec\":{\"securityContext\":$1}}}}" >/dev/null && rollout >/dev/null; }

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
out=$(kubectl -n $NS exec "$(viewer)" -- env XDG_STATE_HOME=/tmp ergo-aeron-tools --no-history driver terminate --write --confirm "1@$before" 2>&1); rc=$?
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
kubectl exec direct -- ergo-aeron-tools --no-history --aeron-dir /d streams --format table | head -n 3
driver 022
out=$(kubectl exec direct -- ergo-aeron-tools --no-history --aeron-dir /d health 2>&1 || true); echo "$out" | head -n 5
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
kubectl exec "$dbg" -- ergo-aeron-tools --no-history --aeron-dir "$dir" streams --format table
out=$(timeout 30 kubectl exec "$dbg" -- ergo-aeron-tools --no-history --aeron-dir "$dir" messages --stream 1002 --schema /tmp/car.xml --follow --format compact 2>&1 | head -n 3)
echo "$out" | cut -c1-200
check "kubectl debug node/ reads and decodes an emptyDir driver" [ "$(grep -c serialNumber <<<"$out")" = 3 ]
out=$(kubectl exec "$dbg" -- sh -c 'grep " /host " /proc/mounts')
check "/host is mounted writable" has ' /host [a-z0-9]* rw,' "$out"
# The book's own command: no subcommand opens the terminal UI.
(sleep 6; printf q) | timeout 30 script -qfec "stty rows 30 cols 150; kubectl exec -it $dbg -- env TERM=xterm ergo-aeron-tools --aeron-dir '$dir'" "$TMP/debug-tui.log" >/dev/null || echo "script exit $?"
check "the debug pod's tui draws the stream table" grep -a -q 'Streams' "$TMP/debug-tui.log"
driver 022 "$empty" # a new pod, after the debug pod started
uid=$(kubectl get pod driver -o 'jsonpath={.metadata.uid}')
dir="/host/var/lib/kubelet/pods/$uid/volumes/kubernetes.io~empty-dir/aeron/driver"
out=$(kubectl exec "$dbg" -- ergo-aeron-tools --no-history --aeron-dir "$dir" streams --format table 2>&1 || true)
echo "$out" | head -n 3 | cut -c1-200
check "a driver pod newer than the debug pod is not seen" has 'cannot read the Aeron driver' "$out"
kubectl delete pod "$dbg" --wait >/dev/null

say "overview and picker: two drivers on one node, one on the other"
kubectl delete pod driver --wait >/dev/null
for n in "$W1" "$W2"; do docker exec "$n" sh -c 'rm -rf /dev/shm/aeron/*'; done
rollout >/dev/null
driver 022
POD=driver2 SUB=driver2 driver 022
POD=driver3 NODE=$W2 driver 022
sleep 5
overview() { # overview EXPECTED "what": sets $out
    local rc=0
    out=$(kubectl aeron overview 2>"$TMP/overview.err") || rc=$?
    echo "--- overview: $2 (exit $rc)"
    echo "$out"
    cat "$TMP/overview.err"
    check "overview, $2: exit $1 (got $rc)" [ "$rc" = "$1" ]
}
# cell NODE DRIVER COLUMN-NUMBER
cell() { awk -v n="$1" -v d="$2" -v c="$3" '$1 == n && $2 == d { print $c }' <<<"$out"; }
# Nothing the plugin runs is left in any viewer pod.
left_in_pods() {
    local pod
    for pod in $(kubectl -n $NS get pod -l app=ergo-aeron-tools --field-selector status.phase=Running -o 'jsonpath={.items[*].metadata.name}'); do
        kubectl -n $NS exec "$pod" -- sh -c 'cat /proc/[0-9]*/comm' |
            grep -Fx -e "$tool_comm" -e timeout -e bash -e awk || true
    done
}
nothing_left() {
    local left
    left=$(left_in_pods)
    check "$1: nothing left running in the viewer pods (${left//$'\n'/ })" [ -z "$left" ]
}
overview 0 "all readable"
check "three drivers, a row each" [ "$(grep -c ' driver' <<<"$(tail -n +2 <<<"$out")")" = 3 ]
# Each count against the subcommand it comes from, on the same driver.
for d in driver driver2; do
    count() { kubectl aeron "$@" --aeron-dir "/aeron/$d" --format json </dev/null | grep -c .; true; }
    s=$(count streams "$W1")
    c=$(kubectl aeron counters "$W1" --type 11 --aeron-dir "/aeron/$d" --format json | grep -c . || true)
    e=$(count errors "$W1")
    l=$(count loss "$W1")
    got="$(cell "$W1" $d 4) $(cell "$W1" $d 5) $(cell "$W1" $d 6) $(cell "$W1" $d 7)"
    check "$d: streams clients errors loss are the subcommands' ($got = $s $c $e $l)" [ "$got" = "$s $c $e $l" ]
done
check "the fixture's one client is counted once" [ "$(cell "$W1" driver 5)" = 1 ]
check "the held subscriber shows as behind (a positive number, not 0 or -)" has '^[1-9][0-9]*$' "$(cell "$W1" driver 8)"
nothing_left "after overview"
out=$(kubectl aeron </dev/null 2>/dev/null)
check "no terminal: kubectl aeron prints the overview, no prompt" has "^$W2 " "$out"
check "and asks nothing" [ "$(grep -c 'pick a driver' <<<"$out")" = 0 ]

signal_driver STOP
sleep 15
overview 1 "the first node's drivers stopped"
check "both are ALARM, the other node's is not (WARN, as the running fixture is)" [ "$(cell "$W1" driver 3) $(cell "$W1" driver2 3) $(cell "$W2" driver 3)" = "ALARM ALARM WARN" ]
signal_driver CONT
sleep 3
nothing_left "after an ALARM overview"

POD=locked SUB=locked driver 077
sleep 3
overview 2 "one driver the viewer cannot read"
check "it is a row" [ "$(cell "$W1" locked 3)" = UNREADABLE ]
check "the others still read (a running fixture is WARN)" [ "$(cell "$W2" driver 3)" = WARN ]

out=$(ERGO_AERON_TIMEOUT=2 kubectl aeron overview 2>&1 || true)
echo "--- overview with ERGO_AERON_TIMEOUT=2"
echo "$out"
# `locked` is unreadable anyway: only this message says the limit cut a row off.
check "rows cut off by the time limit are shown, with the reason" has "no answer in the node's 2 seconds" "$out"
sleep 6
nothing_left "after a cut-off overview"
timeout 2 kubectl aeron overview >/dev/null 2>&1 || echo "killed the client: $?"
sleep 20
nothing_left "after kubectl was killed mid-overview"

: >"$TMP/pick.log"
waitfor() { # waitfor TEXT TIMES: until the picker has drawn it
    for _ in $(seq 90); do
        [ "$(grep -a -c "$1" "$TMP/pick.log")" -ge "$2" ] && return
        sleep 1
    done
}
rc=0
(waitfor 'pick a driver' 1; echo 1; waitfor Streams 1; sleep 3; printf q; waitfor 'pick a driver' 2; echo q) |
    timeout 200 script -qfec "stty rows 30 cols 150; TERM=xterm kubectl aeron" "$TMP/pick.log" >/dev/null || rc=$?
check "the picker exits 0 on q (got $rc)" [ "$rc" = 0 ]
sed 's/\x1b\][^\x07]*\x07//g; s/\x1b\[[0-9;?]*[a-zA-Z]//g; s/\x1b[()=>][0-9A-Za-z]\?//g; s/\r//g' "$TMP/pick.log" >"$TMP/pick.txt"
echo "--- picker transcript (the terminal UI's own screen cut to its first lines)"
grep -a -E '^(#|[0-9] |pick a driver|kubectl aeron:)' "$TMP/pick.txt" || true
check "the picker listed twice: before and after the terminal UI" [ "$(grep -a -c 'pick a driver' "$TMP/pick.txt")" = 2 ]
check "and the terminal UI drew in between" grep -a -q 'Streams' "$TMP/pick.txt"
nothing_left "after the picker"

docker exec "$W2" mv /dev/shm/aeron /dev/shm/aeron.away
kubectl -n $NS delete pod -l app=ergo-aeron-tools --field-selector "spec.nodeName=$W2" --wait >/dev/null
sleep 5
overview 2 "a node whose viewer is not running"
check "it is a row" [ "$(cell "$W2" - 3)" = UNREADABLE ]

say "production safe mode"
out=$(kubectl aeron streams "$W1" 2>&1)
check "a kind context is not production" [ "$(grep -c 'SAFE MODE' <<<"$out")" = 0 ]
rc=0
out=$(ERGO_AERON_PROD_PATTERNS=KIND- kubectl aeron streams "$W1" --write 2>&1) || rc=$?
echo "$out" | cut -c1-200
check "the refusal exits 2 ($rc)" [ "$rc" = 2 ]
check "the real context name is matched, any case" has 'context name matches "KIND-"' "$out"
check "and --write is refused" has 'SAFE MODE refuses --write' "$out"
out=$(ERGO_AERON_PROD_PATTERNS=127.0. kubectl aeron streams "$W1" 2>&1 >/dev/null)
check "the real API server host is matched and not printed" has 'API server host matches "127.0."' "$out"
check "(not printed)" [ "$(grep -c '127\.0\.0\.1' <<<"$out")" = 0 ]
name=$(kubectl -n $NS exec "$(viewer)" -- sh -c 'echo "$NODE_NAME"')
check "the DaemonSet gives the pod its NODE_NAME ($name)" [ "$name" = "$W1" ]
# What ergo-aeron-tools in the pod is told, read from the running process.
told() { # told [ENV=VALUE...]: the safe mode variables of a followed stream
    env ERGO_AERON_TIMEOUT=5 "$@" kubectl aeron messages "$W1" --stream 1002 --follow >/dev/null 2>&1 &
    sleep 2
    kubectl -n $NS exec "$(viewer)" -- sh -c '
        for p in /proc/[0-9]*; do
            [ "$(cat "$p/comm" 2>/dev/null)" != "$1" ] || tr "\0" "\n" <"$p/environ"
        done
    ' sh "$tool_comm" | grep '^ERGO_AERON_' | LC_ALL=C sort | tr '\n' ' '
    wait $! || true
}
got=$(told ERGO_AERON_SAFE=1)
check "ERGO_AERON_SAFE reaches ergo-aeron-tools ($got)" [ "$got" = "ERGO_AERON_SAFE=1 " ]
got=$(told ERGO_AERON_PROD_PATTERNS=worker)
want="ERGO_AERON_PROD=node $W1 matches \"worker\" ERGO_AERON_PROD_PATTERNS=worker ERGO_AERON_SAFE=1 "
check "a matching node name reaches it as production, with the patterns ($got)" [ "$got" = "$want" ]
sleep 8
nothing_left "after followed streams ended by the time limit"
rc=0
out=$(ERGO_AERON_SAFE=1 kubectl aeron overview 2>&1) || rc=$?
echo "$out" | cut -c1-200
# `locked` and the node with no viewer are still unreadable: 2, as in a normal run.
check "overview in safe mode still reads, exit 2 as before ($rc)" [ "$rc" = 2 ]
check "and shows the node's row (a running fixture is WARN)" has "^$W1 .* WARN " "$out"
check "and says so" has 'SAFE MODE (context kind-' "$out"

say "result"
[ "$failed" = 0 ] && echo "ALL PASS" || echo "FAILURES"
exit "$failed"
