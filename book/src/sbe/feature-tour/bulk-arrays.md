# Bulk arrays

For a group whose entries have a fixed size (no var-data, no nested groups):

| You want to | Call | Checks |
|---|---|---|
| Write entries you hold as structs | `bulk_add(&[Entry])` | One for the whole group |
| Read every entry as a struct | `bulk_decode_into(&mut vec)`, which reuses the `Vec` | One for the whole group |

`bulk_decode_into` clears the `Vec` first and returns the number of entries. It is
generated only when every field is required and in every version of the schema. Costs:
[Short text and whole groups](../benchmarks/text-and-groups.md). From an iterator
instead of a slice: [`<group>_from`](iterator-groups.md).

Car `fuelFigures` has var-data (`usageDescription`), so it is not eligible.
The nested `acceleration` group is eligible: each row is `mph` + `seconds` only:

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_bulk_add}}
```
*(From `samples/sbe-feature-tour`, compiled and run in that crate's tests.)*

`bids` / `asks` on the l3-book schema have a nested `orders` group, so those
outer groups are not eligible either. Only a leaf group whose entries are
a pure fixed block gets `bulk_add`.

Constants and `MetaAttribute` expose schema metadata on every generated type
(`HeartbeatDecoder::sequence_meta_attribute(MetaAttribute::Presence)` and
friends). See the generated module after `cargo build` of the feature-tour
sample.
