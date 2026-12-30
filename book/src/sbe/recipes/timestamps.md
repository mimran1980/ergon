# Timestamp conversions

SBE timestamps are usually `uint64` or `int64` fields with
`semanticType="UTCTimestamp"`. Their `timeUnit` says what the integer counts
(`second`, `millisecond`, `microsecond` or `nanosecond`; nanoseconds when
absent). ergo-sbe can give those fields a `jiff::Timestamp` accessor, and refuses any
other spelling, such as `microseconds`. Add jiff to the crate that uses the codec:

```toml
[dependencies]
jiff = "1"
```

Keep raw integers on the hot path (`dec.created_at_wire()`), and convert where a
person reads the value.

Register the built-in conversion by `semanticType` in `build.rs`:

```rust,no_run
{{#include ../../../examples/timestamp-conversions.rs:timestamp_config}}
```

Schema:

```xml
<field name="created_at"  id="1" type="uint64" semanticType="UTCTimestamp"/>
<field name="updated_at"  id="2" type="uint64" semanticType="UTCTimestamp" timeUnit="microsecond"/>
```

`created_at` counts nanoseconds by default. `updated_at` counts microseconds. Both getters return `jiff::Timestamp` on success.

```rust,ignore
// Decode
let created: jiff::Timestamp = dec.created_at()?;
let updated: jiff::Timestamp = dec.updated_at()?;

// Encode
enc.created_at(jiff::Timestamp::now())?;
enc.updated_at(jiff::Timestamp::from_microsecond(1_720_000_000_000_000)?)?;
```

A whole frame, compiled with this book:

```rust,no_run
{{#include ../../../examples/timestamp-conversions.rs:timestamp_encode_decode}}
```

## `timeUnit` on a `UTCTimestamp` field

The built-in conversion honours `timeUnit`: the domain accessors read and write
the field in its own unit, so one `semantic_type("UTCTimestamp")` mapping serves
fields of every precision.

```xml
<field name="sentAt" id="1" type="uint64" semanticType="UTCTimestamp" timeUnit="millisecond"/>
```

What the accessors refuse:

- **Writing a `Timestamp` finer than the field** (sub-millisecond digits into a
  millisecond field) is an error, not a truncation. Truncate it first when that
  is what you mean, with
  `ts.round(TimestampRound::new().smallest(Unit::Millisecond).mode(RoundMode::Trunc))?`.
- **Writing a time before 1970** to a `uint64` field is an error: it is
  unsigned. An `int64` field takes it.
- **A value past the end of the integer type, counted in nanoseconds,** is an
  error on read and on write, whatever the `timeUnit`: `uint64` covers 1970 to
  2554, `int64` 1677 to 2262.

Under `with_manual_domain_type` your impl receives the field's own unit.

A module has one `TryFromSbe<u64>` impl for `jiff::Timestamp`, built in or
yours, and one for `i64`. So while any `uint64` field uses the built-in, no
other `uint64` field can use your own `jiff::Timestamp` impl: generation fails.
Map that field to a type of your own instead.

## One selector, many fields

`ConversionSelector::semantic_type(..)` matches every field in the schema
carrying that `semanticType`, so you register the conversion once. Three
`UTCTimestamp` fields need the same config as one:

```xml
<field name="createdAt"  id="1" type="uint64" semanticType="UTCTimestamp"/>
<field name="updatedAt"  id="2" type="uint64" semanticType="UTCTimestamp"/>
<field name="expiresAt"  id="3" type="uint64" semanticType="UTCTimestamp"/>
```

All three get their own concrete accessor:

```rust,ignore
enc.created_at(jiff::Timestamp::now())?;
enc.updated_at(jiff::Timestamp::now())?;
enc.expires_at(jiff::Timestamp::now())?;

let created: jiff::Timestamp = dec.created_at()?;
let updated: jiff::Timestamp = dec.updated_at()?;
let expires: jiff::Timestamp = dec.expires_at()?;
```

