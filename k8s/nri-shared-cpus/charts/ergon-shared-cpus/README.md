# ergon-shared-cpus chart

A Guaranteed Kubernetes pod gets its exclusive CPUs plus the node's shared
housekeeping CPUs, and every new thread starts on the shared ones, so the
busy-spin loop keeps its core. One DaemonSet: a containerd NRI plugin and a
kubelet device plugin.

Install verified on EKS AL2023 (`../../RELEASE.md`). Latency: `../../BENCHMARKS.md`.

## Install

The chart does not set the boot line, the kubelet or containerd. Each node
needs:

- Kubernetes >= 1.33, `cpuManagerPolicy: static`;
- `reservedSystemCPUs` = the IRQ CPU(s) + the shared CPUs;
- kernel >= 6.2 with cgroup v2;
- containerd >= 2.2 with the NRI default validator on;
- the label `ergon.io/shared-cpus=true`;
- the kubelet config at `/var/lib/kubelet/config.yaml`, or set
  `hostContract.kubeletConfig.path`. The plugin pod does not start
  without it. A kubelet started with `--config-dir` also needs
  `hostContract.kubeletConfigDir` (EKS AL2023, below).

Run [`ergon-tune`](../../../../tune/README.md) on the node first: it reads the
host and names each finding with its fix.

In a pod labelled `ergon.io/latency: hot`, each container with a whole-CPU
request is also checked at create (a fraction of a CPU or none is the shared
pool, not checked): every
exclusive CPU in `isolcpus`, no shared CPU isolated or in `nohz_full`,
`cpuCFSQuota` not false, and NIC IRQs on `reservedSystemCPUs` minus
`sharedCpus`. A miss refuses that create. The check reads the kubelet file
merged with its drop-in directory when `kubeletConfigDir` is set.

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

**EKS AL2023** (verified on EKS 1.36): nodeadm writes `/etc/kubernetes/kubelet/config.json` and the
`NodeConfig` kubelet settings as the drop-in
`/etc/kubernetes/kubelet/config.json.d/40-nodeadm.conf`, and runs the
kubelet with `--config-dir` on that directory:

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

Without `kubeletConfigDir` every hot create on EKS AL2023 is refused.

### No node label

Use a label the nodes already carry (EKS managed node groups:
`eks.amazonaws.com/nodegroup`). Helm merges maps, so delete the default
selector with an explicit `null`:

| where | setting |
|---|---|
| `--set` | `--set 'nodeSelector.ergon\.io/shared-cpus=null' --set 'nodeSelector.eks\.amazonaws\.com/nodegroup=trading'` |
| values file | `nodeSelector: {ergon.io/shared-cpus: null, eks.amazonaws.com/nodegroup: trading}` |
| pod | `nodeSelector: {eks.amazonaws.com/nodegroup: trading}` (optional: a pod asking for `ergon.io/shared-millicpus` only fits nodes where the plugin runs) |

Without the `null` the DaemonSet needs both labels. Check with
`helm template ... | grep -A2 'nodeSelector:'` before installing.

### Why a hot pod was refused

A pod labelled `ergon.io/latency: hot` that is refused gets one line naming
each failed node check, what was seen, what is needed and the fix. To check a
node without a pod, run `ergon-cpus explain` in the plugin pod (PASS, FAIL or
SKIP per check, exit 1 on a failure):

```sh
kubectl -n ergon-system exec pod/<plugin pod> -- /ergon-cpus explain \
  --config /etc/ergon-shared-cpus/config.yaml \
  --kubelet-config /host/kubelet-config \
  --kubelet-config-host-path /var/lib/kubelet/config.yaml \
  --host-sys /host/sys --host-proc /host/proc
```

Give `explain` the same flags the plugin has, or it reads other files than
the plugin does and can disagree with it. `helm install` prints this command
in its notes, rendered from `hostContract.*`: it adds
`--kubelet-config-dir /host/kubelet-config-dir` and
`--kubelet-config-dir-host-path` when `kubeletConfigDir` is on
(EKS AL2023: without it `explain` reads only `config.json`), and likewise
`--kubelet-configz` and `--kubelet-overrides`. The same flags are the plugin
pod's own arguments: `kubectl get ds ergon-shared-cpus -o yaml`.

