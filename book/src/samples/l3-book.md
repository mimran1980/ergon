# L3 order book

An order book with every order in it (L3): bids and asks, each level with its own
number of orders, then the symbol. It shows how to size, write and read nested
groups.

## Conversion style: `with_domain_type` only

The comparison of `with_domain_type` and `with_conversion` is
[with_conversion vs with_domain_type](../sbe/configuration/conversion-vs-domain.md).
This sample uses only `with_domain_type`.

```rust,no_run
{{#include ../../examples/conversion-config.rs:with_domain_type}}
```
*(From `book/examples/conversion-config.rs`. Full L3 `build.rs`: [l3-book](https://github.com/mimran1980/ergon/blob/main/samples/l3-book/build.rs).)*

**Generated API (concrete):**

```rust,ignore
enc.price(rust_decimal::Decimal::new(100, 0))?;
let p: rust_decimal::Decimal = dec.price()?;
let ts: jiff::Timestamp = dec.exchange_timestamp()?;
```

| Need | Use |
|------|-----|
| Concrete `price() -> Decimal` | This sample fixes the Rust type at generation with `with_domain_type` |
| Generic `price_as::<T>()` / app adapters | [Exchange Example](exchange-example.md) uses `with_conversion` so each caller can choose `T` |
| Side-by-side both styles | [SBE Feature Tour](sbe-feature-tour.md) |

## Encoding: size exactly, then write

Nothing here guesses a buffer size. The staged `L3BookEncodedLength` builder
walks the same shape the encoder will write (`bids_ragged` with a nested
`orders` count per level, then `asks_ragged`, then the var-data `symbol`)
and returns the exact header-inclusive length:

```rust,ignore
{{#include ../../../samples/l3-book/src/lib.rs:book_encoded_length}}
```

`_ragged` is the point for an order book: every level has a different number
of orders, so the count cannot be multiplied out. `g.add()?.orders(|og| …)`
declares one level and then that level's own order count.

The encoder then writes into a buffer of precisely that length, in wire order,
one chained expression:

```rust,ignore
{{#include ../../../samples/l3-book/src/lib.rs:encode_book}}
```

Both functions end with `encoded_length_with_header()`, and the tests assert
the two agree.

`symbol` declares `characterEncoding="ASCII"` in the schema, so the generated
encoder carries a `symbol_as_str(&str)` setter alongside the raw
`symbol(&[u8])` one. Every caller here always holds text, so `encode_book`
takes `symbol: &str` and writes through `symbol_as_str`, which checks that it is
ASCII before writing any byte. Both setters write the same bytes for the same text.

```rust,ignore
let len = book_encoded_length(bids, asks, symbol)?;   // exact, header-inclusive
let mut storage = vec![0u8; len];                     // no oversize, no truncate
let actual = encode_book(&mut storage, bids, asks, symbol)?;
assert_eq!(len, actual);
```

See [Exact sizing](../sbe/feature-tour/exact-sizing.md) and
[Buffer sizing](../sbe/core-concepts/buffer-sizing.md).

```mermaid
flowchart LR
    H["header and fixed fields"] --> B["bids"]
    B --> BO["orders, per bid"]
    BO --> A["asks"]
    A --> AO["orders, per ask"]
    AO --> S["symbol"]
```

`symbol` is last. A random-access read of it walks every level on the way
there (a level's orders have a fixed size and are skipped in one step), and
the next read walks them again. A staged decode visits each tail once, in
this order, and cannot name `symbol` any earlier.

## Decoding: random access or one staged chain

`L3Book` is the shape that makes the [decoder lanes](../sbe/feature-tour/decode-stages.md)
worth distinguishing: two sibling groups, each entry carrying a nested
`orders` group, then a trailing var-data `symbol`. Reaching `symbol` means
walking past every level.

`tests/l3_tests.rs` encodes one ragged fixture and decodes it through the
generated lanes, asserting they produce an identical snapshot. The snapshot holds the
schema's domain types (`rust_decimal::Decimal`, `jiff::Timestamp`,
`bool`) because that is what `with_domain_type` generates, and a borrowed
`&'a str` for `symbol`, since copying it would defeat the flyweight.

```rust,ignore
{{#include ../../../samples/l3-book/tests/l3_tests.rs:lane_snapshot}}
```

```rust,ignore
{{#include ../../../samples/l3-book/tests/l3_tests.rs:lane_fixture}}
```

### Random access: any order, `Sync`, re-walks

```rust,ignore
{{#include ../../../samples/l3-book/tests/l3_tests.rs:decode_random_access}}
```

It reads `symbol` (the *last* tail) first, then goes back to the
groups. Only a lane that resolves each tail independently can do that. The
cost is that every dynamic-tail getter re-walks from the fixed block.

### Staged: wrong order is a compile error

```rust,ignore
{{#include ../../../samples/l3-book/tests/l3_tests.rs:decode_staged}}
```

`into_symbol` exists only on the stage reached after `asks` completes, so the
out-of-order read above is not expressible here. One wire-order pass.

### Memoized: any order, each boundary walked once

```rust,ignore
{{#include ../../../samples/l3-book/tests/l3_tests.rs:decode_memoized}}
```

Same getter names as random access. Read in the order shown (`symbol`, then
back to the groups, then `symbol` again), the base lane re-walks every bid and
ask level to return to `symbol`; this lane reuses the boundary it already
found. Build it once and pass `&L3BookMemoizedDecoder` around: calling
`.memoized()` in each function creates a separate empty cache.

### Ordered: one spelling, all the way down

```rust,ignore
{{#include ../../../samples/l3-book/tests/l3_tests.rs:decode_ordered}}
```

Compare it with the staged lane above: there `bids` takes a visit closure and
`orders` is an iterator, because those two shapes differ. Here every
message-level tail (fixed block, both groups, then the var-data) reads the
same way, and each entry callback also receives an `EntryInfo` carrying
`index`, the wire-declared `count`, and the acting `block_length`. Count and
block length come from the group decoder the staged walk already opened; the
index advances with the walk. Using `info.count` to reserve space needs no
entry scan. Empty groups never deliver `EntryInfo`; `<group>_count()` on the
ordered stage still reports the declared count.

**It recurses.** A `bids` level carries its own tail (the nested `orders`
group), so the level decoder has an `ordered()` too, and the callback above
uses it. The spelling does not change at the entry boundary, and returning
that nested walk is the completion the parent closure owes; there is no `.done()` on
the way out. An entry
with no tails of its own (a fixed-stride entry) has nothing to order and gets
no lane. An entry whose existing getter is named `ordered` also keeps its
getter and uses the staged spelling for its tails.

The staged spelling is still generated beside it: `level.into_orders()` hands
back a real `ExactSizeIterator` you can `break` out of and still reach the next
tail by arithmetic. Pick the iterator when you want to stop early and continue
at the next tail, or the ordered lane when you want callbacks throughout.

It calls the staged stages, so it keeps their single traversal and
compile-time tail order. The message chain ends on `encoded_length_with_header()`,
like encode. Dynamic
groups fill `EntryInfo` from that walk; fixed-stride groups reuse the
iterator's count and stride. Neither shape pre-scans entries or re-opens the
dimension header. The optimizer and measured workload determine the callback
wrapper's final cost. Message-level `fixed` receives a fixed-fields-only view.
Callbacks return `DecodeError`; convert to an application error after the walk.

### On a hot path, collect nothing

The four functions above build owned `Vec`s because a test has to materialise
something to compare. Real consumption does not: the decoders are flyweights
over the wire buffer, `&str` and `&[u8]` borrow from it, and a full nested walk
needs no allocation at all.

```rust,ignore
{{#include ../../../samples/l3-book/tests/l3_tests.rs:decode_hot_path}}
```

`hot_path_walk_borrows_everything` asserts the returned `&str` points inside
the wire buffer rather than at a copy. Repository-wide, `allocation_count_test`
pins the same property for generated decode under a counting allocator.

### Which one

A lane is a way to read the same bytes. A tail is a group or variable-length
field after the fixed block. `Sync` permits sharing a reference across threads.
Memoisation saves the locations of tails already found. `EntryInfo` identifies
the current group entry. Choose by access pattern.

| You are doing | Lane |
|---------------|------|
| Reading a couple of fields, or one tail | random access (smallest, `Sync`) |
| Decoding the whole book in wire order | staged `into_*` (one traversal, compile-time tail order) |
| Several helpers reading multiple tails, same thread | `.memoized()` |
| Walking whole messages with uniform code, or needing entry position | `.ordered()` (one callback per tail, `EntryInfo` per entry) |

Full comparison, including how each differs from sbe-tool's single `limit`
cursor: [Decoder lanes](../sbe/feature-tour/decode-stages.md).

## Layout

Start with the XML for the wire layout or `src/main.rs` to run the example. The
build script generates the codec. `EncodedLength` computes buffer sizes in
bytes. Round-trip tests read back what the encoder wrote.

| Path | Role |
|------|------|
| `schemas/l3-book.xml` | Nested bids/asks, orders, var-data tails |
| `build.rs` | `generate(..)?.write_to(..)` into `src/generated/` + domain objects / `with_domain_type` (build-dep only) |
| `src/lib.rs` | `#[path = "generated/l3_codec.rs"]` + EncodedLength helpers |
| `src/main.rs` | Runnable demos |
| `tests/l3_tests.rs` | Round-trips, exact-length proofs, and the four-lane decode comparison |

## Run

```sh
cargo run  --manifest-path samples/l3-book/Cargo.toml
cargo test --manifest-path samples/l3-book/Cargo.toml
```
