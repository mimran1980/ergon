# SBE feature tour

One schema, with one function per `ergo-sbe` feature in
[`src/lib.rs`](https://github.com/mimran1980/ergon/blob/main/samples/sbe-feature-tour/src/lib.rs).
From a checkout of the repository:

```sh
cargo run --manifest-path samples/sbe-feature-tour/Cargo.toml
```

After the build, the generated code is in `src/generated/feature_tour.rs`.

## Conversion: three styles in one crate

`build.rs` uses different APIs for different selectors:

```rust,no_run
{{#include ../../../samples/sbe-feature-tour/build.rs:build_rs_example}}
```

`src/lib.rs` includes the generated file by its path
([Build patterns](./build-patterns.md)).

A selector names the schema type. Read across from build settings to generated
calls. Use generated conversions for supported types. Use generic `T` for a
choice at each call. Use manual conversion for one application type with your
own rules. `?` propagates conversion errors.

| Selector | Config | Decode API | Encode API | Who writes the impl? |
|----------|--------|------------|------------|-----------------------|
| `BooleanType` | `with_domain_type(.., "bool")` | `dec.available()?` | `enc.available(true)?` | ergo-sbe |
| `UTCTimestamp` | `with_domain_type(.., "jiff::Timestamp")` | `dec.timestamp()?` | `enc.timestamp(t)?` | ergo-sbe |
| `Decimal` (Quote) | `with_conversion` only | `dec.price_as::<T>()?` | `enc.price_from(&t)?` | app (generic, any `T`) |
| `ManualDecimal` (Quote) | `with_manual_domain_type(.., rust_decimal)` | `dec.manual_price()?` | `enc.manual_price(v)?` | app (one concrete type) |

`demo_conversion_only` shows the `Decimal` row: it reads one buffer as `rust_decimal`
and as the app's own `FixedPrice`. `demo_domain_type_manual_impl` shows the
`ManualDecimal` row. Its `TryFromSbe` and `TryToSbe` impls are pasted from the doc
comment `ergo-sbe` writes on the generated method
([how](../sbe/configuration/conversion-vs-domain.md#option-b-manual-impl-concrete-signatures-your-own-conversion-logic)).

Call only one of the three for a given selector. How to choose:
[with_conversion vs with_domain_type](../sbe/configuration/conversion-vs-domain.md).

## Feature map and demos

Find the function in `src/lib.rs` by task. Lengths count bytes. Stages enforce
field order. A data transfer object (DTO) owns its values. `bulk_add` handles
equal-sized entries, an iterator supplies entries one at a time and a closure
writes them in place. Use checked decoding for unknown input.

| Feature | Demo |
|---------|------|
| Fixed message + `compute_length_with_header()` | `demo_fixed_heartbeat` |
| Staged `CarEncodedLength` | `demo_car_size_and_encode` |
| Consuming decoder stages | `demo_car_decode_stages` |
| Owned DTO | `demo_car_domain_dto` |
| `AnyMessage`, and a message the schema does not have | `demo_any_message`, `demo_decode_frame` |
| `bulk_add` (fixed-stride leaf group) | `demo_bulk_add` |
| `<group>_from(iter)`, entry structs or a closure | `demo_group_from`, `demo_group_from_closure` |
| `<Message>Message` holder: var-data source, group iterator, unchecked tier | `demo_message_holder`, `demo_group_holder` |
| `sbe_rt::Lazy`: var-data written straight into the frame | `demo_lazy_var_data` |
| Checked decode / wrap / verify | `demo_try_vs_trusted` |
| Header first, then two fixed fields | `demo_partial_read` |
| Prove a frame, then `unsafe decode_unchecked` | `demo_decode_unchecked` |
| Unknown enum values: `try_from_raw` | `demo_unknown_enum` |
| Display / Debug | `demo_display_debug` |
| **`with_conversion` only** | `demo_conversion_only` |
| **`with_manual_domain_type`** | `demo_domain_type_manual_impl` |
| All of the above | `run_all` |