## Key values

| key | default | effect |
|---|---|---|
| `config.sharedCpus` | `"4"` | Required. Inside `reservedSystemCPUs`, not an IRQ CPU |
| `config.namespaces` | `[trading]` | allowlist; empty refuses every opt-in |
| `config.oversubscription` | `1` | capacity = `len(sharedCpus) × 1000 ×` this |
| `events.enabled` | `true` | post a Warning Event on a refused or warned hot pod: passes `--events`, mounts the service-account token and adds a ClusterRole that may only `create` Events. `false` renders none of it, unless `config.profiles` is set: profiles need the token to read the node once. A null `events` block is the default (on) |
| `config.hotContract.mode` | `enforce` | `warn` lets a hot create go on after a failed node check (log line, `ergon_shared_cpus_warned_total`, an Event; gauge 0); `enforce` refuses it. With `config.profiles` the top-level mode is the default of each profile that sets none. `enforce` renders no `hotContract` block |
| `nodeSelector` | `ergon.io/shared-cpus: "true"` | Helm merges maps: to use another label set the new key and set this one to `null` ([no node label](#no-node-label)) |
| `image.digest` | empty | `sha256:…` renders `repository@digest` |
| `layoutRevision` | empty | a ConfigMap edit does not roll the DaemonSet: drain, then set a new revision |
| `admission.create` | `false` | `true` installs the latency-pod admission policy and PriorityClasses |
| `hostContract.{kubeletConfig,sys,proc}.enabled` | `true` | mount the kubelet file, `/sys` and `/proc` read-only for the hot-pod check |
| `hostContract.kubeletConfig.path` | `/var/lib/kubelet/config.yaml` | the kubelet config file on the node |
| `hostContract.kubeletConfigDir.enabled` | `false` | mount the kubelet's `--config-dir` read-only (a `Directory`: a missing path keeps the pod from starting) and merge its `*.conf` drop-ins as the kubelet does |
| `hostContract.kubeletConfigDir.path` | `/etc/kubernetes/kubelet/config.json.d` | the drop-in directory on the node (the EKS AL2023 path) |

## Chart and image move together

This chart renders what its image reads. With events on (the default) the
DaemonSet passes `--events`, a flag an image older than this release does not
have, and `config.hotContract.mode: warn` renders a `hotContract` block it
refuses. Keep `image.tag` at the chart's own `appVersion`. A source-chart
install or upgrade that pins an older image must set `events.enabled=false`
and leave `hotContract.mode` at `enforce`: then the render has neither, and the
older image reads it.

To roll back, delete the pods that use `ergon.io/shared-burst-cpus` first. An
older plugin does not know that resource: a running burst container would be
treated as foreign and not held, and a restart would give it one shared CPU
while its environment still says `ERGON_SHARED_BURST_CPUS=N`.

## Plugin outages

While the plugin is down, a kubelet restart shrinks every running exclusive
container's cpuset to its exclusive CPUs, and helpers run there until the
plugin is back. `required-plugins` only refuses creates. To detect it, start
the app as `ergon-cpus --ready-addr :8086 -- <app>` and give the container an
`httpGet` readiness probe on `:8086/placement`. The pod leaves Ready while the
shared CPUs are missing from `cpuset.cpus.effective`. It is Ready again only
once the plugin has re-widened the cpuset. On the node, alert on
`ergon_shared_cpus_rewidened_total{event="sync"} > 0`, not on `increase()`:
the counter is per plugin process and the re-widen usually lands before the
new plugin pod's first scrape.

Every value: `values.yaml` (`helm show values`). Node setup, pod shape,
admission, failure modes and limits:
[k8s/nri-shared-cpus](https://github.com/mimran1980/ergon/tree/main/k8s/nri-shared-cpus).

Apache-2.0.
