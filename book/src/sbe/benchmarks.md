# Benchmarks

The maintained benchmarks compare ergo-sbe with official sbe-tool on equal
work. For the method, fairness rules, ceilings and gate, see
[`sbe/BENCHMARKS.md`](https://github.com/mimran1980/ergon/blob/main/sbe/BENCHMARKS.md).

Divide ergo-sbe's mean time by the reference generator's mean time for the
same work. Lower is better. A ratio of 1.00 means equal time. Criterion is
the timing harness. Test with link-time optimisation (LTO) on and off.
The ceiling is the limit for that pair and profile. An A/A control runs
identical code twice to measure noise. An inconclusive pass leaves the
winner unknown. Each implementation in a pair is an *arm*. Both arms must
make their results visible to the benchmark so the compiler cannot remove
the work. This is the purpose of an observation barrier.

| Question | Answer |
|---|---|
| Run it | `just bench` (SBE), `just bench-cluster` (cluster) |
| What is graded | ergon / sbe-tool, Criterion's mean, highest ratio over 5 repeats, both LTO profiles |
| Pass | Highest ratio ≤ ceiling (1.00 for most pairs) |
| Inconclusive (also passes) | Above the ceiling, but its confidence range overlaps the A/A control's noise band |
| Fail | Above the ceiling and outside the A/A band, or no A/A band measured |
| Tolerance | none (zero tolerance): no slack is added to a ceiling |
| One method used more instructions | `just check-instructions` fails above the method's [instruction ceiling](https://github.com/mimran1980/ergon/blob/main/sbe/BENCHMARKS.md#instruction-ceilings). Counts alone cannot establish speed |
| Where results go | `target/bench-runs/<run-id>/` (`just bench`); `target/criterion` and `target/bench-no-lto/criterion` (`just bench-cluster`, overwritten) |

## Where the figures are

| You want | Page |
|---|---|
| ergo-sbe against sbe-tool, per workload | [Performance at a glance](../project/performance.md#codec-cost): Criterion means, ratio ranges and gate verdicts. The run is from 2026-11-06, before the 0.1.47 encoder and decoder changes |
| Group reads and writes, including the 99.99th percentile (p99.99) and slowest sample (max) | [Short text and whole groups](benchmarks/text-and-groups.md) distinguishes batch means from single calls and compares code before and after 0.1.47 |
| Generated code before and after 0.1.48 | [What work changed](design-notes/generated-speed.md#the-last-round) and [why a different block size costs more](design-notes/generated-speed.md#checking-the-header) |
| Client sends and polls | [Cluster client](../cluster/overview.md#send-and-poll-cost) compares instructions per send, received message or empty poll |
| Header-only and partial reads | [Reading part of a message](benchmarks/partial-reads.md) has instruction counts for some identifier reads. No times are reported for the partial-read pairs |

Cite the run ID, commit, host, rustc and profile when quoting a ratio.

Build your own code with `lto = true` and `codegen-units = 1`. Generated
hot-path methods carry `#[inline]`, so a non-LTO build can inline them too.

Also compare against your own previous release: see
[Methodology](benchmarks/methodology.md).
