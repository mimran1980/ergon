# Short text and whole groups

On one Graviton3 core, the 0.1.47 changes cut the median for decoding 20
three-integer entries from 69.3 to 21.6 ns. Reading fixed text and writing short
strings also took less time. Writing 30 texts of 1 to 40 bytes took **2.2 % longer**
on Graviton3 but fell from 202.9 to 55.7 ns on Xeon 6. These are batch means for
in-memory work. [Decoder gains](#reading-a-decoded-message) also vary by workload.
The wire format, results and errors stayed the same.

**Why the work fell.** One group check replaces repeated field checks.
Fixed text loses its byte-by-byte scan over whole words. Many short writes
avoid a library call. The timing tables compare **older builds**. The
0.1.48 tag already has these changes, so it cannot supply the original
"before" code. The pairs below show what survived in the
[Car golden](https://github.com/mimran1980/ergon/blob/main/sbe/tests/golden/car_example.rs).
`// …` marks omitted lines.

## What to call

| Task | Call | Trade-off (lower time or count is better, ns = nanoseconds, s = seconds) |
|---|---|---|
| Every entry of a fixed-size group as values | `bulk_decode_into(&mut vec)` | One length test for the group, and the `Vec` is reused |
| Write fixed-size entries already in a slice | `bulk_add(&entries)` | One copy per entry. Graviton3 median per 20 one-composite entries in batches of 1,000 was 13.7 ns against 19.7 ns for `add_struct` in a loop |
| Build entries from your own types | `add` for a closure per entry or `<group>_from(iter)` for an exact count from an iterator | [Within 3 ns of hand-written code](#every-way-to-write-a-group) per 20 three-integer entries on Graviton3 (batch medians) |
| Write entries that end in strings | `add_struct(&FillsEntry { .. })` | One buffer test per entry. For ten fills with three strings each on Graviton, the comparison reports [18 % fewer instructions](../design-notes/generated-speed.md#writing-strings) and [9 % less time](../design-notes/generated-speed.md#in-time) in an earlier timed build |
| A symbol from a `char[N]` field | `symbol_as_str()` | Finds the padding a word at a time and validates ASCII once |
| Less generated code | `GenerationConfig::lean(..)` | Omits formatting (`Display`, `Debug`), metadata helpers and message dispatch. Car source was 11 % smaller and built alone in 0.86 s versus 1.01 s on Graviton3 |

### Writing a slice of entries

**0.1.48 · `add_struct` once per entry**

{{#include ../../snippets/speed-0.1.48.md:slice}}

**Current · the loop used by `bulk_add`**

{{#include ../../snippets/speed-current.md:slice}}

**Why:** The first method gets one free block at a time. The second
checks room for the slice and pairs its entries with slots. Both APIs
exist in both builds. **Measured** with link-time optimisation on
Graviton for 20 composite entries, 177 versus 114 instructions in 0.1.48
and 175 versus 114 in the later round. Car shows the same choice for
acceleration entries. **Inferred** one region check helps. These counts
do not isolate the earlier 19.7 versus 13.7 ns timing difference.

### Writing a complete entry

**0.1.48 · setter for one string**

{{#include ../../snippets/speed-0.1.48.md:strings}}

**Current · `add_struct` for the whole entry**

{{#include ../../snippets/speed-current.md:strings}}

**Why:** Each setter tests its own end. With all lengths available,
`add_struct` tests room once for the fixed fields, prefixes and data.
Both methods copy the data. Car shows one string. **Measured** on Graviton
for ten fills with three strings each, 1,121 to 915 instructions per
message. **Inferred** fewer buffer tests help. Both methods existed
in 0.1.48, so this is a choice of call.

## What changed

| Operation | How 0.1.47 handles it | Benefit | Cost |
|---|---|---|---|
| Whole group | One length test, then fixed-size chunks. An entry longer than this schema's (a newer writer) takes a second loop with the wire's stride | No test per field | Two loops in the generated code |
| Fixed text | Finds the padding eight bytes at a time. ASCII text is not validated again as UTF-8 | Fewer single-byte steps | The bytes left over from the eight-byte chunks, up to seven, are still checked one by one |
| Var-data (length-prefixed bytes) | For 4 to 64 bytes, copy four chunks that may overlap. Other lengths use `memcpy`, the memory copy routine | One length branch and no `memcpy` call in that range | Small `unsafe` helper. Median time rose 2.2 % for lengths spread over 1 to 40 bytes on Graviton3 |

### Where the work went

The counts below are Callgrind instructions per operation with link-time
optimisation (LTO), before and after the **0.1.47** changes. Lower is
better. A fraction is an average over different inputs. Both later code
excerpts in each pair show the same implementation.

**Whole groups**

**0.1.48 · change already present**

{{#include ../../snippets/speed-0.1.48.md:bulk}}

**Current · same code**

{{#include ../../snippets/speed-current.md:bulk}}

**Why:** A single region check covers the remaining entries. For the
usual size the loop takes fixed chunks (six bytes in Car). A different
wire size selects the other loop. **Measured** on 64-bit Arm for 20
entries, 746 to 193 instructions for three integers and 506 to 148 for
one composite. **Inferred** avoiding per-field checks helps. The tag
cannot show the original loop.

**Fixed text**

**0.1.48 · change already present**

{{#include ../../snippets/speed-0.1.48.md:padding}}

**Current · same code**

{{#include ../../snippets/speed-current.md:padding}}

**Why:** Each full step examines eight bytes of padding. Only the
remainder needs a byte scan. ASCII also needs no second UTF-8 check.
**Measured** on 64-bit Arm, 130.53 to 28.62 instructions per 16-byte
ASCII read. The run does not separate scanning from validation.

**Length-prefixed text**

**0.1.48 · change already present**

{{#include ../../snippets/speed-0.1.48.md:chunks}}

**Current · same code**

{{#include ../../snippets/speed-current.md:chunks}}

**Why:** Four fixed-size copies cover the middle length ranges. The
copies can overlap, but no separate library call is needed there.
**Measured** on 64-bit Arm per 30 strings, 1,326 to 1,126 instructions
for the fixed mix, 1,338.16 to 1,127 for 5 to 12 bytes and 1,322.96 to
1,233.65 for 1 to 40. That last mix still took **2.2 % longer** on
Graviton3. On x86-64 its count rose from 1,211.65 to 1,286.42, yet
the Xeon 6 timing fell. Neither the cause of the slowdown nor the
difference between hosts follows from these counts.

## Measurements

> **What this test is:** one CPU core repeats one codec operation on data already in
> memory, on one machine, with no network. The clock is read around each batch of 1,000
> operations and the time is divided by 1,000. Figures are nanoseconds per operation, so
> lower is better. Built with and without LTO (link-time optimisation); LTO is shown.
>
> **What each row is:** *before* is the code that ergo-sbe generated for the call before
> 0.1.47, *after* includes the change. A blank operation repeats the one above.
>
> - **Decode 20 entries of 3 integers:** `bulk_decode_into` copies a whole group (price,
>   quantity, number of orders) into a `Vec` that is reused.
> - **Decode 20 entries of one composite:** the same call. Each entry is one price level,
>   stored as a composite (a nested struct).
> - **Read 16-byte ASCII text:** the work of `*_as_str` on a 16-byte field that holds a name
>   of 3 to 12 bytes. The 16 bytes are already in hand: finding the field in the message is
>   not timed.
> - **Write 30 texts:** ten entries each hold a 9-byte trade id and two 12-byte order ids in the fixed mix. In the
>   "5 to 12" and "1 to 40" rows the lengths are pseudo-random over 256 messages (7,680
>   texts), and the same 256 messages repeat. A predictor may learn part of that sequence.
>
> **What the columns are:** n counts operations over 20 runs. Percentiles are medians of run percentiles. {{#include ../../snippets/percentiles.md}}

**Code:** the three-integer decode (`bulk_decode_into` also reads composite entries),
then the timer for every operation (`op` is the call, `batch` is 1,000).

```rust,ignore
{{#include ../../../../sbe/benchmarks/benches/fast_groups_bench.rs:ob_bulk_decode}}
```

{{#include ../../snippets/fast-groups-timer.md}}

**Graviton3** (c7g.4xlarge, isolated core, 2026-12-22):

| Operation | Code | n | min | p50 | p99 | p99.99 | max |
|---|---|---|---|---|---|---|---|
| Decode 20 entries of 3 integers | before | 1,000,000,000 | 46.8 | 69.3 | 73.0 | 75.5 | 102.1 |
| | after | 1,000,000,000 | 20.8 | 21.6 | 21.9 | 26.7 | 54.2 |
| Decode 20 entries of one composite | before | 1,000,000,000 | 39.0 | 43.8 | 61.2 | 69.7 | 76.0 |
| | after | 1,000,000,000 | 14.2 | 15.8 | 16.0 | 20.8 | 48.3 |
| Read 16-byte ASCII text | before | 1,000,000,000 | 13.3 | 13.6 | 13.8 | 18.6 | 46.0 |
| | after | 1,000,000,000 | 2.1 | 2.3 | 2.4 | 6.7 | 14.3 |
| Write 30 texts, 9 and 12 bytes | before | 1,000,000,000 | 81.2 | 84.6 | 88.4 | 90.7 | 147.7 |
| | after | 1,000,000,000 | 70.3 | 71.6 | 75.2 | 77.3 | 102.7 |
| Write 30 texts, 5 to 12 bytes | before | 1,000,000,000 | 90.8 | 93.2 | 97.4 | 99.8 | 127.4 |
| | after | 1,000,000,000 | 83.0 | 86.5 | 90.6 | 92.9 | 118.7 |
| Write 30 texts, 1 to 40 bytes | before | 1,000,000,000 | 92.0 | 96.6 | 101.0 | 104.5 | 135.8 |
| | after | 1,000,000,000 | 93.4 | 98.8 | 104.8 | 111.6 | 161.7 |

> **What this test is:** one Intel Xeon 6 core repeats each operation in memory, with no
> network and link-time optimisation on. Compare nanoseconds per operation, averaged over
> 1,000 calls. Lower is better. Every median fell, even for the 1 to 40 byte mix.
>
> **What each row is:** *before* and *after* compare the 0.1.47 change. A blank repeats the operation.
> Decode copies 20 entries (three integers or one nested price level each) into a reusable vector.
> Read extracts a 3 to 12 byte name from a padded field. Write encodes ten sets of three identifiers,
> either 9, 12 and 12 bytes or lengths drawn from the stated range over 256 messages.
>
> **What the columns are:** n counts operations. Min and max are extreme batch means. p50 is the median
> and p99 the 99th percentile, each summarised by its median across runs. See below for the missing p99.99.

**Code:** the write call of the last six lines:

```rust,ignore
{{#include ../../../../sbe/benchmarks/benches/fast_groups_bench.rs:trades_add_text}}
```
*(From [`fast_groups_bench.rs`](https://github.com/mimran1980/ergon/blob/main/sbe/benchmarks/benches/fast_groups_bench.rs).)*

**Xeon 6** (c8i.4xlarge, pinned but not isolated, 2026-12-22):

| Operation | Code | n | min | p50 | p99 | max |
|---|---|---|---|---|---|---|
| Decode 20 entries of 3 integers | before | 40,000,000 | 28.0 | 35.4 | 43.5 | 228.1 |
| | after | 40,000,000 | 14.1 | 14.1 | 21.7 | 50.4 |
| Decode 20 entries of one composite | before | 40,000,000 | 20.6 | 27.3 | 35.3 | 59.6 |
| | after | 40,000,000 | 11.8 | 11.8 | 19.4 | 44.7 |
| Read 16-byte ASCII text | before | 40,000,000 | 7.6 | 7.9 | 11.1 | 39.8 |
| | after | 40,000,000 | 1.4 | 1.5 | 1.7 | 32.2 |
| Write 30 texts, 9 and 12 bytes | before | 40,000,000 | 57.9 | 65.9 | 74.0 | 177.7 |
| | after | 40,000,000 | 43.0 | 46.5 | 55.2 | 195.8 |
| Write 30 texts, 5 to 12 bytes | before | 40,000,000 | 124.2 | 134.3 | 146.4 | 280.1 |
| | after | 40,000,000 | 49.5 | 52.4 | 60.5 | 136.3 |
| Write 30 texts, 1 to 40 bytes | before | 40,000,000 | 189.2 | 202.9 | 224.9 | 316.7 |
| | after | 40,000,000 | 54.8 | 55.7 | 64.7 | 140.2 |

- One sample is the mean of 1,000 operations, so a max is the slowest batch, not
  the slowest call. No max was traced to a cause: they are unexplained.
- Xeon 6 has no p99.99: its runs are 2,000 samples each, too few to tell p99.99
  from the max. The Graviton3 runs are 50,000 samples. The raw files print the
  max in that column for every run of 2,000 samples.
- Runs alternate before, after, after, before: 20 pairs per row. The percentiles
  are medians over the runs. "After" had the lower p50 in all 20 pairs of
  every row except 1 to 40 bytes on Graviton3, where it won 3 of 20.
- Arms the change should not touch (iterating a group, composite entries, text
  of constant length) moved by less than 1 % with LTO on both hosts.
- The cause of the larger Xeon gain for length-prefixed data is unresolved.

Every run: [Graviton3](https://github.com/mimran1980/ergon/blob/main/bench-results/fast-groups/graviton3.tsv),
[Xeon 6](https://github.com/mimran1980/ergon/blob/main/bench-results/fast-groups/xeon6.tsv).
Set `FAST_GROUPS_PERCENTILES=1` for percentile reporting. To select just the
bulk read, set `FAST_GROUPS_ARM=ob/decode/bulk_decode_into`. Then run
`cargo bench -p ergo-sbe-benchmarks --bench fast_groups_bench`.

## Reading a decoded message

The 0.1.47 decoder changes reuse earlier checks. The table pairs each
change with the code that benefits. Callers get the same values and errors.

| What changed | Where it helps |
|---|---|
| A group entry and the length of its first string are tested together, and so are the end of a string and the next string's length | Groups whose entries hold strings |
| No overflow test on a sum that the slice length already bounds. A 64-bit length keeps its test | Every var-data getter |
| The template id and the schema id are one compare | `try_decode` |
| An enum of exactly 0 and 1 is one range test. Other values still read as `NullVal` | Sides and flags |
| `entry_at` tests only the index | Picking entries out of a group |

> **What this test is:** one CPU core decodes the same message in memory again and again and
> reads its fields. No network. Figures are nanoseconds per message, so lower is better.
> **Each sample is the mean of a batch of 1,000 decodes**, so p99 is the slow end of the
> batch means and a max is the slowest batch, not the slowest call.
>
> **What each row is:** *before* is ergo-sbe without the decoder changes in the table above,
> *after* is with them.
>
> - **The message.** L2 (level 2) book: 20 price levels with bid or ask side. Integer book: 20 entries of three
>   integers. Trades: 10 fills of three strings each. Ticker: fixed fields and one symbol.
> - **How it is read.** *Getters* read any field in any order. *`into_*`* goes through the
>   message in wire order. The *memoized decoder* keeps the positions it has found.
>   *`bulk_decode_into`* copies the whole group into a `Vec` in one call, and *collect the
>   iterator* fills the same `Vec` entry by entry.
> - **`try_decode`** checks the header and fixed block. Use **`decode_unchecked`** only on proven
>   frames. Both ticker tests then read every field.
> - **Four readers:** one reads the top two levels, one looks up a level by index, one adds
>   the quantity mantissas and exponents as a checksum and one counts bids. For trades,
>   the four read the last price, volume, seller ids and trade ids. With `into_*` each
>   reader decodes the message afresh. *One ordered pass* does all four jobs in one
>   walk through the message.
>
> **What the columns are:** n is the number of messages decoded. {{#include ../../snippets/percentiles.md}}
> Percentiles are medians over the runs, min and max are over all of them. No max was
> traced to a cause: they are unexplained.

**Code:** one reader with getters, then four readers of one message. Each `tr_…_ra`
function walks the ten fills for one answer:

```rust,ignore
{{#include ../../../../sbe/benchmarks/benches/fast_groups_bench.rs:trades_decode_accessors}}
```

```rust,ignore
{{#include ../../../../sbe/benchmarks/benches/fast_groups_bench.rs:trades_shared_random}}
```
*(From [`fast_groups_bench.rs`](https://github.com/mimran1980/ergon/blob/main/sbe/benchmarks/benches/fast_groups_bench.rs).)*

Graviton3 (c7g.4xlarge, isolated core, 2026-12-22), link-time optimisation on, 10 runs per
build in alternating order. Blank cells repeat the read above.

| Read | Code | n | min | p50 | p99 | p99.99 | max |
|---|---|---|---|---|---|---|---|
| L2 book, `into_*` | before | 500,000,000 | 36.6 | 37.4 | 37.6 | 41.3 | 68.6 |
| | after | 500,000,000 | 32.1 | 32.4 | 32.5 | 36.4 | 63.6 |
| L2 book, getters | before | 500,000,000 | 35.9 | 36.2 | 36.4 | 40.5 | 65.4 |
| | after | 500,000,000 | 31.4 | 31.6 | 31.8 | 35.9 | 62.6 |
| L2 book, memoized decoder | before | 500,000,000 | 35.1 | 35.8 | 36.0 | 40.2 | 65.9 |
| | after | 500,000,000 | 31.3 | 31.6 | 31.8 | 35.8 | 63.1 |
| L2 book, `bulk_decode_into` | before | 500,000,000 | 14.9 | 15.6 | 15.7 | 19.6 | 48.5 |
| | after | 500,000,000 | 14.9 | 15.9 | 16.0 | 19.8 | 38.6 |
| Integer book, `bulk_decode_into` | before | 500,000,000 | 20.4 | 21.4 | 21.8 | 25.5 | 38.9 |
| | after | 500,000,000 | 20.3 | 21.2 | 21.6 | 25.5 | 54.5 |
| Integer book, collect the iterator | before | 500,000,000 | 23.8 | 24.9 | 25.1 | 29.0 | 57.0 |
| | after | 500,000,000 | 22.5 | 24.1 | 24.4 | 28.2 | 45.5 |
| Trades, `into_*` | before | 500,000,000 | 70.3 | 72.3 | 74.8 | 76.8 | 103.9 |
| | after | 500,000,000 | 62.9 | 63.4 | 66.0 | 68.0 | 95.0 |
| Trades, getters | before | 500,000,000 | 74.5 | 76.1 | 78.7 | 80.5 | 108.0 |
| | after | 500,000,000 | 62.5 | 63.8 | 66.4 | 68.0 | 94.5 |
| Trades, memoized decoder | before | 500,000,000 | 72.0 | 76.0 | 78.6 | 80.4 | 107.3 |
| | after | 500,000,000 | 63.0 | 63.8 | 66.3 | 68.5 | 95.5 |
| Ticker, `try_decode` | before | 500,000,000 | 4.2 | 4.3 | 4.4 | 7.8 | 21.7 |
| | after | 500,000,000 | 3.8 | 3.8 | 3.9 | 7.4 | 36.2 |
| Ticker, `decode_unchecked` | before | 500,000,000 | 3.3 | 3.4 | 3.5 | 7.1 | 37.2 |
| | after | 500,000,000 | 3.2 | 3.3 | 3.4 | 6.7 | 14.5 |
| L2 book, four readers, getters | before | 500,000,000 | 41.8 | 44.8 | 46.7 | 49.1 | 74.4 |
| | after | 500,000,000 | 36.9 | 38.3 | 38.6 | 42.5 | 71.1 |
| L2 book, four readers, memoized decoder | before | 500,000,000 | 42.5 | 44.7 | 46.7 | 49.1 | 78.0 |
| | after | 500,000,000 | 36.4 | 37.4 | 37.7 | 41.7 | 69.9 |
| L2 book, four readers, `into_*` | before | 500,000,000 | 39.4 | 40.2 | 41.5 | 44.5 | 72.6 |
| | after | 500,000,000 | 36.5 | 37.2 | 37.3 | 41.5 | 68.2 |
| L2 book, four readers, one ordered pass | before | 500,000,000 | 29.7 | 30.1 | 30.3 | 34.1 | 62.3 |
| | after | 500,000,000 | 27.4 | 28.6 | 28.7 | 32.6 | 51.3 |
| Trades, four readers, getters | before | 500,000,000 | 230.8 | 236.5 | 239.7 | 246.1 | 270.3 |
| | after | 500,000,000 | 185.6 | 186.5 | 189.4 | 193.0 | 221.4 |
| Trades, four readers, memoized decoder | before | 500,000,000 | 238.5 | 243.5 | 246.8 | 251.0 | 278.5 |
| | after | 500,000,000 | 185.1 | 186.2 | 189.2 | 194.4 | 238.6 |
| Trades, four readers, `into_*` | before | 500,000,000 | 226.3 | 228.5 | 231.5 | 235.5 | 257.8 |
| | after | 500,000,000 | 191.4 | 192.8 | 195.8 | 198.7 | 224.6 |
| Trades, four readers, one ordered pass | before | 500,000,000 | 64.5 | 66.3 | 68.7 | 70.7 | 97.3 |
| | after | 500,000,000 | 59.7 | 61.3 | 63.7 | 65.8 | 92.7 |

- p99 fell on 18 of the 19 reads, by 0.7 to 23 %. `bulk_decode_into` on the L2 book
  rose by 1.6 % with LTO and fell by 2.6 % without; it executes two instructions
  fewer in both.
- On an Intel Xeon 8488C (c7i.2xlarge, pinned but not isolated, 6 runs a side) p99
  moved by between +0.2 % and -22.9 %, and every row executes fewer instructions.
- A memoized decoder re-reads a tail it already knows in half the time or less
  (Criterion means, Graviton3).
- The first read of a message's last tail through the plain decoder took 44 %
  longer in one Criterion benchmark of the new build. The old build slows by about as much
  when only its function alignment changes. Code placement could explain the difference.

Every run: [Graviton3](https://github.com/mimran1980/ergon/blob/main/bench-results/fast-groups/graviton3-decode.tsv),
[Xeon 8488C](https://github.com/mimran1980/ergon/blob/main/bench-results/fast-groups/xeon8488c-decode.tsv).

### Which decoder checks changed

The 0.1.47 reader comparison above predates both excerpts in each pair.
Callgrind counted 64-bit Arm instructions per message with link-time
optimisation. Lower is better. These totals cover all the decoder changes.

**Side flags in the level-2 book**

**0.1.48 · change already present**

{{#include ../../snippets/speed-0.1.48.md:flag}}

**Current · same code**

{{#include ../../snippets/speed-current.md:flag}}

**Why:** For a two-value field, one range test accepts either declared
byte. Unknown values still map to `NullVal`. **Measured** for 20 levels,
451 to 405 instructions in wire order and 442 to 396 with getters or
memoization. With four readers, getters and memoization went from 484 to
447, four wire-order reads from 505 to 486 and one ordered pass from
389 to 378. **Inferred** a cheaper flag test helps each loop. Bulk
decoding used 148 then 146 instructions, yet its p99 rose 1.6 %. The
cause of that rise is unknown.

**Trades and ticker strings**

**0.1.48 · change already present**

{{#include ../../snippets/speed-0.1.48.md:length}}

**Current · same code**

{{#include ../../snippets/speed-current.md:length}}

**Why:** A 32-bit length plus a valid slice offset fits on a 64-bit host.
The reader can omit an overflow branch but still tests the end against the
buffer. Wider lengths keep the overflow check. **Measured** for ten fills,
785 to 657 instructions with getters or memoization and 713 to 630 in wire
order. With four readers the counts were 1,938 to 1,394 for getters or
memoization, 1,808 to 1,476 for four wire-order reads and 609 to 529 for
one pass. **Inferred** repeated walks give more chances to avoid checks.
The counts cannot isolate the effect of each check.

For the ticker the checked read went from 59 to 55 instructions and the
unchecked read from 45 to 43. The [later header change](../design-notes/generated-speed.md#checking-the-header)
is a separate experiment. For the integer book, bulk decoding went from
193 to 190 and collecting from 340 to 337. Neither 0.1.48 nor the current
output contains the original ID and index checks. The cause of each small
difference cannot be established from this pair.

## Every way to write a group

> **What this test is:** one CPU core writes the same message into a buffer in memory, in a
> different way in each row. Each of 20 entries holds two signed 64-bit integers and one unsigned 32-bit count (412 bytes per message).
> No network. Every method writes the same bytes from the same data, checked before timing.
> Lower is better. `add` and `add_struct` both took 17.0 ns per message in batches, against 17.4 ns by hand.
>
> **What each row is:**
>
> - **nothing (clock only):** an empty call, which shows what the clock itself costs.
> - **By hand:** plain Rust slice writes after one length test, the figure to get close to.
> - **`add`, `add_struct`, `bulk_add`:** one closure an entry, one struct an entry, or the
>   whole slice of structs in one call.
> - **`levels_unknown_size`:** the count is written after the last entry.
> - **`levels_from(iter)`, `BookSnapshotMessage::encode`:** the entries come from an iterator,
>   or the whole message is one value.
> - **`start_entry`:** the caller opens each entry and sets its fields, with no closure.
> - **sbe-tool:** the Rust code of the reference generator.
> - **Unchecked:** the same calls on the `unsafe` tier, where the caller promises that the
>   whole frame fits and the count is exact. The combined row's max belongs to `add_struct` (see below).
>
> **What the columns are:** *Instructions* counts CPU instructions per message (blank for the clock),
> separately from time in nanoseconds (ns). *Mean cost* is the median of 40,000 batch means of 1,000 calls. *min to max* are
> single calls, each timed alone, n = 20,000,000 per row, and include the clock's own 29 ns,
> the first row. {{#include ../../snippets/percentiles.md}}

**Code:** the `add` row. For the single calls the
[timer above](#measurements) runs with a `batch` of 1:

{{#include ../../snippets/group-add.md}}

Link-time optimisation on, Graviton3 (c7g.4xlarge, isolated core, 2026-12-22), 20 runs per row, pooled:

| Write with | Instructions | Mean cost, ns | min | p50 | p99 | p99.99 | max |
|---|---|---|---|---|---|---|---|
| nothing (clock only) | | 0.4 | 29 | 29 | 31 | 31 | 19,415 |
| By hand | 149 | 17.4 | 44 | 46 | 48 | 48 | 11,412 |
| `add` | 157 | 17.0 | 43 | 46 | 47 | 50 | 4,870 |
| `add_struct` | 157 | 17.0 | 43 | 46 | 47 | 48 | 4,952 |
| `bulk_add` | 162 | 17.8 | 45 | 48 | 49 | 50 | 10,871 |
| `levels_unknown_size` | 287 | 19.2 | 46 | 48 | 50 | 58 | 19,087 |
| `levels_from(iter)` | 262 | 20.2 | 49 | 52 | 53 | 54 | 20,365 |
| `BookSnapshotMessage::encode` | 272 | 20.5 | 49 | 52 | 54 | 55 | 31,736 |
| `start_entry` | 196 | 20.8 | 49 | 50 | 52 | 53 | 11,412 |
| sbe-tool | 585 | 43.9 | 72 | 75 | 78 | 79 | 19,169 |
| Unchecked `add`, `add_struct` | 146 | 16.4 | 43 | 46 | 47 | 47 | 19,530 |
| Unchecked `bulk_add` | 156 | 17.8 | 44 | 47 | 49 | 49 | 4,968 |
| Unchecked `levels_from(iter)` | 163 | 18.5 | 44 | 47 | 49 | 50 | 19,989 |
| `BookSnapshotMessage::encode_unchecked` | 162 | 18.3 | 45 | 47 | 49 | 50 | 4,821 |

- **`_from` and the holder cost about 3 ns more than `add` in this run.** The checked writer
  tracked both remaining blocks and iterator items to catch an extra item (`GroupFull`).
  The unchecked writer trusted `len()`. Its combined row has two distinct single-call maxima
  in the [saved results](https://github.com/mimran1980/ergon/blob/main/bench-results/fast-groups/graviton3-group-methods.tsv), 11,493.4 ns for `add` and 19,529.7 ns for `add_struct`.
- Later generators step the iterator and the blocks with one counter, and still return
  `GroupFull`: `levels_from` takes 161 instructions, the holder 160 and
  `levels_unknown_size` 250 on Graviton. The times are still those of this run.
- `add`, `add_struct` and `bulk_add` were given the constant count 20, which lets
  the compiler unroll the loop. `_from` and the holder take the count from the
  iterator at run time.
- **Host stalls could explain the maxima.** Three isolated cores watched for a
  minute stopped together every 4 ms, for 2 to 4 µs and once for 46 µs. The guest
  counted at most 8 interrupts per core. Even the clock-only row has long delays.
  No trace identifies the cause of each slow call.

### Writing levels from an iterator

**Before · 0.1.48**

{{#include ../../snippets/speed-0.1.48.md:iterator}}

**After · current**

{{#include ../../snippets/speed-current.md:iterator}}

**Why:** The checked writer used to ask for the next block separately
for each item. Now the loop pairs each item with its slot. It still counts
an extra item and reports an error. **Measured** on Graviton with LTO,
the later round took `levels_from` from 230 to 161 instructions for
20 levels and the whole-message writer from 239 to 160. Car shows the
corresponding acceleration group. **Inferred** the compiler can use
one loop counter. The unknown-size writer went from 252 to 250.
It does not use this loop, so that reduction is unexplained.
The older timing table starts earlier still.

### Reading levels

> **What this test is:** one core reads a 412-byte message in memory and sums price,
> quantity and order count for all 20 entries. No network. Lower is better. The checked
> `levels()` read took 21.0 ns per message in batches, against 14.7 by hand and 29.2 for sbe-tool.
>
> **What each row is:** *By hand* is plain Rust slice reads after one length test.
> `decode_unchecked` skips the tests of the frame, `try_decode` makes them. `levels()`
> leaves the decoder free for other reads, `into_levels()` uses it up and goes on in wire
> order. *sbe-tool* is the Rust code of the reference generator.
>
> **What the columns are:** instructions per message and time in nanoseconds. *Mean cost* is the median of
> 40,000 batch means (1,000 calls each). Min to max cover 20,000,000 single calls per row including the clock's 29 ns.

**Code:** the `try_decode`, then `levels()` row:

```rust,ignore
{{#include ../../../../sbe/benchmarks/benches/fast_groups_bench.rs:ob_decode_random}}
```
*(From [`fast_groups_bench.rs`](https://github.com/mimran1980/ergon/blob/main/sbe/benchmarks/benches/fast_groups_bench.rs).)*

> {{#include ../../snippets/percentiles.md}}
> Host stalls are a possible reason for the maxima. The cause of each is unknown.

Graviton3 (c7g.4xlarge, isolated core, 2026-12-22), link-time optimisation on, 20 runs per row, pooled.

| Read with | Instructions | Mean cost, ns | min | p50 | p99 | p99.99 | max |
|---|---|---|---|---|---|---|---|
| By hand | 178 | 14.7 | 41 | 45 | 47 | 50 | 12,460 |
| `decode_unchecked`, then `levels()` | 228 | 20.1 | 47 | 50 | 52 | 54 | 13,492 |
| `try_decode`, then `levels()` | 241 | 21.0 | 48 | 51 | 53 | 55 | 4,796 |
| `try_decode`, then `into_levels()` | 254 | 21.8 | 48 | 51 | 53 | 54 | 32,145 |
| sbe-tool | 409 | 29.2 | 55 | 61 | 64 | 65 | 12,501 |

These figures predate the [decoder change](#reading-a-decoded-message),
which took three instructions off each `try_decode` row. The change was
already present in 0.1.48. These excerpts cannot isolate its cost.

The other message shapes (one composite per entry, var-data in entries, a group
inside a group) are in the
[pooled results](https://github.com/mimran1980/ergon/blob/main/bench-results/fast-groups/graviton3-group-methods.tsv).
Every method here has a maximum instruction count that CI enforces on x86-64 and
aarch64: see
[instruction ceilings](https://github.com/mimran1980/ergon/blob/main/sbe/BENCHMARKS.md#instruction-ceilings).

## Tried and not kept

The discarded versions are absent from both 0.1.48 and current output.
Their experimental results below cannot be reproduced from this pair.

> **What this table is:** changes to the generator that were tried and dropped, not one
> test. A figure compares the same benchmarks with the change and without it.
>
> **What each row is:** one idea, and what it did. "Already so" was read from the assembly of
> the benchmark functions, built with link-time optimisation for 64-bit Arm (aarch64).
> An arm is one implementation. Less time or fewer instructions is better, provided the
> result stays correct. `memcpy` copies bytes. A branch selects a path at run time.

| Idea | Result |
|---|---|
| Merge bounds checks per message, load whole blocks | Already so: one check covers the fixed block, and the compiler joins neighbouring loads and stores |
| Branch-free optional fields | Already so: the null test compiles to a conditional select |
| One branch for a string's maximum and end tests | 5 to 226 % slower on arms that use the getters: the compiler could no longer drop repeated walks |
| Count the entries of a whole-group decode from the header instead of dividing | No gain, or 41 % slower: the compiler stopped using one copy |
| Setters on entries with var-data write through one fixed-size block | 7 % faster on that arm, below the 10 % bar set beforehand, and it needs more `unsafe` |
| Var-data copy with a branch per size class (4, 8 and 16 bytes) | 27 % slower than `memcpy` on Graviton3 for lengths of 1 to 40 bytes |
| The four-chunk copy with checked slices | 11 % more instructions than calling `memcpy`: the checks stay |
| The four-chunk copy in fixed text setters | No gain on Graviton2, 10 % slower on Graviton3 |
| First attempt at one counter in checked `<group>_from` | 18.2 ns instead of 19.9 per 20 entries on Graviton3, but items past the iterator's `len()` were dropped silently. Only the unchecked tier can assume an exact count. The [later checked design](../design-notes/generated-speed.md#the-last-round) detects extra items |

## Ideas from other formats

Each row pairs a library's technique with what the SBE wire layout permits.
Use this to choose an access pattern. These libraries were not timed against
each other here.

| Library | Idea | Here |
|---|---|---|
| [zerocopy](https://docs.rs/zerocopy/latest/zerocopy/trait.FromBytes.html) | One length test, then view the bytes as a slice of structs | The new whole-group decode. The entries are copied out, because SBE allows a longer entry on the wire |
| [FlatBuffers](https://flatbuffers.dev/internals/) | Structs are stored inline at fixed offsets | Use fixed offsets within an SBE block. Use the sender's block length to find the next part |
| [Cap'n Proto](https://capnproto.org/encoding.html) | Bitwise exclusive OR (XOR) with the default stores a default field as zero | SBE fixes the wire format, so this would change the bytes |
| [rkyv](https://rkyv.org/) | Validate once, then use unchecked access | `try_decode` checks identifiers and fixed bounds. `verify` checks structure. Use `decode_unchecked` only if you meet its [full contract](../core-concepts/trust-boundary.md#the-unchecked-decoder) |
