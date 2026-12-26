# Short text and whole groups

Three operations are faster since 0.1.47 on the workloads measured below:
decoding a whole group, reading a fixed text field, and writing short text. One
workload is slower: texts of widely mixed length on Graviton3, by 2.2 %. The wire
format, the results and the errors are the same.
[Reading a decoded message](#reading-a-decoded-message) is faster too, most of all
when several readers share one message whose group entries hold strings.

## What to call

| You want | Call | Why |
|---|---|---|
| Every entry of a fixed-size group as values | `bulk_decode_into(&mut vec)` | One length test for the group, and the `Vec` is reused |
| To write entries you already hold as structs | `bulk_add(&entries)` | One copy per entry. With a one-composite entry, 13.7 ns for 20 against 19.7 for `add_struct` in a loop |
| To write entries you build from your own types | `add` in a loop, or `<group>_from(iter)` | [Within 3 ns of hand-written code](#every-way-to-write-a-group) for 20 entries |
| To write entries that end in strings | `add_struct(&FillsEntry { .. })` | One buffer test for the whole entry. [18 % fewer instructions](../design-notes/generated-speed.md) than `add` with three strings, and [9 % less time](../design-notes/generated-speed.md#in-time) |
| A symbol from a `char[N]` field | `symbol_as_str()` | Finds the padding a word at a time and validates ASCII once |
| Less generated code | `GenerationConfig::lean(..)` | No `Display`, `Debug` or dispatch. The Car codec is 11 % smaller in source and builds alone in 0.86 s, not 1.01 s (Graviton3) |

## What changed

| Change | How it works now | Pro | Con |
|---|---|---|---|
| Whole group | One length test, then fixed-size chunks. An entry longer than this schema's (a newer writer) takes a second loop with the wire's stride | No test per field | Two loops in the generated code |
| Fixed text | Finds the padding eight bytes at a time. ASCII text is not validated again as UTF-8 | Fewer single-byte steps | The bytes left over from the eight-byte chunks, up to seven, are still checked one by one |
| Var-data copy | 4 to 64 bytes are four chunks that may overlap, so the length costs one branch. Other lengths call `memcpy` | No call for names and ids | Small `unsafe` helper. Slower by 2.2 % for lengths spread over 1 to 40 bytes on Graviton3 |

## Measurements

Nanoseconds per operation, both profiles measured, LTO shown. The var-data rows
write ten entries of three texts each. In the "5 to 12" and "1 to 40" rows the
lengths are pseudo-random over 256 messages (7,680 texts), and the same 256
messages repeat. A predictor may learn part of that sequence.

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
- The "Read 16-byte ASCII text" row times the work of `*_as_str` on 16 bytes already
  in hand. It leaves out finding the field in the message.
- Runs alternate before, after, after, before: 20 pairs per row. The percentiles
  are medians over the runs. "After" had the lower p50 in all 20 pairs of
  every row except 1 to 40 bytes on Graviton3, where it won 3 of 20.
- Arms the change should not touch (iterating a group, composite entries, text
  of constant length) moved by less than 1 % with LTO on both hosts.
- Why the var-data gain is so much larger on the Xeon was not traced. A
  difference between the two platforms' `memcpy` is one possible reason.

Every run: [Graviton3](https://github.com/mimran1980/ergon/blob/main/bench-results/fast-groups/graviton3.tsv),
[Xeon 6](https://github.com/mimran1980/ergon/blob/main/bench-results/fast-groups/xeon6.tsv).
To repeat one row, set `FAST_GROUPS_PERCENTILES=1` and
`FAST_GROUPS_ARM=ob/decode/bulk_decode_into`, then run
`cargo bench -p ergo-sbe-benchmarks --bench fast_groups_bench`.

## Reading a decoded message

Since 0.1.47 the generated decoders skip tests that an earlier test already
proves. Nothing to call or change: values and errors are the same.

| What changed | Where it helps |
|---|---|
| A group entry and the length of its first string are tested together, and so are the end of a string and the next string's length | Groups whose entries hold strings |
| No overflow test on a sum that the slice length already bounds. A 64-bit length keeps its test | Every var-data getter |
| The template id and the schema id are one compare | `try_decode` |
| An enum of exactly 0 and 1 is one range test. Other values still read as `NullVal` | Sides and flags |
| `entry_at` tests only the index | Picking entries out of a group |

Nanoseconds per message. **Each sample is the mean of a batch of 1,000 decodes**,
so p99 is the slow end of the batch means and a max is the slowest batch, not the
slowest call. Graviton3 (c7g.4xlarge, isolated core, 2026-12-22), LTO, 10 runs a
side in alternating order. Percentiles are medians over the runs, min and max are
over all of them. No max was traced to a cause: they are unexplained.

- **L2 book:** 20 levels, each with a side. **Integer book:** 20 entries of three
  integers. **Trades:** 10 fills of three strings each. **Ticker:** fixed fields
  and one symbol.
- **Four readers:** four functions each read what they need from one decoded message.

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
  when only its function alignment changes, so this is code placement.

Every run: [Graviton3](https://github.com/mimran1980/ergon/blob/main/bench-results/fast-groups/graviton3-decode.tsv),
[Xeon 8488C](https://github.com/mimran1980/ergon/blob/main/bench-results/fast-groups/xeon8488c-decode.tsv).

## Every way to write a group

One message with 20 entries of `i64`, `i64`, `u32` (412 bytes). Every method
writes the same bytes from the same data, checked before timing. LTO on,
Graviton3 (c7g.4xlarge, isolated core, 2026-12-22), 20 runs per row, pooled.

- **Mean cost:** the median of 40,000 batches of 1,000 calls.
- **Single calls:** each call timed alone, n = 20,000,000 per row. Every figure
  includes the clock's own 29 ns, the first row.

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

- **`_from` and the holder cost about 3 ns more** because the checked tier
  compares two counters per entry: the blocks left and the iterator. That is how
  an iterator that yields more than its `len()` becomes `GroupFull`. The unchecked
  tier trusts `len()` and compares one.
- Later generators write `levels_from` in 230 instructions, the holder in 239 and
  `levels_unknown_size` in 252 on Graviton; the times are still those of this run.
- `add`, `add_struct` and `bulk_add` were given the constant count 20, which lets
  the compiler unroll the loop. `_from` and the holder take the count from the
  iterator at run time.
- **Each max is the machine, not the codec.** Three isolated cores watched for a
  minute stopped together every 4 ms, for 2 to 4 µs and once for 46 µs. The guest
  counted 8 interrupts at most on each in that minute, so the stops come from
  outside the virtual machine. The clock row has them too.

Reading the same message, summing every field:

| Read with | Instructions | Mean cost, ns | min | p50 | p99 | p99.99 | max |
|---|---|---|---|---|---|---|---|
| By hand | 178 | 14.7 | 41 | 45 | 47 | 50 | 12,460 |
| `decode_unchecked`, then `levels()` | 228 | 20.1 | 47 | 50 | 52 | 54 | 13,492 |
| `try_decode`, then `levels()` | 241 | 21.0 | 48 | 51 | 53 | 55 | 4,796 |
| `try_decode`, then `into_levels()` | 254 | 21.8 | 48 | 51 | 53 | 54 | 32,145 |
| sbe-tool | 409 | 29.2 | 55 | 61 | 64 | 65 | 12,501 |

These figures predate the [decoder change](#reading-a-decoded-message), which takes three
instructions off each `try_decode` row.

The other message shapes (one composite per entry, var-data in entries, a group
inside a group) are in the
[pooled results](https://github.com/mimran1980/ergon/blob/main/bench-results/fast-groups/graviton3-group-methods.tsv).
Every method here has a maximum instruction count that CI enforces on x86-64 and
aarch64: see
[instruction ceilings](https://github.com/mimran1980/ergon/blob/main/sbe/BENCHMARKS.md#instruction-ceilings).

## Tried and not kept

"Already so" was read from the assembly of the benchmark functions, built with
LTO for aarch64.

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
| One counter in the checked `<group>_from` | 18.2 ns instead of 19.9 on Graviton3 for 20 entries, but entries past the iterator's `len()` were dropped with no error. The unchecked tier uses it |

## Ideas from other formats

| Library | Idea | Here |
|---|---|---|
| [zerocopy](https://docs.rs/zerocopy/latest/zerocopy/trait.FromBytes.html) | One length test, then view the bytes as a slice of structs | The new whole-group decode. The entries are copied out, because SBE allows a longer entry on the wire |
| [FlatBuffers](https://flatbuffers.dev/internals/) | Structs are stored inline at fixed offsets | The same as an SBE block |
| [Cap'n Proto](https://capnproto.org/encoding.html) | Fields are stored XORed with their default, so a default field is zero | Not possible: the SBE wire format is fixed |
| [rkyv](https://rkyv.org/) | Validate once, then use unchecked access | `verify` and the `unsafe` `*_unchecked` tier. Safe calls keep their checks |
