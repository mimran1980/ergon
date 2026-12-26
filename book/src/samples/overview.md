# Samples: teaching path

Small crates you can run from a checkout of the repository. They show the APIs. They
are not production code.

| Step | Sample | Why |
|------|--------|-----|
| 1 | [SBE feature tour](sbe-feature-tour.md) | Every feature on one schema: stages, EncodedLength, checked constructors + verify, Display, DTO with `DomainVarData::Strings`, all three conversion styles |
| 2a | [L3 order book](l3-book.md) | Nested/ragged books; `with_domain_type` only; build-dep only (`#[path]` into `src/generated/`) |
| 2b | [Exchange example](exchange-example.md) | Multi-schema; `with_conversion` only; IPC + app `TryFromSbe` |
| 3 | [Codegen as a library](codegen-library.md) | Generator as a library (no `build.rs`) |
| Later | [Cluster tutorial](cluster-tutorial.md) (in the cluster part) | Connect, send, poll, keep-alive, close; the loop follows a new leader |
| Later | [Cluster HA orderbook](cluster-ha-orderbook.md) (cluster, in depth) | Claim-based Cluster publishing of full L2 snapshots; epoch/sequence recovery across failover |
| Later | [Cluster RFQ](cluster-rfq.md) (cluster, in depth) | RFQ and auction clients that check the service's answers |

```sh
# 1: start here
cargo run  --manifest-path samples/sbe-feature-tour/Cargo.toml

# 2: pick the conversion style you want
cargo run  --manifest-path samples/l3-book/Cargo.toml
cargo test --manifest-path samples/exchange-example/Cargo.toml
```

**Rule of thumb:** one conversion style per schema type
(`with_domain_type` *or* `with_conversion`, not both for the same selector).

## Conversion: which sample uses what

| Sample | Config | Decode / encode surface |
|--------|--------|-------------------------|
| [L3 order book](l3-book.md) | `with_domain_type` only | `dec.price()?` returns `Decimal`; `enc.price(d)?` |
| [Exchange example](exchange-example.md) | `with_conversion` only | `dec.price_as::<T>()?`; `enc.price_from(&t)?` (+ app `TryFromSbe`) |
| [SBE feature tour](sbe-feature-tour.md) | All three (different selectors) | bool/timestamp concrete (`Generated`); Decimal generic (`demo_conversion_only`); ManualDecimal concrete + app impl (`demo_domain_type_manual_impl`) |

```rust,no_run
{{#include ../../examples/conversion-config.rs:with_conversion}}
```
```rust,no_run
{{#include ../../examples/conversion-config.rs:with_domain_type}}
```
