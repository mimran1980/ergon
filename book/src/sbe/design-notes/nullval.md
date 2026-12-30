# Why NullVal instead of Option

An SBE enum may declare a `nullValue` in the schema: an explicit wire sentinel
that means "not present" / "not set". When the schema doesn't specify one, SBE
defaults to the encoding type's null sentinel: the maximum value for unsigned
types (e.g. `255` for `uint8`) and the minimum value for signed types (e.g.
`-128` for `int8`).

`nullValue` / `minValue` / `maxValue` on a type must fit the declared primitive
width. `nullValue="256"` on `uint8` is a parse error, because it would otherwise
collapse to `0` on the wire and make `Some(0)` indistinguishable from `None`. On
a `<field>` they have no effect, as in sbe-tool, and ergon prints a warning:
declare them on the field's type. See [Error diagnostics](../getting-started/error-diagnostics.md).

An early design tried wrapping every enum field in `Option<EventCode>` at the
field site:

```rust,ignore
// Option approach: rejected
pub fn event_code(&self) -> Option<EventCode> { … }
pub fn set_event_code(&mut self, val: Option<EventCode>) { … }
```

This was rejected for three reasons:

1. **API complexity.** Using `Option<EventCode>` at every access point forces
   every consumer to `.unwrap()` or match, even when the field is known to be
   populated. The `NullVal` approach gives you a plain `EventCode` type. If you
   care about null, check `code == EventCode::NullVal`; if you don't, just use
   it. (The wire encoding itself would be compatible either way: `None` maps to
   the null sentinel, `Some(v)` maps to `v`. The issue is ergonomics, not wire
   format.)

2. **Generated code complexity.** Every field site that uses `Option<EventCode>`
   needs a mapping in both accessor directions: more generated code, and the
   same wire format.

3. **Schema intent.** The schema declares a null sentinel as part of the enum's
   own value domain, not as a separate presence flag. A `NullVal` variant
   reflects that intent directly in the Rust type.

The chosen design adds a `NullVal` variant to every generated enum. It is the
same size as any other variant and wire-compatible with sbe-tool. Its runtime
cost is not measured here:

```rust,ignore
// ergo-sbe generated (conceptual)
pub enum EventCode {
    NullVal = 65535, // the uint16 default, or the schema's nullValue
    Ok = 200,
    Error = 400,
    Timeout = 408,
}
```

```mermaid
flowchart TD
    W["schema null on the wire"] --> N["default: a NullVal variant on the enum"]
    W --> O["opt-in with_null_as_option: None"]
    N --> U["use the value, or compare with NullVal"]
    O --> M["match Option"]
```

The bytes do not change between the two. `NullVal` is the default because
the schema's null is a value of the enum, and because a caller who does
not care about null should not have to match.

For an optional enum field (by its own `presence`, else its `<enum>`'s) the accessor returns
`EventCode`, with `NullVal` for null; it returns `Option<EventCode>` for a
`sinceVersion` field or with `with_null_as_option`. Neither form allocates.

On encode, `fixed(&FixedFields)` always writes every fixed field: `Some(v)`
writes the value and `None` writes the exact schema null wire image (including
nested optional composite members). Dirty buffer reuse is therefore safe when
you go through `fixed`. Prefer that path for whole-message encodes.

`apply_nulls()` remains on the unfixed encoder after
`wrap_and_apply_header` when you set individual optional fields piecemeal
instead of using `FixedFields`. See
[Encode and decode](../getting-started/encode-decode.md#optional-fields-and-apply_nulls).

## Opting into `Option<T>` with `with_null_as_option`

Choose `with_null_as_option` for a named enum or `with_all_enums_as_option`
for the whole schema. `NullVal` becomes `None`, including unknown values
folded into `NullVal`. Known non-null variants become `Some(v)`. The wire
bytes stay the same. Use `try_from_raw` to distinguish unknowns from nulls.

```rust,ignore
use ergo_sbe::{ConversionSelector, GenerationConfig};

// Individual enum → Option<Enum>
let config = GenerationConfig::new("msgs")
    .with_null_as_option(ConversionSelector::named_type("EventCode"));

// Every enum in the schema → Option<Enum>
let config = GenerationConfig::new("msgs")
    .with_all_enums_as_option();
```

The getter changes:

```rust,ignore
// Default
pub fn code(&self) -> EventCode { … }
// with_null_as_option
pub fn code(&self) -> Option<EventCode> { … }
```

The `as_option()` method is also generated on every enum for manual use:
`event_code.as_option()` returns `Option<EventCode>`.

## Null-aware accessors on BooleanType

A boolean enum is named `BooleanType`, has `semanticType="Boolean"`, or has just two
values named as a yes/no pair. Its value 0 must mean false and its value 1 true, so an
enum with `Yes` = 0 is not one. A DTO field of a boolean with a third value stays the enum.
The fields of a boolean also have a fallible `{field}_bool()` getter and a `{field}_bool(v)` setter:

```rust,ignore
// Standard getter: returns the enum variant (raw wire discriminant).
pub fn available(&self) -> BooleanType { … }

// Null-aware: rejects NullVal (returns Err); Ok(true/false) otherwise.
pub fn available_bool(&self) -> Result<bool, DecodeError> { … }

// A `sinceVersion > 0` field can also be absent, so its getter adds the
// `Option` layer, at message and group level. The null of an optional field
// is Ok(None) too, and so is any null under `with_null_as_option` or
// `with_all_enums_as_option`. An undeclared value is Err:
pub fn added_later_bool(&self) -> Result<Option<bool>, DecodeError> { … }
```

## Generated enum mappings

`with_enum_mapping` maps an SBE enum onto an application enum that has no
`NullVal` (see [App types](../recipes/app-types-composites.md#nullval-and-unknown-values)).
There, `NullVal` is never turned into a variant: it decodes as
`sbe_rt::MappingError::NullEnum`, or as `None` when the enum is also under
`with_null_as_option`. Because the decoder folds an undeclared discriminant
into `NullVal`, an unknown value reaches the mapping as that same `NullVal`.
`Enum::try_from_raw` keeps the two apart: see
[Unknown enum values](../recipes.md#unknown-enum-values).
