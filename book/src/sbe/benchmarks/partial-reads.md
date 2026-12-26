# Reading part of a message

Read the header to decide, then read only the fixed fields you need. Nothing after
them is walked.

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_partial_read}}
```
*(From `samples/sbe-feature-tour`, compiled and run in that crate's tests.)*

| Read | What it touches | What it checks |
|---|---|---|
| Header only | 8 bytes for the standard header | That the header fits |
| Fixed fields only | The field's own bytes, at a fixed offset | `try_decode`: the ids and the fixed block, once. A getter for a required number that is in every version checks nothing more. A newer field also tests the version, and an optional one at the end of the block tests the block length |
| A var-data or group further on | Every tail before it | Each tail as it is passed |

To read several tails, pick a [decoder lane](../feature-tour/decode-stages.md)
first: the plain getters walk again from the fixed block on every call.

## Cost

Reading one id to drop a repeated message takes about 30 instructions, whatever the
message's length: [the counts](../design-notes/generated-speed.md#reading-only-the-id).

These reads have no times yet. Four pairs compare them with sbe-tool, on the Car
and TestMessage1 messages. The Callgrind runner counts their instructions on Linux:

```sh
scripts/run-sbe-instruction-probes.sh --all-profiles --topic partial-read
```

Leave out `--topic` to count the full traversals beside them. In the fixed-field
pairs the frame is proved before timing. ergo-sbe then reads through
`wrap_unchecked`, while sbe-tool's accessors keep their slice checks
([validation class](https://github.com/mimran1980/ergon/blob/main/sbe/BENCHMARKS.md)).
