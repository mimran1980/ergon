# Stalls on isolated CPUs

An isolated CPU can still take a scheduler interrupt, run kernel work or
lose time to the host. Start with `ergon-tune --all`. To inspect a read-only
node tree and focus on the loop on CPU 3, run `ergon-tune --root /host --hot 3 --all`.

T13 and T34 use the node's `/sys/devices/system/cpu/isolated` list plus
isolated cgroup partitions visible in `/sys/fs/cgroup/cpuset.cpus.isolated`.
The latter is optional and often absent from a container. T18 and T36 use
the hot CPUs, which default to the isolated list. T35 and T41 apply to the node.

## Work the node can move

| Host check id and possible source of work | Setting that triggers the finding | Node change and its trade-off |
|---|---|---|
| T34, fair server | A positive runtime in `/sys/kernel/debug/sched/fair_server/cpu<N>/runtime` (nanoseconds). The deadline server can send a reschedule interrupt to an isolated CPU and keep its tick running. Zero passes. | **Only on CPUs without real-time work**, set runtime to zero after debugfs mounts on each boot. For CPU 3, use `echo 0 > /sys/kernel/debug/sched/fair_server/cpu3/runtime`. Keep the server enabled where real-time threads such as `SCHED_FIFO` can starve ordinary tasks. |
| T35, VM statistics | `/proc/sys/vm/stat_interval` below 120 seconds. Updates can run on CPUs whose counters changed; [Linux 6.5 and later](https://github.com/torvalds/linux/blob/v6.5/mm/vmstat.c) do not start them on isolated CPUs. | If older statistics are acceptable, use `sysctl -w vm.stat_interval=120`. The check treats the [node tuning value](https://github.com/mimran1980/ergon/blob/main/k8s/nri-shared-cpus/lab/lib.sh) as a minimum. Linux [defaults to one second](https://docs.kernel.org/admin-guide/sysctl/vm.html#stat-interval). |
| T13, unbound workqueues | Any bit in `/sys/devices/virtual/workqueue/cpumask` overlaps an isolated or hot CPU. A disjoint mask passes, and so does a hot set whose roles never busy-spin: it has no loop to protect. | Restrict the mask to online housekeeping CPUs. For example, if only CPUs 0 and 1 do housekeeping, use `echo 3 > /sys/devices/virtual/workqueue/cpumask`. The mask is hexadecimal, with the lowest 32 CPUs in the rightmost word. |
| T41, machine-check polling (x86) | `/sys/devices/system/machinecheck/machinecheck<N>/check_interval` above 0 with `ignore_ce` 0. [The kernel](https://github.com/torvalds/linux/blob/v6.12/arch/x86/kernel/cpu/mce/core.c) polls from a timer pinned to each CPU, isolated or not (not measured here). | Write `0` to any one CPU's `check_interval`: it turns periodic polling off on every CPU until the next boot. Corrected errors that only polling finds are then no longer logged. Where CMCI is already enabled (the hardware has it and the boot line has no `mce=no_cmci`), its interrupts still report corrected errors, and a storm of them (CMCI storm) can still start the timer. Booting with `mce=ignore_ce` turns polling and CMCI off. |

The [node trace](https://github.com/mimran1980/ergon/blob/main/k8s/nri-shared-cpus/BENCHMARKS.md#what-reached-the-exclusive-cpu-and-the-fix)
shows how the fair server interrupted a loop. A positive budget alone
cannot tell you how often that happened on your node. Kernels before 6.12
have no fair server, and T34 reports `UNKNOWN` there.

## Time lost below the guest

**T18** reads the eighth counter of each hot `cpuN` row in `/proc/stat`.
Any positive steal count is evidence of host-side time lost since boot.
Compare two `cpu_steal` readings for the interval of interest. Zero passes
the counter check even on a hypervisor that never reports steal. Short
gaps can also fall below the counter's resolution.

**T38** (`--steal-probe 60`) spins on every hot CPU and reads the same counter
before and after. It warns when time is being lost now. T18 only reports the
total since boot, as information.

Steal can come in lumps of tens of milliseconds, far apart, so a one-second
probe can easily see none. Give it a minute or more, and even then a clean
result is not proof.

**T36** reads an existing [Linux osnoise capture](https://docs.kernel.org/trace/osnoise-tracer.html).
For a captured tree, keep `/sys/kernel/tracing/tracing_on` (value `0`) and
`/sys/kernel/tracing/trace` from the same stopped session. Keep the
`# tracer: osnoise` header and the standard per-CPU summary rows. Use
the tracer's sampling workload in a maintenance window on the node.
It occupies the sampled CPUs. The check never starts or stops tracing.

The HW column counts gaps at or above the tracer's threshold with no recorded
guest interference. T36 adds those counts per hot CPU. Zero passes for
the captured windows only. A positive count suggests a host-side stall,
even when another sample in that window had a guest interrupt. The
window's maximum covers **all** causes. It cannot tell you the length
of a particular HW gap or distinguish the hypervisor from hardware.
For [gaps below the guest kernel](https://github.com/mimran1980/ergon/blob/main/k8s/nri-shared-cpus/BENCHMARKS.md#the-floor-below-the-guest-kernel)
and for steal, there is no guest setting to fix them. Ask the host operator
to compare dedicated physical CPUs or move the workload to another host. On
bare metal a HW gap points at firmware interrupts (SMIs) or power
management: check the firmware settings, and confirm with the kernel's
[`hwlat` tracer](https://docs.kernel.org/trace/hwlat_detector.html).

## A stop that repeats

**T37** (`--shared-stops`) spins on two hot CPUs for one second. It compares
pauses over 1 µs that overlap on both. Fewer than ten shared pauses are too
few to judge. Otherwise they must be a majority on each CPU or the result is
unknown. Steady spacing suggests a timer. It does not identify the timer.

With interrupt counts, `N` is the number of shared pauses beyond what the
lower count can explain. T1 checks isolation. `nohz_full` suppresses timer ticks.

| What T37 says | Whose stop | What to do |
|---|---|---|
| enough interrupts to be the stops, or all but fewer than ten | perhaps this kernel's tick, `CONFIG_HZ` times a second | T1: `nohz_full` on the hot CPUs, then probe again |
| "at least N of the stops are not the kernel's own work" | for those N, something below the kernel: the hypervisor, firmware or hardware | nothing in the guest removes them, `nohz_full` included. Compare on bare metal of the same family, or accept them |
| the same, "the others may be the guest's own interrupts" | the remaining stops could be guest work | as above for the N; T1 for the others, then probe again |

> **What this test is:** a program spins on one CPU of a virtual machine (the guest) and
> counts the times it was stopped for 2.5 µs or longer. The CPU's cycle counter, read in the
> guest, runs only while the guest does. So a stop that used many cycles was the guest's own
> work, and one that used very few came from below it. Fewer stops are better.
>
> **What each row is:** *Ticking* is a CPU that still takes the kernel's timer interrupt. Its
> 5 seconds are split into two rows, one for each kind of stop. *Isolated* is a CPU kept free
> of other programs and of that interrupt, watched for 20 seconds.
>
> **What the columns are:** the number of stops, the same per second, and the cycles the guest
> used in a typical stop (p50 is the median). Compare rates for unequal durations.

**Measured on AWS Graviton3** (`c7g.4xlarge`, Linux 7.0, `CONFIG_HZ=1000`),
22 December 2026:

| CPU | Stops of 2.5 µs and over | Stops per second | Guest cycles spent in one, p50 | Interpretation |
|---|--:|--:|--:|---|
| Ticking (no `nohz_full`), 5 s | 4,893 | 979 | 3,758 | the guest's own tick, once a millisecond |
| Ticking, same 5 s | 447 | 89 | 36 | not the guest: it hardly ran |
| Isolated, `nohz_full`, 20 s | 1,685 | 84 | 36 | the same, and the guest's tick is gone |

- **The 4 ms is spacing between stops.** On this Graviton3 guest the 1 ms
  guest tick accounted for the high-cycle group. With `nohz_full`, the
  low-cycle stops remained at 84 per second for the 2.5 µs threshold.
- **Separate T37 probe.** At the lower threshold of over 1 µs, the isolated
  CPUs showed 250 stops a second with one interrupt on each CPU.
- **Inferred.** A 250 Hz host tick would fit that spacing. The guest cannot
  inspect the AWS host to confirm it.

> **What this test is:** the T37 check, run in a guest whose host is known to tick 1,000 times
> a second while the guest ticks 250 times. T37 spins on two CPUs for one second, notes every
> gap over 1 µs, and counts the gaps in which both CPUs stood still together. The two rates
> differ here, so the count shows which of the two the stops follow.
>
> **What each row is:** the guest with its CPUs kept free of other programs and of its own tick
> (`isolcpus` and `nohz_full`), or with neither setting.
>
> **What the columns are:** the number of shared stops, one figure for each of three boots; the
> usual time between two of them; and the interrupts that the CPU with fewer took in that
> second, which is the most the guest itself can explain.

**Code:** the loop that runs on each of the two CPUs:

```rust,ignore
{{#include ../../../tune/src/stops.rs:watch_loop}}
```
*(From [`tune/src/stops.rs`](https://github.com/mimran1980/ergon/blob/main/tune/src/stops.rs).)*

**Checked on a host we can read,** 25 December 2026: a KVM guest with
`CONFIG_HZ=250` on a machine that ticks 1,000 times a second, three boots
each. The host was busy, so read the counts and not the lengths:

KVM runs a guest operating system on a Linux host. `CONFIG_HZ` gives timer ticks
per second. Read each comma-separated count as one boot. Fewer stops are better.
Spacing in milliseconds (ms) measures how often stops repeat, not how long they
last.

| Guest | Shared stops in 1 s, T37 | Spacing | Interrupts on the quieter CPU |
|---|--:|--:|--:|
| `isolcpus` and `nohz_full` | 1,002, 1,019, 1,027 | 1.0 ms | 2 to 4 |
| neither | 953, 1,006, 1,724 | 1.0 ms, and none established for the last | 249 to 258 |

With isolation, the KVM guest saw 1,002, 1,019 and 1,027 shared stops in one
second. Their 1.0 ms spacing fits the host's 1,000 ticks per second. The quieter
CPU took only 2 to 4 interrupts. Guest isolation alone did not remove the stops.
Without isolation the last boot had 1,724 stops and no clear spacing. The test
cannot assign every stop to a timer or confirm the cause on AWS.

## Reading the result in a pod

Read-only mounts suffice. Leave the pod unprivileged and run the checks on
the node if it hides a required file. Missing, unreadable or malformed
inputs yield `UNKNOWN`. T34 reports each CPU independently. T36 also
reports unknown for active tracing, a different tracer, a tainted trace,
a dump over 4 MiB or a CPU with no summary. A missing trace leaves T18 usable.

T13 and T38 warn and can stop a `--require` start. T18 and T34–T37
are informational. Unknown results for these node checks remain visible
and allow startup. The CLI still refuses `--require` with no hot CPUs.
