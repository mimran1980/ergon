# Decoder lanes

A decoder with groups or var-data has two jobs: read some fields in any
order, or walk the whole message once in schema order. A group decoder from a
random-access getter implements `Iterator` for partial traversal; it is not a
third message-decoding lane.

The encoder lets you set fixed fields in any order. Each later stage
exposes the next tail in schema order. See
[Encode and decode](../getting-started/encode-decode.md) and
[Method chaining](../getting-started/method-chaining.md). A tail is a group or a length-prefixed field.
`Sync` means threads can share a reference. `Send` allows moving the decoder to another thread.
Compile-time order means Rust rejects a call to the wrong tail.

| How to read | Start with | Tail order | Work to locate tails | `Sync` |
|------|-------|-------|-------------------|--------|
| Random access | `try_decode` / `wrap` getters | Any | Recalculates preceding offsets | yes |
| Staged | `into_*` to read or `skip_*` to pass over a tail | Compile time | One forward traversal | yes |
| Ordered | `decoder.ordered()` for callbacks | Compile time | Uses the same staged traversal | yes |
| Memoized | `decoder.memoized()` | Any | Cache of discovered boundaries | no (`Send`) |

Fixed fields stay random-access in all of them. Ordered also offers a `fixed`
callback (fixed-fields-only view, not the full decoder). A message with no
groups and no var-data has one lane: the base decoder. `memoized()` and
`ordered()` are not generated; `AnyMessage` offers only `into_<name>()`.

| If you want… | Use |
|---|---|
| Some fields, any order, share `&Decoder` | Random access (default) |
| Whole message in wire order | Staged `into_*` / `skip_*` |
| Whole message, one callback per tail | Ordered (`decoder.ordered()`) |
| Many helpers read tails out of order on one thread | Memoized to reuse offsets. Measure whether the cache helps |

<div class="ergon-anim" data-anim="decoder-lanes" data-title="How each decoder lane finds a tail"></div>

*Animation, in words:* the [L3 order book](../../samples/l3-book.md) test
fixture is 307 bytes: fixed block, bids (3 levels, 2/1/3 orders), asks
(2 levels, 1/2 orders), then `symbol`. Reading `symbol`, `bids`, `asks`,
`symbol` in that order, random access walks 5 + 0 + 3 + 5 = 13 levels
only to find where tails start, because every getter re-walks from the fixed
block. A level's orders have a fixed size, so they are skipped in one
count × length step. Memoized walks 5 levels on the first read, publishing the ends of bids
(byte 197) and asks (byte 296) to its cache, then hits the cache. Staged walks
each entry once as it reads it, but only in wire order: reading `symbol`
first does not compile. Counts come from the generated code; they are not
timings.

Worked nested example:
[L3 order book](../../samples/l3-book.md#decoding-random-access-or-one-staged-chain).
`AnyMessage` can land in a lane directly (`into_car()`, `into_car_memoized()`).

sbe-tool has one `&mut` flyweight with a `limit` cursor. Wrong order reads
the next group's bytes as a length prefix; re-read means re-wrap; no useful
`&`-sharing. Ergon splits those jobs. Full mapping:
[Coming from sbe-tool](../getting-started/from-sbe-tool.md).

With `try_*`, a short buffer gives `DecodeError`. A fixed-size group must fit
before you get its first entry. With variable-size entries the decoder checks
each in turn, so an error can come after successful reads.

## Random access

Any-order getters. The decoder holds the buffer, offset, and acting header
values and nothing else. Each dynamic-tail getter re-walks from the fixed block.

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_car_random_access}}
```

## Memoized (`decoder.memoized()`)

The first read walks from the last known boundary and caches the positions it
finds. Later reads reuse them. Construction takes constant time and allocates
nothing. The cache checks length limits on earlier tails too. A plain getter
can pass over an earlier over-limit field if its bytes fit. See
[dynamic tail checks](../core-concepts/trust-boundary.md#dynamic-tails-are-checked-as-reached).

```rust,ignore
let decoder = CarDecoder::try_from(bytes)?;   // small, Sync, recalculates tails
let decoder = decoder.memoized();             // lazy cache, no allocation

read_header(&decoder)?;
read_groups(&decoder)?;
read_final_tail(&decoder)?;                   // reuses discovered boundaries
```

Build it once and pass `&CarMemoizedDecoder`. Calling `.memoized()` inside
every function creates a separate empty cache. `Cell` interior mutability:
`Send` but not `Sync`. `into_inner()` returns the base decoder.

The base lane's `tail_offset_k` re-walks every preceding tail on every
getter, which is quadratic even in schema order. Memoized makes that sweep linear.
Staged already carries the cursor, so it needs no cache.

Use it when several helpers read the same decoder, or when you jump to a late
tail and come back. Skip it for one tail and stop, a full wire-order walk
(use staged), or if you need `Sync`.

The cache covers message-level tails only. Nested groups inside an entry
use an ordinary entry decoder. `just bench-diagnostics` runs `versioned_l3_bench`.

## Staged (`into_*` / `skip_*`)

Each `into_*` consumes the current stage. Use `skip_*` for an unwanted tail.
A group entry's shape decides how the decoder finds the next one.

| Group entry shape | How to use `into_<group>` | How the decoder advances |
|---|---|---|
| Own groups or var-data | visit closure returning the entry's completion | No stride: the completion *is* the next offset |
| Fixed-stride (no tails) | Iterate with `for entry in &mut iter` | Add the sender's fixed block length in bytes to the entry offset |

`Iterator` is implemented for `&mut Iter` only, so `for entry in iter` does not
compile, so a loop cannot drop the rest of the message. Also
`ExactSizeIterator` and `FusedIterator`.

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_car_decode_stages}}
```