For another precision, set `timeUnit`; do not invent a second `semanticType`.
If a schema you cannot change calls its microsecond stamps
`UTCTimestampMicros`, map that to a type of your own and convert with
`ergo_sbe::jiff_converters::i64_micros_to_timestamp`. Do not map it to
`jiff::Timestamp` itself: the built-in is for `UTCTimestamp` only, so
generation fails.

When one field needs to differ from its semantic-type siblings, use
[`ConversionSelector::field_path`](https://docs.rs/ergo-sbe/latest/ergo_sbe/enum.ConversionSelector.html).
Selectors apply in order of specificity. `FieldPath` beats `SemanticType`, then
`ExtensionAttr` (an XML mark), then `NamedType`. A blanket
`semantic_type("UTCTimestamp")` mapping plus one `field_path("Order.settledAt")`
override works whichever you register first.

Paths are `"Message.field"`, extended with the group names for fields inside a
group: `"Order.legs.settledAt"`.

A schema that names its timestamps with an alias instead of a
`semanticType` (`<type name="Timestamp" primitiveType="uint64"/>`) is
selected the same way through `ConversionSelector::named_type("Timestamp")`:
every field declared `type="Timestamp"` gets the domain accessors, and the raw
`*_wire` accessor stays. The built-in conversion still wants
`semanticType="UTCTimestamp"`, on the type or the field. Without it, or on a composite or
a narrower integer, `with_domain_type(.., "jiff::Timestamp")` is a generation error that
says what to do instead. Write the type as `jiff::Timestamp`. A re-export under another path
does not compile on a field with a coarser `timeUnit` or without the `semanticType`, because
ergo-sbe cannot see that it is the same type.

## Mixed precisions, one app type: `with_manual_domain_type`

The built-in conversion covers a `uint64` or `int64` `UTCTimestamp` field.
Anything else needs your own impls. A common case: three fields at three wire
precisions, each wrapped in its own composite, all read as `jiff::Timestamp`, so
downstream code never branches on precision. None of the three is a bare 64-bit
integer, so none gets a generated impl. That is the case
[`with_manual_domain_type`](../configuration/conversion-vs-domain.md#option-b-manual-impl-concrete-signatures-your-own-conversion-logic)
is for: concrete domain accessor signatures from ergo-sbe, conversion body from you.

Distinguish the three precisions with single-element composites (a distinct
Rust type per precision: `TimestampMillis(u64)` is not `TimestampNanos(u64)`
even though the wire shape is identical):

```xml
<composite name="TimestampMillis"><type name="ts" primitiveType="uint64"/></composite>
<composite name="TimestampMicros"><type name="ts" primitiveType="uint64"/></composite>
<composite name="TimestampNanos"><type name="ts" primitiveType="uint64"/></composite>

<field name="createdAt" id="1" type="TimestampNanos"/>
<field name="updatedAt" id="2" type="TimestampMicros"/>
<field name="deletedAt" id="3" type="TimestampMillis"/>
```

One `with_manual_domain_type(selector, path)` call per composite, all with the
same target type, goes in `build.rs`:

```rust,ignore
use ergo_sbe::{ConversionSelector, GenerationConfig};

let config = GenerationConfig::new("msgs")
    .with_manual_domain_type(
        ConversionSelector::named_type("TimestampNanos"),
        "jiff::Timestamp",
    )
    .with_manual_domain_type(
        ConversionSelector::named_type("TimestampMicros"),
        "jiff::Timestamp",
    )
    .with_manual_domain_type(
        ConversionSelector::named_type("TimestampMillis"),
        "jiff::Timestamp",
    );
```

Each composite is a new named type, so there is no built-in
template to offer: write the impls yourself, one pair per precision
(the traits live at the root of the generated module as `TryFromSbe` /
`TryToSbe`; import from there: each module has its own, and `ergo-sbe` exports
none):

```rust,ignore
// my_msgs is the module name passed to GenerationConfig::new("my_msgs")
use jiff::Timestamp;
use my_msgs::{TryFromSbe, TryToSbe};
use my_msgs::{TimestampMillis, TimestampMicros, TimestampNanos};

impl TryFromSbe<TimestampNanos> for Timestamp {
    type Error = &'static str;
    fn try_from_sbe(wire: TimestampNanos) -> Result<Self, Self::Error> {
        // A single-member composite wraps its wire bytes: TimestampNanos([u8; 8]).
        let ns = u64::from_le_bytes(wire.0);
        Timestamp::from_nanosecond(i128::from(ns)).map_err(|_| "timestamp out of range")
    }
}
impl TryToSbe<TimestampNanos> for Timestamp {
    type Error = &'static str;
    fn try_to_sbe(&self) -> Result<TimestampNanos, Self::Error> {
        // The wire type is uint64: pre-epoch has no representation, so it is
        // an error. `as u64` on a negative value would wrap silently.
        let ns = u64::try_from(self.as_nanosecond()).map_err(|_| "timestamp before 1970")?;
        Ok(TimestampNanos(ns.to_le_bytes()))
    }
}

impl TryFromSbe<TimestampMicros> for Timestamp {
    type Error = &'static str;
    fn try_from_sbe(wire: TimestampMicros) -> Result<Self, Self::Error> {
        let us = i64::try_from(u64::from_le_bytes(wire.0)).map_err(|_| "timestamp out of range")?;
        Timestamp::from_microsecond(us).map_err(|_| "timestamp out of range")
    }
}
impl TryToSbe<TimestampMicros> for Timestamp {
    type Error = &'static str;
    fn try_to_sbe(&self) -> Result<TimestampMicros, Self::Error> {
        let us = u64::try_from(self.as_nanosecond().div_euclid(1_000))
            .map_err(|_| "timestamp before 1970")?;
        Ok(TimestampMicros(us.to_le_bytes()))
    }
}

impl TryFromSbe<TimestampMillis> for Timestamp {
    type Error = &'static str;
    fn try_from_sbe(wire: TimestampMillis) -> Result<Self, Self::Error> {
        let ms = i64::try_from(u64::from_le_bytes(wire.0)).map_err(|_| "timestamp out of range")?;
        Timestamp::from_millisecond(ms).map_err(|_| "timestamp out of range")
    }
}
impl TryToSbe<TimestampMillis> for Timestamp {
    type Error = &'static str;
    fn try_to_sbe(&self) -> Result<TimestampMillis, Self::Error> {
        let ms = u64::try_from(self.as_nanosecond().div_euclid(1_000_000))
            .map_err(|_| "timestamp before 1970")?;
        Ok(TimestampMillis(ms.to_le_bytes()))
    }
}
```

All three fields now return the same app type despite three wire precisions:

```rust,ignore
let created: jiff::Timestamp = dec.created_at()?;
let updated: jiff::Timestamp = dec.updated_at()?;
let deleted: jiff::Timestamp = dec.deleted_at()?;

enc.created_at(jiff::Timestamp::now())?;
enc.updated_at(jiff::Timestamp::now())?;
enc.deleted_at(jiff::Timestamp::now())?;
```

If you forget one of the impls, the compile error names it directly
(`` `Timestamp` has no `TryFromSbe<TimestampMillis>` impl ``)
instead of the default trait-bound message.

## Keep chrono

ergo-sbe has no built-in chrono mapping: chrono is unmaintained
(RUSTSEC-2026-0543). You can still use it. Register
`chrono::DateTime<chrono::Utc>` with `with_manual_domain_type` and write its two
impls yourself. Your application code does not change.

```rust,no_run
{{#include ../../../examples/chrono-timestamps.rs:chrono_config}}
```

```rust,no_run
{{#include ../../../examples/chrono-timestamps.rs:chrono_impls}}
```

Add chrono to your own `[dependencies]`.

**Check `timeUnit` before you copy this.** The built-in conversion rescales a
coarser `timeUnit`; your impl receives the field's raw value in that unit. The
impls above read nanoseconds, so use them for nanosecond fields only. For a
millisecond or microsecond field, give it a type of its own with
`ConversionSelector::field_path`, or keep the jiff mapping and convert where you
need chrono:
`chrono::DateTime::from_timestamp_nanos(i64::try_from(ts.as_nanosecond())?)`.
