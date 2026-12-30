# Error diagnostics

When a schema is wrong the build fails, and shows what is wrong, where in the XML,
and an error code. For the picture below, `main` in `build.rs` returns
`ergo_sbe::miette::Result<()>`
([Getting started](../getting-started.md#3-generate-the-codec)).

To check a schema file without writing any Rust, see
[Is my schema valid?](../../debugging.md#is-my-schema-valid) (`sbe-inspect`).

## Invalid type reference

Referencing a type that doesn't exist:

```xml
<field name="badField" id="10" type="NonExistentType"/>
```

```
ergo_sbe::schema_parse::invalid

  × invalid type for field 'badField': NonExistentType (schema.xml:15:9)
    ╭─[schema.xml:15:9]
 14 │         <!-- NonExistentType not defined -->
 15 │         <field name="badField" id="10" type="NonExistentType"/>
    ·         ───────────────────────────┬───────────────────────────
    ·                                    ╰── invalid here
 16 │     </message>
    ╰────
```

The first line is the error code, which names the [variant](#error-variants). The
marker covers the element that holds the mistake, or its opening tag when it has
others inside.

## Missing required attribute

Omitting `name` on a `<field>`:

```
ergo_sbe::schema_parse::missing

  × missing field @name (schema.xml:15:9)
    ╭─[schema.xml:15:9]
 14 │     <message name="TestMessage" id="1">
 15 │         <field id="10" type="uint8"/>
    ·         ──────────────┬──────────────
    ·                       ╰── missing here
 16 │     </message>
    ╰────
```

## Duplicate template ID

Two messages sharing the same `id`:

```
ergo_sbe::schema_parse::resolve

  × resolution error: duplicate template id 1 for message
  │ AnotherMessageWithId1 (schema.xml:18:5)
  ╰─▶ duplicate template id 1 for message AnotherMessageWithId1
    ╭─[schema.xml:14:5]
 13 │     </types>
 14 │     <message name="Message1" id="1">
    ·     ────────────────┬───────────────
    ·                     ╰── related
 15 │         <field name="field" id="10" type="TypeToTest" semanticType="int"/>
 16 │     </message>
 17 │     <!-- id repeated -->
 18 │     <message name="AnotherMessageWithId1" id="1">
    ·     ──────────────────────┬──────────────────────
    ·                           ╰── here
 19 │         <field name="field" id="10" type="TypeToTest" semanticType="int"/>
    ╰────
```

## No header or group type

A first schema often lacks the `messageHeader` composite, or `groupSizeEncoding` for
its first group. The error says what to add:

```
ergo_sbe::schema_parse::invalid

  × invalid schema: it has no composite messageHeader: expected a defined
  │ composite; add `<composite name="messageHeader">` with blockLength,
  │ templateId, schemaId and version in `<types>`, or name yours with
  │ `headerType` (did you mean `MessageHeader`?) (schemas/messages.xml:2:1)
   ╭─[schemas/messages.xml:2:1]
 1 │     <?xml version="1.0" encoding="UTF-8"?>
 2 │ ╭─▶ <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
 3 │ ├─▶                    package="market" id="1" version="0" byteOrder="littleEndian">
   · ╰──── invalid here
 4 │       <types>
   ╰────
```

## A schema split over files

An error or a warning names the file it is in, with the line and column: the
included file when the mistake is there, not the file that includes it. The
plain text of the error (`{error}`) says the same, so one log line is enough:

```
invalid primitive type: unit8 (/repo/schemas/common-types.xml:12:9)
```

## Build warnings

A schema can be valid and still give wrong values. Cargo then shows a warning, and the
code is generated:

```text
warning: my-app@0.1.0: schemas/messages.xml:45:5: `Trade.stopPrice` is optional, but no member of its
composite `Decimal` is, so `None` is written as zeros and read back as zeros: add presence="optional" to a member,
unless your programs take zeros for absent
```

| Warning (generation continues) | How to correct the schema |
|---|---|
| An optional price reads back as 0 when absent | Give the composite an optional mantissa. See [A price that can be absent](../recipes/app-types-composites.md#a-price-that-can-be-absent) |
| Old readers misinterpret a new field, group or composite member | Preserve existing offsets and tail order. See [Change a schema](change-schema.md#what-goes-wrong) |
| A type shared by several schemas that has `sinceVersion` members | Keep shared types at version 0: each schema counts its own versions |

When you write the files yourself, the same lines are in `GeneratedModuleSet::warnings()`.

## Use in build scripts

Returning `ergo_sbe::miette::Result<()>` prints the picture for you. To print it
yourself, wrap the error in a `Report`:

```rust,ignore
use ergo_sbe::{SchemaSource, parse};

match parse(SchemaSource::file("my-schema.xml")) {
    Ok(_) => { /* regenerate codec */ }
    Err(e) => {
        let report = ergo_sbe::miette::Report::new(e);
        eprintln!("{report:?}");
        std::process::exit(1);
    }
}
```

To act on one kind of error, match on the variant. `ParseError` is
`#[non_exhaustive]`, so keep a wildcard arm:

```rust,no_run
use ergo_sbe::{ParseError, SchemaSource, parse};

match parse(SchemaSource::file("my-schema.xml")) {
    Ok(_) => {}
    Err(ParseError::MalformedXml { message, .. }) => {
        eprintln!("malformed XML: {message}");
    }
    Err(ParseError::Missing { what, .. }) => {
        eprintln!("missing {what}");
    }
    Err(ParseError::Invalid { what, value, .. }) => {
        eprintln!("invalid {what}: {value}");
    }
    Err(ParseError::Resolve { error, .. }) => {
        eprintln!("resolve: {error}");
    }
    Err(ParseError::Io { path, source, .. }) => {
        eprintln!("cannot read {}: {source}", path.display());
    }
    Err(ParseError::Include { href, cause, .. }) => {
        eprintln!("include {href}: {cause}");
    }
    // Forward-compatible: ParseError is #[non_exhaustive].
    Err(other) => {
        eprintln!("{other}");
    }
}
```

## Out-of-range null / min / max

A `nullValue`, `minValue` or `maxValue` must fit its type. `nullValue="256"` on
`uint8` is refused, and so is `128` on `int8`:

```
ergo_sbe::schema_parse::invalid

  × invalid nullValue: '256' is out of range for UInt8
```

## Error variants

Use the diagnostic code to find a failure in build output. Match the
`ParseError` variant in Rust to handle that kind of failure. Keep a wildcard
for future variants. `Io` means an input or output operation failed.

| Variant | Error code | When |
|---------|-----------|------|
| `MalformedXml` | `ergo_sbe::schema_parse::malformed_xml` | XML is not well-formed |
| `Missing` | `ergo_sbe::schema_parse::missing` | Required attribute or element absent |
| `Invalid` | `ergo_sbe::schema_parse::invalid` | Value is syntactically or semantically wrong |
| `Resolve` | `ergo_sbe::schema_parse::resolve` | Cross-reference or schema-level validation failure |
| `Io` | `ergo_sbe::schema_parse::io` | Root schema file could not be read (`Error::source` is the `std::io::Error`) |
| `Include` | `ergo_sbe::schema_parse::include` | Include failed. `cause` is [`IncludeCause`](https://docs.rs/ergo-sbe): `Cycle { chain }` (visit order, ending at the repeated file; a diamond/shared include is not a cycle), `Io { path, source }`, `NotFound`, or `NoFolder` (inline XML with a relative path). `attempted` holds the path that was looked for. |

Every diagnostic variant except `Io` carries `source_code`, the document the
error is in, and an optional span in it. `Include` highlights the `<include>`
element.
