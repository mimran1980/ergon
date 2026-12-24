# What generated code looks like

For a schema with one message (`Car`), `ergo-sbe` emits a single Rust module with:

## Decoder (flyweight over `&[u8]`)

```rust,ignore
// Each message gets a zero-allocation decoder.
pub struct CarDecoder<'a> {
    buf: &'a [u8], // private: the getters read without bounds checks
    offset: usize,
    acting_version: u16,
    acting_block_length: usize,
}

impl<'a> CarDecoder<'a> {
    // Illustrative only: real values come from your schema.
    pub const SCHEMA_ID: u16 = 1;
    pub const TEMPLATE_ID: u16 = 1;
    pub const BLOCK_LENGTH: usize = 45;
    pub const HEADER_LENGTH: usize = 8;

    // Checked framed entry (message start). Validates header + fixed extent.
    pub fn try_decode(buf: &'a [u8], pos: usize)
        -> Result<Self, sbe_rt::DecodeError> { ... }

    // Proves the header+fixed-body extent and panics if short.
    // Caller does not need `unsafe`: the proof is in the constructor.
    pub fn wrap(buf: &'a [u8], message_offset: usize,
               acting_block_length: usize, acting_version: u16)
        -> Self { ... }

    // Full dynamic-tail structural check (associated, not `car.verify()`).
    // It does not compare the template or schema id: `try_decode` does.
    pub fn verify(buf: &[u8]) -> Result<(), sbe_rt::VerifyError> { ... }

    // Fixed fields are random-access: zero-copy reads after a checked wrap.
    #[inline]
    pub fn serial_number(&self) -> u64 {
        let offset = self.offset + 0;
        u64::from_le_bytes(/* private read after extent proof */)
    }
}
```

## Encoder (type-state stages)

```rust,ignore
// Wire order is enforced by named stage types. The root encoder also carries a
// fields-state parameter: tails are reachable only after `fixed()`.
// `CHECKED` is `false` only on an encoder from `unsafe wrap_*_unchecked`.
pub struct CarEncoder<
    'a,
    H: sbe_rt::HeaderState = sbe_rt::HeaderPresent,
    F: sbe_rt::FieldsState = sbe_rt::FieldsUnfixed,
    const CHECKED: bool = true,
> { ... }
pub struct CarAfterFuelFigures<
    'a,
    H: sbe_rt::HeaderState = sbe_rt::HeaderPresent,
    const CHECKED: bool = true,
> { ... }
pub struct CarAfterPerformanceFigures<
    'a,
    H: sbe_rt::HeaderState = sbe_rt::HeaderPresent,
    const CHECKED: bool = true,
> { ... }
pub struct CarComplete<
    'a,
    H: sbe_rt::HeaderState = sbe_rt::HeaderPresent,
    const CHECKED: bool = true,
> { ... }

// `fixed()` moves FieldsUnfixed -> FieldsFixed; the tail methods exist only on
// the fixed phase, so `wrap(...).fuel_figures(...)` is a compile error.
pub type CarUnfixedEncoder<'a, H = sbe_rt::HeaderPresent> =
    CarEncoder<'a, H, sbe_rt::FieldsUnfixed>;

impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool>
    CarEncoder<'a, H, sbe_rt::FieldsUnfixed, CHECKED>
{
    pub fn fixed(self, fixed: &CarFixedFields)
        -> CarEncoder<'a, H, sbe_rt::FieldsFixed, CHECKED> { ... }
}

// Calling stages out of order is a type error: `CarEncoder` has no `asks()`.
impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool>
    CarEncoder<'a, H, sbe_rt::FieldsFixed, CHECKED>
{
    pub fn fuel_figures(self, count: u16, f: impl FnOnce(...) -> ...)
        -> Result<CarAfterFuelFigures<'a, H, CHECKED>, sbe_rt::EncodeError> { ... }
}
impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool> CarAfterFuelFigures<'a, H, CHECKED> {
    pub fn performance_figures(self, ...)
        -> Result<CarAfterPerformanceFigures<'a, H, CHECKED>, sbe_rt::EncodeError> { ... }
}
impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool> CarComplete<'a, H, CHECKED> {
    pub fn encoded_length_with_header(&self) -> usize { ... }
}
// Only when the header is in the buffer:
impl<'a, const CHECKED: bool> CarComplete<'a, sbe_rt::HeaderPresent, CHECKED> {
    pub fn as_bytes_with_header(&self) -> &[u8] { ... }
}
```

## Metadata: no field-name collisions

Utility methods like `remaining`, `buffer`, `as_bytes_with_header`, and
`as_body_bytes` live on a zero-copy metadata struct from `get_metadata()`.
A schema field named `remaining` or `buffer` therefore generates
`dec.remaining()` / `dec.buffer()` as field accessors, with no `_field` suffix.

Reserved decoder names (`ordered`, `memoized`, `acting_version`,
`acting_block_length`, …) still rename a colliding message-level field
(`ordered_field()`). Group entries do not rename against that list: if an
entry field is `actingVersion`, it keeps `acting_version()` and the metadata
getter is omitted.

