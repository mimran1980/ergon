# Latency pods

Five things a latency-sensitive pod may need that Kubernetes does not give it. Each
is opt-in, and none has a measured latency effect here.

Choose by need. A hugetlbfs stores files on reserved large pages. A cpuset
limits where tasks run. Seccomp filters system calls such as Linux asynchronous
I/O (`io_uring`). Admission checks a pod before it runs. NIC means network card.

| You need | Grant |
|---|---|
| Aeron's directory on 2 MiB pages | [a sized hugetlbfs](#1-the-app-owns-aeron_dir) |
| No other task balanced onto the loop's CPU | [an isolated cpuset partition](#2-isolated-partition) |
| `io_uring` | [a seccomp profile that allows it](#3-io_uring) |
| No probe or sidecar on the loop's CPU | [an admission policy](#4-admission) |
| The NIC's hardware clock | [a device grant](#5-devices) |

All but the admission policy come from the shared-CPU plugin, so install that first:
[Use the public chart](shared-cpus.md#use-the-public-chart), whose step 4 applies the
policy too. The chart refuses `io_uring` and the NIC clock until you
[allow them](shared-cpus.md#allow-the-grants-you-need).

What was run: all five on kind, with the plugin built from source. On EKS, the
plugin's install only ([limits](shared-cpus.md#limits-and-what-is-not-verified)).

## The five

Request a plugin grant by container annotation. Select the admission policy by
pod label. If the plugin cannot supply a grant, the kubelet shows the reason in
pod events as
`CreateContainerError`, and the text names the fix. A pod author names
kinds and modes only; values come from the plugin config or the node's
facts.

Match the extension number to the section below. NRI is containerd's plugin
interface. Replace `<ctr>` with the container name. The last column lists
environment variables the app can read. A dash means none. PHC is the network
card's precision clock. CPU QoS controls wake-up latency.

| # | extension | mechanism | pod opt-in | env the app sees |
|---|---|---|---|---|
| 1 | sized hugetlbfs for `AERON_DIR` | NRI `AddMount` `type: hugetlbfs` with `pagesize=2M,size=N`, plus `AddLinuxHugepageLimit`; N is the container's `hugepages-2Mi` limit | `hugepages.ergon.io/<ctr>: "2M"` and a `hugepages-2Mi` resource (requests = limits) | `ERGON_HUGEPAGES_DIR`, `ERGON_HUGEPAGE_SIZE`, `AERON_FILE_PAGE_SIZE=2097152`, `AERON_TERM_BUFFER_SPARSE_FILE=false` |
| 2 | `cpuset.cpus.partition=isolated` on the exclusive CPUs | a `createRuntime` hook makes a threaded **child** cgroup holding only those CPUs, unions them into the ancestors' `cpuset.cpus.exclusive`, then writes `cpuset.cpus.partition=isolated`, and reads every write back. Takes a process, then single threads (see below) | `cpu-partition.ergon.io/<ctr>: "isolated"`, with `ergon.io/shared-millicpus` (refused without it: the threads outside the child would run on other pods' CPUs) | `ERGON_ISOLATED_CGROUP`, `ERGON_ISOLATED_CPUS`, `ERGON_SHARED_CPUS` |
| 3 | io_uring seccomp profile | (a) NRI `SetLinuxSeccompPolicy`: the request's profile plus the `io_uring_*` allow rules; (b) fallback, pod field `seccompProfile: Localhost` | `seccomp.ergon.io/<ctr>: "io-uring"` (or the Localhost fallback) | `ERGON_SECCOMP` |
| 4 | no exec probes, no always-restart sidecars | `ValidatingAdmissionPolicy` (CEL, GA 1.30) | pod label `ergon.io/latency: "hot"` | — |
| 5 | device grants | NRI `AddDevice`, plus a read-only bind of the node facts file | `ptp.ergon.io/<ctr>: "auto"` (the NIC PHC); `cpuqos.ergon.io/<ctr>` (`/dev/cpu_dma_latency`, x86 only) | `ERGON_PTP_DEVICE`, `ERGON_NODE_FACTS`, `ERGON_CPU_DMA_LATENCY` |

Ride-along: `rlimits.ergon.io/<ctr>` grants `MEMLOCK`, `NOFILE` and
`RTPRIO` (a limit value only, see below). The values are ceilings the
pod may ask for, set in the plugin config.

Also `numa.ergon.io/<ctr>`: `"0"`, `"0,1"` or `""` binds the container's
memory to those NUMA nodes (`cpuset.mems` and `MPOL_BIND`). `""` means the
data NIC's node, which needs that node recorded; on a one-node machine the
only node is the answer. A request the node cannot answer is refused and
says why: an unread topology, a node the machine does not have, or `""`
with several nodes and no NIC node. A binding is never dropped in silence.

The five grants on one pod. Everything stays inside the pod's own cpuset:
exclusive CPUs from the kubelet's static CPU manager, shared CPUs from
`ergon.io/shared-millicpus`. Helpers go on the shared CPUs; SQPOLL takes an
exclusive CPU of the pod's own, never a shared CPU: it spins.

```mermaid
flowchart TD
    POD["latency pod: exclusive CPU(s) and shared CPU(s) in its cpuset"]
    POD --> A["1 hugepages.ergon.io"]
    POD --> B["2 cpu-partition.ergon.io"]
    POD --> C["3 seccomp.ergon.io/io-uring"]
    POD --> D["4 ergon.io/latency hot"]
    POD --> E["5 ptp. and cpuqos.ergon.io"]
    A --> A1["sized hugetlbfs + hugepage limit"]
    B --> B1["child cgroup, isolated partition"]
    C --> C1["seccomp + io_uring_* rules"]
    D --> D1["no exec probes, no Always sidecars"]
    E --> E1["PHC, cpu_dma_latency, node facts"]
    SQ["helpers on shared CPUs"] -.-> POD
```

### 1. The app owns `AERON_DIR`

The plugin mounts a **sized** hugetlbfs at `/dev/hugepages` and exports
`ERGON_HUGEPAGES_DIR`, `ERGON_HUGEPAGE_SIZE`, `AERON_FILE_PAGE_SIZE=2097152`
and `AERON_TERM_BUFFER_SPARSE_FILE=false`. It does **not** set
`AERON_DIR`. The app creates `$ERGON_HUGEPAGES_DIR/aeron` and points
`AERON_DIR` there.

Why: an unsized hugetlbfs is what an emptyDir `medium: HugePages` gives
you, and Aeron refuses it. A 4 KiB `AERON_DIR` takes a page fault on each
first touch of a page. Latency effect not measured here.

**A DPDK NIC pair** (`dpdk.ergon.io/<ctr>: "ena-pair"`, off by default).
It needs a NIC device plugin, not shipped here, that puts
`ERGON_DPDK_SENDER_{PCI,IPV4_CIDR,GATEWAY}` in the container's env;
this opt-in copies them into the env keys listed in
`k8s/nri-latency-pods/README.md`, among them `ERGON_DPDK_PCI`,
`ERGON_DPDK_ADDR` and `ERGON_DPDK_GATEWAY`. An app that
reads the pair itself does not need it. A missing, empty or
unparsable value refuses the pod and names the key. Images up to
0.1.7 read the older names they print there. Nothing here scans
sysfs, runs `dpdk-devbind`, reads the node's default route (that is the
management NIC), or sets `AERON_DIR`.

### 2. Isolated partition

`cpuset.cpus.partition=isolated` makes the kernel treat the set as
isolated: no load balancing into it
([cgroup-v2](https://docs.kernel.org/admin-guide/cgroup-v2.html)). The
grant is applied to a **child** cgroup so the pod's own cgroup keeps its
shared CPUs. Latency effect not measured here.

**The child is threaded**, and a threaded child is a legal partition root
(`k8s/nri-shared-cpus/internal/cpuset/partition.go`). So:

Use the first row for a process with only busy threads. Use the second for mixed
work. `pid` identifies a process. `cgroup.procs` moves it as a unit and
`cgroup.threads` moves individual threads.

| app shape | how the exclusive CPUs are used |
|---|---|
| one process whose threads all belong on the exclusive CPUs | write the pid to `$ERGON_ISOLATED_CGROUP/cgroup.procs`, then pin each thread to `ERGON_ISOLATED_CPUS` |
| hot threads in a multi-threaded process | write the pid to `$ERGON_ISOLATED_CGROUP/cgroup.procs` first, then move each helper thread back to the container cgroup through its `cgroup.threads`. The kernel confines the hot threads to the exclusive CPUs and the helpers to the shared ones (kernel lane: `test/cgroup/kernel_test.go`, `TestOneThreadCanLiveInThePartition`) |

These writes need a writable cgroup mount. containerd mounts
`/sys/fs/cgroup` read-only in an unprivileged container, so there the
`cgroup.procs` write fails and the move has to come from the node: the pod
publishes its pid and waits, and a privileged node agent moves it only if
exactly one task of that container's cgroup has that pid. The kind e2e lane
moves from the node this way.

A program that does not make these moves itself, such as Aeron's C media
driver, keeps the boot line's isolation and `sched_setaffinity`: see the
[worked example](shared-cpus.md#worked-example-an-aeron-media-driver).

`cpuset.cpus.exclusive` is a **replace**, not a union, so every directory
the new partition shares with an already-running pod has to be updated
with the union of both reservations. The hook does that under a lock and
reads every write back; a write that does not stick fails the create.

{{#include ../diagrams/isolated-partition.html}}

### 3. io_uring

`RuntimeDefault` blocks io_uring (containerd issue 9320). Aeron's C media
driver does **not** use io_uring; the grant is for applications that do.
It is a clone
of the pod's own seccomp profile with the `io_uring_*` calls allowed,
never `Unconfined`, which the plugin refuses. The grant needs containerd 2.3
or later: earlier versions send NRI no seccomp policy, so the plugin refuses it
there, and the `Localhost` profile is the way.

### 4. Admission

An exec probe starts a process inside the container on any CPU of its
cpuset, the loop's exclusive CPU included
(`k8s/nri-shared-cpus/README.md`, Limits). A container with
`restartPolicy: Always` is an injected sidecar: it shares the pod's CPU
budget and can run on the hot core.

The policy refuses both on pods labelled `ergon.io/latency: "hot"`. It
also requires a `priorityClassName` (eviction and preemption stop a hot
pod mid-trade) other than `ergon-helper` and with a value above 100, the
`ergon.io/shared-millicpus` resource, and the
`required-plugins.noderesource.dev` annotation naming the plugin. Every
form of that key NRI reads (`/container.<name>`, `/pod`) must name it too,
as a plain list of quoted names with nothing after it.

Three more rules, for every container of the pod:

- no lifecycle `postStart` or `preStop` exec handler: it runs on any CPU of
  the cpuset, like an exec probe;
- a whole-number `cpu`, and every request equal to its limit;
- `resizePolicy` with `RestartContainer` for `cpu`: a resize without a restart
  leaves the CPU variables stale.

A pod that passes: the [worked example](shared-cpus.md#worked-example-an-aeron-media-driver).

A PriorityClass is cluster-wide, so keep `ergon-hot` out of other
namespaces with a `ResourceQuota` (`k8s/nri-latency-pods/README.md`,
item 4).

`httpGet`, `tcpSocket` and `grpc` readiness probes are fine: they run
from outside the container.

### 5. Devices

The NIC's PHC (`/dev/ptp*`) for clock work, and on x86
`/dev/cpu_dma_latency` so a pod can cap C-states. The PHC is granted only
when the node's `ptp` setting allows it (`"off"`, the default, refuses the
annotation), and read-only: a device cgroup rule denies write, so even
root in the pod cannot step the NIC clock. That needs containerd 2.2 or
later; older runtimes drop the rule, so the grant is refused there.

The cap's effect is not
measured here, and a spinning core never idles, so treat the grant as
access, not a latency win. On arm64 the plugin ignores
the `cpuqos` annotation (`k8s/nri-latency-pods/README.md`, item 5).

## Deliberately not built

These are exclusions. RT means real time. A VF is a virtual device that a card
can expose through SR-IOV. ENA is the AWS network adapter and ENI its network
interface. A netns is a network namespace. IRQs are device interrupts.

| item | why |
|---|---|
| real-time scheduling (`SCHED_FIFO`) | not measured here. RT throttling (`kernel.sched_rt_runtime_us`, 950,000 of 1,000,000 µs by default, [sched-rt-group](https://docs.kernel.org/scheduler/sched-rt-group.html)) can take the CPU away. `ergon-tune` T7 warns on a real-time policy |
| SR-IOV VF per pod | Nitro guests have one ENA per ENI; there are no in-guest VFs |
| a netns-sysctl writer pretending the knobs are per-netns | `busy_poll`/`busy_read` are global; `gro_flush_timeout` and `napi_defer_hard_irqs` are per-netdev sysfs; `rmem_max` is not writable in a non-init netns. The node sets them (`node-checks.md`) |
| an IRQ DaemonSet that pins the latency pod's NIC IRQs to the **shared** CPUs | IRQs on a CPU that also runs other work are not measured here. The kept-CPU default stays |

`RTPRIO` is granted as a **limit only** on the latency-pods path. That
plugin never changes a scheduler policy, and the e2e asserts PID 1 stays
`SCHED_OTHER`.

## Node setup

The full check list is `k8s/nri-latency-pods/node-checks.md`. The short version:

Configure the node before asking for grants. `>=` gives a minimum version.
Reserve separate CPUs for interrupts (IRQs) and helpers. A static manager
assigns whole CPUs. `nohz_full` suppresses timer ticks and `rcu_nocbs` moves
deferred kernel work off busy CPUs.

| setting | value |
|---|---|
| Kubernetes | >= 1.33 (the labs ran 1.36) |
| kubelet | `cpuManagerPolicy: static`; `reservedSystemCPUs` = the IRQ CPU(s) plus the shared CPUs; x86 `full-pcpus-only` |
| `strict-cpu-reservation` | **off** (on, it empties the shared pool) |
| kernel | >= 6.7, cgroup v2 (`cpuset.cpus.exclusive` is what the partition writes, and it is 6.7; a vendor backport of that file also works, because the plugin reads the file, not the version). Also `nohz_full`, `rcu_nocbs`, `isolcpus=managed_irq,domain,<cpus>` on the exclusive CPUs, never the shared ones. Without `domain` the kernel does not list them as isolated, and the plugin refuses every hot pod. 6.2 is enough for the shared CPUs only |
| `transparent_hugepage` | `never` |
| fair server | `runtime` 0 on each isolated CPU at every boot, kernel 6.12+ ([shared CPUs](shared-cpus.md#quiet-isolated-cpus)). Nothing real-time may run there |
| `net.core.rmem_max` / `wmem_max` | at least Aeron's `AERON_SOCKET_SO_RCVBUF` / `SNDBUF` when raised ([hft](hft.md#settings)) |
| `net.core.busy_poll` / `busy_read` | unset (global; not measured here). Busy-poll per socket (`SO_BUSY_POLL`) instead |
| containerd | >= 2.2, NRI on, the default validator on |

**Why not AKS:** it has no supported way to change containerd (so an NRI
plugin cannot be installed) and no `reservedSystemCPUs` list. Everything
here needs one of those. The target is EKS on AL2023.

## The two labels

Set each label on the object shown. Validation can reject a hot pod. Mutation
changes pod settings in a selected namespace. Neither label substitutes for the
other.

| label | where | what reads it |
|---|---|---|
| pod `ergon.io/latency: "hot"` | every latency pod | the **validating** policy (extension 4) |
| namespace `ergon.io/latency: "true"` | the latency namespace | the **mutating** policy (it reads `namespaceObject`) |

## Related

- [Shared CPUs for Helper Threads](shared-cpus.md): the plugin that grants the shared housekeeping CPUs
- [Kubernetes](kubernetes.md): deployment
- [Kubernetes HFT tuning](hft.md): every setting and its evidence
