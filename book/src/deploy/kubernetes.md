# Kubernetes

A busy-spinning pod needs what a busy-spinning process on a VM needs: a whole
core per busy thread, interrupts elsewhere, no page faults. Kubelet has to be
told to give it that. The settings below apply to any low-latency pod; the
node examples are EKS on Amazon Linux 2023 with self-managed nodes.

Terms: [deployment glossary](overview.md#glossary).

The kubelet and pod settings are the same on x86 (`c7i`) and Graviton
(`c8g`, `c9g`). Graviton's kernel arguments: [hosts](hosts.md).

## Latency checklist

Use a dedicated node pool, tainted so only latency pods land there
([keep other pods in check](#keep-other-pods-in-check)).

**Node (kubelet and host):**

1. SMT off on x86, so one Kubernetes CPU is one physical core, the same as
   on Graviton ([SMT off](#smt-off)).
2. `cpuManagerPolicy: static` with `full-pcpus-only: "true"`: Guaranteed pods
   get whole cores of their own.
3. `reservedSystemCPUs`: the housekeeping cores, the same ones the kernel's
   boot line leaves out of isolation.
4. `topologyManagerPolicy: single-numa-node`: a pod's CPUs and devices on one
   NUMA node.
5. No CPU quota on the latency containers: kubelet 1.33 or later (the labs
   ran 1.36), `cpuCFSQuota` left at its default `true`. Do not set
   `cpuCFSQuota: false`: it removes every pod's CPU limit on the node
   ([why](#no-cpu-quota)).
6. The host settings under the kubelet: isolated cores, interrupts on
   housekeeping, transparent hugepages off, hugepages ([hosts](hosts.md)).

**Pod:**

7. For Guaranteed quality of service (QoS), set CPU and memory requests
   and matching limits for both in every container.
8. A whole-number CPU request on every busy-spinning container. With SMT
   off, one CPU is one core.
9. Each busy thread pinned to its own core from the pod's cpuset, under
   `SCHED_OTHER` (`SCHED_FIFO`: [settings](hft.md#settings)).
10. On CRI-O only: the annotations in [No CPU quota](#no-cpu-quota).
    containerd (EKS, k3s) ignores them.

**Check:**

11. At start: call [ergon-tune](../tune/overview.md)'s `t9_cpu_quota`
    before your loop; T9 warns about a CPU quota.
12. While it runs: `nr_throttled` stays flat ([verify](#verify)). In your
    own loop, call ergon-tune's `ThrottleWatch::check` from housekeeping.

## Nodes

**Kubelet** gives Guaranteed pods whole cores of their own (the static CPU
manager) and keeps a pod's CPUs and devices on one NUMA node (the topology
manager). The EKS node's `NodeConfig`, with `$reserved` the housekeeping
CPUs (`0` on a `c7i.4xlarge`: one CPU is one physical core, because SMT is
off):

```yaml
apiVersion: node.eks.aws/v1alpha1
kind: NodeConfig
spec:
  cluster:
    name: $cluster
    apiServerEndpoint: $endpoint
    certificateAuthority: $ca
    cidr: $cidr
  kubelet:
    config:
      cpuManagerPolicy: static
      cpuManagerPolicyOptions:
        full-pcpus-only: "true"
      reservedSystemCPUs: "$reserved"
      kubeReservedCgroup: ""
      systemReservedCgroup: ""
      topologyManagerPolicy: single-numa-node
      topologyManagerScope: pod
      memoryManagerPolicy: None
```

- `full-pcpus-only`: whole physical cores, never one hyperthread shared with
  another pod. With SMT off it is a safety net.
- `kubeReservedCgroup` and `systemReservedCgroup` are emptied because kubelet
  rejects `reservedSystemCPUs` while they are set.
- `memoryManagerPolicy: None`: a `c7i.4xlarge` has one NUMA node. On a
  multi-socket type, revisit it.
- `cpuCFSQuota` is not set: it stays `true`, so every pod keeps its CPU
  limit. The kubelet drops the quota itself on a container with exclusive
  CPUs ([No CPU quota](#no-cpu-quota)).

Set the boot options once. Repeat the second row before the node agent (kubelet)
starts. `nosmt` removes sibling threads. THP makes large pages automatically.
The separate hugetlbfs mount uses reserved pages. KSM merges identical pages and
NUMA balancing moves pages between memory nodes. `rmem_max` and `wmem_max` cap
receive and send buffers.

| when | what |
|---|---|
| once, then one reboot before kubelet | kernel command line: `nosmt`, every CPU but the reserved core isolated, interrupts on that core, no C-state cap ([evidence](hosts.md#c-states)), `transparent_hugepage=never`, 2 MiB hugepages, so kubelet's first start advertises `hugepages-2Mi` |
| every boot, before kubelet | interrupts on housekeeping, re-pinned on each link event; `irqbalance`, KSM, NUMA balancing off; THP off; `rmem_max`/`wmem_max` 16 MiB; Aeron's directory on a sized hugetlbfs |

Leave clocksource to the kernel. A forced `clocksource=tsc tsc=reliable`
turns the kernel's TSC checks off: use it only on bare metal, after the TSC
has been measured as the same across cores against a PTP/PHC reference.
Never on a VM.

Kubelet's reserved CPUs and the kernel's housekeeping CPUs are the same set:
interrupts and system daemons stay off the pods' cores. Label and taint the
dedicated nodes ([keep other pods in check](#keep-other-pods-in-check)).

## SMT off

SMT (hyper-threading) runs two logical CPUs on one physical core. They share
the core's execution resources: a pod with `cpu: 1` shares a core with its
twin, and its latency follows what the twin does. Turn SMT off on x86 latency nodes, so
one Kubernetes CPU is one physical core, as on Graviton, which has no SMT.

On Amazon EC2, choose the launch template for a virtual machine and kernel
settings for a physical host. `CoreCount` counts cores. `ThreadsPerCore` counts
hardware threads on each. `nosmt` turns off simultaneous multithreading at boot.

| where | how |
|---|---|
| EC2, virtual machine | the node group's launch template: `CpuOptions` with `CoreCount` (the type's default core count) and `ThreadsPerCore: 1`. Both fields are required; there is no extra charge. Not on bare metal (EC2 takes no CPU options there). EC2 will not change threads per core on T2, C7a, M7a, R7a, Apple silicon Mac or Graviton. C7a, M7a, R7a and Graviton already run one thread per core |
| EC2 bare metal, self-managed | the kernel's `nosmt` on the boot line. Before the kubelet's first start, writing `off` to `/sys/devices/system/cpu/smt/control` works too: write it, then delete `/var/lib/kubelet/cpu_manager_state` (the CPU manager state lists the old CPUs, and the kubelet crash-loops without the delete) |
| self-managed, k3s | `nosmt` on the kernel command line |

- With `ThreadsPerCore: 1` the instance runs half its usual vCPU count (a
  `c7i.4xlarge`: 8 cores, 8 vCPUs, not 16). Size pods and quotas for cores.
- `thread_siblings_list` still lists the offline twin. Name one CPU per core
  (the lowest id) in `reservedSystemCPUs` and in kernel arguments.
- Check it on the node: `/sys/devices/system/cpu/smt/active` reads `0`.

## Pods

- **Guaranteed QoS with whole cores.** Set CPU and memory requests and
  matching limits in every container. Ask for a whole number of CPUs on
  the container that spins.
- **Pin each busy thread to its own core from the pod's cpuset.** Read it from
  `Cpus_allowed_list` in `/proc/self/status`; in a privileged container
  `/sys/fs/cgroup/cpuset.cpus.effective` lists every host CPU. One logical
  CPU per physical core, and Aeron's client conductor off the busy cores.
- **Hugepages as a resource** (`hugepages-2Mi`), Aeron's directory from the
  node's hugetlbfs as a `hostPath`, and
  `AERON_CLIENT_PRE_TOUCH_MAPPED_MEMORY=true` on clients.
- **Handle SIGTERM.** Kubelet stops a pod with it; a PID 1 with no handler
  ignores it until SIGKILL, closing nothing.
- **Privileged only where needed:** a kernel-bypass driver that maps the NIC
  and locks hugepages. A client that only reaches the media driver through
  Aeron's directory is not.
- **`hostNetwork: true`** takes a kernel-UDP pod off the pod network's virtual
  interface. Not measured here.

## Keep other pods in check

A dedicated node pool only works if nothing else lands there.

- **Taint the latency nodes** (`NoSchedule`) and let only latency pods and
  the DaemonSets that must run there tolerate it: the CNI, kube-proxy, the
  node agent, a log collector, the media driver. Everything else stays off.
- **A `LimitRange` per namespace** with a default CPU request and limit for
  containers, and a `ResourceQuota` for the namespace. An unlabelled pod
  then cannot ask for half a node.
- **Small CPU requests and limits on the DaemonSets that stay** (log
  collectors, a metrics agent): a limit keeps a burst off the latency
  cores. Give both; a limit with no request still lets them burst up to it.
- **`PriorityClass`:** one high class for latency pods, a low one for the
  rest. A latency pod then preempts, not the other way round.
- **Kubelet 1.33 or later** with the static CPU manager: only a Guaranteed
  whole-CPU container loses its quota; everything else keeps its CPU limit
  ([No CPU quota](#no-cpu-quota)).

**`strict-cpu-reservation`** (kubelet policy option, GA in 1.35): by default
the shared CPU pool includes `reservedSystemCPUs`, so a Burstable pod or a
fractional sidecar can run on the reserved CPUs. `strict-cpu-reservation:
"true"` keeps everything that was not given those CPUs off them. Use it only
when nothing but the system (and threads you pin there yourself) may use
them: it breaks anything that needs the shared pool by default, such as a
fractional sidecar in a latency pod or a helper thread left on the shared pool. The
shared-CPU NRI plugin (`ghcr.io/mimran1980/ergon-shared-cpus:0.1.9`; chart `oci://ghcr.io/mimran1980/charts/ergon-shared-cpus` version `0.1.9`)
lends shared CPUs from `reservedSystemCPUs` to a pod's helper threads and expects the
default, so leave `strict-cpu-reservation` off while using it.

## No CPU quota

- A CPU quota (Linux's CFS bandwidth control) lets a container's threads run
  for at most the quota in each 100 ms period. Kubernetes sets it from the
  container's CPU limit.
- A busy-spinning thread uses its core all the time, so it runs at the cap.
  When the container's other threads push it over, the kernel stops every
  thread in it until the period ends: a stall of milliseconds.
- A pod has a quota of its own too: the sum of its containers' limits. From
  inside a container, only `cpu.stat.local` shows it.

{{#include ../diagrams/cpu-quota.html}}

Read `cpu.max` as quota then period, both in microseconds. `max` means no quota
at that level. Check both levels. A helper container (sidecar) can still hit its
own limit while the pod has none. Keep the node default and check the actual
files.

| case | container `cpu.max` | pod `cpu.max` |
|---|---|---|
| default (`cpuCFSQuota: true`), no exclusive CPUs | limit × period: `200000 100000` for 2 CPUs | the sum of the containers' limits |
| kubelet 1.33+, a container with exclusive CPUs | `max` | `max` when any container has exclusive CPUs |
| a sidecar with a fractional CPU in that pod | still capped: `50000 100000` | `max` |
| `cpuCFSQuota: false` (the whole node: **do not**) | `max` | `max` |

- **Exclusive CPUs** need all three: `cpuManagerPolicy: static`, a
  Guaranteed pod, and a whole-number CPU request on the container. Kubelet
  1.33 is the first that then drops the quota.
- **Do not set `cpuCFSQuota: false`.** It is node-wide: it removes the CPU
  limit of every pod there, log collectors and system pods too, and they
  then run unlimited on the shared CPUs. The kubelet's own behaviour above
  is enough, and it only touches the containers with exclusive CPUs.
- **Kubelet 1.31 and 1.32** (EKS extended support) always set the
  quota. Use 1.33 or later (the EKS verification ran 1.36).
- **Changing `cpuManagerPolicy`:** drain the node, stop the kubelet, delete
  `/var/lib/kubelet/cpu_manager_state`, start the kubelet. Without the
  delete, the kubelet crash-loops.

The kubelet config file:

```yaml
apiVersion: kubelet.config.k8s.io/v1beta1
kind: KubeletConfiguration
cpuManagerPolicy: static
cpuManagerPolicyOptions:
  full-pcpus-only: "true"
reservedSystemCPUs: "0"     # the housekeeping cores (one CPU is one core)
topologyManagerPolicy: single-numa-node
# Keep cpuCFSQuota true for containers without exclusive CPUs.
```

**EKS, Amazon Linux 2023:** nodeadm writes its defaults to
`/etc/kubernetes/kubelet/config.json` and `spec.kubelet.config` to the
drop-in `/etc/kubernetes/kubelet/config.json.d/40-nodeadm.conf`, and runs
the kubelet with `--config-dir` on that directory, so the kubelet merges
the drop-in over the file. Put the `NodeConfig` in the launch template's
user data, as a MIME part with `Content-Type: application/node.eks.aws`.
The full one, with the cluster fields, is in [Nodes](#nodes). The
shared-CPU plugin reads both for its hot-pod check with
`hostContract.kubeletConfigDir`:
[EKS install](shared-cpus.md#use-the-public-chart).

```yaml
apiVersion: node.eks.aws/v1alpha1
kind: NodeConfig
spec:
  kubelet:
    config:
      cpuManagerPolicy: static
      cpuManagerPolicyOptions:
        full-pcpus-only: "true"
      reservedSystemCPUs: "0"
```

**EKS, Bottlerocket:** in the user data (TOML). Reboot after changing the
policy. It has `reserved-cpus` and `cpu-manager-policy-options` too, but no
feature gates. Leave `cpu-cfs-quota-enforced` at its default `true`.

```toml
[settings.kubernetes]
cpu-manager-policy = "static"
```

**k3s:** in `/etc/rancher/k3s/config.yaml`, or as a `KubeletConfiguration`
drop-in under `/var/lib/rancher/k3s/agent/etc/kubelet.conf.d/`.

```yaml
kubelet-arg:
  - "cpu-manager-policy=static"
  - "reserved-cpus=0"
```

**CRI-O (OpenShift):** the kubelet settings above are enough. CRI-O can also
drop the quota per pod, but only with the high-performance runtime class
(OpenShift's Node Tuning Operator makes `performance-<profile>`), a
Guaranteed pod and whole CPUs. containerd ignores these annotations, so they
are safe in a shared manifest.

```yaml
metadata:
  annotations:
    cpu-quota.crio.io: "disable"
    cpu-load-balancing.crio.io: "disable"
    irq-load-balancing.crio.io: "disable"
spec:
  runtimeClassName: performance-<profile>
```

### Verify

On the node:

```sh
kubectl get node <node> -o jsonpath='{.status.nodeInfo.kubeletVersion}'   # 1.33 or later
kubectl get --raw /api/v1/nodes/<node>/proxy/configz \
  | jq '.kubeletconfig | {cpuCFSQuota, cpuManagerPolicy, cpuManagerPolicyOptions, reservedSystemCPUs}'
```

`cpuCFSQuota` reads `true` (or is absent: that is the default).

In the pod:

```sh
cat /sys/fs/cgroup/cpu.max            # max 100000
grep throttled /sys/fs/cgroup/cpu.stat
cat /sys/fs/cgroup/cpu.stat.local     # Linux 6.6+: counts the pod's quota too
```

- `nr_throttled` and `throttled_usec` stay flat while the pod runs. Read
  them twice, a minute apart.
- In Prometheus, cAdvisor's `container_cpu_cfs_throttled_periods_total`
  stays flat.
- [ergon-tune](../tune/overview.md): call T9 at start and
  `ThrottleWatch::check` from your loop's housekeeping.

## Checks inside a pod

A pod sees the host's CPU, interrupt and memory files but its own network
namespace. [ergon-tune](../tune/overview.md) reports the network settings it
cannot read there as unknown, never as a warning. Run the NIC checks on the
node, or in a pod on the host's network. T9 reads the container's own cgroup;
the pod's quota shows only in `cpu.stat.local` ([verify](#verify)).

Do not start a pod's app under `ERGON_HOST_CHECKS=require`: it refuses an
ordinary pod on a good node too, because the pod cannot prove K1 (its QoS)
and K2 (that its CPUs are exclusive)
([why](../tune/overview.md#where-the-checks-run)). Use `require` on the node,
and in the pod refuse on a finding whose `is_warning()` is true.
