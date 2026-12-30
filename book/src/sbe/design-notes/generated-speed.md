# How close generated code gets to hand-written code

**The new code avoids repeated checks and walks.** The reader
checks the usual block size with the IDs, then uses a constant to find the
first group or string. An iterator saves the positions it finds. A writer
pairs values with free slots and keeps error handling off the common path.

On Graviton, a depth read took 224 instructions against 207 by hand. Reading
ten fills with getters cost more than before, rising from 545 to 563. **Fewer instructions
do not guarantee less time.**

- [What changed after 0.1.48](#the-last-round) shows the generated Rust and counts.
- [Header checks and forwarding](#checking-the-header) cover a separate experiment.
- [Cluster sends and polls](../../cluster/overview.md#send-and-poll-cost) measure the client that calls the codecs.

SBE (Simple Binary Encoding) puts numbers at fixed offsets, then repeating groups,
then strings with a length in front. A decoder must accept frames from an older or a
newer schema, so offsets are fixed but *sizes are not*: the frame says how long its
block and its group entries are. The cost is in testing those sizes.

The [timed build](#in-time) predates the final changes. On one Graviton3 core its depth read took
20.7 ns per message in batches, against 18.0 by hand. No single-call speed follows from this.

## The result

**Three comparisons use different starting points.** The first table spans
changes on both sides of 0.1.48. Its **Before** column predates that release.
The [timings](#in-time) stop earlier. The [last round](#the-last-round) starts
at the 0.1.48 code. The excerpts compare that tag with the current
[generated Car codec](https://github.com/mimran1980/ergon/blob/main/sbe/tests/golden/car_example.rs).
Car shows the same generator rules where indicated. Counts belong to the
named workloads. `// …` marks omitted lines.

> **What this test is:** each codec must give the same answer for the same message in memory.
> Checks can differ. We count CPU instructions per message. Nothing is sent or timed. The
> counter is Callgrind, which gives the same figure on every run. Fewer is better.
>
> **What each row is:** one message, read or written. FIX means Financial Information eXchange.
>
> - **Read** tests the frame, reads every field and adds the numbers up. Of a string it adds
>   the length and the first byte. **8 fields** reads only what an order manager needs: ids,
>   states, the last fill and the client's id.
> - **Write** fills a buffer from values the program already has. `add` writes a group entry
>   by entry, `bids_from` takes the entries from an iterator.
> - **Depth:** 20 bids and 20 asks of two integers. **Execution report:** 54 fixed
>   fields, 22 of them optional, and 6 strings. **Futures book:** a FIX-derived
>   incremental refresh, 4 price levels and 4 orders. **Trades:** 10 entries of 5
>   integers and 2 flags. **Order:** a FIX-derived new order, one 116-byte block.
>   **Fills:** 10 entries of 3 integers and 3 strings.
>
> **What each column is:** one implementation (arm) for the same bytes and expected
> answer. An empty cell has no such version in the test.
>
> - **Before** is the starting ergo-sbe build. **0.1.48** is the tagged release.
>   **ergo-sbe** includes the [last round](#the-last-round), before the separate header experiment.
> - **By hand** is Rust that reads enums as raw bytes. For depth snapshots and execution
>   reports it checks the block length and the template and schema IDs. It accepts other
>   schema versions with the same layout.
> - **zerocopy** uses the same checks and views the bytes as `#[repr(C)]` structs with
>   the [zerocopy](https://docs.rs/zerocopy) crate.
> - **sbe-tool** is the reference generator (1.42.1). Its C++ is shown as it comes and
>   with `SBE_NO_BOUNDS_CHECK`, which trusts every length on the wire.

**Code:** ergo-sbe reading the depth snapshot (`root!` adds the three fields before the
groups), then how one arm is counted: it runs 1,000 and 3,000 times, and the difference is
divided by 2,000, so the set-up cancels.

```rust,ignore
{{#include ../../../../sbe/benchmarks/compare/src/arms.rs:depth_getters}}
```

```sh
{{#include ../../../../sbe/benchmarks/compare/compare.sh:ir}}
```
*(From [`arms.rs`](https://github.com/mimran1980/ergon/blob/main/sbe/benchmarks/compare/src/arms.rs) and [`compare.sh`](https://github.com/mimran1980/ergon/blob/main/sbe/benchmarks/compare/compare.sh).)*

Graviton (64-bit Arm, aarch64), link-time optimisation (LTO) on. Compare counts within each row.

| Message | Before | 0.1.48 | **ergo-sbe** | By hand | zerocopy | sbe-tool Rust | sbe-tool C++ | C++, no checks |
|---|---|---|---|---|---|---|---|---|
| Read a depth snapshot | 282 | 224 | **224** | 207 | 209 | 618 | 622 | 365 |
| Read an execution report, every field | 408 | 369 | **369** | 223 | 224 | 571 | 568 | 470 |
| Read an execution report, 8 fields | 71 | 66 | **64** | 60 |  | 68 |  |  |
| Read a futures book update | 351 | 324 | **324** | 248 | 248 | 496 | 620 | 574 |
| Read trades | 238 | 235 | **235** | 177 |  | 524 | 449 | 402 |
| Read fills with strings | 545 | 545 | **563** | 458 |  | 599 |  |  |
| Write a depth snapshot, `add` | 214 | 228 | **226** | 184 |  | 895 |  |  |
| Write a depth snapshot, `bids_from` | 271 | 226 | **194** | 184 |  | 895 |  |  |
| Write an order | 70 | 70 | **70** | 70 | 72 | 143 | 191 | 66 |
| Write an execution report | 400 | 400 | **400** | 390 |  | 517 |  |  |
| Write fills with strings | 1,121 | 915 | **915** | 744 |  | 1,476 |  |  |

- **Among generated codecs, only unchecked C++ beat these ergo-sbe counts.** It writes an order
  in 66 instructions against 70 on Graviton. On x86-64 it also uses fewer for a depth read
  and full execution report. [A model predicts more cycles for the depth loop](#fewer-instructions-more-waiting).
  There is no x86-64 timing here.
- **Depth writes depend on the call.** On Graviton, [`add`](#writing-a-group-by-size)
  went from 214 to 228 by 0.1.48, then to 226. [`bids_from`](#writing-from-an-iterator)
  went from 271 to 226, then to 194. Only the last step in each is after 0.1.48.
- **Reading fills with getters got worse by 18 on Graviton**, and better by 13 on x86-64. The loop has the same
  tests and loads: the compiler adds two register copies and a jump an entry. `into_fills` reads them in 528, down
  from 540.
- **Execution report.** On x86-64 the full read rose from 423 to 428.
  Assembly shows more register moves and the same tests. The 8-field read
  fell from 66 to 64 on both processors. The [shared size test](#optional-fields)
  was already in 0.1.48. These excerpts do not isolate the last two instructions.
- **Futures and trades.** Graviton already had 324 and 235 at 0.1.48.
  Neither reduction from 351 and 238 can be traced to a later code change.
  The same applies to the depth read (282 to 224) and full report (408 to 369).
  See [what the older measurements show](#where-the-instructions-went).
- **Writing fills.** The drop from 1,121 to 915 compares [two entry methods](#writing-strings).
  Order and execution report writes stayed at 70 and 400.

> **What this test is:** the same count on an Intel processor: CPU instructions for one
> message in memory, counted with Callgrind and not timed. Fewer is better.
>
> **What each row is:** [message shapes](#the-result) include 20 bids and 20 asks for depth and 10 fills with strings.
> Read every field or just 8 order fields from the execution report. Writes fill a buffer.
> `add` writes individual entries and `bids_from` takes an iterator.
>
> **What each column is:** the 0.1.48 release and the revised ergo-sbe build
> versus manual Rust, Rust struct views (zerocopy) and sbe-tool's generated code.
> On depth and execution reports the two manual approaches check lengths and identifiers but ignore the version.
> *C++, no checks* trusts every length. Blank cells mean no comparison.

**Code:** the group in the `add` row, for the bids and then for the asks:

```rust,ignore
{{#include ../../../../sbe/benchmarks/compare/src/arms.rs:depth_enc_add}}
```
*(From [`arms.rs`](https://github.com/mimran1980/ergon/blob/main/sbe/benchmarks/compare/src/arms.rs).)*

x86-64 (Intel Core i5-8500T), link-time optimisation on. Depth read took 303 instructions versus 285 by hand.

| Message | 0.1.48 | **ergo-sbe** | By hand | zerocopy | sbe-tool Rust | sbe-tool C++ | C++, no checks |
|---|---|---|---|---|---|---|---|
| Read a depth snapshot | 303 | **303** | 285 | 286 | 461 | 524 | 216 |
| Read an execution report, every field | 423 | **428** | 364 | 358 | 575 | 484 | 358 |
| Read an execution report, 8 fields | 66 | **64** | 59 |  | 68 |  |  |
| Read a futures book update | 392 | **390** | 295 | 293 | 529 | 623 | 580 |
| Read trades | 268 | **268** | 185 |  | 483 | 352 | 303 |
| Read fills with strings | 567 | **554** | 519 |  | 605 |  |  |
| Write a depth snapshot, `add` | 273 | **273** | 216 |  | 958 |  |  |
| Write a depth snapshot, `bids_from` | 261 | **218** | 216 |  | 958 |  |  |
| Write an order | 79 | **79** | 79 | 85 | 137 | 183 | 63 |
| Write an execution report | 377 | **377** | 373 |  | 501 |  |  |
| Write fills with strings | 1,045 | **1,025** | 870 |  | 1,447 |  |  |

On x86-64, [pairing items and slots](#writing-from-an-iterator) helped
the two-sided depth write. [Fills getters](#remembering-the-strings-in-an-entry)
also used fewer instructions. The complete execution report added register
moves. The two outputs do not explain the small reductions for the futures
read, 8-field read or fills write on this processor.

The separate continuous integration (CI) order book read fell from 208 to 198 instructions
on x86-64 and from 238 to 189 on Graviton. Collecting a book into a `Vec` took 4 more
instructions per message on Graviton. These are different tasks from the depth snapshot above.
Those changes predate 0.1.48. In the last round the Graviton counts held at
189 for getters and 341 for collection. The cause of the earlier increase
is unresolved.

### Writing a group, by size

For the sizes tested from 10 levels a side, the intermediate `add` writer used 57 more
instructions per message than manual Rust on x86-64 and 44 more on Graviton.

> **What this test is:** writing one depth snapshot into a buffer in memory, with more and more
> price levels in it. The figures are CPU instructions for the whole message, counted and not
> timed. Fewer is better.
>
> **What each row is:** the number of levels on each side, so 20 is 20 bids and 20 asks.
>
> **What each column is:** `add` writes one entry at a time. Compare the original writer, the
> revised writer (**now**, before the last round) and manual Rust on each processor.

**Code:** the same `add` call as [above](#the-result).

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
the hand-written one does. The table was counted before the last round, which takes 2 fewer on Graviton at 20 levels.
The loads and stores are the same. LLVM's model of the core (`llvm-mca`,
not a timing) gives both about half a cycle a level on Neoverse V1, V2 and N2.

**What the two outputs show.** Both already use the remaining slice to count
entries. Here is the fixed-size acceleration group in Car.

**Before · 0.1.48**

{{#include ../../snippets/speed-0.1.48.md:blocks}}

**After · current**

{{#include ../../snippets/speed-current.md:blocks}}

**Why:** Taking the next block tests both space and count. The old two-counter
writer predates 0.1.48. In its x86-64 loop there were two tests and 7 instructions
per level, against 3.5 after the change. On Graviton, writing fewer levels per
turn repeats the loop branch more often. That explains why large groups can
cost more instructions with the same loads and stores. The one-level x86-64
increase (108 to 115) and the later Graviton change (228 to 226 at 20)
are not isolated by this unchanged code.

### Fewer instructions, more waiting

The C++ without checks reads the depth snapshot in 216 instructions on x86-64, against 303 here
and 285 by hand. Its entry size is a run-time number, so its loop adds one integer after another,
and x86 folds the load into the addition. The other two use vector instructions.

> **What this table is:** a calculation, not a run. `llvm-mca` 18 takes the machine code of a
> loop and works out how a processor core would schedule it. It is a static model: no cache,
> no branches, not a timing. Fewer cycles are better.
>
> **What each row is:** the loop that adds up 4 price levels, as compiled from ergo-sbe (and
> from the hand-written reader, which gives the same loop) and from sbe-tool's C++ with its
> checks off.
>
> **What each column is:** instructions per four levels, then modelled cycles per four levels
> on three x86 cores. The 19-instruction vector loop needs fewer cycles on all three.

| Loop, 4 levels | Instructions | Cycles, Skylake | Zen 3 | Sapphire Rapids |
|---|---|---|---|---|
| ergo-sbe and by hand | 19 | 4.1 | 3.3 | 3.1 |
| sbe-tool C++, no checks | 17 | 8.1 | 8.1 | 8.1 |

Each scalar addition waits for the one before it. Built for `x86-64-v3` (x86 servers since about 2017), the order of the
counts reverses: 278 for ergo-sbe, 315 for the C++.

The execution report is 428 against 358. The C++ throws on an enum value it does not know, and
trusts the frame length and six string lengths. Here an unknown value reads as `NullVal`, and
the test adds all sixteen enums up as numbers, which costs about 130. Read as bytes
(`raw_side()` and so on) the same report takes 295. The 8-field test branches on enums and takes
64 instructions here and 68 for sbe-tool's Rust. It does not isolate the conversion cost.

### In time

The code timed is older than the counts above: the group writer with one counter, the single block-length test and
the [last round](#the-last-round) came after it, and are counted but not timed.

> **What this test is:** the same reads and writes, timed. One CPU core that nothing else
> uses handles one message in memory again and again, with no network. The clock is read
> around each batch of 1,000 calls and the time is divided by 1,000. Lower is better.
>
> **What each row is:** read or write a complete [message](#the-result), except for the 8-field order-state read.
> Depth has 20 levels per side. Fills include three strings per entry.
>
> **What each column is:** starting and revised ergo-sbe, manual Rust, Rust struct views (zerocopy) and
> sbe-tool output. C++ runs with and without bounds checks. Java uses a Java virtual machine (JVM).
> Each cell is the median of ten round medians (p50). Each implementation and batch size gets a fresh
> process per round. Blank means omitted. See [the six figures](#the-six-figures) for the spread.

**Code:** the clock around a batch. `op` is one read or write, such as the two shown
[above](#the-result), and `self.batch` is 1,000:

```rust,ignore
{{#include ../../../../sbe/benchmarks/compare/src/main.rs:timed_batch}}
```
*(From [`main.rs`](https://github.com/mimran1980/ergon/blob/main/sbe/benchmarks/compare/src/main.rs).)*

Nanoseconds per message at p50, one isolated Graviton3 core, 24 December 2026, ten rounds:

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

> **What this table is:** three rules set before the Graviton3 run. Compare in-memory reads and writes
> using each round's median (p50) of 1,000-call batch means. A difference counts only if it shows
> in at least 9 of 10 rounds. Missing language comparisons stay outside the verdict.
>
> **What each row is:** a rule and its result. Percentages compare median times with the earlier build. Lower is better.

| Rule, set before the run | Result |
|---|---|
| Where the counts fell, p50 is lower in at least 9 of 10 rounds | **Passed for the four reported comparisons, 10 of 10 each.** Depth read 22 % less, full execution report read 13 %, futures book read 3 %, fills write 9 % |
| No row, the other codecs' included, is more than 2 % slower than before in 9 of 10 | **Not passed.** Every ergo-sbe row is within it. Two rows of other code are not: sbe-tool's Rust on the futures book, 3.2 % slower in 10 of 10, and the hand-written reader of fills, 2.6 % in 9 of 10 |
| Quicker than sbe-tool's Rust, checked C++ and Java where measured in at least 9 of 10 rounds | **Passed on nine workloads of ten.** For the 8-field read, sbe-tool Rust took 4.8 ns against 5.1 ns for ergo-sbe. No C++ or Java result for that read |

- **The 3 % of the futures book may not be real.** The two slower rows run the same instructions in both programs: only the
  addresses of constants differ, and where the code sits in memory. Why they are slower is not proven. A change of 3 % here
  can come from something other than the codec.
- **The fills read was close in time.** It took 59.4 ns versus 60.5 by hand. The later counts of 563 versus 458 instructions describe a different build.
- **Unchecked C++ wrote an order in 7.4 ns against 9.5 ns for ergo-sbe.** On every read with a C++ result, its median was higher.
- **An enum is not free when it is stored.** See [what lost](#what-lost).

The [entry writer](#writing-strings) and [size tests](#optional-fields)
illustrate the work in these comparisons. The tag already includes both.
The timing differences for the 8-field read (5.0 to 5.1 ns), trades, fills
reads, order writes and report writes have no isolated cause here. The later
instruction counts cannot explain those earlier times.

## Why this design

Choose by the fields you need and whether the sender's block sizes can change. Speed here describes the work each design does.

| Design | Speed | A newer or older frame | Verdict |
|---|---|---|---|
| Cast the bytes to structs | Direct access for a matching layout | A changed entry size can shift later entries | Use only with layout checks and a fallback for other sizes |
| Decode into owned structs | Reads all fields | The decoder handles version changes once | Choose `bulk_decode_into` for a whole eligible group of values |
| Getters over the bytes | Read selected fields, walking earlier tails where needed | Each getter handles version differences | **Default** for selective reads. The compiler can combine repeated tests |

## Where the instructions went

### Optional fields

**Before the tag**, 14 different field ends meant 14 branches in the execution
report. The two available versions already compare the block with one shared
end (`extent`) per schema version. Here is the generated runtime helper.

**Before · 0.1.48**

{{#include ../../snippets/speed-0.1.48.md:extent}}

**After · current**

{{#include ../../snippets/speed-current.md:extent}}

**Why:** When the whole version fits, every getter gets the same answer.
The compiler kept one branch. Only a short block needs the field's own end.
The barrier moved into [`cold()`](#keeping-error-constants-off-the-success-path).
It did not remove 14 tests in this round. Graviton measured 408 to 369
instructions for the full read across the earlier changes, then 369 to 369.
Enum conversion still costs work when storing a value. A comparison can
absorb the conversion. When the caller stores an unknown value as
`NullVal`, conversion still takes 5 to 8 instructions.

### Depth and group headers

**Measured before 0.1.48.** The Graviton depth read fell from 282 to 224
instructions. The compiler produced a vector loop for 16-byte entries.
With only a size loaded from the wire, the loop had to add that size each
turn. A test for 16 lets the compiler use constant steps for the usual case.
Other sizes still work. The generator selects this for groups of plain
4- or 8-byte numbers. Car's acceleration group has a 2-byte field, so its
iterator cannot show this change.

The older six-byte group header read took eight instructions to load,
shift and mask the fields. Reading them in place avoids that unpacking.
The older version check took five instructions on every frame. A full-size
block already meets the minimum, so only shorter blocks need that check.
Neither old implementation is in 0.1.48. There is no separate count here
for their share of the futures, trades or depth totals.

### Writing strings

**Choose the entry API.** These calls coexist in 0.1.48. Car has one string
per fuel entry. The counted fills have three.

**0.1.48 · individual setter**

{{#include ../../snippets/speed-0.1.48.md:strings}}

**Current · complete entry with `add_struct`**

{{#include ../../snippets/speed-current.md:strings}}

**Why:** Each setter tests room for its prefix and bytes. With the whole
entry in hand, the writer tests the total once. String limits and payload
copies remain. **Measured** on Graviton for ten fills, 1,121 to 915
instructions in both builds when switching calls. The earlier batch median
fell from 73.1 to 66.4 ns. **Inferred** fewer bounds checks help. The test
does not time a check by itself.

### The last round

The five pairs below compare generated Car code from 0.1.48 with current
output. The Callgrind counts compare 0.1.48 with the end of this round.
[Later header work](#checking-the-header) was measured separately. The
counts cover whole operations. The explanation under each pair identifies
the work that changed, without assigning the entire difference to one edit.

> **What this test is:** CPU instructions for one message in memory, counted by the benchmark
> that CI runs under Callgrind, and not timed. Fewer is better.
>
> **What each row is:** one cause of extra instructions, the change that removed it, and the
> case that the cause weighs on most. "913 to 701" is before and after the whole round, not
> that one change alone.
>
> **What the cases are:** the car message read in full by getters in any order, 10 fills with
> 3 strings each, 20 price levels written from an iterator, and a price ticker of 7 fields
> and a string written from one struct. Link-time optimisation (LTO) is on unless marked otherwise.

**Code:** the first case, the fills read with getters:

```rust,ignore
{{#include ../../../../sbe/benchmarks/benches/fast_groups_bench.rs:trades_decode_accessors}}
```
*(From [`fast_groups_bench.rs`](https://github.com/mimran1980/ergon/blob/main/sbe/benchmarks/benches/fast_groups_bench.rs).)*

| Cause and code | Change | Case | x86-64 | Graviton |
|---|---|---|---|---|
| [Repeated walk](#remembering-the-strings-in-an-entry) | Save each string's start and length during iteration | Fills with 3 strings, no LTO | 913 to 701 | 657 to 654 |
| [Two size tests](#skipping-an-entry) | Test the block and the following prefix together | Car, every field, any order | 834 to 691 | 693 to 589 |
| [Two counters](#writing-from-an-iterator) | Pair each iterator item with a free block | 20 levels from an iterator | 225 to 176 | 230 to 161 |
| [Out-of-line error](#starting-a-checked-write) | Inline the error constructor in the failure branch | Ticker written from one struct | 87 to 58 | 78 to 62 |
| [Error constants on success](#keeping-error-constants-off-the-success-path) | Keep failure branches separate | Fills in wire order, `ordered()` | 686 to 569 | 529 to 517 |

The barrier is left out where a group is opened: there it hid that two getters open the same
group, and random reads took more.

The last round cut the x86-64 count for reading fills without link-time optimisation
from 913 to 701. It did not measure elapsed time. On reads, ergo-sbe still checks
enums and string length limits that the manual code skips. In the [size comparison](#writing-a-group-by-size),
the two-group writer also checks each group and handles the last entries one at a time.
The compiler cannot prove that `len() as u32` lost no bits.

#### Remembering the strings in an entry

**Before · 0.1.48**

{{#include ../../snippets/speed-0.1.48.md:tails}}

**After · current**

{{#include ../../snippets/speed-current.md:tails}}

**Why:** Iteration already reads the lengths to find the next entry.
0.1.48 saved only the end. The last getter could subtract to recover
its length, but earlier strings needed another walk. Now each getter
can reuse a start and length. It still checks the schema maximum.
Car shows the single-string case.

**Measured** for ten fills with three strings each, without link-time
optimisation (LTO), 913 to 701 instructions on x86-64 and 657 to 654 on
Graviton. **Inferred** the compiler could remove more repeated loads and
tests on x86-64. In the separate LTO comparison, Graviton getters **rose**
from 545 to 563. Assembly shows two extra register copies and a jump per
entry with the same tests and loads. On x86-64 the count fell from 567 to 554.
Reading in wire order on Graviton fell from 540 to 528. The excerpts do not
isolate that saving.

#### Skipping an entry

**Before · 0.1.48**

{{#include ../../snippets/speed-0.1.48.md:skip}}

**After · current**

{{#include ../../snippets/speed-current.md:skip}}

**Why:** The old walk tested the block, then the next method tested
the four-byte string prefix. The private walk now starts at a proven
offset and tests for both. On short input it still distinguishes a short
block from a missing prefix. **Inferred** the compiler can drop the repeated
test because both expressions now use the same end. **Measured** for a
full Car read with getters and LTO, 834 to 691 instructions on x86-64 and
693 to 589 on Graviton.

#### Writing from an iterator

**Before · 0.1.48**

{{#include ../../snippets/speed-0.1.48.md:iterator}}

**After · current**

{{#include ../../snippets/speed-current.md:iterator}}

**Why:** The checked path advanced the iterator, then asked for a free
block on every `add_struct`. The old `zip` was only for unchecked writes.
Now `zip` pairs each item with a slot. Counting items before pairing still
detects an extra item. **Inferred** the compiler can use one loop counter.
**Measured** with LTO for 20 levels, 225 to 176 instructions on x86-64 and
230 to 161 on Graviton. For the two-sided depth snapshot, `bids_from`
fell from 261 to 218 and 226 to 194 respectively. Its earlier improvement
also predates this pair. The count check before the cast was already in 0.1.48.

#### Starting a checked write

**Before · 0.1.48**

{{#include ../../snippets/speed-0.1.48.md:wrap}}

**After · current**

{{#include ../../snippets/speed-current.md:wrap}}

**Why:** Both check the available space. The old call hid the error value
from the compiler. Inlining exposes the return on failure. **Inferred** the
compiler can keep the success offsets constant. No error is constructed on
a successful write in either version. **Measured** with LTO for the ticker
written from a struct, 87 to 58 instructions on x86-64 and 78 to 62 on
Graviton. Car's 53-byte check illustrates the rule.

#### Keeping error constants off the success path

**Before · 0.1.48**

{{#include ../../snippets/speed-0.1.48.md:cold}}

**After · current**

{{#include ../../snippets/speed-current.md:cold}}

**Why:** A cold hint alone let the compiler merge error branches and
prepare their constants before the tests. The empty barrier keeps those
branches apart. **Inferred** this avoids setting up errors on good input.
**Measured** with LTO for four readers in one ordered pass over ten fills,
686 to 569 instructions on x86-64 and 529 to 517 on Graviton. Applying the
same barrier when opening a group hurt repeated Car reads by 17 and 44
instructions respectively. Those opens still use the hint alone.

## Checking the header

**A separate test of `try_decode`.** The two snippets show the start of
a checked Car read. The measurements below compare the header change with
the earlier decoder, outside the last round. Callgrind counted instructions
per message with link-time optimisation (LTO). Lower is better.

**Before · 0.1.48**

{{#include ../../snippets/speed-0.1.48.md:header}}

**After · current**

{{#include ../../snippets/speed-current.md:header}}

**Why:** The old code checked the header, compared the IDs, then tested
the variable block length in `try_wrap`. Now a single size test covers the
usual header and block. If both IDs and the block length match, the first
tail starts at a constant offset. Other layouts still take the general path.

**Measured** in 64-bit Arm assembly, the one-ID check went from 13
instructions to 8. The whole operation went from 33 to 28. Its time did
not improve measurably. For a ticker with a string the count fell from
55 to 51. The assembly uses a constant for the string offset in place of
the length loaded from the header. **Inferred** the string load can start
sooner. On Graviton3 the four tested reads that continued into a string
or group took 3 to 9 % less time on average. See the [batch distributions](#timing-the-header-and-forwarding-changes).

**When the block differs**, the first test fails and the general path
checks the frame again. For one ID in a longer block, the Arm count rose
from 33 to 41 instructions with two extra taken branches. On Graviton3
the mean time rose by 0.55 ns per read. An older, shorter block took 39 to 49 instructions
on x86-64. These figures do not predict the cost of every version change.

### Forwarding a frame

**Before · 0.1.48**

{{#include ../../snippets/speed-0.1.48.md:forward}}

**After · current**

{{#include ../../snippets/speed-current.md:forward}}

**Why:** For a known message, both the length and the byte view have to
find the end of the last string. The old code requested both. Now the view
supplies its own length. This removes a walk through the groups and strings.
Both versions still copy the frame once. **Measured** for Car with LTO,
458 to 243 instructions on x86-64 and 401 to 216 on 64-bit Arm in the
separate forwarding test. The counts do not establish a time saving.

### Timing the header and forwarding changes

One Graviton3 core repeated each operation in memory. **Old** and **new**
compare the earlier codec with the header and forwarding changes. The
ticker median fell from 3.9 to 3.6 ns and forwarding Car from 39.0 to
22.0 ns. Checking an update ID stayed at 2.5 ns. A longer block
raised the median from 2.4 to 3.0 ns.

Each row pools six runs. **n** counts batches of 1,000 calls. Times are
nanoseconds per call averaged over a batch, so lower is better.
{{#include ../../snippets/percentiles.md}}
The averages quoted above and these rounded percentiles are different
statistics. The cause of each maximum is unknown. To check for pauses,
trace scheduling during the slowest batches.

| Operation | Build | n | min | p50 | p99 | p99.99 | max |
|---|---|---|---|---|---|---|---|
| Depth, 20 levels | old | 300,000 | 31.4 | 31.6 | 31.8 | 35.8 | 55.0 |
| Depth, 20 levels | new | 300,000 | 30.0 | 30.2 | 30.6 | 34.5 | 63.4 |
| Ticker and string | old | 300,000 | 3.8 | 3.9 | 4.0 | 7.1 | 24.1 |
| Ticker and string | new | 300,000 | 3.4 | 3.6 | 3.7 | 6.8 | 13.6 |
| Fills, four readers in one pass | old | 300,000 | 60.0 | 61.5 | 63.8 | 66.0 | 85.2 |
| Fills, four readers in one pass | new | 300,000 | 58.6 | 59.2 | 62.8 | 66.2 | 83.5 |
| Order update, all fields | old | 300,000 | 10.1 | 10.2 | 10.2 | 13.7 | 29.6 |
| Order update, all fields | new | 300,000 | 9.2 | 9.5 | 9.6 | 13.0 | 41.6 |
| Update ID | old | 300,000 | 2.3 | 2.5 | 2.6 | 5.6 | 35.8 |
| Update ID | new | 300,000 | 2.0 | 2.5 | 2.8 | 5.7 | 22.0 |
| Update ID, longer block | old | 300,000 | 2.2 | 2.4 | 2.9 | 5.6 | 22.0 |
| Update ID, longer block | new | 300,000 | 2.9 | 3.0 | 3.0 | 6.1 | 12.5 |
| Forward Car | old | 300,000 | 38.3 | 39.0 | 39.4 | 42.9 | 72.8 |
| Forward Car | new | 300,000 | 21.7 | 22.0 | 22.5 | 25.8 | 41.3 |

### Copying part of a fixed array

**Before · 0.1.48**

{{#include ../../snippets/speed-0.1.48.md:copy}}

**After · current**

{{#include ../../snippets/speed-current.md:copy}}

**Why:** The old getter returned the whole six-byte array before the loop
copied the part that fit. Now the destination limits the source slice.
A missing field still supplies padding. **Unresolved** how many loads
survive optimisation in either version. There is no paired instruction
count here for this helper, so no speed claim follows.

## Reading only the id

After a reconnect or a replay, a message can arrive again.
Testing for a repeat needs no special call:

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_seen_before}}
```
*(From `samples/sbe-feature-tour`, compiled and run in that crate's tests.)*

> **What this test is:** the program has a message in memory and the last id it saw. It reads
> the id of the message and answers "seen before" or "new". The figures are CPU instructions
> for one answer, counted on Graviton and not timed. Every counted message is a repeat. Fewer
> is better.
>
> **What each row is:** the message, and where its id is. *Not known in advance* means that
> the program first finds out which message it has (`AnyMessage::try_decode`).
>
> **What each column is:** ergo-sbe's getter, hand-written code for the same test, and for
> scale the cost of reading every field with ergo-sbe, from [the first table](#the-result). Blank means no manual test.

**Code:** the test of the first row. `dup!` puts the comparison around the read of the id:

```rust,ignore
{{#include ../../../../sbe/benchmarks/compare/src/arms.rs:dup}}
```
*(From [`arms.rs`](https://github.com/mimran1980/ergon/blob/main/sbe/benchmarks/compare/src/arms.rs).)*

| Is this frame a repeat? | ergo-sbe | By hand | Reading the whole message |
|---|---|---|---|
| Depth, id in the block | 29 | 28 | 224 |
| The same, message type not known in advance | 32 | | 224 |
| Execution report, id in the block | 29 | 29 | 369 |
| Trades, id in the last entry of the group | 43 | 40 | 235 |

For a repeated id in the fixed block, `try_decode` and the getter took 29 instructions
on Graviton. `try_decode` checks the header, template and schema identifiers and block
length without walking the tails. `AnyMessage::try_decode` also selects the type and
took 32 instructions on depth. The test did not measure a separate peek followed by a read.
The last trade id took 43 instructions. `entry_at(n)` jumps to a fixed-size entry.
If variable-length entries come first, the decoder must walk them. These counts say
nothing about time or the cost of handling a new message.

## What lost

These are experiments, including changes that never shipped. The two
release snapshots cannot supply a before-and-after pair for a discarded
implementation. The results below describe those experiments alone.

> **What this table is:** designs that were tried and dropped, not one test. A number without a
> unit is an instruction count, for one message unless the row says otherwise, and fewer is
> better. For direct comparisons, the first count is with the idea and the second without it.
> A barrier limits compiler optimisation. A constant step advances by a fixed entry size.
>
> **What each row is:** one idea, and what it did. The only times are in the row on a 256-byte
> table: they come from [`enum_arms.rs`](https://github.com/mimran1980/ergon/blob/main/sbe/benchmarks/compare/src/enum_arms.rs), which converts 64
> values a call. The times are nanoseconds (ns) per value with a warm lookup table. Lower is better.
> The table uses one slot per possible byte. The bit test checks membership before conversion.

| Idea | Result |
|---|---|
| Struct view of a group next to the getters, `Option<&[Entry]>` | Fast, but every caller writes two paths. The constant step gives the same loop with one |
| Constant step for every group | Up to 2 instructions *more* an entry where the loop does not vectorise: the test stays inside |
| A shorter shared function for the "group is full" error | No change on Graviton, 34 instructions more on x86-64 for groups of unknown size: the compiler no longer saw the error path as separate |
| Keeping the end of each string in the entry instead of its length | 748 on x86-64 against 701, and 666 against 654 on Graviton |
| The barrier in every error branch, also where a group is opened | 17 more on x86-64 and 44 more on Graviton for the car read in any order |
| Advance by the usual entry size or by the size on the wire, without a barrier | The compiler proves the steps equal and folds them back into one addition |
| An empty barrier (`black_box(())`) when the entry size differs | The reported saving of one instruction has no named workload. In a copy loop the compiler merged the steps again, taking 258 instructions instead of 212 |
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
| Entry writer that hands out slices of the rest of the buffer | More instructions than separate tests, 1,140 against 1,121. This change did not reduce the count |

## What carries over

On Graviton3, the revised depth read took 20.7 ns against 26.7 ns before, but the
8-field read took 5.1 ns against 5.0 ns. These medians describe repeated batches
in memory. Test the shape you use before relying on a change.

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
8. **Counts show how much work ran.** They do not show cache
   misses, wrong guesses by the branch predictor or [instructions that wait for each other](#fewer-instructions-more-waiting). In the code
   that was timed, 17 % fewer instructions were 22 % less time on the depth snapshot, and 4 %
   fewer were 3 % on the futures book.

## Reproduce it

The examples come from the checked-in Car golden and the cluster client.
After regenerating the golden, run `python3 scripts/generate-speed-snippets.py`
and review the excerpts. `--check` compares them without writing files.
Only `--freeze` reads the original sources with `git show v0.1.48:<path>`.
It is for reproducing the frozen examples. Rerunning the benchmarks on
current code measures a later build than these tables.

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
- **Time of the final comparison build.** The cross-language run predates the
  group writer with one counter, the single block-length test and [the last round](#the-last-round).
  The [separate header test](#checking-the-header) measures a different build.
- **Cold caches.** Every arm reads the same few frames again and again, so the code and the enum tables are always in cache.
- **One call at a time, across languages.** The clock around a single call costs more than most of these messages, and not the same in each language.
- **Frames cut short inside a version's optional fields.** Where the version's minimum permits a shorter
  block, getters check field availability individually. Marking that path cold gives no measured slowdown.

## The six figures

> **What this test is:** selected results from [In time](#in-time). One isolated Graviton3 core
> reads or writes one message in memory again and again, with no network. Figures are
> nanoseconds per message, so lower is better. A sample is the mean of 1,000 calls, so a max
> is the slowest batch, not the slowest call.
>
> **What each row is:** one message and the codec that reads or writes it. **ergo-sbe** is the
> code under test, *Before* is ergo-sbe when this comparison began, *By hand* is hand-written
> Rust, and *sbe-tool* is the reference generator in Rust, C++ and Java. *In the old program*
> is the same source built alongside the earlier ergo-sbe. See [message sizes and fields](#the-result).
>
> **What the columns are:** n counts messages, so there are n / 1,000 samples. {{#include ../../snippets/percentiles.md}}
> p50, p99 and p99.99 are the median of the ten rounds, min and max are over all of them.
> **Possible explanation for the maximum** gives hypotheses only. A batch taking 21 microseconds (µs) extra is consistent
> with one stop of that length or several shorter delays. Most runs recorded one CPU interrupt.
> Neither the cause nor the number of stops is established, including for the Java virtual machine (JVM).

**Code:** the [batch timer](#in-time) measured the earlier builds on 24 December 2026.
For depth, ergo-sbe's median fell from 26.7 to 20.7 ns. The 8-field execution report
read went from 5.0 to 5.1 ns. These results exclude the [last round](#the-last-round).

| Message | Reader or writer | n | min | p50 | p99 | p99.99 | max | Possible explanation for the maximum |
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
