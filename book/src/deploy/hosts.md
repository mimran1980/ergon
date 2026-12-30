# AWS hosts, x86 and Graviton

How to apply each node setting on a VM or a Kubernetes node. Which settings
have evidence: [Kubernetes HFT tuning](hft.md).

Terms: [deployment glossary](overview.md#glossary).

## Instances

Graviton first (`c8g`, `c9g`): no SMT, so one vCPU is one core. Any x86 is
acceptable, `c7a` over `c7i`. Pick the smallest size with the cores the test
needs; use Spot for tests.

Choose Graviton for Arm builds or x86 for an x86 binary. The suffix names the
size. `metal` gives a physical host. A virtual CPU (vCPU) can be one hardware
thread when simultaneous multithreading (SMT) is on.

| platform | instance types | notes |
|---|---|---|
| AWS Graviton | `c8g.xlarge`, `c8g.2xlarge` (Graviton4), `c9g.xlarge`, `c9g.2xlarge` (Graviton5) | no SMT: a vCPU is a core |
| AWS x86 | `c7a` (AMD, no SMT), `c7i.xlarge`, `c7i.2xlarge`, `c7i.4xlarge`, `c7i.metal-24xl` | a `c7i.4xlarge` has 8 cores with SMT off |

- **Put both hosts in one cluster placement group.** Not measured here.
- **Compare only within one run and one host pair:** two pairs of one
  instance type can differ.

## Kernel command line

Keep the scheduler, the timer tick, RCU callbacks and new interrupts off
every CPU but housekeeping. `<busy>` is the busy CPUs, `<hk>` housekeeping:

```text
isolcpus=managed_irq,domain,<busy> nohz_full=<busy> rcu_nocbs=<busy> irqaffinity=<hk>
```

`nohz_full` stops the tick but makes every system call dearer
([NO_HZ](https://docs.kernel.org/timers/no_hz.html)). It is for a loop that
makes none, such as one on shared memory or a kernel-bypass driver. For a loop
that reads kernel sockets leave it out, unless it measures better on your host
(not measured here).

**Effect:** [settings](hft.md#settings). Kernel reference:
[kernel-parameters](https://docs.kernel.org/admin-guide/kernel-parameters.html),
[NO_HZ](https://docs.kernel.org/timers/no_hz.html). On x86 isolate whole
cores (SMT off, so one CPU is one core).

Use the first two options only for the matching bare-metal architecture. They
select passthrough for the unit that maps device memory (IOMMU). The EKS row
disables sibling threads and automatic huge pages. Replace `<n>` with a count of
reserved 2 MiB pages.

| platform | also add | why |
|---|---|---|
| AWS x86, bare metal | `iommu=pt` | for a kernel-bypass driver that does not program the IOMMU; a VM has none |
| AWS Graviton, bare metal | `iommu.passthrough=1` | the same, on Arm |
| EKS latency node (x86) | `nosmt transparent_hugepage=never hugepagesz=2M hugepages=<n>`; no C-state cap | [Kubernetes nodes](kubernetes.md#nodes). No cap: [C-states](#c-states) |

**At every boot, kernel 6.12 and later:** `0` into
`/sys/kernel/debug/sched/fair_server/cpu<N>/runtime` for each isolated N,
after debugfs is mounted (it is not persistent). In the lab the fair server’s 1.024 s
timer sent a nohz kick and a reschedule IPI to the isolated CPU
and kept its tick on ([traced](https://github.com/mimran1980/ergon/blob/main/k8s/nri-shared-cpus/BENCHMARKS.md#what-reached-the-exclusive-cpu-and-the-fix)).
Only where nothing real-time runs on those CPUs.

`clocksource=tsc tsc=reliable` turns the kernel's TSC checks off: bare
metal only, after measuring the TSC against a PTP/PHC reference, never on a
VM.

## Interrupts and the NIC

Interrupt moderation means the NIC waits to batch several packets into one
interrupt: less CPU, more latency
([ENA driver](https://docs.kernel.org/networking/device_drivers/ethernet/amazon/ena.html)).

For the AWS network adapter (ENA), `<if>` names the interface. `-C` sets
interrupt delays in microseconds, `-G` sets the receive ring size in entries and
`-L` changes channels. Use a larger ring for bursts. Recheck interrupt placement
after a reset. These settings have no measured speed ranking here.

| setting | how | evidence |
|---|---|---|
| every movable interrupt on housekeeping, `irqbalance` stopped | `/proc/irq/*/smp_affinity_list`, `/proc/irq/default_smp_affinity`; `systemctl disable --now irqbalance` | not measured here |
| NIC queue interrupts pinned again after every NIC reset | ENA puts each queue's interrupt back on CPU *i* when the interface comes up (reset, `ethtool -G`/`-L`, a NIC handed back by a kernel-bypass driver). Re-pin on each link event | as above |
| ENA moderation off | `ethtool -C <if> adaptive-rx off rx-usecs 0 tx-usecs 0` (without `rx-usecs 0` the driver's fixed delay stays: 20 µs from Linux 6.12); ENA turns adaptive moderation back on when the interface comes up, so re-apply it with the pins | not measured here |
| receive ring | `ethtool -G <if> rx 4096` | not measured here |
| global busy polling | `net.core.busy_read`, `busy_poll` | the defaults affect eligible sockets across the host: busy-poll per socket (`SO_BUSY_POLL`) where your code opens them. Aeron's media driver sets none: [hft](hft.md#settings) |

## C-states

A C-state is how deeply an idle CPU sleeps: deeper saves power but wakes
later. A spinning core never idles; the housekeeping core that takes the
interrupts does.

The IRQ CPU handles interrupts. On x86, T20 checks for sleep deeper than C1 (a
shallow idle state). Compare wake-up delay on your host before changing a power
policy.

| host | setting | evidence |
|---|---|---|
| x86 VM | cap only the IRQ CPU (ergon-tune T20) | not measured here |
| x86 metal | cap only the IRQ CPU (ergon-tune T20) | not measured here |
| Graviton | nothing to set | the OS has no C-states to pick: an idle core waits for an interrupt (`WFI`) |

## Memory

Choose explicit huge pages for Aeron's shared files. `<n>` counts pages, `size`
bounds the mount and `AERON_FILE_PAGE_SIZE` counts bytes. `rmem_max` and
`wmem_max` cap receive and send buffers. NUMA balancing moves memory between
groups of cores. Swappiness 0 still allows swap.

| setting | how | evidence |
|---|---|---|
| transparent hugepages off | `transparent_hugepage=never` on the boot line, or `never` into `/sys/kernel/mm/transparent_hugepage/enabled` | [transhuge](https://docs.kernel.org/admin-guide/mm/transhuge.html); traced: `khugepaged` ran a kworker on an isolated CPU ([nri-shared-cpus](https://github.com/mimran1980/ergon/blob/main/k8s/nri-shared-cpus/BENCHMARKS.md#what-reached-the-exclusive-cpu-and-the-fix)) |
| 2 MiB hugepage pool | `hugepagesz=2M hugepages=<n>` on the boot line, or `vm.nr_hugepages` | Aeron's hugetlbfs (and any kernel-bypass driver) draws from it |
| Aeron's directory on a sized hugetlbfs | `mount -t hugetlbfs -o pagesize=2M,size=1G nodev /mnt/huge-aeron`; on the media driver `AERON_FILE_PAGE_SIZE=2097152`, `AERON_TERM_BUFFER_SPARSE_FILE=false` | without `size=` Aeron sees no free space and refuses every log buffer ([hft](hft.md#settings)) |
| `net.core.rmem_max`, `wmem_max` | 16 MiB | needed only when Aeron's socket buffers are raised above the kernel's limit ([hft](hft.md#settings)) |
| automatic NUMA balancing off | `sysctl -w kernel.numa_balancing=0` | not measured here (one-node lab hosts) |
| no swap, or swappiness 0 | `sysctl -w vm.swappiness=0`. To remove swap: `swapoff -a` only on a drained node or with free RAM well above the swap in use (without swap a process is killed when memory runs out), then drop it from `/etc/fstab` | [tmpfs](https://docs.kernel.org/filesystems/tmpfs.html): `/dev/shm` pages can be swapped out; not measured here (ergon-tune T40) |

## Time

chrony on the Amazon Time Sync Service (`169.254.169.123`), or on the ENA's
PTP clock. Configuration:
[time sync](clocks.md#set-up-time-sync).

## CPU layout

One physical core per role. SMT is off on x86 latency nodes
([SMT off](kubernetes.md#smt-off)), so one CPU is one core:

CPU 0 is an example host assignment. A pod must use its granted CPUs. Give each
busy role a separate core and keep coordination work on the helper CPU.

| core | x86 (SMT off) | Graviton (no SMT) |
|---|---|---|
| housekeeping: interrupts, Aeron's conductor, client conductors | CPU 0 | CPU 0 |
| application, busy-spinning | one CPU | one CPU |
| media driver sender | one CPU | one CPU |
| media driver receiver | one CPU | one CPU |

- **`io_uring` SQPOLL:** its kernel thread spins, so give it a CPU of the
  pod's own, not the loop's SMT sibling (not measured here).
- **Name one CPU per core.** `thread_siblings_list` still lists the offline
  twin; use the lowest id of each core. AWS numbers x86 siblings N and
  N + cores.

## Build for the CPU

- **x86:** `ergo-aeron` links prebuilt Aeron libraries built for a portable
  CPU baseline. To tune Aeron's C code, build the media driver with
  `ERGO_AERON_SYS_C_MARCH` set (this compiles Aeron from source) on, or for, the
  instance type it runs on. For an image that runs on several types, name
  a baseline such as `x86-64-v2` (`armv8.2-a` on Graviton), never the build
  host's CPU.
- **Graviton:** Rust with `RUSTFLAGS=-Ctarget-cpu=neoverse-v2` (Graviton4),
  `neoverse-v3` (Graviton5) or `native`; C with `CFLAGS=-mcpu=...`. Without
  it, Ubuntu's and Debian's gcc call a library helper for each atomic
  (gcc's `-moutline-atomics` default on AArch64). On AArch64 `-march` sets
  only the architecture; `-mcpu` sets the core. Latency effect not measured
  here.

## Check it

[ergon-tune](../tune/overview.md) checks these settings, at start-up or as the
`ergon-tune` command on the node, and prints each finding with its fix. The
command does not read the NIC's ring: check it with `ethtool -g <if>`
([what it leaves out](../tune/usage.md#what-the-command-does-not-run)).