Convenience accessors (`<group>_count`, `<field>_len`, ordered `fixed`) yield
to a same-named tail or field; the primary getter wins. A domain-typed field
counts: its getter takes the plain field name (renamed against the same
reserved list), so `orders_count` beside a group `orders` stays the field.
`reserved_name_clash_test`, `ordered_lane_test`.

### What does `remaining()` mean?

| Receiver | `remaining()` means |
|----------|---------------------|
| Group decoder (e.g. `FuelFiguresDecoder`) | Entry count left (`usize`), not bytes |
| `dec.get_metadata()` | Byte slice after the acting fixed block (`&[u8]`). `enc.get_metadata()` has no `remaining()`: a finished encoder has `into_remaining_mut()` |
| Schema field named `remaining` | Ordinary field accessor (natural name, no rename) |

Session framing (header then app payload) must use
`get_metadata().remaining()` for the payload bytes.

```rust,ignore
let dec = CarDecoder::try_decode(&buf, 0)?;
dec.serial_number();                              // field accessor, never collides
dec.get_metadata().remaining();                   // metadata, never collides
dec.get_metadata().buffer();                      // metadata, never collides
// Car has groups/var-data: metadata is fixed-block only (not a full frame).
dec.get_metadata().as_fixed_region_with_header()?;
// Complete frame after walking tails, or rescan without consuming:
// complete.as_bytes_with_header() / dec.as_bytes_with_header()?
dec.encoded_length_with_header()?;                // hot path stays on base struct
```

The metadata struct holds a reference to the parent (zero-copy):

```rust,ignore
pub struct CarDecoderMetadata<'m, 'a> {
    decoder: &'m CarDecoder<'a>,
}
```

Encoders have the same pattern. Fixed-only messages expose
`as_body_bytes` / `as_bytes_with_header` only after `fixed(&FixedFields)`
(on the encoder and on `FieldsFixed` metadata). Messages with tails use
`as_fixed_body_bytes` / `as_fixed_region_with_header` until the complete stage.

```rust,ignore
let meta = enc.get_metadata();
meta.as_fixed_body_bytes();            // fixed block only when message has tails
meta.as_fixed_region_with_header();    // header + fixed block, not the full frame
meta.message_offset();                 // message start in buffer
```

### Metadata limits (tailed messages)

| API | Span | Full Car frame? |
|-----|------|-----------------|
| `meta.limit()` | body start + acting block length | No: stops at fixed block end |
| `meta.as_fixed_region_with_header()?` | header + acting fixed block | No |
| `meta.remaining()` | bytes after that fixed end | May still include unread tails of *this* message |
| complete stage `as_bytes_with_header()` | header through last var-data | Yes (after walking tails) |
| `dec.as_bytes_with_header()?` (inherent rescan) | same full frame without consuming stages | Yes (rescans tails) |

Do not use `meta.limit()` as the next-message offset in a multi-message
buffer for Car-shaped schemas, because it truncates at the fixed block.

### `acting_version` / `acting_block_length` (dual surface)

These remain inherent on the message decoder for the hot path
(`dec.acting_version()`, `dec.acting_block_length()`) and are also exposed on
metadata (`dec.get_metadata().acting_version()`) for a uniform placement facet.
Both paths return the same values. They are reserved method names: a schema
field named `actingVersion` becomes `acting_version_field` on the decoder.

## Exact buffer sizing

```rust,ignore
// Fixed-only messages: const length.
let mut buf = [0u8; HeartbeatEncoder::compute_length_with_header()];

// Variable-length: staged builder (zero allocation).
let len = CarEncoder::compute_length()
    .fuel_figures_ragged(1, |ff| {
        ff.add()?.usage_description(5)?;
        Ok(())
    })?
    .performance_figures_ragged(0, |_| Ok(()))?
    .manufacturer(5)?
    .model(9)?
    .activation_code(6)?
    .encoded_length_with_header();
```

## Configuration controls output size

Every aspect of generated output is configurable:

```rust,ignore
GenerationConfig::new("msgs")
    .with_display_debug(false)   // omit Debug/Display impls
    .with_meta_attributes(false) // omit *_ENCODING_OFFSET etc.
    .with_dispatch(false)        // omit AnyMessage/FrameCursor
    .with_domain_objects(DomainVarData::Bytes) // owned DTOs
```

A default single-message schema with these knobs off produces minimal output.

`GenerationConfig::new` enables display/debug, metadata, and dispatch, and
disables domain objects, deprecated attributes, blanket enum options, and
automatic bool mapping. `GenerationProfile::Lean` turns off the three
output-heavy conveniences (display/debug, metadata, dispatch). See the
[canonical option table](../configuration/generation-config.md).

## Real example

The [sbe-feature-tour sample](https://github.com/mimran1980/ergon/tree/main/samples/sbe-feature-tour)
builds and exercises a real Car schema. Run `cargo test` inside that directory
to see the generated API in action, or open `src/generated/feature_tour.rs`
after `cargo build`.
