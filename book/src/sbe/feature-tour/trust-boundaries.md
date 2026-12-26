# Trust boundaries

Checked entry points validate the message header and fixed block. `verify`
walks the complete dynamic tail before bulk access:

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_try_vs_trusted}}
```
*(This code comes from the `sbe-feature-tour` sample crate.)*

The commands that check these tiers against the schema and against sbe-tool are in
[Does it agree with sbe-tool?](../../debugging.md#does-it-agree-with-sbe-tool).

The constructor is where the check happens. After it, the getters of fixed fields
check nothing more, and each group or var-data field is checked when you read it. All
three tiers, with a table for encoders and one for decoders:
[Trust boundary](../core-concepts/trust-boundary.md).
