# What changed in 0.1.47

**Coming from 0.1.46:** regenerate, fix what no longer compiles, then check
[what the compiler does not show](#changes-the-compiler-does-not-show) and the
[bytes that change on the wire](#bytes-that-change-on-the-wire). Decoding and short-text
encoding are [faster with no change to your code](#faster-with-nothing-to-change).

## Fix what no longer compiles

| You have | Do this |
|---|---|
| `unsafe { CarDecoder::decode_unchecked(buf, 0) }?` | Drop the `?` or `.unwrap()`. It returns the decoder and checks nothing, so read the [next section](#changes-the-compiler-does-not-show) |
| `ergo_sbe::include_sbe!("messages")` | `ergo_sbe::sbe_mod!(messages)`, or [`mod messages { include!(..); }`](getting-started/include.md) with nothing else in that module |
| A composite's `new(..)` with an optional number or `char` | Pass `Some(v)`, or `None` where you passed the null value. An enum member is unchanged |
| `EngineDecoder { buf, offset }`, or a write to a decoder's `offset` | `EngineDecoder::try_wrap(buf, offset)?`. Decoder fields are private |
| A field whose `<enum>` is `presence="optional"`, with no `presence` on the field | The field is optional now, as in sbe-tool: `FixedFields` and the `Source` trait hold `Option<Enum>`. To keep it required, write `presence="required"` on the field |
| `bulk_decode` on a group with such a field | Iterate the group, or make the field required |
| `match` on `sbe_rt::EncodeError` with no wildcard | Add `MissingRequiredField { at }` |
| A `*EncodedLength` chain that skips a nested group or var-data of an entry | Call every one, in wire order. The skipped ones were missing from the length |
| `with_domain_type(.., "chrono::DateTime<chrono::Utc>")`, or the `chrono` feature and `chrono_converters` | The built-in type is `jiff::Timestamp`, from the `jiff` crate. To keep chrono, [write its two impls](recipes/timestamps.md#keep-chrono) |
| A helper that takes `CarEncoder<'_>`, given an encoder from `wrap_*_unchecked` | Make the helper generic over `const CHECKED: bool`, or build that encoder with a checked constructor |
| A fixed-size group encoder's standalone `wrap`, or a `<field>_bool(v)` setter, in a `const` | Call it outside the `const` |

Generation itself can now stop with one of these errors:

| Error | Cause | Do this |
|---|---|---|
| `GenerateError::NameClash` | Two schema names give one Rust name, such as valid values `buySide` and `BuySide` | Rename one |
| `GenerateError::InvalidConfiguration` | `with_enum_mapping` on an enum that a now-optional field uses | Add `with_null_as_option` for that enum |
| `ParseError` | An `<enum>` with an unknown `presence` value | Correct the schema |
| `GenerateError::InvalidConversion` | `jiff::Timestamp` on a 64-bit integer with no `semanticType="UTCTimestamp"` | Add the attribute, or map the field to a type of your own |
| `GenerateError::InvalidConversion` | `with_manual_domain_type` to `jiff::Timestamp`, `bool` or `rust_decimal::Decimal` on one field, the built-in on another of the same wire type | Map your field to a type of your own, or switch the built-in mapping to `with_manual_domain_type` too (for `bool` and `Decimal`, one manual `named_type` mapping and no other of that type) |
| `GenerateError::InvalidConversion` | `with_domain_type` to a `chrono::DateTime` on a `UTCTimestamp` integer in seconds, milliseconds or microseconds. 0.1.46 passed your impl nanoseconds from a `uint64` field | Use `with_manual_domain_type` and read the raw value in the field's `timeUnit` |

## Changes the compiler does not show

| What changed | Who must check |
|---|---|
| **`decode_unchecked` does not test the template or schema id.** The wrong message is undefined behaviour in a release build and a panic in a debug build. It was an `Err` | Every caller. [Prove the frame first](#prove-a-frame-then-decode-it-unchecked) |
| **An encoder from `wrap_unchecked` or `wrap_and_apply_header_unchecked` trusts the buffer for its fixed-size groups.** A buffer too short for the whole frame is undefined behaviour. It was an `Err` | Every caller. Give it a buffer of the [exact length](core-concepts/buffer-sizing.md) |
| Such a group must also get exactly its declared count. Fewer entries write a malformed frame (a debug build panics) | The same callers |
| A buffer too short for a fixed-size group fails at `<group>(count, ..)`, before any entry. It failed at the first entry that did not fit | Code that kept the entries written so far |
| In a fixed-size group, an entry closure that returns an error ends the group: every later `add` is an error | Code that skips a bad entry and carries on. Check the entry before `add` |
| A `numInGroup` with a `maxValue` is enforced: the encoder returns `GroupCountOverflow`, or `GroupFull` in `_unknown_size` | Schemas that declare one. Size with `try_compute_*` or the staged builder, which return `GroupCountOverflow` too. The `const` `compute_*` helpers check nothing |
| A chrono impl under `with_manual_domain_type`, mapped by `field_path`, `named_type` or an attribute, gets the field's raw value in its `timeUnit`. 0.1.46 passed it nanoseconds | Such impls on a field with a `timeUnit` coarser than nanoseconds |
| `timestamp_to_i64_nanos` returns `i64::MIN` for a time before 1677; `datetime_to_i64_nanos` returned `i64::MAX` | Callers that test for `i64::MAX` |
| A `UTCTimestamp` setter accepts times up to 2554, the end of `uint64` nanoseconds; it refused them after 2262 | Code that relied on that error |
| The null of an optional boolean with `sinceVersion` decodes as `None`. It was an error, and a DTO refused the whole message. A `bool` conversion you wrote still decides in the decoder's getter, and in a DTO unless the enum is named `BooleanType` or has `semanticType="Boolean"`: those DTO fields never call it. An undeclared value is still an error, or `None` under `with_null_as_option` or `with_all_enums_as_option` | Code that relied on that error |
| `bulk_decode` turns off a set choice newer than the frame's version, as the getters do | Readers of older frames |
| Encoding a DTO with a required number, `char`, set, composite or boolean missing is `EncodeError::MissingRequiredField`. A boolean is an enum named `BooleanType` or with `semanticType="Boolean"`, or one that ergo-sbe itself converts to `bool`, without `with_null_as_option`. Any other missing required enum is no error: it is written as `NullVal`, as before and as in sbe-tool | DTOs decoded from an older version, then encoded. Check those enums for `None` yourself |

### Bytes that change on the wire

All are fixes. A peer still on 0.1.46 has the old behaviour.

| Your schema or code has | 0.1.46 wrote | 0.1.47 writes |
|---|---|---|
| An enum or set declared inside a composite, with an explicit `offset` that leaves a gap | It, and possibly the members after it, at the wrong place. It read them there too, so **upgrade both ends together** | At the declared offset, as sbe-tool does |
| An optional set that is `None` | The encoding type's null (`0xFF` for `uint8`), which reads as all flags on | No flags |
| A DTO whose optional boolean (`BooleanType` or `semanticType="Boolean"`), set or composite with `sinceVersion` is `None` | Nothing, if the message has no optional number: a reused buffer kept the old bytes | The null, or no flags for a set |
| A field that [became optional](#fix-what-no-longer-compiles) and is not set | Nothing, from `apply_nulls()` and a group's `add` | The null |
| A boolean wider than one byte, set with `<field>_bool(v)` | One byte, so `true` could arrive as another value | Every byte, in the schema's byte order |

## New calls

| Call | Use it to | Pro | Con |
|---|---|---|---|
| [`<group>_from(iter)`](feature-tour/iterator-groups.md) | Write a group from an iterator | No separate count to keep right | About 3 ns more than `add` for 20 entries; needs an exact `len()` |
| [`<Message>Message`](feature-tour/iterator-groups.md#the-messagemessage-holder) | Hold a message as one value, with `len()` and `encode` | One length and one call for `try_claim` | Not generated when a group's entries carry var-data or groups |
| [`<var_data>_from(source)`](feature-tour/iterator-groups.md#var_data_fromsource) | Write var-data from text, bytes, a closure or another message | No scratch buffer | You must know the length first |
| [`Enum::try_from_raw(raw)`](recipes.md#unknown-enum-values) | Tell an unknown value from the null | No information lost | One more `Result` to handle |
| `<Composite>Decoder::try_wrap(buf, offset)` | Read one composite, such as the header, from raw bytes | Checked once, then direct reads | Not needed before `try_decode`, which reads the header itself |
| `DecodedFrame::as_bytes()` | Forward a frame as received | Keeps what a newer schema version appended | For a known message, `AnyMessage::as_bytes` still stops at this schema's last field |

`<group>_from` and the holder are [timed](feature-tour/iterator-groups.md#what-it-costs).
The other calls have no measurement of their own.

## Prove a frame, then decode it unchecked

`try_decode` checks the ids and the fixed block. `verify` checks every group and
var-data, but not the ids. `decode_unchecked` needs both:

```rust,no_run
{{#include ../../../samples/sbe-feature-tour/src/lib.rs:demo_decode_unchecked}}
```
*(From `samples/sbe-feature-tour`, compiled and run in that crate's tests.)*

What it saves, on a ticker of fixed fields and one symbol. Nanoseconds per
message; each sample is the **mean of a batch** of 1,000 decodes, so a max is the
slowest batch, not the slowest call. Graviton3, LTO:

| Call | n | min | p50 | p99 | p99.99 | max |
|---|---|---|---|---|---|---|
| `try_decode` | 500,000,000 | 3.8 | 3.8 | 3.9 | 7.4 | 36.2 |
| `decode_unchecked` | 500,000,000 | 3.2 | 3.3 | 3.4 | 6.7 | 14.5 |

About 0.5 ns a message, against undefined behaviour when the proof is wrong. Keep
`try_decode` unless you have measured that you need the difference. The maxima
are unexplained.

## Faster with nothing to change

The same kind of batch means, on Graviton3 with LTO:

| Operation | Version | n | min | p50 | p99 | p99.99 | max |
|---|---|---|---|---|---|---|---|
| `bulk_decode_into`, 20 entries of 3 integers | before | 1,000,000,000 | 46.8 | 69.3 | 73.0 | 75.5 | 102.1 |
| | 0.1.47 | 1,000,000,000 | 20.8 | 21.6 | 21.9 | 26.7 | 54.2 |
| Turn 16 ASCII bytes into `&str`, as `*_as_str` does once it has the field | before | 1,000,000,000 | 13.3 | 13.6 | 13.8 | 18.6 | 46.0 |
| | 0.1.47 | 1,000,000,000 | 2.1 | 2.3 | 2.4 | 6.7 | 14.3 |
| Write 30 names of 5 to 12 bytes | before | 1,000,000,000 | 90.8 | 93.2 | 97.4 | 99.8 | 127.4 |
| | 0.1.47 | 1,000,000,000 | 83.0 | 86.5 | 90.6 | 92.9 | 118.7 |
| 10 trades of 3 strings, four functions reading through getters | before | 500,000,000 | 230.8 | 236.5 | 239.7 | 246.1 | 270.3 |
| | 0.1.47 | 500,000,000 | 185.6 | 186.5 | 189.4 | 193.0 | 221.4 |

Two rows got slower on Graviton3 with LTO, each in its own before-and-after run:

| Operation | Version | n | min | p50 | p99 | p99.99 | max |
|---|---|---|---|---|---|---|---|
| Write 30 texts of 1 to 40 mixed bytes | before | 1,000,000,000 | 92.0 | 96.6 | 101.0 | 104.5 | 135.8 |
| | 0.1.47 | 1,000,000,000 | 93.4 | 98.8 | 104.8 | 111.6 | 161.7 |
| `bulk_decode_into`, L2 book of 20 levels, decoder change only | before | 500,000,000 | 14.9 | 15.6 | 15.7 | 19.6 | 48.5 |
| | 0.1.47 | 500,000,000 | 14.9 | 15.9 | 16.0 | 19.8 | 38.6 |

The second follows an earlier 0.1.47 change that took the same read from 43.8 to
15.8 ns at p50, so across the two runs it is still faster than 0.1.46. The generated source is larger: 5.5 %, 452,006 to 476,757 bytes, for the Car
example (`sbe/tests/fixtures/schemas/example-schema.xml`, default configuration).
Every row, the x86 figures and the method:
[Short text and whole groups](benchmarks/text-and-groups.md).

The full list, fixes included, is in the
[changelog](https://github.com/mimran1980/ergon/blob/main/CHANGELOG.md).
