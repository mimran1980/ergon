# Domain DTOs

A data transfer object (DTO) owns the decoded values. When to prefer a
flyweight: [Flyweight vs whole struct](../core-concepts/flyweight-vs-struct.md).
`with_conversion` versus `with_domain_type` (a Rust type on the flyweight,
not an owned DTO):
[with_conversion vs with_domain_type](../configuration/conversion-vs-domain.md).
The compiled tour example is [Domain objects](../feature-tour/domain-objects.md).

Use a DTO when the values must outlive the buffer. Decoding one allocates; the
flyweight does not.

For re-encode, eligible flat groups are bulk-written directly from
`&[EntryDomain]`: no temporary `Vec<Entry>` and no encode-time allocation.
Eligibility requires fixed-size entries whose domain fields have the same wire
representation; nested groups, var-data, optional/versioned fields, configured
domain conversions, and bool remapping use the general `add` path. Both
paths check integer and `char` scalars written as their wire type against
the `minValue` / `maxValue` the schema declares, and only those
(`EncodeError::ValueOutOfRange`). A side the schema does not declare is not
checked, so a required `uint32` of `u32::MAX` is written as given. Composite
members and array elements are not checked. `fixed()` and the plain setters
check no range. `with_all_enums_as_option()` /
`with_null_as_option` maps a required enum to `Option<Enum>` on the DTO:
`None` writes the schema `NullVal` image (including on a reused buffer), and
`bulk_add_domain` / `to_wire_entry` use that same mapping.

In `build.rs`, `.with_domain_objects(DomainVarData::Bytes)` turns DTOs on
([which `DomainVarData`](#with_domain_objectsdomainvardata)).

Generated shape (illustrative; your names follow your schema):

```rust,ignore
pub struct QuoteDomain {
    pub seq: u32,
    pub some_numbers: [u32; 4],
    pub vehicle_code: [u8; 6],
    pub qty: u32,
    pub legs: Vec<QuoteLegsEntryDomain>,
    pub note: Vec<u8>,              // Bytes|String per DomainVarData
}
impl QuoteDomain {
    // Named methods, not TryFrom/From: two fallible sources (decoder vs framed
    // slice+offset), and materialisation is never infallible.
    pub fn try_from_decoder(dec: QuoteDecoder<'_>) -> Result<Self, DecodeError>;
    pub fn try_from_slice_with_header(buf: &[u8], offset: usize) -> Result<Self, DecodeError>;
    pub fn encode(&self, buf: &mut [u8]) -> Result<usize, EncodeError>;
    pub fn encoded_length_with_header(&self) -> Result<usize, EncodeError>;
}
```

Wire to DTO and back (the docs fixture uses `DomainVarData::Bytes`):

```rust,no_run
  // Encode a message first (the usual flyweight path)
  let mut buf = [0u8; QuoteEncoder::compute_length_with_header(1, 2)];
  let len = QuoteEncoder::wrap_and_apply_header(&mut buf, 0)
      .fixed(&QuoteFixedFields {
          seq: 1,
          some_numbers: [1, 2, 3, 4],
          vehicle_code: *b"ABCDEF",
          qty: 10,
      })
      .legs(1, |legs| {
          legs.add(|leg| { leg.value(99); Ok(()) })?;
          Ok(())
      })?
      .note_as_str("hi")?
      .encoded_length_with_header();
  // Decode to an owned DTO (allocates, so not for the hot path)
  let dec = QuoteDecoder::try_from(&buf[..len])?;
  let mut dto = QuoteDomain::try_from_decoder(dec)?;
  assert_eq!(dto.seq, 1);
  assert_eq!(&dto.note, b"hi");
  dto.qty = 500;
  // Re-encode (integer min/max checked; eligible groups use bulk write)
  let n = dto.encode(&mut buf)?;
  assert_eq!(n, len);
```

### `with_domain_objects(DomainVarData)`

For SBE `<data>` (length-prefixed bytes), pass one `DomainVarData` variant
to `with_domain_objects`. The table shows what the owned message stores,
what happens on invalid UTF-8 and when to choose that representation.

| `DomainVarData` variant | Owned field type | Invalid UTF-8 on decode | When to use |
|------|------------|---------------|-------------|
| `Strings` | `String` | `InvalidUtf8` error | Require valid text |
| `Bytes` | `Vec<u8>` | Keeps the raw bytes | Binary data or byte-exact re-encoding |
| `CompactStrings` | `CompactString` | `InvalidUtf8` error | Store short text inline with `compact_str` |
| `SmolStrings` | `SmolStr` | `InvalidUtf8` error | Clone text often with `smol_str` |
| `BytesCrate` | `bytes::Bytes` | Keeps the raw bytes | Share a copy across clones with `bytes` |

The last three require the corresponding [Cargo feature](../configuration/feature-integrations.md).

**`Strings` rejects invalid UTF-8.** Materialise returns `InvalidUtf8`
for bad bytes. Use `Bytes` when you must write back exactly what came in.
Encoding text that is not ASCII into a US-ASCII field returns `InvalidAscii`.

Runnable demo (text path):
[sbe-feature-tour](https://github.com/mimran1980/ergon/tree/main/samples/sbe-feature-tour)
uses `DomainVarData::Strings`. Flyweight path is unchanged: with schema
`characterEncoding="UTF-8"` you still get `into_manufacturer_as_str()` without
a DTO.

[demo_car_domain_dto](https://github.com/mimran1980/ergon/blob/main/samples/sbe-feature-tour/src/lib.rs) ·
[domain_objects_test](https://github.com/mimran1980/ergon/blob/main/sbe/tests/domain_objects_test.rs).
