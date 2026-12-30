# ergon-tune

`ergon-tune` checks a Linux host's low-latency settings and changes nothing. Each
finding says what is wrong, the exact fix, and its evidence
([which of it was measured here](#evidence-per-check)).

> AI assistance: like the rest of ergon, this crate was written with heavy
> AI assistance ([disclosure](../project/ai-assistance.md)). It is not
> production-ready.

## Check a node first: the `ergon-tune` command

Run it on the node before you deploy, and fix what it reports. Here the
application's busy threads run on CPUs 2 to 7 and its traffic on `ens6`:

```sh
cargo install ergon-tune
ergon-tune --hot 2-7 --nic ens6
```

Match the finding id below. `WARN` needs action, `info` gives context and
`UNKNOWN` means the check could not decide. Rerun after each fix.

| Next | Where |
|---|---|
| Every flag, exit codes, pods, CI | [Using ergon-tune](usage.md) |
| A `WARN` you want explained | [What it checks](#what-it-checks), by its id |
| A symptom, and no idea of the cause | [Symptom, check, fix](#symptom-check-fix) |
| The checks inside your own program | [Call them yourself](#call-them-yourself) |
| A word you do not know | [Glossary](#glossary) |

## Why check the host

- A busy loop polls without sleeping. Timers, device interrupts (IRQs), kernel
  tasks and work on the other hardware thread of a core can delay it.
- The long delays matter. p99.99 is the time within which 99.99% of samples
  finish. Max is the longest time. Lower is better for both.
- A reboot or a network card (NIC) reset can undo a fix. Check again afterwards.
  Some [stalls](stalls.md) originate outside the guest operating system.

## What it checks

| [Check id](#glossary) (T host or process, K pod, N network card) | Setting | Effect and when to act |
|---|---|---|
| T1 | CPU isolation: `isolcpus`, `nohz_full`, `irqaffinity` | `isolcpus` keeps other tasks off the loop's CPU. `nohz_full` stops its timer tick, an interrupt `CONFIG_HZ` times a second. `irqaffinity` sends new interrupts elsewhere. `isolcpus` alone leaves the tick on. `nohz_full` also makes every system call dearer, so for a loop on kernel sockets (`HotSet::makes_syscalls`, `--sockets CPUS`) a missing one is info, with a boot line that leaves it out: measure both. |
| T2 | NIC interrupt placement | Each NIC receive queue raises interrupts. On the loop's CPU, the kernel runs the handler instead of the loop. |
| T3 | transparent hugepages (THP) | The kernel thread `khugepaged` merges small pages into 2 MiB pages in the background. Its `lru_add_drain_all` ran a kworker on an isolated spin CPU ([nri-shared-cpus lab](https://github.com/mimran1980/ergon/blob/main/k8s/nri-shared-cpus/BENCHMARKS.md#what-reached-the-exclusive-cpu-and-the-fix)). |
| T4 | the Aeron directory's filesystem | Aeron, the messaging library, keeps its buffers in memory-mapped files in one directory. On a disk filesystem the kernel writes them back to disk. |
| T5 | automatic NUMA balancing | On a host with several memory nodes, the kernel unmaps pages to see which CPU uses them, so pinned threads take page faults. |
| T6 | the NIC's NUMA node | A NIC on another node makes every packet cross between the sockets. |
| T7 | real-time scheduling | `SCHED_FIFO` or `SCHED_RR` keeps the CPU's tick on. RT throttling (the kernel's cap on real-time threads, 0.95 s of each second by default) can take the CPU away. |
| T8 | SMT siblings, shared CPUs | Two busy threads on one CPU take turns. Two hyperthreads share one core's execution units. |
| T9 | CPU quota (a container's CPU limit) | A cgroup with a quota may use only that much CPU time per period. A busy-spinning thread uses its CPU all the time, so it runs at the cap, and the kernel stops the whole container when the cap is reached. On Kubernetes 1.33+ the kubelet drops the quota itself for a container with exclusive CPUs; never turn it off for the whole node. |
| T10 | SMT (hyperthreading) on, x86 | Two logical CPUs may be siblings on one physical core. A busy sibling slows the loop. Turn SMT off on the node: EKS/EC2 `"CpuOptions": {"CoreCount": <the type's cores>, "ThreadsPerCore": 1}` (not on bare metal, or on T2, C7a, M7a, R7a, Apple silicon Mac or Graviton), self-managed `nosmt` or `echo off > /sys/devices/system/cpu/smt/control` before the kubelet (then delete its `cpu_manager_state`). Graviton and arm64 pass: one vCPU is one physical core. |
| T11 | how `CLOCK_REALTIME` is kept | UTC stamps are only as good as `CLOCK_REALTIME`, and `CLOCK_MONOTONIC` is slewed with it. PTP-grade (chronyd locked to a PHC, or phc2sys) is ok. NTP-disciplined or unsynchronised warns with the `refclock PHC` line for the host's PHC; so do a correction still being slewed out, an error bound over 1 ms and a pending leap second. In a pod the daemons and chronyd's port are usually out of sight: what cannot be seen is unknown, never a warning, but the kernel's own state (`adjtimex`) is read there too. |
| T12 | the kernel's clock source | `tsc` or `arch_sys_counter` is read through the vDSO; `kvm-clock` and Hyper-V's TSC page are too, where the hypervisor marks them stable (info). `hpet` or `acpi_pm` has no vDSO read: every UTC stamp and Aeron clock read is a system call. |
| T13 | the unbound workqueue cpumask | Warns when the mask covers an isolated or busy-spinning CPU. The fix keeps existing exclusions. |
| T14 | memory compaction | `vm.compaction_proactiveness` above 0 compacts in the background; `vm.compact_unevictable_allowed` 1 moves locked pages too, so `mlockall` does not pin them. A moved page faults on its next touch. Info: compaction on demand still runs. |
| T15 | other processes' tasks on hot CPUs | A task of another process whose `Cpus_allowed_list` includes a hot CPU can be woken there. On a CPU isolated at boot (`isolcpus=domain`) the scheduler moves no task onto it, such as one of a container with every CPU allowed, nor off it: only a task that last ran there (`kubectl exec` can start one there), that last ran on a CPU it may no longer run on, or that is confined to isolated CPUs counts. This process's threads, zombies and kernel threads are not asked. In a pod's own PID namespace the node's tasks cannot be seen: unknown, unless one it can see fires. Warn. |
| T16 | kprobes, ftrace hooks, BPF programs | Each runs inline on the CPU that calls what it is attached to. Read from debugfs, tracefs and `/proc/kallsyms`; unprivileged, or with `bpf_jit_harden` on, these are unreadable or hide BPF programs: unknown. Info. |
| T17 | KSM | `/sys/kernel/mm/ksm/run` 1: `ksmd` merges pages, and a write to a merged page takes a copy-on-write fault. Warn. |
| T18 | steal on hot CPUs | `/proc/stat`'s steal since boot: the hypervisor ran something else while the vCPU had work. 0 also when the hypervisor does not report steal. Info. |
| T19 | page faults on a hot thread | `FaultWatch` reads the thread's `minflt` and `majflt` again while it runs. Any fault since the last check warns. |
| T20 | idle depth of the CPUs that take the NIC interrupts | cpuidle states each IRQ CPU may enter (enabled, within `pm_qos_resume_latency_us`). One deeper than C1 (C1E, C6) warns: each interrupt waits for the wake. Info for `acpi_idle` stopping at C1 and for a hot CPU that sleeps (the conductor); ok without a cpuidle driver (Graviton). C1 is still a halt: an interrupt on a CPU capped there waits for it to wake, which only polling removes (disable C1 too), at a whole core's power (not measured here). |
| T21 | TCP autocorking | `net.ipv4.tcp_autocorking` in the process's network namespace. On: a small send waits for the previous one's transmit to complete, `TCP_NODELAY` or not. A warning for latency-sensitive TCP, info otherwise. Unknown under `ergon-tune --root`: the tree's `/proc/sys/net` need not be the application's namespace. |
| T22 | Aeron affinity names | Aeron's affinity settings named as before 1.54 (`AERON_DRIVER_CPUSET_AFFINITY`, `AERON_DRIVER_CPUSET_WARNINGS_AS_ERRORS`) in the environment. Aeron 1.54 ignores them: rename to `AERON_THREAD_AFFINITY_USE_CPUSET_OFFSETS` and `AERON_THREAD_AFFINITY_FAIL_ON_VALIDATION_ERRORS`. |
| T23 | Aeron on 2 MiB pages | `AERON_DIR` on hugetlbfs without `AERON_FILE_PAGE_SIZE=2097152` and `AERON_TERM_BUFFER_SPARSE_FILE=false`. The shared-CPU plugin sets both from `hugepages.ergon.io/<container>: "2M"`. The process still sets `AERON_DIR`. Address, gateway and PCI stay unset. |
| T24 | a DPDK NIC pair | For a caller on DPDK, which needs a NIC device plugin, not shipped here, to inject the pair: `ERGON_DPDK_SENDER_{PCI,IPV4_CIDR,GATEWAY}` missing, empty or unparsable, warn with the exact keys. All three set: the finding prints the copy lines built from them (copied, never guessed). Not on DPDK, or no pair granted: ok: no device plugin granted a pair, not a guessed address. Reads only: it exports nothing, binds no NIC, sets no `AERON_DIR`, and is never unknown. |
| T25 | the CPU frequency governor | `cpufreq/scaling_governor` on every online CPU that has one. Another governor than `performance` drops the frequency between bursts, so a hot core's next busy-spin pays the ramp. Warn. Fix (node): `cpupower frequency-set -g performance` or `cpufreq.default_governor=performance`. No cpufreq on arm64 (Graviton): ok; on x86: unknown. |
| T26 | the instance family's CPU layout | With `--family` (`c7i`, `m8g`): the host is of that family (on EC2, by its instance type; for `c7i`, `c7a`, `c8g` and `c9g` also by CPU vendor and threads per core), the pinning map's CPUs are online, and no two of its busy threads share a physical core. A map built for another family measures slow instead of failing, so a mismatch warns, and an unreadable vendor or layout, or a family that cannot be checked, is unknown; both stop `require`. Fix: one CPU per physical core (named in the finding), `ThreadsPerCore: 1` on c7i; on Kubernetes the kubelet's `full-pcpus-only` (node) and whole-core requests (pod spec). |
| T27 | the listen ports vs the kernel's ephemeral port range | A caller whose application listens on ports declares them (`t27_ephemeral_overlap(host, listen)`). A listen range that overlaps `net.ipv4.ip_local_port_range` and is not covered by `net.ipv4.ip_local_reserved_ports` warns: the kernel can hand a listen port to an outgoing connection, so the listening app then fails with `Address already in use`. Fix: move the listen range below the ephemeral range, or reserve the overlap (`sysctl -w net.ipv4.ip_local_reserved_ports=<reserved-line>`). Like T24, the caller feeds it and the `ergon-tune` command does not run it. A listen range that ends before it starts, or a sysctl it cannot read, is unknown, never a warning. |
| T28 | `net.core.rmem_max`, `wmem_max` against Aeron's socket buffers | The kernel cuts a larger `SO_RCVBUF` or `SO_SNDBUF` down without an error; the driver warns only when less than half is granted. Reads `AERON_SOCKET_SO_RCVBUF` and `AERON_SOCKET_SO_SNDBUF` from the environment it is given, else Aeron's defaults; a channel's `so-rcvbuf`/`so-sndbuf`, sizes set in code and a driver properties file are not seen. An ok line says when a default was assumed. Also warns where the driver would refuse to start: its initial window (`AERON_RCV_INITIAL_WINDOW_LENGTH`, default 128 KiB) above the `SO_RCVBUF` it reads back (the kernel doubles what it grants), or `AERON_MTU_LENGTH` above `SO_SNDBUF`; a buffer of 0 is not checked this way. Warn. A sysctl that cannot be read is unknown. Fix (node): raise the sysctl where the kernel cuts the buffer down. Where the driver would refuse to start, the sysctl alone is enough if the cap is what binds (the kernel doubles what it grants, so `rmem_max` of half the initial window, rounded up to a whole byte, is enough when the size asked reaches it). If the size asked is itself too small, change the driver's environment in the pod spec or service configuration: raise `AERON_SOCKET_SO_RCVBUF`/`AERON_SOCKET_SO_SNDBUF` or lower `AERON_RCV_INITIAL_WINDOW_LENGTH`/`AERON_MTU_LENGTH`. |
| T29 | UDP receive-buffer errors | `RcvbufErrors` in `/proc/net/snmp` and `snmp6`: datagrams dropped on a full socket buffer, for every socket of the network namespace since it was made. Info: a total, not a rate. A pod without `hostNetwork` sees only its own sockets. |
| T30 | `irqbalance` running | It rewrites interrupt affinity while the host runs, so what T2 found can change (by default it leaves isolated and adaptive-ticks CPUs alone). Warn; only info when every busy-spinning CPU is in the boot's isolated list (`/sys/devices/system/cpu/isolated`, not a cgroup partition). From a pod's own PID namespace the node's processes cannot be seen: unknown. Fix (node): stop it. |
| T31 | ENA exceeded allowances | The `*_allowance_exceeded` counters of `ethtool -S`: packets queued or dropped because the instance went over a bandwidth, packet-rate, connection-tracking or link-local allowance. The caller passes the output (`t31_ena_allowance(host, interface, stats)`); the `ergon-tune` command runs `ethtool`. On a bond or VLAN the ENA interfaces below it are asked. Info: totals since the driver started counting. A device whose `ethtool` call fails, or whose counters cannot be read, is skipped and named; a positive count on another device is still shown as info. Without a positive count, a skipped device makes the answer unknown, never ok, and the unknown line carries the zero counts that were read and the reasons. No such counter, no `ethtool`, or a pod's veth is unknown. |
| T32 | the interface's MTU | `AERON_MTU_LENGTH` (default 1408) plus 28 bytes of IPv4 and UDP headers above the MTU warns: each full datagram is sent as IP fragments. So does a length the driver refuses to start with (32, or not a multiple of 32; it holds the value to 32..65504). ENA below 9001 is info, a bond or VLAN over ENA included. Only the interface's own MTU is read, not the path's, nor a channel's `mtu` or a driver properties file. The Java driver (not checked here) also refuses an MTU above an eighth of a channel's term: with 64 KiB terms, such as the Archive's control channels, 8192 at most. |
| T33 | TCP slow start after idle | `net.ipv4.tcp_slow_start_after_idle` in the sender's network namespace. With `1`, TCP can reduce the congestion window toward its initial size after an idle gap, slowing the first larger send. Warns on `1` with `--tcp` and reports info on `1` by default. Passes on `0` and reports unknown for unreadable or invalid values or under `ergon-tune --root`. |
| T34 | fair-server runtime | A nonzero runtime can keep the scheduler tick running on an isolated CPU. Info. |
| T35 | `vm.stat_interval` | The node updates VM statistics more frequently than the 120-second target. Info. |
| T36 | [stalls on isolated CPUs](stalls.md) | A stopped `osnoise` trace shows gaps without guest interference on a hot CPU. Info. |
| T37 | two hot CPUs stopping at the same moments (on request: `--shared-stops`) | A thread spins on each of the first two hot CPUs for a second and notes every gap over 1 µs. When at least ten overlap, more than half of each CPU's, they are reported with their count, spacing and length. Such stops need not show as steal (T18). The finding counts the interrupts each CPU took meanwhile. Stops beyond those are not the kernel's own work: its timer tick is ruled out, and no setting in it removes them ([the evidence and the fix](stalls.md#a-stop-that-repeats)). Unknown with fewer than two hot CPUs, under `--root`, when a probe thread starts over 10 ms late, gets less than 90% of its CPU or cannot run there, for a real-time caller with RT throttling off, or when gaps overlap but most on one CPU are its own (too noisy to tell from chance). Another task that takes under 10% of a CPU is not noticed. It takes CPU time: run it before the loops start. Info. |
| T38 | the hypervisor taking time from a busy hot CPU (on request: `--steal-probe SECONDS`) | A thread spins on each hot CPU, all at once, for the time given, and `/proc/stat`'s steal is read before and after. Any tick counted warns, with the time lost and the CPU's total since boot ([the evidence and the fix](stalls.md#time-lost-below-the-guest)). A loss rarer than the probe is easily missed, so give it 60 seconds. A CPU is not checked when it is not in `/proc/stat`, its thread cannot run there (outside the cpuset), or it gets under 90% of the time with no steal counted. The result names it: steal on the other CPUs still warns, and without any it is unknown. Unknown too under `--root`, with no busy-spinning CPU, or for a real-time caller with RT throttling off. It takes CPU time: run it before the loops start. Warn. |
| T39 | kernel busy polling (`net.core.busy_read`) | At 0, a socket that sets no `SO_BUSY_POLL` (Aeron's drivers set none) does not poll the NIC queue when a read finds nothing: each packet waits for its interrupt. With it above 0, set before the socket is made, a direct read polls the queue itself. Aeron's C driver with more than 5 sockets in its sender or receiver waits in `epoll_wait` with no timeout, which does not busy-poll: raise `AERON_UDP_CHANNEL_TRANSPORT_POLLER_ITERATION_THRESHOLD`. Sockets cannot be counted from here, so the result is info above 0 too. At 0 it is not suggested on Graviton. The default affects eligible sockets across the host. It can slow a server whose many sleeping threads share one CPU: likely (not proven, not measured here), a thread that would sleep on its socket may first spin for up to `busy_read` or `busy_poll` µs on the CPU another of them needs. Do not turn it on where many such threads share one CPU and their sockets take this setting: sockets on a NIC (not loopback or Unix sockets) with no `SO_BUSY_POLL` of their own. The command runs it with `--sockets` or a kernel `--nic`, not with `--busy-poll`. |
| T40 | swap | With a swap area and `vm.swappiness` above 0, pages left untouched may be swapped out, files in `/dev/shm` such as Aeron's buffers included, and the next touch is a major fault. Info; ok at swappiness 0. |
| T41 | the machine-check polling timer (x86) | The kernel polls each CPU's machine-check banks for corrected hardware errors every `check_interval` seconds (300 by default), from a timer pinned to that CPU. `isolcpus` and `nohz_full` do not move it, so it runs on isolated CPUs and on those taking NIC interrupts. Info; ok when periodic polling is off (at `check_interval` 0 a storm of corrected errors, a CMCI storm, can still start the timer) or the kernel has no machine-check directory (arm64). |
| K8 | the pod's data NIC is virtual | The NIC the caller names (`Needs::with_nic`) has no device, on it or below it: a CNI's veth, an ipvlan or macvlan, or a tunnel. Its packets pass through the kernel's virtual device, and the NIC's settings cannot be seen or set through it. Warn. Fix (pod spec): `hostNetwork: true`, or a NIC or VF of the pod's own; where the pod already sees an interface with a device, send on that one and name it. |
| K1 | the pod's `QoS` class | A pod outside the Guaranteed class shares CPUs. Its loop can compete with other work. Fix (pod spec): `resources.requests` = `resources.limits`. |
| K2 | exclusive CPUs | The shared pool means other pods land on the loop's CPU. Fix (node): kubelet `cpuManagerPolicy: static` (with `full-pcpus-only` on x86); fix (pod spec): whole-CPU requests in a Guaranteed pod. |
| K3 | the loop's SMT sibling | A sibling in another pod is a busy neighbour (see T10). Fix (node): turn SMT off; fix (pod spec): ask for whole cores so both siblings come together. |
| K4 | a CPU for the helper threads | One CPU means the handshake and the warning thread share the loop's core. Fix (pod spec): `cpu: 2`, or name `ERGON_SHARED_CPUS`/`ERGON_HELPER_CPUS`. |
| K5 | capabilities | Busy polling needs `CAP_NET_ADMIN`, `SCHED_FIFO` `CAP_SYS_NICE`, `mlockall` `CAP_IPC_LOCK` (or `RLIMIT_MEMLOCK`). Warns only for what the caller says it uses (`Needs`). Fix (pod spec): `securityContext.capabilities.add`. |
| K6 | `memory.high` | At `memory.high` the kernel reclaims and throttles the cgroup. Fix (pod spec): drop `memory.high` (set requests = limits); fix (node): less load on the node. |
| K7 | the NIC's NUMA node | Same as T6, for a pod. Runs only when the caller names the NIC (`Needs::with_nic`). Fix (node): kubelet `topologyManagerPolicy: single-numa-node`; fix (pod spec): ask for CPU and device together. |
| N1 | ENA adaptive RX moderation | Moderation makes the NIC wait so one interrupt covers several packets. ENA re-tunes that wait from a kernel worker on the CPU that polls the queue: a busy-polling loop's own CPU. |
| N2 | deferred interrupts | `napi_defer_hard_irqs` and `gro_flush_timeout` hold interrupts back so a busy-polling socket (one whose reads poll the NIC queue) can take the packets. With no busy poller, packets wait for the timer. |
| N3 | a virtual function (VF) under a synthetic NIC driver (checked for hv_netvsc) | Without its VF, traffic takes the hypervisor's slower software path. |
| N4 | NIC receive (RX) ring | How many packets the NIC can hold. Too small, and it drops packets in bursts. |
| N5 | ENA interrupts with moderation off | With N1's setting (adaptive RX off) each packet interrupts at once; on the receiver's own CPU that pauses the loop per packet. Warn on Graviton, info elsewhere (T2 warns on the placement too). Fix (node): pin them to a spare CPU outside every pod's exclusive CPUs, or turn moderation back on. |
| N6 | ENA's fixed RX delay | `ethtool -C <if> adaptive-rx off` alone leaves the driver's own delay: 20 µs from Linux 6.12, 0 up to 6.8. Fix (node): `rx-usecs 0` in the same command. |

Not checked: the idle depth of CPUs other than the IRQ CPUs and a hot CPU that sleeps (T20).

### Settings in Aeron's AWS testing guide

Match settings in Adaptive's *Aeron AWS Performance Testing* (January 2026) to
[checks](#what-it-checks). “Not checked” means the tool gives no verdict.

| setting | here |
|---|---|
| `isolcpus`, `nohz_full`, `rcu_nocbs`, on both hyperthreads of a core | T1; T8 and T10 for the sibling. The kernel moves RCU callbacks off `nohz_full` CPUs; without `nohz_full`, T1's boot line has `rcu_nocbs` but T1 does not check it |
| threads on the NIC's socket | T6, K7 |
| `vm.stat_interval`, `kernel.numa_balancing` | T35, T5 |
| `net.core.rmem_max`, `wmem_max` | T28, against what Aeron asks for |
| `net.ipv4.tcp_slow_start_after_idle` | T33 |
| Aeron's directory in `/dev/shm`; its MTU matched to the NIC's | T4; T32 |
| `vm.swappiness` | T40 |
| `vm.min_free_kbytes` | not checked: the right reserve depends on the host's memory, and theirs (8 GiB) would starve a small host |
| `vm.zone_reclaim_mode` | not checked: off by default |
| `vm.dirty_*`, XFS mount options, the Archive's file sync level | not checked: they tune or trade file writing, which a busy loop does not do |
| `tcp_rmem`, `tcp_wmem`, `tcp_max_syn_backlog`, `tcp_syn_retries`, `tcp_tw_reuse` | not checked: TCP throughput and connection set-up |
| send and receive vector capacity | not checked: the guide offers it for throughput |
| `perf_event_*`, `kptr_restrict` | not checked: profiling |
| cluster placement group | not a setting the host shows: [hosts](../deploy/hosts.md#instances) |

## Symptom, check, fix

| Symptom (lower gap times and percentiles are better) | [Check id](#what-it-checks) | Fix after confirming the cause |
|---|---|---|
| tens of thousands of loop gaps a minute; about 1,000 timer interrupts a second on the loop's CPU | T1 | boot with `isolcpus=nohz,domain,managed_irq,<hot> nohz_full=<hot> rcu_nocbs=<hot> irqaffinity=<housekeeping>`; leave `nohz` and `nohz_full` out for a loop that makes system calls, unless they measure better |
| hundreds of loop gaps a minute; burst p99 up | T2 | `echo <housekeeping> > /proc/irq/<n>/smp_affinity_list`, again after every NIC reset |
| THP `always` or `madvise` | T3 | `echo never > /sys/kernel/mm/transparent_hugepage/enabled`, or boot with `transparent_hugepage=never` |
| Aeron directory on ext4, xfs or overlayfs | T4 | `/dev/shm` (in a pod: a memory-backed `emptyDir` sized for Aeron's files), or a sized 2 MiB hugetlbfs with `AERON_FILE_PAGE_SIZE=2097152`: on the node `mount -t hugetlbfs -o pagesize=2M,size=1G none /mnt/huge`, in a pod that mount as a `hostPath` ([example](../deploy/shared-cpus.md#worked-example-an-aeron-media-driver)) |
| page faults on pinned threads; several NUMA nodes | T5 | on the node: `sysctl -w kernel.numa_balancing=0` |
| NIC and hot CPUs on different nodes | T6 | pin the threads to the NIC's node, or use a NIC on theirs |
| a real-time thread on the loop's CPU | T7 | `chrt --other -p 0 <tid>`, on an isolated CPU |
| two busy threads on one CPU or core | T8 | pin them to separate cores; leave the sibling idle |
| stalls of milliseconds in a container; `nr_throttled` in `/sys/fs/cgroup/cpu.stat` grows | T9 | Kubernetes 1.33+: `cpuManagerPolicy: static`, a Guaranteed pod and whole-number CPU requests, so the kubelet drops the quota itself. Never `cpuCFSQuota: false`: it removes every pod's CPU limit on the node ([checklist](../deploy/kubernetes.md#latency-checklist)) |
| a `cpu: 2` pod runs like one core; p50 up with work on the loop's sibling | T10, K3 | turn SMT off on the node (EKS `CpuOptions: ThreadsPerCore: 1`, or `nosmt`) |
| a Burstable pod, the shared CPU pool, or a CPU for helpers missing | K1, K2, K4 | Guaranteed with requests = limits; the kubelet's static CPU manager; `cpu: 2` |
| AWS: p99.99 high with a busy-polling loop, or packets up to 20 µs late with it off | N1, N6 | `ethtool -C <if> adaptive-rx off rx-usecs 0 tx-usecs 0`, again after every reset |
| packets on sockets that do not busy-poll held for `gro_flush_timeout` | N2 | `echo 0 > /sys/class/net/<if>/napi_defer_hard_irqs; echo 0 > /sys/class/net/<if>/gro_flush_timeout` |
| VF missing or down | N3 | node-level: enable the virtual function (SR-IOV) under the synthetic NIC driver (hv_netvsc; N3 checks that driver) |
| NIC drops and NAKs in bursts with kernel busy polling | N4 | `ethtool -G <if> rx 4096` (on ENA this resets the NIC: re-pin, turn adaptive-rx off again) |
| fine after boot, worse later | T2, N1, N6 | an ENA reset undid them: re-apply from a link-event hook |
| cross-host one-way latencies drift or jump | T11 | on the node: chrony `refclock PHC /dev/ptp_ena poll 0 delay 0.000010 prefer` (AWS: an instance launched in a `precision-time` placement group, ENA PHC enabled: [clocks](../deploy/clocks.md#set-up-time-sync)) or `refclock PHC /dev/<device>` on another host's PHC |
| clock reads slow; `current_clocksource` is `hpet` | T12 | find why the kernel left the counter: `dmesg \| grep -i clocksource`. Force `tsc=reliable` only on hardware qualified across cores, never on a VM |
| `kworker/u` threads on the loop's CPU | T13 | on the node: `echo <housekeeping mask> > /sys/devices/virtual/workqueue/cpumask`, or boot with `nohz_full` |
| page faults on a pinned, locked thread | T14, T17, T19 | on the node: `sysctl -w vm.compaction_proactiveness=0 vm.compact_unevictable_allowed=0`; `echo 2 > /sys/kernel/mm/ksm/run`; in the process: `mlockall` and touch every buffer before the loop |
| another program's threads on the loop's CPU | T15 | boot with `isolcpus=domain,<hot>`; systemd `CPUAffinity=<housekeeping>`; `taskset -apc <housekeeping> <pid>`; kubelet `reservedSystemCPUs` |
| interrupt-driven receive slow at low rates on Intel (`intel_idle`) | T20 | per IRQ CPU `echo 1 > /sys/devices/system/cpu/cpu<N>/cpuidle/state<i>/disable` for each state past C1, or C1's exit latency (`cpuidle/state1/latency`) into `…/cpu<N>/power/pm_qos_resume_latency_us`; at boot `intel_idle.max_cstate=1` (every CPU). Node settings: a pod cannot write `/sys`, and holds `/dev/cpu_dma_latency` only privileged |
| small TCP sends late though `TCP_NODELAY` is set; nstat `TcpExt TCPAutoCorking` grows | T21 | `sysctl -w net.ipv4.tcp_autocorking=0` in the sender's network namespace: a pod's `securityContext.sysctls` (an unsafe sysctl: kubelet `--allowed-unsafe-sysctls`), the node for `hostNetwork` |
| the first larger TCP send after an idle gap takes longer | T33 | on the host, run `sysctl -w net.ipv4.tcp_slow_start_after_idle=0`. For a pod with its own network namespace, set `net.ipv4.tcp_slow_start_after_idle` to `"0"` in `securityContext.sysctls`. If the kubelet treats it as unsafe, allow it in `allowedUnsafeSysctls`. For `hostNetwork`, set it on the node. |
| a DPDK process starts without the NIC pair, or with an unparsable one | T24 | the NIC device plugin (not shipped here) must inject the three `ERGON_DPDK_SENDER_*` keys; the finding prints the copy lines built from them |
| a listening app fails to bind with `Address already in use` though the port is not in use | T27 | move the listen range below `net.ipv4.ip_local_port_range`, or reserve the overlap: `sysctl -w net.ipv4.ip_local_reserved_ports=<reserved-line>` |
| UDP loss and NAKs; `RcvbufErrors` in `/proc/net/snmp` grows | T28, T29 | on the node: `sysctl -w net.core.rmem_max=<bytes>`, then `AERON_SOCKET_SO_RCVBUF=<bytes>` on the driver |
| an interrupt moved back onto a hot CPU while the host runs | T30 | on the node: `systemctl disable --now irqbalance` |
| AWS: loss or latency under load with an `*_allowance_exceeded` counter growing | T31 | send less or smaller bursts, spread the flows, or use an instance size with a higher allowance |
| full-size datagrams lost more often than small ones | T32 | `AERON_MTU_LENGTH` at most the interface's MTU less 28, on the whole path |
| a pod's NIC checks all unknown; packets go through a veth | K8 | pod spec: `hostNetwork: true`, or a NIC or VF of the pod's own; if it has one, send on it |
| a spinning thread on a VM stops for tens of milliseconds | [T38](stalls.md#time-lost-below-the-guest) | pin it to another physical core that lost none, stop and start the instance, or use bare metal |
| kernel-socket receive waits for an interrupt | T39 | on the node: `sysctl -w net.core.busy_read=50 net.core.busy_poll=50`, then restart the process; keep it only if it measures better. Do not turn it on where a server's many sleeping threads share one CPU and their sockets take this setting (on a NIC, not loopback or Unix sockets, with no `SO_BUSY_POLL` of their own): it can slow them, likely (not proven) by spinning on the CPU another of them needs |
| major faults on a thread after a quiet spell | T40, T19 | `vm.swappiness=0` on the node (`swapoff -a` only on a drained node or with free RAM well above the swap in use); `mlockall` in the process |
| x86: a timer interrupt on an isolated CPU every five minutes | T41 | on the node: `echo 0 > /sys/devices/system/machinecheck/machinecheck0/check_interval`, after each boot: one write to any online CPU's file covers every CPU. It turns periodic polling off: corrected errors that only polling finds are then no longer logged. Where CMCI is already enabled (the hardware has it and the boot line has no `mce=no_cmci`), it still reports corrected errors by interrupt, and a storm of them (CMCI storm) can still start the timer |
| stalls no host setting explains | T16, T18, [T36](stalls.md), T37 | `bpftool prog show` and `/sys/kernel/debug/kprobes/list` (root) for the owners of instrumentation; for steal, an instance whose vCPUs are not shared, or bare metal; for shared stops beyond the interrupts the guest counted, bare metal, or accept them ([why no setting helps](stalls.md#a-stop-that-repeats)) |

Each finding carries the fix for that host, with its real CPU lists and IRQ
numbers. T1 with the loop on CPU 2 of 8:
`isolcpus=nohz,domain,managed_irq,2 nohz_full=2 rcu_nocbs=2 irqaffinity=0-1,3-7`.

## Evidence per check

Find the [check id](#what-it-checks) first. A source explains the mechanism.
“Traced” means the lab saw it happen, as when a page merge (T3) sent kernel
work to an isolated CPU. A probe measures your own run. None predicts a speedup.

| check | evidence | status |
|---|---|---|
| T1 | `Documentation/timers/no_hz.rst`, `kernel-parameters.txt` | not measured here |
| T2 | ENA's driver source (`ena_setup_io_intr`: queue *i*'s IRQ on CPU *i*) | not measured here |
| T7 | `Documentation/scheduler/sched-rt-group.rst` | not measured here |
| T8, T10, K3 | siblings share one core; AWS `CpuOptions`, `kernel-parameters.txt` (`nosmt`) | not measured here |
| N1, N5, N6 | ENA's driver source (`ena_up` enables adaptive moderation; `ENA_INTR_INITIAL_RX_INTERVAL_USECS`); AWS Graviton performance runbook | not measured here |
| T20 | `Documentation/admin-guide/pm/cpuidle.rst`, `intel_idle.rst` | not measured here |
| T25 | `Documentation/admin-guide/pm/cpufreq.rst` | not measured here |
| T26 | AWS instance-type families (`ThreadsPerCore`); `ABI/testing/sysfs-devices-system-cpu` (`thread_siblings_list`) | not measured here |
| T27 | `Documentation/networking/ip-sysctl.rst` (`ip_local_port_range`, `ip_local_reserved_ports`); the kernel's outgoing-connection port selection | not measured here |
| T21 | `net/ipv4/tcp.c` `tcp_should_autocork` | not measured here |
| T3 | [nri-shared-cpus lab](https://github.com/mimran1980/ergon/blob/main/k8s/nri-shared-cpus/BENCHMARKS.md#what-reached-the-exclusive-cpu-and-the-fix) | traced |
| T28 | `socket(7)`; Aeron's C driver source (`aeron_udp_channel_transport.c`, `aeron_driver.c`) | not measured here |
| T29 | `net/ipv4/udp.c`, `net/ipv6/udp.c` (`RcvbufErrors`) | not measured here |
| T30 | `irqbalance(1)` | not measured here |
| T31 | AWS EC2 documentation, network performance metrics of ENA | not measured here |
| T32 | RFC 791, RFC 768; Aeron's `aeronmd.h` and `aeron_driver_context.c`; AWS EC2 network MTU documentation | not measured here |
| T33 | `net/ipv4/tcp_output.c` (`tcp_cwnd_restart`) and the [Linux IP sysctl documentation](https://docs.kernel.org/networking/ip-sysctl.html#tcp-variables) | not measured here |
| T34–T36 | [Node settings, traces and kernel documentation](stalls.md) | Fair-server interrupts were traced. Host-side attribution is inferred. |
| T37 | the run's own probe and `/proc/interrupts`; `admin-guide/kernel-parameters.txt` (`nohz_full`, `skew_tick`) | each run measures its host |
| T38 | the run's own probe and `/proc/stat`; `proc(5)` | each run measures its host |
| T39 | `Documentation/admin-guide/sysctl/net.rst` (`busy_read`), `fs/eventpoll.c`; Aeron's `aeron_udp_transport_poller.c`; AWS EC2 documentation, improving network latency on Linux | not measured here |
| T40 | `Documentation/admin-guide/sysctl/vm.rst` (`swappiness`), `filesystems/tmpfs.rst` | not measured here |
| T41 | `arch/x86/kernel/cpu/mce/core.c` (`mce_timer_fn`, `mce_start_timer`), `mce/threshold.c` (`cmci_storm_begin`), `Documentation/ABI/testing/sysfs-mce` | not measured here |
| K8 | Kubernetes cluster-networking documentation; `veth(4)` | not measured here |
| N3 | Hyper-V/Azure accelerated-networking documentation (the check applies to any Hyper-V `hv_netvsc` host) | not measured here |
| T4, T5, T6, T9, T11–T19, T22–T24, K1, K2, K4–K7, N2, N4 | kernel, Kubernetes, Aeron, chrony, AWS documentation | not measured here |

## Where the checks run

Choose the caller, look up its [check ids](#what-it-checks) and run them off the busy loop.

| caller | checks | when |
|---|---|---|
| a network I/O loop (`Component::Io`) | T1 and T8 on the loop's CPU (and an SQPOLL CPU); T7 on the calling thread; T9, T10; T3 as info; T24 on DPDK; K1–K6 inside a pod; T2, N1, N2, N3, N5, N6 on each connection's egress NIC; T19 on the polling thread | at start; the NIC checks again after a NIC reset; T19 every few seconds from housekeeping |
| a media driver (`Component::Md`) | T1, T3, T4, T5, T7, T8, T9, T10, T22, T23, T28, T29, T30, T40, T41; T24 on a DPDK port; T2, T6, T31 and T32 on the data NICs; on the socket transport also T39, N1, N2, N5, N6, and N4 with busy polling | before the driver starts; N1, N6 and T2 again after a NIC reset |
| your own busy loop (`Component::Rt`) | any of them: T1, T3, T4 (the directory it connects to), T5, T7, T8, T9, T10, T11, T12, T13–T18, T21, T22, T25, T26 (with its instance family), T27 (with its listen port ranges), T29, T30, T33 (for TCP sends after idle gaps), T34–T36, T40 and T41 (node settings and a stopped `osnoise` capture); K1–K8 inside a pod; on a kernel NIC also T2, T20, T31, T32, T39 (for sockets that set no `SO_BUSY_POLL`), N1, N2, N3, N5, N6; `ThrottleWatch`, `ClockWatch`, `FaultWatch` | before the loop; the NIC checks again when the NIC's `carrier_changes` moves; `ThrottleWatch::check`, `ClockWatch::check` and `FaultWatch::check` every few seconds from housekeeping |

{{#include ../diagrams/host-checks.html}}

Read `ERGON_HOST_CHECKS` through `HostCheckPolicy`: `on` (default), `off`
(no warning line; the results stay) or `require` (a warning, or an unproven
proof check, stops the start). Skip a check by not calling it.

Every warning line that `HostCheckPolicy` prints ends with
`(ERGON_HOST_CHECKS=off silences host-check warnings)`. The `ergon-tune`
command does not read the variable, and its lines have no such ending. The K checks run only inside a pod (the `kubepods` cgroup path, the
service-account mount, or `KUBERNETES_SERVICE_HOST`) and each says whether its
fix is in the pod spec or on the node.

`require` is a readiness gate, not a blanket refusal. It refuses on a warning
(a check fired) and on a check that could not prove a property of this pod
or process (its CPUs are its own, they are isolated, there is no CPU quota,
its helpers have a core, its pinning map fits the declared instance family) because starting on an unproven claim is the false
pass those checks exist to stop. An unknown of a check whose subsystem the
node may not have (`memory.high`, a NUMA node, a NIC knob, THP) is
printed and allowed through: that is a real host, and refusing there would
stop every start on it. `unknown_stops_require(id)` says which: T3, T4, T5,
T6, T11, T13-T21, T25, T28-T41, K6, K7, N1-N6 and `M4` (an id left for callers) do not block.
Every other id does, a caller's own included.

Three consequences under `require`:

- **T10** warns on every x86 host with SMT on, so `require` refuses it,
  including the SQPOLL-on-sibling layout T8 accepts.
- **K2** proves exclusive CPUs only from an isolated or root cpuset
  partition, or a matching `cpuset.cpus.exclusive`. The kubelet's static CPU
  manager writes neither, so a stock Guaranteed pod is K2 unknown and
  refused, and so is a shared-CPU pod. The
  [nri-latency-pods](../deploy/latency-pods.md) plugin's isolated partition
  (Linux 6.7+) is a child cgroup: K2 passes once the process has been moved
  into `$ERGON_ISOLATED_CGROUP`, which an unprivileged pod
  [cannot do itself](../deploy/latency-pods.md#2-isolated-partition).
- **K1** reads the QoS class from the pod's cgroup path. A container with a
  cgroup namespace of its own, the usual case on cgroup v2, does not see that
  path, so K1 is unknown and refused.

So use `require` on the node, or with `ergon-tune --root /host`. In a pod, read
the findings and refuse on `is_warning()`.

Limits:

- **Name the loop's CPU.** T1, T8 and T2 need it in the `HotSet`: pin the
  thread first, then pass its CPU.
- **A media driver** knows its data NICs only if its configuration names
  them; pass them to T2, T6 and the N checks.
- Print each finding once on stderr, never from a busy thread.
- **In a pod** on a veth the checks of the NIC itself report unknown: run them
  on the node ([Kubernetes](../deploy/kubernetes.md)). K8 warns of the veth,
  T32 reads the veth's own MTU, and T29 answers for the pod's network
  namespace. T28's `rmem_max` and `wmem_max` are one value for the whole
  kernel, read-only outside its first network namespace (Linux 7.2). T9 reads
  the container's own
  cgroup; the pod's quota shows only in `cpu.stat.local` (Linux 6.6+), which
  `ThrottleWatch` reads.
- **In CI**, run them on a captured `/sys` and `/proc` tree: `Host::at(dir)`.

## Call them yourself

```toml
[dependencies]
ergon-tune = "0.1"   # default-features = false leaves out the NIC checks N1 to N6
```

The checks are plain functions. They read files and allocate: call them before
the loop or from housekeeping, never inside the loop.

- `Host::system()` is the running host. `Host::at(dir)` is a directory that
  stands for a host's `/`, on any OS.
- `HotSet` lists the CPUs your threads busy-spin on, each with a `Role`
  (`Loop`, `Sender`, `SqPoll`, …), so a message names the thread.
- `Component` (`Io`, `Md`, `Rt`) is the caller. It sets T3's severity: warn
  for `Md` and `Rt`, info for `Io`.

```rust,ignore
{{#include ../../../tune/tests/live.rs:run_all}}
```

The NIC checks need the `nic` feature (on by default). Keep one `EthtoolCache::new()` for the
process: it asks the kernel once per interface, and again only after a reset
(when `carrier_changes` moves). Here `i` is an interface name:

```rust,ignore
{{#include ../../../tune/tests/live.rs:nic_checks}}
```
*(From `tune/tests/live.rs`, which runs every check against the host it runs
on: `cargo test -p ergon-tune --all-features`.)*

| Function ([check ids](#what-it-checks)) | Findings returned | Work per call, including file reads or time spent probing |
|---|---|---|
| `t1_isolation(&host, &hot)` | one finding per missing setting per CPU | a few sysfs reads |
| `t2_nic_irqs(&host, &nic, &hot)` | one finding per IRQ that may fire on a hot CPU | one directory and two files per IRQ |
| `t3_thp(&host, component)` | one finding | a few sysfs reads |
| `t4_aeron_dir(&host, path)` | one finding | one `statfs`; unknown on a tree |
| `t5_numa_balancing(&host)` | one finding | a few sysfs reads |
| `t6_nic_node(&host, &nic, &hot)` | one finding per PCI device | a few sysfs reads |
| `t7_sched_policy(&host, thread, role)` | one finding | one `/proc` read; `Thread::Current` from the thread that will spin, or `Thread::Task(tid)` |
| `t8_smt_siblings(&host, &hot)` | one finding per shared core | a few sysfs reads |
| `t9_cpu_quota(&host)` | one finding | `/proc/self/cgroup` and a few cgroup files |
| `ThrottleWatch::open(&host)`, then `.check()` | `open`: the watch, before the loop; `check`: a finding when the cgroup was throttled since the last check | `check`: one read of `cpu.stat.local`, which `open` opened, and of `cpu.stat` only after that grew (its read takes a kernel lock); no allocation unless it reports; call it from housekeeping |
| `n1_adaptive_rx`, `n6_fixed_rx_delay`, `n4_rx_ring(&host, ifname, &mut cache)` | one finding | one netlink exchange per interface per reset (and one family lookup on first use), each with 100 ms send and receive timeouts; unprivileged |
| `n2_deferred_irqs(&host, ifname, busy_polls)` | one finding per deferring device | sysfs; `busy_polls` is `Some(true)` if your sockets busy-poll, `None` if not known |
| `n3_azure_vf(&host, ifname)` | one finding | sysfs |
| `t11_time_sync(&host, &probe)` | the verdict's finding, plus one each for an unsettled clock, a wide bound, a pending leap second | `adjtimex`, a `/proc` scan, `/sys/class/ptp`, ClockBound's segment, and a chronyd query of at most 50 ms; the pure step is `TimeSync::from_observed` |
| `t12_clocksource(&host)` | one finding | two file reads |
| `ClockWatch::open(&host, &probe)`, then `.check()` | `open`: T11 and T12, and the watch, before the loop; `check`: T11's findings again when its judgement changed, T12's when the clock source did, else none | `check`: one `adjtimex`, one non-blocking receive and send to chronyd (its answer used one check late), ClockBound's segment and the clock source read again; never waits; no allocation unless a finding changed; `update(sample)` judges an injected sample |
| `t13_workqueue_cpumask(&host, &hot)` | one finding | isolation lists and the global workqueue mask |
| `t14_compaction(&host)` | one finding | two `/proc/sys` reads |
| `t15_host_tasks(&host, &hot)` | one finding, naming up to six processes | a `/proc` scan: two files per task on the host |
| `t16_instrumentation(&host)` | one finding | debugfs, tracefs and `/proc/kallsyms` (a few MB) |
| `t17_ksm(&host)` | one finding | one or two sysfs reads |
| `t18_steal(&host, &hot)` | one finding | one read of `/proc/stat`; `cpu_steal(&host)` gives each CPU's counts, to diff two readings |
| `t37_shared_stops(&host, &hot)` | one finding | **a second of two spinning threads**, pinned to the first two hot CPUs, and `/proc/interrupts` twice; before the loops start |
| `t38_busy_steal(&host, &hot, spin_for)` | one finding | **a spinning thread on every hot CPU for `spin_for`**, and `/proc/stat` twice; before the loops start |
| `t39_busy_poll(&host)` | one finding | two `/proc/sys` reads; only for sockets that set no `SO_BUSY_POLL` |
| `t40_swap(&host)` | one finding | `/proc/swaps` and one sysctl |
| `t41_mce_poll(&host)` | one finding | one sysfs directory and up to two files in it |
| `t28_socket_buffers(&host, env)` | one finding per buffer | two `/proc/sys` reads; `env` looks up the driver's variables |
| `t29_udp_rcvbuf_errors(&host)` | one finding | two `/proc/net` reads |
| `t30_irqbalance(&host, &hot)` | one finding | a `/proc` scan (one file per process), then the isolated list when irqbalance runs |
| `t31_ena_allowance(&host, ifname, stats)` | one finding | sysfs, then your `stats(name)` for each ENA interface at or below `ifname`: the output of `ethtool -S` |
| `t32_mtu(&host, ifname, env)` | one finding | sysfs |
| `t34_fair_server(&host)` | one result per isolated CPU | isolation lists and a debugfs read per CPU |
| `t35_stat_interval(&host)` | one finding | one sysctl read |
| `t36_host_stalls(&host, &hot)` | one result per hot CPU or one unknown for a missing capture | tracing state and a stopped trace up to 4 MiB |
| `FaultWatch::open(&host, thread, role)` (or `open_task(&host, pid, tid, role)`), then `.check()` | `open`: the watch, before the loop; `check`: a warning when the thread faulted since the last check | `check`: one `pread` of the thread's `stat`, which `open` opened; no allocation unless it reports. Open it with `Thread::Current` on the hot thread itself, or by thread id from anywhere |

A `Nic` is `Nic::Interface("ens5")` or a DPDK port, `Nic::Pci("0000:00:06.0")`.
The readers underneath (`thread_affinity`, `carrier_changes`, `nic_irqs`,
`busy_poll_sysctls`, `fs_magic`, `cpu_cgroup`, `Platform::detect`) are public
too.

## Read a finding

| `Finding` field | How to read the result |
|---|---|
| `id` | the check, a string: `"T4"`, `"K2"`, or a caller's own |
| `status` | `Finding`: it fired. `Ok`: fine, or it does not apply here. `Unknown(reason)`: the data could not be read. |
| `severity` | `Warn` can block a required start. `Info` records a condition for review. Check `status` first |
| `message` | what was found, its effect, and the fix |
| `evidence` | where the numbers come from |

`Display` prints one line, `T4 warn: <message> (evidence: <where>)` or
`T4 unknown: <message>: <reason>`:

```rust,ignore
{{#include ../../../tune/tests/host_checks.rs:one_line}}
```

- **Warn**: fix it.
- **Info**: real but minor, such as THP for a network I/O loop or an IRQ whose new
  affinity takes effect at its next interrupt.
- **Unknown** is never a warning: a pod's network namespace, `hidepid`, an
  interface with no device, not Linux. Log it as info.
- **To make warnings fatal**, read `ERGON_HOST_CHECKS=require` through
  `HostCheckPolicy`, or test `is_warning()` in your own start-up.

## Alternatives

Use `ergon-tune` to check settings against your thread and device layout. A
profile applies settings. A tracer measures pauses. IRQ means interrupt, NIC
means network card and ENA is the AWS adapter. Shorter, less frequent gaps are
better. No timing comparison ranks these tools.

| tool | good at | short of | use it |
|---|---|---|---|
| `tuned` profiles (`cpu-partitioning`, `latency-performance`) | applying isolation, IRQ and power settings; `tuned-adm verify` checks they stuck | does not know which threads spin, which NIC they use, or what a setting costs; not measured here | to apply settings, with ergon-tune checking the result |
| a gap spinner, or the kernel's `osnoise` and `hwlat` tracers (`rtla`) | measuring noise on each CPU, whatever its cause | says how much, not which setting | to choose quiet cores |
| provisioning scripts alone | setting everything once | drift: ENA re-places queue IRQs whenever an interface comes up (`ena_setup_io_intr` in its driver) | with ergon-tune re-checking |

## Best practices and pitfalls

- **Pin first, then check.** Name the CPU the thread is pinned to, not the
  one it happens to run on.
- **Re-check after every NIC reset.** Whenever ENA brings an interface up (a
  device reset, `ethtool -G` or `-L`, a NIC handed back from DPDK), it puts
  queue *i*'s interrupt on CPU *i*, isolated CPUs included, and turns adaptive
  moderation back on. Re-pin from a link-event hook.
- **N1 and N6, busy polling: `adaptive-rx off rx-usecs 0 tx-usecs 0`.** Not
  measured here.
- **Use THP `never`, not `madvise`.** khugepaged still runs under `madvise`
  (kernel `transhuge.rst`); the cost is not measured here.
- **No CPU quota on a busy-spinning container.** `/sys/fs/cgroup/cpu.max`
  should read `max 100000`, and `nr_throttled` should not grow while it runs
  (T9, `ThrottleWatch`). Set-up: [Kubernetes](../deploy/kubernetes.md#latency-checklist).
- **Graviton** has no SMT, so T8 fires there only when two busy threads share
  one CPU. N2 does not suggest busy polling there.
- **Test your host image.** Build a tree with the files your provisioning
  writes and assert on the findings, as `tune/tests/common` does for five
  hosts.
- **Measure your own host.** No latency effect of these checks is measured here.

How to apply each setting on AWS, x86 and Graviton:
[Hosts](../deploy/hosts.md).

## Glossary

Check numbers link the symptom to the [settings table](#what-it-checks). Unless
a row gives another unit, times are microseconds (µs). Lower times mean shorter
delays.

| term | what it is | pros / cons, or when it matters |
|---|---|---|
| [check](#what-it-checks), [finding](#read-a-finding) | A check tests one host (T1–T41, K1–K8) or NIC (N1–N6) setting. A finding is a check that fired, with its fix. | Data it cannot read gives *unknown*, never a warning. |
| busy-spinning thread | A thread that loops on one CPU and never sleeps. | Never waits to wake up, but takes a whole CPU. Anything else that runs there pauses it. |
| [hot, housekeeping CPU](../deploy/hosts.md#cpu-layout) | Hot: a CPU a thread busy-spins on. Housekeeping: any other CPU. | Move the kernel's work and interrupts to housekeeping CPUs. |
| p50, p99, p99.9, p99.99, max | p50 is the median. At least 99%, 99.9% or 99.99% of samples take no longer than the corresponding percentile. Max is the slowest sample. | Host noise shows in the tail and max; the p50 often hardly moves. |
| loop gap | A pause seen by a loop that only reads the clock (the TSC, the CPU's time-stamp counter). | Shows how often something took the CPU, and for how long. |
| interrupt (IRQ) | A device or timer stops the CPU to run a kernel handler. | On a hot CPU, the loop waits for the handler. |
| timer tick | The kernel's regular timer interrupt, `CONFIG_HZ` times a second. | `nohz_full` stops nearly all of it on hot CPUs (T1). |
| [`isolcpus`](../deploy/hosts.md#kernel-command-line) | A boot option that keeps other tasks off the listed CPUs. | Alone, the tick stays on. |
| [`nohz_full`](../deploy/hosts.md#kernel-command-line) | A boot option that stops nearly all timer ticks on the listed CPUs while one task runs there. | Use it with `isolcpus` (T1). |
| [`rcu_nocbs`](../deploy/hosts.md#kernel-command-line) | A boot option that moves RCU callbacks (the kernel's deferred clean-up work) off the listed CPUs. | Part of T1's boot line. Not measured alone. |
| [IRQ affinity](../deploy/hosts.md#interrupts-and-the-nic) | The CPUs an interrupt may run on. `irqaffinity` sets the boot default; `/proc/irq/<n>/smp_affinity_list` sets one interrupt's. | NIC interrupts on the loop's CPU cost the tail (T2). |
| [SMT siblings](../deploy/hosts.md#cpu-layout) (hyperthreads) | Two hardware threads that share one core. | A busy sibling, such as an `io_uring` SQPOLL thread, shares the loop's core (T10). Graviton, AWS's Arm CPU, has no SMT. |
| real-time scheduling (`SCHED_FIFO`, `SCHED_RR`) | Runs a thread ahead of all normal ones. RT throttling caps it at 0.95 s a second by default. | Its CPU's tick stays on; T7 checks the policy. No latency comparison is reported here. |
| [CPU quota (CFS quota)](../deploy/kubernetes.md#latency-checklist) | A cgroup's CPU limit: its threads may run for the quota in each period (100 ms by default). Kubernetes sets one from a container's CPU limit, `docker run --cpus` too. | A busy-spinning thread runs at the cap: when the cgroup's threads use the quota up, the kernel stops all of them until the period ends (T9). |
| throttled, `nr_throttled` | A cgroup stopped because its quota ran out. `nr_throttled` in its `cpu.stat` counts the periods it happened in. | Should not grow for a busy-spinning container. `cpu.stat.local` also counts a parent's (a pod's) quota (T9). |
| [CPU idle states (C-states), frequency](../deploy/hosts.md#c-states) | How deeply an idle CPU sleeps, and how fast it runs. | Deeper sleep saves power but wakes later. Idle depth is checked for the IRQ CPUs and a hot CPU that sleeps (T20), the frequency governor for every CPU (T25). |
| [transparent hugepages (THP)](../deploy/hosts.md#memory) | The kernel's own 2 MiB pages: `always`, or where the app asks (`madvise`). `khugepaged` builds them in the background. | `khugepaged` works in the background, under `madvise` too (on the regions that asked). Not measured with archived data (T3). |
| Aeron directory | Where Aeron, the messaging library, keeps its buffers as memory-mapped files. | On a disk filesystem, the kernel writes them back to disk (T4). |
| media driver | Aeron's process that moves messages between the network and the applications, through the Aeron directory. | A media driver should run these checks before it starts (`Component::Md`). |
| tmpfs, [hugetlbfs](../deploy/hosts.md#memory) | Filesystems held in memory. `/dev/shm` is tmpfs; hugetlbfs uses reserved 2 MiB pages. | T4 wants the Aeron directory on one: nothing is written back to disk. |
| NUMA node | A group of CPUs and the memory nearest them. Large hosts have several. | A NIC on another node makes every packet cross between nodes (T6). Not measured. |
| automatic NUMA balancing | The kernel unmaps pages to see which CPU uses them, and moves them closer. | Each unmap gives a pinned thread a page fault: a stop to map the page back (T5). Not measured. |
| kernel UDP | UDP through the kernel's network stack and sockets. *Plain*: interrupt-driven, no busy polling. | No setup. |
| interrupt-driven | Packets reach the socket through the NIC's interrupt, not busy polling. | Each packet waits for an interrupt (and any moderation delay: N1, N6). |
| [NIC receive queue](../deploy/hosts.md#interrupts-and-the-nic) | A lane the NIC puts arriving packets on. Each has its own interrupt. | After every reset, ENA puts queue *i*'s interrupt on CPU *i*, isolated CPUs included (T2). |
| [interrupt moderation](../deploy/hosts.md#interrupts-and-the-nic) (`rx-usecs`) | The NIC waits up to `rx-usecs` µs so one interrupt covers several packets. | Fewer interrupts, later packets (N1, N6). |
| adaptive RX moderation | The driver re-tunes that wait by itself, from a kernel worker. | It runs on the CPU that polls the queue: a busy-polling loop's own CPU (N1). |
| [busy polling](../deploy/hosts.md#interrupts-and-the-nic) | A socket read polls the NIC queue itself instead of sleeping until an interrupt. | Per socket with `SO_BUSY_POLL`; the global sysctls reach every socket on the host. |
| deferred interrupts (`napi_defer_hard_irqs`, `gro_flush_timeout`) | The kernel keeps the NIC's interrupts off and polls from a timer instead, so a busy poller can take the packets. | With no busy poller, packets wait for the timer (N2). |
| [RX ring](../deploy/hosts.md#interrupts-and-the-nic) | The NIC's buffer for arriving packets: how many it can hold. | Too small drops bursts (N4). |
| NIC reset | The driver restarts the NIC: a device reset, `ethtool -G` or `-L`, a NIC back from DPDK. | On ENA it undoes T2, N1 and N6: re-apply at each link-up. Checks re-run when `carrier_changes` moves. |
| ENA | AWS's virtual NIC (Elastic Network Adapter) and its Linux driver. | N1 checks its adaptive moderation, N6 its fixed delay. |
| `ethtool` | Linux's tool for NIC settings: `-C` moderation, `-G` ring sizes, `-L` queue counts. | N1, N4, N5 and N6 read the same settings over netlink (a kernel socket API), without root. |
| virtual function (VF) | A slice of the physical NIC given to a VM (SR-IOV), so traffic bypasses the hypervisor's software path. | Without it, traffic takes the hypervisor's slower software path (N3). |
| DPDK | A library that drives the NIC from user space, skipping the kernel. | Its process needs the NIC pair (T24) and its own isolated cores. |
| SQPOLL thread | An io_uring kernel thread that runs the ring's requests, so the loop makes no system calls. Pin it to a CPU of its own. | It spins, so its CPU is hot: T1 and T8 check it. |
| sysfs, `/proc` | Files under `/sys` and `/proc` where the kernel shows its settings. | Most checks only read these, so they also run on a copied tree (`Host::at`). |
| NAK | An Aeron receiver's request to resend lost data. | NAKs in bursts with kernel busy polling: check the RX ring (N4). |
| open loop | Each message is timed from when it was due, not when it was sent. | A stall counts against every message it delays. |
| `CLOCK_REALTIME` | The kernel's wall clock: UTC stamps, kernel and NIC timestamps. A time daemon disciplines it. | A pod shares the node's: fix time sync on the node (T11). |
| PTP hardware clock (PHC) | A NIC's or hypervisor's clock (`/dev/ptp0`, or ENA's `ptp_ena`) that chrony can lock `CLOCK_REALTIME` to (`refclock PHC`). | Tighter than NTP over the network; needs the device on the node (T11). |
| unbound workqueue | Kernel work not tied to one CPU (writeback, reclaim, driver work), run by `kworker/u` threads on the CPUs in `/sys/devices/virtual/workqueue/cpumask`. | On a hot CPU it pauses the loop (T13). |
| memory compaction | The kernel moves pages to make large free blocks: on demand, or in the background (`kcompactd`, `vm.compaction_proactiveness`). | A moved page faults on its next touch, locked pages too unless `vm.compact_unevictable_allowed` is 0 (T14). |
| kprobe, ftrace hook, BPF program | Code the kernel runs at a function or event: a probe's handler, a tracer, a loaded BPF program. | Runs on whichever CPU calls the function, hot ones included (T16). |
| KSM | Kernel same-page merging: `ksmd` merges identical pages of memory that asked for it. | A write to a merged page takes a copy-on-write fault (T17). |
| steal | Time the hypervisor ran something else while a vCPU had work (`/proc/stat`). | The loop stands still; the fix is outside the guest (T18). |
| swap | Disk (or compressed memory) the kernel moves idle pages to. | A swapped page's next touch is a major fault (T40). |
| page fault | The thread touched a page the kernel has not mapped: *minor* (no I/O) or *major* (waits for I/O). | Each stops the thread; a warmed, locked loop takes none (T19, `FaultWatch`). |
| clock source | The counter the kernel keeps time with (`current_clocksource`): `tsc`, `arch_sys_counter`, or `hpet`, `acpi_pm`. | Only the counter (or a hypervisor's view of it) is read without a system call (T12). |
