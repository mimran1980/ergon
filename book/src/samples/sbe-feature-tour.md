# SBE feature tour

Standalone laboratory sample for ergo-sbe (`publish = false`). This is the
crates.io / docs.rs teaching entry.

## Conversion: three styles in one crate

`build.rs` uses different APIs for different selectors:

```rust,no_run
{{#include ../../../samples/sbe-feature-tour/build.rs:build_rs_example}}
```
*(The real `build.rs`; this code is compiled and tested in CI.)*

The generated code is included via `#[path = "generated/feature_tour.rs"]`,
so no `sbe_mod!` is needed. See [Build patterns](./build-patterns.md).

| Selector | Config | Decode API | Encode API | Who writes the impl? |
|----------|--------|------------|------------|-----------------------|
| `BooleanType` | `with_domain_type(.., "bool")` | `dec.available()?` | `enc.available(true)?` | ergo-sbe |
| `UTCTimestamp` | `with_domain_type(.., "jiff::Timestamp")` | `dec.timestamp()?` | `enc.timestamp(t)?` | ergo-sbe |
| `Decimal` (Quote) | `with_conversion` only | `dec.price_as::<T>()?` | `enc.price_from(&t)?` | app (generic, any `T`) |
| `ManualDecimal` (Quote) | `with_manual_domain_type(.., rust_decimal)` | `dec.manual_price()?` | `enc.manual_price(v)?` | app (one concrete type) |

Runnable proof for the `Decimal` row: `demo_conversion_only` in
`src/lib.rs` (uses both `rust_decimal` and a tiny `FixedPrice`
adapter on the same buffer). Runnable proof for the `ManualDecimal` row:
**`demo_domain_type_manual_impl`** has the same concrete `manual_price(...)?`
signature `DomainImpl::Generated` would give you, but the `impl
TryFromSbe<ManualDecimal>` / `TryToSbe<ManualDecimal>` above it are a literal
copy-paste of the doc comment ergo-sbe put on the generated method (see
[with_conversion vs with_domain_type](../sbe/configuration/conversion-vs-domain.md#option-b-manual-impl-concrete-signatures-your-own-conversion-logic)).

### Quick rule

The comparison, including manual impls, is
[with_conversion vs with_domain_type](../sbe/configuration/conversion-vs-domain.md).
Call only one of the three for a given selector. The rows above are this
sample's selectors, not a second copy of that page.

Other samples:

| Sample | Style |
|--------|--------|
| [L3 order book](l3-book.md) | `with_domain_type` only |
| [Exchange example](exchange-example.md) | `with_conversion` only |

## Feature map and demos

| Feature | Demo |
|---------|------|
| Fixed message + `compute_length_with_header()` | `demo_fixed_heartbeat` |
| Staged `CarEncodedLength` | `demo_car_size_and_encode` |
| Consuming decoder stages | `demo_car_decode_stages` |
| Owned DTO | `demo_car_domain_dto` |
| `AnyMessage` | `demo_any_message` |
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

## Run

```sh
cargo run  --manifest-path samples/sbe-feature-tour/Cargo.toml
cargo test --manifest-path samples/sbe-feature-tour/Cargo.toml
```

After build, generated source is under `src/generated/feature_tour.rs`.
