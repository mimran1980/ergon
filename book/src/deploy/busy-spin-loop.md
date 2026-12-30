# Busy-spin loop

One thread, pinned to one CPU, never sleeps. Each turn it polls every
source once, does the application's work, and fires due timers. Everything
that can block or take long runs on another thread.

## The turn

Read down for one pass. A burst limits packets and `FRAGMENT_LIMIT` limits
pieces of Aeron messages per poll. `offer` tries to send without waiting. The
time-stamp counter (TSC) supplies the time for timers. These are work limits,
with no fixed time per turn.

| step | call | bounded by |
|---|---|---|
| 1. network I/O | your socket or kernel-bypass poll: receive, run the handlers, flush sends | the backend's read burst |
| 2. Aeron in | `subscription.poll_fragments(handler, FRAGMENT_LIMIT)` | `FRAGMENT_LIMIT` |
| 3. Aeron out | `publication.offer` of what the handlers queued | stops at the first retryable error; the rest waits for the next turn |
| 4. timers | one TSC read (`quanta`) and a compare | the timer's own work |

The application is one struct the loop hands every event to. The loop owns
the sources, the clock and the timers; the struct owns the state.

<div class="ergon-anim" data-anim="busy-spin-turn" data-title="One turn of the busy-spin loop"></div>

*Animation, in words:* two turns of the ring, with illustrative counts. Turn
1: network I/O reads two packets (at most the read burst), the handlers run
and queue `m1`. Aeron in has five fragments waiting but `FRAGMENT_LIMIT` is
3, so it reads three and the other two stay in the image; the handler queues
`m2` and `m3`. Aeron out commits `m1`, then `m2` gets `BackPressured`, a
retryable error, so the loop stops offering and keeps `m2` and `m3`. Timers
read the TSC once and compare: nothing is due ([clocks](clocks.md)). Turn 2: the socket has
nothing, so the read returns at once; Aeron in reads the two leftover
fragments; Aeron out commits `m2` then `m3`, in queue order; a timer is due
and its work runs. Never in the loop: allocation (reserved before it),
blocking calls, connects and TLS handshakes (a helper thread), and host
checks (the housekeeping thread), those threads on a CPU other than the
loop's. Carrying work over lets the loop poll other sources while a send
waits. The loop uses a whole CPU even when idle. In a single-CPU pod the
helpers compete for that CPU.

**What was timed.** On one Azure Cobalt VM, a [spin probe](shared-cpus.md)
read a counter on an isolated CPU with helpers elsewhere. In three untraced
60 s runs, gaps between reads had a median of 0.02 µs and a p99.99 of
0.03 µs. The maxima ranged from 4.81 to 5.52 µs. No guest interrupt or
involuntary switch explained them. These gaps give no time bound for the
four steps in the animation.

## Never inside the loop

If a call can wait, move it before the first turn or to a helper. DNS looks up
hosts and TLS sets up a secure connection. An asynchronous poll does only the
work ready now. The vDSO lets a process read kernel time from user space.

| never | why | instead |
|---|---|---|
| a blocking call: file or socket I/O outside the poll, DNS, `sleep`, a lock, a channel `recv` | the thread stops until it returns | before the loop, or on the housekeeping thread |
| a connect or TLS handshake | waits on the peer and costs CPU each time | a helper thread that dials and hands the connected socket over |
| `AeronCluster::connect` | waits for the cluster, up to `message_timeout` | `connect_async`, as [`connect`](https://docs.rs/ergo-aeron-cluster/latest/ergo_aeron_cluster/struct.AeronCluster.html#method.connect) explains |
| `poll_blocking`, or `add_*` with a timeout | busy-waits for the media driver | before the loop; in it, the async poller's `poll()` once a turn |
| allocation | the allocator can lock and fault | reserve before the loop (`VecDeque::with_capacity`) |
| logging that formats and writes | a write blocks when stdout is full | a bounded non-blocking queue to a logging thread |
| host checks, `ThrottleWatch`, `FaultWatch`, `ClockWatch` | each reads a file or asks the kernel | the housekeeping thread |
| `Instant::now()` or `SystemTime::now()` for durations | a vDSO call each | `quanta::Clock` (the TSC), calibrated before the loop ([clocks](clocks.md)); for a cluster session, `keep_alive_if_due_at` with that clock |
| creating a thread | it inherits the loop's CPU mask: it would run on the loop's CPU | before the loop pins itself |
| waiting for a retryable Aeron error to clear | stalls every other source | keep the message, retry next turn |

## Start-up order

A new thread inherits its creator's CPU mask. So the loop thread moves to
the helper CPU first, creates every other thread there (housekeeping, the
Aeron client conductor, logging), and only then pins itself to its own CPU.

The pod's `cpu` request counts logical CPUs. With simultaneous multithreading
(SMT), siblings share a core. Use the last layout only when the plugin grants
shared CPUs. Otherwise keep both roles inside the pod's own CPU set.

| pod | the loop | the helpers (housekeeping, `aeron-client`, logging) |
|---|---|---|
| `cpu: 1` | the only CPU | the same CPU: give production pods 2 |
| x86 with SMT, `cpu: 2` assigned as one whole core | one hyperthread | its sibling |
| Graviton, `cpu: 2` | one core | the other core |
| exclusive CPUs plus the node's shared CPUs | the exclusive CPU (`ERGON_ISOLATED_CPUS`) | the shared CPUs, where the process starts ([shared CPUs](shared-cpus.md)) |

## Housekeeping

The checks that must run again while the loop runs, every few seconds, on
a thread off the loop's CPU. Each reads what it opened before the loop:

The T numbers are [ergon-tune check ids](../tune/overview.md). A watch detects
changes after start-up. Throttling means the CPU budget ran out. A page fault
means the kernel had to resolve a memory access.

| watch | finds | fix |
|---|---|---|
| `ThrottleWatch` (T9) | the container's CPU quota stopped it | a Guaranteed pod, whole CPUs, the static CPU manager ([checklist](kubernetes.md#latency-checklist)) |
| `FaultWatch` (T19) | the loop took a page fault | `mlockall` and write every buffer once before the loop |
| `ClockWatch` (T11, T12) | time sync or the kernel's clock source changed | time sync on the node ([clocks](clocks.md)) |

- Open the `FaultWatch` for the loop's thread before the loop starts.
- A loop that has not warmed up faults on its first turns: expect T19
  warnings for them.
- The other checks run once, before the loop
  ([where the checks run](../tune/overview.md#where-the-checks-run)).

The Aeron calls one by one: [ergo-aeron](https://docs.rs/ergo-aeron).
