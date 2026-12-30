# Recipes

Runnable code: [sbe-feature-tour](https://github.com/mimran1980/ergon/tree/main/samples/sbe-feature-tour) `src/lib.rs`.

- [Aeron try_claim](recipes/aeron-try-claim.md)
- [Display / Debug](recipes/display-debug.md)
- [Schema descriptions as rustdoc](recipes/schema-rustdoc.md)
- [Domain DTOs](recipes/domain-dtos.md)
- [App types on composites](recipes/app-types-composites.md)
- [Timestamp conversions](recipes/timestamps.md)

## Quick reference

**Known group count:** give it first.

```rust,no_run
{{#include ../../../samples/sbe-feature-tour/src/lib.rs:encode_sample_car}}
```

**Unknown count:** `<group>_unknown_size` writes the count after the closure returns:

```rust,ignore
let len = CarEncoder::wrap_and_apply_header(&mut buf, 0)
    .fixed(&fields)
    .fuel_figures_unknown_size(|g| {
        for row in rows {
            g.add(|mut e| {
                e.speed(row.speed).mpg(row.mpg);
                e.usage_description_as_str(&row.usage)
            })?;
        }
        Ok(())
    })?
    .performance_figures(0, |_| Ok(()))?
    .manufacturer_as_str("Honda")?
    .model_as_str("Civic")?
    .activation_code_as_str("active")?
    .encoded_length_with_header();
```

**From an iterator:** `<group>_from(iter)` takes the count from `len()`, so the iterator must be an
`ExactSizeIterator`. After a `filter`, use `_unknown_size` instead. Entries with strings or nested
groups also take a closure: see [Iterator groups](feature-tour/iterator-groups.md).

```rust,no_run
{{#include ../../../samples/sbe-feature-tour/src/lib.rs:demo_group_from}}
```

## Unknown enum values

The discriminant is the number sent for an enum. `NullVal` represents the
schema's null. With default getters it also represents an unknown number.
Choose a call by whether you need to keep the number or reject the frame.

| Task | Call or option | Result for an unknown number |
|---|---|---|
| Keep decoding; unknown means "not set" | Typed getter, e.g. `dec.code()` | `from_raw` folds every undeclared discriminant into `NullVal`; the decode continues |
| See the byte that arrived | `dec.raw_code()` | The raw discriminant unchanged (`u8`, …); schema null and unknown stay distinguishable. The name is the same under a conversion; `code_wire()` is the enum, with an unknown byte already folded into `NullVal` |
| Tell schema null from unknown, typed | `EventCode::try_from_raw(dec.raw_code())` | `Ok(NullVal)` only for the schema's null value; an undeclared value is `Err(sbe_rt::UnknownEnum { discriminant })` |
| Refuse the frame | `GenerationConfig::with_validate(true)`, then `dec.validate()?` | `ValidateError::UnknownEnum { field, discriminant }` |

```rust,no_run
{{#include ../../../samples/sbe-feature-tour/src/lib.rs:demo_unknown_enum}}
```
*(From `samples/sbe-feature-tour`, compiled and run in that crate's tests.)*

A `match` on `dec.code()` cannot tell the schema's null from an unknown value.
Call `try_from_raw` for that. `validate()` is opt-in and walks every field and
group entry, so keep it off the hot path
([Value validation](core-concepts/trust-boundary.md#value-validation-opt-in));
the fold itself is explained in
[Why NullVal instead of Option](design-notes/nullval.md).
