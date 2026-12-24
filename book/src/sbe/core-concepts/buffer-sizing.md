# Buffer Sizing

This page is the only copy of the sizing rule table. The
[samples guide](../../samples/buffer-sizing.md) links here.

Aeron `try_claim` (and similar slots) needs the encoded size before you
write. Guessing with `vec![0u8; 4096]` and copying later defeats that model.

Describe the shape (group counts, nested groups, var-data lengths) and get an
**exact** size from the generated API:

| Message shape | Generated sizing | Prefer |
|---------------|------------------|--------|
| Fixed only | `{Msg}Encoder::compute_length_with_header()` (const) | stack / claim of that length |
| Var-data, and groups of fixed-size entries | `{Msg}Encoder::try_compute_length_with_header(counts.., byte_lens..)` | `len` then encode into a claim/slot of `len` |
| A group whose entries have nested groups or var-data | `{Msg}EncodedLength` staged builder, from `{Msg}Encoder::compute_length()` | `len` then encode into a claim/slot of `len` |

The direct form takes one entry count per group, then one byte length per
var-data field, in schema order.

`MAX_ENCODED_LENGTH` counts one entry block per top-level group, and each
message var-data field at the `maxValue` of its length member (its type's maximum
when the schema declares none). It leaves out groups and var-data inside an
entry, so it is an upper bound only for a message with no groups. It is not
generated above 64 KiB. After writing, assert that the computed length equals the
encoded length.

```mermaid
flowchart LR
    S["shape: group counts and var lengths"] --> L["exact encoded length"]
    L --> C["try_claim of that many bytes"]
    C --> E["encode into the claim"]
```

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_car_size_and_encode}}
```
*(From `sbe-feature-tour`: EncodedLength + exact buffer encode, tested in CI.)*

Nested books:
[`book_encoded_length`](https://github.com/mimran1980/ergon/blob/main/samples/l3-book/src/lib.rs).
API matrix:
[`encoded_length_api_test`](https://github.com/mimran1980/ergon/blob/main/sbe/tests/encoded_length_api_test.rs).
