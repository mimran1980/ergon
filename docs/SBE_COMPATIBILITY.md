# SBE compatibility profile (normative)

ergon claims wire compatibility with official SBE layouts for the shapes
exercised by the dual-encode parity suite (`sbe_tool_wire_parity_test` and
multi-schema parity), not unqualified “implements every SBE edge case in every
venue schema.”

## What is guaranteed

- Fixed fields, composites, enums, sets, groups, nested groups, and length-prefixed
  var-data follow official SBE offsets, block lengths, and byte order for the
  schemas under test.
- Header composite members (`blockLength`, `templateId`, `schemaId`, `version`)
  match the schema-declared types and order.
- A composite that a `<data>` uses is variable length for that message and every
  later one (messages in document order), as in sbe-tool: a `<field>` of it there
  takes no block space. An earlier message keeps the field. sbe-tool still
  generates an accessor for the dropped field, which overlaps the var data; ergon
  generates none.
- `numGroups` and `numVarDataFields` in a message header are the application's
  to set, as with sbe-tool, which writes only `blockLength`, `templateId`,
  `schemaId` and `version`. ergon writes the two counts as 0. If a reader needs
  them, write them into the header after encoding. The generated `send` and
  `send_fixed` compare the header with `HEADER_TEMPLATE`, whose counts are 0, so
  send such a frame with `sbe_rt::send_frame` and the header you expect.
- Version-aware presence (`sinceVersion`) and optional null sentinels follow the
  schema. A field is as new as its type: it takes the larger of the two
  versions, as in sbe-tool. When the message or group is as new as an enum, set
  or composite, the field keeps its own version, because every frame has it.
- A type with `length="1"` is one value, not an array, as in sbe-tool. A
  required `char` is the exception: its getter returns `[u8; 1]`.
- A set choice with `sinceVersion` greater than 0 reads false from a
  message or group field when the acting version is lower. The buffer keeps
  the bit, and a group entry's `raw_<field>()` returns that wire word. A set
  member of a composite is read as the wire word, as sbe-tool's Java codec
  does when the set sits inside a composite.

## Comparing schema versions

`sbe-inspect compat OLD NEW` compares the resolved layouts of two local XML
files. It checks schema ID, byte order, header layout, template and field IDs,
fixed offsets, encodings, constant values, block lengths, `sinceVersion` and
the order of groups and variable data. It follows nested groups. A changed
constant is a break even though it takes no space on the wire. A smaller
block, an older schema version or removal of an existing ID is also a break.

New templates and versioned fixed fields can extend a schema. Readers use
the acting block length to find the tail and the acting version to decide
which fields are present. An old reader cannot use the block length to skip
a new tail inside a repeating group. At the end of a message, skipping a
new tail depends on external framing. The command reports that case and
extensions of enum values or set choices as unknown.

Exit 0 covers the checked layouts only. It says nothing about application
semantics, validation ranges or generated API compatibility. A known break
exits 1 even if other changes are unknown. An unknown result alone, bad
arguments or a load or I/O error exits 2.

## Null values and float literals

- `nullValue`, `minValue`, `maxValue` and `length` count on a type only. On a
  `<field>` they have no effect, as in sbe-tool, and ergon prints a warning.
