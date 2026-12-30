# Reading part of a message

Read the header to decide, then read only the fixed fields you need. Nothing after
them is walked.

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_partial_read}}
```
*(From `samples/sbe-feature-tour`, compiled and run in that crate's tests.)*

Stop as soon as the decision is made. A tail is a repeating group or a
length-prefixed field (var-data) after the fixed block. Neither a header
read nor `try_decode` validates the whole tail.

| Read | What it touches | What it checks |
|---|---|---|
| Header only | 8 bytes for the standard header | That the header fits |
| Fixed fields only | The field's own bytes, at a fixed offset | `try_decode`: the ids and the fixed block, once. A getter for a required number that is in every version checks nothing more. A newer field also tests the version, and an optional one at the end of the block tests the block length |
| A later var-data field or group | Earlier tails needed to locate it | Plain getters check bounds as they pass. Use a [staged walk or verification](../core-concepts/trust-boundary.md#dynamic-tails-are-checked-as-reached) to check earlier length limits too |

To read several tails, pick a [decoder lane](../feature-tour/decode-stages.md)
first: the plain getters walk again from the fixed block on every call.

## Cost

On Graviton, checking a repeated identifier in the fixed block took 29
instructions for a depth snapshot or execution report. Reading the last
trade's identifier took 43. [These counts](../design-notes/generated-speed.md#reading-only-the-id)
measure work per repeat. An identifier after variable-length entries can
require a walk through them.

For the separate comparison with the 0.1.48 decoder, see
[the header tests in both versions](../design-notes/generated-speed.md#checking-the-header).
Reading just one ID did not get measurably quicker. A longer block
took the general path after the size check failed.

Four separate pairs compare header and fixed-field reads with sbe-tool on
Car and TestMessage1. No times are reported for these pairs. To count
instructions with Callgrind on Linux, run

```sh
scripts/run-sbe-instruction-probes.sh --all-profiles --topic partial-read
```

`--all-profiles` covers builds with and without link-time optimisation.
`--topic partial-read` selects just these reads. Omit `--topic` to include
full traversals. In the fixed-field
pairs the frame is proved before counting. ergo-sbe then reads through
`wrap_unchecked`, while sbe-tool's accessors keep their slice checks
([validation class](https://github.com/mimran1980/ergon/blob/main/sbe/BENCHMARKS.md)).
