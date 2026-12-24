# Benchmarks

The maintained benchmarks compare ergo-sbe with official sbe-tool on equal
work. For the method, fairness rules, ceilings and gate, see
[`sbe/BENCHMARKS.md`](https://github.com/mimran1980/ergon/blob/main/sbe/BENCHMARKS.md).

| Question | Answer |
|---|---|
| Run it | `just bench` (SBE), `just bench-cluster` (cluster) |
| What is graded | ergon / sbe-tool, Criterion's mean, highest ratio over 5 repeats, both LTO profiles |
| Pass | Highest ratio ≤ ceiling (1.00 for most pairs) |
| Inconclusive (also passes) | Above the ceiling, but its confidence range overlaps the A/A control's noise band |
| Fail | Above the ceiling and outside the A/A band, or no A/A band measured |
| Tolerance | none (zero tolerance): no slack is added to a ceiling |
| One method got slower | `just check-instructions` fails when a generated hot method executes more instructions than its [ceiling](https://github.com/mimran1980/ergon/blob/main/sbe/BENCHMARKS.md#instruction-ceilings) |
| Where results go | `target/bench-runs/<run-id>/` (`just bench`); `target/criterion` and `target/bench-no-lto/criterion` (`just bench-cluster`, overwritten) |

## Where the figures are

| You want | Page |
|---|---|
| ergo-sbe against sbe-tool, per workload | [Performance at a glance](../project/performance.md#codec-cost): Criterion means, ratio ranges and gate verdicts. The run is from 2026-11-06, before the 0.1.47 encoder and decoder changes |
| Each way to read or write a group, with p99.99 and max | [Short text and whole groups](benchmarks/text-and-groups.md), including single timed calls |
| Before and after 0.1.47 | [What changed](whats-new.md#faster-with-nothing-to-change) |
| Header-only and partial reads | [Reading part of a message](benchmarks/partial-reads.md): not measured yet |

Cite the run ID, commit, host, rustc and profile when quoting a ratio.

Build your own code with `lto = true` and `codegen-units = 1`. Generated
hot-path methods carry `#[inline]`, so a non-LTO build can inline them too.

Also compare against your own previous release: see
[Methodology](benchmarks/methodology.md).
