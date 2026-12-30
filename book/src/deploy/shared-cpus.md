# Shared CPUs for helper threads (`k8s/nri-shared-cpus`)

A busy-spinning pod gets whole cores of its own from the kubelet. Its helper
threads (connects, TLS, logging, Aeron's conductor) must not run on the loop's core,
and do not need a core each. This plugin gives the pod the node's shared housekeeping
CPUs as well. The process starts there. Create helpers before the loop pins
itself to an exclusive CPU. New threads inherit their creator's CPU mask.

Never put a thread that spins on a shared CPU, an `io_uring` SQPOLL thread included:
it takes the CPU from every helper on it.

NRI lets a plugin change a container at creation. The device plugin advertises
CPU capacity to Kubernetes. A DaemonSet runs the pair on each selected node. The
Helm chart installs them.

The probe timed gaps between reads on one exclusive CPU with helpers busy on a
shared CPU. Smaller is better. p50 is the median and p99.99 covers 99.99% of
turns. Max is the longest gap per run, in microseconds (µs). See the [pooled
counts and times](../project/performance.md#host-scheduling-gaps).

| Shared CPU plugin | Deployment and evidence |
|---|---|
| What it is | a containerd NRI plugin and a kubelet device plugin, in one DaemonSet. Source and related projects: [`k8s/nri-shared-cpus`](https://github.com/mimran1980/ergon/tree/main/k8s/nri-shared-cpus) |
| Get it | chart `oci://ghcr.io/mimran1980/charts/ergon-shared-cpus` and image `ghcr.io/mimran1980/ergon-shared-cpus`, version `0.1.9`. Public: no pull secret |
| Runs on | EKS AL2023 with self-managed nodes, kubeadm, kind. Not AKS, CRI-O or Bottlerocket ([limits](#limits-and-what-is-not-verified)) |
| Measured | on one Azure Cobalt VM with the [quiet-CPU settings](#quiet-isolated-cpus): the probe recorded p50 0.02 µs, p99.99 0.03 µs, max 4.81 to 5.52 µs, with no involuntary switch. No guest interrupt explained the maxima. The host or hardware may have stalled ([benchmarks](https://github.com/mimran1980/ergon/blob/main/k8s/nri-shared-cpus/BENCHMARKS.md)) |

To see it work before you prepare a node, [try it on kind](#see-it-on-kind).

## Use the public chart

The chart installs the DaemonSet. It does not set up the node, and it does not
install the policy for hot pods, so do these in order.

**1. Prepare the node** as in [Node setup](#node-setup), then label it. Only labelled
nodes run the plugin:

```sh
kubectl label node <node> ergon.io/shared-cpus=true
kubectl create namespace trading    # where your latency pods run
```

**2. Install the chart.** `config.sharedCpus` is the shared CPU of this node: inside
`reservedSystemCPUs`, and not the IRQ CPU. It is `0` for the 8-CPU split in
[Node setup](#node-setup). `config.namespaces` lists the namespaces that may use the
plugin. The three `hostContract` flags let it read the node's kubelet config, `/sys`
and `/proc`, which it needs to accept a pod labelled `ergon.io/latency: hot`:

```sh
helm install ergon-shared-cpus oci://ghcr.io/mimran1980/charts/ergon-shared-cpus \
  --version 0.1.9 \
  --namespace ergon-system --create-namespace \
  --set-string config.sharedCpus=0 \
  --set 'config.namespaces={trading}' \
  --set hostContract.kubeletConfig.enabled=true \
  --set hostContract.sys.enabled=true \
  --set hostContract.proc.enabled=true
```

On **EKS AL2023** add two flags. There the kubelet reads a base file and a
directory of drop-ins, and your settings are in a drop-in:

```sh
  --set hostContract.kubeletConfig.path=/etc/kubernetes/kubelet/config.json \
  --set hostContract.kubeletConfigDir.enabled=true
```

Without them every hot pod is refused there. The drop-in directory exists only when
the `NodeConfig` sets `spec.kubelet.config`. Without that directory the plugin pod
does not start.

**3. Check the plugin before any workload.** Its pod is Ready on every labelled
node, and the node offers the resource:

```sh
kubectl -n ergon-system get pods -o wide
kubectl get node <node> -o jsonpath='{.status.allocatable.ergon\.io/shared-millicpus}'
```

If the second prints nothing, the device plugin did not register: read the pod's log.
A wrong field in the config stops the plugin, and the log names it.

**4. Apply the policy for hot pods.** These two files only, from a checkout of the
repository. Leave `examples/` and `mutating-admission-policy.yaml` alone:

```sh
kubectl apply -f k8s/nri-latency-pods/admission/priority-class.yaml \
  -f k8s/nri-latency-pods/admission/validating-admission-policy.yaml
```

`--set admission.create=true` on the chart installs the same objects. The policy
refuses a pod labelled `ergon.io/latency: hot` for any of these:

- an exec probe, or a `postStart` or `preStop` exec handler;
- a container with `restartPolicy: Always`;
- a container without `ergon.io/shared-millicpus`;
- a container whose `cpu` is not a whole number, or with a request that is
  not equal to its limit;
- a container without `resizePolicy` `RestartContainer` for `cpu`;
- no `required-plugins.noderesource.dev` annotation naming `ergon-shared-cpus`;
- no `priorityClassName` with a value above 100.

**5. Run a pod.** The repository has one ready to run, the manifest under
[Pod](#pod) with an image that sleeps. Look at the CPUs its threads start on:

```sh
kubectl apply -f k8s/nri-shared-cpus/deploy/example-pod.yaml
kubectl -n trading exec trader -- sh -c 'echo isolated=$ERGON_ISOLATED_CPUS shared=$ERGON_SHARED_CPUS'
kubectl -n trading exec trader -- grep Cpus_allowed_list /proc/1/status
```

`Cpus_allowed_list` must print the shared CPUs only. Your loop then
[pins itself](#pinning-by-index) to a CPU from `ERGON_ISOLATED_CPUS`.

### When a hot pod is refused

The pod's events carry one line that names each failed node check, in the order to
fix them, with what was seen, what is needed and the fix. To check a node without a
pod, run [`ergon-cpus explain`](#check-the-node-with-ergon-tune) in the plugin pod.
`--set config.hotContract.mode=warn` logs a failed check and lets the pod start,
while you fix the nodes. The default is `enforce`.

### Other install choices

Use Helm `--set` for a value and `--set-string` to keep a revision as text. A
selector picks nodes by label. A digest fixes the image by content. Flux applies
configuration from a repository. OCI is the registry format for the chart.

| You want | Do |
|---|---|
| An existing node label | `--set 'nodeSelector.ergon\.io/shared-cpus=null'` and your own, for example `--set 'nodeSelector.eks\.amazonaws\.com/nodegroup=trading'`. Keep the quotes. Helm merges maps, so the default stays unless it is `null` |
| To pin the image | `--set image.digest=sha256:<digest>`. The next row prints it |
| To check the image you pull | `docker buildx imagetools inspect ghcr.io/mimran1980/ergon-shared-cpus:0.1.9` prints the index digest |
| Several shared-CPU layouts | one Helm release for each: a release has one config |
| To change the config later | drain the pods, change the value, then `helm upgrade` with a new `--set-string layoutRevision=2`: a ConfigMap edit does not restart the DaemonSet |
| Flux | a `HelmRepository` of type `oci` at `oci://ghcr.io/mimran1980/charts`, this chart and version, `targetNamespace: ergon-system`, and the same values. Copy the two admission files into the repository Flux applies. Do not point it at the whole `admission/` directory, which holds pods the policy must refuse |
| `io_uring` or the NIC's clock in a pod | [Allow the grants you need](#allow-the-grants-you-need) |

### See it on kind

From a checkout of the repository, with Docker (6 CPUs or more), kind, helm and
kubectl:

```sh
k8s/nri-shared-cpus/examples/try/run.sh
```

It creates a throwaway kind cluster with a static CPU manager, installs the public
chart, applies the two admission files and starts three pods. A kind node shares the
host kernel and has no `isolcpus`, so no hot pod can start there:

In this local Kubernetes test (kind), `cpu` counts exclusive CPUs and `250`
reserves shared millicpus for scheduling. CPU 0 is the helper CPU. `nproc`
reports how many CPUs the initial process can use. The two refusals are expected
at different stages.

| pod | expected |
|---|---|
| unlabelled, `cpu: "2"`, `ergon.io/shared-millicpus: "250"` | Ready. Log: `ERGON_SHARED_CPUS=0`, non-empty `ERGON_ISOLATED_CPUS`, PID 1 `Cpus_allowed_list` of `0`, `nproc=1` |
| the same, labelled `ergon.io/latency: hot` | admitted, then refused by the plugin: `exclusive CPU not isolated` |
| the hot pod with an exec liveness probe | denied by the admission policy |

The script deletes the cluster on the way out and uses a kubeconfig under
`/tmp`.

Last run against the published chart 0.1.8 on 2026-12-26.

## What it gives

`N` counts whole CPUs for busy threads. `M` reserves thousandths of a shared CPU
for scheduling. Round up to get the number accessible. Add `B` to let helpers
spread across more CPUs without reserving more. Affinity limits where threads
run. Timer slack permits a wake-up delay in nanoseconds (ns).

| item | value |
|---|---|
| exclusive CPUs | the kubelet's static CPU manager, `cpu: N` |
| shared CPUs | `ergon.io/shared-millicpus: M` adds `ceil(M/1000)` shared CPUs. With `ergon.io/shared-burst-cpus: B` it adds `B` shared CPUs (at least `ceil(M/1000)`) and the node still reserves `M` |
| start affinity | the hook pins threads that exist at create onto the shared CPUs. A later thread inherits its creator's mask. A helper created by a pinned hot thread inherits the hot mask. The application can change affinity. A C `pthread_create` did that on linuxkit with no `isolcpus`. A Go 1.27 OS thread started from the hot thread stayed on the shared CPU. Aeron: `aeron-client`, created by a thread before it pinned, kept that thread's mask (a placement test in Docker, without the plugin's hook); under the hook on a node, not run. JVM not run |
| timer slack | 1 ns on every thread, inherited by every thread and child the program makes |
| pinning | the app pins hot threads by index into `ERGON_ISOLATED_CPUS` |

`M` is millicpus because extended resources are whole numbers and requests
must equal limits. `250` is a quarter core of **scheduler accounting only**:
the plugin still adds one whole shared CPU, and there is no hard cap. A pod
asking 100 on a node with two shared CPUs gets one of them; 1,001 to 2,000
gets both. Pods given the same shared CPU split it by their cgroups'
`cpu.weight` (from the `cpu` request), not by `M`: two pods measured 0.33 :
0.66 on one shared CPU ([fractional shared CPUs](#fractional-shared-cpus)).

To reserve little and spread wide, add `ergon.io/shared-burst-cpus: B` beside
`M` (for example `50` and `2`: the node reserves 50 millicpus, the cpuset spans
2 shared CPUs). It is a carrier for the number, because Kubernetes forces
request equal to limit on an extended resource. The plugin sets no quota and no
weight: the kernel gives the idle time. A burst below `ceil(M/1000)`, above the
node's shared CPUs, or with no `M` is refused at create, and the message names
the fix. The node advertises 256 burst IDs for each shared CPU and a pod uses
`B` of them, so pods that burst fit as long as their total `B` stays within
`256 x shared CPUs`; past that a pod is Pending, never refused.

<div class="ergon-anim" data-anim="shared-cpus-allocation" data-title="How helper threads get a shared CPU without touching the exclusive ones"></div>

*Animation, in words:* an illustrative 8-CPU node has CPU 0 for NIC
interrupts, CPUs 1 and 2 as the shared CPUs, and CPUs 3 to 7 in the static
CPU manager's pool; the millicpu values are illustrative and the selection
follows `internal/assign/assign.go`. Pod A (`cpu: 2`, 250 m) gets exclusive
CPUs 3 and 4 from the kubelet. `Need(250)` is 1; `Choose` finds no
remembered set, sorts the shared CPUs by load (both 0, ties to the lower
number) and picks CPU 1; `Hold` books 250 m there. The cgroup gets
`1,3-4`, the env lists the two sets apart. Pod B (`cpu: 2`, 1,500 m) gets 5
and 6; `Need(1500)` is 2, so it takes both shared CPUs and `Split` books
750 m on each: CPU 1 reads 1,000 m, which is accounting, not a cap. Before
A's program starts, the hook sets 1 ns timer slack on the container's init
and pins it to CPU 1; the app's later threads copy both, and the hot thread
pins itself to index 0 of `ERGON_ISOLATED_CPUS`, CPU 3. A's container
stops: `Release` drops its 250 m and keeps its remembered set. Pod C
(`cpu: 1`, 250 m) breaks the 750 m tie to CPU 1. A restarts with a new
container ID and the same key, and `Choose` returns the remembered CPU 1
without sorting, although CPU 2 is lighter. Deleting pod A calls
`ForgetPod`, which clears the remembered set; otherwise only a plugin
restart does, since `Synchronize` rebuilds the table from live containers. A side panel
shows the two timer-slack settings below. Operation counts come
from the code; they are not timings.

### Timer slack

The kernel's default timer slack is 50,000 ns. It is added to every sleep and
to every `epoll`/`io_uring` timeout. The hook sets 1 ns, the kernel's floor,
on every thread the container has when it starts; the kernel copies it to
every thread and child after that. A container that cannot have it does not
start. The OCI hook runs as root, so it can write
`/proc/<tid>/timerslack_ns`; a program can always set its own slack with
`prctl(PR_SET_TIMERSLACK)`.

The 1 ns slack takes the kernel's 50 µs default off every sleep; its
measured effect is not recorded here. The loop spins and never sleeps; the slack
applies to sleeping helpers such as Aeron's conductor. A thread a pod
starts with `kubectl exec` has the kernel's 50 µs, not the hook's 1 ns.

## Node setup

Do this before installing the plugin. Everything here is per node. The rest
of the node checklist is [Latency Pods: node setup](latency-pods.md#node-setup).

`>=` gives a minimum version. The node agent (kubelet) reserves CPUs for system
work. Keep network card (NIC) interrupts (IRQs) separate from helpers. NRI lets
containerd ask the plugin to adjust each container. THP means automatic huge
pages. The [glossary](overview.md#glossary) explains the boot options.

| setting | value |
|---|---|
| Kubernetes | >= 1.33: no CPU quota on exclusive containers (the labs ran 1.36) |
| kubelet | `cpuManagerPolicy: static`; x86 `full-pcpus-only`; `reservedSystemCPUs` = the IRQ CPU(s) + the shared CPUs; `cpuCFSQuota` not `false`; feature gate `DisableCPUQuotaWithExclusiveCPUs` not `false` |
| kubelet config file | `/var/lib/kubelet/config.yaml` (kubeadm, kind). The plugin pod does not start without it. Another path: `--set hostContract.kubeletConfig.path=<file>`. A kubelet run with `--config-dir` also needs `hostContract.kubeletConfigDir`; EKS AL2023: [Use the public chart](#use-the-public-chart) |
| kernel | >= 6.2, cgroup v2. Boot line: `isolcpus=managed_irq,domain`, `nohz_full` and `rcu_nocbs` on every CPU outside `reservedSystemCPUs`, never on the shared ones (`nohz_full` only for loops that make no system calls: [why](hosts.md#kernel-command-line)). A `cpu-partition` opt-in also needs `cpuset.cpus.exclusive`: Linux 6.7, or a vendor kernel that backported that file. The plugin reads the file, not the version |
| NIC IRQs | every hardware NIC IRQ, requested and effective affinity, on the IRQ CPU(s): `reservedSystemCPUs` minus `sharedCpus` |
| isolated-CPU noise | THP `never` and the fair server's runtime 0 on each isolated CPU, at every boot ([below](#quiet-isolated-cpus)). The plugin does not check them |
| containerd | >= 2.2, NRI on, default validator on |
| node label | `ergon.io/shared-cpus=true` |

In a pod labelled `ergon.io/latency: hot`, each container with a whole-CPU
request (`1`, `2`, ...: it asks for isolated CPUs) is checked at create against
the kubelet, kernel and NIC IRQ rows: its exclusive CPUs must be in
`/sys/devices/system/cpu/isolated`, the shared CPUs online and outside
`isolated` and `nohz_full`. A miss refuses that create
(`CreateContainerError`, naming the rule). A container with a fraction of a CPU
(`500m`) or none runs on the shared pool and is not checked. The
[admission policy](latency-pods.md#4-admission) is stricter: it requires whole
CPUs on every application container and denies always-restart sidecars.
Unlabelled pods get the same grants without the check.

**CPU split.** Pick three CPU sets on the node and write them down; every
later step names one of them.

Numbers are logical CPU ids. A range includes both ends. These sets are
disjoint. Reserve the shared and interrupt (IRQ) sets together and let the
static CPU manager allocate the rest.

| set | who | example (8 CPUs) |
|---|---|---|
| exclusive | the pods' busy-spin loops: every other CPU, because the kubelet may give any of them to a pod | `2-7` |
| shared | helpers, kubelet, containerd, system | `0` |
| IRQ | NIC interrupts | `1` |

**Kernel boot line.** Isolate the exclusive CPUs only. Never the shared one.

```
nohz_full=2-7 rcu_nocbs=2-7 isolcpus=managed_irq,domain,2-7
```

**kubelet**: `reservedSystemCPUs: "0,1"` (shared and IRQ) with the static policy, as
in the [kubelet block](hft.md#copy-paste). On a node that already ran, drain it, stop
the kubelet, delete `/var/lib/kubelet/cpu_manager_state`, then start it: with the old
state file the kubelet crash-loops. [Check it took](kubernetes.md#verify).

**containerd**: NRI on (the default from 2.0) and the default validator on:

```toml
[plugins."io.containerd.nri.v1.nri"]
  disable = false
  [plugins."io.containerd.nri.v1.nri".default_validator]
    enable = true
```

The validator is what makes an unmet `required-plugins` annotation fail the
create instead of starting the pod half-granted. Leave its
`required_plugins` empty: a node-wide list would also block kube-system
pods and the plugin's own pod while it is down. Leave
`tolerate_missing_plugins_annotation` unset: a pod that carries the
annotation it names skips the check, and the admission policy does not
know that name.

### Quiet isolated CPUs

The lab's kernel trace named two sources of work sent to an isolated CPU
that the boot line leaves on ([what reached it, and the fix](https://github.com/mimran1980/ergon/blob/main/k8s/nri-shared-cpus/BENCHMARKS.md#what-reached-the-exclusive-cpu-and-the-fix)).

Set `never` to stop automatic page merging. For a loop with no real-time tasks,
zero the scheduler's fair-server budget in nanoseconds to stop its timer. `<N>`
is the CPU id. An IPI is an interrupt sent by another CPU.

| setting | value | why | note |
|---|---|---|---|
| `/sys/kernel/mm/transparent_hugepage/enabled` | `never` (`madvise` still runs `khugepaged`) | `khugepaged` calls `lru_add_drain_all`: a kworker on every CPU with queued pages | or `transparent_hugepage=never` on the boot line |
| `/sys/kernel/debug/sched/fair_server/cpu<N>/runtime`, each isolated N | `0` | in the lab the 1.024 s timer sent a reschedule IPI and kept the tick on | kernel 6.12+; debugfs, so lost at reboot: a oneshot unit after `sys-kernel-debug.mount`; safe only where nothing real-time runs on those CPUs |

Apply both at every boot from a oneshot unit, and check them read-only
after it runs.

**Keep node events out of trading hours.** Anything that calls
`lru_add_drain_all` (block-device ioctls, `systemctl daemon-reload` and
generators, `mlock`, page migration) or loads a BPF program (systemd
units, a container start with seccomp, an SSH login) still reaches every
isolated CPU. A systemd daily timer did both in the lab: a 40.60 µs max and
one involuntary switch.

These rules reduce exposure to background work during trading. The traced gap
shows what one event can do. It gives no rate for timers, restarts or remote
logins in production.

| source | rule |
|---|---|
| systemd daily timers | move them out of trading hours (`systemctl list-timers`) |
| pod churn | no pod starts or restarts on the node during trading |
| logins | no SSH logins to the node during trading |

### Check the node with ergon-tune

`ergon-tune` reads the host and changes nothing. Every finding names what is
wrong and the fix. Run it on the node, with the exclusive CPUs of the pods,
the data NIC and the instance family:

```sh
ergon-tune --hot <exclusive CPUs> --nic <data NIC> --family <c7i|c7a|c8g|c9g> --tcp
```

Or from a pod that mounts the node's root at `/host`:

```sh
ergon-tune --root /host --hot <exclusive CPUs> --require
```

The plugin and ergon-tune are two halves of one job: ergon-tune checks the
node and the pod (isolated CPUs, CPU quotas, SMT, NIC interrupts, clocks),
the plugin hands out the CPUs and refuses a hot pod that breaks the node
contract.

The order to work in, on one node:

1. Node settings: the table above.
2. `ergon-tune` on the node; fix every finding.
3. Install the chart ([Use the public chart](#use-the-public-chart)).
4. `ergon-cpus explain` in the plugin pod: every failed hot-node check with
   its fix.
5. The app's start-up check: call ergon-tune's checks and refuse to start on
   a finding whose `is_warning()` is true. `ERGON_HOST_CHECKS=require` is not
   for a pod: it also refuses what a pod
   [cannot prove](../tune/overview.md#where-the-checks-run).

Step 4, in the plugin pod on that node:

```sh
kubectl -n ergon-system exec pod/<plugin pod> -- /ergon-cpus explain \
  --config /etc/ergon-shared-cpus/config.yaml \
  --kubelet-config /host/kubelet-config \
  --kubelet-config-host-path /var/lib/kubelet/config.yaml \
  --host-sys /host/sys --host-proc /host/proc
```

`--kubelet-config-host-path` is the chart's `hostContract.kubeletConfig.path`.
On EKS AL2023 that is `/etc/kubernetes/kubelet/config.json`, and the settings
sit in a drop-in directory, so add
`--kubelet-config-dir /host/kubelet-config-dir --kubelet-config-dir-host-path
/etc/kubernetes/kubelet/config.json.d`. Without the plugin's own flags
`explain` can print PASS where the plugin refuses. `helm install` prints this
command with your values filled in.

## Allow the grants you need

With the chart, every field is a value under `config`. To allow io_uring and
the NIC's clock, add this to the `helm install`:

```sh
  --set-string config.seccomp.ioUring=allow --set-string config.ptp=auto
```

The result is `/etc/ergon-shared-cpus/config.yaml` in the plugin's container:

```yaml
sharedCpus: "0"          # the node's shared CPUs, kernel cpulist
oversubscription: 1
namespaces: ["trading"]  # who may opt in. Empty refuses every pod
defaultAffinity: shared
annotationOptIn: false
devRoot: /host/dev       # where the DaemonSet mounts the host's /dev; without
                         # it the plugin finds no PHC and refuses ptp grants

# Both are "off" by default. Each one is a node-level permission: the pod
# still opts in by annotation, and a pod that asks for a grant this field does
# not allow is refused.
seccomp:
  ioUring: "allow"       # default "off". Without it, a pod asking for
                         # seccomp.ergon.io/<ctr>: "io-uring" is refused.
                         # For apps that use io_uring. Aeron's C media
                         # driver does not use it. Needs containerd 2.3
                         # or later (earlier ones are refused)
ptp: "auto"              # default "off". Without it, a pod asking for
                         # ptp.ergon.io/<ctr> is refused. "auto" allows any
                         # PHC the node has; a /dev/ptp* path allows only that
                         # one. The grant is read-only, root included,
                         # and needs containerd 2.2 or later
```

Rules:

- `sharedCpus` must sit inside the kubelet's `reservedSystemCPUs`, minus the
  IRQ CPU(s). In the table above that is `0`.
- `namespaces` is an allowlist.
- Quote `off`, `on`, `yes`, `no`. YAML 1.1 turns unquoted ones into booleans.
- An unknown field or an out-of-range value stops the plugin at start, and
  the message names the field.
- **`off` is not harmless.** It is a refusal. A pod whose annotation asks for
  a grant the ConfigMap does not allow does not start: the kubelet shows
  `CreateContainerError` and the text names the field to change.

Then install as in [Use the public chart](#use-the-public-chart).

## Build it from source

For kind, or a node with no registry: build the image, load it on the node, and
apply the three manifests instead of the chart.

```sh
cd k8s/nri-shared-cpus
docker build -t ergon-shared-cpus:dev .
kind load docker-image ergon-shared-cpus:dev      # or your node's own way
kubectl apply -f deploy/namespace.yaml -f deploy/configmap.yaml -f deploy/daemonset.yaml
```

Edit `deploy/configmap.yaml` first for your shared CPUs and namespaces.

## Config

`/etc/ergon-shared-cpus/config.yaml`, from the ConfigMap. Strict YAML: an
unknown field is an error at start. No hot reload. A ConfigMap edit does
not roll the DaemonSet. Drain trading workloads, then set `layoutRevision`
(or restart the pods), before a new CPU layout is used. Running grants
stay as they were at create.

The default applies when the field is absent. A required field has no fallback.
`off` refuses a grant. `inf` means unlimited. The resource limits cover locked
memory, open files, real-time priority and nice priority. A PHC is a hardware
clock. PM QoS controls wake-up latency. Enable only the grants your pods use.

| field | default | what it is |
|---|---|---|
| `sharedCpus` | **required** | the housekeeping CPUs, kernel cpulist (`"4"` or `"0,2"`). Inside `reservedSystemCPUs`, never the IRQ CPU(s) |
| `oversubscription` | `1` | 1–100. Capacity is `len(sharedCpus) x 1000 x` this; the max is 100,000 device IDs (the kubelet's 4 MiB gRPC limit) |
| `namespaces` | empty | the allowlist. Empty refuses every opt-in. Each must be a valid namespace name |
| `defaultAffinity` | `shared` | `shared` pins the initial threads to the shared CPUs. Later threads inherit the mask of the thread that creates them. `all` injects no hook, so use the `ergon-cpus` wrapper |
| `hookPath` | `/opt/ergon/bin/ergon-cpus` | where the daemon writes the hook on the node. Must be a clean absolute path ending in `/ergon-cpus`; the daemon writes it as root, so the name is fixed |
| `annotationOptIn` | `false` | allow the pod annotation `cpu-shared.ergon.io/<container>` as a fallback when the device plugin is not used |
| `metricsAddress` | `:9466` | serves `/metrics`, `/healthz` and `/readyz` |
| `rlimits.memlock`, `.nofile`, `.rtPrio`, `.nice` | unset | the ceiling a pod may ask for by kind. `"inf"` or a positive count. The pod asks for kinds, never values |
| `seccomp.ioUring` (nested: `seccomp:` then `ioUring:`) | `off` | `allow` widens the container's seccomp profile for `io_uring_*`. See [Latency Pods](latency-pods.md) |
| `seccompProfilePath` | `/etc/ergon-shared-cpus/ergon-io-uring.json` | no effect: nothing reads it. For the `Localhost` fallback, copy `k8s/nri-latency-pods/admission/profiles/ergon-io-uring.json` to `/var/lib/kubelet/seccomp/` on the node |
| `devRoot` | `/dev` | where this process sees the host's `/dev`. The DaemonSet mounts it read-only at `/host/dev` so the plugin can stat the PHC and PM QoS nodes; granted paths stay `/dev/...` |
| `ptp` | `off` | `off`, `auto`, or a `/dev/ptp*` path the node has. `auto` allows the NIC's PHC |
| `hugepagesAeronDir` | unset | no effect: it must be an absolute path, and nothing uses it. The app sets `AERON_DIR` itself |

`cgroupRoot` is not a field. The parser rejects it. The binary uses
`/sys/fs/cgroup`, and the DaemonSet mounts the host cgroup tree read-only
at that path. The createRuntime hook matches the same path against
`/proc/<pid>/cgroup`.

The chart can also write `profiles` and `nodeProfileLabel` instead of
the flat fields. At startup the binary reads its node once and uses the
label's value as the profile name. A missing or unknown label stops the
process. It does not watch the node and it does not change the label.
Setting `sharedCpus` and `profiles` in the same file is rejected. Drain
before changing a label or a profile. Containers that are already running
keep the helper CPUs recorded at create. This selection was not run on a
multi-node cluster.

Unknown fields and out-of-range values are refused at start, each naming its
field: `oversubscription` outside 1–100, a `namespaces` entry that is not a
namespace name, `hookPath` not ending in `/ergon-cpus`, an `rlimits` value
that is neither `inf` nor a positive count, `ptp` /
`seccomp.ioUring` outside their sets. A `schedFifo` key from an older release
is refused the same way.

## Pod

```yaml
apiVersion: v1
kind: Pod
metadata:
  name: trader
  namespace: trading                       # must be in the plugin's allowlist
  annotations:
    required-plugins.noderesource.dev: '["ergon-shared-cpus"]'
spec:
  nodeSelector: { ergon.io/shared-cpus: "true" }
  containers:
  - name: app
    image: my-app
    resources:
      requests: { cpu: "2", memory: 1Gi, ergon.io/shared-millicpus: "250" }
      limits:   { cpu: "2", memory: 1Gi, ergon.io/shared-millicpus: "250" }
```

With the default start hook, compare the container's allowed set with the
narrower mask of its initial process (PID 1). The last row gives CPU counts seen
by shell tools, Go and Java. A new thread inherits its creator's mask.

| item | value |
|---|---|
| `cpuset.cpus.effective` | the exclusive CPUs plus the shared ones |
| initial affinity of PID 1 and threads it starts before pinning | the shared CPUs only |
| `nproc`, `GOMAXPROCS`, `availableProcessors()` | usually the shared CPUs: they count the affinity mask |

## Env vars

Use the isolated list to pin busy threads and the shared list for helpers. `M`
is the scheduler reservation in millicpus. `B` widens the shared set for bursts.
Numbers in the lists are host CPU ids. A range in the OpenShift form includes
both endpoints.

| name | value | format |
|---|---|---|
| `ERGON_ISOLATED_CPUS` | the exclusive CPUs | sorted comma list, no ranges: `1,5` |
| `ERGON_SHARED_CPUS` | this container's shared CPUs | same |
| `ERGON_ISOLATED_CORES` | the exclusive CPUs by physical core | groups by `;`, CPUs by `,`: `1,5;2,6` |
| `ERGON_SHARED_MILLICPUS` | `M` | decimal |
| `ERGON_SHARED_BURST_CPUS` | `B`, only when the pod asked for a burst | decimal, CPUs |
| `ERGON_HELPER_CPUS` | same as `ERGON_SHARED_CPUS` | comma list |
| `OPENSHIFT_ISOLATED_CPUS` | same as `ERGON_ISOLATED_CPUS` | kernel cpulist with ranges |
| `OPENSHIFT_SHARED_CPUS` | same as `ERGON_SHARED_CPUS` | same |

Read the CPUs from these variables or from `cpuset.cpus.effective`, never
from the process's own affinity: the start mask is the shared CPUs.

## Pinning by index

Pin each hot thread to isolated index `i`. The app never needs the real CPU
numbers.

```c
{{#include ../../../k8s/nri-shared-cpus/examples/pin.c}}
```

In Rust the `ergo-cpus` crate (`cpus/`, not released yet) reads these
variables, pins by index, and has an `AffinityGuard` that puts a pinned hot
thread on the shared CPUs while it creates helpers. It needs no `unsafe`.

Rules:

- leave helpers alone: they start on the shared CPUs;
- create helpers from a thread that is still on the shared set (a new
  thread copies its creator's mask);
- each sleepy helper checks `sched_getcpu()` when it wakes and alarms if it
  is not on `ERGON_SHARED_CPUS`;
- never a spinner or SQPOLL on a shared CPU. Give SQPOLL a CPU of the pod's own outside `ERGON_HELPER_CPUS`, and
  refuse to start when there is none;
- two indices are two physical cores only when they are two groups in
  `ERGON_ISOLATED_CORES`. On SMT, `1,5` is one core and its two threads
  share every execution unit: two "hot cores" there is one hot core.

A core is never split between the exclusive and the shared CPUs. On SMT
the hot thread and the helpers would time-share one physical core, which
is the contention this whole setup exists to remove. The plugin refuses
such a container rather than start it claiming an isolation it does not
have. On x86 keep SMT off, or use `full-pcpus-only` and put whole cores
in `reservedSystemCPUs` and in `sharedCpus`. On an SMT node the node
contract checks this up front: `smt-whole-cores` (the shared and reserved
CPUs are whole cores) and `smt-full-pcpus-only` (the kubelet runs `static`
with `full-pcpus-only`) fail a hot pod with the value seen, the value
needed and the fix. Without SMT both rows are skipped. The rows read what
the kubelet runs with: the kubelet process's own argv from the host proc
(flags such as `--cpu-manager-policy-options` and `--reserved-cpus` override
the file; every kubelet process found is checked, and one with the option off
fails the row), the `/configz` copy when mounted (a static copy: when it
disagrees with the live argv the row fails and says to refresh it), and the
kubelet file and its drop-ins. When no kubelet process is found and no configz
is mounted, `ergon-cpus explain` says that flag overrides are unverifiable
and which chart value enables each source.

## Worked example: an Aeron media driver

Two pinned cores (sender and receiver) plus the conductor on the shared
CPU, with huge pages. This is the layout a latency node wants.

**Node boot line**, for a node with 4 CPUs: shared 0, IRQ 1, exclusive 2
and 3. With more CPUs, list every one outside `reservedSystemCPUs`:

```
nohz_full=2-3 rcu_nocbs=2-3 isolcpus=managed_irq,domain,2-3 hugepagesz=2M hugepages=512
```

**ConfigMap** (`sharedCpus: "0"`), **kubelet**
(`reservedSystemCPUs: "0,1"`), and a namespace in the allowlist.

**Hugepages on the node:** a sized hugetlbfs at `/mnt/huge-aeron`
([the mount](hosts.md#memory)).

**Pod.** The hot-pod policy of [step 4](#use-the-public-chart) accepts it,
and it asks for no grant beyond the shared CPU. The isolation of CPUs 2-3
comes from the **boot line**, not from a grant: `cpu-partition` needs the
program to move its own threads between cgroups
([Latency Pods](latency-pods.md#2-isolated-partition)), and the media
driver does not.

```yaml
apiVersion: v1
kind: Pod
metadata:
  name: aeron-driver
  namespace: trading
  labels: { ergon.io/latency: "hot" }
  annotations:
    required-plugins.noderesource.dev: '["ergon-shared-cpus"]'
spec:
  nodeSelector: { ergon.io/shared-cpus: "true" }
  priorityClassName: ergon-hot              # k8s/nri-latency-pods/admission/priority-class.yaml
  containers:
  - name: app
    image: ergon-media-driver:dev
    command: ["ergon-cpus",
              "--env", "AERON_SENDER_CPU_AFFINITY=isolated:0",
              "--env", "AERON_RECEIVER_CPU_AFFINITY=isolated:1",
              "--", "media_driver"]       # ergo-aeron-driver's binary
    env:
    - { name: AERON_THREADING_MODE, value: DEDICATED }
    - { name: AERON_DIR, value: /mnt/huge-aeron/aeron }
    - { name: AERON_FILE_PAGE_SIZE, value: "2097152" }
    - { name: AERON_TERM_BUFFER_SPARSE_FILE, value: "false" }
    resources:
      requests: { cpu: "2", memory: 2Gi, ergon.io/shared-millicpus: "250", hugepages-2Mi: 256Mi }
      limits:   { cpu: "2", memory: 2Gi, ergon.io/shared-millicpus: "250", hugepages-2Mi: 256Mi }
    resizePolicy:
    - { resourceName: cpu, restartPolicy: RestartContainer }
    volumeMounts:
    - { name: huge, mountPath: /mnt/huge-aeron }
  volumes:
  - name: huge
    hostPath: { path: /mnt/huge-aeron, type: Directory }
```

A namespace under Pod Security `baseline` refuses `hostPath`: this one needs
`privileged`.

**What each piece does**

Use `isolated:0` and `isolated:1` for the first and second exclusive CPUs. The
wrapper translates those indices. The 250 millicpus reserve helper capacity. The
CnC file holds commands and control data. Both it and the log buffers use the
shared huge-page mount.

| piece | effect |
|---|---|
| `cpu: "2"` | two exclusive CPUs from the static CPU manager: the sender's and the receiver's |
| `ergon.io/shared-millicpus: "250"` | the plugin adds the shared CPU and starts the process there. Create helpers before pinning the loop |
| `AERON_SENDER_CPU_AFFINITY=isolated:0` | sender on the pod's first exclusive CPU |
| `AERON_RECEIVER_CPU_AFFINITY=isolated:1` | receiver on its second |
| `media_driver` | the C media driver, as built by [ergo-aeron-driver](https://crates.io/crates/ergo-aeron-driver) (`cargo install ergo-aeron-driver`); it reads the same `AERON_*` variables as Aeron's `aeronmd`, which the same package also installs |
| `AERON_CONDUCTOR_CPU_AFFINITY` unset | the conductor stays on the shared CPU |
| `AERON_THREADING_MODE=DEDICATED` | sender, receiver and conductor on their own threads |
| `/mnt/huge-aeron` + `hugepages-2Mi` | the node's **sized** hugetlbfs, and the container's share of its pages. An app pod mounts the same path and sets the same `AERON_DIR` ([app pod](hft.md#copy-paste)) |
| `AERON_DIR` on that hugetlbfs, with the two variables after it | the CnC file and the terms are 2 MiB pages, not 4 KiB |
| `resizePolicy` | a change of `cpu` restarts the container, so the CPU variables stay right |
| `ergon.io/latency: "hot"` (pod label) | the plugin checks the node at every whole-CPU container create, and the [admission policy](latency-pods.md#4-admission) checks the pod |
| `isolcpus=managed_irq,domain,2-3` on the boot line | CPUs 2-3 leave the scheduler's load-balancing domains ([settings](hft.md#settings)) |

**Grants to add when you need them** ([Latency Pods](latency-pods.md)). A
grant that the node does not allow or cannot give stops the pod:

`app` is the container name. Use the hardware clock (PHC) for timing, the
seccomp exception for asynchronous I/O, or the private huge-page mount for files
only this container uses. Check the prerequisites before adding the annotation.

| pod annotation | what it gives | needs |
|---|---|---|
| `ptp.ergon.io/app: "auto"` | the NIC's PHC, for clock work | `config.ptp=auto` and a node that has a PHC |
| `seccomp.ergon.io/app: "io-uring"` | the `io_uring_*` calls, for an app that uses them; Aeron does not | `config.seccomp.ioUring=allow`, containerd 2.3 or later, and `seccompProfile: { type: RuntimeDefault }` on the pod |
| `hugepages.ergon.io/app: "2M"` + `hugepages-2Mi` | a sized hugetlbfs at `/dev/hugepages`, for this container only: a driver and its apps in other pods cannot share it | 2 MiB pages on the node and a `hugepages-2Mi` request and limit |

**With the hugepages grant the app sets `AERON_DIR` itself.** The plugin exports
`ERGON_HUGEPAGES_DIR`, `ERGON_HUGEPAGE_SIZE`, `AERON_FILE_PAGE_SIZE=2097152`
and `AERON_TERM_BUFFER_SPARSE_FILE=false`. It does not set `AERON_DIR`,
because the app must create the subdirectory:

```sh
mkdir -p "$ERGON_HUGEPAGES_DIR/aeron"
export AERON_DIR="$ERGON_HUGEPAGES_DIR/aeron"
```

An unsized hugetlbfs (what `emptyDir: {medium: HugePages}` gives you) is
rejected by Aeron. That is why both mounts name a size.

**Affinity variables**

The sender and receiver move traffic. Keep the control and resource threads on
the shared CPUs. `isolated:` selects a position in the exclusive list. Leave
Aeron's offset mode off because it indexes a different list.

| variable | agent | here |
|---|---|---|
| `AERON_SENDER_CPU_AFFINITY` | sender | `isolated:0` |
| `AERON_RECEIVER_CPU_AFFINITY` | receiver | `isolated:1` |
| `AERON_CONDUCTOR_CPU_AFFINITY` | conductor | leave unset: it starts on the shared CPUs |
| `AERON_DRIVER_NATIVE_RESOURCE_AGENT_CPU_AFFINITY` | native resource agent | leave unset |
| `AERON_THREAD_AFFINITY_USE_CPUSET_OFFSETS` (before Aeron 1.54: `AERON_DRIVER_CPUSET_AFFINITY`) | makes the four above offsets into the cgroup cpuset | keep `false`; the wrapper refuses to translate when either is true |

**`isolated:0` is an index, not a CPU number.** `cpu: "2"` gives the pod two
exclusive CPUs; the static CPU manager picks which (here 2 and 3, on
another node maybe 5 and 9) and the plugin lists them, sorted, in
`ERGON_ISOLATED_CPUS`. `isolated:<i>` is position `i` in that list,
counted from 0, so the manifest stays the same on every node:

| `ERGON_ISOLATED_CPUS` | `isolated:0` | `isolated:1` | `isolated:2` |
|---|---|---|---|
| `2,3` | CPU 2 | CPU 3 | refused: the pod has 2 |
| `5,9` | CPU 5 | CPU 9 | refused |

`ergon-cpus` turns each spec into the real CPU number and sets the
variable to it (`AERON_SENDER_CPU_AFFINITY=2`) before exec, so the driver
sees a plain number and needs no offset mode. An index past the list is
an error, not a wrap. It also sets its own affinity to the shared CPUs, so
the driver starts there.

**Check it worked:**

```sh
kubectl -n trading exec aeron-driver -- sh -c 'echo isolated=$ERGON_ISOLATED_CPUS shared=$ERGON_SHARED_CPUS'
kubectl -n trading exec aeron-driver -- grep huge-aeron /proc/mounts
kubectl -n trading exec aeron-driver -- sh -c 'ps -L -o pid,tid,psr,comm | head'
```

`psr` must show the sender and receiver on 2 and 3 and every other thread on
0. The mount must show a `size=`, not just `hugetlbfs`.

## Fractional shared CPUs

- Extended resources are whole numbers and requests must equal limits, so
  the unit is millicpus: `250` = a quarter.
- The plugin adds `ceil(M/1000)` shared CPUs, at least one. It does not
  grant the whole helper set unless `M = 1000 × |S|`. With `oversubscription: 1`
  that request takes every configured helper CPU, using the same allocator.
- A reconnect keeps the helper CPUs recorded at create. It does not pick
  replacements for a container that is already running.
- The fraction is scheduler accounting only. With 2 shared CPUs and
  oversubscription 2, a node offers 4000; sixteen pods at 250 fit.
- There is no hard cap. Helpers may use the whole shared CPU, shared with
  the kubelet, containerd, system daemons and other pods.
- On one Azure Cobalt VM, four helpers per pod ran in 30 s windows with two
shared CPUs. CPU use is in cores. The reservation controlled where helpers could
run. It gave no hard cap. With busy helpers, 100 millicpus got one shared
  CPU and used 0.99 cores of it, 1,001 got both and used 1.99, idle helpers
  0.04; `nr_throttled` 0. Two pods on one shared CPU (`cpu: 1` and
  `cpu: 2`, 100 millicpus each) split it 0.33 : 0.66, by cgroup
  `cpu.weight` from the integer `cpu` request, not by millicpus
  ([scaling](https://github.com/mimran1980/ergon/blob/main/k8s/nri-shared-cpus/BENCHMARKS.md#shared-cpu-scaling-run-20261024230400)).
- A helper wake-up on a shared CPU waits on the node's other load: 2 to 11 µs
  normally, 21.17 ms at the longest when the CPU was busy
  ([wake-up wait](https://github.com/mimran1980/ergon/blob/main/k8s/nri-shared-cpus/BENCHMARKS.md#eks-c8gxlarge-run-eks-20261230-190610)).
  Helper work such as connects and the conductor runs there; its own delay was
  not measured. The loop has its own CPU.

## Fail closed

Read the **effect** as the risk and the **guard** as what prevents or detects
it. The union is the shared and exclusive CPU lists together. NRI is the
container runtime's plugin interface. A warning can allow a start. Use the
readiness probe for a running pod.

| event | effect | guard |
|---|---|---|
| plugin down at create | NRI makes no change | `required-plugins.noderesource.dev` makes the create fail; the wrapper refuses without `ERGON_SHARED_CPUS`; the resource does not allocate |
| kubelet restart, plugin up | the re-write keeps the union | the plugin re-widens in `UpdateContainer` |
| kubelet restart, plugin down | cpuset shrinks to the exclusive CPUs; helpers fall onto them until the plugin is back | nothing prevents it. The pod detects it and leaves Ready (below); `Synchronize` re-widens on reconnect |
| `sharedCpus` outside `reservedSystemCPUs` | every shared-CPU opt-in is refused, hot or not | the kubelet config, when mounted. `hotContract.mode: warn` lets it go on |
| a node check overruns the NRI request timeout | the create is refused, or warned in `warn` mode | the plugin cuts the check off in time |
| host drift | a new hot create is refused | the plugin stays connected. `/healthz` stays up. This is not a liveness restart |
| hook binary missing | the create fails | the DaemonSet installs the binary before it connects |

### Running pods during a plugin outage

`required-plugins` protects creation, not a pod that is already running.
While the plugin is down, a kubelet restart rewrites the cpuset to the
exclusive CPUs only. Every helper thread moves onto them and competes with
the loop until the plugin reconnects.

The contract:

- **Detection is in the pod.** Placement holds while
  `cpuset.cpus.effective` contains `ERGON_ISOLATED_CPUS` and
  `ERGON_SHARED_CPUS`. In a cpu-partition pod the partition holds the
  exclusive CPUs, and the probe also requires the `ergon-isolated` child's
  `cpuset.cpus.partition` to read `isolated`, not `isolated invalid`.
  During the outage nothing on the node is running to report a shrunk
  cpuset.
- **Pod spec.** Start the app as
  `ergon-cpus --ready-addr :8086 -- <app>` and add an `httpGet` readiness
  probe on `:8086/placement` (`periodSeconds: 1`, `failureThreshold: 1`).
  The admission policy denies exec probes on hot pods; an `httpGet` probe
  runs from the kubelet. The endpoint answers `503 placement broken: <reason>`
  while a list is missing or the partition is invalid, and
  `200 placement verified` otherwise. The endpoint listens on every
  interface (the kubelet probes the pod IP) and returns the CPU lists; on a
  `hostNetwork` pod choose a port that is free on the node.
- **App.** While the endpoint answers 503, stop the work that needs the
  exclusive CPUs. A helper thread can poll it on localhost or make the same
  comparison itself; the hot thread never does.
- **Node.** On reconnect the plugin's `Synchronize` re-widens every
  managed container and counts it in
  `ergon_shared_cpus_rewidened_total{event="sync"}`. The counter belongs
  to the plugin process, starts at 0 and goes up only when a container had
  lost its shared CPUs. Alert on
  `ergon_shared_cpus_rewidened_total{event="sync"} > 0` (or on the plugin's
  `sync: re-widen` log line), not on `increase()`: the re-widen comes right
  after a new plugin pod connects, usually before its first scrape, and
  `increase()` ignores a new series' first sample. The alert keeps firing
  until that plugin pod restarts.
  The pod is Ready again only once its cpuset holds both lists. In the
  e2e the helper was back on its shared CPU by then.
In 20 outage cycles on a loaded kind host, the helper ran on an exclusive CPU
during each outage. The probe reported success only after the node saw both CPU
sets again. Use it to detect broken placement. The run included a deliberate 5 s
hold and gives no production recovery deadline.

`test/e2e.sh` steps 9, 10 and 18 check this on kind and time it
([plugin outage timings](https://github.com/mimran1980/ergon/blob/main/k8s/nri-shared-cpus/BENCHMARKS.md#plugin-outage-timings-kind)).

## Limits and what is not verified

- **The plugin is root on the node.** With the install flags the chart
  mounts eight host paths: `/var/run/nri`, `/var/lib/kubelet/device-plugins`
  and `/opt/ergon/bin` read-write; the host's `/dev` at `/host/dev`,
  `/sys/fs/cgroup`, the kubelet config, `/sys` and `/proc` read-only. The
  `:dev` manifest mounts the same. No `hostPID`, no `hostNetwork`,
  not privileged, `capabilities.drop: [ALL]`,
  `readOnlyRootFilesystem: true`, seccomp `RuntimeDefault`. API access only
  to create Events (chart `events.enabled`, default on; off removes `--events`
  and the RBAC, and the token too unless `config.profiles` needs it), plus a get-only ClusterRole on nodes
  when `config.profiles` is set.
  Only namespaces in the allowlist may opt in.
- **AKS** has no supported way to enable containerd NRI plugins and no
  `reservedSystemCPUs`. Not supported.
- **CRI-O** users use its `shared_cpuset` instead.
- **Bottlerocket** is not supported for shared CPUs.
- `kubectl exec` and exec probes start on any CPU of the cpuset, exclusive
  ones included. No exec probes on hot containers; run debug commands as
  `ergon-cpus -- <cmd>`.
- In-place CPU resize leaves the CPU env stale. Use
  `resizePolicy: RestartContainer` for `cpu`.
- **EKS AL2023**: the kubelet settings are in a `config.json.d/` drop-in,
  so hot pods need `kubeletConfigDir`
  ([Use the public chart](#use-the-public-chart)). Without it every hot
  pod is refused there.
- The plugin reads the kubelet's flags from the host proc, but it does not
  notice a mounted `kubeletConfigDir` that the kubelet does not use (no
  `--config-dir`). The check then trusts drop-ins the kubelet ignores; `kubeletConfigZ` with a fresh `/configz`
  copy cross-checks.
- **Measured on one Azure Cobalt VM.** With the plugin on and helpers busy on
  the shared CPU, the probe on CPU 3 had a median gap of 0.02 µs and p99.99 of
  0.03 µs. The largest gaps in three 60 s runs were 4.81 to 5.52 µs. The sampler
  counted no interrupts or involuntary switches there. The
  [evidence](https://github.com/mimran1980/ergon/blob/main/k8s/nri-shared-cpus/BENCHMARKS.md)
  points below the guest, but cannot separate host scheduling from hardware.
- **Verified on EKS AL2023** (Kubernetes 1.36, `c8g.xlarge`), with a build of the
  0.1.9 source: the install, both resources, the refusals and the admission
  policy. An ENI the VPC CNI attaches after boot can come up with its IRQs on
  the shared CPU, and the plugin then refuses whole-CPU hot containers. Run
  [`irq-affinity.service`](https://github.com/mimran1980/ergon/blob/main/k8s/nri-latency-pods/node/irq-affinity.service)
  on the node: it moves them back.
- **A helper can wait for its shared CPU.** On EKS a sleeping thread normally
  ran 2 to 11 µs after its timer. When other threads kept the CPU busy it waited
  for their turns: 21.17 ms was the longest. Keep work with a deadline of tens of
  milliseconds or less off a busy shared CPU.
- **Not measured:** how often node events reach isolated CPUs in
  production; the spin loop on EKS.

**Decision.** Use the plugin on kind or a self-managed node where you can
reserve system CPUs and enable NRI. The quiet runs on one Azure Cobalt VM peaked
at 5.52 µs between loop turns. A separate trace caught a 40.60 µs gap during a
systemd timer event. Keep node jobs out of trading hours. Neither result
predicts a worst case on another node. AKS, CRI-O and Bottlerocket are outside
the supported set.
