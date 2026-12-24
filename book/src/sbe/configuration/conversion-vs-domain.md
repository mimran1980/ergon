# with_conversion vs with_domain_type

This is the only full comparison of `with_conversion` and `with_domain_type`.
An owned DTO (`with_domain_objects`) is a different switch:
[Domain objects](../feature-tour/domain-objects.md),
[Domain DTOs](../recipes/domain-dtos.md),
[Flyweight vs whole struct](../core-concepts/flyweight-vs-struct.md).

Do not call both for the same selector: a domain type already enables conversion.

| | A: `with_conversion` | B: `with_domain_type` |
|--|---------------------------|---------------------------|
| Idea | Generic convert API; you plug in any app type | Always use this Rust path |
| **build.rs** | `.with_conversion(named_type("Decimal"))` | `.with_domain_type(…, "rust_decimal::Decimal")` |
| **You write** | `TryFromSbe<Decimal>` / `TryToSbe<Decimal>` for your type | Usually nothing for bool / rust_decimal / jiff |
| **Decode** | `let p: Cents = dec.price_as()?` | `let p: rust_decimal::Decimal = dec.price()?` |
| **Encode** | `enc.price_from(&cents)?` | `enc.price(rust_decimal::Decimal::new(12345, 2))?` |
| **Raw wire** | `price_value()` / `price_wire(...)` | same when conversion is active |
| **Sample** | [exchange-example](https://github.com/mimran1980/ergon/tree/main/samples/exchange-example) · [demo_conversion_only](https://github.com/mimran1980/ergon/blob/main/samples/sbe-feature-tour/src/lib.rs) | [l3-book](https://github.com/mimran1980/ergon/tree/main/samples/l3-book) |

### Which fields a selector reaches, and what shape you get

A selector matches by precedence (exact `FieldPath`, then `SemanticType`, then
an `ExtensionAttr` schema mark, then `NamedType`), so a blanket mapping plus
one per-field override behaves the way it reads, whatever order you register
them in. Paths are `"Message.field"`, extended with group names inside a group
(`"Order.legs.price"`).

`extension_attr("exponent")` selects fields whose schema carries a namespaced
`exponent` attribute (any prefix); `extension_attr_value("exponent", "price")`
also requires that exact value. Marks select fields only: the Rust
type always comes from `build.rs`, never from the schema. `ExtensionAttr`
reaches message and group fields (nested group entries included); marks on
`<data>`, `<group>` elements and type-level declarations are visible to
[hooks](hooks.md) only.

`named_type` matches a composite, enum or set by name, or a primitive alias:
with `<type name="Timestamp" primitiveType="uint64"/>`,
`named_type("Timestamp")` selects every field declared `type="Timestamp"`, in
messages and groups. It never matches a bare primitive (`uint64`).

A selector that cannot apply fails generation instead of being skipped:

| Config | `GenerateError` |
|---|---|
| `field_path` / `semantic_type` / `extension_attr` that matches no field | `InvalidConversion`: "matches no field in the schema" |
| `named_type` naming no composite, enum or set, and no alias a field uses | `InvalidConversion`: "no matching type found in schema" |
| `with_domain_type` / `with_manual_domain_type` twice on one selector, different types | `InvalidConversion`: "mapped to both `A` and `B`" |
| a domain-type selector whose every field a higher-precedence selector takes | `InvalidConversion`: "every field it matches takes a higher-precedence selector" |
| two extension domain selectors tie on one field with different types | `InvalidConversion`: "ambiguous extension selectors for field …" |
| `with_null_as_option` on anything but `named_type(<enum>)` | `InvalidConfiguration` |
| `with_domain_type(.., "jiff::Timestamp")` on a 64-bit integer that is no `UTCTimestamp` | `InvalidConversion`: "field `M.f` has no `semanticType="UTCTimestamp"`, …" |
| a manual and a built-in conversion to one type over one wire type | `InvalidConversion`: "field `M.f` has your own `T` impl, …" |

When the schema has names close to an unknown one, the reason ends
`(did you mean …?)` with up to three of them.

`generate_multi` resolves each selector against the union of its schemas. A
later `with_enum_mapping` / `with_composite_mapping` for the same type still
replaces an earlier one.

What the accessor gives you depends on the field's shape, because it mirrors
the raw accessor it delegates to:

| Field | `with_conversion` | `with_domain_type` |
|-------|-------------------|--------------------|
| Required, `sinceVersion=0` | `price_as::<T>() -> Result<T, _>` | `price() -> Result<T, _>` |
| `sinceVersion > 0` | `Result<Option<T>, _>` | `Result<Option<T>, _>` |
| `presence="optional"` scalar | `Result<Option<T>, _>` | `Result<Option<T>, _>` |

The `Option` layer means "no value on the wire": absent at this version, or
the schema null value. It is never used to report a bad value; an invalid wire
value is the `Err`.

Composites, enums, and sets all take domain types. Fixed arrays and optional
scalars keep their wire type in a domain DTO even when a selector matches
them. The flyweight still gets the converted accessor, but the owned struct
stores `[u8; N]` / `Option<i64>`.

{{#include ../../diagrams/conversion-selectors.html}}

### Option A: you choose the app type (`Cents`)

```rust,no_run
{{#include ../../../examples/conversion-config.rs:with_conversion}}
```
*(From `book/examples/conversion-config.rs`, a self-contained program that compiles against `ergo-sbe`.)*

```rust,no_run
{{#include ../../../examples/conversion-app-code.rs:adapter_impl}}
```
*(From `book/examples/conversion-app-code.rs`: the app adapter pattern, compiled against tour_codec.)*

```rust,ignore
{{#include ../../../examples/conversion-app-code.rs:conversion_encode_decode}}
```
*(Same file: generic `_from`/`_as` encode/decode with `with_conversion`.)*

### Option B: one fixed app type

```rust,no_run
{{#include ../../../examples/conversion-config.rs:with_domain_type}}
```
*(Same source file, `book/examples/conversion-config.rs`.)*

Under `with_domain_type` the accessors are concrete: `price(value)?` writes and
`price()?` reads, with no `price_from` or `price_as` for that field.


Both styles on different fields:

```rust,ignore
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_conversion_only}}
```
*(This code comes from the `sbe-feature-tour` sample crate.)*

### Option B, manual impl: concrete signatures, your own conversion logic

`with_domain_type(selector, path)` is the common case: ergo-sbe also generates
the `TryFromSbe`/`TryToSbe` impl for `bool` / `rust_decimal::Decimal` /
`jiff::Timestamp`. If you need different conversion behaviour for one of
those exact three types (a custom rounding rule, stricter validation,
different null handling), call additive [`with_manual_domain_type`](https://docs.rs/ergo-sbe/latest/ergo_sbe/struct.GenerationConfig.html#method.with_manual_domain_type)
instead: same generated `price(...)?` / `price()?` signatures, but you
write the impl:

```rust,ignore
{{#include ../../../../sbe/tests/baseline_test.rs:with_domain_type_manual_impl_config}}
```

```rust,ignore
{{#include ../../../../sbe/tests/baseline_test.rs:with_domain_type_manual_impl_usage}}
```
*(From `domain_type_manual_impl_uses_callers_own_impl` in
`sbe/tests/baseline_test.rs`, a real generated-and-compiled test. Any
`rust_type` string that *isn't* one of the three built-ins never gets an
auto-generated impl regardless of `DomainImpl`; the setting only matters for
opting those three in or out.)*

A module (or shared module) has one impl per type and wire type, so a built-in
field and a manual field of the same pair, such as two `uint64` timestamps,
cannot share one. Map your
field to a type of your own, or switch the built-in mapping to manual too (for
`bool` and `Decimal`, one manual `named_type` mapping and no other of the type).

If you forget the impl, two things soften it. First, the compile error names the
missing impl directly instead of the default trait-bound message:

```text
error[E0277]: `rust_decimal::Decimal` has no `TryFromSbe<Decimal>` impl
  |
  | missing `impl TryFromSbe<Decimal> for rust_decimal::Decimal`
  |
  = note: if this field uses DomainImpl::Manual, the generated domain
          accessor's doc comment has a ready-to-paste starting point
```

Second, for the three built-ins that pointer is real on a message's own
fields: the generated `price` method's doc comment (visible on hover, or in
`cargo doc`) carries the *exact* impl `DomainImpl::Generated` would have
written; copy it out and adjust. It is there when you select `bool` or
`Decimal` with `named_type`, and `jiff::Timestamp` with
`semantic_type("UTCTimestamp")`. A field inside a group has no such comment. `sbe/tests/baseline_test.rs`'s
`domain_type_manual_impl_doc_comment_has_generated_snippet` asserts this
snippet is present in the generated source.

### What your domain type must implement

For the codec alone, only `Debug`: the generated `Display`/`Debug` bodies format
domain values with `{:?}`, so a plain `#[derive(Debug)]` struct works. With
`with_domain_objects` also `Clone`, `Copy` and `PartialEq`: the owned `*Domain`
struct derives `Clone` and `PartialEq`, and its `encode` copies the value out.
`Display` is never required. `TryFromSbe::Error` / `TryToSbe::Error` is a separate
associated type and *does* need `Debug + Display`; `&'static str` satisfies it.

### Option C: generated mappings for enums and composites

When the application type mirrors the SBE type (an enum with the same
variants, a struct with the same members), `with_enum_mapping` and
`with_composite_mapping` generate the `TryFromSbe` / `TryToSbe` impls
(exhaustive, with renames) and register the domain type in one call. The
accessors look exactly like Option B's. See
[App Types on Composites](../recipes/app-types-composites.md#generated-mappings).
