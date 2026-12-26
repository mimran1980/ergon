# Method chaining

An encode is one expression, from `wrap_and_apply_header` through `fixed(..)`
and each group and text to `encoded_length_with_header()`. Bind only the length:

```rust,no_run
{{#include ../../../examples/heartbeat-encode.rs:staged_chaining}}
```

Each call returns the next stage, or a `Result` of it, so `?` keeps the chain
going. Do not bind the stages:

```rust,ignore
// Avoid: a `let` and an `unwrap` for every step.
let enc = CarEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fields);
let enc = enc.fuel_figures(2, |g| { ... }).unwrap();
let enc = enc.performance_figures(0, |_| Ok(())).unwrap();
let enc = enc.manufacturer_as_str("Honda").unwrap();
let len = enc.encoded_length_with_header(); // does not compile: two tails are missing
```

The same message as one chain, with nested groups and text:
[Wire order via named stages](../core-concepts/wire-order-stages.md).

## Decoding

A *tail* is a group or a var-data field: what follows the fixed block. A
sequential decode reads each tail once, in wire order. `decoder.ordered()` does it
with one callback per tail:

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_car_ordered_lane}}
```

| Callback | Receives |
|---|---|
| `fixed` | a view of the fixed fields only |
| a group's | the entry and its `EntryInfo` (index and count) |
| a var-data field's | bytes, or text checked in the schema's encoding |

Each returns `Result<_, DecodeError>`. Bytes and text borrow the wire buffer, so
you can keep them. The chain ends on `encoded_length_with_header()` or
`as_bytes_with_header()`, as an encode does. For a group inside a group, call
`ordered()` on the entry and return its result
([L3 sample](../../samples/l3-book.md#ordered-one-spelling-all-the-way-down)).

The staged calls underneath, `into_*` and `skip_*`, also let you skip a tail or
stop early:

| Group entries | `into_<group>` gives you | Why |
|---|---|---|
| Carry their own groups or var-data | a visit closure, returning the entry's completion | no stride: the completion *is* where the next entry starts |
| Fixed-stride (no tails of their own) | an iterator, `for e in &mut iter` | the next entry is `offset + block length`, so nothing has to be measured |

Var-data `into_<name>()` returns `(payload, next)`, and so does
`into_<name>_as_str()` for a text field, after checking the text.

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_car_decode_stages}}
```

`fuelFigures` and `performanceFigures` entries carry tails, so they take closures.
`acceleration` entries have a fixed size, so it is an iterator.

Var-data fields in a row chain through the `next` stage of each tuple:

```rust,no_run
{{#include ../../../examples/car-decode-closures.rs:var_data_tuples}}
```

A plain getter called before the walk, such as the count of a later group, adds a
scan of the tails before it
([Asking before walking](../feature-tour/decode-stages.md#asking-before-walking)).
Which way to choose: [Decoder lanes](../feature-tour/decode-stages.md).
