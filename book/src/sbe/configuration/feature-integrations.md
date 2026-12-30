# Feature integrations

For variable-length data (var-data), enable the corresponding `ergo-sbe` Cargo
feature for both generation and use. The example enables short strings.

```toml
[build-dependencies]
ergo-sbe = { version = "0.1", features = ["compact_str"] }

[dependencies]
ergo-sbe = { version = "0.1", features = ["compact_str"] }
```

## Var-data types

| Cargo feature | Choose it for | Owned message setting in `with_domain_objects(..)` | Read one field and advance to the next stage |
|---|---|---|---|
| `compact_str` | Short symbols and venue codes. Up to 24 bytes fit inline on 64-bit targets | `DomainVarData::CompactStrings` | `into_<field>_as_compact_str()` |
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

For this application example enable **both** `compact_str` and `bytes` in both
sections. The message has a text field `symbol` and a binary field `payload`.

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
