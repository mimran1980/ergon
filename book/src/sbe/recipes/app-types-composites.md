# App types on composites

A wire `Decimal { mantissa, exponent }` can read and write as a Rust type of your
choice. You choose in `build.rs`:

Option A, generic converter (`with_conversion`): the generated codec
emits `price_from<T: TryToSbe<Decimal>>()` and `price_as<T: TryFromSbe<Decimal>>()`.
You implement the trait for any app type. One wire type, many app types.

Option B, concrete mapping (`with_domain_type`): the generated codec
emits `price(rust_decimal::Decimal)?` and `price()? -> rust_decimal::Decimal`.
One type per selected field. Built-in mappings supply the trait implementations.

Option C, generated mapping (`with_enum_mapping`, `with_composite_mapping`):
for an enum or composite whose application counterpart has the same shape,
ergo-sbe writes the `TryFromSbe` / `TryToSbe` impls too. See below.

Full comparison with code examples: [with_conversion vs with_domain_type](../configuration/conversion-vs-domain.md).

## Generated mappings

An application enum that mirrors an SBE enum, and a struct that mirrors a
composite, need no hand-written conversion:

```rust,ignore
{{#include ../../../../sbe/tests/type_mapping_test.rs:mapping_config}}
```

```rust,ignore
{{#include ../../../../sbe/tests/type_mapping_test.rs:app_types}}
```
*(From `sbe/tests/type_mapping_test.rs`, which generates, compiles and runs
these against the plain codec.)*

Each mapping also acts as a `with_domain_type` for its type, so every field of
that type takes the application type: `dec.side()? -> app::Side`,
`enc.leg(leg)?`, and the application type in a domain DTO (a DTO field of an
enum named `BooleanType`, or with `semanticType="Boolean"`, stays `bool`, as
under `with_domain_type`). A `presence="constant"` field of a mapped enum has
the same domain getter beside its `*_wire` getter, and no setter. The wire
bytes are the ones the plain codec writes.

A mapped setter's error is `sbe_rt::MappingError`, which converts into
`sbe_rt::EncodeError`, so `enc.leg(leg)?` works inside an encode or `send`
closure. A domain DTO's `encode` and `encode_from` report the same refusal as
`EncodeError::Conversion`, with the field's path and the index of its entry
in each group on the way (`fills[1].leg`) and the `MappingError` itself.

**Enum** (`EnumMapping`). A schema variant maps to the application variant of
the same generated name (`sellShort` maps to `SellShort`) unless renamed. Both
impls are exhaustive `match`es, so an application enum that lacks a schema
variant, or has one the schema lacks, does not compile.

**Composite** (`CompositeMapping`). `TryFromSbe` is a struct literal built
from the composite's getters, `TryToSbe` calls the composite's `new`; a
member fills the field of the same snake-case name unless renamed. Constant
members have no field (they are not on the wire). An optional scalar member is
an `Option` field: `None` writes the member's null value, and `Some` of the
null value, which would read back as `None`, is refused. A member whose enum
or composite has its own generated mapping uses that mapping's application
type (`price: app::Px`, `side: app::Side` above); every other member keeps its
generated wire type. A struct missing a member's field, or with a field no
member fills, does not compile.

### `NullVal` and unknown values

`NullVal` has no application value, so decoding it is an explicit
`sbe_rt::MappingError::NullEnum`, never a default variant. The generated
decoder folds every discriminant the schema does not declare into `NullVal`
before the mapping sees it, so an unknown value is the same error: the mapping
cannot tell it from the schema null, and only the decoder's `raw_<field>()`
still reads the wire byte. With `with_null_as_option` on the enum, both read as
`Ok(None)` instead:

```rust,ignore
{{#include ../../../../sbe/tests/type_mapping_test.rs:null_and_unknown}}
```

On a `presence="optional"` field, `NullVal` is not an error but the field
being absent, so a mapped enum that such a field uses needs
`with_null_as_option`: without it, generation fails with
`GenerateError::InvalidConfiguration` naming the field, instead of every
valid frame that leaves the field out failing to decode.

## A price that can be absent

SBE has no null for a whole composite, so one member must be optional:

```xml
<composite name="OptionalDecimal">
  <type name="mantissa" primitiveType="int64" presence="optional"/>
  <type name="exponent" primitiveType="int8"/>
</composite>
<!-- ... -->
<field name="stopPrice" id="3" type="OptionalDecimal" presence="optional"/>
```

Without it, `None` is written as zeros and reads back as a price of 0, and the build
warns about the field. With it, map the composite to an `Option`:

```rust,no_run
{{#include ../../../examples/conversion-config.rs:optional_decimal}}
```

The same wire value has a null mantissa in each row. Choose `Option` if absence
is valid, a plain decimal if it is an error, or the wire composite for direct
access. A DTO is an owned data transfer object.

| Application mapping | Result of `stop_price()` when the mantissa is null |
|---|---|
| `Option<rust_decimal::Decimal>` | `Ok(None)`. The setter and the DTO take the `Option` too |
| `rust_decimal::Decimal` | `Err("null Decimal mantissa")`, and a DTO refuses the message with that reason |
| No mapping | An `OptionalDecimal` whose `mantissa()` is `None` |

A price that is the schema's null value is refused, because it would read back as absent.

A field with `sinceVersion` adds an `Option` of its own: `Ok(None)` is a message from
before the field, and `Ok(Some(None))` a price that is absent.
