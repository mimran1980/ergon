# Feature integrations

Optional types for the generated code. Each but `jiff` is a Cargo feature of
`ergo-sbe`, needed in both dependency sections:

```toml
[build-dependencies]
ergo-sbe = { version = "0.1", features = ["compact_str"] }

[dependencies]
ergo-sbe = { version = "0.1", features = ["compact_str"] }
```

## Var-data types

| Feature | Good for | Owned structs: `with_domain_objects(..)` | On a staged decoder |
|---|---|---|---|
| `compact_str` | symbols and venue codes: 24 bytes or fewer need no heap | `DomainVarData::CompactStrings` | `into_<field>_as_compact_str()` |
| `smol_str` | values cloned often: a clone costs the same at any length | `DomainVarData::SmolStrings` | `into_<field>_as_smol_str()` |
| `bytes` | forwarding: clones share one buffer | `DomainVarData::BytesCrate` | `into_<field>_as_bytes()` |

The two string accessors return an `Err` for bytes that are not UTF-8. `into_<field>_as_bytes()`
copies the field once, and its clones share that copy. `ergo-sbe` re-exports each crate, so the types are
`ergo_sbe::compact_str::CompactString`, `ergo_sbe::smol_str::SmolStr` and
`ergo_sbe::bytes::Bytes`.

In `build.rs`:

```rust,ignore
let config = GenerationConfig::new("msgs")
    .with_domain_objects(DomainVarData::CompactStrings)
    .with_domain_type(
        ConversionSelector::semantic_type("UTCTimestamp"),
        "jiff::Timestamp",
    );
```

In the application, for a message with a text field `symbol` and a binary field
`payload`:

```rust,ignore
let (symbol, next) = QuoteDecoder::try_decode(wire, 0)?.into_symbol_as_compact_str()?;
let (payload, _complete) = next.into_payload_as_bytes()?;
```

`var_data_types_bench` measures the three.

## jiff

Timestamps need no `ergo-sbe` feature. Map the fields with `with_domain_type`, as in
the `build.rs` above, and put `jiff = "1"` in your own `[dependencies]`:

```rust,ignore
let created: jiff::Timestamp = dec.created_at()?;
enc.created_at(jiff::Timestamp::now())?;
```

One selector covers every field with that `semanticType`, in its own `timeUnit`:
[Timestamp conversions](../recipes/timestamps.md).

The `jiff` feature adds helpers for raw `i64` values. Your code calls them, so only
`[dependencies]` needs it:

```rust,no_run
use ergo_sbe::jiff_converters::*;

let ts = i64_nanos_to_timestamp(1_720_000_000_000_000_000);
let ns = timestamp_to_i64_nanos(ts);
let micros = i64_micros_to_timestamp(1_720_000_000_000_000);
assert_eq!(timestamp_to_i64_micros(micros), 1_720_000_000_000_000);
```