- An enum's null is its own `nullValue`, else its `encodingType` typedef's,
  else the primitive default (sbe-tool's `EnumType` precedence).
- A composite member is optional when its enum, or the enum's `encodingType`
  typedef, is `presence="optional"`, matching sbe-tool 1.42.1. sbe-tool 1.41
  treats the member as required. The null image of an optional composite field
  writes the enum's null there.
- SBE has no null for a set. `None` for an optional set is written as the empty
  set. sbe-tool's `nullify_optional_fields` leaves the set's old bytes in the
  buffer.
- SBE has no null for a composite as a whole. `None` for an optional composite
  writes each optional member's null and zeros elsewhere, and reads back as a
  composite of those values (in `Some` when the field has a `sinceVersion`). A
  present composite with the same values has the same bytes. If the reader must
  tell them apart, reserve that combination for absence: for example, an
  optional member that is never null in a present composite. The build warns about
  an optional field whose composite has no optional member at all.
- A message or group field with no `presence` of its own takes its `<enum>`'s
  own `presence`, not the `encodingType` typedef's, as in sbe-tool. A field of
  a `<set>` or `<composite>` that is `presence="optional"` stays required;
  sbe-tool marks it optional, and its Rust codec is the same either way.
- A number array that the frame does not have, such as one an older message lacks,
  reads as the null of its type in each element, as in sbe-tool. A `char` array, or
  one with a `characterEncoding`, is text and reads as empty; sbe-tool gives a
  `uint8` one its null there too.
- An optional float or double is `None` when it holds the schema null: any NaN
  for a NaN null, otherwise `==` the null value, as sbe-tool's Rust decoder
  compares.
- Float literals are a decimal number, `NaN` or `Infinity` with an optional
  sign. Rust also parses `inf`, `infinity` and `nan` in any case; ergon rejects
  those, as sbe-tool's Java parser does, so a schema one accepts the other
  accepts. A NaN null, `-NaN` included, is the canonical quiet NaN Java writes.
- The parity suite checks these against sbe-tool 1.42.1's own Rust codecs for
  its `issue1116` and `floating-point-infinity-schema` schemas.

## Generated mappings, source traits and send helpers

None of these changes a wire byte; each is checked against the plain codec's
output in `type_mapping_test`, `source_trait_test` and `claim_send_test`.

- An enum mapping (`with_enum_mapping`) decodes `NullVal` as
  `MappingError::NullEnum`. The decoder folds every discriminant the schema
  does not declare into `NullVal` (sbe-tool's Rust codec folds the same way;
  its Java codec throws unless `sbe.decode.unknown.enum.values` is set), so an
  unknown value is that same error. Under `with_null_as_option` both decode
  as `None`.
- A composite mapping (`with_composite_mapping`) writes the member's schema
  null value for `None` and refuses `Some` of it, which would read back as
  `None`.
- `encode_from` writes the null image for an absent optional field, as
  `fixed()` does, and applies the range check the domain DTO applies.
  Both refuse `Some` of an optional field's null value (NaN for a float
  without another `nullValue`), which would decode as absent
  (`EncodeError::SomeNullValue`). `fixed()` cannot fail: it writes such a
  `Some` as given, and it decodes as absent.
- That range check covers integer and `char` scalar fields of a message or
  group written as their wire type (a scalar with a domain type goes
  through its conversion instead), and checks only the bounds the schema
  declares, as `validate()` does:

  | Field | Checked on encode |
  |---|---|
  | declares `minValue` and/or `maxValue` | each declared side; a value outside it is `EncodeError::ValueOutOfRange` |
  | declares neither | nothing: any value of the Rust type is written (`u64::MAX`, `i32::MIN`, a control `char`) |
  | declared bound equal to the Rust type's own limit | nothing on that side |
  | optional field, `Some` of its null value | `SomeNullValue` (not a range question) |
  | `float`, `double`, composite member, array element | nothing |

  The SBE default range (which excludes the null value) is not applied on
  encode. sbe-tool's flyweight setters check no range at all; its Java DTO
  setters apply the default range, so a value such as `u64::MAX` in a
  required `uint64` that sbe-tool's DTO refuses is written here. A
  required field's null value is an ordinary value on the wire.
  `ValueOutOfRange` reports the effective bounds: an undeclared side is
  the SBE default and was not checked. The parsed IR records which bounds
  the schema declared (`Encoding::min_value_declared` /
  `max_value_declared`). `fixed()`, the plain setters and the decoder
  check no range.
