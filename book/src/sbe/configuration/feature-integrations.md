# Feature integrations

Optional Cargo features. Enable the first three on both `[build-dependencies]` and
`[dependencies]`. `jiff` only adds helpers your code calls, so `[dependencies]` alone.

| Feature | Best for |
|---------|----------|
| `compact_str` | Tickers / symbols / venue codes in DTOs (≤24 B inline) |
| `smol_str` | Long-lived DTOs that clone often |
| `bytes` | Relay / forwarding, shared buffers |
| `jiff` | Helpers between raw `i64` timestamps and `jiff::Timestamp` |

```toml
[build-dependencies]
ergo-sbe = { version = "0.1", features = ["compact_str"] }

[dependencies]
ergo-sbe = { version = "0.1", features = ["compact_str", "jiff"] }
```

Measure with `var_data_types_bench` / `jiff_converter_bench` rather than
quoting numbers from this page. DTO materialisation is never the hot path.

## CompactString

Primarily for domain DTOs. Replaces `String` with
`compact_str::CompactString` (≤24 bytes on the stack). The codec also gains
`into_<field>_as_compact_str()` on text var-data stages.

```rust,ignore
use ergo_sbe::{DomainVarData, GenerationConfig};

let config = GenerationConfig::new("msgs")
    .with_domain_objects(DomainVarData::CompactStrings);
```

```rust,ignore
pub struct QuoteDomain {
    pub symbol: ergo_sbe::compact_str::CompactString,
    pub venue: ergo_sbe::compact_str::CompactString,
    pub price: Decimal,
}
```

```rust,ignore
let (symbol, _next_stage) = L3BookDecoder::try_decode(wire, 0)?
    .skip_bids()?
    .skip_asks()?
    .into_symbol_as_compact_str()?;
```

## SmolStr

O(1) clone regardless of length. `DomainVarData::SmolStrings` plus
`into_<field>_as_smol_str()`.

```rust,ignore
let config = GenerationConfig::new("msgs")
    .with_domain_objects(DomainVarData::SmolStrings);
```

## Bytes

Reference-counted buffer. `DomainVarData::BytesCrate` plus
`into_<field>_as_bytes()`.

```rust,ignore
let config = GenerationConfig::new("relay")
    .with_domain_objects(DomainVarData::BytesCrate);
```

```rust,ignore
let original = bytes::Bytes::copy_from_slice(b"payload");
let clone = original.clone();
let sub = original.slice(4..);
```

```rust,ignore
let (payload, next) = stage.into_payload_as_bytes()?;
```

## jiff

Timestamp fields are usually `uint64` or `int64` with
`semanticType="UTCTimestamp"`. Map them to `jiff::Timestamp` with
`with_domain_type`. This needs no ergo-sbe feature, only `jiff = "1"` in your own
`[dependencies]`:

```rust,ignore
use ergo_sbe::{GenerationConfig, ConversionSelector};

let config = GenerationConfig::new("msgs")
    .with_domain_type(
        ConversionSelector::semantic_type("UTCTimestamp"),
        "jiff::Timestamp",
    );
```

```rust,ignore
let created: jiff::Timestamp = dec.created_at()?;
enc.created_at(jiff::Timestamp::now())?;
```

One `semantic_type("UTCTimestamp")` covers every field with that attribute.
Worked example: [Timestamps](../recipes/timestamps.md#one-selector-many-fields).

The `jiff` feature adds helpers for raw `i64` nanoseconds and microseconds:

```rust,no_run
use ergo_sbe::jiff_converters::*;

let ts = i64_nanos_to_timestamp(1_720_000_000_000_000_000);
let ns = timestamp_to_i64_nanos(ts);
let micros = i64_micros_to_timestamp(1_720_000_000_000_000);
assert_eq!(timestamp_to_i64_micros(micros), 1_720_000_000_000_000);
```

## Combining

```toml
[build-dependencies]
ergo-sbe = { version = "0.1", features = ["compact_str", "bytes"] }

[dependencies]
ergo-sbe = { version = "0.1", features = ["compact_str", "bytes"] }
jiff = "1"
```

```rust,ignore
let config = GenerationConfig::new("msgs")
    .with_domain_objects(DomainVarData::CompactStrings)
    .with_domain_type(
        ConversionSelector::semantic_type("UTCTimestamp"),
        "jiff::Timestamp",
    );
```
