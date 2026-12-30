# Bulk arrays

Use bulk methods for fixed-size entries with no nested groups or length-prefixed
fields (var-data). The check covers the region of bytes for the entries. It
does not validate every field value.

| Task | Method | Bounds check |
|---|---|---|
| Write entries you hold as structs | `bulk_add(&[Entry])` | One for the whole group |
| Read all remaining entries into structs | `bulk_decode_into(&mut vec)` reuses a vector. Use `bulk_decode()` to get a new one | One for the remaining entries |

On success, `bulk_decode_into` replaces the vector's contents and returns the
number of entries copied. Bulk reads require fields present in every version
and no optional fields. Costs:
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