On success `into_*_as_str()` gives `(&'a str, NextStage<'a>)`. The `&str` borrows
the original buffer. See [Method chaining](../getting-started/method-chaining.md#decoding).

Start with `try_decode` / `try_from`. Do not `verify` first then walk: that
is two structural passes. Inside a dynamic-entry callback, consume nested
tails with `into_*` / `skip_*` / `ordered()` and return that
completion. Random-access getters or a root `manufacturer_len()` before
visiting preceding groups rescan.

Consuming stages and group iterators are `#[must_use]`. Dropping a stage
without `into_*` / `skip_*` / `finish()` abandons remaining tails.

A fixed-stride iterator need not be drained: `finish()`, or the next tail's
`into_*` / `skip_*` on the iterator, skips unread entries as
`count × block_length`. Dynamic-stride `skip_*` still walks each unread entry.

### Asking before walking

Read a count or length without advancing. A `Result` can carry `DecodeError`
if the decoder cannot reach the field. An absent tail can look empty.

| Accessor | Value returned | Where to call it |
|----------|---------|-------|
| `<group>_count()` | Declared entry count (`Result<usize, DecodeError>`) | Base decoder, `.memoized()`, stage before the group, nested entries |
| `<field>_len()` | var-data byte length, same `Result` | same four places |
| `iter.remaining_entries()` | unread entries (`usize`) | the group iterator |

Absent versioned tails are `0`. If a primary getter already uses that name,
the convenience accessor is omitted on that owner. Non-consuming is not
constant-time on random-access owners, because lookahead may scan preceding tails.
Group byte length is not available from the count when entries have tails.

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_car_visit_entries}}
```

Prefer staged when you skip tails, hold stages across functions, or want
`for entry in &mut iter`. A closure error consumes the stage; there is no
continuation to retry.

## Ordered (`decoder.ordered()`)

One callback per tail, same spelling at message and nested-entry level, plus
`EntryInfo` per entry. Generated on message decoders with tails and on group
entries that carry tails. An entry whose existing accessor is named `ordered`
keeps that accessor and does not get this lane.

`ordered()` is `sbe_rt::Ordered<S>` over the staged stage, with no second cursor.
A nested `ordered()` walk is the completion the parent callback owes.
`.done()` only unwraps the staged complete. The message chain ends on
`encoded_length_with_header()` / `as_bytes_with_header()`, like encode.

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_car_ordered_lane}}
```

Use the message or entry's field name for `group` or `field`. Each callback
returns a `Result`. The table describes the arguments and what to return on
success. A fixed stride means each entry occupies the same number of bytes.

| Part of message | Ordered callback |
|------|----------|
| Fixed block | `fixed(\|&{Name}DecoderFixedView\|)` |
| Group, entries with tails | `group(\|entry, EntryInfo\|)`, returning the entry completion, or `Ordered<completion>` from nested `ordered()` |
| Group, fixed-stride | `group(\|entry, EntryInfo\|)`, returning `()` |
| Var-data | `field(\|&[u8]\|)`, and `field_as_str(\|&str\|)` when the schema declares text encoding |

`EntryInfo` gives the zero-based `index`, declared entry `count` and fixed
`block_length` in bytes per entry. `is_first()` and `is_last()` mark the
ends. `remaining()` counts entries after this one. The total byte length of
a group with tails requires a walk.

Message-level `fixed` is optional. Skip it, or call it and lose the view.
The view has no group/var-data accessors. A first tail named `fixed` owns the
`fixed()` name, so the fixed-block callback yields: read fixed fields before
`ordered()`. Every callback returns `Result<_, DecodeError>`; a caller error
type converts after the walk.
Entry-level wrappers have no `fixed`: the parent already holds the entry.

Empty and version-absent groups invoke the callback zero times.
`<group>_count()` on the ordered stage reports the wire-declared count for an
empty group and `0` for a group the wire version predates, which has no count.

Bytes and text callbacks borrow `'a` from the original buffer. A callback
error consumes the stage. Prefer ordered when you always decode whole
messages and want one shape. Prefer staged to skip, hold stages, or iterate.

## Full-frame bytes mid-walk

For messages with tails, `dec` is the original decoder. All three views below
include the header. Only the first two include groups and variable data.

| Bytes needed | Call and cost |
|------|-----|
| Full frame after the walk | complete stage `as_bytes_with_header()` |
| Full frame without consuming stages | inherent `dec.as_bytes_with_header()?` (rescans tails) |
| Header and fixed block only | `dec.get_metadata().as_fixed_region_with_header()?` stops before the first tail |

See [Generated code](generated-code.md#metadata-limits-tailed-messages).
