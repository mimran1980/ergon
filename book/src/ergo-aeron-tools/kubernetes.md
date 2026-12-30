# In Kubernetes

## Snapshot from your machine

```sh
ergo-aeron-tools k8s driver-0 -n lab -c ergo-aeron-tools --driver-dir /aeron/driver
ergo-aeron-tools k8s -n lab --context dev -c ergo-aeron-tools --refresh 30
ergo-aeron-tools k8s driver-0 -n lab -c ergo-aeron-tools --schema ./schemas --log-stream 1001
```

`ergo-aeron-tools k8s [POD]` uses the local `kubectl` on your PATH and its
credentials. It resolves the current context once at startup unless you give
`--context`, and all pod lookups and execs, including refreshes, name that
context. Omit the pod to pick a running pod in the selected namespace. If the
list exceeds 1 MiB or 128 pods, supply the pod name and namespace directly.

The TUI header shows **SNAPSHOT** and its age. In a pipe the command prints the
snapshot JSON.

### What exec may touch

Pod exec is off by default. Use `--container` to name an existing non-driver
container with a read-only mount of the driver's directory and the tools to
read it. Only the selected container is probed. The tool looks for directory
hints in the container spec and checks known Aeron paths on its read-only
mounts. Pass `--driver-dir /absolute/path` for other mounted paths.

`--exec-in-pod` explicitly allows exec without the read-only mount check and
overrides the refusal for `ergon.io/latency=hot` pods and for production
patterns in the context, namespace or pod name. The patterns come from
`ERGO_AERON_PROD_PATTERNS` and default to `prod`. With multiple containers,
name one with `--container` or choose one at the terminal. `--safe` and
`ERGO_AERON_SAFE=1` still refuse exec, including with `--exec-in-pod`.

