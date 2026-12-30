# ergon-shared-cpus benchmarks

What one Azure Cobalt VM (8 vCPUs, `isolcpus` boot line, kind on the VM) and
the EKS lane measured. Raw files: [`lab/results/`](lab/results/), one directory per run.

| run | what | files |
|---|---|---|
| 20261024234841 | **current best**: 3 bench reps and a traced rep, after the THP and fair-server fixes | [`azure-20261024234841/`](lab/results/azure-20261024234841/) |
| 20261024233129 | the first working trace (2 bench reps and a traced rep), before the fixes | [`azure-20261024233129/`](lab/results/azure-20261024233129/) |
| 20261024230400 | shared-CPU scaling, then 5 bench reps, before the fixes (its trace failed: tracefs is root-only, fixed since) | [`azure-20261024230400/`](lab/results/azure-20261024230400/) |
| 20261024212712 | the first bench, an older layout (exclusive CPUs 2-7), superseded | [`azure-20261024212712/`](lab/results/azure-20261024212712/) |

| eks-20261230-190610 | [a helper's wake-up wait and the cost of the pin](#eks-c8gxlarge-run-eks-20261230-190610), on two EKS nodes, chart and image 0.1.9 | [`eks-20261230-190610/`](lab/results/eks-20261230-190610/) |

## Setup

| item | value |
|---|---|
| VM | Azure `Standard_D8ps_v6` (8 vCPUs, Cobalt 100, Neoverse-N2, no SMT), Debian 13, kernel `6.12.113+deb13-cloud-arm64` |
| node | kind (kindest/node v1.35.1), static CPU manager, `reservedSystemCPUs: 0-2` |
| layout | CPU 0: every NIC IRQ and VMBus channel. CPU 1: `sharedCpus` (bench); 1-2 (scale). CPUs 3-7: `isolcpus=managed_irq,domain` + `nohz_full` + `rcu_nocbs`, exclusive. The spin on CPU 3 |
| node settings | `quiet.txt` of each run; the THP and fair-server lines only in 20261024234841 |
| pod | Guaranteed, `cpu: 2`, `ergon.io/shared-millicpus: 1000` |
| helper load | `stress-ng --cpu 1 --vm 1 --vm-bytes 128M` and a loopback UDP reader fed 20,000 datagrams/s, in a child process of the probe, on the shared CPU |
| probe | [`lab/gapprobe`](lab/gapprobe): every loop iteration into a histogram (exact max), every gap of 1 µs or more logged with its `CLOCK_REALTIME` end; counter `CNTVCT_EL0` at 1 GHz |
| sampler | `/proc/interrupts` and `/proc/softirqs` of the spin's CPU every 10 ms, from CPU 0 |
| trace | one more rep under ftrace filtered to CPU 3: every switch, IPI, cross-call, timer and work item, with the sender's stack, matched to the gap log (`trace-cpu3.md`) |

## Hot thread with helpers on the shared CPU (run 20261024234841)

60 s reps, plugin on. From [`report.md`](lab/results/azure-20261024234841/report.md):

| rep | p50 µs | p99.99 µs | max µs | involuntary switches | page faults | gaps ≥ 3 µs | interrupts on CPU 3 during the spin |
|---|---|---|---|---|---|---|---|
| 1 | 0.02 | 0.03 | 4.81 | 0 | 0 | 2 | 0 |
| 2 | 0.02 | 0.03 | 5.24 | 0 | 0 | 2 | 0 |
| 3 | 0.02 | 0.03 | 5.52 | 0 | 0 | 2 | 0 |
| trace | 0.02 | 0.03 | 40.60 | 1 | 0 | 6 | 1 rescheduling IPI, 2 ticks, 37 function-call IPIs (`trace-cpu3.md`) |

- Gaps ≥ 3 µs counted from `plugin-on-<n>.gaps.csv`; interrupts from
  `plugin-on-<n>.irq.tsv` within each summary's `start_ns`..`end_ns`.
- Before the fixes, same layout: max 15.14 to 22.09 µs, 1 involuntary
  switch a rep, 106 to 116 gaps ≥ 3 µs a rep (run 20261024230400,
  `report.md` and `plugin-on-<n>.gaps.csv`).
- The traced rep's max is a node event, not the steady state: see the
  next two sections.

## What reached the exclusive CPU, and the fix

| cause | evidence | fix | after (run 20261024234841) |
|---|---|---|---|
| `khugepaged` on CPU 0 called `lru_add_drain_all`, which ran `kworker/3` (`lru_add_drain_per_cpu`) for 6 µs: the rep's only involuntary switch and its 16.25 µs max | 20261024233129 `trace-cpu3.md`, "Switches away" and "Work items" | `transparent_hugepage/enabled` `never` | no `khugepaged` work on CPU 3 in the trace; 0 switches in the 3 untraced reps |
| the fair server (kernel 6.12's deadline server, `dl_task_timer` every 1.024 s on a housekeeping CPU): `enqueue_dl_entity` sent CPU 3 a nohz kick and a rescheduling IPI 56 times in 60 s, gaps 6.3 to 14.1 µs, and kept the tick on (`tick_stop dependency=SCHED` 115, `arch_timer` 61) | 20261024233129 `trace-cpu3.md`, "IPIs" and "Timers" | `/sys/kernel/debug/sched/fair_server/cpu<N>/runtime` 0 on CPUs 3-7 (`quiet.txt`: 50000000 -> 0) | 1 rescheduling IPI and 2 ticks in the traced minute, both at the node event below |
| `kick_all_cpus_sync` from the BPF JIT (`__text_poke`): `sshd-auth` installing its seccomp filter at each SSH login of the lab's own polling (6 in the minute), and `bpf_jit_free` kworkers: 18 cross-calls, gaps up to 6.2 µs | 20261024233129 `trace-cpu3.md` | one multiplexed SSH connection (`ControlMaster`) | no `sshd-auth` cross-call in the trace |
| run 20261024212712: 6 involuntary switches a rep, cause not traced (no trace then) | that run's `report.md` | the probe's log and histogram touched before it pins, helpers in a child process, the first node settings | 1 a rep, 0 page faults (run 20261024230400 `report.md`) |

## Remaining risk: node events

The traced rep of run 20261024234841 fell at 00:00:09 UTC, when systemd's
daily timers ran (`trace-cpu3.md`, `trace-1.trace.txt.gz`):

| event | path to CPU 3 | cost |
|---|---|---|
| systemd ran its generators; `systemd-gpt-auto-generator`'s block-device ioctl (`blkdev_common_ioctl` → `invalidate_bdev`) called `lru_add_drain_all` | `kworker/3` ran `lru_add_drain_per_cpu` for 20 µs | the 40.60 µs max, the rep's 1 involuntary switch |
| systemd (pid 1) loaded 12 BPF programs (`bpf_prog_load` → JIT → `kick_all_cpus_sync`), and kworkers freed old ones | 36 cross-calls | gaps up to 3.6 µs |

Anything on the node that calls `lru_add_drain_all` (block-device ioctls,
`systemctl daemon-reload` and generators, `mlock`, page migration) or
loads a BPF program (systemd units, a container start with seccomp, an
SSH login) still reaches every isolated CPU. Keep them out of trading
hours:

| source | rule |
|---|---|
| systemd daily timers | move or disable them on latency nodes (`systemctl list-timers`) |
| pod churn | no pod starts or restarts on the node during trading |
| logins | no SSH logins to the node during trading (`kubectl exec` also starts a seccomp-filtered process through runc; not traced) |

How often these fire on a production node over a day is not measured.

## The floor: below the guest kernel

Gaps the trace finds no guest event for: 5.13 and 3.48 µs in run
20261024234841, 5.87, 3.54 and 3.68 µs in run 20261024233129
(`trace-cpu3.md`, "Gaps of 3.00 µs or more"). The untraced reps' maxima,
4.81 to 5.52 µs with no interrupt counted on CPU 3, are the same kind.
That is the hypervisor (or the hardware): a 3.5 to 5.5 µs floor on this VM
that no guest setting removes.

## Shared-CPU scaling (run 20261024230400)

From [`scale.md`](lab/results/azure-20261024230400/scale.md): two shared
CPUs (`sharedCpus: 1-2`), 30 s windows, 4 helper threads a pod. Before the
THP and fair-server fixes.

| case | pods | shared CPUs given | helpers' CPU, cores | `nr_throttled` (container, pod) | spin max µs, involuntary switches |
|---|---|---|---|---|---|
| a-burst-100m | cpu 1, 100 m, busy | 1 | 0.99 (CPU 1 1.00 busy, CPU 2 0.05) | 0, 0 | 15.08, 0 |
| b-burst-1001m | cpu 1, 1,001 m, busy | 1, 2 | 1.99 | 0, 0 | 16.53, 0 |
| c-idle | cpu 1, 100 m, helpers busy 1 % | 1 | 0.04 | 0, 0 | 16.44, 0 |
| d-contention A | cpu 1, 100 m, busy | 1 | 0.33 | 0, 0 | 14.96, 0 |
| d-contention B | cpu 1, 100 m, busy | 2 | 0.99 | 0, 0 | 14.16, 0 |
| d-contention C | cpu 2, 100 m, busy | 1 | 0.66 | 0, 0 | 11.73, 0 |

- A container gets `ceil(millicpus/1000)` shared CPUs and, when busy, the
  whole of them; idle, near zero. No quota (`cpu.max` `max` on container
  and pod).
- A and C share CPU 1 and split it 0.33 : 0.66. That follows cgroup
  `cpu.weight` (container 100 vs 174, pod 39 vs 79), which comes from their
  integer `cpu` request, not their equal millicpus. B has CPU 2 alone.
- Every placement verdict passed: the spin thread on its exclusive CPU
  alone, every other thread on its pod's shared CPUs.
- Accounting ([`scale/accounting.txt`](lab/results/azure-20261024230400/scale/accounting.txt)):
  allocatable `ergon.io/shared-millicpus` 2000; a pod asking 2,100 stays
  Pending (`Insufficient ergon.io/shared-millicpus`); one asking 2,000
  schedules.

## e2e placement (run 20261024234841)

From [`e2e.txt`](lab/results/azure-20261024234841/e2e.txt): the hot pod was
admitted with `ERGON_SHARED_CPUS=1` and `ERGON_ISOLATED_CPUS=3,4`; in three
`ps -L` snapshots its spin thread (`gp-hot`) was on CPU 3, allowed 3, and
every other thread on CPU 1, allowed 1. An exec-probe hot pod was denied.

<a id="eks-c8gxlarge-run-eks-20261230-190610"></a>

## A helper's wake-up wait, and the pin (run eks-20261230-190610)

A thread that sleeps on the shared CPU normally runs 2 to 11 µs after its
timer. When other threads are busy there it can wait for their turns of the
CPU: 21.17 ms was the longest of 1,080,000 wake-ups. That is no upper bound.
A thread pins itself once, at start-up: the pin took 47.29 µs at most. Reading
the CPU variable before it took under 1 µs at p50, and 3.03 ms once on a busy
CPU. **Do not put work with a deadline of tens of milliseconds or less on a
shared CPU that other threads keep busy.**

| item | value |
|---|---|
| nodes | 2 x `c8g.xlarge` spot (4 vCPUs, Graviton4, no SMT), EKS 1.36, AL2023, kernel 6.18.65, containerd 2.3.7, runc 1.4.4 |
| layout | CPU 0: system and `sharedCpus`. CPU 1: every NIC interrupt. CPUs 2-3: `isolcpus=managed_irq,domain` + `nohz_full` + `rcu_nocbs`, THP `never`, fair server 0 |
| pod | Guaranteed `cpu: 1`, `ergon.io/shared-millicpus: 1000`, label `ergon.io/latency: hot`. The probe is a child of PID 1, so it has the hook's CPU (0) and timer slack (1 ns) |
| `gapprobe wake` | sleeps to a fixed grid, 1 ms apart, and records how late it runs. A stall of 10 ms makes about ten grid times late, and each counts, so a value is the lateness of a grid time, not always one wait for the CPU |
| `gapprobe pin` | 10,000 times: read `ERGON_ISOLATED_CPUS` and take its first CPU, then `sched_setaffinity` from CPU 0 to it, the move included |
| idle | only the node's own daemons on CPU 0 |
| node load | four `stress-ng --cpu` threads on CPU 0, in another pod that requests half a CPU |
| own helpers | `stress-ng --cpu 1 --vm 1` and a UDP reader, its sender set to 20,000 datagrams/s, in the pod itself |
| min and percentiles | the upper edges of histogram buckets. The max is exact |

### Wake-up wait on the shared CPU

µs, three 60 s repetitions pooled for each row (`pooled.txt`).

| CPU 0 | node | n | min | p50 | p99 | p99.9 | p99.99 | max | grid times 1 ms or more late | cause of the max (inferred, see below) |
|---|---|---|---|---|---|---|---|---|---|---|
| idle | a | 180,000 | 2.21 | 2.46 | 9.73 | 504 | 2,490 | 5,070 | 0.045 % | a node daemon kept the CPU: `kubelet` |
| idle | b | 180,000 | 1.84 | 2.46 | 10.62 | 508 | 2,785 | 4,170 | 0.042 % | the same: `kubelet`, `containerd` |
| node load | a | 180,000 | 3.33 | 6.40 | 7.49 | 365 | 8,520 | 9,432 | 0.090 % | one `stress-ng` thread kept the CPU |
| node load | b | 180,000 | 3.10 | 6.46 | 7.55 | 6,357 | 9,437 | 9,722 | 0.230 % | the same |
| own helpers | a | 180,000 | 2.66 | 6.53 | 1,966 | 17,039 | 19,661 | 20,640 | 1.060 % | two `stress-ng` threads, one after the other |
| own helpers | b | 180,000 | 2.91 | 6.46 | 1,999 | 16,384 | 19,661 | 21,171 | 1.060 % | the same |

- The causes come from one more repetition of 20 s for each row, under a
  kernel trace of CPU 0 ([`trace-causes.txt`](lab/results/eks-20261230-190610/trace-causes.txt)):
  what ran between the grid time and the wake-up. Its maxima were 3.22 and
  3.62 ms idle, 9.56 and 11.81 ms under node load, 19.42 and 20.36 ms with
  own helpers. The repetitions in the table were not traced, so for them the
  cause is inferred from the same sizes.
- The scheduler tick on CPU 0 is 10 ms ([`pin-trace-causes.txt`](lab/results/eks-20261230-190610/pin-trace-causes.txt)).
  In the longest waits a `stress-ng` thread ran for 9.5 to 10 ms before it gave
  way, which fits one tick for each thread.
- The timer was on time. The trace report lists the ten longest waits of each
  row; where the wait did not begin behind an earlier one, the timer fired
  within 10 µs.

### Cost of the pin and the CPU variable

µs, three times 10,000 pooled for each row. An application does both once a
thread, at start-up.

| what | CPU 0 | node | n | min | p50 | p99 | p99.99 | max | cause of the max |
|---|---|---|---|---|---|---|---|---|---|
| read `ERGON_ISOLATED_CPUS` | idle | a | 30,000 | 0.31 | 0.35 | 0.41 | 5.44 | 10.84 | unexplained: not traced, and no involuntary switch in that repetition |
| read `ERGON_ISOLATED_CPUS` | idle | b | 30,000 | 0.35 | 0.38 | 0.43 | 2.37 | 5.03 | unexplained, as above |
| read `ERGON_ISOLATED_CPUS` | own helpers | a | 30,000 | 0.38 | 0.94 | 4.61 | 18.94 | 3,031 | inferred: another process took the CPU in the middle of the read (in the trace: `runc`, a 36 µs read) |
| read `ERGON_ISOLATED_CPUS` | own helpers | b | 30,000 | 0.38 | 0.85 | 4.67 | 25.86 | 132 | inferred, as above |
| pin to the exclusive CPU | idle | a | 30,000 | 5.31 | 5.57 | 6.08 | 14.59 | 36.31 | the first pin logged in a repetition |
| pin to the exclusive CPU | idle | b | 30,000 | 5.57 | 5.82 | 6.27 | 20.48 | 38.56 | the first pin logged in a repetition |
| pin to the exclusive CPU | own helpers | a | 30,000 | 6.14 | 10.11 | 16.64 | 22.78 | 45.35 | the first pin logged in a repetition |
| pin to the exclusive CPU | own helpers | b | 30,000 | 6.34 | 10.24 | 17.92 | 34.82 | 47.29 | the first pin logged in a repetition |

- The first pin is the one an application pays. The first one logged (10 µs or
  more), within 70 µs of the start, took 25 to 47 µs in all twelve
  repetitions. Of the 120,000 pins, 40 later ones took over 20 µs, 40.00 µs at
  most.
- The traces of four such pins
  ([`pin-trace-causes.txt`](lab/results/eks-20261230-190610/pin-trace-causes.txt)) show no other
  thread in the way, and a timer interrupt in one. Cold caches would explain
  them; this run did not measure that. The longest later pins in the traces
  had the scheduler tick in the middle of the move.

### What the same run checked on EKS

86 checks, 42 on each node and 2 on the cluster
([`checks.tsv`](lab/results/eks-20261230-190610/checks.tsv)): all passed. The
list is in [RELEASE.md](RELEASE.md#next-release-019-prepared-and-not-published).

## EKS c8g.xlarge (run eks-nri-20261025-082023)

A two-node EKS run: EKS 1.36, AL2023, 2 x `c8g.xlarge`
spot (4 vCPUs, Graviton4, no SMT), kernel 6.18.54, containerd 2.3.5, this
tree's chart and image 0.1.2. Files:
[`lab/results/eks-nri-20261025-082023/`](lab/results/eks-nri-20261025-082023/).

| item | value |
|---|---|
| layout | CPU 0: system and `sharedCpus`. CPU 1: every IRQ. CPUs 2-3: `isolcpus=managed_irq,domain` + `nohz_full` + `rcu_nocbs`, THP `never`, fair server 0 (the quiet-CPU unit) |
| pod | Guaranteed `cpu: 1` (exclusive CPU 2), `ergon.io/shared-millicpus: 250` |
| placement | PID 1 `Cpus_allowed_list: 0` (the hook), container cpuset `0,2`, an exec'd shell `0,2`, `ERGON_ISOLATED_CPUS=2`, `ERGON_SHARED_CPUS=0` |

## Plugin outage timings (kind)

`test/e2e.sh` step 18, run with `E2E_OUTAGE_CYCLES=20` on 2026-11-05.
These are functional timings: kind on Docker Desktop on an Apple-silicon
Mac (linuxkit 7.0.14 arm64, 10 vCPUs), Kubernetes 1.37.0, containerd
2.3.4. The host was not quiet: its load average was 65 at the start of
step 18 and 140 at the end, from other jobs. They show how the contract
behaves, not latency.

Each cycle runs with pod A up: `cpu: 2`, 250 shared millicpus, a helper
that burns 5 ms of every 10 ms round, and `ergon-cpus --ready-addr` with
an `httpGet` readiness probe (`periodSeconds: 1`, `failureThreshold: 1`).
The cycle parks the plugin and restarts the kubelet, which shrinks the
cpuset to the exclusive CPUs. It waits for the probe to fail, holds the
outage 5 s, then brings the plugin back. The marks come from three places:
- the node reads the container's `cpuset.cpus.effective` every 20 ms
  (shrink and whole);
- the probe logs a line on each change (503 and 200);
- the helper logs each round that ends off the shared CPU, with its CPU
  time.

ms, 20 cycles, one run. At n = 20, p99 and p99.99 are the max. Raw files:
[`lab/results/kind-outage-20261105/`](lab/results/kind-outage-20261105/)
(`outage.tsv`, its `columns.tsv`, the node's cpuset traces, step 18's log).

| metric | n | min | p50 | p99 | p99.99 | max | cause of the max |
|---|---|---|---|---|---|---|---|
| detect: shrink to probe 503 | 20 | -17.6 | 186.6 | 989.8 | 989.8 | 989.8 | probe phase: the shrink came just after a probe, so it waited about one 1 s period. The negative min is the node poll's 20 ms resolution |
| harm: shrink to cpuset whole | 20 | 5893.6 | 6796.2 | 7951.9 | 7951.9 | 7951.9 | the 5 s hold the test sets, plus that cycle's slow detection (948 ms) and recovery (1149 ms) |
| recover: plugin back to cpuset whole | 20 | 560.4 | 855.3 | 1150.3 | 1150.3 | 1150.3 | plugin pod start and `Synchronize` on the loaded host; the two were not timed apart (unexplained) |
| verify: cpuset whole to probe 200 | 20 | 1.4 | 553.1 | 981.1 | 981.1 | 981.1 | probe phase, as for detect |
| helper back: cpuset whole to last helper round off S | 20 | -35.2 | -22.1 | -2.9 | -2.9 | -2.9 | always negative: the helper was back on the shared CPU before the node poll saw the whole cpuset, so no lag shows at this resolution |
| helper CPU time on exclusive CPUs | 20 | 1817.5 | 2102.4 | 2453.7 | 2453.7 | 2453.7 | the longest outage (7777 ms); the helper's CPU time is 31 % of each outage in every cycle (30.6 to 31.7 %) |
| helper rounds off S (count) | 20 | 362 | 420 | 486 | 486 | 486 | the longest outage |

In all 20 cycles, the probe reported verified only after the node saw the
whole cpuset, and the helper ran on an exclusive CPU (the harm is real and
lasts as long as the outage). Detection and verification are bounded by
the probe period. Interference grows with the outage, and only the plugin's
return ends it: readiness reports the problem, it does not fix it.

### Second run, quieter host

The same step 18 and 20 cycles, run again later the same day on the same
cluster setup (kind on Docker Desktop, 10 vCPUs, kernel 7.0.14, a fresh
cluster) after the merge of the outage work. The host load average was 9.9
at the start of step 18 and 4.6 at the end (65 and 140 in the first run);
the Mac was still running other jobs, so this is quieter, not quiet. The
first run's table above is unchanged. Raw files:
[`lab/results/kind-outage-20261105-run2/`](lab/results/kind-outage-20261105-run2/).

ms, 20 cycles, one run. At n = 20, p99 and p99.99 are the max.

| metric | n | min | p50 | p99 | p99.99 | max | cause of the max |
|---|---|---|---|---|---|---|---|
| detect: shrink to probe 503 | 20 | 107.4 | 186.3 | 983.7 | 983.7 | 983.7 | cycle 2: the shrink came just after a probe, so it waited about one 1 s period |
| harm: shrink to cpuset whole | 20 | 5761.4 | 5876.8 | 7094.3 | 7094.3 | 7094.3 | cycle 2: the 5 s hold, plus its slow detection (984 ms) and recovery (627 ms); the remaining 483 ms (the wait for the NotReady status before the hold starts) is unexplained |
| recover: plugin back to cpuset whole | 20 | 508.1 | 532.7 | 678.7 | 678.7 | 678.7 | cycle 6: plugin pod start and `Synchronize`, not timed apart (unexplained) |
| verify: cpuset whole to probe 200 | 20 | 10.4 | 72.2 | 898.4 | 898.4 | 898.4 | cycle 2: probe phase, as for detect |
| helper back: cpuset whole to last helper round off S | 20 | -36.5 | -18.1 | -8.2 | -8.2 | -8.2 | always negative: the helper was back on the shared CPU before the node poll saw the whole cpuset; no lag shows at the poll's 20 ms resolution |
| helper CPU time on exclusive CPUs | 20 | 1771.3 | 1815.7 | 2227.2 | 2227.2 | 2227.2 | cycle 2, the longest outage (7094 ms); the helper's CPU time is 30.6 to 31.6 % of each outage |
| helper rounds off S (count) | 20 | 354 | 363 | 445 | 445 | 445 | cycle 2, the longest outage |

As in the first run, the probe reported verified only after the node saw the
whole cpuset in all 20 cycles, and the helper ran on an exclusive CPU in all
20. The quieter host shortened recovery (p50 533 ms against 855 ms) and the
tail of verification; detection is bounded by the probe period in both.

## Not measured

- After a plugin outage, the API `Ready` condition and the Endpoints
  removal. The kubelet's status sync comes after the probe result timed
  above. Plugin pod start and `Synchronize` were also not timed apart.

- The timer slack's effect on a helper's wake-up wait.
- The scale step with the THP and fair-server fixes (its spin maxima above
  are from before them).
- Another VM size, x86, bare metal. The hot-thread spin probe on EKS.
- How often node events (above) occur on a production node.
