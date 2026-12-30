# Trust boundaries

Use `try_decode` to check the header identifiers and fixed block. Add `verify`
when you need a structural check of the full message before you read it.
`verify` alone does not compare the template or schema identifier.

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_try_vs_trusted}}
```
*(This code comes from the `sbe-feature-tour` sample crate.)*

The commands that check these tiers against the schema and against sbe-tool are in
[Does it agree with sbe-tool?](../../debugging.md#does-it-agree-with-sbe-tool).

A required number present in every version needs no further bounds check.
A newer or optional field can still require a version or block-length test.
Groups and length-prefixed fields are checked as you reach them. See the
encoder and decoder entry points in
[Trust boundary](../core-concepts/trust-boundary.md).
