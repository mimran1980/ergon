# Configuration

`GenerationConfig` in `build.rs` decides what is generated. The defaults suit most
schemas. Choose a page by the job you want the generator to do.

| You want | Page |
|---|---|
| Every option and its default | [GenerationConfig options](configuration/generation-config.md) |
| Your own Rust type for a wire field, such as `Decimal` or a timestamp | [with_conversion vs with_domain_type](configuration/conversion-vs-domain.md) |
| Short strings (`CompactString`), cheap string clones (`SmolStr`), shared bytes (`Bytes`) or timestamps (`jiff`) | [Feature integrations](configuration/feature-integrations.md) |
| Your own code after each generated type | [Code-generation hooks](configuration/hooks.md) |
| To use a schema's own extra attributes | [Extension XML](configuration/extension-xml.md) |

## Wire type vs app type

The full comparison is
[with_conversion vs with_domain_type](configuration/conversion-vs-domain.md).

| Name | Role |
|------|------|
| `Decimal` (schema composite) | Wire: generated type / `price_value()`, what is in the buffer |
| `Cents`, `rust_decimal::Decimal`, … | App types for the same price, in integer cents or as a decimal |

For a required price, choose `with_conversion` if callers choose the type `T`.
Use `with_domain_type` if the schema mapping fixes one type. `enc` writes the
value `v`, `dec` reads it and `?` passes on a conversion error.

| Direction | `with_conversion` | `with_domain_type` |
|---|---|---|
| Your value into the buffer | `enc.price_from(&v)?` | `enc.price(v)?` |
| The buffer into your value | `dec.price_as::<T>()?` | `dec.price()?` |
