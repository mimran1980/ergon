# Iterator groups and message holders

Write a whole group from an iterator, or a whole message from one value.

## What to call

Replace `<group>` and `<Message>` with the generated names. `iter` supplies
entries and `f` is the closure that writes them. Var-data is length-prefixed
text or bytes.

| What you have | How to encode it |
|---|---|
| A slice of fixed-size entries | `bulk_add(&entries)` writes the slice in one call |
| Your own types and a known count | Loop over `add` to set fields in a closure or `add_struct` to pass one complete entry |
| Entries that end in strings | `add_struct`: the entry struct borrows each string, and one test covers the entry |
| An iterator that knows its length | `<group>_from(iter)` uses that length. Add a closure for entries with tails |
| A whole message as one value | `<Message>Message { .. }.encode(buf)` |
| Count unknown until the end | `<group>_unknown_size(f)` writes the final count after the closure |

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

On the checked encoder, `numInGroup` is the wire entry count. Its maximum
limits the iterator length. Each mismatch below gives an encoding error.

| Iterator count problem | Error variant |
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
var-data field. `len()` gives the byte count including the header without walking any group.

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_group_holder}}
```
*(From `samples/sbe-feature-tour`, compiled and run in that crate's tests.)*

| Holder decision | What to expect |
|---|---|
| Pro | One value to size, claim and encode. Your own types need no `Vec` |
| Cost in the [Graviton3 run](#what-it-costs) | 20.5 ns per 20-entry message against 17.0 ns for `add` (median batch means, older generator) |
| Not generated | When a group's entries carry var-data or nested groups, or a field owns [the first `_from` name](#group_fromiter) |
| Name taken | The holder adds `Message` until its name is free: `BookMessageMessage` |

## `<var_data>_from(source)`

A message's var-data stage takes any `sbe_rt::VarData`. Choose a source by
where the bytes come from. `len` counts payload bytes before the writer runs.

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

> **What this test is:** one CPU core writes the same message, 20 entries of three integers,
> into a buffer in memory, in a different way in each row. No network. Figures are
> nanoseconds per message, so lower is better. Each sample is the **mean of a batch** of
> 1,000 encodes, 40,000 batches a row, so a max is the slowest batch, not the slowest call.
>
> **What each row is:** *By hand* is plain Rust slice writes after one length test. *sbe-tool*
> is the Rust code of the reference generator. The other rows are the calls in
> [What to call](#what-to-call). `add` writes one entry at a time, `bulk_add` takes a slice,
> `_unknown_size` fills in the count afterwards, `_from` uses the iterator's count and
> `encode` writes a whole holder. *Unchecked* requires proof of buffer size and entry count.
>
> **What the columns are:** n is the number of messages written.
> {{#include ../../snippets/percentiles.md}}

**Code:** the `add` row, then the timer around every call (`op` is the call, `batch` is
1,000):

{{#include ../../snippets/group-add.md}}

{{#include ../../snippets/fast-groups-timer.md}}

Graviton3 (c7g.4xlarge, isolated core, 2026-12-22), link-time optimisation on.
Idle cores stopped for 2 to 46 microseconds at a time. Such pauses could
explain slow batches. The cause of each maximum is unknown.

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

For this message, `add` took 17.0 ns at the median against 20.2 ns for the
checked iterator and 43.9 ns for sbe-tool. The generator later changed its
iterator loop. These batch figures cannot predict its current cost.
Single-call timings and the earlier difference are in
[Every way to write a group](../benchmarks/text-and-groups.md#every-way-to-write-a-group).
`Lazy` and a message inside a message are not measured.

### What changed in the checked loop

Car's generated acceleration writer illustrates the fixed-size loop.
The counts are for a book of 20 three-integer entries, with link-time
optimisation. These builds are later than the timing table.

**Before · 0.1.48**

{{#include ../../snippets/speed-0.1.48.md:iterator}}

**After · current**

{{#include ../../snippets/speed-current.md:iterator}}

**Why:** The old checked loop asked for space at every `add_struct`.
Only unchecked writes paired items and slots directly. Now both use
`zip`. The checked loop counts items before pairing so it can still
reject an extra one. **Measured** on Graviton, the checked iterator
went from 230 to 161 instructions per message, the holder from 239 to
160. **Inferred** the compiler can advance both inputs with one counter.
[The same comparison on x86-64](../design-notes/generated-speed.md#writing-from-an-iterator)
also found fewer instructions.
