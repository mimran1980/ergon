# Encode and decode

This page writes and reads one message with the usual parts: numbers, an enum,
flags, a price that can be absent, a group and a text.

## The schema

In the crate from [Getting started](../getting-started.md), save it as
`schemas/messages.xml` in place of the first one, and add your own messages to it:

```xml
{{#include ../../../examples/first-schema.xml}}
```

In a message the fields come first, then the groups, then the text. The first
three composites are how SBE writes headers, groups and text: copy them as they are.

The code below goes under `use messages::*;` in `src/main.rs`, in place of the old
`main`.

## Encode

`fixed()` takes a struct that fills every fixed field at once. Then the groups
and text follow, in schema order. Any other order does not compile:

```rust,no_run
fn write_trade(buf: &mut [u8]) -> Result<usize, sbe_rt::EncodeError> {
    let mut flags = TradeFlags::default();
    flags.auction(true);
    let len = TradeEncoder::try_wrap_and_apply_header(buf, 0)?
        .fixed(&TradeFixedFields {
            trade_id: 42,
            price: Decimal::new(12345, -2), // 123.45
            stop_price: None,
            side: Side::Buy,
            flags,
        })
        .fills(2, |fills| {
            fills.add(|fill| { fill.order_id(7).qty(10); Ok(()) })?;
            fills.add(|fill| { fill.order_id(8).qty(5); Ok(()) })
        })?
        .symbol_as_str("BTCUSDT")?
        .encoded_length_with_header();
    Ok(len)
}
```

The group count comes first, because the group header holds it. When you do not
know it, use [`fills_unknown_size`](../recipes.md#quick-reference). Size the
buffer first: here `TradeEncoder::compute_length_with_header(2, 7)`, for two
fills and seven bytes of text ([Buffer sizing](../core-concepts/buffer-sizing.md)).

`{Msg}FixedFields` has no `Default`, so a field you forget is a compile error,
not a zero on the wire.

## Decode

```rust,no_run
fn read_trade(frame: &[u8]) -> Result<(), sbe_rt::DecodeError> {
    let trade = TradeDecoder::try_decode(frame, 0)?; // the ids, the header and the fixed block
    let (price, stop) = (trade.price(), trade.stop_price());
    println!("trade {}: {}e{}", trade.trade_id(), price.mantissa(), price.exponent());
    if let Some(mantissa) = stop.mantissa() {        // `None`: no stop price
        println!("stop {mantissa}e{}", stop.exponent());
    }
    if trade.side() == Side::Buy && trade.flags().is_auction() {
        println!("bought in the auction");
    }
    for fill in trade.fills()? {                     // the group's length, before its first entry
        println!("order {}: {}", fill.order_id(), fill.qty());
    }
    println!("{}", trade.symbol_as_str()?);          // its length, and that it is valid text
    Ok(())
}
```

```rust,no_run
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut buf = [0u8; TradeEncoder::compute_length_with_header(2, 7)];
    let len = write_trade(&mut buf)?;
    read_trade(&buf[..len])?;
    Ok(())
}
```

```text
$ cargo run
trade 42: 12345e-2
bought in the auction
order 7: 10
order 8: 5
BTCUSDT
```

The comments say what each call checks. The decoder is a view: it reads each
field from `frame` when you ask, and copies nothing. A flag is set with
`<choice>(true)` and read with `is_<choice>()`.

A group whose entries hold text or groups of their own yields a `Result` per entry,
so start its loop body with `let level = level?;`. Entries of a fixed size, like
`fills` here, are plain values.

These getters work in any order, and each one walks past the groups before it. To
read a whole message in one pass, use the [staged decoder](method-chaining.md#decoding).
When several message types share a stream,
[`AnyMessage`](../feature-tour/multi-template.md) picks the decoder from the header.

To use `rust_decimal::Decimal`, `bool` or a timestamp type in place of the wire
types: [with_conversion vs with_domain_type](../configuration/conversion-vs-domain.md).
When the schema needs a new field: [Change a schema](change-schema.md).

## Setting fields one at a time

The unfixed encoder that `wrap*` returns also has a setter per field.
`raw_fixed()` gives you a writer with only those setters:

```rust,no_run
fn set_one_at_a_time(buf: &mut [u8]) -> Result<(), sbe_rt::EncodeError> {
    let mut trade = TradeEncoder::try_wrap_and_apply_header(buf, 0)?;
    trade.apply_nulls(); // no stop price
    let mut trade = trade.raw_fixed();
    trade.trade_id(42).price(Decimal::new(12345, -2));
    trade.side(Side::Buy).flags(TradeFlags::default());
    Ok(())
}
```

Prefer `fixed()`. Nothing checks that you called every setter, so a field you
leave out keeps whatever the buffer held. For the same reason
`as_bytes_with_header`, `as_body_bytes`, `encoded_length*` and
`into_remaining_mut` exist only after `fixed()`, and `raw_fixed()` never gets
there.

## Optional fields and `apply_nulls`

An optional field is an `Option<T>` in the `FixedFields` struct, as `stop_price` is
above. `None` writes the schema's null value, for fixed arrays too.

**A composite has no null of its own.** One of its members must be optional, as in
`OptionalDecimal`. With the plain `Decimal`, `None` is written as zeros and reads back
as a price of 0, and the build warns about the field.

`try_wrap_and_apply_header` and `wrap_and_apply_header` write the message header
only, as sbe-tool's do. So if you set fields one at a time, call `apply_nulls()`
first: it writes the null value of every optional field. It is generated only for
a message that has one, and replaces sbe-tool's `nullify_optional_fields()`.

**A group entry needs no call.** `add()`, `add_checked()` and `start_entry()` null
the entry's optional fields before your setters run, so a reused buffer cannot
leak the previous entry's value. An optional set gets no flags, because a set has
no null.

More: [Why NullVal instead of Option](../design-notes/nullval.md).

## Fixed-width text

`N` is the field width in bytes. The `_str` setter pads a shorter string
with zero bytes (NULs). For the Car example, choose by whether you need
text, the complete byte array or a copy into an existing buffer `dst`.

| Call | Gives |
|---|---|
| `vehicle_code()` | All six bytes as an array, including padding |
| `vehicle_code_as_str()` | Borrowed text without trailing NULs, or a decoding error for invalid text |
| `copy_vehicle_code(&mut dst)` | Copies as many raw bytes as fit and returns the number copied |

```rust,no_run
{{#include ../../../examples/fixed-char-arrays.rs:char_arrays}}
```
*(`Car` is a message of the feature tour's schema.)*

Every feature on one runnable message:
[SBE feature tour](../../samples/sbe-feature-tour.md).
