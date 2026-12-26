# How close generated code gets to hand-written code

**Generated getters come close to hand-written code when the compiler can see which
tests are the same.** It needs one test for a whole version of the schema, one for a
whole group and one for a whole entry.

SBE (Simple Binary Encoding) puts numbers at fixed offsets, then repeating groups,
then strings with a length in front. A decoder must accept frames from an older or a
newer schema, so offsets are fixed but *sizes are not*: the frame says how long its
block and its group entries are. The cost is in testing those sizes.

The figures are **instructions per message**, the same on every run, and the
[time](#in-time) on an isolated core.

## The result

Fewer is better. Graviton (aarch64), LTO. "Before" is ergo-sbe as it was when this
comparison began; the other columns are the best each alternative offers for the same
bytes and the same answer.

| Message | Before | **ergo-sbe** | By hand | zerocopy | sbe-tool Rust | sbe-tool C++ | C++, no checks |
|---|---|---|---|---|---|---|---|
| Read a depth snapshot | 282 | **224** | 207 | 209 | 618 | 622 | 365 |
| Read an execution report, every field | 408 | **369** | 223 | 224 | 571 | 568 | 470 |
| Read an execution report, 8 fields | 71 | **66** | 60 |  | 68 |  |  |
| Read a futures book update | 351 | **324** | 248 | 248 | 496 | 620 | 574 |
| Read trades | 238 | **235** | 177 |  | 524 | 449 | 402 |
| Read fills with strings | 545 | **545** | 458 |  | 599 |  |  |
| Write a depth snapshot, `add` | 214 | **228** | 184 |  | 895 |  |  |
| Write a depth snapshot, `bids_from` | 271 | **226** | 184 |  | 895 |  |  |
| Write an order | 70 | **70** | 70 | 72 | 143 | 191 | 66 |
| Write an execution report | 400 | **400** | 390 |  | 517 |  |  |
| Write fills with strings | 1,121 | **915** | 744 |  | 1,476 |  |  |

- **Depth:** 20 bids and 20 asks of two integers. **Execution report:** 54 fixed
  fields, 22 of them optional, and 6 strings. **Futures book:** a FIX-derived
  incremental refresh, 4 price levels and 4 orders. **Trades:** 10 entries of 5
  integers and 2 flags. **Order:** a FIX-derived new order, one 116-byte block.
  **Fills:** 10 entries of 3 integers and 3 strings.
- **By hand** is Rust that tests each length once and trusts it afterwards. It does
  less: it refuses frames from any other schema version, and takes enum bytes as they come.
- **zerocopy** views the bytes as `#[repr(C)]` structs, with the
  [zerocopy](https://docs.rs/zerocopy) crate. It matches hand-written code, and has the
  same limit: one version of the schema.
- **sbe-tool** is the reference generator (1.42.1). Its C++ is shown as it comes and
  with `SBE_NO_BOUNDS_CHECK`, which trusts every length on the wire.
- **Where ergo-sbe is not the lowest generated count.** Only against the C++ that trusts the
  length of the buffer and of every group: it writes an order in fewer, and on x86-64 also reads
  the depth snapshot and the whole execution report in fewer. [On the
  depth snapshot that is probably slower](#fewer-instructions-more-waiting).
- **Writing depth with `add` got worse by 14 on Graviton** at 20 levels a side, and better at 10.
  [By size](#writing-a-group-by-size).

The same on x86-64 (Intel Core i5-8500T):

| Message | **ergo-sbe** | By hand | zerocopy | sbe-tool Rust | sbe-tool C++ | C++, no checks |
|---|---|---|---|---|---|---|
| Read a depth snapshot | **303** | 285 | 286 | 461 | 524 | 216 |
| Read an execution report, every field | **423** | 364 | 358 | 575 | 484 | 358 |
| Read an execution report, 8 fields | **66** | 59 |  | 68 |  |  |
| Read a futures book update | **392** | 295 | 293 | 529 | 623 | 580 |
| Read trades | **268** | 185 |  | 483 | 352 | 303 |
| Read fills with strings | **567** | 519 |  | 605 |  |  |
| Write a depth snapshot, `add` | **273** | 216 |  | 958 |  |  |
| Write a depth snapshot, `bids_from` | **261** | 216 |  | 958 |  |  |
| Write an order | **79** | 79 | 85 | 137 | 183 | 63 |
| Write an execution report | **377** | 373 |  | 501 |  |  |
| Write fills with strings | **1,045** | 870 |  | 1,447 |  |  |

The order book read that CI counts fell from 208 to 198 on x86-64, and from 238 to 189 on
Graviton. One read got worse: collecting a book into a `Vec` takes 4 instructions more a message
on Graviton.

### Writing a group, by size

From 10 levels a side, `add` now costs a fixed 57 instructions more than hand-written code on
x86-64 and 44 on Graviton, and nothing more a level. This many levels on each side:

| Levels a side | x86-64: `add` before | **now** | by hand | Graviton: `add` before | **now** | by hand |
|---|---|---|---|---|---|---|
| 1 | 108 | **115** | 80 | 104 | **99** | 74 |
| 5 | 190 | **157** | 120 | 160 | **132** | 107 |
| 10 | 253 | **203** | 146 | 230 | **168** | 124 |
| 20 | 393 | **273** | 216 | 214 | **228** | 184 |
| 50 | 813 | **483** | 426 | 270 | **408** | 364 |
| 100 | 1,513 | **833** | 776 | 424 | **708** | 664 |

On Graviton the old `add` took fewer instructions from 20 levels up, and from 50
fewer than hand-written code: one turn of its loop wrote 16 levels, and a turn of the new loop writes 2, as
the hand-written one does. The loads and stores are the same. LLVM's model of the core (`llvm-mca`,
not a timing) gives both about half a cycle a level on Neoverse V1, V2 and N2.

### Fewer instructions, more waiting

The C++ without checks reads the depth snapshot in 216 instructions on x86-64, against 303 here
and 285 by hand. Its entry size is a run-time number, so its loop adds one integer after another,
and x86 folds the load into the addition. The other two use vector instructions:

| Loop, 4 levels | Instructions | Cycles, Skylake | Zen 3 | Sapphire Rapids |
|---|---|---|---|---|
| ergo-sbe and by hand | 19 | 4.1 | 3.3 | 3.1 |
| sbe-tool C++, no checks | 17 | 8.1 | 8.1 | 8.1 |

*(`llvm-mca` 18, a static model: no cache, no branches, not a timing.)* Each scalar addition waits
for the one before it. Built for `x86-64-v3` (x86 servers since about 2017), the order of the
counts reverses: 278 for ergo-sbe, 315 for the C++.

The execution report is 423 against 358. The C++ throws on an enum value it does not know, and
trusts the frame length and six string lengths. Here an unknown value reads as `NullVal`, and
the test adds all sixteen enums up as numbers, which costs about 130 of the 423. Read as bytes
(`raw_side()` and so on) the same report takes 295. A caller that matches on an enum pays nothing for the conversion:
that is the 8-field row, 66 here and 68 for sbe-tool's Rust.

### In time

Nanoseconds per message at p50, one isolated Graviton3 core, 24 December 2026, ten rounds. Each sample is the
mean of 1,000 calls. [All six figures](#the-six-figures) are below. The code timed is older than the counts above: the group
writer with one counter and the single block-length test came after it, and are counted but not timed.

| Message | Before | **ergo-sbe** | By hand | zerocopy | sbe-tool Rust | sbe-tool C++ | C++, no checks | sbe-tool Java |
|---|---|---|---|---|---|---|---|---|
| Read a depth snapshot | 26.7 | **20.7** | 18.0 | 18.3 | 46.0 | 39.8 | 34.2 | 96.1 |
| Read an execution report, every field | 29.5 | **25.8** | 15.2 | 15.7 | 41.1 | 50.5 | 38.0 | 91.3 |
| Read an execution report, 8 fields | 5.0 | **5.1** | 4.0 |  | 4.8 |  |  |  |
| Read a futures book update | 28.1 | **27.1** | 20.7 | 20.5 | 34.5 | 46.4 | 45.5 | 92.2 |
| Read trades | 18.6 | **18.4** | 13.6 |  | 37.7 | 28.5 | 27.1 | 63.8 |
| Read fills with strings | 59.5 | **59.4** | 60.5 |  | 65.1 |  |  |  |
| Write a depth snapshot | 17.9 | **17.9** | 16.4 |  | 72.7 |  |  |  |
| Write an order | 9.6 | **9.5** | 9.1 | 9.4 | 12.4 | 18.7 | 7.4 | 39.3 |
| Write an execution report | 32.0 | **31.5** | 30.7 |  | 34.3 |  |  |  |
| Write fills with strings | 73.1 | **66.4** | 64.9 |  | 100.9 |  |  |  |

| Rule, set before the run | Result |
|---|---|
| Where the counts fell, p50 is lower in at least 9 of 10 rounds | **Passed, 10 of 10 each:** depth snapshot 22 % less, execution report 13 %, futures book 3 %, fills with strings 9 % |
| No row, the other codecs' included, is more than 2 % slower than before in 9 of 10 | **Not passed.** Every ergo-sbe row is within it. Two rows of other code are not: sbe-tool's Rust on the futures book, 3.2 % slower in 10 of 10, and the hand-written reader of fills, 2.6 % in 9 of 10 |
| Quicker than sbe-tool's Rust, checked C++ and Java in at least 9 of 10 | **Passed on nine messages of ten.** Reading 8 fields of an execution report takes sbe-tool's Rust 0.3 ns less |

- **The 3 % of the futures book may not be real.** The two slower rows run the same instructions in both programs: only the
  addresses of constants differ, and where the code sits in memory. Why they are slower is not proven. A change of 3 % here
  can come from something other than the codec.
- **Time and counts disagree on strings.** By count ergo-sbe reads fills 19 % above the hand-written reader. In time they are level.
- **C++ without checks writes an order in 2 ns less.** It is slower on every read in the table.
- **An enum is not free when it is stored.** See [what lost](#what-lost).

## Why this design

Three designs can read SBE:

| Design | Speed | A newer or older frame | Verdict |
|---|---|---|---|
| Cast the bytes to structs | As fast as by hand | Wrong offsets for every group entry, unless the caller checks the version and keeps a second path | Lost. A venue can add a field on any day |
| Decode into owned structs | Every field is paid for, read or not | Handled once, in the decoder | Kept as an option for whole groups (`bulk_decode_into`), where it is the fastest read |
| Getters over the bytes | Pay only for the fields you read | Handled in each getter | **Chosen**, provided the version tests cost nothing on a current frame |

## Where the instructions went

| Cause | Before | Now |
|---|---|---|
| **A test per optional field.** Each getter compared its own end with the frame's block length: 14 numbers, so 14 branches | `if 232 > block_length` | All fields of one schema version compare with the *same* number, the end of that version's last field. The compiler keeps one branch for all of them. In a group entry, a field that ends before a required one is not tested at all: the group already proved it. A message keeps the test, because `wrap` takes a block length from the caller and may be given a shorter one |
| **An entry size known only at run time.** The loop added a register, so it could not use the CPU's vector loads | `offset += entry_length` | `if entry_length == 16 { offset += 16 } else { offset += entry_length }`. The compiler moves the test out of the loop and compiles the loop for 16. Only where every field is a plain 4- or 8-byte number: with an enum, an optional or a smaller field the loop stays scalar and gains nothing |
| **A test per string written.** Each string checked the buffer for its prefix and its bytes | `e.id(..)?.buyer(..)?.seller(..)?` | `g.add_struct(&FillsEntry { .. })` adds up the lengths first and tests once |
| **An enum value the schema does not list** becomes `NullVal`: a range test, or a small table | 5 to 8 instructions | Unchanged. In a `match` or an `==` it already costs nothing: the compiler merges the two |
| **A second counter in the entry loop.** `add` counted the entries written, beside the bytes left | x86-64 ran 7 instructions a level, two tests among them | The group holds its blocks as a slice and works the count out from what is left. One counter, so the compiler moves the test out of the loop: 3.5 a level |
| **A count hidden in a `Result`.** `<group>_from` turned `len()` into the wire's count with `try_from` | The compiler no longer knew the two were equal | A plain comparison, then a cast |
| **A group header copied out as 6 bytes** | One 48-bit load, then shifts and masks: 8 instructions a group | Each field read where it lies |
| **A version test on every frame**, for how short the block may be | 5 instructions | `block_length >= BLOCK_LENGTH` is enough at any version. Only a shorter block asks more |

What is left between ergo-sbe and hand-written code on reads is the enum check and the
length limit of each string. Both are work the hand-written version skips. On writes it is
44 to 57 instructions a message for two groups: the checks before each group, and the last
entries of each loop, which run one at a time because the compiler cannot prove that a
`len() as u32` lost no bits.

## Reading only the id

After a reconnect or a replay, a message can arrive again.
Testing for a repeat needs no special call:

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_seen_before}}
```
*(From `samples/sbe-feature-tour`, compiled and run in that crate's tests.)*

| Is this frame a repeat? | ergo-sbe | By hand | Reading the whole message |
|---|---|---|---|
| Depth, id in the block | 31 | 28 | 224 |
| The same, message type not known in advance | 35 | | 224 |
| Execution report, id in the block | 29 | 29 | 369 |
| Trades, id in the last entry of the group | 45 | 40 | 235 |

`try_decode` reads the header and tests the message id, the schema id and the block
length: about the four tests hand-written code makes. It walks no group and no string, so
the cost does not grow with the message. A generated "peek at this field" call was planned
and dropped: it would have saved 3 instructions. `AnyMessage::try_decode` finds the message
type as well, for 4 more. If the id is inside a group, `entry_at(n)` goes straight to it.
An id that sits after a group of strings is the exception: every string before it must be
walked.

## What lost

| Idea | Result |
|---|---|
| Struct view of a group next to the getters, `Option<&[Entry]>` | Fast, but every caller writes two paths. The constant step gives the same loop with one |
| Constant step for every group | Up to 2 instructions *more* an entry where the loop does not vectorise: the test stays inside |
| A shorter shared function for the "group is full" error | No change on Graviton, 34 instructions more on x86-64 for groups of unknown size: the compiler no longer saw the error path as separate |
| Writing the two arms without a barrier | The compiler proves them equal and folds them back into one addition |
| An empty barrier (`black_box(())`) in the slow arm | One instruction fewer, and folded back in a copy loop: 258 instead of 212 |
| Finding a longer entry by multiplying from the group's start, no barrier | 241 instead of 233 on the depth read |
| One vector test for all optional fields | Not needed: with one branch the compiler does it itself, two null tests an instruction |
| Rejecting a frame whose block is cut inside its version's optional fields | No test at all in any getter, but it refuses frames that are read today |
| A 256-byte table for each enum | **Not lost: the next thing to try.** 5 instructions and no branch, against 14 and 3 for a spread-out one. In time, 0.48 ns a value against 0.91 for `match` on a value that repeats and 0.97 on a mix. It costs up to 4 cache lines an enum, which this test keeps warm, and gains nothing where the caller matches on the enum at once |
| Group writer that steps a pair of pointers (`slice::IterMut`), with the second counter | 416 on x86-64, against 393. Without that counter, 278 against 276: the counter was the cost |
| Group writer that indexes one slice of blocks | 277, the same as the slice that shrinks |
| `<group>_from` looping over the blocks and asking the iterator for each | 281 on x86-64. A plain `add_struct` for each item is 261 and less code |
| Testing for the usual entry size once, in the group's length test | 315 instead of 303 on the x86-64 depth read: the compiler keeps that test and the one before the loop |
| One bit test for an enum with gaps in its values | Summing 16 enums got 33 cheaper on x86-64, but a caller that matches on one paid 20 more: 91 instead of 71. Real code matches |
| An unlikely-branch hint for unknown enum values | 2 fewer of 433: the compiler drops the hint when it builds its table |
| Reading a 4-byte group header field by field | 14 to 36 more on Graviton where the loop steps by the size just read: LLVM stops unrolling it. Kept only for headers that are not one load, and where no loop follows |
| Entry writer that hands out slices of the rest of the buffer | The same count as separate tests: 1,140 against 1,121. The number of tests matters, not how they are written |

## What carries over

1. **Make equal tests look equal.** Compilers remove a repeated condition, not an implied
   one. Ten thresholds are ten branches. One shared, slightly stricter threshold is one
   branch, with the exact test behind it for the rare frame.
2. **Compare a run-time size with the usual constant once, outside the loop.** The loop is
   then compiled for the constant, and other sizes still work.
3. **Know all lengths before the first write.** One test for the sum replaces one a piece,
   in any format with length prefixes.
4. **Do not add a fast path the compiler already has.** Check the machine code of the plain
   call first.
5. **Carry one counter a loop, and work the rest out at the end.** A second one, even an unused
   one, can stop the compiler from using vectors.
6. **Keep a checked number visibly equal to its source.** Compare, then cast. A `Result` in
   between hides that they are the same.
7. **Count on both CPU families, and count a caller that branches as well as one that adds up.**
   Two changes here were free on Graviton and cost instructions on x86-64, and one the
   other way round.
8. **Instruction counts find the cause, and do not prove the gain.** They do not show cache
   misses, wrong guesses by the branch predictor or [instructions that wait for each other](#fewer-instructions-more-waiting). In the code
   that was timed, 17 % fewer instructions were 22 % less time on the depth snapshot, and 4 %
   fewer were 3 % on the futures book.

## Reproduce it

```sh
git submodule update --init simple-binary-encoding
sbe/benchmarks/compare/compare.sh count          # the counts above: Linux, Valgrind, clang++, Java
sbe/benchmarks/compare/compare.sh time 10        # nanoseconds on CPU 10, which nothing else may use
just check-instructions                          # the ceilings CI enforces
```

`compare.sh` cuts the four schemas from the repository's fixtures, runs sbe-tool for its
Rust, C++ and Java codecs, and builds every arm from one field list. Frames and expected
answers are computed without any of the codecs, and every arm must give that answer before
it is counted.

## What is not measured

- **Time on x86-64 and on newer Graviton.** The clock ran on Graviton3 only.
- **Time of the last two changes**, the group writer with one counter and the single block-length test.
- **Cold caches.** Every arm reads the same few frames again and again, so the code and the enum tables are always in cache.
- **One call at a time, across languages.** The clock around a single call costs more than most of these messages, and not the same in each language.
- **Frames cut short inside a version's optional fields.** They are read correctly, field by
  field, and slower than before: that path is marked cold.

## The six figures

ns per message. A sample is the mean of 1,000 calls, so n messages are n / 1,000 samples. p50, p99 and p99.99 are the median of the ten rounds,
min and max are over all of them. **Cause of the max** is inferred from its size: 1,000 calls that took 21 µs too long had one stop of about 21 µs. The CPU had
one interrupt in most of those runs. What stopped it is unexplained. "In the old program" is the same source, built next to the ergo-sbe of before.

| Message | Reader or writer | n | min | p50 | p99 | p99.99 | max | Cause of the max |
|---|---|--:|--:|--:|--:|--:|--:|---|
| Read a depth snapshot | **ergo-sbe** | 200,000,000 | 20.4 | 20.7 | 20.8 | 24.8 | 41.2 | One stop of about 21 µs |
| Read a depth snapshot | Before | 200,000,000 | 26.3 | 26.7 | 26.9 | 30.8 | 47.4 | One stop of about 21 µs |
| Read a depth snapshot | sbe-tool Rust | 200,000,000 | 44.8 | 46.0 | 48.2 | 51.8 | 80.5 | One stop of about 34 µs |
| Read a depth snapshot | sbe-tool C++ | 200,000,000 | 39.5 | 39.8 | 41.2 | 44.7 | 61.3 | One stop of about 22 µs |
| Read a depth snapshot | sbe-tool Java | 200,000,000 | 71.3 | 96.1 | 98.9 | 1195.4 | 2649.4 | The JVM's own work (inferred) |
| Read an execution report, every field | **ergo-sbe** | 200,000,000 | 25.5 | 25.8 | 25.9 | 30.0 | 58.9 | One stop of about 33 µs |
| Read an execution report, every field | Before | 200,000,000 | 29.1 | 29.5 | 29.6 | 33.5 | 54.0 | One stop of about 24 µs |
| Read an execution report, every field | sbe-tool Rust | 200,000,000 | 39.2 | 41.1 | 42.9 | 45.3 | 62.0 | One stop of about 21 µs |
| Read an execution report, every field | sbe-tool C++ | 200,000,000 | 49.8 | 50.5 | 52.8 | 56.1 | 70.9 | One stop of about 20 µs |
| Read an execution report, every field | sbe-tool Java | 200,000,000 | 90.9 | 91.3 | 94.4 | 1242.8 | 2626.6 | The JVM's own work (inferred) |
| Read an execution report, 8 fields | **ergo-sbe** | 200,000,000 | 4.9 | 5.1 | 5.1 | 8.9 | 12.9 | One stop of about 8 µs |
| Read an execution report, 8 fields | Before | 200,000,000 | 4.9 | 5.0 | 5.1 | 8.8 | 11.8 | One stop of about 7 µs |
| Read an execution report, 8 fields | sbe-tool Rust | 200,000,000 | 4.6 | 4.8 | 4.8 | 8.6 | 12.8 | One stop of about 8 µs |
| Read a futures book update | **ergo-sbe** | 200,000,000 | 26.2 | 27.1 | 27.4 | 31.2 | 48.2 | One stop of about 21 µs |
| Read a futures book update | Before | 200,000,000 | 27.5 | 28.1 | 28.4 | 32.3 | 49.1 | One stop of about 21 µs |
| Read a futures book update | sbe-tool Rust | 200,000,000 | 32.8 | 34.5 | 34.7 | 39.5 | 55.4 | One stop of about 21 µs |
| Read a futures book update | sbe-tool Rust, in the old program | 200,000,000 | 33.0 | 33.3 | 33.5 | 38.8 | 66.2 | One stop of about 33 µs |
| Read a futures book update | sbe-tool C++ | 200,000,000 | 44.9 | 46.4 | 48.4 | 51.8 | 67.7 | One stop of about 21 µs |
| Read a futures book update | sbe-tool Java | 200,000,000 | 88.6 | 92.2 | 95.2 | 1179.6 | 2637.4 | The JVM's own work (inferred) |
| Read trades | **ergo-sbe** | 200,000,000 | 18.2 | 18.4 | 18.5 | 22.7 | 39.3 | One stop of about 21 µs |
| Read trades | Before | 200,000,000 | 18.2 | 18.6 | 18.8 | 23.0 | 38.7 | One stop of about 20 µs |
| Read trades | sbe-tool Rust | 200,000,000 | 37.1 | 37.7 | 37.9 | 41.9 | 62.7 | One stop of about 25 µs |
| Read trades | sbe-tool C++ | 200,000,000 | 28.1 | 28.5 | 28.7 | 33.4 | 48.7 | One stop of about 20 µs |
| Read trades | sbe-tool Java | 200,000,000 | 62.3 | 63.8 | 66.4 | 1159.9 | 2598.9 | The JVM's own work (inferred) |
| Read fills with strings | **ergo-sbe** | 200,000,000 | 57.4 | 59.4 | 62.0 | 65.6 | 81.3 | One stop of about 22 µs |
| Read fills with strings | Before | 200,000,000 | 56.8 | 59.5 | 61.9 | 65.6 | 81.2 | One stop of about 22 µs |
| Read fills with strings | sbe-tool Rust | 200,000,000 | 63.1 | 65.1 | 67.7 | 70.8 | 85.9 | One stop of about 21 µs |
| Read fills with strings | By hand | 200,000,000 | 57.2 | 60.5 | 63.0 | 66.5 | 93.3 | One stop of about 33 µs |
| Read fills with strings | By hand, in the old program | 200,000,000 | 57.4 | 58.9 | 62.0 | 65.4 | 93.8 | One stop of about 35 µs |
| Write a depth snapshot | **ergo-sbe** | 200,000,000 | 17.5 | 17.9 | 18.3 | 22.1 | 39.1 | One stop of about 21 µs |
| Write a depth snapshot | Before | 200,000,000 | 17.5 | 17.9 | 18.2 | 21.7 | 38.7 | One stop of about 21 µs |
| Write a depth snapshot | sbe-tool Rust | 200,000,000 | 70.8 | 72.7 | 75.4 | 79.2 | 104.2 | One stop of about 32 µs |
| Write an order | **ergo-sbe** | 200,000,000 | 8.5 | 9.5 | 10.1 | 13.5 | 41.7 | One stop of about 32 µs |
| Write an order | Before | 200,000,000 | 8.5 | 9.6 | 10.1 | 13.6 | 16.7 | One stop of about 7 µs |
| Write an order | sbe-tool Rust | 200,000,000 | 11.2 | 12.4 | 12.6 | 16.1 | 31.8 | One stop of about 19 µs |
| Write an order | sbe-tool C++ | 200,000,000 | 18.2 | 18.7 | 18.9 | 23.0 | 39.1 | One stop of about 20 µs |
| Write an order | sbe-tool Java | 200,000,000 | 38.8 | 39.3 | 41.3 | 1139.4 | 2234.0 | The JVM's own work (inferred) |
| Write an execution report | **ergo-sbe** | 200,000,000 | 30.6 | 31.5 | 31.9 | 35.9 | 52.9 | One stop of about 21 µs |
| Write an execution report | Before | 200,000,000 | 30.5 | 32.0 | 33.1 | 36.8 | 52.9 | One stop of about 21 µs |
| Write an execution report | sbe-tool Rust | 200,000,000 | 32.2 | 34.3 | 35.2 | 39.0 | 55.8 | One stop of about 22 µs |
| Write fills with strings | **ergo-sbe** | 200,000,000 | 63.6 | 66.4 | 68.9 | 71.3 | 99.7 | One stop of about 33 µs |
| Write fills with strings | Before | 200,000,000 | 72.5 | 73.1 | 75.7 | 79.4 | 94.8 | One stop of about 22 µs |
| Write fills with strings | sbe-tool Rust | 200,000,000 | 97.4 | 100.9 | 103.6 | 109.1 | 126.0 | One stop of about 25 µs |
