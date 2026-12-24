# Stalls on isolated CPUs

An isolated CPU can still take a scheduler interrupt, run kernel work or
lose time to the host. Start with `ergon-tune --all`. To inspect a read-only
node tree and focus on the loop on CPU 3, run `ergon-tune --root /host --hot 3 --all`.

T13 and T34 use the node's `/sys/devices/system/cpu/isolated` list plus
isolated cgroup partitions visible in `/sys/fs/cgroup/cpuset.cpus.isolated`.
The latter is optional and often absent from a container. T18 and T36 use
the hot CPUs, which default to the isolated list. T35 applies to the node.

## Work the node can move

| Check | What triggers it | What the node operator can do |
|---|---|---|
| T34, fair server | A positive runtime in `/sys/kernel/debug/sched/fair_server/cpu<N>/runtime` (nanoseconds). The deadline server can send a reschedule interrupt to an isolated CPU and keep its tick running. Zero passes. | **Only on CPUs without real-time work**, set runtime to zero after debugfs mounts on each boot. For CPU 3, use `echo 0 > /sys/kernel/debug/sched/fair_server/cpu3/runtime`. Keep the server enabled where real-time threads such as `SCHED_FIFO` can starve ordinary tasks. |
| T35, VM statistics | `/proc/sys/vm/stat_interval` below 120 seconds. Updates can run on CPUs whose counters changed; [Linux 6.5 and later](https://github.com/torvalds/linux/blob/v6.5/mm/vmstat.c) do not start them on isolated CPUs. | If older statistics are acceptable, use `sysctl -w vm.stat_interval=120`. The check treats the [node tuning value](https://github.com/mimran1980/ergon/blob/main/k8s/nri-shared-cpus/lab/lib.sh) as a minimum. Linux [defaults to one second](https://docs.kernel.org/admin-guide/sysctl/vm.html#stat-interval). |
| T13, unbound workqueues | Any bit in `/sys/devices/virtual/workqueue/cpumask` overlaps an isolated or hot CPU. A disjoint mask passes, and so does a hot set whose roles never busy-spin: it has no loop to protect. | Restrict the mask to online housekeeping CPUs. For example, if only CPUs 0 and 1 do housekeeping, use `echo 3 > /sys/devices/virtual/workqueue/cpumask`. The mask is hexadecimal, with the lowest 32 CPUs in the rightmost word. |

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

## Reading the result in a pod

Read-only mounts suffice. Leave the pod unprivileged and run the checks on
the node if it hides a required file. Missing, unreadable or malformed
inputs yield `UNKNOWN`. T34 reports each CPU independently. T36 also
reports unknown for active tracing, a different tracer, a tainted trace,
a dump over 4 MiB or a CPU with no summary. A missing trace leaves T18 usable.

T13 warns on overlap and can stop a `--require` start. T18 and T34–T36
are informational. Unknown results for these node checks remain visible
and allow startup. The CLI still refuses `--require` with no hot CPUs.
