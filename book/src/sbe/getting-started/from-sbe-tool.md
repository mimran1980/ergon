# Coming from sbe-tool

How to port code from the official Rust generator, `sbe-tool`. The bytes are the
same for the features in the
[compatibility profile](https://github.com/mimran1980/ergon/blob/main/docs/SBE_COMPATIBILITY.md).
The API is not.

## First trap: the wrap offset

| Position in bytes (8-byte header here) | sbe-tool Rust | ergo-sbe |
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

| What to write for a frame at byte 0 with an 8-byte header | ergo-sbe | sbe-tool Rust |
|------|----------|----------|
| Body only, when the caller handles the header | `wrap(buf, 0)` + setters, no apply-header | `wrap(buf, 8)` + setters, no `.header(0)` |
| Header + body for a complete frame | `wrap_and_apply_header(buf, 0)` + setters | `wrap(buf, 8)` then `header(0).parent()`, then setters |
| **Header only** to compare header work | `wrap_and_apply_header` alone | `wrap(buf, 8).header(0)` alone |

sbe-tool's `encoded_length()` counts the body only. ergo-sbe's
`encoded_length_with_header()` counts the header too. To compare the two for speed,
use one row of this table on both sides
([Benchmark methodology](../benchmarks/methodology.md)).

## Groups: closures, not `.parent()`

| sbe-tool group writer | ergo-sbe replacement (`n` counts entries, `e` writes one) |
|----------|----------|
| Open group flyweight, fill entries, `.parent()` back | `enc.bids(n, \|bids\| { bids.add(\|e\| { … })?; Ok(()) })?` |
| `.parent()` once per level | Each closure ends, and the chain goes on in wire order |

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:encode_sample_car}}
```

Calls out of schema order do not compile
([Wire order via named stages](../core-concepts/wire-order-stages.md)).

## Length APIs

| Size needed in bytes | sbe-tool | ergo-sbe |
|---------|----------|----------|
| Body length after encode | `encoded_length()` | body region only via stage `encoded_length` where exposed |
| Header + body | Add the header length (8 bytes here) if you wrote it | `encoded_length_with_header()` counts bytes and `as_bytes_with_header()` borrows them |
| Size the buffer first | your own sum | Exact: const `Encoder::compute_length_with_header()` (stack `[0u8; N]`), `Encoder::try_compute_length_with_header(..)` for var-data and groups of fixed-size entries, or `Encoder::compute_length()` (the staged `*EncodedLength`) when group entries have their own groups or var-data |

More: [Buffer sizing](../core-concepts/buffer-sizing.md).

## Optional fields: `nullify_optional_fields()` and `apply_nulls()`

Neither generator initialises optional message fields on wrap. A null image
is the schema's byte pattern for an absent value. Use `fixed` to write the
whole block or `apply_nulls()` before individual setters.

| sbe-tool | ergo-sbe |
|----------|----------|
| `enc.nullify_optional_fields()` on the message, then set fields | `.fixed(&MsgFixedFields { price: None, … })`; `None` writes the schema null image |
| `nullify_optional_fields()` on a group entry encoder | nothing to call: every new entry starts as the schema null image for its optional fields |
| Forgetting the call can leave stale values | `fixed()` writes every field before tails. Any padding in a reused buffer still needs separate care |

`apply_nulls()` is for setting fields one at a time, with no `FixedFields` value.
Two differences from sbe-tool's `nullify_optional_fields()`:

- An optional fixed array gets the element null in every slot. sbe-tool's
  nullify leaves optional arrays untouched.
- Only optional fields are nulled. sbe-tool also nulls the optional members of
  a required composite; ergon leaves a required composite to your setter.

More: [Optional fields and `apply_nulls`](encode-decode.md#optional-fields-and-apply_nulls).

## Decode entry

Pass the first header byte's offset. `decode` reads the header. With `wrap` you supply the block length and version.

| Need | ergo-sbe |
|------|----------|
| Untrusted input | `try_decode` at an offset, `try_from` at byte zero or `try_wrap` with known header values. Each reports errors through `Result` |
| Known-good buffer | bare `wrap` panics if short; bare `decode` is a hybrid (panics if short, `Err` on wrong template/schema) |
| Independently verified input | `unsafe wrap_unchecked` with known header values or `decode_unchecked` for a proven complete frame of this type. Both skip bounds checks |

What each one checks: [Trust boundary](../core-concepts/trust-boundary.md).

## Decoding: lanes, not one cursor

sbe-tool's mutable decoder advances a byte position (`limit`) on each group or
length-prefixed field (var-data). Use these ergo-sbe alternatives for those tails.
`Sync` means multiple threads may share a reference to the decoder.

| Your sbe-tool code | Port to |
|--------------------|---------|
| Straight-line walk: group, group, var-data, done | staged `into_*` / `skip_*` (one traversal, compile-time tail order) |
| Re-wrapping the message to read a field you passed | Base getters for occasional reads or `decoder.memoized()` to cache positions for repeated reads on one thread |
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
when the writer's version did not have it. As with sbe-tool, an older reader cannot
skip a group or var data that a newer version appended: it reads the bytes as the next
tail it knows ([Change a schema](change-schema.md#what-goes-wrong)).

## What has no direct equivalent

Match the old operation to its replacement. A tail is a group or length-prefixed
field after the fixed block. A consuming stage hands the next position to the
next call. `&mut` requires exclusive access and `&` allows shared reads.

| sbe-tool habit | ergo-sbe |
|----------------|----------|
| `.parent()` ownership hop | Encode: nested closures. Decode: consuming stages (a visit closure for dynamic groups, an iterator for fixed-stride ones) |
| One `&mut` decoder with a `limit` cursor | Choose `&Decoder` for any order, `into_*` for one pass, `ordered()` for callbacks or `.memoized()` for cached positions ([decoder lanes](../feature-tour/decode-stages.md)) |
| `_decoder()` returning `(offset, len)` for a second `_slice()` call | Var-data accessors return `&'a [u8]` / `&'a str` directly |
| Treating `encoded_length()` as full-frame size | It counts the body in sbe-tool. Use `*_with_header` for the complete frame in ergo-sbe |
| `nullify_optional_fields()` on group and composite encoders | Every new group entry is written with its optional fields' null image; only the message encoder gets `apply_nulls()` ([above](#optional-fields-nullify_optional_fields-and-apply_nulls)) |
| Relying on generated metadata and formatting | For less code, disable formatting with `with_display_debug(false)`, field information with `with_meta_attributes(false)` or message routing with `with_dispatch(false)` |