The command prints the context, pod, container and opt-in before the first
exec. Exec requires `pods/exec` permission and starts processes in the selected
container's cgroup. Those processes use its CPU and memory and can contend with
a driver running there. Use the
[read-only DaemonSet or sidecar viewer](#view-a-shared-driver-mount) for live
monitoring. The snapshot command streams files to your machine and opens only
the local copies.

### What is copied

The transfer probes the available tools and reads the CnC header first. It then
batches the heartbeat, counter records and values, distinct errors and loss
report ranges. Omitted parts of `cnc.dat` are sparse. If ranged reads are
unavailable, a compatible `tar` can copy `cnc.dat` and any loss report as whole
files. That path samples up to the first MiB of each file to show its size and
estimate its transfer time. A timed-out probe ends the capture before tar
fallback. Killing the local `kubectl` may leave a process blocked in the
container if a remote mount hangs.

- `--log-stream ID`, with `--log-session ID` when needed, captures one stream's
  log metadata and retained term data. With those IDs, a local publication
  takes precedence over an image of the same session. In the snapshot viewer, a
  picked row uses its channel's log when that log is in the copy.
- `--archive` opts into the archive catalog and mark file, from a discovered
  path or `--remote-archive-dir DIR`. Add `--recording-segment ID-BASE.rec` to
  include one segment.
- Log and archive capture require ranged readers.

### Schemas

Repeat `--schema` for local files or directories, use `--schema-dir DIR` with
optional `--recursive` and `--glob`, or set the local `ERGON_SCHEMA_DIR`. The
command lists the loaded sources and schema IDs. An unloaded schema ID is shown
as an unknown message.

### Refresh and cleanup

`--refresh SECONDS` takes another read-only capture after each interval. After
failures, the interval doubles up to five minutes or the configured interval,
whichever is longer. Refresh stops after three consecutive failures and leaves
the last snapshot available.

The first capture, the one in use and any newer capture awaiting handoff are
kept in private directories under `$XDG_CACHE_HOME/ergo-aeron/snapshots`
(default `~/.cache/ergo-aeron/snapshots`). Once the viewer switches to a new
capture, the worker removes the old one unless it was the first. The command
prints the retained path when it exits.

### Limits

For a `k8s` snapshot these are upper bounds unless marked as a minimum. MiB
measures bytes in binary megabytes. An exec runs a command in the selected
container. `tar` bundles files. `--yes` accepts the larger transfer up to the
hard cap. `--refresh` sets the interval in seconds.

| What | Limit |
|---|---|
| Counters copied | the 8,192 slots a read scans (4 MiB) |
| Errors and losses copied | 2 MiB each |
| Capture | 60 s deadline, at most 24 execs |
| `tar` fallback | a combined size over 8 MiB requires `--yes`, 64 MiB is the absolute limit |
| Log term data | up to 4 MiB |
| Each named archive file | 16 MiB |
| Schema files | 64 files, 4 MiB per file |
| Schema text | 8 MiB in total |
| Estimated type expansion | 8 MiB per schema file |
| XML reads by `--schema-dir` discovery | 32 MiB |
| `--refresh` | at least 30 seconds |

## View a shared driver mount

Run `ergo-aeron-tools` in a pod on a node to see what its media driver is
publishing. It reads the driver's directory through a **read-only** mount, starts
no Aeron client and adds no subscription ([why](passive-tap.md)). The files are
in [`k8s/ergo-aeron-tools`](https://github.com/mimran1980/ergon/tree/main/k8s/ergo-aeron-tools).

Choose by volume. A `hostPath` exposes a node directory to the viewer on each
node (DaemonSet). An `emptyDir` belongs to one pod. Add a sidecar there for
repeated reads or use a debug container for one inspection. A uid identifies a
user.

| The driver's directory is | Use |
|---|---|
| a `hostPath` | the DaemonSet and [`kubectl aeron`](#use) |
| an `emptyDir`, and you can edit the driver pod | a [sidecar](#sidecar-sharing-an-emptydir) |
| an `emptyDir`, pod left as it is, driver's uid known | [`kubectl debug` on the driver pod](#kubectl-debug-on-the-driver-pod) |
| an `emptyDir`, and you may run a root pod on the node | [`kubectl debug node/`](#kubectl-debug-node) |

## Set up

```sh
# From a checkout. No JDK is needed: the image has no archive control reader.
docker build -f k8s/ergo-aeron-tools/Dockerfile -t REGISTRY/ergo-aeron-tools:TAG .
docker push REGISTRY/ergo-aeron-tools:TAG          # or: kind load docker-image ...

kubectl create namespace ergo-aeron-tools
kubectl -n ergo-aeron-tools create configmap ergo-aeron-tools-schemas --from-file=schemas/
# Set the image, hostPath, AERON_DIR and nodeSelector first.
kubectl apply -f k8s/ergo-aeron-tools/daemonset.yaml

install -m 755 k8s/ergo-aeron-tools/kubectl-aeron ~/.local/bin/   # any directory on PATH
```

## Use

```sh
kubectl aeron                            # pick a driver, open its terminal UI
kubectl aeron overview                   # one line per driver of every node
kubectl aeron nodes                      # the ergo-aeron-tools pod of each node
kubectl aeron health                     # every node, or `health NODE`
kubectl aeron tui NODE                   # the terminal UI
kubectl aeron streams NODE               # or counters, errors, loss, driver, log
kubectl aeron messages NODE --stream 1001 --schema /schemas/trade.xml --follow
```

`health` exits 0 (OK or WARN), 1 (ALARM) or 2 (unreadable, timed out, or no
running viewer pod); `kubectl exec` itself failing also exits 1. Anything after
the node goes to `ergo-aeron-tools` ([subcommands](cli.md)).
`ERGO_AERON_NAMESPACE` names another namespace.

From a terminal, Ctrl-C stops a `--follow`. With no terminal (a pipe, a
script) Kubernetes leaves the process running in the pod after `kubectl` has
gone. `messages` and `log` close the driver's files before they write, so one
stalled on a pipe nobody reads holds no `/dev/shm` space, but it still runs.
The plugin ends such a run after `ERGO_AERON_TIMEOUT` seconds (default 600), or 5
seconds later if it is stuck writing. A bare `kubectl exec` has no such bound;
`kubectl -n ergo-aeron-tools delete pod POD` clears what is left.
Listing the pods gives up after 30 seconds.

Use a ConfigMap to distribute schemas or copy one file for a temporary test.
`POD` names the viewer. Give `--schema` a path inside that pod.

| Way | `--schema` |
|---|---|
| the `ergo-aeron-tools-schemas` ConfigMap (at most 1 MiB, optional) | none needed: the DaemonSet sets `ERGON_SCHEMA_DIR=/schemas`, which is read when no `--schema` is given ([Live messages](messages.md#schemas-without-a-flag)); or `/schemas`, or one file in it |
| `kubectl cp trade.xml ergo-aeron-tools/POD:/tmp/trade.xml` (gone with the pod) | `/tmp/trade.xml` |

### Overview and picker

```text
NODE     DRIVER   HEALTH STREAMS CLIENTS ERRORS LOSS BEHIND
node-a   driver   OK          12       5      0    0    0 B
node-b   driver   WARN         8       3      2    0   4 MB
node-b   driver2  OK           1       1      0    0    0 B
```

Every node with a viewer pod, and on it every directory beside `AERON_DIR`
(under the mounted parent): each is taken to be a driver's.

Read each `NODE` and `DRIVER` pair separately. `OK` means no alert, `WARN` needs
investigation, `ALARM` indicates a fault and `UNREADABLE` means the check
failed. More lag or new errors merit attention. Stream and client counts depend
on load. The last column names the source command.

| Column | Is | From |
|---|---|---|
| `HEALTH` | `OK`, `WARN`, `ALARM` or `UNREADABLE`; `health NODE --aeron-dir /aeron/DRIVER` gives the reasons | `health` |
| `STREAMS` | stream rows (stream, session and channel) | `streams` |
| `CLIENTS` | client heartbeat counters, one per client | `counters --type 11` |
| `ERRORS` | distinct errors in the error log, not how often each happened | `errors` |
| `LOSS` | rows of the loss report, not gaps or bytes | `loss` |
| `BEHIND` | the most bytes any stream's slowest subscriber is behind (KB is 1024 bytes, rounded down) | `streams` |

- The exit status is as `health`'s: 0, 1 if any driver is `ALARM`, 2 if any
  row is `UNREADABLE`; a `?` cell does not change it.
- A node or driver that cannot be read is a row, with the reason under the
  table: no running viewer pod, an unscheduled pod, no driver directory, files
  the viewer may not read, or a read that ran out of time. A directory whose
  name has characters other than `A-Za-z0-9._-` is listed (those shown as `?`)
  and not read. A `?` in one cell: that one read failed.
- It only reads: the five subcommands above, with `--no-history` and no Aeron
  client, one `kubectl exec` per node, one node and one driver at a time. In the
  pod each read ends after 10 seconds and a node's reads together after 60
  (both less if `ERGO_AERON_TIMEOUT` is smaller), so a `kubectl` that dies
  leaves nothing running for longer. A node with too many or too slow drivers for
  that shows the rest as `UNREADABLE`. On your machine the `kubectl exec` is
  cut off too where there is a `timeout` command (stock macOS has none).
- `kubectl aeron` alone numbers the rows. A number and Enter opens that
  driver's terminal UI, quitting it reads the table again, Enter alone does too,
  and `q` quits. With no terminal it prints the overview instead.

## Production safe mode

`kubectl aeron` runs `ergo-aeron-tools` with `ERGO_AERON_SAFE=1` in the pod, and
refuses `--write`, `driver terminate`, `--embedded`, `--control` (and
`--control-*`) and `replay` before any `kubectl exec`, when any of these holds:

A context selects the cluster. A production name match can apply to all nodes or
one. Use `ERGO_AERON_SAFE=1` to require read-only operation or `ERGO_AERON_PROD`
to give a reason. Any one trigger suffices.

| Safe mode is on when | Notes |
|---|---|
| the current context's name holds a production pattern | for every node |
| the name of the node addressed holds one | for that node only |
| the host of the context's API server holds one | for every node; the host only, never printed |
| `ERGO_AERON_SAFE=1` in your environment | `0` or unset does not turn a match off |
| `ERGO_AERON_PROD=REASON` in your environment | for every node; empty does nothing |
| the context or its API server cannot be read, or `kubectl` uses another context than the one judged | always, whatever the pattern list says; includes in-cluster credentials with no current context |
| `ERGO_AERON_PROD_PATTERNS` is not valid UTF-8 | always: a list that cannot be read cannot rule production out |

- `ERGO_AERON_PROD_PATTERNS` is a comma- or newline-separated list of
  substrings, matched ignoring case and surrounding space. The default is
  `prod`. Set and empty (or only separators) turns name matching off, and,
  because it is passed on, in the pod for that run too, node name included. It
  turns nothing else off: an unreadable context or address and
  `ERGO_AERON_SAFE=1` still mean safe mode.
  A name only has to hold a pattern: `non-prod` holds `prod`, so it is in safe
  mode too. That is deliberate; give your own list if it is wrong for you.
- Passive reads stay on, `messages` included.
- It says `SAFE MODE (context NAME): why` on stderr, in red on a terminal when a
  name matched or you set `ERGO_AERON_PROD` (not with `NO_COLOR`); `overview` and the
  picker also show the production rows in red.
- Every `kubectl` call names the context that was judged (`--context=NAME`),
  so switching context elsewhere does not move a picker that is already open.
  The API server's address is read again at each refresh and before a driver is
  opened, so an address changed under the same context name is judged too.
- When a name matched, the context cannot be read or you set `ERGO_AERON_PROD`, it also
  passes `ERGO_AERON_PROD=why`, so that `ergo-aeron-tools` can tell production from a run
  with only `ERGO_AERON_SAFE=1`.
- The plugin refuses arguments. What is done inside the terminal UI is for
  `ergo-aeron-tools` itself to refuse, which is what `ERGO_AERON_SAFE=1` tells it.
- A refusal goes by the argument itself: a value that is exactly `replay` or
  `terminate` is refused too.
- `ERGO_AERON_PROD_PATTERNS`, when set, is passed to `ergo-aeron-tools` in the pod,
  and replaces the pod's own for that run. The DaemonSet gives it `NODE_NAME`.
- To force it for everyone, set `ERGO_AERON_SAFE: "1"` in the DaemonSet's `env`
  ([`daemonset.yaml`](https://github.com/mimran1980/ergon/blob/main/k8s/ergo-aeron-tools/daemonset.yaml)
  has the line, commented out): `ergo-aeron-tools` itself then enforces it.

**It prevents mistakes; it is not a security boundary.** A bare `kubectl exec`
goes round the plugin, and can set the variables it likes. Control who may
`exec` into the viewer with Kubernetes RBAC.

## From another machine

Run the terminal remotely with `-t` if the tools live on `SERVER`. For local
tools, `-N` runs no remote command and `-L` forwards a local port to the
server's loopback address. `NODE` is the Kubernetes node to inspect.

| From your machine | Needs |
|---|---|
| `ssh -t SERVER 'kubectl aeron tui NODE'` | `kubectl`, the plugin and a kubeconfig on `SERVER`, all found by a non-interactive ssh command. `-t` gives the terminal UI its terminal |
| `ssh -N -L PORT:127.0.0.1:PORT SERVER`, then `kubectl aeron ...` as usual | `kubectl`, the plugin and a copy of the kubeconfig on your machine |

The second is for an API server that listens only on `SERVER`'s loopback, as
kind's does by default. `PORT` is the one in the kubeconfig's
`server: https://127.0.0.1:PORT`, and must be free on your machine; the
kubeconfig is used unchanged:

```sh
ssh SERVER 'cat KUBECONFIG_FILE' > kind.kubeconfig   # the one kind wrote on SERVER
chmod 600 kind.kubeconfig       # it is the cluster's admin credential
grep server: kind.kubeconfig    # https://127.0.0.1:PORT
ssh -N -L PORT:127.0.0.1:PORT SERVER &
KUBECONFIG=kind.kubeconfig kubectl aeron tui NODE
```

## What goes in the pod and on the node

| Where to configure it | Setting | Why |
|---|---|---|
| Pod | `hostPath` of the **parent** of the driver's directory, `readOnly: true`; `AERON_DIR` names the driver's directory under it | a driver that deletes and recreates its directory (`aeron.dir.delete.on.start`) leaves a mount of the directory itself pointing at the deleted one |
| Pod | `hostPath` `type: Directory` | `DirectoryOrCreate` would create it owned by root, which a non-root driver cannot write |
| Pod | CPU request without a matching limit: QoS `Burstable` | it runs on the [shared CPUs](../deploy/shared-cpus.md) and takes no exclusive CPU |
| Pod | non-root, `drop: [ALL]`, read-only root filesystem | reading needs nothing else |
| Driver pod | its `aeron.dir` inside a `hostPath` shared with this DaemonSet | another pod cannot see an `emptyDir` |
| Node | the parent directory exists and the driver's uid can write it | The viewer mounts an existing path and the driver must create files there |
| Node | `nodeSelector` in the DaemonSet picks the driver nodes | on a node without the directory the pod stays `ContainerCreating` |

**Never mount `/dev/shm` itself as the parent.** Aeron's default directory,
`/dev/shm/aeron-USER`, sits directly under it, and mounting it would show the
viewer every process's shared memory on the node. Give drivers a directory of
their own (`aeron.dir=/dev/shm/aeron/driver`). Whoever can `kubectl exec` into
the viewer can read everything under the mounted parent.

The namespace must allow `hostPath` volumes: the Pod Security `baseline` and
`restricted` levels refuse them.

Set `ERGO_AERON_SAFE=1` in the container to make every run refuse what could
touch the live driver (`driver terminate`, `--write`, `--embedded`, `--control`,
`replay` and the `c` key), and `ERGO_AERON_PROD=REASON` to mark it production
too ([safe mode](modes.md#safe-mode)). The container's own user can unset
them, so this guards against mistakes only; restrict `kubectl exec` with RBAC
to restrict who can run it.

## File permissions

Aeron's C driver creates its files through its umask. The viewer must be able
to read them:

The octal mask removes permissions at file creation. Match the viewer's group id
(`DRIVER_GID`) for group access or user id (`DRIVER_UID`) for owner access. Keep
the viewer mount read-only in each case.

| Driver umask | Files others can read | The viewer needs |
|---|---|---|
| `022` | yes | nothing: any uid |
| `027` | its group | `supplementalGroups: [DRIVER_GID]` |
| `077` | no | `runAsUser: DRIVER_UID` |

A viewer that cannot read them exits 2 with `cannot read the Aeron driver ...
Permission denied`. Compare `ls -ln` of the driver's directory
(`kubectl exec` into the driver pod) with the viewer's `id`. Running as the driver's
own uid makes the files writable by ownership, and the read-only mount still
refuses every write (`Read-only file system`).

A read-only mount is also why the one write action,
[`driver terminate`](driver.md#terminate), does not work here.

## Sidecar sharing an `emptyDir`

A second container in the driver pod, with the driver's volume mounted
read-only. No `hostPath` and no capability. In the pod spec:

```yaml
containers:
  - name: driver   # as before, plus:
    volumeMounts: [{name: aeron, mountPath: /aeron}]    # aeron.dir=/aeron/driver
  - name: ergo-aeron-tools
    image: REGISTRY/ergo-aeron-tools:TAG
    env: [{name: AERON_DIR, value: /aeron/driver}]
    resources: {limits: {cpu: 100m, memory: 128Mi}}
    securityContext:
      runAsUser: 65534    # or the driver's uid: see File permissions
      runAsGroup: 65534
      runAsNonRoot: true
      allowPrivilegeEscalation: false
      readOnlyRootFilesystem: true
      capabilities: {drop: [ALL]}
    volumeMounts:
      - {name: aeron, mountPath: /aeron, readOnly: true}
      - {name: tmp, mountPath: /tmp}    # for `kubectl cp` of schemas
volumes:
  - {name: aeron, emptyDir: {medium: Memory, sizeLimit: 256Mi}}
  - {name: tmp, emptyDir: {sizeLimit: 16Mi}}
```

```sh
kubectl exec -it DRIVER_POD -c ergo-aeron-tools -- env TERM="$TERM" ergo-aeron-tools --no-history
```

- A `Guaranteed` pod stays `Guaranteed` only if every container's requests
  equal its limits; the limits-only block above does that. A fractional CPU
  leaves the container in the [shared CPU pool](../deploy/kubernetes.md).
- Not for a pod labelled `ergon.io/latency: hot`: the
  [latency pod policy](../deploy/latency-pods.md) wants whole CPUs, among other
  things, from every container. Give that driver a `hostPath` and use the
  DaemonSet.
- `kubectl aeron` does not find it: it looks only for the DaemonSet's pods.

## `kubectl debug` on the driver pod

An ephemeral container beside the running driver, which is not restarted. It
shares the driver container's processes, so the driver's own filesystem,
`emptyDir` mounts included, is at `/proc/1/root/` (pid 1 being the driver
container's first process).

```sh
echo '{"securityContext":{"runAsUser":DRIVER_UID,"runAsGroup":DRIVER_GID}}' > user.json
kubectl debug DRIVER_POD --target=DRIVER_CONTAINER --image=REGISTRY/ergo-aeron-tools:TAG \
    --profile=restricted --custom=user.json -c ergo-aeron-tools -- sleep 3600
kubectl exec -it DRIVER_POD -c ergo-aeron-tools -- env TERM="$TERM" ergo-aeron-tools \
    --no-history --aeron-dir /proc/1/root/PATH/TO/AERON_DIR
```

What it takes to read `/proc/1/root`, for a driver container that adds no
capabilities:

Read down the column for the driver's user. A uid identifies a user and a gid a
group. `SYS_PTRACE` permits process inspection. A dash gives no result for that
combination. A successful read here gives access through the driver's
filesystem, without a read-only mount.

| Debug container runs as | Driver not root | Driver root |
|---|---|---|
| the driver's uid and gid, no capability | works | — |
| root with `SYS_PTRACE` (kubectl's default profile, if nothing sets a uid) | works | not needed |
| root without `SYS_PTRACE` (`--profile=netadmin`) | refused | works |
| another non-root uid | refused | — |

- For a root driver, leave out `--profile` and `--custom`.
- A pod-level `runAsUser` applies to the debug container too.
- Namespaces enforcing Pod Security `baseline` or `restricted` refuse
  `SYS_PTRACE`, which the default profile adds even with `--custom`; the
  command above passes both levels.
- Refused reads show as `cannot read the Aeron driver ...`, with exit 2.
- The mount here is **not** read-only: as the driver's uid or root, the
  container can write the driver's files.

## `kubectl debug node/`

For a driver whose directory is an `emptyDir`, or a node without the DaemonSet:

```sh
uid=$(kubectl get pod DRIVER_POD -o jsonpath='{.metadata.uid}')
node=$(kubectl get pod DRIVER_POD -o jsonpath='{.spec.nodeName}')
kubectl debug node/$node --image=REGISTRY/ergo-aeron-tools:TAG --profile=general -- sleep 3600
# It prints the debug pod's name, node-debugger-NODE-xxxxx.
# No subcommand opens the terminal UI; or add streams, health, ...
kubectl exec -it node-debugger-NODE-xxxxx -- env TERM="$TERM" ergo-aeron-tools \
    --aeron-dir "/host/var/lib/kubelet/pods/$uid/volumes/kubernetes.io~empty-dir/VOLUME"
kubectl delete pod node-debugger-NODE-xxxxx
```

`VOLUME` is the `emptyDir`'s name in the driver pod, followed by the driver
directory's path inside it, if any. Copy schemas in with `kubectl cp`.

- The node's filesystem is mounted at `/host` **writable**, and the pod runs as
  root: nothing but the tool's own read-only behaviour protects the driver.
  Run nothing else there, and delete the pod when done.
- The pod sees the mounts that existed when it started. A memory-backed
  `emptyDir` made later (a restarted driver pod) needs a new debug pod.

## Check it

`k8s/ergo-aeron-tools/e2e.sh` builds the image and, on a throwaway kind cluster,
checks the `health` exit codes, the overview and picker, what safe mode matches
and passes to the pod, reading and decoding, the three umasks, a driver
restart, the time limit and Ctrl-C, refused writes and `kubectl debug node/`.
It needs Linux with docker (and buildx), kind, kubectl and `script`, and has
run on x86-64 with kind 0.33.0. The sidecar, driver-pod `kubectl debug` and
other-machine sections are not part of it; they were run by hand on the same
kind version with Kubernetes 1.37.
