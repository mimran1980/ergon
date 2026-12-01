//! The resolver's offset rules: which layouts it accepts and which it rejects.
//!
//! `sbe/src/resolve.rs` lays a schema's fields out in wire order. A field
//! with an explicit `offset` goes where it asks, but it must not start
//! before the end of the field before it. Nothing else is checked: a field
//! may be unaligned, and it may leave a gap.
//!
//! The error text is covered by `resolve_error_message_test.rs`; this file
//! covers which schemas resolve and which error a rejected one gets.

use ergo_sbe::{ParseError, ResolveError, SchemaSource, parse};

const HEADER_TYPES: &str = r#"<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>"#;

fn message_schema(fields: &str) -> String {
    format!(
        r#"<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}</types>
  <message name="M" id="1">{fields}</message>
</messageSchema>"#
    )
}

fn composite_schema(members: &str) -> String {
    format!(
        r#"<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<composite name="C">{members}</composite>
  </types>
  <message name="M" id="1"><field name="c" id="1" type="C"/></message>
</messageSchema>"#
    )
}

fn resolve_error(schema: &str) -> Result<ResolveError, Box<dyn std::error::Error>> {
    match parse(SchemaSource::xml(schema)) {
        Err(ParseError::Resolve { error, .. }) => Ok(*error),
        Err(other) => Err(format!("expected a resolve error, got: {other}").into()),
        Ok(_) => Err("expected a resolve error, the schema resolved".into()),
    }
}

#[test]
fn a_field_that_overlaps_the_field_before_it_is_rejected() -> Result<(), Box<dyn std::error::Error>>
{
    let schema = message_schema(
        r#"<field name="a" id="1" type="uint32" offset="0"/>
<field name="b" id="2" type="uint16" offset="2"/>"#,
    );
    match resolve_error(&schema)? {
        ResolveError::InvalidOffset { offset, field, .. } => {
            assert_eq!(offset, 2);
            assert_eq!(field, "b");
        }
        other => return Err(format!("expected InvalidOffset, got: {other}").into()),
    }
    Ok(())
}

#[test]
fn a_field_placed_before_the_field_before_it_is_rejected() -> Result<(), Box<dyn std::error::Error>>
{
    // A message's own offsets are checked for order while the schema is
    // parsed, so the resolver only sees this inside a composite.
    let schema = composite_schema(
        r#"<type name="a" primitiveType="uint32" offset="8"/>
<type name="b" primitiveType="uint16" offset="4"/>"#,
    );
    match resolve_error(&schema)? {
        ResolveError::InvalidOffset { offset, field, .. } => {
            assert_eq!(offset, 4);
            assert_eq!(field, "b");
        }
        other => return Err(format!("expected InvalidOffset, got: {other}").into()),
    }
    Ok(())
}

#[test]
fn an_unaligned_field_is_accepted() {
    // `a` is a uint8 at byte 0; `b` is a uint32 at byte 1. The field is
    // unaligned, but it does not start before the end of `a`.
    let schema = message_schema(
        r#"<field name="a" id="1" type="uint8"/>
<field name="b" id="2" type="uint32" offset="1"/>"#,
    );
    assert!(parse(SchemaSource::xml(&schema)).is_ok());
}

#[test]
fn a_gap_between_fields_is_accepted() {
    // `a` is a uint32 at byte 0; `b` is a uint16 at byte 8. The gap is
    // allowed, only an early start is not.
    let schema = message_schema(
        r#"<field name="a" id="1" type="uint32" offset="0"/>
<field name="b" id="2" type="uint16" offset="8"/>"#,
    );
    assert!(parse(SchemaSource::xml(&schema)).is_ok());
}
