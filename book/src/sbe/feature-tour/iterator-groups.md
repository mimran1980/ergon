# Iterator groups and message holders

Write a whole group from an iterator, or a whole message from one value.

## What to call

| Your entries | Call |
|---|---|
| Already a slice of entry structs | `bulk_add(&entries)` |
| Built from your own types, count known | `add` or `add_struct` in a loop: the cheapest here |
| Entries that end in strings | `add_struct`: the entry struct borrows each string, and one test covers the entry |
| An iterator that knows its length | `<group>_from(iter)` |
| A whole message as one value | `<Message>Message { .. }.encode(buf)` |
| Count not known until the end | `<group>_unknown_size(f)` |

An entry struct holds an optional field as its raw value: for "absent", write the type's
null value, such as `i64::MIN`. `<Message>FixedFields` takes `None` there.

## `<group>_from(iter)`

The group count is the iterator's `len()`, so it needs an `ExactSizeIterator`.

| Group entries | `_from` takes |
|---|---|
| Fixed size (no var-data, no nested groups) | the entry value structs |
| Var-data or nested groups | `(iter, f)`, with `f(entry_encoder, item)` |

Entry structs:

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_group_from}}
```

A closure per entry, for a group whose entries carry text:

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_group_from_closure}}
```
*(Both from `samples/sbe-feature-tour`, compiled and run in that crate's tests.)*

| The iterator | Result |
|---|---|
| `len()` is over the `numInGroup` maximum | `GroupCountOverflow` |
| yields more than `len()` | `GroupFull` |
| yields fewer than `len()` | `GroupCountMismatch` |

A fixed field can already own the name of the message's first `_from`: a field
`levelsFrom` beside a first group `levels`, or `noteFrom` beside a first var-data
`note`. The setter then keeps the name, that group or var-data gets no `_from`,
and the message no holder.

## The `<Message>Message` holder

The holder has the fixed fields, one iterator per group and one source per
var-data field. `len()` is the whole frame with its header, and walks no group.

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_group_holder}}
```
*(From `samples/sbe-feature-tour`, compiled and run in that crate's tests.)*

| | |
|---|---|
| Pro | One value to size, claim and encode. Your own types need no `Vec` |
| Con | Costs about 3 ns more than `add` for 20 entries |
| Not generated | When a group's entries carry var-data or nested groups, or a field owns [the first `_from` name](#group_fromiter) |
| Name taken | The holder adds `Message` until its name is free: `BookMessageMessage` |

## `<var_data>_from(source)`

A message's var-data stage takes any `sbe_rt::VarData`:

| Source | For |
|---|---|
| `&[u8]`, `&str` | bytes or text you already have |
| `sbe_rt::Lazy::new(len, writer)` | bytes produced straight into the frame |
| a message holder | a message inside a message, with no buffer between |

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_lazy_var_data}}
```
*(From `samples/sbe-feature-tour`, compiled and run in that crate's tests.)*

The length limits (the prefix type and `maxValue`) apply before anything is
written. The writer must fill all `len` bytes: what it leaves keeps the buffer's
old content.

## On the unchecked tier

Two `unsafe` calls enter it: a holder's `encode_unchecked`, and an encoder's
`wrap_*_unchecked`. There you promise that the buffer holds the whole frame and
that each fixed-size group gets exactly `len()` items. `<group>_from` is a safe
method on such an encoder, and relies on that promise: a fixed-size group drops
items past `len()` with no error. A group whose entries carry var-data or nested
groups still checks its count.

## What it costs

20 entries of three integers, in nanoseconds. Each sample is the **mean of a
batch** of 1,000 encodes, 40,000 batches a row, so a max is the slowest batch, not
the slowest call. Graviton3 (c7g.4xlarge, isolated core, 2026-12-22), LTO. Idle
cores on that host stopped for 2 to 46 µs at a time, which is the size of these
maxima.

| Write with | n | min | p50 | p99 | p99.99 | max |
|---|---|---|---|---|---|---|
| By hand | 40,000,000 | 17.0 | 17.4 | 17.6 | 21.7 | 22.3 |
| `add` | 40,000,000 | 16.0 | 17.0 | 17.5 | 21.7 | 22.6 |
| `bulk_add` | 40,000,000 | 17.4 | 17.8 | 18.3 | 22.9 | 37.1 |
| `<group>_unknown_size` | 40,000,000 | 18.7 | 19.2 | 19.4 | 23.8 | 38.0 |
| `<group>_from(iter)` | 40,000,000 | 19.2 | 20.2 | 20.3 | 24.8 | 32.1 |
| `<group>_from(iter)`, unchecked | 40,000,000 | 17.8 | 18.5 | 18.6 | 23.0 | 23.3 |
| `<Message>Message::encode` | 40,000,000 | 19.9 | 20.5 | 21.0 | 24.9 | 25.3 |
| `<Message>Message::encode_unchecked` | 40,000,000 | 17.4 | 18.3 | 18.8 | 23.0 | 24.6 |
| sbe-tool | 40,000,000 | 43.1 | 43.9 | 45.6 | 48.4 | 75.6 |

Single-call timings and why `_from` costs more:
[Every way to write a group](../benchmarks/text-and-groups.md#every-way-to-write-a-group).
`Lazy` and a message inside a message are not measured.