- `with_validate(true)` adds an opt-in `validate()` to every message
  decoder, group entry decoder and `AnyMessage`, for frames from older or
  foreign producers. `try_decode` is unchanged (bounds only). `validate()`
  is a second pass that returns the first `sbe_rt::ValidateError`:

  | Wire value | Error |
  |---|---|
  | integer or `char` scalar, or integer array element, outside a declared `minValue` / `maxValue` | `ValueOutOfRange` |
  | enum discriminant that is neither a `validValue` nor the enum's null | `UnknownEnum` |
  | set bit that no `choice` declares | `UnknownSetBits` |
  | `AnyMessage::Unknown` | `UnknownTemplate` |
  | malformed group or var-data tail | `Decode` |

  An optional field's null value and an enum's null discriminant pass. The
  SBE default ranges above are not applied, and floats, fixed `char` arrays
  (NUL padding is valid SBE) and var-data contents are not checked. Every
  sbe-tool frame in `sbe_tool_multi_schema_wire_parity_test` passes
  `validate()`.
- `send` / `send_fixed` / `sbe_rt::send_frame` commit a frame only when it
  fills the claim exactly and starts with the message's header template;
  otherwise the claim is aborted.
- No encoder writes a block's padding (the bytes between its last field and
  its `blockLength`): it is whatever the buffer held. An Aeron `try_claim`
  region starts zeroed, and `sbe_rt::OfferClaim` zeroes its buffer, so frames
  sent through either carry zero padding; a frame encoded into a buffer you
  reuse yourself carries that buffer's old bytes there.

## Schemas sbe-tool accepts and ergon rejects

sbe-tool takes these, some with a warning; ergon returns an error:

- A document nested more than 64 elements deep (a stack-overflow guard).
- A nested `<enum>`, `<set>` or `<composite>` that reuses an earlier type's name
  with a different definition, or a `<set>` that reuses a type name (generated
  Rust has one type per name).
- A name that is not `[A-Za-z_][A-Za-z0-9_]*`, including group members, sets and
  choices.
- Two enum `validValue`s with the same number.
- An integer constant outside its primitive type that Java parses with a wider
  one (`300` or `-1` for a `uint8`).
- A `char` constant or `validValue` that is not ASCII (sbe-tool keeps one byte of
  it, `?` in US-ASCII).
- A `char` constant `<type>` whose `valueRef` names an enum of a later `<types>`
  block or include: top-level, or a composite member unless its composite also
  refers to a type declared later. Declare the enum earlier, or in the same
  block.
- A repeating group whose block length (its `blockLength` attribute or the
  entry's fixed size, whichever is larger) does not fit the `blockLength` field
  of its dimension composite (the group header writes that block length there).
- A fixed layout that ends past 2147483647 although every `offset`, `length` and
  `blockLength` is in range (sbe-tool adds layout offsets as a Java `int`, which
  wraps).
- In one message or group, a non-constant field of another type after a field
  that takes no block space because a `<data>` uses its composite (sbe-tool gives
  it offset -1, and its Java and Rust codecs write different bytes).
- A non-zero `offset` on such a field (sbe-tool counts it as padding in a group).

The other way round, ergon takes a `0x` or `0X` hex integer constant or
`validValue`, which sbe-tool rejects.

## What is not claimed

- Latency parity with sbe-tool on your schema (only gated benches are enforced).
- Every optional SBE XML extension used by every market data venue.
- Constant set or composite fields. ergon rejects them; sbe-tool accepts them
  but gives them no block space and still reads them from the wire.
- Self-describing total message length on the wire (SBE has none; use
  `decode_frame` with an external frame length when framing is external).

## Constructor trust boundary

Three tiers (see book [Trust Boundary](../book/src/sbe/core-concepts/trust-boundary.md)):

| Tier | Methods | Short buffer |
|------|---------|--------------|
| Checked | `try_wrap`, `try_wrap_and_apply_header`, `try_decode` | `Result::Err` |
| Trusted | `wrap`, `wrap_and_apply_header` | **panic** after extent proof |
| Trusted hybrid | `decode` | **panic** if short; **`Err`** on wrong template/schema |
| Unchecked | `unsafe fn *_unchecked` | **UB**: caller proves extent |
| Unchecked | `unsafe decode_unchecked` | Returns the decoder; **UB** on OOB extent or a wrong template/schema (`debug_assert!` in debug builds) |

Offsets are the message start (first byte of the header), not sbe-tool’s body
offset. Safe constructors prove header + fixed body before unchecked field
accessors; `AnyMessage::decode` matches `try_decode`.
