# Encode and decode

There are two styles:

`fixed()` takes a struct that fills every field at once; a missing field is a compile error:

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_fixed_heartbeat}}
```
*(This code comes from the `sbe-feature-tour` sample crate.)*

`{Msg}FixedFields` has no `Default`. Every required scalar must appear in
the struct literal (optional fields use `Option` only when schema
`presence="optional"`). That is intentional: zero-filling required IDs hides
bugs. For large messages, build the literal next to the encode call in wire
order.

On a fixed-only message (no groups or var-data), `as_bytes_with_header`,
`as_body_bytes`, `encoded_length*`, and `into_remaining_mut` exist only after
`fixed(&FixedFields)`. Calling them on the value returned by `wrap*` is a type
error, which stops a reused buffer from publishing leftover body bytes
or packing the next message over a stale body.

**Individual setters** stay on the unfixed encoder after `wrap*` and also on
`raw_fixed()` (body-relative offsets). Prefer `fixed(&FixedFields)` when you
have every field; use `raw_fixed()` when you want a dedicated writer:

```rust,no_run
{{#include ../../../examples/heartbeat-encode.rs:raw_fixed}}
```
*(From `book/examples/heartbeat-encode.rs`, compiled against the feature-tour codec.)*

`raw_fixed()` writes into the buffer you already sized. It does not mark
the message complete: omitted required setters leave stale bytes, and
`as_bytes_with_header` / `encoded_length*` / `into_remaining_mut` stay locked.
It takes the encoder with it, so there is no `fixed()` to call afterwards: set
every required field and slice `&buf[..ENCODED_LENGTH]` yourself. For the
complete-message views or for tails, use `fixed(&FixedFields)` instead.

## Optional fields and `apply_nulls`

`try_wrap_and_apply_header` / `wrap_and_apply_header` write the message header
only. They do not fill optional fixed fields with schema null sentinels
(sbe-tool parity). Unwritten optional bytes retain whatever was already in the
buffer (often zero, sometimes stale).

`fixed()` closes that gap. Optional fields are `Option<T>` in the
generated `FixedFields` struct, and `fixed()` writes the schema null wire image
for every `None`, including fixed arrays and nested optional composite
members. Since `fixed()` is the only route to a message's tails *and* to
fixed-only complete byte views, the ordinary path never leaves a stale
optional behind:

```rust,ignore
// `price` is optional; None writes the schema null image, not stale bytes.
// (Illustrative: use your schema's message name and optional field.)
let len = OrderEncoder::wrap_and_apply_header(&mut buf, 0)
    .fixed(&OrderFixedFields { symbol: *b"IBM     ", price: None })
    .encoded_length_with_header();
```

`apply_nulls()` remains on the unfixed encoder after `wrap*`, for the case
where you set individual optional fields yourself and no `FixedFields` value
describes which optionals are unset. It is generated only for messages that
declare at least one optional field, and it is the counterpart to sbe-tool's
`nullify_optional_fields()`.

**Group entries need no call at all.** Every `add()`, `add_checked()` and
`start_entry()` writes the null image for the entry's optional fields before
your setters run, so a reused buffer cannot leak a previous entry's value. It
is the image `fixed()` writes for a `None`, for every shape: scalars and enums
take their null value, a fixed array takes the element null in every slot, and
an optional composite is zeroed and its optional members nulled. A set has no
null, so an optional set gets no flags.

See [Why NullVal Instead of Option](../design-notes/nullval.md) and, when
porting, [Coming from sbe-tool](from-sbe-tool.md#optional-fields-nullify_optional_fields-and-apply_nulls).

Fixed-width `char` fields become `[u8; N]`. Pass a shorter
`&str` via the `_str` setter, which pads with NULs. On decode, `copy_*`
copies the raw bytes into your buffer. `vehicle_code()` returns the array, and
`vehicle_code_as_str()` the text without its padding:

```rust,no_run
{{#include ../../../examples/fixed-char-arrays.rs:char_arrays}}
```
*(From `book/examples/fixed-char-arrays.rs`, compiled against the feature-tour codec.)*

The Car encoder's fixed fields include `vehicle_code: [u8; 6]` (schema `char` array)
and `some_numbers: [u32; 4]`. See the [feature tour](../feature-tour.md) for the
complete Car example with groups and var-data.

For a runnable map of the features, start with
[sbe-feature-tour](https://github.com/mimran1980/ergon/tree/main/samples/sbe-feature-tour)
(`cargo run --manifest-path samples/sbe-feature-tour/Cargo.toml`).  
More recipes: [Recipes](../recipes.md).
