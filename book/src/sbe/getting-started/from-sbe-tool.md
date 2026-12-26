# Coming from sbe-tool

How to port code from the official Rust generator, `sbe-tool`. The bytes are the
same for the features in the
[compatibility profile](https://github.com/mimran1980/ergon/blob/main/docs/SBE_COMPATIBILITY.md).
The API is not.

## First trap: the wrap offset

| | sbe-tool Rust | ergo-sbe |
|---|---------------|----------|
| `wrap` argument | Body offset (often `8` for a frame at 0) | Message start (often `0`) |
| Where fields live | `body_offset + field_offset` | `message_offset + HEADER_LENGTH + field_offset` |

Pass sbe-tool's `8` to ergo-sbe for a frame at 0 and every field is read 8 bytes
too far on.

<div class="ergon-anim" data-anim="single-cursor-vs-lanes" data-title="One limit cursor (sbe-tool) and ergo-sbe's split lanes"></div>

*Animation, in words:* one `TestMessage1` frame from the wire-parity test
(tag1 7, three entries), 111 bytes that both generators write identically:
header 0–8, fixed block 8–24 with tag1 at 8, group header 24–27, entries at
27, 55 and 83. **Part 1, the wrap offset.** sbe-tool's `wrap(buf, 8, ..)`
takes the body offset and reads tag1 at 8 + 0; ergo-sbe's `wrap(buf, 0, ..)`
takes the message start and reads at 0 + `HEADER_LENGTH` + 0. Both land on
byte 8. Passing 8 to ergo-sbe reads tag1 from padding at byte 16 and the group
header at byte 32, inside the first entry, and the extent check still passes.
Passing 0 to sbe-tool's bare `wrap` reads the header as tag1 (65552);
sbe-tool's `header(h, 0)` path takes the message start like ergo-sbe.
**Part 2, the cursor.** sbe-tool's decoder carries a `limit`:
`entries_decoder()` consumes the decoder and moves `limit` 24 → 27, each
`advance()` moves it one entry (55, 83, 111), each read checks the slice, and
`parent()` hands back a decoder whose cursor is past the group. ergo-sbe's base
decoder has no cursor: `entries()` takes `&self`, starts at 8 + 16 = 24 every
time and is `Sync`; the iterator owns its offset, with the group's extent
checked once. Staged `into_entries()` … `finish()` is the same single pass
with the order checked at compile time. `memoized()` has nothing to cache on a
one-group message; [Decoder lanes](../feature-tour/decode-stages.md) animates
a message where it pays. Counts come from the generated source, not timings;
measured ratios are on
[Performance at a glance](../../project/performance.md#codec-cost).

## Header modes

| Mode | ergo-sbe | sbe-tool |
|------|----------|----------|
| Body only | `wrap(buf, 0)` + setters, no apply-header | `wrap(buf, 8)` + setters, no `.header(0)` |
| Header + body | `wrap_and_apply_header(buf, 0)` + setters | `wrap(buf, 8)` then `header(0).parent()`, then setters |
| **Header only** | `wrap_and_apply_header` alone | `wrap(buf, 8).header(0)` alone |

sbe-tool's `encoded_length()` counts the body only. ergo-sbe's
`encoded_length_with_header()` counts the header too. To compare the two for speed,
use one row of this table on both sides
([Benchmark methodology](../benchmarks/methodology.md)).

## Groups: closures, not `.parent()`

| sbe-tool | ergo-sbe |
|----------|----------|
| Open group flyweight, fill entries, `.parent()` back | `enc.bids(n, \|bids\| { bids.add(\|e\| { … })?; Ok(()) })?` |
| `.parent()` once per level | Each closure ends, and the chain goes on in wire order |

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:encode_sample_car}}
```

Calls out of schema order do not compile
([Wire order via named stages](../core-concepts/wire-order-stages.md)).

## Length APIs

| Concept | sbe-tool | ergo-sbe |
|---------|----------|----------|
| Body length after encode | `encoded_length()` | body region only via stage `encoded_length` where exposed |
| Header + body | add 8 yourself | `encoded_length_with_header()` / `as_bytes_with_header()` |
| Size the buffer first | your own sum | Exact: const `Encoder::compute_length_with_header()` (stack `[0u8; N]`), `Encoder::try_compute_length_with_header(..)` for var-data and groups of fixed-size entries, or `Encoder::compute_length()` (the staged `*EncodedLength`) when group entries have their own groups or var-data |

More: [Buffer sizing](../core-concepts/buffer-sizing.md).

## Optional fields: `nullify_optional_fields()` and `apply_nulls()`

Neither generator writes nulls on wrap. ergo-sbe's equivalent of
`nullify_optional_fields()` is `apply_nulls()`, but usually you can delete the
call:

| sbe-tool | ergo-sbe |
|----------|----------|
| `enc.nullify_optional_fields()` on the message, then set fields | `.fixed(&MsgFixedFields { price: None, … })`; `None` writes the schema null image |
| `nullify_optional_fields()` on a group entry encoder | nothing to call: every new entry starts as the schema null image for its optional fields |
| Forgetting the call leaks stale bytes | `fixed()` is the only route to tails and to complete byte views, so the ordinary path cannot leak |

`apply_nulls()` is for setting fields one at a time, with no `FixedFields` value.
Two differences from sbe-tool's `nullify_optional_fields()`:

- An optional fixed array gets the element null in every slot. sbe-tool's
  nullify leaves optional arrays untouched.
- Only optional fields are nulled. sbe-tool also nulls the optional members of
  a required composite; ergon leaves a required composite to your setter.

More: [Optional fields and `apply_nulls`](encode-decode.md#optional-fields-and-apply_nulls).

## Decode entry

Decoders take the message start too, and `try_decode` reads the header for you:

| Need | ergo-sbe |
|------|----------|
| Untrusted / network | `try_decode` / `try_wrap` / `try_from` return `Result` (all failures) |
| Known-good buffer | bare `wrap` panics if short; bare `decode` is a hybrid (panics if short, `Err` on wrong template/schema) |
| A frame already proved whole | `unsafe wrap_unchecked` and `decode_unchecked`, which check nothing |

What each one checks: [Trust boundary](../core-concepts/trust-boundary.md).

## Decoding: lanes, not one cursor

sbe-tool has one `&mut` decoder with a `limit` cursor. Each group and var-data call
reads at `limit` and moves it, so your calls must follow the wire order. ergo-sbe
has a decoder for each way of reading:

| Your sbe-tool code | Port to |
|--------------------|---------|
| Straight-line walk: group, group, var-data, done | staged `into_*` / `skip_*` (one traversal, compile-time tail order) |
| Re-wrapping the message a second time to read a field you passed | the base decoder, or `decoder.memoized()` if you re-read deep tails |
| Reading two fixed fields and dropping the rest | the base decoder from `try_decode`: no cursor, `Sync`, nothing to consume |

```rust,ignore
// sbe-tool: one cursor, order is a convention
let car = CarDecoder::default()
    .wrap(ReadBuf::new(buf), 8, block_len, version);   // body offset, not 0
