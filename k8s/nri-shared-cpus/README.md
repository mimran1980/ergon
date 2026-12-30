# ergon-shared-cpus

A Guaranteed Kubernetes pod gets its exclusive CPUs and the node's
shared housekeeping CPUs, and every new thread starts on the shared ones.
The busy-spin loop keeps its exclusive core; only sleepy helpers (dial, TLS,
warnings, Aeron conductors) run on the shared CPUs.

One daemon (a containerd NRI plugin and a kubelet device plugin) plus a small
tool, `ergon-cpus`. Source:
<https://github.com/mimran1980/ergon/tree/main/k8s/nri-shared-cpus>.

**This is not a new idea.** [Related projects](#related-projects) credits the
projects this builds on and the Kubernetes work in the same area. What is here
is one containerd NRI approach; choose whichever fits your cluster.

## Status

| item | state |
|---|---|
| tag | 0.1.9 (and `latest`) |
| image | `ghcr.io/mimran1980/ergon-shared-cpus:0.1.9`. Anyone can pull it; no image pull secret |
| chart | `oci://ghcr.io/mimran1980/charts/ergon-shared-cpus` version `0.1.9` |
| digests | `docker buildx imagetools inspect ghcr.io/mimran1980/ergon-shared-cpus:0.1.9` |
| platforms | `linux/amd64`, `linux/arm64` |
| checked | The unit lane, the cgroup lane and the kind e2e (`test/e2e.sh`, 23 steps, 0 failed) at the 0.1.9 source on arm64 (2026-12-30). On an x86 host with SMT last at 0.1.8 |
| verified on EKS | the 0.1.9 source on two AL2023 `c8g.xlarge` nodes, Kubernetes 1.36, containerd 2.3.7 (2026-12-30), the image from the run's own registry, not GHCR: install, both resources, refusals and the admission policy ([RELEASE.md](RELEASE.md)) |
| measured | one Azure Cobalt VM, helpers on the shared CPU, with the [node settings](#quiet-isolated-cpus): p50 0.02 µs, p99.99 0.03 µs, max 4.81 to 5.52 µs over 3 reps of 60 s, 0 involuntary switches; 3.5 to 5.5 µs is the hypervisor's floor. Shared-CPU scaling as designed. On EKS, a helper's wake-up wait on the shared CPU: p50 2.5 to 6.5 µs, max 21.17 ms when the CPU is busy ([BENCHMARKS.md](BENCHMARKS.md)) |
| not measured | how often node events reach isolated CPUs in production ([BENCHMARKS.md](BENCHMARKS.md#remaining-risk-node-events)) |
| release gate | [`RELEASE.md`](RELEASE.md) |

## Quick start

The chart does not set the boot line, the kubelet or containerd. Do those
first. Kubernetes HFT tuning is that node setup plus this plugin plus the
admission policy, not another image:
[Kubernetes HFT tuning](https://mimran1980.github.io/ergon/deploy/hft.html).

1. **Prepare the node.**

   | setting | value | where it goes |
   |---|---|---|
   | Kubernetes | >= 1.33 | cluster |
   | kernel | >= 6.2, cgroup v2. The `cpu-partition` opt-in also needs `cpuset.cpus.exclusive`: Linux 6.7 or a vendor backport (the plugin reads the file, not the version) | node image |
   | CPU isolation | every CPU outside `reservedSystemCPUs` in `isolcpus` (`isolcpus=managed_irq,domain,<cpus>`), plus `nohz_full` and `rcu_nocbs` on them. Never a shared CPU | boot line |
   | isolated-CPU noise | THP `never`; the fair server's runtime 0 on each isolated CPU ([below](#quiet-isolated-cpus)). Not checked by the plugin | every boot |
   | `cpuManagerPolicy` | `static` | kubelet config |
   | `reservedSystemCPUs` | the IRQ CPU(s) plus the shared CPUs | kubelet config |
   | `cpuCFSQuota` | not `false`; feature gate `DisableCPUQuotaWithExclusiveCPUs` not `false` | kubelet config |
   | kubelet config file | `/var/lib/kubelet/config.yaml` (kubeadm, kind). The plugin pod does not start without it. Another path: `--set hostContract.kubeletConfig.path=<file>`. A kubelet started with `--config-dir` also needs `hostContract.kubeletConfigDir`. EKS AL2023: [below](#eks-al2023) | node |
   | NIC IRQs | every hardware NIC IRQ, requested and effective affinity, on the IRQ CPU(s): `reservedSystemCPUs` minus `sharedCpus`. A VMBus synthetic NIC (e.g. hv_netvsc) has no hardware IRQ: each VMBus channel's cpu must be one of those CPUs | node (IRQ pinning) |
   | containerd | >= 2.2, NRI default validator on (block below) | containerd TOML |
   | `ergon.io/shared-cpus=true` | the DaemonSet schedules only on labelled nodes. Cannot label nodes: [use an existing label](#node-selectors) | node label |

   ```toml
   [plugins."io.containerd.nri.v1.nri".default_validator]
     enable = true
     # leave required_plugins empty: a node-wide list would also block
     # kube-system pods and this plugin's own pod while it is down
   ```

   In a pod labelled `ergon.io/latency: hot`, each container that asks for
   isolated CPUs (a whole-CPU request) is checked at create against the CPU
   isolation, kubelet and NIC IRQ rows, read from the kubelet file (merged
   with its drop-in directory when that is set), `/sys` and `/proc`. A miss
   refuses that create
   (`CreateContainerError`, naming every failed check and its fix:
   [Hot-label refusals](#hot-label-refusals)). Unlabelled pods get the same
   grants without the check.

   Run [`ergon-tune`](../../tune/README.md) on the node as well: it reads the host and names each finding with its fix.

2. **Install the chart.** `config.sharedCpus` must be inside this node's
   `reservedSystemCPUs` and must not be an IRQ CPU. The three
   `hostContract` flags mount the kubelet file, `/sys` and `/proc`
   read-only for the hot-pod check.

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

   <a id="node-selectors"></a>**No node label?** The label is only a
   scheduling convention. Use a label the nodes already carry (EKS managed
   node groups: `eks.amazonaws.com/nodegroup`). Helm merges maps, so the
   chart's default selector must be deleted with an explicit `null`:

   | where | setting |
   |---|---|
   | `--set` | `--set 'nodeSelector.ergon\.io/shared-cpus=null' --set 'nodeSelector.eks\.amazonaws\.com/nodegroup=trading'` |
   | values file | `nodeSelector: {ergon.io/shared-cpus: null, eks.amazonaws.com/nodegroup: trading}` |
   | pod | `nodeSelector: {eks.amazonaws.com/nodegroup: trading}` in the pod spec (optional: a pod asking for `ergon.io/shared-millicpus` only fits nodes where the plugin runs) |

   Without the `null` the DaemonSet needs both labels. Check the rendered
   selector before installing:

   ```sh
   helm template ergon-shared-cpus oci://ghcr.io/mimran1980/charts/ergon-shared-cpus --version 0.1.9 \
     --set 'nodeSelector.ergon\.io/shared-cpus=null' \
     --set 'nodeSelector.eks\.amazonaws\.com/nodegroup=trading' | grep -A2 'nodeSelector:'
   ```

   <a id="eks-al2023"></a>**EKS AL2023** (verified on EKS 1.36 with the 0.1.9 source). nodeadm writes the base
   `/etc/kubernetes/kubelet/config.json`, puts the `NodeConfig` kubelet
   settings in `/etc/kubernetes/kubelet/config.json.d/40-nodeadm.conf`, and
   starts the kubelet with `--config-dir` on that directory. The plugin
   merges the `*.conf` drop-ins over the file as the kubelet does:

   ```sh
   helm install ergon-shared-cpus oci://ghcr.io/mimran1980/charts/ergon-shared-cpus \
     --version 0.1.9 \
     --namespace ergon-system --create-namespace \
     --set-string config.sharedCpus=0 \
     --set 'config.namespaces={trading}' \
     --set hostContract.kubeletConfig.enabled=true \
     --set hostContract.kubeletConfig.path=/etc/kubernetes/kubelet/config.json \
     --set hostContract.kubeletConfigDir.enabled=true \
     --set hostContract.sys.enabled=true \
     --set hostContract.proc.enabled=true
   ```

   The drop-in directory exists only when `NodeConfig` sets
   `spec.kubelet.config` (it must: that is where `cpuManagerPolicy: static`
   goes); without it the plugin pod does not start. Without
   `kubeletConfigDir` every hot pod on EKS AL2023 is refused.

3. **Apply the admission policy** (or set `admission.create=true`: [chart values](#chart-values)).
   Skip `admission/examples/` and the mutating policy.

   ```sh
   kubectl apply -f k8s/nri-latency-pods/admission/priority-class.yaml \
                 -f k8s/nri-latency-pods/admission/validating-admission-policy.yaml
   ```

   It is the HFT admission check. A pod labelled `ergon.io/latency: hot` is
   denied for:
   - an exec startup, readiness or liveness probe, or a lifecycle exec handler;
   - an always-restart sidecar;
   - a shared-millicpu request missing from any application container;
   - a `required-plugins` annotation that is not the exact plugin token;
   - a fractional CPU, or no `resizePolicy: RestartContainer` for `cpu`;
   - no priority class, or one whose value is not above 100.

   Admission does not control a later `kubectl exec`.

4. **Run a Guaranteed pod** in an allowlisted namespace. It asks for integer
   CPUs and for `ergon.io/shared-millicpus` (millicpus, because extended
   resources are whole numbers and requests must equal limits).
   [`deploy/example-pod.yaml`](deploy/example-pod.yaml) is the full shape.

   ```yaml
   apiVersion: v1
   kind: Pod
   metadata:
     name: trader
     namespace: trading                       # must be in the plugin's allowlist
     annotations:
       required-plugins.noderesource.dev: '["ergon-shared-cpus"]'   # fail closed
   spec:
     nodeSelector: { ergon.io/shared-cpus: "true" }
     containers:
     - name: app
       image: my-app
       resources:
         requests: { cpu: "2", memory: 1Gi, ergon.io/shared-millicpus: "250" }
         limits:   { cpu: "2", memory: 1Gi, ergon.io/shared-millicpus: "250" }
   ```

   Burst variant: reserve 50 millicpus on the node, spread over 2 shared
   CPUs ([Burst](#burst-reserve-little-spread-wide)):

   ```yaml
         requests: { cpu: "2", memory: 1Gi, ergon.io/shared-millicpus: "50", ergon.io/shared-burst-cpus: "2" }
         limits:   { cpu: "2", memory: 1Gi, ergon.io/shared-millicpus: "50", ergon.io/shared-burst-cpus: "2" }
   ```

5. **Verify.**

   ```sh
   kubectl -n ergon-system get pods -l app=ergon-shared-cpus   # Ready
   kubectl get node <node> -o jsonpath='{.status.allocatable.ergon\.io/shared-millicpus}'
   curl -s <pod-ip>:9466/readyz
   curl -s <pod-ip>:9466/metrics
   ```

   Inside the pod, check `cpuset.cpus.effective`, `ERGON_ISOLATED_CPUS`,
   `ERGON_SHARED_CPUS`, and PID 1 `Cpus_allowed_list` (shared CPUs only).
   These prove the plugin ran; [Did the isolation actually hold?](#did-the-isolation-actually-hold)
   proves the layout.

**Flux:** `HelmRepository` type `oci`, url `oci://ghcr.io/mimran1980/charts`,
chart `ergon-shared-cpus` version `0.1.9`, the same values (the three
`hostContract` ones included). Copy the two admission files into
the repo Flux applies. Do not point a Kustomization at all of `admission/`.

### Try it on kind

[examples/try](examples/try) is a throwaway kind cluster that pulls this
chart, runs a pod that gets the shared CPU, and shows the two hot-pod
checks refusing:

```sh
k8s/nri-shared-cpus/examples/try/run.sh
```

| | |
|---|---|
| needs | Docker (at least 6 CPUs), helm, kubectl, kind v0.33.0 |
| cleans up | writes its kubeconfig under `/tmp`; deletes the cluster after this run creates it. A preflight refusal, including a cluster that already has that name, does not delete it |
| passes when | the unlabelled pod's log shows `ERGON_SHARED_CPUS=0`, a non-empty `ERGON_ISOLATED_CPUS`, PID 1 `Cpus_allowed_list` of `0` and `nproc=1`; a hot pod is refused at create with `exclusive CPU not isolated`; the exec-probe pod is denied |
| does not | measure latency, or ask for hugepages, PTP or an isolated cpuset partition. A kind node shares the host kernel and has no `isolcpus`, so no hot pod can start there |
| status | last run on kind against chart 0.1.6 (2026-12-01) |

### Measured latency

The latency runs on one Azure Cobalt VM (a real `isolcpus` boot line, kind
on the VM, the chart and both images built from the checkout) are kept in
[`lab/results`](lab/results) and summarised in [BENCHMARKS.md](BENCHMARKS.md):
runs 20261024230400 (scale), 20261024233129 and 20261024234841 (bench,
trace, after the fixes). The probe is [`lab/gapprobe`](lab/gapprobe); build
its image with `docker build -t ergon-gapprobe:lab k8s/nri-shared-cpus/lab/gapprobe`
and run its unit tests with `just test-nri-lab`.

## What the app sees

For the pod in step 4, inside the container:

| item | value |
|---|---|
| `cpuset.cpus.effective` | the 2 exclusive CPUs plus 1 shared CPU |
| `ERGON_ISOLATED_CPUS` | the exclusive CPUs, sorted, comma list: `1,5` |
| `ERGON_SHARED_CPUS` | this container's shared CPUs: `4` |
| `ERGON_ISOLATED_CORES` | exclusive CPUs grouped by physical core: `1,5` |
| `ERGON_SHARED_MILLICPUS` | `250` |
| `ERGON_SHARED_BURST_CPUS` | the burst in CPUs (`2` in the variant above); set only when the pod asked for one |
| `ERGON_HELPER_CPUS` | same as `ERGON_SHARED_CPUS` |
| `OPENSHIFT_ISOLATED_CPUS` / `OPENSHIFT_SHARED_CPUS` | `1,5` / `4` (CRI-O style) |
| affinity of PID 1 and of every new thread | the shared CPUs only |

`250` is a quarter core of scheduler accounting only. The plugin adds
`ceil(M/1000)` shared CPUs (here 1). There is no hard cap: helpers may use
the whole shared CPU, shared with the kubelet, system daemons and other
pods.

### Shared CPUs: how much a pod gets

Measured on two shared CPUs, 4 busy helper threads a pod (run
20261024230400, [BENCHMARKS.md](BENCHMARKS.md#shared-cpu-scaling-run-20261024230400)):

| ask | gets | helpers used |
|---|---|---|
| 100 millicpus | 1 shared CPU (`ceil(M/1000)`, the least loaded at start) | 0.99 cores busy, 0.04 idle (1 % duty) |
| 1,001 millicpus | 2 shared CPUs | 1.99 cores |
| two pods on one shared CPU, `cpu: 1` and `cpu: 2`, 100 millicpus each | the same CPU | 0.33 and 0.66 cores: split by cgroup `cpu.weight`, which comes from the integer `cpu` request, not from M |

M is scheduler accounting only (allocatable `len(sharedCpus) x 1000 x
oversubscription`: 2000 here; a pod asking 2,100 stays Pending). No CPU
quota is set, so `nr_throttled` stays 0 and busy helpers take the whole of
their shared CPUs. The container's cpuset is its exclusive CPUs plus those.

### Burst: reserve little, spread wide

A pod that wants many shared CPUs but little reserved capacity adds a second
extended resource, `ergon.io/shared-burst-cpus`: how many shared CPUs the
container may spread over. The node still reserves only `shared-millicpus`.

```yaml
requests: { cpu: "2", ergon.io/shared-millicpus: "50", ergon.io/shared-burst-cpus: "2" }
limits:   { cpu: "2", ergon.io/shared-millicpus: "50", ergon.io/shared-burst-cpus: "2" }
```

| item | value |
|---|---|
| node reservation | `shared-millicpus`: 50. The load table counts only this |
| cpuset | the exclusive CPUs plus `max(ceil(millicpus/1000), burst-cpus)` shared CPUs (2 here), chosen least loaded first |
| quota and weight | none. The kernel gives the idle time on those CPUs, as for any shared-CPU pod |
| env | `ERGON_SHARED_BURST_CPUS=2`, only when a burst was asked for; `ergon-cpus show` reports it as `shared_burst_cpus` |

- Kubernetes forces request equal to limit on an extended resource, and a
  whole number. The burst resource is only a carrier for the number: the
  device plugin writes it into a container annotation the pod cannot forge.
- **Capacity.** The node advertises 256 device IDs for each shared CPU
  (`256 x len(sharedCpus)`, counting at most 64 shared CPUs: 16,384), and a
  container with `burst-cpus: N` uses N of them. So pods that burst fit as
  long as the total `burst-cpus` of the pods on the node stays within
  `256 x shared CPUs` (512 for two shared CPUs; each pod needs an exclusive CPU
  of its own, so a node never gets near that). Past it a pod is `Pending:
  Insufficient ergon.io/shared-burst-cpus` and the plugin never sees it. A pod
  whose create the plugin refused still counts until it is deleted. Allocatable
  on the node shows the figure.
- A burst needs the `shared-millicpus` request on the same container. With
  `annotationOptIn`, the pod annotation `cpu-shared-burst.ergon.io/<container>`
  (a whole number of CPUs) beside `cpu-shared.ergon.io/<container>` does the
  same job; the burst always comes from the source the request came from.
- The shipped admission policy needs no change: it already requires every
  request on a hot container to equal its limit, so a burst resource is
  accepted when both match, and the `shared-millicpus` request stays required.
- Any container that carries `cpu-shared-burst.ergon.io/<container>` without an
  opt-in is refused, as `cpu-shared.ergon.io/<container>` is.
- Node autoscaling (not verified): a scaler that adds nodes from zero must be told about the
  extended resources `ergon.io/shared-millicpus` and `ergon.io/shared-burst-cpus` (Cluster
  Autoscaler node-template tags; Karpenter cannot provision for an unknown extended resource).

| refused when | message names |
|---|---|
| the burst is below `ceil(millicpus/1000)` | the shared CPUs the request needs; raise the burst or drop it |
| the burst is above the node's shared CPUs | the node's shared CPUs and the highest burst allowed |
| a burst with no `shared-millicpus` request | request both, or drop the burst |
| the burst resource beside a request that came from the pod annotation | the burst resource needs the `shared-millicpus` resource; or set the burst with its pod annotation |
| the value is not a whole number of CPUs | the annotation and the accepted range |
| `ERGON_SHARED_BURST_CPUS` set by hand, no burst resource | request the resource |

## Pinning

Pin hot threads by index into `ERGON_ISOLATED_CPUS`. The app never needs
the real CPU numbers. Leave helpers alone: they start on the shared CPUs.

```c
/* Pin the calling thread to isolated CPU index i. Returns the CPU, or -1. */
int pin_isolated(int i);   /* full code in examples/pin.c */
```

See [examples/pin.c](examples/pin.c) (C) and
[examples/pin.rs](examples/pin.rs) (Rust, std only).

In Rust, the [`ergo-cpus`](../../cpus/) crate (not released yet) does this
without `unsafe`: it reads the lists, pins by index, and an `AffinityGuard`
puts a pinned hot thread on the shared CPUs while it creates helpers.

```rust,ignore
let cpus = ergo_cpus::Assignments::from_env()?;
cpus.pin_current_to_isolated(0)?;                       // the hot thread
let shared = ergo_cpus::AffinityGuard::to_shared(&cpus)?;
// create the Aeron conductor or a logging thread here: it starts on the shared CPUs
shared.restore()?;                                      // the hot thread is back on isolated index 0
```

Rules:

- Never run a spinner or SQPOLL on a shared CPU.
- Create helpers from a thread that is still on the shared set.
- Each sleepy helper checks `sched_getcpu()` when it wakes and alarms if it
  is not on `ERGON_SHARED_CPUS`.

Why the second rule:

- The createRuntime hook pins the threads that exist at create onto the
  shared CPUs. A thread created later inherits its creator's mask, so a
  helper created by a pinned hot thread inherits the hot mask. The
  application can change affinity with `sched_setaffinity`.
- That inheritance was observed for a C `pthread_create`
  (`test/e2e/pin-test.c` mode `masks`) on the Docker Desktop linuxkit
  kernel, which has no `isolcpus`.
- A Go 1.27 OS thread started from the hot-pinned thread kept the shared CPU
  `PinProcess` had set; it did not inherit the hot mask.
- Aeron: the client conductor `aeron-client`, started by a thread before
  that thread pinned itself, kept the creator's mask
  (a placement test in Docker without this hook). Aeron under the hook on a
  node, and the JVM, were not run.

How the pool is granted:

- The configured pool is fixed. A container does not receive all of it
  unless it asks for it: the allocator grants `ceil(M/1000)` CPUs,
  preferring the assignment it recorded for that pod and otherwise the
  least-loaded CPUs.
- For one trading process, request `M = 1000 × |S|` with
  `oversubscription: 1`. That uses the existing interface and grants the
  whole helper set. A smaller `M` still grants `ceil(M/1000)` CPUs, which is
  scheduler accounting, not a fraction of a core.
- A reconnect rebuilds the table from the environment recorded at create. It
  does not choose replacement helper CPUs for a container that is already
  running. Drain trading before changing the reservation, the profile or the
  shared list.

## ergon-cpus

One tool, four jobs.

| command | what |
|---|---|
| `ergon-cpus hook --shared S` | OCI `createRuntime` hook. The plugin injects it; it sets every thread of the new container to `S` |
| `ergon-cpus [--env NAME=SPEC]... [--affinity shared\|keep] -- cmd` | exec wrapper. Turns `isolated:<i>` into a real CPU number, then execs |
| `ergon-cpus explain` | runs every hot-node check on this node and prints PASS, FAIL or SKIP with the fix; exit 1 on a failure ([Hot-label refusals](#hot-label-refusals)) |
| `ergon-cpus show` | prints the lists, cores, affinity, the millicpus (and the burst, when there is one) and `cpuset.cpus.effective` as JSON |
| `ergon-cpus --ready-addr HOST:PORT [...] -- cmd` | the wrapper, plus a placement readiness endpoint beside the command ([plugin outages](#plugin-outages)) |

SPEC forms for `--env`:

| SPEC | becomes |
|---|---|
| `isolated:<i>` | the CPU at position `i` (from 0) of `ERGON_ISOLATED_CPUS`, the pod's exclusive CPUs sorted: an index, not a CPU number. With `2,3`, `isolated:0` is CPU 2 |
| `shared:<i>` | the CPU at position `i` of `ERGON_SHARED_CPUS` |
| `core:<j>` / `core:<j>:<t>` | CPU t (default 0) of core group j |
| `isolated` / `shared` | the whole list |

Aeron C media driver example (`media_driver` from
[ergo-aeron-driver](https://crates.io/crates/ergo-aeron-driver);
Aeron's `aeronmd` reads the same variables):

```yaml
command: ["ergon-cpus",
          "--env", "AERON_SENDER_CPU_AFFINITY=isolated:0",
          "--env", "AERON_RECEIVER_CPU_AFFINITY=isolated:1",
          "--", "media_driver"]
env: [{ name: AERON_THREADING_MODE, value: DEDICATED }]
```

Leave `AERON_CONDUCTOR_CPU_AFFINITY` and
`AERON_DRIVER_NATIVE_RESOURCE_AGENT_CPU_AFFINITY` unset: those agents start
on the shared CPUs. Keep `AERON_THREAD_AFFINITY_USE_CPUSET_OFFSETS` (before
Aeron 1.54: `AERON_DRIVER_CPUSET_AFFINITY`) false; the wrapper refuses to
translate Aeron variables when either is true.

## Chart values

The full list, with comments, is
[`values.yaml`](charts/ergon-shared-cpus/values.yaml); `values.schema.json`
rejects unknown keys. `config.*` keys become
`/etc/ergon-shared-cpus/config.yaml` ([Config](#config)).

| key | default | effect |
|---|---|---|
| `config.sharedCpus` | `"4"` | **required.** The housekeeping CPUs. Inside `reservedSystemCPUs`, not an IRQ CPU |
| `config.oversubscription` | `1` | capacity = `len(sharedCpus) × 1000 ×` this; 1–100, capacity at most 100,000 |
| `config.namespaces` | `[trading]` | allowlist; empty refuses every opt-in |
| `config.defaultAffinity` | `shared` | `shared`: inject the hook. `all`: no hook; use the wrapper |
| `config.hookPath` | `/opt/ergon/bin/ergon-cpus` | must end with `/ergon-cpus`; written as root on the node |
| `config.annotationOptIn` | `false` | allow `cpu-shared.ergon.io/<container>` without the device plugin |
| `config.metricsAddress` | `":9466"` | `/readyz`, `/healthz`, `/metrics` |
| `config.devRoot` | `/host/dev` | where the plugin sees the host's `/dev` (mounted read-only) to grant the PHC and PM QoS nodes |
| `config.rlimits.{memlock,nofile,rtPrio,nice}` | empty (block omitted) | ceilings a pod may ask for: `"inf"` or a positive count |
| `config.seccomp.ioUring` | `"off"` | opt-in grant: `off` or `allow` (`io_uring` seccomp; needs containerd 2.3 or later, earlier versions send NRI no seccomp policy and the ask is refused) |
| `config.seccompProfilePath` | `/etc/ergon-shared-cpus/ergon-io-uring.json` | no effect: nothing reads it |
| `config.ptp` | `"off"` | opt-in grant of the NIC PHC, read-only (a device cgroup rule denies write, root included; needs containerd >= 2.2, older runtimes are refused): `off` refuses every `ptp.ergon.io` ask, `auto` allows any PHC the node has, a `/dev/ptp*` path allows only that one. |
| `config.hugepagesAeronDir` | empty | no effect: it must be an absolute path, and nothing uses it. The app sets `AERON_DIR` |
| `events.enabled` | `true` | post a Warning Event on a pod whose hot create was refused. Passes `--events`, mounts the service-account token and adds a ClusterRole that may only `create` Events. `false`: no `--events`, no RBAC and no token, unless `config.profiles` needs it to read the node ([Event on the pod](#event-on-the-pod)) |
| `config.hotContract.mode` | `enforce` | `enforce` refuses a hot create when the node contract fails. `warn` logs it, counts it, posts an Event, sets the contract gauge to 0 and lets the create go on ([Warn mode](#warn-mode)). With `config.profiles` it is the default of each profile that sets none. `enforce` renders no `hotContract` block, so an older image reads the file |
| `config.nodeProfileLabel`, `config.profiles` | unset | named layouts, below |
| `image.repository` | `ghcr.io/mimran1980/ergon-shared-cpus` | |
| `image.tag` | empty: the chart's `appVersion` (`0.1.9`) | ignored when `image.digest` is set |
| `image.digest` | empty | `sha256:…` renders `repository@digest`; empty keeps `repository:tag` |
| `image.pullPolicy` | `IfNotPresent` | |
| `layoutRevision` | empty | a ConfigMap edit does not roll the DaemonSet. Drain trading workloads, then set a new revision, before changing `sharedCpus` |
| `admission.create` | `false` | `false`: a ConfigMap with `data.owner: external`; no policy and no PriorityClasses. `true`: installs `validating-admission-policy.yaml` (policy and binding) and `priority-class.yaml` (`ergon-hot`, `ergon-helper`) |
| `hostContract.{kubeletConfig,sys,proc}.enabled` | `true` | read-only host facts for the hot-pod check: `--kubelet-config`, `--host-sys`, `--host-proc`. With `kubeletConfig` off, every whole-CPU container of a pod labelled `ergon.io/latency: hot` is refused (`kubelet configuration is not mounted`) |
| `hostContract.kubeletConfig.path` | `/var/lib/kubelet/config.yaml` | a `File` mount: the plugin pod does not start when it is missing. Never `FileOrCreate` |
| `hostContract.kubeletConfigDir.enabled`, `.path` | `false`, `/etc/kubernetes/kubelet/config.json.d` | the kubelet's `--config-dir`, a read-only `Directory` mount passed as `--kubelet-config-dir`. Its `*.conf` drop-ins are merged over the kubelet file as the kubelet merges them (lexical order, subdirectories included, JSON merge patch: later fields win, lists replaced, maps merged by key). A missing directory keeps the plugin pod from starting; a drop-in the kubelet would reject (empty, unparsable, not `kubelet.config.k8s.io/v1beta1` `KubeletConfiguration`) refuses hot pods. Set it only when the kubelet runs with `--config-dir` at that path. Needs `kubeletConfig` on |
| `hostContract.{kubeletConfigZ,kubeletOverrides}.enabled` | `false` | optional: a copy of `/configz` that must agree with the merged kubelet config, or a kubelet argv file (or directory of them) whose checked flags must agree with it. Overrides are a conflict check, not a merge |
| `namespace` | `ergon-system` | the chart labels it Pod Security `privileged` |
| `nodeSelector` | `ergon.io/shared-cpus: "true"` | Helm merges maps: to use another label (for example `eks.amazonaws.com/nodegroup`) set the new key and set `ergon.io/shared-cpus` to `null` ([no node label](#node-selectors)) |
| `tolerations` | `[{operator: Exists}]` | |
| `resources` | requests `cpu: 10m`, `memory: 32Mi`; limit `memory: 64Mi` | |
| `metrics.port`, `metrics.service.enabled` | `9466`, `false` | |
| `extraHostPaths` | `[]` | extra host mounts: `name`, `path`, `mountPath`, optional `type`; `readOnly` defaults to `true` |

- Opt-in grants in this image: hugepages, an isolated cpuset partition
  (`cpu-partition`), `io_uring` seccomp and the NIC PHC. A pod asks for each
  by annotation; the last two also need the node's setting, `"off"` by
  default.
- `config.seccomp.ioUring` and `ptp` stay quoted `"off"`:
  unquoted `off` is a YAML 1.1 boolean.
- `cgroupRoot` is not a config field: the parser rejects it. The binary uses
  `/sys/fs/cgroup`; the DaemonSet mounts the host tree read-only there.

**Named layouts** (`config.profiles` and `config.nodeProfileLabel`):

- The chart then writes `profiles` and `nodeProfileLabel` and omits the flat
  `sharedCpus` key. The flat file stays the default. A file that sets both
  is rejected.
- The process reads the node once (`NODE_NAME`, a get-only ClusterRole on nodes) and
  picks the profile its `config.nodeProfileLabel` names. A missing label, an
  unknown profile or an empty `NODE_NAME` stops that process.
- It does not watch the node and does not change labels. Drain before
  changing a label or a profile. Running grants stay until those containers
  are recreated.
- A multi-node cluster was not started for this selection.

## Config

`/etc/ergon-shared-cpus/config.yaml`, from a ConfigMap. Strict YAML, no hot
reload.

```yaml
sharedCpus: "4"            # required. Inside reservedSystemCPUs
oversubscription: 1        # capacity = len(sharedCpus) x 1000 x this, max 100000
namespaces: [trading]      # allowlist; empty refuses every opt-in
defaultAffinity: shared    # shared (hook) | all (no hook; use the wrapper)
hookPath: /opt/ergon/bin/ergon-cpus   # must end with /ergon-cpus (written as root)
annotationOptIn: false     # allow cpu-shared.ergon.io/<container> without the device plugin
metricsAddress: ":9466"
hotContract:               # optional; an empty block or no mode is enforce
  mode: enforce            # enforce (default) | warn: see Hot-label refusals
```

## Hot-label refusals

In a pod labelled `ergon.io/latency: hot`, each container that asks for
isolated CPUs is checked against the node at create (the node settings in the
[quick start](#quick-start)). A container asks with a whole-CPU request (`1`,
`2`, ...), which is what the static CPU manager gives exclusive CPUs for. A
container with a fraction of a CPU (`500m`, `1500m`) or no CPU request runs on
the kubelet's shared pool and is not checked: init containers, sidecars and
other helpers can be sized that way. The optional
[admission policy](#quick-start) is stricter: it also requires whole CPUs on
every application container and denies always-restart sidecars.

A failed check refuses the create with one line: every failed check in
the order to fix them, each with what the node showed, what it needs and the
fix. The full detail stays in the plugin log.

```text
ergon-shared-cpus: node contract failed 2 checks, fix in this order: 1) cpu-manager-policy: observed cpuManagerPolicy: "none", expected cpuManagerPolicy: "static", fix set cpuManagerPolicy: static in the kubelet config, drain the node and restart the kubelet; 2) cpu-cfs-quota: observed cpuCFSQuota disabled, expected cpuCFSQuota not false, fix remove cpuCFSQuota: false from the kubelet config and restart the kubelet; full detail in the plugin log, or run `ergon-cpus explain` in the plugin pod
```

| check (fix order) | passes when |
|---|---|
| `kubelet-config` | the kubelet file (merged with its drop-ins) is mounted and parses |
| `cpu-manager-policy` | `cpuManagerPolicy: static` |
| `cpu-cfs-quota` | `cpuCFSQuota` not `false` |
| `exclusive-cpu-quota-gate` | `DisableCPUQuotaWithExclusiveCPUs` not `false` |
| `reserved-set` | the shared CPUs are inside `reservedSystemCPUs` (the running kubelet's `--reserved-cpus` over the file; every kubelet process found has to agree, and a set that cannot be told fails) |
| `smt-whole-cores` | SMT nodes only: `sharedCpus` and `reservedSystemCPUs` each hold every thread of every core they list. SKIP without SMT |
| `smt-full-pcpus-only` | SMT nodes only (online CPUs: a `nosmt` node is not SMT): `cpuManagerPolicy: static` and `cpuManagerPolicyOptions: {full-pcpus-only: "true"}` as the running kubelet has them. Sources: the kubelet process's own argv in the host proc (`hostContract.proc`; already expanded, so no systemd or env-file parsing; a process whose first word is named `kubelet*` or whose second word is `kubelet`; every such process is evaluated and the row fails if any has the option off, naming its pid; `--cpu-manager-policy-options` takes one `key=value` per use, a comma is not a separator, and its first use replaces the file's whole option map); the `/configz` copy (`hostContract.kubeletConfigZ`, the merged configuration; a static copy that may be stale, so when it disagrees with the live argv the row fails naming both and says to refresh or unmount it); the kubelet file and its `--config-dir` drop-ins. The file is the kubelet's own only when the argv's `--config` and `--config-dir` name the mounted ones (the chart passes the host paths with `--kubelet-config-host-path` and `--kubelet-config-dir-host-path`): otherwise, and the argv has no option flag, the row fails and says to mount the right files (`hostContract.kubeletConfig.path`, `hostContract.kubeletConfigDir.enabled`). With no kubelet process found and no configz, flag overrides cannot be verified: `explain` says "no kubelet process found in the host proc" and which chart value enables each source; the row passes when the file has the option on and fails when the file has it off. SKIP without SMT |
| `kubelet-configz`, `kubelet-overrides` | only when mounted: they agree with the kubelet file (policy, reserved CPUs and CFS quota for the overrides; on SMT nodes also `full-pcpus-only` for `/configz`). The overrides row reads plain flag text as before: it does not parse systemd units or environment files. The SMT rows take their flags from the running kubelet instead (see `smt-full-pcpus-only`) |
| `shared-online`, `shared-isolcpus`, `shared-nohz` | the shared CPUs are online, not in `isolcpus`, not in `nohz_full` |
| `nic-irq-affinity` | every NIC interrupt, requested and effective, is inside `reservedSystemCPUs` minus `sharedCpus` |
| `exclusive-isolated` | every exclusive CPU of the container is in `isolcpus` |

### SMT nodes

A node has SMT when any CPU lists more than one thread in its
`thread_siblings_list`. There the two `smt-` rows apply, so an operator learns
at the first hot pod (or from `ergon-cpus explain`) that the node cannot give
whole cores, not from a container refused for a split core later. Without SMT
both rows are SKIP, never PASS. What to set, and where:

| where | setting |
|---|---|
| plugin config (`config.sharedCpus`) | whole cores: every thread sibling of a listed CPU is listed (`0,8`, not `0` on two threads per core) |
| kubelet config (`reservedSystemCPUs`) | whole cores, and the shared CPUs inside them |
| kubelet config | `cpuManagerPolicy: static` and `cpuManagerPolicyOptions: {full-pcpus-only: "true"}`, so the kubelet hands out exclusive CPUs in whole cores. Changing the policy options needs a drained node, `/var/lib/kubelet/cpu_manager_state` removed and a kubelet restart. On EKS AL2023 put it in the `NodeConfig` `spec.kubelet.config`, which nodeadm writes to the `config.json.d` drop-in the plugin reads ([EKS AL2023](#eks-al2023)) |
| pod spec | a whole number of cores for each pod: `cpu` a multiple of the threads per core (`"2"` on two threads), `requests` equal to `limits` |

A failed row appears in the refusal line as `smt-whole-cores` or
`smt-full-pcpus-only`, with the observed value, the expected value and the fix,
under the same `node-contract` reason and metric label as every other row. The
`core-layout` refusal of the plugin is unchanged: it stays the last guard for a
container whose exclusive CPUs share a core with a shared CPU.

### Check a node without a pod: `ergon-cpus explain`

`explain` runs every check above against the node it runs on, with the same
code the plugin runs at create, and prints PASS, FAIL or SKIP for each with
`observed`, `expected` and `fix`. It exits 1 when a check fails, 0 when none
does, 2 for a usage error. It needs no pod. Run it in the plugin pod, with the
paths the DaemonSet mounts:

```sh
kubectl -n ergon-system exec pod/<plugin pod on that node> -- /ergon-cpus explain \
  --config /etc/ergon-shared-cpus/config.yaml \
  --kubelet-config /host/kubelet-config \
  --kubelet-config-host-path /var/lib/kubelet/config.yaml \
  --host-sys /host/sys --host-proc /host/proc
```

| flag | meaning |
|---|---|
| `--config FILE` or `--shared LIST` | the shared CPUs (a profiles file picks its list per node: use `--shared`) |
| `--exclusive LIST` | a container's exclusive CPUs. Without it `exclusive-isolated` is SKIP, never PASS |
| `--kubelet-config`, `--kubelet-config-dir`, `--kubelet-configz`, `--kubelet-overrides` | the same files as the plugin's flags (add `--kubelet-config-dir /host/kubelet-config-dir` when `hostContract.kubeletConfigDir` is on) |
| `--kubelet-config-host-path`, `--kubelet-config-dir-host-path` | where the node has those files (`hostContract.kubeletConfig.path`, `hostContract.kubeletConfigDir.path`). Without them `explain` cannot tell that a mounted file is not the kubelet's own, and can print PASS where the plugin refuses |
| `--host-sys`, `--host-proc` | the host's `/sys` and `/proc` (default `/sys`, `/proc`) |

### Event on the pod

The same short text is posted as a Warning Event on the pod, so it shows in
`kubectl describe pod`, not only in the container's `CreateContainerError`.

| item | value |
|---|---|
| reason | `ErgonSharedCpusRefused` (the create was refused), `ErgonSharedCpusWarned` (warn mode let it through) |
| when | a hot-node contract failure only, not every other refusal |
| rate | one Event per pod per reason per minute |
| how | a plain in-cluster REST POST from a background worker: the NRI handler never waits on the API server |
| RBAC | chart `events.enabled` (default `true`): a service account with the token mounted and a ClusterRole that may only `create` Events (the plugin only POSTs). `false` renders no `--events`, no service account and no RBAC, and no token unless `config.profiles` needs it to read the node. The raw manifests in `deploy/` post none. A chart with events on needs this release's image: it passes `--events` ([chart and image](#chart-and-image-move-together)) |
| failure | a failed post is logged (`event post failed`) and never changes the refusal |

### NIC discovery

`nic-irq-affinity` reads each network device's interrupts from
`<device>/msi_irqs`, then `<device>/irq`, then VMBus channels. An interrupt with
no `/proc/irq/<n>` directory is skipped. For ENA, the check reads installed
handlers from `/sys/kernel/irq/<n>/actions` because a ring resize can leave
the old affinity files in place after the handlers are removed. It checks
affinity for the installed handlers and checks again for handler or carrier
changes before allowing the create. An administratively up ENA NIC needs its
management handler and at least one handler per RX queue. If the list is
incomplete or the check detects a change, the kubelet retries the create.
A device that lists no interrupts refuses the whole check. The failure names
each source and its result, including the device path and driver, `msi_irqs`,
`device/irq`, and VMBus channels. For diagnosis it also includes the
`/proc/interrupts` lines that name the interface or its driver. The full text
is in the plugin log and in `explain`.

### Warn mode

`hotContract.mode: warn` (chart `config.hotContract.mode`) lets a hot create
go on after a failed contract. The plugin logs a warning with the full detail,
counts it in `ergon_shared_cpus_warned_total{reason="node-contract"}`, posts an
`ErgonSharedCpusWarned` Event when events are on, and sets
`ergon_shared_cpus_contract_ok` to 0. The counter is the durable trace: the
gauge is last-write-wins, so the next hot pod that passes sets it back to 1.
Any failure of the check goes on in warn mode, including an unreadable `/sys`
or `/proc` source; only a plugin with no node contract installed refuses in
both modes. Use it to roll the check out on a fleet, then set `enforce`, the
default.

### Chart and image move together

The chart renders what its own image reads: with events on (the default) the
DaemonSet passes `--events`, which an image older than this release rejects,
and a `hotContract.mode: warn` renders a block it refuses. Install and upgrade
the chart with its own `appVersion` image. A source-chart install that pins an
older image must set `events.enabled=false` and keep `enforce`: that render has
neither. To roll the plugin back, delete the pods that use
`ergon.io/shared-burst-cpus` first: an older plugin treats a running burst
container as foreign, does not hold it, and a restart gives it one shared CPU
while its environment still says `ERGON_SHARED_BURST_CPUS=N`.

## Failure modes

| event | effect |
|---|---|
| plugin down at create | `required-plugins` makes the create fail (containerd >= 2.2); the wrapper refuses without `ERGON_SHARED_CPUS`; the device plugin is down too, so the resource does not allocate. This does not protect a pod that is already running |
| kubelet restart, plugin up | the re-write goes through `UpdateContainer` and keeps the union. The plugin does not clear a CPU quota |
| kubelet restart, plugin down | cpuset shrinks to the exclusive CPUs; helpers fall onto them for the whole outage. Nothing prevents it. A pod started through `ergon-cpus --ready-addr` with an `httpGet` readiness probe on it detects it and leaves Ready; `Synchronize` re-widens on return, and the pod is Ready again only once its cpuset is whole ([plugin outages](#plugin-outages)) |
| a burst below the request, above the node's shared CPUs, or without a request | the container is refused at create (`CreateContainerError`) with the fix in the message ([Burst](#burst-reserve-little-spread-wide)) |
| the burst IDs run out (`256 x shared CPUs`) | the next burst pod is `Pending: Insufficient ergon.io/shared-burst-cpus`; the plugin never sees it |
| rolling the plugin back to an image without the burst | delete the burst pods first ([chart and image](#chart-and-image-move-together)) |
| a pod newly labelled `ergon.io/latency: hot` whose container restarts in the same sandbox | containerd 2.2 hands NRI the sandbox's original labels, so the hot check is skipped for that restart. Pre-existing and not fixed here: recreate the pod |
| host drift (reserved set, quota, NIC affinity, isolation) | a new hot create is refused with one ranked line naming each failed check and its fix ([Hot-label refusals](#hot-label-refusals)). The plugin stays connected: `/healthz` stays up, and this is not a liveness restart |
| `sharedCpus` is not inside `reservedSystemCPUs` | every shared-CPU opt-in is refused, hot or not (`reserved-set`): the kubelet could give such a CPU to another pod as an exclusive one. The running kubelet's `--reserved-cpus` (host proc) overrides the file, on any node, each kubelet process that sets it has to hold the shared CPUs, and a mounted `/configz` or overrides copy has to hold them too (one that clears the set holds none). With `hotContract.mode: warn` it goes on. With no kubelet config mounted this is not known and only hot creates are refused |
| a mounted kubelet file, drop-in, `/configz` or overrides copy cannot be read or parsed | the reserved set is unknown: every shared-CPU opt-in is refused (`reserved-set`; hot ones as `node-contract`), or warned in `warn` mode |
| the running kubelet's reserved set cannot be told: the host proc cannot be opened or read to the end, a process cmdline cannot be read (one that exits meanwhile is skipped), a kubelet argv cannot be parsed, or it has no `--reserved-cpus` and its `--config` or `--config-dir` is not the mounted one | the same: every shared-CPU opt-in is refused (`reserved-set`). A process whose name only starts with `kubelet`, with neither `--config` nor `--config-dir`, is not taken for the kubelet unless it sets `--reserved-cpus` or its argv cannot be read. With `hostContract.proc` off the plugin reads its own `/proc`, finds no kubelet there and the file decides, so a `--reserved-cpus` flag is not seen |
| a node check takes longer than half of what is left of the NRI request timeout | counted as a failed check (refused, or warned in `warn` mode), so that NRI does not drop the plugin and create the container with no changes |
| node checks stuck in a read | a stuck check cannot be cancelled. At most 4 of each kind (hot, reserved-set) are left running; while all 4 are stuck, every further create that needs that kind fails it once its budget is spent. It recovers when a read returns, or on a plugin restart |
| `ptp.ergon.io` on containerd older than 2.2 | refused: the runtime drops the deny-write rule and the PHC would be writable |
| host drift with `hotContract.mode: warn` | the hot create goes on; the plugin logs the detail and `ergon_shared_cpus_contract_ok` is 0 until a create passes |
| the API server is unreachable, or the Event is forbidden | the refusal is the same; the failed post is logged and no Event appears |
| a NIC lists no interrupt | `nic-irq-affinity` fails, naming the device path, the driver and what each source returned |
| kernel < 6.2 or cgroup v1 | the plugin exits with one clear line |
| kernel has no `cpuset.cpus.exclusive` | shared-only pods work; every `cpu-partition` opt-in is refused and the pod stays out of the partition (6.7 or a vendor backport of that file) |
| one physical core is split between the exclusive and the shared CPUs | the container is refused, naming the core: on SMT the hot thread and the helpers would share one core, which is the noise this removes |
| SMT, and a pod asks for fewer CPUs than a core has threads, or the kubelet reserves half a core | the pod's exclusive CPU is one thread of a core whose other thread is shared or unmanaged, so the container is refused (the rule above). Size exclusive requests in whole cores (`cpu: "2"` on two threads per core), put whole cores in `reservedSystemCPUs`, and set `cpuManagerPolicyOptions: {full-pcpus-only: "true"}` so the kubelet allocates whole cores only. The e2e does this on an SMT host. A hot pod is told first by the node contract: `smt-whole-cores` and `smt-full-pcpus-only` ([SMT nodes](#smt-nodes)) |
| a CPU has no `thread_siblings_list` | the container is refused: without it the plugin cannot tell which CPUs share a core and will not guess |
| `numa.ergon.io` and the node's NUMA topology was never read | the container is refused, naming the cause: a binding is never chosen from a list nothing read |
| `numa.ergon.io: ""` on a machine with several NUMA nodes and no data NIC node recorded | the container is refused and told to name the node itself; node 0 would be a guess |

## Plugin outages

The plugin cannot protect a pod that is already running while the plugin
is down. If the kubelet restarts then, its CPU manager rewrites every
exclusive container's cpuset to the exclusive CPUs only. The kernel moves
each helper thread, whose mask is the shared CPUs, onto the exclusive
CPUs: they compete with the busy-spin loop until the plugin is back.
`required-plugins` only refuses creates.

**Detection.** Placement holds while the container's
`cpuset.cpus.effective` contains `ERGON_ISOLATED_CPUS` and
`ERGON_SHARED_CPUS`, the lists the plugin recorded at create. A shrunk
cpuset is missing the shared CPUs. In a cpu-partition pod a valid partition
holds the exclusive CPUs instead, so the probe also requires the
`ergon-isolated` child's `cpuset.cpus.partition` to read `isolated`: an
`isolated invalid` partition after an outage is not verified. Detection happens in the pod, because
during an outage nothing on the node is running to report it.

**Response.** The pod leaves Ready while placement is broken. Readiness
comes back only once the cpuset holds both lists again. In the e2e the
helper was back on its shared CPU by then (kernel 7.0; the plugin
requires 6.2 or later).
| where | what |
|---|---|
| pod spec | start the app through the wrapper with `--ready-addr`, and point an `httpGet` readiness probe at it. Exec probes are denied on hot pods (they start on any CPU of the cpuset); an `httpGet` probe runs from the kubelet, outside the container. The endpoint listens on every interface (the kubelet probes the pod IP) and returns the CPU lists; on a `hostNetwork` pod choose a port that is free on the node |
| app | stop the work that needs the exclusive CPUs (quoting, for instance) while the endpoint answers 503; poll it on localhost from a helper thread, or read `cpuset.cpus.effective` and compare it with the two lists the same way. Never from the hot thread |
| node | the plugin re-widens every managed container on reconnect (`Synchronize`, then once more after 2 s) and counts it in `ergon_shared_cpus_rewidened_total{event="sync"}`. The counter belongs to the plugin process, starts at 0 and goes up only when a container had lost its shared CPUs. Alert on `ergon_shared_cpus_rewidened_total{event="sync"} > 0`, or on the plugin's `sync: re-widen` log line. Do not use `increase()`: the re-widen comes right after a new plugin pod connects, usually before its first scrape, and `increase()` ignores a new series' first sample. The alert keeps firing until that plugin pod restarts |

```yaml
containers:
- name: app
  image: my-app                    # carries /usr/local/bin/ergon-cpus
  command: ["ergon-cpus", "--ready-addr", ":8086", "--", "my-app"]
  readinessProbe:
    httpGet: { path: /placement, port: 8086 }
    periodSeconds: 1
    failureThreshold: 1
```

`--ready-addr` starts `ergon-cpus ready` as a child process on the shared
CPUs before the wrapper execs the command, whatever `--affinity` says. It
answers every request with `200 placement verified: ...` or
`503 placement broken: <reason>`. It runs the check on each request and
does nothing between requests, so detection takes up to one probe period
after the kubelet's prober is running again. It logs one line to the
container's stderr on each change (`ergon-cpus ready: placement broken`,
`... verified`), with the timestamp from the container log. If it dies,
the probe gets no answer and the pod stays not Ready.

`test/e2e.sh` checks this. Step 4 reads the `ergon-cpus ready` child's
`Cpus_allowed_list` and requires it to equal the shared CPUs. In step 9 the endpoint answers 503 naming the
missing shared CPU and the pod goes NotReady. In step 10 it is Ready
again, and only after the plugin's re-widen. Step 18 repeats the outage
`E2E_OUTAGE_CYCLES` times (default 2) and times it; the run is in
[BENCHMARKS.md](BENCHMARKS.md#plugin-outage-timings-kind).

## Limits

- **AKS**: no supported way to enable containerd NRI plugins and no
  `reservedSystemCPUs`. Not supported.
- **CRI-O**: use its own `shared_cpuset` / `cpu-shared.crio.io` instead.
- **Bottlerocket** is not supported for shared CPUs.
- `kubectl exec` and exec probes start on any CPU of the cpuset, exclusive
  ones included. No exec probes or lifecycle exec handlers on hot containers.
  Admission of the Pod does not control a later exec session. Run debug
  commands as `ergon-cpus -- <cmd>`.
- Apps that read their CPUs from their own affinity (`nproc`,
  `sched_getaffinity`) see only the shared CPUs. Read
  `ERGON_ISOLATED_CPUS` or `cpuset.cpus.effective` instead.
- In-place CPU resize leaves the CPU env stale. Use
  `resizePolicy: RestartContainer` for `cpu`.
- **EKS AL2023**: the kubelet settings are in a drop-in, so hot pods need
  `kubeletConfigDir` ([install](#eks-al2023)). Without it every hot pod is
  refused there.
- The plugin reads the kubelet's flags from the host proc, but it does not
  notice a `kubeletConfigDir` that the kubelet does not use (no
  `--config-dir`). The check then trusts drop-ins the kubelet ignores. Turn on
  `kubeletConfigZ` with a fresh `/configz` copy to cross-check.
- Verified on EKS AL2023: the NRI socket, nodeadm TOML merge, the kubelet
  drop-in merge, `/opt` writable, `system-node-critical` outside
  kube-system. An ENI the VPC CNI attaches after boot can come up with its
  IRQs on the shared CPU, and the plugin then refuses whole-CPU hot containers.
  [`irq-affinity.service`](../nri-latency-pods/node/irq-affinity.service)
  moves them back to the IRQ CPU.
- Measured on one Azure Cobalt VM: the exclusive core with the plugin on,
  helpers on the shared CPU and the [node settings](#quiet-isolated-cpus),
  p50 0.02 µs, p99.99 0.03 µs, max 4.81 to 5.52 µs, 0 involuntary switches
  a minute; the hypervisor's floor is 3.5 to 5.5 µs ([BENCHMARKS.md](BENCHMARKS.md)).
  Node events still reach isolated CPUs ([below](#quiet-isolated-cpus)).
- A helper on a shared CPU that other threads keep busy can wait milliseconds
  for its turn: 21.17 ms was the longest on EKS, 2 to 11 µs is normal
  ([BENCHMARKS.md](BENCHMARKS.md#eks-c8gxlarge-run-eks-20261230-190610)). Keep
  work with a shorter deadline off it.

## Quiet isolated CPUs

`isolcpus` and `nohz_full` leave kernel work that is sent to every CPU.
The lab's trace named it ([BENCHMARKS.md](BENCHMARKS.md#what-reached-the-exclusive-cpu-and-the-fix)).
Set these on the node at every boot; the plugin does not:

| setting | value | why | note |
|---|---|---|---|
| `/sys/kernel/mm/transparent_hugepage/enabled` | `never`: that stops `khugepaged`; `madvise` still runs it (the lab's node was `madvise`) | `khugepaged` calls `lru_add_drain_all`, which runs a kworker on every CPU with queued pages | `transparent_hugepage=never` on the boot line also works. hugetlbfs pages are unaffected |
| `/sys/kernel/debug/sched/fair_server/cpu<N>/runtime`, each isolated N | `0` | the fair server's 1 s timer sends a nohz kick and a reschedule IPI, and keeps the tick on | kernel 6.12 and later; debugfs, lost at reboot (a oneshot unit after `sys-kernel-debug.mount`); safe only where nothing real-time runs on those CPUs |

Apply both at every boot from a oneshot unit, with a read-only `--check`
mode to confirm them.

What still reaches every isolated CPU: anything that calls
`lru_add_drain_all` (block-device ioctls, `systemctl daemon-reload` and
generators, `mlock`, page migration) or loads a BPF program (systemd
units, a container start with seccomp, an SSH login). The lab caught a
systemd daily timer doing both: a 40.60 µs max and 1 involuntary switch.

| rule | why |
|---|---|
| move systemd daily timers out of trading hours | generators' block-device ioctls and BPF loads |
| no pod starts or restarts on the node during trading | seccomp filters are BPF programs |
| no SSH logins to the node during trading | each login installs a seccomp filter |

## Did the isolation actually hold?

The checks above only prove the plugin ran. This proves an IRQ did not land on
a hot core. Method from [Tal-or/rps-debug](https://github.com/Tal-or/rps-debug):

1. On one exclusive CPU run a latency probe that records the worst gap
   (`oslat`, or a loop that prints its max).
2. On the same CPU run something that takes network interrupts, such as a socket
   reading traffic sent from another host.
3. Send the traffic and watch the probe.

A spike means an IRQ or a softirq reached the exclusive core: IRQ affinity or
RPS is wrong, or `sharedCpus` is not where the interrupts are handled. No spike
means the layout is doing its job. Run it with and without the plugin.

## Related projects

This plugin builds on ideas and work from several projects, and owes them
credit. Each takes its own approach; pick the one that fits your cluster.

| project | approach |
|---|---|
| [CRI-O `shared_cpuset`](https://github.com/cri-o/cri-o) | adds a node-wide shared CPU set to a Guaranteed container's cpuset, alongside its exclusive CPUs; built into CRI-O |
| [openshift-kni/mixed-cpu-node-plugin](https://github.com/openshift-kni/mixed-cpu-node-plugin) | an NRI plugin plus a device plugin that offers the shared CPUs as a device; its work continued in CRI-O |
| [kubernetes-sigs/dra-driver-cpu](https://github.com/kubernetes-sigs/dra-driver-cpu) | CPU allocation through DRA, CDI and NRI; mixed exclusive and shared allocation is being designed there ([#103](https://github.com/kubernetes-sigs/dra-driver-cpu/issues/103), [#149](https://github.com/kubernetes-sigs/dra-driver-cpu/pull/149), [#305](https://github.com/kubernetes-sigs/dra-driver-cpu/issues/305), [KEP-5517](https://github.com/kubernetes/enhancements/issues/5517)) |
| [containers/nri-plugins](https://github.com/containers/nri-plugins) topology-aware | exclusive and shared cores in one workload, with IRQ, frequency and NUMA policy, on containerd NRI |
| [antaloala/nri-cpuset-partition](https://github.com/antaloala/nri-cpuset-partition) | makes a container's cgroup a cgroup v2 `cpuset` partition |
| kubelet CPU Manager `static` + `reservedSystemCPUs` | exclusive CPUs per container; this plugin builds on it |

### Design choices here

| choice | why |
|---|---|
| runs on plain containerd NRI with no feature gate | the clusters it was written for run containerd |
| every new thread starts on the shared CPUs (OCI `createRuntime`) | a busy-spin loop pins itself to its exclusive CPU; everything else stays off it |
| pins by index (`pin_isolated`, `ergon-cpus`), never a real CPU number | the same image runs on any node layout |
| a container with a CPU quota is refused | a quota means the pod is not an exclusive Guaranteed integer-CPU pod |
| `sharedCpus` is set by the operator, inside `reservedSystemCPUs`; a split SMT core is refused | on a trading node the housekeeping set is a deliberate choice |
| no IRQ, governor or C-state policy | it only places threads; node tuning lives in [Kubernetes HFT tuning](https://mimran1980.github.io/ergon/deploy/hft.html) |
| the shared capacity is a scheduler resource (`ergon.io/shared-millicpus`) | the scheduler can see what is left |

## Develop

### Build and test

Nothing is installed on the host. Go and builds run in containers.

```sh
scripts/check.sh          # gofmt, go vet, go test -race, static builds, then the cgroup kernel lane
scripts/check.sh --local  # the unit lane on the host (CI)
scripts/check-cgroup.sh   # the cgroup kernel lane on its own
docker build -t ergon-shared-cpus:dev .
test/e2e.sh               # the 22-step kind e2e (Docker only, needs >= 8 CPUs)
```

- **cgroup kernel lane:** runs `test/cgroup` against a real cgroup v2
  hierarchy, in a privileged container with the host's cgroup namespace. The
  unit fixtures in `internal/hook` are ordinary files, so they accept writes
  a kernel would reject (a bare name in `cgroup.subtree_control` is EINVAL,
  for example). This lane proves the partition is one a real kernel will
  take a task in, and that one thread of a process can sit on the exclusive
  CPUs while the others stay on the shared ones.
- **e2e:** builds both images, creates a kind cluster, runs every check and
  deletes every container, cluster, image and volume it created, on success,
  failure and interrupt. It uses `ergon-shared-cpus:dev` and does not pull
  the public chart.

### Local manifests

The manifests in `deploy/` are the local build path. Their image is
`ergon-shared-cpus:dev`. Build it with `docker build -t ergon-shared-cpus:dev .`,
load it onto the node, edit `deploy/configmap.yaml`, then
`kubectl apply -f deploy/namespace.yaml -f deploy/configmap.yaml -f deploy/daemonset.yaml`.

The `:dev` DaemonSet needs eight host paths:

| host path | in the pod | mode |
|---|---|---|
| `/var/run/nri` | same | read-write |
| `/var/lib/kubelet/device-plugins` | same | read-write |
| `/opt/ergon/bin` | same | read-write |
| `/dev` | `/host/dev` | read-only |
| the host cgroup v2 tree | `/sys/fs/cgroup` | read-only |
| `/var/lib/kubelet/config.yaml` | `/host/kubelet-config` | read-only |
| `/sys` | `/host/sys` | read-only |
| `/proc` | `/host/proc` | read-only |

- The kubelet file is a `File` mount, not `FileOrCreate`: the pod does not
  start when that path is missing. The last three are the hot-pod check's
  inputs, passed as `--kubelet-config`, `--host-sys` and `--host-proc`, as
  the chart does.
- The namespace needs Pod Security `privileged`. It is root on the node:
  anything on the NRI socket can change any container.

### Trust

Only a marked container is touched: the device plugin's container
annotation `ergon.io/shared-millicpus` (pods cannot set container
annotations), or the pod annotation `cpu-shared.ergon.io/<container>` when
`annotationOptIn` is on. The marker also names the millicpu request. The
burst follows the same rule with `ergon.io/shared-burst-cpus` and
`cpu-shared-burst.ergon.io/<container>`, and only from the source the
request came from.

The `ERGON_*` env is set by the plugin and is not a marker: a pod can set
env by hand. On a container the plugin created, its own `ERGON_SHARED_CPUS`
replaces a hand-set one. A marked container created while the plugin was
down (a restart or a rollout) keeps the pod's env. It is re-widened at the
next sync or cpuset update only if that env hand-sets all of what the plugin
writes: `ERGON_SHARED_CPUS` of the right width, `ERGON_SHARED_MILLICPUS`
equal to the request, `ERGON_ISOLATED_CPUS` as a CPU list with none of the
shared CPUs and, with a burst, `ERGON_SHARED_BURST_CPUS` equal to it. The
plugin cannot tell such a container from its own. Re-widening only ever uses
CPUs inside `sharedCpus`, and does not run the create-time checks again
(node contract, reserved set, core layout). List the plugin in `required-plugins` so such a
create fails instead. A container that is no longer exclusive integer-CPU
(CPU quota or wrong shares) loses its shared CPUs.

### Contract

The resource name, the annotation keys and the env names are the contract.
Changes go in the repo `CHANGELOG.md`. `--version` prints the version, the
git describe string and the NRI module version.

Apache-2.0. The repo `LICENSE` applies.
