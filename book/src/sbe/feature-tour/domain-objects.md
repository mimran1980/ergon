# Domain objects (DTOs)

`with_domain_objects` generates an owned struct per message, `CarDomain` for `Car`,
which outlives the buffer.

> **Not for the hot path.** Decoding one allocates (`Vec`, `String`) and copies
> every field. Use it for tools, logs and offline work.

`with_domain_type` is something else: it changes the Rust type of one field.
Borrowed view versus owned snapshot:
[Flyweight vs whole struct](../core-concepts/flyweight-vs-struct.md).
`with_conversion` versus `with_domain_type`:
[with_conversion vs with_domain_type](../configuration/conversion-vs-domain.md).
Which groups re-encode in bulk from the DTO, and the encode/decode recipe:
[Domain DTOs](../recipes/domain-dtos.md).

This fixture uses `DomainVarData::Strings`:

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_car_domain_dto}}
```
*(This code comes from the `sbe-feature-tour` sample crate.)*
