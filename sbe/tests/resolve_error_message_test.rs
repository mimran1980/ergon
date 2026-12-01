//! The resolver's `InvalidOffset` error must name the condition it checks.
//!
//! `sbe/src/resolve.rs` resolves one field's offset at a time and rejects a
//! field that starts before the end of the field before it. That is the only
//! condition it checks: the message, group and composite offset resolvers
//! all use it, and none of them tests a field's alignment.

use ergo_sbe::{ParseError, ResolveError, SchemaSource, parse};
use miette::Diagnostic;

const HEADER_TYPES: &str = r#"<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>"#;

const GROUP_TYPES: &str = r#"<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<composite name="groupSizeEncoding">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="numInGroup" primitiveType="uint16"/>
</composite>"#;

const OVERLAP_TYPES: &str = r#"<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<composite name="Overlap">
  <type name="a" primitiveType="uint32"/>
  <type name="b" primitiveType="uint16" offset="2"/>
</composite>"#;

const REORDERED_TYPES: &str = r#"<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<composite name="Reordered">
  <type name="a" primitiveType="uint32" offset="8"/>
  <type name="b" primitiveType="uint16" offset="4"/>
</composite>"#;

/// `a` is a `uint32` at offset 0, so it covers bytes 0..4; `b` starts at 2,
/// inside it.
const OVERLAP: &str = "offset 2 of `b` starts before the preceding field ends";

/// `a` is a `uint32` at offset 8, so it covers bytes 8..12; `b` starts at 4,
/// before `a` itself. The two fields share no byte, but `b` still starts
/// before the preceding field ends.
const OUT_OF_ORDER: &str = "offset 4 of `b` starts before the preceding field ends";

/// The help the diagnostic carries: what to look at, and the rule it breaks.
const HELP: &str = "check the explicit offset attributes: a field must start at or after the end of the field before it";

fn schema(types: &str, body: &str) -> String {
    format!(
        r#"<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{types}</types>
  {body}
</messageSchema>"#
    )
}

/// Schemas whose second field starts before the first field ends, with the
/// error text the resolver must render for each.
fn clashing_schemas() -> Vec<(&'static str, String, &'static str)> {
    vec![
        (
            "message",
            schema(
                HEADER_TYPES,
                r#"<message name="M" id="1">
  <field name="a" id="1" type="uint32" offset="0"/>
  <field name="b" id="2" type="uint16" offset="2"/>
</message>"#,
            ),
            OVERLAP,
        ),
        (
            "group",
            schema(
                GROUP_TYPES,
                r#"<message name="M" id="1">
  <group name="g" id="1" dimensionType="groupSizeEncoding">
    <field name="a" id="2" type="uint32" offset="0"/>
    <field name="b" id="3" type="uint16" offset="2"/>
  </group>
</message>"#,
            ),
            OVERLAP,
        ),
        (
            "composite",
            schema(
                OVERLAP_TYPES,
                r#"<message name="M" id="1"><field name="c" id="1" type="Overlap"/></message>"#,
            ),
            OVERLAP,
        ),
        (
            "composite out of order",
            schema(
                REORDERED_TYPES,
                r#"<message name="M" id="1"><field name="c" id="1" type="Reordered"/></message>"#,
            ),
            OUT_OF_ORDER,
        ),
    ]
}

fn resolve_error(schema: &str) -> Result<ResolveError, Box<dyn std::error::Error>> {
    match parse(SchemaSource::xml(schema)) {
        Err(ParseError::Resolve { error, .. }) => Ok(*error),
        Err(other) => Err(format!("expected a resolve error, got: {other}").into()),
        Ok(_) => Err("expected a resolve error, the schema resolved".into()),
    }
}

fn help_text(error: &ResolveError) -> String {
    error
        .help()
        .map_or_else(String::new, |help| help.to_string())
}

#[test]
fn a_field_that_starts_too_early_reports_the_early_start() -> Result<(), Box<dyn std::error::Error>>
{
    for (name, schema, expected) in clashing_schemas() {
        let error = resolve_error(&schema)?;
        assert_eq!(error.to_string(), expected, "{name}");
    }
    Ok(())
}

#[test]
fn the_message_does_not_claim_an_alignment_check() -> Result<(), Box<dyn std::error::Error>> {
    for (name, schema, _) in clashing_schemas() {
        let text = resolve_error(&schema)?.to_string();
        assert!(!text.contains("alignment"), "{name}: {text}");
    }
    Ok(())
}

#[test]
fn the_help_points_at_the_explicit_offsets() -> Result<(), Box<dyn std::error::Error>> {
    for (name, schema, _) in clashing_schemas() {
        let error = resolve_error(&schema)?;
        assert_eq!(help_text(&error), HELP, "{name}");
    }
    Ok(())
}