let mut ff = car.fuel_figures_decoder();               // consumes `car`
while ff.advance()?.is_some() { /* … */ }
let car = ff.parent()?;                                // hand it back
let mut pf = car.performance_figures_decoder();        // next on the wire: walk it too
while pf.advance()?.is_some() {
    let mut acc = pf.acceleration_decoder();
    while acc.advance()?.is_some() {}
    pf = acc.parent()?;
}
let mut car = pf.parent()?;
let coords = car.manufacturer_decoder();               // (offset, len)
let manufacturer = car.manufacturer_slice(coords);

// ergo-sbe: consuming stages carry the next tail offset.
// fuelFigures entries carry var-data, so the step is a visit closure and the
// completion it returns is where the next entry starts: one pass, no rescan.
let (manufacturer, car) = CarDecoder::try_decode(buf, 0)?
    .into_fuel_figures(|e| e.into_usage_description().map(|(_usage, done)| done))?
    .skip_performance_figures()?
    .into_manufacturer()?;
```

What each way costs: [Decoder lanes](../feature-tour/decode-stages.md).

## Version handling

Decoders find the first tail from the block length in the header, so they read
frames from older and newer writers. A `sinceVersion` field is an `Option`: `None`
when the writer's version did not have it.

## What has no direct equivalent

| sbe-tool habit | ergo-sbe |
|----------------|----------|
| `.parent()` ownership hop | Encode: nested closures. Decode: consuming stages (a visit closure for dynamic groups, an iterator for fixed-stride ones) |
| One `&mut` decoder with a `limit` cursor | Lanes: random-access `&Decoder`, staged `into_*`, optional `ordered()` / `.memoized()` ([decoder lanes](../feature-tour/decode-stages.md)) |
| `_decoder()` returning `(offset, len)` for a second `_slice()` call | Var-data accessors return `&'a [u8]` / `&'a str` directly |
| `encoded_length()` as full-frame size | Use `*_with_header` when you need the frame |
| `nullify_optional_fields()` on group and composite encoders | Every new group entry is written with its optional fields' null image; only the message encoder gets `apply_nulls()` ([above](#optional-fields-nullify_optional_fields-and-apply_nulls)) |
| Metadata and `Display` always generated | Turn them off for less code: `with_display_debug(false)`, `with_meta_attributes(false)`, `with_dispatch(false)` |
